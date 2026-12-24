//! FFmpeg-backed encoding.
//!
//! The Program canvas is converted to NV12 on the GPU, read back, and piped
//! into an `ffmpeg` process; the mixer's audio (48 kHz stereo f32) goes over a
//! local TCP socket as a second input. FFmpeg encodes and delivers:
//! - **Shared** outputs started together get ONE ffmpeg process (one encode),
//!   fanned out with FFmpeg's `tee` muxer — exactly what "Shared encoder" means.
//! - **Independent** outputs each get their own process (own bitrate / codec).
//!
//! Frames are paced to a constant frame rate per session: if the UI renders
//! late, the last frame is repeated; if ffmpeg falls behind, frames are dropped
//! (counted) rather than stalling the UI.
//!
//! A/V sync: a session's clock starts when FFmpeg reads its first video frame,
//! and audio is subscribed at that same moment, so both start together.
//!
//! **Hardware path** (NVENC / AMF / QSV presets on Windows): frames never leave
//! the GPU. The canvas is copied into a ring shared with a D3D11 device, the
//! GPU converts and Media Foundation's hardware encoder encodes it
//! (`mf_encoder`); FFmpeg only muxes the compressed H.264 (`-c:v copy`). If the
//! hardware path can't start, the session falls back to the NV12 path.

use super::audio_bus::{AudioBlock, AudioBus, SAMPLE_RATE};
use super::capture::SharedTextures;
use super::encode::{is_av1, is_hevc, EncoderMode};
use super::mf_encoder::{self, HwVideo};
use super::output::{Output, OutputSink, RecFormat};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Hide what follows the host in any stream address in `text`, which is
/// where stream keys are (`rtmp://host/app/KEY`, `srt://host?streamid=KEY`):
/// FFmpeg names the address in its errors ("rtmp://…/KEY: I/O error").
pub(crate) fn redact_urls(text: &str) -> String {
    const SCHEMES: [&str; 8] = [
        "rtmp://", "rtmps://", "rtmpt://", "srt://", "rist://", "http://", "https://", "udp://",
    ];
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let Some((at, scheme)) = SCHEMES
            .iter()
            .filter_map(|s| lower[i..].find(s).map(|p| (i + p, s.len())))
            .min_by_key(|&(p, _)| p)
        else {
            out.push_str(&text[i..]);
            break;
        };
        // The address runs to whitespace, a quote, or ": " (FFmpeg's error
        // separator).
        let rest = &text[at..];
        let mut end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))
            .unwrap_or(rest.len());
        if let Some(colon) = rest[..end].rfind(':') {
            if colon > scheme && rest[colon + 1..].starts_with(' ') {
                end = colon;
            }
        }
        if let Some(colon) = rest[..end].strip_suffix(':') {
            end = colon.len();
        }
        let url = &rest[..end];
        let host_end = url[scheme..]
            .find(['/', '?', '#'])
            .map_or(url.len(), |p| scheme + p);
        out.push_str(&text[i..at]);
        out.push_str(&url[..host_end]);
        if host_end < url.len() {
            out.push_str("/<hidden>");
        }
        i = at + end;
    }
    out
}

/// Built-in encoder sessions' log, `%APPDATA%\\OBS-Next\\encoder.log`
/// (started fresh each run): FFmpeg's warnings and errors, and the audio
/// link. Stream keys are left out (addresses are cut after the host).
pub(crate) fn encoder_log(line: &str) {
    let line = redact_urls(line);
    use std::sync::OnceLock;
    static FILE: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    let file = FILE.get_or_init(|| {
        let dir = std::path::PathBuf::from(std::env::var_os("APPDATA")?).join("OBS-Next");
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::File::create(dir.join("encoder.log"))
            .ok()
            .map(Mutex::new)
    });
    let Some(Ok(mut f)) = file.as_ref().map(|f| f.lock()) else {
        return;
    };
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let _ = writeln!(f, "[{t:.3}] {line}");
}

/// Frame rate as FFmpeg writes it ("30", "30000/1001").
fn rate_arg() -> String {
    let (n, d) = super::video::fps_frac();
    if d == 1 {
        n.to_string()
    } else {
        format!("{n}/{d}")
    }
}

/// What a session belongs to, so Stop Streaming doesn't end a recording.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SessionKind {
    Stream,
    Record,
    /// Replay buffer: FFmpeg writes short segments into a temporary folder,
    /// overwriting the oldest; saving joins the newest ones into a file.
    Replay,
}

/// A running replay buffer's segments (see `SessionKind::Replay`).
#[derive(Clone)]
pub(crate) struct ReplayRing {
    /// Temporary folder with the segments ("seg_000.ts"…).
    pub(crate) dir: std::path::PathBuf,
    /// Seconds to keep, and each segment's length (the keyframe interval).
    seconds: u32,
    segment_sec: u32,
    /// Where saved replays go, and the output's name (for messages).
    folder: String,
    name: String,
    /// Saved files are "<prefix> <date>.mkv".
    pub(crate) prefix: String,
}

impl ReplayRing {
    /// Segments kept on disk: enough for `seconds`, plus the one being
    /// written and a spare so saving never reads one being overwritten.
    fn wrap(&self) -> u32 {
        self.seconds.div_ceil(self.segment_sec.max(1)) + 3
    }

    /// FFmpeg output options writing the segments: (muxer, target, options
    /// that go before `-f`).
    pub(crate) fn segment_output(&self) -> (&'static str, String, Vec<String>) {
        (
            "segment",
            self.dir.join("seg_%03d.ts").display().to_string(),
            vec![
                "-segment_format".into(),
                "mpegts".into(),
                "-segment_time".into(),
                self.segment_sec.to_string(),
                "-segment_wrap".into(),
                self.wrap().to_string(),
            ],
        )
    }
}

pub type Frame = Arc<Vec<u8>>;

struct Session {
    kind: SessionKind,
    /// Names of the outputs this process serves (names survive settings edits).
    outputs: Vec<String>,
    child: Child,
    /// Raw NV12 frames (software / fallback path).
    tx: Option<SyncSender<Frame>>,
    /// Ring-slot indices for the hardware encoder (zero-copy path).
    hw_tx: Option<SyncSender<usize>>,
    /// Set by the writer when FFmpeg consumed the first frame.
    started: Arc<Mutex<Option<Instant>>>,
    /// Tells the audio writer to finish.
    audio_stop: Arc<AtomicBool>,
    sent: u64,
    dropped: u64,
    /// Last few lines ffmpeg wrote to stderr, for error messages.
    log: Arc<Mutex<Vec<String>>>,
    /// Bytes FFmpeg has written out (its `-progress` `total_size`).
    bytes: Arc<std::sync::atomic::AtomicU64>,
    /// Replay buffer sessions: their segments.
    replay: Option<ReplayRing>,
    /// Recordings: the files written (none known when splitting).
    files: Vec<RecFile>,
    /// When FFmpeg was started (how long a dropped stream had run).
    spawned: Instant,
    /// Adaptive bitrate (GPU streams that asked for it).
    adapt: Option<Adapt>,
    /// Stream delay: its delayed destinations (they keep sending what they
    /// hold after the session stops).
    relays: Vec<super::stream_delay::Relay>,
}

/// Adaptive bitrate for one GPU stream: frames dropped because the
/// connection can't keep up lower the encoder's bitrate; calm brings it back.
struct Adapt {
    /// What the encoder follows (kbps), and the output's own bitrate.
    rate: Arc<std::sync::atomic::AtomicU32>,
    base: u32,
    /// Last look: when, and the frame counters then.
    at: Instant,
    sent: u64,
    dropped: u64,
    /// No drops since (raise again after a while).
    calm_since: Instant,
}

/// How often adaptive bitrate looks, and how long it must be calm to raise.
const ADAPT_EVERY: Duration = Duration::from_secs(2);
const ADAPT_CALM: Duration = Duration::from_secs(10);
/// Lowest it goes, as a share of the output's bitrate.
const ADAPT_FLOOR: f32 = 0.4;

