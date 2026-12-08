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
}

fn is_zero(v: &u32) -> bool {
    *v == 0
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
                if let Some(h) = saved.hotkeys.clone() {
                    self.hotkeys.bindings = h;
                }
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
            obs_dir: self
                .obs_dir_override
                .as_ref()
                .map(|p| p.display().to_string()),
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
}

fn scene_to_saved(s: &Scene) -> SavedScene {
    SavedScene {
        name: s.name.clone(),
        size: s.size,
        filters: s.filters.iter().map(saved_filter).collect(),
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
    s.filters = scene.filters.iter().map(loaded_filter).collect();
    for it in &scene.items {
        let mut source = CaptureSource::from_kind(&it.name, it.kind.clone());
        // (Old placeholder kinds already got OBS settings from `from_kind`.)
        if let Some(o) = &it.obs {
            source.obs_origin = Some(crate::core::capture::ObsOrigin {
                type_id: o.type_id.clone(),
                settings: o.settings.clone(),
                filters: o.filters.iter().map(loaded_filter).collect(),
            });
        }
        if matches!(it.kind, crate::core::capture::CaptureKind::Display { .. }) {
            let _ = source.start();
        }
        // Plugin sources start via `sync_plugin_sources`.
        s.add_item(source);
        if let Some(last) = s.items.last_mut() {
            last.visible = it.visible;
            last.locked = it.locked;
            last.transform = it.transform;
            last.blend = it.blend;
        }
    }
    s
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
    #[serde(default)]
    obs: Option<SavedObs>,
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

/// How often to check whether scenes changed.
const SCENE_SAVE_INTERVAL: Duration = Duration::from_secs(2);

impl ObsNextApp {
    fn scenes_json(&self) -> Option<String> {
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
                    })
                    .collect(),
            ),
            scenes: self.compositor.scenes.iter().map(scene_to_saved).collect(),
            groups: self.compositor.groups.iter().map(scene_to_saved).collect(),
            canvas: {
                let (w, h) = crate::core::video::canvas();
                Some([w, h])
            },
        };
        serde_json::to_string_pretty(&saved).ok()
    }

    /// Write scenes.json if anything changed since the last save.
    pub(super) fn autosave_scenes(&mut self, force: bool) {
        if !force && self.scenes_checked.elapsed() < SCENE_SAVE_INTERVAL {
            return;
        }
        self.scenes_checked = Instant::now();
        self.autosave_workspace();
        let Some(json) = self.scenes_json() else {
            return;
        };
        if json == self.scenes_saved {
            return;
        }
        let path = super::library::collection_path(&self.collection_name);
        let result = (|| -> Result<(), String> {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            let tmp = path.with_extension("json.tmp");
            fs::write(&tmp, &json).map_err(|e| e.to_string())?;
            fs::rename(&tmp, &path).map_err(|e| e.to_string())
        })();
        match result {
            Ok(()) => self.scenes_saved = json,
            Err(e) => self.notify(format!("Couldn't save scenes: {e}")),
        }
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
                self.notify(format!("Couldn't read saved scenes: {e}"));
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
                    src
                })
                .collect();
        }
        self.mixer_dirty = true;
        self.scenes_saved = text;
    }
}
