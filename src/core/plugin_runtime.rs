//! Live OBS plugin sources.
//!
//! One long-running plugin host process (`obs-next-plugin-host --serve`)
//! creates the OBS sources and renders each into a ring of GPU textures on
//! OBS Next's own GPU. Their handles are duplicated into this process and
//! published as ordinary zero-copy `CapturedFrame`s, so the compositor treats
//! a plugin source exactly like display capture: no pixels on the CPU, no
//! copies through the pipe.
//!
//! The helper starts on demand (first plugin source) and is restarted a few
//! times if a plugin crashes it; OBS Next and its outputs keep running.

use super::capture::{CapturedFrame, SharedTextures, GPU_INTEROP};
use crate::plugin_protocol::{HostCmd, HostEvent, OutputSpec, OutputState};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Crashes in a row before we stop restarting the helper.
const MAX_RESTARTS: u32 = 3;

#[derive(Debug, Clone, PartialEq)]
pub enum RuntimeStatus {
    /// No plugin sources in use (helper not running).
    Off,
    Starting,
    Running {
        obs_version: String,
    },
    Failed(String),
}

/// An OBS filter on a plugin source (kept to recreate after a restart).
#[derive(Debug, Clone)]
pub struct FilterSpec {
    pub id: u64,
    pub type_id: String,
    pub name: String,
    pub settings: serde_json::Value,
    pub enabled: bool,
}

impl FilterSpec {
    fn add_cmd(&self, source: u64) -> HostCmd {
        HostCmd::AddFilter {
            id: source,
            filter: self.id,
            type_id: self.type_id.clone(),
            name: self.name.clone(),
            settings: self.settings.clone(),
            enabled: self.enabled,
        }
    }
}

/// Settings UI for a source or filter, as last reported by the helper.
#[derive(Debug, Clone)]
pub struct Sheet {
    pub props: Vec<crate::plugin_protocol::Prop>,
    pub settings: serde_json::Value,
    /// Bumped on every new report.
    pub revision: u64,
}

struct Entry {
    /// Audio has arrived from this source (it gets a mixer channel).
    has_audio: bool,
    create: HostCmd,
    filters: Vec<FilterSpec>,
    sheets: HashMap<Option<u64>, Sheet>,
    frame: Arc<Mutex<CapturedFrame>>,
    /// Ring serial from the helper + our imported copy of it.
    ring: Option<(u32, Arc<SharedTextures>)>,
    error: Option<String>,
    /// Scene items sharing this one OBS source (OBS shares a source across
    /// scenes; so do we, so a webcam is opened once): `(item id, showing)`.
    members: Vec<(u64, bool)>,
    /// Filter ids of other members → this source's filter ids.
    filter_alias: HashMap<u64, u64>,
    /// Scene feeds (`attach_feed`): the texture to copy the image into.
    feed: Option<Arc<SharedTextures>>,
}

impl Entry {
    fn showing(&self) -> bool {
        self.members.iter().any(|&(_, on)| on)
    }

    fn filter(&self, id: u64) -> u64 {
        self.filter_alias.get(&id).copied().unwrap_or(id)
    }
}

struct Proc {
    child: Child,
    /// Lines for the helper's stdin, written by its own thread: a write
    /// waits while the helper is busy (libobs starting, the pipe is only a
    /// few KB), and waiting here would hold up the UI, and the runtime lock
    /// the event reader needs. Dropping it closes stdin (the helper exits).
    input: std::sync::mpsc::Sender<String>,
    /// Bumped per spawn so a dying reader can't clobber its successor.
    epoch: u64,
}

struct Runtime {
    obs_dir: Option<PathBuf>,
    proc: Option<Proc>,
    status: RuntimeStatus,
    sources: HashMap<u64, Entry>,
    /// Item id → id of the shared source in the helper (itself if first).
    alias: HashMap<u64, u64>,
    /// OBS transitions' scene feeds (outgoing, incoming), our duplicates.
    feeds: Option<Arc<SharedTextures>>,
    /// OBS transitions that finished since the app last asked: (id, run).
    transitions_ended: Vec<(u64, u64)>,
    /// Media sources' last answered status, by helper id: when, and
    /// (state, position ms, length ms).
    media_status: HashMap<u64, (std::time::Instant, (i32, i64, i64))>,
    /// Outputs' bytes written so far (`HostEvent::OutputBytes`).
    output_bytes: HashMap<u64, u64>,
    /// Outputs running in the helper (`start_output`), and their state
    /// changes since the app last asked.
    outputs: Vec<u64>,
    output_events: Vec<(u64, OutputState)>,
    /// Settings the helper corrected (`SettingsFixed`): the scene items
    /// using that source, and what to merge into their saved settings.
    settings_fixed: Vec<(Vec<u64>, serde_json::Value)>,
    /// Last `EncoderProperties` report: (encoder id, sheet).
    encoder_sheet: Option<(String, Sheet)>,
    /// Audio feeds' filter delay in ms (`AudioDelay`).
    audio_delays: HashMap<u64, f32>,
    crashes: u32,
    epoch: u64,
}

impl Runtime {
    /// The helper-side id behind an item id.
    fn host(&self, id: u64) -> u64 {
        self.alias.get(&id).copied().unwrap_or(id)
    }

    /// The helper-side ids behind an item id and one of its filters.
    fn host_filter(&self, id: u64, filter: u64) -> (u64, u64) {
        let h = self.host(id);
        let f = self
            .sources
            .get(&h)
            .map(|e| e.filter(filter))
            .unwrap_or(filter);
        (h, f)
    }
}

