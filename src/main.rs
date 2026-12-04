mod app;
mod core;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 720.0])
            .with_min_inner_size([800.0, 600.0]),
        ..Default::default()
    };

    eframe::run_native(
        "OBS Next",
        options,
        Box::new(|cc| Ok(Box::new(app::ObsNextApp::new(cc)))),
    )
}