/// A recording file a session writes.
#[derive(Clone, Debug)]
struct RecFile {
    output: String,
    path: String,
    remux: bool,
    /// The format's `-movflags` (kept when parts are joined).
    movflags: Option<&'static str>,
}

/// What finishing a recording (stop) does once FFmpeg has exited.
struct Finish {
    /// Recording processes still writing (stopped or paused parts).
    children: Vec<Child>,
    /// Files in order; one output's several files (pauses) are joined.
    files: Vec<RecFile>,
    /// Split recordings with MP4 copies: their folders, scanned for files
    /// made since `since`.
    scan: Vec<String>,
    since: std::time::SystemTime,
}

/// A session that ended by itself (crash, disconnect, bad key…).
pub struct SessionEnded {
    pub kind: SessionKind,
    pub outputs: Vec<String>,
    pub message: String,
    /// How long it ran.
    pub ran: Duration,
}

pub struct EncodeManager {
    sessions: Vec<Session>,
    last_frame: Option<Frame>,
    audio: Arc<AudioBus>,
    /// GPU the compositor runs on (DX12 only); the hardware encoder must use it.
    adapter_luid: Option<(u32, i32)>,
    /// Shared D3D11 device / video processor / canvas ring, created on demand.
    hw: Option<Arc<HwVideo>>,
    /// Why hardware encoding is unavailable (so we don't retry every start).
    hw_error: Option<String>,
    /// Finished replay saves: the file, or why it failed.
    replay_saves: Arc<Mutex<Vec<Result<String, String>>>>,
    /// Paused recording: the parts written so far (FFmpeg finishing them).
    paused: Vec<(Child, Vec<RecFile>)>,
    /// Split recordings with MP4 copies (folders), and when recording began.
    record_scan: Vec<String>,
    record_since: Option<std::time::SystemTime>,
    /// Bytes written by sessions that already ended (paused or split
    /// recording parts), per kind, until that kind is stopped.
    carried_bytes: Vec<(SessionKind, u64)>,
}

/// Sessions to start, prepared by `EncodeManager::plan_start`.
pub struct StartPlan {
    kind: SessionKind,
    groups: Vec<(Vec<Output>, Option<Arc<HwVideo>>)>,
    audio: Arc<AudioBus>,
}

/// Sessions started from a `StartPlan`, for `finish_start` / `finish_split`.
pub struct Spawned {
    kind: SessionKind,
    done: Vec<(Vec<Output>, Result<Session, String>)>,
}

impl StartPlan {
    /// Start FFmpeg (and the GPU encoder) for each group. Slow (~0.1 s):
    /// done without holding the manager, so the render thread keeps
    /// feeding the running sessions meanwhile.
    pub fn spawn(self) -> Spawned {
        let kind = self.kind;
        let done = self
            .groups
            .into_iter()
            .map(|(group, hw)| {
                let refs: Vec<&Output> = group.iter().collect();
                let attempt = match hw {
                    Some(hw) => match spawn_session(kind, &refs, &self.audio, Some(hw)) {
                        Ok(s) => Ok(s),
                        Err(e) => {
                            eprintln!(
                                "hardware encoder failed ({e}); falling back to FFmpeg encoding"
                            );
                            encoder_log(&format!(
                                "hardware encoder failed ({e}); falling back to FFmpeg encoding"
                            ));
                            spawn_session(kind, &refs, &self.audio, None)
                        }
                    },
                    None => spawn_session(kind, &refs, &self.audio, None),
                };
                (group, attempt)
            })
            .collect();
        Spawned { kind, done }
    }
}

impl EncodeManager {
    pub fn new(audio: Arc<AudioBus>) -> Self {
        Self {
            sessions: Vec::new(),
            last_frame: None,
            audio,
            adapter_luid: None,
            hw: None,
            hw_error: None,
            replay_saves: Arc::new(Mutex::new(Vec::new())),
            paused: Vec::new(),
            record_scan: Vec::new(),
            record_since: None,
            carried_bytes: Vec::new(),
        }
    }

    /// Bytes the outputs of `kind` have written since they started
    /// (obs-websocket `outputBytes`): running sessions, plus the paused /
    /// split parts before them.
    pub fn output_bytes(&self, kind: SessionKind) -> u64 {
        let carried: u64 = self
            .carried_bytes
            .iter()
            .filter(|(k, _)| *k == kind)
            .map(|(_, b)| b)
            .sum();
        carried
            + self
                .sessions
                .iter()
                .filter(|s| s.kind == kind)
                .map(|s| s.bytes.load(Ordering::Relaxed))
                .sum::<u64>()
    }

    fn carry_bytes(&mut self, kind: SessionKind, bytes: u64) {
        self.carried_bytes.push((kind, bytes));
    }

    /// Pause recording: the files so far are finished (FFmpeg exits);
    /// `start` again resumes into new parts, joined into one file on stop.
    pub fn pause(&mut self, kind: SessionKind) {
        for (child, files) in self.end_sessions(kind) {
            self.paused.push((child, files));
        }
    }

    /// Save the running replay buffer's last seconds to a file (in the
    /// background; the result comes from `take_replay_saves`).
    pub fn save_replay(&mut self) -> Result<(), String> {
        let ring = self
            .sessions
            .iter()
            .find_map(|s| s.replay.clone())
            .ok_or("The replay buffer isn't running")?;
        self.save_replay_ring(ring)
    }

