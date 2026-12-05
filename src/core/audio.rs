#[derive(Debug, Clone)]
pub struct AudioSource {
    pub name: String,
    /// Linear gain, 0.0 ..= 1.0 (1.0 = 0 dB).
    pub volume: f32,
    pub muted: bool,
}

impl AudioSource {
    pub fn new(name: impl Into<String>, volume_db: f32) -> Self {
        Self {
            name: name.into(),
            volume: db_to_lin(volume_db),
            muted: false,
        }
    }

    pub fn volume_db(&self) -> f32 {
        lin_to_db(self.volume)
    }
}

#[derive(Debug, Default)]
pub struct AudioMixer {
    pub sources: Vec<AudioSource>,
}

impl AudioMixer {
    pub fn set_volume(&mut self, name: &str, volume: f32) {
        if let Some(src) = self.sources.iter_mut().find(|s| s.name == name) {
            src.volume = volume.clamp(0.0, 1.0);
        }
    }

    pub fn has(&self, name: &str) -> bool {
        self.sources.iter().any(|s| s.name == name)
    }
}

pub fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0).clamp(0.0, 1.0)
}

pub fn lin_to_db(v: f32) -> f32 {
    if v <= 1e-6 {
        f32::NEG_INFINITY
    } else {
        20.0 * v.log10()
    }
}
