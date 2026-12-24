//! Saving and loading user settings (outputs, audio mixer, profile) between sessions.
//!
//! Stored outside the project folder so stream keys never end up in git:
//! - Windows: `%APPDATA%\OBS-Next\settings.json`
//! - Linux/macOS: `$XDG_CONFIG_HOME/obs-next/settings.json` or `~/.config/obs-next/settings.json`

use super::*;

const SETTINGS_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct SavedSettings {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    profile_name: Option<String>,
    /// `None` = never saved (keep defaults); `Some(vec![])` = user removed all outputs.
    #[serde(default)]
    outputs: Option<Vec<Output>>,
    #[serde(default)]
    mixer: Option<Vec<SavedChannel>>,
    /// OBS Studio install chosen for plugins (None = auto-detect).
    #[serde(default)]
    obs_dir: Option<String>,
    /// Where audio monitoring plays (an output's name; None: the default).
    #[serde(default)]
    monitoring_device: Option<String>,
    /// Stream reconnect settings (None: defaults).
    #[serde(default)]
    reconnect: Option<super::ReconnectSettings>,
    /// Stream delay (None: off).
    #[serde(default)]
    stream_delay: Option<super::StreamDelaySettings>,
    /// Streams' and recordings' audio sample rate (None: 48 kHz).
    #[serde(default)]
    sample_rate: Option<u32>,
    /// Check GitHub for updates once a day (None: on, the default).
    #[serde(default)]
    auto_update: Option<bool>,
    /// WebSocket remote control (None = defaults).
    #[serde(default)]
    remote: Option<super::remote::RemoteSettings>,
    #[serde(default)]
    transition: Option<super::TransitionSettings>,
    /// The OBS transition (stinger, swipe…) used when the kind is `Obs`.
    #[serde(default)]
    obs_transition: Option<super::ObsTransitionDef>,
    /// Other OBS transitions set up before, with their settings.
    #[serde(default)]
    obs_transition_stash: Vec<super::ObsTransitionDef>,
    /// Active profile (profiles/<name>.json) and scene collection
    /// (collections/<name>.json).
    #[serde(default)]
    current_profile: Option<String>,
    #[serde(default)]
    current_collection: Option<String>,
    #[serde(default)]
    hotkeys: Option<Vec<super::hotkeys::Binding>>,
    /// Automation rules.
    #[serde(default)]
    automation: Vec<super::automation::Rule>,
    /// Chat channels and look.
    #[serde(default)]
    chat: super::chat::ChatSettings,
    /// Vertical canvas (9:16).
    #[serde(default)]
    vertical: super::vertical::VerticalSettings,
    /// Keep every scene's sources loaded while off screen.
    #[serde(default)]
    keep_all_loaded: bool,
}

/// A profile: stream/recording outputs (services, keys, encoders) and
/// video settings (resolution, frame rate), like OBS Studio's profiles.
#[derive(Serialize, Deserialize)]
pub(super) struct SavedProfile {
    pub outputs: Vec<Output>,
    #[serde(default)]
    pub video: Option<crate::core::video::VideoSettings>,
}

