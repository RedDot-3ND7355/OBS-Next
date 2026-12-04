#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EncoderMode {
    Shared,
    Independent,
}

#[derive(Debug)]
pub struct EncoderSession {
    pub bitrate: u32,
    pub mode: EncoderMode,
    pub active: bool,
}

impl EncoderSession {
    pub fn new(bitrate: u32, mode: EncoderMode) -> Self {
        Self {
            bitrate,
            mode,
            active: false,
        }
    }

    pub fn start(&mut self) -> Result<(), String> {
        self.active = true;
        Ok(())
    }

    pub fn stop(&mut self) {
        self.active = false;
    }
}
