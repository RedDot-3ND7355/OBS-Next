//! The engine: a dedicated render thread that composites, converts and feeds
//! the encoders at a fixed frame rate, independent of the UI.
//!
//! Hardware encoder sessions get one canvas copy per tick (zero-copy ring);
//! software ones get NV12 read back to the CPU.
//!
//! The UI only publishes *what* to draw (`RenderPlan`) and sends start/stop
//! requests. Rendering, NV12 readback and FFmpeg pacing all happen here, so
//! recording and streaming keep running while the window is minimized and are
//! never slowed by UI work.

use super::audio::ChannelFeed;
use super::audio_bus::AudioBus;
use super::ffmpeg::{EncodeManager, SessionEnded};
use super::gpu::{Canvas, GpuCompositor, RenderPlan, Thumbnail};

/// What a screenshot is of: a main canvas, or an extra one
/// (`RenderPlan::iso`, by key: a scene or source drawn on its own).
#[derive(Clone, Debug)]
pub enum ShotTarget {
    Canvas(Canvas),
    Extra(String),
}
use eframe::egui_wgpu::RenderState;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Shared {
    plan: Mutex<RenderPlan>,
    encoders: Mutex<EncodeManager>,
    /// Sessions that ended on their own, for the UI to report.
    ended: Mutex<Vec<SessionEnded>>,
    has_content: [AtomicBool; 2],
    stop: AtomicBool,
    /// No live canvas on screen (minimized, Settings, the preview tab
    /// hidden): no UI repaint per canvas frame (the UI ticks on its own
    /// timer).
    ui_idle: AtomicBool,
    /// Virtual camera output (Program as a webcam), while on.
    vcam: Mutex<Option<super::virtualcam::VirtualCam>>,
    /// Scene thumbnails by scene name: the last frame each scene showed on
    /// Program or Preview (refreshed every few seconds while it's there,
    /// and once more as it leaves).
    thumbs: Mutex<HashMap<String, Arc<Thumbnail>>>,
    /// Render numbers for the Stats panel (updated every second).
    stats: Mutex<RenderStats>,
    /// Screenshot asked for: canvas and PNG path; the result goes to `shots`.
    /// (what, file, frames waited for an extra canvas to appear).
    shot_request: Mutex<Option<(ShotTarget, std::path::PathBuf, u32)>>,
    shots: Mutex<Vec<Result<std::path::PathBuf, String>>>,
    /// ISO recordings running, by key (frames from the plan's `iso`).
    /// Keys "<target>/<name>" take the frames of extra canvas <target>
    /// (e.g. every vertical output takes "vertical").
    iso: Mutex<HashMap<String, super::iso::IsoRecorder>>,
    /// Preview textures of extra canvases (key → texture, size).
    iso_previews: Mutex<Vec<(String, egui::TextureId, (u32, u32))>>,
}

/// Render loop numbers over the last second.
#[derive(Clone, Copy, Debug, Default)]
pub struct RenderStats {
    pub fps: f64,
    /// Average / longest time to render a frame (ms).
    pub avg_render_ms: f64,
    pub max_render_ms: f64,
    /// Frames that came more than half a frame late, since start.
    pub late_total: u64,
    pub frames_total: u64,
    /// Time between frames (ms): average and longest (frame pacing).
    pub avg_interval_ms: f64,
    pub max_interval_ms: f64,
    /// GPU time of a frame (ms): average and longest; `None` when the GPU
    /// can't measure it.
    pub gpu_ms: Option<(f64, f64)>,
}

/// How often thumbnails of the scenes on screen are redrawn.
const THUMB_INTERVAL: Duration = Duration::from_secs(3);
/// After a scene switch, the new scene's first thumbnail comes this soon.
const THUMB_AFTER_SWITCH: Duration = Duration::from_millis(500);

/// Redraw the thumbnails of the Program / Preview scenes of `plan` (from
/// the last `render`'s uploaded sources), or only those named in `only`.
fn draw_scene_thumbs(
    compositor: &mut GpuCompositor,
    shared: &Shared,
    plan: &RenderPlan,
    only: Option<&[&str]>,
) {
    let wanted = [
        (plan.program_scene.as_deref(), Some(plan.program.as_slice())),
        (plan.preview_scene.as_deref(), plan.preview.as_deref()),
    ];
    let found: Vec<(Arc<Thumbnail>, &[super::gpu::PlanItem])> = {
        let thumbs = lock(&shared.thumbs);
        wanted
            .iter()
            .filter(|(name, _)| only.is_none_or_contains(*name))
            .filter_map(|(name, items)| Some((thumbs.get((*name)?)?.clone(), (*items)?)))
            .collect()
    };
    let jobs: Vec<(&Thumbnail, &[super::gpu::PlanItem])> = found
        .iter()
        .map(|(t, items)| (t.as_ref(), *items))
        .collect();
    compositor.draw_thumbnails(&jobs);
}

