use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub enum CaptureKind {
    Display { index: u32 },
    Window { title: String },
    Camera { device_id: String },
    Browser { url: String },
    Image { path: String },
}

impl CaptureKind {
    pub fn label(&self) -> &'static str {
        match self {
            CaptureKind::Display { .. } => "Display Capture",
            CaptureKind::Window { .. } => "Window Capture",
            CaptureKind::Camera { .. } => "Video Capture Device",
            CaptureKind::Browser { .. } => "Browser Source",
            CaptureKind::Image { .. } => "Image Source",
        }
    }
}

#[derive(Debug, Clone)]
pub struct FrameInfo {
    pub width: u32,
    pub height: u32,
    pub timestamp_ms: u64,
    pub pixel_count: usize,
}

#[derive(Debug)]
pub struct CaptureSource {
    pub name: String,
    pub kind: CaptureKind,
    pub active: bool,
    pub last_frame: Option<FrameInfo>,
    pub latest_pixels: Option<Arc<Mutex<Vec<u8>>>>,
    stop_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl CaptureSource {
    fn with_kind(name: String, kind: CaptureKind) -> Self {
        Self {
            name,
            kind,
            active: false,
            last_frame: None,
            latest_pixels: None,
            stop_flag: None,
        }
    }

    pub fn display(name: impl Into<String>, index: u32) -> Self {
        Self::with_kind(name.into(), CaptureKind::Display { index })
    }

    pub fn window(name: impl Into<String>, title: impl Into<String>) -> Self {
        Self::with_kind(
            name.into(),
            CaptureKind::Window {
                title: title.into(),
            },
        )
    }

    pub fn camera(name: impl Into<String>, device_id: impl Into<String>) -> Self {
        Self::with_kind(
            name.into(),
            CaptureKind::Camera {
                device_id: device_id.into(),
            },
        )
    }

    pub fn browser(name: impl Into<String>, url: impl Into<String>) -> Self {
        Self::with_kind(name.into(), CaptureKind::Browser { url: url.into() })
    }

    pub fn image(name: impl Into<String>, path: impl Into<String>) -> Self {
        Self::with_kind(name.into(), CaptureKind::Image { path: path.into() })
    }

    /// New, inactive source with the same configuration.
    pub fn duplicate(&self, name: impl Into<String>) -> Self {
        Self::with_kind(name.into(), self.kind.clone())
    }

    pub fn start(&mut self) -> Result<(), String> {
        match &self.kind {
            CaptureKind::Display { index } => {
                #[cfg(windows)]
                {
                    let pixels = Arc::new(Mutex::new(Vec::new()));
                    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    self.latest_pixels = Some(pixels.clone());
                    self.stop_flag = Some(stop.clone());

                    let idx = *index;
                    thread::spawn(move || {
                        if let Err(e) = run_display_capture(idx, pixels, stop) {
                            eprintln!("Capture thread error: {}", e);
                        }
                    });

                    self.active = true;
                    Ok(())
                }
                #[cfg(not(windows))]
                {
                    self.active = true;
                    self.last_frame = Some(FrameInfo {
                        width: 1920,
                        height: 1080,
                        timestamp_ms: now_ms(),
                        pixel_count: 1920 * 1080 * 4,
                    });
                    Ok(())
                }
            }
            _ => {
                self.active = true;
                Ok(())
            }
        }
    }

    pub fn stop(&mut self) {
        self.active = false;
        if let Some(flag) = &self.stop_flag {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.latest_pixels = None;
        self.stop_flag = None;
    }

    pub fn poll_frame(&mut self) {
        if !self.active {
            return;
        }
        if let Some(pixels) = &self.latest_pixels {
            if let Ok(buf) = pixels.try_lock() {
                if !buf.is_empty() {
                    let pixel_count = buf.len() / 4;
                    let width = 1920u32;
                    let height = (pixel_count as u32) / width.max(1);
                    self.last_frame = Some(FrameInfo {
                        width,
                        height,
                        timestamp_ms: now_ms(),
                        pixel_count,
                    });
                }
            }
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(windows)]
fn run_display_capture(
    index: u32,
    pixels: Arc<Mutex<Vec<u8>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    use windows_capture::{
        capture::{Context, GraphicsCaptureApiHandler},
        frame::Frame,
        graphics_capture_api::InternalCaptureControl,
        monitor::Monitor,
        settings::{
            ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
            MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
        },
    };

    struct Handler {
        pixels: Arc<Mutex<Vec<u8>>>,
        stop: Arc<std::sync::atomic::AtomicBool>,
        frame_count: u32,
    }

    impl GraphicsCaptureApiHandler for Handler {
        type Flags = (Arc<Mutex<Vec<u8>>>, Arc<std::sync::atomic::AtomicBool>);
        type Error = Box<dyn std::error::Error + Send + Sync>;

        fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
            let (pixels, stop) = ctx.flags;
            Ok(Self {
                pixels,
                stop,
                frame_count: 0,
            })
        }

        fn on_frame_arrived(
            &mut self,
            frame: &mut Frame,
            _control: InternalCaptureControl,
        ) -> Result<(), Self::Error> {
            if self.stop.load(std::sync::atomic::Ordering::Relaxed) {
                return Ok(());
            }
            self.frame_count = self.frame_count.wrapping_add(1);
            if self.frame_count % 4 != 0 {
                return Ok(());
            }
            if let Ok(mut buf) = frame.buffer() {
                if let Ok(mut dest) = self.pixels.try_lock() {
                    dest.clear();
                    dest.extend_from_slice(buf.as_raw_buffer());
                }
            }
            Ok(())
        }
    }

    let monitors = Monitor::enumerate().map_err(|e| e.to_string())?;
    let monitor = monitors
        .get(index as usize)
        .ok_or("Monitor index out of range")?
        .clone();

    let settings = Settings::new(
        monitor,
        CursorCaptureSettings::Default,
        DrawBorderSettings::Default,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        (pixels, stop),
    );

    Handler::start(settings).map_err(|e| e.to_string())
}
