use super::capture::{CaptureSource, FrameInfo};

#[derive(Debug)]
pub struct SceneItem {
    pub source: CaptureSource,
    pub visible: bool,
    /// Locked items can't be removed or reordered from the UI.
    pub locked: bool,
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
            locked: false,
        });
    }

    /// Copy of this scene's layout with fresh (inactive) sources.
    pub fn duplicate(&self, name: impl Into<String>) -> Scene {
        let mut s = Scene::new(name);
        for item in &self.items {
            s.items.push(SceneItem {
                source: item.source.duplicate(item.source.name.clone()),
                visible: item.visible,
                locked: item.locked,
            });
        }
        s
    }

    pub fn remove_item(&mut self, index: usize) {
        if index < self.items.len() {
            let mut item = self.items.remove(index);
            item.source.stop();
        }
    }

    pub fn stop_all(&mut self) {
        for item in &mut self.items {
            item.source.stop();
        }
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

    pub fn insert_scene(&mut self, index: usize, scene: Scene) {
        let index = index.min(self.scenes.len());
        self.scenes.insert(index, scene);
        self.program_scene = match self.program_scene {
            Some(p) if p >= index => Some(p + 1),
            None => Some(index),
            other => other,
        };
    }

    pub fn remove_scene(&mut self, index: usize) {
        if index >= self.scenes.len() {
            return;
        }
        let mut scene = self.scenes.remove(index);
        scene.stop_all();
        self.program_scene = adjust_after_remove(self.program_scene, index, self.scenes.len());
    }

    pub fn swap_scenes(&mut self, a: usize, b: usize) {
        if a < self.scenes.len() && b < self.scenes.len() {
            self.scenes.swap(a, b);
            self.program_scene = adjust_after_swap(self.program_scene, a, b);
        }
    }

    pub fn clear(&mut self) {
        for scene in &mut self.scenes {
            scene.stop_all();
        }
        self.scenes.clear();
        self.program_scene = None;
        self.last_preview = None;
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
}

/// Index bookkeeping shared by program / preview selections.
pub fn adjust_after_remove(sel: Option<usize>, removed: usize, new_len: usize) -> Option<usize> {
    match sel {
        _ if new_len == 0 => None,
        Some(i) if i > removed => Some(i - 1),
        Some(i) if i == removed => Some(removed.min(new_len - 1)),
        other => other,
    }
}

pub fn adjust_after_swap(sel: Option<usize>, a: usize, b: usize) -> Option<usize> {
    match sel {
        Some(i) if i == a => Some(b),
        Some(i) if i == b => Some(a),
        other => other,
    }
}
