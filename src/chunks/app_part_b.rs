impl ObsNextApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_theme(&cc.egui_ctx);

        let dock_state = Self::load_layout("default").unwrap_or_else(|| {
            let mut dock_state = DockState::new(vec![Panel::Preview]);
            dock_state.main_surface_mut().split_left(
                NodeIndex::root(),
                0.20,
                vec![Panel::Scenes, Panel::Sources],
            );
            dock_state.main_surface_mut().split_right(
                NodeIndex::root(),
                0.22,
                vec![Panel::AudioMixer, Panel::Controls],
            );
            dock_state
        });

        let mut compositor = Compositor::default();

        let mut gaming = Scene::new("Gaming");
        let mut display = CaptureSource::display("Display Capture", 0);
        let _ = display.start();
        gaming.add_item(display);
        gaming.add_item(CaptureSource {
            name: "Webcam".into(),
            kind: CaptureKind::Camera { device_id: "default".into() },
            active: false,
        });
        compositor.add_scene(gaming);

        let mut chatting = Scene::new("Just Chatting");
        chatting.add_item(CaptureSource {
            name: "Webcam".into(),
            kind: CaptureKind::Camera { device_id: "default".into() },
            active: false,
        });
        chatting.add_item(CaptureSource {
            name: "Browser Source".into(),
            kind: CaptureKind::Browser { url: "about:blank".into() },
            active: false,
        });
        compositor.add_scene(chatting);

        let mut irl = Scene::new("IRL");
        irl.add_item(CaptureSource {
            name: "Camera".into(),
            kind: CaptureKind::Camera { device_id: "default".into() },
            active: false,
        });
        compositor.add_scene(irl);

        let mut starting = Scene::new("Starting Soon");
        starting.add_item(CaptureSource {
            name: "Text Overlay".into(),
            kind: CaptureKind::Image { path: "".into() },
            active: false,
        });
        compositor.add_scene(starting);

        let mut app = Self {
            dock_state,
            compositor,
            outputs: vec![
                Output::rtmp("Twitch", "rtmp://live.twitch.tv/app", "", 6000, false),
                Output::rtmp("YouTube", "rtmp://a.rtmp.youtube.com/live2", "", 6000, false),
                Output::file("Local Recording", "", 6000, false),
            ],
            imported_scenes: Vec::new(),
            show_import_dialog: false,
            import_path: String::new(),
            import_preview: None,
            import_error: None,
            layout_name: "default".into(),
            available_layouts: Vec::new(),
            preview_texture: None,
        };
        app.refresh_layouts();
        app
    }

    fn layouts_dir() -> PathBuf {
        PathBuf::from("layouts")
    }

    fn layout_path(name: &str) -> PathBuf {
        Self::layouts_dir().join(format!("{}.json", name))
    }

    fn refresh_layouts(&mut self) {
        self.available_layouts.clear();
        if let Ok(entries) = fs::read_dir(Self::layouts_dir()) {
            for entry in entries.flatten() {
                if let Some(name) = entry.path().file_stem().and_then(|s| s.to_str()) {
                    self.available_layouts.push(name.to_string());
                }
            }
        }
        self.available_layouts.sort();
    }

    fn load_layout(name: &str) -> Option<DockState<Panel>> {
        let path = Self::layout_path(name);
        if let Ok(data) = fs::read_to_string(&path) {
            serde_json::from_str(&data).ok()
        } else {
            None
        }
    }

    fn save_layout(&self, name: &str) {
        let _ = fs::create_dir_all(Self::layouts_dir());
        if let Ok(json) = serde_json::to_string_pretty(&self.dock_state) {
            let _ = fs::write(Self::layout_path(name), json);
        }
    }
}