    /// Save a replay ring's last seconds (also the vertical canvas's,
    /// which run outside these sessions); results as for `save_replay`.
    pub(crate) fn save_replay_ring(&self, ring: ReplayRing) -> Result<(), String> {
        let results = self.replay_saves.clone();
        std::thread::Builder::new()
            .name("replay-save".into())
            .spawn(move || {
                let r = save_replay_file(&ring);
                match &r {
                    Ok(path) => encoder_log(&format!("{}: replay saved to {path}", ring.name)),
                    Err(e) => encoder_log(&format!("{}: replay not saved: {e}", ring.name)),
                }
                if let Ok(mut v) = results.lock() {
                    v.push(r);
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Replay saves finished since the last call.
    pub fn take_replay_saves(&self) -> Vec<Result<String, String>> {
        self.replay_saves
            .lock()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default()
    }

    pub fn set_adapter_luid(&mut self, luid: Option<(u32, i32)>) {
        self.adapter_luid = luid;
    }

    /// Whether any session needs NV12 frames read back to the CPU.
    pub fn needs_cpu_frames(&self) -> bool {
        self.sessions.iter().any(|s| s.tx.is_some())
    }

    /// The ring the compositor should copy Program into (hardware sessions).
    pub fn hw_ring(&self) -> Option<Arc<SharedTextures>> {
        if self.sessions.iter().any(|s| s.hw_tx.is_some()) {
            self.hw.as_ref().map(|h| h.ring.clone())
        } else {
            None
        }
    }

    /// A ring slot finished rendering: hand it to every hardware session.
    pub fn push_hw_frame(&mut self, slot: usize) {
        for s in &mut self.sessions {
            if let Some(tx) = &s.hw_tx {
                match tx.try_send(slot) {
                    Ok(()) => s.sent += 1,
                    Err(TrySendError::Full(_)) => s.dropped += 1,
                    Err(TrySendError::Disconnected(_)) => {}
                }
            }
        }
    }

    fn ensure_hw(&mut self) -> Option<Arc<HwVideo>> {
        if self.hw.is_none() && self.hw_error.is_none() {
            let created = match self.adapter_luid {
                Some(luid) => {
                    let v = super::video::current();
                    HwVideo::new(
                        luid,
                        (v.base_w, v.base_h),
                        (v.out_w, v.out_h),
                        (v.fps_num, v.fps_den),
                    )
                }
                None => Err("GPU interop unavailable (not running on DX12)".into()),
            };
            match created {
                Ok(hw) => self.hw = Some(Arc::new(hw)),
                Err(e) => {
                    eprintln!("hardware encoding unavailable: {e}");
                    encoder_log(&format!("hardware encoding unavailable: {e}"));
                    self.hw_error = Some(e);
                }
            }
        }
        self.hw.clone()
    }

    /// Video settings changed: the hardware encoder's ring and converter
    /// are made again (at the new sizes) by the next session.
    pub fn reset_hw(&mut self) {
        self.hw = None;
        self.hw_error = None;
    }

    /// GPU readback is only needed while something is encoding.
    pub fn is_active(&self) -> bool {
        !self.sessions.is_empty()
    }

    pub fn is_running(&self, kind: SessionKind) -> bool {
        self.sessions.iter().any(|s| s.kind == kind)
    }

    pub fn dropped_frames(&self) -> u64 {
        self.sessions.iter().map(|s| s.dropped).sum()
    }

    /// Adaptive bitrate: per GPU stream, more than 2% of frames dropped in
    /// the last look → bitrate down a quarter (not below 40%); calm for
    /// 10 s → back up a tenth, up to the output's bitrate.
    fn adapt_bitrates(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;
        for s in &mut self.sessions {
            let Some(a) = s.adapt.as_mut() else { continue };
            if a.at.elapsed() < ADAPT_EVERY {
                continue;
            }
            let (ds, dd) = (
                s.sent.saturating_sub(a.sent),
                s.dropped.saturating_sub(a.dropped),
            );
            a.at = Instant::now();
            a.sent = s.sent;
            a.dropped = s.dropped;
            let now = a.rate.load(Relaxed);
            let floor = (a.base as f32 * ADAPT_FLOOR) as u32;
            let next = if ds + dd > 0 && dd * 100 > (ds + dd) * 2 {
                a.calm_since = Instant::now();
                (now * 3 / 4).max(floor)
            } else if dd == 0 && now < a.base && a.calm_since.elapsed() >= ADAPT_CALM {
                a.calm_since = Instant::now();
                (now + a.base / 10).min(a.base)
            } else {
                if dd > 0 {
                    a.calm_since = Instant::now();
                }
                now
            };
            if next != now {
                a.rate.store(next, Relaxed);
                note(format!(
                    "{}: bitrate {} to {next} kbps ({})",
                    s.outputs.join(", "),
                    if next < now { "lowered" } else { "raised" },
                    if next < now {
                        "the connection can't keep up"
                    } else {
                        "the connection is keeping up again"
                    }
                ));
            }
        }
    }

    /// Frames handed to the encoders of `kind` so far, and frames dropped
    /// because an encoder (or the connection behind it) was behind.
    pub fn frame_counts(&self, kind: SessionKind) -> (u64, u64) {
        self.sessions
            .iter()
            .filter(|s| s.kind == kind)
            .fold((0, 0), |(a, b), s| (a + s.sent, b + s.dropped))
    }

    /// Start encoding for `outputs`, first step, with the manager: the encoder groups and
    /// their GPU encoder. `StartPlan::spawn` then starts FFmpeg without the
    /// manager (see `Engine::start_encoding`), and `finish_start` adds the
    /// sessions.
    pub fn plan_start(&mut self, kind: SessionKind, outputs: &[&Output]) -> StartPlan {
        // A fresh start (not a resume after pause or a split): count anew.
        if !self.sessions.iter().any(|s| s.kind == kind)
            && (kind != SessionKind::Record || self.paused.is_empty())
        {
            self.carried_bytes.retain(|(k, _)| *k != kind);
        }
        let (shared, independent): (Vec<&Output>, Vec<&Output>) = outputs
            .iter()
            .copied()
            .partition(|o| o.encoder.mode == EncoderMode::Shared);

        let mut groups: Vec<Vec<&Output>> = Vec::new();
        if !shared.is_empty() {
            groups.push(shared);
        }
        groups.extend(independent.into_iter().map(|o| vec![o]));

        let groups = groups
            .into_iter()
            .map(|group| {
                // Hardware presets try the zero-copy path first, then fall
                // back. AV1 goes through FFmpeg's encoders (no Media
                // Foundation path).
                let wants_hw =
                    group[0].encoder.codec != "x264" && !is_av1(&group[0].encoder.codec);
                let hw = if wants_hw { self.ensure_hw() } else { None };
                (group.into_iter().cloned().collect(), hw)
            })
            .collect();
        StartPlan {
            kind,
            groups,
            audio: self.audio.clone(),
        }
    }

    /// Last step of `start`: the sessions that started join the manager.
    pub fn finish_start(&mut self, spawned: Spawned) -> Vec<(String, Result<(), String>)> {
        let kind = spawned.kind;
        let mut results = Vec::new();
        for (group, attempt) in spawned.done {
            let names: Vec<String> = group.iter().map(|o| o.name.clone()).collect();
            match attempt {
                Ok(session) => {
                    for n in &names {
                        results.push((n.clone(), Ok(())));
                    }
                    if kind == SessionKind::Record {
                        self.record_since
                            .get_or_insert_with(std::time::SystemTime::now);
                        // Split files have names FFmpeg picks: found later.
                        for o in group.iter().filter(|o| {
                            o.remux_mp4 && o.split_minutes > 0 && o.file_format() == RecFormat::Mkv
                        }) {
                            if let OutputSink::File { path } = &o.sink {
                                let folder = recordings_folder(path);
                                if !self.record_scan.contains(&folder) {
                                    self.record_scan.push(folder);
                                }
                            }
                        }
                    }
                    self.sessions.push(session);
                    self.audio.start();
                }
                Err(e) => {
                    for n in &names {
                        results.push((n.clone(), Err(e.clone())));
                    }
                }
            }
        }
        results
    }

    /// Stop every session of `kind`. FFmpeg finalizes files in the
    /// background; recordings are then joined (pauses) and copied to MP4
    /// if asked (see `take_recording_notes`).
    pub fn stop(&mut self, kind: SessionKind) {
        let ended = self.end_sessions(kind);
        self.carried_bytes.retain(|(k, _)| *k != kind);
        if kind != SessionKind::Record {
            for (mut child, _) in ended {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            return;
        }
        let mut finish = Finish {
            children: Vec::new(),
            files: Vec::new(),
            scan: std::mem::take(&mut self.record_scan),
            since: self
                .record_since
                .take()
                .unwrap_or_else(std::time::SystemTime::now),
        };
        for (child, files) in std::mem::take(&mut self.paused).into_iter().chain(ended) {
            finish.children.push(child);
            finish.files.extend(files);
        }
        std::thread::Builder::new()
            .name("recording-finish".into())
            .spawn(move || finish_recording(finish))
            .ok();
    }

    /// Manual file split: each recording continues in a new file. The new
    /// FFmpeg starts before the old one finishes, so nothing is lost in
    /// between. If a new one can't start, recording carries on in the old
    /// files.
    ///
    /// First step of a split: what to start (None: nothing is recording).
    /// The old files keep recording until `finish_split`.
    pub fn plan_split(&mut self, outputs: &[&Output]) -> Result<Option<StartPlan>, String> {
        if !self.paused.is_empty() {
            return Err("recording is paused".into());
        }
        if !self.sessions.iter().any(|s| s.kind == SessionKind::Record) {
            return Ok(None);
        }
        Ok(Some(self.plan_start(SessionKind::Record, outputs)))
    }

    /// Last step of a split: the new files take over and the old ones are
    /// finished; if any new one didn't start, they're dropped and the old
    /// ones carry on.
    pub fn finish_split(&mut self, spawned: Spawned) -> Result<usize, String> {
        if let Some(e) = spawned.done.iter().find_map(|(_, r)| r.as_ref().err()) {
            let e = e.clone();
            for (_, r) in spawned.done {
                let Ok(mut s) = r else { continue };
                s.tx = None;
                s.hw_tx = None;
                s.audio_stop.store(true, Ordering::SeqCst);
                let _ = s.child.kill();
                let files: Vec<String> = s.files.iter().map(|f| f.path.clone()).collect();
                let mut child = s.child;
                std::thread::spawn(move || {
                    let _ = child.wait();
                    for f in files {
                        let _ = std::fs::remove_file(f);
                    }
                });
            }
            return Err(e);
        }
        let (old, keep): (Vec<Session>, Vec<Session>) = self
            .sessions
            .drain(..)
            .partition(|s| s.kind == SessionKind::Record);
        self.sessions = keep;
        self.finish_start(spawned);
        let n = old.len();
        let mut finish = Finish {
            children: Vec::new(),
            files: Vec::new(),
            scan: Vec::new(),
            since: std::time::SystemTime::now(),
        };
        for mut s in old {
            s.tx = None;
            s.hw_tx = None;
            s.audio_stop.store(true, Ordering::SeqCst);
            self.carried_bytes
                .push((SessionKind::Record, s.bytes.load(Ordering::Relaxed)));
            finish.children.push(s.child);
            finish.files.extend(s.files);
        }
        std::thread::Builder::new()
            .name("recording-finish".into())
            .spawn(move || finish_recording(finish))
            .ok();
        Ok(n)
    }

    /// Close the sessions of `kind` (FFmpeg flushes and exits by itself);
    /// their processes and recording files.
    fn end_sessions(&mut self, kind: SessionKind) -> Vec<(Child, Vec<RecFile>)> {
        let (stopping, keep): (Vec<Session>, Vec<Session>) =
            self.sessions.drain(..).partition(|s| s.kind == kind);
        self.sessions = keep;
        let mut out = Vec::new();
        for s in &stopping {
            let b = s.bytes.load(Ordering::Relaxed);
            self.carry_bytes(kind, b);
        }
        for mut s in stopping {
            // Closing the frame channel ends the writer thread, which closes
            // ffmpeg's stdin → ffmpeg flushes and exits cleanly.
            s.tx = None;
            s.hw_tx = None; // encoder drains, then closes FFmpeg's input
            s.audio_stop.store(true, Ordering::SeqCst);
            if let Some(r) = s.replay.take() {
                let mut child = s.child;
                std::thread::spawn(move || {
                    let _ = child.wait();
                    let _ = std::fs::remove_dir_all(&r.dir);
                });
                continue;
            }
            out.push((s.child, s.files));
        }
        if self.sessions.is_empty() {
            self.audio.stop();
            self.last_frame = None;
        }
        out
    }

    /// Newest program frame from the GPU.
    pub fn push_frame(&mut self, frame: Frame) {
        self.last_frame = Some(frame);
    }

    /// Feed each session up to its constant-rate frame count, and report
    /// sessions that ended on their own.
    pub fn pump(&mut self) -> Vec<SessionEnded> {
        self.adapt_bitrates();
        let mut ended = Vec::new();
        let mut i = 0;
        while i < self.sessions.len() {
            let s = &mut self.sessions[i];
            // A delayed stream couldn't send: end the session (reconnect
            // starts it again).
            if let Some(why) = s.relays.iter().find_map(|r| r.failure()) {
                let mut s = self.sessions.remove(i);
                let _ = s.child.kill();
                s.audio_stop.store(true, Ordering::SeqCst);
                for r in &s.relays {
                    r.cancel();
                }
                if self.sessions.is_empty() {
                    self.audio.stop();
                }
                ended.push(SessionEnded {
                    kind: s.kind,
                    outputs: s.outputs,
                    message: why,
                    ran: s.spawned.elapsed(),
                });
                continue;
            }
            if let Ok(Some(status)) = s.child.try_wait() {
                let log = s.log.lock().map(|l| l.join(" ")).unwrap_or_default();
                let message = if log.trim().is_empty() {
                    format!("FFmpeg exited ({status})")
                } else {
                    log
                };
                encoder_log(&format!(
                    "session {} ended by itself: {message}",
                    s.outputs.join(", ")
                ));
                let s = self.sessions.remove(i);
                s.audio_stop.store(true, Ordering::SeqCst);
                if let Some(r) = &s.replay {
                    let _ = std::fs::remove_dir_all(&r.dir);
                }
                // FFmpeg has exited: a file it never wrote to (encoder
                // failed to open, e.g. AV1 on a GPU without it) isn't a
                // recording.
                for f in &s.files {
                    if std::fs::metadata(&f.path).is_ok_and(|m| m.len() == 0) {
                        let _ = std::fs::remove_file(&f.path);
                    }
                }
                if self.sessions.is_empty() {
                    self.audio.stop();
                }
                ended.push(SessionEnded {
                    kind: s.kind,
                    outputs: s.outputs,
                    message,
                    ran: s.spawned.elapsed(),
                });
                continue;
            }

            if let (Some(frame), Some(tx)) = (&self.last_frame, &s.tx) {
                let started = *s.started.lock().unwrap_or_else(|e| e.into_inner());
                let Some(started) = started else {
                    // Prime FFmpeg with one frame; the clock starts once it's read.
                    if s.sent == 0 && tx.try_send(frame.clone()).is_ok() {
                        s.sent = 1;
                    }
                    i += 1;
                    continue;
                };
                let fps = super::video::fps();
                let due = (started.elapsed().as_secs_f64() * fps) as u64 + 1;
                // After a long stall (e.g. window hidden), skip ahead instead of
                // flooding ffmpeg with duplicates.
                if due > s.sent + (fps * 2.0).ceil() as u64 {
                    s.dropped += due - s.sent - 1;
                    s.sent = due - 1;
                }
                while s.sent < due {
                    match tx.try_send(frame.clone()) {
                        Ok(()) => {}
                        Err(TrySendError::Full(_)) => s.dropped += 1,
                        Err(TrySendError::Disconnected(_)) => break,
                    }
                    s.sent += 1;
                }
            }
            i += 1;
        }
        ended
    }
}

impl Drop for EncodeManager {
    fn drop(&mut self) {
        self.stop(SessionKind::Stream);
        self.stop(SessionKind::Record);
    }
}

/// `ffmpeg.exe` next to our executable wins; otherwise rely on PATH.
pub(crate) fn ffmpeg_path() -> std::path::PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let name = if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        };
        let local = exe.with_file_name(name);
        if local.exists() {
            return local;
        }
    }
    "ffmpeg".into()
}

pub(crate) fn video_args(codec: &str, bitrate: u32, keyint_sec: u32) -> Vec<String> {
    let mut a: Vec<String> = match codec {
        "NVENC" => vec!["-c:v", "h264_nvenc", "-preset", "p4"],
        "AMF" => vec!["-c:v", "h264_amf", "-quality", "speed"],
        "QSV" => vec!["-c:v", "h264_qsv", "-preset", "veryfast"],
        "NVENC HEVC" => vec!["-c:v", "hevc_nvenc", "-preset", "p4"],
        "AMF HEVC" => vec!["-c:v", "hevc_amf", "-quality", "speed"],
        "QSV HEVC" => vec!["-c:v", "hevc_qsv", "-preset", "veryfast"],
        // AV1 needs an RTX 40 / RX 7000 / Arc (or newer) GPU.
        "NVENC AV1" => vec!["-c:v", "av1_nvenc", "-preset", "p4"],
        "AMF AV1" => vec!["-c:v", "av1_amf", "-quality", "speed"],
        "QSV AV1" => vec!["-c:v", "av1_qsv", "-preset", "veryfast"],
        _ => vec!["-c:v", "libx264", "-preset", "veryfast"],
    }
    .into_iter()
    .map(String::from)
    .collect();
    a.extend(
        [
            "-b:v".to_string(),
            format!("{bitrate}k"),
            "-maxrate".into(),
            format!("{bitrate}k"),
            "-bufsize".into(),
            format!("{}k", bitrate * 2),
            // Keyframe interval (Twitch / YouTube expect 2 s).
            "-g".into(),
            ((super::video::fps() * keyint_sec.clamp(1, 20) as f64).round() as u32).to_string(),
            // Hardware encoders take NV12 as-is; x264 wants planar 4:2:0
            // (a cheap plane shuffle, no colour math).
            "-pix_fmt".into(),
            if codec == "x264" { "yuv420p" } else { "nv12" }.into(),
        ]
        .into_iter(),
    );
    a
}

/// Destination for one output: (muxer, target).
pub(crate) fn destination(o: &Output) -> Result<(&'static str, String), String> {
    match &o.sink {
        OutputSink::Rtmp { server, key } => {
            if server.trim().is_empty() {
                return Err(format!("{}: no server URL set", o.name));
            }
            // Twitch's RTMP ingest closes the connection on HEVC / AV1.
            if o.service == super::output::Service::Twitch
                && (is_hevc(&o.encoder.codec) || is_av1(&o.encoder.codec))
            {
                return Err(format!(
                    "{}: only H.264 works on Twitch — pick an H.264 encoder",
                    o.name
                ));
            }
            // SRT: the whole address is the URL (stream id inside it).
            if server.trim().starts_with("srt://") {
                return Ok(("mpegts", server.trim().to_string()));
            }
            if server.trim().starts_with("https://") || server.trim().starts_with("http://") {
                return Err(format!(
                    "{}: WHIP needs an OBS encoder (pick one under Encoder)",
                    o.name
                ));
            }
            if key.trim().is_empty() {
                return Err(format!("{}: no stream key set", o.name));
            }
            Ok((
                "flv",
                format!("{}/{}", server.trim().trim_end_matches('/'), key.trim()),
            ))
        }
        OutputSink::File { path } => {
            let format = o.file_format();
            Ok((
                format.muxer(),
                recording_file(&o.name, path, format.extension())?,
            ))
        }
        OutputSink::VirtualCam => Err("Virtual camera isn't an FFmpeg output".into()),
    }
}

/// A new recording file in `folder` (default: Videos): "OBS-Next
/// <date>.<ext>". MKV survives crashes (plain MP4 doesn't).
pub fn recording_file(output: &str, folder: &str, ext: &str) -> Result<String, String> {
    let dir = if folder.trim().is_empty() {
        default_recordings_dir()
    } else {
        std::path::PathBuf::from(folder.trim())
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("{output}: {e}"))?;
    // A file from the same second (a split right after starting) isn't
    // overwritten: " (2)", " (3)"…
    let stamp = timestamp();
    let mut path = dir.join(format!("OBS-Next {stamp}.{ext}"));
    let mut n = 2;
    while path.exists() && n < 100 {
        path = dir.join(format!("OBS-Next {stamp} ({n}).{ext}"));
        n += 1;
    }
    Ok(path.display().to_string())
}

/// A new screenshot file in `folder` (default: Videos): "Screenshot
/// <date>.png".
pub fn screenshot_file(folder: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(recordings_folder(folder))
        .join(format!("Screenshot {}.png", timestamp()))
}

/// The folder recordings and replays go to (`folder`, or Videos).
pub fn recordings_folder(folder: &str) -> String {
    if folder.trim().is_empty() {
        default_recordings_dir().display().to_string()
    } else {
        folder.trim().to_string()
    }
}

fn default_recordings_dir() -> std::path::PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| std::path::PathBuf::from(h).join("Videos"))
        .unwrap_or_else(|| "recordings".into())
}

