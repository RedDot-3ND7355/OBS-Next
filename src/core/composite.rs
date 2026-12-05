use super::capture::{CaptureKind, CaptureSource, FrameInfo};

#[derive(Debug)]
pub struct SceneItem {
    pub source: CaptureSource,
    pub visible: bool,
}

#[derive(Debug)]
pub struct Scene {
    pub name: String,
    pub items: Vec<SceneItem>,
}

impl Scene {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            items: Vec::new(),
        }
    }

    pub fn add_item(&mut self, source: CaptureSource) {
        self.items.push(SceneItem {
            source,
            visible: true,
        });
    }
}

#[derive(Debug, Default)]
pub struct Compositor {
    pub scenes: Vec<Scene>,
    pub program_scene: Option<usize>,
    pub last_preview: Option<FrameInfo>,
}

impl Compositor {
    pub fn add_scene(&mut self, scene: Scene) {
        self.scenes.push(scene);
        if self.program_scene.is_none() {
            self.program_scene = Some(0);
        }
    }

    pub fn set_program(&mut self, index: usize) {
        if index < self.scenes.len() {
            self.program_scene = Some(index);
        }
    }

    pub fn current_scene(&self) -> Option<&Scene> {
        self.program_scene.and_then(|i| self.scenes.get(i))
    }

    pub fn current_scene_mut(&mut self) -> Option<&mut Scene> {
        self.program_scene.and_then(|i| self.scenes.get_mut(i))
    }

    pub fn tick(&mut self) {
        let mut latest: Option<FrameInfo> = None;

        if let Some(scene) = self.current_scene_mut() {
            for item in &mut scene.items {
                if item.visible && item.source.active {
                    item.source.poll_frame();
                    if let Some(info) = &item.source.last_frame {
                        latest = Some(info.clone());
                    }
                }
            }
        }

        if latest.is_some() {
            self.last_preview = latest;
        }
    }

    pub fn preview_description(&self) -> String {
        let base = match self.current_scene() {
            Some(scene) => {
                let visible: Vec<_> = scene
                    .items
                    .iter()
                    .filter(|i| i.visible)
                    .map(|i| i.source.name.as_str())
                    .collect();
                if visible.is_empty() {
                    format!("Scene '{}' — empty", scene.name)
                } else {
                    format!("Scene '{}' — {}", scene.name, visible.join(", "))
                }
            }
            None => "No scene selected".into(),
        };

        if let Some(frame) = &self.last_preview {
            format!(
                "{} | {}x{} ({} pixels)",
                base, frame.width, frame.height, frame.pixel_count
            )
        } else {
            base
        }
    }
}
