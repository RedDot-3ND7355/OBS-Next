//! Vertical canvas (9:16), native (OBS Studio needs the Aitum Vertical
//! plugin): vertical scenes (scenes with a size of their own) are laid out
//! on a portrait canvas, shown and edited in the Vertical panel, and sent
//! to their own outputs (Settings → Output → "Vertical canvas"): streamed
//! and recorded at the same time as the main canvas, on their own encoder.

use super::*;
use crate::ui::theme::*;
use egui::{pos2, vec2, Align2, Color32, Rect, RichText, Sense, Stroke, StrokeKind, Ui};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct VerticalSettings {
    pub enabled: bool,
    pub width: u32,
    pub height: u32,
}

impl Default for VerticalSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            width: 1080,
            height: 1920,
        }
    }
}

impl VerticalSettings {
    pub fn size(&self) -> (u32, u32) {
        (
            self.width.clamp(128, 4096) & !1,
            self.height.clamp(128, 4096) & !1,
        )
    }
}

#[derive(Default)]
pub(crate) struct VerticalState {
    pub settings: VerticalSettings,
    /// The vertical scene on the vertical canvas (by name).
    pub program: Option<String>,
    /// The Sources panel and editing follow the vertical scene.
    pub editing: bool,
    /// Vertical outputs running: (output name, stream / record / replay).
    pub running: Vec<(String, SessionKind)>,
    /// Vertical replay buffers running: (output name, their segments).
    pub replays: Vec<(String, crate::core::ffmpeg::ReplayRing)>,
    /// Scene change in progress on the vertical canvas: the scene it's
    /// leaving, and since when (same transition as the main canvas).
    pub from: Option<(String, std::time::Instant)>,
    /// The chosen OBS transition's own copy for this canvas (it runs at
    /// the vertical size, between the two feeds below).
    pub obs_tr: Option<super::ObsTransitionSource>,
    /// Its two scene feeds (outgoing, incoming ids) and their size.
    pub obs_feeds: Option<([u64; 2], (u32, u32))>,
    /// That OBS transition running now.
    pub obs_run: Option<super::ObsTransitionRun>,
}

/// Runtime ids for the vertical canvas's OBS transition and its feeds.
fn next_runtime_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(3 << 61);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Plan key of the vertical canvas; its outputs are "vertical/<name>".
pub(crate) const KEY: &str = "vertical";

impl ObsNextApp {
    pub(super) fn is_vertical_scene(&self, i: usize) -> bool {
        self.compositor
            .scenes
            .get(i)
            .is_some_and(|s| s.size.is_some())
    }

    pub(super) fn vertical_scene_index(&self) -> Option<usize> {
        let name = self.vertical.program.as_ref()?;
        self.compositor
            .scenes
            .iter()
            .position(|s| &s.name == name && s.size.is_some())
    }

    /// The scene edited on the main canvas (never a vertical one).
    pub(super) fn main_edit_scene(&self) -> Option<usize> {
        let i = if self.studio_mode {
            self.preview_scene.or(self.compositor.program_scene)
        } else {
            self.compositor.program_scene
        }?;
        (!self.is_vertical_scene(i)).then_some(i)
    }

    /// Pick a vertical scene: on the vertical canvas, and edited (the main
    /// preview switches to it). The canvas turns on if it was off.
    pub(super) fn select_vertical_scene(&mut self, i: usize) {
        if let Some(s) = self.compositor.scenes.get(i) {
            // Another vertical scene on the canvas: transition to it.
            let leaving = self
                .vertical
                .program
                .clone()
                .filter(|old| *old != s.name)
                .filter(|_| {
                    self.transition.kind != super::TransitionKind::Cut
                        && self.transition.duration_ms > 0
                });
            if let Some(old) = leaving {
                self.vertical.from = Some((old, std::time::Instant::now()));
                // An OBS transition (stinger…): its vertical copy, when ready;
                // else the fade.
                let run = (self.transition.kind == super::TransitionKind::Obs)
                    .then(|| self.vertical_obs_ready())
                    .flatten();
                let was = self.vertical.obs_run.take();
                if let Some(t) = &self.vertical.obs_tr {
                    if run.is_some() {
                        crate::core::plugin_runtime::set_showing(t.id, true);
                    } else if was.is_some() {
                        crate::core::plugin_runtime::set_showing(t.id, false);
                    }
                }
                self.vertical.obs_run = run;
            }
            self.vertical.program = Some(s.name.clone());
            self.vertical.editing = true;
            self.selected_source = None;
            self.selected_child = None;
            if !self.vertical.settings.enabled {
                self.vertical.settings.enabled = true;
                self.save_settings_quietly();
            }
        }
    }