/// Local "YYYY-MM-DD HH-MM-SS" for file names (recordings, replays,
/// screenshots), like OBS. It was UTC: files were named hours off the
/// clock, and differently from FFmpeg's own `-strftime` split files.
#[cfg(windows)]
pub(crate) fn timestamp() -> String {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(t: *mut SystemTime);
    }
    let mut t = SystemTime::default();
    unsafe { GetLocalTime(&mut t) };
    format!(
        "{:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

/// UTC "YYYY-MM-DD HH-MM-SS" without pulling in a date crate.
#[cfg(not(windows))]
pub(crate) fn timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}-{:02}-{:02}",
        rem / 3600,
        (rem / 60) % 60,
        rem % 60
    )
}

fn spawn_session(
    kind: SessionKind,
    group: &[&Output],
    audio: &Arc<AudioBus>,
    hw: Option<Arc<HwVideo>>,
) -> Result<Session, String> {
    let lead = group.first().ok_or("empty output group")?;
    let mut dests = group
        .iter()
        .map(|o| destination(o))
        .collect::<Result<Vec<_>, _>>()?;
    // Stream delay: streams go to a local relay that sends them on later.
    let mut relays = Vec::new();
    let delay = super::stream_delay::seconds();
    if kind == SessionKind::Stream && delay > 0 {
        for (o, dest) in group.iter().zip(dests.iter_mut()) {
            if !o.service.is_stream() {
                continue;
            }
            let relay = super::stream_delay::Relay::start(&o.name, dest.0, &dest.1, delay)?;
            *dest = relay.local_target();
            relays.push(relay);
        }
    }
    // An independent output's own size (shared encoders use Settings →
    // Video's); `None` when it's the same anyway.
    let own_size = lead
        .encoder
        .scale
        .filter(|_| lead.encoder.mode == EncoderMode::Independent)
        .map(|(w, h)| (w.clamp(16, 8192) & !1, h.clamp(16, 8192) & !1))
        .filter(|&s| s != super::video::output());

    // Audio arrives over loopback TCP: we listen, FFmpeg connects as a client.
    let listener =
        std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| format!("Audio socket: {e}"))?;
    let audio_port = listener.local_addr().map_err(|e| e.to_string())?.port();

    // Warnings too (for encoder.log), tagged with their level.
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "level+warning".into(),
        // Bytes written so far, on stdout once a second (outputBytes).
        "-progress".into(),
        "pipe:1".into(),
        "-stats_period".into(),
        "1".into(),
    ];
    let hevc = is_hevc(&lead.encoder.codec);
    if hw.is_some() {
        // Video: H.264 / HEVC already encoded on the GPU, on stdin. Raw H.264 has
        // no timestamps, and without them FFmpeg stops reading the audio
        // after a few seconds (no sound) and holds the stream back: each
        // packet is stamped with the time it arrives. Probing is kept
        // short (the first packet carries everything needed). No
        // `-fflags +nobuffer`: it threw away the packets read while probing,
        // so GPU-encoded files started at the second keyframe (the first
        // second had sound but no picture).
        args.extend(
            [
                "-thread_queue_size",
                "64",
                "-use_wallclock_as_timestamps",
                "1",
                "-probesize",
                "1000000",
                "-analyzeduration",
                "500000",
                "-f",
                if hevc { "hevc" } else { "h264" },
                "-framerate",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        args.extend([rate_arg(), "-i".into(), "-".into()]);
    } else {
        // Video: NV12 frames (converted on the GPU) on stdin.
        args.extend(
            [
                "-thread_queue_size",
                "64",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "nv12",
                "-video_size",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        args.extend([
            {
                let (w, h) = super::video::output();
                format!("{w}x{h}")
            },
            "-framerate".into(),
            rate_arg(),
        ]);
        args.extend(super::video::ffmpeg_input_color_args());
        args.extend(["-i".to_string(), "-".into()]);
    }
    // Audio tracks: every track any output here carries, in order; each
    // destination then takes its own (tee `select`).
    let mut tracks: Vec<usize> = group.iter().flat_map(|o| o.tracks()).collect();
    tracks.sort_unstable();
    tracks.dedup();
    if tracks.is_empty() {
        tracks.push(0);
    }
    args.extend([
        // Audio: the mixer's 48 kHz float tracks, interleaved as one
        // stream (stereo per track). The format is given, so it's barely
        // probed: FFmpeg's default (0 here means the default too) reads
        // ~4 s of it in real time first, and the video waiting meanwhile
        // lost the start of recordings.
        "-thread_queue_size".into(),
        "1024".into(),
        "-probesize".into(),
        "32".into(),
        "-analyzeduration".into(),
        "1".into(),
        "-f".into(),
        "f32le".into(),
        "-ar".into(),
        SAMPLE_RATE.to_string(),
        "-ac".into(),
        (tracks.len() * 2).to_string(),
        "-i".into(),
        format!("tcp://127.0.0.1:{audio_port}"),
        "-map".into(),
        "0:v".into(),
    ]);
    if tracks.len() == 1 {
        args.extend(["-map".to_string(), "1:a".into()]);
    } else {
        // Split the interleaved tracks into one stereo stream each.
        let n = tracks.len();
        let mut graph = format!("[1:a]asplit={n}");
        for k in 0..n {
            graph.push_str(&format!("[s{k}]"));
        }
        for k in 0..n {
            graph.push_str(&format!(
                ";[s{k}]pan=stereo|c0=c{}|c1=c{}[a{k}]",
                2 * k,
                2 * k + 1
            ));
        }
        args.extend(["-filter_complex".to_string(), graph]);
        for k in 0..n {
            args.extend(["-map".to_string(), format!("[a{k}]")]);
        }
    }
    if hw.is_some() {
        args.extend(["-c:v".to_string(), "copy".into()]);
        if let Some(bsf) = super::video::vui_bsf(hevc) {
            args.extend(["-bsf:v".to_string(), bsf]);
        }
    } else {
        // Own output size: FFmpeg scales the NV12 frames (CPU).
        if let Some((w, h)) = own_size {
            args.extend(["-vf".to_string(), format!("scale={w}:{h}:flags=bicubic")]);
        }
        args.extend(video_args(
            &lead.encoder.codec,
            lead.encoder.bitrate,
            lead.encoder.keyint_sec,
        ));
    }
    // Settings → Video → colour space and range (what the frames are).
    let (matrix, primaries, trc) = super::video::color_space().ffmpeg_tags();
    args.extend(
        [
            "-color_range",
            super::video::color_range().ffmpeg(),
            "-colorspace",
            matrix,
            "-color_primaries",
            primaries,
            "-color_trc",
            trc,
            "-c:a",
            "aac",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    args.extend([
        "-b:a".to_string(),
        format!("{}k", lead.encoder.audio_bitrate.clamp(32, 512)),
    ]);
    // Settings → Audio → Sample rate (the mix itself is 48 kHz).
    let rate = super::audio_bus::output_rate();
    if rate != SAMPLE_RATE {
        args.extend(["-ar".to_string(), rate.to_string()]);
    }
    // No `-shortest`: stopping ends video and audio together anyway (the
    // frame channel and the audio link close at once, see `end_sessions`),
    // and with a live audio socket it made FFmpeg stop reading the audio
    // after a fraction of a second: CPU-encoded recordings came out cut to
    // under a second (FFmpeg 7.1 and 8.1 alike).

    let replay = if kind == SessionKind::Replay {
        Some(replay_ring(lead)?)
    } else {
        None
    };
    // Recording split by time: FFmpeg starts a new file every N minutes (at
    // a keyframe), named by the clock.
    let split = (kind == SessionKind::Record && dests.len() == 1 && lead.split_minutes > 0)
        .then(|| match &lead.sink {
            OutputSink::File { path } => Some(recordings_folder(path)),
            _ => None,
        })
        .flatten();
    let mut files = Vec::new();
    if kind == SessionKind::Record && split.is_none() {
        for (o, (_, target)) in group.iter().zip(&dests) {
            if matches!(o.sink, OutputSink::File { .. }) {
                let format = o.file_format();
                files.push(RecFile {
                    output: o.name.clone(),
                    path: target.clone(),
                    // An MP4 copy only makes sense of an MKV.
                    remux: o.remux_mp4 && format == RecFormat::Mkv,
                    movflags: format.movflags(),
                });
            }
        }
    }
    if let Some(folder) = &split {
        let format = lead.file_format();
        if let Some(flags) = format.movflags() {
            args.extend([
                "-segment_format_options".to_string(),
                format!("movflags={flags}"),
            ]);
        }
        args.extend([
            "-f".to_string(),
            "segment".into(),
            "-segment_format".into(),
            format.muxer().into(),
            "-segment_time".into(),
            (lead.split_minutes.clamp(1, 24 * 60) * 60).to_string(),
            "-reset_timestamps".into(),
            "1".into(),
            "-strftime".into(),
            "1".into(),
            std::path::Path::new(folder)
                .join(format!("OBS-Next %Y-%m-%d %H-%M-%S.{}", format.extension()))
                .display()
                .to_string(),
        ]);
    } else if let Some(r) = &replay {
        // Short MPEG-TS segments, cut at keyframes, reused in a circle.
        args.extend([
            "-f".to_string(),
            "segment".into(),
            "-segment_format".into(),
            "mpegts".into(),
            "-segment_time".into(),
            r.segment_sec.to_string(),
            "-segment_wrap".into(),
            r.wrap().to_string(),
            r.dir.join("seg_%03d.ts").display().to_string(),
        ]);
    } else if dests.len() == 1 {
        let (muxer, target) = &dests[0];
        if let Some(flags) = lead.file_format().movflags() {
            args.extend(["-movflags".to_string(), flags.into()]);
        }
        args.extend(["-f".to_string(), muxer.to_string(), target.clone()]);
    } else {
        // One encode, many destinations. `onfail=ignore` keeps the others
        // alive if one destination drops; `select` gives each its tracks.
        let tee = group
            .iter()
            .zip(&dests)
            .map(|(o, (muxer, target))| {
                let mut select = String::from("v");
                for t in o.tracks() {
                    if let Some(k) = tracks.iter().position(|&x| x == t) {
                        select.push_str(&format!(",a:{k}"));
                    }
                }
                let flags = o
                    .file_format()
                    .movflags()
                    .map(|f| format!(":movflags={f}"))
                    .unwrap_or_default();
                format!(
                    "[f={muxer}:onfail=ignore:select=\\'{select}\\'{flags}]{}",
                    tee_escape(target)
                )
            })
            .collect::<Vec<_>>()
            .join("|");
        args.extend([
            "-flags".to_string(),
            "+global_header".into(),
            "-f".into(),
            "tee".into(),
            tee,
        ]);
    }

    let names = group
        .iter()
        .map(|o| o.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let shown: Vec<&str> = args
        .iter()
        .map(|a| {
            if dests
                .iter()
                .any(|(_, t)| !t.is_empty() && a.contains(t.as_str()))
            {
                "<destination>"
            } else {
                a.as_str()
            }
        })
        .collect();
    encoder_log(&format!(
        "{kind:?} session for {names} ({}, audio tracks {}): ffmpeg {}",
        if hw.is_some() {
            if hevc {
                "GPU HEVC via Media Foundation"
            } else {
                "GPU H.264 via Media Foundation"
            }
        } else {
            "FFmpeg encodes"
        },
        tracks
            .iter()
            .map(|t| (t + 1).to_string())
            .collect::<Vec<_>>()
            .join("+"),
        shown.join(" ")
    ));

    let mut cmd = Command::new(ffmpeg_path());
    cmd.args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "FFmpeg not found — install it (winget install Gyan.FFmpeg) or put ffmpeg.exe next to OBS Next".to_string()
        } else {
            format!("Couldn't start FFmpeg: {e}")
        }
    })?;

    // stdout: `-progress` reports; keep the bytes written (read to the end,
    // or FFmpeg would block on a full pipe).
    let bytes = Arc::new(std::sync::atomic::AtomicU64::new(0));
    if let Some(stdout) = child.stdout.take() {
        let bytes = bytes.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(n) = line
                    .strip_prefix("total_size=")
                    .and_then(|v| v.trim().parse::<u64>().ok())
                {
                    bytes.store(n, Ordering::Relaxed);
                }
            }
        });
    }

    // stderr → rolling log for error reporting.
    let log = Arc::new(Mutex::new(Vec::new()));
    if let Some(stderr) = child.stderr.take() {
        let log = log.clone();
        let names = names.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                encoder_log(&format!("ffmpeg ({names}): {line}"));
                // Errors make the message shown when FFmpeg quits.
                let error = ["[error] ", "[fatal] ", "[panic] "]
                    .iter()
                    .find(|tag| line.contains(*tag));
                let Some(tag) = error else {
                    continue;
                };
                // Shown in the app and kept for the log viewer: no key.
                let line = redact_urls(&line.replacen(tag, "", 1));
                if let Ok(mut l) = log.lock() {
                    l.push(line);
                    let excess = l.len().saturating_sub(4);
                    l.drain(..excess);
                }
            }
        });
    }

    let (atx, arx) = sync_channel::<AudioBlock>(400); // up to 4 s buffered
    let started: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
    let audio_stop = Arc::new(AtomicBool::new(false));
    let stdin = child.stdin.take().ok_or("FFmpeg stdin unavailable")?;

    // Starts the session clock and the audio feed together.
    let start_clock = {
        let started = started.clone();
        let audio = audio.clone();
        let names = names.clone();
        move || {
            *started.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            audio.subscribe(atx);
            encoder_log(&format!(
                "{names}: first video frame in; audio mix subscribed"
            ));
        }
    };

    // Adaptive bitrate: GPU streams whose outputs asked for it (the
    // encoder's bitrate can change while it runs; FFmpeg's can't).
    let rate = Arc::new(std::sync::atomic::AtomicU32::new(lead.encoder.bitrate));
    let adapt =
        kind == SessionKind::Stream && hw.is_some() && group.iter().all(|o| o.adaptive_bitrate);
    let (tx, hw_tx) = match hw {
        Some(hw) => {
            // Zero-copy: the hardware encoder writes H.264 straight into FFmpeg.
            let params = mf_encoder::SessionParams {
                size: own_size.unwrap_or_else(|| hw.output_size()),
                bitrate_kbps: lead.encoder.bitrate,
                keyint_sec: lead.encoder.keyint_sec,
                hevc,
            };
            match mf_encoder::spawn_session(
                hw,
                params,
                rate.clone(),
                Box::new(stdin),
                Box::new(start_clock),
            ) {
                Ok(slots) => (None, Some(slots)),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(e);
                }
            }
        }
        None => {
            // Frame writer: a small queue so a slow encoder drops frames
            // instead of stalling the render thread.
            let (tx, rx) = sync_channel::<Frame>(3);
            let mut stdin = stdin;
            std::thread::Builder::new()
                .name("ffmpeg-video".into())
                .spawn(move || {
                    let mut start_clock = Some(start_clock);
                    for frame in rx {
                        if stdin.write_all(&frame).is_err() {
                            break;
                        }
                        // First frame consumed: start the clock and audio together.
                        if let Some(f) = start_clock.take() {
                            f();
                        }
                    }
                    // Dropping stdin here signals end-of-stream to ffmpeg.
                })
                .map_err(|e| e.to_string())?;
            (Some(tx), None)
        }
    };
    {
        let stop = audio_stop.clone();
        std::thread::Builder::new()
            .name("ffmpeg-audio".into())
            .spawn(move || write_audio(listener, arx, stop, names, tracks))
            .map_err(|e| e.to_string())?;
    }

    Ok(Session {
        kind,
        outputs: group.iter().map(|o| o.name.clone()).collect(),
        child,
        tx,
        hw_tx,
        started,
        audio_stop,
        sent: 0,
        dropped: 0,
        log,
        bytes,
        replay,
        files,
        spawned: Instant::now(),
        adapt: adapt.then(|| Adapt {
            rate,
            base: lead.encoder.bitrate,
            at: Instant::now(),
            sent: 0,
            dropped: 0,
            calm_since: Instant::now(),
        }),
        relays,
    })
}

