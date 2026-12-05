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
use super::ffmpeg::{EncodeManager, SessionEnded, FPS};
use super::gpu::{Canvas, GpuCompositor, RenderPlan};
use eframe::egui_wgpu::RenderState;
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
}

pub struct Engine {
    shared: Arc<Shared>,
    audio: Arc<AudioBus>,
    egui_ids: [egui::TextureId; 2],
    render_state: RenderState,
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
        });

        let thread = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("render".into())
                .spawn(move || render_loop(compositor, shared, ctx))
                .ok()
        };

        Self {
            shared,
            audio,
            egui_ids,
            render_state: render_state.clone(),
            thread,
        }
    }

    /// What to draw from now on.
    pub fn set_plan(&self, plan: RenderPlan) {
        *lock(&self.shared.plan) = plan;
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

    /// Lock the encoders to start/stop sessions.
    pub fn encoders(&self) -> MutexGuard<'_, EncodeManager> {
        lock(&self.shared.encoders)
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
    }
}

fn render_loop(mut compositor: GpuCompositor, shared: Arc<Shared>, ctx: egui::Context) {
    let period = Duration::from_secs_f64(1.0 / FPS as f64);
    let mut next = Instant::now();

    while !shared.stop.load(Ordering::SeqCst) {
        let plan = lock(&shared.plan).clone();
        let (active, cpu_frames, hw_ring) = {
            let enc = lock(&shared.encoders);
            (enc.is_active(), enc.needs_cpu_frames(), enc.hw_ring())
        };

        let hw_slot = compositor.render(&plan, cpu_frames, hw_ring.as_deref());
        for (i, flag) in shared.has_content.iter().enumerate() {
            flag.store(compositor.has_content[i], Ordering::Relaxed);
        }

        if active {
            let frame = if cpu_frames {
                compositor.take_nv12()
            } else {
                None
            };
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
