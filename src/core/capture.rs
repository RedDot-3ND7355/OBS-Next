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
    pub active: bool,
}

impl CaptureSource {
    pub fn display(name: impl Into<String>, index: u32) -> Self {
        Self {
            name: name.into(),
            kind: CaptureKind::Display { index },
            active: false,
        }
    }

    pub fn start(&mut self) -> Result<(), String> {
        // Stub: platform capture start
        self.active = true;
        Ok(())
    }

    pub fn stop(&mut self) {
        self.active = false;
    }
}