/// Finished recording notes (joined parts, MP4 copies, failures) for the
/// app to show.
fn recording_notes() -> &'static Mutex<Vec<String>> {
    static NOTES: std::sync::OnceLock<Mutex<Vec<String>>> = std::sync::OnceLock::new();
    NOTES.get_or_init(|| Mutex::new(Vec::new()))
}

/// Notes since the last call (see `recording_notes`).
pub fn take_recording_notes() -> Vec<String> {
    recording_notes()
        .lock()
        .map(|mut v| std::mem::take(&mut *v))
        .unwrap_or_default()
}

fn note(line: String) {
    encoder_log(&line);
    if let Ok(mut v) = recording_notes().lock() {
        v.push(line);
    }
}

/// After stop: wait for FFmpeg, join each output's paused parts into its
/// first file, then make MP4 copies where asked.
fn finish_recording(mut f: Finish) {
    for c in &mut f.children {
        let _ = c.wait();
    }
    let mut finals: Vec<RecFile> = Vec::new();
    let mut outputs: Vec<String> = Vec::new();
    for file in &f.files {
        if !outputs.contains(&file.output) {
            outputs.push(file.output.clone());
        }
    }
    for name in outputs {
        let parts: Vec<RecFile> = f
            .files
            .iter()
            .filter(|p| p.output == name && std::path::Path::new(&p.path).exists())
            .cloned()
            .collect();
        let Some(first) = parts.first().cloned() else {
            continue;
        };
        if parts.len() > 1 {
            // Sizes in the log: the joined file should be about their sum.
            let size = |p: &str| std::fs::metadata(p).map_or(0, |m| m.len()) / 1024;
            encoder_log(&format!(
                "{name}: joining parts of {} KB",
                parts
                    .iter()
                    .map(|p| size(&p.path).to_string())
                    .collect::<Vec<_>>()
                    .join(" + ")
            ));
            let joined = join_parts(&parts);
            encoder_log(&format!("{name}: joined file {} KB", size(&first.path)));
            match joined {
                Ok(()) => note(format!(
                    "{name}: {} parts joined into {}",
                    parts.len(),
                    first.path
                )),
                Err(e) => note(format!("{name}: parts kept separate ({e})")),
            }
        }
        finals.push(first);
    }
    for file in finals.iter().filter(|f| f.remux) {
        match remux_to_mp4(&file.path) {
            Ok(mp4) => note(format!("MP4 copy saved: {mp4}")),
            Err(e) => note(format!("No MP4 copy of {}: {e}", file.path)),
        }
    }
    for folder in &f.scan {
        remux_new_recordings(folder, f.since);
    }
}