fn rt() -> &'static Mutex<Runtime> {
    static RT: OnceLock<Mutex<Runtime>> = OnceLock::new();
    RT.get_or_init(|| {
        Mutex::new(Runtime {
            obs_dir: None,
            proc: None,
            status: RuntimeStatus::Off,
            sources: HashMap::new(),
            alias: HashMap::new(),
            feeds: None,
            transitions_ended: Vec::new(),
            media_status: HashMap::new(),
            output_bytes: HashMap::new(),
            outputs: Vec::new(),
            output_events: Vec::new(),
            settings_fixed: Vec::new(),
            encoder_sheet: None,
            audio_delays: HashMap::new(),
            crashes: 0,
            epoch: 0,
        })
    })
}

/// Generations for imported rings (distinct from display capture's).
static GENERATION: AtomicU64 = AtomicU64::new(1 << 40);

/// When the last plugin frame arrived (nanos since `EPOCH`, 0 = never).
/// The render loop lines its ticks up with these arrivals.
static LAST_FRAME_NS: AtomicU64 = AtomicU64::new(0);
static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();

fn epoch() -> std::time::Instant {
    *EPOCH.get_or_init(std::time::Instant::now)
}

/// Arrival time of the newest plugin frame, if any.
pub(crate) fn last_frame_arrival() -> Option<std::time::Instant> {
    match LAST_FRAME_NS.load(Ordering::Relaxed) {
        0 => None,
        ns => epoch().checked_add(Duration::from_nanos(ns)),
    }
}

/// Ends a helper properly: closes its stdin, so it closes cameras and other
/// devices first (one dropped mid-stream can stay stuck until unplugged),
/// and waits up to `limit` before ending it anyway. Call without the
/// runtime lock held (its reader thread needs it meanwhile).
fn close_gracefully(p: Proc, limit: std::time::Duration) {
    let Proc { mut child, input, .. } = p;
    drop(input);
    let started = std::time::Instant::now();
    while started.elapsed() < limit {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Takes the running helper out (its reader thread then lets it go).
fn take_proc() -> Option<Proc> {
    let mut rt = rt().lock().ok()?;
    let p = rt.proc.take()?;
    rt.epoch += 1;
    Some(p)
}

/// OBS Next is closing: end the helper properly (devices closed first).
pub fn shutdown() {
    if let Some(p) = take_proc() {
        close_gracefully(p, std::time::Duration::from_secs(4));
    }
}

/// OBS Studio install to run plugins from (`None`: plugins unavailable).
pub fn set_obs_dir(dir: Option<PathBuf>) {
    if rt().lock().is_ok_and(|rt| rt.obs_dir == dir) {
        return;
    }
    // Restart on the new install if sources are live (the old one closes
    // its devices first, so the new one finds them free).
    if let Some(p) = take_proc() {
        close_gracefully(p, std::time::Duration::from_secs(3));
    }
    let Ok(mut rt) = rt().lock() else { return };
    if rt.obs_dir == dir {
        return;
    }
    rt.obs_dir = dir;
    rt.crashes = 0;
    if !rt.sources.is_empty() {
        spawn(&mut rt);
    }
}

/// Textures to copy the outgoing / incoming scene into while an OBS
/// transition runs (there once a transition source exists in the helper).
pub fn transition_feeds() -> Option<Arc<SharedTextures>> {
    rt().lock().ok()?.feeds.clone()
}

/// Start an OBS transition source (attached like any plugin source).
/// `run` numbers this start; `take_transition_ended` asks about it.
pub fn start_transition(id: u64, duration_ms: u32, run: u64) {
    start_transition_on(id, duration_ms, run, None, None);
}

/// `start_transition` between two scene feeds of its own (`attach_feed`
/// ids: outgoing, incoming), at `size` (the vertical canvas).
pub fn start_transition_on(
    id: u64,
    duration_ms: u32,
    run: u64,
    feeds: Option<[u64; 2]>,
    size: Option<(u32, u32)>,
) {
    if let Ok(mut rt) = rt().lock() {
        let id = rt.host(id);
        let feeds = feeds.map(|f| f.map(|i| rt.host(i)));
        send(
            &mut rt,
            &HostCmd::TransitionStart {
                id,
                duration_ms,
                run,
                feeds,
                size: size.map(|(w, h)| [w, h]),
            },
        );
    }
}

/// Did run `run` of this OBS transition finish since the last call? Ends
/// of other (earlier) runs are dropped.
pub fn take_transition_ended(id: u64, run: u64) -> bool {
    let Ok(mut rt) = rt().lock() else {
        return false;
    };
    let id = rt.host(id);
    let ended = rt.transitions_ended.contains(&(id, run));
    rt.transitions_ended.retain(|&(e, _)| e != id);
    ended
}

/// Video settings changed: restart the helper so libobs runs at the new
/// canvas size and frame rate (sources come back by themselves).
pub fn restart() {
    // (The old helper closes its devices first, so the new one finds them free.)
    if let Some(p) = take_proc() {
        close_gracefully(p, std::time::Duration::from_secs(3));
    }
    let Ok(mut rt) = rt().lock() else { return };
    rt.crashes = 0;
    rt.feeds = None;
    for e in rt.sources.values_mut() {
        e.ring = None;
        e.feed = None;
        if let Ok(mut f) = e.frame.lock() {
            f.shared = None;
        }
    }
    outputs_lost(&mut rt, "the plugin host restarted");
    if !rt.sources.is_empty() {
        spawn(&mut rt);
    }
}

/// The helper went away: its outputs ended.
fn outputs_lost(rt: &mut Runtime, why: &str) {
    for id in std::mem::take(&mut rt.outputs) {
        rt.output_events.push((
            id,
            OutputState::Stopped {
                error: Some(why.to_string()),
            },
        ));
    }
}

/// Stream / record with OBS's encoders in the helper (answered with
/// `take_output_events`).
pub fn start_output(id: u64, spec: OutputSpec) {
    if let Ok(mut rt) = rt().lock() {
        if rt.proc.is_none() {
            rt.output_events.push((
                id,
                OutputState::Stopped {
                    error: Some("the plugin host isn't running".into()),
                },
            ));
            return;
        }
        rt.outputs.push(id);
        rt.output_bytes.remove(&id);
        send(&mut rt, &HostCmd::OutputStart { id, spec });
    }
}

pub fn stop_output(id: u64) {
    if let Ok(mut rt) = rt().lock() {
        send(&mut rt, &HostCmd::OutputStop { id });
    }
}

/// Output state changes since the last call.
/// Pause or resume a recording output.
pub fn pause_output(id: u64, paused: bool) {
    if let Ok(mut rt) = rt().lock() {
        if rt.outputs.contains(&id) {
            send(&mut rt, &HostCmd::OutputPause { id, paused });
        }
    }
}

/// Recording output: continue in a new file.
pub fn split_output(id: u64) {
    if let Ok(mut rt) = rt().lock() {
        if rt.outputs.contains(&id) {
            send(&mut rt, &HostCmd::OutputSplit { id });
        }
    }
}

/// Replay buffer output: save what it holds (`OutputState::Saved` follows).
pub fn save_output(id: u64) {
    if let Ok(mut rt) = rt().lock() {
        if rt.outputs.contains(&id) {
            send(&mut rt, &HostCmd::OutputSave { id });
        }
    }
}

/// Settings the helper corrected since the last call: (scene item ids,
/// keys to merge into their saved OBS settings).
pub fn take_settings_fixed() -> Vec<(Vec<u64>, serde_json::Value)> {
    rt().lock()
        .map(|mut rt| std::mem::take(&mut rt.settings_fixed))
        .unwrap_or_default()
}

pub fn take_output_events() -> Vec<(u64, OutputState)> {
    rt().lock()
        .map(|mut rt| std::mem::take(&mut rt.output_events))
        .unwrap_or_default()
}

/// OBS Next's audio `track` (1–5) for outputs in the helper: send it
/// with `send_audio(id, …)`.
pub fn attach_program_audio(id: u64, track: u8) {
    attach_audio_feed(
        id,
        &format!("OBS Next audio track {track}"),
        Some(track),
        Vec::new(),
    );
}

/// Plugin sources that produce audio (their mixer channels are created
/// automatically).
pub fn sources_with_audio() -> Vec<u64> {
    rt().lock()
        .map(|rt| {
            rt.sources
                .values()
                .filter(|e| e.has_audio)
                .flat_map(|e| e.members.iter().map(|&(id, _)| id))
                .collect()
        })
        .unwrap_or_default()
}

/// Local socket the helper streams source audio to (binary, not the JSON
/// pipe): per packet `u64 source id, u32 frames, frames × 2 f32` (LE,
/// interleaved stereo, 48 kHz). The other way, OBS Next sends channels
/// with audio filters: `u64 audio feed id, u32 frames, u32 sample rate,
/// frames × 2 f32`.
fn audio_port() -> Option<u16> {
    static PORT: OnceLock<Option<u16>> = OnceLock::new();
    *PORT.get_or_init(|| {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).ok()?;
        let port = listener.local_addr().ok()?.port();
        std::thread::Builder::new()
            .name("plugin-audio".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    // The newest helper is the live one: audio for filters
                    // goes to it.
                    if let Ok(out) = stream.try_clone() {
                        start_audio_writer(out);
                    }
                    std::thread::spawn(move || read_audio(stream));
                }
            })
            .ok()?;
        Some(port)
    })
}

