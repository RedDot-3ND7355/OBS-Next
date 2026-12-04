use egui_dock::{DockArea, DockState, NodeIndex, Style, TabViewer};
use egui::{Context, Ui};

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
}

impl ObsNextApp {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let mut dock_state = DockState::new(vec![Panel::Preview]);

        // Left side: Scenes + Sources
        let [_preview, left] = dock_state.main_surface_mut().split_left(
            NodeIndex::root(),
            0.22,
            vec![Panel::Scenes, Panel::Sources],
        );

        // Right side: Audio Mixer + Controls
        dock_state.main_surface_mut().split_right(
            NodeIndex::root(),
            0.25,
            vec![Panel::AudioMixer, Panel::Controls],
        );

        // Add Multi-Output as a tab on the right for now
        // (can be undocked later)

        Self { dock_state }
    }
}

impl eframe::App for ObsNextApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        egui::TopBottomPanel::top("menu_bar").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Import OBS Scenes...").clicked() {
                        // TODO: scene import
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
                        // TODO: reset dock state
                        ui.close_menu();
                    }
                });
                ui.menu_button("View", |ui| {
                    if ui.button("Multi-Output Panel").clicked() {
                        // TODO: open/focus multi-output
                        ui.close_menu();
                    }
                });
            });
        });

        let style = Style::from_egui(ctx.style().as_ref());

        DockArea::new(&mut self.dock_state)
            .style(style)
            .show(ctx, &mut PanelViewer);
    }
}

struct PanelViewer;

impl TabViewer for PanelViewer {
    type Tab = Panel;

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        tab.title().into()
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Self::Tab) {
        match tab {
            Panel::Preview => {
                ui.centered_and_justified(|ui| {
                    ui.label(egui::RichText::new("Program Preview").size(24.0).weak());
                    ui.label("Main preview area — stays focused");
                });
            }
            Panel::Scenes => {
                ui.heading("Scenes");
                ui.separator();
                for i in 1..=4 {
                    ui.selectable_label(false, format!("Scene {i}"));
                }
                if ui.button("+ Add Scene").clicked() {}
            }
            Panel::Sources => {
                ui.heading("Sources");
                ui.separator();
                ui.label("Display Capture");
                ui.label("Webcam");
                ui.label("Browser Source");
                if ui.button("+ Add Source").clicked() {}
            }
            Panel::AudioMixer => {
                ui.heading("Audio Mixer");
                ui.separator();
                ui.label("Desktop Audio");
                ui.add(egui::Slider::new(&mut 0.8f32, 0.0..=1.0).text("Volume"));
                ui.label("Mic/Aux");
                ui.add(egui::Slider::new(&mut 0.6f32, 0.0..=1.0).text("Volume"));
            }
            Panel::Controls => {
                ui.heading("Controls");
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button("Start Streaming").clicked() {}
                    if ui.button("Start Recording").clicked() {}
                });
                ui.separator();
                ui.label("Multi-Output cards will appear here");
            }
            Panel::MultiOutput => {
                ui.heading("Multi-Output");
                ui.separator();
                ui.label("Twitch — Ready");
                ui.label("YouTube — Idle");
                ui.label("Local Recording — Idle");
                if ui.button("+ Add Output").clicked() {}
            }
        }
    }

    fn closeable(&mut self, tab: &mut Self::Tab) -> bool {
        // Preview cannot be closed; others can
        !matches!(tab, Panel::Preview)
    }
}