/// Join recording parts (in order) into the first part's file name.
///
/// Each part is a separate encode (its own H.264 headers and timestamps),
/// so they go through MPEG-TS first: headers travel with the video there
/// and FFmpeg evens out the timestamp jump between parts, the same way the
/// replay buffer's segments are joined. (Joining the MKV files directly
/// left the second part unplayable.)
fn join_parts(parts: &[RecFile]) -> Result<(), String> {
    let first = std::path::PathBuf::from(&parts[0].path);
    let ext = first
        .extension()
        .map_or("mkv".to_string(), |e| e.to_string_lossy().into_owned());
    let joined = first.with_extension(format!("joined.{ext}"));
    let flags = parts[0].movflags;
    let mut ts_files = Vec::new();
    let result = (|| {
        for (i, p) in parts.iter().enumerate() {
            let ts = first
                .with_extension(format!("part{i}.ts"))
                .display()
                .to_string();
            ts_files.push(ts.clone());
            run_ffmpeg(&[
                "-i", &p.path, "-map", "0", "-c", "copy", "-f", "mpegts", "-y", &ts,
            ])?;
        }
        let input = format!("concat:{}", ts_files.join("|"));
        let out = joined.display().to_string();
        let mut args = vec!["-i", &input, "-map", "0", "-c", "copy"];
        // MP4 / MOV want AAC without the ADTS headers MPEG-TS gives it.
        if ext != "mkv" {
            args.extend(["-bsf:a", "aac_adtstoasc"]);
        }
        if let Some(f) = flags {
            args.extend(["-movflags", f]);
        }
        args.extend(["-y", &out]);
        run_ffmpeg(&args)
    })();
    for ts in &ts_files {
        let _ = std::fs::remove_file(ts);
    }
    if let Err(e) = result {
        let _ = std::fs::remove_file(&joined);
        return Err(e);
    }
    for p in parts {
        let _ = std::fs::remove_file(&p.path);
    }
    std::fs::rename(&joined, &first).map_err(|e| e.to_string())
}