/// Packets for the helper (channels with filters), written by one thread so
/// audio callbacks never wait on the socket.
fn audio_out() -> &'static Mutex<Option<std::sync::mpsc::SyncSender<Vec<u8>>>> {
    static OUT: OnceLock<Mutex<Option<std::sync::mpsc::SyncSender<Vec<u8>>>>> = OnceLock::new();
    OUT.get_or_init(|| Mutex::new(None))
}

fn start_audio_writer(mut stream: std::net::TcpStream) {
    let _ = stream.set_nodelay(true);
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(64);
    if let Ok(mut out) = audio_out().lock() {
        *out = Some(tx);
    }
    std::thread::Builder::new()
        .name("plugin-audio-out".into())
        .spawn(move || {
            for pkt in rx {
                if stream.write_all(&pkt).is_err() {
                    break; // helper gone: senders see the channel closed
                }
            }
        })
        .ok();
}

/// Send a channel's audio (stereo frames at `rate`) through its filters in
/// the plugin host. False if the helper can't take it now (no helper, or
/// it's behind): the caller uses the raw audio.
pub fn send_audio(id: u64, rate: u32, frames: impl Iterator<Item = (f32, f32)>) -> bool {
    let mut pkt = Vec::with_capacity(16 + 4096);
    pkt.extend_from_slice(&id.to_le_bytes());
    pkt.extend_from_slice(&0u32.to_le_bytes()); // frame count, filled below
    pkt.extend_from_slice(&rate.max(8_000).to_le_bytes());
    let mut n: u32 = 0;
    for (l, r) in frames {
        pkt.extend_from_slice(&l.to_le_bytes());
        pkt.extend_from_slice(&r.to_le_bytes());
        n += 1;
    }
    if n == 0 || n > 48_000 {
        return n == 0;
    }
    pkt[8..12].copy_from_slice(&n.to_le_bytes());
    let Ok(out) = audio_out().lock() else {
        return false;
    };
    out.as_ref().is_some_and(|tx| tx.try_send(pkt).is_ok())
}

