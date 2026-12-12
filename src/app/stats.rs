//! Stats window: rendering, CPU / memory, and each running output.

use super::*;
use crate::ui::theme::*;
use egui::{vec2, RichText};

/// CPU sampling for the Stats window.
#[derive(Default)]
pub(crate) struct CpuSample {
    /// Last look: when, and process CPU time then (s).
    last: Option<(Instant, f64)>,
    /// Share of the whole machine (all cores), percent.
    pub percent: f64,
}

impl CpuSample {
    /// Refresh about once a second.
    fn update(&mut self) {
        let Some(cpu) = process_cpu_seconds() else {
            return;
        };
        let now = Instant::now();
        match self.last {
            Some((t, c)) if now.duration_since(t) < Duration::from_millis(900) => {
                let _ = c;
            }
            Some((t, c)) => {
                let wall = now.duration_since(t).as_secs_f64();
                let cores = std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(1) as f64;
                self.percent = ((cpu - c) / wall / cores * 100.0).clamp(0.0, 100.0);
                self.last = Some((now, cpu));
            }
            None => self.last = Some((now, cpu)),
        }
    }
}

#[cfg(windows)]
mod sys {
    #[repr(C)]
    #[derive(Default)]
    pub struct FileTime {
        low: u32,
        high: u32,
    }
    impl FileTime {
        pub fn seconds(&self) -> f64 {
            (((self.high as u64) << 32) | self.low as u64) as f64 / 10_000_000.0
        }
    }
    #[repr(C)]
    #[derive(Default)]
    pub struct MemoryCounters {
        pub cb: u32,
        pub page_fault_count: u32,
        pub peak_working_set: usize,
        pub working_set: usize,
        pub quota_peak_paged: usize,
        pub quota_paged: usize,
        pub quota_peak_non_paged: usize,
        pub quota_non_paged: usize,
        pub pagefile: usize,
        pub peak_pagefile: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        pub fn GetCurrentProcess() -> isize;
        pub fn GetProcessTimes(
            process: isize,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        pub fn K32GetProcessMemoryInfo(
            process: isize,
            counters: *mut MemoryCounters,
            cb: u32,
        ) -> i32;
    }
}

/// CPU time this process has used (s).
#[cfg(windows)]
fn process_cpu_seconds() -> Option<f64> {
    use sys::*;
    let (mut c, mut e, mut k, mut u) = (
        FileTime::default(),
        FileTime::default(),
        FileTime::default(),
        FileTime::default(),
    );
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    (ok != 0).then(|| k.seconds() + u.seconds())
}

#[cfg(not(windows))]
fn process_cpu_seconds() -> Option<f64> {
    // /proc/self/stat: utime and stime are fields 14 and 15 (clock ticks).
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let rest = stat.rsplit_once(')')?.1;
    let f: Vec<&str> = rest.split_whitespace().collect();
    let ticks: f64 = f.get(11)?.parse::<f64>().ok()? + f.get(12)?.parse::<f64>().ok()?;
    Some(ticks / 100.0)
}

/// Memory in use by this process (MB).
#[cfg(windows)]
fn process_memory_mb() -> Option<f64> {
    use sys::*;
    let mut m = MemoryCounters {
        cb: std::mem::size_of::<MemoryCounters>() as u32,
        ..Default::default()
    };
    let cb = m.cb;
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, cb) };
    (ok != 0).then(|| m.working_set as f64 / (1024.0 * 1024.0))
}

#[cfg(not(windows))]
fn process_memory_mb() -> Option<f64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: f64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages * 4096.0 / (1024.0 * 1024.0))
}

fn elapsed(since: Option<Instant>) -> String {
    match since {
        Some(t) => {
            let s = t.elapsed().as_secs();
            format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
        }
        None => "—".into(),
    }
}

/// Narrowest a stats tile gets before the tiles stack in fewer columns.
const TILE_MIN: f32 = 150.0;

