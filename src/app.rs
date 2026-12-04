use crate::core::{
    capture::{CaptureKind, CaptureSource},
    composite::{Compositor, Scene},
    encode::EncoderMode,
    output::{Output, OutputSink, OutputStatus},
};
use egui_dock::{DockArea, DockState, NodeIndex, Style, TabViewer};
use egui::{Color32, Context, RichText, Rounding, Stroke, Ui};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, PartialEq, Clone, Serialize, Deserialize)]
enum Panel {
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
    dock_state: DockState<Panel>,
    compositor: Compositor,
    outputs: Vec<Output>,
    imported_scenes: Vec<ImportedScene>, // for import UI only
    show_import_dialog: bool,
    import_path: String,
    import_preview: Option<ImportSummary>,
    import_error: Option<String>,
    layout_name: String,
    available_layouts: Vec<String>,
}

impl ObsNextApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_theme(&cc.egui_ctx);

        let dock_state = Self::load_layout("default").unwrap_or_else(|| {
            let mut dock_state = DockState::new(vec![Panel::Preview]);
            dock_state.main_surface_mut().split_left(
                NodeIndex::root(),
                0.20,
                vec![Panel::Scenes, Panel::Sources],
            );
            dock_state.main_surface_mut().split_right(
                NodeIndex::root(),
                0.22,
                vec![Panel::AudioMixer, Panel::Controls],
            );
            dock_state
        });

        // Build compositor with default scenes that have real CaptureSources
        let mut compositor = Compositor::default();

        let mut gaming = Scene::new("Gaming");
        let mut display = CaptureSource::display("Display Capture", 0);
        let _ = display.start();
        gaming.add_item(display);
        gaming.add_item(CaptureSource {
            name: "Webcam".into(),
            kind: CaptureKind::Camera { device_id: "default".into() },
            active: false,
        });
        compositor.add_scene(gaming);

        let mut chatting = Scene::new("Just Chatting");
        chatting.add_item(CaptureSource {
            name: "Webcam".into(),
            kind: CaptureKind::Camera { device_id: "default".into() },
            active: false,
        });
        chatting.add_item(CaptureSource {
            name: "Browser Source".into(),
            kind: CaptureKind::Browser { url: "about:blank".into() },
            active: false,
        });
        compositor.add_scene(chatting);

        let mut irl = Scene::new("IRL");
        irl.add_item(CaptureSource {
            name: "Camera".into(),
            kind: CaptureKind::Camera { device_id: "default".into() },
            active: false,
        });
        compositor.add_scene(irl);

        let mut starting = Scene::new("Starting Soon");
        starting.add_item(CaptureSource {
            name: "Text Overlay".into(),
            kind: CaptureKind::Image { path: "".into() },
            active: false,
        });
        compositor.add_scene(starting);

        let mut app = Self {
            dock_state,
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
        if let Ok(json) = serde_json::to_string_pretty(&self.dock_state) {
            let _ = fs::write(Self::layout_path(name), json);
        }
    }

    fn parse_obs_collection(path: &str) -> Result<ImportSummary, String> {
        let data = fs::read_to_string(path).map_err(|e| format!("Failed to read file: {}", e))?;
        let json: Value = serde_json::from_str(&data).map_err(|e| format!("Invalid JSON: {}", e))?;

        let collection_name = json
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Untitled Collection")
            .to_string();

        let mut all_sources: HashMap<String, (String, String)> = HashMap::new();
        if let Some(sources) = json.get("sources").and_then(|v| v.as_array()) {
            for src in sources {
                if let (Some(name), Some(id)) = (
                    src.get("name").and_then(|v| v.as_str()),
                    src.get("id").and_then(|v| v.as_str()),
                ) {
                    let versioned = src
                        .get("versioned_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or(id);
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
                        let scene_name = src
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("Unnamed")
                            .to_string();

                        let mut scene_sources = Vec::new();
                        let mut nested_count = 0;
                        let mut unknown_count = 0;

                        if let Some(items) = src
                            .get("settings")
                            .and_then(|s| s.get("items"))
                            .and_then(|i| i.as_array())
                        {
                            for item in items {
                                if let Some(src_name) = item.get("name").and_then(|v| v.as_str()) {
                                    let (src_id, src_type) = all_sources
                                        .get(src_name)
                                        .cloned()
                                        .unwrap_or(("unknown".into(), "unknown".into()));

                                    let is_nested = src_id == "scene" || src_id == "group";
                                    if is_nested {
                                        nested_count += 1;
                                    }
                                    if src_type == "unknown" {
                                        unknown_count += 1;
                                    }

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

fn setup_theme(ctx: &Context) {
    let mut style = (*ctx.style()).clone();

    style.visuals.panel_fill = Color32::from_rgb(26, 26, 26);
    style.visuals.window_fill = Color32::from_rgb(32, 32, 32);
    style.visuals.extreme_bg_color = Color32::from_rgb(18, 18, 18);
    style.visuals.faint_bg_color = Color32::from_rgb(40, 40, 40);

    let cyan = Color32::from_rgb(0, 212, 255);
    style.visuals.selection.bg_fill = cyan.linear_multiply(0.25);
    style.visuals.selection.stroke = Stroke::new(1.0, cyan);
    style.visuals.hyperlink_color = cyan;
    style.visuals.widgets.active.bg_fill = cyan.linear_multiply(0.3);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(50, 50, 50);

    style.visuals.widgets.noninteractive.rounding = Rounding::same(6.0);
    style.visuals.widgets.inactive.rounding = Rounding::same(6.0);
    style.visuals.widgets.hovered.rounding = Rounding::same(6.0);
    style.visuals.widgets.active.rounding = Rounding::same(6.0);
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);

    ctx.set_style(style);
}

impl eframe::App for ObsNextApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        egui::TopBottomPanel::top("menu_bar").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Import OBS Scenes...").clicked() {
                        self.show_import_dialog = true;
                        self.import_preview = None;
                        self.import_error = None;
                        ui.close_menu();
                    }
                    if ui.button("Quit").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
                ui.menu_button("Layouts", |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Name:");
                        ui.add(egui::TextEdit::singleline(&mut self.layout_name).desired_width(120.0));
                    });
                    ui.separator();
                    if ui.button("Save Current Layout").clicked() {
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
                                self.dock_state = loaded;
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
                        dock_state.main_surface_mut().split_left(
                            NodeIndex::root(),
                            0.20,
                            vec![Panel::Scenes, Panel::Sources],
                        );
                        dock_state.main_surface_mut().split_right(
                            NodeIndex::root(),
                            0.22,
                            vec![Panel::AudioMixer, Panel::Controls],
                        );
                        self.dock_state = dock_state;
                        ui.close_menu();
                    }
                });
                ui.menu_button("View", |ui| {
                    ui.label(RichText::new("Drag any tab to undock it into a floating window.").weak());
                    ui.add_space(4.0);
                    if ui.button("Multi-Output Panel").clicked() {
                        ui.close_menu();
                    }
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
                        ui.add_space(8.0);
                        ui.label(RichText::new(format!("Collection: {}", summary.collection_name)).strong());
                        ui.add_space(4.0);
                        ui.label(format!(
                            "{} scene(s) · {} source(s) · {} nested · {} unknown",
                            summary.scenes.len(),
                            summary.total_sources,
                            summary.total_nested,
                            summary.total_unknown
                        ));
                        if summary.total_unknown > 0 || summary.total_nested > 0 {
                            ui.colored_label(
                                Color32::from_rgb(255, 180, 80),
                                "Nested scenes/groups and unknown types are noted below",
                            );
                        }
                        ui.add_space(4.0);

                        egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                            for scene in &summary.scenes {
                                ui.label(RichText::new(&scene.name).strong());
                                if scene.nested_count > 0 || scene.unknown_count > 0 {
                                    ui.label(
                                        RichText::new(format!(
                                            "  ({} nested, {} unknown)",
                                            scene.nested_count, scene.unknown_count
                                        ))
                                        .small()
                                        .weak(),
                                    );
                                }
                                for src in &scene.sources {
                                    let color = if src.is_nested || src.source_type.contains("unknown") {
                                        Color32::from_rgb(255, 180, 80)
                                    } else {
                                        Color32::WHITE
                                    };
                                    ui.colored_label(
                                        color,
                                        format!("    • {} ({})", src.name, src.source_type),
                                    );
                                }
                                ui.add_space(6.0);
                            }
                        });

                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if ui.button(RichText::new("Import").color(Color32::from_rgb(0, 212, 255))).clicked() {
                                // Convert imported scenes into compositor scenes
                                self.compositor.scenes.clear();
                                for imp in &summary.scenes {
                                    let mut scene = Scene::new(&imp.name);
                                    for src in &imp.sources {
                                        if !src.is_nested {
                                            let kind = match src.source_type.as_str() {
                                                "monitor_capture" => CaptureKind::Display { index: 0 },
                                                "dshow_input" | "av_capture_input" => CaptureKind::Camera { device_id: "default".into() },
                                                "browser_source" => CaptureKind::Browser { url: "".into() },
                                                "image_source" => CaptureKind::Image { path: "".into() },
                                                _ => CaptureKind::Image { path: "".into() },
                                            };
                                            scene.add_item(CaptureSource {
                                                name: src.name.clone(),
                                                kind,
                                                active: false,
                                            });
                                        }
                                    }
                                    self.compositor.add_scene(scene);
                                }
                                self.compositor.set_program(0);
                                self.show_import_dialog = false;
                            }
                            if ui.button("Cancel").clicked() {
                                self.show_import_dialog = false;
                            }
                        });
                    } else if self.import_error.is_none() {
                        ui.add_space(8.0);
                        ui.label(RichText::new("Enter a path or click Browse, then Preview").weak());
                    }
                });
        }

        let style = Style::from_egui(ctx.style().as_ref());

        DockArea::new(&mut self.dock_state)
            .style(style)
            .show(
                ctx,
                &mut PanelViewer {
                    compositor: &mut self.compositor,
                    outputs: &mut self.outputs,
                },
            );
    }
}

