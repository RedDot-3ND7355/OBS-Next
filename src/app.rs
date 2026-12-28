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

mod automation;
mod backup;
mod splash;
mod canvas_edit;
mod chat;
mod chat_account;
mod chat_card;
mod edit;
mod emotes;
mod floating;
mod hotkeys;
mod import;
mod kick_account;
mod library;
mod mixer;
mod move_transition;
mod obs_outputs;
mod outputs;
mod persist;
mod preview;
mod projectors;
mod properties;
mod remote;
mod scenes;
mod settings;
mod sources;
mod stats;
mod support;
mod thumbs;
mod tools;
mod twitch_panels;
mod top_bar;
mod vertical;
mod video;
mod wizard;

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
pub use splash::{Launcher, SPLASH_SIZE};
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
    Stats,
    Chat,
    Vertical,
    TwitchStats,
    ActivityFeed,
    StreamInfo,
}

impl Panel {
    /// Panels the user can show / hide from the main menu.
    pub const DOCKABLE: [Panel; 11] = [
        Panel::Scenes,
        Panel::Sources,
        Panel::AudioMixer,
        Panel::MultiOutput,
        Panel::Controls,
        Panel::Stats,
        Panel::Chat,
        Panel::Vertical,
        Panel::TwitchStats,
        Panel::ActivityFeed,
        Panel::StreamInfo,
    ];

    fn title(&self) -> &'static str {
        match self {
            Panel::Preview => "Preview",
            Panel::Scenes => "Scenes",
            Panel::Sources => "Sources",
            Panel::AudioMixer => "Audio Mixer",
            Panel::Controls => "Controls",
            Panel::MultiOutput => "Outputs",
            Panel::Stats => "Stats",
            Panel::Chat => "Chat",
            Panel::Vertical => "Vertical",
            Panel::TwitchStats => "Twitch Stats",
            Panel::ActivityFeed => "Activity Feed",
            Panel::StreamInfo => "Stream Information",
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
    /// Sources in both scenes glide to their new place (native Move).
    Move,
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

/// A built-in stream that dropped and is being reconnected.
struct StreamRetry {
    /// Its outputs (one FFmpeg session can serve several).
    outputs: Vec<String>,
    /// Tries so far, and how many failed right away.
    attempt: u32,
    quick_fails: u32,
    /// It had been live for a while: drops are the network, not a bad key,
    /// so failing right away doesn't end the tries early.
    proven: bool,
    /// Next try (None: running again since `started`).
    due: Option<Instant>,
    started: Option<Instant>,
}

/// Settings → Stream → Reconnect (built-in streams; OBS encoders get the
/// same numbers through libobs).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ReconnectSettings {
    pub enabled: bool,
    /// Tries before giving up.
    pub max_tries: u32,
    /// Wait before the first try, s (doubles each time, up to 30 s).
    pub first_wait_s: u32,
}

impl Default for ReconnectSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_tries: 10,
            first_wait_s: 2,
        }
    }
}

/// Settings → Stream → Stream delay (OBS's Advanced → Stream Delay):
/// viewers see streams this many seconds late.
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub(crate) struct StreamDelaySettings {
    pub enabled: bool,
    pub seconds: u32,
}

impl StreamDelaySettings {
    /// Seconds in effect (0: off).
    pub fn effective(&self) -> u32 {
        if self.enabled {
            self.seconds.clamp(1, crate::core::stream_delay::MAX_SECONDS)
        } else {
            0
        }
    }
}

/// Longest wait between reconnect tries.
const STREAM_RETRY_MAX: Duration = Duration::from_secs(30);
/// Up this long again = the connection is back (tries start over).
const STREAM_STABLE: Duration = Duration::from_secs(60);
/// Ending sooner than this counts as failing right away.
const STREAM_QUICK_FAIL: Duration = Duration::from_secs(5);

/// A scene or group with filters, attached in the plugin host as a scene
/// feed (its image goes in, the filtered image comes back).
pub(crate) struct ContainerFx {
    id: u64,
    frame: Arc<Mutex<crate::core::capture::CapturedFrame>>,
    /// Size of its image (the scene canvas, or the group's own).
    size: (u32, u32),
    /// Filter ids it was attached with: another list (added, removed or
    /// reordered filters) means attaching it again.
    filter_ids: Vec<u64>,
    showing: bool,
}

/// A mixer channel with audio filters, attached in the plugin host as an
/// audio feed (its audio goes in, the filtered audio comes back).
pub(crate) struct AudioFx {
    id: u64,
    feed: Arc<crate::core::audio::ChannelFeed>,
    /// Filter ids it was attached with (another list: attach again).
    filter_ids: Vec<u64>,
}

/// An OBS transition in progress.
pub(crate) struct ObsTransitionRun {
    /// Number sent with the start command; only its end counts.
    run: u64,
    /// Generation of the scene feeds it started with: new feeds mean the
    /// plugin host restarted and this run is gone.
    feeds_gen: u64,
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
            TransitionKind::Fade | TransitionKind::Move | TransitionKind::Obs => {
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
    Automation,
    Chat,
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
    /// Installing VB-CABLE (Settings → Audio, a projector's Audio menu).
    vbcable: crate::core::vbcable::Shared,
    /// Mixer changed since last save (saved once the mouse is released).
    mixer_dirty: bool,
    profile_name: String,
    /// Active scene collection (collections/<name>.json).
    collection_name: String,
    /// Scene thumbnails saved last run (see app/thumbs.rs).
    saved_thumbs: thumbs::SavedThumbs,
    lib_edit: library::LibEdit,
    /// Last profile name written to disk (to save edits once typing is done).
    saved_profile_name: String,
    selected_source: Option<usize>,
    studio_mode: bool,
    /// Scene transition used when Program changes (persisted).
    transition: TransitionSettings,
    /// The OBS transition to use when `transition.kind` is `Obs`.
    obs_transition: Option<ObsTransitionDef>,
    /// Other OBS transitions set up before (kept with their settings, so
    /// switching type and back doesn't lose e.g. the stinger file).
    obs_transition_stash: Vec<ObsTransitionDef>,
    obs_tr: Option<ObsTransitionSource>,
    obs_tr_run: Option<ObsTransitionRun>,
    /// Scenes and groups with filters, by container key ("scene:Name" /
    /// "group:Name").
    container_fx: std::collections::HashMap<String, ContainerFx>,
    /// Mixer channels with audio filters, by key ("audio:Name").
    audio_fx: std::collections::HashMap<String, AudioFx>,
    /// Groups whose sources are listed under them in the Sources panel.
    expanded_groups: std::collections::HashSet<String>,
    /// Interacting with a source on the canvas (browser: click and type).
    interact: Option<canvas_edit::Interact>,
    /// Outputs with OBS's encoders, run in the plugin host.
    obs_pipeline: Option<obs_outputs::ObsPipeline>,
    /// Properties sheet of the OBS transition (Settings → Video).
    tr_props_window: Option<properties::PropsWindow>,
    /// Settings of an output's OBS encoder (Settings → Output).
    enc_props_window: Option<properties::EncoderPropsWindow>,
    /// OBS transition settings edited but not written to settings.json yet.
    tr_settings_dirty: Option<Instant>,
    /// The plugin list was checked at startup (scanned in the background
    /// when there's no up-to-date saved list).
    startup_scan: bool,
    /// When the last UI frame started (frame cap, see `update`).
    last_frame: Option<Instant>,
    /// The canvas frame count at the last UI frame (a new one skips the cap).
    canvas_seen: u64,
    /// Refresh rate of the monitor the main window is on (UI frame cap),
    /// checked about once a second.
    refresh_hz: f64,
    refresh_checked: Option<Instant>,
    /// Minimized with no projector or floating panel open: nothing on
    /// screen, so the UI only ticks (10 times a second) and draws nothing.
    window_hidden: bool,
    /// A live canvas (preview, projector, vertical canvas) was drawn this
    /// frame. Without one, canvas frames don't make the UI repaint: the
    /// window redraws only for input and its own timer.
    canvas_shown: std::cell::Cell<bool>,
    /// Settings → Video edits not applied yet.
    video_draft: Option<crate::core::video::VideoSettings>,
    /// Program scene last frame (by name: indexes shift when scenes move).
    last_program: Option<String>,
    /// Transition in progress: outgoing scene + start time.
    transition_from: Option<(String, Instant)>,
    /// scenes.json as last written, and when we last checked for changes.
    scenes_saved: String,
    /// Background collection saves: (collection file, text written).
    scenes_saves: (
        std::sync::mpsc::Sender<SceneSaveResult>,
        std::sync::mpsc::Receiver<SceneSaveResult>,
    ),
    scenes_save_running: bool,
    scenes_checked: Instant,
    /// Input since the last scene autosave check (see `autosave_scenes`).
    scenes_activity: bool,
    /// Last check that ran without input (remote control, automation).
    scenes_idle_checked: Instant,
    /// Move/resize in progress on the edit canvas.
    canvas_drag: Option<canvas_edit::Drag>,
    /// A source inside the selected group, edited on its own: (group, index).
    selected_child: Option<(String, usize)>,
    /// Dragging that source (in the group's space).
    child_drag: Option<canvas_edit::Drag>,
    /// Source whose Edit Transform window is open.
    transform_edit: Option<u64>,
    preview_scene: Option<usize>,
    virtual_cam: bool,
    stream_started: Option<Instant>,
    record_started: Option<Instant>,
    /// Replay buffer running since.
    replay_started: Option<Instant>,
    /// A stream key couldn't go to Credential Manager (told once).
    key_store_warned: bool,
    /// Built-in streams that dropped, waiting to reconnect (by their
    /// outputs' names).
    stream_retries: Vec<StreamRetry>,
    /// Dropped-frame check: last look (time, sent, dropped) and last warning.
    drop_check: (Instant, u64, u64),
    drop_warned: Option<Instant>,
    /// Recording paused since, and time spent paused before that.
    record_paused_at: Option<Instant>,
    record_paused_total: Duration,
    /// When recording began (files made since then get MP4 copies).
    record_since: std::time::SystemTime,
    /// Where the last replay was saved (file, or folder for OBS encoders),
    /// and how many were saved (for remote-control events).
    last_replay: Option<String>,
    replays_saved: u64,
    /// When the recording was last split, until remote control has sent
    /// `RecordFileChanged` for the new file (once it exists).
    record_split_at: Option<std::time::SystemTime>,
    show_safe_areas: bool,

    // --- Settings → Output (edited as a draft, applied on Save) ---
    outputs_draft: Vec<Output>,
    draft_dirty: bool,
    expanded_output: Option<usize>,
    reveal_key: Option<usize>,
    show_encoder_help: bool,

    // --- Import ---
    show_import_dialog: bool,
    /// Settings → General → Backup.
    backup_ui: backup::BackupUi,
    /// Crash prompt, log viewer, updates.
    support: support::Support,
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
    /// Where a dragged tab is over that window (desktop points).
    next_drop_point: Option<egui::Pos2>,
    drop_point: Option<egui::Pos2>,
    /// The tab under the mouse press / being dragged, and its window
    /// (from egui_dock's tab buttons).
    tab_grab: Option<(floating::WinId, Panel)>,
    /// Each window's content area origin on the desktop (points).
    window_origins: std::collections::HashMap<floating::WinId, egui::Pos2>,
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
    /// Where monitoring plays (None: default output), and the device the
    /// running monitor was started on.
    monitoring_device: Option<String>,
    monitor_on: Option<Option<String>>,
    /// Advanced Audio Properties window open.
    audio_props_open: bool,
    /// Stream reconnect settings (Settings → Stream).
    reconnect: ReconnectSettings,
    /// Stream delay settings (Settings → Stream).
    stream_delay: StreamDelaySettings,
    /// Settings → Audio → Sample rate for streams and recordings (Hz).
    sample_rate: u32,

    /// Undo / redo history of scene and source edits.
    undo: edit::UndoState,
    /// Copied source / transform / filters.
    clip: edit::Clipboard,
    /// Open projector windows.
    projectors: Vec<projectors::Projector>,
    /// T-bar position while pulled (Studio Mode), and the Program scene
    /// before it was pulled.
    tbar: Option<f32>,
    tbar_from: Option<usize>,
    /// The running transition is a quick fade of this length.
    quick_fade: Option<Duration>,
    /// First-run setup (shown when there were no saved settings).
    wizard: Option<wizard::Wizard>,
    /// PCI vendor of the GPU (picks the encoder in the setup).
    gpu_vendor: Option<u32>,
    /// Keep every scene's sources loaded while off screen (Settings →
    /// Advanced).
    keep_all_loaded: bool,
    /// Vertical canvas (9:16): settings, its scene, its outputs.
    vertical: vertical::VerticalState,
    /// Chat panel: connections, messages and the look.
    chat: chat::ChatState,
    /// Twitch sign-in (sending and moderating from the Chat panel).
    twitch: chat_account::TwitchAccount,
    /// Twitch Stats / Activity Feed / Stream Information.
    dash: twitch_panels::Dash,
    kick: kick_account::KickAccount,
    twitch_lookup_pending: bool,
    /// Scenes being recorded on their own right now (ISO).
    iso_running: Vec<String>,
    /// Scenes, groups and sources drawn on their own (a canvas each, by
    /// key): remote screenshots of what isn't on Program / Preview.
    solo: Vec<(String, Solo)>,
    /// Screenshots of one scene / source asked for in the UI.
    ui_shots: Vec<tools::UiShot>,
    /// Automation rules (Settings → Automation).
    automation: automation::Automation,
    /// CPU sampling for the Stats panel.
    cpu: stats::CpuSample,
    /// Benchmark running (Stats panel), and the last one's summary file
    /// and text.
    bench: Option<stats::Bench>,
    bench_last: Option<(PathBuf, String)>,

    // --- Global hotkeys ---
    hotkeys: hotkeys::Hotkeys,

    // --- Remote control (obs-websocket v5) ---
    remote: remote::Remote,

    // --- Plugins ---
    plugin_host: PluginHost,
    /// OBS install to load libobs + plugins from (None = auto-detect).
    obs_dir_override: Option<PathBuf>,
    /// Last `obs_dir` answer: (when, override it was for, result).
    obs_dir_cache: std::cell::RefCell<Option<(Instant, Option<PathBuf>, Option<PathBuf>)>>,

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
    #[allow(dead_code)]
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::setup(&cc.egui_ctx);
        top_bar::round_window_corners(cc);
        Self::build(&cc.egui_ctx, cc.wgpu_render_state.as_ref())
    }

