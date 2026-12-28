//! OBS Next plugin host.
//!
//! Runs libobs (from the user's own OBS Studio install) in a separate process,
//! so a misbehaving plugin can never crash OBS Next itself.
//!
//! Phase 1: load libobs and every installed plugin, then report the modules
//! and the source / filter / transition types they provide as one JSON line.
//!
//! Phase 2 (`--serve`): stays running, creates OBS sources on request and
//! renders each into GPU textures shared zero-copy with OBS Next (see
//! `plugin_protocol::HostCmd` / `HostEvent`).
//!
//! Usage: obs-next-plugin-host --obs-dir <folder containing obs.dll>
//!        [--serve --canvas 1920x1080 --fps 30 --adapter-luid <low>:<high>]
//! (OBS Next launches it with that folder as the working directory and on
//! PATH, so libobs and plugins find their DLLs and data files.)

#[path = "../plugin_protocol.rs"]
mod plugin_protocol;

use plugin_protocol::{EncoderInfo, HostReport, ModuleInfo, TypeInfo};
use std::ffi::{c_char, c_void, CStr, CString};
use std::io::Write;
use std::path::{Path, PathBuf};

/// OBS Studio modules that only add to its own window (see `boot`).
const UI_ONLY_MODULES: &[&str] = &[
    "obs-websocket",
    "frontend-tools",
    "decklink-output-ui",
    "aja-output-ui",
    "decklink-captions",
];

// libobs output flags (obs-source.h).
const OBS_SOURCE_VIDEO: u32 = 1 << 0;
const OBS_SOURCE_AUDIO: u32 = 1 << 1;
const OBS_SOURCE_DEPRECATED: u32 = 1 << 8;
/// Takes mouse / keyboard input (OBS's Interact window).
const OBS_SOURCE_INTERACTION: u32 = 1 << 5;
/// Obsolete or disabled types (e.g. the first Noise Suppression): OBS hides
/// them from its menus (they still load for old scenes).
const OBS_SOURCE_CAP_DISABLED: u32 = 1 << 10;

#[repr(C)]
struct ModuleFailureInfo {
    failed_modules: *mut *mut c_char,
    count: usize,
    /// Streamlabs' libobs only (it writes it; OBS's leaves it alone).
    _failures: *mut c_void,
}

/// The libobs is Streamlabs Desktop's ("32.1.1sl33"): a fork with a few
/// structs laid out differently (`obs_video_info`), set once at start.
static STREAMLABS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn is_streamlabs_version(v: &str) -> bool {
    // Digits and dots, then "sl" and the fork's own number.
    v.split_once("sl")
        .is_some_and(|(base, rest)| {
            !base.is_empty()
                && base.chars().all(|c| c.is_ascii_digit() || c == '.')
                && rest.chars().all(|c| c.is_ascii_digit())
        })
}

/// Streamlabs Desktop's layout: libobs, `obs-plugins/64bit` and `data/`
/// side by side (OBS Studio: `bin/64bit` two levels below them).
fn install_root(obs_dir: &Path) -> Option<PathBuf> {
    if obs_dir.join("obs-plugins").is_dir() {
        Some(obs_dir.to_path_buf())
    } else {
        obs_dir.parent().and_then(|p| p.parent()).map(Path::to_path_buf)
    }
}

type ObsModule = c_void;
/// `log_handler_t`; on Windows x64 a `va_list` is a plain pointer.
type LogHandler = unsafe extern "C" fn(i32, *const c_char, *mut c_void, *mut c_void);

/// While true, libobs debug messages are logged too (module loading).
static VERBOSE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// libobs logs to stdout by default, which would interleave with our JSON.
/// Keep stdout for the protocol; errors go to stderr (unformatted).
unsafe extern "C" fn quiet_log(
    level: i32,
    format: *const c_char,
    args: *mut c_void,
    _: *mut c_void,
) {
    if format.is_null() {
        return;
    }
    // Formatted like OBS Studio's own log (printf-style message + va_list).
    #[cfg(windows)]
    let text = {
        #[link(name = "legacy_stdio_definitions")]
        extern "C" {
            fn vsnprintf(
                buf: *mut c_char,
                len: usize,
                format: *const c_char,
                args: *mut c_void,
            ) -> i32;
        }
        let mut buf = vec![0 as c_char; 4096];
        vsnprintf(buf.as_mut_ptr(), buf.len(), format, args);
        CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
    };
    #[cfg(not(windows))]
    let text = {
        let _ = args;
        CStr::from_ptr(format).to_string_lossy().into_owned()
    };
    // Browser pages' own console messages (obs-browser logs `console.log`
    // as debug): kept, up to a limit, so overlays can be diagnosed.
    static PAGE_LINES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    const PAGE_LINES_MAX: u32 = 2000;
    let page_console = text.starts_with("[obs-browser:")
        && PAGE_LINES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < PAGE_LINES_MAX;
    let tag = match level {
        l if l <= 100 => "error",
        l if l <= 200 => "warning",
        l if l <= 300 => "info",
        _ if VERBOSE.load(std::sync::atomic::Ordering::Relaxed) || page_console => "debug",
        _ => return, // debug: too chatty
    };
    log_line(&format!("{tag}: {text}"));
}

/// Append to the log file given with `--log` (plugin-host.log).
fn log_line(line: &str) {
    use std::sync::{Mutex, OnceLock};
    static FILE: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    let file = FILE.get_or_init(|| {
        let path = std::env::args().skip_while(|a| a != "--log").nth(1)?;
        let f = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)
            .ok()?;
        Some(Mutex::new(f))
    });
    if let Some(Ok(mut f)) = file.as_ref().map(|f| f.lock()) {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let _ = writeln!(f, "[{t:.3}] {line}");
    }
}
type EnumModuleCb = unsafe extern "C" fn(param: *mut c_void, module: *mut ObsModule);

/// The libobs functions we use (names and signatures from obs.h).
struct Obs {
    _lib: libloading::Library,
    startup: unsafe extern "C" fn(*const c_char, *const c_char, *mut c_void) -> bool,
    set_log_handler: Option<unsafe extern "C" fn(LogHandler, *mut c_void)>,
    /// OBS 32+.
    add_disabled_module: Option<unsafe extern "C" fn(*const c_char)>,
    version: unsafe extern "C" fn() -> *const c_char,
    add_module_path: unsafe extern "C" fn(*const c_char, *const c_char),
    /// libobs's own data (effects) from another folder (OBS 30+).
    add_data_path: Option<unsafe extern "C" fn(*const c_char)>,
    load_all_modules2: Option<unsafe extern "C" fn(*mut ModuleFailureInfo)>,
    load_all_modules: unsafe extern "C" fn(),
    failure_free: Option<unsafe extern "C" fn(*mut ModuleFailureInfo)>,
    post_load_modules: unsafe extern "C" fn(),
    open_module:
        Option<unsafe extern "C" fn(*mut *mut ObsModule, *const c_char, *const c_char) -> i32>,
    init_module: Option<unsafe extern "C" fn(*mut ObsModule) -> bool>,
    /// Checks a DLL's exports without loading it (util/platform.h).
    is_obs_plugin: Option<unsafe extern "C" fn(*const c_char) -> bool>,
    enum_inputs: unsafe extern "C" fn(usize, *mut *const c_char) -> bool,
    enum_filters: unsafe extern "C" fn(usize, *mut *const c_char) -> bool,
    enum_transitions: unsafe extern "C" fn(usize, *mut *const c_char) -> bool,
    display_name: unsafe extern "C" fn(*const c_char) -> *const c_char,
    output_flags: unsafe extern "C" fn(*const c_char) -> u32,
    enum_modules: unsafe extern "C" fn(EnumModuleCb, *mut c_void),
    module_name: unsafe extern "C" fn(*mut ObsModule) -> *const c_char,
    module_file: unsafe extern "C" fn(*mut ObsModule) -> *const c_char,
    module_description: unsafe extern "C" fn(*mut ObsModule) -> *const c_char,
    module_binary_path: unsafe extern "C" fn(*mut ObsModule) -> *const c_char,
    // Encoders (optional: only for the list).
    enum_encoders: Option<unsafe extern "C" fn(usize, *mut *const c_char) -> bool>,
    encoder_codec: Option<unsafe extern "C" fn(*const c_char) -> *const c_char>,
    encoder_type: Option<unsafe extern "C" fn(*const c_char) -> i32>,
    encoder_name: Option<unsafe extern "C" fn(*const c_char) -> *const c_char>,
    encoder_caps: Option<unsafe extern "C" fn(*const c_char) -> u32>,
}

impl Obs {
    unsafe fn load(dir: &Path) -> Result<Self, String> {
        let file = if cfg!(windows) {
            "obs.dll"
        } else if cfg!(target_os = "macos") {
            "libobs.framework/libobs"
        } else {
            "libobs.so.0"
        };
        let lib = libloading::Library::new(dir.join(file))
            .map_err(|e| format!("couldn't load {file}: {e}"))?;

        Ok(Self {
            startup: sym(&lib, "obs_startup")?,
            set_log_handler: sym(&lib, "base_set_log_handler").ok(),
            add_disabled_module: sym(&lib, "obs_add_disabled_module").ok(),
            version: sym(&lib, "obs_get_version_string")?,
            add_module_path: sym(&lib, "obs_add_module_path")?,
            add_data_path: sym(&lib, "obs_add_data_path").ok(),
            load_all_modules2: sym(&lib, "obs_load_all_modules2").ok(),
            load_all_modules: sym(&lib, "obs_load_all_modules")?,
            failure_free: sym(&lib, "obs_module_failure_info_free").ok(),
            post_load_modules: sym(&lib, "obs_post_load_modules")?,
            open_module: sym(&lib, "obs_open_module").ok(),
            init_module: sym(&lib, "obs_init_module").ok(),
            is_obs_plugin: sym(&lib, "os_is_obs_plugin").ok(),
            enum_inputs: sym(&lib, "obs_enum_input_types")?,
            enum_filters: sym(&lib, "obs_enum_filter_types")?,
            enum_transitions: sym(&lib, "obs_enum_transition_types")?,
            display_name: sym(&lib, "obs_source_get_display_name")?,
            output_flags: sym(&lib, "obs_get_source_output_flags")?,
            enum_modules: sym(&lib, "obs_enum_modules")?,
            module_name: sym(&lib, "obs_get_module_name")?,
            module_file: sym(&lib, "obs_get_module_file_name")?,
            module_description: sym(&lib, "obs_get_module_description")?,
            module_binary_path: sym(&lib, "obs_get_module_binary_path")?,
            enum_encoders: sym(&lib, "obs_enum_encoder_types").ok(),
            encoder_codec: sym(&lib, "obs_get_encoder_codec").ok(),
            encoder_type: sym(&lib, "obs_get_encoder_type").ok(),
            encoder_name: sym(&lib, "obs_encoder_get_display_name").ok(),
            encoder_caps: sym(&lib, "obs_get_encoder_caps").ok(),
            _lib: lib,
        })
    }
}

/// Copy a function pointer out of the library (its type comes from the field).
unsafe fn sym<T: Copy>(lib: &libloading::Library, name: &str) -> Result<T, String> {
    let mut bytes = name.as_bytes().to_vec();
    bytes.push(0);
    let s: libloading::Symbol<T> = lib
        .get(&bytes)
        .map_err(|e| format!("libobs is missing {name}: {e}"))?;
    Ok(*s)
}

unsafe fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}

/// Folders that hold user-installed plugins (each as `<module>/bin/64bit`
/// + `<module>/data`), in the order OBS itself searches them.
fn third_party_plugin_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(pd) = std::env::var_os("ProgramData") {
        roots.push(PathBuf::from(pd).join("obs-studio").join("plugins"));
    }
    if let Some(ad) = std::env::var_os("APPDATA") {
        roots.push(PathBuf::from(ad).join("obs-studio").join("plugins"));
    }
    roots
}

fn is_third_party(path: &str) -> bool {
    let p = path.replace('/', "\\").to_lowercase();
    third_party_plugin_roots().iter().any(|r| {
        let r = r.to_string_lossy().replace('/', "\\").to_lowercase();
        p.starts_with(&r)
    })
}

unsafe fn enum_types(
    obs: &Obs,
    f: unsafe extern "C" fn(usize, *mut *const c_char) -> bool,
) -> Vec<TypeInfo> {
    let mut out = Vec::new();
    let mut idx = 0usize;
    loop {
        let mut id: *const c_char = std::ptr::null();
        if !f(idx, &mut id) {
            break;
        }
        idx += 1;
        if id.is_null() {
            continue;
        }
        let flags = (obs.output_flags)(id);
        let id_str = cstr(id);
        let name = cstr((obs.display_name)(id));
        out.push(TypeInfo {
            name: if name.is_empty() {
                id_str.clone()
            } else {
                name
            },
            id: id_str,
            video: flags & OBS_SOURCE_VIDEO != 0,
            audio: flags & OBS_SOURCE_AUDIO != 0,
            deprecated: flags & (OBS_SOURCE_DEPRECATED | OBS_SOURCE_CAP_DISABLED) != 0,
            interactive: flags & OBS_SOURCE_INTERACTION != 0,
        });
    }
    out
}

/// OBS encoders: (id, display name, codec, video?).
unsafe fn enum_encoders(obs: &Obs) -> Vec<EncoderInfo> {
    let (Some(f), Some(codec), Some(kind), Some(name)) = (
        obs.enum_encoders,
        obs.encoder_codec,
        obs.encoder_type,
        obs.encoder_name,
    ) else {
        return Vec::new();
    };
    // enum obs_encoder_type: OBS_ENCODER_AUDIO = 0, OBS_ENCODER_VIDEO = 1.
    const OBS_ENCODER_VIDEO: i32 = 1;
    // obs-encoder.h: types OBS Studio doesn't list (old versions, and
    // fallbacks it picks by itself, like AMF's non-texture encoder).
    const OBS_ENCODER_CAP_DEPRECATED: u32 = 1 << 0;
    const OBS_ENCODER_CAP_INTERNAL: u32 = 1 << 3;
    let mut out = Vec::new();
    let mut idx = 0usize;
    loop {
        let mut id: *const c_char = std::ptr::null();
        if !f(idx, &mut id) {
            break;
        }
        idx += 1;
        if id.is_null() {
            continue;
        }
        let id_str = cstr(id);
        let display = cstr(name(id));
        out.push(EncoderInfo {
            name: if display.is_empty() {
                id_str.clone()
            } else {
                display
            },
            codec: cstr(codec(id)),
            video: kind(id) == OBS_ENCODER_VIDEO,
            hidden: obs.encoder_caps.is_some_and(|caps| {
                caps(id) & (OBS_ENCODER_CAP_DEPRECATED | OBS_ENCODER_CAP_INTERNAL) != 0
            }),
            id: id_str,
        });
    }
    out
}

/// Programs OBS's plugins start from *the running program's folder*:
/// the NVENC / AMF / QSV GPU tests (`obs-nvenc-test.exe`…; without them
/// those encoders report no hardware) and the recording / SRT muxer
/// (`obs-ffmpeg-mux.exe`; without it OBS's file and SRT outputs fail with
/// "Unable to start the recording helper process"). Copy them next to the
/// helper from the OBS install. (Their DLLs are found through PATH and the
/// working folder, both OBS's.)
fn copy_obs_programs(obs_dir: &Path) {
    let Some(here) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    else {
        return;
    };
    for name in [
        "obs-nvenc-test.exe",
        "obs-amf-test.exe",
        "obs-qsv-test.exe",
        "obs-ffmpeg-mux.exe",
    ] {
        let from = obs_dir.join(name);
        let to = here.join(name);
        let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).ok();
        if size(&from).is_some() && size(&from) != size(&to) {
            if let Err(e) = std::fs::copy(&from, &to) {
                log_line(&format!(
                    "obs-next: couldn't copy {name} next to the helper: {e}"
                ));
            }
        }
    }
}

struct EnumCtx<'a> {
    obs: &'a Obs,
    modules: Vec<ModuleInfo>,
}

unsafe extern "C" fn on_module(param: *mut c_void, module: *mut ObsModule) {
    let ctx = &mut *(param as *mut EnumCtx);
    let path = cstr((ctx.obs.module_binary_path)(module));
    let file = cstr((ctx.obs.module_file)(module));
    let name = cstr((ctx.obs.module_name)(module));
    ctx.modules.push(ModuleInfo {
        name: if name.is_empty() { file.clone() } else { name },
        file,
        description: cstr((ctx.obs.module_description)(module)),
        third_party: is_third_party(&path),
        path,
    });
}

fn run(obs_dir: &Path, cfg: &live::Config) -> HostReport {
    let mut report = HostReport {
        obs_dir: obs_dir.display().to_string(),
        ..Default::default()
    };
    unsafe {
        let obs = match Obs::load(obs_dir) {
            Ok(o) => o,
            Err(e) => {
                report.error = Some(e);
                return report;
            }
        };
        report.obs_version = cstr((obs.version)());

        // Same setup as OBS Studio (video + audio before modules); if this
        // GPU can't start libobs video, still list what loads without it.
        let reset = || -> Result<(), String> {
            if let Err(e) = live::reset_av(obs_dir, cfg) {
                eprintln!("{e}");
            }
            Ok(())
        };
        if let Err(e) = boot(&obs, obs_dir, &mut report, Some(&reset)) {
            report.error = Some(e);
            return report;
        }

        let mut ctx = EnumCtx {
            obs: &obs,
            modules: Vec::new(),
        };
        (obs.enum_modules)(on_module, &mut ctx as *mut EnumCtx as *mut c_void);
        report.modules = ctx.modules;
        report.inputs = enum_types(&obs, obs.enum_inputs);
        report.filters = enum_types(&obs, obs.enum_filters);
        report.transitions = enum_types(&obs, obs.enum_transitions);
        report.encoders = enum_encoders(&obs);

        // Note: no obs_shutdown(). Some plugins misbehave on unload; the
        // process exits right after reporting, which frees everything anyway.
        std::mem::forget(obs);
    }
    report
}

/// Where plugins keep their settings and data: `%APPDATA%\OBS-Next\plugin_config`
/// (it used to be in the temp folder, which Windows may clear).
///
/// The first time, obs-browser's profile is copied from OBS Studio's
/// (cookies, local storage, site permissions), so browser overlays start
/// with what they had there: logins, saved settings, pairings with
/// companion apps. Caches aren't copied; OBS Studio's files are only read.
fn plugin_config_dir() -> PathBuf {
    let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) else {
        return std::env::temp_dir().join("obs-next-plugin-host");
    };
    let config = appdata.join("OBS-Next").join("plugin_config");
    let browser = config.join("obs-browser");
    let from_obs = appdata
        .join("obs-studio")
        .join("plugin_config")
        .join("obs-browser");
    // Before: a throwaway profile in the temp folder.
    let from_temp = std::env::temp_dir()
        .join("obs-next-plugin-host")
        .join("obs-browser");
    let source = [from_obs, from_temp].into_iter().find(|d| d.is_dir());
    // Files OBS Studio had open during the copy (one relative path a line):
    // copied at a later start, while it's closed.
    let pending = config.join("obs-browser-pending.txt");
    let Some(source) = source else {
        return config;
    };
    if !browser.exists() {
        let mut copied = 0usize;
        let mut skipped = Vec::new();
        copy_profile(&source, &browser, Path::new(""), &mut copied, &mut skipped);
        log_line(&format!(
            "obs-next: browser profile copied from {} ({copied} files{})",
            source.display(),
            if skipped.is_empty() {
                String::new()
            } else {
                format!(
                    ", {} in use and skipped: they're copied at a later start while OBS \
                     Studio is closed",
                    skipped.len()
                )
            }
        ));
        if !skipped.is_empty() {
            let list: Vec<String> = skipped.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            let _ = std::fs::write(&pending, list.join("\n"));
        }
    } else if let Ok(list) = std::fs::read_to_string(&pending) {
        let (mut copied, mut left) = (0usize, Vec::new());
        for rel in list.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let (from, to) = (source.join(rel), browser.join(rel));
            // Already there (made since), gone from OBS Studio, or a
            // database journal (one from later than the database copied
            // then would corrupt it): nothing to do.
            let lower = rel.to_ascii_lowercase();
            if to.exists()
                || !from.is_file()
                || [".obs-next", "-journal", "-wal", "-shm"].iter().any(|s| lower.ends_with(s))
            {
                continue;
            }
            if let Some(dir) = to.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            match std::fs::copy(&from, &to) {
                Ok(_) => copied += 1,
                Err(_) => left.push(rel.to_string()),
            }
        }
        if left.is_empty() {
            let _ = std::fs::remove_file(&pending);
        } else {
            let _ = std::fs::write(&pending, left.join("\n"));
        }
        if copied > 0 || !left.is_empty() {
            log_line(&format!(
                "obs-next: browser profile completed from {} ({copied} files{})",
                source.display(),
                if left.is_empty() {
                    String::new()
                } else {
                    format!(", {} still in use: close OBS Studio", left.len())
                }
            ));
        }
    }
    config
}

/// Copy a Chromium profile folder, skipping caches and lock files. `rel`:
/// where `from` is inside the profile; files that couldn't be read (in use)
/// go into `skipped` by their path inside the profile.
fn copy_profile(from: &Path, to: &Path, rel: &Path, copied: &mut usize, skipped: &mut Vec<PathBuf>) {
    const SKIP: &[&str] = &[
        "cache",
        "code cache",
        "gpucache",
        "grshadercache",
        "shadercache",
        "graphitedawncache",
        "dawncache",
        "dawngraphitecache",
        "dawnwebgpucache",
        "crashpad",
        "lockfile",
        "singletonlock",
        "singletoncookie",
        "singletonsocket",
    ];
    let Ok(entries) = std::fs::read_dir(from) else {
        return;
    };
    if std::fs::create_dir_all(to).is_err() {
        return;
    }
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if SKIP.contains(&name.as_str()) || (name.starts_with("debug") && name.ends_with(".log")) {
            continue;
        }
        let path = entry.path();
        let target = to.join(entry.file_name());
        let inside = rel.join(entry.file_name());
        match entry.file_type() {
            Ok(t) if t.is_dir() => copy_profile(&path, &target, &inside, copied, skipped),
            Ok(t) if t.is_file() => match std::fs::copy(&path, &target) {
                Ok(_) => *copied += 1,
                Err(_) => skipped.push(inside),
            },
            _ => {}
        }
    }
}

