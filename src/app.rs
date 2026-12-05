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
const CARD_BG: Color32 = Color32::from_rgb(38, 38, 42);
const CARD_BG_HOVER: Color32 = Color32::from_rgb(48, 48, 54);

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
            0.22,
            vec![Panel::Scenes],
        );
        dock_state.main_surface_mut().split_below(
            left_node,
            0.55,
            vec![Panel::Sources],
        );
        dock_state.main_surface_mut().split_right(
            preview_node,
            0.78,
            vec![Panel::AudioMixer, Panel::Controls],
        );

        let mut compositor = Compositor::default();

        let mut gaming = Scene::new("Gaming");
        let mut display = CaptureSource::display("Display Capture", 0);
        let _ = display.start();
        gaming.add_item(display);
        gaming.add_item(CaptureSource::camera("Webcam", "default"));
        compositor.add_scene(gaming);

        let mut chatting = Scene::new("Just Chatting");
        chatting.add_item(CaptureSource::camera("Webcam", "default"));
        chatting.add_item(CaptureSource::browser("Browser Source", "about:blank"));
        compositor.add_scene(chatting);

        let mut irl = Scene::new("IRL");
        irl.add_item(CaptureSource::camera("Camera", "default"));
        compositor.add_scene(irl);

        let mut starting = Scene::new("Starting Soon");
        starting.add_item(CaptureSource::image("Text Overlay", ""));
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
        let path = Self::layout_path(name);
        if let Ok(data) = fs::read_to_string(&path) {
            serde_json::from_str(&data).ok()
        } else {
            None
        }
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
    style.visuals.override_text_color = Some(Color32::from_rgb(230, 230, 235));
    style.visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(28, 28, 32);
    style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(42, 42, 48);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(52, 52, 60);
    style.visuals.widgets.active.bg_fill = ACCENT;
    style.visuals.selection.bg_fill = ACCENT.linear_multiply(0.22);
    style.visuals.window_fill = Color32::from_rgb(20, 20, 24);
    style.visuals.panel_fill = Color32::from_rgb(24, 24, 28);
    style.visuals.extreme_bg_color = Color32::from_rgb(16, 16, 18);
    style.visuals.faint_bg_color = Color32::from_rgb(32, 32, 36);
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    ctx.set_style(style);
}

impl eframe::App for ObsNextApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.compositor.tick();
        ctx.request_repaint_after(Duration::from_millis(100));

        egui::TopBottomPanel::top("menu_bar").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Import OBS Scene Collection...").clicked() {
                        self.show_import_dialog = true;
                        ui.close_menu();
                    }
                    ui.separator();
                    ui.label("Layout name:");
                    ui.add(egui::TextEdit::singleline(&mut self.layout_name).desired_width(140.0));
                    if ui.button("Save Layout").clicked() {
                        if !self.layout_name.trim().is_empty() {
                            self.save_layout(&self.layout_name);
                            self.refresh_layouts();
                        }
                        ui.close_menu();
                    }
                    ui.separator();
                    ui.label(RichText::new("Load Layout").weak());
                    for name in self.available_layouts.clone() {
                        if ui.button(&name).clicked() {
                            if let Some(loaded) = Self::load_layout(&name) {
                                self.dock_state = Some(loaded);
                                self.layout_name = name;
                            }
                            ui.close_menu();
                        }
                    }
                    if self.available_layouts.is_empty() {
                        ui.label(RichText::new("No saved layouts").weak());
                    }
                    ui.separator();
                    if ui.button("Reset to Default").clicked() {
                        let mut dock_state = DockState::new(vec![Panel::Preview]);
                        let [preview_node, left_node] = dock_state.main_surface_mut().split_left(
                            NodeIndex::root(),
                            0.22,
                            vec![Panel::Scenes],
                        );
                        dock_state.main_surface_mut().split_below(
                            left_node,
                            0.55,
                            vec![Panel::Sources],
                        );
                        dock_state.main_surface_mut().split_right(
                            preview_node,
                            0.78,
                            vec![Panel::AudioMixer, Panel::Controls],
                        );
                        self.dock_state = Some(dock_state);
                        ui.close_menu();
                    }
                });
                ui.menu_button("View", |ui| {
                    ui.label(RichText::new("Drag any tab to undock it into a floating window.").weak());
                });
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
                            Ok(preview) => {
                                self.import_preview = Some(preview);
                                self.import_error = None;
                            }
                            Err(e) => {
                                self.import_error = Some(e);
                                self.import_preview = None;
                            }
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
                        ui.label(format!(
                            "{} scene(s) · {} source(s) · {} nested · {} unknown",
                            summary.scenes.len(),
                            summary.total_sources,
                            summary.total_nested,
                            summary.total_unknown
                        ));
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

