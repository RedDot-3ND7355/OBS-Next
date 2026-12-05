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

mod import;
mod mixer;
mod outputs;
mod persist;
mod preview;
mod scenes;
mod settings;
mod sources;
mod top_bar;

use crate::core::{
    audio::{AudioMixer, AudioSource},
    capture::CaptureSource,
    composite::{adjust_after_remove, adjust_after_swap, Compositor, Scene},
    encode::EncoderMode,
    output::{Output, OutputSink, OutputStatus, Service},
};
use crate::ui::{theme, widgets};
use egui::Context;
use egui_dock::{DockArea, DockState, NodeIndex, TabViewer};
use import::{ImportSummary, ImportedScene};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SettingsPage {
    General,
    Stream,
    Output,
    Audio,
    Video,
    Advanced,
    Plugins,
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
    profile_name: String,
    /// Last profile name written to disk (to save edits once typing is done).
    saved_profile_name: String,
    selected_source: Option<usize>,
    studio_mode: bool,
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
    imported_scenes: Vec<ImportedScene>,
    show_import_dialog: bool,
    import_path: String,
    import_preview: Option<ImportSummary>,
    import_error: Option<String>,

    // --- Misc UI ---
    rename_buf: String,
    toast: Option<(String, Instant)>,
    clock: Instant,
    preview_texture: Option<egui::TextureHandle>,
    last_texture_update: Instant,
    last_texture_seq: u64,
}

impl ObsNextApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::setup(&cc.egui_ctx);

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
                AudioSource::new("Desktop Audio", -8.5),
                AudioSource::new("Microphone", -3.0),
                AudioSource::new("Game Audio", -12.0),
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
            profile_name: "Streaming".into(),
            saved_profile_name: "Streaming".into(),
            selected_source: None,
            studio_mode: false,
            preview_scene: None,
            virtual_cam: false,
            stream_started: None,
            record_started: None,
            show_safe_areas: false,
            draft_dirty: false,
            expanded_output: None,
            reveal_key: None,
            show_encoder_help: false,
            imported_scenes: Vec::new(),
            show_import_dialog: false,
            import_path: String::new(),
            import_preview: None,
            import_error: None,
            rename_buf: String::new(),
            toast: None,
            clock: Instant::now(),
            preview_texture: None,
            last_texture_update: Instant::now() - Duration::from_secs(1),
            last_texture_seq: 0,
        };
        app.refresh_layouts();
        app.load_saved_settings();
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
                self.notify(format!("Layout \"{name}\" loaded"));
            }
            None => self.notify(format!("Couldn't read layout \"{name}\"")),
        }
    }

    fn panel_open(&self, panel: &Panel) -> bool {
        self.dock_state
            .as_ref()
            .is_some_and(|d| d.find_tab(panel).is_some())
    }

    fn toggle_panel(&mut self, panel: Panel) {
        if let Some(dock) = self.dock_state.as_mut() {
            if let Some(location) = dock.find_tab(&panel) {
                dock.remove_tab(location);
            } else {
                dock.push_to_focused_leaf(panel);
            }
        }
    }

    // ---- Shared actions -------------------------------------------------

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
            for o in self.outputs.iter_mut().filter(|o| o.service.is_stream()) {
                o.stop();
            }
            self.notify("Stream ended");
            return;
        }
        let mut started = 0;
        for o in self
            .outputs
            .iter_mut()
            .filter(|o| o.enabled && o.service.is_stream())
        {
            if o.start().is_ok() {
                started += 1;
            }
        }
        if started == 0 {
            self.notify("No stream outputs enabled — turn one on in Settings → Output");
        } else {
            self.stream_started = Some(Instant::now());
            self.notify(format!(
                "Live on {started} output{}",
                if started == 1 { "" } else { "s" }
            ));
        }
    }

    fn toggle_recording(&mut self) {
        if self.record_started.take().is_some() {
            for o in self.outputs.iter_mut().filter(|o| !o.service.is_stream()) {
                o.stop();
            }
            self.notify("Recording saved");
            return;
        }
        let mut started = 0;
        for o in self
            .outputs
            .iter_mut()
            .filter(|o| o.enabled && !o.service.is_stream())
        {
            if o.start().is_ok() {
                started += 1;
            }
        }
        if started == 0 {
            self.notify("No recording output enabled — add one in Settings → Output");
        } else {
            self.record_started = Some(Instant::now());
            self.notify("Recording started");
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
                    DockArea::new(&mut dock)
                        .style(theme::dock_style(ctx))
                        .show_inside(ui, self);
                });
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
        self.compositor.tick();
        self.refresh_preview_texture(ctx);
        // ~30 fps keeps meters and timers smooth.
        ctx.request_repaint_after(Duration::from_millis(33));

        self.top_bar(ctx);
        self.window_frame(ctx);
        self.import_window(ctx);
        match self.view {
            View::Studio => self.studio_view(ctx),
            View::Settings => self.settings_view(ctx),
            View::Help => self.help_view(ctx),
        }
        self.show_toast(ctx);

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
}