trait NoneOrContains {
    fn is_none_or_contains(&self, name: Option<&str>) -> bool;
}

impl NoneOrContains for Option<&[&str]> {
    fn is_none_or_contains(&self, name: Option<&str>) -> bool {
        match (self, name) {
            (None, _) => true,
            (Some(list), Some(n)) => list.contains(&n),
            (Some(_), None) => false,
        }
    }
}

pub struct Engine {
    shared: Arc<Shared>,
    audio: Arc<AudioBus>,
    egui_ids: [egui::TextureId; 2],
    render_state: RenderState,
    ctx: egui::Context,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    pub fn new(render_state: &RenderState, ctx: egui::Context) -> Self {
        let compositor = GpuCompositor::new(render_state);
        let egui_ids = compositor.egui_ids;
        let audio = Arc::new(AudioBus::default());
        let mut encoders = EncodeManager::new(audio.clone());
        // Hardware encoding must happen on the same GPU as the compositor.
        encoders.set_adapter_luid(compositor.adapter_luid());
        let shared = Arc::new(Shared {
            plan: Mutex::new(RenderPlan::default()),
            encoders: Mutex::new(encoders),
            ended: Mutex::new(Vec::new()),
            has_content: [AtomicBool::new(false), AtomicBool::new(false)],
            stop: AtomicBool::new(false),
            ui_idle: AtomicBool::new(false),
            vcam: Mutex::new(None),
            thumbs: Mutex::new(HashMap::new()),
            stats: Mutex::new(RenderStats::default()),
            shot_request: Mutex::new(None),
            shots: Mutex::new(Vec::new()),
            iso: Mutex::new(HashMap::new()),
            iso_previews: Mutex::new(Vec::new()),
        });

        let thread = spawn_render(compositor, shared.clone(), ctx.clone());

        Self {
            shared,
            audio,
            egui_ids,
            render_state: render_state.clone(),
            ctx,
            thread,
        }
    }

    /// Change the base/output resolution and frame rate. Refused while
    /// streaming or recording (like OBS Studio). The render thread is
    /// stopped, the canvases are made again at the new size, and it restarts;
    /// the virtual camera, if on, comes back at the new size.
    pub fn set_video(&mut self, v: super::video::VideoSettings) -> Result<(), String> {
        let v = v.sanitized();
        if v == super::video::current() {
            return Ok(());
        }
        if self.encoders().is_active() {
            return Err("Stop streaming and recording before changing video settings".into());
        }
        let vcam_was_on = lock(&self.shared.vcam).take().is_some();

        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        {
            let mut renderer = self.render_state.renderer.write();
            for id in &self.egui_ids {
                renderer.free_texture(id);
            }
            // Thumbnails follow the canvas aspect: start over.
            for (_, t) in lock(&self.shared.thumbs).drain() {
                renderer.free_texture(&t.egui_id);
            }
        }
        for flag in &self.shared.has_content {
            flag.store(false, Ordering::Relaxed);
        }

        super::video::store(v);
        self.encoders().reset_hw();
        let compositor = GpuCompositor::new(&self.render_state);
        self.egui_ids = compositor.egui_ids;
        self.shared.stop.store(false, Ordering::SeqCst);
        self.thread = spawn_render(compositor, self.shared.clone(), self.ctx.clone());

        if vcam_was_on {
            // The new settings are in effect either way; a camera that can't
            // come back is reported but doesn't undo them.
            if let Err(e) = self.set_virtual_camera(true) {
                eprintln!("virtual camera didn't restart: {e}");
            }
        }
        Ok(())
    }

    /// What to draw from now on.
    pub fn set_plan(&self, plan: RenderPlan) {
        *lock(&self.shared.plan) = plan;
    }

    /// The encoder audio mix (outputs in the plugin host take it too).
    pub fn audio_bus(&self) -> Arc<AudioBus> {
        self.audio.clone()
    }

    /// Channels to include in the encoded audio.
    pub fn set_audio_feeds(&self, feeds: Vec<Arc<ChannelFeed>>) {
        self.audio.set_feeds(feeds);
    }

