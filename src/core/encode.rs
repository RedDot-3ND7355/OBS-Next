use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EncoderMode {
    /// One encoder instance feeds every output that shares it.
    Shared,
    /// This output gets its own encoder (own bitrate / codec).
    Independent,
}

impl EncoderMode {
    pub fn label(&self) -> &'static str {
        match self {
            EncoderMode::Shared => "Shared",
            EncoderMode::Independent => "Independent",
        }
    }
}

/// Encoder presets offered in the UI: (mode, codec).
pub const ENCODER_CHOICES: [(EncoderMode, &str); 5] = [
    (EncoderMode::Shared, "x264"),
    (EncoderMode::Independent, "x264"),
    (EncoderMode::Independent, "NVENC"),
    (EncoderMode::Independent, "AMF"),
    (EncoderMode::Independent, "QSV"),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncoderSession {
    pub bitrate: u32,
    pub mode: EncoderMode,
    pub codec: String,
    /// Runtime state, never saved.
    #[serde(skip)]
    pub active: bool,
}

impl EncoderSession {
    pub fn new(bitrate: u32, mode: EncoderMode) -> Self {
        Self {
            bitrate,
            mode,
            codec: "x264".into(),
            active: false,
        }
    }

    /// e.g. "Shared (x264)" or "Independent (NVENC)".
    pub fn label(&self) -> String {
        format!("{} ({})", self.mode.label(), self.codec)
    }

    pub fn start(&mut self) -> Result<(), String> {
        self.active = true;
        Ok(())
    }

    pub fn stop(&mut self) {
        self.active = false;
    }
}