impl TabViewer for ObsNextApp {
    type Tab = Panel;

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        tab.title().into()
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Self::Tab) {
        match tab {
            Panel::Preview => {
                ui.vertical_centered(|ui| {
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("Program Preview")
                            .size(18.0)
                            .color(Color32::from_rgb(200, 200, 210)),
                    );
                    ui.add_space(4.0);
                    let desc = self.compositor.preview_description();
                    ui.label(RichText::new(desc).small().weak());
                    ui.add_space(10.0);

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
                                                self.preview_texture = Some(ui.ctx().load_texture(
                                                    "preview",
                                                    color_image,
                                                    egui::TextureOptions::LINEAR,
                                                ));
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
                        let max_h = (avail.y - 60.0).max(90.0);
                        let mut w = max_w;
                        let mut h = w / aspect;
                        if h > max_h {
                            h = max_h;
                            w = h * aspect;
                        }
                        egui::Frame::new()
                            .fill(Color32::from_rgb(12, 12, 14))
                            .corner_radius(8)
                            .inner_margin(4)
                            .show(ui, |ui| {
                                ui.image((tex.id(), egui::vec2(w, h)));
                            });
                    } else {
                        ui.add_space(48.0);
                        ui.label(RichText::new("No active capture").weak());
                    }

                    ui.add_space(8.0);
                    ui.label(RichText::new("Drag panel tabs to undock them.").small().weak());
                });
            }
            Panel::Scenes => {
                ui.add_space(6.0);
                ui.label(RichText::new("Scenes").size(16.0).strong());
                ui.add_space(8.0);
                let current = self.compositor.program_scene;
                let names: Vec<String> = self.compositor.scenes.iter().map(|s| s.name.clone()).collect();
                for (i, name) in names.iter().enumerate() {
                    let selected = current == Some(i);
                    let bg = if selected {
                        ACCENT.linear_multiply(0.16)
                    } else {
                        CARD_BG
                    };
                    let stroke = if selected {
                        egui::Stroke::new(1.5, ACCENT)
                    } else {
                        egui::Stroke::NONE
                    };
                    let response = egui::Frame::new()
                        .fill(bg)
                        .stroke(stroke)
                        .corner_radius(8)
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.label(if selected {
                                RichText::new(name).color(ACCENT).strong()
                            } else {
                                RichText::new(name)
                            });
                        });
                    if response.response.clicked() {
                        self.compositor.set_program(i);
                    }
                    ui.add_space(4.0);
                }
                ui.add_space(8.0);
                if ui.button("+ Add Scene").clicked() {
                    self.compositor.add_scene(Scene::new("New Scene"));
                }
            }
            Panel::Sources => {
                ui.add_space(6.0);
                ui.label(RichText::new("Sources").size(16.0).strong());
                ui.add_space(8.0);
                if let Some(scene) = self.compositor.current_scene() {
                    if scene.items.is_empty() {
                        ui.label(RichText::new("No sources in this scene").weak());
                    } else {
                        for item in &scene.items {
                            egui::Frame::new()
                                .fill(CARD_BG)
                                .corner_radius(8)
                                .inner_margin(egui::Margin::symmetric(12, 8))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(&item.source.name);
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            let kind_label = match &item.source.kind {
                                                CaptureKind::Display { .. } => "Display",
                                                CaptureKind::Window { .. } => "Window",
                                                CaptureKind::Camera { .. } => "Camera",
                                                CaptureKind::Browser { .. } => "Browser",
                                                CaptureKind::Image { .. } => "Image",
                                            };
                                            ui.label(
                                                RichText::new(kind_label)
                                                    .size(11.0)
                                                    .color(Color32::from_rgb(140, 140, 150)),
                                            );
                                        });
                                    });
                                });
                            ui.add_space(4.0);
                        }
                    }
                }
                ui.add_space(8.0);
                if ui.button("+ Add Source").clicked() {}
            }
            Panel::AudioMixer => {
                ui.add_space(6.0);
                ui.label(RichText::new("Audio Mixer").size(16.0).strong());
                ui.add_space(10.0);
                for (label, mut volume) in [("Desktop Audio", 0.75f32), ("Mic/Aux", 0.60f32)] {
                    ui.label(RichText::new(label).strong());
                    ui.add_space(2.0);
                    ui.add(egui::Slider::new(&mut volume, 0.0..=1.0).show_value(false));
                    ui.add_space(10.0);
                }
            }
            Panel::Controls => {
                ui.add_space(6.0);
                ui.label(RichText::new("Controls").size(16.0).strong());
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Start Streaming").color(ACCENT)).clicked() {}
                    if ui.button("Start Recording").clicked() {}
                });
                ui.add_space(14.0);
                ui.label(RichText::new("Outputs").weak());
                ui.add_space(6.0);
                for output in self.outputs.iter_mut() {
                    let status_color = if output.status.is_live() {
                        ACCENT
                    } else {
                        Color32::from_rgb(120, 120, 130)
                    };
                    egui::Frame::new()
                        .fill(CARD_BG)
                        .corner_radius(8)
                        .inner_margin(10)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&output.name).strong());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(RichText::new(output.status.label()).color(status_color).small());
                                });
                            });
                            ui.add_space(2.0);
                            ui.label(format!("{} · {} kbps", output.sink.label(), output.encoder.bitrate));
                            ui.add_space(4.0);
                            if ui.small_button(if output.status.is_live() { "Stop" } else { "Start" }).clicked() {
                                if output.status.is_live() {
                                    output.stop();
                                } else {
                                    let _ = output.start();
                                }
                            }
                        });
                    ui.add_space(6.0);
                }
            }
            Panel::MultiOutput => {
                ui.add_space(6.0);
                ui.label(RichText::new("Multi-Output").size(16.0).strong());
                ui.add_space(6.0);
                ui.label(RichText::new("Independent encoder = separate encode per output. Shared = one encode, multiple destinations.").small().weak());
                ui.add_space(10.0);
                let mut to_remove = None;
                for (i, output) in self.outputs.iter_mut().enumerate() {
                    egui::Frame::new()
                        .fill(CARD_BG)
                        .corner_radius(8)
                        .inner_margin(12)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&output.name).strong());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let color = if output.status.is_live() { ACCENT } else { Color32::GRAY };
                                    ui.label(RichText::new(output.status.label()).color(color));
                                });
                            });
                            ui.add_space(8.0);
                            match &mut output.sink {
                                OutputSink::Rtmp { server, key } => {
                                    ui.horizontal(|ui| {
                                        ui.label("Server:");
                                        ui.add(egui::TextEdit::singleline(server).desired_width(220.0));
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label("Key:");
                                        ui.add(egui::TextEdit::singleline(key).password(true).desired_width(220.0));
                                    });
                                }
                                OutputSink::File { path } => {
                                    ui.horizontal(|ui| {
                                        ui.label("Path:");
                                        ui.add(egui::TextEdit::singleline(path).desired_width(220.0));
                                    });
                                }
                                OutputSink::VirtualCam => {
                                    ui.label("Virtual Camera");
                                }
                            }
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.label("Bitrate:");
                                ui.add(egui::DragValue::new(&mut output.encoder.bitrate).range(100..=50000).suffix(" kbps"));
                            });
                            let mut independent = matches!(output.encoder.mode, EncoderMode::Independent);
                            if ui.checkbox(&mut independent, "Independent encoder").changed() {
                                output.encoder.mode = if independent { EncoderMode::Independent } else { EncoderMode::Shared };
                            }
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                if ui.button(if output.status.is_live() { "Stop" } else { "Start" }).clicked() {
                                    if output.status.is_live() {
                                        output.stop();
                                    } else {
                                        let _ = output.start();
                                    }
                                }
                                if ui.button("Remove").clicked() {
                                    to_remove = Some(i);
                                }
                            });
                        });
                    ui.add_space(8.0);
                }
                if let Some(i) = to_remove {
                    self.outputs.remove(i);
                }
                ui.horizontal(|ui| {
                    if ui.button("+ Twitch").clicked() {
                        self.outputs.push(Output::rtmp("Twitch", "rtmp://live.twitch.tv/app", "", 6000, false));
                    }
                    if ui.button("+ YouTube").clicked() {
                        self.outputs.push(Output::rtmp("YouTube", "rtmp://a.rtmp.youtube.com/live2", "", 6000, false));
                    }
                    if ui.button("+ Custom RTMP").clicked() {
                        self.outputs.push(Output::rtmp("Custom RTMP", "", "", 6000, false));
                    }
                    if ui.button("+ Recording").clicked() {
                        self.outputs.push(Output::file("Recording", "", 6000, false));
                    }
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
                if let (Some(name), Some(id)) = (
                    src.get("name").and_then(|v| v.as_str()),
                    src.get("id").and_then(|v| v.as_str()),
                ) {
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
                        scenes.push(ImportedScene {
                            name: scene_name,
                            sources: scene_sources,
                            nested_count,
                            unknown_count,
                        });
                    }
                }
            }
        }

        if scenes.is_empty() {
            return Err("No scenes found in collection".into());
        }

        Ok(ImportSummary {
            collection_name,
            scenes,
            total_sources,
            total_nested,
            total_unknown,
        })
    }
}