    /// Keep the vertical canvas's copy of the OBS transition (and its two
    /// scene feeds) attached while the OBS transition is the chosen one.
    pub(super) fn sync_vertical_obs_transition(&mut self) {
        use crate::core::plugin_runtime as rt;
        let want = (self.transition.kind == super::TransitionKind::Obs
            && self.vertical.settings.enabled)
            .then(|| self.obs_transition.clone())
            .flatten()
            .filter(|_| self.obs_dir().is_some());
        let size = self.vertical_tr_size(want.as_ref().map(|d| d.type_id.as_str()));
        // The feeds: the two scenes it sees, at the vertical size.
        let feeds_ok = self
            .vertical
            .obs_feeds
            .as_ref()
            .is_some_and(|(_, s)| *s == size);
        if want.is_none() || !feeds_ok {
            if let Some((ids, _)) = self.vertical.obs_feeds.take() {
                for id in ids {
                    rt::detach(id);
                }
            }
        }
        if want.is_some() && self.vertical.obs_feeds.is_none() {
            let ids = [next_runtime_id(), next_runtime_id()];
            for (k, id) in ids.iter().enumerate() {
                let name = format!("OBS Next vertical scene {}", k + 1);
                let _ = rt::attach_feed(*id, &name, size, false, Vec::new());
            }
            self.vertical.obs_feeds = Some((ids, size));
        }
        // The transition itself.
        if want.as_ref() == self.vertical.obs_tr.as_ref().map(|t| &t.def) {
            return;
        }
        if let (Some(w), Some(t)) = (&want, self.vertical.obs_tr.as_mut()) {
            if w.type_id == t.def.type_id && w.name == t.def.name {
                rt::update(t.id, w.settings.clone());
                t.def.settings = w.settings.clone();
                return;
            }
        }
        let old = self.vertical.obs_tr.take();
        if self.vertical.obs_run.take().is_some() {
            self.vertical.from = None;
        }
        if let Some(def) = want {
            let id = next_runtime_id();
            // Its own name: a shared one would reuse the main canvas's copy.
            let frame = rt::attach(
                id,
                &def.type_id,
                &format!("{} (vertical)", def.name),
                def.settings.clone(),
                false,
                Vec::new(),
            );
            self.vertical.obs_tr = Some(super::ObsTransitionSource { id, frame, def });
        }
        if let Some(t) = old {
            rt::detach(t.id);
        }
    }

    /// The size the vertical OBS transition runs at. Stingers: the main
    /// canvas's shape at the vertical canvas's height (their video keeps
    /// its proportions and fills the height; the sides are cropped off);
    /// other transitions: the vertical canvas itself.
    fn vertical_tr_size(&self, type_id: Option<&str>) -> (u32, u32) {
        let (vw, vh) = self.vertical.settings.size();
        if type_id != Some("obs_stinger_transition") {
            return (vw, vh);
        }
        let (cw, ch) = crate::core::video::canvas_f();
        let w = (vh as f32 * cw / ch.max(1.0)).round() as u32;
        ((w.max(vw) + 1) & !1, vh)
    }

    /// The vertical canvas's items placed in the middle of a `size` frame
    /// (as wide as the canvas or wider), for the transition's feeds.
    fn vertical_items_in(&self, mut items: Vec<PlanItem>, size: (u32, u32)) -> Vec<PlanItem> {
        let (vw, vh) = self.vertical.settings.size();
        let (cw, ch) = crate::core::video::canvas_f();
        let (fw, fh) = (size.0.max(1) as f32, size.1.max(1) as f32);
        // The feed fills the main canvas's clip space; the vertical canvas
        // takes its middle `vw` columns.
        let x0 = (fw - vw as f32) / 2.0 / fw * cw;
        let root = crate::core::transform::Transform {
            pos: [x0, 0.0],
            bounds_type: crate::core::transform::Bounds::Stretch,
            bounds: [vw as f32 / fw * cw, vh as f32 / fh * ch],
            ..Default::default()
        };
        self.vertical_fit(&mut items);
        for it in &mut items {
            it.parents.push((root, (vw, vh)));
        }
        items
    }

