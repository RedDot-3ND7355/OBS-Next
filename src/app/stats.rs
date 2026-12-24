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
    pub(super) fn update(&mut self) {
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
        pub fn GetDiskFreeSpaceExW(
            dir: *const u16,
            free_to_caller: *mut u64,
            total: *mut u64,
            total_free: *mut u64,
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

/// Free space for this user on the drive of `dir` (MB).
#[cfg(windows)]
pub(super) fn disk_free_mb(dir: &str) -> Option<f64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = std::ffi::OsStr::new(dir)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free = 0u64;
    let ok = unsafe {
        sys::GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then(|| free as f64 / (1024.0 * 1024.0))
}

#[cfg(not(windows))]
pub(super) fn disk_free_mb(_dir: &str) -> Option<f64> {
    None
}

/// Memory in use by this process (MB).
#[cfg(windows)]
pub(super) fn process_memory_mb() -> Option<f64> {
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
pub(super) fn process_memory_mb() -> Option<f64> {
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
        let mut bench = (false, false);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.set_max_width((ui.available_width() - 12.0).max(60.0));
                        bench = self.bench_ui(ui);
                        self.stats_body(ui, render, cpu, memory, (cw, ch), target, &counts)
                    });
                });
            });
        if bench.0 {
            self.toggle_benchmark();
        }
        if bench.1 {
            self.open_bench_results();
        }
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
                "Render time (CPU)".into(),
                format!(
                    "{:.1} ms avg · {:.1} ms max",
                    render.avg_render_ms, render.max_render_ms
                ),
                warn_if(render.max_render_ms > budget),
            ),
            (
                "GPU time".into(),
                match render.gpu_ms {
                    Some((avg, max)) => format!("{avg:.1} ms avg · {max:.1} ms max"),
                    None => "Not measured by this GPU".into(),
                },
                warn_if(render.gpu_ms.is_some_and(|(_, max)| max > budget)),
            ),
            (
                "Frame time".into(),
                if render.avg_interval_ms > 0.0 {
                    format!(
                        "{:.1} ms avg · {:.1} ms max",
                        render.avg_interval_ms, render.max_interval_ms
                    )
                } else {
                    "—".into()
                },
                warn_if(render.max_interval_ms > budget * 1.5),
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

        stat_tiles(ui, &tiles);
    }
}

