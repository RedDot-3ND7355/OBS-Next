// No console window behind the app (it's a GUI program). Logs live in
// the log viewer (⋮ → View logs…); see `console()` to see stderr too.
#![windows_subsystem = "windows"]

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

/// The window / taskbar icon (assets/icon-256.png, the glitch N on navy).
fn app_icon() -> egui::IconData {
    let empty = egui::IconData::default();
    let bytes: &[u8] = include_bytes!("../assets/icon-256.png");
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let Ok(mut reader) = decoder.read_info() else {
        return empty;
    };
    let (width, height) = (reader.info().width, reader.info().height);
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    match reader.next_frame(&mut rgba) {
        Ok(out)
            if out.color_type == png::ColorType::Rgba && out.bit_depth == png::BitDepth::Eight =>
        {
            egui::IconData {
                rgba,
                width,
                height,
            }
        }
        _ => empty,
    }
}

/// stderr (eprintln!, panics) somewhere visible when wanted: started from
/// a terminal (`cargo run`), print there; `OBS_NEXT_CONSOLE=1`, open a
/// console window of its own. Otherwise none.
fn console() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn AttachConsole(pid: u32) -> i32;
            fn AllocConsole() -> i32;
        }
        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
        let wanted = std::env::var_os("OBS_NEXT_CONSOLE").is_some_and(|v| v != "0");
        unsafe {
            if AttachConsole(ATTACH_PARENT_PROCESS) == 0 && wanted {
                AllocConsole();
            }
        }
    }
}

fn main() -> eframe::Result<()> {
    console();
    // Crash reports (kept here; the next start offers to report them).
    core::crash::start();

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

    // GPU time per compositor frame (Stats panel): timestamp queries, when
    // the GPU has them. Everything else as egui-wgpu asks for.
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut wgpu_options.wgpu_setup {
        let base = setup.device_descriptor.clone();
        setup.device_descriptor = std::sync::Arc::new(move |adapter| {
            let mut desc = base(adapter);
            if adapter
                .features()
                .contains(eframe::wgpu::Features::TIMESTAMP_QUERY)
            {
                desc.required_features |= eframe::wgpu::Features::TIMESTAMP_QUERY;
            }
            desc
        });
    }

    let options = eframe::NativeOptions {
        // Opens as the loading splash; the launcher grows it into the main
        // window once everything is loaded (app/splash.rs).
        viewport: egui::ViewportBuilder::default()
            .with_title("OBS Next")
            .with_inner_size(app::SPLASH_SIZE)
            .with_resizable(false)
            .with_icon(std::sync::Arc::new(app_icon()))
            // Custom title bar: OBS Next draws its own caption + window controls.
            .with_decorations(false)
            // Transparent so the window corners can be rounded.
            .with_transparent(true),
        // GPU compositor needs wgpu (DX12/Vulkan on Windows).
        renderer: eframe::Renderer::Wgpu,
        wgpu_options,
        centered: true,
        ..Default::default()
    };

    let result = eframe::run_native(
        "OBS Next",
        options,
        Box::new(|cc| Ok(Box::new(app::Launcher::new(cc)))),
    );
    // Closed normally: no crash prompt next time.
    core::crash::end();
    result
}
