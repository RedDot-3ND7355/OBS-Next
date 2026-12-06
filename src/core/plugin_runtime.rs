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
use crate::plugin_protocol::{HostCmd, HostEvent};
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
}

struct Proc {
    child: Child,
    stdin: ChildStdin,
    /// Bumped per spawn so a dying reader can't clobber its successor.
    epoch: u64,
}

struct Runtime {
    obs_dir: Option<PathBuf>,
    proc: Option<Proc>,
    status: RuntimeStatus,
    sources: HashMap<u64, Entry>,
    crashes: u32,
    epoch: u64,
}

fn rt() -> &'static Mutex<Runtime> {
    static RT: OnceLock<Mutex<Runtime>> = OnceLock::new();
    RT.get_or_init(|| {
        Mutex::new(Runtime {
            obs_dir: None,
            proc: None,
            status: RuntimeStatus::Off,
            sources: HashMap::new(),
            crashes: 0,
            epoch: 0,
        })
    })
}

/// Generations for imported rings (distinct from display capture's).
static GENERATION: AtomicU64 = AtomicU64::new(1 << 40);

/// OBS Studio install to run plugins from (`None`: plugins unavailable).
pub fn set_obs_dir(dir: Option<PathBuf>) {
    let Ok(mut rt) = rt().lock() else { return };
    if rt.obs_dir == dir {
        return;
    }
    rt.obs_dir = dir;
    rt.crashes = 0;
    // Restart on the new install if sources are live.
    if let Some(mut p) = rt.proc.take() {
        let _ = p.child.kill();
    }
    if !rt.sources.is_empty() {
        spawn(&mut rt);
    }
}

/// Plugin sources that produce audio (their mixer channels are created
/// automatically).
pub fn sources_with_audio() -> Vec<u64> {
    rt().lock()
        .map(|rt| {
            rt.sources
                .iter()
                .filter(|(_, e)| e.has_audio)
                .map(|(id, _)| *id)
                .collect()
        })
        .unwrap_or_default()
}

/// Local socket the helper streams source audio to (binary, not the JSON
/// pipe): per packet `u64 source id, u32 frames, frames × 2 f32` (LE,
/// interleaved stereo, 48 kHz).
fn audio_port() -> Option<u16> {
    static PORT: OnceLock<Option<u16>> = OnceLock::new();
    *PORT.get_or_init(|| {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).ok()?;
        let port = listener.local_addr().ok()?.port();
        std::thread::Builder::new()
            .name("plugin-audio".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    std::thread::spawn(move || read_audio(stream));
                }
            })
            .ok()?;
        Some(port)
    })
}

fn read_audio(stream: std::net::TcpStream) {
    use std::io::Read;
    let _ = stream.set_nodelay(true);
    let mut r = BufReader::new(stream);
    let mut head = [0u8; 12];
    let mut samples: Vec<f32> = Vec::new();
    let mut raw: Vec<u8> = Vec::new();
    let mut names: HashMap<u64, String> = HashMap::new();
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
            e.has_audio = true;
            if let HostCmd::Create { name, .. } = &e.create {
                names.insert(id, name.clone());
            }
        }
        if let Some(name) = names.get(&id) {
            super::audio::push_plugin_audio(name, &samples);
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
        },
    );
    if rt.proc.is_some() {
        send(&mut rt, &create);
        for f in &filters {
            send(&mut rt, &f.add_cmd(id));
        }
    } else if !matches!(rt.status, RuntimeStatus::Failed(_)) || rt.crashes == 0 {
        spawn(&mut rt);
    }
    frame
}

/// Render only what's on screen: the helper skips hidden sources entirely.
pub fn set_showing(id: u64, showing: bool) {
    let Ok(mut rt) = rt().lock() else { return };
    if let Some(e) = rt.sources.get_mut(&id) {
        if let HostCmd::Create { showing: s, .. } = &mut e.create {
            *s = showing;
        }
    }
    send(&mut rt, &HostCmd::Show { id, showing });
}

/// Ask for the settings UI of a source (`filter: None`) or one of its filters;
/// read it with `sheet`.
pub fn request_properties(id: u64, filter: Option<u64>) {
    if let Ok(mut rt) = rt().lock() {
        send(&mut rt, &HostCmd::GetProperties { id, filter });
    }
}

pub fn sheet(id: u64, filter: Option<u64>) -> Option<Sheet> {
    rt().lock()
        .ok()?
        .sources
        .get(&id)?
        .sheets
        .get(&filter)
        .cloned()
}

