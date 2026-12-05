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

/// Latest captured image, shared between the capture thread and the UI.
/// `data` is tightly packed BGRA (`width * height * 4` bytes, no row padding).
#[derive(Debug, Default)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    /// Bumped on every new frame so readers can skip work when nothing changed.
    pub seq: u64,
}

#[derive(Debug)]
pub struct CaptureSource {
    pub name: String,
    pub kind: CaptureKind,
    pub active: bool,
    pub last_frame: Option<FrameInfo>,
    pub latest_pixels: Option<Arc<Mutex<CapturedFrame>>>,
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
                    let pixels = Arc::new(Mutex::new(CapturedFrame::default()));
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
        if let Some(shared) = &self.latest_pixels {
            if let Ok(frame) = shared.try_lock() {
                // Real dimensions come from the capture itself (any resolution,
                // ultrawide, scaled 4K, portrait…), not an assumed 1920 width.
                if frame.width > 0 && frame.height > 0 && !frame.data.is_empty() {
                    self.last_frame = Some(FrameInfo {
                        width: frame.width,
                        height: frame.height,
                        timestamp_ms: now_ms(),
                        pixel_count: (frame.width as usize) * (frame.height as usize),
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
    pixels: Arc<Mutex<CapturedFrame>>,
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

    /// The preview refreshes at ~5 fps, so copying more often only burns CPU.
    const MIN_COPY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(150);

    struct Handler {
        pixels: Arc<Mutex<CapturedFrame>>,
        stop: Arc<std::sync::atomic::AtomicBool>,
        last_copy: Option<std::time::Instant>,
    }

    impl GraphicsCaptureApiHandler for Handler {
        type Flags = (
            Arc<Mutex<CapturedFrame>>,
            Arc<std::sync::atomic::AtomicBool>,
        );
        type Error = Box<dyn std::error::Error + Send + Sync>;

        fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
            let (pixels, stop) = ctx.flags;
            Ok(Self {
                pixels,
                stop,
                last_copy: None,
            })
        }

        fn on_frame_arrived(
            &mut self,
            frame: &mut Frame,
            control: InternalCaptureControl,
        ) -> Result<(), Self::Error> {
            if self.stop.load(std::sync::atomic::Ordering::Relaxed) {
                // Actually end the capture session (previously it kept running
                // in the background after the source was removed).
                control.stop();
                return Ok(());
            }
            let now = std::time::Instant::now();
            if self
                .last_copy
                .is_some_and(|t| now.duration_since(t) < MIN_COPY_INTERVAL)
            {
                return Ok(());
            }

            let Ok(mut buf) = frame.buffer() else {
                return Ok(());
            };
            let width = buf.width() as usize;
            let height = buf.height() as usize;
            let pitch = buf.row_pitch() as usize;
            let row = width * 4;
            if width == 0 || height == 0 || pitch < row {
                return Ok(());
            }
            let raw = buf.as_raw_buffer();
            if raw.len() < pitch * (height - 1) + row {
                return Ok(());
            }

            if let Ok(mut dest) = self.pixels.try_lock() {
                dest.data.clear();
                dest.data.reserve(row * height);
                if pitch == row {
                    dest.data.extend_from_slice(&raw[..row * height]);
                } else {
                    // GPU textures are often padded per row; strip it.
                    for y in 0..height {
                        let start = y * pitch;
                        dest.data.extend_from_slice(&raw[start..start + row]);
                    }
                }
                dest.width = width as u32;
                dest.height = height as u32;
                dest.seq = dest.seq.wrapping_add(1);
                self.last_copy = Some(now);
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