/// Start libobs and load every module. `reset` (live mode) sets up video and
/// audio first: many plugins need the graphics subsystem while loading.
unsafe fn boot(
    obs: &Obs,
    obs_dir: &Path,
    report: &mut HostReport,
    reset: Option<&dyn Fn() -> Result<(), String>>,
) -> Result<(), String> {
    {
        // Our own module config folder, so OBS Studio's settings are never
        // touched (plugins keep their data there; obs-browser its profile).
        let config = plugin_config_dir();
        let _ = std::fs::create_dir_all(&config);
        if let Some(set) = obs.set_log_handler {
            set(quiet_log, std::ptr::null_mut());
        }
        let locale = CString::new("en-US").unwrap();
        let config_c = CString::new(config.to_string_lossy().as_bytes()).unwrap_or_default();
        let version = cstr((obs.version)());
        // By its version ("32.1.1sl33"), or by where it lives: Streamlabs
        // Desktop keeps libobs in obs-studio-node, whatever it calls itself.
        let in_streamlabs = obs_dir
            .ancestors()
            .any(|a| a.file_name().is_some_and(|n| n.eq_ignore_ascii_case("obs-studio-node")));
        if is_streamlabs_version(&version) || in_streamlabs {
            STREAMLABS.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        // Debug builds: OBSNEXT_LAYOUT=obs|streamlabs forces the guess (to
        // test the fallback in `reset_av`).
        #[cfg(debug_assertions)]
        match std::env::var("OBSNEXT_LAYOUT").as_deref() {
            Ok("obs") => STREAMLABS.store(false, std::sync::atomic::Ordering::Relaxed),
            Ok("streamlabs") => STREAMLABS.store(true, std::sync::atomic::Ordering::Relaxed),
            _ => {}
        }
        log_line(&format!(
            "obs-next: libobs {version} from {} ({} layout)",
            obs_dir.display(),
            if STREAMLABS.load(std::sync::atomic::Ordering::Relaxed) { "Streamlabs" } else { "OBS Studio" }
        ));
        // libobs looks for its effects in ../../data/libobs; Streamlabs'
        // sits in data/libobs next to it.
        let beside = obs_dir.join("data").join("libobs");
        if beside.is_dir() {
            if let Some(add) = obs.add_data_path {
                let mut p = beside.to_string_lossy().replace('\\', "/");
                p.push('/');
                if let Ok(c) = CString::new(p) {
                    add(c.as_ptr());
                }
            }
        }
        if !(obs.startup)(locale.as_ptr(), config_c.as_ptr(), std::ptr::null_mut()) {
            return Err("libobs failed to start".into());
        }
        if let Some(reset) = reset {
            reset()?;
        }

        // Frontend shim: modules that only extend OBS Studio's own window.
        // obs-websocket is replaced by OBS Next's native server (and would
        // fight it for port 4455); the rest need OBS Studio's Qt UI. Plugins
        // that merely call obs_frontend_* still load: OBS's frontend-api DLL
        // answers them with safe defaults when no frontend is attached.
        if let Some(disable) = obs.add_disabled_module {
            for name in UI_ONLY_MODULES {
                if let Ok(c) = CString::new(*name) {
                    disable(c.as_ptr());
                    report.disabled.push(name.to_string());
                }
            }
        }

        // User plugin folders, like OBS Studio does.
        for root in third_party_plugin_roots() {
            let bin = root.join("%module%").join("bin").join("64bit");
            let data = root.join("%module%").join("data");
            if let (Ok(b), Ok(d)) = (
                CString::new(bin.to_string_lossy().as_bytes()),
                CString::new(data.to_string_lossy().as_bytes()),
            ) {
                (obs.add_module_path)(b.as_ptr(), d.as_ptr());
            }
        }

        VERBOSE.store(true, std::sync::atomic::Ordering::Relaxed);
        match obs.load_all_modules2 {
            Some(load2) => {
                let mut info = ModuleFailureInfo {
                    failed_modules: std::ptr::null_mut(),
                    count: 0,
                    _failures: std::ptr::null_mut(),
                };
                load2(&mut info);
                for i in 0..info.count {
                    let p = *info.failed_modules.add(i);
                    report.failed.push(cstr(p));
                }
                if let Some(free) = obs.failure_free {
                    free(&mut info);
                }
            }
            None => (obs.load_all_modules)(),
        }
        // Whatever libobs's own search missed (newer libobs leaves finding
        // OBS's built-in plugins to OBS Studio's window): open each plugin
        // DLL directly, skipping ones already loaded.
        load_missing_modules(obs, obs_dir, report);
        VERBOSE.store(false, std::sync::atomic::Ordering::Relaxed);
        (obs.post_load_modules)();

        unsafe extern "C" fn count(param: *mut c_void, _m: *mut ObsModule) {
            *(param as *mut usize) += 1;
        }
        let mut n = 0usize;
        (obs.enum_modules)(count, &mut n as *mut usize as *mut c_void);
        log_line(&format!("obs-next: {n} plugin modules loaded"));
    }
    Ok(())
}

/// `<name>.dll` inside `dir`, searched up to `depth` folders deep
/// (64-bit folders first, so a 32-bit copy is never picked).
fn find_named_dll(dir: &Path, name: &str, depth: u32) -> Option<PathBuf> {
    let want = format!("{name}.dll");
    let direct = dir.join(&want);
    if direct.is_file() {
        return Some(direct);
    }
    if depth == 0 {
        return None;
    }
    let mut subdirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter(|p| {
            // Skip data (no binaries) and 32-bit folders.
            let n = p
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            n != "data" && n != "32bit" && n != "locale" && n != "locales"
        })
        .collect();
    subdirs.sort_by_key(|p| {
        let n = p
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        // bin and 64bit first.
        (n != "bin" && n != "64bit", n)
    });
    subdirs
        .iter()
        .find_map(|d| find_named_dll(d, name, depth - 1))
}

/// Open every plugin DLL that libobs hasn't loaded yet: OBS's built-in
/// ones (OBS 33+: `<OBS>/core/<name>/`; older: `<OBS>/obs-plugins/64bit/<name>.dll`
/// + `<OBS>/data/obs-plugins/<name>`)
/// and user plugins (`<root>/<name>/bin/64bit/<name>.dll` + `<root>/<name>/data`).
unsafe fn load_missing_modules(obs: &Obs, obs_dir: &Path, report: &mut HostReport) {
    let (Some(open), Some(init)) = (obs.open_module, obs.init_module) else {
        log_line("obs-next: this libobs can't open modules directly");
        return;
    };

    // Names already loaded (by libobs's own search).
    unsafe extern "C" fn collect(param: *mut c_void, m: *mut ObsModule) {
        let (obs, names) = &mut *(param as *mut (&Obs, Vec<String>));
        let file = cstr((obs.module_file)(m));
        let name = Path::new(&file)
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        names.push(name);
    }
    let mut ctx: (&Obs, Vec<String>) = (obs, Vec::new());
    (obs.enum_modules)(collect, &mut ctx as *mut (&Obs, Vec<String>) as *mut c_void);
    let mut loaded = ctx.1;

    // (name, dll, data dir)
    let mut candidates: Vec<(String, PathBuf, PathBuf)> = Vec::new();
    if let Some(root) = install_root(obs_dir) {
        // OBS 33+: each built-in plugin has its own folder under <OBS>/core
        // (core/<name>/... <name>.dll, data in core/<name>/data).
        let core = root.join("core");
        if let Ok(rd) = std::fs::read_dir(&core) {
            let mut dirs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            for dir in dirs {
                let Some(name) = dir.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                    continue;
                };
                match find_named_dll(&dir, &name, 3) {
                    Some(dll) => candidates.push((name, dll, dir.join("data"))),
                    None => log_line(&format!(
                        "obs-next: no {name}.dll found in {}",
                        dir.display()
                    )),
                }
            }
        }
        // Older layout (and plugins installers still drop here).
        let bin = root.join("obs-plugins").join("64bit");
        let data = root.join("data").join("obs-plugins");
        match std::fs::read_dir(&bin) {
            Ok(rd) => {
                let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
                files.sort();
                for f in files {
                    let is_dll = f.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll"));
                    if let (true, Some(stem)) = (is_dll, f.file_stem()) {
                        let name = stem.to_string_lossy().into_owned();
                        candidates.push((name.clone(), f.clone(), data.join(&name)));
                    }
                }
            }
            Err(e) => log_line(&format!("obs-next: can't read {}: {e}", bin.display())),
        }
    }
    for root in third_party_plugin_roots() {
        let Ok(rd) = std::fs::read_dir(&root) else {
            continue;
        };
        for e in rd.flatten() {
            let dir = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let dll = dir.join("bin").join("64bit").join(format!("{name}.dll"));
            if dll.is_file() {
                candidates.push((name, dll, dir.join("data")));
            }
        }
    }

    let fwd = |p: &Path| p.to_string_lossy().replace('\\', "/");
    // If libobs's export check rejects every DLL, it's the check that's
    // broken (that would also explain libobs loading nothing): don't use it.
    let check = obs.is_obs_plugin.filter(|is_plugin| {
        let any = candidates.iter().any(|(_, dll, _)| {
            CString::new(fwd(dll).as_bytes()).is_ok_and(|c| (*is_plugin)(c.as_ptr()))
        });
        if !any {
            log_line("obs-next: libobs's plugin check rejects every DLL; trying them anyway");
        }
        any
    });
    let (mut ok, mut skipped) = (0usize, 0usize);
    for (name, dll, data) in candidates {
        let key = name.to_lowercase();
        if loaded.contains(&key) {
            skipped += 1;
            continue;
        }
        // DLLs that sit next to the plugins but aren't plugins (the browser's
        // Chromium runtime and its GPU libraries). Loading and unloading
        // these early can break obs-browser, so never open them.
        const NOT_PLUGINS: &[&str] = &[
            "libcef",
            "chrome_elf",
            "d3dcompiler_47",
            "libegl",
            "libglesv2",
            "vk_swiftshader",
            "vulkan-1",
        ];
        if NOT_PLUGINS.contains(&key.as_str())
            || UI_ONLY_MODULES
                .iter()
                .any(|m| m.eq_ignore_ascii_case(&name))
        {
            continue;
        }
        let (Ok(b), Ok(d)) = (
            CString::new(fwd(&dll).as_bytes()),
            CString::new(fwd(&data).as_bytes()),
        ) else {
            continue;
        };
        // Same check libobs's own loader makes: look for obs_module_load in
        // the export table without running the DLL.
        if let Some(is_plugin) = check {
            if !is_plugin(b.as_ptr()) {
                continue;
            }
        }
        // Let the plugin's own folder supply the DLLs it ships with
        // (obs-browser's Chromium runtime sits next to it in OBS 33+).
        if let Some(folder) = dll.parent() {
            add_dll_dir(folder);
        }
        let mut module: *mut ObsModule = std::ptr::null_mut();
        let code = open(&mut module, b.as_ptr(), d.as_ptr());
        if code != 0 || module.is_null() {
            let why = match code {
                -2 => "file not found or a DLL it needs is missing",
                -3 => "not an OBS plugin",
                -4 => "built for another OBS version",
                -5 => "skipped by libobs",
                _ => "failed to open",
            };
            log_line(&format!("obs-next: module {name}: {why} (code {code})"));
            report.failed.push(name);
            continue;
        }
        if init(module) {
            ok += 1;
            loaded.push(key);
        } else {
            log_line(&format!(
                "obs-next: module {name}: its load function failed"
            ));
            report.failed.push(name);
        }
    }
    log_line(&format!(
        "obs-next: opened {ok} modules directly ({skipped} were already loaded)"
    ));
}

/// Let DLLs that libobs and plugins load by name be found in OBS's folder
/// (they use search flags that ignore PATH and the working directory).
fn add_dll_dir(dir: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn AddDllDirectory(path: *const u16) -> *mut c_void;
        }
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            AddDllDirectory(wide.as_ptr());
        }
    }
    #[cfg(not(windows))]
    let _ = dir;
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut obs_dir = None;
    let mut live = live::Config::default();
    let mut serve = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--obs-dir" => obs_dir = args.next().map(PathBuf::from),
            "--serve" => serve = true,
            "--canvas" => {
                if let Some((w, h)) = args.next().as_deref().and_then(|v| v.split_once('x')) {
                    live.width = w.parse().unwrap_or(live.width);
                    live.height = h.parse().unwrap_or(live.height);
                }
            }
            "--audio-port" => live.audio_port = args.next().and_then(|v| v.parse().ok()),
            "--color-space" => {
                live.color_space = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|c| (1..=3).contains(c))
                    .unwrap_or(2)
            }
            "--color-range" => {
                live.color_range = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|r| (1..=2).contains(r))
                    .unwrap_or(1)
            }
            "--scale-type" => {
                live.scale_type = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|t| (1..=5).contains(t))
                    .unwrap_or(2)
            }
            "--sample-rate" => {
                live.sample_rate = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|r| [44_100, 48_000].contains(r))
                    .unwrap_or(48_000)
            }
            "--fps" => {
                // "60" or "60000/1001" (59.94).
                if let Some(v) = args.next() {
                    let (n, d) = v.split_once('/').unwrap_or((v.as_str(), "1"));
                    if let (Ok(n), Ok(d)) = (n.parse(), d.parse()) {
                        live.fps = n;
                        live.fps_den = d;
                    }
                }
            }
            "--adapter-luid" => {
                live.adapter_luid = args.next().as_deref().and_then(|v| {
                    let (lo, hi) = v.split_once(':')?;
                    Some((lo.parse().ok()?, hi.parse().ok()?))
                })
            }
            _ => {}
        }
    }
    if serve {
        let code = match obs_dir {
            Some(dir) => {
                let _ = std::env::set_current_dir(&dir);
                add_dll_dir(&dir);
                start_rtwq();
                load_debug_privilege();
                copy_obs_programs(&dir);
                live::serve(&dir, live)
            }
            None => {
                live::emit(&plugin_protocol::HostEvent::Fatal {
                    message: "missing --obs-dir".into(),
                });
                1
            }
        };
        // OBS Next closed our stdin: end now. (`exit` would run every
        // DLL's shutdown code, the browser's and plugins'; that could hang
        // for minutes, holding the browser's profile and devices so the
        // next session's sources failed, then crash.)
        end_now(code);
    }
    let report = match obs_dir {
        Some(dir) => {
            let _ = std::env::set_current_dir(&dir);
            add_dll_dir(&dir);
            copy_obs_programs(&dir);
            run(&dir, &live)
        }
        None => HostReport {
            error: Some("missing --obs-dir".into()),
            ..Default::default()
        },
    };
    let line = serde_json::to_string(&report).unwrap_or_else(|_| "{}".into());
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
    // Exit without running plugin/libobs destructors.
    end_now(0);
}

/// Ends the process at once, without DLLs' shutdown code (nothing left to
/// save: plugins save their settings as they go, and there's no
/// obs_shutdown() to run).
fn end_now(code: i32) -> ! {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    #[cfg(windows)]
    unsafe {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> isize;
            fn TerminateProcess(process: isize, code: u32) -> i32;
        }
        TerminateProcess(GetCurrentProcess(), code as u32);
    }
    std::process::exit(code)
}

/// Enable the debug and base-priority privileges, as OBS Studio's `main`
/// does (`load_debug_privilege`). Game capture needs the first to open and
/// hook some games (they only take effect when running as administrator);
/// the second lets libobs raise its GPU priority. Child processes (the
/// game capture inject helper) inherit them.
fn load_debug_privilege() {
    #[cfg(windows)]
    unsafe {
        #[repr(C)]
        struct Luid {
            low: u32,
            high: i32,
        }
        #[repr(C)]
        struct TokenPrivileges {
            count: u32,
            luid: Luid,
            attributes: u32,
        }
        #[link(name = "advapi32")]
        extern "system" {
            fn OpenProcessToken(process: isize, access: u32, token: *mut isize) -> i32;
            fn LookupPrivilegeValueW(system: *const u16, name: *const u16, luid: *mut Luid) -> i32;
            fn AdjustTokenPrivileges(
                token: isize,
                disable_all: i32,
                new: *const TokenPrivileges,
                len: u32,
                previous: *mut TokenPrivileges,
                returned: *mut u32,
            ) -> i32;
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> isize;
            fn CloseHandle(handle: isize) -> i32;
        }
        const TOKEN_ADJUST_PRIVILEGES: u32 = 0x0020;
        const TOKEN_QUERY: u32 = 0x0008;
        const SE_PRIVILEGE_ENABLED: u32 = 0x0002;
        let mut token = 0isize;
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        ) == 0
        {
            return;
        }
        for name in ["SeDebugPrivilege", "SeIncreaseBasePriorityPrivilege"] {
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let mut luid = Luid { low: 0, high: 0 };
            if LookupPrivilegeValueW(std::ptr::null(), wide.as_ptr(), &mut luid) == 0 {
                continue;
            }
            let tp = TokenPrivileges {
                count: 1,
                luid,
                attributes: SE_PRIVILEGE_ENABLED,
            };
            AdjustTokenPrivileges(
                token,
                0,
                &tp,
                std::mem::size_of::<TokenPrivileges>() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            // Succeeds without the privilege too (ERROR_NOT_ALL_ASSIGNED):
            // log what we got.
            #[link(name = "kernel32")]
            extern "system" {
                fn GetLastError() -> u32;
            }
            let err = GetLastError();
            log_line(&format!(
                "obs-next: {name} {}",
                if err == 0 {
                    "enabled"
                } else {
                    "not available (run as administrator to get it)"
                }
            ));
        }
        CloseHandle(token);
    }
}

/// Start Windows' real-time work queues, as OBS Studio's `main` does:
/// win-wasapi audio capture sources use them ("RTWQ setup failed
/// (0xC00D3E85)" and a slower capture thread otherwise). Kept loaded for
/// the life of the process.
fn start_rtwq() {
    #[cfg(windows)]
    unsafe {
        let Ok(lib) = libloading::Library::new("RTWorkQ.dll") else {
            return; // older Windows: sources use their own thread
        };
        if let Ok(startup) = lib.get::<unsafe extern "system" fn() -> i32>(b"RtwqStartup\0") {
            let hr = startup();
            if hr < 0 {
                log_line(&format!("obs-next: RtwqStartup failed (0x{hr:08X})"));
            }
        }
        std::mem::forget(lib);
    }
}

/// Live mode: OBS sources rendered into textures shared with OBS Next.
mod live {
    use super::plugin_protocol::{HostCmd, HostEvent};
    use super::*;
    use std::collections::HashMap;
    use std::io::BufRead;
    use std::sync::{mpsc, Mutex, OnceLock};

    pub struct Config {
        pub width: u32,
        pub height: u32,
        pub fps: u32,
        /// Frame rate denominator (1001 for 59.94).
        pub fps_den: u32,
        pub adapter_luid: Option<(u32, i32)>,
        /// OBS Next's local socket for source audio.
        pub audio_port: Option<u16>,
        /// libobs's audio rate (OBS encoders use it). OBS Next's mixer is
        /// 48 kHz: audio sent back is converted to that.
        pub sample_rate: u32,
        /// libobs `obs_scale_type` for scaling the canvas to an output's
        /// size (Settings → Video → Downscale filter).
        pub scale_type: i32,
        /// libobs `video_colorspace` / `video_range_type` for outputs
        /// (Settings → Video).
        pub color_space: i32,
        pub color_range: i32,
    }

    impl Default for Config {
        fn default() -> Self {
            Self {
                width: 1920,
                height: 1080,
                fps: 30,
                fps_den: 1,
                adapter_luid: None,
                audio_port: None,
                sample_rate: 48_000,
                scale_type: OBS_SCALE_BICUBIC,
                color_space: VIDEO_CS_709,
                color_range: VIDEO_RANGE_PARTIAL,
            }
        }
    }

    /// Events go through one writer thread, so the graphics thread never
    /// blocks on the pipe.
    static EVENTS: OnceLock<Mutex<mpsc::Sender<String>>> = OnceLock::new();

    pub fn emit(ev: &HostEvent) {
        let Ok(line) = serde_json::to_string(ev) else {
            return;
        };
        if let Some(tx) = EVENTS.get() {
            if let Ok(tx) = tx.lock() {
                let _ = tx.send(line);
                return;
            }
        }
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }

    fn start_writer() {
        let (tx, rx) = mpsc::channel::<String>();
        let _ = EVENTS.set(Mutex::new(tx));
        std::thread::spawn(move || {
            let mut out = std::io::stdout().lock();
            for line in rx {
                let _ = writeln!(out, "{line}");
                let _ = out.flush();
            }
        });
    }

    // libobs structs / constants (obs.h, graphics.h, video-io.h).
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct VideoInfo {
        graphics_module: *const c_char,
        fps_num: u32,
        fps_den: u32,
        base_width: u32,
        base_height: u32,
        output_width: u32,
        output_height: u32,
        output_format: i32,
        adapter: u32,
        gpu_conversion: bool,
        colorspace: i32,
        range: i32,
        scale_type: i32,
    }

    /// Streamlabs' `obs_video_info`: `initialized` first, `fps_type` after
    /// the frame rate.
    #[repr(C)]
    struct VideoInfoSl {
        initialized: bool,
        graphics_module: *const c_char,
        fps_num: u32,
        fps_den: u32,
        fps_type: u32,
        base_width: u32,
        base_height: u32,
        output_width: u32,
        output_height: u32,
        output_format: i32,
        adapter: u32,
        gpu_conversion: bool,
        colorspace: i32,
        range: i32,
        scale_type: i32,
    }

    /// Streamlabs' libobs gives an encoder audio only when its video comes
    /// from one of libobs's registered canvases (audio is mixed per canvas):
    /// each output's video settings get one (`obs_create_video_info`).
    /// Removing one restarts all of libobs's video, so they're kept and
    /// reused by settings: (settings, canvas, in use).
    static SL_CANVASES: Mutex<Vec<([u32; 11], usize, bool)>> = Mutex::new(Vec::new());

    fn sl_key(v: &VideoInfo) -> [u32; 11] {
        [
            v.fps_num,
            v.fps_den,
            v.base_width,
            v.base_height,
            v.output_width,
            v.output_height,
            v.output_format as u32,
            v.adapter,
            v.colorspace as u32,
            v.range as u32,
            v.scale_type as u32,
        ]
    }

    unsafe fn sl_canvas_acquire(v: &VideoInfo) -> Option<usize> {
        let key = sl_key(v);
        let mut pool = SL_CANVASES.lock().ok()?;
        if let Some(e) = pool.iter_mut().find(|e| e.0 == key && !e.2) {
            e.2 = true;
            return Some(e.1);
        }
        let lib = libloading::Library::new("obs.dll").ok()?;
        let create: libloading::Symbol<unsafe extern "C" fn() -> *mut VideoInfoSl> =
            lib.get(b"obs_create_video_info\0").ok()?;
        let ovi = create();
        if ovi.is_null() {
            return None;
        }
        // libobs's own (managed) block, in its layout. Not `initialized`:
        // that would make libobs render it as a canvas of its own too.
        std::ptr::write(
            ovi,
            VideoInfoSl {
                initialized: false,
                graphics_module: v.graphics_module,
                fps_num: v.fps_num,
                fps_den: v.fps_den,
                fps_type: 1,
                base_width: v.base_width,
                base_height: v.base_height,
                output_width: v.output_width,
                output_height: v.output_height,
                output_format: v.output_format,
                adapter: v.adapter,
                gpu_conversion: v.gpu_conversion,
                colorspace: v.colorspace,
                range: v.range,
                scale_type: v.scale_type,
            },
        );
        log_line(&format!(
            "obs-next: Streamlabs canvas {}x{} → {}x{} for outputs",
            v.base_width, v.base_height, v.output_width, v.output_height
        ));
        pool.push((key, ovi as usize, true));
        Some(ovi as usize)
    }