    /// egui texture for a canvas, or `None` if nothing was drawn into it.
    pub fn output(&self, canvas: Canvas) -> Option<egui::TextureId> {
        let i = canvas as usize;
        self.shared.has_content[i]
            .load(Ordering::Relaxed)
            .then_some(self.egui_ids[i])
    }

    /// Keep thumbnails for exactly these scenes: make missing ones for
    /// `on_screen` (Program / Preview), drop those of scenes that are gone.
    pub fn sync_thumbnails(&self, on_screen: &[&str], scenes: &[&str]) {
        let mut thumbs = lock(&self.shared.thumbs);
        let gone: Vec<String> = thumbs
            .keys()
            .filter(|k| !scenes.contains(&k.as_str()))
            .cloned()
            .collect();
        let missing: Vec<&str> = on_screen
            .iter()
            .copied()
            .filter(|n| !thumbs.contains_key(*n))
            .collect();
        if !gone.is_empty() {
            let mut renderer = self.render_state.renderer.write();
            for k in gone {
                if let Some(t) = thumbs.remove(&k) {
                    renderer.free_texture(&t.egui_id);
                }
            }
        }
        for name in missing {
            thumbs.insert(
                name.to_string(),
                Arc::new(Thumbnail::new(&self.render_state)),
            );
        }
    }

    /// Save the thumbnails drawn this run as small PNGs in `dir` (one per
    /// scene, named by `file_name`): the scene list shows them next time
    /// until the scenes draw fresh ones. PNGs of scenes not in `scenes`
    /// are removed; those of scenes not shown this run are kept.
    pub fn save_thumbnails(
        &self,
        dir: &std::path::Path,
        scenes: &[&str],
        file_name: impl Fn(&str) -> String,
    ) {
        let thumbs: Vec<(String, Arc<Thumbnail>)> = lock(&self.shared.thumbs)
            .iter()
            .filter(|(n, t)| t.drawn.load(Ordering::Relaxed) && scenes.contains(&n.as_str()))
            .map(|(n, t)| (n.clone(), t.clone()))
            .collect();
        let keep: Vec<String> = scenes.iter().map(|s| file_name(s)).collect();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.ends_with(".png") && !keep.contains(&name) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        for (name, t) in thumbs {
            if let Some((w, h, rgba)) = GpuCompositor::read_thumbnail(&self.render_state, &t) {
                let _ = write_png(&dir.join(file_name(&name)), w, h, &rgba);
            }
        }
    }

    /// A scene's thumbnail, once it has been drawn.
    pub fn thumbnail(&self, scene: &str) -> Option<egui::TextureId> {
        lock(&self.shared.thumbs)
            .get(scene)
            .filter(|t| t.drawn.load(Ordering::Relaxed))
            .map(|t| t.egui_id)
    }

    /// Lock the encoders to start/stop sessions.
    /// Pause / resume these ISO and vertical recordings (with the main
    /// recording).
    pub fn iso_pause(&self, keys: &[String], paused: bool) {
        let map = lock(&self.shared.iso);
        for k in keys {
            if let Some(r) = map.get(k) {
                r.set_paused(paused);
            }
        }
    }

    /// Start feeding an ISO recording (the plan's `iso` entry with `key`).
    pub fn iso_start(&self, key: String, recorder: super::iso::IsoRecorder) {
        lock(&self.shared.iso).insert(key, recorder);
    }

    /// Stop ISO recordings (their files are finished in the background);
    /// returns their files.
    pub fn iso_stop(&self, keys: &[String]) -> Vec<String> {
        let mut map = lock(&self.shared.iso);
        keys.iter()
            .filter_map(|k| map.remove(k))
            .map(|r| r.path.clone())
            .collect()
    }

    /// The preview texture of extra canvas `key` (e.g. "vertical").
    pub fn iso_preview(&self, key: &str) -> Option<(egui::TextureId, (u32, u32))> {
        lock(&self.shared.iso_previews)
            .iter()
            .find(|(k, _, _)| k == key)
            .map(|(_, t, s)| (*t, *s))
    }

    /// ISO recordings running: (key, alive, frames sent, dropped).
    pub fn iso_status(&self) -> Vec<(String, bool, u64, u64)> {
        lock(&self.shared.iso)
            .iter()
            .map(|(k, r)| (k.clone(), r.alive(), r.sent, r.dropped))
            .collect()
    }

