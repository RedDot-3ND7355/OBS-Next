#[derive(Debug)]
pub struct AudioSource {
    pub name: String,
    pub volume: f32,
    pub muted: bool,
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
}