/// An MP4 copy next to a recording (the MKV stays).
pub fn remux_to_mp4(path: &str) -> Result<String, String> {
    let mp4 = std::path::Path::new(path).with_extension("mp4");
    if mp4.exists() {
        return Err(format!("{} already exists", mp4.display()));
    }
    let out = mp4.display().to_string();
    run_ffmpeg(&[
        "-i",
        path,
        "-map",
        "0",
        "-c",
        "copy",
        "-movflags",
        "+faststart",
        &out,
    ])?;
    Ok(out)
}

/// Remux tool: MP4 copies of the chosen files, one after another in the
/// background (results come as recording notes).
pub fn remux_files(paths: Vec<String>) {
    std::thread::Builder::new()
        .name("remux".into())
        .spawn(move || {
            for path in paths {
                match remux_to_mp4(&path) {
                    Ok(mp4) => note(format!("MP4 copy saved: {mp4}")),
                    Err(e) => note(format!("No MP4 copy of {path}: {e}")),
                }
            }
        })
        .ok();
}

/// MP4 copies of the recordings OBS Next made in `folder` since `since`
/// (split recordings, OBS encoders' files).
pub fn remux_new_recordings(folder: &str, since: std::time::SystemTime) {
    let early = since - Duration::from_secs(5);
    let mut found: Vec<(std::time::SystemTime, String)> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with("OBS-Next ")
                && name.ends_with(".mkv")
                && !name.ends_with(".joined.mkv")
        })
        .filter_map(|e| {
            let t = e.metadata().ok()?.modified().ok()?;
            (t >= early).then(|| (t, e.path().display().to_string()))
        })
        .collect();
    found.sort();
    for (_, path) in found {
        match remux_to_mp4(&path) {
            Ok(mp4) => note(format!("MP4 copy saved: {mp4}")),
            Err(e) => note(format!("No MP4 copy of {path}: {e}")),
        }
    }
}