    /// Save a PNG of a canvas after the next frame (see `take_screenshots`).
    pub fn screenshot(&self, canvas: Canvas, path: std::path::PathBuf) {
        self.screenshot_of(ShotTarget::Canvas(canvas), path);
    }

    /// The same for an extra canvas too (`RenderPlan::iso`, by key).
    pub fn screenshot_of(&self, target: ShotTarget, path: std::path::PathBuf) {
        *lock(&self.shared.shot_request) = Some((target, path, 0));
    }

    /// Save a PNG of a canvas (or an extra one: publish the plan that adds
    /// it first) and wait until it's written (remote control:
    /// obs-websocket clients read the file as soon as the reply comes). The
    /// result stays queued for `take_screenshots` too. Call it from the
    /// thread that takes the screenshots (the UI), or results can be missed.
    pub fn screenshot_wait_of(
        &self,
        target: ShotTarget,
        path: std::path::PathBuf,
        timeout: Duration,
    ) -> Result<std::path::PathBuf, String> {
        let before = lock(&self.shared.shots).len();
        self.screenshot_of(target, path);
        let until = Instant::now() + timeout;
        loop {
            if let Some(r) = lock(&self.shared.shots).get(before) {
                return r.clone();
            }
            if Instant::now() >= until {
                return Err("the screenshot took too long".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Finished screenshots (saved file, or why not).
    pub fn take_screenshots(&self) -> Vec<Result<std::path::PathBuf, String>> {
        std::mem::take(&mut *lock(&self.shared.shots))
    }

    /// Render loop numbers (Stats panel).
    /// The UI shows no live canvas: stop asking it to repaint for every
    /// canvas frame.
    pub fn set_ui_idle(&self, idle: bool) {
        self.shared.ui_idle.store(idle, Ordering::Relaxed);
    }

    pub fn render_stats(&self) -> RenderStats {
        *lock(&self.shared.stats)
    }

    pub fn encoders(&self) -> MutexGuard<'_, EncodeManager> {
        lock(&self.shared.encoders)
    }

    /// Start built-in encoding for `outputs`. FFmpeg and the GPU encoder
    /// start without holding the encoders' lock: the render thread takes it
    /// every frame, so holding it would hitch the preview and stall the
    /// outputs already running.
    pub fn start_encoding(
        &self,
        kind: crate::core::ffmpeg::SessionKind,
        outputs: &[&crate::core::output::Output],
    ) -> Vec<(String, Result<(), String>)> {
        let plan = self.encoders().plan_start(kind, outputs);
        let spawned = plan.spawn();
        self.encoders().finish_start(spawned)
    }

    /// Split the built-in recordings (see `EncodeManager::split_recording`);
    /// the old files keep recording while the new ones start.
    pub fn split_recording(
        &self,
        outputs: &[&crate::core::output::Output],
    ) -> Result<usize, String> {
        let Some(plan) = self.encoders().plan_split(outputs)? else {
            return Ok(0);
        };
        let spawned = plan.spawn();
        self.encoders().finish_split(spawned)
    }

    /// Start/stop the virtual camera (Program at the output size and rate).
    pub fn set_virtual_camera(&self, on: bool) -> Result<(), String> {
        let mut vcam = lock(&self.shared.vcam);
        if on && vcam.is_none() {
            let (w, h) = super::video::output();
            *vcam = Some(super::virtualcam::VirtualCam::start(
                w,
                h,
                super::video::fps_frac(),
            )?);
        } else if !on {
            *vcam = None;
        }
        Ok(())
    }

    /// Sessions that ended by themselves since the last call.
    pub fn take_ended(&self) -> Vec<SessionEnded> {
        std::mem::take(&mut *lock(&self.shared.ended))
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let mut renderer = self.render_state.renderer.write();
        for id in &self.egui_ids {
            renderer.free_texture(id);
        }
        for (_, t) in lock(&self.shared.thumbs).drain() {
            renderer.free_texture(&t.egui_id);
        }
    }
}

fn spawn_render(
    compositor: GpuCompositor,
    shared: Arc<Shared>,
    ctx: egui::Context,
) -> Option<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("render".into())
        .spawn(move || {
            super::gpu_priority::raise_thread();
            render_loop(compositor, shared, ctx)
        })
        .ok()
}

/// Nudges the next tick toward half a period after the newest plugin frame
/// (window / game capture run on libobs's own clock). Without this, the two
/// 60 Hz clocks drift in and out of phase and frames get shown twice or
/// skipped. Moves at most 0.5 ms per frame, so it is invisible.
/// Where in libobs's frame period we render (fraction after its frames
/// arrive). Early enough that our copy into the Program feed is done well
/// before libobs's next tick reads it for OBS encoders (half a period left
/// too little room once our own render time was added), late enough that
/// the plugin frames have surely arrived.
const PHASE_TARGET: f64 = 0.25;

fn phase_lock(next: Instant, period: Duration) -> Instant {
    let Some(arrived) = super::plugin_runtime::last_frame_arrival() else {
        return next;
    };
    // Only while plugin frames are flowing.
    if arrived.elapsed() > period * 3 {
        return next;
    }
    let p = period.as_secs_f64();
    let since = if next >= arrived {
        (next - arrived).as_secs_f64()
    } else {
        -(arrived - next).as_secs_f64()
    };
    // Phase of our tick within the plugin's frame period, in [-p/2, p/2)
    // around the target.
    let err = (since - p * PHASE_TARGET).rem_euclid(p);
    let err = if err >= p / 2.0 { err - p } else { err };
    let step = (err * 0.1).clamp(-0.0005, 0.0005);
    if step >= 0.0 {
        next.checked_sub(Duration::from_secs_f64(step))
            .unwrap_or(next)
    } else {
        next + Duration::from_secs_f64(-step)
    }
}

/// One source's frame pacing as seen by the render loop.
#[derive(Default)]
struct SourcePacing {
    seq: u64,
    size: (u32, u32),
    /// Renders by how many captured frames the source moved since the last
    /// one (index 9 = 9 or more). Evenly paced: one bucket only (1 for
    /// libobs sources, 4 for display capture on a 240 Hz screen at 60 fps).
    steps: [u32; 10],
    /// Time-stamped captures: screen time of the frame used last, and how
    /// far (ms, rounded) the picture moved per render.
    shown: Option<Instant>,
    content: std::collections::BTreeMap<u32, u32>,
}

/// Frame pacing numbers, appended to frame-timing.log every 5 s, so stutter
/// can be measured instead of guessed.
struct Pacing {
    since: Instant,
    last_tick: Option<Instant>,
    ticks: u32,
    late: u32,
    worst_gap: Duration,
    /// Our tick's offset after the last plugin frame arrival (ms): min, max.
    phase: Option<(f64, f64)>,
    /// Longest render (tick start → done), ms.
    worst_work: f64,
    /// Stats panel: this second's frames, render time sum and max, and
    /// totals.
    sec_start: Instant,
    sec_frames: u32,
    sec_work: f64,
    sec_max: f64,
    /// This second's frame intervals: sum, count, longest (ms).
    sec_gap: (f64, u32, f64),
    /// This second's GPU times: sum, count, longest (ms); `None`: can't
    /// measure.
    sec_gpu: Option<(f64, u32, f64)>,
    late_total: u64,
    frames_total: u64,
    sources: HashMap<u64, SourcePacing>,
    file: Option<std::fs::File>,
}

impl Pacing {
    fn new() -> Self {
        let file = std::fs::File::create(crate::app_config_dir().join("frame-timing.log")).ok();
        Self {
            since: Instant::now(),
            last_tick: None,
            ticks: 0,
            late: 0,
            worst_gap: Duration::ZERO,
            phase: None,
            worst_work: 0.0,
            sec_start: Instant::now(),
            sec_frames: 0,
            sec_work: 0.0,
            sec_max: 0.0,
            sec_gap: (0.0, 0, 0.0),
            sec_gpu: None,
            late_total: 0,
            frames_total: 0,
            sources: HashMap::new(),
            file,
        }
    }

    fn tick(&mut self, plan: &RenderPlan, period: Duration) {
        let now = Instant::now();
        if let Some(prev) = self.last_tick {
            let gap = now - prev;
            self.worst_gap = self.worst_gap.max(gap);
            let ms = gap.as_secs_f64() * 1000.0;
            self.sec_gap.0 += ms;
            self.sec_gap.1 += 1;
            self.sec_gap.2 = self.sec_gap.2.max(ms);
            if gap > period * 3 / 2 {
                self.late += 1;
                self.late_total += 1;
            }
        }
        self.last_tick = Some(now);
        self.ticks += 1;
        if let Some(arrived) = super::plugin_runtime::last_frame_arrival() {
            if now.saturating_duration_since(arrived) < period * 3 {
                let p = period.as_secs_f64() * 1000.0;
                let ms = now.saturating_duration_since(arrived).as_secs_f64() * 1000.0 % p;
                let (lo, hi) = self.phase.unwrap_or((ms, ms));
                self.phase = Some((lo.min(ms), hi.max(ms)));
            }
        }

        let mut seen = std::collections::HashSet::new();
        for item in plan.program.iter().chain(plan.preview.iter().flatten()) {
            if !seen.insert(item.id) {
                continue;
            }
            let Ok(f) = item.frame.try_lock() else {
                continue;
            };
            if f.shared.is_none() && f.data.is_empty() {
                continue;
            }
            let (seq, size) = (f.seq, (f.width, f.height));
            drop(f);
            let p = self.sources.entry(item.id).or_insert_with(|| SourcePacing {
                seq,
                size,
                ..Default::default()
            });
            let step = seq.wrapping_sub(p.seq).min(9) as usize;
            p.steps[step] += 1;
            p.seq = seq;
            p.size = size;
        }

        if self.since.elapsed() >= Duration::from_secs(5) {
            self.flush();
        }
    }

    /// GPU times read back this tick (`None`: the GPU can't measure).
    fn gpu_times(&mut self, times: Option<Vec<f64>>) {
        let Some(times) = times else {
            self.sec_gpu = None;
            return;
        };
        let g = self.sec_gpu.get_or_insert((0.0, 0, 0.0));
        for ms in times {
            g.0 += ms;
            g.1 += 1;
            g.2 = g.2.max(ms);
        }
    }

    /// The render of this tick is done.
    fn done(&mut self, chosen: &HashMap<u64, Instant>, shared: &Shared) {
        if let Some(t) = self.last_tick {
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            self.sec_frames += 1;
            self.frames_total += 1;
            self.sec_work += ms;
            self.sec_max = self.sec_max.max(ms);
        }
        let secs = self.sec_start.elapsed().as_secs_f64();
        if secs >= 1.0 {
            *lock(&shared.stats) = RenderStats {
                fps: self.sec_frames as f64 / secs,
                avg_render_ms: self.sec_work / self.sec_frames.max(1) as f64,
                max_render_ms: self.sec_max,
                late_total: self.late_total,
                frames_total: self.frames_total,
                avg_interval_ms: self.sec_gap.0 / self.sec_gap.1.max(1) as f64,
                max_interval_ms: self.sec_gap.2,
                gpu_ms: self
                    .sec_gpu
                    .filter(|g| g.1 > 0)
                    .map(|g| (g.0 / g.1 as f64, g.2)),
            };
            self.sec_gap = (0.0, 0, 0.0);
            if let Some(g) = self.sec_gpu.as_mut() {
                *g = (0.0, 0, 0.0);
            }
            self.sec_start = Instant::now();
            self.sec_frames = 0;
            self.sec_work = 0.0;
            self.sec_max = 0.0;
        }
        for (id, &shown) in chosen {
            let p = self.sources.entry(*id).or_default();
            if let Some(prev) = p.shown {
                if shown >= prev {
                    let ms = (shown - prev).as_secs_f64() * 1000.0;
                    *p.content.entry(ms.round() as u32).or_default() += 1;
                }
            }
            p.shown = Some(shown);
        }
        if let Some(t) = self.last_tick {
            self.worst_work = self.worst_work.max(t.elapsed().as_secs_f64() * 1000.0);
        }
    }

    fn flush(&mut self) {
        use std::io::Write;
        let secs = self.since.elapsed().as_secs_f64();
        let mut out = format!(
            "{:.0} fps rendered, {} late ticks, worst gap {:.1} ms, longest render {:.1} ms{}\n",
            self.ticks as f64 / secs,
            self.late,
            self.worst_gap.as_secs_f64() * 1000.0,
            self.worst_work,
            self.phase
                .map(|(lo, hi)| format!(", after libobs frames {lo:.1}–{hi:.1} ms"))
                .unwrap_or_default()
        );
        let mut ids: Vec<_> = self.sources.keys().copied().collect();
        ids.sort_unstable();
        for id in ids {
            let Some(p) = self.sources.get_mut(&id) else {
                continue;
            };
            if p.steps[1..].iter().any(|&n| n > 0) {
                let steps: Vec<String> = p
                    .steps
                    .iter()
                    .enumerate()
                    .filter(|(_, &n)| n > 0)
                    .map(|(i, n)| format!("{i}{}: {n}", if i == 9 { "+" } else { "" }))
                    .collect();
                out += &format!(
                    "  source {id} {}x{}: frames moved per render {}\n",
                    p.size.0,
                    p.size.1,
                    steps.join(" | ")
                );
            }
            if !p.content.is_empty() {
                let steps: Vec<String> = p
                    .content
                    .iter()
                    .map(|(ms, n)| format!("{ms} ms: {n}"))
                    .collect();
                out += &format!(
                    "  source {id}: screen time moved per render {}\n",
                    steps.join(" | ")
                );
            }
            p.steps = [0; 10];
            p.content.clear();
        }
        if let Some(f) = self.file.as_mut() {
            let _ = f.write_all(out.as_bytes());
        }
        self.since = Instant::now();
        self.ticks = 0;
        self.late = 0;
        self.worst_gap = Duration::ZERO;
        self.worst_work = 0.0;
        self.phase = None;
    }
}

/// The render thread's next frame time and period, for sources that draw
/// on the CPU (the Input Overlay) so their frames are ready just before the
/// compositor takes them: even motion, no beating against the output rate.
static FRAME_CLOCK: Mutex<Option<(Instant, Duration)>> = Mutex::new(None);

fn publish_clock(next: Instant, period: Duration) {
    if let Ok(mut c) = FRAME_CLOCK.lock() {
        *c = Some((next, period));
    }
}

/// When the compositor renders its next frame (a time on its frame grid)
/// and its frame period; `None` before the render thread runs.
/// Canvas frames drawn so far (diagnostics).
pub static CANVAS_FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn frame_clock() -> Option<(Instant, Duration)> {
    FRAME_CLOCK.lock().ok().and_then(|c| *c)
}

fn render_loop(mut compositor: GpuCompositor, shared: Arc<Shared>, ctx: egui::Context) {
    // Settings → Video frame rate (the thread restarts when it changes).
    let period = Duration::from_secs_f64(1.0 / super::video::fps());
    let mut next = Instant::now();
    let started = Instant::now();
    let mut thumbs_at = Instant::now();
    // The plan of the last frame (its scenes' thumbnails are taken once
    // more when they leave Program / Preview).
    let mut last: Option<RenderPlan> = None;
    let mut pacing = Pacing::new();

    while !shared.stop.load(Ordering::SeqCst) {
        let plan = lock(&shared.plan).clone();
        compositor.tick_at = Some(next);
        publish_clock(next, period);
        compositor.chosen.clear();
        pacing.tick(&plan, period);
        let (active, cpu_frames, hw_ring) = {
            let enc = lock(&shared.encoders);
            (enc.is_active(), enc.needs_cpu_frames(), enc.hw_ring())
        };
        // The virtual camera also needs NV12 on the CPU (shared memory).
        let vcam_on = lock(&shared.vcam).is_some();

        // A scene leaving Program / Preview: its last look, before the new
        // plan replaces what the compositor holds; the new one soon after.
        if let Some(prev) = &last {
            let left: Vec<&str> = [prev.program_scene.as_deref(), prev.preview_scene.as_deref()]
                .into_iter()
                .flatten()
                .filter(|n| {
                    plan.program_scene.as_deref() != Some(*n)
                        && plan.preview_scene.as_deref() != Some(*n)
                })
                .collect();
            if !left.is_empty() {
                draw_scene_thumbs(&mut compositor, &shared, prev, Some(&left));
                thumbs_at = Instant::now()
                    .checked_sub(THUMB_INTERVAL.saturating_sub(THUMB_AFTER_SWITCH))
                    .unwrap_or(thumbs_at);
            }
        }

        // Extra canvases (ISO, vertical): which recorders encode on the
        // GPU (their rings) and which need NV12 read back.
        {
            let map = lock(&shared.iso);
            let mut rings: HashMap<String, Vec<Arc<super::capture::SharedTextures>>> =
                HashMap::new();
            let mut cpu = std::collections::HashSet::new();
            for (key, r) in map.iter() {
                let Some(target) = plan.iso.iter().map(|p| p.key.as_str()).find(|p| {
                    key == p
                        || key
                            .strip_prefix(p)
                            .is_some_and(|rest| rest.starts_with('/'))
                }) else {
                    continue;
                };
                if let Some(ring) = r.hw_ring() {
                    rings.entry(target.to_string()).or_default().push(ring);
                }
                if r.needs_cpu() {
                    cpu.insert(target.to_string());
                }
            }
            compositor.set_iso_outputs(rings, cpu);
        }
        let hw_slot = compositor.render(&plan, cpu_frames || vcam_on, hw_ring.as_deref());
        let iso_slots = compositor.take_iso_hw_slots();
        if !iso_slots.is_empty() {
            let mut map = lock(&shared.iso);
            for (generation, slot) in iso_slots {
                for r in map.values_mut() {
                    r.push_slot(generation, slot);
                }
            }
        }
        pacing.gpu_times(compositor.take_gpu_times());
        for (i, flag) in shared.has_content.iter().enumerate() {
            flag.store(compositor.has_content[i], Ordering::Relaxed);
        }
        // Thumbnails of the scenes on screen (small, every few seconds).
        if thumbs_at.elapsed() >= THUMB_INTERVAL {
            thumbs_at = Instant::now();
            draw_scene_thumbs(&mut compositor, &shared, &plan, None);
        }
        last = Some(plan.clone());

        let mut frame = if cpu_frames || vcam_on {
            compositor.take_nv12()
        } else {
            None
        };
        if let (Some(f), true) = (&frame, vcam_on) {
            if let Some(vcam) = lock(&shared.vcam).as_mut() {
                let ts = started.elapsed().as_nanos() as u64;
                vcam.push(f, ts);
            }
        }
        if !cpu_frames {
            frame = None;
        }
        if active {
            let ended = {
                let mut enc = lock(&shared.encoders);
                if let Some(frame) = frame {
                    enc.push_frame(Arc::new(frame));
                }
                if let Some(slot) = hw_slot {
                    enc.push_hw_frame(slot);
                }
                enc.pump()
            };
            if !ended.is_empty() {
                lock(&shared.ended).extend(ended);
            }
        }

        // New canvas content: let the UI repaint (no-op while minimized);
        // it draws within one screen refresh. A (tiny) delay because egui
        // answers an immediate request with two frames (the second to let
        // layout settle); a new canvas texture needs just one.
        CANVAS_FRAMES.fetch_add(1, Ordering::Relaxed);
        if !shared.ui_idle.load(Ordering::Relaxed) {
            ctx.request_repaint_after(Duration::from_micros(1));
        }

        pacing.done(&compositor.chosen, &shared);
        {
            let previews = compositor.iso_previews();
            let mut p = lock(&shared.iso_previews);
            if *p != previews {
                *p = previews;
            }
        }
        let iso_frames = compositor.take_iso_frames();
        if !iso_frames.is_empty() {
            let mut map = lock(&shared.iso);
            for (key, frame) in iso_frames {
                if let Some(r) = map.get_mut(&key) {
                    r.push(frame);
                    continue;
                }
                // Several outputs on one extra canvas: a copy each.
                let prefix = format!("{key}/");
                let mut takers: Vec<&mut super::iso::IsoRecorder> = map
                    .iter_mut()
                    .filter(|(k, _)| k.starts_with(&prefix))
                    .map(|(_, r)| r)
                    .collect();
                if let Some(last) = takers.pop() {
                    for r in takers {
                        r.push(frame.clone());
                    }
                    last.push(frame);
                }
            }
        }
        let shot = lock(&shared.shot_request).take();
        let mut continue_shot = false;
        if let Some((target, path, waited)) = shot {
            let pixels = match &target {
                ShotTarget::Canvas(c) => compositor.read_canvas(*c),
                ShotTarget::Extra(key) => compositor.read_extra(key),
            };
            // An extra canvas comes with the next plan this thread takes:
            // wait a few frames for it (unless a new request came).
            let pixels = match (pixels, &target) {
                (None, ShotTarget::Extra(_)) if waited < 30 => {
                    let mut q = lock(&shared.shot_request);
                    if q.is_none() {
                        *q = Some((target, path.clone(), waited + 1));
                        continue_shot = true;
                    }
                    None
                }
                (p, _) => p,
            };
            let result = match pixels {
                Some((w, h, rgba)) => {
                    // Encoding takes a while: off the render thread.
                    let shared = shared.clone();
                    std::thread::spawn(move || {
                        let r = write_png(&path, w, h, &rgba).map(|_| path);
                        lock(&shared.shots).push(r);
                    });
                    None
                }
                None if continue_shot => None,
                None => Some(Err("couldn't read the canvas".to_string())),
            };
            if let Some(r) = result {
                lock(&shared.shots).push(r);
            }
        }
        next += period;
        next = phase_lock(next, period);
        publish_clock(next, period);
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else if now - next > period * 4 {
            // Fell far behind (e.g. GPU hiccup): resync instead of spinning.
            next = now;
        }
    }
}

/// RGBA (sRGB) pixels → PNG file.
fn write_png(path: &std::path::Path, w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(rgba).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())
}