pub fn press_button(id: u64, filter: Option<u64>, name: &str) {
    if let Ok(mut rt) = rt().lock() {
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
    let cmd = spec.add_cmd(id);
    if let Some(e) = rt.sources.get_mut(&id) {
        e.filters.push(spec);
    }
    send(&mut rt, &cmd);
}

pub fn remove_filter(id: u64, filter: u64) {
    let Ok(mut rt) = rt().lock() else { return };
    if let Some(e) = rt.sources.get_mut(&id) {
        e.filters.retain(|f| f.id != filter);
        e.sheets.remove(&Some(filter));
    }
    send(&mut rt, &HostCmd::RemoveFilter { id, filter });
}

pub fn set_filter_enabled(id: u64, filter: u64, enabled: bool) {
    let Ok(mut rt) = rt().lock() else { return };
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

/// Media sources: play/pause/restart/stop/next/previous.
pub fn media(id: u64, action: &str) {
    if let Ok(mut rt) = rt().lock() {
        send(
            &mut rt,
            &HostCmd::Media {
                id,
                action: action.to_string(),
            },
        );
    }
}

pub fn update_filter(id: u64, filter: u64, settings: serde_json::Value) {
    let Ok(mut rt) = rt().lock() else { return };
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
    if let Some(e) = rt.sources.get_mut(&id) {
        if let HostCmd::Create { settings: s, .. } = &mut e.create {
            *s = settings.clone();
        }
    }
    send(&mut rt, &HostCmd::Update { id, settings });
}

pub fn detach(id: u64) {
    let Ok(mut rt) = rt().lock() else { return };
    if rt.sources.remove(&id).is_none() {
        return;
    }
    send(&mut rt, &HostCmd::Destroy { id });
    if rt.sources.is_empty() {
        // Nothing left to render: free the helper (and its GPU memory).
        if let Some(p) = rt.proc.take() {
            drop(p.stdin); // the helper exits when its stdin closes
        }
        rt.status = RuntimeStatus::Off;
    }
}

fn send(rt: &mut Runtime, cmd: &HostCmd) {
    let Some(p) = rt.proc.as_mut() else { return };
    let Ok(line) = serde_json::to_string(cmd) else {
        return;
    };
    if writeln!(p.stdin, "{line}")
        .and_then(|_| p.stdin.flush())
        .is_err()
    {
        // The reader thread notices the exit and handles restarts.
    }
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
    let (w, h, fps) = (
        super::gpu::CANVAS_W,
        super::gpu::CANVAS_H,
        super::ffmpeg::FPS,
    );
    if let Some(port) = audio_port() {
        cmd.arg("--audio-port").arg(port.to_string());
    }
    // libobs + plugin messages, like OBS Studio's own log.
    cmd.arg("--log").arg(super::plugin_host::log_path());
    cmd.arg("--serve")
        .arg("--canvas")
        .arg(format!("{w}x{h}"))
        .arg("--fps")
        .arg(fps.to_string());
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
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        rt.status = RuntimeStatus::Failed("couldn't talk to the plugin host".into());
        return;
    };
    let process = process_handle(&child);
    rt.epoch += 1;
    let epoch = rt.epoch;

    // Queue every source; the helper reads them once libobs is up.
    for (&id, e) in rt.sources.iter_mut() {
        e.ring = None;
        e.error = None;
        let cmds = std::iter::once(e.create.clone()).chain(e.filters.iter().map(|f| f.add_cmd(id)));
        for cmd in cmds {
            if let Ok(line) = serde_json::to_string(&cmd) {
                let _ = writeln!(stdin, "{line}");
            }
        }
    }
    let _ = stdin.flush();
    rt.proc = Some(Proc {
        child,
        stdin,
        epoch,
    });
    rt.status = RuntimeStatus::Starting;

    std::thread::Builder::new()
        .name("plugin-host-reader".into())
        .spawn(move || read_events(stdout, process, epoch))
        .ok();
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
        for e in rt.sources.values_mut() {
            e.ring = None;
            if let Ok(mut f) = e.frame.lock() {
                f.shared = None;
            }
        }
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
                f.data.clear();
                f.width = shared.width;
                f.height = shared.height;
                f.shared = Some(shared.clone());
                f.slot = slot;
                f.seq = f.seq.wrapping_add(1);
            }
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