    /// Everything the app loads at startup (settings, profile, scenes,
    /// engine). The splash (`splash::Launcher`) shows while it runs.
    pub(crate) fn build(
        ctx: &egui::Context,
        render_state: Option<&eframe::egui_wgpu::RenderState>,
    ) -> Self {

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
            vbcable: Default::default(),
            mixer_dirty: false,
            profile_name: "Streaming".into(),
            collection_name: "Default".into(),
            saved_thumbs: thumbs::SavedThumbs::default(),
            lib_edit: library::LibEdit::default(),
            saved_profile_name: "Streaming".into(),
            selected_source: None,
            studio_mode: false,
            transition: TransitionSettings::default(),
            video_draft: None,
            obs_transition: None,
            obs_transition_stash: Vec::new(),
            obs_tr: None,
            tr_props_window: None,
            enc_props_window: None,
            tr_settings_dirty: None,
            startup_scan: false,
            last_frame: None,
            canvas_seen: 0,
            refresh_hz: 60.0,
            refresh_checked: None,
            window_hidden: false,
            canvas_shown: std::cell::Cell::new(false),
            obs_tr_run: None,
            container_fx: std::collections::HashMap::new(),
            audio_fx: std::collections::HashMap::new(),
            expanded_groups: std::collections::HashSet::new(),
            interact: None,
            obs_pipeline: None,
            last_program: None,
            transition_from: None,
            scenes_saved: String::new(),
            scenes_saves: std::sync::mpsc::channel(),
            scenes_save_running: false,
            scenes_checked: Instant::now(),
            scenes_activity: false,
            scenes_idle_checked: Instant::now(),
            canvas_drag: None,
            selected_child: None,
            child_drag: None,
            transform_edit: None,
            preview_scene: None,
            virtual_cam: false,
            stream_started: None,
            record_started: None,
            replay_started: None,
            key_store_warned: false,
            stream_retries: Vec::new(),
            drop_check: (Instant::now(), 0, 0),
            drop_warned: None,
            record_paused_at: None,
            record_paused_total: Duration::ZERO,
            record_since: std::time::SystemTime::now(),
            last_replay: None,
            replays_saved: 0,
            record_split_at: None,
            show_safe_areas: false,
            draft_dirty: false,
            expanded_output: None,
            reveal_key: None,
            show_encoder_help: false,
            show_import_dialog: false,
            backup_ui: backup::BackupUi::default(),
            support: support::Support::new(),
            import: ImportState::default(),
            props_window: None,
            floating: Vec::new(),
            rendering_float: None,
            window_rects: Default::default(),
            tab_press: Default::default(),
            tab_dragging: Default::default(),
            next_drop_target: None,
            drop_target: None,
            next_drop_point: None,
            drop_point: None,
            tab_grab: None,
            window_origins: Default::default(),
            tab_action: None,
            canvas_menu_at: None,
            next_float_id: 0,
            workspace_saved: String::new(),
            undo: Default::default(),
            clip: Default::default(),
            projectors: Vec::new(),
            tbar: None,
            tbar_from: None,
            quick_fade: None,
            wizard: None,
            gpu_vendor: render_state.map(|rs| rs.adapter.get_info().vendor),
            cpu: Default::default(),
            bench: None,
            bench_last: None,
            automation: Default::default(),
            iso_running: Vec::new(),
            solo: Vec::new(),
            ui_shots: Vec::new(),
            chat: Default::default(),
            vertical: Default::default(),
            keep_all_loaded: false,
            twitch: Default::default(),
            dash: Default::default(),
            kick: Default::default(),
            twitch_lookup_pending: false,
            hotkeys: hotkeys::Hotkeys::default(),
            monitor: None,
            monitoring_device: None,
            monitor_on: None,
            audio_props_open: false,
            reconnect: ReconnectSettings::default(),
            stream_delay: StreamDelaySettings::default(),
            sample_rate: crate::core::audio_bus::SAMPLE_RATE,
            remote: remote::Remote::default(),
            plugin_host: PluginHost::default(),
            obs_dir_override: None,
            obs_dir_cache: std::cell::RefCell::new(None),
            rename_buf: String::new(),
            toast: None,
            clock: Instant::now(),
            engine: render_state.map(|rs| Engine::new(rs, ctx.clone())),
        };
        app.refresh_layouts();
        if !persist::settings_path().exists() {
            app.wizard = Some(wizard::Wizard::new());
        }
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

