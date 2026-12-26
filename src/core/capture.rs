use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum CaptureKind {
    /// Native, zero-copy display capture (the one source OBS Next captures
    /// itself; everything else runs through OBS's own sources).
    Display {
        index: u32,
        #[serde(default)]
        hide_cursor: bool,
    },
    // Window / Camera / Browser / Image: only read from older saved scenes;
    // new ones are OBS sources (see `CaptureSource::window` etc.).
    Window {
        title: String,
    },
    Camera {
        device_id: String,
    },
    Browser {
        url: String,
    },
    Image {
        path: String,
    },
    /// A source type OBS Next doesn't render natively (yet): kept with its
    /// OBS settings so the plugin host can bring it to life.
    Obs {
        type_id: String,
    },
    /// Another scene, drawn inside this one (by scene name).
    Scene {
        name: String,
    },
    /// A group of items with a shared transform (in `Compositor::groups`).
    Group {
        name: String,
    },
    /// Keyboard / mouse / controller drawn by OBS Next itself; reads input
    /// whatever window has focus (see `input_overlay`).
    InputOverlay {
        #[serde(default, deserialize_with = "super::input_overlay::load_config")]
        config: super::input_overlay::InputOverlayConfig,
    },
    /// Twitch, YouTube and Kick chat in one feed, drawn by OBS Next (see
    /// `chat_overlay`).
    Chat {
        #[serde(default)]
        config: super::chat_overlay::ChatOverlayConfig,
    },
    /// Alerts box, goal bar or events ticker, drawn by OBS Next in the
    /// chat's styles (see `chat_overlay::widgets`).
    Widget {
        #[serde(default)]
        config: super::chat_overlay::widgets::WidgetConfig,
    },
}

impl CaptureKind {
    pub fn label(&self) -> &'static str {
        match self {
            CaptureKind::Display { .. } => "Display Capture",
            CaptureKind::Window { .. } => "Window Capture",
            CaptureKind::Camera { .. } => "Video Capture Device",
            CaptureKind::Browser { .. } => "Browser Source",
            CaptureKind::Image { .. } => "Image Source",
            CaptureKind::Obs { .. } => "OBS Source",
            CaptureKind::Scene { .. } => "Scene",
            CaptureKind::Group { .. } => "Group",
            CaptureKind::InputOverlay { .. } => "Input Overlay",
            CaptureKind::Chat { .. } => "Multistream Chat",
            CaptureKind::Widget { config } => config.kind.label(),
        }
    }

    /// Rendered by OBS Next itself on a thread (start it when loaded).
    pub fn is_local(&self) -> bool {
        matches!(
            self,
            CaptureKind::Display { .. }
                | CaptureKind::InputOverlay { .. }
                | CaptureKind::Chat { .. }
                | CaptureKind::Widget { .. }
        )
    }
}

#[derive(Debug, Clone)]
pub struct FrameInfo {
    pub width: u32,
    pub height: u32,
    pub timestamp_ms: u64,
    pub pixel_count: usize,
}

/// Set by the compositor when it can open D3D11 shared textures (wgpu on
/// DX12). While on, display capture skips the CPU entirely (zero-copy).
pub static GPU_INTEROP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// LUID of the compositor's GPU, so helpers (plugin host) render on the same
/// adapter and their shared textures can be opened.
pub static ADAPTER_LUID: Mutex<Option<(u32, i32)>> = Mutex::new(None);

/// Ring of GPU textures shared between the capture's D3D11 device and the
/// compositor's D3D12 device (NT handles). Capture writes one slot while the
/// compositor reads the newest finished one.
#[derive(Debug)]
pub struct SharedTextures {
    /// Changes whenever the ring is recreated (e.g. resolution change).
    pub generation: u64,
    pub width: u32,
    pub height: u32,
    /// NT handles (as raw values), one per slot.
    pub handles: Vec<isize>,
}

impl Drop for SharedTextures {
    fn drop(&mut self) {
        #[cfg(windows)]
        for &h in &self.handles {
            // The compositor holds its own references to the opened resources.
            unsafe {
                let _ =
                    win61::Win32::Foundation::CloseHandle(win61::Win32::Foundation::HANDLE(h as _));
            }
        }
    }
}

/// Latest captured image, shared between the capture thread and the compositor.
/// Either CPU pixels (`data`: tightly packed BGRA, no row padding) or, with
/// zero-copy, a slot in `shared` (then `data` is empty).
#[derive(Debug, Default)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    /// Zero-copy: GPU texture ring and the slot holding the newest frame.
    pub shared: Option<Arc<SharedTextures>>,
    pub slot: usize,
    /// Bumped on every new frame so readers can skip work when nothing changed.
    pub seq: u64,
    /// Native display capture: recent slots and when the screen showed them
    /// (oldest first). The compositor picks by time, not arrival, so a
    /// 240 Hz screen sampled at 60 fps moves exactly 4 screen frames each
    /// time. Empty: just use `slot`.
    pub times: Vec<(usize, std::time::Instant)>,
    /// OBS Next's own window capture is feeding this frame: the plugin
    /// host's frames for the same source are ignored meanwhile.
    pub native: bool,
}

/// Where an imported source came from in OBS Studio: its type id and full
/// settings, kept verbatim so nothing is lost on import and the plugin host
/// can recreate it exactly.
#[derive(Debug, Clone)]
pub struct ObsOrigin {
    pub type_id: String,
    pub settings: serde_json::Value,
    /// OBS filters on the source, in chain order.
    pub filters: Vec<ObsFilter>,
}

/// An OBS filter (from an imported collection or added in OBS Next).
#[derive(Debug, Clone)]
pub struct ObsFilter {
    /// Unique per filter instance.
    pub id: u64,
    pub type_id: String,
    pub name: String,
    pub settings: serde_json::Value,
    pub enabled: bool,
}

impl ObsFilter {
    pub fn new(
        type_id: impl Into<String>,
        name: impl Into<String>,
        settings: serde_json::Value,
        enabled: bool,
    ) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            type_id: type_id.into(),
            name: name.into(),
            settings,
            enabled,
        }
    }

    pub fn spec(&self) -> super::plugin_runtime::FilterSpec {
        super::plugin_runtime::FilterSpec {
            id: self.id,
            type_id: self.type_id.clone(),
            name: self.name.clone(),
            settings: self.settings.clone(),
            enabled: self.enabled,
        }
    }
}

