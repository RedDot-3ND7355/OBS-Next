use egui_dock::{DockArea, DockState, NodeIndex, Style, TabViewer};
use egui::{Color32, Context, RichText, Rounding, Stroke, Ui};
use serde::{Deserialize, Serialize};
use std::fs;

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
struct Output {
    name: String,
    status: String,
    live: bool,
}

impl Output {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            status: "Idle".to_string(),
            live: false,
        }
    }
}

pub struct ObsNextApp {
    dock_state: DockState<Panel>,
    selected_scene: usize,
    outputs: Vec<Output>,
}

impl ObsNextApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_theme(&cc.egui_ctx);

        let dock_state = Self::load_layout().unwrap_or_else(|| {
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

        Self {
            dock_state,
            selected_scene: 0,
            outputs: vec![
                Output::new("Twitch"),
                Output::new("YouTube"),
                Output::new("Local Recording"),
            ],
        }
    }

    fn load_layout() -> Option<DockState<Panel>> {
        let path = "layout.json";
        if let Ok(data) = fs::read_to_string(path) {
            serde_json::from_str(&data).ok()
        } else {
            None
        }
    }

    fn save_layout(&self) {
        if let Ok(json) = serde_json::to_string_pretty(&self.dock_state) {
            let _ = fs::write("layout.json", json);
        }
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
                        ui.close_menu();
                    }
                    if ui.button("Quit").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
                ui.menu_button("Layouts", |ui| {
                    if ui.button("Save Current Layout").clicked() {
                        self.save_layout();
                        ui.close_menu();
                    }
                    if ui.button("Load Layout").clicked() {
                        if let Some(loaded) = Self::load_layout() {
                            self.dock_state = loaded;
                        }
                        ui.close_menu();
                    }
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
                    if ui.button("Multi-Output Panel").clicked() {
                        ui.close_menu();
                    }
                });
            });
        });

        let style = Style::from_egui(ctx.style().as_ref());

        DockArea::new(&mut self.dock_state)
            .style(style)
            .show(
                ctx,
                &mut PanelViewer {
                    selected_scene: &mut self.selected_scene,
                    outputs: &mut self.outputs,
                },
            );
    }
}

struct PanelViewer<'a> {
    selected_scene: &'a mut usize,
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
                    ui.label(RichText::new("Main preview stays large and focused").weak());
                });
            }
            Panel::Scenes => {
                ui.heading("Scenes");
                ui.separator();
                ui.add_space(4.0);

                let scenes = ["Gaming", "Just Chatting", "IRL", "Starting Soon"];
                for (i, name) in scenes.iter().enumerate() {
                    let selected = *self.selected_scene == i;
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
                                    RichText::new(*name)
                                        .color(Color32::from_rgb(0, 212, 255))
                                        .strong()
                                } else {
                                    RichText::new(*name)
                                };
                                ui.label(text);
                            });
                        });

                    if response.response.clicked() {
                        *self.selected_scene = i;
                    }
                    ui.add_space(4.0);
                }

                ui.add_space(8.0);
                if ui.button("+ Add Scene").clicked() {}
            }
            Panel::Sources => {
                ui.heading("Sources");
                ui.separator();
                ui.add_space(4.0);

                for source in ["Display Capture", "Webcam", "Browser Source", "Text Overlay"] {
                    egui::Frame::none()
                        .fill(Color32::from_rgb(40, 40, 40))
                        .rounding(Rounding::same(6.0))
                        .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                        .show(ui, |ui| {
                            ui.label(source);
                        });
                    ui.add_space(4.0);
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
                    let status_color = if output.live {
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
                                    ui.label(RichText::new(&output.status).color(status_color).small());
                                });
                            });
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                let btn_text = if output.live { "Stop" } else { "Start" };
                                if ui.small_button(btn_text).clicked() {
                                    output.live = !output.live;
                                    output.status = if output.live { "Live".into() } else { "Idle".into() };
                                }
                            });
                        });
                    ui.add_space(6.0);
                }
            }
            Panel::MultiOutput => {
                ui.heading("Multi-Output");
                ui.separator();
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
                                    let color = if output.live {
                                        Color32::from_rgb(0, 212, 255)
                                    } else {
                                        Color32::GRAY
                                    };
                                    ui.label(RichText::new(&output.status).color(color));
                                });
                            });
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                let btn = if output.live { "Stop" } else { "Start" };
                                if ui.button(btn).clicked() {
                                    output.live = !output.live;
                                    output.status = if output.live { "Live".into() } else { "Idle".into() };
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
                if ui.button("+ Add Output").clicked() {
                    self.outputs.push(Output::new("Custom RTMP"));
                }
            }
        }
    }

    fn closeable(&mut self, tab: &mut Self::Tab) -> bool {
        !matches!(tab, Panel::Preview)
    }
}