    /// Saved panel layouts: in the config folder (an installed app can't
    /// write next to itself). The first time, the layouts shipped next to
    /// the app (or in the folder it runs from) are copied in.
    fn layouts_dir() -> PathBuf {
        let dir = crate::app_config_dir().join("layouts");
        if !dir.exists() && fs::create_dir_all(&dir).is_ok() {
            let shipped = std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|p| p.join("layouts")))
                .into_iter()
                .chain(std::iter::once(PathBuf::from("layouts")));
            for from in shipped {
                for e in fs::read_dir(&from).into_iter().flatten().flatten() {
                    let p = e.path();
                    if p.extension().is_some_and(|x| x == "json") {
                        if let Some(name) = p.file_name() {
                            if !dir.join(name).exists() {
                                let _ = fs::copy(&p, dir.join(name));
                            }
                        }
                    }
                }
            }
        }
        dir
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
        // Scenes / groups with filters met while planning (drawn offscreen
        // for the plugin host first).
        let fx = std::cell::RefCell::new(Vec::new());
        let items = |idx: Option<usize>| -> Vec<PlanItem> {
            let mut out = Vec::new();
            if let Some(scene) = idx.and_then(|i| self.compositor.scenes.get(i)) {
                let key = format!("scene:{}", scene.name);
                let mut visiting = vec![key.clone()];
                // A scene with filters: its filtered image, fit to the canvas.
                match self.plan_filtered(&key, scene, &mut visiting, time, &fx) {
                    Some((id, frame)) => out.push(PlanItem {
                        id,
                        frame,
                        transform: None,
                        keep_alpha: true,
                        fx: Default::default(),
                        parents: Vec::new(),
                        blend: Default::default(),
                        scale: Default::default(),
                    }),
                    None => {
                        self.plan_scene(scene, &mut Vec::new(), &mut visiting, time, &fx, &mut out)
                    }
                }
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
                            scale: Default::default(),
                        }),
                    }
                })
            }
            _ => None,
        };
        // Nothing uses the main canvas while a vertical scene is edited:
        // it draws nothing and its scene unloads (see `main_idle`).
        let main_idle = self.main_idle();
        let mut program_items = if main_idle {
            Vec::new()
        } else {
            items(self.compositor.program_scene)
        };
        let transition = match (&self.transition_from, from_idx, &obs_transition) {
            (Some((_, start)), Some(idx), None) => {
                let mut from = items(Some(idx));
                // Move (not quick fades): matched sources glide, the rest
                // fade; the unmatched old ones go to the fade-out overlay.
                if self.transition.kind == TransitionKind::Move && self.quick_fade.is_none() {
                    let d = self.transition_duration().as_secs_f32();
                    let p = self.tbar.unwrap_or_else(|| {
                        if d <= 0.0 {
                            1.0
                        } else {
                            start.elapsed().as_secs_f32() / d
                        }
                    });
                    let names = |i: Option<usize>| -> std::collections::HashMap<u64, String> {
                        i.and_then(|i| self.compositor.scenes.get(i))
                            .map(|s| {
                                s.items
                                    .iter()
                                    .map(|it| (it.source.id, it.source.name.clone()))
                                    .collect()
                            })
                            .unwrap_or_default()
                    };
                    from = move_transition::apply(
                        from,
                        &names(Some(idx)),
                        &mut program_items,
                        &names(self.compositor.program_scene),
                        p,
                    );
                }
                Some(crate::core::gpu::TransitionPlan {
                    from,
                    start: *start,
                    duration: self.transition_duration(),
                    manual: self.tbar,
                })
            }
            _ => None,
        };
        let name = |idx: Option<usize>| {
            idx.and_then(|i| self.compositor.scenes.get(i))
                .map(|s| s.name.clone())
        };
        let program_scene = name(self.compositor.program_scene).filter(|_| !main_idle);
        let preview_scene = name(self.preview_scene)
            .filter(|_| self.studio_mode && !main_idle && !self.window_hidden);
        // Thumbnails: the last frame each scene showed on Program / Preview.
        let on_screen: Vec<&str> = [&program_scene, &preview_scene]
            .into_iter()
            .flatten()
            .map(|s| s.as_str())
            .collect();
        let scenes: Vec<&str> = self
            .compositor
            .scenes
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        engine.sync_thumbnails(&on_screen, &scenes);
        let iso = self
            .iso_running
            .iter()
            .filter_map(|name| {
                let i = self
                    .compositor
                    .scenes
                    .iter()
                    .position(|s| &s.name == name)?;
                Some(crate::core::gpu::IsoPlan {
                    key: name.clone(),
                    items: items(Some(i)),
                    canvas: crate::core::video::canvas(),
                    out: crate::core::video::output(),
                    encode: true,
                    preview: false,
                    transparent: false,
                })
            })
            .collect::<Vec<_>>();
        let mut iso = iso;
        // The vertical canvas: always drawn (its panel shows it), encoded
        // while a vertical output runs.
        if self.vertical.settings.enabled {
            if let Some(i) = self.vertical_scene_index() {
                let size = self.vertical.settings.size();
                iso.push(crate::core::gpu::IsoPlan {
                    key: vertical::KEY.into(),
                    items: self.vertical_plan_items(i, &items, &fx),
                    canvas: size,
                    out: size,
                    encode: !self.vertical.running.is_empty(),
                    preview: true,
                    transparent: false,
                });
            }
        }
        for (key, what) in &self.solo {
            if let Some(p) = self.solo_plan(key, what, &items, time, &fx) {
                iso.push(p);
            }
        }
        // Single scene / source projectors: shown live.
        for (key, what) in self.projector_solos() {
            if let Some(mut p) = self.solo_plan(&key, &what, &items, time, &fx) {
                p.preview = true;
                iso.push(p);
            }
        }
        engine.set_plan(RenderPlan {
            iso,
            program: program_items,
            // Nobody sees Preview while minimized: don't draw it.
            preview: (self.studio_mode && !main_idle && !self.window_hidden)
                .then(|| items(self.preview_scene)),
            transition,
            obs_transition,
            program_scene,
            preview_scene,
            containers: fx.take(),
            program_feed: self.program_feed(),
        });
        engine.set_audio_feeds(self.mixer.feeds());
    }

    /// A live canvas to draw (the UI then repaints with every canvas frame).
    fn canvas_texture(&self, canvas: Canvas) -> Option<egui::TextureId> {
        self.canvas_shown.set(true);
        self.canvas_texture_quiet(canvas)
    }

    /// The same, for small pictures that needn't move at the canvas rate
    /// (scene cards): they refresh with the UI's own timer.
    fn canvas_texture_quiet(&self, canvas: Canvas) -> Option<egui::TextureId> {
        self.engine.as_ref().and_then(|e| e.output(canvas))
    }

    /// A scene's last-seen frame (scenes not on screen right now).
    fn scene_thumbnail(&self, scene: &str) -> Option<egui::TextureId> {
        self.engine.as_ref().and_then(|e| e.thumbnail(scene))
    }

    fn dropped_frames(&self) -> u64 {
        self.engine
            .as_ref()
            .map(|e| e.encoders().dropped_frames())
            .unwrap_or(0)
    }

    /// OBS install used for plugins: the user's choice, else auto-detected.
    fn obs_dir(&self) -> Option<PathBuf> {
        // Finding the install checks several folders on disk, and this is
        // asked many times per frame: look again only every few seconds
        // (or right away when the chosen folder changes).
        if let Ok(cache) = self.obs_dir_cache.try_borrow() {
            if let Some((at, over, dir)) = cache.as_ref() {
                if *over == self.obs_dir_override && at.elapsed() < Duration::from_secs(5) {
                    return dir.clone();
                }
            }
        }
        let dir = self
            .obs_dir_override
            .as_deref()
            .and_then(crate::core::plugin_host::resolve_obs_dir)
            .or_else(crate::core::plugin_host::find_obs_install);
        if let Ok(mut cache) = self.obs_dir_cache.try_borrow_mut() {
            *cache = Some((Instant::now(), self.obs_dir_override.clone(), dir.clone()));
        }
        dir
    }

    /// Visible items of a scene, bottom to top, expanding nested scenes and
    /// groups (with their transforms composed). `visiting` stops loops.
    #[allow(clippy::type_complexity)]
    fn plan_scene(
        &self,
        scene: &Scene,
        parents: &mut Vec<(crate::core::transform::Transform, (u32, u32))>,
        visiting: &mut Vec<String>,
        time: f32,
        fx: &std::cell::RefCell<Vec<crate::core::gpu::ContainerPlan>>,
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
                // Fitted (no transform yet): fit the scene it's in, which may
                // be a vertical one, not the main canvas.
                let (cw, ch) = scene.canvas();
                let t = it.transform.unwrap_or_else(|| {
                    crate::core::transform::fit_transform_in(size.0, size.1, cw as f32, ch as f32)
                });
                visiting.push(key.clone());
                // With filters: one image, filtered in the plugin host.
                match self.plan_filtered(&key, inner, visiting, time, fx) {
                    Some((id, frame)) => out.push(PlanItem {
                        id,
                        frame,
                        transform: Some(t),
                        keep_alpha: true,
                        fx: Default::default(),
                        parents: parents.clone(),
                        blend: it.blend,
                        scale: it.scale_filter,
                    }),
                    None => {
                        parents.insert(0, (t, size));
                        self.plan_scene(inner, parents, visiting, time, fx, out);
                        parents.remove(0);
                    }
                }
                visiting.pop();
                continue;
            }
            if let Some(frame) = &it.source.latest_pixels {
                // A window capture with filters: OBS Next's own capture goes
                // through the filters (copied into its feed), and the
                // filtered image is drawn.
                let filtered = it.source.window_fx_frames().and_then(|(id, raw, out, size)| {
                    let feed = crate::core::plugin_runtime::feed_texture(id)?;
                    if !fx.borrow().iter().any(|p| p.id == id) {
                        let (cw, ch) = crate::core::video::canvas();
                        let fill = crate::core::transform::Transform {
                            scale: [
                                cw as f32 / size.0.max(1) as f32,
                                ch as f32 / size.1.max(1) as f32,
                            ],
                            ..Default::default()
                        };
                        fx.borrow_mut().push(crate::core::gpu::ContainerPlan {
                            id,
                            items: vec![PlanItem {
                                id: id + 1,
                                frame: raw,
                                transform: Some(Default::default()),
                                keep_alpha: false,
                                fx: Default::default(),
                                parents: vec![(fill, size)],
                                blend: Default::default(),
                                scale: Default::default(),
                            }],
                            size,
                            feed,
                        });
                    }
                    Some((id, out))
                });
                let (item_id, frame) = match &filtered {
                    Some((id, out)) => (*id, out),
                    None => (it.source.id, frame),
                };
                // Fitted items inside a group / nested scene, or on a vertical
                // scene: fit that one's canvas (the compositor's own default
                // is the main canvas).
                let transform = it.transform.or_else(|| {
                    if parents.is_empty() && scene.size.is_none() {
                        return None;
                    }
                    let (w, h) = frame
                        .try_lock()
                        .ok()
                        .filter(|f| f.width > 0 && f.height > 0)
                        .map(|f| (f.width, f.height))
                        .or_else(|| it.source.last_frame.as_ref().map(|f| (f.width, f.height)))?;
                    let (cw, ch) = scene.canvas();
                    Some(crate::core::transform::fit_transform_in(
                        w, h, cw as f32, ch as f32,
                    ))
                });
                out.push(PlanItem {
                    id: item_id,
                    frame: frame.clone(),
                    transform,
                    keep_alpha: it.source.is_plugin()
                        || matches!(
                            it.source.kind,
                            CaptureKind::InputOverlay { .. }
                                | CaptureKind::Chat { .. }
                                | CaptureKind::Widget { .. }
                        ),
                    // Native sources: GPU filters in the compositor.
                    fx: match (&it.source.obs_origin, it.source.is_plugin()) {
                        (Some(o), false) => crate::core::native_filters::params(&o.filters, time),
                        _ => Default::default(),
                    },
                    parents: parents.clone(),
                    blend: it.blend,
                    scale: it.scale_filter,
                });
            }
        }
    }

    /// A scene, group or source drawn on its own canvas: a scene at its
    /// canvas size, like Program; a group at its own size; a source at its
    /// frame's size, keeping its alpha. `None`: it's gone, or a source with
    /// no picture yet.
    fn solo_plan(
        &self,
        key: &str,
        what: &Solo,
        items: &dyn Fn(Option<usize>) -> Vec<PlanItem>,
        time: f32,
        fx: &std::cell::RefCell<Vec<crate::core::gpu::ContainerPlan>>,
    ) -> Option<crate::core::gpu::IsoPlan> {
        // Draws `size` pixels 1:1 onto a canvas of `size` (the compositor
        // places items in main-canvas units).
        let fill = |size: (u32, u32)| {
            let (cw, ch) = crate::core::video::canvas();
            crate::core::transform::Transform {
                scale: [
                    cw as f32 / size.0.max(1) as f32,
                    ch as f32 / size.1.max(1) as f32,
                ],
                ..Default::default()
            }
        };
        let plan = |items: Vec<PlanItem>, size: (u32, u32), transparent: bool| {
            crate::core::gpu::IsoPlan {
                key: key.to_string(),
                items,
                canvas: size,
                out: size,
                encode: false,
                preview: false,
                transparent,
            }
        };
        match what {
            Solo::Scene(name) => {
                let i = self.compositor.scenes.iter().position(|s| &s.name == name)?;
                let size = self.compositor.scenes[i].canvas();
                let mut list = items(Some(i));
                // A vertical scene: its own size, not the main canvas's.
                if size != crate::core::video::canvas() {
                    for it in &mut list {
                        it.parents.push((fill(size), size));
                    }
                }
                Some(plan(list, even(size), false))
            }
            Solo::Group(name) => {
                let g = self.compositor.groups.iter().find(|g| &g.name == name)?;
                let size = g.canvas();
                let mut parents = vec![(fill(size), size)];
                let mut visiting = vec![format!("group:{name}")];
                let mut list = Vec::new();
                self.plan_scene(g, &mut parents, &mut visiting, time, fx, &mut list);
                Some(plan(list, even(size), true))
            }
            Solo::Source(id) => {
                let src = self
                    .compositor
                    .scenes
                    .iter()
                    .chain(self.compositor.groups.iter())
                    .flat_map(|s| s.items.iter())
                    .map(|it| &it.source)
                    .find(|s| s.id == *id)?;
                let frame = src.latest_pixels.clone()?;
                let size = frame
                    .try_lock()
                    .ok()
                    .map(|f| (f.width, f.height))
                    .filter(|&(w, h)| w > 0 && h > 0)
                    .or_else(|| src.last_frame.as_ref().map(|f| (f.width, f.height)))
                    .filter(|&(w, h)| w > 0 && h > 0)?;
                let size = even(size);
                let item = PlanItem {
                    id: src.id,
                    frame,
                    transform: Some(Default::default()),
                    keep_alpha: true,
                    fx: match (&src.obs_origin, src.is_plugin()) {
                        (Some(o), false) => crate::core::native_filters::params(&o.filters, time),
                        _ => Default::default(),
                    },
                    parents: vec![(fill(size), size)],
                    blend: Default::default(),
                    scale: Default::default(),
                };
                Some(plan(vec![item], size, true))
            }
        }
    }

    /// A scene or group with filters: plan its image for the plugin host
    /// (once per frame) and return its filtered frame, once the host sends
    /// one. `None`: draw it as is (no enabled filters, host not ready).
    fn plan_filtered(
        &self,
        key: &str,
        inner: &Scene,
        visiting: &mut Vec<String>,
        time: f32,
        fx: &std::cell::RefCell<Vec<crate::core::gpu::ContainerPlan>>,
    ) -> Option<(u64, Arc<Mutex<crate::core::capture::CapturedFrame>>)> {
        if !inner.has_enabled_filters() {
            return None;
        }
        let c = self.container_fx.get(key)?;
        let feed = crate::core::plugin_runtime::feed_texture(c.id)?;
        let planned = fx.borrow().iter().any(|p| p.id == c.id);
        if !planned {
            // Its items in its own space: a group that isn't canvas-sized is
            // stretched over the canvas's clip space (= its whole image).
            let (cw, ch) = crate::core::video::canvas();
            let mut parents = Vec::new();
            if c.size != (cw, ch) {
                parents.push((
                    crate::core::transform::Transform {
                        scale: [
                            cw as f32 / c.size.0.max(1) as f32,
                            ch as f32 / c.size.1.max(1) as f32,
                        ],
                        ..Default::default()
                    },
                    c.size,
                ));
            }
            let mut items = Vec::new();
            self.plan_scene(inner, &mut parents, visiting, time, fx, &mut items);
            fx.borrow_mut().push(crate::core::gpu::ContainerPlan {
                id: c.id,
                items,
                size: c.size,
                feed,
            });
        }
        let ready = c.frame.lock().map(|f| f.shared.is_some()).unwrap_or(false);
        ready.then(|| (c.id, c.frame.clone()))
    }

    /// Keep scenes and groups that have filters attached in the plugin host
    /// (rendering only while on screen); attach again when their filter
    /// list or size changes.
    fn sync_container_fx(&mut self) {
        use crate::core::plugin_runtime;
        let on_air = self.on_air_containers();
        let plugins = self.obs_dir().is_some();
        // (key, name, size, filters, showing)
        let mut wanted = Vec::new();
        let containers = self
            .compositor
            .scenes
            .iter()
            .map(|s| (format!("scene:{}", s.name), s))
            .chain(
                self.compositor
                    .groups
                    .iter()
                    .map(|g| (format!("group:{}", g.name), g)),
            );
        for (key, c) in containers {
            if !plugins || c.filters.is_empty() {
                continue;
            }
            let (w, h) = c.canvas();
            let size = (w.clamp(1, 8192), h.clamp(1, 8192));
            let showing = on_air.contains(&key) && c.has_enabled_filters();
            wanted.push((key, c.name.clone(), size, c.filters.clone(), showing));
        }
        let mut keep = std::collections::HashSet::new();
        for (key, name, size, filters, showing) in wanted {
            let ids: Vec<u64> = filters.iter().map(|f| f.id).collect();
            keep.insert(key.clone());
            if let Some(c) = self.container_fx.get_mut(&key) {
                if c.size == size && c.filter_ids == ids {
                    if c.showing != showing {
                        c.showing = showing;
                        plugin_runtime::set_showing(c.id, showing);
                    }
                    continue;
                }
            }
            // New, or other filters / size: a fresh feed (attached before the
            // old one goes, so the plugin host keeps running).
            static NEXT_ID: std::sync::atomic::AtomicU64 =
                std::sync::atomic::AtomicU64::new(1 << 61);
            let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let frame = plugin_runtime::attach_feed(
                id,
                &name,
                size,
                showing,
                filters.iter().map(|f| f.spec()).collect(),
            );
            let old = self.container_fx.insert(
                key,
                ContainerFx {
                    id,
                    frame,
                    size,
                    filter_ids: ids,
                    showing,
                },
            );
            if let Some(old) = old {
                plugin_runtime::detach(old.id);
            }
        }
        let gone: Vec<String> = self
            .container_fx
            .keys()
            .filter(|k| !keep.contains(*k))
            .cloned()
            .collect();
        for k in gone {
            if let Some(c) = self.container_fx.remove(&k) {
                plugin_runtime::detach(c.id);
            }
        }
    }

    /// Mixer channels (mics, desktop audio) with OBS audio filters: keep
    /// their audio feeds attached in the plugin host, and route the audio
    /// through them while a filter is enabled.
    fn sync_audio_fx(&mut self) {
        use crate::core::audio::{clear_fx, set_fx, AudioDevice};
        use crate::core::plugin_runtime;
        use std::sync::atomic::Ordering;
        let plugins = self.obs_dir().is_some();
        // (key, name, filters, feed, any filter enabled)
        let mut wanted = Vec::new();
        for s in &self.mixer.sources {
            let device = !matches!(s.device, AudioDevice::None | AudioDevice::Plugin(_));
            if !plugins || !device || s.filters.is_empty() {
                continue;
            }
            let enabled = s.filters.iter().any(|f| f.enabled);
            wanted.push((
                format!("audio:{}", s.name),
                s.name.clone(),
                s.filters.clone(),
                s.feed.clone(),
                enabled,
            ));
        }
        let mut keep = std::collections::HashSet::new();
        for (key, name, filters, feed, enabled) in wanted {
            keep.insert(key.clone());
            let ids: Vec<u64> = filters.iter().map(|f| f.id).collect();
            let same = self
                .audio_fx
                .get(&key)
                .is_some_and(|a| a.filter_ids == ids && Arc::ptr_eq(&a.feed, &feed));
            if !same {
                static NEXT_ID: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(1 << 60);
                let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                plugin_runtime::attach_audio(id, &name, filters.iter().map(|f| f.spec()).collect());
                let old = self.audio_fx.insert(
                    key.clone(),
                    AudioFx {
                        id,
                        feed: feed.clone(),
                        filter_ids: ids,
                    },
                );
                if let Some(old) = old {
                    clear_fx(&old.feed, old.id);
                    plugin_runtime::detach(old.id);
                }
            }
            // Through the filters only while one of them is on.
            if let Some(a) = self.audio_fx.get(&key) {
                let want = if enabled { a.id } else { 0 };
                if feed.fx_id.load(Ordering::Relaxed) != want {
                    if enabled {
                        set_fx(&feed, Some(a.id));
                    } else {
                        clear_fx(&feed, a.id);
                    }
                }
            }
        }
        let gone: Vec<String> = self
            .audio_fx
            .keys()
            .filter(|k| !keep.contains(*k))
            .cloned()
            .collect();
        for k in gone {
            if let Some(a) = self.audio_fx.remove(&k) {
                clear_fx(&a.feed, a.id);
                plugin_runtime::detach(a.id);
            }
        }
    }

    /// Scenes and groups shown on screen right now (Program, Preview in
    /// Studio Mode, a fading-out scene, and everything nested in them).
    fn on_air_containers(&self) -> std::collections::HashSet<String> {
        let mut on_air = std::collections::HashSet::new();
        let mut stack: Vec<String> = Vec::new();
        // Program / Preview, unless nothing needs the main canvas.
        let main_idle = self.main_idle();
        let program = self.compositor.program_scene.filter(|_| !main_idle);
        let preview = if self.studio_mode && !main_idle {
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
        // Scenes recorded on their own (ISO) render while recording.
        for name in &self.iso_running {
            stack.push(format!("scene:{name}"));
        }
        // The vertical canvas's scene.
        if self.vertical.settings.enabled {
            if let Some(n) = &self.vertical.program {
                stack.push(format!("scene:{n}"));
            }
            // The one it's transitioning from, until the change is done.
            if let Some((n, _)) = &self.vertical.from {
                stack.push(format!("scene:{n}"));
            }
        }
        self.reachable_containers(stack, &mut on_air);
        on_air
    }

    /// `stack`'s scenes / groups and every one nested in them (visible
    /// items), added to `out` as "scene:…" / "group:…".
    fn reachable_containers(
        &self,
        mut stack: Vec<String>,
        out: &mut std::collections::HashSet<String>,
    ) {
        use crate::core::capture::CaptureKind;
        while let Some(key) = stack.pop() {
            if !out.insert(key.clone()) {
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
    }

    /// Drawn on their own for a screenshot (`solo`): the scenes / groups
    /// (with what's nested in them) and the sources, by id.
    fn solo_shown(&self) -> (std::collections::HashSet<String>, Vec<u64>) {
        let mut containers = std::collections::HashSet::new();
        let mut ids = Vec::new();
        let mut stack = Vec::new();
        let projectors = self.projector_solos();
        for (_, what) in self.solo.iter().chain(projectors.iter()) {
            match what {
                Solo::Scene(n) => stack.push(format!("scene:{n}")),
                Solo::Group(n) => stack.push(format!("group:{n}")),
                Solo::Source(id) => ids.push(*id),
            }
        }
        self.reachable_containers(stack, &mut containers);
        (containers, ids)
    }

    /// A solo screenshot can be taken: what it shows has pictures (plugin
    /// sources start rendering a few frames after they're shown).
    pub(crate) fn solo_ready(&self, what: &Solo) -> bool {
        let has_picture = |s: &crate::core::capture::CaptureSource| {
            s.latest_pixels
                .as_ref()
                .and_then(|f| f.try_lock().ok().map(|f| f.width > 0 && f.height > 0))
                .unwrap_or(false)
        };
        let container = match what {
            Solo::Source(id) => {
                return self
                    .compositor
                    .scenes
                    .iter()
                    .chain(self.compositor.groups.iter())
                    .flat_map(|s| s.items.iter())
                    .find(|it| it.source.id == *id)
                    .is_some_and(|it| has_picture(&it.source));
            }
            Solo::Scene(n) => self.compositor.scenes.iter().find(|s| &s.name == n),
            Solo::Group(n) => self.compositor.groups.iter().find(|g| &g.name == n),
        };
        // Every visible source in it (attached or not yet).
        container.is_some_and(|c| {
            c.items
                .iter()
                .filter(|it| it.visible && !it.source.is_container())
                .all(|it| has_picture(&it.source))
        })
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
            self.quick_fade = None;
            if let (Some(prev), Some(_)) = (previous, &current) {
                self.obs_tr_run = None;
                match self.obs_transition_ready() {
                    Some((id, start_seq, feeds_gen)) => {
                        // Numbered, so a late "finished" from an earlier run
                        // (switching scenes mid-transition) can't end this one.
                        static RUNS: std::sync::atomic::AtomicU64 =
                            std::sync::atomic::AtomicU64::new(1);
                        let run = RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        crate::core::plugin_runtime::set_showing(id, true);
                        self.obs_tr_run = Some(ObsTransitionRun {
                            run,
                            feeds_gen,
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
                            TransitionKind::Fade | TransitionKind::Move | TransitionKind::Obs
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
                crate::core::plugin_runtime::start_transition(
                    t.id,
                    self.transition.duration_ms,
                    run.run,
                );
                run.sent = true;
            }
            let ended = crate::core::plugin_runtime::take_transition_ended(t.id, run.run);
            let limit = Duration::from_secs(30).max(self.transition.duration() * 3);
            let back = self
                .transition_from
                .as_ref()
                .is_some_and(|(name, _)| Some(name) == current.as_ref());
            // The plugin host restarted (or crashed) mid-run: it won't
            // finish this one, so cut to the new scene.
            let lost = crate::core::plugin_runtime::transition_feeds().map(|f| f.generation)
                != Some(run.feeds_gen);
            if ended || back || lost || run.started.elapsed() > limit {
                crate::core::plugin_runtime::set_showing(t.id, false);
                self.obs_tr_run = None;
                self.transition_from = None;
            }
        } else if self.tbar.is_none()
            && self.transition_from.as_ref().is_some_and(|(name, start)| {
                start.elapsed() >= self.transition_duration() || Some(name) == current.as_ref()
            })
        {
            self.transition_from = None;
        }
        if self.transition_from.is_none() {
            self.quick_fade = None;
        }
    }

    /// The OBS transition, if it's the chosen one and can run now:
    /// (its runtime id, its frame counter, the scene feeds' generation).
    fn obs_transition_ready(&self) -> Option<(u64, u64, u64)> {
        if self.transition.kind != TransitionKind::Obs {
            return None;
        }
        let t = self.obs_tr.as_ref()?;
        let feeds = crate::core::plugin_runtime::transition_feeds()?;
        if crate::core::plugin_runtime::source_error(t.id).is_some() {
            return None;
        }
        let seq = t.frame.lock().map(|f| f.seq).unwrap_or(0);
        Some((t.id, seq, feeds.generation))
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
        // Only the settings changed (Properties sheet): update it in place.
        if let (Some(w), Some(t)) = (&want, self.obs_tr.as_mut()) {
            if w.type_id == t.def.type_id && w.name == t.def.name {
                crate::core::plugin_runtime::update(t.id, w.settings.clone());
                t.def.settings = w.settings.clone();
                return;
            }
        }
        // Attach the new one before dropping the old, so the plugin host
        // keeps running (it exits when its last source goes).
        let old = self.obs_tr.take();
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
        if let Some(t) = old {
            crate::core::plugin_runtime::detach(t.id);
        }
    }

    /// OBS transition types from the last plugin scan: (id, name). OBS's own
    /// Cut and Fade are left out (OBS Next has its own).
    pub(crate) fn obs_transition_types(&self) -> Vec<(String, String)> {
        let crate::core::plugin_host::ScanState::Done(report) = self.plugin_host.state() else {
            return Vec::new();
        };
        let mut v: Vec<(String, String)> = report
            .transitions
            .iter()
            .filter(|t| !t.deprecated && t.id != "cut_transition" && t.id != "fade_transition")
            .map(|t| (t.id.clone(), t.name.clone()))
            .collect();
        v.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
        v
    }

    /// Make `def` the OBS transition; the previous one (and its settings)
    /// is kept in the stash to come back to.
    pub(crate) fn use_obs_transition(&mut self, def: ObsTransitionDef) {
        if let Some(old) = self.obs_transition.take() {
            if old.type_id != def.type_id || old.name != def.name {
                self.obs_transition_stash
                    .retain(|d| d.type_id != old.type_id);
                self.obs_transition_stash.push(old);
            }
        }
        self.obs_transition_stash
            .retain(|d| d.type_id != def.type_id);
        self.obs_transition = Some(def);
        self.tr_props_window = None;
    }

    /// Settings → Video: switch to an OBS transition type (with the settings
    /// it had last time, or the plugin's defaults).
    pub(crate) fn choose_obs_transition(&mut self, type_id: &str, name: &str) {
        self.transition.kind = TransitionKind::Obs;
        if self
            .obs_transition
            .as_ref()
            .is_some_and(|d| d.type_id == type_id)
        {
            return;
        }
        let def = self
            .obs_transition_stash
            .iter()
            .find(|d| d.type_id == type_id)
            .cloned()
            .unwrap_or_else(|| ObsTransitionDef {
                type_id: type_id.to_string(),
                name: name.to_string(),
                settings: serde_json::json!({}),
            });
        self.use_obs_transition(def);
    }

    /// Plugin sources live in the helper; only those on screen (Program, or
    /// Preview in Studio Mode, and not hidden) render, saving GPU time.
    fn sync_plugin_sources(&mut self) {
        let on_air = self.on_air_containers();
        // Screenshots of what's off screen: shown (not heard) meanwhile.
        let (solo_on, solo_ids) = self.solo_shown();
        let plugins = self.obs_dir().is_some();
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
        let keep_all = self.keep_all_loaded;
        let mut overlay_wanted = false;
        for (key, scene) in containers {
            let live = on_air.contains(&key);
            let solo = solo_on.contains(&key);
            // "Keep in memory": rendered (not heard) while off screen.
            let keep_scene = keep_all || scene.keep_loaded;
            for item in &mut scene.items {
                if !item.source.is_plugin() {
                    continue;
                }
                // The trainer's input overlays: OBS Next serves and feeds them.
                if !overlay_wanted && !crate::core::overlay_server::started() {
                    overlay_wanted = item
                        .source
                        .obs_origin
                        .as_ref()
                        .filter(|o| o.type_id == "browser_source")
                        .and_then(|o| o.settings.get("url").and_then(|u| u.as_str()))
                        .is_some_and(crate::core::overlay_server::wants);
                }
                let showing = (live || keep_scene || solo) && item.visible
                    || item.keep_loaded
                    || solo_ids.contains(&item.source.id);
                item.source.set_showing(showing);
                if !item.source.active {
                    let _ = item.source.start();
                }
                // Window captures with filters: OBS Next's capture, filtered.
                item.source.sync_window_fx(plugins);
            }
        }
        if overlay_wanted {
            crate::core::overlay_server::ensure_started();
        }
    }

    /// Plugin sources that play audio (media, browser with "Control audio
    /// via OBS"…) get their own mixer channel; it goes when the source does.
    /// So do alerts boxes with sounds on.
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
            // Alerts boxes' sounds: a channel of their own.
            for it in scene.items.iter().filter(|it| alert_sounds(&it.source)) {
                it.source.sync_widget_name();
                if !present.contains(&it.source.name) {
                    present.push(it.source.name.clone());
                }
                if !wanted.contains(&it.source.name) {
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
        // Shown right now (visible items in what's on screen): like OBS, a
        // hidden source's channel is silent and leaves the mixer (keeping
        // its settings for when it's shown again).
        let on_air = self.on_air_containers();
        let mut live: Vec<&str> = Vec::new();
        let containers = self
            .compositor
            .scenes
            .iter()
            .map(|s| (format!("scene:{}", s.name), s))
            .chain(
                self.compositor
                    .groups
                    .iter()
                    .map(|g| (format!("group:{}", g.name), g)),
            );
        for (key, c) in containers {
            if !on_air.contains(&key) {
                continue;
            }
            for it in c
                .items
                .iter()
                .filter(|it| it.visible && (it.source.is_plugin() || alert_sounds(&it.source)))
            {
                live.push(it.source.name.as_str());
            }
        }
        let transition = self.obs_tr.as_ref().map(|t| t.def.name.clone());
        let live: Vec<String> = live.into_iter().map(String::from).collect();
        for a in &mut self.mixer.sources {
            if let AudioDevice::Plugin(n) = &a.device {
                a.active = live.contains(n) || transition.as_ref() == Some(n);
                // Applied here too: the mixer panel may not be open.
                a.sync_gain();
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
            self.monitor_on = None;
            return;
        }
        // Another device chosen: start over on it.
        if self.monitor_on.as_ref() != Some(&self.monitoring_device) {
            self.monitor = None;
        }
        let device = self.monitoring_device.clone();
        let monitor = self
            .monitor
            .get_or_insert_with(|| crate::core::audio::Monitor::start(device.clone()));
        self.monitor_on = Some(device);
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

    /// Streaming, recording or a replay buffer running.
    pub(super) fn any_output_running(&self) -> bool {
        self.stream_started.is_some() || self.record_started.is_some() || self.replay_started.is_some()
    }

    /// Settings → Audio → Sample rate. OBS encoders follow after the
    /// plugin host restarts (done here; nothing may be running).
    pub(super) fn set_sample_rate(&mut self, rate: u32) {
        if rate == self.sample_rate {
            return;
        }
        self.sample_rate = rate;
        crate::core::audio_bus::set_output_rate(rate);
        crate::core::plugin_runtime::restart();
    }

    fn toggle_streaming(&mut self) {
        // Stopped, but delayed streams are still sending what they hold:
        // pressing again ends them now.
        if self.stream_started.is_none() {
            if let Some((n, _)) = crate::core::stream_delay::draining() {
                crate::core::stream_delay::cancel_all();
                self.notify(if n == 1 {
                    "Delayed stream ended now".to_string()
                } else {
                    format!("{n} delayed streams ended now")
                });
                return;
            }
        }
        if self.stream_started.take().is_some() {
            self.stream_retries.clear();
            if let Some(e) = &self.engine {
                e.encoders().stop(SessionKind::Stream);
            }
            self.stop_obs_outputs(SessionKind::Stream);
            self.stop_vertical_outputs(SessionKind::Stream);
            for o in self.outputs.iter_mut().filter(|o| o.service.is_stream()) {
                o.stop();
            }
            let delay = self.stream_delay.effective();
            if delay > 0 {
                self.notify(format!(
                    "Stream stopping: viewers see the last {delay} s first (stream delay). \
                     Press the button again to end it now."
                ));
            } else {
                self.notify("Stream ended");
            }
            return;
        }
        self.start_encoding(SessionKind::Stream);
    }

    fn toggle_recording(&mut self) {
        if self.record_started.take().is_some() {
            self.record_paused_at = None;
            self.record_paused_total = Duration::ZERO;
            if let Some(e) = &self.engine {
                e.encoders().stop(SessionKind::Record);
            }
            self.stop_obs_outputs(SessionKind::Record);
            self.stop_vertical_outputs(SessionKind::Record);
            for o in self
                .outputs
                .iter_mut()
                .filter(|o| o.service.session() == SessionKind::Record)
            {
                o.stop();
            }
            self.notify("Recording saved");
            return;
        }
        self.start_encoding(SessionKind::Record);
    }

    /// Recording time so far, without the paused stretches.
    pub(super) fn record_elapsed(&self) -> Option<Duration> {
        let started = self.record_started?;
        let paused_now = self
            .record_paused_at
            .map_or(Duration::ZERO, |t| t.elapsed());
        Some(
            started
                .elapsed()
                .saturating_sub(self.record_paused_total + paused_now),
        )
    }

    pub(super) fn is_record_paused(&self) -> bool {
        self.record_paused_at.is_some()
    }

    /// Split the recording: every recording output continues in a new file
    /// (OBS's "Split Recording"; also by hotkey and remote control).
    pub(super) fn split_recording(&mut self) {
        if self.record_started.is_none() || self.is_record_paused() {
            return;
        }
        let builtin: Vec<Output> = self
            .outputs
            .iter()
            .filter(|o| {
                o.enabled
                    && o.service.session() == SessionKind::Record
                    && o.encoder.obs_encoder().is_none()
            })
            .cloned()
            .collect();
        let mut split = 0;
        if !builtin.is_empty() {
            let refs: Vec<&Output> = builtin.iter().collect();
            let r = self
                .engine
                .as_ref()
                .map(|e| e.split_recording(&refs));
            match r {
                Some(Ok(n)) => split += n,
                Some(Err(e)) => self.notify(format!("Couldn't split the recording: {e}")),
                None => {}
            }
        }
        split += self.split_obs_recordings();
        if split > 0 {
            self.record_split_at = Some(std::time::SystemTime::now());
            self.notify("Recording continues in a new file");
        }
    }

    /// Pause / resume recording. Built-in encoders finish the file so far
    /// and continue in a new part (joined into one file on stop); OBS
    /// encoders pause in place.
    /// ISO recordings and vertical recordings: they pause with the main
    /// recording (vertical streams don't).
    pub(super) fn record_followers(&self) -> Vec<String> {
        let mut keys = self.iso_running.clone();
        keys.extend(
            self.vertical
                .running
                .iter()
                .filter(|(_, kind)| *kind == SessionKind::Record)
                .map(|(n, _)| format!("{}/{n}", vertical::KEY)),
        );
        keys
    }

    fn toggle_record_pause(&mut self) {
        if self.record_started.is_none() {
            return;
        }
        let followers = self.record_followers();
        if let Some(e) = &self.engine {
            e.iso_pause(&followers, self.record_paused_at.is_none());
        }
        if let Some(at) = self.record_paused_at.take() {
            self.record_paused_total += at.elapsed();
            let builtin: Vec<Output> = self
                .outputs
                .iter()
                .filter(|o| {
                    o.enabled
                        && o.service.session() == SessionKind::Record
                        && o.encoder.obs_encoder().is_none()
                })
                .cloned()
                .collect();
            if !builtin.is_empty() {
                let refs: Vec<&Output> = builtin.iter().collect();
                let results = self
                    .engine
                    .as_ref()
                    .map(|e| e.start_encoding(SessionKind::Record, &refs))
                    .unwrap_or_default();
                for (name, r) in results {
                    if let Err(e) = r {
                        self.notify(format!("{name} couldn't resume: {e}"));
                    }
                }
            }
            self.pause_obs_outputs(false);
            self.notify("Recording resumed");
        } else {
            if let Some(e) = &self.engine {
                e.encoders().pause(SessionKind::Record);
            }
            self.pause_obs_outputs(true);
            self.record_paused_at = Some(Instant::now());
            self.notify("Recording paused");
        }
    }

    /// Joined parts and MP4 copies, once recordings are finished.
    fn poll_recording_notes(&mut self) {
        for n in crate::core::ffmpeg::take_recording_notes() {
            self.notify(n);
        }
    }

    fn toggle_replay_buffer(&mut self) {
        if self.replay_started.take().is_some() {
            if let Some(e) = &self.engine {
                e.encoders().stop(SessionKind::Replay);
            }
            self.stop_obs_outputs(SessionKind::Replay);
            self.stop_vertical_outputs(SessionKind::Replay);
            for o in self
                .outputs
                .iter_mut()
                .filter(|o| o.service.session() == SessionKind::Replay)
            {
                o.stop();
            }
            self.notify("Replay buffer stopped");
            return;
        }
        self.start_encoding(SessionKind::Replay);
    }

    /// Write the replay buffer's last seconds to a file.
    fn save_replay(&mut self) {
        if self.replay_started.is_none() {
            self.notify("Start the replay buffer first");
            return;
        }
        let builtin = self
            .engine
            .as_ref()
            .is_some_and(|e| e.encoders().is_running(SessionKind::Replay));
        let mut asked = self.save_vertical_replays();
        if builtin {
            let saved = self.engine.as_ref().map(|e| e.encoders().save_replay());
            match saved {
                Some(Ok(())) => asked = true,
                Some(Err(err)) => self.notify(format!("Replay not saved: {err}")),
                None => {}
            }
        }
        asked |= self.save_obs_replays();
        if asked {
            self.notify("Saving replay…");
        }
    }

    /// Built-in replay saves that finished.
    fn poll_replay_saves(&mut self) {
        let Some(e) = &self.engine else { return };
        let saves = e.encoders().take_replay_saves();
        for r in saves {
            match r {
                Ok(path) => {
                    self.notify(format!("Replay saved: {path}"));
                    self.last_replay = Some(path);
                    self.replays_saved += 1;
                }
                Err(err) => self.notify(format!("Replay not saved: {err}")),
            }
        }
    }

    /// When the Stream / Record / Replay session started (None: stopped).
    fn set_session_started(&mut self, kind: SessionKind, at: Option<Instant>) {
        match kind {
            SessionKind::Stream => self.stream_started = at,
            SessionKind::Record => self.record_started = at,
            SessionKind::Replay => self.replay_started = at,
        }
    }

    /// Spawn FFmpeg sessions for every enabled output of `kind` and report.
    fn start_encoding(&mut self, kind: SessionKind) {
        let mut targets: Vec<&Output> = self
            .outputs
            .iter()
            .filter(|o| o.enabled && o.service.session() == kind)
            .collect();
        if targets.is_empty() {
            self.notify(match kind {
                SessionKind::Stream => {
                    "No stream outputs enabled — turn one on in Settings → Output"
                }
                SessionKind::Record => "No recording output enabled — add one in Settings → Output",
                SessionKind::Replay => "No replay buffer enabled — add one in Settings → Output",
            });
            return;
        }
        // One replay buffer per canvas ("Save Replay" saves both).
        if kind == SessionKind::Replay {
            let main = targets.iter().position(|o| !o.vertical);
            let vert = targets.iter().position(|o| o.vertical);
            let mut k = 0;
            targets.retain(|_| {
                let keep = Some(k) == main || Some(k) == vert;
                k += 1;
                keep
            });
        }

        // Vertical-canvas outputs run on their own (see `vertical`).
        let (vertical, targets): (Vec<&Output>, Vec<&Output>) =
            targets.into_iter().partition(|o| o.vertical);
        let vertical: Vec<Output> = vertical.into_iter().cloned().collect();
        // Outputs with OBS encoders run in the plugin host; the rest here.
        let (obs, builtin): (Vec<&Output>, Vec<&Output>) = targets
            .into_iter()
            .partition(|o| o.encoder.obs_encoder().is_some());
        let obs: Vec<Output> = obs.into_iter().cloned().collect();
        let Some(engine) = &self.engine else {
            self.notify("GPU engine unavailable — can't encode");
            return;
        };
        let mut results = if builtin.is_empty() {
            Vec::new()
        } else {
            engine.start_encoding(kind, &builtin)
        };
        results.extend(self.start_obs_outputs(kind, &obs));
        results.extend(self.start_vertical_outputs(kind, &vertical));
        let mut ok = 0;
        let mut first_error = None;
        for (name, result) in results {
            let Some(o) = self.outputs.iter_mut().find(|o| o.name == name) else {
                continue;
            };
            match result {
                Ok(()) => {
                    let _ = o.start();
                    // OBS encoders: live once the plugin host connects.
                    if o.encoder.obs_encoder().is_some() {
                        o.status = OutputStatus::Connecting;
                    }
                    ok += 1;
                }
                Err(e) => {
                    o.status = OutputStatus::Error(e.clone());
                    first_error.get_or_insert(e);
                }
            }
        }

        if ok > 0 {
            self.set_session_started(kind, Some(Instant::now()));
            if kind == SessionKind::Record {
                self.record_since = std::time::SystemTime::now();
                self.record_paused_at = None;
                self.record_paused_total = Duration::ZERO;
            }
        }
        let replay_secs = self
            .outputs
            .iter()
            .find(|o| o.enabled && o.service.session() == SessionKind::Replay)
            .map_or(0, |o| o.replay_seconds);
        let msg = match (ok, first_error) {
            (0, Some(e)) => e,
            (0, None) => "Nothing started".to_string(),
            (n, None) if kind == SessionKind::Stream => {
                format!("Live on {n} output{}", if n == 1 { "" } else { "s" })
            }
            (_, None) if kind == SessionKind::Replay => {
                format!("Replay buffer on: keeping the last {replay_secs} s")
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
            // A built-in stream dropped while live: try again (backoff).
            if ended.kind == SessionKind::Stream
                && self.stream_started.is_some()
                && self.schedule_stream_retry(&ended)
            {
                continue;
            }
            for name in &ended.outputs {
                if let Some(o) = self.outputs.iter_mut().find(|o| &o.name == name) {
                    o.stop();
                    o.status = OutputStatus::Error(ended.message.clone());
                }
            }
            let still_running = self
                .engine
                .as_ref()
                .is_some_and(|e| e.encoders().is_running(ended.kind))
                || self.obs_outputs_running(ended.kind)
                || (ended.kind == SessionKind::Stream && !self.stream_retries.is_empty());
            if !still_running {
                self.set_session_started(ended.kind, None);
            }
            self.notify(format!(
                "{} stopped: {}",
                ended.outputs.join(", "),
                ended.message
            ));
        }
    }

    /// Plan another try for a dropped built-in stream. False when it should
    /// stop instead: too many tries, or it keeps failing right away (a
    /// wrong stream key, a server refusing it).
    fn schedule_stream_retry(&mut self, ended: &crate::core::ffmpeg::SessionEnded) -> bool {
        let pos = self
            .stream_retries
            .iter()
            .position(|r| r.outputs == ended.outputs);
        let mut r = match pos {
            Some(i) => self.stream_retries.remove(i),
            None => StreamRetry {
                outputs: ended.outputs.clone(),
                attempt: 0,
                quick_fails: 0,
                proven: false,
                due: None,
                started: None,
            },
        };
        // Ran a good while: a fresh drop, not the same failure again.
        if ended.ran >= STREAM_STABLE {
            r.attempt = 0;
            r.quick_fails = 0;
            r.proven = true;
        }
        if ended.ran < STREAM_QUICK_FAIL {
            r.quick_fails += 1;
        }
        r.attempt += 1;
        let rc = self.reconnect;
        if !rc.enabled || r.attempt > rc.max_tries || (r.quick_fails >= 3 && !r.proven) {
            return false;
        }
        let delay = Duration::from_secs(rc.first_wait_s.clamp(1, 30) as u64)
            .saturating_mul(1 << (r.attempt - 1).min(5))
            .min(STREAM_RETRY_MAX);
        r.due = Some(Instant::now() + delay);
        r.started = None;
        for name in &r.outputs {
            if let Some(o) = self.outputs.iter_mut().find(|o| &o.name == name) {
                o.status = OutputStatus::Connecting;
            }
        }
        self.notify(format!(
            "{} dropped ({}) — reconnecting in {} s (try {} of {})",
            r.outputs.join(", "),
            ended.message,
            delay.as_secs(),
            r.attempt,
            rc.max_tries
        ));
        self.stream_retries.push(r);
        true
    }

    /// Start dropped streams whose wait is over; forget the ones that have
    /// been back up for a while.
    fn poll_stream_retries(&mut self) {
        if self.stream_started.is_none() {
            self.stream_retries.clear();
            return;
        }
        // Back up for a minute: the reconnect worked, stop tracking it.
        self.stream_retries
            .retain(|r| r.started.map_or(true, |t| t.elapsed() < STREAM_STABLE));
        let now = Instant::now();
        let due: Vec<Vec<String>> = self
            .stream_retries
            .iter()
            .filter(|r| r.due.is_some_and(|d| d <= now))
            .map(|r| r.outputs.clone())
            .collect();
        for names in due {
            let targets: Vec<Output> = self
                .outputs
                .iter()
                .filter(|o| names.contains(&o.name))
                .cloned()
                .collect();
            let refs: Vec<&Output> = targets.iter().collect();
            let results = self
                .engine
                .as_ref()
                .map(|e| e.start_encoding(SessionKind::Stream, &refs))
                .unwrap_or_default();
            let error = match results.iter().find_map(|(_, r)| r.as_ref().err()) {
                Some(e) => Some(e.clone()),
                None if results.is_empty() => Some("no output to restart".to_string()),
                None => None,
            };
            if let Some(r) = self.stream_retries.iter_mut().find(|r| r.outputs == names) {
                r.due = None;
                r.started = Some(now);
            }
            match error {
                None => {
                    for (name, _) in &results {
                        if let Some(o) = self.outputs.iter_mut().find(|o| &o.name == name) {
                            let _ = o.start();
                        }
                    }
                    self.notify(format!("{} reconnected", names.join(", ")));
                }
                // Couldn't even start: counts as a try that failed at once.
                Some(message) => {
                    let ended = crate::core::ffmpeg::SessionEnded {
                        kind: SessionKind::Stream,
                        outputs: names.clone(),
                        message,
                        ran: Duration::ZERO,
                    };
                    if !self.schedule_stream_retry(&ended) {
                        for name in &names {
                            if let Some(o) = self.outputs.iter_mut().find(|o| &o.name == name) {
                                o.stop();
                                o.status = OutputStatus::Error(ended.message.clone());
                            }
                        }
                        self.notify(format!("{} stopped: {}", names.join(", "), ended.message));
                        let running = self
                            .engine
                            .as_ref()
                            .is_some_and(|e| e.encoders().is_running(SessionKind::Stream))
                            || !self.stream_retries.is_empty()
                            || self.obs_outputs_running(SessionKind::Stream);
                        if !running {
                            self.stream_started = None;
                        }
                    }
                }
            }
        }
    }

    /// Warn (at most once a minute) when frames are being dropped: the
    /// encoder or the connection can't keep up.
    fn check_dropped_frames(&mut self) {
        if self.drop_check.0.elapsed() < Duration::from_secs(10) {
            return;
        }
        let (sent, dropped) = self
            .engine
            .as_ref()
            .map(|e| e.encoders().frame_counts(SessionKind::Stream))
            .unwrap_or_default();
        let (_, last_sent, last_dropped) = self.drop_check;
        self.drop_check = (Instant::now(), sent, dropped);
        // Counters restart with each session.
        if sent < last_sent || dropped < last_dropped {
            return;
        }
        let (ds, dd) = (sent - last_sent, dropped - last_dropped);
        let total = ds + dd;
        if total == 0 || dd * 100 < total * 2 {
            return;
        }
        if self
            .drop_warned
            .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
        {
            return;
        }
        self.drop_warned = Some(Instant::now());
        self.notify(format!(
            "Dropping frames: {:.0}% in the last 10 s — the encoder or the connection can't keep up (try a lower bitrate or a faster preset)",
            dd as f64 * 100.0 / total as f64
        ));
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
        if self.vertical.editing {
            if let Some(i) = self.vertical_scene_index() {
                return Some(i);
            }
        }
        self.main_edit_scene()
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

/// OBSNEXT_CHAT_DIAG: UI frames a second and how many showed a new canvas frame.
fn ui_diag(engine: Option<&crate::core::engine::Engine>) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    static FRAMES: AtomicU64 = AtomicU64::new(0);
    static SINCE_MS: AtomicU64 = AtomicU64::new(0);
    static CANVAS: AtomicU64 = AtomicU64::new(0);
    static NEW: AtomicU64 = AtomicU64::new(0);
    let start = *START.get_or_init(Instant::now);
    let _ = engine;
    let total = crate::core::engine::CANVAS_FRAMES.load(Relaxed);
    if CANVAS.swap(total, Relaxed) != total {
        NEW.fetch_add(1, Relaxed);
    }
    FRAMES.fetch_add(1, Relaxed);
    let now = start.elapsed().as_millis() as u64;
    let since = SINCE_MS.load(Relaxed);
    if now - since >= 1000 {
        SINCE_MS.store(now, Relaxed);
        crate::core::chat_overlay::diag_log(&format!(
            "ui diag: {} UI frames/s, {} with a new canvas frame",
            FRAMES.swap(0, Relaxed),
            NEW.swap(0, Relaxed)
        ));
    }
}

impl eframe::App for ObsNextApp {
    /// Closing: the plugin host closes cameras and other devices properly
    /// before ending (a few seconds at most).
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        crate::core::plugin_runtime::shutdown();
    }

    /// Fully transparent clear: everything outside the rounded window
    /// background stays see-through.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.load_saved_thumbnails(ctx);
        // Frame cap: windows present without vsync (see main.rs), so input
        // alone (a fast mouse sends ~1000 moves a second, window drags too)
        // could redraw every window hundreds of times a second and starve
        // the compositor of GPU time. At most one UI frame per refresh of
        // the monitor the window is on (60, 144, 240 Hz…), so the interface
        // moves as smoothly as the screen allows. The UI never waits for the
        // canvas: the render thread asks for a repaint after each frame it
        // draws, so the preview still shows every canvas frame.
        if self.refresh_checked.map_or(true, |t| t.elapsed() >= Duration::from_secs(1)) {
            self.refresh_checked = Some(Instant::now());
            let (rect, ppp) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().native_pixels_per_point));
            if let (Some(r), Some(ppp)) = (rect, ppp) {
                let c = r.center() * ppp;
                if let Some(hz) = crate::ui::display::refresh_hz(c.x, c.y) {
                    self.refresh_hz = hz;
                }
            }
        }
        let min_frame = Duration::from_secs_f64(1.0 / self.refresh_hz.clamp(30.0, 500.0));
        // A new canvas frame is drawn at once: waiting here put the preview
        // on the cap's clock instead of the canvas's, and the two drifting
        // apart (moving the mouse fast) showed some frames twice and skipped
        // others, a visible stutter. Only input-driven frames wait.
        let canvas = crate::core::engine::CANVAS_FRAMES.load(std::sync::atomic::Ordering::Relaxed);
        let new_canvas = canvas != self.canvas_seen;
        self.canvas_seen = canvas;
        if let (Some(last), false) = (self.last_frame, new_canvas) {
            let since = last.elapsed();
            // A little early is fine: the wake-up itself takes a moment.
            let target = min_frame.saturating_sub(Duration::from_micros(300));
            if since < target {
                // In short steps, so a canvas frame arriving meanwhile is
                // drawn right away too.
                let wake = Instant::now() + (target - since);
                loop {
                    let now = Instant::now();
                    if now >= wake {
                        break;
                    }
                    std::thread::sleep((wake - now).min(Duration::from_millis(1)));
                    let c = crate::core::engine::CANVAS_FRAMES.load(std::sync::atomic::Ordering::Relaxed);
                    if c != self.canvas_seen {
                        self.canvas_seen = c;
                        break;
                    }
                }
            }
        }
        self.last_frame = Some(Instant::now());
        if std::env::var_os("OBSNEXT_CHAT_DIAG").is_some() {
            ui_diag(self.engine.as_ref());
        }
        self.window_hidden = ctx.input(|i| i.viewport().minimized == Some(true))
            && self.projectors.is_empty()
            && self.floating.is_empty();
        if self.window_hidden {
            if let Some(e) = &self.engine {
                e.set_ui_idle(true);
            }
        }
        self.paint_window_background(ctx);
        if let Some(r) = ctx.input(|i| i.viewport().outer_rect) {
            self.window_rects.insert(floating::WinId::Main, r);
        }
        if let Some(r) = ctx.input(|i| i.viewport().inner_rect) {
            self.window_origins.insert(floating::WinId::Main, r.min);
        }
        self.drop_target = self.next_drop_target.take();
        self.drop_point = self.next_drop_point.take();
        // No saved plugin list (first run, or the plugin host was rebuilt):
        // scan in the background, so the transition and filter lists are
        // ready without visiting Settings → Plugins. The helper is its own
        // process, so the UI doesn't wait.
        if !self.startup_scan {
            self.startup_scan = true;
            let idle = matches!(
                self.plugin_host.state(),
                crate::core::plugin_host::ScanState::Idle
            );
            if idle && self.obs_dir().is_some() {
                self.scan_plugins(ctx);
            }
        }
        self.compositor.tick();
        self.sync_obs_transition();
        self.sync_vertical_obs_transition();
        self.route_vertical_program();
        self.track_transition();
        self.sync_plugin_sources();
        self.sync_container_fx();
        self.sync_audio_fx();
        self.sync_plugin_audio();
        self.remote_tick(ctx);
        self.hotkeys_tick(ctx);
        self.chat_tick();
        self.twitch_tick();
        self.dash_tick(ctx);
        self.kick_tick();
        self.automation_tick();
        self.sync_monitoring();
        // Input that can change scenes (not the mouse just moving: checking
        // a big collection while hovering showed as a hitch every 2 s).
        if ctx.input(|i| {
            i.events.iter().any(|e| {
                !matches!(
                    e,
                    egui::Event::PointerMoved(_)
                        | egui::Event::MouseMoved(_)
                        | egui::Event::PointerGone
                        | egui::Event::WindowFocused(_)
                )
            })
        }) {
            self.scenes_activity = true;
        }
        self.autosave_scenes(false);
        self.undo_tick(ctx);
        self.edit_shortcuts(ctx);
        self.publish_plan();
        self.handle_ended_sessions();
        self.poll_obs_outputs();
        self.poll_settings_fixed();
        crate::core::chat_overlay::widgets::set_live_since(self.stream_started.map(|t| {
            let ago = t.elapsed().as_millis() as u64;
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64)
                .saturating_sub(ago)
        }));
        self.poll_replay_saves();
        self.poll_stream_retries();
        self.check_dropped_frames();
        self.poll_recording_notes();
        self.poll_screenshots();
        if !self.ui_shots.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        self.sync_iso();
        self.bench_tick();
        // ~30 fps keeps meters and timers smooth (also without new canvas
        // frames). egui starts timed repaints one predicted frame early, so
        // add that back, or this fires every ~16 ms and adds frames between
        // the canvas-driven ones.
        let early = Duration::from_secs_f32(ctx.input(|i| i.predicted_dt).clamp(0.0, 0.1));
        // Studio: meters and timers at ~30 fps. Settings / Help: ~20 fps
        // is plenty for what moves there.
        let tick = if self.view == View::Studio { 33 } else { 50 };
        if self.window_hidden {
            // Minimized: outputs, hotkeys, automation and autosave keep
            // ticking; nothing is drawn until the window comes back.
            ctx.request_repaint_after(Duration::from_millis(100));
            if ctx.input(|i| i.viewport().close_requested()) {
                self.autosave_scenes(true);
                self.autosave_workspace();
                self.save_settings_quietly();
                self.save_thumbnails();
            }
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(tick) + early);
        self.canvas_shown.set(false);

        self.top_bar(ctx);
        self.support_ui(ctx);
        self.window_frame(ctx);
        self.import_window(ctx);
        self.properties_window(ctx);
        self.transition_properties_window(ctx);
        self.encoder_properties_window(ctx);
        self.advanced_audio_window(ctx);
        self.wizard_window(ctx);
        self.transform_window(ctx);
        match self.view {
            View::Studio => self.studio_view(ctx),
            View::Settings => self.settings_view(ctx),
            View::Help => self.help_view(ctx),
        }
        self.show_toast(ctx);
        self.paint_drop_target(ctx, floating::WinId::Main);
        widgets::paint_focus_ring(ctx);
        self.floating_windows(ctx);
        self.poll_vbcable();
        self.projector_windows(ctx);
        // No live canvas on screen (Settings, Help, the preview tab hidden
        // behind another): canvas frames stop waking the UI.
        if let Some(e) = &self.engine {
            e.set_ui_idle(!self.canvas_shown.get());
        }

        // Closing: save everything now (autosave runs every couple of seconds).
        if ctx.input(|i| i.viewport().close_requested()) {
            self.autosave_scenes(true);
            self.autosave_workspace();
            self.save_settings_quietly();
            self.save_thumbnails();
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

    /// Remember the tab being pressed / dragged (dragging it out of the
    /// window, or into another, needs to know which one it is).
    fn on_tab_button(&mut self, tab: &mut Self::Tab, response: &egui::Response) {
        // Screen readers: egui_dock's tab buttons carry no label.
        let title = tab.title().to_string();
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::SelectableLabel, true, format!("{title} tab"))
        });
        // Its close button (egui_dock names it `<tab id>.with("close-button")`).
        response
            .ctx
            .accesskit_node_builder(response.id.with("close-button"), |node| {
                node.set_role(egui::accesskit::Role::Button);
                node.set_label(format!("Close {title}"));
            });
        if response.is_pointer_button_down_on() || response.dragged() {
            let win = self
                .rendering_float
                .map_or(floating::WinId::Main, floating::WinId::Float);
            self.tab_grab = Some((win, tab.clone()));
        }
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
            Panel::Stats => self.stats_panel(ui),
            Panel::Chat => self.chat_panel(ui),
            Panel::Vertical => self.vertical_panel(ui),
            Panel::TwitchStats => self.twitch_stats_panel(ui),
            Panel::ActivityFeed => self.activity_feed_panel(ui),
            Panel::StreamInfo => self.stream_info_panel(ui),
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

/// A finished background collection save: (file, text written or error).
type SceneSaveResult = (PathBuf, Result<Option<String>, String>);

/// What's drawn on its own canvas (`ObsNextApp::solo`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Solo {
    Scene(String),
    Group(String),
    /// A source by id (one of the items using it).
    Source(u64),
}

/// Extra canvases have even sizes (NV12); round down to match.
fn even((w, h): (u32, u32)) -> (u32, u32) {
    (w.max(2) & !1, h.max(2) & !1)
}

/// An alerts box that plays sounds (they go to a mixer channel of its own).
fn alert_sounds(source: &CaptureSource) -> bool {
    matches!(
        &source.kind,
        crate::core::capture::CaptureKind::Widget { config }
            if config.kind == crate::core::chat_overlay::widgets::WidgetKind::Alerts && config.sound
    )
}
