//! App side of the plugin host.
//!
//! OBS plugins run in a separate process (`obs-next-plugin-host`) that loads
//! libobs from the user's existing OBS Studio install. A plugin that crashes
//! takes down only that helper, never OBS Next; and libobs is never loaded
//! into OBS Next itself, so the app stays light when plugins aren't used.

use crate::plugin_protocol::HostReport;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone)]
pub enum ScanState {
    Idle,
    Scanning,
    /// Shared: the UI asks for the state every frame (cloning the report
    /// each time made it stutter).
    Done(Arc<HostReport>),
    Failed(String),
}

fn obs_dll_name() -> &'static str {
    if cfg!(windows) {
        "obs.dll"
    } else {
        "libobs.so.0"
    }
}

/// Folder containing obs.dll (OBS's `bin/64bit`), if `dir` is an OBS install
/// root or that folder itself.
pub fn resolve_obs_dir(dir: &Path) -> Option<PathBuf> {
    [
        dir.to_path_buf(),
        dir.join("bin").join("64bit"),
        // Streamlabs Desktop: its libobs (obs-studio-node).
        streamlabs_libobs(dir),
    ]
    .into_iter()
    .find(|d| d.join(obs_dll_name()).exists())
}

/// `obs_dir` is Streamlabs Desktop's libobs (not OBS Studio's).
pub fn is_streamlabs(obs_dir: &Path) -> bool {
    obs_dir
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("obs-studio-node"))
}

/// Where Streamlabs Desktop keeps libobs under its install folder.
fn streamlabs_libobs(install: &Path) -> PathBuf {
    install
        .join("resources")
        .join("app.asar.unpacked")
        .join("node_modules")
        .join("obs-studio-node")
}

/// Look for an installed OBS Studio in the usual places.
pub fn find_obs_install() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("OBS_NEXT_OBS_DIR") {
        if let Some(d) = resolve_obs_dir(Path::new(&dir)) {
            return Some(d);
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    for var in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(pf) = std::env::var_os(var) {
            candidates.push(PathBuf::from(&pf).join("obs-studio"));
            // Only when OBS Studio isn't installed (its comes first).
            candidates.push(PathBuf::from(&pf).join("Streamlabs OBS"));
            candidates.push(
                PathBuf::from(&pf)
                    .join("Steam")
                    .join("steamapps")
                    .join("common")
                    .join("OBS Studio"),
            );
        }
    }
    candidates.push(PathBuf::from("/usr/lib/x86_64-linux-gnu"));
    candidates.iter().find_map(|c| resolve_obs_dir(c))
}

fn helper_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let name = if cfg!(windows) {
        "obs-next-plugin-host.exe"
    } else {
        "obs-next-plugin-host"
    };
    let p = exe.with_file_name(name);
    p.exists().then_some(p)
}

/// The plugin host's log (rewritten each time the helper starts).
pub fn log_path() -> PathBuf {
    crate::app_config_dir().join("plugin-host.log")
}

fn cache_path() -> PathBuf {
    crate::app_config_dir().join("plugins-cache.json")
}

/// Plugin scan running in the background; the UI polls `state()`.
pub struct PluginHost {
    state: Arc<Mutex<ScanState>>,
}

impl Default for PluginHost {
    fn default() -> Self {
        // Show the last scan immediately (instant Plugins page), rescan on demand.
        // A list saved before the helper was rebuilt may be wrong (it decides
        // which plugins load): drop it, and the Plugins page rescans.
        let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        let stale = match (
            helper_path().as_deref().and_then(modified),
            modified(&cache_path()),
        ) {
            (Some(helper), Some(cache)) => helper > cache,
            _ => false,
        };
        let cached = (!stale)
            .then(|| std::fs::read_to_string(cache_path()).ok())
            .flatten()
            .and_then(|t| serde_json::from_str::<HostReport>(&t).ok());
        Self {
            state: Arc::new(Mutex::new(match cached {
                Some(r) => ScanState::Done(Arc::new(r)),
                None => ScanState::Idle,
            })),
        }
    }
}

impl PluginHost {
    pub fn state(&self) -> ScanState {
        self.state
            .lock()
            .map(|s| s.clone())
            .unwrap_or(ScanState::Idle)
    }

    pub fn is_scanning(&self) -> bool {
        matches!(self.state(), ScanState::Scanning)
    }