/// Run FFmpeg quietly to the end; the last error line if it fails.
fn run_ffmpeg(args: &[&str]) -> Result<(), String> {
    let mut cmd = Command::new(ffmpeg_path());
    cmd.args(["-hide_banner", "-loglevel", "error"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let result = cmd
        .output()
        .map_err(|e| format!("couldn't start FFmpeg: {e}"))?;
    if result.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&result.stderr)
            .lines()
            .last()
            .unwrap_or("FFmpeg failed")
            .trim()
            .to_string())
    }
}

/// A fresh temporary folder for a replay buffer's segments.
pub(crate) fn replay_ring(o: &Output) -> Result<ReplayRing, String> {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let OutputSink::File { path } = &o.sink else {
        return Err(format!("{}: the replay buffer needs a folder", o.name));
    };
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    // First use: segments left behind by an earlier run (crash, kill).
    if n == 0 {
        let mine = format!("obs-next-replay-{pid}-");
        for e in std::fs::read_dir(std::env::temp_dir())
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("obs-next-replay-") && !name.starts_with(&mine) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    let dir = std::env::temp_dir().join(format!("obs-next-replay-{pid}-{n}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", o.name))?;
    Ok(ReplayRing {
        dir,
        seconds: o.replay_seconds.clamp(5, 600),
        segment_sec: o.encoder.keyint_sec.clamp(1, 20),
        folder: path.clone(),
        name: o.name.clone(),
        prefix: "Replay".into(),
    })
}

/// Join the newest segments covering `seconds` into "Replay <date>.mkv".
fn save_replay_file(r: &ReplayRing) -> Result<String, String> {
    let mut segs: Vec<(std::time::SystemTime, std::path::PathBuf)> = std::fs::read_dir(&r.dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "ts"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    segs.sort();
    // The newest is still being written (it's fine to read what's there).
    let keep = (r.seconds.div_ceil(r.segment_sec.max(1)) + 1) as usize;
    let segs: Vec<String> = segs
        .iter()
        .skip(segs.len().saturating_sub(keep))
        .map(|(_, p)| p.display().to_string())
        .collect();
    if segs.is_empty() {
        return Err("nothing recorded yet".into());
    }
    let dir = if r.folder.trim().is_empty() {
        default_recordings_dir()
    } else {
        std::path::PathBuf::from(r.folder.trim())
    };
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let out = dir
        .join(format!("{} {}.mkv", r.prefix, timestamp()))
        .display()
        .to_string();
    let mut cmd = Command::new(ffmpeg_path());
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
        &format!("concat:{}", segs.join("|")),
        "-map",
        "0",
        "-c",
        "copy",
        "-y",
        &out,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let result = cmd
        .output()
        .map_err(|e| format!("couldn't start FFmpeg: {e}"))?;
    if result.status.success() {
        Ok(out)
    } else {
        let err = String::from_utf8_lossy(&result.stderr);
        Err(err
            .lines()
            .last()
            .unwrap_or("FFmpeg failed")
            .trim()
            .to_string())
    }
}

/// Escape characters that are special inside a tee target.
fn tee_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '|' | '[' | ']') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Accept FFmpeg's audio connection, then stream f32le blocks into it.
pub(crate) fn write_audio(
    listener: std::net::TcpListener,
    rx: std::sync::mpsc::Receiver<AudioBlock>,
    stop: Arc<AtomicBool>,
    names: String,
    tracks: Vec<usize>,
) {
    // Don't block forever if FFmpeg dies before connecting.
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    let opened = Instant::now();
    let deadline = opened + Duration::from_secs(20);
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if stop.load(Ordering::SeqCst) || Instant::now() > deadline {
                    encoder_log(&format!(
                        "{names}: FFmpeg never opened the audio input (no audio)"
                    ));
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                encoder_log(&format!("{names}: audio socket failed: {e}"));
                return;
            }
        }
    };
    encoder_log(&format!(
        "{names}: FFmpeg opened the audio input after {} ms",
        opened.elapsed().as_millis()
    ));
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);

    // What went out, for encoder.log: blocks, and the loudest sample.
    let (mut blocks, mut peak) = (0u64, 0.0f32);
    let mut reported = Instant::now();
    let mut bytes = Vec::with_capacity(480 * 2 * 4 * tracks.len());
    while !stop.load(Ordering::SeqCst) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(block) => {
                // Frame by frame: each track's left and right, in order.
                bytes.clear();
                let frames = block[0].len() / 2;
                for i in 0..frames {
                    for &t in &tracks {
                        let Some(track) = block.get(t) else {
                            continue;
                        };
                        for s in &track[2 * i..2 * i + 2] {
                            bytes.extend_from_slice(&s.to_le_bytes());
                            peak = peak.max(s.abs());
                        }
                    }
                }
                if let Err(e) = stream.write_all(&bytes) {
                    encoder_log(&format!("{names}: audio write failed: {e}"));
                    break;
                }
                blocks += 1;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if reported.elapsed() >= Duration::from_secs(10) {
            reported = Instant::now();
            encoder_log(&format!(
                "{names}: audio sent {:.1} s, loudest {peak:.3} (0 = silence)",
                blocks as f64 / 100.0
            ));
            peak = 0.0;
        }
    }
    encoder_log(&format!(
        "{names}: audio ended after {:.1} s",
        blocks as f64 / 100.0
    ));
    // Dropping the socket = end of audio input for FFmpeg.
}
