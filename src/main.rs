mod app;
mod core;
mod plugin_protocol;
mod ui;

/// OBS Next's settings folder (outside any project folder, so stream keys
/// never end up in git):
/// - Windows: `%APPDATA%\OBS-Next`
/// - Linux/macOS: `$XDG_CONFIG_HOME/obs-next` or `~/.config/obs-next`
pub fn app_config_dir() -> std::path::PathBuf {
    use std::path::PathBuf;
    if let Some(dir) = std::env::var_os("APPDATA") {
        PathBuf::from(dir).join("OBS-Next")
    } else if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME") {
        PathBuf::from(dir).join("obs-next")
    } else if let Some(home) = std::env::var_os("HOME") {
        PathBuf::from(home).join(".config").join("obs-next")
    } else {
        PathBuf::from("config")
    }
}

fn main() -> eframe::Result<()> {
    // Zero-copy capture shares textures between D3D11 (screen capture) and
    // D3D12, so prefer wgpu's DX12 backend on Windows. Setting the WGPU_BACKEND
    // environment variable still overrides this (handy for debugging).
    let mut wgpu_options = eframe::egui_wgpu::WgpuConfiguration::default();
    #[cfg(windows)]
    if std::env::var_os("WGPU_BACKEND").is_none() {
        if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut wgpu_options.wgpu_setup {
            setup.instance_descriptor.backends = eframe::wgpu::Backends::DX12;
        }
    }

    // No vsync wait on present: floating panels are egui "immediate"
    // viewports, presented one after another in each frame, so with vsync
    // every extra window waited for another refresh (two windows: half the
    // frame rate, stutter everywhere). Repaints are still paced by the app
    // (render thread + 30 fps UI timer), and Windows composites these
    // (transparent, windowed) surfaces itself, so there's no tearing.
    wgpu_options.present_mode = eframe::wgpu::PresentMode::AutoNoVsync;

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("OBS Next")
            .with_inner_size([1600.0, 940.0])
            .with_min_inner_size([1100.0, 680.0])
            // Custom title bar: OBS Next draws its own caption + window controls.
            .with_decorations(false)
            // Transparent so the window corners can be rounded.
            .with_transparent(true),
        // GPU compositor needs wgpu (DX12/Vulkan on Windows).
        renderer: eframe::Renderer::Wgpu,
        wgpu_options,
        ..Default::default()
    };

    eframe::run_native(
        "OBS Next",
        options,
        Box::new(|cc| Ok(Box::new(app::ObsNextApp::new(cc)))),
    )
}
