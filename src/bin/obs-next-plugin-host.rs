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

use plugin_protocol::{HostReport, ModuleInfo, TypeInfo};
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

#[repr(C)]
struct ModuleFailureInfo {
    failed_modules: *mut *mut c_char,
    count: usize,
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
    let tag = match level {
        l if l <= 100 => "error",
        l if l <= 200 => "warning",
        l if l <= 300 => "info",
        _ if VERBOSE.load(std::sync::atomic::Ordering::Relaxed) => "debug",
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
            deprecated: flags & OBS_SOURCE_DEPRECATED != 0,
        });
    }
    out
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

        // Note: no obs_shutdown(). Some plugins misbehave on unload; the
        // process exits right after reporting, which frees everything anyway.
        std::mem::forget(obs);
    }
    report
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
        // Our own module config folder, so OBS Studio's settings are never touched.
        let config = std::env::temp_dir().join("obs-next-plugin-host");
        let _ = std::fs::create_dir_all(&config);
        if let Some(set) = obs.set_log_handler {
            set(quiet_log, std::ptr::null_mut());
        }
        let locale = CString::new("en-US").unwrap();
        let config_c = CString::new(config.to_string_lossy().as_bytes()).unwrap_or_default();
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
    if let Some(root) = obs_dir.parent().and_then(|p| p.parent()) {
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
            "--fps" => live.fps = args.next().and_then(|v| v.parse().ok()).unwrap_or(live.fps),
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
                live::serve(&dir, live)
            }
            None => {
                live::emit(&plugin_protocol::HostEvent::Fatal {
                    message: "missing --obs-dir".into(),
                });
                1
            }
        };
        std::process::exit(code);
    }
    let report = match obs_dir {
        Some(dir) => {
            let _ = std::env::set_current_dir(&dir);
            add_dll_dir(&dir);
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
    std::process::exit(0);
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
        pub adapter_luid: Option<(u32, i32)>,
        /// OBS Next's local socket for source audio.
        pub audio_port: Option<u16>,
    }

    impl Default for Config {
        fn default() -> Self {
            Self {
                width: 1920,
                height: 1080,
                fps: 30,
                adapter_luid: None,
                audio_port: None,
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

    type P = *mut c_void;
    type DrawCb = unsafe extern "C" fn(P, u32, u32);

    /// libobs + graphics functions used in live mode.
    struct Api {
        data_from_json: unsafe extern "C" fn(*const c_char) -> P,
        data_release: unsafe extern "C" fn(P),
        type_display_name: unsafe extern "C" fn(*const c_char) -> *const c_char,
        source_create: unsafe extern "C" fn(*const c_char, *const c_char, P, P) -> P,
        source_release: unsafe extern "C" fn(P),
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
        props: PropsApi,
        add_audio_cb: unsafe extern "C" fn(P, AudioCb, P),
        remove_audio_cb: unsafe extern "C" fn(P, AudioCb, P),
        // OBS transitions (optional: older libobs may lack some).
        source_get_type: Option<unsafe extern "C" fn(P) -> i32>,
        transition_set: Option<unsafe extern "C" fn(P, P)>,
        transition_start: Option<unsafe extern "C" fn(P, i32, u32, P) -> bool>,
        transition_set_size: Option<unsafe extern "C" fn(P, u32, u32)>,
        signal_handler: Option<unsafe extern "C" fn(P) -> P>,
        signal_connect: Option<unsafe extern "C" fn(P, Cs, SignalCb, P)>,
        register_source: Option<unsafe extern "C" fn(*const SourceInfo, usize)>,
        data_get_int: Option<unsafe extern "C" fn(P, Cs) -> i64>,
        source_draw: Option<unsafe extern "C" fn(P, i32, i32, u32, u32, bool)>,
        texture_open_nt: Option<unsafe extern "C" fn(u32) -> P>,
        transition_time: Option<unsafe extern "C" fn(P) -> f32>,
        transition_force_stop: Option<unsafe extern "C" fn(P)>,
    }

    type SignalCb = unsafe extern "C" fn(P, P);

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

    // ---- Scene feeds: what OBS transitions see as their two scenes -------
    //
    // A tiny source type that draws a texture OBS Next fills with the
    // outgoing (slot 0) or incoming (slot 1) scene.

    static FEED_TEX: [std::sync::atomic::AtomicPtr<c_void>; 2] = [
        std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
        std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
    ];
    static FEED_SIZE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static FEED_DRAW: OnceLock<unsafe extern "C" fn(P, i32, i32, u32, u32, bool)> = OnceLock::new();
    static FEED_GET_INT: OnceLock<unsafe extern "C" fn(P, Cs) -> i64> = OnceLock::new();

    unsafe extern "C" fn feed_name(_: P) -> Cs {
        b"OBS Next scene\0".as_ptr() as Cs
    }
    unsafe extern "C" fn feed_create(settings: P, _source: P) -> P {
        let slot = FEED_GET_INT
            .get()
            .map(|get| get(settings, b"slot\0".as_ptr() as Cs))
            .unwrap_or(0)
            .clamp(0, 1) as usize;
        Box::into_raw(Box::new(slot)) as P
    }
    unsafe extern "C" fn feed_destroy(data: P) {
        if !data.is_null() {
            drop(Box::from_raw(data as *mut usize));
        }
    }
    unsafe extern "C" fn feed_width(_: P) -> u32 {
        (FEED_SIZE.load(std::sync::atomic::Ordering::Relaxed) >> 32) as u32
    }
    unsafe extern "C" fn feed_height(_: P) -> u32 {
        FEED_SIZE.load(std::sync::atomic::Ordering::Relaxed) as u32
    }
    /// Called inside libobs's default effect: draw the slot's texture.
    unsafe extern "C" fn feed_render(data: P, _effect: P) {
        if data.is_null() {
            return;
        }
        let slot = *(data as *const usize);
        let tex = FEED_TEX[slot].load(std::sync::atomic::Ordering::Acquire);
        if let (false, Some(draw)) = (tex.is_null(), FEED_DRAW.get()) {
            draw(tex, 0, 0, 0, 0, false);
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

    /// libobs signal: an OBS transition finished.
    unsafe extern "C" fn on_transition_stop(data: P, _calldata: P) {
        emit(&HostEvent::TransitionEnded {
            id: data as usize as u64,
        });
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
    fn start_audio(port: u16) {
        let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) else {
            return;
        };
        let _ = stream.set_nodelay(true);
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

    /// libobs audio thread: one packet per source per audio tick.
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
        let mut pkt = Vec::with_capacity(12 + n * 8);
        pkt.extend_from_slice(&(param as usize as u64).to_le_bytes());
        pkt.extend_from_slice(&(n as u32).to_le_bytes());
        for i in 0..n {
            pkt.extend_from_slice(&(*l.add(i)).to_le_bytes());
            pkt.extend_from_slice(&(*r.add(i)).to_le_bytes());
        }
        let _ = tx.try_send(pkt);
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
                props: PropsApi::load(&lib)?,
                add_audio_cb: sym(&lib, "obs_source_add_audio_capture_callback")?,
                remove_audio_cb: sym(&lib, "obs_source_remove_audio_capture_callback")?,
                source_get_type: sym(&lib, "obs_source_get_type").ok(),
                transition_set: sym(&lib, "obs_transition_set").ok(),
                transition_start: sym(&lib, "obs_transition_start").ok(),
                transition_set_size: sym(&lib, "obs_transition_set_size").ok(),
                signal_handler: sym(&lib, "obs_source_get_signal_handler").ok(),
                signal_connect: sym(&lib, "signal_handler_connect").ok(),
                register_source: sym(&lib, "obs_register_source_s").ok(),
                data_get_int: sym(&lib, "obs_data_get_int").ok(),
                source_draw: sym(&lib, "obs_source_draw").ok(),
                texture_open_nt: sym(&lib, "gs_texture_open_nt_shared").ok(),
                transition_time: sym(&lib, "obs_transition_get_time").ok(),
                transition_force_stop: sym(&lib, "obs_transition_force_stop").ok(),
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
        /// An OBS transition currently running (started by OBS Next).
        transitioning: bool,
    }
    unsafe impl Send for Live {}

    struct State {
        api: Api,
        sources: Mutex<HashMap<u64, Live>>,
        /// Canvas size libobs runs at (transitions render at it).
        canvas: (u32, u32),
        feeds: Mutex<Option<Feeds>>,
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
            (api.blend_function)(GS_BLEND_ONE, GS_BLEND_ZERO);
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
                        emit(&HostEvent::TransitionEnded { id });
                    }
                }
            }
        }
    }

    /// Start libobs audio + video (Direct3D 11 on OBS Next's GPU), as OBS
    /// Studio does before loading plugins: many built-in modules (encoders,
    /// captures, filters) refuse to load without a graphics subsystem.
    pub(super) unsafe fn reset_av(dir: &Path, cfg: &Config) -> Result<(), String> {
        let lib = libloading::Library::new(dir.join("obs.dll")).map_err(|e| e.to_string())?;
        let reset_video: unsafe extern "C" fn(*mut VideoInfo) -> i32 =
            sym(&lib, "obs_reset_video")?;
        let reset_audio: unsafe extern "C" fn(*const AudioInfo) -> bool =
            sym(&lib, "obs_reset_audio")?;
        std::mem::forget(lib);

        let audio = AudioInfo {
            samples_per_sec: 48_000,
            speakers: SPEAKERS_STEREO,
        };
        if !reset_audio(&audio) {
            return Err("libobs couldn't start audio".into());
        }
        // Full path: libobs loads it with LoadLibraryEx search flags that
        // look next to *our* exe, not OBS's folder or PATH (error -5,
        // "module not found", otherwise). Leaked: libobs keeps the pointer.
        let module = CString::new(dir.join("libobs-d3d11.dll").to_string_lossy().as_bytes())
            .map_err(|e| e.to_string())?;
        let module: &'static CString = Box::leak(Box::new(module));
        let mut video = VideoInfo {
            graphics_module: module.as_ptr(),
            fps_num: cfg.fps.max(1),
            fps_den: 1,
            base_width: cfg.width,
            base_height: cfg.height,
            output_width: cfg.width,
            output_height: cfg.height,
            output_format: VIDEO_FORMAT_NV12,
            adapter: adapter_index(cfg.adapter_luid),
            gpu_conversion: true,
            colorspace: VIDEO_CS_709,
            range: VIDEO_RANGE_PARTIAL,
            scale_type: OBS_SCALE_BICUBIC,
        };
        match reset_video(&mut video) {
            0 => Ok(()),
            code => Err(format!("libobs couldn't start video (error {code})")),
        }
    }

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
            }));
            register_feed_type(&state.api);
            (state.api.add_draw)(draw, state as *const State as P);
            if let Some(port) = cfg.audio_port {
                start_audio(port);
            }
            emit(&HostEvent::Ready {
                obs_version: version,
            });

            // Commands until OBS Next closes our stdin (or exits).
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                match serde_json::from_str::<HostCmd>(&line) {
                    Ok(cmd) => handle(state, cmd),
                    Err(e) => eprintln!("bad command: {e}"),
                }
            }
        }
        0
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
                // OBS transitions: canvas-sized, fed OBS Next's two scenes,
                // and they tell OBS Next when they're done.
                if api.source_get_type.map(|f| f(source)) == Some(OBS_SOURCE_TYPE_TRANSITION) {
                    if let Some(f) = api.transition_set_size {
                        f(source, st.canvas.0, st.canvas.1);
                    }
                    if let (Some(feeds), Some(set)) = (ensure_feeds(st), api.transition_set) {
                        set(source, feeds[0]);
                    }
                    if let (Some(handler), Some(connect)) = (api.signal_handler, api.signal_connect)
                    {
                        let h = handler(source);
                        if !h.is_null() {
                            connect(
                                h,
                                b"transition_stop\0".as_ptr() as Cs,
                                on_transition_stop,
                                id as usize as P,
                            );
                        }
                    }
                }
                if showing {
                    set_showing(api, source, true);
                }
                (api.add_audio_cb)(source, on_audio, id as usize as P);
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
                            transitioning: false,
                        },
                    );
                }
            }
            HostCmd::TransitionStart { id, duration_ms } => {
                let source = st.sources.lock().ok().and_then(|mut m| {
                    m.get_mut(&id).map(|s| {
                        s.transitioning = true;
                        s.source
                    })
                });
                let feeds = st
                    .feeds
                    .lock()
                    .ok()
                    .and_then(|f| f.as_ref().map(|f| f.sources));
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
                    emit(&HostEvent::TransitionEnded { id });
                }
            }
            HostCmd::Show { id, showing } => {
                if let Ok(mut map) = st.sources.lock() {
                    if let Some(s) = map.get_mut(&id) {
                        if s.showing != showing {
                            s.showing = showing;
                            set_showing(api, s.source, showing);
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
                    (api.remove_audio_cb)(s.source, on_audio, id as usize as P);
                    (api.source_release)(s.source);
                }
            }
            HostCmd::GetProperties { id, filter } => send_properties(st, id, filter),
            HostCmd::UpdateFilter {
                id,
                filter,
                settings,
            } => {
                if let Some(target) = target(st, id, Some(filter)) {
                    let data = settings_data(api, &settings);
                    if !data.is_null() {
                        (api.source_update)(target, data);
                        (api.data_release)(data);
                    }
                }
            }
            HostCmd::PressButton { id, filter, name } => {
                if let (Some(target), Ok(cname)) = (target(st, id, filter), CString::new(name)) {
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
                let data = settings_data(api, &settings);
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

    unsafe fn send_properties(st: &State, id: u64, filter: Option<u64>) {
        let Some(target) = target(st, id, filter) else {
            return;
        };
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
            let list = collect_props(&st.api, props, settings, &mut values);
            (pa.destroy)(props);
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
