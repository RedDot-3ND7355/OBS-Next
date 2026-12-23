//! Loading splash: the window opens small, borderless and centered with the
//! logo glitching in, while OBS Next loads its settings, scenes and engine;
//! then the same window grows into the main window.
//!
//! Loading runs on its own thread from the first frame, so the splash keeps
//! animating the whole time; the main window opens once it's done and the
//! intro has played (a fast load doesn't just flash the splash).

use super::ObsNextApp;
use crate::ui::{icons, theme::*};
use eframe::App as _;
use egui::{pos2, vec2, Rect, Stroke, StrokeKind, ViewportCommand};
use std::time::{Duration, Instant};

/// The splash window's size (points).
pub const SPLASH_SIZE: [f32; 2] = [560.0, 340.0];
/// The main window's size and smallest size.
const MAIN_SIZE: egui::Vec2 = vec2(1600.0, 940.0);
const MAIN_MIN: egui::Vec2 = vec2(1100.0, 680.0);
/// Shortest time the splash shows.
const INTRO: Duration = Duration::from_millis(1250);

/// The app's entry point: the splash, then `ObsNextApp`.
pub struct Launcher {
    started: Instant,
    frames: u32,
    ctx: egui::Context,
    render_state: Option<eframe::egui_wgpu::RenderState>,
    /// The loading thread's result (`None` until it's started).
    loading: Option<std::sync::mpsc::Receiver<Box<ObsNextApp>>>,
    app: Option<Box<ObsNextApp>>,
}

impl Launcher {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        crate::ui::theme::setup(&cc.egui_ctx);
        super::top_bar::round_window_corners(cc);
        Self {
            started: Instant::now(),
            frames: 0,
            ctx: cc.egui_ctx.clone(),
            render_state: cc.wgpu_render_state.clone(),
            loading: None,
            app: None,
        }
    }

    /// Start loading on its own thread.
    fn start_loading(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel();
        let (ctx, rs) = (self.ctx.clone(), self.render_state.clone());
        let started = std::thread::Builder::new()
            .name("obs-next-startup".into())
            .spawn(move || {
                let app = ObsNextApp::build(&ctx, rs.as_ref());
                let _ = tx.send(Box::new(app));
                // Wake the UI to pick it up.
                ctx.request_repaint();
            })
            .is_ok();
        if started {
            self.loading = Some(rx);
        } else {
            // No thread: load here (the splash holds still meanwhile).
            let app = ObsNextApp::build(&self.ctx, self.render_state.as_ref());
            let (tx, rx) = std::sync::mpsc::channel();
            let _ = tx.send(Box::new(app));
            self.loading = Some(rx);
        }
    }

    /// Grow the window into the main window, centered where the splash was
    /// (fit to smaller screens).
    fn open_main(&mut self, ctx: &egui::Context, app: Box<ObsNextApp>) {
        self.app = Some(app);
        let (outer, monitor) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().monitor_size));
        let monitor = monitor.unwrap_or(vec2(1920.0, 1080.0));
        let size = vec2(
            MAIN_SIZE.x.min(monitor.x * 0.92),
            MAIN_SIZE.y.min(monitor.y * 0.9),
        );
        ctx.send_viewport_cmd(ViewportCommand::Resizable(true));
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(MAIN_MIN.min(size)));
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
        if let Some(outer) = outer {
            let at = outer.center() - size / 2.0;
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(at.x, at.y.max(0.0))));
        }
        ctx.request_repaint();
    }

    fn draw(&self, ctx: &egui::Context, loading: bool) {
        let secs = self.started.elapsed().as_secs_f32();
        egui::CentralPanel::default()
            .frame(egui::Frame::new())
            .show(ctx, |ui| {
                let p = ui.painter();
                let r = ctx.screen_rect();
                if super::top_bar::native_corners() {
                    // Windows rounds and outlines the window itself.
                    p.rect_filled(r, 0.0, BG);
                } else {
                    p.rect(r, 18.0, BG, Stroke::new(1.0, BORDER_HI), StrokeKind::Inside);
                }

                // The mark glitches in, then settles.
                let settle = ((secs - 0.1) / 0.8).clamp(0.0, 1.0);
                let ease = 1.0 - (1.0 - settle).powi(3);
                let logo =
                    Rect::from_center_size(pos2(r.center().x, r.top() + 128.0), vec2(124.0, 124.0));
                icons::paint_logo_glitch(p, logo, ease, secs);

                // "OBS Next" fades in under it.
                let fade = ((secs - 0.45) / 0.45).clamp(0.0, 1.0);
                let brand = font_brand(36.0);
                let (a, b) = ui.fonts(|f| {
                    (
                        f.layout_no_wrap("OBS ".into(), brand.clone(), TEXT.gamma_multiply(fade)),
                        f.layout_no_wrap("Next".into(), brand.clone(), ACCENT.gamma_multiply(fade)),
                    )
                });
                let x0 = r.center().x - (a.size().x + b.size().x) / 2.0;
                let y = r.top() + 210.0;
                let bw = a.size().x;
                p.galley(pos2(x0, y), a, TEXT);
                p.galley(pos2(x0 + bw, y), b, ACCENT);

                // Status and a slim progress sweep along the bottom.
                let status = if loading {
                    "Loading scenes and plugins…"
                } else {
                    "Starting…"
                };
                p.text(
                    pos2(r.center().x, r.bottom() - 46.0),
                    egui::Align2::CENTER_CENTER,
                    status,
                    font(13.0),
                    MUTED.gamma_multiply(fade),
                );
                let track =
                    Rect::from_center_size(pos2(r.center().x, r.bottom() - 24.0), vec2(220.0, 3.0));
                p.rect_filled(track, 1.5, SURFACE_HI);
                let w = 70.0;
                let phase = (secs * 0.9).fract();
                let x = track.left() - w + (track.width() + w) * phase;
                let seg = Rect::from_min_max(
                    pos2(x.max(track.left()), track.top()),
                    pos2((x + w).min(track.right()), track.bottom()),
                );
                if seg.width() > 0.0 {
                    p.rect_filled(seg, 1.5, ACCENT);
                }
            });
    }
}

impl eframe::App for Launcher {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if let Some(app) = self.app.as_mut() {
            return app.update(ctx, frame);
        }
        self.frames += 1;
        // The first frame shows the splash; loading starts right after it.
        if self.frames == 2 {
            self.start_loading();
        }
        let intro_done = self.started.elapsed() >= INTRO;
        let mut failed = false;
        if intro_done {
            match self.loading.as_ref().map(|rx| rx.try_recv()) {
                Some(Ok(app)) => {
                    self.open_main(ctx, app);
                    if let Some(app) = self.app.as_mut() {
                        app.update(ctx, frame);
                    }
                    return;
                }
                // The thread died (a panic while loading): try once more
                // here, so the error shows as it would without a splash.
                Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => failed = true,
                _ => {}
            }
        }
        if failed {
            let app = Box::new(ObsNextApp::build(&self.ctx, self.render_state.as_ref()));
            self.open_main(ctx, app);
            if let Some(app) = self.app.as_mut() {
                app.update(ctx, frame);
            }
            return;
        }
        self.draw(ctx, self.loading.is_some());
        ctx.request_repaint();
    }
}