/// An OBS window capture with enabled filters: OBS Next captures the window
/// itself (as smooth as without filters) and the image goes through a copy
/// of the source's filters in the plugin host (a feed, like filtered
/// scenes). OBS's own frames show until that's running.
#[derive(Debug)]
pub struct WindowFx {
    /// OBS Next's capture of the window.
    pub raw: Arc<Mutex<CapturedFrame>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    feed: Option<WindowFeed>,
}

#[derive(Debug)]
struct WindowFeed {
    id: u64,
    /// The filtered image.
    out: Arc<Mutex<CapturedFrame>>,
    size: (u32, u32),
    filter_ids: Vec<u64>,
    showing: bool,
}

#[derive(Debug)]
pub struct CaptureSource {
    /// Set for sources imported from OBS Studio.
    pub obs_origin: Option<ObsOrigin>,
    /// Unique per source instance; keys its GPU texture in the compositor.
    pub id: u64,
    pub name: String,
    pub kind: CaptureKind,
    pub active: bool,
    pub last_frame: Option<FrameInfo>,
    pub latest_pixels: Option<Arc<Mutex<CapturedFrame>>>,
    /// Plugin sources: currently on screen (Program/Preview and visible).
    showing: bool,
    stop_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Window capture with filters (see `WindowFx`).
    window_fx: Option<WindowFx>,
    /// Input Overlay: the settings its running thread draws with (changes
    /// apply on its next frame, without restarting it).
    overlay_config: Option<Arc<Mutex<super::input_overlay::InputOverlayConfig>>>,
    chat_config: Option<Arc<Mutex<super::chat_overlay::ChatOverlayConfig>>>,
    widget_config: Option<Arc<Mutex<super::chat_overlay::widgets::WidgetConfig>>>,
    /// Widgets: the name their sounds' mixer channel goes by.
    widget_name: Option<Arc<Mutex<String>>>,
}

