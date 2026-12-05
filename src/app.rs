use crate::core::{
    capture::{CaptureKind, CaptureSource},
    composite::{Compositor, Scene},
    encode::EncoderMode,
    output::{Output, OutputSink},
};
use egui_dock::{DockArea, DockState, NodeIndex, Style, TabViewer};
use egui::{Color32, Context, RichText, Ui};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const ACCENT: Color32 = Color32::from_rgb(0, 212, 255);
const CARD_BG: Color32 = Color32::from_rgb(26, 26, 32);
const BG: Color32 = Color32::from_rgb(14, 14, 18);
const MUTED: Color32 = Color32::from_rgb(130, 130, 145);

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
    fn title(&self) -> &str {
        match self {
            Panel::Preview => "Preview",
            Panel::Scenes => "Scenes",
            Panel::Sources => "Sources",
            Panel::AudioMixer => "Audio Mixer",
            Panel::Controls => "Controls",
            Panel::MultiOutput => "Multi-Output",
        }
    }
}

#[derive(Clone, Debug)]
struct SourceInfo {
    name: String,
    source_type: String,
    is_nested: bool,
}

#[derive(Clone, Debug)]
struct ImportedScene {
    name: String,
    sources: Vec<SourceInfo>,
    nested_count: usize,
    unknown_count: usize,
}

#[derive(Clone, Debug)]
struct ImportSummary {
    collection_name: String,
    scenes: Vec<ImportedScene>,
    total_sources: usize,
    total_nested: usize,
    total_unknown: usize,
}

pub struct ObsNextApp {
    dock_state: Option<DockState<Panel>>,
    compositor: Compositor,
    outputs: Vec<Output>,
    imported_scenes: Vec<ImportedScene>,
    show_import_dialog: bool,
    import_path: String,
    import_preview: Option<ImportSummary>,
    import_error: Option<String>,
    layout_name: String,
    available_layouts: Vec<String>,
    preview_texture: Option<egui::TextureHandle>,
    last_texture_update: Instant,
}

impl ObsNextApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_theme(&cc.egui_ctx);

        let mut dock_state = DockState::new(vec![Panel::Preview]);
        let [preview_node, left_node] = dock_state.main_surface_mut().split_left(
            NodeIndex::root(),
            0.18,
            vec![Panel::Scenes],
        );
        dock_state.main_surface_mut().split_below(
            left_node,
            0.50,
            vec![Panel::Sources],
        );
        dock_state.main_surface_mut().split_right(
            preview_node,
            0.80,
            vec![Panel::AudioMixer, Panel::Controls],
        );

        let mut compositor = Compositor::default();

        let mut gaming = Scene::new("Gameplay");
        let mut display = CaptureSource::display("Game Capture", 0);
        let _ = display.start();
        gaming.add_item(display);
        gaming.add_item(CaptureSource::camera("Webcam", "default"));
        compositor.add_scene(gaming);

        let mut chatting = Scene::new("Just Chatting");
        chatting.add_item(CaptureSource::camera("Webcam", "default"));
        chatting.add_item(CaptureSource::browser("Chat Overlay", "about:blank"));
        compositor.add_scene(chatting);

        let mut irl = Scene::new("IRL");
        irl.add_item(CaptureSource::camera("Camera", "default"));
        compositor.add_scene(irl);

        let mut starting = Scene::new("Starting Soon");
        starting.add_item(CaptureSource::image("Overlay", ""));
        compositor.add_scene(starting);

        let mut app = Self {
            dock_state: Some(dock_state),
            compositor,
            outputs: vec![
                Output::rtmp("Twitch", "rtmp://live.twitch.tv/app", "", 6000, false),
                Output::rtmp("YouTube", "rtmp://a.rtmp.youtube.com/live2", "", 6000, false),
                Output::file("Local Recording", "", 6000, false),
            ],
            imported_scenes: Vec::new(),
            show_import_dialog: false,
            import_path: String::new(),
            import_preview: None,
            import_error: None,
            layout_name: "default".into(),
            available_layouts: Vec::new(),
            preview_texture: None,
            last_texture_update: Instant::now() - Duration::from_secs(1),
        };
        app.refresh_layouts();
        app
    }

    fn layouts_dir() -> PathBuf { PathBuf::from("layouts") }
    fn layout_path(name: &str) -> PathBuf { Self::layouts_dir().join(format!("{}.json", name)) }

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
        fs::read_to_string(Self::layout_path(name)).ok().and_then(|d| serde_json::from_str(&d).ok())
    }

    fn save_layout(&self, name: &str) {
        let _ = fs::create_dir_all(Self::layouts_dir());
        if let Some(state) = &self.dock_state {
            if let Ok(json) = serde_json::to_string_pretty(state) {
                let _ = fs::write(Self::layout_path(name), json);
            }
        }
    }
}

