use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum CaptureKind {
    Display { index: u32 },
    Window { title: String },
    Camera { device_id: String },
    Browser { url: String },
    Image { path: String },
}

#[derive(Debug)]
pub struct CaptureSource {
    pub name: String,
    pub kind: CaptureKind,
    // Later: platform handle / texture
}

impl CaptureSource {
    pub fn new(name: impl Into<String>, kind: CaptureKind) -> Self {
        Self {
            name: name.into(),
            kind,
        }
    }

    pub fn start(&mut self) -> Result<(), String> {
        // Stub: platform capture start
        Ok(())
    }

    pub fn stop(&mut self) {
        // Stub
    }
}
