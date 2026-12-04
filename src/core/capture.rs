use std::sync::{Arc, Mutex};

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
}

#[derive(Debug)]
pub struct CaptureSource {
    pub name: String,
    pub kind: CaptureKind,
    pub active: bool,
    pub last_frame: Option<FrameInfo>,
    #[cfg(windows)]
    capture_handle: Option<Arc<Mutex<()>>>, // placeholder for real session
}

impl CaptureSource {
    pub fn display(name: impl Into<String>, index: u32) -> Self {
        Self {
            name: name.into(),
            kind: CaptureKind::Display { index },
            active: false,
            last_frame: None,
            #[cfg(windows)]
            capture_handle: None,
        }
    }

    pub fn start(&mut self) -> Result<(), String> {
        match &self.kind {
            CaptureKind::Display { index } => {
                #[cfg(windows)]
                {
                    // Real capture using windows-capture
                    match try_start_display_capture(*index) {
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
                        timestamp_ms: 0,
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
        #[cfg(windows)]
        {
            self.capture_handle = None;
        }
    }

    pub fn poll_frame(&mut self) {
        if !self.active {
            return;
        }
        #[cfg(windows)]
        {
            if let CaptureKind::Display { index } = self.kind {
                if let Ok(info) = try_grab_frame(index) {
                    self.last_frame = Some(info);
                }
            }
        }
    }
}

#[cfg(windows)]
fn try_start_display_capture(index: u32) -> Result<FrameInfo, String> {
    use windows_capture::monitor::Monitor;

    let monitors = Monitor::enumerate().map_err(|e| e.to_string())?;
    let monitor = monitors.get(index as usize).ok_or("Monitor index out of range")?.clone();

    let width = monitor.width().unwrap_or(0);
    let height = monitor.height().unwrap_or(0);

    Ok(FrameInfo {
        width,
        height,
        timestamp_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
    })
}

#[cfg(windows)]
fn try_grab_frame(index: u32) -> Result<FrameInfo, String> {
    // For now return the same info; full frame grab would use GraphicsCaptureApiHandler
    try_start_display_capture(index)
}

#[cfg(not(windows))]
fn try_start_display_capture(_index: u32) -> Result<FrameInfo, String> {
    Ok(FrameInfo {
        width: 1920,
        height: 1080,
        timestamp_ms: 0,
    })
}