#[derive(Serialize, Deserialize)]
struct SavedChannel {
    name: String,
    #[serde(default)]
    device: AudioDevice,
    volume: f32,
    #[serde(default)]
    muted: bool,
    #[serde(default)]
    monitor: bool,
    /// OBS audio filters on the channel.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    filters: Vec<SavedFilter>,
    /// Sync offset (ms).
    #[serde(default, skip_serializing_if = "is_zero")]
    sync_ms: u32,
    /// Audio tracks it's on (bit 0 = track 1); every track if missing.
    #[serde(default = "all_tracks", skip_serializing_if = "is_all_tracks")]
    tracks: u8,
    /// Monitored only (left out of the mix).
    #[serde(default, skip_serializing_if = "is_false")]
    monitor_only: bool,
    /// Balance 0 (left) ..= 1 (right); centered if missing.
    #[serde(default = "center", skip_serializing_if = "is_center")]
    balance: f32,
    #[serde(default, skip_serializing_if = "is_false")]
    mono: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn center() -> f32 {
    0.5
}

fn is_center(v: &f32) -> bool {
    (*v - 0.5).abs() < 1e-4
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

fn all_tracks() -> u8 {
    crate::core::audio_bus::ALL_TRACKS
}

fn is_all_tracks(v: &u8) -> bool {
    *v == crate::core::audio_bus::ALL_TRACKS
}

pub(super) fn settings_path() -> PathBuf {
    crate::app_config_dir().join("settings.json")
}

impl ObsNextApp {
    /// Apply saved settings on startup. A missing file just means first run.
    pub(super) fn load_saved_settings(&mut self) {
        let path = settings_path();
        let Ok(text) = fs::read_to_string(&path) else {
            return;
        };
        match serde_json::from_str::<SavedSettings>(&text) {
            Ok(saved) => {
                if let Some(name) = saved
                    .current_profile
                    .clone()
                    .or(saved.profile_name.clone())
                    .filter(|n| !n.trim().is_empty())
                {
                    self.profile_name = name;
                }
                if let Some(c) = saved
                    .current_collection
                    .clone()
                    .filter(|n| !n.trim().is_empty())
                {
                    self.collection_name = c;
                }
                if let Some(outputs) = saved.outputs {
                    self.outputs = outputs;
                    self.outputs_draft = self.outputs.clone();
                }
                self.obs_dir_override = saved.obs_dir.map(PathBuf::from);
                self.monitoring_device = saved.monitoring_device.clone();
                self.reconnect = saved.reconnect.unwrap_or_default();
                self.stream_delay = saved.stream_delay.unwrap_or_default();
                crate::core::stream_delay::set_seconds(self.stream_delay.effective());
                self.sample_rate = saved
                    .sample_rate
                    .filter(|r| crate::core::audio_bus::OUTPUT_RATES.contains(r))
                    .unwrap_or(crate::core::audio_bus::SAMPLE_RATE);
                crate::core::audio_bus::set_output_rate(self.sample_rate);
                self.support.auto_update = saved.auto_update.unwrap_or(true);
                if let Some(h) = saved.hotkeys.clone() {
                    self.hotkeys.bindings = h;
                }
                self.automation.rules = saved.automation.clone();
                self.chat.settings = saved.chat.clone();
                self.vertical.settings = saved.vertical;
                self.keep_all_loaded = saved.keep_all_loaded;
                if let Some(t) = saved.transition {
                    self.transition = t;
                }
                self.obs_transition = saved.obs_transition.clone();
                self.obs_transition_stash = saved.obs_transition_stash.clone();
                if self.transition.kind == super::TransitionKind::Obs
                    && self.obs_transition.is_none()
                {
                    self.transition.kind = super::TransitionKind::Fade;
                }
                if let Some(remote) = saved.remote {
                    self.remote.settings = remote;
                }
                if let Some(channels) = saved.mixer {
                    // Replacing the list drops the default channels' meters (stops them).
                    self.mixer.sources = channels
                        .into_iter()
                        .map(|c| {
                            let mut src = AudioSource::new(c.name, c.device, 0.0);
                            src.volume = c.volume.clamp(0.0, 1.0);
                            src.muted = c.muted;
                            src.monitor = c.monitor;
                            src.filters = c.filters.iter().map(loaded_filter).collect();
                            src.sync_ms = c.sync_ms.min(crate::core::audio::MAX_SYNC_MS);
                            src.tracks = c.tracks & crate::core::audio_bus::ALL_TRACKS;
                            src.monitor_only = c.monitor_only;
                            src.balance = c.balance.clamp(0.0, 1.0);
                            src.mono = c.mono;
                            src
                        })
                        .collect();
                }
            }
            Err(e) => {
                // Keep the broken file for inspection instead of overwriting it silently.
                let backup = path.with_extension("json.bak");
                let _ = fs::copy(&path, &backup);
                self.notify(format!(
                    "Couldn't read saved settings ({e}); using defaults"
                ));
            }
        }
    }

    /// Write current outputs + profile. Writes to a temp file then renames, so
    /// a crash mid-write can't leave a half-written settings file.
    pub(super) fn persist_settings(&mut self) -> Result<(), String> {
        // Outputs live in the profile file, the rest here.
        self.write_profile()?;
        let saved = SavedSettings {
            version: SETTINGS_VERSION,
            profile_name: Some(self.profile_name.clone()),
            current_profile: Some(self.profile_name.clone()),
            current_collection: Some(self.collection_name.clone()),
            outputs: None,
            remote: Some(self.remote.settings.clone()),
            transition: Some(self.transition),
            obs_transition: self.obs_transition.clone(),
            obs_transition_stash: self.obs_transition_stash.clone(),
            hotkeys: Some(self.hotkeys.bindings.clone()),
            automation: self.automation.rules.clone(),
            chat: self.chat.settings.clone(),
            vertical: self.vertical.settings,
            keep_all_loaded: self.keep_all_loaded,
            obs_dir: self
                .obs_dir_override
                .as_ref()
                .map(|p| p.display().to_string()),
            monitoring_device: self.monitoring_device.clone(),
            reconnect: Some(self.reconnect),
            stream_delay: Some(self.stream_delay),
            sample_rate: Some(self.sample_rate),
            auto_update: Some(self.support.auto_update),
            // The mixer belongs to the scene collection now.
            mixer: None,
        };
        let json = serde_json::to_string_pretty(&saved).map_err(|e| e.to_string())?;
        let path = settings_path();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Persist and report problems as a notification.
    pub(super) fn save_settings_quietly(&mut self) {
        if let Err(e) = self.persist_settings() {
            self.notify(format!("Couldn't save settings: {e}"));
        }
    }
}

// ---- Scenes ---------------------------------------------------------------
//
// Saved automatically (a couple of seconds after any change) to
// `scenes.json` next to settings.json, and restored on launch.

#[derive(Serialize, Deserialize)]
struct SavedScenes {
    version: u32,
    scenes: Vec<SavedScene>,
    /// Mixer channels of this collection.
    #[serde(default)]
    mixer: Option<Vec<SavedChannel>>,
    /// Groups (referenced by group items in scenes).
    #[serde(default)]
    groups: Vec<SavedScene>,
    #[serde(default)]
    program: Option<String>,
    #[serde(default)]
    preview: Option<String>,
    /// Canvas size the layout was saved on (older files: 1920×1080). Scenes
    /// are rescaled when loaded onto a different canvas.
    #[serde(default)]
    canvas: Option<[u32; 2]>,
    /// The scene on the vertical canvas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vertical: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct SavedScene {
    name: String,
    items: Vec<SavedItem>,
    /// Groups only: their canvas size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    size: Option<[f32; 2]>,
    /// OBS filters on the whole scene / group.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    filters: Vec<SavedFilter>,
    /// Recorded on its own too (ISO).
    #[serde(default, skip_serializing_if = "is_false")]
    iso: bool,
    /// Kept loaded while off screen.
    #[serde(default, skip_serializing_if = "is_false")]
    keep: bool,
}

fn scene_to_saved(s: &Scene) -> SavedScene {
    SavedScene {
        name: s.name.clone(),
        size: s.size,
        filters: s.filters.iter().map(saved_filter).collect(),
        iso: s.iso,
        keep: s.keep_loaded,
        items: s
            .items
            .iter()
            .map(|it| SavedItem {
                name: it.source.name.clone(),
                kind: it.source.kind.clone(),
                visible: it.visible,
                locked: it.locked,
                transform: it.transform,
                blend: it.blend,
                scale: it.scale_filter,
                keep: it.keep_loaded,
                obs: it.source.obs_origin.as_ref().map(|o| SavedObs {
                    type_id: o.type_id.clone(),
                    settings: o.settings.clone(),
                    filters: o.filters.iter().map(saved_filter).collect(),
                }),
            })
            .collect(),
    }
}

fn saved_to_scene(scene: &SavedScene) -> Scene {
    let mut s = Scene::new(&scene.name);
    s.size = scene.size;
    s.iso = scene.iso;
    s.keep_loaded = scene.keep;
    s.filters = scene.filters.iter().map(loaded_filter).collect();
    for it in &scene.items {
        s.add_item(saved_to_source(it));
        if let Some(last) = s.items.last_mut() {
            last.visible = it.visible;
            last.locked = it.locked;
            last.transform = it.transform;
            last.blend = it.blend;
            last.scale_filter = it.scale;
            last.keep_loaded = it.keep;
        }
    }
    s
}

/// A fresh source from its saved form (display captures start right away;
/// plugin sources start via `sync_plugin_sources`).
fn saved_to_source(it: &SavedItem) -> CaptureSource {
    let mut source = CaptureSource::from_kind(&it.name, it.kind.clone());
    // (Old placeholder kinds already got OBS settings from `from_kind`.)
    if let Some(o) = &it.obs {
        source.obs_origin = Some(crate::core::capture::ObsOrigin {
            type_id: o.type_id.clone(),
            settings: o.settings.clone(),
            filters: o.filters.iter().map(loaded_filter).collect(),
        });
    }
    if it.kind.is_local() {
        let _ = source.start();
    }
    source
}

#[derive(Serialize, Deserialize)]
struct SavedItem {
    name: String,
    kind: crate::core::capture::CaptureKind,
    visible: bool,
    #[serde(default)]
    locked: bool,
    #[serde(default)]
    transform: Option<crate::core::transform::Transform>,
    #[serde(default, skip_serializing_if = "is_normal")]
    blend: crate::core::gpu::BlendMode,
    /// Scale filtering (absent: bilinear).
    #[serde(default, skip_serializing_if = "is_bilinear")]
    scale: crate::core::video::ScaleFilter,
    #[serde(default)]
    obs: Option<SavedObs>,
    /// Kept loaded while off screen.
    #[serde(default, skip_serializing_if = "is_false")]
    keep: bool,
}

fn is_bilinear(f: &crate::core::video::ScaleFilter) -> bool {
    *f == crate::core::video::ScaleFilter::Bilinear
}

fn is_normal(b: &crate::core::gpu::BlendMode) -> bool {
    *b == crate::core::gpu::BlendMode::Normal
}

#[derive(Serialize, Deserialize)]
struct SavedObs {
    type_id: String,
    settings: serde_json::Value,
    #[serde(default)]
    filters: Vec<SavedFilter>,
}

#[derive(Serialize, Deserialize)]
struct SavedFilter {
    type_id: String,
    name: String,
    settings: serde_json::Value,
    enabled: bool,
}

fn saved_filter(f: &crate::core::capture::ObsFilter) -> SavedFilter {
    SavedFilter {
        type_id: f.type_id.clone(),
        name: f.name.clone(),
        settings: f.settings.clone(),
        enabled: f.enabled,
    }
}

fn loaded_filter(f: &SavedFilter) -> crate::core::capture::ObsFilter {
    crate::core::capture::ObsFilter::new(
        f.type_id.clone(),
        f.name.clone(),
        f.settings.clone(),
        f.enabled,
    )
}

/// Before collections existed (migrated on first launch).
fn legacy_scenes_path() -> PathBuf {
    crate::app_config_dir().join("scenes.json")
}

/// How often to check whether scenes changed after input (mouse,
/// keyboard, files dropped).
const SCENE_SAVE_INTERVAL: Duration = Duration::from_secs(2);
/// Without input, changes can still come from remote control, automation
/// or hotkeys in another app: checked this often (closing always saves).
const SCENE_IDLE_INTERVAL: Duration = Duration::from_secs(20);

/// Collection saves, numbered: a slower, older one never overwrites a
/// newer one (a background save still running when closing saves).
static SCENE_SAVE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static SCENE_WRITTEN: std::sync::Mutex<u64> = std::sync::Mutex::new(0);

/// Turn `saved` into text and write it to `path` unless it's `previous`
/// (unchanged) or a newer save got there first. The text written, if any.
fn write_scenes(
    path: &std::path::Path,
    saved: &SavedScenes,
    previous: &str,
    seq: u64,
) -> Result<Option<String>, String> {
    let json = serde_json::to_string_pretty(saved).map_err(|e| e.to_string())?;
    if json == previous {
        return Ok(None);
    }
    let mut written = SCENE_WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    if seq <= *written {
        return Ok(None);
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, &json).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    *written = seq;
    Ok(Some(json))
}

impl ObsNextApp {
    /// What the collection file holds, before it's turned into text (cheap:
    /// the text is made off the UI thread when autosaving).
    fn scenes_snapshot(&self) -> SavedScenes {
        let name = |i: Option<usize>| {
            i.and_then(|i| self.compositor.scenes.get(i))
                .map(|s| s.name.clone())
        };
        let saved = SavedScenes {
            version: 1,
            program: name(self.compositor.program_scene),
            preview: name(self.preview_scene),
            mixer: Some(
                self.mixer
                    .sources
                    .iter()
                    .map(|s| SavedChannel {
                        name: s.name.clone(),
                        device: s.device.clone(),
                        volume: s.volume,
                        muted: s.muted,
                        monitor: s.monitor,
                        filters: s.filters.iter().map(saved_filter).collect(),
                        sync_ms: s.sync_ms,
                        tracks: s.tracks,
                        monitor_only: s.monitor_only,
                        balance: s.balance,
                        mono: s.mono,
                    })
                    .collect(),
            ),
            scenes: self.compositor.scenes.iter().map(scene_to_saved).collect(),
            groups: self.compositor.groups.iter().map(scene_to_saved).collect(),
            canvas: {
                let (w, h) = crate::core::video::canvas();
                Some([w, h])
            },
            vertical: self.vertical.program.clone(),
        };
        saved
    }

    /// Write the collection if anything changed since the last save.
    /// Checked every couple of seconds after input (on a background thread:
    /// a big collection takes several frames to turn into text); `force`
    /// (closing, switching collections) saves right here and now.
    pub(super) fn autosave_scenes(&mut self, force: bool) {
        // Finished background saves.
        while let Ok((path, json)) = self.scenes_saves.1.try_recv() {
            self.scenes_save_running = false;
            match json {
                Ok(Some(json)) if path == super::library::collection_path(&self.collection_name) => {
                    self.scenes_saved = json
                }
                Ok(_) => {}
                Err(e) => self.notify(format!("Couldn't save scenes: {e}")),
            }
        }
        if !force && self.scenes_checked.elapsed() < SCENE_SAVE_INTERVAL {
            return;
        }
        // Serializing a big collection isn't free: without input, only
        // now and then (most of a stream: nobody touches anything).
        if !force
            && !self.scenes_activity
            && self.scenes_idle_checked.elapsed() < SCENE_IDLE_INTERVAL
        {
            return;
        }
        // One at a time (the next check comes in two seconds anyway).
        if !force && self.scenes_save_running {
            return;
        }
        self.scenes_checked = Instant::now();
        self.scenes_idle_checked = Instant::now();
        self.scenes_activity = false;
        self.autosave_workspace();
        let snapshot = self.scenes_snapshot();
        let path = super::library::collection_path(&self.collection_name);
        let seq = SCENE_SAVE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let previous = self.scenes_saved.clone();
        if force {
            match write_scenes(&path, &snapshot, &previous, seq) {
                Ok(Some(json)) => self.scenes_saved = json,
                Ok(None) => {}
                Err(e) => self.notify(format!("Couldn't save scenes: {e}")),
            }
            return;
        }
        self.scenes_save_running = true;
        let tx = self.scenes_saves.0.clone();
        std::thread::spawn(move || {
            let r = write_scenes(&path, &snapshot, &previous, seq);
            let _ = tx.send((path, r));
        });
    }

    /// Restore the current collection's scenes (keeps the defaults when it
    /// doesn't exist yet, e.g. first run).
    pub(super) fn load_scenes(&mut self) {
        let path = super::library::collection_path(&self.collection_name);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            // First launch with collections: adopt the old scenes.json.
            Err(_) => match fs::read_to_string(legacy_scenes_path()) {
                Ok(t) => t,
                Err(_) => return,
            },
        };
        self.apply_scenes_json(&text);
    }

    /// Replace the scenes (and mixer) with a saved collection.
    pub(super) fn apply_scenes_json(&mut self, text: &str) {
        let text = text.to_string();
        let saved: SavedScenes = match serde_json::from_str(&text) {
            Ok(s) => s,
            Err(e) => {
                // Autosave would write the scenes on screen over the file
                // next: keep a copy of what couldn't be read.
                let path = super::library::collection_path(&self.collection_name);
                let kept = fs::read_to_string(&path)
                    .is_ok_and(|t| t == text)
                    .then(|| {
                        let stamp = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_secs());
                        path.with_extension(format!("json.unreadable-{stamp}"))
                    })
                    .filter(|copy| fs::copy(&path, copy).is_ok());
                match kept {
                    Some(copy) => self.notify(format!(
                        "Couldn't read saved scenes: {e}. The file was kept as {}",
                        copy.display()
                    )),
                    None => self.notify(format!("Couldn't read saved scenes: {e}")),
                }
                return;
            }
        };
        if saved.scenes.is_empty() {
            return;
        }
        self.compositor.clear();
        for scene in &saved.scenes {
            self.compositor.add_scene(saved_to_scene(scene));
        }
        for group in &saved.groups {
            self.compositor.groups.push(saved_to_scene(group));
        }
        let [cw, ch] = saved.canvas.unwrap_or([1920, 1080]);
        self.rescale_scenes((cw, ch));
        let find = |name: &Option<String>| {
            name.as_ref()
                .and_then(|n| self.compositor.scenes.iter().position(|s| &s.name == n))
        };
        let program = find(&saved.program).unwrap_or(0);
        let preview = find(&saved.preview).unwrap_or(program);
        self.compositor.set_program(program);
        self.preview_scene = Some(preview);
        self.last_program = Some(self.compositor.scenes[program].name.clone());
        self.transition_from = None;
        self.selected_source = None;
        self.vertical.program = saved.vertical.clone();
        self.vertical.editing = false;
        if let Some(channels) = saved.mixer {
            self.mixer.sources = channels
                .into_iter()
                .map(|c| {
                    let mut src = AudioSource::new(c.name, c.device, 0.0);
                    src.volume = c.volume.clamp(0.0, 1.0);
                    src.muted = c.muted;
                    src.monitor = c.monitor;
                    src.filters = c.filters.iter().map(loaded_filter).collect();
                    src.sync_ms = c.sync_ms.min(crate::core::audio::MAX_SYNC_MS);
                    src.tracks = c.tracks & crate::core::audio_bus::ALL_TRACKS;
                    src.monitor_only = c.monitor_only;
                    src.balance = c.balance.clamp(0.0, 1.0);
                    src.mono = c.mono;
                    src
                })
                .collect();
        }
        self.mixer_dirty = true;
        self.scenes_saved = text;
    }
}

// ---- Undo / redo snapshots --------------------------------------------------

/// Scenes and groups as they were (not the mixer, not which scene is live).
#[derive(Serialize, Deserialize)]
struct UndoSnap {
    scenes: Vec<SavedScene>,
    groups: Vec<SavedScene>,
}

fn same_json<A: Serialize, B: Serialize>(a: &A, b: &B) -> bool {
    match (serde_json::to_value(a), serde_json::to_value(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

impl ObsNextApp {
    /// The scenes and groups, compact (for undo).
    pub(super) fn undo_snapshot(&self) -> Option<String> {
        serde_json::to_string(&UndoSnap {
            scenes: self.compositor.scenes.iter().map(scene_to_saved).collect(),
            groups: self.compositor.groups.iter().map(scene_to_saved).collect(),
        })
        .ok()
    }

    /// Put the scenes and groups back as in `text` (an `undo_snapshot`).
    /// Sources that still match (same scene, name, kind and type) are kept
    /// running, with their settings and filters brought back; the rest are
    /// stopped or created. Program / Preview stay on the same scenes.
    pub(super) fn restore_snapshot(&mut self, text: &str) -> bool {
        let Ok(snap) = serde_json::from_str::<UndoSnap>(text) else {
            return false;
        };
        if snap.scenes.is_empty() {
            return false;
        }
        let scene_name = |i: Option<usize>, c: &Compositor| {
            i.and_then(|i| c.scenes.get(i)).map(|s| s.name.clone())
        };
        let program = scene_name(self.compositor.program_scene, &self.compositor);
        let preview = scene_name(self.preview_scene, &self.compositor);

        // Everything running now, by the scene / group it was in.
        let mut pool: Vec<(String, CaptureSource)> = Vec::new();
        let mut old_filters: std::collections::HashMap<
            String,
            Vec<crate::core::capture::ObsFilter>,
        > = Default::default();
        let old: Vec<Scene> = self
            .compositor
            .scenes
            .drain(..)
            .chain(self.compositor.groups.drain(..))
            .collect();
        for scene in old {
            let name = scene.name.clone();
            old_filters.insert(name.clone(), scene.filters.clone());
            for it in scene.items {
                pool.push((name.clone(), it.source));
            }
        }

        let mut build = |saved: &SavedScene, pool: &mut Vec<(String, CaptureSource)>| -> Scene {
            let mut s = Scene::new(&saved.name);
            s.size = saved.size;
            s.iso = saved.iso;
            s.keep_loaded = saved.keep;
            s.filters = match old_filters.remove(&saved.name) {
                Some(f)
                    if same_json(
                        &f.iter().map(saved_filter).collect::<Vec<_>>(),
                        &saved.filters,
                    ) =>
                {
                    f
                }
                _ => saved.filters.iter().map(loaded_filter).collect(),
            };
            for it in &saved.items {
                let fits = |src: &CaptureSource| {
                    src.name == it.name
                        && same_json(&src.kind, &it.kind)
                        && src.obs_origin.as_ref().map(|o| o.type_id.as_str())
                            == it.obs.as_ref().map(|o| o.type_id.as_str())
                };
                let pos = pool
                    .iter()
                    .position(|(sn, src)| *sn == saved.name && fits(src))
                    .or_else(|| pool.iter().position(|(_, src)| fits(src)));
                let source = match pos {
                    Some(p) => {
                        let (_, mut src) = pool.remove(p);
                        if let (Some(now), Some(want)) = (src.obs_origin.clone(), &it.obs) {
                            if now.settings != want.settings {
                                src.set_obs_settings(want.settings.clone());
                            }
                            let now_f: Vec<SavedFilter> =
                                now.filters.iter().map(saved_filter).collect();
                            if !same_json(&now_f, &want.filters) {
                                for f in &now.filters {
                                    src.remove_filter(f.id);
                                }
                                for f in &want.filters {
                                    src.add_filter(loaded_filter(f));
                                }
                            }
                        }
                        src
                    }
                    None => saved_to_source(it),
                };
                s.items.push(crate::core::composite::SceneItem {
                    source,
                    visible: it.visible,
                    locked: it.locked,
                    transform: it.transform,
                    blend: it.blend,
                    scale_filter: it.scale,
                    keep_loaded: it.keep,
                });
            }
            s
        };
        let scenes: Vec<Scene> = snap.scenes.iter().map(|s| build(s, &mut pool)).collect();
        let groups: Vec<Scene> = snap.groups.iter().map(|s| build(s, &mut pool)).collect();
        for (_, mut src) in pool {
            src.stop();
        }
        self.compositor.scenes = scenes;
        self.compositor.groups = groups;

        let find = |name: &Option<String>, c: &Compositor| {
            name.as_ref()
                .and_then(|n| c.scenes.iter().position(|s| &s.name == n))
        };
        let p = find(&program, &self.compositor).unwrap_or(0);
        self.compositor.program_scene = Some(p);
        // A vanished Program scene: switch without a transition.
        self.last_program = Some(self.compositor.scenes[p].name.clone());
        self.preview_scene = Some(find(&preview, &self.compositor).unwrap_or(p));
        self.selected_source = None;
        self.canvas_drag = None;
        true
    }
}