impl ObsNextApp {
    /// The Stats panel (dockable like the others).
    pub(super) fn stats_panel(&mut self, ui: &mut egui::Ui) {
        self.cpu.update();
        let render = self
            .engine
            .as_ref()
            .map(|e| e.render_stats())
            .unwrap_or_default();
        let counts = |kind: SessionKind| {
            self.engine
                .as_ref()
                .map(|e| e.encoders().frame_counts(kind))
                .unwrap_or_default()
        };
        let (cw, ch) = crate::core::video::canvas();
        let target = crate::core::video::fps();
        let memory = process_memory_mb();
        let cpu = self.cpu.percent;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.set_max_width((ui.available_width() - 12.0).max(60.0));
                        self.stats_body(ui, render, cpu, memory, (cw, ch), target, &counts)
                    });
                });
            });
        // Keep the numbers moving.
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }

    #[allow(clippy::too_many_arguments)]
    fn stats_body(
        &self,
        ui: &mut egui::Ui,
        render: crate::core::engine::RenderStats,
        cpu: f64,
        memory: Option<f64>,
        (cw, ch): (u32, u32),
        target: f64,
        counts: &dyn Fn(SessionKind) -> (u64, u64),
    ) {
        let budget = 1000.0 / target.max(1.0);
        let late_pct = render.late_total as f64 * 100.0 / render.frames_total.max(1) as f64;
        let warn_if = |bad: bool| if bad { WARN } else { TEXT };
        let mut tiles: Vec<(String, String, egui::Color32)> = vec![
            (
                "Canvas".into(),
                format!("{cw}×{ch} @ {target:.2} fps"),
                TEXT,
            ),
            (
                "Rendering".into(),
                format!("{:.1} fps", render.fps),
                warn_if(render.fps > 0.0 && render.fps < target * 0.95),
            ),
            (
                "Render time".into(),
                format!(
                    "{:.1} ms avg · {:.1} ms max",
                    render.avg_render_ms, render.max_render_ms
                ),
                warn_if(render.max_render_ms > budget),
            ),
            ("Frame budget".into(), format!("{budget:.1} ms"), TEXT),
            (
                "Late frames".into(),
                format!("{} ({late_pct:.2}%)", render.late_total),
                warn_if(late_pct > 1.0),
            ),
            (
                "CPU (OBS Next)".into(),
                format!("{cpu:.1}%"),
                warn_if(cpu > 80.0),
            ),
            (
                "Memory".into(),
                memory
                    .map(|m| format!("{m:.0} MB"))
                    .unwrap_or_else(|| "—".into()),
                TEXT,
            ),
        ];
        for (label, kind, since) in [
            ("Stream", SessionKind::Stream, self.stream_started),
            ("Recording", SessionKind::Record, self.record_started),
            ("Replay buffer", SessionKind::Replay, self.replay_started),
        ] {
            let (sent, dropped) = counts(kind);
            let total = sent + dropped;
            let value = if total > 0 {
                format!(
                    "{dropped} / {total} dropped ({:.2}%)",
                    dropped as f64 * 100.0 / total as f64
                )
            } else if since.is_some() {
                "OBS encoder (counted by libobs)".into()
            } else {
                "Off".into()
            };
            let title = match since {
                Some(_) => format!("{label} · {}", elapsed(since)),
                None => label.to_string(),
            };
            tiles.push((title, value, warn_if(total > 0 && dropped * 100 > total)));
        }

        let iso = self
            .engine
            .as_ref()
            .map(|e| e.iso_status())
            .unwrap_or_default();
        for (name, alive, sent, dropped) in iso {
            let total = sent + dropped;
            tiles.push((
                format!("ISO · {name}"),
                if alive {
                    format!(
                        "{dropped} / {total} dropped ({:.2}%)",
                        dropped as f64 * 100.0 / total.max(1) as f64
                    )
                } else {
                    "FFmpeg stopped".into()
                },
                warn_if(!alive || (total > 0 && dropped * 100 > total)),
            ));
        }

        // Tiles flow into as many columns as fit, and wrap their text, so
        // a narrow panel stacks them instead of cutting them off.
        let gap = 16.0;
        let avail = ui.available_width().max(60.0);
        let cols = (((avail + gap) / (TILE_MIN + gap)).floor() as usize).max(1);
        let width = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).max(40.0);
        for row in tiles.chunks(cols) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (label, value, color) in row {
                    ui.allocate_ui_with_layout(
                        vec2(width, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(width);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(label).font(font(11.5)).color(MUTED),
                                )
                                .wrap(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(value).font(font_sb(14.0)).color(*color),
                                )
                                .wrap(),
                            );
                        },
                    );
                }
            });
            ui.add_space(8.0);
        }
    }
}