fn setup_theme(ctx: &Context) {
    let mut style = (*ctx.style()).clone();
    style.visuals.dark_mode = true;
    style.visuals.override_text_color = Some(Color32::from_rgb(245, 245, 250));
    style.visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(22, 22, 28);
    style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(34, 34, 42);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(44, 44, 54);
    style.visuals.widgets.active.bg_fill = ACCENT;
    style.visuals.selection.bg_fill = ACCENT.linear_multiply(0.16);
    style.visuals.window_fill = BG;
    style.visuals.panel_fill = Color32::from_rgb(18, 18, 22);
    style.visuals.extreme_bg_color = Color32::from_rgb(10, 10, 12);
    style.visuals.faint_bg_color = Color32::from_rgb(26, 26, 32);
    style.visuals.window_corner_radius = egui::CornerRadius::same(8);
    style.visuals.menu_corner_radius = egui::CornerRadius::same(6);
    style.spacing.item_spacing = egui::vec2(6.0, 4.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    ctx.set_style(style);
}

impl eframe::App for ObsNextApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.compositor.tick();
        ctx.request_repaint_after(Duration::from_millis(100));

        egui::TopBottomPanel::top("top_bar").exact_height(42.0).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(RichText::new("OBS Next").size(16.0).strong().color(ACCENT));
                ui.add_space(20.0);
                ui.label(RichText::new("Profile: Streaming").size(12.0).color(MUTED));
                ui.add_space(14.0);
                ui.label(RichText::new("Scene Collection: Main").size(12.0).color(MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(12.0);
                    ui.label(RichText::new("● Connected").size(12.0).color(Color32::from_rgb(80, 220, 120)));
                });
            });
        });

        egui::TopBottomPanel::bottom("status_bar").exact_height(26.0).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(RichText::new("● Streaming: Off").size(11.0).color(MUTED));
                ui.add_space(16.0);
                ui.label(RichText::new("FPS: --").size(11.0).color(MUTED));
                ui.add_space(12.0);
                ui.label(RichText::new("CPU: --").size(11.0).color(MUTED));
            });
        });

        if self.show_import_dialog {
            egui::Window::new("Import OBS Scene Collection")
                .collapsible(false)
                .resizable(true)
                .default_width(600.0)
                .show(ctx, |ui| {
                    ui.label("Select an OBS scene collection (.json) file:");
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.import_path).desired_width(420.0));
                        if ui.button("Browse...").clicked() {
                            if let Some(path) = rfd::FileDialog::new()
                                .add_filter("OBS Scene Collection", &["json"])
                                .pick_file()
                            {
                                self.import_path = path.display().to_string();
                            }
                        }
                    });
                    ui.add_space(8.0);
                    if ui.button("Preview").clicked() {
                        match Self::parse_obs_collection(&self.import_path) {
                            Ok(preview) => { self.import_preview = Some(preview); self.import_error = None; }
                            Err(e) => { self.import_error = Some(e); self.import_preview = None; }
                        }
                    }
                    if let Some(err) = &self.import_error {
                        ui.add_space(8.0);
                        ui.colored_label(Color32::from_rgb(255, 100, 100), err);
                    }
                    if let Some(summary) = &self.import_preview {
                        ui.add_space(12.0);
                        ui.separator();
                        ui.label(RichText::new(format!("Collection: {}", summary.collection_name)).strong());
                        ui.label(format!("{} scene(s) · {} source(s)", summary.scenes.len(), summary.total_sources));
                    }
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.button("Import").clicked() {
                            if let Some(summary) = &self.import_preview {
                                self.compositor.scenes.clear();
                                for scene in &summary.scenes {
                                    let mut s = Scene::new(&scene.name);
                                    for src in &scene.sources {
                                        if !src.is_nested {
                                            s.add_item(CaptureSource::display(&src.name, 0));
                                        }
                                    }
                                    self.compositor.add_scene(s);
                                }
                                self.imported_scenes = summary.scenes.clone();
                            }
                            self.show_import_dialog = false;
                        }
                        if ui.button("Cancel").clicked() {
                            self.show_import_dialog = false;
                        }
                    });
                });
        }

        if let Some(mut dock_state) = self.dock_state.take() {
            egui::CentralPanel::default().show(ctx, |ui| {
                DockArea::new(&mut dock_state)
                    .style(Style::from_egui(ctx.style().as_ref()))
                    .show_inside(ui, self);
            });
            self.dock_state = Some(dock_state);
        }
    }
}

