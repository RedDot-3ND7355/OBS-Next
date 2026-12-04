use egui_dock::{DockArea, DockState, NodeIndex, Style, TabViewer};
use egui::{Color32, Context, RichText, Rounding, Stroke, Ui};

#[derive(Debug, PartialEq, Clone)]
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

pub struct ObsNextApp {
    dock_state: DockState<Panel>,
    selected_scene: usize,
}

impl ObsNextApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Apply custom dark theme with cyan accents to match mockups
        setup_theme(&cc.egui_ctx);

        let mut dock_state = DockState::new(vec![Panel::Preview]);

        // Left: Scenes + Sources
        dock_state.main_surface_mut().split_left(
            NodeIndex::root(),
            0.20,
            vec![Panel::Scenes, Panel::Sources],
        );

        // Right: Audio Mixer + Controls
        dock_state.main_surface_mut().split_right(
            NodeIndex::root(),
            0.22,
            vec![Panel::AudioMixer, Panel::Controls],
        );

        Self {
            dock_state,
            selected_scene: 0,
        }
    }
}

fn setup_theme(ctx: &Context) {
    let mut style = (*ctx.style()).clone();

    // Dark charcoal background
    style.visuals.panel_fill = Color32::from_rgb(26, 26, 26);
    style.visuals.window_fill = Color32::from_rgb(32, 32, 32);
    style.visuals.extreme_bg_color = Color32::from_rgb(18, 18, 18);
    style.visuals.faint_bg_color = Color32::from_rgb(40, 40, 40);

    // Cyan accent
    let cyan = Color32::from_rgb(0, 212, 255);
    style.visuals.selection.bg_fill = cyan.linear_multiply(0.25);
    style.visuals.selection.stroke = Stroke::new(1.0, cyan);
    style.visuals.hyperlink_color = cyan;
    style.visuals.widgets.active.bg_fill = cyan.linear_multiply(0.3);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(50, 50, 50);

    // More rounding and spacing for modern look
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
                        ui.close_menu();
                    }
                    if ui.button("Reset to Default").clicked() {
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
            .show(ctx, &mut PanelViewer { selected_scene: &mut self.selected_scene });
    }
}

struct PanelViewer<'a> {
    selected_scene: &'a mut usize,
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
                    ui.label(RichText::new("Program Preview").size(28.0).color(Color32::from_rgb(180, 180, 180)));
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

                    let response = ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), 36.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add_space(8.0);
                            ui.label(if selected {
                                RichText::new(*name).color(Color32::from_rgb(0, 212, 255)).strong()
                            } else {
                                RichText::new(*name)
                            });
                        },
                    );

                    if response.response.clicked() {
                        *self.selected_scene = i;
                    }

                    // Draw card background
                    ui.painter().rect_filled(
                        response.response.rect,
                        Rounding::same(6.0),
                        bg,
                    );
                    // Re-draw text on top (simple approach)
                    ui.allocate_ui_with_layout(
                        response.response.rect.size(),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add_space(8.0);
                            ui.label(if selected {
                                RichText::new(*name).color(Color32::from_rgb(0, 212, 255)).strong()
                            } else {
                                RichText::new(*name)
                            });
                        },
                    );

                    ui.add_space(4.0);
                }

                ui.add_space(8.0);
                if ui.button("+ Add Scene").clicked() {}
            }
            Panel::Sources => {
                ui.heading("Sources");
                ui.separator();
                ui.add_space(4.0);
                for source in ["Display Capture", "Webcam", "Browser Source", "Text"] {
                    ui.label(source);
                    ui.add_space(2.0);
                }
                ui.add_space(8.0);
                if ui.button("+ Add Source").clicked() {}
            }
            Panel::AudioMixer => {
                ui.heading("Audio Mixer");
                ui.separator();
                ui.add_space(4.0);
                ui.label("Desktop Audio");
                ui.add(egui::Slider::new(&mut 0.75f32, 0.0..=1.0).text(""));
                ui.add_space(6.0);
                ui.label("Mic/Aux");
                ui.add(egui::Slider::new(&mut 0.6f32, 0.0..=1.0).text(""));
            }
            Panel::Controls => {
                ui.heading("Controls");
                ui.separator();
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Start Streaming").color(Color32::from_rgb(0, 212, 255))).clicked() {}
                    if ui.button("Start Recording").clicked() {}
                });
                ui.add_space(12.0);
                ui.label(RichText::new("Outputs").weak());
                ui.add_space(4.0);

                // Multi-output cards
                for (name, status, color) in [
                    ("Twitch", "Ready", Color32::from_rgb(100, 100, 100)),
                    ("YouTube", "Idle", Color32::from_rgb(80, 80, 80)),
                    ("Local Rec", "Idle", Color32::from_rgb(80, 80, 80)),
                ] {
                    egui::Frame::none()
                        .fill(Color32::from_rgb(40, 40, 40))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(name).strong());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(RichText::new(status).color(color).small());
                                });
                            });
                        });
                    ui.add_space(6.0);
                }
            }
            Panel::MultiOutput => {
                ui.heading("Multi-Output");
                ui.separator();
                ui.add_space(8.0);
                ui.label("Configure destinations here");
                ui.add_space(8.0);
                if ui.button("+ Add Output").clicked() {}
            }
        }
    }

    fn closeable(&mut self, tab: &mut Self::Tab) -> bool {
        !matches!(tab, Panel::Preview)
    }
}
