mod app;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1400.0, 900.0])
            .with_title("OBS Next"),
        ..Default::default()
    };

    eframe::run_native(
        "OBS Next",
        options,
        Box::new(|cc| Ok(Box::new(app::ObsNextApp::new(cc)))),
    )
}
