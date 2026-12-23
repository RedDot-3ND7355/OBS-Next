use super::capture::{CaptureSource, FrameInfo, ObsFilter};

#[derive(Debug)]
pub struct SceneItem {
    pub source: CaptureSource,
    pub visible: bool,
    /// Locked items can't be removed or reordered from the UI.
    pub locked: bool,
    /// Position/scale/crop on the canvas; `None` = fit to the canvas.
    pub transform: Option<super::transform::Transform>,
    /// How it mixes with what's under it.
    pub blend: super::gpu::BlendMode,
    /// How it's resampled when scaled (OBS's "Scale Filtering").
    pub scale_filter: super::video::ScaleFilter,
    /// Keep it loaded and running while off screen (plugin sources):
    /// instant when shown, media keeps playing, more memory / GPU.
    pub keep_loaded: bool,
}

#[derive(Debug)]
pub struct Scene {
    pub name: String,
    pub items: Vec<SceneItem>,
    /// Groups: their own canvas size (items are placed in it). Scenes use
    /// the main canvas.
    pub size: Option<[f32; 2]>,
    /// OBS filters on the whole scene / group (run in the plugin host on
    /// its composited image), in chain order.
    pub filters: Vec<ObsFilter>,
    /// Also recorded on its own file while recording (ISO).
    pub iso: bool,
    /// Its sources stay loaded and running while it's off screen.
    pub keep_loaded: bool,
}

impl Scene {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            items: Vec::new(),
            size: None,
            filters: Vec::new(),
            iso: false,
            keep_loaded: false,
        }
    }

    /// Some enabled filter (the scene is drawn through the plugin host).
    pub fn has_enabled_filters(&self) -> bool {
        self.filters.iter().any(|f| f.enabled)
    }

    /// Canvas size this scene's items are laid out in.
    pub fn canvas(&self) -> (u32, u32) {
        match self.size {
            Some([w, h]) => (w.max(1.0) as u32, h.max(1.0) as u32),
            None => super::video::canvas(),
        }
    }

    pub fn add_item(&mut self, source: CaptureSource) {
        // Plugin sources (text, overlays…) start at their native size, like
        // in OBS; captures and cameras fill the canvas.
        let transform = source
            .is_plugin()
            .then(super::transform::Transform::default);
        self.items.push(SceneItem {
            source,
            visible: true,
            locked: false,
            transform,
            blend: Default::default(),
            scale_filter: Default::default(),
            keep_loaded: false,
        });
    }

    /// Copy of this scene's layout with fresh (inactive) sources.
    pub fn duplicate(&self, name: impl Into<String>) -> Scene {
        let mut s = Scene::new(name);
        s.size = self.size;
        s.keep_loaded = self.keep_loaded;
        s.filters = self
            .filters
            .iter()
            .map(|f| {
                ObsFilter::new(
                    f.type_id.clone(),
                    f.name.clone(),
                    f.settings.clone(),
                    f.enabled,
                )
            })
            .collect();
        for item in &self.items {
            s.items.push(SceneItem {
                source: item.source.duplicate(item.source.name.clone()),
                visible: item.visible,
                locked: item.locked,
                transform: item.transform,
                blend: item.blend,
                scale_filter: item.scale_filter,
                keep_loaded: item.keep_loaded,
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
    /// Groups (hidden scenes referenced by `CaptureKind::Group`).
    pub groups: Vec<Scene>,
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
        for scene in self.scenes.iter_mut().chain(self.groups.iter_mut()) {
            scene.stop_all();
        }
        self.scenes.clear();
        self.groups.clear();
        self.program_scene = None;
        self.last_preview = None;
    }

    pub fn set_program(&mut self, index: usize) {
        if index < self.scenes.len() {
            self.program_scene = Some(index);
        }
    }

    /// Size of a scene/group source (what its transform scales).
    pub fn container_size(&self, kind: &super::capture::CaptureKind) -> Option<(u32, u32)> {
        use super::capture::CaptureKind;
        match kind {
            // A nested scene: its own canvas (vertical scenes are portrait).
            CaptureKind::Scene { name } => Some(
                self.scenes
                    .iter()
                    .find(|s| &s.name == name)
                    .map(|s| s.canvas())
                    .unwrap_or_else(super::video::canvas),
            ),
            CaptureKind::Group { name } => self
                .groups
                .iter()
                .find(|g| &g.name == name)
                .map(|g| g.canvas()),
            _ => None,
        }
    }

    /// A scene was renamed: keep nested-scene sources pointing at it.
    pub fn rename_scene_refs(&mut self, old: &str, new: &str) {
        use super::capture::CaptureKind;
        for item in self
            .scenes
            .iter_mut()
            .chain(self.groups.iter_mut())
            .flat_map(|s| s.items.iter_mut())
        {
            if let CaptureKind::Scene { name } = &mut item.source.kind {
                if name == old {
                    *name = new.to_string();
                }
            }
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

        // Every active source learns its real size (needed to place and
        // edit items in any scene, e.g. Preview in Studio Mode).
        let program = self.program_scene;
        for (i, scene) in self.scenes.iter_mut().enumerate() {
            if Some(i) == program {
                continue;
            }
            for item in &mut scene.items {
                if item.source.active {
                    item.source.poll_frame();
                }
            }
        }
        for item in self.groups.iter_mut().flat_map(|g| g.items.iter_mut()) {
            if item.source.active {
                item.source.poll_frame();
            }
        }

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
