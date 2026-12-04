use super::capture::CaptureSource;

#[derive(Debug)]
pub struct SceneItem {
    pub source: CaptureSource,
    pub visible: bool,
    // Later: transform, crop, etc.
}

#[derive(Debug)]
pub struct Scene {
    pub name: String,
    pub items: Vec<SceneItem>,
}

#[derive(Debug, Default)]
pub struct Compositor {
    pub scenes: Vec<Scene>,
    pub program_scene: Option<usize>,
}

impl Compositor {
    pub fn add_scene(&mut self, scene: Scene) {
        self.scenes.push(scene);
    }

    pub fn set_program(&mut self, index: usize) {
        if index < self.scenes.len() {
            self.program_scene = Some(index);
        }
    }

    pub fn render_preview(&self) {
        // Stub: produce preview frame
    }
}
