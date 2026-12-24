//! Crash prompt, log viewer and updates (the app side of `core::crash` and
//! `core::updater`).

use crate::ui::widgets::Named;
use super::*;
use crate::core::{crash, updater};
use crate::ui::theme::*;
use crate::ui::widgets::Tone;
use egui::{Align, Layout, RichText};

#[derive(Default)]
pub(crate) struct Support {
    /// The previous run crashed: ask what to do (until answered).
    pub crash: Option<crash::LastCrash>,
    pub logs: Option<LogViewer>,
    pub updater: updater::Updater,
    /// The update dialog is open.
    pub update_open: bool,
    /// Check for updates once a day on its own (Settings → General).
    pub auto_update: bool,
    auto_checked: bool,
}

impl Support {
    pub fn new() -> Self {
        Self {
            auto_update: true,
            ..Default::default()
        }
    }
}

/// The log viewer window.
pub(crate) struct LogViewer {
    files: Vec<(String, std::path::PathBuf)>,
    selected: usize,
    text: String,
    filter: String,
    /// The file was cut to its end (it's big).
    cut: bool,
}

/// The logs worth reading, then crash reports (newest first).
fn log_files() -> Vec<(String, std::path::PathBuf)> {
    let dir = crate::app_config_dir();
    let mut files = vec![
        (
            "Plugin host (libobs)".to_string(),
            dir.join("plugin-host.log"),
        ),
        ("Encoders (FFmpeg)".to_string(), dir.join("encoder.log")),
        ("Frame timing".to_string(), dir.join("frame-timing.log")),
    ];
    for p in crash::list_reports() {
        let name = p
            .file_stem()
            .map(|s| s.to_string_lossy().replace("crash-", "Crash "))
            .unwrap_or_default();
        files.push((name, p));
    }
    files
}

/// The last 256 KB of a file (logs grow; their end is what matters).
fn read_tail(path: &std::path::Path) -> (String, bool) {
    const MAX: u64 = 256 * 1024;
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return ("(nothing logged yet)".into(), false);
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let cut = len > MAX;
    if cut {
        let _ = f.seek(SeekFrom::Start(len - MAX));
    }
    let mut bytes = Vec::new();
    let _ = f.read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes).into_owned();
    // Start at a whole line when cut.
    let text = if cut {
        text.split_once('\n')
            .map(|(_, t)| t.to_string())
            .unwrap_or(text)
    } else {
        text
    };
    (text, cut)
}

impl LogViewer {
    pub fn open(select: Option<&std::path::Path>) -> Self {
        let files = log_files();
        let selected = select
            .and_then(|p| files.iter().position(|(_, f)| f == p))
            .unwrap_or(0);
        let mut v = Self {
            files,
            selected,
            text: String::new(),
            filter: String::new(),
            cut: false,
        };
        v.load();
        v
    }

    fn load(&mut self) {
        if let Some((_, p)) = self.files.get(self.selected) {
            (self.text, self.cut) = read_tail(p);
        }
    }
}