fn read_audio(stream: std::net::TcpStream) {
    use std::io::Read;
    let _ = stream.set_nodelay(true);
    let mut r = BufReader::new(stream);
    let mut head = [0u8; 12];
    let mut samples: Vec<f32> = Vec::new();
    let mut raw: Vec<u8> = Vec::new();
    // Where each id's audio goes: a plugin source's mixer channel (by
    // name), or `None` for a channel's filtered audio.
    let mut names: HashMap<u64, Option<String>> = HashMap::new();
    while r.read_exact(&mut head).is_ok() {
        let id = u64::from_le_bytes(head[..8].try_into().unwrap_or_default());
        let frames = u32::from_le_bytes(head[8..].try_into().unwrap_or_default()) as usize;
        if frames > 48_000 {
            return; // corrupt stream
        }
        raw.resize(frames * 8, 0);
        if r.read_exact(&mut raw).is_err() {
            return;
        }
        samples.clear();
        samples.extend(
            raw.chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        );
        // Look the name up once per source (and note that it has audio).
        if !names.contains_key(&id) {
            let Ok(mut rt) = rt().lock() else { return };
            let Some(e) = rt.sources.get_mut(&id) else {
                continue;
            };
            match &e.create {
                HostCmd::Create { name, .. } => {
                    e.has_audio = true;
                    names.insert(id, Some(name.clone()));
                }
                HostCmd::CreateAudio { .. } => {
                    names.insert(id, None);
                }
                _ => {}
            }
        }
        match names.get(&id) {
            Some(Some(name)) => super::audio::push_plugin_audio(name, &samples),
            Some(None) => super::audio::push_fx_audio(id, &samples),
            None => {}
        }
    }
}

pub fn status() -> RuntimeStatus {
    rt().lock()
        .map(|rt| rt.status.clone())
        .unwrap_or(RuntimeStatus::Off)
}

/// Why a plugin source isn't showing, if it failed.
pub fn source_error(id: u64) -> Option<String> {
    let rt = rt().lock().ok()?;
    let id = rt.host(id);
    if let RuntimeStatus::Failed(e) = &rt.status {
        if rt.sources.contains_key(&id) {
            return Some(e.clone());
        }
    }
    rt.sources.get(&id).and_then(|e| e.error.clone())
}

/// Start rendering an OBS source; frames appear in the returned slot.
pub fn attach(
    id: u64,
    type_id: &str,
    name: &str,
    settings: serde_json::Value,
    showing: bool,
    filters: Vec<FilterSpec>,
) -> Arc<Mutex<CapturedFrame>> {
    let frame = Arc::new(Mutex::new(CapturedFrame::default()));
    let Ok(mut rt) = rt().lock() else {
        return frame;
    };
    // Started again without a stop: drop the old registration first.
    if rt.alias.contains_key(&id) {
        detach_locked(&mut rt, id);
    }
    // The same OBS source in another scene: share it.
    let existing = rt.sources.iter().find_map(|(&h, e)| match &e.create {
        HostCmd::Create {
            type_id: t,
            name: n,
            ..
        } if t == type_id && n == name => Some(h),
        _ => None,
    });
    if let Some(h) = existing {
        if h != id {
            rt.alias.insert(id, h);
            let Some(e) = rt.sources.get_mut(&h) else {
                return frame;
            };
            let was = e.showing();
            e.members.push((id, showing));
            // Same filters in the same order (imported from one OBS source).
            let pairs: Vec<(u64, u64)> = filters
                .iter()
                .zip(e.filters.iter())
                .filter(|(a, b)| a.type_id == b.type_id)
                .map(|(a, b)| (a.id, b.id))
                .collect();
            e.filter_alias.extend(pairs);
            let now = e.showing();
            if let HostCmd::Create { showing: s, .. } = &mut e.create {
                *s = now;
            }
            let frame = e.frame.clone();
            if now != was {
                send(
                    &mut rt,
                    &HostCmd::Show {
                        id: h,
                        showing: now,
                    },
                );
            }
            return frame;
        }
    }
    let create = HostCmd::Create {
        id,
        type_id: type_id.to_string(),
        name: name.to_string(),
        settings,
        showing,
    };
    rt.sources.insert(
        id,
        Entry {
            has_audio: false,
            create: create.clone(),
            filters: filters.clone(),
            sheets: HashMap::new(),
            frame: frame.clone(),
            ring: None,
            error: None,
            members: vec![(id, showing)],
            filter_alias: HashMap::new(),
            feed: None,
        },
    );
    rt.alias.insert(id, id);
    start_entry(&mut rt, id, &create, &filters);
    frame
}

/// Send a new entry's commands (or start the helper, which gets them all).
fn start_entry(rt: &mut Runtime, id: u64, create: &HostCmd, filters: &[FilterSpec]) {
    if rt.proc.is_some() {
        send(rt, create);
        for f in filters {
            send(rt, &f.add_cmd(id));
        }
    } else if !matches!(rt.status, RuntimeStatus::Failed(_)) || rt.crashes == 0 {
        spawn(rt);
    }
}

/// A scene or group with filters: OBS Next copies its image into
/// `feed_texture(id)`, the helper runs `filters` on it, and the result
/// arrives in the returned slot like a plugin source's frames.
pub fn attach_feed(
    id: u64,
    name: &str,
    (width, height): (u32, u32),
    showing: bool,
    filters: Vec<FilterSpec>,
) -> Arc<Mutex<CapturedFrame>> {
    let frame = Arc::new(Mutex::new(CapturedFrame::default()));
    let Ok(mut rt) = rt().lock() else {
        return frame;
    };
    if rt.alias.contains_key(&id) {
        detach_locked(&mut rt, id);
    }
    let create = HostCmd::CreateFeed {
        id,
        name: name.to_string(),
        width,
        height,
        showing,
    };
    rt.sources.insert(
        id,
        Entry {
            has_audio: false,
            create: create.clone(),
            filters: filters.clone(),
            sheets: HashMap::new(),
            frame: frame.clone(),
            ring: None,
            error: None,
            members: vec![(id, showing)],
            filter_alias: HashMap::new(),
            feed: None,
        },
    );
    rt.alias.insert(id, id);
    start_entry(&mut rt, id, &create, &filters);
    frame
}