struct PanelViewer<'a> {
    compositor: &'a mut Compositor,
    outputs: &'a mut Vec<Output>,
}

impl<'a> TabViewer for PanelViewer<'a> {
    type Tab = Panel;

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        tab.title().into()
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Self::Tab) {
        match tab {
            Panel::Preview => {
                ui.centered_and_justified(|ui| {
                    ui.add_space(20.0);
                    ui.label(
                        RichText::new("Program Preview")
                            .size(28.0)
                            .color(Color32::from_rgb(180, 180, 180)),
                    );
                    ui.add_space(8.0);
                    let desc = self.compositor.preview_description();
                    ui.label(RichText::new(desc).weak());
                    ui.add_space(12.0);
                    ui.label(RichText::new("Tip: Drag panel tabs to undock them into floating windows.").small().weak());
                });
            }
            Panel::Scenes => {
                ui.heading("Scenes");
                ui.separator();
                ui.add_space(4.0);

                let current = self.compositor.program_scene;
                for (i, scene) in self.compositor.scenes.iter().enumerate() {
                    let selected = current == Some(i);
                    let bg = if selected {
                        Color32::from_rgb(0, 212, 255).linear_multiply(0.15)
                    } else {
                        Color32::from_rgb(40, 40, 40)
                    };

                    let response = egui::Frame::none()
                        .fill(bg)
                        .rounding(Rounding::same(6.0))
                        .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let text = if selected {
                                    RichText::new(&scene.name)
                                        .color(Color32::from_rgb(0, 212, 255))
                                        .strong()
                                } else {
                                    RichText::new(&scene.name)
                                };
                                ui.label(text);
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
                ui.heading("Sources");
                ui.separator();
                ui.add_space(4.0);

                if let Some(scene) = self.compositor.current_scene() {
                    if scene.items.is_empty() {
                        ui.label(RichText::new("No sources in this scene").weak());
                    } else {
                        for item in &scene.items {
                            egui::Frame::none()
                                .fill(Color32::from_rgb(40, 40, 40))
                                .rounding(Rounding::same(6.0))
                                .inner_margin(egui::Margin::symmetric(8.0, 6.0))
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
                                            ui.label(RichText::new(kind_label).small().weak());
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
                ui.heading("Audio Mixer");
                ui.separator();
                ui.add_space(6.0);

                for (label, mut volume) in [("Desktop Audio", 0.75f32), ("Mic/Aux", 0.60f32)] {
                    ui.label(RichText::new(label).strong());
                    ui.add(egui::Slider::new(&mut volume, 0.0..=1.0).show_value(false));
                    ui.add_space(8.0);
                }
            }
            Panel::Controls => {
                ui.heading("Controls");
                ui.separator();
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    if ui
                        .button(RichText::new("Start Streaming").color(Color32::from_rgb(0, 212, 255)))
                        .clicked()
                    {}
                    if ui.button("Start Recording").clicked() {}
                });

                ui.add_space(12.0);
                ui.label(RichText::new("Outputs").weak());
                ui.add_space(4.0);

                for output in self.outputs.iter_mut() {
                    let status_color = if output.status.is_live() {
                        Color32::from_rgb(0, 212, 255)
                    } else {
                        Color32::from_rgb(120, 120, 120)
                    };

                    egui::Frame::none()
                        .fill(Color32::from_rgb(40, 40, 40))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(8.0)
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
                            ui.horizontal(|ui| {
                                let btn_text = if output.status.is_live() { "Stop" } else { "Start" };
                                if ui.small_button(btn_text).clicked() {
                                    if output.status.is_live() {
                                        output.stop();
                                    } else {
                                        let _ = output.start();
                                    }
                                }
                            });
                        });
                    ui.add_space(6.0);
                }
            }
            Panel::MultiOutput => {
                ui.heading("Multi-Output");
                ui.separator();
                ui.add_space(4.0);
                ui.label(RichText::new("Independent encoder = separate encode per output (higher CPU). Shared = one encode, multiple destinations.").small().weak());
                ui.add_space(8.0);

                let mut to_remove = None;
                for (i, output) in self.outputs.iter_mut().enumerate() {
                    egui::Frame::none()
                        .fill(Color32::from_rgb(40, 40, 40))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(10.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&output.name).strong());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let color = if output.status.is_live() {
                                        Color32::from_rgb(0, 212, 255)
                                    } else {
                                        Color32::GRAY
                                    };
                                    ui.label(RichText::new(output.status.label()).color(color));
                                });
                            });
                            ui.add_space(6.0);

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

                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.label("Bitrate:");
                                ui.add(egui::DragValue::new(&mut output.encoder.bitrate).range(100..=50000).suffix(" kbps"));
                            });
                            ui.add_space(4.0);
                            let mut independent = matches!(output.encoder.mode, EncoderMode::Independent);
                            if ui.checkbox(&mut independent, "Independent encoder").changed() {
                                output.encoder.mode = if independent { EncoderMode::Independent } else { EncoderMode::Shared };
                            }

                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                let btn = if output.status.is_live() { "Stop" } else { "Start" };
                                if ui.button(btn).clicked() {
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

                ui.add_space(4.0);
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
