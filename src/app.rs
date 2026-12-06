//! Application state and top-level frame loop.
//!
//! Each panel / view lives in its own file under `src/app/`:
//! - `top_bar.rs`  — brand, Studio/Settings/Help nav, profile chip, main menu
//! - `preview.rs`  — program canvas, studio mode, control bar
//! - `scenes.rs`   — scene cards
//! - `sources.rs`  — source rows
//! - `mixer.rs`    — vertical channel strips
//! - `outputs.rs`  — Controls + Multi-Output dock panels
//! - `settings.rs` — Settings view (Output page per mockup) and Help view
//! - `import.rs`   — OBS scene-collection import

mod canvas_edit;
mod floating;
mod hotkeys;
mod import;
mod library;
mod mixer;
mod outputs;
mod persist;
mod preview;
mod properties;
mod remote;
mod scenes;
mod settings;
mod sources;
mod top_bar;
mod video;

use crate::core::plugin_host::PluginHost;
use crate::core::{
    audio::{list_devices, AudioDevice, AudioMixer, AudioSource},
    capture::CaptureSource,
    composite::{adjust_after_remove, adjust_after_swap, Compositor, Scene},
    encode::EncoderMode,
    engine::Engine,
    ffmpeg::SessionKind,
    gpu::{Canvas, PlanItem, RenderPlan},
    output::{Output, OutputSink, OutputStatus, Service},
};
use crate::ui::{theme, widgets};
use egui::Context;
use egui_dock::{DockArea, DockState, NodeIndex, TabViewer};
use import::ImportState;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq, Clone, Serialize, Deserialize)]
pub enum Panel {
    Preview,
    Scenes,
    Sources,
    AudioMixer,
    Controls,
    MultiOutput,
}

impl Panel {
    /// Panels the user can show / hide from the main menu.
    pub const DOCKABLE: [Panel; 5] = [
        Panel::Scenes,
        Panel::Sources,
        Panel::AudioMixer,
        Panel::MultiOutput,
        Panel::Controls,
    ];