/// A mixer channel with audio filters: its audio goes through `filters`
/// in the plugin host (`send_audio`) and comes back filtered
/// (`audio::push_fx_audio`).
pub fn attach_audio(id: u64, name: &str, filters: Vec<FilterSpec>) {
    attach_audio_feed(id, name, None, filters);
}

/// `program`: OBS Next's audio track for outputs (see `attach_program_audio`).
fn attach_audio_feed(id: u64, name: &str, program: Option<u8>, filters: Vec<FilterSpec>) {
    let Ok(mut rt) = rt().lock() else { return };
    if rt.alias.contains_key(&id) {
        detach_locked(&mut rt, id);
    }
    let create = HostCmd::CreateAudio {
        id,
        name: name.to_string(),
        program: program.is_some(),
        track: program.unwrap_or(0),
    };
    rt.sources.insert(
        id,
        Entry {
            has_audio: false,
            create: create.clone(),
            filters: filters.clone(),
            sheets: HashMap::new(),
            frame: Arc::new(Mutex::new(CapturedFrame::default())),
            ring: None,
            error: None,
            members: vec![(id, false)],
            filter_alias: HashMap::new(),
            feed: None,
        },
    );
    rt.alias.insert(id, id);
    start_entry(&mut rt, id, &create, &filters);
}

/// Where to copy a scene feed's image (once the helper has made it).
pub fn feed_texture(id: u64) -> Option<Arc<SharedTextures>> {
    let rt = rt().lock().ok()?;
    rt.sources.get(&rt.host(id))?.feed.clone()
}

/// Render only what's on screen: the helper skips hidden sources entirely.
pub fn set_showing(id: u64, showing: bool) {
    let Ok(mut rt) = rt().lock() else { return };
    let h = rt.host(id);
    let Some(e) = rt.sources.get_mut(&h) else {
        return;
    };
    for m in e.members.iter_mut().filter(|m| m.0 == id) {
        m.1 = showing;
    }
    // Shown while any scene item using it is on screen.
    let now = e.showing();
    match &mut e.create {
        HostCmd::Create { showing: s, .. } | HostCmd::CreateFeed { showing: s, .. } => *s = now,
        _ => {}
    }
    send(
        &mut rt,
        &HostCmd::Show {
            id: h,
            showing: now,
        },
    );
}

/// Ask for the settings UI of the OBS encoder `encoder`, laid out for
/// `settings`; read it with `encoder_sheet`. Starts the plugin host if it
/// isn't running. Returns false if it can't run.
pub fn request_encoder_properties(encoder: &str, settings: serde_json::Value) -> bool {
    let Ok(mut rt) = rt().lock() else {
        return false;
    };
    if rt.proc.is_none() {
        if matches!(rt.status, RuntimeStatus::Failed(_)) && rt.crashes > 0 {
            return false;
        }
        spawn(&mut rt);
    }
    if rt.proc.is_none() {
        return false;
    }
    let cmd = HostCmd::EncoderProperties {
        encoder: encoder.to_string(),
        settings,
    };
    send(&mut rt, &cmd);
    true
}

/// How long the filters of the audio feed `id` hold its audio, in ms
/// (measured in the plugin host).
pub fn audio_delay(id: u64) -> Option<f32> {
    rt().lock().ok()?.audio_delays.get(&id).copied()
}

/// The newest settings UI received for the OBS encoder `encoder`.
pub fn encoder_sheet(encoder: &str) -> Option<Sheet> {
    let rt = rt().lock().ok()?;
    match &rt.encoder_sheet {
        Some((id, sheet)) if id == encoder => Some(sheet.clone()),
        _ => None,
    }
}

/// Ask for the settings UI of a source (`filter: None`) or one of its filters;
/// read it with `sheet`.
pub fn request_properties(id: u64, filter: Option<u64>) {
    if let Ok(mut rt) = rt().lock() {
        let (id, filter) = match filter {
            Some(f) => {
                let (h, f) = rt.host_filter(id, f);
                (h, Some(f))
            }
            None => (rt.host(id), None),
        };
        send(&mut rt, &HostCmd::GetProperties { id, filter });
    }
}

pub fn sheet(id: u64, filter: Option<u64>) -> Option<Sheet> {
    let rt = rt().lock().ok()?;
    let e = rt.sources.get(&rt.host(id))?;
    e.sheets.get(&filter.map(|f| e.filter(f))).cloned()
}

pub fn press_button(id: u64, filter: Option<u64>, name: &str) {
    if let Ok(mut rt) = rt().lock() {
        let (id, filter) = match filter {
            Some(f) => {
                let (h, f) = rt.host_filter(id, f);
                (h, Some(f))
            }
            None => (rt.host(id), None),
        };
        send(
            &mut rt,
            &HostCmd::PressButton {
                id,
                filter,
                name: name.to_string(),
            },
        );
    }
}

pub fn add_filter(id: u64, spec: FilterSpec) {
    let Ok(mut rt) = rt().lock() else { return };
    let id = rt.host(id);
    let cmd = spec.add_cmd(id);
    if let Some(e) = rt.sources.get_mut(&id) {
        e.filters.push(spec);
    }
    send(&mut rt, &cmd);
}

pub fn remove_filter(id: u64, filter: u64) {
    let Ok(mut rt) = rt().lock() else { return };
    let (id, filter) = rt.host_filter(id, filter);
    if let Some(e) = rt.sources.get_mut(&id) {
        e.filters.retain(|f| f.id != filter);
        e.sheets.remove(&Some(filter));
    }
    send(&mut rt, &HostCmd::RemoveFilter { id, filter });
}