impl ObsNextApp {
    /// Once per frame: the crash prompt, the log viewer, updates.
    pub(super) fn support_ui(&mut self, ctx: &egui::Context) {
        if self.support.crash.is_none() {
            self.support.crash = crash::take_last();
        }
        // Automatic check: a while after startup, at most once a day.
        if self.support.auto_update
            && !self.support.auto_checked
            && self.clock.elapsed() > Duration::from_secs(15)
        {
            self.support.auto_checked = true;
            if updater::due() {
                self.support.updater.check(ctx);
            }
        }
        // A checked installer starts only once nothing is live: going live
        // during the download just makes it wait.
        if let updater::State::Ready(path) = self.support.updater.state() {
            if !self.is_streaming() && self.record_started.is_none() {
                self.support.updater.launch(&path);
            }
        }
        if matches!(self.support.updater.state(), updater::State::Installing) {
            // The installer takes over: close so it can replace the files.
            self.autosave_scenes(true);
            self.save_settings_quietly();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.crash_prompt(ctx);
        self.log_window(ctx);
        self.update_window(ctx);
    }

    fn crash_prompt(&mut self, ctx: &egui::Context) {
        let Some(crash) = self.support.crash.clone() else {
            return;
        };
        let mut close = false;
        egui::Window::new("OBS Next closed unexpectedly")
            .id(egui::Id::new("crash_prompt"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(460.0);
                match &crash.report {
                    Some((_, text)) => {
                        ui.label(
                            RichText::new("Last time OBS Next hit an error and had to close. A crash report was saved on this PC.")
                                .color(TEXT_DIM),
                        );
                        ui.add_space(8.0);
                        let summary: String = text
                            .lines()
                            .filter(|l| l.starts_with("Message:") || l.starts_with("Where:"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        ui.label(RichText::new(summary).monospace().color(TEXT));
                    }
                    None => {
                        ui.label(
                            RichText::new("Last time OBS Next closed without exiting normally (no crash report was written: the system may have ended it, or it crashed hard).")
                                .color(TEXT_DIM),
                        );
                    }
                }
                ui.add_space(8.0);
                ui.label(
                    RichText::new("Reporting opens a GitHub issue filled in with the report: you can read and edit it first, nothing is sent until you submit it.")
                        .font(font(12.0))
                        .color(MUTED),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if widgets::action_button(ui, Some(crate::ui::icons::Icon::Globe), None, "Report on GitHub", Tone::Primary, 32.0)
                        .clicked()
                    {
                        crash::open_url(&crash::issue_url(&crash));
                        if let Some((path, _)) = &crash.report {
                            crash::reveal(path);
                        }
                        close = true;
                    }
                    if widgets::action_button(ui, None, None, "View logs", Tone::Secondary, 32.0).clicked() {
                        self.support.logs =
                            Some(LogViewer::open(crash.report.as_ref().map(|(p, _)| p.as_path())));
                        close = true;
                    }
                    if widgets::action_button(ui, None, None, "Dismiss", Tone::Secondary, 32.0).clicked() {
                        close = true;
                    }
                });
            });
        if close {
            self.support.crash = None;
        }
    }

    fn log_window(&mut self, ctx: &egui::Context) {
        let Some(v) = self.support.logs.as_mut() else {
            return;
        };
        let mut open = true;
        let mut pick = None;
        let mut refresh = false;
        egui::Window::new("Logs")
            .id(egui::Id::new("log_viewer"))
            .open(&mut open)
            .default_size([900.0, 560.0])
            .min_size([560.0, 320.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut v.filter)
                            .hint_text("Show lines containing…")
                            .desired_width(260.0),
                    ).named("Filter");
                    if ui.button("Refresh").clicked() {
                        refresh = true;
                    }
                    if ui
                        .button("Copy")
                        .on_hover_text("Copy what's shown")
                        .clicked()
                    {
                        let shown = filtered(&v.text, &v.filter);
                        ui.ctx().copy_text(shown);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("Open folder").clicked() {
                            let path = v.files.get(v.selected).map(|(_, p)| p.clone());
                            match path.filter(|p| p.exists()) {
                                Some(p) => crash::reveal(&p),
                                None => crash::reveal(&crate::app_config_dir()),
                            }
                        }
                    });
                });
                ui.add_space(6.0);
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(190.0);
                        for (i, (name, path)) in v.files.iter().enumerate() {
                            let label = if path.exists() {
                                RichText::new(name.as_str())
                            } else {
                                RichText::new(name.as_str()).color(MUTED)
                            };
                            if ui.selectable_label(i == v.selected, label).clicked() {
                                pick = Some(i);
                            }
                        }
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        if v.cut {
                            ui.label(
                                RichText::new("Showing the end of a long log.")
                                    .font(font(12.0))
                                    .color(MUTED),
                            );
                        }
                        let shown = filtered(&v.text, &v.filter);
                        egui::ScrollArea::both()
                            .auto_shrink([false, false])
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(shown).monospace().size(12.0).color(TEXT_DIM),
                                    )
                                    .selectable(true)
                                    .extend(),
                                );
                            });
                    });
                });
            });
        if let Some(i) = pick {
            v.selected = i;
            v.load();
        }
        if refresh {
            let sel = v.files.get(v.selected).map(|(_, p)| p.clone());
            *v = LogViewer::open(sel.as_deref());
            v.filter.clear();
        }
        if !open {
            self.support.logs = None;
        }
    }

    /// The top bar's update chip (when one is available or downloading).
    pub(super) fn update_chip(&mut self, ui: &mut egui::Ui) {
        let label = match self.support.updater.state() {
            updater::State::Available(r) => format!("Update {}", r.version),
            updater::State::Downloading(done, total) if total > 0 && done > 0 => {
                format!("Downloading {}%", done * 100 / total)
            }
            updater::State::Downloading(..) => "Downloading…".to_string(),
            updater::State::Ready(_) => "Update ready".to_string(),
            _ => return,
        };
        if widgets::action_button(
            ui,
            Some(crate::ui::icons::Icon::ArrowDown),
            None,
            &label,
            Tone::Primary,
            28.0,
        )
        .on_hover_text("A new version of OBS Next is out")
        .clicked()
        {
            self.support.update_open = true;
        }
    }

    pub(super) fn check_for_updates(&mut self, ctx: &egui::Context) {
        self.support.updater.check(ctx);
        self.support.update_open = true;
    }

    fn update_window(&mut self, ctx: &egui::Context) {
        if !self.support.update_open {
            return;
        }
        let state = self.support.updater.state();
        let mut open = true;
        let mut install = None;
        let busy = self.is_streaming() || self.record_started.is_some();
        egui::Window::new("Updates")
            .id(egui::Id::new("update_window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(460.0)
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.label(
                    RichText::new(format!("This is OBS Next {}.", env!("CARGO_PKG_VERSION")))
                        .color(TEXT_DIM),
                );
                ui.add_space(8.0);
                match &state {
                    updater::State::Idle | updater::State::Checking => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Checking GitHub for a newer version…");
                        });
                    }
                    updater::State::UpToDate => {
                        ui.label(RichText::new("You have the latest version.").color(LIVE));
                    }
                    updater::State::Failed(e) => {
                        ui.label(RichText::new(format!("Couldn't check for updates: {e}")).color(WARN));
                        if ui.button("Try again").clicked() {
                            self.support.updater.check(ui.ctx());
                        }
                    }
                    updater::State::Available(r) => {
                        ui.label(
                            RichText::new(format!("OBS Next {} is available.", r.version))
                                .font(font_sb(15.0))
                                .color(TEXT),
                        );
                        if !r.notes.trim().is_empty() {
                            ui.add_space(6.0);
                            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                                ui.label(RichText::new(r.notes.as_str()).color(TEXT_DIM));
                            });
                        }
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            let can = r.installer.is_some() && !busy;
                            let resp = ui
                                .add_enabled_ui(can, |ui| {
                                    widgets::action_button(ui, Some(crate::ui::icons::Icon::ArrowDown), None, "Download and install", Tone::Primary, 32.0)
                                })
                                .inner;
                            if resp.clicked() {
                                install = Some(r.clone());
                            }
                            if busy {
                                resp.on_disabled_hover_text("Stop streaming and recording first");
                            }
                            if !r.page.is_empty() && ui.link("Release page").clicked() {
                                crash::open_url(&r.page);
                            }
                        });
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("OBS Next closes while the installer runs, and opens again when it's done.")
                                .font(font(12.0))
                                .color(MUTED),
                        );
                    }
                    updater::State::Downloading(_, total) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(if *total > 0 {
                                format!("Downloading the installer ({:.0} MB)…", *total as f64 / 1e6)
                            } else {
                                "Downloading the installer…".to_string()
                            });
                        });
                    }
                    updater::State::Ready(_) => {
                        ui.label(
                            RichText::new("Downloaded and checked. It installs as soon as you stop streaming and recording.")
                                .color(TEXT_DIM),
                        );
                    }
                    updater::State::Installing => {
                        ui.label("Starting the installer…");
                    }
                }
            });
        if let Some(r) = install {
            self.support.updater.install(&r, ctx);
        }
        if !open {
            self.support.update_open = false;
        }
    }

    /// Settings → General → Updates and support.
    pub(super) fn support_card(&mut self, ui: &mut egui::Ui) {
        let mut check = false;
        let mut logs = false;
        let mut changed = false;
        super::settings::settings_card(ui, "Updates and logs", |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "OBS Next {} · updates come from the project's GitHub releases.",
                        env!("CARGO_PKG_VERSION")
                    ))
                    .color(TEXT_DIM),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::action_button(ui, None, None, "View logs…", Tone::Secondary, 34.0)
                        .clicked()
                    {
                        logs = true;
                    }
                    if widgets::action_button(
                        ui,
                        Some(crate::ui::icons::Icon::Refresh),
                        None,
                        "Check now",
                        Tone::Secondary,
                        34.0,
                    )
                    .clicked()
                    {
                        check = true;
                    }
                });
            });
            ui.add_space(8.0);
            if ui
                .checkbox(
                    &mut self.support.auto_update,
                    "Check for updates automatically (once a day)",
                )
                .on_hover_text(
                    "Asks GitHub for the latest release: one small request that sends \
                     nothing about you. Updates are only installed when you say so.",
                )
                .changed()
            {
                changed = true;
            }
        });
        if check {
            self.check_for_updates(ui.ctx());
        }
        if logs {
            self.support.logs = Some(LogViewer::open(None));
        }
        if changed {
            self.save_settings_quietly();
        }
    }
}

/// `text`'s lines containing `filter` (case-insensitive), or all of it.
fn filtered(text: &str, filter: &str) -> String {
    let f = filter.trim().to_lowercase();
    if f.is_empty() {
        return text.to_string();
    }
    text.lines()
        .filter(|l| l.to_lowercase().contains(&f))
        .collect::<Vec<_>>()
        .join("\n")
}