    /// Ask the helper to load libobs + plugins from `obs_dir` and report back.
    /// `on_done` runs when finished (e.g. to repaint the UI).
    pub fn scan(&self, obs_dir: PathBuf, on_done: impl FnOnce() + Send + 'static) {
        if self.is_scanning() {
            return;
        }
        if let Ok(mut s) = self.state.lock() {
            *s = ScanState::Scanning;
        }
        let state = self.state.clone();
        std::thread::spawn(move || {
            let result = run_helper(&obs_dir);
            if let Ok(report) = &result {
                if let Ok(json) = serde_json::to_string_pretty(report) {
                    let _ = std::fs::create_dir_all(crate::app_config_dir());
                    let _ = std::fs::write(cache_path(), json);
                }
            }
            if let Ok(mut s) = state.lock() {
                *s = match result {
                    Ok(r) => ScanState::Done(Arc::new(r)),
                    Err(e) => ScanState::Failed(e),
                };
            }
            on_done();
        });
    }
}

/// The helper, set up to load libobs from `obs_dir` (no console window).
pub(crate) fn helper_command(obs_dir: &Path) -> Result<Command, String> {
    let helper = helper_path().ok_or(
        "obs-next-plugin-host wasn't found next to OBS Next (build it with `cargo build`)",
    )?;
    // libobs and plugins load their DLLs from OBS's folder.
    let path_var = {
        let mut paths = vec![obs_dir.to_path_buf()];
        if let Some(old) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&old));
        }
        std::env::join_paths(paths).map_err(|e| e.to_string())?
    };
    let mut cmd = Command::new(helper);
    cmd.arg("--obs-dir")
        .arg(obs_dir)
        .current_dir(obs_dir)
        .env("PATH", path_var);
    // Load libobs on OBS Next's GPU (shared textures only work on one adapter).
    if let Some((lo, hi)) = super::capture::ADAPTER_LUID.lock().ok().and_then(|l| *l) {
        cmd.arg("--adapter-luid").arg(format!("{lo}:{hi}"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    Ok(cmd)
}

/// Ties a plugin host (and the processes it starts: the browser's) to OBS
/// Next: Windows ends them the moment OBS Next ends, even if it crashes.
/// Before, a host could outlive it for minutes (stuck in plugins' shutdown
/// code) still holding the browser's profile and devices, and the next
/// session's browser sources and cameras failed.
#[cfg(windows)]
pub(crate) fn end_with_us(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use win62::Win32::Foundation::HANDLE;
    use win62::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    // One job for OBS Next's lifetime: its handle closes when we exit.
    static JOB: OnceLock<Option<isize>> = OnceLock::new();
    let job = JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(None, None).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .ok()?;
        Some(job.0 as isize)
    });
    if let Some(job) = *job {
        unsafe {
            let _ = AssignProcessToJobObject(
                HANDLE(job as *mut std::ffi::c_void),
                HANDLE(child.as_raw_handle()),
            );
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn end_with_us(_child: &std::process::Child) {}

fn run_helper(obs_dir: &Path) -> Result<HostReport, String> {
    let mut cmd = helper_command(obs_dir)?;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("couldn't start plugin host: {e}"))?;
    end_with_us(&child);

    // Drain stdout/stderr while waiting, so a large report can't fill the pipe.
    fn drain(
        pipe: Option<impl std::io::Read + Send + 'static>,
    ) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    }
    let out_reader = drain(child.stdout.take());
    let err_reader = drain(child.stderr.take());

    // Plugins occasionally hang on load: give up after a while.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() > deadline => {
                let _ = child.kill();
                return Err("plugin host timed out while loading plugins".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    };
    struct Output {
        status: std::process::ExitStatus,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    }
    let output = Output {
        status,
        stdout: out_reader.join().unwrap_or_default(),
        stderr: err_reader.join().unwrap_or_default(),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with('{'));
    match line.and_then(|l| serde_json::from_str::<HostReport>(l).ok()) {
        Some(report) => match &report.error {
            Some(e) => Err(e.clone()),
            None => Ok(report),
        },
        None => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let tail: Vec<&str> = stderr.lines().rev().take(3).collect();
            Err(format!(
                "plugin host stopped unexpectedly ({}){}",
                output.status,
                if tail.is_empty() {
                    String::new()
                } else {
                    format!(": {}", tail.into_iter().rev().collect::<Vec<_>>().join(" "))
                }
            ))
        }
    }
}
