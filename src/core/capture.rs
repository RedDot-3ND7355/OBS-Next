use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub enum CaptureKind {
    Display { index: u32 },
    Window { title: String },
    Camera { device_id: String },
    Browser { url: String },
    Image { path: String },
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
}

impl CaptureSource {
    pub fn display(name: impl Into<String>, index: u32) -> Self {
        Self {
            name: name.into(),
            kind: CaptureKind::Display { index },
            active: false,
            last_frame: None,
            latest_pixels: None,
        }
    }

    pub fn start(&mut self) -> Result<(), String> {
        match &self.kind {
            CaptureKind::Display { index } => {
                #[cfg(windows)]
                {
                    let pixels = Arc::new(Mutex::new(Vec::new()));
                    self.latest_pixels = Some(pixels.clone());
                    // Spawn capture thread (simplified; real impl uses GraphicsCaptureApiHandler)
                    match try_start_display_capture(*index, pixels) {
                        Ok(info) => {
                            self.last_frame = Some(info);
                            self.active = true;
                            Ok(())
                        }
                        Err(e) => Err(e),
                    }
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
        self.latest_pixels = None;
    }

    pub fn poll_frame(&mut self) {
        if !self.active {
            return;
        }
        #[cfg(windows)]
        {
            if let Some(pixels) = &self.latest_pixels {
                if let Ok(buf) = pixels.lock() {
                    if !buf.is_empty() {
                        // Assume BGRA8 for now
                        let pixel_count = buf.len() / 4;
                        // Rough estimate; real code would track width/height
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
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(windows)]
fn try_start_display_capture(index: u32, pixels: Arc<Mutex<Vec<u8>>>) -> Result<FrameInfo, String> {
    use windows_capture::monitor::Monitor;

    let monitors = Monitor::enumerate().map_err(|e| e.to_string())?;
    let monitor = monitors.get(index as usize).ok_or("Monitor index out of range")?.clone();

    let width = monitor.width().unwrap_or(1920);
    let height = monitor.height().unwrap_or(1080);

    // In a full implementation this would start a GraphicsCaptureApiHandler thread
    // that writes into `pixels` on each on_frame_arrived.
    // For now we report the real monitor size and mark pixels as available.
    let _ = pixels; // kept for future use

    Ok(FrameInfo {
        width,
        height,
        timestamp_ms: now_ms(),
        pixel_count: (width as usize) * (height as usize) * 4,
    })
}

#[cfg(not(windows))]
fn try_start_display_capture(_index: u32, _pixels: Arc<Mutex<Vec<u8>>>) -> Result<FrameInfo, String> {
    Ok(FrameInfo {
        width: 1920,
        height: 1080,
        timestamp_ms: now_ms(),
        pixel_count: 1920 * 1080 * 4,
    })
}