impl CaptureSource {
    fn with_kind(name: String, kind: CaptureKind) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            obs_origin: None,
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            name,
            kind,
            active: false,
            last_frame: None,
            latest_pixels: None,
            showing: false,
            stop_flag: None,
            window_fx: None,
            overlay_config: None,
            chat_config: None,
            widget_config: None,
            widget_name: None,
        }
    }

    /// A new, inactive source of `kind` (e.g. restored from saved scenes).
    /// Old placeholder kinds become the matching OBS sources.
    pub fn from_kind(name: impl Into<String>, kind: CaptureKind) -> Self {
        let name = name.into();
        match kind {
            CaptureKind::Window { title } => Self::window(name, title),
            CaptureKind::Camera { device_id } => Self::camera(name, device_id),
            CaptureKind::Browser { url } => Self::browser(name, url),
            CaptureKind::Image { path } => Self::image(name, path),
            kind => Self::with_kind(name, kind),
        }
    }

    pub fn display(name: impl Into<String>, index: u32) -> Self {
        Self::with_kind(
            name.into(),
            CaptureKind::Display {
                index,
                hide_cursor: false,
            },
        )
    }

    /// An OBS source with initial settings (rendered by the plugin host).
    pub fn obs_with(name: impl Into<String>, type_id: &str, settings: serde_json::Value) -> Self {
        let mut s = Self::obs(name, type_id);
        s.obs_origin = Some(ObsOrigin {
            type_id: type_id.to_string(),
            settings,
            filters: Vec::new(),
        });
        s
    }

    /// Another scene shown inside this one.
    pub fn scene(name: impl Into<String>, scene: impl Into<String>) -> Self {
        Self::with_kind(name.into(), CaptureKind::Scene { name: scene.into() })
    }

    /// A group (its items live in `Compositor::groups`).
    pub fn group(name: impl Into<String>) -> Self {
        let name = name.into();
        Self::with_kind(name.clone(), CaptureKind::Group { name })
    }

    /// Scene or group: drawn from other items, not from frames.
    pub fn is_container(&self) -> bool {
        matches!(
            self.kind,
            CaptureKind::Scene { .. } | CaptureKind::Group { .. }
        )
    }

    /// OBS's Window Capture (pick the window in Properties).
    pub fn window(name: impl Into<String>, title: impl Into<String>) -> Self {
        let title = title.into();
        let settings = if title.is_empty() {
            serde_json::json!({})
        } else {
            // OBS's "title:class:exe" with ':' escaped as "#3A".
            serde_json::json!({ "window": format!("{}::", title.replace(':', "#3A")) })
        };
        Self::obs_with(name, "window_capture", settings)
    }

    /// OBS's Video Capture Device (pick the camera in Properties).
    pub fn camera(name: impl Into<String>, device_id: impl Into<String>) -> Self {
        let device = device_id.into();
        let settings = if device.is_empty() || device == "default" {
            serde_json::json!({})
        } else {
            serde_json::json!({ "video_device_id": device })
        };
        Self::obs_with(name, "dshow_input", settings)
    }

    /// OBS's Browser source.
    pub fn browser(name: impl Into<String>, url: impl Into<String>) -> Self {
        let url = url.into();
        let url = if url.is_empty() || url == "about:blank" {
            "https://obsproject.com/browser-source".to_string()
        } else {
            url
        };
        Self::obs_with(
            name,
            "browser_source",
            serde_json::json!({ "url": url, "width": 800, "height": 600 }),
        )
    }

    /// OBS's Image source.
    pub fn image(name: impl Into<String>, path: impl Into<String>) -> Self {
        let path = path.into();
        let settings = if path.is_empty() {
            serde_json::json!({})
        } else {
            serde_json::json!({ "file": path })
        };
        Self::obs_with(name, "image_source", settings)
    }

    /// Display capture: change monitor / cursor (restarts the capture).
    pub fn set_display(&mut self, index: u32, hide_cursor: bool) {
        let CaptureKind::Display {
            index: i,
            hide_cursor: h,
        } = &mut self.kind
        else {
            return;
        };
        if (*i, *h) == (index, hide_cursor) {
            return;
        }
        *i = index;
        *h = hide_cursor;
        if self.active {
            self.stop();
            let _ = self.start();
        }
    }

    /// A new Input Overlay (keyboard + mouse to start with).
    pub fn input_overlay(name: impl Into<String>) -> Self {
        Self::with_kind(
            name.into(),
            CaptureKind::InputOverlay {
                config: Default::default(),
            },
        )
    }

    /// A new Multistream Chat.
    pub fn chat(name: impl Into<String>) -> Self {
        Self::with_kind(
            name.into(),
            CaptureKind::Chat {
                config: Default::default(),
            },
        )
    }

    /// A new alerts box, goal bar or events ticker.
    pub fn widget(name: impl Into<String>, kind: super::chat_overlay::widgets::WidgetKind) -> Self {
        Self::with_kind(
            name.into(),
            CaptureKind::Widget {
                config: super::chat_overlay::widgets::WidgetConfig::new(kind),
            },
        )
    }

    /// Widgets: new settings (redraws with them right away).
    pub fn set_widget(&mut self, config: super::chat_overlay::widgets::WidgetConfig) {
        let CaptureKind::Widget { config: c } = &mut self.kind else {
            return;
        };
        if *c == config {
            return;
        }
        *c = config.clone();
        if self.active {
            if let Some(shared) = &self.widget_config {
                if let Ok(mut current) = shared.lock() {
                    *current = config;
                }
            }
        }
    }

    /// Goal bar: its count went up (the running source already has it).
    pub fn set_goal_count(&mut self, count: u64) {
        if let CaptureKind::Widget { config } = &mut self.kind {
            config.goal_current = count;
        }
    }

    /// Widgets: keep their sound channel's name in step with the source's.
    pub fn sync_widget_name(&self) {
        if let Some(n) = &self.widget_name {
            if let Ok(mut n) = n.lock() {
                if *n != self.name {
                    *n = self.name.clone();
                }
            }
        }
    }

    /// Multistream Chat: new settings (redraws with them right away).
    pub fn set_chat(&mut self, config: super::chat_overlay::ChatOverlayConfig) {
        let CaptureKind::Chat { config: c } = &mut self.kind else {
            return;
        };
        if *c == config {
            return;
        }
        *c = config.clone();
        if self.active {
            if let Some(shared) = &self.chat_config {
                if let Ok(mut current) = shared.lock() {
                    *current = config;
                }
            }
        }
    }

    /// Input Overlay: new settings (redraws with them right away).
    pub fn set_input_overlay(&mut self, config: super::input_overlay::InputOverlayConfig) {
        let CaptureKind::InputOverlay { config: c } = &mut self.kind else {
            return;
        };
        if *c == config {
            return;
        }
        *c = config.clone();
        // Running: hand it the new settings (a slider drag changes them every
        // frame; restarting the thread each time would reload its fonts).
        if self.active {
            if let Some(shared) = &self.overlay_config {
                if let Ok(mut current) = shared.lock() {
                    *current = config;
                }
            }
        }
    }

    /// New, inactive source with the same configuration.
    pub fn duplicate(&self, name: impl Into<String>) -> Self {
        let mut s = Self::with_kind(name.into(), self.kind.clone());
        s.obs_origin = self.obs_origin.clone();
        s
    }

    /// A source of an OBS type we can't render natively yet.
    pub fn obs(name: impl Into<String>, type_id: impl Into<String>) -> Self {
        Self::with_kind(
            name.into(),
            CaptureKind::Obs {
                type_id: type_id.into(),
            },
        )
    }

    pub fn start(&mut self) -> Result<(), String> {
        match &self.kind {
            CaptureKind::Display { index, hide_cursor } => {
                #[cfg(windows)]
                {
                    let pixels = Arc::new(Mutex::new(CapturedFrame::default()));
                    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    self.latest_pixels = Some(pixels.clone());
                    self.stop_flag = Some(stop.clone());

                    let (idx, hide) = (*index, *hide_cursor);
                    thread::spawn(move || {
                        if let Err(e) = run_display_capture(idx, hide, pixels, stop) {
                            eprintln!("Capture thread error: {}", e);
                        }
                    });

                    self.active = true;
                    Ok(())
                }
                #[cfg(not(windows))]
                {
                    self.active = true;
                    self.last_frame = Some(FrameInfo {
                        width: 1920,
                        height: 1080,
                        timestamp_ms: now_ms(),
                        pixel_count: 1920 * 1080 * 4,
                    });
                    Ok(())
                }
            }
            CaptureKind::Obs { type_id } => {
                // Rendered live by the plugin host, shared zero-copy.
                let settings = self
                    .obs_origin
                    .as_ref()
                    .map(|o| o.settings.clone())
                    .unwrap_or_else(|| serde_json::json!({}));
                let filters = self
                    .obs_origin
                    .as_ref()
                    .map(|o| o.filters.iter().map(ObsFilter::spec).collect())
                    .unwrap_or_default();
                self.latest_pixels = Some(super::plugin_runtime::attach(
                    self.id,
                    type_id,
                    &self.name,
                    settings,
                    self.showing,
                    filters,
                ));
                self.active = true;
                self.sync_native_window();
                Ok(())
            }
            CaptureKind::InputOverlay { config } => {
                let pixels = Arc::new(Mutex::new(CapturedFrame::default()));
                let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
                self.latest_pixels = Some(pixels.clone());
                self.stop_flag = Some(stop.clone());
                let config = Arc::new(Mutex::new(config.clone()));
                self.overlay_config = Some(config.clone());
                thread::Builder::new()
                    .name("input-overlay".into())
                    .spawn(move || super::input_overlay::run(config, pixels, stop))
                    .map_err(|e| e.to_string())?;
                self.active = true;
                Ok(())
            }
            CaptureKind::Chat { config } => {
                let pixels = Arc::new(Mutex::new(CapturedFrame::default()));
                let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
                self.latest_pixels = Some(pixels.clone());
                self.stop_flag = Some(stop.clone());
                let config = Arc::new(Mutex::new(config.clone()));
                self.chat_config = Some(config.clone());
                thread::Builder::new()
                    .name("chat-overlay".into())
                    .spawn(move || super::chat_overlay::run(config, pixels, stop))
                    .map_err(|e| e.to_string())?;
                self.active = true;
                Ok(())
            }
            CaptureKind::Widget { config } => {
                let pixels = Arc::new(Mutex::new(CapturedFrame::default()));
                let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
                self.latest_pixels = Some(pixels.clone());
                self.stop_flag = Some(stop.clone());
                let config = Arc::new(Mutex::new(config.clone()));
                self.widget_config = Some(config.clone());
                let name = Arc::new(Mutex::new(self.name.clone()));
                self.widget_name = Some(name.clone());
                let id = self.id;
                thread::Builder::new()
                    .name("stream-widget".into())
                    .spawn(move || super::chat_overlay::widgets::run(id, name, config, pixels, stop))
                    .map_err(|e| e.to_string())?;
                self.active = true;
                Ok(())
            }
            _ => {
                self.active = true;
                Ok(())
            }
        }
    }

    /// Plugin sources render only while on screen; others ignore this.
    pub fn set_showing(&mut self, on: bool) {
        if self.showing == on {
            return;
        }
        self.showing = on;
        if self.active && matches!(self.kind, CaptureKind::Obs { .. }) {
            super::plugin_runtime::set_showing(self.id, on);
        }
    }

    /// Plugin source settings changed in the properties UI.
    pub fn set_obs_settings(&mut self, settings: serde_json::Value) {
        if let Some(o) = &mut self.obs_origin {
            o.settings = settings.clone();
        }
        if self.active && self.is_plugin() {
            super::plugin_runtime::update(self.id, settings);
        }
        // The window (or cursor / client area) may have changed.
        self.stop_native_window();
        self.sync_native_window();
        self.stop_window_fx();
    }

    /// Like `wants_native_window`, for window captures whose enabled
    /// filters then run on a feed (`WindowFx`).
    fn wants_window_fx(&self) -> bool {
        let (CaptureKind::Obs { type_id }, Some(o)) = (&self.kind, &self.obs_origin) else {
            return false;
        };
        type_id == "window_capture"
            && o.settings.get("method").and_then(|m| m.as_i64()) != Some(1)
            && o.settings
                .get("window")
                .and_then(|w| w.as_str())
                .is_some_and(|w| !w.is_empty())
            && o.filters.iter().any(|f| f.enabled)
    }

    /// Keep a filtered window capture's own capture and feed running
    /// (called every frame; `plugins`: the plugin host is available).
    pub fn sync_window_fx(&mut self, plugins: bool) {
        let want = plugins && self.active && cfg!(windows) && self.wants_window_fx();
        if !want {
            self.stop_window_fx();
            return;
        }
        if self.window_fx.is_none() {
            #[cfg(windows)]
            {
                let Some(o) = &self.obs_origin else { return };
                let raw = Arc::new(Mutex::new(CapturedFrame::default()));
                let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let settings = o.settings.clone();
                {
                    let (raw, stop) = (raw.clone(), stop.clone());
                    thread::spawn(move || run_native_window(settings, raw, stop));
                }
                self.window_fx = Some(WindowFx {
                    raw,
                    stop,
                    feed: None,
                });
            }
            #[cfg(not(windows))]
            return;
        }
        let filters: Vec<ObsFilter> = self
            .obs_origin
            .as_ref()
            .map(|o| o.filters.clone())
            .unwrap_or_default();
        let ids: Vec<u64> = filters.iter().map(|f| f.id).collect();
        let showing = self.showing;
        let name = format!("{} (filters)", self.name);
        let Some(fx) = self.window_fx.as_mut() else {
            return;
        };
        // The window's size, once OBS Next is capturing it.
        let size = fx
            .raw
            .lock()
            .ok()
            .filter(|f| f.native && f.width > 0 && f.height > 0)
            .map(|f| (f.width.min(8192), f.height.min(8192)));
        let Some(size) = size else {
            return; // not found (yet): OBS's frames meanwhile
        };
        if let Some(feed) = &mut fx.feed {
            if feed.size == size && feed.filter_ids == ids {
                if feed.showing != showing {
                    feed.showing = showing;
                    super::plugin_runtime::set_showing(feed.id, showing);
                }
                return;
            }
        }
        // New, resized window or other filters: a fresh feed (attached
        // before the old one goes).
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(3 << 60);
        // Two ids: the feed, and (+1) the raw capture's texture.
        let id = NEXT_ID.fetch_add(2, std::sync::atomic::Ordering::Relaxed);
        let out = super::plugin_runtime::attach_feed(
            id,
            &name,
            size,
            showing,
            filters.iter().map(ObsFilter::spec).collect(),
        );
        let old = fx.feed.replace(WindowFeed {
            id,
            out,
            size,
            filter_ids: ids,
            showing,
        });
        if let Some(old) = old {
            super::plugin_runtime::detach(old.id);
        }
    }

    fn stop_window_fx(&mut self) {
        if let Some(fx) = self.window_fx.take() {
            fx.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(feed) = fx.feed {
                super::plugin_runtime::detach(feed.id);
            }
        }
    }

    /// A filtered window capture ready to draw: (feed id, OBS Next's
    /// capture, the filtered image, size). The compositor copies the
    /// capture into the feed (id), and draws the filtered image.
    pub fn window_fx_frames(
        &self,
    ) -> Option<(
        u64,
        Arc<Mutex<CapturedFrame>>,
        Arc<Mutex<CapturedFrame>>,
        (u32, u32),
    )> {
        let fx = self.window_fx.as_ref()?;
        let feed = fx.feed.as_ref()?;
        let captured = fx.raw.lock().ok().is_some_and(|f| f.native);
        let filtered = feed.out.lock().ok().is_some_and(|f| f.shared.is_some());
        (captured && filtered).then(|| (feed.id, fx.raw.clone(), feed.out.clone(), feed.size))
    }

    /// The filter feed's id, for filter edits (they go to both).
    fn window_feed_id(&self) -> Option<u64> {
        self.window_fx.as_ref()?.feed.as_ref().map(|f| f.id)
    }

    /// OBS window capture sources (Windows Graphics Capture method, no
    /// enabled filters) are captured by OBS Next itself, timed like display
    /// capture; the OBS source keeps its settings, properties and audio.
    fn wants_native_window(&self) -> bool {
        let CaptureKind::Obs { type_id } = &self.kind else {
            return false;
        };
        let Some(o) = &self.obs_origin else {
            return type_id == "window_capture";
        };
        type_id == "window_capture"
            && o.settings.get("method").and_then(|m| m.as_i64()) != Some(1)
            && o.settings
                .get("window")
                .and_then(|w| w.as_str())
                .is_some_and(|w| !w.is_empty())
            && !o.filters.iter().any(|f| f.enabled)
    }

    /// Start or stop OBS Next's own window capture to match `wants_native_window`.
    fn sync_native_window(&mut self) {
        let want = self.active && cfg!(windows) && self.wants_native_window();
        if !want {
            self.stop_native_window();
            return;
        }
        if self.stop_flag.is_some() {
            return;
        }
        #[cfg(windows)]
        {
            let (Some(pixels), Some(o)) = (self.latest_pixels.clone(), &self.obs_origin) else {
                return;
            };
            let settings = o.settings.clone();
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.stop_flag = Some(stop.clone());
            thread::spawn(move || run_native_window(settings, pixels, stop));
        }
    }

    fn stop_native_window(&mut self) {
        if !self.is_plugin() {
            return;
        }
        if let Some(flag) = self.stop_flag.take() {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(p) = &self.latest_pixels {
                if let Ok(mut f) = p.lock() {
                    f.native = false;
                    f.times.clear();
                }
            }
        }
    }

    pub fn add_filter(&mut self, filter: ObsFilter) {
        if self.active && self.is_plugin() {
            super::plugin_runtime::add_filter(self.id, filter.spec());
        }
        // Native sources keep their (GPU) filters here too.
        if self.obs_origin.is_none() {
            self.obs_origin = Some(ObsOrigin {
                type_id: "monitor_capture".into(),
                settings: serde_json::json!({}),
                filters: Vec::new(),
            });
        }
        if let Some(o) = &mut self.obs_origin {
            o.filters.push(filter);
        }
        self.sync_native_window();
    }

    pub fn remove_filter(&mut self, filter: u64) {
        if let Some(o) = &mut self.obs_origin {
            o.filters.retain(|f| f.id != filter);
        }
        if self.active && self.is_plugin() {
            super::plugin_runtime::remove_filter(self.id, filter);
        }
        self.sync_native_window();
    }

    pub fn set_filter_enabled(&mut self, filter: u64, enabled: bool) {
        if let Some(f) = self.filter_mut(filter) {
            f.enabled = enabled;
        }
        if self.active && self.is_plugin() {
            super::plugin_runtime::set_filter_enabled(self.id, filter, enabled);
        }
        if let Some(feed) = self.window_feed_id() {
            super::plugin_runtime::set_filter_enabled(feed, filter, enabled);
        }
        self.sync_native_window();
    }

    pub fn set_filter_settings(&mut self, filter: u64, settings: serde_json::Value) {
        if let Some(f) = self.filter_mut(filter) {
            f.settings = settings.clone();
        }
        if let Some(feed) = self.window_feed_id() {
            super::plugin_runtime::update_filter(feed, filter, settings.clone());
        }
        if self.active && self.is_plugin() {
            super::plugin_runtime::update_filter(self.id, filter, settings);
        }
    }

    /// Move a filter one step earlier (`up`) or later in the chain.
    pub fn move_filter(&mut self, filter: u64, up: bool) {
        if let Some(o) = &mut self.obs_origin {
            if let Some(pos) = o.filters.iter().position(|f| f.id == filter) {
                let to = if up {
                    pos.checked_sub(1)
                } else {
                    (pos + 1 < o.filters.len()).then_some(pos + 1)
                };
                if let Some(to) = to {
                    o.filters.swap(pos, to);
                }
            }
        }
        if self.active && self.is_plugin() {
            super::plugin_runtime::move_filter(self.id, filter, up);
        }
    }

    fn filter_mut(&mut self, filter: u64) -> Option<&mut ObsFilter> {
        self.obs_origin
            .as_mut()?
            .filters
            .iter_mut()
            .find(|f| f.id == filter)
    }

    /// Plugin source currently on screen (asked to render).
    pub fn is_showing(&self) -> bool {
        self.showing
    }

    pub fn is_plugin(&self) -> bool {
        matches!(self.kind, CaptureKind::Obs { .. })
    }

    /// Why this source isn't showing (plugin sources only).
    pub fn error(&self) -> Option<String> {
        match self.kind {
            CaptureKind::Obs { .. } if self.active => super::plugin_runtime::source_error(self.id),
            _ => None,
        }
    }

    pub fn stop(&mut self) {
        self.stop_window_fx();
        if self.active && matches!(self.kind, CaptureKind::Obs { .. }) {
            super::plugin_runtime::detach(self.id);
        }
        self.active = false;
        if let Some(flag) = &self.stop_flag {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.latest_pixels = None;
        self.stop_flag = None;
    }

    pub fn poll_frame(&mut self) {
        if !self.active {
            return;
        }
        if let Some(shared) = &self.latest_pixels {
            if let Ok(frame) = shared.try_lock() {
                // Real dimensions come from the capture itself (any resolution,
                // ultrawide, scaled 4K, portrait…), not an assumed 1920 width.
                let has_image = !frame.data.is_empty() || frame.shared.is_some();
                if frame.width > 0 && frame.height > 0 && has_image {
                    self.last_frame = Some(FrameInfo {
                        width: frame.width,
                        height: frame.height,
                        timestamp_ms: now_ms(),
                        pixel_count: (frame.width as usize) * (frame.height as usize),
                    });
                }
            }
        }
    }
}

