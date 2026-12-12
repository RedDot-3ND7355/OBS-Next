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

/// Encoder presets offered in the UI: (mode, codec). The GPU ones (all
/// but x264) encode on the GPU through Media Foundation, whichever vendor's
/// encoder the PC has; the name picks FFmpeg's encoder if that fails.
pub const ENCODER_CHOICES: [(EncoderMode, &str); 11] = [
    (EncoderMode::Shared, "x264"),
    (EncoderMode::Independent, "x264"),
    (EncoderMode::Independent, "NVENC"),
    (EncoderMode::Independent, "AMF"),
    (EncoderMode::Independent, "QSV"),
    (EncoderMode::Independent, "NVENC HEVC"),
    (EncoderMode::Independent, "AMF HEVC"),
    (EncoderMode::Independent, "QSV HEVC"),
    (EncoderMode::Independent, "NVENC AV1"),
    (EncoderMode::Independent, "AMF AV1"),
    (EncoderMode::Independent, "QSV AV1"),
];

/// A built-in codec choice that makes HEVC (H.265) instead of H.264.
pub fn is_hevc(codec: &str) -> bool {
    codec.ends_with("HEVC")
}

/// A built-in AV1 choice. These run through FFmpeg's GPU encoders (frames
/// read back from the GPU), not Media Foundation.
pub fn is_av1(codec: &str) -> bool {
    codec.ends_with("AV1")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncoderSession {
    pub bitrate: u32,
    pub mode: EncoderMode,
    pub codec: String,
    /// Seconds between keyframes (Twitch / YouTube want 2).
    #[serde(default = "default_keyint")]
    pub keyint_sec: u32,
    /// AAC (Opus for WHIP) bitrate, kbps.
    #[serde(default = "default_audio_bitrate")]
    pub audio_bitrate: u32,
    /// Output size for OBS encoders (None = Settings → Video's output size).
    #[serde(default)]
    pub scale: Option<(u32, u32)>,
    /// OBS encoders' own settings (preset, profile, rate control…), by
    /// encoder id, so switching encoders back and forth keeps them.
    #[serde(default)]
    pub obs_settings: std::collections::BTreeMap<String, serde_json::Value>,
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
            keyint_sec: default_keyint(),
            audio_bitrate: default_audio_bitrate(),
            scale: None,
            obs_settings: Default::default(),
            active: false,
        }
    }

    /// e.g. "Shared (x264)" or "Independent (NVENC)".
    pub fn label(&self) -> String {
        match self.obs_encoder() {
            Some(id) => format!("OBS ({id})"),
            None => format!("{} ({})", self.mode.label(), self.codec),
        }
    }

    /// Settings for the OBS encoder `id`: its saved settings, with the
    /// output's bitrate and keyframe interval (those are edited here).
    pub fn obs_settings_for(&self, id: &str) -> serde_json::Value {
        let mut m = match self.obs_settings.get(id) {
            Some(serde_json::Value::Object(m)) => m.clone(),
            _ => Default::default(),
        };
        m.entry("rate_control")
            .or_insert_with(|| serde_json::json!("CBR"));
        m.insert("bitrate".into(), serde_json::json!(self.bitrate));
        m.insert("keyint_sec".into(), serde_json::json!(self.keyint_sec));
        serde_json::Value::Object(m)
    }

    /// Keep edited settings for the OBS encoder `id`; bitrate and keyframe
    /// interval go to the output's own fields.
    pub fn set_obs_settings(&mut self, id: &str, settings: serde_json::Value) {
        let serde_json::Value::Object(mut m) = settings else {
            return;
        };
        if let Some(b) = m.remove("bitrate").and_then(|v| v.as_u64()) {
            self.bitrate = (b as u32).clamp(100, 200_000);
        }
        if let Some(k) = m.remove("keyint_sec").and_then(|v| v.as_u64()) {
            self.keyint_sec = (k as u32).clamp(1, 20);
        }
        self.obs_settings
            .insert(id.to_string(), serde_json::Value::Object(m));
    }

    /// An OBS encoder run in the plugin host (codec "obs:<encoder id>"),
    /// instead of OBS Next's own pipeline.
    pub fn obs_encoder(&self) -> Option<&str> {
        self.codec.strip_prefix("obs:")
    }

    pub fn start(&mut self) -> Result<(), String> {
        self.active = true;
        Ok(())
    }

    pub fn stop(&mut self) {
        self.active = false;
    }
}

fn default_keyint() -> u32 {
    2
}

fn default_audio_bitrate() -> u32 {
    160
}