fn source_icon(kind: &CaptureKind) -> &'static str {
    match kind {
        CaptureKind::Display { .. } => "🖥",
        CaptureKind::Window { .. } => "🖼",
        CaptureKind::Camera { .. } => "🎥",
        CaptureKind::Browser { .. } => "🌐",
        CaptureKind::Image { .. } => "🖼",
    }
}

impl TabViewer for ObsNextApp {
    type Tab = Panel;

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        tab.title().into()
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Self::Tab) {
        match tab {
            Panel::Preview => {
                ui.vertical_centered(|ui| {
                    ui.add_space(8.0);
                    let desc = self.compositor.preview_description();
                    ui.label(RichText::new(desc).small().color(MUTED));
                    ui.add_space(6.0);

                    let now = Instant::now();
                    if now.duration_since(self.last_texture_update) > Duration::from_millis(200) {
                        if let Some(scene) = self.compositor.current_scene() {
                            if let Some(item) = scene.items.iter().find(|i| i.visible && i.source.active) {
                                if let Some(pixels) = &item.source.latest_pixels {
                                    if let Ok(buf) = pixels.try_lock() {
                                        if !buf.is_empty() {
                                            let src_w = item.source.last_frame.as_ref().map(|f| f.width as usize).unwrap_or(0);
                                            let src_h = item.source.last_frame.as_ref().map(|f| f.height as usize).unwrap_or(0);
                                            if src_w > 0 && src_h > 0 && buf.len() >= src_w * src_h * 4 {
                                                let max_w = 480usize;
                                                let scale = if src_w > max_w { src_w as f32 / max_w as f32 } else { 1.0 };
                                                let dst_w = (src_w as f32 / scale) as usize;
                                                let dst_h = (src_h as f32 / scale) as usize;
                                                let mut rgba = Vec::with_capacity(dst_w * dst_h * 4);
                                                for y in 0..dst_h {
                                                    let sy = ((y as f32 * scale) as usize).min(src_h - 1);
                                                    for x in 0..dst_w {
                                                        let sx = ((x as f32 * scale) as usize).min(src_w - 1);
                                                        let i = (sy * src_w + sx) * 4;
                                                        if i + 3 < buf.len() {
                                                            rgba.extend_from_slice(&[buf[i + 2], buf[i + 1], buf[i], buf[i + 3]]);
                                                        }
                                                    }
                                                }
                                                let color_image = egui::ColorImage::from_rgba_unmultiplied([dst_w, dst_h], &rgba);
                                                self.preview_texture = Some(ui.ctx().load_texture("preview", color_image, egui::TextureOptions::LINEAR));
                                                self.last_texture_update = now;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if let Some(tex) = &self.preview_texture {
                        let avail = ui.available_size();
                        let aspect = tex.size()[0] as f32 / tex.size()[1].max(1) as f32;
                        let max_w = (avail.x - 24.0).max(160.0);
                        let max_h = (avail.y - 40.0).max(90.0);
                        let mut w = max_w;
                        let mut h = w / aspect;
                        if h > max_h { h = max_h; w = h * aspect; }
                        egui::Frame::new()
                            .fill(Color32::from_rgb(8, 8, 10))
                            .corner_radius(6)
                            .inner_margin(2)
                            .show(ui, |ui| { ui.image((tex.id(), egui::vec2(w, h))); });
                    } else {
                        ui.add_space(40.0);
                        ui.label(RichText::new("No active capture").color(MUTED));
                    }
                });
            }
            Panel::Scenes => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Scenes").size(14.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("+").clicked() {
                            self.compositor.add_scene(Scene::new("New Scene"));
                        }
                    });
                });
                ui.add_space(6.0);
                let current = self.compositor.program_scene;
                let names: Vec<String> = self.compositor.scenes.iter().map(|s| s.name.clone()).collect();
                for (i, name) in names.iter().enumerate() {
                    let selected = current == Some(i);
                    let bg = if selected { ACCENT.linear_multiply(0.14) } else { CARD_BG };
                    let stroke = if selected { egui::Stroke::new(1.5, ACCENT) } else { egui::Stroke::new(1.0, Color32::from_rgb(38, 38, 46)) };
                    let response = egui::Frame::new()
                        .fill(bg)
                        .stroke(stroke)
                        .corner_radius(6)
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let (rect, _) = ui.allocate_exact_size(egui::vec2(48.0, 28.0), egui::Sense::hover());
                                ui.painter().rect_filled(rect, 4.0, Color32::from_rgb(14, 14, 18));
                                ui.painter().rect_stroke(rect, 4.0, egui::Stroke::new(1.0, Color32::from_rgb(44, 44, 52)), egui::StrokeKind::Inside);
                                ui.add_space(8.0);
                                ui.vertical(|ui| {
                                    ui.label(if selected {
                                        RichText::new(name).color(ACCENT).strong().size(13.0)
                                    } else {
                                        RichText::new(name).size(13.0)
                                    });
                                    ui.label(RichText::new("1920×1080").size(10.0).color(MUTED));
                                });
                            });
                        });
                    if response.response.clicked() {
                        self.compositor.set_program(i);
                    }
                    ui.add_space(4.0);
                }
            }
            Panel::Sources => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Sources").size(14.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("+").clicked() {}
                    });
                });
                ui.add_space(6.0);
                if let Some(scene) = self.compositor.current_scene() {
                    if scene.items.is_empty() {
                        ui.label(RichText::new("No sources").color(MUTED));
                    } else {
                        for item in &scene.items {
                            egui::Frame::new()
                                .fill(CARD_BG)
                                .stroke(egui::Stroke::new(1.0, Color32::from_rgb(38, 38, 46)))
                                .corner_radius(6)
                                .inner_margin(egui::Margin::symmetric(10, 5))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(source_icon(&item.source.kind));
                                        ui.add_space(6.0);
                                        ui.vertical(|ui| {
                                            ui.label(RichText::new(&item.source.name).size(13.0));
                                            let kind = match &item.source.kind {
                                                CaptureKind::Display { .. } => "Game Capture",
                                                CaptureKind::Window { .. } => "Window Capture",
                                                CaptureKind::Camera { .. } => "Video Capture",
                                                CaptureKind::Browser { .. } => "Browser Source",
                                                CaptureKind::Image { .. } => "Image Source",
                                            };
                                            ui.label(RichText::new(kind).size(10.0).color(MUTED));
                                        });
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            ui.label(RichText::new("👁").size(13.0).color(MUTED));
                                        });
                                    });
                                });
                            ui.add_space(3.0);
                        }
                    }
                }
            }
            Panel::AudioMixer => {
                ui.label(RichText::new("Audio Mixer").size(14.0).strong());
                ui.add_space(8.0);
                for (label, mut vol) in [("Desktop Audio", 0.72f32), ("Mic/Aux", 0.55f32), ("Game Audio", 0.38f32)] {
                    ui.label(RichText::new(label).size(12.0));
                    ui.add_space(2.0);
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 4.0, Color32::from_rgb(20, 20, 26));
                    let fill_w = rect.width() * vol;
                    let fill = egui::Rect::from_min_size(rect.min, egui::vec2(fill_w, rect.height()));
                    let color = if vol > 0.85 {
                        Color32::from_rgb(255, 160, 50)
                    } else if vol > 0.6 {
                        Color32::from_rgb(80, 220, 120)
                    } else {
                        ACCENT
                    };
                    ui.painter().rect_filled(fill, 4.0, color);
                    ui.add_space(3.0);
                    ui.add(egui::Slider::new(&mut vol, 0.0..=1.0).show_value(false));
                    ui.add_space(8.0);
                }
            }
            Panel::Controls => {
                ui.label(RichText::new("Controls").size(14.0).strong());
                ui.add_space(8.0);
                // Cyan-filled streaming button
                let streaming_btn = egui::Button::new(
                    RichText::new("(•)  Start Streaming").color(Color32::BLACK).strong().size(13.0)
                ).fill(ACCENT);
                if ui.add_sized([ui.available_width(), 36.0], streaming_btn).clicked() {}
                ui.add_space(6.0);
                if ui.add_sized([ui.available_width(), 32.0], egui::Button::new("Start Recording")).clicked() {}
                ui.add_space(6.0);
                if ui.add_sized([ui.available_width(), 32.0], egui::Button::new("Studio Mode")).clicked() {}
                ui.add_space(6.0);
                if ui.add_sized([ui.available_width(), 32.0], egui::Button::new("Settings")).clicked() {}
            }
            Panel::MultiOutput => {
                ui.label(RichText::new("Multi-Output").size(14.0).strong());
                ui.add_space(8.0);
                let mut to_remove = None;
                for (i, output) in self.outputs.iter_mut().enumerate() {
                    egui::Frame::new()
                        .fill(CARD_BG)
                        .stroke(egui::Stroke::new(1.0, Color32::from_rgb(38, 38, 46)))
                        .corner_radius(6)
                        .inner_margin(10)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&output.name).strong());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let color = if output.status.is_live() { ACCENT } else { MUTED };
                                    ui.label(RichText::new(output.status.label()).color(color));
                                });
                            });
                            ui.add_space(6.0);
                            match &mut output.sink {
                                OutputSink::Rtmp { server, key } => {
                                    ui.horizontal(|ui| {
                                        ui.label("Server:");
                                        ui.add(egui::TextEdit::singleline(server).desired_width(180.0));
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label("Key:");
                                        ui.add(egui::TextEdit::singleline(key).password(true).desired_width(180.0));
                                    });
                                }
                                OutputSink::File { path } => {
                                    ui.horizontal(|ui| {
                                        ui.label("Path:");
                                        ui.add(egui::TextEdit::singleline(path).desired_width(180.0));
                                    });
                                }
                                OutputSink::VirtualCam => { ui.label("Virtual Camera"); }
                            }
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.label("Bitrate:");
                                ui.add(egui::DragValue::new(&mut output.encoder.bitrate).range(100..=50000).suffix(" kbps"));
                            });
                            let mut independent = matches!(output.encoder.mode, EncoderMode::Independent);
                            if ui.checkbox(&mut independent, "Independent encoder").changed() {
                                output.encoder.mode = if independent { EncoderMode::Independent } else { EncoderMode::Shared };
                            }
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                if ui.button(if output.status.is_live() { "Stop" } else { "Start" }).clicked() {
                                    if output.status.is_live() { output.stop(); } else { let _ = output.start(); }
                                }
                                if ui.button("Remove").clicked() { to_remove = Some(i); }
                            });
                        });
                    ui.add_space(6.0);
                }
                if let Some(i) = to_remove { self.outputs.remove(i); }
                ui.horizontal(|ui| {
                    if ui.button("+ Twitch").clicked() { self.outputs.push(Output::rtmp("Twitch", "rtmp://live.twitch.tv/app", "", 6000, false)); }
                    if ui.button("+ YouTube").clicked() { self.outputs.push(Output::rtmp("YouTube", "rtmp://a.rtmp.youtube.com/live2", "", 6000, false)); }
                    if ui.button("+ Recording").clicked() { self.outputs.push(Output::file("Recording", "", 6000, false)); }
                });
            }
        }
    }

    fn closeable(&mut self, tab: &mut Self::Tab) -> bool {
        !matches!(tab, Panel::Preview)
    }
}