impl Drop for CaptureSource {
    fn drop(&mut self) {
        // Removing a source anywhere must also end its capture / plugin source.
        if self.active {
            self.stop();
        }
    }
}

/// Friendly names for OBS's built-in source types.
pub fn obs_type_label(type_id: &str) -> Option<&'static str> {
    Some(match type_id {
        "window_capture" => "Window Capture",
        "game_capture" => "Game Capture",
        "dshow_input" => "Video Capture Device",
        "browser_source" => "Browser Source",
        "image_source" => "Image",
        "ffmpeg_source" => "Media Source",
        "vlc_source" => "VLC Video Source",
        "slideshow" | "slideshow_v2" => "Image Slide Show",
        "text_gdiplus" | "text_gdiplus_v2" | "text_gdiplus_v3" => "Text",
        "text_ft2_source" | "text_ft2_source_v2" => "Text (FreeType 2)",
        "color_source" | "color_source_v2" | "color_source_v3" => "Color Source",
        "monitor_capture" => "Display Capture (OBS)",
        _ => return None,
    })
}

/// Display names of the connected monitors, by capture index.
pub fn monitor_names() -> Vec<String> {
    #[cfg(windows)]
    {
        use windows_capture::monitor::Monitor;
        Monitor::enumerate()
            .map(|list| {
                list.iter()
                    .enumerate()
                    .map(|(i, m)| match (m.width(), m.height()) {
                        (Ok(w), Ok(h)) => format!("Display {} · {w}×{h}", i + 1),
                        _ => format!("Display {}", i + 1),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        vec!["Display 1".into()]
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// What a Windows.Graphics.Capture session captures.
#[cfg(windows)]
#[derive(Clone, Copy)]
enum WgcTarget {
    Monitor(u32),
    /// A window (HWND); `client_area` crops off its title bar and borders.
    Window {
        hwnd: isize,
        client_area: bool,
    },
}

#[cfg(windows)]
fn run_display_capture(
    index: u32,
    hide_cursor: bool,
    pixels: Arc<Mutex<CapturedFrame>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    run_wgc_capture(WgcTarget::Monitor(index), hide_cursor, pixels, stop)
}

#[cfg(windows)]
fn run_wgc_capture(
    target: WgcTarget,
    hide_cursor: bool,
    pixels: Arc<Mutex<CapturedFrame>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    use windows_capture::{
        capture::{Context, GraphicsCaptureApiHandler},
        frame::Frame,
        graphics_capture_api::InternalCaptureControl,
        monitor::Monitor,
        settings::{
            ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
            MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
            TryIntoCaptureItemWithType,
        },
        window::Window,
    };

    use win61::core::{Interface, PCWSTR};
    use win61::Win32::Graphics::Direct3D11::{
        ID3D11Device, ID3D11DeviceContext, ID3D11Query, ID3D11Texture2D, D3D11_BIND_RENDER_TARGET,
        D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_QUERY_DESC, D3D11_QUERY_EVENT,
        D3D11_RESOURCE_MISC_SHARED, D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_DEFAULT,
    };
    use win61::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_TYPELESS, DXGI_SAMPLE_DESC};
    use win61::Win32::Graphics::Dxgi::IDXGIResource1;

    /// CPU fallback: ~30 fps (each copy is a full frame through RAM).
    const MIN_COPY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(33);
    /// Zero-copy: a GPU-to-GPU copy is cheap, so take every frame the
    /// monitor delivers (up to 5× the output rate: 300 Hz at 60 fps).
    /// Skipping some on a 240 Hz screen made the frame steps uneven.
    fn min_gpu_interval() -> std::time::Duration {
        std::time::Duration::from_secs_f64(0.15 / crate::core::video::fps().max(1.0))
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn QueryPerformanceCounter(count: *mut i64) -> i32;
        fn QueryPerformanceFrequency(freq: *mut i64) -> i32;
    }

    /// When the screen showed this frame, as an `Instant` (its
    /// SystemRelativeTime is QPC time in 100 ns units). Falls back to now.
    fn content_time(frame: &Frame) -> std::time::Instant {
        let now = std::time::Instant::now();
        let (mut qpc, mut freq) = (0i64, 0i64);
        let ok = unsafe {
            QueryPerformanceCounter(&mut qpc) != 0 && QueryPerformanceFrequency(&mut freq) != 0
        };
        if !ok || freq <= 0 {
            return now;
        }
        let now_100ns = (qpc as i128 * 10_000_000 / freq as i128) as i64;
        let age = now_100ns - frame.timestamp().Duration;
        // Negative or over a second: don't trust it.
        if !(0..10_000_000).contains(&age) {
            return now;
        }
        now.checked_sub(std::time::Duration::from_nanos(age as u64 * 100))
            .unwrap_or(now)
    }
    /// Enough slots that a fast monitor never overwrites one the compositor
    /// may still be reading (8 × 4.2 ms at 240 Hz).
    const SLOTS: usize = 8;
    /// DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE
    const SHARED_ACCESS: u32 = 0x8000_0001;

    /// D3D11 side of zero-copy: copies each captured frame into a shareable
    /// texture on the capture's own device, waits for the GPU, then publishes
    /// the slot index.
    struct GpuShare {
        ctx: ID3D11DeviceContext,
        query: ID3D11Query,
        textures: Vec<ID3D11Texture2D>,
        shared: Arc<SharedTextures>,
        next: usize,
    }

    impl GpuShare {
        fn new(src: &ID3D11Texture2D, width: u32, height: u32) -> Result<Self, String> {
            static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let err = |e: win61::core::Error| e.to_string();
            unsafe {
                let device: ID3D11Device = src.GetDevice().map_err(err)?;
                let ctx = device.GetImmediateContext().map_err(err)?;

                let qdesc = D3D11_QUERY_DESC {
                    Query: D3D11_QUERY_EVENT,
                    MiscFlags: 0,
                };
                let mut query = None;
                device.CreateQuery(&qdesc, Some(&mut query)).map_err(err)?;
                let query = query.ok_or("CreateQuery returned nothing")?;

                // TYPELESS so the compositor can view it as sRGB.
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: width,
                    Height: height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_TYPELESS,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: (D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0
                        | D3D11_RESOURCE_MISC_SHARED.0) as u32,
                };

                let mut textures = Vec::with_capacity(SLOTS);
                let mut handles = Vec::with_capacity(SLOTS);
                for _ in 0..SLOTS {
                    let mut tex = None;
                    device
                        .CreateTexture2D(&desc, None, Some(&mut tex))
                        .map_err(err)?;
                    let tex = tex.ok_or("CreateTexture2D returned nothing")?;
                    let res: IDXGIResource1 = tex.cast().map_err(err)?;
                    let handle = res
                        .CreateSharedHandle(None, SHARED_ACCESS, PCWSTR::null())
                        .map_err(err)?;
                    handles.push(handle.0 as isize);
                    textures.push(tex);
                }

                Ok(Self {
                    ctx,
                    query,
                    textures,
                    shared: Arc::new(SharedTextures {
                        generation: GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                        width,
                        height,
                        handles,
                    }),
                    next: 0,
                })
            }
        }

        /// GPU copy of `region` into the next slot; returns the slot once the
        /// copy is done.
        fn copy(&mut self, src: &ID3D11Texture2D, region: D3D11_BOX) -> usize {
            let slot = self.next;
            self.next = (self.next + 1) % SLOTS;
            unsafe {
                self.ctx.CopySubresourceRegion(
                    &self.textures[slot],
                    0,
                    0,
                    0,
                    0,
                    src,
                    0,
                    Some(&region),
                );
                self.ctx.End(&self.query);
                self.ctx.Flush();
                // Wait (briefly) until the copy has actually executed, so the
                // compositor never samples a half-written texture.
                let t0 = std::time::Instant::now();
                loop {
                    let mut done: i32 = 0;
                    let ok = self
                        .ctx
                        .GetData(
                            &self.query,
                            Some(&mut done as *mut i32 as *mut std::ffi::c_void),
                            4,
                            0,
                        )
                        .is_ok();
                    if (ok && done != 0) || t0.elapsed() > std::time::Duration::from_millis(50) {
                        break;
                    }
                    std::thread::yield_now();
                }
            }
            slot
        }
    }

    struct Handler {
        pixels: Arc<Mutex<CapturedFrame>>,
        stop: Arc<std::sync::atomic::AtomicBool>,
        last_copy: Option<std::time::Instant>,
        gpu: Option<GpuShare>,
        /// Zero-copy failed once on this capture: stay on the CPU path.
        gpu_failed: bool,
        /// Window capture: crop to this window's client area.
        client: Option<isize>,
        /// Window capture: mark frames as OBS Next's own (`CapturedFrame::native`).
        native: bool,
    }

    /// The window's client area within its captured image (like OBS's
    /// `get_client_box`), or the whole image.
    fn region(client: Option<isize>, width: u32, height: u32) -> D3D11_BOX {
        let full = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: width,
            bottom: height,
            back: 1,
        };
        let Some(hwnd) = client else {
            return full;
        };
        client_box(hwnd, width, height).unwrap_or(full)
    }

    impl Handler {
        /// Zero-copy path. Returns false if it couldn't be used.
        fn publish_gpu(&mut self, frame: &Frame) -> bool {
            if self.gpu_failed || !GPU_INTEROP.load(std::sync::atomic::Ordering::Relaxed) {
                return false;
            }
            let (w, h) = (frame.width(), frame.height());
            if w == 0 || h == 0 {
                return false;
            }
            let src: &ID3D11Texture2D = unsafe { frame.as_raw_texture() };
            let region = region(self.client, w, h);
            let (w, h) = (region.right - region.left, region.bottom - region.top);
            if w == 0 || h == 0 {
                return false;
            }
            let stale = self
                .gpu
                .as_ref()
                .map(|g| g.shared.width != w || g.shared.height != h)
                .unwrap_or(true);
            if stale {
                match GpuShare::new(src, w, h) {
                    Ok(g) => self.gpu = Some(g),
                    Err(e) => {
                        eprintln!("zero-copy capture unavailable, using CPU path: {e}");
                        self.gpu_failed = true;
                        return false;
                    }
                }
            }
            let Some(g) = self.gpu.as_mut() else {
                return false;
            };
            let shown = content_time(frame);
            let slot = g.copy(src, region);
            if let Ok(mut dest) = self.pixels.lock() {
                dest.native = self.native;
                if stale {
                    dest.times.clear();
                }
                dest.times.push((slot, shown));
                // Keep only slots the next copies won't overwrite soon.
                let keep = SLOTS - 3;
                if dest.times.len() > keep {
                    let extra = dest.times.len() - keep;
                    dest.times.drain(..extra);
                }
                dest.data.clear();
                dest.width = w;
                dest.height = h;
                dest.shared = Some(g.shared.clone());
                dest.slot = slot;
                dest.seq = dest.seq.wrapping_add(1);
            }
            true
        }
    }

    impl GraphicsCaptureApiHandler for Handler {
        type Flags = (
            Arc<Mutex<CapturedFrame>>,
            Arc<std::sync::atomic::AtomicBool>,
            WgcTarget,
        );
        type Error = Box<dyn std::error::Error + Send + Sync>;

        fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
            let (pixels, stop, target) = ctx.flags;
            let (client, native) = match target {
                WgcTarget::Monitor(_) => (None, false),
                WgcTarget::Window { hwnd, client_area } => (client_area.then_some(hwnd), true),
            };
            Ok(Self {
                pixels,
                stop,
                last_copy: None,
                gpu: None,
                gpu_failed: false,
                client,
                native,
            })
        }

        fn on_closed(&mut self) -> Result<(), Self::Error> {
            if self.native {
                release_native(&self.pixels);
            }
            Ok(())
        }

        fn on_frame_arrived(
            &mut self,
            frame: &mut Frame,
            control: InternalCaptureControl,
        ) -> Result<(), Self::Error> {
            if self.stop.load(std::sync::atomic::Ordering::Relaxed) {
                // Actually end the capture session (previously it kept running
                // in the background after the source was removed).
                control.stop();
                return Ok(());
            }
            let now = std::time::Instant::now();
            let zero_copy =
                !self.gpu_failed && GPU_INTEROP.load(std::sync::atomic::Ordering::Relaxed);
            let interval = if zero_copy {
                min_gpu_interval()
            } else {
                MIN_COPY_INTERVAL
            };
            if self
                .last_copy
                .is_some_and(|t| now.duration_since(t) < interval)
            {
                return Ok(());
            }
            if zero_copy && self.publish_gpu(frame) {
                self.last_copy = Some(now);
                return Ok(());
            }

            let area = region(self.client, frame.width(), frame.height());
            let Ok(mut buf) = frame.buffer() else {
                return Ok(());
            };
            let full_w = buf.width() as usize;
            let full_h = buf.height() as usize;
            let pitch = buf.row_pitch() as usize;
            let (left, top) = (area.left as usize, area.top as usize);
            let right = (area.right as usize).min(full_w);
            let bottom = (area.bottom as usize).min(full_h);
            if right <= left || bottom <= top || pitch < full_w * 4 {
                return Ok(());
            }
            let (width, height) = (right - left, bottom - top);
            let row = width * 4;
            let raw = buf.as_raw_buffer();
            if raw.len() < pitch * (bottom - 1) + right * 4 {
                return Ok(());
            }

            if let Ok(mut dest) = self.pixels.try_lock() {
                dest.native = self.native;
                dest.data.clear();
                dest.data.reserve(row * height);
                // GPU textures are often padded per row; strip it (and crop).
                for y in top..bottom {
                    let start = y * pitch + left * 4;
                    dest.data.extend_from_slice(&raw[start..start + row]);
                }
                dest.width = width as u32;
                dest.height = height as u32;
                dest.shared = None;
                dest.times.clear();
                dest.seq = dest.seq.wrapping_add(1);
                self.last_copy = Some(now);
            }
            Ok(())
        }
    }

    /// Start a session (borderless if Windows allows) and run it until it
    /// stops or the item closes.
    fn run<T: TryIntoCaptureItemWithType + Copy>(
        item: T,
        hide_cursor: bool,
        flags: <Handler as GraphicsCaptureApiHandler>::Flags,
    ) -> Result<(), String> {
        let stop = flags.1.clone();
        let settings = |border: DrawBorderSettings| {
            Settings::new(
                item,
                if hide_cursor {
                    CursorCaptureSettings::WithoutCursor
                } else {
                    CursorCaptureSettings::WithCursor
                },
                border,
                SecondaryWindowSettings::Default,
                MinimumUpdateIntervalSettings::Default,
                DirtyRegionSettings::Default,
                ColorFormat::Bgra8,
                flags.clone(),
            )
        };

        // No yellow "being captured" border (Windows 11). Older Windows, or
        // if Windows refuses: capture with the border rather than not at all.
        let borderless =
            windows_capture::graphics_capture_api::GraphicsCaptureApi::is_border_settings_supported()
                .unwrap_or(false);
        if borderless {
            match Handler::start(settings(DrawBorderSettings::WithoutBorder)) {
                Ok(()) => return Ok(()),
                Err(e) if stop.load(std::sync::atomic::Ordering::Relaxed) => {
                    return Err(e.to_string())
                }
                Err(e) => eprintln!("borderless capture failed, keeping the border: {e}"),
            }
        }
        Handler::start(settings(DrawBorderSettings::Default)).map_err(|e| e.to_string())
    }

    let flags = (pixels.clone(), stop.clone(), target);
    match target {
        WgcTarget::Monitor(index) => {
            let monitors = Monitor::enumerate().map_err(|e| e.to_string())?;
            let monitor = *monitors
                .get(index as usize)
                .ok_or("Monitor index out of range")?;
            run(monitor, hide_cursor, flags)
        }
        WgcTarget::Window { hwnd, .. } => {
            let result = run(
                Window::from_raw_hwnd(hwnd as *mut std::ffi::c_void),
                hide_cursor,
                flags,
            );
            release_native(&pixels);
            result
        }
    }
}

/// Hand a window capture's frame back to the plugin host's frames.
#[cfg(windows)]
fn release_native(pixels: &Arc<Mutex<CapturedFrame>>) {
    if let Ok(mut f) = pixels.lock() {
        f.native = false;
        f.times.clear();
    }
}

#[cfg(windows)]
mod win_api {
    #[repr(C)]
    #[derive(Default)]
    pub struct Rect {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }
    #[repr(C)]
    #[derive(Default)]
    pub struct Point {
        pub x: i32,
        pub y: i32,
    }
    #[link(name = "user32")]
    extern "system" {
        pub fn GetClientRect(hwnd: isize, rect: *mut Rect) -> i32;
        pub fn ClientToScreen(hwnd: isize, point: *mut Point) -> i32;
        pub fn GetClassNameW(hwnd: isize, name: *mut u16, max: i32) -> i32;
        pub fn IsWindow(hwnd: isize) -> i32;
    }
    #[link(name = "dwmapi")]
    extern "system" {
        pub fn DwmGetWindowAttribute(hwnd: isize, attr: u32, value: *mut Rect, size: u32) -> i32;
    }
    pub const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
}

/// Client area of `hwnd` inside its WGC image of `width`×`height` (OBS's
/// `get_client_box`).
#[cfg(windows)]
fn client_box(
    hwnd: isize,
    width: u32,
    height: u32,
) -> Option<win61::Win32::Graphics::Direct3D11::D3D11_BOX> {
    use win_api::*;
    let mut client = Rect::default();
    let mut frame = Rect::default();
    let mut upper_left = Point::default();
    let ok = unsafe {
        GetClientRect(hwnd, &mut client) != 0
            && client.left == 0
            && client.top == 0
            && client.right > 0
            && client.bottom > 0
            && DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut frame,
                std::mem::size_of::<Rect>() as u32,
            ) == 0
            && ClientToScreen(hwnd, &mut upper_left) != 0
    };
    if !ok {
        return None;
    }
    let left = (upper_left.x - frame.left).max(0) as u32;
    let top = (upper_left.y - frame.top).max(0) as u32;
    let w = if width > left {
        (width - left).min(client.right as u32)
    } else {
        1
    };
    let h = if height > top {
        (height - top).min(client.bottom as u32)
    } else {
        1
    };
    let b = win61::Win32::Graphics::Direct3D11::D3D11_BOX {
        left,
        top,
        front: 0,
        right: left + w,
        bottom: top + h,
        back: 1,
    };
    (b.right <= width && b.bottom <= height).then_some(b)
}

/// OBS's window setting ("title:class:exe", ':' written as "#3A", '#' as
/// "#22") → the best matching open window, like OBS's `find_window`: same
/// executable first, then exact title, then class.
#[cfg(windows)]
fn find_window(spec: &str) -> Option<isize> {
    let mut parts = spec
        .splitn(3, ':')
        .map(|p| p.replace("#3A", ":").replace("#22", "#"));
    let title = parts.next().unwrap_or_default();
    let class = parts.next().unwrap_or_default();
    let exe = parts.next().unwrap_or_default();
    let windows = windows_capture::window::Window::enumerate().ok()?;
    let mut best: Option<(u32, isize)> = None;
    for w in windows {
        let hwnd = w.as_raw_hwnd() as isize;
        let same_exe =
            !exe.is_empty() && w.process_name().is_ok_and(|n| n.eq_ignore_ascii_case(&exe));
        let same_title = !title.is_empty() && w.title().is_ok_and(|t| t == title);
        let mut buf = [0u16; 256];
        let n = unsafe { win_api::GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        let same_class =
            !class.is_empty() && n > 0 && String::from_utf16_lossy(&buf[..n as usize]) == class;
        let score = match (same_exe, same_title, same_class) {
            (true, true, _) => 4,
            (true, false, true) => 3,
            (true, false, false) => 2,
            (false, true, true) => 1,
            _ => 0,
        };
        if score > 0 && best.is_none_or(|(s, _)| score > s) {
            best = Some((score, hwnd));
        }
    }
    best.map(|(_, h)| h)
}

/// OBS Next's own capture of the window an OBS window capture source points
/// at, fed into that source's frame. Picks frames by screen time like
/// display capture (OBS's capture samples on libobs's clock instead, which
/// made motion uneven). Re-finds the window when it closes; until found,
/// the plugin host's frames show.
#[cfg(windows)]
fn run_native_window(
    settings: serde_json::Value,
    pixels: Arc<Mutex<CapturedFrame>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) {
    let spec = settings
        .get("window")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let cursor = settings
        .get("cursor")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let client_area = settings
        .get("client_area")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        if let Some(hwnd) = find_window(&spec) {
            let target = WgcTarget::Window { hwnd, client_area };
            if let Err(e) = run_wgc_capture(target, !cursor, pixels.clone(), stop.clone()) {
                eprintln!("window capture: {e}");
            }
            release_native(&pixels);
            if unsafe { win_api::IsWindow(hwnd) } != 0 {
                // Still there but capture ended/failed: don't spin.
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}