    fn sl_canvas_release(canvas: usize) {
        if let Ok(mut pool) = SL_CANVASES.lock() {
            if let Some(e) = pool.iter_mut().find(|e| e.1 == canvas) {
                e.2 = false;
            }
        }
    }

    impl VideoInfo {
        /// For libobs, in its own layout. Never freed: Streamlabs' libobs
        /// keeps the pointer a view's mix was made with (OBS copies it).
        fn leak_for_libobs(self) -> *mut c_void {
            if STREAMLABS.load(std::sync::atomic::Ordering::Relaxed) {
                Box::into_raw(Box::new(VideoInfoSl {
                    initialized: false,
                    graphics_module: self.graphics_module,
                    fps_num: self.fps_num,
                    fps_den: self.fps_den,
                    // What Streamlabs' own canvases use.
                    fps_type: 1,
                    base_width: self.base_width,
                    base_height: self.base_height,
                    output_width: self.output_width,
                    output_height: self.output_height,
                    output_format: self.output_format,
                    adapter: self.adapter,
                    gpu_conversion: self.gpu_conversion,
                    colorspace: self.colorspace,
                    range: self.range,
                    scale_type: self.scale_type,
                })) as *mut c_void
            } else {
                Box::into_raw(Box::new(self)) as *mut c_void
            }
        }
    }
    #[repr(C)]
    struct AudioInfo {
        samples_per_sec: u32,
        speakers: i32,
    }
    #[repr(C, align(16))]
    struct Vec4([f32; 4]);

    const VIDEO_FORMAT_NV12: i32 = 2;
    const VIDEO_CS_709: i32 = 2;
    const VIDEO_RANGE_PARTIAL: i32 = 1;
    const OBS_SCALE_BICUBIC: i32 = 2;
    const SPEAKERS_STEREO: i32 = 2;
    const GS_BGRA: i32 = 5;
    const GS_ZS_NONE: i32 = 0;
    const GS_CLEAR_COLOR: u32 = 1;
    const GS_BLEND_ZERO: i32 = 0;
    const GS_BLEND_ONE: i32 = 1;
    const GS_BLEND_SRCALPHA: i32 = 4;
    const GS_BLEND_INVSRCALPHA: i32 = 5;

    type P = *mut c_void;
    type DrawCb = unsafe extern "C" fn(P, u32, u32);

    /// libobs + graphics functions used in live mode.
    struct Api {
        data_from_json: unsafe extern "C" fn(*const c_char) -> P,
        data_release: unsafe extern "C" fn(P),
        type_display_name: unsafe extern "C" fn(*const c_char) -> *const c_char,
        source_create: unsafe extern "C" fn(*const c_char, *const c_char, P, P) -> P,
        source_release: unsafe extern "C" fn(P),
        /// Another reference (for work on another thread).
        source_get_ref: Option<unsafe extern "C" fn(P) -> P>,
        source_update: unsafe extern "C" fn(P, P),
        inc_showing: unsafe extern "C" fn(P),
        dec_showing: unsafe extern "C" fn(P),
        inc_active: Option<unsafe extern "C" fn(P)>,
        dec_active: Option<unsafe extern "C" fn(P)>,
        width: unsafe extern "C" fn(P) -> u32,
        height: unsafe extern "C" fn(P) -> u32,
        video_render: unsafe extern "C" fn(P),
        add_draw: unsafe extern "C" fn(DrawCb, P),
        enter_graphics: unsafe extern "C" fn(),
        leave_graphics: unsafe extern "C" fn(),
        texrender_create: unsafe extern "C" fn(i32, i32) -> P,
        texrender_destroy: unsafe extern "C" fn(P),
        texrender_reset: unsafe extern "C" fn(P),
        texrender_begin: unsafe extern "C" fn(P, u32, u32) -> bool,
        texrender_end: unsafe extern "C" fn(P),
        texrender_texture: unsafe extern "C" fn(P) -> P,
        texture_obj: unsafe extern "C" fn(P) -> P,
        device_obj: unsafe extern "C" fn() -> P,
        clear: unsafe extern "C" fn(u32, *const Vec4, f32, u8),
        ortho: unsafe extern "C" fn(f32, f32, f32, f32, f32, f32),
        blend_push: unsafe extern "C" fn(),
        blend_pop: unsafe extern "C" fn(),
        blend_function: unsafe extern "C" fn(i32, i32),
        /// Colour and alpha factors set apart (OBS's own compositing).
        blend_function_separate: Option<unsafe extern "C" fn(i32, i32, i32, i32)>,
        props: PropsApi,
        add_audio_cb: unsafe extern "C" fn(P, AudioCb, P),
        remove_audio_cb: unsafe extern "C" fn(P, AudioCb, P),
        // OBS transitions (optional: older libobs may lack some).
        source_get_type: Option<unsafe extern "C" fn(P) -> i32>,
        transition_set: Option<unsafe extern "C" fn(P, P)>,
        transition_start: Option<unsafe extern "C" fn(P, i32, u32, P) -> bool>,
        transition_set_size: Option<unsafe extern "C" fn(P, u32, u32)>,
        register_source: Option<unsafe extern "C" fn(*const SourceInfo, usize)>,
        data_get_int: Option<unsafe extern "C" fn(P, Cs) -> i64>,
        source_draw: Option<unsafe extern "C" fn(P, i32, i32, u32, u32, bool)>,
        texture_open_nt: Option<unsafe extern "C" fn(u32) -> P>,
        transition_time: Option<unsafe extern "C" fn(P) -> f32>,
        transition_force_stop: Option<unsafe extern "C" fn(P)>,
        // Transition audio: libobs only mixes a transition's sound (stinger
        // audio) when it's an output channel's source; the mix is read back
        // with an audio output callback.
        set_output_source: Option<unsafe extern "C" fn(u32, P)>,
        /// Frees scene feed textures (filters on scenes and groups).
        texture_destroy: Option<unsafe extern "C" fn(P)>,
        /// Outputs with OBS's encoders (see `start_output`).
        out: OutputApi,
        /// Audio filters on OBS Next's mixer channels: their audio goes into
        /// an audio feed source (timestamped with libobs's clock).
        source_output_audio: Option<unsafe extern "C" fn(P, *const SourceAudio)>,
        // Interact (browser sources…).
        send_mouse_click: Option<unsafe extern "C" fn(P, *const MouseEvent, i32, bool, u32)>,
        send_mouse_move: Option<unsafe extern "C" fn(P, *const MouseEvent, bool)>,
        send_mouse_wheel: Option<unsafe extern "C" fn(P, *const MouseEvent, i32, i32)>,
        send_focus: Option<unsafe extern "C" fn(P, bool)>,
        send_key_click: Option<unsafe extern "C" fn(P, *const KeyEvent, bool)>,
        gettime_ns: Option<unsafe extern "C" fn() -> u64>,
        get_audio: Option<unsafe extern "C" fn() -> P>,
        audio_output_connect: Option<unsafe extern "C" fn(P, usize, P, MixCb, P) -> bool>,
    }

    /// The start of libobs's `struct obs_source_info`, up to `video_render`
    /// (`obs_register_source_s` takes the size, so the rest stays zero).
    #[repr(C)]
    struct SourceInfo {
        id: Cs,
        kind: i32,
        output_flags: u32,
        get_name: Option<unsafe extern "C" fn(P) -> Cs>,
        create: Option<unsafe extern "C" fn(P, P) -> P>,
        destroy: Option<unsafe extern "C" fn(P)>,
        get_width: Option<unsafe extern "C" fn(P) -> u32>,
        get_height: Option<unsafe extern "C" fn(P) -> u32>,
        get_defaults: Option<unsafe extern "C" fn(P)>,
        get_properties: Option<unsafe extern "C" fn(P) -> P>,
        update: Option<unsafe extern "C" fn(P, P)>,
        activate: Option<unsafe extern "C" fn(P)>,
        deactivate: Option<unsafe extern "C" fn(P)>,
        show: Option<unsafe extern "C" fn(P)>,
        hide: Option<unsafe extern "C" fn(P)>,
        video_tick: Option<unsafe extern "C" fn(P, f32)>,
        video_render: Option<unsafe extern "C" fn(P, P)>,
    }

    const OBS_SOURCE_TYPE_INPUT: i32 = 0;
    const OBS_SOURCE_TYPE_TRANSITION: i32 = 2;
    const OBS_SOURCE_VIDEO: u32 = 1;
    const OBS_TRANSITION_MODE_AUTO: i32 = 0;
    const FEED_TYPE: &[u8] = b"obs_next_scene_feed\0";
    const OBS_SOURCE_AUDIO: u32 = 2;
    const AUDIO_FEED_TYPE: &[u8] = b"obs_next_audio_feed\0";
    const AUDIO_FORMAT_FLOAT: i32 = 4;

    /// `struct obs_mouse_event` (obs-interaction.h).
    #[repr(C)]
    struct MouseEvent {
        modifiers: u32,
        x: i32,
        y: i32,
    }

    /// `struct obs_key_event` (obs-interaction.h).
    #[repr(C)]
    struct KeyEvent {
        modifiers: u32,
        text: *mut c_char,
        native_modifiers: u32,
        native_scancode: u32,
        native_vkey: u32,
    }

    /// Mouse / keyboard input for an interactive source.
    unsafe fn interact(st: &State, id: u64, event: plugin_protocol::InteractEvent) {
        use plugin_protocol::InteractEvent as E;
        let api = &st.api;
        let Ok(map) = st.sources.lock() else { return };
        let Some(source) = map.get(&id).map(|s| s.source) else {
            return;
        };
        let mouse = |x: i32, y: i32, modifiers: u32| MouseEvent { modifiers, x, y };
        match event {
            E::Move {
                x,
                y,
                modifiers,
                leave,
            } => {
                if let Some(f) = api.send_mouse_move {
                    f(source, &mouse(x, y, modifiers), leave);
                }
            }
            E::Click {
                x,
                y,
                modifiers,
                button,
                up,
                clicks,
            } => {
                if let Some(f) = api.send_mouse_click {
                    f(
                        source,
                        &mouse(x, y, modifiers),
                        button.clamp(0, 2),
                        up,
                        clicks.max(1),
                    );
                }
            }
            E::Wheel {
                x,
                y,
                modifiers,
                dx,
                dy,
            } => {
                if let Some(f) = api.send_mouse_wheel {
                    f(source, &mouse(x, y, modifiers), dx, dy);
                }
            }
            E::Key {
                modifiers,
                text,
                vkey,
                up,
            } => {
                let Some(f) = api.send_key_click else { return };
                let text = CString::new(text).unwrap_or_default();
                let key = KeyEvent {
                    modifiers,
                    // libobs only reads it (copied by the browser source).
                    text: text.as_ptr() as *mut c_char,
                    native_modifiers: 0,
                    native_scancode: 0,
                    native_vkey: vkey,
                };
                f(source, &key, up);
            }
            E::Focus { on } => {
                if let Some(f) = api.send_focus {
                    f(source, on);
                }
            }
        }
    }

    /// `struct obs_source_audio` (obs.h).
    #[repr(C)]
    struct SourceAudio {
        data: [*const u8; 8],
        frames: u32,
        speakers: i32,
        format: i32,
        samples_per_sec: u32,
        timestamp: u64,
        /// Streamlabs' libobs reads it; OBS's struct ends before it.
        dec_frame_pts: i64,
    }

    // ---- Audio feeds: filters on OBS Next's mixer channels ----------------
    //
    // An audio-only source per channel with filters. OBS Next streams the
    // channel's audio in (audio socket); libobs runs the filters as it does
    // for any audio source, and the capture callback (`on_audio`) sends the
    // result back.