pub fn set_filter_enabled(id: u64, filter: u64, enabled: bool) {
    let Ok(mut rt) = rt().lock() else { return };
    let (id, filter) = rt.host_filter(id, filter);
    if let Some(f) = rt
        .sources
        .get_mut(&id)
        .and_then(|e| e.filters.iter_mut().find(|f| f.id == filter))
    {
        f.enabled = enabled;
    }
    send(
        &mut rt,
        &HostCmd::SetFilterEnabled {
            id,
            filter,
            enabled,
        },
    );
}

pub fn move_filter(id: u64, filter: u64, up: bool) {
    let Ok(mut rt) = rt().lock() else { return };
    let (id, filter) = rt.host_filter(id, filter);
    if let Some(e) = rt.sources.get_mut(&id) {
        if let Some(pos) = e.filters.iter().position(|f| f.id == filter) {
            let to = if up {
                pos.checked_sub(1)
            } else {
                (pos + 1 < e.filters.len()).then_some(pos + 1)
            };
            if let Some(to) = to {
                e.filters.swap(pos, to);
            }
        }
    }
    send(&mut rt, &HostCmd::MoveFilter { id, filter, up });
}

/// Mouse / keyboard input for an interactive source (browser…).
pub fn interact(id: u64, event: crate::plugin_protocol::InteractEvent) {
    if let Ok(mut rt) = rt().lock() {
        let id = rt.host(id);
        send(&mut rt, &HostCmd::Interact { id, event });
    }
}

/// Media sources: play/pause/restart/stop/next/previous.
pub fn media(id: u64, action: &str) {
    if let Ok(mut rt) = rt().lock() {
        let id = rt.host(id);
        send(
            &mut rt,
            &HostCmd::Media {
                id,
                action: action.to_string(),
            },
        );
    }
}

/// Bytes an output (`start_output`) has written so far.
pub fn output_bytes(id: u64) -> u64 {
    rt().lock()
        .ok()
        .and_then(|rt| rt.output_bytes.get(&id).copied())
        .unwrap_or(0)
}

/// Media sources: jump to `ms` from the start.
pub fn media_seek(id: u64, ms: i64) {
    if let Ok(mut rt) = rt().lock() {
        let id = rt.host(id);
        send(&mut rt, &HostCmd::MediaSeek { id, ms });
    }
}

/// A media source's (libobs `obs_media_state`, position ms, length ms),
/// asked from the helper (waits up to `timeout` for the answer). Call it
/// off the plugin-host reader thread.
pub fn media_status(id: u64, timeout: Duration) -> Option<(i32, i64, i64)> {
    let asked = std::time::Instant::now();
    let host = {
        let mut rt = rt().lock().ok()?;
        let host = rt.host(id);
        send(&mut rt, &HostCmd::MediaQuery { id: host });
        host
    };
    loop {
        if let Some((at, status)) = rt().lock().ok()?.media_status.get(&host) {
            if *at >= asked {
                return Some(*status);
            }
        }
        if asked.elapsed() >= timeout {
            return None;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

pub fn update_filter(id: u64, filter: u64, settings: serde_json::Value) {
    let Ok(mut rt) = rt().lock() else { return };
    let (id, filter) = rt.host_filter(id, filter);
    if let Some(f) = rt
        .sources
        .get_mut(&id)
        .and_then(|e| e.filters.iter_mut().find(|f| f.id == filter))
    {
        f.settings = settings.clone();
    }
    send(
        &mut rt,
        &HostCmd::UpdateFilter {
            id,
            filter,
            settings,
        },
    );
}

pub fn update(id: u64, settings: serde_json::Value) {
    let Ok(mut rt) = rt().lock() else { return };
    let id = rt.host(id);
    if let Some(e) = rt.sources.get_mut(&id) {
        if let HostCmd::Create { settings: s, .. } = &mut e.create {
            *s = settings.clone();
        }
    }
    send(&mut rt, &HostCmd::Update { id, settings });
}

pub fn detach(id: u64) {
    let Ok(mut rt) = rt().lock() else { return };
    detach_locked(&mut rt, id);
}

fn detach_locked(rt: &mut Runtime, id: u64) {
    let h = rt.host(id);
    rt.alias.remove(&id);
    let Some(e) = rt.sources.get_mut(&h) else {
        return;
    };
    e.members.retain(|m| m.0 != id);
    if !e.members.is_empty() {
        // Other scene items still use it: keep it, re-evaluate visibility.
        let now = e.showing();
        if let HostCmd::Create { showing: s, .. } = &mut e.create {
            *s = now;
        }
        send(
            rt,
            &HostCmd::Show {
                id: h,
                showing: now,
            },
        );
        return;
    }
    rt.sources.remove(&h);
    send(rt, &HostCmd::Destroy { id: h });
    if rt.sources.is_empty() {
        // Nothing left to render: free the helper (and its GPU memory).
        if let Some(p) = rt.proc.take() {
            drop(p.input); // the helper exits when its stdin closes
        }
        rt.status = RuntimeStatus::Off;
    }
}

fn send(rt: &mut Runtime, cmd: &HostCmd) {
    let Some(p) = rt.proc.as_mut() else { return };
    let Ok(line) = serde_json::to_string(cmd) else {
        return;
    };
    // A helper that exited: the reader thread notices and handles restarts.
    let _ = p.input.send(line);
}

fn spawn(rt: &mut Runtime) {
    let Some(dir) = rt.obs_dir.clone() else {
        rt.status = RuntimeStatus::Failed(
            "OBS Studio wasn't found — choose its folder in Settings → Plugins".into(),
        );
        return;
    };
    if !GPU_INTEROP.load(Ordering::Relaxed) {
        rt.status =
            RuntimeStatus::Failed("Plugin sources need GPU sharing (Direct3D 12 renderer)".into());
        return;
    }
    let mut cmd = match super::plugin_host::helper_command(&dir) {
        Ok(c) => c,
        Err(e) => {
            rt.status = RuntimeStatus::Failed(e);
            return;
        }
    };
    let (w, h) = super::video::canvas();
    // Exact rate (e.g. 60000/1001), so libobs ticks with the render loop.
    let (fps_num, fps_den) = super::video::fps_frac();
    if let Some(port) = audio_port() {
        cmd.arg("--audio-port").arg(port.to_string());
    }
    // libobs + plugin messages, like OBS Studio's own log.
    cmd.arg("--log").arg(super::plugin_host::log_path());
    cmd.arg("--serve")
        .arg("--canvas")
        .arg(format!("{w}x{h}"))
        .arg("--fps")
        .arg(format!("{fps_num}/{fps_den}"))
        // OBS encoders encode at libobs's rate (Settings → Audio).
        .arg("--sample-rate")
        .arg(super::audio_bus::output_rate().to_string())
        // How libobs scales the canvas for OBS encoders' outputs.
        .arg("--scale-type")
        .arg(super::video::downscale().obs_scale_type().to_string())
        // Colour space and range of OBS encoders' outputs.
        .arg("--color-space")
        .arg(super::video::color_space().obs_value().to_string())
        .arg("--color-range")
        .arg(super::video::color_range().obs_value().to_string());
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            rt.status = RuntimeStatus::Failed(format!("couldn't start the plugin host: {e}"));
            return;
        }
    };
    super::plugin_host::end_with_us(&child);
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        rt.status = RuntimeStatus::Failed("couldn't talk to the plugin host".into());
        return;
    };
    let process = process_handle(&child);
    rt.epoch += 1;
    let epoch = rt.epoch;

    let (input, lines) = std::sync::mpsc::channel::<String>();
    std::thread::Builder::new()
        .name("plugin-host-writer".into())
        .spawn(move || write_lines(stdin, lines))
        .ok();

    // Queue every source; the helper reads them once libobs is up.
    for (&id, e) in rt.sources.iter_mut() {
        e.ring = None;
        e.feed = None;
        e.error = None;
        let cmds = std::iter::once(e.create.clone()).chain(e.filters.iter().map(|f| f.add_cmd(id)));
        for cmd in cmds {
            if let Ok(line) = serde_json::to_string(&cmd) {
                let _ = input.send(line);
            }
        }
    }
    rt.proc = Some(Proc {
        child,
        input,
        epoch,
    });
    rt.status = RuntimeStatus::Starting;

    std::thread::Builder::new()
        .name("plugin-host-reader".into())
        .spawn(move || read_events(stdout, process, epoch))
        .ok();
}

