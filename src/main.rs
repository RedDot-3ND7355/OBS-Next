mod app;
mod core;
mod ui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("OBS Next")
            .with_inner_size([1600.0, 940.0])
            .with_min_inner_size([1100.0, 680.0])
            // Custom title bar: OBS Next draws its own caption + window controls.
            .with_decorations(false)
            // Transparent so the window corners can be rounded.
            .with_transparent(true),
        ..Default::default()
    };

    eframe::run_native(
        "OBS Next",
        options,
        Box::new(|cc| Ok(Box::new(app::ObsNextApp::new(cc)))),
    )
}