impl ObsNextApp {
    fn parse_obs_collection(path: &str) -> Result<ImportSummary, String> {
        let data = fs::read_to_string(path).map_err(|e| format!("Failed to read file: {}", e))?;
        let json: Value = serde_json::from_str(&data).map_err(|e| format!("Invalid JSON: {}", e))?;
        let collection_name = json.get("name").and_then(|v| v.as_str()).unwrap_or("Untitled Collection").to_string();
        let mut all_sources: HashMap<String, (String, String)> = HashMap::new();
        if let Some(sources) = json.get("sources").and_then(|v| v.as_array()) {
            for src in sources {
                if let (Some(name), Some(id)) = (src.get("name").and_then(|v| v.as_str()), src.get("id").and_then(|v| v.as_str())) {
                    let versioned = src.get("versioned_id").and_then(|v| v.as_str()).unwrap_or(id);
                    all_sources.insert(name.to_string(), (id.to_string(), versioned.to_string()));
                }
            }
        }
        let mut scenes = Vec::new();
        let mut total_sources = 0;
        let mut total_nested = 0;
        let mut total_unknown = 0;
        if let Some(sources) = json.get("sources").and_then(|v| v.as_array()) {
            for src in sources {
                if let Some(id) = src.get("id").and_then(|v| v.as_str()) {
                    if id == "scene" || id == "group" {
                        let scene_name = src.get("name").and_then(|v| v.as_str()).unwrap_or("Unnamed").to_string();
                        let mut scene_sources = Vec::new();
                        let mut nested_count = 0;
                        let mut unknown_count = 0;
                        if let Some(items) = src.get("settings").and_then(|s| s.get("items")).and_then(|i| i.as_array()) {
                            for item in items {
                                if let Some(src_name) = item.get("name").and_then(|v| v.as_str()) {
                                    let (src_id, src_type) = all_sources.get(src_name).cloned().unwrap_or(("unknown".into(), "unknown".into()));
                                    let is_nested = src_id == "scene" || src_id == "group";
                                    if is_nested { nested_count += 1; }
                                    if src_type == "unknown" { unknown_count += 1; }
                                    scene_sources.push(SourceInfo {
                                        name: src_name.to_string(),
                                        source_type: if is_nested { format!("nested {}", src_type) } else { src_type },
                                        is_nested,
                                    });
                                }
                            }
                        }
                        total_sources += scene_sources.len();
                        total_nested += nested_count;
                        total_unknown += unknown_count;
                        scenes.push(ImportedScene { name: scene_name, sources: scene_sources, nested_count, unknown_count });
                    }
                }
            }
        }
        if scenes.is_empty() { return Err("No scenes found".into()); }
        Ok(ImportSummary { collection_name, scenes, total_sources, total_nested, total_unknown })
    }
}