/// The helper's stdin: lines in order, flushed once the queue is empty.
/// Ends (closing stdin) when the `Proc` is dropped or the helper is gone.
fn write_lines(stdin: ChildStdin, lines: std::sync::mpsc::Receiver<String>) {
    let mut out = std::io::BufWriter::new(stdin);
    while let Ok(line) = lines.recv() {
        if writeln!(out, "{line}").is_err() {
            return;
        }
        // More waiting: write them together.
        while let Ok(line) = lines.try_recv() {
            if writeln!(out, "{line}").is_err() {
                return;
            }
        }
        if out.flush().is_err() {
            return;
        }
    }
}

fn read_events(stdout: std::process::ChildStdout, process: isize, epoch: u64) {
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        if !line.starts_with('{') {
            continue; // stray plugin output
        }
        let Ok(event) = serde_json::from_str::<HostEvent>(&line) else {
            continue;
        };
        let Ok(mut rt) = rt().lock() else { return };
        if rt.epoch != epoch {
            return;
        }
        handle_event(&mut rt, event, process);
    }

    // The helper exited (or crashed).
    let restart = {
        let Ok(mut rt) = rt().lock() else { return };
        if rt.epoch != epoch {
            return;
        }
        let exit = rt.proc.take().map(|mut p| {
            let _ = p.child.kill();
            p.child.wait().ok()
        });
        rt.feeds = None;
        for e in rt.sources.values_mut() {
            e.ring = None;
            e.feed = None;
            if let Ok(mut f) = e.frame.lock() {
                f.shared = None;
            }
        }
        outputs_lost(&mut rt, "the plugin host stopped");
        if rt.sources.is_empty() {
            rt.status = RuntimeStatus::Off;
            false
        } else {
            rt.crashes += 1;
            let failed_already = matches!(rt.status, RuntimeStatus::Failed(_));
            if !failed_already {
                rt.status = RuntimeStatus::Failed(match exit.flatten() {
                    Some(code) => format!("the plugin host stopped ({code})"),
                    None => "the plugin host stopped".into(),
                });
            }
            !failed_already && rt.crashes <= MAX_RESTARTS
        }
    };
    if restart {
        std::thread::sleep(Duration::from_secs(1));
        if let Ok(mut rt) = rt().lock() {
            if rt.epoch == epoch && rt.proc.is_none() && !rt.sources.is_empty() {
                spawn(&mut rt);
            }
        }
    }
}