    /// A new run of the vertical OBS transition, if it can start now.
    fn vertical_obs_ready(&self) -> Option<super::ObsTransitionRun> {
        use crate::core::plugin_runtime as rt;
        static RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let t = self.vertical.obs_tr.as_ref()?;
        let (ids, _) = self.vertical.obs_feeds.as_ref()?;
        if rt::source_error(t.id).is_some() {
            return None;
        }
        let feeds_gen = rt::feed_texture(ids[0])?.generation;
        rt::feed_texture(ids[1])?;
        Some(super::ObsTransitionRun {
            run: RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            feeds_gen,
            sent: false,
            start_seq: t.frame.lock().map(|f| f.seq).unwrap_or(0),
            started: std::time::Instant::now(),
        })
    }

    /// Advance the vertical canvas's scene change: an OBS transition starts
    /// one frame after its scenes were fed and ends when the plugin host
    /// says so; a fade ends after the duration.
    fn tick_vertical_transition(&mut self) {
        use crate::core::plugin_runtime as rt;
        let size = self
            .vertical
            .obs_feeds
            .map(|(_, s)| s)
            .unwrap_or_else(|| self.vertical.settings.size());
        let feeds = self.vertical.obs_feeds.map(|(ids, _)| ids);
        if let (Some(run), Some(t)) = (
            self.vertical.obs_run.as_mut(),
            self.vertical.obs_tr.as_ref(),
        ) {
            if !run.sent && run.started.elapsed() >= std::time::Duration::from_millis(30) {
                rt::start_transition_on(
                    t.id,
                    self.transition.duration_ms,
                    run.run,
                    feeds,
                    Some(size),
                );
                run.sent = true;
            }
            let ended = rt::take_transition_ended(t.id, run.run);
            // The plugin host restarted mid-run: it won't finish this one.
            let lost = feeds
                .and_then(|ids| rt::feed_texture(ids[0]))
                .map(|f| f.generation)
                != Some(run.feeds_gen);
            let limit = std::time::Duration::from_secs(30).max(self.transition.duration() * 3);
            if ended || lost || run.started.elapsed() > limit {
                rt::set_showing(t.id, false);
                self.vertical.obs_run = None;
                self.vertical.from = None;
            }
            return;
        }
        let done = self
            .vertical
            .from
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= self.transition.duration());
        if done {
            self.vertical.from = None;
        }
    }

    /// Nothing needs the main canvas: a vertical scene is being edited
    /// (the main preview shows it) and no stream, recording, replay
    /// buffer, virtual camera, ISO recording, projector or transition uses
    /// Program. Its scene then unloads like any scene left (unless "Keep in
    /// memory") and comes back when you return to it.
    pub(super) fn main_idle(&self) -> bool {
        self.vertical.editing
            && self.vertical_scene_index().is_some()
            && !self.is_streaming()
            && self.record_started.is_none()
            && self.replay_started.is_none()
            && !self.virtual_cam
            && self.iso_running.is_empty()
            && self.projectors.is_empty()
            && self.transition_from.is_none()
    }

    /// The main preview while a vertical scene is picked: the vertical
    /// canvas, edited like the main one. `false`: not editing one.
    pub(super) fn vertical_main_canvas(&mut self, ui: &mut Ui, area: Rect) -> bool {
        if !self.vertical.editing {
            return false;
        }
        let Some(i) = self.vertical_scene_index() else {
            return false;
        };
        let (vw, vh) = self.vertical.settings.size();
        let rect = widgets::fit_aspect(area, vw as f32 / vh as f32);
        ui.painter().rect_filled(rect, 8.0, SUNKEN);
        self.canvas_shown.set(true);
        match self.engine.as_ref().and_then(|e| e.iso_preview(KEY)) {
            Some((tex, _)) => {
                ui.painter().image(
                    tex,
                    rect,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            None => {
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "Starting…",
                    font(13.0),
                    MUTED,
                );
            }
        }
        ui.painter()
            .rect_stroke(rect, 8.0, Stroke::new(2.0, ACCENT), StrokeKind::Outside);
        self.edit_canvas_scene(ui, rect, i);

        // Top-left: LIVE + scene name; bottom-right: size.
        let name = self.compositor.scenes[i].name.clone();
        let p = ui.painter();
        let mut x = rect.left() + 12.0;
        if !self.vertical.running.is_empty() {
            let r = widgets::paint_pill(
                p,
                pos2(x, rect.top() + 12.0),
                Align2::LEFT_TOP,
                "LIVE",
                Color32::WHITE,
                REC,
                Some(Color32::WHITE),
            );
            x = r.right() + 8.0;
        }
        widgets::paint_pill(
            p,
            pos2(x, rect.top() + 12.0),
            Align2::LEFT_TOP,
            &name,
            TEXT,
            Color32::from_black_alpha(170),
            None,
        );
        widgets::paint_pill(
            p,
            pos2(rect.right() - 12.0, rect.bottom() - 12.0),
            Align2::RIGHT_BOTTOM,
            &format!("9:16 · {vw}×{vh}"),
            ACCENT,
            Color32::from_black_alpha(170),
            None,
        );
        // Beside the canvas: back to the main scene. Drawn in place (not
        // laid out), so the control bar under the preview stays put.
        let b = Rect::from_min_size(pos2(rect.right() + 12.0, rect.top()), vec2(140.0, 30.0));
        let back = b.right() <= area.right() && {
            let r = ui
                .interact(b, ui.id().with("vertical_back"), Sense::click());
            widgets::accessible(ui, b, &r, "Back to the main scene");
            let r = r
                .on_hover_text("Back to editing the main scene");
            let p = ui.painter();
            p.rect(
                b,
                8.0,
                if r.hovered() { SURFACE_HI } else { SURFACE },
                Stroke::new(1.0, BORDER),
                StrokeKind::Inside,
            );
            p.text(
                b.center(),
                Align2::CENTER_CENTER,
                "← Main canvas",
                font(13.0),
                TEXT,
            );
            if r.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            r.clicked()
        };
        if back {
            self.vertical.editing = false;
            self.selected_source = None;
            self.selected_child = None;
        }
        true
    }

    /// A vertical scene put on the main Program (hotkey, automation,
    /// remote control…) goes to the vertical canvas instead; Program stays.
    pub(super) fn route_vertical_program(&mut self) {
        self.tick_vertical_transition();
        let Some(p) = self.compositor.program_scene else {
            return;
        };
        if !self.is_vertical_scene(p) {
            return;
        }
        self.select_vertical_scene(p);
        let back = self
            .last_program
            .as_ref()
            .and_then(|n| self.compositor.scenes.iter().position(|s| &s.name == n))
            .filter(|&i| !self.is_vertical_scene(i))
            .or_else(|| (0..self.compositor.scenes.len()).find(|&i| !self.is_vertical_scene(i)));
        match back {
            Some(i) => self.compositor.program_scene = Some(i),
            None => self.compositor.program_scene = None,
        }
        if self
            .preview_scene
            .is_some_and(|i| self.is_vertical_scene(i))
        {
            self.preview_scene = self.compositor.program_scene;
        }
    }

    /// Make a new, empty vertical scene and show it.
    pub(super) fn add_vertical_scene(&mut self) {
        let name = self.unique_scene_name("Vertical");
        let (w, h) = self.vertical.settings.size();
        let mut scene = Scene::new(name);
        scene.size = Some([w as f32, h as f32]);
        self.compositor.scenes.push(scene);
        let i = self.compositor.scenes.len() - 1;
        self.vertical.settings.enabled = true;
        self.select_vertical_scene(i);
        self.save_settings_quietly();
    }

    /// Turn scene `i` vertical (items keep their place relative to the
    /// canvas) or back to the main canvas.
    pub(super) fn toggle_vertical_scene(&mut self, i: usize) {
        let (vw, vh) = self.vertical.settings.size();
        let (cw, ch) = crate::core::video::canvas_f();
        let Some(s) = self.compositor.scenes.get_mut(i) else {
            return;
        };
        let (from, to) = match s.size {
            Some([w, h]) => ((w, h), (cw, ch)),
            None => ((cw, ch), (vw as f32, vh as f32)),
        };
        let (kx, ky) = (to.0 / from.0.max(1.0), to.1 / from.1.max(1.0));
        let k = kx.min(ky);
        for it in &mut s.items {
            if let Some(t) = &mut it.transform {
                t.pos = [t.pos[0] * kx, t.pos[1] * ky];
                t.scale = [t.scale[0] * k, t.scale[1] * k];
                t.bounds = [t.bounds[0] * k, t.bounds[1] * k];
            }
        }
        let now_vertical = s.size.is_none();
        s.size = now_vertical.then_some([vw as f32, vh as f32]);
        let name = s.name.clone();
        if now_vertical {
            self.vertical.settings.enabled = true;
            if self.compositor.program_scene == Some(i) {
                // Program can't show it: back to another scene.
                self.route_vertical_program();
            } else {
                self.select_vertical_scene(i);
            }
            self.save_settings_quietly();
        } else {
            if self.vertical.program.as_deref() == Some(name.as_str()) {
                self.vertical.program = None;
                self.vertical.editing = false;
            }
        }
    }

    /// The vertical canvas's items: the vertical scene's, placed through a
    /// parent that stretches its portrait canvas over the whole frame (so
    /// it fills the portrait target exactly).
    pub(super) fn vertical_items(&self, mut items: Vec<PlanItem>) -> Vec<PlanItem> {
        let (vw, vh) = self.vertical.settings.size();
        let (cw, ch) = crate::core::video::canvas_f();
        let root = crate::core::transform::Transform {
            pos: [0.0, 0.0],
            bounds_type: crate::core::transform::Bounds::Stretch,
            bounds: [cw, ch],
            ..Default::default()
        };
        self.vertical_fit(&mut items);
        for it in &mut items {
            it.parents.push((root, (vw, vh)));
        }
        items
    }

    /// Fitted items (no transform yet) fit the portrait canvas, not the
    /// main one.
    fn vertical_fit(&self, items: &mut [PlanItem]) {
        let (vw, vh) = self.vertical.settings.size();
        for it in items.iter_mut() {
            if it.parents.is_empty() && it.transform.is_none() {
                let size = it
                    .frame
                    .lock()
                    .ok()
                    .filter(|f| f.width > 0 && f.height > 0)
                    .map(|f| (f.width, f.height));
                if let Some((w, h)) = size {
                    it.transform = Some(crate::core::transform::fit_transform_in(
                        w, h, vw as f32, vh as f32,
                    ));
                }
            }
        }
    }

    /// The vertical canvas's items: its scene and, while changing scenes,
    /// the old one fading out over it (Move: matching sources glide).
    pub(super) fn vertical_plan_items(
        &self,
        i: usize,
        items: &dyn Fn(Option<usize>) -> Vec<PlanItem>,
        fx: &std::cell::RefCell<Vec<crate::core::gpu::ContainerPlan>>,
    ) -> Vec<PlanItem> {
        let mut to = items(Some(i));
        let from_idx = self.vertical.from.as_ref().and_then(|(name, at)| {
            let fi = self
                .compositor
                .scenes
                .iter()
                .position(|s| &s.name == name && s.size.is_some())?;
            (fi != i).then_some((fi, *at))
        });
        let Some((fi, at)) = from_idx else {
            return self.vertical_items(to);
        };
        // OBS transition: both scenes into its feeds; the canvas shows its
        // frames (the old scene until its first one).
        if let (Some(run), Some(t), Some((ids, size))) = (
            &self.vertical.obs_run,
            &self.vertical.obs_tr,
            &self.vertical.obs_feeds,
        ) {
            let from = self.vertical_items(items(Some(fi)));
            let from_feed = self.vertical_items_in(items(Some(fi)), *size);
            let to = self.vertical_items_in(to, *size);
            for (id, scene) in ids.iter().zip([from_feed, to]) {
                if let Some(feed) = crate::core::plugin_runtime::feed_texture(*id) {
                    fx.borrow_mut().push(crate::core::gpu::ContainerPlan {
                        id: *id,
                        items: scene,
                        size: *size,
                        feed,
                    });
                }
            }
            let fresh = t
                .frame
                .lock()
                .map(|f| f.seq != run.start_seq && f.shared.is_some())
                .unwrap_or(false);
            if !fresh {
                return from;
            }
            // Its middle, at 1:1 (a wider stinger frame is cropped at the
            // sides).
            let (vw, _) = self.vertical.settings.size();
            let side = size.0.saturating_sub(vw) / 2;
            let crop = crate::core::transform::Transform {
                crop: [side, 0, size.0.saturating_sub(vw) - side, 0],
                ..Default::default()
            };
            return self.vertical_items(vec![PlanItem {
                id: t.id,
                frame: t.frame.clone(),
                transform: Some(crop),
                keep_alpha: false,
                fx: Default::default(),
                parents: Vec::new(),
                blend: Default::default(),
                scale: Default::default(),
            }]);
        }
        let d = self.transition.duration().as_secs_f32();
        let p = if d <= 0.0 {
            1.0
        } else {
            (at.elapsed().as_secs_f32() / d).clamp(0.0, 1.0)
        };
        if p >= 1.0 {
            return self.vertical_items(to);
        }
        let mut from = items(Some(fi));
        if self.transition.kind == super::TransitionKind::Move {
            self.vertical_fit(&mut to);
            self.vertical_fit(&mut from);
            let names = |k: usize| -> std::collections::HashMap<u64, String> {
                self.compositor.scenes[k]
                    .items
                    .iter()
                    .map(|it| (it.source.id, it.source.name.clone()))
                    .collect()
            };
            from = super::move_transition::apply(from, &names(fi), &mut to, &names(i), p);
        }
        for it in &mut from {
            it.fx.opacity *= 1.0 - p;
        }
        let mut out = self.vertical_items(to);
        out.extend(self.vertical_items(from));
        out
    }

    /// Start the vertical outputs of `kind` (enabled, "Vertical canvas"
    /// on): each its own FFmpeg on the vertical canvas's frames. Returns
    /// (output, result) like the other pipelines.
    pub(super) fn start_vertical_outputs(
        &mut self,
        kind: SessionKind,
        outputs: &[Output],
    ) -> Vec<(String, Result<(), String>)> {
        let mut results = Vec::new();
        let Some(engine) = &self.engine else {
            return results;
        };
        if !self.vertical.settings.enabled || self.vertical_scene_index().is_none() {
            for o in outputs {
                results.push((
                    o.name.clone(),
                    Err(format!(
                        "{}: no vertical scene — add one (Scenes panel or Settings → Video)",
                        o.name
                    )),
                ));
            }
            return results;
        }
        let size = self.vertical.settings.size();
        for o in outputs {
            let codec = if o.encoder.obs_encoder().is_some() {
                super::wizard::gpu_codec(self.gpu_vendor)
                    .unwrap_or("x264")
                    .to_string()
            } else {
                o.encoder.codec.clone()
            };
            // Replay buffer: segments in a temp folder, in a circle.
            let ring = if kind == SessionKind::Replay {
                match crate::core::ffmpeg::replay_ring(o) {
                    Ok(mut r) => {
                        r.prefix = "Vertical Replay".into();
                        Some(r)
                    }
                    Err(e) => {
                        results.push((o.name.clone(), Err(e)));
                        continue;
                    }
                }
            } else {
                None
            };
            let mut out_args = Vec::new();
            let (muxer, target, label) = match (&o.sink, &ring) {
                (_, Some(r)) => {
                    let (muxer, target, args) = r.segment_output();
                    out_args = args;
                    (Some(muxer), target, format!("{} (vertical replay)", o.name))
                }
                (OutputSink::File { path }, None) => {
                    let format = o.file_format();
                    let dir =
                        std::path::PathBuf::from(crate::core::ffmpeg::recordings_folder(path));
                    let file = dir
                        .join(format!(
                            "OBS-Next Vertical {}.{}",
                            crate::core::ffmpeg::timestamp(),
                            format.extension()
                        ))
                        .display()
                        .to_string();
                    (Some(format.muxer()), file.clone(), file)
                }
                _ => match crate::core::ffmpeg::destination(o) {
                    // Stream delay: through a local relay, like the main
                    // canvas's streams (it sends on by itself).
                    Ok((muxer, url))
                        if kind == SessionKind::Stream
                            && crate::core::stream_delay::seconds() > 0 =>
                    {
                        match crate::core::stream_delay::Relay::start(
                            &o.name,
                            muxer,
                            &url,
                            crate::core::stream_delay::seconds(),
                        ) {
                            Ok(relay) => {
                                let (m, local) = relay.local_target();
                                (Some(m), local, o.name.clone())
                            }
                            Err(e) => {
                                results.push((o.name.clone(), Err(e)));
                                continue;
                            }
                        }
                    }
                    Ok((muxer, url)) => (Some(muxer), url, o.name.clone()),
                    Err(e) => {
                        results.push((o.name.clone(), Err(e)));
                        continue;
                    }
                },
            };
            let audio = Some(crate::core::iso::IsoAudio {
                bus: engine.audio_bus(),
                track: o.tracks().first().copied().unwrap_or(0),
            });
            match crate::core::iso::IsoRecorder::start_with(
                muxer,
                &out_args,
                &target,
                label,
                &codec,
                o.encoder.bitrate,
                o.encoder.keyint_sec,
                size,
                audio,
            ) {
                Ok(r) => {
                    if kind == SessionKind::Record {
                        r.set_paused(self.is_record_paused());
                    }
                    engine.iso_start(format!("{KEY}/{}", o.name), r);
                    self.vertical.running.push((o.name.clone(), kind));
                    if let Some(ring) = ring {
                        self.vertical.replays.push((o.name.clone(), ring));
                    }
                    results.push((o.name.clone(), Ok(())));
                }
                Err(e) => {
                    if let Some(ring) = ring {
                        let _ = std::fs::remove_dir_all(&ring.dir);
                    }
                    results.push((o.name.clone(), Err(format!("{}: {e}", o.name))))
                }
            }
        }
        results
    }

    pub(super) fn stop_vertical_outputs(&mut self, kind: SessionKind) {
        let keys: Vec<String> = self
            .vertical
            .running
            .iter()
            .filter(|(_, k)| *k == kind)
            .map(|(n, _)| format!("{KEY}/{n}"))
            .collect();
        self.vertical.running.retain(|(_, k)| *k != kind);
        if let Some(e) = &self.engine {
            e.iso_stop(&keys);
        }
        // Replay buffers: their segments go once FFmpeg has let go.
        if kind == SessionKind::Replay {
            let dirs: Vec<_> = self
                .vertical
                .replays
                .drain(..)
                .map(|(_, r)| r.dir)
                .collect();
            if !dirs.is_empty() {
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    for d in dirs {
                        let _ = std::fs::remove_dir_all(d);
                    }
                });
            }
        }
    }

    /// Save the vertical replay buffers' last seconds ("Vertical Replay
    /// <date>.mkv"). Returns whether any save was started.
    pub(super) fn save_vertical_replays(&mut self) -> bool {
        let Some(engine) = &self.engine else {
            return false;
        };
        let mut asked = false;
        let mut errors = Vec::new();
        for (_, ring) in &self.vertical.replays {
            match engine.encoders().save_replay_ring(ring.clone()) {
                Ok(()) => asked = true,
                Err(e) => errors.push(e),
            }
        }
        for e in errors {
            self.notify(format!("Vertical replay not saved: {e}"));
        }
        asked
    }

    // ---- Vertical panel ----------------------------------------------------

    pub(super) fn vertical_panel(&mut self, ui: &mut Ui) {
        let full = ui.available_rect_before_wrap();
        ui.allocate_rect(full, Sense::hover());
        let p = ui.painter();
        if !self.vertical.settings.enabled {
            p.text(
                full.center() - vec2(0.0, 12.0),
                Align2::CENTER_CENTER,
                "Vertical canvas is off",
                font_sb(14.0),
                TEXT_DIM,
            );
            p.text(
                full.center() + vec2(0.0, 12.0),
                Align2::CENTER_CENTER,
                "Turn it on in Settings → Video",
                font(12.5),
                MUTED,
            );
            return;
        }
        let (vw, vh) = self.vertical.settings.size();
        let area = full.shrink(10.0);
        let header = 26.0;
        let canvas_area = Rect::from_min_max(pos2(area.left(), area.top() + header), area.max);
        let rect = widgets::fit_aspect(canvas_area, vw as f32 / vh as f32);
        let scene = self.vertical_scene_index();
        let name = scene
            .and_then(|i| self.compositor.scenes.get(i))
            .map(|s| s.name.clone());
        let p = ui.painter();
        p.text(
            pos2(area.left(), area.top() + 10.0),
            Align2::LEFT_CENTER,
            format!("VERTICAL {vw}×{vh}"),
            font_sb(11.5),
            ACCENT,
        );
        if !self.vertical.running.is_empty() {
            p.text(
                pos2(area.right(), area.top() + 10.0),
                Align2::RIGHT_CENTER,
                "● LIVE",
                font_sb(11.5),
                REC,
            );
        }
        p.rect_filled(rect, 6.0, SUNKEN);
        self.canvas_shown.set(true);
        let tex = self.engine.as_ref().and_then(|e| e.iso_preview(KEY));
        match (scene, tex) {
            (Some(_), Some((tex, _))) => {
                ui.painter().image(
                    tex,
                    rect,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                let editing = self.vertical.editing;
                ui.painter().rect_stroke(
                    rect,
                    6.0,
                    Stroke::new(
                        if editing { 2.0 } else { 1.0 },
                        if editing { ACCENT } else { BORDER },
                    ),
                    StrokeKind::Outside,
                );
                // Clicking it edits the vertical scene in the main preview
                // (Sources panel too).
                if !editing
                    && ui.rect_contains_pointer(rect)
                    && ui.input(|i| i.pointer.any_pressed())
                {
                    self.vertical.editing = true;
                    self.selected_source = None;
                    self.selected_child = None;
                }
            }
            (Some(_), None) => {
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "Starting…",
                    font(13.0),
                    MUTED,
                );
            }
            (None, _) => {
                ui.painter().text(
                    rect.center() - vec2(0.0, 10.0),
                    Align2::CENTER_CENTER,
                    "No vertical scene",
                    font_sb(13.0),
                    TEXT_DIM,
                );
                let b = Rect::from_center_size(rect.center() + vec2(0.0, 22.0), vec2(150.0, 28.0));
                if ui.put(b, egui::Button::new("Add vertical scene")).clicked() {
                    self.add_vertical_scene();
                }
            }
        }
        if let Some(n) = name {
            ui.painter().text(
                pos2(rect.left() + 6.0, rect.bottom() - 12.0),
                Align2::LEFT_CENTER,
                n,
                font(11.5),
                Color32::from_white_alpha(200),
            );
        }
    }

    // ---- Settings → Video ---------------------------------------------------

    pub(super) fn vertical_settings_card(&mut self, ui: &mut Ui) {
        let mut changed = false;
        let mut add = false;
        let live = !self.vertical.running.is_empty();
        let v = &mut self.vertical.settings;
        super::settings::settings_card(ui, "Vertical canvas (9:16)", |ui| {
            ui.label(
                RichText::new(
                    "A second, portrait canvas for TikTok / Shorts / Reels, streamed and recorded at the \
                     same time as the main one. Vertical scenes are laid out on it (Vertical panel); \
                     outputs with \"Vertical canvas\" on (Settings → Output) send it.",
                )
                .color(TEXT_DIM),
            );
            ui.add_space(8.0);
            changed |= ui.checkbox(&mut v.enabled, "Vertical canvas on").changed();
            ui.add_enabled_ui(!live, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Size").color(TEXT_DIM));
                    for (w, h) in [(1080u32, 1920u32), (720, 1280), (1440, 2560)] {
                        let on = (v.width, v.height) == (w, h);
                        if ui.selectable_label(on, format!("{w}×{h}")).clicked() && !on {
                            v.width = w;
                            v.height = h;
                            changed = true;
                        }
                    }
                });
            });
            if live {
                ui.label(
                    RichText::new("Stop the vertical outputs to change the size.")
                        .font(font(12.0))
                        .color(MUTED),
                );
            }
            ui.add_space(4.0);
            if ui.button("Add vertical scene").clicked() {
                add = true;
            }
        });
        if add {
            self.add_vertical_scene();
        }
        if changed {
            // Vertical scenes follow the size.
            let (w, h) = self.vertical.settings.size();
            for s in self
                .compositor
                .scenes
                .iter_mut()
                .filter(|s| s.size.is_some())
            {
                s.size = Some([w as f32, h as f32]);
            }
            self.save_settings_quietly();
        }
    }
}