    /// Audio feeds by OBS Next id (the socket reader looks them up).
    fn audio_feeds() -> &'static Mutex<HashMap<u64, usize>> {
        static MAP: OnceLock<Mutex<HashMap<u64, usize>>> = OnceLock::new();
        MAP.get_or_init(|| Mutex::new(HashMap::new()))
    }

    unsafe extern "C" fn audio_feed_name(_: P) -> Cs {
        b"OBS Next audio channel\0".as_ptr() as Cs
    }
    unsafe extern "C" fn audio_feed_create(_settings: P, _source: P) -> P {
        // libobs wants non-null data; there's no state.
        Box::into_raw(Box::new(0u8)) as P
    }
    unsafe extern "C" fn audio_feed_destroy(data: P) {
        if !data.is_null() {
            drop(Box::from_raw(data as *mut u8));
        }
    }

    unsafe fn register_audio_feed_type(api: &Api) {
        let (Some(register), Some(_), Some(_)) =
            (api.register_source, api.source_output_audio, api.gettime_ns)
        else {
            log_line("obs-next: audio filters unavailable (libobs lacks a needed function)");
            return;
        };
        let info = SourceInfo {
            id: AUDIO_FEED_TYPE.as_ptr() as Cs,
            kind: OBS_SOURCE_TYPE_INPUT,
            output_flags: OBS_SOURCE_AUDIO,
            get_name: Some(audio_feed_name),
            create: Some(audio_feed_create),
            destroy: Some(audio_feed_destroy),
            get_width: None,
            get_height: None,
            get_defaults: None,
            get_properties: None,
            update: None,
            activate: None,
            deactivate: None,
            show: None,
            hide: None,
            video_tick: None,
            video_render: None,
        };
        register(&info, std::mem::size_of::<SourceInfo>());
    }

    type OutputAudio = unsafe extern "C" fn(P, *const SourceAudio);

    /// Channel audio from OBS Next (`u64 id, u32 frames, u32 rate, frames × 2
    /// f32`) into its audio feed, which runs the filters.
    fn read_channel_audio(
        stream: std::net::TcpStream,
        output: OutputAudio,
        now: unsafe extern "C" fn() -> u64,
    ) {
        use std::io::Read;
        let mut r = std::io::BufReader::new(stream);
        let mut head = [0u8; 16];
        let mut samples: Vec<f32> = Vec::new();
        // Filter delay per feed: seconds in minus seconds out (filters run
        // inside `output`, so what's missing is held by the filters).
        let mut delays: HashMap<u64, (f64, f64)> = HashMap::new();
        let mut reported = std::time::Instant::now();
        // For the log: each feed's first seconds, then every minute.
        let mut logged: HashMap<u64, (std::time::Instant, u32)> = HashMap::new();
        while r.read_exact(&mut head).is_ok() {
            let id = u64::from_le_bytes(head[..8].try_into().unwrap_or_default());
            let frames = u32::from_le_bytes(head[8..12].try_into().unwrap_or_default());
            let rate = u32::from_le_bytes(head[12..].try_into().unwrap_or_default());
            if frames == 0 || frames > 48_000 {
                return; // corrupt stream
            }
            samples.resize(frames as usize * 2, 0.0);
            // Read straight into the f32 buffer (little-endian, like x86).
            let bytes = unsafe {
                std::slice::from_raw_parts_mut(samples.as_mut_ptr() as *mut u8, samples.len() * 4)
            };
            if r.read_exact(bytes).is_err() {
                return;
            }
            // Held while libobs filters it, so the source can't be released
            // meanwhile (`Destroy` removes it from the map first).
            let Ok(feeds) = audio_feeds().lock() else {
                return;
            };
            let Some(&source) = feeds.get(&id) else {
                delays.remove(&id);
                continue;
            };
            let mut data = [std::ptr::null::<u8>(); 8];
            data[0] = samples.as_ptr() as *const u8;
            let audio = SourceAudio {
                data,
                frames,
                speakers: SPEAKERS_STEREO,
                format: AUDIO_FORMAT_FLOAT,
                samples_per_sec: rate.max(8_000),
                timestamp: unsafe { now() },
                dec_frame_pts: 0,
            };
            FILTERED_FRAMES.with(|f| f.set(0));
            unsafe { output(source as P, &audio) };
            drop(feeds);
            let out = FILTERED_FRAMES.with(|f| f.get());
            let d = delays.entry(id).or_insert((0.0, 0.0));
            d.0 += frames as f64 / rate.max(8_000) as f64;
            d.1 += out as f64 / 48_000.0;
            let (sent, back) = *d;
            let l = logged.entry(id).or_insert((std::time::Instant::now(), 0));
            let every = if l.1 < 2 { 5 } else { 60 };
            if l.0.elapsed() >= std::time::Duration::from_secs(every) {
                *l = (std::time::Instant::now(), l.1 + 1);
                log_line(&format!(
                    "obs-next: audio feed {id}: {sent:.1} s in ({rate} Hz), {back:.1} s back through its filters"
                ));
            }
            if reported.elapsed() >= std::time::Duration::from_secs(2) {
                reported = std::time::Instant::now();
                // (Feeds without a capture callback never send anything back.)
                for (&id, &(sent, back)) in delays.iter().filter(|(_, d)| d.1 > 0.0) {
                    emit(&HostEvent::AudioDelay {
                        id,
                        ms: ((sent - back) * 1000.0).max(0.0) as f32,
                    });
                }
            }
        }
    }

    thread_local! {
        /// Frames this thread's `on_audio` saw (see `read_channel_audio`).
        static FILTERED_FRAMES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }

    // ---- Scene feeds: what OBS transitions see as their two scenes -------
    //
    // A tiny source type that draws a texture OBS Next fills with the
    // outgoing (slot 0) or incoming (slot 1) scene. Other slots are scenes
    // and groups with filters (slot = the feed's OBS Next id, see
    // `HostCmd::CreateFeed`): their textures and sizes are in `feed_map`.

    /// Scene feeds for filters: slot → (libobs texture, width, height).
    fn feed_map() -> &'static Mutex<HashMap<u64, (usize, u32, u32)>> {
        static MAP: OnceLock<Mutex<HashMap<u64, (usize, u32, u32)>>> = OnceLock::new();
        MAP.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// A feed's texture and size: the transition slots (0, 1) or a filter feed.
    fn feed_slot(slot: u64) -> Option<(P, u32, u32)> {
        if slot < 2 {
            let size = FEED_SIZE.load(std::sync::atomic::Ordering::Relaxed);
            let tex = FEED_TEX[slot as usize].load(std::sync::atomic::Ordering::Acquire);
            return Some((tex, (size >> 32) as u32, size as u32));
        }
        let map = feed_map().lock().ok()?;
        map.get(&slot).map(|&(t, w, h)| (t as P, w, h))
    }

    static FEED_TEX: [std::sync::atomic::AtomicPtr<c_void>; 2] = [
        std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
        std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
    ];
    static FEED_SIZE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static FEED_DRAW: OnceLock<unsafe extern "C" fn(P, i32, i32, u32, u32, bool)> = OnceLock::new();
    static FEED_GET_INT: OnceLock<unsafe extern "C" fn(P, Cs) -> i64> = OnceLock::new();
    /// Blend state push / set / pop, for drawing premultiplied feeds.
    #[allow(clippy::type_complexity)]
    static FEED_BLEND: OnceLock<(
        unsafe extern "C" fn(),
        unsafe extern "C" fn(i32, i32),
        unsafe extern "C" fn(),
    )> = OnceLock::new();

    unsafe extern "C" fn feed_name(_: P) -> Cs {
        b"OBS Next scene\0".as_ptr() as Cs
    }
    unsafe extern "C" fn feed_create(settings: P, _source: P) -> P {
        let slot = FEED_GET_INT
            .get()
            .map(|get| get(settings, b"slot\0".as_ptr() as Cs))
            .unwrap_or(0)
            .max(0) as u64;
        Box::into_raw(Box::new(slot)) as P
    }
    unsafe extern "C" fn feed_destroy(data: P) {
        if !data.is_null() {
            drop(Box::from_raw(data as *mut u64));
        }
    }
    unsafe extern "C" fn feed_width(data: P) -> u32 {
        if data.is_null() {
            return 0;
        }
        feed_slot(*(data as *const u64)).map_or(0, |(_, w, _)| w)
    }
    unsafe extern "C" fn feed_height(data: P) -> u32 {
        if data.is_null() {
            return 0;
        }
        feed_slot(*(data as *const u64)).map_or(0, |(_, _, h)| h)
    }
    /// Called inside libobs's default effect: draw the slot's texture.
    unsafe extern "C" fn feed_render(data: P, _effect: P) {
        if data.is_null() {
            return;
        }
        let slot = *(data as *const u64);
        let Some((tex, _, _)) = feed_slot(slot) else {
            return;
        };
        let (false, Some(draw)) = (tex.is_null(), FEED_DRAW.get()) else {
            return;
        };
        // Scenes / groups with filters: OBS Next's image is already
        // premultiplied, so it's drawn as such (not multiplied again).
        match (slot >= 2, FEED_BLEND.get()) {
            (true, Some(&(push, func, pop))) => {
                push();
                func(GS_BLEND_ONE, GS_BLEND_INVSRCALPHA);
                draw(tex, 0, 0, 0, 0, false);
                pop();
            }
            _ => draw(tex, 0, 0, 0, 0, false),
        }
    }

    /// Register the feed source type (once, after plugins are loaded).
    unsafe fn register_feed_type(api: &Api) {
        let (Some(register), Some(draw), Some(get_int)) =
            (api.register_source, api.source_draw, api.data_get_int)
        else {
            log_line("obs-next: OBS transitions unavailable (libobs lacks a needed function)");
            return;
        };
        let _ = FEED_DRAW.set(draw);
        let _ = FEED_GET_INT.set(get_int);
        let _ = FEED_BLEND.set((api.blend_push, api.blend_function, api.blend_pop));
        let info = SourceInfo {
            id: FEED_TYPE.as_ptr() as Cs,
            kind: OBS_SOURCE_TYPE_INPUT,
            output_flags: OBS_SOURCE_VIDEO,
            get_name: Some(feed_name),
            create: Some(feed_create),
            destroy: Some(feed_destroy),
            get_width: Some(feed_width),
            get_height: Some(feed_height),
            get_defaults: None,
            get_properties: None,
            update: None,
            activate: None,
            deactivate: None,
            show: None,
            hide: None,
            video_tick: None,
            video_render: Some(feed_render),
        };
        register(&info, std::mem::size_of::<SourceInfo>());
    }

    /// The two feed sources and their textures (made with the first OBS
    /// transition). OBS Next gets the textures' handles to fill them.
    struct Feeds {
        sources: [P; 2],
        _textures: Vec<gpu::FeedTexture>,
    }
    unsafe impl Send for Feeds {}

    unsafe fn ensure_feeds(st: &State) -> Option<[P; 2]> {
        let api = &st.api;
        let mut feeds = st.feeds.lock().ok()?;
        if let Some(f) = feeds.as_ref() {
            return Some(f.sources);
        }
        let open = api.texture_open_nt?;
        let (w, h) = st.canvas;
        (api.enter_graphics)();
        let made: Result<Vec<gpu::FeedTexture>, String> = (|| {
            let device = (api.device_obj)();
            let mut out = Vec::new();
            for slot in 0..2 {
                let t = gpu::FeedTexture::new(device, w, h)?;
                let tex = open(t.handle as u32);
                if tex.is_null() {
                    return Err("libobs couldn't open the scene feed texture".into());
                }
                FEED_TEX[slot].store(tex, std::sync::atomic::Ordering::Release);
                out.push(t);
            }
            Ok(out)
        })();
        (api.leave_graphics)();
        let textures = match made {
            Ok(t) => t,
            Err(e) => {
                log_line(&format!("obs-next: OBS transitions unavailable: {e}"));
                return None;
            }
        };
        FEED_SIZE.store(
            ((w as u64) << 32) | h as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
        let mut sources = [std::ptr::null_mut(); 2];
        for (slot, out) in sources.iter_mut().enumerate() {
            let data = settings_data(api, &serde_json::json!({ "slot": slot }));
            let name = CString::new(format!("OBS Next scene feed {slot}")).unwrap_or_default();
            *out = (api.source_create)(
                FEED_TYPE.as_ptr() as Cs,
                name.as_ptr(),
                data,
                std::ptr::null_mut(),
            );
            if !data.is_null() {
                (api.data_release)(data);
            }
            if out.is_null() {
                log_line("obs-next: couldn't create the scene feed sources");
                return None;
            }
        }
        emit(&HostEvent::TransitionFeeds {
            width: w,
            height: h,
            handles: textures.iter().map(|t| t.handle).collect(),
        });
        log_line(&format!(
            "obs-next: scene feeds ready for OBS transitions ({w}x{h})"
        ));
        *feeds = Some(Feeds {
            sources,
            _textures: textures,
        });
        Some(sources)
    }

    /// `struct audio_data` (planar float, as set by `obs_reset_audio`).
    #[repr(C)]
    struct AudioData {
        data: [*mut u8; 8],
        frames: u32,
        timestamp: u64,
    }
    type AudioCb = unsafe extern "C" fn(P, P, *const AudioData, bool);

    static AUDIO_TX: OnceLock<mpsc::SyncSender<Vec<u8>>> = OnceLock::new();

    /// Stream source audio to OBS Next (dropped, never blocking, if it lags).
    fn start_audio(port: u16, input: Option<(OutputAudio, unsafe extern "C" fn() -> u64)>) {
        let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) else {
            return;
        };
        let _ = stream.set_nodelay(true);
        // The other direction: mixer channels with audio filters.
        if let (Some((output, now)), Ok(input)) = (input, stream.try_clone()) {
            std::thread::spawn(move || read_channel_audio(input, output, now));
        }
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(256);
        let _ = AUDIO_TX.set(tx);
        std::thread::spawn(move || {
            for pkt in rx {
                if stream.write_all(&pkt).is_err() {
                    break;
                }
            }
        });
    }

    /// `Config::color_space` / `color_range`, for every output's video.
    static COLOR_SPACE: std::sync::atomic::AtomicI32 =
        std::sync::atomic::AtomicI32::new(VIDEO_CS_709);
    static COLOR_RANGE: std::sync::atomic::AtomicI32 =
        std::sync::atomic::AtomicI32::new(VIDEO_RANGE_PARTIAL);

    /// `Config::scale_type`, for every output's video.
    static SCALE_TYPE: std::sync::atomic::AtomicI32 =
        std::sync::atomic::AtomicI32::new(OBS_SCALE_BICUBIC);

    /// libobs's audio rate (`Config::sample_rate`).
    static LIBOBS_RATE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(48_000);

    /// Converting a source's audio from libobs's rate to OBS Next's 48 kHz:
    /// position in the input (from the previous block's last frame, at -1)
    /// and that last frame.
    #[derive(Default)]
    struct ToMixRate {
        pos: f64,
        last: (f32, f32),
    }

    impl ToMixRate {
        /// Linear interpolation, continuous across blocks.
        fn run(&mut self, frames: &[(f32, f32)], step: f64, out: &mut Vec<(f32, f32)>) {
            let n = frames.len();
            if n == 0 {
                return;
            }
            while self.pos <= (n - 1) as f64 {
                let i = self.pos.floor();
                let f = (self.pos - i) as f32;
                let a = if i < 0.0 {
                    self.last
                } else {
                    frames[i as usize]
                };
                let b = frames[(i + 1.0) as usize];
                out.push((a.0 + (b.0 - a.0) * f, a.1 + (b.1 - a.1) * f));
                self.pos += step;
            }
            self.pos -= n as f64;
            self.last = frames[n - 1];
        }
    }

    fn to_mix_rate() -> &'static Mutex<HashMap<usize, ToMixRate>> {
        static M: OnceLock<Mutex<HashMap<usize, ToMixRate>>> = OnceLock::new();
        M.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// libobs audio thread: one packet per source per audio tick (always
    /// 48 kHz, OBS Next's mixer rate).
    unsafe extern "C" fn on_audio(param: P, _source: P, audio: *const AudioData, _muted: bool) {
        let (Some(tx), Some(a)) = (AUDIO_TX.get(), audio.as_ref()) else {
            return;
        };
        let n = a.frames as usize;
        if n == 0 || a.data[0].is_null() {
            return;
        }
        let l = a.data[0] as *const f32;
        let r = if a.data[1].is_null() {
            l
        } else {
            a.data[1] as *const f32
        };
        let frames: Vec<(f32, f32)> = (0..n).map(|i| (*l.add(i), *r.add(i))).collect();
        let rate = LIBOBS_RATE.load(std::sync::atomic::Ordering::Relaxed);
        let frames = if rate == 48_000 {
            frames
        } else {
            let mut out = Vec::with_capacity(n * 48_000 / rate.max(1) as usize + 2);
            if let Ok(mut m) = to_mix_rate().lock() {
                m.entry(param as usize)
                    .or_default()
                    .run(&frames, rate as f64 / 48_000.0, &mut out);
            }
            out
        };
        if frames.is_empty() {
            return;
        }
        FILTERED_FRAMES.with(|f| f.set(f.get() + frames.len() as u64));
        let mut pkt = Vec::with_capacity(12 + frames.len() * 8);
        pkt.extend_from_slice(&(param as usize as u64).to_le_bytes());
        pkt.extend_from_slice(&(frames.len() as u32).to_le_bytes());
        for (l, r) in frames {
            pkt.extend_from_slice(&l.to_le_bytes());
            pkt.extend_from_slice(&r.to_le_bytes());
        }
        let _ = tx.try_send(pkt);
    }

    /// `audio_output_callback_t` (audio-io.h).
    type MixCb = unsafe extern "C" fn(P, usize, *const AudioData);

    /// Output channel the running OBS transition is put on (its audio is
    /// mixed only there). Nothing else in the helper uses output channels.
    const TRANSITION_CHANNEL: u32 = 0;
    /// OBS Next id of the transition whose sound is being mixed (0: none).
    static TRANSITION_AUDIO: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    /// libobs audio thread: the output mix, which holds only the running
    /// transition's sound; sent like a source's audio, under its id.
    unsafe extern "C" fn on_mix(_param: P, mix_idx: usize, audio: *const AudioData) {
        let id = TRANSITION_AUDIO.load(std::sync::atomic::Ordering::Relaxed);
        if mix_idx != 0 || id == 0 {
            return;
        }
        on_audio(id as usize as P, std::ptr::null_mut(), audio, false);
    }

    /// Put an OBS transition on (or take it off) the output channel, so
    /// libobs mixes its sound while it runs.
    unsafe fn transition_audio(api: &Api, id: u64, source: P, on: bool) {
        let Some(set) = api.set_output_source else {
            return;
        };
        if on {
            set(TRANSITION_CHANNEL, source);
            TRANSITION_AUDIO.store(id, std::sync::atomic::Ordering::Relaxed);
        } else if TRANSITION_AUDIO.load(std::sync::atomic::Ordering::Relaxed) == id {
            TRANSITION_AUDIO.store(0, std::sync::atomic::Ordering::Relaxed);
            set(TRANSITION_CHANNEL, std::ptr::null_mut());
        }
    }

    type Cs = *const c_char;

    /// obs-properties.h, obs-data.h and filter functions (settings UI).
    struct PropsApi {
        source_properties: unsafe extern "C" fn(P) -> P,
        destroy: unsafe extern "C" fn(P),
        first: unsafe extern "C" fn(P) -> P,
        next: unsafe extern "C" fn(*mut P) -> bool,
        get: unsafe extern "C" fn(P, Cs) -> P,
        apply_settings: unsafe extern "C" fn(P, P),
        name: unsafe extern "C" fn(P) -> Cs,
        description: unsafe extern "C" fn(P) -> Cs,
        long_description: unsafe extern "C" fn(P) -> Cs,
        get_type: unsafe extern "C" fn(P) -> i32,
        enabled: unsafe extern "C" fn(P) -> bool,
        visible: unsafe extern "C" fn(P) -> bool,
        int_min: unsafe extern "C" fn(P) -> i32,
        int_max: unsafe extern "C" fn(P) -> i32,
        int_step: unsafe extern "C" fn(P) -> i32,
        int_type: unsafe extern "C" fn(P) -> i32,
        int_suffix: Option<unsafe extern "C" fn(P) -> Cs>,
        float_min: unsafe extern "C" fn(P) -> f64,
        float_max: unsafe extern "C" fn(P) -> f64,
        float_step: unsafe extern "C" fn(P) -> f64,
        float_type: unsafe extern "C" fn(P) -> i32,
        float_suffix: Option<unsafe extern "C" fn(P) -> Cs>,
        text_type: unsafe extern "C" fn(P) -> i32,
        path_type: unsafe extern "C" fn(P) -> i32,
        path_filter: unsafe extern "C" fn(P) -> Cs,
        path_default: unsafe extern "C" fn(P) -> Cs,
        list_type: unsafe extern "C" fn(P) -> i32,
        list_format: unsafe extern "C" fn(P) -> i32,
        list_count: unsafe extern "C" fn(P) -> usize,
        list_item_name: unsafe extern "C" fn(P, usize) -> Cs,
        list_item_string: unsafe extern "C" fn(P, usize) -> Cs,
        list_item_int: unsafe extern "C" fn(P, usize) -> i64,
        list_item_float: unsafe extern "C" fn(P, usize) -> f64,
        list_item_bool: Option<unsafe extern "C" fn(P, usize) -> bool>,
        list_item_disabled: unsafe extern "C" fn(P, usize) -> bool,
        group_content: unsafe extern "C" fn(P) -> P,
        group_type: unsafe extern "C" fn(P) -> i32,
        button_clicked: unsafe extern "C" fn(P, P) -> bool,
        get_settings: unsafe extern "C" fn(P) -> P,
        data_json: unsafe extern "C" fn(P) -> Cs,
        data_int: unsafe extern "C" fn(P, Cs) -> i64,
        data_double: unsafe extern "C" fn(P, Cs) -> f64,
        data_bool: unsafe extern "C" fn(P, Cs) -> bool,
        data_string: unsafe extern "C" fn(P, Cs) -> Cs,
        data_obj: unsafe extern "C" fn(P, Cs) -> P,
        filter_add: unsafe extern "C" fn(P, P),
        filter_set_order: unsafe extern "C" fn(P, P, i32),
        media_play_pause: Option<unsafe extern "C" fn(P, bool)>,
        media_restart: Option<unsafe extern "C" fn(P)>,
        media_stop: Option<unsafe extern "C" fn(P)>,
        media_next: Option<unsafe extern "C" fn(P)>,
        media_previous: Option<unsafe extern "C" fn(P)>,
        media_get_state: Option<unsafe extern "C" fn(P) -> i32>,
        media_get_time: Option<unsafe extern "C" fn(P) -> i64>,
        media_get_duration: Option<unsafe extern "C" fn(P) -> i64>,
        media_set_time: Option<unsafe extern "C" fn(P, i64)>,
        filter_remove: unsafe extern "C" fn(P, P),
        set_enabled: unsafe extern "C" fn(P, bool),
    }

    impl PropsApi {
        unsafe fn load(lib: &libloading::Library) -> Result<Self, String> {
            Ok(Self {
                source_properties: sym(lib, "obs_source_properties")?,
                destroy: sym(lib, "obs_properties_destroy")?,
                first: sym(lib, "obs_properties_first")?,
                next: sym(lib, "obs_property_next")?,
                get: sym(lib, "obs_properties_get")?,
                apply_settings: sym(lib, "obs_properties_apply_settings")?,
                name: sym(lib, "obs_property_name")?,
                description: sym(lib, "obs_property_description")?,
                long_description: sym(lib, "obs_property_long_description")?,
                get_type: sym(lib, "obs_property_get_type")?,
                enabled: sym(lib, "obs_property_enabled")?,
                visible: sym(lib, "obs_property_visible")?,
                int_min: sym(lib, "obs_property_int_min")?,
                int_max: sym(lib, "obs_property_int_max")?,
                int_step: sym(lib, "obs_property_int_step")?,
                int_type: sym(lib, "obs_property_int_type")?,
                int_suffix: sym(lib, "obs_property_int_suffix").ok(),
                float_min: sym(lib, "obs_property_float_min")?,
                float_max: sym(lib, "obs_property_float_max")?,
                float_step: sym(lib, "obs_property_float_step")?,
                float_type: sym(lib, "obs_property_float_type")?,
                float_suffix: sym(lib, "obs_property_float_suffix").ok(),
                text_type: sym(lib, "obs_property_text_type")?,
                path_type: sym(lib, "obs_property_path_type")?,
                path_filter: sym(lib, "obs_property_path_filter")?,
                path_default: sym(lib, "obs_property_path_default_path")?,
                list_type: sym(lib, "obs_property_list_type")?,
                list_format: sym(lib, "obs_property_list_format")?,
                list_count: sym(lib, "obs_property_list_item_count")?,
                list_item_name: sym(lib, "obs_property_list_item_name")?,
                list_item_string: sym(lib, "obs_property_list_item_string")?,
                list_item_int: sym(lib, "obs_property_list_item_int")?,
                list_item_float: sym(lib, "obs_property_list_item_float")?,
                list_item_bool: sym(lib, "obs_property_list_item_bool").ok(),
                list_item_disabled: sym(lib, "obs_property_list_item_disabled")?,
                group_content: sym(lib, "obs_property_group_content")?,
                group_type: sym(lib, "obs_property_group_type")?,
                button_clicked: sym(lib, "obs_property_button_clicked")?,
                get_settings: sym(lib, "obs_source_get_settings")?,
                data_json: sym(lib, "obs_data_get_json")?,
                data_int: sym(lib, "obs_data_get_int")?,
                data_double: sym(lib, "obs_data_get_double")?,
                data_bool: sym(lib, "obs_data_get_bool")?,
                data_string: sym(lib, "obs_data_get_string")?,
                data_obj: sym(lib, "obs_data_get_obj")?,
                filter_add: sym(lib, "obs_source_filter_add")?,
                filter_set_order: sym(lib, "obs_source_filter_set_order")?,
                media_play_pause: sym(lib, "obs_source_media_play_pause").ok(),
                media_restart: sym(lib, "obs_source_media_restart").ok(),
                media_stop: sym(lib, "obs_source_media_stop").ok(),
                media_next: sym(lib, "obs_source_media_next").ok(),
                media_previous: sym(lib, "obs_source_media_previous").ok(),
                media_get_state: sym(lib, "obs_source_media_get_state").ok(),
                media_get_time: sym(lib, "obs_source_media_get_time").ok(),
                media_get_duration: sym(lib, "obs_source_media_get_duration").ok(),
                media_set_time: sym(lib, "obs_source_media_set_time").ok(),
                filter_remove: sym(lib, "obs_source_filter_remove")?,
                set_enabled: sym(lib, "obs_source_set_enabled")?,
            })
        }
    }

    impl Api {
        unsafe fn load(dir: &Path) -> Result<Self, String> {
            // Already loaded by `Obs::load`; this just takes another reference.
            let lib = libloading::Library::new(dir.join("obs.dll")).map_err(|e| e.to_string())?;
            let api = Self {
                data_from_json: sym(&lib, "obs_data_create_from_json")?,
                data_release: sym(&lib, "obs_data_release")?,
                type_display_name: sym(&lib, "obs_source_get_display_name")?,
                source_create: sym(&lib, "obs_source_create")?,
                source_release: sym(&lib, "obs_source_release")?,
                source_get_ref: sym(&lib, "obs_source_get_ref").ok(),
                source_update: sym(&lib, "obs_source_update")?,
                inc_showing: sym(&lib, "obs_source_inc_showing")?,
                dec_showing: sym(&lib, "obs_source_dec_showing")?,
                inc_active: sym(&lib, "obs_source_inc_active").ok(),
                dec_active: sym(&lib, "obs_source_dec_active").ok(),
                width: sym(&lib, "obs_source_get_width")?,
                height: sym(&lib, "obs_source_get_height")?,
                video_render: sym(&lib, "obs_source_video_render")?,
                add_draw: sym(&lib, "obs_add_main_render_callback")?,
                enter_graphics: sym(&lib, "obs_enter_graphics")?,
                leave_graphics: sym(&lib, "obs_leave_graphics")?,
                texrender_create: sym(&lib, "gs_texrender_create")?,
                texrender_destroy: sym(&lib, "gs_texrender_destroy")?,
                texrender_reset: sym(&lib, "gs_texrender_reset")?,
                texrender_begin: sym(&lib, "gs_texrender_begin")?,
                texrender_end: sym(&lib, "gs_texrender_end")?,
                texrender_texture: sym(&lib, "gs_texrender_get_texture")?,
                texture_obj: sym(&lib, "gs_texture_get_obj")?,
                device_obj: sym(&lib, "gs_get_device_obj")?,
                clear: sym(&lib, "gs_clear")?,
                ortho: sym(&lib, "gs_ortho")?,
                blend_push: sym(&lib, "gs_blend_state_push")?,
                blend_pop: sym(&lib, "gs_blend_state_pop")?,
                blend_function: sym(&lib, "gs_blend_function")?,
                blend_function_separate: sym(&lib, "gs_blend_function_separate").ok(),
                props: PropsApi::load(&lib)?,
                add_audio_cb: sym(&lib, "obs_source_add_audio_capture_callback")?,
                remove_audio_cb: sym(&lib, "obs_source_remove_audio_capture_callback")?,
                source_get_type: sym(&lib, "obs_source_get_type").ok(),
                transition_set: sym(&lib, "obs_transition_set").ok(),
                transition_start: sym(&lib, "obs_transition_start").ok(),
                transition_set_size: sym(&lib, "obs_transition_set_size").ok(),
                register_source: sym(&lib, "obs_register_source_s").ok(),
                data_get_int: sym(&lib, "obs_data_get_int").ok(),
                source_draw: sym(&lib, "obs_source_draw").ok(),
                texture_open_nt: sym(&lib, "gs_texture_open_nt_shared").ok(),
                transition_time: sym(&lib, "obs_transition_get_time").ok(),
                transition_force_stop: sym(&lib, "obs_transition_force_stop").ok(),
                set_output_source: sym(&lib, "obs_set_output_source").ok(),
                texture_destroy: sym(&lib, "gs_texture_destroy").ok(),
                out: OutputApi::load(&lib),
                source_output_audio: sym(&lib, "obs_source_output_audio").ok(),
                send_mouse_click: sym(&lib, "obs_source_send_mouse_click").ok(),
                send_mouse_move: sym(&lib, "obs_source_send_mouse_move").ok(),
                send_mouse_wheel: sym(&lib, "obs_source_send_mouse_wheel").ok(),
                send_focus: sym(&lib, "obs_source_send_focus").ok(),
                send_key_click: sym(&lib, "obs_source_send_key_click").ok(),
                gettime_ns: sym(&lib, "os_gettime_ns").ok(),
                get_audio: sym(&lib, "obs_get_audio").ok(),
                audio_output_connect: sym(&lib, "audio_output_connect").ok(),
            };
            std::mem::forget(lib);
            Ok(api)
        }
    }

    /// One OBS source and its share ring.
    struct Live {
        source: P,
        texrender: P,
        ring: Option<gpu::Ring>,
        ring_serial: u32,
        /// On screen in OBS Next: only these render (and are "active" to OBS).
        showing: bool,
        /// Slot written last; its copy may still be running on the GPU.
        last: usize,
        pending: bool,
        /// OBS filters on this source, in chain order: (OBS Next id, filter).
        filters: Vec<(u64, P)>,
        /// An OBS transition source (its own show/hide handling).
        is_transition: bool,
        /// An OBS transition currently running (started by OBS Next).
        transitioning: bool,
        /// OBS Next's number for the current run (echoed when it ends).
        run: u64,
        /// A transition run between scene feeds of its own (vertical
        /// canvas): their OBS Next ids, outgoing then incoming.
        tr_feeds: Option<[u64; 2]>,
        /// Scene feeds (filters on scenes and groups): the shared texture
        /// OBS Next fills, and libobs's handle on it.
        feed: Option<(gpu::FeedTexture, usize)>,
    }
    unsafe impl Send for Live {}

    struct State {
        api: Api,
        sources: Mutex<HashMap<u64, Live>>,
        /// Canvas size libobs runs at (transitions render at it).
        canvas: (u32, u32),
        feeds: Mutex<Option<Feeds>>,
        /// Outputs run with OBS's encoders, by OBS Next id.
        outputs: Mutex<HashMap<u64, OutputSession>>,
    }

    /// Runs on libobs's graphics thread once per frame.
    unsafe extern "C" fn draw(param: P, _cx: u32, _cy: u32) {
        let st = &*(param as *const State);
        let api = &st.api;
        let Ok(mut sources) = st.sources.try_lock() else {
            return;
        };
        let device = (api.device_obj)();
        for (&id, s) in sources.iter_mut() {
            if !s.showing {
                continue;
            }
            // Announce the previous copy once the GPU has finished it.
            if s.pending {
                let Some(ring) = &s.ring else { continue };
                if !ring.done() {
                    continue;
                }
                s.pending = false;
                emit(&HostEvent::Frame {
                    id,
                    ring: s.ring_serial,
                    slot: s.last,
                });
            }
            // An OBS transition only renders while running: before its start
            // command arrives, the scene feeds may still hold the previous
            // run's scenes (that showed as a flash of the next scene).
            if s.is_transition && !s.transitioning {
                continue;
            }

            let (w, h) = ((api.width)(s.source), (api.height)(s.source));
            if w == 0 || h == 0 {
                continue;
            }
            if s.ring.as_ref().map(|r| (r.width, r.height)) != Some((w, h)) {
                s.ring = None;
                match gpu::Ring::new(device, w, h) {
                    Ok(r) => {
                        log_line(&format!("obs-next: source {id} is {w}x{h}, sharing frames"));
                        s.ring_serial += 1;
                        emit(&HostEvent::Ring {
                            id,
                            ring: s.ring_serial,
                            width: w,
                            height: h,
                            handles: r.handles.clone(),
                        });
                        s.ring = Some(r);
                    }
                    Err(e) => {
                        emit(&HostEvent::SourceError { id, message: e });
                        continue;
                    }
                }
            }
            if s.texrender.is_null() {
                s.texrender = (api.texrender_create)(GS_BGRA, GS_ZS_NONE);
                if s.texrender.is_null() {
                    continue;
                }
            }

            (api.texrender_reset)(s.texrender);
            if !(api.texrender_begin)(s.texrender, w, h) {
                continue;
            }
            let zero = Vec4([0.0; 4]);
            (api.clear)(GS_CLEAR_COLOR, &zero, 0.0, 0);
            (api.ortho)(0.0, w as f32, 0.0, h as f32, -100.0, 100.0);
            (api.blend_push)();
            // Like OBS drawing a source onto a transparent canvas, so every
            // frame comes out premultiplied: sources drawing straight alpha
            // get multiplied here, those that already draw premultiplied
            // (browser sources) set their own blend. OBS Next un-premultiplies
            // plugin frames (`keep_alpha` items) when compositing.
            match api.blend_function_separate {
                Some(separate) => separate(
                    GS_BLEND_SRCALPHA,
                    GS_BLEND_INVSRCALPHA,
                    GS_BLEND_ONE,
                    GS_BLEND_INVSRCALPHA,
                ),
                None => (api.blend_function)(GS_BLEND_ONE, GS_BLEND_ZERO),
            }
            (api.video_render)(s.source);
            (api.blend_pop)();
            (api.texrender_end)(s.texrender);

            let tex = (api.texrender_texture)(s.texrender);
            if tex.is_null() {
                continue;
            }
            let raw = (api.texture_obj)(tex);
            if let Some(ring) = s.ring.as_mut() {
                let slot = (s.last + 1) % gpu::SLOTS;
                if ring.copy(raw, slot) {
                    s.last = slot;
                    s.pending = true;
                }
            }

            // An OBS transition reached its end. libobs only stops it once its
            // audio side finishes too, which needs OBS Studio's output mixing
            // (not here), so stop it ourselves and tell OBS Next.
            if s.transitioning {
                if let Some(time) = api.transition_time {
                    if time(s.source) >= 1.0 {
                        s.transitioning = false;
                        if let Some(stop) = api.transition_force_stop {
                            stop(s.source);
                        }
                        emit(&HostEvent::TransitionEnded { id, run: s.run });
                    }
                }
            }
        }

        // Announce this tick's copies right away when the GPU finishes them
        // quickly (one frame less delay for webcams and every other plugin
        // source); the rest go out next tick as before.
        let mut waiting: Vec<u64> = sources
            .iter()
            .filter(|(_, s)| s.pending)
            .map(|(&id, _)| id)
            .collect();
        if waiting.is_empty() {
            return;
        }
        if let Some(r) = sources.values().find_map(|s| s.ring.as_ref()) {
            r.flush();
        }
        let t0 = std::time::Instant::now();
        while !waiting.is_empty() && t0.elapsed() < SAME_TICK_WAIT {
            waiting.retain(|id| {
                let Some(s) = sources.get_mut(id) else {
                    return false;
                };
                let Some(ring) = &s.ring else {
                    return false;
                };
                if !ring.done() {
                    return true;
                }
                s.pending = false;
                emit(&HostEvent::Frame {
                    id: *id,
                    ring: s.ring_serial,
                    slot: s.last,
                });
                false
            });
            if !waiting.is_empty() {
                std::thread::yield_now();
            }
        }
    }

    /// How long `draw` waits for this tick's copies before leaving them to
    /// the next tick.
    const SAME_TICK_WAIT: std::time::Duration = std::time::Duration::from_micros(2500);

    /// Start libobs audio + video (Direct3D 11 on OBS Next's GPU), as OBS
    /// Studio does before loading plugins: many built-in modules (encoders,
    /// captures, filters) refuse to load without a graphics subsystem.
    pub(super) unsafe fn reset_av(dir: &Path, cfg: &Config) -> Result<(), String> {
        let lib = libloading::Library::new(dir.join("obs.dll")).map_err(|e| e.to_string())?;
        let reset_video: unsafe extern "C" fn(*mut c_void) -> i32 =
            sym(&lib, "obs_reset_video")?;
        let reset_audio: unsafe extern "C" fn(*const AudioInfo) -> bool =
            sym(&lib, "obs_reset_audio")?;
        std::mem::forget(lib);

        let audio = AudioInfo {
            samples_per_sec: cfg.sample_rate,
            speakers: SPEAKERS_STEREO,
        };
        LIBOBS_RATE.store(cfg.sample_rate, std::sync::atomic::Ordering::Relaxed);
        SCALE_TYPE.store(cfg.scale_type, std::sync::atomic::Ordering::Relaxed);
        COLOR_SPACE.store(cfg.color_space, std::sync::atomic::Ordering::Relaxed);
        COLOR_RANGE.store(cfg.color_range, std::sync::atomic::Ordering::Relaxed);
        if !reset_audio(&audio) {
            return Err("libobs couldn't start audio".into());
        }
        // Full path: libobs loads it with LoadLibraryEx search flags that
        // look next to *our* exe, not OBS's folder or PATH (error -5,
        // "module not found", otherwise). Leaked: libobs keeps the pointer.
        let module = CString::new(dir.join("libobs-d3d11.dll").to_string_lossy().as_bytes())
            .map_err(|e| e.to_string())?;
        let module: &'static CString = Box::leak(Box::new(module));
        let _ = GRAPHICS_MODULE.set(module.as_ptr() as usize);
        let video = VideoInfo {
            graphics_module: module.as_ptr(),
            fps_num: cfg.fps.max(1),
            fps_den: cfg.fps_den.max(1),
            base_width: cfg.width,
            base_height: cfg.height,
            output_width: cfg.width,
            output_height: cfg.height,
            output_format: VIDEO_FORMAT_NV12,
            adapter: adapter_index(cfg.adapter_luid),
            gpu_conversion: true,
            colorspace: COLOR_SPACE.load(std::sync::atomic::Ordering::Relaxed),
            range: COLOR_RANGE.load(std::sync::atomic::Ordering::Relaxed),
            scale_type: SCALE_TYPE.load(std::sync::atomic::Ordering::Relaxed),
        };
        let copy = video;
        match reset_video(video.leak_for_libobs()) {
            0 => Ok(()),
            // Invalid parameters: libobs read our settings in the other
            // layout (a Streamlabs fork we didn't recognise, or the other
            // way round). It stops before starting anything, so try that.
            OBS_VIDEO_INVALID_PARAM => {
                let sl = !STREAMLABS.load(std::sync::atomic::Ordering::Relaxed);
                STREAMLABS.store(sl, std::sync::atomic::Ordering::Relaxed);
                log_line(&format!(
                    "obs-next: libobs rejected the video settings; trying the {} layout",
                    if sl { "Streamlabs" } else { "OBS Studio" }
                ));
                match reset_video(copy.leak_for_libobs()) {
                    0 => Ok(()),
                    code => {
                        STREAMLABS.store(!sl, std::sync::atomic::Ordering::Relaxed);
                        Err(format!("libobs couldn't start video (error {OBS_VIDEO_INVALID_PARAM}, then {code} with the other settings layout)"))
                    }
                }
            }
            code => Err(format!("libobs couldn't start video (error {code})")),
        }
    }

    /// `obs_reset_video`'s OBS_VIDEO_INVALID_PARAM.
    const OBS_VIDEO_INVALID_PARAM: i32 = -3;

    fn adapter_index(luid: Option<(u32, i32)>) -> u32 {
        let Some((lo, hi)) = luid else { return 0 };
        gpu::adapter_index(lo, hi).unwrap_or(0)
    }

    pub fn serve(dir: &Path, cfg: Config) -> i32 {
        start_writer();
        let fatal = |message: String| {
            emit(&HostEvent::Fatal { message });
            // Let the writer flush.
            std::thread::sleep(std::time::Duration::from_millis(200));
            1
        };
        unsafe {
            let obs = match Obs::load(dir) {
                Ok(o) => o,
                Err(e) => return fatal(e),
            };
            let api = match Api::load(dir) {
                Ok(a) => a,
                Err(e) => return fatal(format!("this OBS version isn't supported: {e}")),
            };
            let reset = || reset_av(dir, &cfg);
            let mut report = HostReport::default();
            if let Err(e) = boot(&obs, dir, &mut report, Some(&reset)) {
                return fatal(e);
            }
            let version = cstr((obs.version)());
            std::mem::forget(obs);

            let state: &'static State = Box::leak(Box::new(State {
                api,
                sources: Mutex::new(HashMap::new()),
                canvas: (cfg.width.max(1), cfg.height.max(1)),
                feeds: Mutex::new(None),
                outputs: Mutex::new(HashMap::new()),
            }));
            // Watches outputs (connected, reconnecting, ended) and frees
            // them once stopped.
            let st_addr = state as *const State as usize;
            std::thread::spawn(move || {
                let st = &*(st_addr as *const State);
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    watch_outputs(st);
                }
            });
            register_feed_type(&state.api);
            register_audio_feed_type(&state.api);
            (state.api.add_draw)(draw, state as *const State as P);
            if let Some(port) = cfg.audio_port {
                let input = state.api.source_output_audio.zip(state.api.gettime_ns);
                start_audio(port, input);
                // Transition sound comes from libobs's output mix.
                if let (Some(get), Some(connect)) =
                    (state.api.get_audio, state.api.audio_output_connect)
                {
                    let audio = get();
                    if audio.is_null()
                        || !connect(audio, 0, std::ptr::null_mut(), on_mix, std::ptr::null_mut())
                    {
                        log_line("obs-next: transition audio unavailable (no audio output)");
                    }
                }
            }
            emit(&HostEvent::Ready {
                obs_version: version,
            });

            command_loop(state);
            // OBS Next is closing: close cameras, capture cards and audio
            // devices properly first (a camera dropped mid-stream can stay
            // stuck until unplugged), for at most a few seconds.
            close_devices(state, std::time::Duration::from_secs(3));
        }
        0
    }

    /// Commands until OBS Next closes our stdin (or exits). Plugins live on
    /// this thread, so it keeps handling window messages between commands,
    /// like OBS Studio's UI thread: a keyboard or mouse hook a plugin installs
    /// here would otherwise hold up every key press on the PC.
    unsafe fn command_loop(state: &'static State) {
        let (tx, rx) = mpsc::channel::<String>();
        let wake = pump::Wake::new();
        let reader_wake = wake.clone();
        std::thread::spawn(move || {
            let wake = reader_wake;
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
                wake.signal();
            }
            drop(tx);
            wake.signal();
        });
        loop {
            loop {
                match rx.try_recv() {
                    Ok(line) => match serde_json::from_str::<HostCmd>(&line) {
                        Ok(cmd) => {
                            watchdog::begin(&line);
                            handle(state, cmd);
                            watchdog::end();
                        }
                        Err(e) => eprintln!("bad command: {e}"),
                    },
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            }
            wake.wait_pumping();
        }
    }

    /// Waiting for commands while dispatching this thread's window messages.
    #[cfg(windows)]
    mod pump {
        use std::ffi::c_void;

        #[repr(C)]
        struct Msg {
            hwnd: isize,
            message: u32,
            wparam: usize,
            lparam: isize,
            time: u32,
            pt: [i32; 2],
            private: u32,
        }

        #[link(name = "user32")]
        extern "system" {
            fn MsgWaitForMultipleObjectsEx(
                count: u32,
                handles: *const isize,
                ms: u32,
                wake_mask: u32,
                flags: u32,
            ) -> u32;
            fn PeekMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32, remove: u32) -> i32;
            fn TranslateMessage(msg: *const Msg) -> i32;
            fn DispatchMessageW(msg: *const Msg) -> isize;
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn CreateEventW(
                attrs: *const c_void,
                manual: i32,
                initial: i32,
                name: *const u16,
            ) -> isize;
            fn SetEvent(handle: isize) -> i32;
        }
        const QS_ALLINPUT: u32 = 0x04FF;
        const MWMO_INPUTAVAILABLE: u32 = 0x0004;
        const PM_REMOVE: u32 = 0x0001;
        const WM_QUIT: u32 = 0x0012;
        /// Upper bound per wait, in case an event or message is ever missed.
        const MAX_WAIT_MS: u32 = 100;

        /// Auto-reset event the stdin reader sets for each command.
        #[derive(Clone, Copy)]
        pub struct Wake(isize);

        impl Wake {
            pub fn new() -> Self {
                Self(unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) })
            }

            pub fn signal(&self) {
                if self.0 != 0 {
                    unsafe { SetEvent(self.0) };
                }
            }

            /// Until a command arrives, handling window messages (and hook
            /// callbacks) meanwhile.
            pub fn wait_pumping(&self) {
                unsafe {
                    let (count, handles) = if self.0 != 0 {
                        (1, &self.0 as *const isize)
                    } else {
                        (0, std::ptr::null())
                    };
                    MsgWaitForMultipleObjectsEx(
                        count,
                        handles,
                        MAX_WAIT_MS,
                        QS_ALLINPUT,
                        MWMO_INPUTAVAILABLE,
                    );
                    let mut msg: Msg = std::mem::zeroed();
                    while PeekMessageW(&mut msg, 0, 0, 0, PM_REMOVE) != 0 {
                        // OBS Next decides when the host ends (closing stdin).
                        if msg.message == WM_QUIT {
                            continue;
                        }
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
    }

    /// Logs a command that's taking long (a plugin waiting on something,
    /// like a hung camera), so plugin-host.log says which one.
    mod watchdog {
        use std::sync::Mutex;
        use std::time::{Duration, Instant};

        /// (what, since, logged after so many seconds).
        static BUSY: Mutex<Option<(String, Instant, u64)>> = Mutex::new(None);

        pub fn begin(line: &str) {
            static STARTED: std::sync::Once = std::sync::Once::new();
            STARTED.call_once(|| {
                let _ = std::thread::Builder::new().name("watchdog".into()).spawn(watch);
            });
            let what = describe(line);
            if let Ok(mut b) = BUSY.lock() {
                *b = Some((what, Instant::now(), 0));
            }
        }

        pub fn end() {
            if let Ok(mut b) = BUSY.lock() {
                if let Some((what, since, logged)) = b.take() {
                    if logged > 0 {
                        super::super::log_line(&format!(
                            "obs-next: {what} finished after {:.1} s",
                            since.elapsed().as_secs_f32()
                        ));
                    }
                }
            }
        }

        /// "Create dshow_input (id 41)".
        fn describe(line: &str) -> String {
            let v: serde_json::Value = serde_json::from_str(line).unwrap_or_default();
            let Some((kind, body)) = v.as_object().and_then(|o| o.iter().next()) else {
                return line.chars().take(40).collect();
            };
            let mut s = kind.clone();
            if let Some(t) = body.get("type_id").and_then(|t| t.as_str()) {
                s += &format!(" {t}");
            }
            if let Some(id) = body.get("id").and_then(|i| i.as_u64()) {
                s += &format!(" (id {id})");
            }
            s
        }

        fn watch() {
            loop {
                std::thread::sleep(Duration::from_millis(500));
                if let Ok(mut b) = BUSY.lock() {
                    if let Some((what, since, logged)) = b.as_mut() {
                        let secs = since.elapsed().as_secs();
                        // At 5 s, then every 30 s.
                        if secs >= 5 && (*logged == 0 || secs >= *logged + 30) {
                            *logged = secs;
                            super::super::log_line(&format!(
                                "obs-next: still busy with {what} after {secs} s: every other \
                                 command waits (a plugin waiting on a device?)"
                            ));
                        }
                    }
                }
            }
        }
    }

    #[cfg(not(windows))]
    mod pump {
        use std::sync::{Arc, Condvar, Mutex};

        #[derive(Clone)]
        pub struct Wake(Arc<(Mutex<bool>, Condvar)>);

        impl Wake {
            pub fn new() -> Self {
                Self(Arc::default())
            }

            pub fn signal(&self) {
                let (flag, cv) = &*self.0;
                if let Ok(mut f) = flag.lock() {
                    *f = true;
                    cv.notify_one();
                }
            }

            pub fn wait_pumping(&self) {
                let (flag, cv) = &*self.0;
                let Ok(mut f) = flag.lock() else { return };
                if !*f {
                    match cv.wait_timeout(f, std::time::Duration::from_millis(100)) {
                        Ok((g, _)) => f = g,
                        Err(_) => return,
                    }
                }
                *f = false;
            }
        }
    }

    /// Showing + active, like a source on OBS's program output (browser
    /// sources pause, media sources stop, captures release when hidden).
    unsafe fn set_showing(api: &Api, source: P, on: bool) {
        if on {
            (api.inc_showing)(source);
            if let Some(f) = api.inc_active {
                f(source);
            }
        } else {
            if let Some(f) = api.dec_active {
                f(source);
            }
            (api.dec_showing)(source);
        }
    }

    unsafe fn settings_data(api: &Api, settings: &serde_json::Value) -> P {
        let json = if settings.is_object() {
            settings.to_string()
        } else {
            "{}".to_string()
        };
        let c = CString::new(json).unwrap_or_else(|_| CString::new("{}").unwrap());
        (api.data_from_json)(c.as_ptr())
    }

    /// A scene feed with its own texture (filters on a scene or group): OBS
    /// Next copies the image in, filters run on it, frames go back as usual.
    unsafe fn create_feed(st: &State, id: u64, name: &str, w: u32, h: u32, showing: bool) {
        let api = &st.api;
        let fail = |message: String| {
            log_line(&format!("obs-next: scene feed {id} -> FAILED ({message})"));
            emit(&HostEvent::SourceError { id, message });
        };
        let (Some(open), true) = (api.texture_open_nt, api.register_source.is_some()) else {
            return fail("this OBS version can't share textures".into());
        };
        let (w, h) = (w.clamp(1, 8192), h.clamp(1, 8192));
        (api.enter_graphics)();
        let made = gpu::FeedTexture::new((api.device_obj)(), w, h).and_then(|t| {
            let tex = open(t.handle as u32);
            if tex.is_null() {
                Err("libobs couldn't open the feed texture".to_string())
            } else {
                Ok((t, tex))
            }
        });
        if let Ok((_, tex)) = &made {
            if let Ok(mut map) = feed_map().lock() {
                map.insert(id, (*tex as usize, w, h));
            }
        }
        (api.leave_graphics)();
        let (texture, tex) = match made {
            Ok(m) => m,
            Err(e) => return fail(e),
        };
        let data = settings_data(api, &serde_json::json!({ "slot": id }));
        let cname = CString::new(name).unwrap_or_default();
        let source = (api.source_create)(
            FEED_TYPE.as_ptr() as Cs,
            cname.as_ptr(),
            data,
            std::ptr::null_mut(),
        );
        if !data.is_null() {
            (api.data_release)(data);
        }
        if source.is_null() {
            (api.enter_graphics)();
            if let Ok(mut map) = feed_map().lock() {
                map.remove(&id);
            }
            if let Some(destroy) = api.texture_destroy {
                destroy(tex);
            }
            (api.leave_graphics)();
            return fail("couldn't create the feed source".into());
        }
        log_line(&format!("obs-next: scene feed {id} ({w}x{h}) -> ok"));
        emit(&HostEvent::FeedTexture {
            id,
            width: w,
            height: h,
            handle: texture.handle,
        });
        if showing {
            set_showing(api, source, true);
        }
        if let Ok(mut map) = st.sources.lock() {
            map.insert(
                id,
                Live {
                    source,
                    texrender: std::ptr::null_mut(),
                    ring: None,
                    ring_serial: 0,
                    showing,
                    last: 0,
                    pending: false,
                    filters: Vec::new(),
                    is_transition: false,
                    transitioning: false,
                    run: 0,
                    tr_feeds: None,
                    feed: Some((texture, tex as usize)),
                },
            );
        }
    }

    // ---- Outputs with OBS's encoders ------------------------------------
    //
    // A private view shows the Program feed (OBS Next's Program, copied in
    // every frame) at the output size; OBS's encoder and output (RTMP, SRT,
    // WHIP, recording) take their video from it and their audio from
    // libobs's mixes 1–5, which hold OBS Next's audio tracks 1–5 (a program
    // audio feed per track, each on its own output channel). Mix 0 is the
    // transitions' (see `on_mix`).

    /// Output channel of track 1's program audio feed (track t: this + t − 1;
    /// 0 is the transition's).
    const PROGRAM_AUDIO_CHANNEL: u32 = 2;
    /// OBS Next tracks outputs here can carry (libobs has six mixes).
    const PROGRAM_TRACKS: usize = 5;
    /// OBS Next ids of the program audio feeds, by track (0: none).
    static PROGRAM_AUDIO: [std::sync::atomic::AtomicU64; PROGRAM_TRACKS] =
        [const { std::sync::atomic::AtomicU64::new(0) }; PROGRAM_TRACKS];
    /// libobs graphics module path (`reset_av`), reused for output views.
    static GRAPHICS_MODULE: OnceLock<usize> = OnceLock::new();

    /// libobs functions for outputs (all optional: older libobs lack some,
    /// and the rest of the helper works without them).
    struct OutputApi {
        view_create: Option<unsafe extern "C" fn() -> P>,
        view_destroy: Option<unsafe extern "C" fn(P)>,
        view_set_source: Option<unsafe extern "C" fn(P, u32, P)>,
        view_add2: Option<unsafe extern "C" fn(P, *mut c_void) -> P>,
        view_remove: Option<unsafe extern "C" fn(P)>,
        video_encoder_create: Option<unsafe extern "C" fn(Cs, Cs, P, P) -> P>,
        audio_encoder_create: Option<unsafe extern "C" fn(Cs, Cs, P, usize, P) -> P>,
        encoder_release: Option<unsafe extern "C" fn(P)>,
        encoder_set_video: Option<unsafe extern "C" fn(P, P)>,
        encoder_set_audio: Option<unsafe extern "C" fn(P, P)>,
        output_create: Option<unsafe extern "C" fn(Cs, Cs, P, P) -> P>,
        output_release: Option<unsafe extern "C" fn(P)>,
        output_start: Option<unsafe extern "C" fn(P) -> bool>,
        output_stop: Option<unsafe extern "C" fn(P)>,
        output_active: Option<unsafe extern "C" fn(P) -> bool>,
        output_reconnecting: Option<unsafe extern "C" fn(P) -> bool>,
        output_total_bytes: Option<unsafe extern "C" fn(P) -> u64>,
        output_set_video_encoder: Option<unsafe extern "C" fn(P, P)>,
        output_set_audio_encoder: Option<unsafe extern "C" fn(P, P, usize)>,
        output_set_service: Option<unsafe extern "C" fn(P, P)>,
        output_last_error: Option<unsafe extern "C" fn(P) -> Cs>,
        output_signals: Option<unsafe extern "C" fn(P) -> P>,
        signal_connect: Option<unsafe extern "C" fn(P, Cs, SignalCallback, P)>,
        signal_disconnect: Option<unsafe extern "C" fn(P, Cs, SignalCallback, P)>,
        encoder_properties: Option<unsafe extern "C" fn(Cs) -> P>,
        output_procs: Option<unsafe extern "C" fn(P) -> P>,
        output_pause: Option<unsafe extern "C" fn(P, bool) -> bool>,
        output_reconnect: Option<unsafe extern "C" fn(P, i32, i32)>,
        output_set_delay: Option<unsafe extern "C" fn(P, u32, u32)>,
        bfree: Option<unsafe extern "C" fn(P)>,
        proc_call: Option<unsafe extern "C" fn(P, Cs, *mut Calldata) -> bool>,
        encoder_defaults: Option<unsafe extern "C" fn(Cs) -> P>,
        data_apply: Option<unsafe extern "C" fn(P, P)>,
        service_create: Option<unsafe extern "C" fn(Cs, Cs, P, P) -> P>,
        service_release: Option<unsafe extern "C" fn(P)>,
        set_audio_mixers: Option<unsafe extern "C" fn(P, u32)>,
        get_audio: Option<unsafe extern "C" fn() -> P>,
    }

    impl OutputApi {
        unsafe fn load(lib: &libloading::Library) -> Self {
            Self {
                view_create: sym(lib, "obs_view_create").ok(),
                view_destroy: sym(lib, "obs_view_destroy").ok(),
                view_set_source: sym(lib, "obs_view_set_source").ok(),
                view_add2: sym(lib, "obs_view_add2").ok(),
                view_remove: sym(lib, "obs_view_remove").ok(),
                video_encoder_create: sym(lib, "obs_video_encoder_create").ok(),
                audio_encoder_create: sym(lib, "obs_audio_encoder_create").ok(),
                encoder_release: sym(lib, "obs_encoder_release").ok(),
                encoder_set_video: sym(lib, "obs_encoder_set_video").ok(),
                encoder_set_audio: sym(lib, "obs_encoder_set_audio").ok(),
                output_create: sym(lib, "obs_output_create").ok(),
                output_release: sym(lib, "obs_output_release").ok(),
                output_start: sym(lib, "obs_output_start").ok(),
                output_stop: sym(lib, "obs_output_stop").ok(),
                output_active: sym(lib, "obs_output_active").ok(),
                output_reconnecting: sym(lib, "obs_output_reconnecting").ok(),
                output_total_bytes: sym(lib, "obs_output_get_total_bytes").ok(),
                output_set_video_encoder: sym(lib, "obs_output_set_video_encoder").ok(),
                output_set_audio_encoder: sym(lib, "obs_output_set_audio_encoder").ok(),
                output_set_service: sym(lib, "obs_output_set_service").ok(),
                output_last_error: sym(lib, "obs_output_get_last_error").ok(),
                output_signals: sym(lib, "obs_output_get_signal_handler").ok(),
                signal_connect: sym(lib, "signal_handler_connect").ok(),
                signal_disconnect: sym(lib, "signal_handler_disconnect").ok(),
                encoder_properties: sym(lib, "obs_get_encoder_properties").ok(),
                output_procs: sym(lib, "obs_output_get_proc_handler").ok(),
                output_pause: sym(lib, "obs_output_pause").ok(),
                output_reconnect: sym(lib, "obs_output_set_reconnect_settings").ok(),
                output_set_delay: sym(lib, "obs_output_set_delay").ok(),
                bfree: sym(lib, "bfree").ok(),
                proc_call: sym(lib, "proc_handler_call").ok(),
                encoder_defaults: sym(lib, "obs_encoder_defaults").ok(),
                data_apply: sym(lib, "obs_data_apply").ok(),
                service_create: sym(lib, "obs_service_create").ok(),
                service_release: sym(lib, "obs_service_release").ok(),
                set_audio_mixers: sym(lib, "obs_source_set_audio_mixers").ok(),
                get_audio: sym(lib, "obs_get_audio").ok(),
            }
        }
    }

    /// One running output and everything it holds (null: not used).
    struct OutputSession {
        view: P,
        video_encoder: P,
        /// One per track, in the output's track order.
        audio_encoders: Vec<P>,
        output: P,
        service: P,
        started: std::time::Instant,
        /// Has been active (connected / writing).
        was_active: bool,
        /// Last state sent to OBS Next.
        sent: Option<&'static str>,
        /// Asked to stop (`OutputStop`), when.
        stopping: Option<std::time::Instant>,
        /// Stream delay, s: after Stop it keeps sending this long.
        delay_sec: u32,
        /// Connected without dropping since (live only after a few seconds).
        steady_since: Option<std::time::Instant>,
        /// Connects and drops, from the output's signals.
        link: Option<std::sync::Arc<OutputLink>>,
        /// A replay buffer, and the saves already reported.
        replay: bool,
        saved_seen: u32,
        /// Why we gave up on it (sent once it has stopped).
        failure: Option<String>,
        /// Bytes written, as last sent to OBS Next.
        bytes_sent: u64,
        /// Streamlabs' libobs: the canvas its view's video uses (from
        /// `sl_canvas_acquire`; 0: none).
        sl_canvas: usize,
    }
    unsafe impl Send for OutputSession {}

    /// `void (*signal_callback_t)(void *data, calldata_t *cd)`
    type SignalCallback = unsafe extern "C" fn(P, P);

    /// An output's connects and drops, counted by libobs signal callbacks
    /// (polling can miss a connection that lasts half a second).
    #[derive(Default)]
    struct OutputLink {
        /// Last time it connected ("start" / "reconnect_success").
        connected: Mutex<Option<std::time::Instant>>,
        /// Drops in a row that came soon after connecting.
        quick_drops: std::sync::atomic::AtomicU32,
        /// Replay buffers: files written ("saved").
        saved: std::sync::atomic::AtomicU32,
    }

    unsafe extern "C" fn on_output_saved(data: P, _cd: P) {
        if let Some(link) = (data as *const OutputLink).as_ref() {
            link.saved.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Only replay buffers declare "saved" (connecting it elsewhere warns).
    const REPLAY_SAVED_SIGNAL: (&[u8], SignalCallback) = (b"saved\0", on_output_saved);

    unsafe extern "C" fn on_output_connected(data: P, _cd: P) {
        if let Some(link) = (data as *const OutputLink).as_ref() {
            if let Ok(mut c) = link.connected.lock() {
                *c = Some(std::time::Instant::now());
            }
        }
    }

    unsafe extern "C" fn on_output_dropped(data: P, _cd: P) {
        use std::sync::atomic::Ordering;
        let Some(link) = (data as *const OutputLink).as_ref() else {
            return;
        };
        // Retries that never connected don't count either way.
        let connected = link.connected.lock().ok().and_then(|mut c| c.take());
        match connected {
            Some(t) if t.elapsed() < OUTPUT_QUICK_DROP => {
                link.quick_drops.fetch_add(1, Ordering::SeqCst);
            }
            Some(_) => link.quick_drops.store(0, Ordering::SeqCst),
            None => {}
        }
    }

    const OUTPUT_LINK_SIGNALS: [(&[u8], SignalCallback); 3] = [
        (b"start\0", on_output_connected),
        (b"reconnect_success\0", on_output_connected),
        (b"reconnect\0", on_output_dropped),
    ];

    /// Count the output's connects and drops (see `OutputLink`).
    unsafe fn link_output(api: &OutputApi, o: &mut OutputSession) {
        let (Some(handler), Some(connect)) = (api.output_signals, api.signal_connect) else {
            return;
        };
        let sh = handler(o.output);
        if sh.is_null() {
            return;
        }
        let link = std::sync::Arc::new(OutputLink::default());
        let replay = o.replay.then_some(REPLAY_SAVED_SIGNAL);
        for (signal, cb) in OUTPUT_LINK_SIGNALS.into_iter().chain(replay) {
            connect(
                sh,
                signal.as_ptr() as Cs,
                cb,
                std::sync::Arc::as_ptr(&link) as P,
            );
        }
        o.link = Some(link);
    }

    /// Disconnect the callbacks before the link is freed.
    unsafe fn unlink_output(api: &OutputApi, o: &OutputSession) {
        let (Some(link), Some(handler), Some(disconnect)) =
            (&o.link, api.output_signals, api.signal_disconnect)
        else {
            return;
        };
        let sh = handler(o.output);
        if sh.is_null() {
            return;
        }
        let replay = o.replay.then_some(REPLAY_SAVED_SIGNAL);
        for (signal, cb) in OUTPUT_LINK_SIGNALS.into_iter().chain(replay) {
            disconnect(
                sh,
                signal.as_ptr() as Cs,
                cb,
                std::sync::Arc::as_ptr(link) as P,
            );
        }
    }

    /// Connected this long without dropping = live.
    const OUTPUT_STEADY: std::time::Duration = std::time::Duration::from_secs(3);
    /// A drop sooner than this after connecting counts as refused.
    const OUTPUT_QUICK_DROP: std::time::Duration = std::time::Duration::from_secs(10);
    /// Give up after this many quick drops in a row.
    const OUTPUT_MAX_QUICK_DROPS: u32 = 3;

    /// Release whatever a session holds (output first, view last).
    unsafe fn free_output(api: &OutputApi, o: &OutputSession) {
        let call = |f: Option<unsafe extern "C" fn(P)>, p: P| {
            if let (Some(f), false) = (f, p.is_null()) {
                f(p);
            }
        };
        if !o.output.is_null() {
            unlink_output(api, o);
        }
        call(api.output_release, o.output);
        call(api.service_release, o.service);
        call(api.encoder_release, o.video_encoder);
        for &e in &o.audio_encoders {
            call(api.encoder_release, e);
        }
        if !o.view.is_null() {
            call(api.view_remove, o.view);
            if let Some(set) = api.view_set_source {
                set(o.view, 0, std::ptr::null_mut());
            }
            call(api.view_destroy, o.view);
        }
        if o.sl_canvas != 0 {
            sl_canvas_release(o.sl_canvas);
        }
    }

    unsafe fn output_error(api: &OutputApi, output: P) -> Option<String> {
        let f = api.output_last_error?;
        if output.is_null() {
            return None;
        }
        let e = cstr(f(output));
        (!e.trim().is_empty()).then_some(e)
    }

    /// `struct calldata` (callback/calldata.h); empty = all zero.
    #[repr(C)]
    struct Calldata {
        stack: *mut u8,
        size: usize,
        capacity: usize,
        fixed: bool,
    }

    /// Replay buffer: write what it holds to a file (its "save" procedure;
    /// "saved" is reported by `watch_outputs`).
    unsafe fn save_replay(st: &State, id: u64) {
        let api = &st.api.out;
        let Ok(outputs) = st.outputs.lock() else {
            return;
        };
        let Some(o) = outputs
            .get(&id)
            .filter(|o| o.replay && o.stopping.is_none())
        else {
            return;
        };
        let (Some(procs), Some(call)) = (api.output_procs, api.proc_call) else {
            log_line("obs-next: this OBS version can't save replays");
            return;
        };
        let ph = procs(o.output);
        if ph.is_null() {
            return;
        }
        // "save" takes no parameters, so the calldata stays empty (nothing
        // to free).
        let mut cd = Calldata {
            stack: std::ptr::null_mut(),
            size: 0,
            capacity: 0,
            fixed: false,
        };
        if !call(ph, b"save\0".as_ptr() as Cs, &mut cd) {
            log_line(&format!("obs-next: output {id} couldn't save a replay"));
        }
    }

    /// Recording: continue in a new file now (libobs's "split_file"
    /// procedure; recordings are started ready for it, see `start_output`).
    unsafe fn split_recording(st: &State, id: u64) {
        let api = &st.api.out;
        let Ok(outputs) = st.outputs.lock() else {
            return;
        };
        let Some(o) = outputs
            .get(&id)
            .filter(|o| !o.replay && o.service.is_null() && o.stopping.is_none())
        else {
            return;
        };
        let (Some(procs), Some(call)) = (api.output_procs, api.proc_call) else {
            log_line("obs-next: this OBS version can't split recordings");
            return;
        };
        let ph = procs(o.output);
        if ph.is_null() {
            return;
        }
        let mut cd = Calldata {
            stack: std::ptr::null_mut(),
            size: 0,
            capacity: 0,
            fixed: false,
        };
        if !call(ph, b"split_file\0".as_ptr() as Cs, &mut cd) {
            log_line(&format!("obs-next: output {id} couldn't split its file"));
        } else {
            log_line(&format!("obs-next: output {id} -> new file"));
        }
        // The procedure answers in the calldata ("split_file_enabled"):
        // libobs allocated it.
        if !cd.stack.is_null() {
            if let Some(free) = api.bfree {
                free(cd.stack as P);
            }
        }
    }

    /// Build and start an output (see `HostCmd::OutputStart`).
    unsafe fn start_output(st: &State, id: u64, spec: plugin_protocol::OutputSpec) {
        use plugin_protocol::{OutputState, OutputTarget};
        let api = &st.api.out;
        let fail = |message: String| {
            log_line(&format!("obs-next: output {id} -> FAILED ({message})"));
            emit(&HostEvent::OutputState {
                id,
                state: OutputState::Stopped {
                    error: Some(message),
                },
            });
        };
        let (
            Some(view_create),
            Some(view_set_source),
            Some(view_add2),
            Some(venc_create),
            Some(aenc_create),
            Some(set_video),
            Some(set_audio),
            Some(output_create),
            Some(output_start),
            Some(set_venc),
            Some(set_aenc),
            Some(get_audio),
        ) = (
            api.view_create,
            api.view_set_source,
            api.view_add2,
            api.video_encoder_create,
            api.audio_encoder_create,
            api.encoder_set_video,
            api.encoder_set_audio,
            api.output_create,
            api.output_start,
            api.output_set_video_encoder,
            api.output_set_audio_encoder,
            api.get_audio,
        )
        else {
            return fail("this OBS version can't run outputs here (needs OBS 30 or newer)".into());
        };
        if st
            .outputs
            .lock()
            .map(|o| o.contains_key(&id))
            .unwrap_or(false)
        {
            return fail("already running".into());
        }
        let Some(feed) = st
            .sources
            .lock()
            .ok()
            .and_then(|m| m.get(&spec.feed).map(|s| s.source))
        else {
            return fail("Program isn't in the plugin host yet".into());
        };
        let name = |what: &str| CString::new(format!("OBS Next {what} {id}")).unwrap_or_default();
        let mut o = OutputSession {
            view: std::ptr::null_mut(),
            video_encoder: std::ptr::null_mut(),
            audio_encoders: Vec::new(),
            output: std::ptr::null_mut(),
            service: std::ptr::null_mut(),
            started: std::time::Instant::now(),
            was_active: false,
            sent: None,
            stopping: None,
            delay_sec: 0,
            steady_since: None,
            link: None,
            replay: matches!(spec.target, OutputTarget::Replay { .. }),
            saved_seen: 0,
            failure: None,
            bytes_sent: 0,
            sl_canvas: 0,
        };
        // Built step by step; anything that fails frees what was made.
        let built: Result<(), String> = (|| {
            // Video: a view of the Program feed, scaled to the output size.
            o.view = view_create();
            if o.view.is_null() {
                return Err("couldn't create a video view".into());
            }
            view_set_source(o.view, 0, feed);
            let ovi = VideoInfo {
                graphics_module: GRAPHICS_MODULE.get().map_or(std::ptr::null(), |&p| p as Cs),
                fps_num: spec.fps_num.max(1),
                fps_den: spec.fps_den.max(1),
                base_width: st.canvas.0,
                base_height: st.canvas.1,
                output_width: spec.width.max(2) & !1,
                output_height: spec.height.max(2) & !1,
                output_format: VIDEO_FORMAT_NV12,
                adapter: 0,
                gpu_conversion: true,
                colorspace: COLOR_SPACE.load(std::sync::atomic::Ordering::Relaxed),
                range: COLOR_RANGE.load(std::sync::atomic::Ordering::Relaxed),
                scale_type: SCALE_TYPE.load(std::sync::atomic::Ordering::Relaxed),
            };
            let ovi_ptr = if STREAMLABS.load(std::sync::atomic::Ordering::Relaxed) {
                o.sl_canvas = sl_canvas_acquire(&ovi).ok_or("Streamlabs' libobs couldn't make a canvas")?;
                o.sl_canvas as *mut c_void
            } else {
                ovi.leak_for_libobs()
            };
            let video = view_add2(o.view, ovi_ptr);
            if video.is_null() {
                return Err("libobs couldn't make the output's video".into());
            }

            let vid = CString::new(spec.video_encoder.clone()).map_err(|e| e.to_string())?;
            let data = settings_data(&st.api, &spec.video_settings);
            o.video_encoder = venc_create(
                vid.as_ptr(),
                name("video").as_ptr(),
                data,
                std::ptr::null_mut(),
            );
            if !data.is_null() {
                (st.api.data_release)(data);
            }
            if o.video_encoder.is_null() {
                return Err(format!(
                    "encoder \"{}\" isn't available",
                    spec.video_encoder
                ));
            }
            set_video(o.video_encoder, video);

            let aid = CString::new(spec.audio_encoder.clone()).map_err(|e| e.to_string())?;
            // One encoder per OBS Next track t, reading libobs mix t.
            let tracks: Vec<u8> = if spec.audio_tracks.is_empty() {
                vec![1]
            } else {
                spec.audio_tracks.clone()
            };
            for t in tracks {
                if !(1..=PROGRAM_TRACKS as u8).contains(&t) {
                    return Err(format!("audio track {t} can't be used here (1–5)"));
                }
                let data = settings_data(&st.api, &spec.audio_settings);
                let enc = aenc_create(
                    aid.as_ptr(),
                    name(&format!("audio{t}")).as_ptr(),
                    data,
                    t as usize,
                    std::ptr::null_mut(),
                );
                if !data.is_null() {
                    (st.api.data_release)(data);
                }
                if enc.is_null() {
                    return Err(format!(
                        "audio encoder \"{}\" isn't available",
                        spec.audio_encoder
                    ));
                }
                set_audio(enc, get_audio());
                o.audio_encoders.push(enc);
            }

            // Output (+ service for streams).
            let (output_id, output_settings, service) = match &spec.target {
                OutputTarget::Rtmp {
                    server,
                    key,
                    dyn_bitrate,
                } => (
                    "rtmp_output",
                    // Needs a CBR encoder that can change bitrate live.
                    serde_json::json!({ "dyn_bitrate": dyn_bitrate }),
                    Some((
                        "rtmp_custom",
                        serde_json::json!({ "server": server, "key": key }),
                    )),
                ),
                OutputTarget::Srt { url } => (
                    "ffmpeg_mpegts_muxer",
                    serde_json::json!({}),
                    Some((
                        "rtmp_custom",
                        serde_json::json!({ "server": url, "key": "" }),
                    )),
                ),
                OutputTarget::Whip { url, token } => (
                    "whip_output",
                    serde_json::json!({}),
                    Some((
                        "whip_custom",
                        serde_json::json!({ "server": url, "bearer_token": token }),
                    )),
                ),
                OutputTarget::File {
                    path,
                    split_sec,
                    split_mb,
                    directory,
                    muxer_settings,
                } => {
                    let mut s =
                        serde_json::json!({ "path": path, "muxer_settings": muxer_settings });
                    // New files named like the first, by the clock. Always
                    // ready to split (by hand, too); limits of 0 never split
                    // by themselves.
                    {
                        s["split_file"] = true.into();
                        s["max_time_sec"] = (*split_sec).into();
                        s["max_size_mb"] = (*split_mb).into();
                        s["directory"] = directory.clone().into();
                        s["format"] = "OBS-Next %CCYY-%MM-%DD %hh-%mm-%ss".into();
                        s["extension"] = std::path::Path::new(path)
                            .extension()
                            .map_or("mkv".to_string(), |e| e.to_string_lossy().into_owned())
                            .into();
                        s["allow_spaces"] = true.into();
                    }
                    ("ffmpeg_muxer", s, None)
                }
                // No size limit (0): the time limit decides.
                OutputTarget::Replay { directory, seconds } => (
                    "replay_buffer",
                    serde_json::json!({
                        "directory": directory,
                        "format": "Replay %CCYY-%MM-%DD %hh-%mm-%ss",
                        "extension": "mkv",
                        "allow_spaces": true,
                        "max_time_sec": seconds,
                        "max_size_mb": 0,
                    }),
                    None,
                ),
            };
            let oid = CString::new(output_id).map_err(|e| e.to_string())?;
            let data = settings_data(&st.api, &output_settings);
            o.output = output_create(
                oid.as_ptr(),
                name("output").as_ptr(),
                data,
                std::ptr::null_mut(),
            );
            if !data.is_null() {
                (st.api.data_release)(data);
            }
            if o.output.is_null() {
                return Err(format!("output \"{output_id}\" isn't available"));
            }
            if let Some((service_id, settings)) = service {
                let (Some(create), Some(set)) = (api.service_create, api.output_set_service) else {
                    return Err("this OBS version has no streaming services".into());
                };
                let sid = CString::new(service_id).map_err(|e| e.to_string())?;
                let data = settings_data(&st.api, &settings);
                o.service = create(
                    sid.as_ptr(),
                    name("service").as_ptr(),
                    data,
                    std::ptr::null_mut(),
                );
                if !data.is_null() {
                    (st.api.data_release)(data);
                }
                if o.service.is_null() {
                    return Err(format!("service \"{service_id}\" isn't available"));
                }
                set(o.output, o.service);
            }
            set_venc(o.output, o.video_encoder);
            for (i, &e) in o.audio_encoders.iter().enumerate() {
                set_aenc(o.output, e, i);
            }
            link_output(api, &mut o);
            // Settings → Stream → Reconnect (tries, seconds between).
            if let (Some((tries, secs)), Some(set)) = (spec.reconnect, api.output_reconnect) {
                set(o.output, tries.min(1000) as i32, secs.clamp(1, 30) as i32);
            }
            // Stream delay (OBS's own): kept across reconnects, like OBS's
            // default "preserve cutoff point".
            let streams = !matches!(
                spec.target,
                OutputTarget::File { .. } | OutputTarget::Replay { .. }
            );
            if let (true, true, Some(set)) = (streams, spec.delay_sec > 0, api.output_set_delay) {
                const OBS_OUTPUT_DELAY_PRESERVE: u32 = 1;
                set(
                    o.output,
                    spec.delay_sec.min(1800),
                    OBS_OUTPUT_DELAY_PRESERVE,
                );
                o.delay_sec = spec.delay_sec.min(1800);
            }
            if !output_start(o.output) {
                return Err(
                    output_error(api, o.output).unwrap_or_else(|| "the output didn't start".into())
                );
            }
            Ok(())
        })();
        match built {
            Ok(()) => {
                log_line(&format!(
                    "obs-next: output {id} ({} → {output}) -> started",
                    spec.video_encoder,
                    output = match &spec.target {
                        OutputTarget::Rtmp { .. } => "RTMP",
                        OutputTarget::Srt { .. } => "SRT",
                        OutputTarget::Whip { .. } => "WHIP",
                        OutputTarget::File { .. } => "file",
                        OutputTarget::Replay { .. } => "replay buffer",
                    }
                ));
                if let Ok(mut outputs) = st.outputs.lock() {
                    outputs.insert(id, o);
                }
            }
            Err(e) => {
                free_output(api, &o);
                fail(e);
            }
        }
    }

    /// Every 500 ms: report state changes, and free outputs that ended.
    /// OBSNEXT_HOST_DIAG=1: every 2 s, what libobs and the outputs did
    /// (frames rendered / lagged, frames and bytes per output, audio feeds
    /// active), into the log. For looking into a libobs that misbehaves.
    unsafe fn diag_outputs(outputs: &HashMap<u64, OutputSession>) {
        static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
        static ON: OnceLock<bool> = OnceLock::new();
        if !*ON.get_or_init(|| std::env::var_os("OBSNEXT_HOST_DIAG").is_some()) {
            return;
        }
        let Ok(mut last) = LAST.lock() else { return };
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(2)) {
            return;
        }
        *last = Some(std::time::Instant::now());
        let Ok(lib) = libloading::Library::new("obs.dll") else { return };
        let total: Option<libloading::Symbol<unsafe extern "C" fn() -> u32>> =
            lib.get(b"obs_get_total_frames\0").ok();
        let lagged: Option<libloading::Symbol<unsafe extern "C" fn() -> u32>> =
            lib.get(b"obs_get_lagged_frames\0").ok();
        let out_frames: Option<libloading::Symbol<unsafe extern "C" fn(P) -> i32>> =
            lib.get(b"obs_output_get_total_frames\0").ok();
        let out_bytes: Option<libloading::Symbol<unsafe extern "C" fn(P) -> u64>> =
            lib.get(b"obs_output_get_total_bytes\0").ok();
        let src_active: Option<libloading::Symbol<unsafe extern "C" fn(P) -> bool>> =
            lib.get(b"obs_source_active\0").ok();
        let enc_active: Option<libloading::Symbol<unsafe extern "C" fn(P) -> bool>> =
            lib.get(b"obs_encoder_active\0").ok();
        let mut line = format!(
            "obs-next diag: frames {} lagged {}",
            total.map_or(0, |f| f()),
            lagged.map_or(0, |f| f())
        );
        for (id, o) in outputs {
            line += &format!(
                "; output {id}: frames {} bytes {} venc {}",
                out_frames.as_ref().map_or(-1, |f| f(o.output)),
                out_bytes.as_ref().map_or(0, |f| f(o.output)),
                enc_active.as_ref().is_some_and(|f| f(o.video_encoder)),
            );
        }
        if let Ok(feeds) = audio_feeds().lock() {
            for (id, &src) in feeds.iter() {
                line += &format!(
                    "; audio feed {id} active {}",
                    src_active.as_ref().is_some_and(|f| f(src as P))
                );
            }
        }
        log_line(&line);
    }

    unsafe fn watch_outputs(st: &State) {
        use plugin_protocol::OutputState;
        let api = &st.api.out;
        let (Some(active), Some(reconnecting)) = (api.output_active, api.output_reconnecting)
        else {
            return;
        };
        let Ok(mut outputs) = st.outputs.lock() else {
            return;
        };
        let mut ended: Vec<(u64, Option<String>)> = Vec::new();
        diag_outputs(&outputs);
        for (&id, o) in outputs.iter_mut() {
            let is_active = active(o.output);
            // Bytes written (obs-websocket outputBytes), also while a
            // delayed stream plays out.
            if let Some(total) = api.output_total_bytes {
                let bytes = total(o.output);
                if bytes != o.bytes_sent {
                    o.bytes_sent = bytes;
                    emit(&HostEvent::OutputBytes { id, bytes });
                }
            }
            if let Some(since) = o.stopping {
                // Asked to stop: done once inactive (files are finalized).
                let grace = std::time::Duration::from_secs(10 + o.delay_sec as u64);
                if !is_active || since.elapsed() > grace {
                    ended.push((id, o.failure.take()));
                }
                continue;
            }
            if is_active {
                o.was_active = true;
                let now = std::time::Instant::now();
                let state = if reconnecting(o.output) {
                    o.steady_since = None;
                    Some("reconnecting")
                } else {
                    // Streams: connected for a moment isn't live yet.
                    let since = *o.steady_since.get_or_insert(now);
                    if o.service.is_null() || since.elapsed() >= OUTPUT_STEADY {
                        Some("live")
                    } else {
                        None // (re)connecting: keep what was sent
                    }
                };
                // Dropped right after connecting, again and again: the
                // server refuses what we send (codec, key…).
                let quick_drops = o.link.as_ref().map_or(0, |l| {
                    l.quick_drops.load(std::sync::atomic::Ordering::SeqCst)
                });
                if quick_drops >= OUTPUT_MAX_QUICK_DROPS {
                    log_line(&format!(
                        "obs-next: output {id} keeps dropping right after connecting; giving up"
                    ));
                    if let Some(stop) = api.output_stop {
                        stop(o.output);
                    }
                    o.stopping = Some(now);
                    o.failure = Some(
                        "the server closed the connection right after connecting, 3 times in a \
                         row. Check the stream key, and that the server takes this codec \
                         (Twitch only takes H.264 over RTMP)"
                            .to_string(),
                    );
                    continue;
                }
                // Replay buffers: a file was written.
                let saved = o
                    .link
                    .as_ref()
                    .map_or(0, |l| l.saved.load(std::sync::atomic::Ordering::SeqCst));
                if saved != o.saved_seen {
                    o.saved_seen = saved;
                    log_line(&format!("obs-next: output {id} saved a replay"));
                    emit(&HostEvent::OutputState {
                        id,
                        state: OutputState::Saved,
                    });
                }
                let Some(state) = state else {
                    continue;
                };
                if o.sent != Some(state) {
                    o.sent = Some(state);
                    emit(&HostEvent::OutputState {
                        id,
                        state: if state == "live" {
                            OutputState::Live
                        } else {
                            OutputState::Reconnecting
                        },
                    });
                }
            } else if o.was_active || o.started.elapsed() > std::time::Duration::from_secs(20) {
                // Ended by itself (disconnected for good, connection refused…).
                let error =
                    output_error(api, o.output).unwrap_or_else(|| "the output stopped".to_string());
                ended.push((id, Some(error)));
            }
        }
        for (id, error) in ended {
            if let Some(o) = outputs.remove(&id) {
                free_output(api, &o);
                log_line(&format!(
                    "obs-next: output {id} -> stopped{}",
                    error
                        .as_deref()
                        .map(|e| format!(" ({e})"))
                        .unwrap_or_default()
                ));
                emit(&HostEvent::OutputState {
                    id,
                    state: OutputState::Stopped { error },
                });
            }
        }
    }

    /// An audio feed for a mixer channel's filters (see `read_channel_audio`).
    /// `program`: OBS Next's audio track `track` (1–5; 0 = 1) for outputs.
    unsafe fn create_audio_feed(st: &State, id: u64, name: &str, program: bool, track: u8) {
        let api = &st.api;
        let cname = CString::new(name).unwrap_or_default();
        let registered = !(api.type_display_name)(AUDIO_FEED_TYPE.as_ptr() as Cs).is_null();
        let source = if registered {
            (api.source_create)(
                AUDIO_FEED_TYPE.as_ptr() as Cs,
                cname.as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        } else {
            std::ptr::null_mut()
        };
        if source.is_null() {
            log_line(&format!("obs-next: audio feed {id} -> FAILED"));
            emit(&HostEvent::SourceError {
                id,
                message: "this OBS version can't run audio filters here".into(),
            });
            return;
        }
        log_line(&format!("obs-next: audio feed {id} (\"{name}\") -> ok"));
        if program {
            // OBS Next's track t for outputs here: libobs mix t only, as an
            // output channel (libobs mixes only those), never sent back.
            let t = track.clamp(1, PROGRAM_TRACKS as u8);
            if let Some(f) = api.out.set_audio_mixers {
                f(source, 1 << t);
            }
            if let Some(set) = api.set_output_source {
                set(PROGRAM_AUDIO_CHANNEL + u32::from(t) - 1, source);
            }
            PROGRAM_AUDIO[usize::from(t) - 1].store(id, std::sync::atomic::Ordering::Relaxed);
        } else {
            (api.add_audio_cb)(source, on_audio, id as usize as P);
        }
        if let Ok(mut map) = st.sources.lock() {
            map.insert(
                id,
                Live {
                    source,
                    texrender: std::ptr::null_mut(),
                    ring: None,
                    ring_serial: 0,
                    showing: false,
                    last: 0,
                    pending: false,
                    filters: Vec::new(),
                    is_transition: false,
                    transitioning: false,
                    run: 0,
                    tr_feeds: None,
                    feed: None,
                },
            );
        }
        if let Ok(mut feeds) = audio_feeds().lock() {
            feeds.insert(id, source as usize);
        }
    }

    unsafe fn handle(st: &'static State, cmd: HostCmd) {
        let api = &st.api;
        match cmd {
            HostCmd::Create {
                id,
                type_id,
                name,
                settings,
                showing,
            } => {
                let (Ok(t), Ok(n)) = (CString::new(type_id.clone()), CString::new(name)) else {
                    return;
                };
                // libobs still hands back a placeholder for unknown types,
                // so check that a loaded plugin actually provides this one.
                if (api.type_display_name)(t.as_ptr()).is_null() {
                    log_line(&format!(
                        "obs-next: create \"{type_id}\" (id {id}) -> FAILED (no plugin provides it)"
                    ));
                    emit(&HostEvent::SourceError {
                        id,
                        message: format!(
                            "\"{type_id}\" isn't available: the OBS plugin that provides it didn't load"
                        ),
                    });
                    return;
                }
                let data = settings_data(api, &settings);
                let source =
                    (api.source_create)(t.as_ptr(), n.as_ptr(), data, std::ptr::null_mut());
                if !data.is_null() {
                    (api.data_release)(data);
                }
                log_line(&format!(
                    "obs-next: create \"{type_id}\" (id {id}) -> {}",
                    if source.is_null() { "FAILED" } else { "ok" }
                ));
                if source.is_null() {
                    emit(&HostEvent::SourceError {
                        id,
                        message: format!("\"{type_id}\" isn't available (plugin not installed?)"),
                    });
                    return;
                }
                // OBS transitions: canvas-sized and fed OBS Next's two scenes;
                // `draw` notices when they're done.
                let is_transition =
                    api.source_get_type.map(|f| f(source)) == Some(OBS_SOURCE_TYPE_TRANSITION);
                if is_transition {
                    if let Some(f) = api.transition_set_size {
                        f(source, st.canvas.0, st.canvas.1);
                    }
                    // Its sound goes to OBS Next on track 1 (see `on_mix`);
                    // outputs here use track 2 (OBS Next's whole mix).
                    if let Some(f) = api.out.set_audio_mixers {
                        f(source, 1 << 0);
                    }
                    if let (Some(feeds), Some(set)) = (ensure_feeds(st), api.transition_set) {
                        set(source, feeds[0]);
                    }
                }
                if showing {
                    set_showing(api, source, true);
                    if is_transition {
                        transition_audio(api, id, source, true);
                    }
                }
                (api.add_audio_cb)(source, on_audio, id as usize as P);
                if DEVICE_TYPES.contains(&type_id.as_str()) {
                    if let Ok(mut d) = device_sources().lock() {
                        d.insert(id);
                    }
                }
                if type_id == "dshow_input" {
                    // (Lists every camera: off this thread, see `off_thread`.)
                    off_thread(st, source, "moved-device", move |st, source| {
                        find_moved_device(st, id, source, &settings)
                    });
                }
                if let Ok(mut map) = st.sources.lock() {
                    map.insert(
                        id,
                        Live {
                            source,
                            texrender: std::ptr::null_mut(),
                            ring: None,
                            ring_serial: 0,
                            showing,
                            last: 0,
                            pending: false,
                            filters: Vec::new(),
                            is_transition,
                            transitioning: false,
                            run: 0,
                            tr_feeds: None,
                            feed: None,
                        },
                    );
                }
            }
            HostCmd::CreateFeed {
                id,
                name,
                width,
                height,
                showing,
            } => create_feed(st, id, &name, width, height, showing),
            HostCmd::CreateAudio {
                id,
                name,
                program,
                track,
            } => create_audio_feed(st, id, &name, program, track),
            HostCmd::OutputStart { id, spec } => start_output(st, id, spec),
            HostCmd::OutputSave { id } => save_replay(st, id),
            HostCmd::OutputSplit { id } => split_recording(st, id),
            HostCmd::OutputPause { id, paused } => {
                let done = st.outputs.lock().ok().and_then(|outputs| {
                    let o = outputs.get(&id)?;
                    let pause = api.out.output_pause?;
                    Some(pause(o.output, paused))
                });
                if done != Some(true) {
                    log_line(&format!(
                        "obs-next: output {id} couldn't {}",
                        if paused { "pause" } else { "resume" }
                    ));
                }
            }
            HostCmd::OutputStop { id } => {
                if let Ok(mut outputs) = st.outputs.lock() {
                    if let Some(o) = outputs.get_mut(&id) {
                        if o.stopping.is_none() {
                            if let Some(stop) = api.out.output_stop {
                                stop(o.output);
                            }
                            o.stopping = Some(std::time::Instant::now());
                        }
                    }
                }
            }
            HostCmd::Interact { id, event } => interact(st, id, event),
            HostCmd::TransitionStart {
                id,
                duration_ms,
                run,
                feeds: own,
                size,
            } => {
                let (source, own_sources) = match st.sources.lock() {
                    Ok(mut m) => {
                        // Its own pair of scene feeds (vertical canvas).
                        let own_sources =
                            own.and_then(|[a, b]| Some([m.get(&a)?.source, m.get(&b)?.source]));
                        let source = m.get_mut(&id).map(|s| {
                            s.transitioning = true;
                            s.run = run;
                            s.tr_feeds = own;
                            s.source
                        });
                        (source, own_sources)
                    }
                    Err(_) => (None, None),
                };
                if let (Some(src), Some([w, h]), Some(f)) = (source, size, api.transition_set_size)
                {
                    f(src, w.max(2), h.max(2));
                }
                // Its sound is the one mixed while it runs.
                if let Some(src) = source {
                    transition_audio(api, id, src, true);
                }
                let feeds = match own {
                    Some(_) => own_sources,
                    None => st
                        .feeds
                        .lock()
                        .ok()
                        .and_then(|f| f.as_ref().map(|f| f.sources)),
                };
                let started = match (source, feeds, api.transition_set, api.transition_start) {
                    (Some(src), Some(feeds), Some(set), Some(start)) => {
                        set(src, feeds[0]);
                        start(src, OBS_TRANSITION_MODE_AUTO, duration_ms.max(1), feeds[1])
                    }
                    _ => false,
                };
                if !started {
                    log_line(&format!("obs-next: transition {id} didn't start"));
                    if let Ok(mut m) = st.sources.lock() {
                        if let Some(s) = m.get_mut(&id) {
                            s.transitioning = false;
                        }
                    }
                    emit(&HostEvent::TransitionEnded { id, run });
                }
            }
            HostCmd::Show { id, showing } => {
                if let Ok(mut map) = st.sources.lock() {
                    // A transition with scene feeds of its own goes back to
                    // its own outgoing one.
                    let own_from = map
                        .get(&id)
                        .and_then(|s| s.tr_feeds)
                        .and_then(|[a, _]| map.get(&a).map(|f| f.source));
                    if let Some(s) = map.get_mut(&id) {
                        if s.showing != showing {
                            s.showing = showing;
                            set_showing(api, s.source, showing);
                            if s.is_transition {
                                // Back to "showing the outgoing scene": after
                                // a run libobs leaves it on the incoming feed
                                // (its audio side never ends here), which would
                                // flash the next scene before the next start.
                                s.transitioning = false;
                                let from = own_from.or_else(|| {
                                    st.feeds
                                        .lock()
                                        .ok()
                                        .and_then(|f| f.as_ref().map(|f| f.sources[0]))
                                });
                                if let (Some(from), Some(set)) = (from, api.transition_set) {
                                    set(s.source, from);
                                }
                                transition_audio(api, id, s.source, showing);
                            }
                        }
                    }
                }
            }
            HostCmd::Update { id, settings } => {
                if let Ok(map) = st.sources.lock() {
                    if let Some(s) = map.get(&id) {
                        let data = settings_data(api, &settings);
                        if !data.is_null() {
                            (api.source_update)(s.source, data);
                            (api.data_release)(data);
                        }
                    }
                }
            }
            HostCmd::Destroy { id } => {
                // Audio feeds: no more channel audio into it (waits for any
                // packet being filtered right now).
                if let Ok(mut feeds) = audio_feeds().lock() {
                    feeds.remove(&id);
                }
                for (k, slot) in PROGRAM_AUDIO.iter().enumerate() {
                    if slot.load(std::sync::atomic::Ordering::Relaxed) == id {
                        slot.store(0, std::sync::atomic::Ordering::Relaxed);
                        if let Some(set) = api.set_output_source {
                            set(PROGRAM_AUDIO_CHANNEL + k as u32, std::ptr::null_mut());
                        }
                    }
                }
                let removed = st.sources.lock().ok().and_then(|mut m| m.remove(&id));
                if let Some(s) = removed {
                    for (_, f) in &s.filters {
                        (api.props.filter_remove)(s.source, *f);
                        (api.source_release)(*f);
                    }
                    (api.enter_graphics)();
                    if !s.texrender.is_null() {
                        (api.texrender_destroy)(s.texrender);
                    }
                    drop(s.ring);
                    (api.leave_graphics)();
                    if s.showing {
                        set_showing(api, s.source, false);
                    }
                    if s.is_transition {
                        transition_audio(api, id, s.source, false);
                    }
                    (api.remove_audio_cb)(s.source, on_audio, id as usize as P);
                    let device = device_sources().lock().map(|mut d| d.remove(&id)).unwrap_or(false);
                    if device {
                        // A camera's release waits for its device thread,
                        // which a hung camera holds up for minutes.
                        let src = s.source as usize;
                        let release = api.source_release;
                        RELEASING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let spawned = std::thread::Builder::new().name("release-device".into()).spawn(move || {
                            let t = std::time::Instant::now();
                            release(src as P);
                            log_line(&format!(
                                "obs-next: device source {id} closed in {} ms",
                                t.elapsed().as_millis()
                            ));
                            RELEASING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                        });
                        if spawned.is_err() {
                            RELEASING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                        }
                    } else {
                        (api.source_release)(s.source);
                    }
                    // A scene feed's texture goes once nothing draws it.
                    if let Some((texture, tex)) = s.feed {
                        (api.enter_graphics)();
                        if let Ok(mut map) = feed_map().lock() {
                            map.remove(&id);
                        }
                        if let Some(destroy) = api.texture_destroy {
                            destroy(tex as P);
                        }
                        (api.leave_graphics)();
                        drop(texture);
                    }
                }
            }
            HostCmd::GetProperties { id, filter } => {
                let device = filter.is_none() && device_sources().lock().is_ok_and(|d| d.contains(&id));
                match (device, target(st, id, filter)) {
                    // A camera's properties list every camera: off this thread.
                    (true, Some(source)) => off_thread(st, source, "device-props", move |st, source| {
                        send_properties_of(st, id, filter, source)
                    }),
                    _ => send_properties(st, id, filter),
                }
            }
            HostCmd::EncoderProperties { encoder, settings } => {
                send_encoder_properties(st, &encoder, &settings)
            }
            HostCmd::UpdateFilter {
                id,
                filter,
                settings,
            } => {
                if let Some(target) = target(st, id, Some(filter)) {
                    let data = settings_data(api, &vst_safe(None, &settings));
                    if !data.is_null() {
                        (api.source_update)(target, data);
                        (api.data_release)(data);
                    }
                }
            }
            HostCmd::PressButton { id, filter, name } => {
                if VST_EDITOR_BUTTONS.contains(&name.as_str()) {
                    log_line("obs-next: VST editor windows aren't supported (no Qt here)");
                } else if let (Some(target), Ok(cname)) =
                    (target(st, id, filter), CString::new(name))
                {
                    let pa = &api.props;
                    let props = (pa.source_properties)(target);
                    if !props.is_null() {
                        let p = (pa.get)(props, cname.as_ptr());
                        if !p.is_null() {
                            (pa.button_clicked)(p, target);
                        }
                        (pa.destroy)(props);
                    }
                }
                send_properties(st, id, filter);
            }
            HostCmd::AddFilter {
                id,
                filter,
                type_id,
                name,
                settings,
                enabled,
            } => {
                let Ok(mut map) = st.sources.lock() else {
                    return;
                };
                let Some(s) = map.get_mut(&id) else { return };
                let (Ok(t), Ok(n)) = (CString::new(type_id.clone()), CString::new(name)) else {
                    return;
                };
                // A filter whose plugin didn't load would be an empty
                // placeholder: leave it out and keep showing the source.
                if (api.type_display_name)(t.as_ptr()).is_null() {
                    log_line(&format!(
                        "obs-next: filter \"{type_id}\" on source {id} skipped (no plugin provides it)"
                    ));
                    return;
                }
                let data = settings_data(api, &vst_safe(Some(&type_id), &settings));
                let f = (api.source_create)(t.as_ptr(), n.as_ptr(), data, std::ptr::null_mut());
                if !data.is_null() {
                    (api.data_release)(data);
                }
                if f.is_null() {
                    emit(&HostEvent::SourceError {
                        id,
                        message: format!("filter \"{type_id}\" isn't available"),
                    });
                    return;
                }
                (api.props.filter_add)(s.source, f);
                (api.props.set_enabled)(f, enabled);
                s.filters.push((filter, f));
            }
            HostCmd::RemoveFilter { id, filter } => {
                let Ok(mut map) = st.sources.lock() else {
                    return;
                };
                let Some(s) = map.get_mut(&id) else { return };
                if let Some(pos) = s.filters.iter().position(|(fid, _)| *fid == filter) {
                    let (_, f) = s.filters.remove(pos);
                    (api.props.filter_remove)(s.source, f);
                    (api.source_release)(f);
                }
            }
            HostCmd::MoveFilter { id, filter, up } => {
                let Ok(mut map) = st.sources.lock() else {
                    return;
                };
                let Some(s) = map.get_mut(&id) else { return };
                if let Some(pos) = s.filters.iter().position(|(fid, _)| *fid == filter) {
                    let to = if up {
                        pos.checked_sub(1)
                    } else {
                        (pos + 1 < s.filters.len()).then_some(pos + 1)
                    };
                    if let Some(to) = to {
                        let f = s.filters[pos].1;
                        // OBS_ORDER_MOVE_UP = 0, OBS_ORDER_MOVE_DOWN = 1.
                        (api.props.filter_set_order)(s.source, f, if up { 0 } else { 1 });
                        s.filters.swap(pos, to);
                    }
                }
            }
            HostCmd::Media { id, action } => {
                let source = st
                    .sources
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&id).map(|s| s.source));
                if let Some(src) = source {
                    let p = &api.props;
                    match action.as_str() {
                        "play" => p.media_play_pause.map(|f| f(src, false)),
                        "pause" => p.media_play_pause.map(|f| f(src, true)),
                        "restart" => p.media_restart.map(|f| f(src)),
                        "stop" => p.media_stop.map(|f| f(src)),
                        "next" => p.media_next.map(|f| f(src)),
                        "previous" => p.media_previous.map(|f| f(src)),
                        _ => None,
                    };
                }
            }
            HostCmd::MediaSeek { id, ms } => {
                let source = st
                    .sources
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&id).map(|s| s.source));
                if let (Some(src), Some(f)) = (source, api.props.media_set_time) {
                    f(src, ms.max(0));
                }
            }
            HostCmd::MediaQuery { id } => {
                let source = st
                    .sources
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&id).map(|s| s.source));
                let p = &api.props;
                let (state, time_ms, duration_ms) = match source {
                    Some(src) => (
                        p.media_get_state.map_or(0, |f| f(src)),
                        p.media_get_time.map_or(-1, |f| f(src)),
                        p.media_get_duration.map_or(-1, |f| f(src)),
                    ),
                    None => (0, -1, -1),
                };
                emit(&HostEvent::MediaStatus {
                    id,
                    state,
                    time_ms,
                    duration_ms,
                });
            }
            HostCmd::SetFilterEnabled {
                id,
                filter,
                enabled,
            } => {
                if let Some(f) = target(st, id, Some(filter)) {
                    (api.props.set_enabled)(f, enabled);
                }
            }
        }
    }

    /// The source itself, or one of its filters.
    unsafe fn target(st: &State, id: u64, filter: Option<u64>) -> Option<P> {
        let map = st.sources.lock().ok()?;
        let s = map.get(&id)?;
        match filter {
            None => Some(s.source),
            Some(fid) => s.filters.iter().find(|(f, _)| *f == fid).map(|(_, p)| *p),
        }
    }

    /// A Video Capture Device whose saved camera (or audio device) isn't
    /// listed any more but is there at a new USB path: switch to it and
    /// tell OBS Next, which saves it (see `plugin_protocol::moved_device`).
    unsafe fn find_moved_device(st: &State, id: u64, source: P, settings: &serde_json::Value) {
        let api = &st.api;
        let pa = &api.props;
        let saved: Vec<(&str, String)> = super::plugin_protocol::DSHOW_DEVICE_KEYS
            .iter()
            .filter_map(|k| {
                let v = settings.get(*k)?.as_str()?;
                (!v.is_empty()).then(|| (*k, v.to_string()))
            })
            .collect();
        if saved.is_empty() {
            return;
        }
        let props = (pa.source_properties)(source);
        if props.is_null() {
            return;
        }
        let mut patch = serde_json::Map::new();
        for (key, old) in saved {
            let Ok(k) = CString::new(key) else { continue };
            let p = (pa.get)(props, k.as_ptr());
            if p.is_null() {
                continue;
            }
            let items: Vec<(String, bool)> = (0..(pa.list_count)(p))
                .map(|i| (cstr((pa.list_item_string)(p, i)), !(pa.list_item_disabled)(p, i)))
                .collect();
            if let Some(new) = super::plugin_protocol::moved_device(&old, &items) {
                let name = old.split(':').next().unwrap_or("").replace("#22", "#").replace("#3A", ":");
                log_line(&format!(
                    "obs-next: source {id}: \"{name}\" is at a new USB path; switched to it"
                ));
                patch.insert(key.to_string(), serde_json::Value::String(new));
            }
        }
        (pa.destroy)(props);
        if patch.is_empty() {
            return;
        }
        let patch = serde_json::Value::Object(patch);
        let data = settings_data(api, &patch);
        if !data.is_null() {
            (api.source_update)(source, data);
            (api.data_release)(data);
        }
        emit(&HostEvent::SettingsFixed { id, settings: patch });
    }

    unsafe fn send_properties(st: &State, id: u64, filter: Option<u64>) {
        let Some(target) = target(st, id, filter) else {
            return;
        };
        send_properties_of(st, id, filter, target)
    }

    /// Sources on hardware: cameras and capture cards, audio devices,
    /// DeckLink / AJA cards.
    const DEVICE_TYPES: [&str; 5] =
        ["dshow_input", "wasapi_input_capture", "wasapi_output_capture", "decklink-input", "aja_source"];

    /// Device releases still running (see `close_devices`).
    static RELEASING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    /// Closes every device source properly (each on its own thread, so a
    /// hung one can't hold up the rest), waiting at most `limit` for them.
    unsafe fn close_devices(st: &'static State, limit: std::time::Duration) {
        let ids: Vec<u64> = device_sources().lock().map(|d| d.iter().copied().collect()).unwrap_or_default();
        if ids.is_empty() && RELEASING.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            return;
        }
        let started = std::time::Instant::now();
        let closing = ids.len() + RELEASING.load(std::sync::atomic::Ordering::SeqCst);
        for id in &ids {
            handle(st, HostCmd::Destroy { id: *id });
        }
        while RELEASING.load(std::sync::atomic::Ordering::SeqCst) > 0 && started.elapsed() < limit {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let left = RELEASING.load(std::sync::atomic::Ordering::SeqCst);
        log_line(&if left == 0 {
            format!("obs-next: closed {closing} device source(s) properly in {} ms", started.elapsed().as_millis())
        } else {
            format!("obs-next: {left} device source(s) still closing after {} s; ending anyway", limit.as_secs())
        });
    }

    /// Device sources (by OBS Next id): their plugin can block for minutes
    /// when a device hangs (one stuck camera holds up listing all of them).
    fn device_sources() -> &'static Mutex<std::collections::HashSet<u64>> {
        static D: std::sync::OnceLock<Mutex<std::collections::HashSet<u64>>> = std::sync::OnceLock::new();
        D.get_or_init(Default::default)
    }

    /// Runs `f` on a thread of its own with its own reference to `source`.
    /// On the command thread, a camera that hangs held up every command
    /// behind it: all plugin sources and transitions stopped.
    unsafe fn off_thread(
        st: &'static State,
        source: P,
        name: &str,
        f: impl FnOnce(&'static State, P) + Send + 'static,
    ) {
        let Some(get_ref) = st.api.source_get_ref else {
            f(st, source);
            return;
        };
        let r = get_ref(source);
        if r.is_null() {
            return;
        }
        let r = r as usize;
        let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
            #[cfg(windows)]
            {
                // Listing cameras is COM.
                #[link(name = "ole32")]
                extern "system" {
                    fn CoInitializeEx(reserved: P, coinit: u32) -> i32;
                }
                CoInitializeEx(std::ptr::null_mut(), 0);
            }
            f(st, r as P);
            (st.api.source_release)(r as P);
        });
        if spawned.is_err() {
            (st.api.source_release)(r as P);
        }
    }

    unsafe fn send_properties_of(st: &State, id: u64, filter: Option<u64>, target: P) {
        let pa = &st.api.props;
        let settings = (pa.get_settings)(target);
        let props = (pa.source_properties)(target);
        let mut values: serde_json::Map<String, serde_json::Value> = if settings.is_null() {
            Default::default()
        } else {
            serde_json::from_str(&cstr((pa.data_json)(settings))).unwrap_or_default()
        };
        let list = if props.is_null() {
            Vec::new()
        } else {
            // Run "modified" callbacks so visibility matches the settings.
            if !settings.is_null() {
                (pa.apply_settings)(props, settings);
            }
            let mut list = collect_props(&st.api, props, settings, &mut values);
            (pa.destroy)(props);
            mark_vst_editor(&mut list);
            list
        };
        if !settings.is_null() {
            (st.api.data_release)(settings);
        }
        emit(&HostEvent::Properties {
            id,
            filter,
            props: list,
            settings: serde_json::Value::Object(values),
        });
    }

    /// OBS's VST filter opens its plugin's editor window through Qt, which
    /// the helper doesn't have (Qt would abort the whole process): its
    /// editor buttons are greyed out and it never opens one by itself.
    const VST_EDITOR_BUTTONS: [&str; 2] = ["open_vst_settings", "close_vst_settings"];
    const VST_AUTO_OPEN: &str = "open_when_active_vst_settings";

    /// `settings` with the VST filter's "open editor when active" off.
    fn vst_safe(type_id: Option<&str>, settings: &serde_json::Value) -> serde_json::Value {
        let mut s = settings.clone();
        if let serde_json::Value::Object(m) = &mut s {
            if type_id == Some("vst_filter") || m.contains_key(VST_AUTO_OPEN) {
                m.insert(VST_AUTO_OPEN.into(), serde_json::Value::Bool(false));
            }
        }
        s
    }

    /// Grey out what would open a VST editor (see `VST_EDITOR_BUTTONS`).
    fn mark_vst_editor(props: &mut [super::plugin_protocol::Prop]) {
        for p in props {
            if VST_EDITOR_BUTTONS.contains(&p.name.as_str()) || p.name == VST_AUTO_OPEN {
                p.enabled = false;
                p.tooltip = "VST editor windows aren't available in OBS Next yet".into();
            }
        }
    }

    /// An OBS encoder type's settings UI, laid out for `settings` (OBS's
    /// defaults under them), as `EncoderProperties`. No encoder is created.
    unsafe fn send_encoder_properties(st: &State, encoder: &str, settings: &serde_json::Value) {
        let pa = &st.api.props;
        let out = &st.api.out;
        let reply = |props: Vec<super::plugin_protocol::Prop>, values| {
            emit(&HostEvent::EncoderProperties {
                encoder: encoder.to_string(),
                props,
                settings: values,
            });
        };
        let (Some(get_props), Some(defaults), Some(apply)) =
            (out.encoder_properties, out.encoder_defaults, out.data_apply)
        else {
            reply(Vec::new(), settings.clone());
            return;
        };
        let Ok(id) = CString::new(encoder) else {
            reply(Vec::new(), settings.clone());
            return;
        };
        // Defaults, then the saved values on top.
        let data = defaults(id.as_ptr());
        if data.is_null() {
            log_line(&format!("obs-next: encoder \"{encoder}\" has no settings"));
            reply(Vec::new(), settings.clone());
            return;
        }
        let user = settings_data(&st.api, settings);
        if !user.is_null() {
            apply(data, user);
            (st.api.data_release)(user);
        }
        let mut values: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&cstr((pa.data_json)(data))).unwrap_or_default();
        let props = get_props(id.as_ptr());
        let list = if props.is_null() {
            Vec::new()
        } else {
            // "modified" callbacks: visibility follows the values.
            (pa.apply_settings)(props, data);
            let list = collect_props(&st.api, props, data, &mut values);
            (pa.destroy)(props);
            list
        };
        (st.api.data_release)(data);
        reply(list, serde_json::Value::Object(values));
    }

    /// Walk a properties list; fill `values` with each property's current
    /// value (OBS returns defaults for unset keys).
    unsafe fn collect_props(
        api: &Api,
        props: P,
        settings: P,
        values: &mut serde_json::Map<String, serde_json::Value>,
    ) -> Vec<super::plugin_protocol::Prop> {
        use super::plugin_protocol::{ListItem, Prop, PropKind};
        use serde_json::json;
        let pa = &api.props;
        let mut out = Vec::new();
        let mut p = (pa.first)(props);
        while !p.is_null() {
            let name_c = (pa.name)(p);
            let name = cstr(name_c);
            let ty = (pa.get_type)(p);
            let has = !settings.is_null() && !name_c.is_null();
            let kind = match ty {
                1 => {
                    if has {
                        values.insert(name.clone(), json!((pa.data_bool)(settings, name_c)));
                    }
                    PropKind::Bool
                }
                2 => {
                    if has {
                        values.insert(name.clone(), json!((pa.data_int)(settings, name_c)));
                    }
                    PropKind::Int {
                        min: (pa.int_min)(p) as i64,
                        max: (pa.int_max)(p) as i64,
                        step: ((pa.int_step)(p) as i64).max(1),
                        slider: (pa.int_type)(p) == 1,
                        suffix: pa.int_suffix.map(|f| cstr(f(p))).unwrap_or_default(),
                    }
                }
                3 => {
                    if has {
                        values.insert(name.clone(), json!((pa.data_double)(settings, name_c)));
                    }
                    PropKind::Float {
                        min: (pa.float_min)(p),
                        max: (pa.float_max)(p),
                        step: (pa.float_step)(p),
                        slider: (pa.float_type)(p) == 1,
                        suffix: pa.float_suffix.map(|f| cstr(f(p))).unwrap_or_default(),
                    }
                }
                4 | 5 => {
                    if has {
                        values.insert(
                            name.clone(),
                            json!(cstr((pa.data_string)(settings, name_c))),
                        );
                    }
                    if ty == 4 {
                        PropKind::Text {
                            mode: (pa.text_type)(p).clamp(0, 3) as u8,
                        }
                    } else {
                        PropKind::Path {
                            mode: (pa.path_type)(p).clamp(0, 2) as u8,
                            filter: cstr((pa.path_filter)(p)),
                            default_path: cstr((pa.path_default)(p)),
                        }
                    }
                }
                6 => {
                    let format = (pa.list_format)(p);
                    let n = (pa.list_count)(p);
                    let mut items = Vec::with_capacity(n);
                    for i in 0..n {
                        let value = match format {
                            1 => json!((pa.list_item_int)(p, i)),
                            2 => json!((pa.list_item_float)(p, i)),
                            4 => json!(pa.list_item_bool.map(|f| f(p, i)).unwrap_or(false)),
                            _ => json!(cstr((pa.list_item_string)(p, i))),
                        };
                        items.push(ListItem {
                            label: cstr((pa.list_item_name)(p, i)),
                            value,
                            disabled: (pa.list_item_disabled)(p, i),
                        });
                    }
                    if has {
                        let v = match format {
                            1 => json!((pa.data_int)(settings, name_c)),
                            2 => json!((pa.data_double)(settings, name_c)),
                            4 => json!((pa.data_bool)(settings, name_c)),
                            _ => json!(cstr((pa.data_string)(settings, name_c))),
                        };
                        values.insert(name.clone(), v);
                    }
                    PropKind::List {
                        editable: (pa.list_type)(p) == 1,
                        format: format.clamp(0, 4) as u8,
                        items,
                    }
                }
                7 | 13 => {
                    if has {
                        values.insert(name.clone(), json!((pa.data_int)(settings, name_c)));
                    }
                    PropKind::Color { alpha: ty == 13 }
                }
                8 => PropKind::Button,
                9 => {
                    if has {
                        let obj = (pa.data_obj)(settings, name_c);
                        if !obj.is_null() {
                            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&cstr((pa
                                .data_json)(
                                obj
                            ))) {
                                values.insert(name.clone(), v);
                            }
                            (api.data_release)(obj);
                        }
                    }
                    PropKind::Font
                }
                12 => {
                    let checkable = (pa.group_type)(p) == 2;
                    if checkable && has {
                        values.insert(name.clone(), json!((pa.data_bool)(settings, name_c)));
                    }
                    let content = (pa.group_content)(p);
                    let inner = if content.is_null() {
                        Vec::new()
                    } else {
                        collect_props(api, content, settings, values)
                    };
                    PropKind::Group {
                        checkable,
                        props: inner,
                    }
                }
                other => PropKind::Unsupported { kind: other },
            };
            out.push(Prop {
                label: {
                    let d = cstr((pa.description)(p));
                    if d.is_empty() {
                        name.clone()
                    } else {
                        d
                    }
                },
                name,
                tooltip: cstr((pa.long_description)(p)),
                visible: (pa.visible)(p),
                enabled: (pa.enabled)(p),
                kind,
            });
            if !(pa.next)(&mut p) {
                break;
            }
        }
        out
    }

    /// D3D11 share ring on libobs's own device.
    #[cfg(windows)]
    mod gpu {
        use std::ffi::c_void;
        use win61::core::{Interface, PCWSTR};
        use win61::Win32::Foundation::{CloseHandle, HANDLE};
        use win61::Win32::Graphics::Direct3D11::{
            ID3D11Device, ID3D11DeviceContext, ID3D11Query, ID3D11Texture2D,
            D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_QUERY_DESC,
            D3D11_QUERY_EVENT, D3D11_RESOURCE_MISC_SHARED, D3D11_RESOURCE_MISC_SHARED_NTHANDLE,
            D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
        };
        use win61::Win32::Graphics::Dxgi::Common::{
            DXGI_FORMAT_B8G8R8A8_TYPELESS, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
        };
        use win61::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIResource1};

        pub const SLOTS: usize = 3;
        const SHARED_ACCESS: u32 = 0x8000_0001;

        pub struct Ring {
            ctx: ID3D11DeviceContext,
            query: ID3D11Query,
            textures: Vec<ID3D11Texture2D>,
            pub handles: Vec<isize>,
            pub width: u32,
            pub height: u32,
        }

        impl Drop for Ring {
            fn drop(&mut self) {
                // OBS Next has its own duplicates of these handles.
                for &h in &self.handles {
                    unsafe {
                        let _ = CloseHandle(HANDLE(h as _));
                    }
                }
            }
        }

        impl Ring {
            pub unsafe fn new(
                device: *mut c_void,
                width: u32,
                height: u32,
            ) -> Result<Self, String> {
                let err = |e: win61::core::Error| e.to_string();
                let device = ID3D11Device::from_raw_borrowed(&device)
                    .ok_or("libobs isn't running on Direct3D 11")?;
                let ctx = device.GetImmediateContext().map_err(err)?;
                let qdesc = D3D11_QUERY_DESC {
                    Query: D3D11_QUERY_EVENT,
                    MiscFlags: 0,
                };
                let mut query = None;
                device.CreateQuery(&qdesc, Some(&mut query)).map_err(err)?;
                let query = query.ok_or("CreateQuery returned nothing")?;
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: width,
                    Height: height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_TYPELESS,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0
                        | D3D11_RESOURCE_MISC_SHARED.0) as u32,
                };
                let mut textures = Vec::with_capacity(SLOTS);
                let mut handles = Vec::with_capacity(SLOTS);
                for _ in 0..SLOTS {
                    let mut tex = None;
                    device
                        .CreateTexture2D(&desc, None, Some(&mut tex))
                        .map_err(err)?;
                    let tex = tex.ok_or("CreateTexture2D returned nothing")?;
                    let res: IDXGIResource1 = tex.cast().map_err(err)?;
                    let handle = res
                        .CreateSharedHandle(None, SHARED_ACCESS, PCWSTR::null())
                        .map_err(err)?;
                    handles.push(handle.0 as isize);
                    textures.push(tex);
                }
                Ok(Self {
                    ctx,
                    query,
                    textures,
                    handles,
                    width,
                    height,
                })
            }

            /// Queue a GPU copy of libobs texture `src` into `slot`.
            pub unsafe fn copy(&mut self, src: *mut c_void, slot: usize) -> bool {
                let Some(src) = ID3D11Texture2D::from_raw_borrowed(&src) else {
                    return false;
                };
                let region = D3D11_BOX {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: self.width,
                    bottom: self.height,
                    back: 1,
                };
                self.ctx.CopySubresourceRegion(
                    &self.textures[slot],
                    0,
                    0,
                    0,
                    0,
                    src,
                    0,
                    Some(&region),
                );
                self.ctx.End(&self.query);
                true
            }

            /// Send queued GPU work now (the copies of every ring: they
            /// share libobs's immediate context).
            pub unsafe fn flush(&self) {
                self.ctx.Flush();
            }

            /// Has the last queued copy finished? (Never waits.)
            pub unsafe fn done(&self) -> bool {
                let mut done: i32 = 0;
                self.ctx
                    .GetData(
                        &self.query,
                        Some(&mut done as *mut i32 as *mut c_void),
                        4,
                        0,
                    )
                    .is_ok()
                    && done != 0
            }
        }

        /// A canvas-sized RGBA texture shared by NT handle: OBS Next copies a
        /// scene into it, libobs draws it (OBS transitions' scene feeds).
        pub struct FeedTexture {
            _texture: ID3D11Texture2D,
            pub handle: isize,
        }

        impl Drop for FeedTexture {
            fn drop(&mut self) {
                // OBS Next has its own duplicate of the handle.
                unsafe {
                    let _ = CloseHandle(HANDLE(self.handle as _));
                }
            }
        }

        impl FeedTexture {
            pub unsafe fn new(
                device: *mut c_void,
                width: u32,
                height: u32,
            ) -> Result<Self, String> {
                let err = |e: win61::core::Error| e.to_string();
                let device = ID3D11Device::from_raw_borrowed(&device)
                    .ok_or("libobs isn't running on Direct3D 11")?;
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: width,
                    Height: height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0
                        | D3D11_RESOURCE_MISC_SHARED.0) as u32,
                };
                let mut tex = None;
                device
                    .CreateTexture2D(&desc, None, Some(&mut tex))
                    .map_err(err)?;
                let tex = tex.ok_or("CreateTexture2D returned nothing")?;
                let res: IDXGIResource1 = tex.cast().map_err(err)?;
                let handle = res
                    .CreateSharedHandle(None, SHARED_ACCESS, PCWSTR::null())
                    .map_err(err)?;
                Ok(Self {
                    _texture: tex,
                    handle: handle.0 as isize,
                })
            }
        }

        /// libobs's adapter index (DXGI enumeration order) for a LUID.
        pub fn adapter_index(low: u32, high: i32) -> Option<u32> {
            unsafe {
                let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
                let mut i = 0;
                while let Ok(adapter) = factory.EnumAdapters1(i) {
                    if let Ok(desc) = adapter.GetDesc1() {
                        if desc.AdapterLuid.LowPart == low && desc.AdapterLuid.HighPart == high {
                            return Some(i);
                        }
                    }
                    i += 1;
                }
                None
            }
        }
    }

    #[cfg(not(windows))]
    mod gpu {
        use std::ffi::c_void;
        pub const SLOTS: usize = 3;
        pub struct Ring {
            pub handles: Vec<isize>,
            pub width: u32,
            pub height: u32,
        }
        impl Ring {
            pub unsafe fn new(_: *mut c_void, _: u32, _: u32) -> Result<Self, String> {
                Err("live plugin sources need Windows (Direct3D 11) for now".into())
            }
            pub unsafe fn copy(&mut self, _: *mut c_void, _: usize) -> bool {
                false
            }
            pub unsafe fn done(&self) -> bool {
                false
            }
            pub unsafe fn flush(&self) {}
        }
        pub fn adapter_index(_: u32, _: i32) -> Option<u32> {
            None
        }
        pub struct FeedTexture {
            pub handle: isize,
        }
        impl FeedTexture {
            pub unsafe fn new(_: *mut c_void, _: u32, _: u32) -> Result<Self, String> {
                Err("OBS transitions need Windows (Direct3D 11) for now".into())
            }
        }
    }
}

#[cfg(test)]
mod streamlabs_tests {
    use super::*;

    #[test]
    fn tells_streamlabs_libobs_apart() {
        assert!(is_streamlabs_version("32.1.1sl33"));
        assert!(!is_streamlabs_version("33.0.3"));
        assert!(!is_streamlabs_version("31.0.0-beta1"));
        assert!(!is_streamlabs_version("sl"));
    }
}