fn handle_event(rt: &mut Runtime, event: HostEvent, process: isize) {
    match event {
        HostEvent::Ready { obs_version } => {
            rt.status = RuntimeStatus::Running { obs_version };
            rt.crashes = 0;
        }
        HostEvent::Fatal { message } => {
            rt.status = RuntimeStatus::Failed(message);
        }
        HostEvent::Properties {
            id,
            filter,
            props,
            settings,
        } => {
            if let Some(e) = rt.sources.get_mut(&id) {
                let revision = e.sheets.get(&filter).map(|s| s.revision + 1).unwrap_or(1);
                e.sheets.insert(
                    filter,
                    Sheet {
                        props,
                        settings,
                        revision,
                    },
                );
            }
        }
        HostEvent::TransitionFeeds {
            width,
            height,
            handles,
        } => {
            let mut ours = Vec::with_capacity(handles.len());
            for h in handles {
                match duplicate_handle(process, h) {
                    Some(d) => ours.push(d),
                    None => {
                        drop(SharedTextures {
                            generation: 0,
                            width,
                            height,
                            handles: ours,
                        });
                        rt.feeds = None;
                        return;
                    }
                }
            }
            rt.feeds = (ours.len() == 2).then(|| {
                Arc::new(SharedTextures {
                    generation: GENERATION.fetch_add(1, Ordering::Relaxed),
                    width,
                    height,
                    handles: ours,
                })
            });
        }
        HostEvent::FeedTexture {
            id,
            width,
            height,
            handle,
        } => {
            let Some(e) = rt.sources.get_mut(&id) else {
                return;
            };
            e.feed = duplicate_handle(process, handle).map(|h| {
                Arc::new(SharedTextures {
                    generation: GENERATION.fetch_add(1, Ordering::Relaxed),
                    width,
                    height,
                    handles: vec![h],
                })
            });
            if e.feed.is_none() {
                e.error = Some("couldn't share the scene's GPU texture".into());
            }
        }
        HostEvent::AudioDelay { id, ms } => {
            rt.audio_delays.insert(id, ms);
        }
        HostEvent::EncoderProperties {
            encoder,
            props,
            settings,
        } => {
            let revision = rt.encoder_sheet.as_ref().map_or(0, |(_, s)| s.revision) + 1;
            rt.encoder_sheet = Some((
                encoder,
                Sheet {
                    props,
                    settings,
                    revision,
                },
            ));
        }
        HostEvent::OutputState { id, state } => {
            if matches!(state, OutputState::Stopped { .. }) {
                rt.outputs.retain(|&o| o != id);
            }
            rt.output_events.push((id, state));
        }
        HostEvent::TransitionEnded { id, run } => {
            if !rt.transitions_ended.contains(&(id, run)) {
                rt.transitions_ended.push((id, run));
            }
        }
        HostEvent::OutputBytes { id, bytes } => {
            rt.output_bytes.insert(id, bytes);
        }
        HostEvent::MediaStatus {
            id,
            state,
            time_ms,
            duration_ms,
        } => {
            rt.media_status
                .insert(id, (std::time::Instant::now(), (state, time_ms, duration_ms)));
        }
        HostEvent::SettingsFixed { id, settings } => {
            let Some(e) = rt.sources.get_mut(&id) else {
                return;
            };
            // A restarted helper gets the corrected settings too.
            if let (HostCmd::Create { settings: s, .. }, Some(patch)) =
                (&mut e.create, settings.as_object())
            {
                if let Some(s) = s.as_object_mut() {
                    s.extend(patch.clone());
                }
            }
            let mut items: Vec<u64> = e.members.iter().map(|(m, _)| *m).collect();
            if !items.contains(&id) {
                items.push(id);
            }
            rt.settings_fixed.push((items, settings));
        }
        HostEvent::SourceError { id, message } => {
            if let Some(e) = rt.sources.get_mut(&id) {
                e.error = Some(message);
            }
        }
        HostEvent::Ring {
            id,
            ring,
            width,
            height,
            handles,
        } => {
            let Some(e) = rt.sources.get_mut(&id) else {
                return;
            };
            let mut ours = Vec::with_capacity(handles.len());
            for h in handles {
                match duplicate_handle(process, h) {
                    Some(d) => ours.push(d),
                    None => {
                        // SharedTextures closes whatever we did duplicate.
                        drop(SharedTextures {
                            generation: 0,
                            width,
                            height,
                            handles: ours,
                        });
                        e.error = Some("couldn't share the plugin's GPU textures".into());
                        e.ring = None;
                        return;
                    }
                }
            }
            e.error = None;
            e.ring = Some((
                ring,
                Arc::new(SharedTextures {
                    generation: GENERATION.fetch_add(1, Ordering::Relaxed),
                    width,
                    height,
                    handles: ours,
                }),
            ));
        }
        HostEvent::Frame { id, ring, slot } => {
            let Some(e) = rt.sources.get(&id) else { return };
            let Some((serial, shared)) = &e.ring else {
                return;
            };
            if *serial != ring || !GPU_INTEROP.load(Ordering::Relaxed) {
                return;
            }
            if let Ok(mut f) = e.frame.lock() {
                // OBS Next's own window capture is feeding this source.
                if f.native {
                    return;
                }
                f.times.clear();
                f.data.clear();
                f.width = shared.width;
                f.height = shared.height;
                f.shared = Some(shared.clone());
                f.slot = slot;
                f.seq = f.seq.wrapping_add(1);
            }
            let ns = epoch().elapsed().as_nanos() as u64;
            LAST_FRAME_NS.store(ns.max(1), Ordering::Relaxed);
        }
    }
}

#[cfg(windows)]
fn process_handle(child: &Child) -> isize {
    use std::os::windows::io::AsRawHandle;
    child.as_raw_handle() as isize
}

#[cfg(not(windows))]
fn process_handle(_child: &Child) -> isize {
    0
}

/// Copy an NT handle from the helper process into ours.
#[cfg(windows)]
fn duplicate_handle(process: isize, handle: isize) -> Option<isize> {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        fn DuplicateHandle(
            source_process: *mut c_void,
            source: *mut c_void,
            target_process: *mut c_void,
            target: *mut *mut c_void,
            access: u32,
            inherit: i32,
            options: u32,
        ) -> i32;
        fn GetCurrentProcess() -> *mut c_void;
    }
    const DUPLICATE_SAME_ACCESS: u32 = 2;
    let mut out: *mut c_void = std::ptr::null_mut();
    let ok = unsafe {
        DuplicateHandle(
            process as *mut c_void,
            handle as *mut c_void,
            GetCurrentProcess(),
            &mut out,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    (ok != 0 && !out.is_null()).then_some(out as isize)
}

#[cfg(not(windows))]
fn duplicate_handle(_process: isize, _handle: isize) -> Option<isize> {
    None
}