    fn title(&self) -> &'static str {
        match self {
            Panel::Preview => "Preview",
            Panel::Scenes => "Scenes",
            Panel::Sources => "Sources",
            Panel::AudioMixer => "Audio Mixer",
            Panel::Controls => "Controls",
            Panel::MultiOutput => "Outputs",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum View {
    Studio,
    Settings,
    Help,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
pub(crate) enum TransitionKind {
    Cut,
    #[default]
    Fade,
    /// An OBS transition (stinger, swipe, slide, luma wipe, plugins…) run in
    /// the plugin host: see `ObsTransitionDef`.
    Obs,
}

/// An OBS transition source: type, name and settings (from an imported
/// collection), recreated in the plugin host.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub(crate) struct ObsTransitionDef {
    pub type_id: String,
    pub name: String,
    #[serde(default)]
    pub settings: serde_json::Value,
}

/// The OBS transition source attached in the plugin host.
pub(crate) struct ObsTransitionSource {
    id: u64,
    frame: Arc<Mutex<crate::core::capture::CapturedFrame>>,
    def: ObsTransitionDef,
}

/// An OBS transition in progress.
pub(crate) struct ObsTransitionRun {
    /// The start command goes out one frame after the scenes are fed.
    sent: bool,
    /// The transition's frame counter at the start: only newer frames are
    /// this transition's.
    start_seq: u64,
    started: Instant,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub(crate) struct TransitionSettings {
    pub kind: TransitionKind,
    pub duration_ms: u32,
}

impl Default for TransitionSettings {
    fn default() -> Self {
        Self {
            kind: TransitionKind::Fade,
            duration_ms: 300,
        }
    }
}

impl TransitionSettings {
    pub fn duration(&self) -> Duration {
        match self.kind {
            TransitionKind::Cut => Duration::ZERO,
            // OBS transitions fall back to a fade when they can't run.
            TransitionKind::Fade | TransitionKind::Obs => {
                Duration::from_millis(self.duration_ms as u64)
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SettingsPage {
    General,
    Stream,
    Output,
    Audio,
    Video,
    Advanced,
    Plugins,
    Hotkeys,
}

pub struct ObsNextApp {
    // --- Workspace ---
    dock_state: Option<DockState<Panel>>,
    view: View,
    settings_page: SettingsPage,
    available_layouts: Vec<String>,
    layout_name_buf: String,

    // --- Production state ---
    compositor: Compositor,
    outputs: Vec<Output>,
    mixer: AudioMixer,
    /// Inputs + loopback outputs found on this machine (refreshable from the mixer).
    audio_devices: Vec<AudioDevice>,
    /// Mixer changed since last save (saved once the mouse is released).
    mixer_dirty: bool,
    profile_name: String,
    /// Active scene collection (collections/<name>.json).
    collection_name: String,
    lib_edit: library::LibEdit,
    /// Last profile name written to disk (to save edits once typing is done).
    saved_profile_name: String,
    selected_source: Option<usize>,
    studio_mode: bool,
    /// Scene transition used when Program changes (persisted).
    transition: TransitionSettings,
    /// The OBS transition to use when `transition.kind` is `Obs`.
    obs_transition: Option<ObsTransitionDef>,
    obs_tr: Option<ObsTransitionSource>,
    obs_tr_run: Option<ObsTransitionRun>,
    /// Settings → Video edits not applied yet.
    video_draft: Option<crate::core::video::VideoSettings>,
    /// Program scene last frame (by name: indexes shift when scenes move).
    last_program: Option<String>,
    /// Transition in progress: outgoing scene + start time.
    transition_from: Option<(String, Instant)>,
    /// scenes.json as last written, and when we last checked for changes.
    scenes_saved: String,
    scenes_checked: Instant,
    /// Move/resize in progress on the edit canvas.
    canvas_drag: Option<canvas_edit::Drag>,
    /// Source whose Edit Transform window is open.
    transform_edit: Option<u64>,
    preview_scene: Option<usize>,
    virtual_cam: bool,
    stream_started: Option<Instant>,
    record_started: Option<Instant>,
    show_safe_areas: bool,

    // --- Settings → Output (edited as a draft, applied on Save) ---
    outputs_draft: Vec<Output>,
    draft_dirty: bool,
    expanded_output: Option<usize>,
    reveal_key: Option<usize>,
    show_encoder_help: bool,

    // --- Import ---
    show_import_dialog: bool,
    import: ImportState,

    /// Panels popped out into their own OS windows.
    floating: Vec<floating::FloatingPanel>,
    /// Floating window being drawn right now (None: the main window).
    rendering_float: Option<u64>,
    /// Desktop rects of OBS Next's windows (snapping, cross-window drops).
    window_rects: std::collections::HashMap<floating::WinId, egui::Rect>,
    /// Per window: did the current press start on a tab bar, and has it
    /// turned into a drag (to catch tabs dropped outside the window).
    tab_press: std::collections::HashMap<floating::WinId, bool>,
    tab_dragging: std::collections::HashMap<floating::WinId, bool>,
    /// Window a dragged tab would drop into (this frame / last frame).
    next_drop_target: Option<floating::WinId>,
    drop_target: Option<floating::WinId>,
    /// Pop out / dock back requested from a tab's menu.
    tab_action: Option<(Panel, floating::TabAction)>,
    /// Canvas right-click menu: where it's open (screen position).
    canvas_menu_at: Option<egui::Pos2>,
    next_float_id: u64,
    workspace_saved: String,
    /// Open Properties window (plugin sources).
    props_window: Option<properties::PropsWindow>,

    /// Audio monitoring output (only while a channel is monitored).
    monitor: Option<crate::core::audio::Monitor>,

    // --- Global hotkeys ---
    hotkeys: hotkeys::Hotkeys,

    // --- Remote control (obs-websocket v5) ---
    remote: remote::Remote,

    // --- Plugins ---
    plugin_host: PluginHost,
    /// OBS install to load libobs + plugins from (None = auto-detect).
    obs_dir_override: Option<PathBuf>,

    // --- Misc UI ---
    rename_buf: String,
    toast: Option<(String, Instant)>,
    clock: Instant,
    /// wgpu compositor (Program + Preview canvases). `None` only if the
    /// renderer couldn't provide a wgpu device.
    /// Render thread: GPU compositor + encoders. `None` only if the renderer
    /// couldn't provide a wgpu device.
    engine: Option<Engine>,
}

impl ObsNextApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::setup(&cc.egui_ctx);
        top_bar::round_window_corners(cc);

        let mut compositor = Compositor::default();

        let mut gameplay = Scene::new("Gameplay");
        let mut display = CaptureSource::display("Game Capture", 0);
        let _ = display.start();
        gameplay.add_item(display);
        gameplay.add_item(CaptureSource::browser("Overlay - Chat", "about:blank"));
        gameplay.add_item(CaptureSource::camera("Webcam", "default"));
        gameplay.add_item(CaptureSource::browser("Alert Box", "about:blank"));
        gameplay.add_item(CaptureSource::image("Background", ""));
        compositor.add_scene(gameplay);

        let mut starting = Scene::new("Starting Soon");
        starting.add_item(CaptureSource::browser("Countdown", "about:blank"));
        starting.add_item(CaptureSource::image("Starting Soon Card", ""));
        compositor.add_scene(starting);

        let mut intermission = Scene::new("Intermission");
        intermission.add_item(CaptureSource::image("BRB Card", ""));
        compositor.add_scene(intermission);

        let mut chatting = Scene::new("Just Chatting");
        chatting.add_item(CaptureSource::camera("Webcam", "default"));
        chatting.add_item(CaptureSource::browser("Chat Overlay", "about:blank"));
        compositor.add_scene(chatting);

        let mut ending = Scene::new("Ending Scene");
        ending.add_item(CaptureSource::image("Thanks Card", ""));
        ending.add_item(CaptureSource::browser("Credits", "about:blank"));
        compositor.add_scene(ending);

        let mut youtube = Output::for_service(Service::YouTube, 8000);
        youtube.encoder.mode = EncoderMode::Independent;
        youtube.encoder.codec = "NVENC".into();
        let mut custom = Output::for_service(Service::CustomRtmp, 4500);
        custom.enabled = false;
        let outputs = vec![
            Output::for_service(Service::Twitch, 6000),
            youtube,
            custom,
            Output::for_service(Service::Recording, 6000),
        ];

        let mixer = AudioMixer {
            sources: vec![
                AudioSource::new("Desktop Audio", AudioDevice::DefaultOutput, 0.0),
                AudioSource::new("Microphone", AudioDevice::DefaultInput, 0.0),
            ],
        };

        let mut app = Self {
            dock_state: Some(Self::default_dock()),
            view: View::Studio,
            settings_page: SettingsPage::Output,
            available_layouts: Vec::new(),
            layout_name_buf: String::new(),
            compositor,
            outputs_draft: outputs.clone(),
            outputs,
            mixer,
            audio_devices: list_devices(),
            mixer_dirty: false,
            profile_name: "Streaming".into(),
            collection_name: "Default".into(),
            lib_edit: library::LibEdit::default(),
            saved_profile_name: "Streaming".into(),
            selected_source: None,
            studio_mode: false,
            transition: TransitionSettings::default(),
            video_draft: None,
            obs_transition: None,
            obs_tr: None,
            obs_tr_run: None,
            last_program: None,
            transition_from: None,
            scenes_saved: String::new(),
            scenes_checked: Instant::now(),
            canvas_drag: None,
            transform_edit: None,
            preview_scene: None,
            virtual_cam: false,
            stream_started: None,
            record_started: None,
            show_safe_areas: false,
            draft_dirty: false,
            expanded_output: None,
            reveal_key: None,
            show_encoder_help: false,
            show_import_dialog: false,
            import: ImportState::default(),
            props_window: None,
            floating: Vec::new(),
            rendering_float: None,
            window_rects: Default::default(),
            tab_press: Default::default(),
            tab_dragging: Default::default(),
            next_drop_target: None,
            drop_target: None,
            tab_action: None,
            canvas_menu_at: None,
            next_float_id: 0,
            workspace_saved: String::new(),
            hotkeys: hotkeys::Hotkeys::default(),
            monitor: None,
            remote: remote::Remote::default(),
            plugin_host: PluginHost::default(),
            obs_dir_override: None,
            rename_buf: String::new(),
            toast: None,
            clock: Instant::now(),
            engine: cc
                .wgpu_render_state
                .as_ref()
                .map(|rs| Engine::new(rs, cc.egui_ctx.clone())),
        };
        app.refresh_layouts();
        app.load_saved_settings();
        app.load_profile();
        app.load_scenes();
        app.load_workspace();
        crate::core::plugin_runtime::set_obs_dir(app.obs_dir());
        app.saved_profile_name = app.profile_name.clone();
        app
    }

    /// Scenes left · Preview center · Sources over Audio Mixer on the right.
    fn default_dock() -> DockState<Panel> {
        let mut dock = DockState::new(vec![Panel::Preview]);
        let surface = dock.main_surface_mut();
        let [preview, _scenes] = surface.split_left(NodeIndex::root(), 0.19, vec![Panel::Scenes]);
        let [_preview, sources] = surface.split_right(preview, 0.73, vec![Panel::Sources]);
        surface.split_below(sources, 0.5, vec![Panel::AudioMixer, Panel::MultiOutput]);
        dock
    }

    // ---- Layouts --------------------------------------------------------

    fn layouts_dir() -> PathBuf {
        PathBuf::from("layouts")
    }

    fn layout_path(name: &str) -> PathBuf {
        Self::layouts_dir().join(format!("{}.json", name))
    }

    fn refresh_layouts(&mut self) {
        self.available_layouts.clear();
        if let Ok(entries) = fs::read_dir(Self::layouts_dir()) {
            for entry in entries.flatten() {
                if let Some(name) = entry.path().file_stem().and_then(|s| s.to_str()) {
                    self.available_layouts.push(name.to_string());
                }
            }
        }
        self.available_layouts.sort();
    }

    fn load_layout(name: &str) -> Option<DockState<Panel>> {
        fs::read_to_string(Self::layout_path(name))
            .ok()
            .and_then(|d| serde_json::from_str(&d).ok())
    }

    fn save_layout(&mut self, name: &str) {
        let _ = fs::create_dir_all(Self::layouts_dir());
        if let Some(state) = &self.dock_state {
            if let Ok(json) = serde_json::to_string_pretty(state) {
                match fs::write(Self::layout_path(name), json) {
                    Ok(()) => self.notify(format!("Layout \"{name}\" saved")),
                    Err(e) => self.notify(format!("Couldn't save layout: {e}")),
                }
            }
        }
        self.refresh_layouts();
    }

    fn apply_layout(&mut self, name: &str) {
        match Self::load_layout(name) {
            Some(state) => {
                self.dock_state = Some(state);
                self.floating.clear();
                self.notify(format!("Layout \"{name}\" loaded"));
            }
            None => self.notify(format!("Couldn't read layout \"{name}\"")),
        }
    }

    fn panel_open(&self, panel: &Panel) -> bool {
        self.dock_state
            .as_ref()
            .is_some_and(|d| d.find_tab(panel).is_some())
            || self.floating_has(panel)
    }

    fn toggle_panel(&mut self, panel: Panel) {
        if self.floating_remove(&panel) {
            return;
        }
        if let Some(dock) = self.dock_state.as_mut() {
            if let Some(location) = dock.find_tab(&panel) {
                dock.remove_tab(location);
            } else {
                dock.push_to_focused_leaf(panel);
            }
        }
    }

    // ---- Shared actions -------------------------------------------------

    /// Tell the render thread what to draw (and which audio to encode).
    /// Cheap: just clones a few `Arc`s.
    fn publish_plan(&self) {
        let Some(engine) = &self.engine else { return };
        let time = self.clock.elapsed().as_secs_f32();
        let items = |idx: Option<usize>| -> Vec<PlanItem> {
            let mut out = Vec::new();
            if let Some(scene) = idx.and_then(|i| self.compositor.scenes.get(i)) {
                let mut visiting = vec![format!("scene:{}", scene.name)];
                self.plan_scene(scene, &mut Vec::new(), &mut visiting, time, &mut out);
            }
            out
        };
        let from_idx = self
            .transition_from
            .as_ref()
            .and_then(|(name, _)| self.compositor.scenes.iter().position(|s| &s.name == name));
        // OBS transition: both scenes go to the plugin host, Program shows
        // its frames (only those made since this transition started).
        let obs_transition = match (&self.obs_tr_run, &self.obs_tr, from_idx) {
            (Some(run), Some(t), Some(idx)) => {
                crate::core::plugin_runtime::transition_feeds().map(|feeds| {
                    let fresh = t
                        .frame
                        .lock()
                        .map(|f| f.seq != run.start_seq && f.shared.is_some())
                        .unwrap_or(false);
                    crate::core::gpu::ObsTransitionPlan {
                        from: items(Some(idx)),
                        to: items(self.compositor.program_scene),
                        feeds,
                        output: fresh.then(|| PlanItem {
                            id: t.id,
                            frame: t.frame.clone(),
                            transform: None,
                            keep_alpha: false,
                            fx: Default::default(),
                            parents: Vec::new(),
                            blend: Default::default(),
                        }),
                    }
                })
            }
            _ => None,
        };
        let transition = match (&self.transition_from, from_idx, &obs_transition) {
            (Some((_, start)), Some(idx), None) => Some(crate::core::gpu::TransitionPlan {
                from: items(Some(idx)),
                start: *start,
                duration: self.transition.duration(),
            }),
            _ => None,
        };
        engine.set_plan(RenderPlan {
            program: items(self.compositor.program_scene),
            preview: self.studio_mode.then(|| items(self.preview_scene)),
            transition,
            obs_transition,
        });
        engine.set_audio_feeds(self.mixer.feeds());
    }

    fn canvas_texture(&self, canvas: Canvas) -> Option<egui::TextureId> {
        self.engine.as_ref().and_then(|e| e.output(canvas))
    }

    fn dropped_frames(&self) -> u64 {
        self.engine
            .as_ref()
            .map(|e| e.encoders().dropped_frames())
            .unwrap_or(0)
    }

    /// OBS install used for plugins: the user's choice, else auto-detected.
    fn obs_dir(&self) -> Option<PathBuf> {
        self.obs_dir_override
            .as_deref()
            .and_then(crate::core::plugin_host::resolve_obs_dir)
            .or_else(crate::core::plugin_host::find_obs_install)
    }

    /// Visible items of a scene, bottom to top, expanding nested scenes and
    /// groups (with their transforms composed). `visiting` stops loops.
    fn plan_scene(
        &self,
        scene: &Scene,
        parents: &mut Vec<(crate::core::transform::Transform, (u32, u32))>,
        visiting: &mut Vec<String>,
        time: f32,
        out: &mut Vec<PlanItem>,
    ) {
        use crate::core::capture::CaptureKind;
        for it in scene.items.iter().filter(|it| it.visible) {
            let inner = match &it.source.kind {
                CaptureKind::Scene { name } => self
                    .compositor
                    .scenes
                    .iter()
                    .find(|s| &s.name == name)
                    .map(|s| (format!("scene:{name}"), s)),
                CaptureKind::Group { name } => self
                    .compositor
                    .groups
                    .iter()
                    .find(|g| &g.name == name)
                    .map(|g| (format!("group:{name}"), g)),
                _ => None,
            };
            if it.source.is_container() {
                let Some((key, inner)) = inner else { continue };
                if visiting.contains(&key) || visiting.len() > 8 {
                    continue; // a scene can't contain itself
                }
                let size = inner.canvas();
                let t = it
                    .transform
                    .unwrap_or_else(|| crate::core::transform::fit_transform(size.0, size.1));
                parents.insert(0, (t, size));
                visiting.push(key);
                self.plan_scene(inner, parents, visiting, time, out);
                visiting.pop();
                parents.remove(0);
                continue;
            }
            if let Some(frame) = &it.source.latest_pixels {
                out.push(PlanItem {
                    id: it.source.id,
                    frame: frame.clone(),
                    transform: it.transform,
                    keep_alpha: it.source.is_plugin(),
                    // Native sources: GPU filters in the compositor.
                    fx: match (&it.source.obs_origin, it.source.is_plugin()) {
                        (Some(o), false) => crate::core::native_filters::params(&o.filters, time),
                        _ => Default::default(),
                    },
                    parents: parents.clone(),
                    blend: it.blend,
                });
            }
        }
    }

    /// Scenes and groups shown on screen right now (Program, Preview in
    /// Studio Mode, a fading-out scene, and everything nested in them).
    fn on_air_containers(&self) -> std::collections::HashSet<String> {
        use crate::core::capture::CaptureKind;
        let mut on_air = std::collections::HashSet::new();
        let mut stack: Vec<String> = Vec::new();
        let program = self.compositor.program_scene;
        let preview = if self.studio_mode {
            self.preview_scene
        } else {
            None
        };
        for i in [program, preview].into_iter().flatten() {
            if let Some(s) = self.compositor.scenes.get(i) {
                stack.push(format!("scene:{}", s.name));
            }
        }
        if let Some((name, _)) = &self.transition_from {
            stack.push(format!("scene:{name}"));
        }
        while let Some(key) = stack.pop() {
            if !on_air.insert(key.clone()) {
                continue;
            }
            let container = if let Some(n) = key.strip_prefix("scene:") {
                self.compositor.scenes.iter().find(|s| s.name == n)
            } else {
                let n = key.trim_start_matches("group:");
                self.compositor.groups.iter().find(|g| g.name == n)
            };
            for it in container
                .into_iter()
                .flat_map(|c| c.items.iter())
                .filter(|it| it.visible)
            {
                match &it.source.kind {
                    CaptureKind::Scene { name } => stack.push(format!("scene:{name}")),
                    CaptureKind::Group { name } => stack.push(format!("group:{name}")),
                    _ => {}
                }
            }
        }
        on_air
    }

    /// Start a fade when the Program scene changes (from anywhere: the scene
    /// list, Studio Mode, hotkeys or a remote client); end it when done.
    fn track_transition(&mut self) {
        let current = self
            .compositor
            .program_scene
            .and_then(|i| self.compositor.scenes.get(i))
            .map(|s| s.name.clone());
        if current != self.last_program {
            let previous = std::mem::replace(&mut self.last_program, current.clone());
            if let (Some(prev), Some(_)) = (previous, &current) {
                self.obs_tr_run = None;
                match self.obs_transition_ready() {
                    Some((id, start_seq)) => {
                        // A late "finished" from an earlier run mustn't end this one.
                        crate::core::plugin_runtime::take_transition_ended(id);
                        crate::core::plugin_runtime::set_showing(id, true);
                        self.obs_tr_run = Some(ObsTransitionRun {
                            sent: false,
                            start_seq,
                            started: Instant::now(),
                        });
                        self.transition_from = Some((prev, Instant::now()));
                    }
                    None => {
                        // Fade (also the fallback for an OBS transition that
                        // can't run right now).
                        let fades = matches!(
                            self.transition.kind,
                            TransitionKind::Fade | TransitionKind::Obs
                        );
                        if fades && self.transition.duration_ms > 0 {
                            self.transition_from = Some((prev, Instant::now()));
                        }
                    }
                }
            }
        }

        if let (Some(run), Some(t)) = (self.obs_tr_run.as_mut(), self.obs_tr.as_ref()) {
            // OBS transition: started one frame after the scenes were fed,
            // over when the plugin host says so (or after a safety timeout).
            if !run.sent && run.started.elapsed() >= Duration::from_millis(30) {
                crate::core::plugin_runtime::start_transition(t.id, self.transition.duration_ms);
                run.sent = true;
            }
            let ended = crate::core::plugin_runtime::take_transition_ended(t.id);
            let limit = Duration::from_secs(30).max(self.transition.duration() * 3);
            let back = self
                .transition_from
                .as_ref()
                .is_some_and(|(name, _)| Some(name) == current.as_ref());
            if ended || back || run.started.elapsed() > limit {
                crate::core::plugin_runtime::set_showing(t.id, false);
                self.obs_tr_run = None;
                self.transition_from = None;
            }
        } else if self.transition_from.as_ref().is_some_and(|(name, start)| {
            start.elapsed() >= self.transition.duration() || Some(name) == current.as_ref()
        }) {
            self.transition_from = None;
        }
    }

    /// The OBS transition, if it's the chosen one and can run now:
    /// (its runtime id, its frame counter).
    fn obs_transition_ready(&self) -> Option<(u64, u64)> {
        if self.transition.kind != TransitionKind::Obs {
            return None;
        }
        let t = self.obs_tr.as_ref()?;
        crate::core::plugin_runtime::transition_feeds()?;
        if crate::core::plugin_runtime::source_error(t.id).is_some() {
            return None;
        }
        let seq = t.frame.lock().map(|f| f.seq).unwrap_or(0);
        Some((t.id, seq))
    }

    /// Keep the chosen OBS transition attached in the plugin host (and only
    /// that one).
    fn sync_obs_transition(&mut self) {
        let want = (self.transition.kind == TransitionKind::Obs)
            .then(|| self.obs_transition.clone())
            .flatten()
            .filter(|_| self.obs_dir().is_some());
        if want.as_ref() == self.obs_tr.as_ref().map(|t| &t.def) {
            return;
        }
        if let Some(t) = self.obs_tr.take() {
            crate::core::plugin_runtime::detach(t.id);
        }
        if self.obs_tr_run.take().is_some() {
            self.transition_from = None;
        }
        if let Some(def) = want {
            static NEXT_ID: std::sync::atomic::AtomicU64 =
                std::sync::atomic::AtomicU64::new(1 << 62);
            let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let frame = crate::core::plugin_runtime::attach(
                id,
                &def.type_id,
                &def.name,
                def.settings.clone(),
                false,
                Vec::new(),
            );
            self.obs_tr = Some(ObsTransitionSource { id, frame, def });
        }
    }

    /// Plugin sources live in the helper; only those on screen (Program, or
    /// Preview in Studio Mode, and not hidden) render, saving GPU time.
    fn sync_plugin_sources(&mut self) {
        let on_air = self.on_air_containers();
        let compositor = &mut self.compositor;
        let containers = compositor
            .scenes
            .iter_mut()
            .map(|s| (format!("scene:{}", s.name), s))
            .chain(
                compositor
                    .groups
                    .iter_mut()
                    .map(|g| (format!("group:{}", g.name), g)),
            );
        for (key, scene) in containers {
            let live = on_air.contains(&key);
            for item in &mut scene.items {
                if !item.source.is_plugin() {
                    continue;
                }
                item.source.set_showing(live && item.visible);
                if !item.source.active {
                    let _ = item.source.start();
                }
            }
        }
    }

    /// Plugin sources that play audio (media, browser with "Control audio
    /// via OBS"…) get their own mixer channel; it goes when the source does.
    fn sync_plugin_audio(&mut self) {
        use crate::core::audio::AudioDevice;
        let with_audio = crate::core::plugin_runtime::sources_with_audio();
        // Plugin sources that exist (their channel and its volume are kept
        // even before audio arrives, e.g. right after launch) and those that
        // have sent audio (they get a channel).
        let mut present: Vec<String> = Vec::new();
        let mut wanted: Vec<String> = Vec::new();
        for scene in self
            .compositor
            .scenes
            .iter()
            .chain(self.compositor.groups.iter())
        {
            for it in scene.items.iter().filter(|it| it.source.is_plugin()) {
                if !present.contains(&it.source.name) {
                    present.push(it.source.name.clone());
                }
                if with_audio.contains(&it.source.id) && !wanted.contains(&it.source.name) {
                    wanted.push(it.source.name.clone());
                }
            }
        }
        // The OBS transition's sound (stinger audio) has a channel too.
        if let Some(t) = &self.obs_tr {
            if !present.contains(&t.def.name) {
                present.push(t.def.name.clone());
            }
            if with_audio.contains(&t.id) && !wanted.contains(&t.def.name) {
                wanted.push(t.def.name.clone());
            }
        }
        let before = self.mixer.sources.len();
        self.mixer
            .sources
            .retain(|a| !matches!(&a.device, AudioDevice::Plugin(n) if !present.contains(n)));
        let mut changed = before != self.mixer.sources.len();
        for name in wanted {
            let exists = self
                .mixer
                .sources
                .iter()
                .any(|a| matches!(&a.device, AudioDevice::Plugin(n) if *n == name));
            if !exists {
                let device = AudioDevice::Plugin(name.clone());
                self.mixer.sources.push(AudioSource::new(name, device, 0.0));
                changed = true;
            }
        }
        if changed {
            self.mixer_dirty = true;
        }
    }

    /// Audio monitoring: run the headphones output only while some channel
    /// is monitored, and keep its channel list current.
    fn sync_monitoring(&mut self) {
        use std::sync::atomic::Ordering;
        let mut feeds = Vec::new();
        for s in &self.mixer.sources {
            s.feed.monitor.store(s.monitor, Ordering::Relaxed);
            if s.monitor {
                feeds.push(s.feed.clone());
            }
        }
        if feeds.is_empty() {
            self.monitor = None;
            return;
        }
        let monitor = self
            .monitor
            .get_or_insert_with(crate::core::audio::Monitor::start);
        monitor.set_feeds(feeds);
    }

    /// Program as a webcam ("OBS Virtual Camera" device, registered by
    /// OBS Studio's installer).
    pub(super) fn toggle_virtual_camera(&mut self) {
        let want = !self.virtual_cam;
        let result = match &self.engine {
            Some(e) => e.set_virtual_camera(want),
            None => Err("the GPU engine isn't running".into()),
        };
        match result {
            Ok(()) => {
                self.virtual_cam = want;
                self.notify(if want {
                    "Virtual camera started · pick \"OBS Virtual Camera\" in your app"
                } else {
                    "Virtual camera stopped"
                });
            }
            Err(e) => self.notify(format!("Virtual camera: {e}")),
        }
    }

    /// Load libobs + plugins in the helper process and report back.
    fn scan_plugins(&mut self, ctx: &Context) {
        match self.obs_dir() {
            Some(dir) => {
                let ctx = ctx.clone();
                self.plugin_host.scan(dir, move || ctx.request_repaint());
            }
            None => {
                self.notify("OBS Studio wasn't found — choose its folder in Settings → Plugins")
            }
        }
    }

    fn notify(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn set_view(&mut self, view: View) {
        if view == View::Settings && self.view != View::Settings {
            self.outputs_draft = self.outputs.clone();
            self.draft_dirty = false;
            self.expanded_output = None;
        }
        self.view = view;
    }

    fn open_settings(&mut self, page: SettingsPage) {
        self.set_view(View::Settings);
        self.settings_page = page;
    }

    fn is_streaming(&self) -> bool {
        self.stream_started.is_some()
    }

    fn toggle_streaming(&mut self) {
        if self.stream_started.take().is_some() {
            if let Some(e) = &self.engine {
                e.encoders().stop(SessionKind::Stream);
            }
            for o in self.outputs.iter_mut().filter(|o| o.service.is_stream()) {
                o.stop();
            }
            self.notify("Stream ended");
            return;
        }
        self.start_encoding(SessionKind::Stream);
    }

    fn toggle_recording(&mut self) {
        if self.record_started.take().is_some() {
            if let Some(e) = &self.engine {
                e.encoders().stop(SessionKind::Record);
            }
            for o in self.outputs.iter_mut().filter(|o| !o.service.is_stream()) {
                o.stop();
            }
            self.notify("Recording saved");
            return;
        }
        self.start_encoding(SessionKind::Record);
    }

    /// Spawn FFmpeg sessions for every enabled output of `kind` and report.
    fn start_encoding(&mut self, kind: SessionKind) {
        let wants_stream = kind == SessionKind::Stream;
        let targets: Vec<&Output> = self
            .outputs
            .iter()
            .filter(|o| o.enabled && o.service.is_stream() == wants_stream)
            .collect();
        if targets.is_empty() {
            self.notify(if wants_stream {
                "No stream outputs enabled — turn one on in Settings → Output"
            } else {
                "No recording output enabled — add one in Settings → Output"
            });
            return;
        }

        let Some(engine) = &self.engine else {
            self.notify("GPU engine unavailable — can't encode");
            return;
        };
        let results = engine.encoders().start(kind, &targets);
        let mut ok = 0;
        let mut first_error = None;
        for (name, result) in results {
            let Some(o) = self.outputs.iter_mut().find(|o| o.name == name) else {
                continue;
            };
            match result {
                Ok(()) => {
                    let _ = o.start();
                    ok += 1;
                }
                Err(e) => {
                    o.status = OutputStatus::Error(e.clone());
                    first_error.get_or_insert(e);
                }
            }
        }

        if ok > 0 {
            let now = Some(Instant::now());
            if wants_stream {
                self.stream_started = now;
            } else {
                self.record_started = now;
            }
        }
        let msg = match (ok, first_error) {
            (0, Some(e)) => e,
            (0, None) => "Nothing started".to_string(),
            (n, None) if wants_stream => {
                format!("Live on {n} output{}", if n == 1 { "" } else { "s" })
            }
            (_, None) => "Recording started".to_string(),
            (n, Some(e)) => format!("{n} started · {e}"),
        };
        self.notify(msg);
    }

    /// Report encoder sessions that ended by themselves (bad key, dropped
    /// connection, FFmpeg crash…). Encoding itself runs on the render thread.
    fn handle_ended_sessions(&mut self) {
        let Some(engine) = &self.engine else { return };
        let ended = engine.take_ended();
        for ended in ended {
            for name in &ended.outputs {
                if let Some(o) = self.outputs.iter_mut().find(|o| &o.name == name) {
                    o.stop();
                    o.status = OutputStatus::Error(ended.message.clone());
                }
            }
            let still_running = self
                .engine
                .as_ref()
                .is_some_and(|e| e.encoders().is_running(ended.kind));
            if !still_running {
                match ended.kind {
                    SessionKind::Stream => self.stream_started = None,
                    SessionKind::Record => self.record_started = None,
                }
            }
            self.notify(format!(
                "{} stopped: {}",
                ended.outputs.join(", "),
                ended.message
            ));
        }
    }

    fn set_studio_mode(&mut self, on: bool) {
        self.studio_mode = on;
        if on {
            self.preview_scene = self.compositor.program_scene;
        }
    }

    /// Studio mode: send the preview scene to program.
    fn transition(&mut self) {
        if let Some(p) = self.preview_scene {
            if self.compositor.program_scene != Some(p) {
                self.compositor.set_program(p);
                self.selected_source = None;
            }
        }
    }

    /// The scene whose sources are being edited (preview in studio mode).
    fn edit_scene_index(&self) -> Option<usize> {
        if self.studio_mode {
            self.preview_scene.or(self.compositor.program_scene)
        } else {
            self.compositor.program_scene
        }
    }

    fn remove_scene(&mut self, index: usize) {
        self.compositor.remove_scene(index);
        self.preview_scene =
            adjust_after_remove(self.preview_scene, index, self.compositor.scenes.len());
        self.selected_source = None;
    }

    fn swap_scenes(&mut self, a: usize, b: usize) {
        self.compositor.swap_scenes(a, b);
        if a < self.compositor.scenes.len() && b < self.compositor.scenes.len() {
            self.preview_scene = adjust_after_swap(self.preview_scene, a, b);
        }
    }

    fn unique_scene_name(&self, base: &str) -> String {
        unique_name(base, self.compositor.scenes.iter().map(|s| s.name.as_str()))
    }

    fn live_output_count(&self) -> usize {
        self.outputs.iter().filter(|o| o.status.is_live()).count()
    }

    // ---- Views ----------------------------------------------------------

    fn studio_view(&mut self, ctx: &Context) {
        if let Some(mut dock) = self.dock_state.take() {
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(egui::Color32::TRANSPARENT)
                        .inner_margin(egui::Margin::same(8)),
                )
                .show(ctx, |ui| {
                    // Unbounded: a torn-off tab can be dragged past the window's
                    // edges and becomes its own OS window where it's dropped.
                    DockArea::new(&mut dock)
                        .style(theme::dock_style(ctx))
                        // The collapse ▼ and close-all ✕ next to the tabs
                        // add clutter (and close panels by accident).
                        .show_leaf_collapse_buttons(false)
                        .show_leaf_close_all_buttons(false)
                        .window_bounds(egui::Rect::EVERYTHING)
                        .show_inside(ui, self);
                });
            // Tabs torn off the main window become their own OS windows.
            self.adopt_torn_off(&mut dock, ctx);
            self.dock_state = Some(dock);
        }
    }

    fn show_toast(&mut self, ctx: &Context) {
        let Some((msg, at)) = &self.toast else { return };
        let age = at.elapsed().as_secs_f32();
        if age > 3.0 {
            self.toast = None;
            return;
        }
        let alpha = ((3.0 - age) / 0.4).clamp(0.0, 1.0);
        let msg = msg.clone();

        // Painted directly on a foreground layer: sized from the measured text,
        // so it never squeezes into a narrow column on its first frame.
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("toast"),
        ));
        let screen = ctx.screen_rect();
        let max_text_w = (screen.width() - 120.0).clamp(200.0, 560.0);
        let text_color = theme::TEXT.linear_multiply(alpha);
        let galley = painter.layout(msg, theme::font(13.5), text_color, max_text_w);

        let pad = egui::vec2(18.0, 11.0);
        let dot_w = 16.0;
        let size = galley.size() + egui::vec2(dot_w, 0.0) + pad * 2.0;
        // Sit just above the preview control bar so it never covers its buttons.
        let rect = egui::Align2::CENTER_BOTTOM
            .anchor_size(screen.center_bottom() - egui::vec2(0.0, 84.0), size);

        painter.rect(
            rect.translate(egui::vec2(0.0, 3.0)),
            12.0,
            egui::Color32::from_black_alpha((90.0 * alpha) as u8),
            egui::Stroke::NONE,
            egui::StrokeKind::Inside,
        );
        painter.rect(
            rect,
            12.0,
            theme::SURFACE_HI.linear_multiply(alpha),
            egui::Stroke::new(1.0, theme::BORDER_HI.linear_multiply(alpha)),
            egui::StrokeKind::Inside,
        );
        painter.circle_filled(
            egui::pos2(rect.left() + pad.x + 4.0, rect.center().y),
            4.0,
            theme::ACCENT.linear_multiply(alpha),
        );
        painter.galley(
            egui::pos2(rect.left() + pad.x + dot_w, rect.top() + pad.y),
            galley,
            text_color,
        );
    }
}

/// "Base", "Base 2", "Base 3", … — first one not in `existing`.
pub(crate) fn unique_name<'a>(
    base: &str,
    existing: impl Iterator<Item = &'a str> + Clone,
) -> String {
    if !existing.clone().any(|n| n == base) {
        return base.to_string();
    }
    (2..)
        .map(|i| format!("{base} {i}"))
        .find(|candidate| !existing.clone().any(|n| n == candidate))
        .unwrap_or_else(|| base.to_string())
}

impl eframe::App for ObsNextApp {
    /// Fully transparent clear: everything outside the rounded window
    /// background stays see-through.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.paint_window_background(ctx);
        if let Some(r) = ctx.input(|i| i.viewport().outer_rect) {
            self.window_rects.insert(floating::WinId::Main, r);
        }
        self.drop_target = self.next_drop_target.take();
        self.compositor.tick();
        self.sync_obs_transition();
        self.track_transition();
        self.sync_plugin_sources();
        self.sync_plugin_audio();
        self.remote_tick(ctx);
        self.hotkeys_tick(ctx);
        self.sync_monitoring();
        self.autosave_scenes(false);
        self.publish_plan();
        self.handle_ended_sessions();
        // ~30 fps keeps meters and timers smooth.
        ctx.request_repaint_after(Duration::from_millis(33));

        self.top_bar(ctx);
        self.window_frame(ctx);
        self.import_window(ctx);
        self.properties_window(ctx);
        self.transform_window(ctx);
        match self.view {
            View::Studio => self.studio_view(ctx),
            View::Settings => self.settings_view(ctx),
            View::Help => self.help_view(ctx),
        }
        self.show_toast(ctx);
        self.paint_drop_target(ctx, floating::WinId::Main);
        self.floating_windows(ctx);

        // Closing: save everything now (autosave runs every couple of seconds).
        if ctx.input(|i| i.viewport().close_requested()) {
            self.autosave_scenes(true);
            self.autosave_workspace();
            self.save_settings_quietly();
        }

        // Mixer: save after the change is finished (not on every drag frame).
        if self.mixer_dirty && !ctx.input(|i| i.pointer.any_down()) {
            self.mixer_dirty = false;
            self.save_settings_quietly();
        }

        // Profile name is edited in two places; save once the field loses focus.
        if self.profile_name != self.saved_profile_name && ctx.memory(|m| m.focused().is_none()) {
            self.saved_profile_name = self.profile_name.clone();
            self.save_settings_quietly();
        }
    }
}

impl TabViewer for ObsNextApp {
    type Tab = Panel;

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        tab.title().into()
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
        // One rounded border around the whole card (tab bar + body), like
        // the other panels; egui_dock only outlines the body.
        let body = ui.max_rect().expand(theme::DOCK_BODY_MARGIN);
        let card = egui::Rect::from_min_max(
            egui::pos2(body.left(), body.top() - theme::DOCK_TAB_BAR_HEIGHT),
            body.max,
        );
        ui.ctx().layer_painter(ui.layer_id()).rect_stroke(
            card,
            theme::DOCK_RADIUS,
            egui::Stroke::new(1.0, theme::BORDER),
            egui::StrokeKind::Inside,
        );
        match tab {
            Panel::Preview => self.preview_panel(ui),
            Panel::Scenes => self.scenes_panel(ui),
            Panel::Sources => self.sources_panel(ui),
            Panel::AudioMixer => self.mixer_panel(ui),
            Panel::Controls => self.controls_panel(ui),
            Panel::MultiOutput => self.outputs_panel(ui),
        }
    }

    fn closeable(&mut self, tab: &mut Self::Tab) -> bool {
        !matches!(tab, Panel::Preview)
    }

    /// Panels manage their own scrolling so footers stay pinned.
    fn scroll_bars(&self, _tab: &Self::Tab) -> [bool; 2] {
        [false, false]
    }

    /// Right-click on a tab.
    fn context_menu(
        &mut self,
        ui: &mut egui::Ui,
        tab: &mut Self::Tab,
        _surface: egui_dock::SurfaceIndex,
        _node: NodeIndex,
    ) {
        let at = floating::pointer_on_desktop(ui.ctx());
        if ui.button("Pop out to its own window").clicked() {
            self.tab_action = Some((tab.clone(), floating::TabAction::PopOut(at)));
            ui.close_menu();
        }
        if self.rendering_float.is_some() && ui.button("Dock to main window").clicked() {
            self.tab_action = Some((tab.clone(), floating::TabAction::DockMain));
            ui.close_menu();
        }
    }
}
