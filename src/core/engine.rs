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
    /// Frames rendered so far, and a signal when one is done (the UI times
    /// its frames to them, see `wait_frame`).
    frames: Mutex<u64>,
    frame_done: std::sync::Condvar,
    stop: AtomicBool,
    /// Virtual camera output (Program as a webcam), while on.
    vcam: Mutex<Option<super::virtualcam::VirtualCam>>,
    /// Scene thumbnails by scene name: the last frame each scene showed on
    /// Program or Preview (refreshed every few seconds while it's there,
    /// and once more as it leaves).
    thumbs: Mutex<HashMap<String, Arc<Thumbnail>>>,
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
            frames: Mutex::new(0),
            frame_done: std::sync::Condvar::new(),
            stop: AtomicBool::new(false),
            vcam: Mutex::new(None),
            thumbs: Mutex::new(HashMap::new()),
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

    /// Wait (at most `timeout`) until a frame newer than `seen` is rendered;
    /// returns the newest frame number. The UI draws right after each
    /// rendered frame, so the preview keeps an even pace however often
    /// input asks for a redraw.
    pub fn wait_frame(&self, seen: u64, timeout: Duration) -> u64 {
        let frames = lock(&self.shared.frames);
        if *frames != seen {
            return *frames;
        }
        match self
            .shared
            .frame_done
            .wait_timeout_while(frames, timeout, |n| *n == seen)
        {
            Ok((n, _)) => *n,
            Err(e) => *e.into_inner().0,
        }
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

    /// A scene's thumbnail, once it has been drawn.
    pub fn thumbnail(&self, scene: &str) -> Option<egui::TextureId> {
        lock(&self.shared.thumbs)
            .get(scene)
            .filter(|t| t.drawn.load(Ordering::Relaxed))
            .map(|t| t.egui_id)
    }

    /// Lock the encoders to start/stop sessions.
    pub fn encoders(&self) -> MutexGuard<'_, EncodeManager> {
        lock(&self.shared.encoders)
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
        .spawn(move || render_loop(compositor, shared, ctx))
        .ok()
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

    while !shared.stop.load(Ordering::SeqCst) {
        let plan = lock(&shared.plan).clone();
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

        let hw_slot = compositor.render(&plan, cpu_frames || vcam_on, hw_ring.as_deref());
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

        // New canvas content: let the UI repaint (no-op while minimized).
        *lock(&shared.frames) += 1;
        shared.frame_done.notify_all();
        ctx.request_repaint();

        next += period;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else if now - next > period * 4 {
            // Fell far behind (e.g. GPU hiccup): resync instead of spinning.
            next = now;
        }
    }
}