/// Label / value tiles that flow into as many columns as fit and wrap
/// their text, so a narrow panel stacks them instead of cutting them off
/// (the Stats and Twitch Stats panels).
pub(super) fn stat_tiles(ui: &mut egui::Ui, tiles: &[(String, String, egui::Color32)]) {
    {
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

// ---- Benchmark ------------------------------------------------------------
//
// Stats panel → "Run benchmark": samples the numbers above once a second
// for a minute and writes them as CSV (plus a short summary) to
// `benchmarks\` in the config folder, to compare runs, settings or OBS
// Studio on the same scene collection (docs/BENCHMARKS.md).

/// How long a benchmark runs.
pub(super) const BENCH_SECONDS: u64 = 60;

/// One sample a second.
struct BenchRow {
    t: f64,
    render: crate::core::engine::RenderStats,
    cpu: f64,
    memory: f64,
    stream_dropped: u64,
    record_dropped: u64,
}

pub(crate) struct Bench {
    started: Instant,
    next: Instant,
    rows: Vec<BenchRow>,
    /// Late frames and dropped encoder frames at the start.
    late0: u64,
    dropped0: (u64, u64),
}

fn mean(v: impl Iterator<Item = f64>) -> f64 {
    let (sum, n) = v.fold((0.0, 0usize), |(s, n), x| (s + x, n + 1));
    if n == 0 {
        0.0
    } else {
        sum / n as f64
    }
}

impl Bench {
    fn csv(&self) -> String {
        let mut out = String::from(
            "seconds,fps,render_cpu_avg_ms,render_cpu_max_ms,gpu_avg_ms,gpu_max_ms,\
             frame_time_avg_ms,frame_time_max_ms,late_frames,cpu_percent,memory_mb,\
             stream_dropped,record_dropped\n",
        );
        for r in &self.rows {
            let (ga, gm) = r
                .render
                .gpu_ms
                .map(|(a, m)| (format!("{a:.3}"), format!("{m:.3}")))
                .unwrap_or_default();
            out += &format!(
                "{:.1},{:.2},{:.3},{:.3},{ga},{gm},{:.3},{:.3},{},{:.1},{:.0},{},{}\n",
                r.t,
                r.render.fps,
                r.render.avg_render_ms,
                r.render.max_render_ms,
                r.render.avg_interval_ms,
                r.render.max_interval_ms,
                r.render.late_total.saturating_sub(self.late0),
                r.cpu,
                r.memory,
                r.stream_dropped.saturating_sub(self.dropped0.0),
                r.record_dropped.saturating_sub(self.dropped0.1),
            );
        }
        out
    }

    fn summary(&self, setup: &str) -> String {
        let rows = &self.rows;
        // The first second is still settling (CPU sampler, stats window).
        let body = if rows.len() > 2 {
            &rows[1..]
        } else {
            &rows[..]
        };
        let max = |f: fn(&BenchRow) -> f64| body.iter().map(f).fold(0.0, f64::max);
        let last = rows.last();
        let gpu: Vec<(f64, f64)> = body.iter().filter_map(|r| r.render.gpu_ms).collect();
        let mut s = format!(
            "OBS Next benchmark ({:.0} s)\n{setup}\n\n",
            last.map_or(0.0, |r| r.t)
        );
        s += &format!(
            "Rendering:         {:.2} fps average\n",
            mean(body.iter().map(|r| r.render.fps))
        );
        s += &format!(
            "Render time (CPU): {:.2} ms average, {:.2} ms worst\n",
            mean(body.iter().map(|r| r.render.avg_render_ms)),
            max(|r| r.render.max_render_ms)
        );
        if gpu.is_empty() {
            s += "GPU time:          not measured by this GPU\n";
        } else {
            s += &format!(
                "GPU time:          {:.2} ms average, {:.2} ms worst\n",
                mean(gpu.iter().map(|g| g.0)),
                gpu.iter().map(|g| g.1).fold(0.0, f64::max)
            );
        }
        if let Ok(p) = crate::core::gpu::GPU_PRIORITY.lock() {
            if !p.is_empty() {
                s += &format!("GPU priority:      {p}\n");
            }
        }
        s += &format!(
            "Frame time:        {:.2} ms average, {:.2} ms worst\n",
            mean(body.iter().map(|r| r.render.avg_interval_ms)),
            max(|r| r.render.max_interval_ms)
        );
        if let Some(l) = last {
            s += &format!(
                "Late frames:       {}\n",
                l.render.late_total.saturating_sub(self.late0)
            );
            s += &format!(
                "Dropped (encoder): stream {}, recording {}\n",
                l.stream_dropped.saturating_sub(self.dropped0.0),
                l.record_dropped.saturating_sub(self.dropped0.1)
            );
        }
        s += &format!(
            "CPU (OBS Next):    {:.1}% average, {:.1}% peak (whole machine)\n",
            mean(body.iter().map(|r| r.cpu)),
            max(|r| r.cpu)
        );
        s += &format!("Memory:            {:.0} MB peak\n", max(|r| r.memory));
        s
    }
}

impl ObsNextApp {
    fn bench_dropped(&self) -> (u64, u64) {
        let Some(e) = &self.engine else {
            return (0, 0);
        };
        let enc = e.encoders();
        (
            enc.frame_counts(SessionKind::Stream).1,
            enc.frame_counts(SessionKind::Record).1,
        )
    }

    /// Start (or stop early and save) a benchmark run.
    pub(super) fn toggle_benchmark(&mut self) {
        if self.bench.is_some() {
            self.finish_benchmark();
            return;
        }
        let late0 = self
            .engine
            .as_ref()
            .map(|e| e.render_stats().late_total)
            .unwrap_or(0);
        self.bench = Some(Bench {
            started: Instant::now(),
            next: Instant::now() + Duration::from_secs(1),
            rows: Vec::new(),
            late0,
            dropped0: self.bench_dropped(),
        });
        self.notify(format!(
            "Benchmark running for {BENCH_SECONDS} s: use OBS Next as you normally would"
        ));
    }

    /// Once a second while a benchmark runs (from `update`, so it keeps
    /// sampling with the Stats panel closed or the window minimized).
    pub(super) fn bench_tick(&mut self) {
        let Some(b) = &self.bench else { return };
        if Instant::now() < b.next {
            return;
        }
        self.cpu.update();
        let render = self
            .engine
            .as_ref()
            .map(|e| e.render_stats())
            .unwrap_or_default();
        let (stream_dropped, record_dropped) = self.bench_dropped();
        let row = BenchRow {
            t: 0.0,
            render,
            cpu: self.cpu.percent,
            memory: process_memory_mb().unwrap_or(0.0),
            stream_dropped,
            record_dropped,
        };
        let Some(b) = self.bench.as_mut() else { return };
        let t = b.started.elapsed().as_secs_f64();
        b.rows.push(BenchRow { t, ..row });
        b.next += Duration::from_secs(1);
        if t >= BENCH_SECONDS as f64 {
            self.finish_benchmark();
        }
    }

    fn finish_benchmark(&mut self) {
        let Some(b) = self.bench.take() else { return };
        if b.rows.is_empty() {
            return;
        }
        let (cw, ch) = crate::core::video::canvas();
        let (ow, oh) = crate::core::video::output();
        let setup = format!(
            "Canvas {cw}×{ch} → output {ow}×{oh} @ {:.2} fps · {} scenes · streaming: {} · \
             recording: {} · studio mode: {}",
            crate::core::video::fps(),
            self.compositor.scenes.len(),
            if self.stream_started.is_some() {
                "yes"
            } else {
                "no"
            },
            if self.record_started.is_some() {
                "yes"
            } else {
                "no"
            },
            if self.studio_mode { "on" } else { "off" },
        );
        let dir = crate::app_config_dir().join("benchmarks");
        let stem = format!("OBS Next benchmark {}", crate::core::ffmpeg::timestamp());
        let summary = b.summary(&setup);
        let result = std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(dir.join(format!("{stem}.csv")), b.csv()))
            .and_then(|()| std::fs::write(dir.join(format!("{stem}.txt")), &summary));
        match result {
            Ok(()) => {
                self.bench_last = Some((dir.join(format!("{stem}.txt")), summary));
                self.notify("Benchmark saved: see the Stats panel");
            }
            Err(e) => self.notify(format!("Couldn't save the benchmark: {e}")),
        }
    }

    /// The benchmark row at the top of the Stats panel: (start / stop
    /// clicked, "Open results" clicked).
    fn bench_ui(&self, ui: &mut egui::Ui) -> (bool, bool) {
        let mut toggle = false;
        let mut open = false;
        ui.horizontal(|ui| {
            let label = match &self.bench {
                Some(b) => format!(
                    "Stop benchmark ({} s left)",
                    BENCH_SECONDS.saturating_sub(b.started.elapsed().as_secs())
                ),
                None => format!("Run benchmark ({BENCH_SECONDS} s)"),
            };
            if ui
                .button(label)
                .on_hover_text(
                    "Records these numbers once a second for a minute and saves them \
                     (CSV + summary) in the benchmarks folder: compare settings, or OBS \
                     Studio on the same scenes (see docs/BENCHMARKS.md).",
                )
                .clicked()
            {
                toggle = true;
            }
            if self.bench_last.is_some()
                && self.bench.is_none()
                && ui.link("Open results").clicked()
            {
                open = true;
            }
        });
        if let (Some((_, summary)), None) = (&self.bench_last, &self.bench) {
            ui.add(
                egui::Label::new(
                    RichText::new(summary)
                        .font(egui::FontId::monospace(11.5))
                        .color(TEXT_DIM),
                )
                .wrap(),
            );
        }
        ui.add_space(10.0);
        (toggle, open)
    }

    fn open_bench_results(&self) {
        #[cfg(windows)]
        if let Some((path, _)) = &self.bench_last {
            let _ = std::process::Command::new("explorer")
                .arg("/select,")
                .arg(path)
                .spawn();
        }
    }
}
