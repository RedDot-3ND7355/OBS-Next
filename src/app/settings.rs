//! Settings view (sidebar + pages; the Output page follows the mockup) and
//! the Help view.

use crate::ui::widgets::Named;
use super::*;
use crate::core::encode::ENCODER_CHOICES;
use crate::ui::icons::{self, Icon};
use crate::ui::theme::*;
use crate::ui::widgets::Tone;
use egui::{
    pos2, vec2, Align, Align2, Frame, Layout, Margin, PopupCloseBehavior, Rect, RichText, Sense,
    Stroke, StrokeKind, Ui, UiBuilder,
};

impl SettingsPage {
    pub(crate) const ALL: [SettingsPage; 10] = [
        SettingsPage::General,
        SettingsPage::Stream,
        SettingsPage::Output,
        SettingsPage::Audio,
        SettingsPage::Video,
        SettingsPage::Hotkeys,
        SettingsPage::Automation,
        SettingsPage::Chat,
        SettingsPage::Advanced,
        SettingsPage::Plugins,
    ];

    fn label(self) -> &'static str {
        match self {
            SettingsPage::General => "General",
            SettingsPage::Stream => "Stream",
            SettingsPage::Output => "Output",
            SettingsPage::Audio => "Audio",
            SettingsPage::Video => "Video",
            SettingsPage::Hotkeys => "Hotkeys",
            SettingsPage::Automation => "Automation",
            SettingsPage::Chat => "Chat",
            SettingsPage::Advanced => "Advanced",
            SettingsPage::Plugins => "Plugins",
        }
    }

    fn icon(self) -> Icon {
        match self {
            SettingsPage::General => Icon::Home,
            SettingsPage::Stream => Icon::User,
            SettingsPage::Output => Icon::Gear,
            SettingsPage::Audio => Icon::Waveform,
            SettingsPage::Video => Icon::Monitor,
            SettingsPage::Hotkeys => Icon::Bell,
            SettingsPage::Automation => Icon::Refresh,
            SettingsPage::Chat => Icon::User,
            SettingsPage::Advanced => Icon::Sliders,
            SettingsPage::Plugins => Icon::Layers,
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            SettingsPage::General => "Profile, scene collection and app behaviour.",
            SettingsPage::Stream => "Accounts and stream keys for your destinations.",
            SettingsPage::Output => "Configure where and how your stream is encoded and delivered.",
            SettingsPage::Audio => "Devices, sample rate and monitoring.",
            SettingsPage::Video => "Resolution, frame rate and scene transitions.",
            SettingsPage::Hotkeys => "Global shortcuts: stream, record, scenes, audio and sources.",
            SettingsPage::Automation => "Rules: when this happens, do that (no plugin needed).",
            SettingsPage::Chat => "Twitch and Kick chat in a panel, styled your way.",
            SettingsPage::Advanced => "Remote control (WebSocket) and other advanced options.",

            SettingsPage::Plugins => "Manage native plugins and compatibility.",
        }
    }
}

/// Column fractions for the outputs table:
/// Output · Enabled · Service · Encoder · Bitrate · Actions
const COLS: [f32; 6] = [0.29, 0.10, 0.15, 0.21, 0.14, 0.11];
const COL_TITLES: [&str; 6] = [
    "Output", "Enabled", "Service", "Encoder", "Bitrate", "Actions",
];

enum RowAction {
    ToggleExpand(usize),
    Duplicate(usize),
    MoveUp(usize),
    MoveDown(usize),
    Remove(usize),
}

impl ObsNextApp {
    pub(super) fn settings_view(&mut self, ctx: &Context) {
        egui::SidePanel::left("settings_nav")
            .exact_width(260.0)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(egui::Color32::TRANSPARENT)
                    .inner_margin(Margin::symmetric(16, 22)),
            )
            .show(ctx, |ui| self.settings_sidebar(ui));

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(egui::Color32::TRANSPARENT)
                    // Small right margin: the scrollbar lives there, and the
                    // content gets its own right padding below so nothing hides under it.
                    .inner_margin(Margin {
                        left: 40,
                        right: 6,
                        top: 28,
                        bottom: 20,
                    }),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("settings_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        Frame::new()
                            .inner_margin(Margin {
                                left: 0,
                                right: 30,
                                top: 0,
                                bottom: 8,
                            })
                            .show(ui, |ui| self.settings_page_ui(ui));
                    });
            });
    }

    fn settings_sidebar(&mut self, ui: &mut Ui) {
        // Logo + nav: 36 logo, 26 gap, 46+2 per item.
        let nav_h = 36.0 + 26.0 + SettingsPage::ALL.len() as f32 * 48.0 + 8.0;
        // Height the status card took last frame (it varies with fonts/DPI).
        let card_id = egui::Id::new("settings_status_card_h");
        let card_h: f32 = ui.ctx().data(|d| d.get_temp(card_id)).unwrap_or(280.0);
        // Only show the status card when it fits under the nav; otherwise
        // the nav would be drawn on top of it in short windows.
        let show_card = ui.available_height() >= nav_h + card_h;

        // Status card + version pinned to the bottom (added first so the nav
        // gets the remaining space above it).
        egui::TopBottomPanel::bottom("settings_status")
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().inner_margin(Margin {
                left: 0,
                right: 0,
                top: 12,
                bottom: 0,
            }))
            .show_inside(ui, |ui| {
                if show_card {
                    let top = ui.cursor().top();
                    self.status_card(ui);
                    let h = ui.cursor().top() - top + 14.0 + 12.0 + 24.0;
                    ui.ctx().data_mut(|d| d.insert_temp(card_id, h));
                    ui.add_space(14.0);
                }
                let version = format!(
                    "OBS Next {} ({}-bit)",
                    env!("CARGO_PKG_VERSION"),
                    if cfg!(target_pointer_width = "64") {
                        64
                    } else {
                        32
                    }
                );
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    widgets::icon(ui, Icon::Info, 18.0, MUTED);
                    ui.add_space(2.0);
                    ui.label(RichText::new(version).font(font(13.0)).color(MUTED));
                });
                ui.add_space(2.0);
            });

        // Scroll instead of overlapping when the window is very short.
        egui::ScrollArea::vertical()
            .id_salt("settings_nav")
            .auto_shrink([false, false])
            .show(ui, |ui| self.settings_nav(ui));
    }

    fn settings_nav(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            widgets::logo(ui, 36.0, BG);
            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.label(RichText::new("OBS").font(font_sb(24.0)).color(TEXT));
            ui.label(RichText::new("Next").font(font_sb(24.0)).color(ACCENT));
        });
        ui.add_space(26.0);

        for page in SettingsPage::ALL {
            if widgets::side_nav_item(ui, page.icon(), page.label(), self.settings_page == page)
                .clicked()
            {
                self.settings_page = page;
            }
            ui.add_space(2.0);
        }
    }

    fn status_card(&mut self, ui: &mut Ui) {
        let live = self.is_streaming();
        let shared = self
            .outputs
            .iter()
            .filter(|o| o.encoder.mode == EncoderMode::Shared)
            .count();
        let independent = self.outputs.len() - shared;
        let mut back = false;

        Frame::new()
            .fill(PANEL)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(12)
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Streaming Status")
                            .font(font_sb(14.5))
                            .color(TEXT),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(if live { "Active" } else { "Idle" }).color(if live {
                                TEXT_DIM
                            } else {
                                MUTED
                            }),
                        );
                        let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                        ui.painter().circle_filled(
                            r.center(),
                            4.0,
                            if live { LIVE } else { MUTED },
                        );
                    });
                });
                ui.add_space(8.0);
                let uptime = self
                    .stream_started
                    .map(|t| widgets::format_hms(t.elapsed()))
                    .unwrap_or_else(|| "—".into());
                let rec = self
                    .record_elapsed()
                    .map(widgets::format_hms)
                    .unwrap_or_else(|| "Off".into());
                for (k, v) in [
                    ("Uptime", uptime),
                    (
                        "Outputs live",
                        format!("{} / {}", self.live_output_count(), self.outputs.len()),
                    ),
                    ("Encoders", format!("{shared} shared · {independent} ind.")),
                    ("Recording", rec),
                    ("Dropped frames", self.dropped_frames().to_string()),
                ] {
                    kv_row(ui, k, &v);
                }
                ui.add_space(10.0);
                if widgets::action_button_w(
                    ui,
                    Some(Icon::ChevronLeft),
                    None,
                    "Back to Studio",
                    Tone::Secondary,
                    38.0,
                    ui.available_width(),
                )
                .clicked()
                {
                    back = true;
                }
            });
        if back {
            self.set_view(View::Studio);
        }
    }

    fn settings_page_ui(&mut self, ui: &mut Ui) {
        let page = self.settings_page;
        let mut to_studio = false;
        let mut to_help = false;
        ui.horizontal(|ui| {
            if widgets::icon_button_ex(ui, Icon::ChevronLeft, TEXT, false, "Back to Studio")
                .clicked()
            {
                to_studio = true;
            }
            ui.add_space(6.0);
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(format!("{} Settings", page.label()))
                        .font(font_sb(28.0))
                        .color(TEXT),
                );
                ui.label(
                    RichText::new(page.subtitle())
                        .font(font(14.5))
                        .color(TEXT_DIM),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if widgets::action_button(
                    ui,
                    Some(Icon::Help),
                    Some(TEXT),
                    "Help",
                    Tone::Secondary,
                    42.0,
                )
                .clicked()
                {
                    to_help = true;
                }
            });
        });
        if to_studio {
            self.set_view(View::Studio);
            return;
        }
        if to_help {
            self.set_view(View::Help);
            return;
        }
        ui.add_space(30.0);

        match page {
            SettingsPage::Output => self.output_settings(ui),
            SettingsPage::General => self.general_settings(ui),
            SettingsPage::Plugins => self.plugins_settings(ui),
            SettingsPage::Hotkeys => self.hotkeys_settings(ui),
            SettingsPage::Automation => self.automation_settings(ui),
            SettingsPage::Chat => self.chat_settings(ui),
            SettingsPage::Video => self.video_settings(ui),
            SettingsPage::Audio => self.audio_settings(ui),
            SettingsPage::Stream => self.stream_settings(ui),
            SettingsPage::Advanced => {
                settings_card(ui, "Remote control", |ui| self.remote_settings_card(ui));
                ui.add_space(14.0);
                let mut keep = self.keep_all_loaded;
                settings_card(ui, "Memory", |ui| {
                    ui.checkbox(&mut keep, "Keep every scene loaded")
                        .on_hover_text(
                            "Sources of scenes that aren't on screen keep running: switching is \
                             instant and videos / browser animations don't restart, at the cost of \
                             memory and GPU time. Per scene or source: their right-click menus.",
                        );
                    ui.label(
                        RichText::new(
                            "Off: like OBS, sources of scenes off screen pause (faster, lighter). \
                             Single scenes and sources can be kept from their right-click menus.",
                        )
                        .font(font(12.0))
                        .color(MUTED),
                    );
                });
                if keep != self.keep_all_loaded {
                    self.keep_all_loaded = keep;
                    self.save_settings_quietly();
                }
            }
        }
    }

    // ---- Output page ----------------------------------------------------

    fn output_settings(&mut self, ui: &mut Ui) {
        // Section header + Add New Output.
        let mut add: Option<Service> = None;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Multi-Stream Outputs").font(font_sb(20.0)).color(TEXT));
                ui.label(
                    RichText::new("Manage multiple streaming destinations. Toggle outputs on or off and customize encoding and bitrate settings.")
                        .font(font(14.0))
                        .color(TEXT_DIM),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let resp = widgets::action_button(ui, Some(Icon::Plus), None, "Add New Output", Tone::Primary, 46.0);
                // Remux tool: MP4 copies of earlier recordings.
                if widgets::action_button(ui, Some(Icon::Folder), None, "Remux to MP4…", Tone::Secondary, 46.0)
                    .on_hover_text("Pick recordings (MKV, FLV, TS, MOV) to copy into MP4 files next to them")
                    .clicked()
                {
                    let dir = self
                        .outputs
                        .iter()
                        .find_map(|o| match &o.sink {
                            OutputSink::File { path } if o.service == Service::Recording => {
                                Some(crate::core::ffmpeg::recordings_folder(path))
                            }
                            _ => None,
                        })
                        .unwrap_or_else(|| crate::core::ffmpeg::recordings_folder(""));
                    if let Some(files) = rfd::FileDialog::new()
                        .set_title("Remux recordings to MP4")
                        .set_directory(dir)
                        .add_filter("Recordings", &["mkv", "flv", "ts", "mov"])
                        .pick_files()
                    {
                        let n = files.len();
                        crate::core::ffmpeg::remux_files(
                            files.into_iter().map(|f| f.display().to_string()).collect(),
                        );
                        self.notify(format!("Remuxing {n} file{} to MP4…", if n == 1 { "" } else { "s" }));
                    }
                }
                let id = ui.make_persistent_id("add_output");
                widgets::popup_menu(ui, &resp, id, PopupCloseBehavior::CloseOnClick, |ui| {
                    widgets::menu_label(ui, "DESTINATION");
                    for s in Service::ALL {
                        let icon = match s {
                            Service::Recording => Icon::Record,
                            Service::ReplayBuffer => Icon::Refresh,
                            _ => Icon::Broadcast,
                        };
                        if widgets::menu_item(ui, Some(icon), s.label()).clicked() {
                            add = Some(s);
                        }
                    }
                });
            });
        });
        if let Some(s) = add {
            let mut o = Output::for_service(s, s.default_bitrate());
            o.name = unique_name(
                s.label(),
                self.outputs_draft.iter().map(|o| o.name.as_str()),
            );
            self.outputs_draft.push(o);
            self.expanded_output = Some(self.outputs_draft.len() - 1);
            self.draft_dirty = true;
        }
        ui.add_space(22.0);

        // Table.
        let mut row_action = None;
        Frame::new()
            .fill(PANEL)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(14)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let w = ui.available_width();
                let pad = 26.0;
                let inner_w = w - pad * 2.0;
                let left = ui.max_rect().left() + pad;
                let mut xs = [0.0f32; 6];
                let mut acc = 0.0;
                for k in 0..6 {
                    xs[k] = left + acc * inner_w;
                    acc += COLS[k];
                }
                let col_w = |k: usize| COLS[k] * inner_w;

                // Header.
                let (head, _) = ui.allocate_exact_size(vec2(w, 54.0), Sense::hover());
                for k in 0..6 {
                    ui.painter().text(
                        pos2(xs[k], head.center().y),
                        Align2::LEFT_CENTER,
                        COL_TITLES[k],
                        font_sb(14.5),
                        TEXT_DIM,
                    );
                }
                ui.painter()
                    .hline(head.x_range(), head.bottom(), Stroke::new(1.0, BORDER));

                let n = self.outputs_draft.len();
                if n == 0 {
                    let (r, _) = ui.allocate_exact_size(vec2(w, 90.0), Sense::hover());
                    ui.painter().text(
                        r.center(),
                        Align2::CENTER_CENTER,
                        "No outputs yet — use Add New Output to start multistreaming.",
                        font(14.0),
                        MUTED,
                    );
                }
                for i in 0..n {
                    self.output_row(ui, i, &xs, &col_w, w, &mut row_action);
                    if self.expanded_output == Some(i) {
                        self.output_editor(ui, i, pad);
                    }
                    if i + 1 < n {
                        let r = ui.available_rect_before_wrap();
                        ui.painter().hline(
                            r.x_range(),
                            r.top() - ui.spacing().item_spacing.y / 2.0,
                            Stroke::new(1.0, BORDER),
                        );
                    }
                }
                ui.add_space(4.0);
            });

        if let Some(a) = row_action {
            self.apply_row_action(a);
        }

        ui.add_space(22.0);
        self.encoder_tip(ui);

        // Footer.
        ui.add_space(28.0);
        let mut save = false;
        let mut cancel = false;
        // Bounded height: a right-to-left layout here would otherwise claim
        // all remaining (unbounded) scroll height.
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), 52.0),
            Layout::right_to_left(Align::Center),
            |ui| {
                if widgets::action_button(ui, None, None, "Save Settings", Tone::Primary, 48.0)
                    .clicked()
                {
                    save = true;
                }
                ui.add_space(6.0);
                if widgets::action_button(ui, None, None, "Cancel", Tone::Secondary, 48.0).clicked()
                {
                    cancel = true;
                }
                if self.draft_dirty {
                    ui.add_space(12.0);
                    ui.label(RichText::new("Unsaved changes").color(WARN));
                }
            },
        );
        if save {
            self.save_output_settings();
        }
        if cancel {
            self.outputs_draft = self.outputs.clone();
            self.draft_dirty = false;
            self.expanded_output = None;
            self.notify("Changes discarded");
        }
        ui.add_space(12.0);
    }

    #[allow(clippy::too_many_arguments)]
    fn output_row(
        &mut self,
        ui: &mut Ui,
        i: usize,
        xs: &[f32; 6],
        col_w: &dyn Fn(usize) -> f32,
        w: f32,
        action: &mut Option<RowAction>,
    ) {
        let obs_encoders = self.obs_video_encoders();
        let (row, _) = ui.allocate_exact_size(vec2(w, 80.0), Sense::hover());
        let cell = |k: usize| {
            Rect::from_min_size(pos2(xs[k], row.top()), vec2(col_w(k) - 14.0, row.height()))
        };
        let expanded = self.expanded_output == Some(i);
        let n = self.outputs_draft.len();
        let mut changed = false;

        {
            let o = &self.outputs_draft[i];
            let c0 = cell(0);
            let badge =
                Rect::from_min_size(pos2(c0.left(), c0.center().y - 21.0), vec2(42.0, 42.0));
            widgets::paint_service_badge(ui.painter(), badge, o.service);
            let tx = badge.right() + 14.0;
            let tw = c0.right() - tx;
            let title = widgets::elided(ui, &o.name, font_sb(16.5), TEXT, tw);
            let (sub_text, sub_color) = if o.status.is_live() {
                ("● Live now".to_string(), LIVE)
            } else {
                (o.service.tagline().to_string(), TEXT_DIM)
            };
            let sub = widgets::elided(ui, &sub_text, font(13.5), sub_color, tw);
            let p = ui.painter();
            p.galley(pos2(tx, c0.center().y - 21.0), title, TEXT);
            p.galley(pos2(tx, c0.center().y + 3.0), sub, sub_color);

            let c2 = cell(2);
            let sb = Rect::from_min_size(pos2(c2.left(), c2.center().y - 13.0), vec2(26.0, 26.0));
            widgets::paint_service_badge(p, sb, o.service);
            let svc = widgets::elided(ui, o.service.label(), font(15.0), TEXT, c2.width() - 36.0);
            ui.painter().galley(
                pos2(sb.right() + 10.0, c2.center().y - svc.size().y / 2.0),
                svc,
                TEXT,
            );

            let c4 = cell(4);
            let p = ui.painter();
            p.text(
                pos2(c4.left(), c4.center().y - 10.0),
                Align2::LEFT_CENTER,
                format!("{} kbps", o.encoder.bitrate),
                font_sb(16.0),
                TEXT,
            );
            p.text(
                pos2(c4.left(), c4.center().y + 12.0),
                Align2::LEFT_CENTER,
                format!("({})", o.quality_label()),
                font(13.5),
                TEXT_DIM,
            );
        }

        // Enabled switch.
        let c1 = cell(1);
        let label = format!("Enable {}", self.outputs_draft[i].name);
        let enabled = &mut self.outputs_draft[i].enabled;
        let mut cell_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(c1)
                .layout(Layout::left_to_right(Align::Center)),
        );
        if widgets::toggle_switch(&mut cell_ui, enabled, &label).changed() {
            changed = true;
        }

        // Encoder combo.
        let c3 = cell(3);
        let enc = &mut self.outputs_draft[i].encoder;
        let mut cell_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(c3)
                .layout(Layout::left_to_right(Align::Center)),
        );
        if encoder_combo(
            &mut cell_ui,
            ("enc_combo", i),
            enc,
            c3.width().min(240.0),
            &obs_encoders,
        ) {
            changed = true;
        }

        // Actions.
        let c5 = cell(5);
        let gear_rect =
            Rect::from_min_size(pos2(c5.left(), c5.center().y - 18.0), vec2(36.0, 36.0));
        let more_rect = Rect::from_min_size(
            pos2(gear_rect.right() + 10.0, c5.center().y - 18.0),
            vec2(36.0, 36.0),
        );
        let gear = ui.interact(gear_rect, ui.id().with(("out_gear", i)), Sense::click());
        widgets::accessible(ui, gear_rect, &gear, "Edit output");
        boxed_icon(ui, gear_rect, Icon::Gear, gear.hovered(), expanded);
        if gear.on_hover_text("Edit output").clicked() {
            *action = Some(RowAction::ToggleExpand(i));
        }
        let more = ui.interact(more_rect, ui.id().with(("out_more", i)), Sense::click());
        widgets::accessible(ui, more_rect, &more, "Output options");
        boxed_icon(ui, more_rect, Icon::MoreVertical, more.hovered(), false);
        let id = ui.make_persistent_id(("out_more_popup", i));
        widgets::popup_menu(ui, &more, id, PopupCloseBehavior::CloseOnClick, |ui| {
            if widgets::menu_item(
                ui,
                Some(Icon::Gear),
                if expanded { "Close editor" } else { "Edit" },
            )
            .clicked()
            {
                *action = Some(RowAction::ToggleExpand(i));
            }
            if widgets::menu_item(ui, Some(Icon::Duplicate), "Duplicate").clicked() {
                *action = Some(RowAction::Duplicate(i));
            }
            if i > 0 && widgets::menu_item(ui, Some(Icon::ArrowUp), "Move up").clicked() {
                *action = Some(RowAction::MoveUp(i));
            }
            if i + 1 < n && widgets::menu_item(ui, Some(Icon::ArrowDown), "Move down").clicked() {
                *action = Some(RowAction::MoveDown(i));
            }
            widgets::menu_separator(ui);
            if widgets::menu_item_colored(ui, Some(Icon::Trash), "Remove", REC).clicked() {
                *action = Some(RowAction::Remove(i));
            }
        });

        if changed {
            self.draft_dirty = true;
        }
    }

    /// Inline editor shown under a row when its gear is active.
    fn output_editor(&mut self, ui: &mut Ui, i: usize, pad: f32) {
        let obs_encoders = self.obs_video_encoders();
        let reveal = self.reveal_key == Some(i);
        let mut toggle_reveal = false;
        let mut changed = false;
        let mut open_encoder_settings = false;
        let video_out = {
            let v = crate::core::video::current();
            (v.out_w, v.out_h)
        };
        let o = &mut self.outputs_draft[i];

        ui.horizontal(|ui| {
            ui.add_space(pad);
            Frame::new()
                .fill(SURFACE)
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(12)
                .inner_margin(Margin::symmetric(20, 16))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width() - pad);
                    egui::Grid::new(("out_editor", i))
                        .num_columns(2)
                        .spacing(vec2(18.0, 12.0))
                        .min_col_width(110.0)
                        .show(ui, |ui| {
                            ui.label(RichText::new("Name").color(TEXT_DIM));
                            changed |= ui
                                .add(egui::TextEdit::singleline(&mut o.name).desired_width(320.0)).named("Name")
                                .changed();
                            ui.end_row();

                            match &mut o.sink {
                                OutputSink::Rtmp { server, key } => {
                                    ui.label(RichText::new("Server").color(TEXT_DIM));
                                    changed |= ui
                                        .add(
                                            egui::TextEdit::singleline(server)
                                                .hint_text("rtmp://…, srt://… or https://… (WHIP)")
                                                .desired_width(420.0),
                                        ).named("Server")
                                        .changed();
                                    ui.end_row();

                                    ui.label(RichText::new("Stream key").color(TEXT_DIM));
                                    ui.horizontal(|ui| {
                                        changed |= ui
                                            .add(
                                                egui::TextEdit::singleline(key)
                                                    .password(!reveal)
                                                    .hint_text("Paste from your dashboard")
                                                    .desired_width(380.0),
                                            ).named("Stream key")
                                            .changed();
                                        if widgets::icon_button(
                                            ui,
                                            if reveal { Icon::EyeOff } else { Icon::Eye },
                                            if reveal { "Hide key" } else { "Show key" },
                                        )
                                        .clicked()
                                        {
                                            toggle_reveal = true;
                                        }
                                    });
                                    ui.end_row();
                                }
                                OutputSink::File { path } => {
                                    ui.label(RichText::new("Folder").color(TEXT_DIM));
                                    ui.horizontal(|ui| {
                                        changed |= ui
                                            .add(
                                                egui::TextEdit::singleline(path)
                                                    .hint_text("Choose where recordings are saved")
                                                    .desired_width(380.0),
                                            ).named("Folder")
                                            .changed();
                                        if ui.button("Browse…").clicked() {
                                            if let Some(dir) = rfd::FileDialog::new().pick_folder()
                                            {
                                                *path = dir.display().to_string();
                                                changed = true;
                                            }
                                        }
                                    });
                                    ui.end_row();

                                    if o.service == crate::core::output::Service::Recording {
                                        ui.label(RichText::new("Format").color(TEXT_DIM));
                                        ui.vertical(|ui| {
                                            egui::ComboBox::from_id_salt(("rec_format", i))
                                                .width(160.0)
                                                .selected_text(o.format.label())
                                                .show_ui(ui, |ui| {
                                                    for f in crate::core::output::RecFormat::ALL {
                                                        changed |= ui
                                                            .selectable_value(
                                                                &mut o.format,
                                                                f,
                                                                f.label(),
                                                            )
                                                            .changed();
                                                    }
                                                }).named("Format");
                                            if !o.format.crash_safe() {
                                                ui.label(
                                                    RichText::new(
                                                        "The whole file is lost if recording doesn't stop cleanly (crash, power cut). MKV and Fragmented MP4 survive that.",
                                                    )
                                                    .font(font(12.0))
                                                    .color(WARN),
                                                );
                                            }
                                        });
                                        ui.end_row();

                                        // Plain checkboxes + numbers: 0 means off
                                        // in the saved settings.
                                        ui.label(RichText::new("Split file").color(TEXT_DIM));
                                        ui.horizontal(|ui| {
                                            let mut by_time = o.split_minutes > 0;
                                            if ui.checkbox(&mut by_time, "Every").changed() {
                                                o.split_minutes = if by_time { 30 } else { 0 };
                                                changed = true;
                                            }
                                            if by_time {
                                                changed |= ui
                                                    .add(
                                                        egui::DragValue::new(&mut o.split_minutes)
                                                            .range(1..=24 * 60)
                                                            .speed(0.2)
                                                            .suffix(" min"),
                                                    ).named("Split every (minutes)")
                                                    .changed();
                                            }
                                            if o.encoder.obs_encoder().is_some() {
                                                ui.add_space(12.0);
                                                let mut by_size = o.split_mb > 0;
                                                if ui.checkbox(&mut by_size, "At").changed() {
                                                    o.split_mb = if by_size { 2048 } else { 0 };
                                                    changed = true;
                                                }
                                                if by_size {
                                                    changed |= ui
                                                        .add(
                                                            egui::DragValue::new(&mut o.split_mb)
                                                                .range(10..=1_000_000)
                                                                .speed(5.0)
                                                                .suffix(" MB"),
                                                        ).named("Split at size (MB)")
                                                        .changed();
                                                }
                                            }
                                        });
                                        ui.end_row();

                                        // MP4 copies are of MKV recordings.
                                        if o.format == crate::core::output::RecFormat::Mkv {
                                            ui.label(RichText::new("MP4 copy").color(TEXT_DIM));
                                            changed |= ui
                                                .checkbox(
                                                    &mut o.remux_mp4,
                                                    "Make an MP4 copy of each file when recording stops",
                                                )
                                                .on_hover_text(
                                                    "MKV survives crashes; the MP4 copy is for editors that want MP4",
                                                )
                                                .changed();
                                            ui.end_row();
                                        }
                                    }
                                    if o.service == crate::core::output::Service::ReplayBuffer {
                                        ui.label(RichText::new("Keep last").color(TEXT_DIM));
                                        changed |= ui
                                            .add(
                                                egui::DragValue::new(&mut o.replay_seconds)
                                                    .range(crate::core::output::REPLAY_SECONDS)
                                                    .speed(0.5)
                                                    .suffix(" s"),
                                            ).named("Keep last (seconds)")
                                            .on_hover_text(
                                                "How much \"Save Replay\" writes to a file",
                                            )
                                            .changed();
                                        ui.end_row();
                                    }
                                }
                                OutputSink::VirtualCam => {}
                            }

                            ui.label(RichText::new("Bitrate").color(TEXT_DIM));
                            changed |= ui
                                .add(
                                    egui::DragValue::new(&mut o.encoder.bitrate)
                                        .range(500..=50_000)
                                        .speed(50.0)
                                        .suffix(" kbps"),
                                ).named("Bitrate")
                                .changed();
                            ui.end_row();

                            // Which canvas it sends (replay buffers too:
                            // one per canvas, "Save Replay" saves both).
                            {
                                ui.label(RichText::new("Canvas").color(TEXT_DIM));
                                ui.horizontal(|ui| {
                                    changed |= ui
                                        .radio_value(&mut o.vertical, false, "Main")
                                        .changed();
                                    changed |= ui
                                        .radio_value(&mut o.vertical, true, "Vertical (9:16)")
                                        .on_hover_text(
                                            "Sends the vertical canvas (Settings → Video), on its own encoder: \
                                             the output's codec through FFmpeg (OBS encoders: your GPU's H.264)",
                                        )
                                        .changed();
                                });
                                ui.end_row();
                            }

                            // Streams: bitrate that follows the connection.
                            if o.service.is_stream() {
                                ui.label(RichText::new("Adaptive bitrate").color(TEXT_DIM));
                                let works = o.encoder.obs_encoder().is_some()
                                    || !matches!(o.encoder.codec.as_str(), "x264")
                                        && !crate::core::encode::is_av1(&o.encoder.codec);
                                ui.horizontal(|ui| {
                                    changed |= ui
                                        .checkbox(
                                            &mut o.adaptive_bitrate,
                                            "Lower the bitrate while the connection can't keep up",
                                        )
                                        .changed();
                                    if o.adaptive_bitrate && !works {
                                        ui.label(
                                            RichText::new("(not with this encoder)")
                                                .font(font(12.0))
                                                .color(WARN),
                                        )
                                        .on_hover_text(
                                            "x264 and AV1 are encoded by FFmpeg, which can't change bitrate while running; pick a GPU encoder or an OBS encoder",
                                        );
                                    }
                                });
                                ui.end_row();
                            }

                            ui.label(RichText::new("Encoder").color(TEXT_DIM));
                            ui.horizontal(|ui| {
                                changed |= encoder_combo(
                                    ui,
                                    ("enc_combo_editor", i),
                                    &mut o.encoder,
                                    240.0,
                                    &obs_encoders,
                                );
                                // OBS encoders: their own settings sheet.
                                if o.encoder.obs_encoder().is_some()
                                    && widgets::action_button(
                                        ui,
                                        Some(Icon::Sliders),
                                        None,
                                        "Encoder settings…",
                                        Tone::Secondary,
                                        32.0,
                                    )
                                    .clicked()
                                {
                                    open_encoder_settings = true;
                                }
                            });
                            ui.end_row();

                            ui.label(RichText::new("Keyframe interval").color(TEXT_DIM));
                            changed |= ui
                                .add(
                                    egui::DragValue::new(&mut o.encoder.keyint_sec)
                                        .range(1..=20)
                                        .speed(0.05)
                                        .suffix(" s"),
                                ).named("Keyframe interval")
                                .on_hover_text("Twitch and YouTube want 2 s")
                                .changed();
                            ui.end_row();

                            ui.label(RichText::new("Audio bitrate").color(TEXT_DIM));
                            egui::ComboBox::from_id_salt(("audio_bitrate", i))
                                .width(120.0)
                                .selected_text(format!("{} kbps", o.encoder.audio_bitrate))
                                .show_ui(ui, |ui| {
                                    for b in [64u32, 96, 128, 160, 192, 256, 320] {
                                        changed |= ui
                                            .selectable_value(
                                                &mut o.encoder.audio_bitrate,
                                                b,
                                                format!("{b} kbps"),
                                            )
                                            .changed();
                                    }
                                }).named("Audio bitrate");
                            ui.end_row();

                            // Audio tracks: a stream carries one, files
                            // any (mixer channel menu → Tracks decides
                            // what's on each).
                            ui.label(RichText::new("Audio tracks").color(TEXT_DIM));
                            ui.vertical(|ui| {
                                let single = o.service.is_stream();
                                ui.horizontal(|ui| {
                                    for t in 0..crate::core::audio_bus::TRACKS {
                                        let bit = 1u8 << t;
                                        let on = if single {
                                            o.tracks().first() == Some(&t)
                                        } else {
                                            o.audio_tracks & bit != 0
                                        };
                                        let mut v = on;
                                        if ui.checkbox(&mut v, format!("{}", t + 1)).changed() {
                                            if single {
                                                o.audio_tracks = bit;
                                            } else if o.audio_tracks & !bit != 0 || v {
                                                // At least one stays on.
                                                o.audio_tracks ^= bit;
                                            }
                                            changed = true;
                                        }
                                    }
                                });
                                let hint = if single {
                                    "A stream carries one track."
                                } else {
                                    "Each ticked track is its own audio stream in the file."
                                };
                                let obs = if o.encoder.obs_encoder().is_some() {
                                    " OBS encoders: tracks 1–5."
                                } else {
                                    ""
                                };
                                ui.label(
                                    RichText::new(format!(
                                        "{hint}{obs} Pick each mixer channel's tracks in its menu (gear → Tracks)."
                                    ))
                                    .font(font(12.0))
                                    .color(MUTED),
                                );
                            });
                            ui.end_row();

                            // Own size: outputs with their own encoder
                            // (a shared encoder makes one size for all).
                            if o.encoder.mode == crate::core::encode::EncoderMode::Independent {
                                ui.label(RichText::new("Output size").color(TEXT_DIM));
                                ui.horizontal(|ui| {
                                    let mut own = o.encoder.scale.is_some();
                                    if ui
                                        .checkbox(&mut own, "Own size")
                                        .on_hover_text("Off: Settings → Video's output size")
                                        .changed()
                                    {
                                        o.encoder.scale = own.then_some(video_out);
                                        changed = true;
                                    }
                                    match &mut o.encoder.scale {
                                        Some((w, h)) => {
                                            changed |= ui
                                                .add(
                                                    egui::DragValue::new(w)
                                                        .range(16..=8192)
                                                        .speed(2.0),
                                                ).named("Output width")
                                                .changed();
                                            ui.label("×");
                                            changed |= ui
                                                .add(
                                                    egui::DragValue::new(h)
                                                        .range(16..=8192)
                                                        .speed(2.0),
                                                ).named("Output height")
                                                .changed();
                                        }
                                        None => {
                                            ui.label(
                                                RichText::new(format!(
                                                    "{}×{}",
                                                    video_out.0, video_out.1
                                                ))
                                                .color(MUTED),
                                            );
                                        }
                                    }
                                });
                                ui.end_row();
                            }
                        });
                });
        });
        ui.add_space(14.0);

        if toggle_reveal {
            self.reveal_key = if reveal { None } else { Some(i) };
        }
        if changed {
            self.draft_dirty = true;
        }
        if open_encoder_settings {
            let o = &self.outputs_draft[i];
            if let Some(enc) = o.encoder.obs_encoder() {
                self.enc_props_window =
                    Some(super::properties::EncoderPropsWindow::new(i, &o.name, enc));
            }
        }
    }

    fn apply_row_action(&mut self, action: RowAction) {
        let n = self.outputs_draft.len();
        match action {
            RowAction::ToggleExpand(i) => {
                self.expanded_output = if self.expanded_output == Some(i) {
                    None
                } else {
                    Some(i)
                };
            }
            RowAction::Duplicate(i) if i < n => {
                let mut copy = self.outputs_draft[i].clone();
                copy.name = unique_name(
                    &copy.name,
                    self.outputs_draft.iter().map(|o| o.name.as_str()),
                );
                copy.status = OutputStatus::Idle;
                copy.encoder.active = false;
                self.outputs_draft.insert(i + 1, copy);
                self.expanded_output = Some(i + 1);
                self.draft_dirty = true;
            }
            RowAction::MoveUp(i) if i > 0 && i < n => {
                self.outputs_draft.swap(i, i - 1);
                self.expanded_output = None;
                self.draft_dirty = true;
            }
            RowAction::MoveDown(i) if i + 1 < n => {
                self.outputs_draft.swap(i, i + 1);
                self.expanded_output = None;
                self.draft_dirty = true;
            }
            RowAction::Remove(i) if i < n => {
                if self.outputs_draft[i].status.is_live() {
                    self.notify("Stop streaming before removing a live output");
                } else {
                    self.outputs_draft.remove(i);
                    self.expanded_output = None;
                    self.draft_dirty = true;
                }
            }
            _ => {}
        }
    }

    fn save_output_settings(&mut self) {
        if !self.draft_dirty {
            self.notify("No changes to save");
            return;
        }
        let mut next = self.outputs_draft.clone();
        // Carry live state across for outputs that still exist.
        for o in next.iter_mut() {
            match self
                .outputs
                .iter()
                .find(|old| old.name == o.name && old.service == o.service)
            {
                Some(old) => {
                    o.status = old.status.clone();
                    o.encoder.active = old.encoder.active;
                }
                None => {
                    o.status = OutputStatus::Idle;
                    o.encoder.active = false;
                }
            }
        }
        self.outputs = next;
        self.outputs_draft = self.outputs.clone();
        self.draft_dirty = false;
        match self.persist_settings() {
            Ok(()) => self.notify("Output settings saved"),
            Err(e) => self.notify(format!("Applied, but couldn't write settings file: {e}")),
        }
    }

    fn encoder_tip(&mut self, ui: &mut Ui) {
        let mut toggle = false;
        let show = self.show_encoder_help;
        Frame::new()
            .fill(PANEL)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(14)
            .inner_margin(Margin::symmetric(22, 18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    widgets::icon(ui, Icon::Info, 24.0, ACCENT);
                    ui.add_space(8.0);
                    ui.label(RichText::new("Tip: Shared encoder").font(font_sb(15.0)).color(TEXT));
                    ui.label(
                        RichText::new("uses a single encoder instance for all outputs to save system resources.")
                            .font(font(14.0))
                            .color(TEXT_DIM),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let label = if show { "Hide details" } else { "Learn more about encoders" };
                        if widgets::action_button(ui, None, None, label, Tone::Toggled, 42.0).clicked() {
                            toggle = true;
                        }
                    });
                });
                if show {
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(40.0);
                        ui.label(
                            RichText::new(
                                "Shared: every output that shares the encoder receives the same encoded video, so it only costs one encode. \
                                 Independent: the output gets its own encoder, so it can use a different bitrate or codec (for example NVENC \
                                 for YouTube while Twitch stays on shared x264). Each independent encoder adds CPU/GPU load, so share where \
                                 the settings match.",
                            )
                            .font(font(13.5))
                            .color(TEXT_DIM),
                        );
                    });
                }
            });
        if toggle {
            self.show_encoder_help = !self.show_encoder_help;
        }
    }

    // ---- Other pages ----------------------------------------------------

    fn general_settings(&mut self, ui: &mut Ui) {
        use super::library::LibKind;
        let mut import = false;
        ui.columns(2, |cols| {
            settings_card(&mut cols[0], "Profile", |ui| {
                ui.label(
                    RichText::new("Outputs: services, stream keys, encoders and recording folder.")
                        .color(TEXT_DIM),
                );
                ui.add_space(8.0);
                self.library_ui(ui, LibKind::Profile);
            });
            settings_card(&mut cols[1], "Scene collection", |ui| {
                ui.label(
                    RichText::new(format!(
                        "Scenes, sources, layouts, filters and mixer · {} scenes now.",
                        self.compositor.scenes.len()
                    ))
                    .color(TEXT_DIM),
                );
                ui.add_space(8.0);
                self.library_ui(ui, LibKind::Collection);
            });
        });
        ui.add_space(16.0);
        settings_card(ui, "Move from OBS Studio", |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Bring scene collections and profiles over. They're added as new ones; nothing is overwritten.")
                        .color(TEXT_DIM),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::action_button(ui, Some(Icon::Folder), None, "Import from OBS…", Tone::Secondary, 34.0)
                        .clicked()
                    {
                        import = true;
                    }
                });
            });
        });
        if import {
            self.show_import_dialog = true;
        }
        ui.add_space(16.0);
        self.backup_card(ui);
        ui.add_space(16.0);
        self.support_card(ui);
    }

    // ---- Video page -----------------------------------------------------

    fn video_settings(&mut self, ui: &mut Ui) {
        self.video_card(ui);
        ui.add_space(16.0);
        self.vertical_settings_card(ui);
        ui.add_space(16.0);
        let mut changed = false;
        // Every transition the plugin host offers (from the last scan).
        let types = self.obs_transition_types();
        settings_card(ui, "Scene transition", |ui| {
            ui.label(
                RichText::new("Used whenever Program changes: scene list, Studio Mode, hotkeys or remote control.")
                    .color(TEXT_DIM),
            );
            ui.add_space(10.0);
            egui::Grid::new("transition_grid")
                .num_columns(2)
                .spacing(vec2(18.0, 12.0))
                .min_col_width(140.0)
                .show(ui, |ui| {
                    ui.label(RichText::new("Transition").color(TEXT_DIM));
                    ui.horizontal_wrapped(|ui| {
                        let obs_label = self
                            .obs_transition
                            .as_ref()
                            .map(|d| format!("{} (OBS)", d.name));
                        let mut kinds = vec![
                            (TransitionKind::Fade, "Fade".to_string()),
                            (TransitionKind::Move, "Move".to_string()),
                            (TransitionKind::Cut, "Cut".to_string()),
                        ];
                        if let Some(label) = obs_label {
                            kinds.push((TransitionKind::Obs, label));
                        }
                        for (kind, label) in kinds {
                            if ui
                                .selectable_label(self.transition.kind == kind, label)
                                .clicked()
                            {
                                self.transition.kind = kind;
                                changed = true;
                            }
                        }
                        if !types.is_empty() {
                            let current = self.obs_transition.as_ref().map(|d| d.type_id.clone());
                            egui::ComboBox::from_id_salt("obs_transition_type")
                                .width(190.0)
                                .selected_text("Other OBS transition…")
                                .show_ui(ui, |ui| {
                                    for (tid, name) in &types {
                                        let on = self.transition.kind == TransitionKind::Obs
                                            && current.as_deref() == Some(tid.as_str());
                                        if ui.selectable_label(on, name).clicked() {
                                            self.choose_obs_transition(tid, name);
                                            changed = true;
                                        }
                                    }
                                }).named("Transition type");
                        }
                    });
                    ui.end_row();
                    if types.is_empty() {
                        ui.label("");
                        ui.label(
                            RichText::new(
                                "Scan plugins (Settings → Plugins) to choose stinger, swipe, slide and other OBS transitions.",
                            )
                            .font(font(12.0))
                            .color(MUTED),
                        );
                        ui.end_row();
                    }
                    if self.transition.kind == TransitionKind::Obs {
                        let status = match (&self.obs_tr, self.obs_transition_ready()) {
                            (_, Some(_)) => "Runs in the plugin host. Fixed-length transitions (stinger) use their own timing.".to_string(),
                            (Some(t), None) => match crate::core::plugin_runtime::source_error(t.id) {
                                Some(e) => format!("Can't run right now ({e}); a fade is used instead."),
                                None => "Starting in the plugin host… a fade is used until it's ready.".to_string(),
                            },
                            (None, None) => "Needs OBS Studio's plugins (Settings → Plugins); a fade is used until then.".to_string(),
                        };
                        ui.label("");
                        ui.label(RichText::new(status).color(TEXT_DIM));
                        ui.end_row();
                        // Its own settings (stinger file, transition point,
                        // swipe direction…), from the plugin.
                        if let Some(t) = &self.obs_tr {
                            let id = t.id;
                            ui.label("");
                            if widgets::action_button(
                                ui,
                                Some(Icon::Sliders),
                                None,
                                "Transition properties…",
                                Tone::Secondary,
                                32.0,
                            )
                            .clicked()
                            {
                                self.tr_props_window =
                                    Some(super::properties::PropsWindow::new(id));
                            }
                            ui.end_row();
                        }
                    }
                    if self.transition.kind == TransitionKind::Move {
                        ui.label("");
                        ui.label(
                            RichText::new(
                                "Sources with the same name in both scenes glide to their new place, size and rotation; the others fade. Built in, no plugin needed.",
                            )
                            .color(TEXT_DIM),
                        );
                        ui.end_row();
                    }
                    if matches!(
                        self.transition.kind,
                        TransitionKind::Fade | TransitionKind::Move | TransitionKind::Obs
                    ) {
                        ui.label(RichText::new("Duration").color(TEXT_DIM));
                        let r = ui.add(
                            egui::Slider::new(&mut self.transition.duration_ms, 50..=2000)
                                .suffix(" ms"),
                        );
                        if r.drag_stopped() || (r.changed() && !r.dragged()) {
                            changed = true;
                        }
                        ui.end_row();
                    }
                });
        });

        if changed {
            self.save_settings_quietly();
        }
    }

    // ---- Plugins page ---------------------------------------------------

    fn plugins_settings(&mut self, ui: &mut Ui) {
        use crate::core::plugin_host::ScanState;
        let state = self.plugin_host.state();
        let detected = self.obs_dir();
        let scanning = matches!(state, ScanState::Scanning);
        let (mut rescan, mut pick, mut auto) = (false, false, false);

        // First visit: scan automatically if OBS Studio is installed.
        if matches!(state, ScanState::Idle) && detected.is_some() {
            rescan = true;
        }

        settings_card(ui, "OBS Studio install", |ui| {
            ui.label(
                RichText::new(
                    "Your OBS plugins run in a separate helper process using libobs from your OBS Studio install \
                     (or Streamlabs Desktop's, when OBS Studio isn't installed) — if a plugin crashes, OBS Next \
                     and your stream keep going.",
                )
                .color(TEXT_DIM),
            );
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                widgets::icon(
                    ui,
                    Icon::Folder,
                    18.0,
                    if detected.is_some() { ACCENT } else { MUTED },
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(match &detected {
                        Some(d) if crate::core::plugin_host::is_streamlabs(d) => {
                            format!("Streamlabs Desktop · {}", d.display())
                        }
                        Some(d) => d.display().to_string(),
                        None => "Neither OBS Studio nor Streamlabs Desktop found".to_string(),
                    })
                    .color(if detected.is_some() { TEXT } else { WARN }),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let tone = if scanning {
                        Tone::Secondary
                    } else {
                        Tone::Primary
                    };
                    let label = if scanning {
                        "Scanning…"
                    } else {
                        "Rescan plugins"
                    };
                    if widgets::action_button(ui, Some(Icon::Refresh), None, label, tone, 36.0)
                        .clicked()
                        && !scanning
                    {
                        rescan = true;
                    }
                    if widgets::action_button(
                        ui,
                        Some(Icon::Folder),
                        None,
                        "Choose folder…",
                        Tone::Secondary,
                        36.0,
                    )
                    .clicked()
                    {
                        pick = true;
                    }
                    if self.obs_dir_override.is_some()
                        && widgets::action_button(
                            ui,
                            None,
                            None,
                            "Auto-detect",
                            Tone::Secondary,
                            36.0,
                        )
                        .clicked()
                    {
                        auto = true;
                    }
                });
            });
        });
        ui.add_space(16.0);

        // Live plugin sources (helper running OBS sources for your scenes).
        {
            use crate::core::plugin_runtime::{status, RuntimeStatus};
            let (dot, text) = match status() {
                RuntimeStatus::Off => (
                    MUTED,
                    "Idle — starts when a scene uses a plugin source".to_string(),
                ),
                RuntimeStatus::Starting => (WARN, "Starting libobs and your plugins…".to_string()),
                RuntimeStatus::Running { obs_version } => (
                    LIVE,
                    format!("Running plugin sources (libobs {obs_version})"),
                ),
                RuntimeStatus::Failed(e) => (REC, e),
            };
            settings_card(ui, "Live plugin sources", |ui| {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.0, dot);
                    ui.add(egui::Label::new(RichText::new(text).color(TEXT)).wrap());
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Only sources on screen are rendered. A crashing plugin restarts on its own; \
                         your stream keeps going.",
                    )
                    .font(font(12.5))
                    .color(MUTED),
                );
                ui.add_space(6.0);
                if ui
                    .small_button("Open plugin log")
                    .on_hover_text("libobs and plugin messages: the first place to look when a source stays empty")
                    .clicked()
                {
                    let path = crate::core::plugin_host::log_path();
                    let _ = std::process::Command::new("explorer")
                        .arg(format!("/select,{}", path.display()))
                        .spawn();
                }
            });
            ui.add_space(16.0);
        }

        match &state {
            ScanState::Idle => settings_card(ui, "Plugins", |ui| {
                ui.label(RichText::new("Not scanned yet.").color(TEXT_DIM));
            }),
            ScanState::Scanning => settings_card(ui, "Plugins", |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Loading libobs and your plugins…").color(TEXT_DIM));
                });
            }),
            ScanState::Failed(e) => settings_card(ui, "Plugins", |ui| {
                ui.label(RichText::new("The plugin host couldn't finish:").color(TEXT_DIM));
                ui.add(egui::Label::new(RichText::new(e.as_str()).color(REC)).wrap());
            }),
            ScanState::Done(report) => plugin_report_ui(ui, report),
        }

        if pick {
            if let Some(dir) = rfd::FileDialog::new()
                .set_title("Choose your OBS Studio (or Streamlabs Desktop) folder")
                .pick_folder()
            {
                match crate::core::plugin_host::resolve_obs_dir(&dir) {
                    Some(_) => {
                        self.obs_dir_override = Some(dir);
                        self.save_settings_quietly();
                        crate::core::plugin_runtime::set_obs_dir(self.obs_dir());
                        rescan = true;
                    }
                    None => {
                        self.notify("That folder doesn't contain OBS Studio or Streamlabs Desktop (obs.dll not found)")
                    }
                }
            }
        }
        if auto {
            self.obs_dir_override = None;
            self.save_settings_quietly();
            crate::core::plugin_runtime::set_obs_dir(self.obs_dir());
            rescan = true;
        }
        if rescan {
            let ctx = ui.ctx().clone();
            self.scan_plugins(&ctx);
        }
    }

    // ---- Help view ------------------------------------------------------

    pub(super) fn help_view(&mut self, ctx: &Context) {
        let mut back = false;
        let mut import = false;
        let mut open_chat_settings = false;
        egui::CentralPanel::default()
            .frame(Frame::new().fill(egui::Color32::TRANSPARENT).inner_margin(Margin::symmetric(32, 32)))
            .show(ctx, |ui| {
                let avail = ui.available_rect_before_wrap();
                let w = avail.width().min(720.0);
                let col = Rect::from_min_size(pos2(avail.center().x - w / 2.0, avail.top() + 12.0), vec2(w, avail.height() - 12.0));
                ui.allocate_new_ui(UiBuilder::new().max_rect(col), |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            widgets::logo(ui, 52.0, BG);
                            ui.add_space(8.0);
                            ui.vertical(|ui| {
                                ui.label(RichText::new("OBS Next").font(font_sb(28.0)).color(TEXT));
                                ui.label(
                                    RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION")))
                                        .color(MUTED),
                                );
                            });
                        });
                        ui.add_space(18.0);
                        ui.label(
                            RichText::new(
                                "A modern take on OBS Studio: a preview-first studio, panels you can dock anywhere, and \
                                 multistreaming built in.",
                            )
                            .font(font(15.0))
                            .color(TEXT_DIM),
                        );
                        ui.add_space(22.0);

                        settings_card(ui, "Getting around", |ui| {
                            for (icon, text) in [
                                (Icon::Layout, "Drag a panel's tab to dock it on any edge, stack it with another panel, or tear it out into its own window."),
                                (Icon::MoreVertical, "The menu button at the far right of the top bar shows or hides panels and saves named layouts."),
                                (Icon::Duplicate, "Right-click a scene to rename, duplicate, reorder or delete it."),
                                (Icon::Eye, "Click the eye on a source to hide it; lock a source to protect it from edits."),
                                (Icon::Transition, "Studio Mode puts Preview beside Program; click a scene to stage it, then press the transition button, a quick Cut / Fade, or pull the T-bar down by hand."),
                                (Icon::Monitor, "Projectors (Program, Preview, Multiview) are in the menu: double-click or F11 for fullscreen on whichever display the window is on; Esc leaves fullscreen."),
                                (Icon::Broadcast, "Start Streaming goes live on every enabled output in Settings → Output."),
                            ] {
                                ui.horizontal(|ui| {
                                    widgets::icon(ui, icon, 18.0, ACCENT);
                                    ui.add_space(6.0);
                                    ui.add(egui::Label::new(RichText::new(text).color(TEXT)).wrap());
                                });
                                ui.add_space(4.0);
                            }
                        });
                        ui.add_space(16.0);
                        settings_card(ui, "Input overlays: keyboard, mouse and controller", |ui| {
                            ui.label(
                                RichText::new(
                                    "Show your keys, mouse and controller on stream. Both kinds below keep working \
                                     while a game is focused, and only the keys drawn on the overlay ever show up.",
                                )
                                .color(TEXT_DIM),
                            );
                            ui.add_space(8.0);
                            ui.horizontal_top(|ui| {
                                widgets::icon(ui, Icon::Gamepad, 18.0, ACCENT);
                                ui.add_space(6.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(
                                            "Built in: Sources → + → Input Overlay. Pick a Style (OBS Next or Aim \
                                             Trainer), a layout (keyboard + mouse, WASD, mouse, Xbox or PlayStation \
                                             controller), size and colours in its Properties. No browser needed.",
                                        )
                                        .color(TEXT),
                                    )
                                    .wrap(),
                                );
                            });
                            ui.add_space(6.0);
                            ui.horizontal_top(|ui| {
                                widgets::icon(ui, Icon::Globe, 18.0, ACCENT);
                                ui.add_space(6.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(
                                            "Web versions (including the 3D ones): Sources → + → Browser Source, and \
                                             paste one of these addresses as its URL. OBS Next serves and feeds them \
                                             itself; the AimTrainerKbmOverlay companion app isn't needed (close it \
                                             if it's running).",
                                        )
                                        .color(TEXT),
                                    )
                                    .wrap(),
                                );
                            });
                            ui.add_space(8.0);
                            let port = crate::core::overlay_server::port()
                                .unwrap_or(crate::core::overlay_server::PORTS[0]);
                            for (path, what) in [
                                ("overlay", "Controller"),
                                ("overlay3d", "Controller, 3D"),
                                ("overlaykbm", "Keyboard & mouse"),
                                ("overlaykbm3d", "Keyboard & mouse, 3D"),
                            ] {
                                let url = format!("http://127.0.0.1:{port}/{path}");
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        [150.0, 20.0],
                                        egui::Label::new(RichText::new(what).color(TEXT_DIM)),
                                    );
                                    ui.label(RichText::new(&url).monospace().color(TEXT));
                                    if ui.small_button("Copy").clicked() {
                                        ui.ctx().copy_text(url.clone());
                                    }
                                });
                            }
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(
                                    "Options go after the address like on the website, e.g. ?scale=2, ?layout=ps or \
                                     ?layout=compact, ?accent=ff4d8d, and ?user=YourName for personal-best alerts. \
                                     Size the Browser Source to the overlay (the page's ?help=1 shows the recommended \
                                     size).",
                                )
                                .font(font(12.0))
                                .color(MUTED),
                            );
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                let running = crate::core::overlay_server::port().is_some();
                                ui.label(
                                    RichText::new(if running {
                                        "The overlay server is running."
                                    } else {
                                        "The overlay server starts by itself when a scene has one of these Browser \
                                         Sources."
                                    })
                                    .font(font(12.0))
                                    .color(MUTED),
                                );
                                if !running && ui.small_button("Start it now").clicked() {
                                    crate::core::overlay_server::ensure_started();
                                }
                            });
                        });
                        ui.add_space(16.0);
                        settings_card(ui, "Twitch chat: sign in to type and moderate", |ui| {
                            ui.label(
                                RichText::new(
                                    "Reading chat needs nothing. To type and moderate from the Chat panel, OBS Next needs a \
                                     Twitch \"application\" of your own (free, about 2 minutes, done once):",
                                )
                                .color(TEXT_DIM),
                            );
                            ui.add_space(8.0);
                            for (n, step) in [
                                "Open the Twitch developer console (button below) and log in with your Twitch account. \
                                 Twitch may ask you to turn on two-factor authentication first.",
                                "Click \"Register Your Application\".",
                                "Name: anything, e.g. \"OBS Next - yourname\" (it must be unique on Twitch).",
                                "OAuth Redirect URLs: http://localhost",
                                "Category: Broadcaster Suite.",
                                "Client Type: Public (important: OBS Next has no secret to keep).",
                                "Click Create, then \"Manage\" on your new app and copy its Client ID.",
                                "In OBS Next: Settings → Chat → Twitch account, paste the Client ID and choose \
                                 \"Use my account\". Also set your channel under Channels.",
                                "Click \"Sign in with Twitch\". Your browser opens twitch.tv/activate and OBS Next shows a \
                                 short code: check it matches, approve, and you're signed in. Your password never goes \
                                 through OBS Next; the sign-in is kept in Windows Credential Manager and renews itself.",
                                "Open the Chat panel (menu → Panels → Chat). As the streamer or one of their moderators \
                                 you can now send, reply and announce, right-click a message to delete it, time out, ban \
                                 or unban, and switch slow / followers / subs / emote-only mode.",
                            ]
                            .iter()
                            .enumerate()
                            {
                                ui.horizontal_top(|ui| {
                                    ui.label(RichText::new(format!("{}.", n + 1)).font(font_sb(13.5)).color(ACCENT));
                                    ui.add(egui::Label::new(RichText::new(*step).color(TEXT)).wrap());
                                });
                                ui.add_space(3.0);
                            }
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                if ui.button("Open the Twitch developer console").clicked() {
                                    super::chat_account::open_url("https://dev.twitch.tv/console/apps/create");
                                }
                                if ui.button("Go to Settings → Chat").clicked() {
                                    open_chat_settings = true;
                                }
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "Trouble? \"Twitch refused the sign-in\" usually means the Client ID was mistyped or the \
                                     app isn't a Public client. Moderation errors come from Twitch (e.g. you're not a \
                                     moderator of that channel). Signing out (Settings → Chat) also revokes the sign-in.",
                                )
                                .font(font(12.0))
                                .color(MUTED),
                            );
                        });
                        ui.add_space(16.0);
                        settings_card(ui, "Kick chat: sign in to type and moderate", |ui| {
                            ui.label(
                                RichText::new(
                                    "Reading Kick chat needs nothing. To type and moderate, OBS Next needs a Kick app \
                                     of your own (free, a few minutes, done once):",
                                )
                                .color(TEXT_DIM),
                            );
                            ui.add_space(8.0);
                            for (n, step) in [
                                "On kick.com, log in and open Settings → Developer (button below), then create a new app. \
                                 Kick may ask you to turn on two-factor authentication first.",
                                "Name and description: anything, e.g. \"OBS Next - yourname\".",
                                "Redirect URL: http://localhost:47423/callback (exactly; there's a Copy button next to it in \
                                 Settings → Chat).",
                                "Permissions (scopes): read user info, read channel info, write to chat, ban / moderate \
                                 users, and manage chat messages.",
                                "Create it, then copy its Client ID and Client Secret.",
                                "In OBS Next: Settings → Chat → Kick account, paste both and set your Kick channel under \
                                 Channels. The secret is kept in Windows Credential Manager, not in the settings file.",
                                "Click \"Sign in with Kick\". Your browser opens kick.com: allow OBS Next, and the tab says \
                                 you're signed in. (If something else uses port 47423, close it and try again.)",
                                "In the Chat panel you can now send and reply to Kick chat (pick Twitch or Kick next to the \
                                 box when signed in to both), and right-click a Kick message to delete it, time out, ban \
                                 or unban.",
                            ]
                            .iter()
                            .enumerate()
                            {
                                ui.horizontal_top(|ui| {
                                    ui.label(RichText::new(format!("{}.", n + 1)).font(font_sb(13.5)).color(ACCENT));
                                    ui.add(egui::Label::new(RichText::new(*step).color(TEXT)).wrap());
                                });
                                ui.add_space(3.0);
                            }
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                if ui.button("Open Kick's developer settings").clicked() {
                                    super::chat_account::open_url("https://kick.com/settings/developer");
                                }
                                if ui.button("Go to Settings → Chat").clicked() {
                                    open_chat_settings = true;
                                }
                            });
                        });
                        ui.add_space(16.0);
                        settings_card(ui, "Keyboard shortcuts", |ui| {
                            egui::Grid::new("help_shortcuts").num_columns(2).spacing(vec2(24.0, 6.0)).show(ui, |ui| {
                                for (keys, what) in [
                                    ("Ctrl+Z", "Undo the last scene / source edit"),
                                    ("Ctrl+Y  ·  Ctrl+Shift+Z", "Redo"),
                                    ("Ctrl+C  ·  Ctrl+V", "Copy / paste the selected source (a new copy each time)"),
                                    ("Delete", "Remove the selected source (Ctrl+Z brings it back)"),
                                    ("Arrows  ·  Shift+Arrows", "Nudge the selected source 1 px / 10 px (pointer over the canvas)"),
                                    ("Tab  ·  Enter / Space", "Move between buttons, press the focused one"),
                                    ("F11  ·  Esc", "Projector fullscreen / leave it, then close"),
                                ] {
                                    ui.label(RichText::new(keys).monospace().color(ACCENT));
                                    ui.label(RichText::new(what).color(TEXT));
                                    ui.end_row();
                                }
                            });
                            ui.add_space(4.0);
                            ui.label(RichText::new("Global hotkeys (stream, record, scenes, screenshot…) are set in Settings → Hotkeys.").color(TEXT_DIM));
                        });
                        ui.add_space(16.0);
                        settings_card(ui, "Documentation", |ui| {
                            ui.label(
                                RichText::new("Design notes and the roadmap are in the project's docs/ folder (UI.md, DESIGN.md, MULTI_OUTPUT.md, ROADMAP.md).")
                                    .color(TEXT_DIM),
                            );
                        });
                        ui.add_space(22.0);
                        ui.horizontal(|ui| {
                            if widgets::action_button(ui, Some(Icon::Home), None, "Back to Studio", Tone::Primary, 44.0).clicked() {
                                back = true;
                            }
                            ui.add_space(6.0);
                            if widgets::action_button(ui, Some(Icon::Folder), None, "Import OBS scene collection", Tone::Secondary, 44.0).clicked() {
                                import = true;
                            }
                        });
                    });
                });
            });
        if back {
            self.set_view(View::Studio);
        }
        if import {
            self.show_import_dialog = true;
        }
        if open_chat_settings {
            self.settings_page = SettingsPage::Chat;
            self.set_view(View::Settings);
        }
    }
}

// ---- Free helpers ---------------------------------------------------------

fn kv_row(ui: &mut Ui, k: &str, v: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(k).font(font(13.5)).color(TEXT_DIM));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(v).font(font_sb(13.5)).color(TEXT));
        });
    });
}

/// Encoder preset picker. Returns true when the selection changed.
/// OBS Next's encoder presets, then OBS's own encoders from the plugin
/// host (`obs`: (id, name); each output gets its own).
fn encoder_combo(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    enc: &mut crate::core::encode::EncoderSession,
    width: f32,
    obs: &[(String, String)],
) -> bool {
    let mut changed = false;
    let current = match enc.obs_encoder() {
        Some(e) => obs
            .iter()
            .find(|(id, _)| id == e)
            .map(|(_, n)| format!("OBS · {n}"))
            .unwrap_or_else(|| enc.label()),
        None => enc.label(),
    };
    egui::ComboBox::from_id_salt(id)
        .width(width)
        .height(320.0)
        .selected_text(RichText::new(current).font(font(14.5)))
        .show_ui(ui, |ui| {
            for (mode, codec) in ENCODER_CHOICES {
                let selected = enc.mode == mode && enc.codec == codec;
                let label = format!("{} ({})", mode.label(), codec);
                if ui.selectable_label(selected, label).clicked() && !selected {
                    enc.mode = mode;
                    enc.codec = codec.to_string();
                    changed = true;
                }
            }
            if !obs.is_empty() {
                ui.separator();
                ui.label(
                    RichText::new("OBS ENCODERS (PLUGIN HOST)")
                        .font(font_sb(10.5))
                        .color(MUTED),
                );
                for (eid, name) in obs {
                    let selected = enc.obs_encoder() == Some(eid.as_str());
                    if ui.selectable_label(selected, name).clicked() && !selected {
                        enc.mode = crate::core::encode::EncoderMode::Independent;
                        enc.codec = format!("obs:{eid}");
                        changed = true;
                    }
                }
            }
        }).named("Encoder");
    changed
}

/// Outlined square icon button used in the outputs table.
fn boxed_icon(ui: &Ui, rect: Rect, icon: Icon, hovered: bool, active: bool) {
    let p = ui.painter();
    let (bg, stroke, fg) = if active {
        (
            ACCENT.linear_multiply(0.14),
            ACCENT.linear_multiply(0.8),
            ACCENT,
        )
    } else if hovered {
        (SURFACE_HI, BORDER_HI, TEXT)
    } else {
        (SURFACE, BORDER, TEXT_DIM)
    };
    p.rect(rect, 9.0, bg, Stroke::new(1.0, stroke), StrokeKind::Inside);
    icons::paint(p, rect.shrink(9.0), icon, fg);
}

impl ObsNextApp {
    /// Start installing VB-CABLE (`poll_vbcable` picks up the result).
    pub(super) fn install_vbcable(&mut self) {
        let busy = matches!(self.vbcable.lock().map(|s| s.clone()), Ok(crate::core::vbcable::State::Working(_)));
        if !busy {
            crate::core::vbcable::install(self.vbcable.clone());
        }
    }

    /// Every frame: an install that finished lists its devices and says so.
    pub(super) fn poll_vbcable(&mut self) {
        let done = match self.vbcable.lock() {
            Ok(mut s) => match &*s {
                crate::core::vbcable::State::Done => {
                    *s = crate::core::vbcable::State::Idle;
                    Some(Ok(()))
                }
                crate::core::vbcable::State::Failed(e) => {
                    let e = e.clone();
                    *s = crate::core::vbcable::State::Idle;
                    Some(Err(e))
                }
                _ => None,
            },
            Err(_) => None,
        };
        match done {
            Some(Ok(())) => {
                self.audio_devices = crate::core::audio::list_devices();
                self.notify("VB-CABLE is installed: pick it in a projector's Audio menu");
            }
            Some(Err(e)) => self.notify(e),
            None => {}
        }
    }

    fn vbcable_card(&mut self, ui: &mut Ui) {
        let outputs: Vec<String> = self
            .audio_devices
            .iter()
            .filter_map(|d| match d {
                AudioDevice::Output(n) => Some(n.clone()),
                _ => None,
            })
            .collect();
        let installed = crate::core::vbcable::cable_input(&outputs).is_some();
        ui.label(
            RichText::new(
                "A projector can play its audio into VB-CABLE (right-click it → Audio → \
                 Output): you don't hear it, and Discord still gets it when you share the \
                 projector window with sound. Or use it as Discord's microphone: Settings → \
                 Voice & Video → Input Device: CABLE Output (it carries the stream's mix, \
                 your mic too if it's in it), with Noise Suppression and Echo Cancellation \
                 off so music comes through clean.",
            )
            .color(TEXT_DIM),
        );
        ui.add_space(6.0);
        ui.label(
            RichText::new(
                "VB-CABLE is made by VB-Audio (www.vb-cable.com). It's donationware: free to \
                 use, and all participations are welcome.",
            )
            .small()
            .color(TEXT_DIM),
        );
        ui.add_space(8.0);
        let state = self.vbcable.lock().map(|s| s.clone()).unwrap_or_default();
        ui.horizontal(|ui| {
            if installed {
                ui.label(RichText::new("✔ Installed").color(LIVE));
            } else if let crate::core::vbcable::State::Working(what) = &state {
                ui.spinner();
                ui.label(RichText::new(*what).color(TEXT_DIM));
            } else if ui
                .button("Install VB-CABLE")
                .on_hover_text("Downloads VB-Audio's package from vb-audio.com and runs its setup (Windows asks for admin)")
                .clicked()
            {
                self.install_vbcable();
            }
            if ui.button("VB-Audio's page / donate").clicked() {
                super::chat_account::open_url(crate::core::vbcable::SITE);
            }
        });
        if installed {
            ui.label(
                RichText::new("To remove it, run VB-Audio's setup again (from their page) and choose Remove.")
                    .small()
                    .color(TEXT_DIM),
            );
        }
    }
}

pub(super) fn settings_card(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(14)
        .inner_margin(Margin::symmetric(22, 18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).font(font_sb(16.0)).color(TEXT));
            ui.add_space(12.0);
            add(ui);
        });
}

impl ObsNextApp {
    // ---- Stream page ----------------------------------------------------

    /// Stream destinations' keys and servers at a glance (the same outputs
    /// as Settings → Output, saved with its Save button), and reconnecting.
    fn stream_settings(&mut self, ui: &mut Ui) {
        let mut changed = false;
        let mut toggle_reveal = None;
        let mut open_output = false;
        let reveal = self.reveal_key;
        settings_card(ui, "Destinations", |ui| {
            ui.label(
                RichText::new(
                    "Where Start Streaming goes. Encoders, bitrate and tracks are in Settings → Output.",
                )
                .color(TEXT_DIM),
            );
            ui.add_space(10.0);
            let streams: Vec<usize> = (0..self.outputs_draft.len())
                .filter(|&i| self.outputs_draft[i].service.is_stream())
                .collect();
            if streams.is_empty() {
                ui.label(RichText::new("No stream outputs yet").color(MUTED));
            }
            egui::Grid::new("stream_destinations")
                .num_columns(4)
                .spacing(vec2(14.0, 10.0))
                .show(ui, |ui| {
                    for i in streams {
                        let o = &mut self.outputs_draft[i];
                        ui.horizontal(|ui| {
                            changed |= ui
                                .checkbox(&mut o.enabled, "")
                                .on_hover_text("On: included in Start Streaming")
                                .changed();
                            ui.label(RichText::new(&o.name).font(font_sb(14.0)).color(TEXT));
                            ui.label(
                                RichText::new(o.service.label())
                                    .font(font(12.0))
                                    .color(MUTED),
                            );
                        });
                        match &mut o.sink {
                            OutputSink::Rtmp { server, key } => {
                                // Fixed sizes: in a grid, a text field
                                // otherwise shrinks to its column.
                                changed |= ui
                                    .add_sized(
                                        [320.0, 28.0],
                                        egui::TextEdit::singleline(server)
                                            .hint_text("rtmp://…, srt://… or https://… (WHIP)"),
                                    ).named("Server")
                                    .changed();
                                changed |= ui
                                    .add_sized(
                                        [300.0, 28.0],
                                        egui::TextEdit::singleline(key)
                                            .password(reveal != Some(i))
                                            .hint_text("Stream key"),
                                    ).named("Stream key")
                                    .changed();
                                let shown = reveal == Some(i);
                                if widgets::icon_button(
                                    ui,
                                    if shown { Icon::EyeOff } else { Icon::Eye },
                                    if shown { "Hide key" } else { "Show key" },
                                )
                                .clicked()
                                {
                                    toggle_reveal = Some(i);
                                }
                            }
                            _ => {
                                ui.label("");
                                ui.label("");
                                ui.label("");
                            }
                        }
                        ui.end_row();
                    }
                });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Add or edit outputs…").clicked() {
                    open_output = true;
                }
                ui.label(
                    RichText::new("Keys are kept in Windows Credential Manager.")
                        .font(font(12.0))
                        .color(MUTED),
                );
            });
        });
        ui.add_space(16.0);
        let mut rc = self.reconnect;
        settings_card(ui, "Reconnect", |ui| {
            ui.label(
                RichText::new("When a stream drops, try again instead of stopping (OBS encoders and the built-in ones).")
                    .color(TEXT_DIM),
            );
            ui.add_space(8.0);
            ui.checkbox(&mut rc.enabled, "Reconnect automatically");
            ui.add_enabled_ui(rc.enabled, |ui| {
                egui::Grid::new("reconnect_grid")
                    .num_columns(2)
                    .spacing(vec2(16.0, 8.0))
                    .show(ui, |ui| {
                        ui.label(RichText::new("Tries").color(TEXT_DIM));
                        ui.add(egui::DragValue::new(&mut rc.max_tries).range(1..=100).speed(0.2)).named("Reconnect tries");
                        ui.end_row();
                        ui.label(RichText::new("First wait").color(TEXT_DIM));
                        ui.add(
                            egui::DragValue::new(&mut rc.first_wait_s)
                                .range(1..=30)
                                .speed(0.1)
                                .suffix(" s"),
                        ).named("First wait")
                        .on_hover_text("Doubles after each try (up to 30 s) for built-in encoders; OBS encoders wait this long each time");
                        ui.end_row();
                    });
            });
        });
        if rc != self.reconnect {
            self.reconnect = rc;
            self.save_settings_quietly();
        }
        ui.add_space(16.0);
        let mut delay = self.stream_delay;
        let live = self.is_streaming();
        settings_card(ui, "Stream delay", |ui| {
            ui.label(
                RichText::new(
                    "Viewers see your stream this many seconds late, so nobody can use it to find you \
                     in a game. Recordings aren't delayed. When you stop, the stream keeps going until \
                     the last seconds have gone out (press Stop again to end it at once).",
                )
                .color(TEXT_DIM),
            );
            ui.add_space(8.0);
            ui.add_enabled_ui(!live, |ui| {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut delay.enabled, "Delay streams by");
                    if delay.seconds == 0 {
                        delay.seconds = 20;
                    }
                    ui.add_enabled(
                        delay.enabled,
                        egui::DragValue::new(&mut delay.seconds)
                            .range(1..=crate::core::stream_delay::MAX_SECONDS)
                            .speed(0.3)
                            .suffix(" s"),
                    ).named("Delay (seconds)");
                });
            });
            // The delay is held in memory: each stream keeps its last
            // `seconds` of video and audio.
            if delay.enabled {
                let kbps: u64 = self
                    .outputs
                    .iter()
                    .filter(|o| o.enabled && matches!(o.sink, OutputSink::Rtmp { .. }))
                    .map(|o| (o.encoder.bitrate + o.encoder.audio_bitrate) as u64)
                    .sum();
                if kbps > 0 {
                    let mb = kbps * delay.seconds as u64 / 8 / 1000;
                    let big = mb >= 1000;
                    let text = if big {
                        format!(
                            "Uses about {:.1} GB of memory while streaming at your current bitrate: \
                             a shorter delay or a lower bitrate uses less.",
                            mb as f64 / 1000.0
                        )
                    } else {
                        format!("Uses about {mb} MB of memory while streaming.")
                    };
                    ui.label(RichText::new(text).font(font(12.0)).color(if big {
                        WARN
                    } else {
                        MUTED
                    }));
                }
            }
            if live {
                ui.label(
                    RichText::new("Changes apply to the next stream.")
                        .font(font(12.0))
                        .color(MUTED),
                );
            }
        });
        if delay != self.stream_delay {
            self.stream_delay = delay;
            crate::core::stream_delay::set_seconds(delay.effective());
            self.save_settings_quietly();
        }
        if let Some(i) = toggle_reveal {
            self.reveal_key = if reveal == Some(i) { None } else { Some(i) };
        }
        if changed {
            self.draft_dirty = true;
        }
        if self.draft_dirty {
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if widgets::action_button(ui, Some(Icon::Check), None, "Save", Tone::Primary, 40.0)
                    .clicked()
                {
                    self.save_output_settings();
                }
                ui.label(RichText::new("Unsaved changes").color(WARN));
            });
        }
        if open_output {
            self.settings_page = SettingsPage::Output;
        }
    }

    // ---- Audio page -----------------------------------------------------

    /// Mixer channels and their devices, monitoring, and the audio format.
    fn audio_settings(&mut self, ui: &mut Ui) {
        use crate::core::audio::{AudioDevice, AudioSource};
        let mut changed = false;
        let mut remove = None;
        let mut add = None;
        let mut refresh = false;
        let devices = self.audio_devices.clone();
        let mut rate = self.sample_rate;
        let busy = self.any_output_running();
        settings_card(ui, "Format", |ui| {
            ui.label(
                RichText::new(
                    "Stereo. Channels are mixed at 48 kHz; streams and recordings are encoded at the \
                     sample rate below.",
                )
                .color(TEXT_DIM),
            );
            ui.add_space(8.0);
            ui.add_enabled_ui(!busy, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Sample rate").color(TEXT_DIM));
                    egui::ComboBox::from_id_salt("settings_sample_rate")
                        .selected_text(format!("{:.1} kHz", rate as f32 / 1000.0))
                        .show_ui(ui, |ui| {
                            for r in crate::core::audio_bus::OUTPUT_RATES {
                                ui.selectable_value(
                                    &mut rate,
                                    r,
                                    format!("{:.1} kHz", r as f32 / 1000.0),
                                );
                            }
                        }).named("Sample rate");
                });
            });
            if busy {
                ui.label(
                    RichText::new("Stop streaming, recording and the replay buffer to change it.")
                        .font(font(12.0))
                        .color(MUTED),
                );
            }
        });
        if rate != self.sample_rate {
            self.set_sample_rate(rate);
            self.save_settings_quietly();
        }
        ui.add_space(16.0);
        settings_card(ui, "Mixer channels", |ui| {
            ui.label(
                RichText::new(
                    "Mics, desktop audio and other devices in the mixer. OBS sources with sound (media, browsers, app capture) add their own channels.",
                )
                .color(TEXT_DIM),
            );
            ui.add_space(10.0);
            egui::Grid::new("audio_channels")
                .num_columns(3)
                .spacing(vec2(14.0, 8.0))
                .show(ui, |ui| {
                    for (i, src) in self.mixer.sources.iter_mut().enumerate() {
                        if let AudioDevice::Plugin(_) = src.device {
                            ui.label(RichText::new(&src.name).color(TEXT));
                            ui.label(RichText::new("OBS source").color(MUTED));
                            ui.label("");
                            ui.end_row();
                            continue;
                        }
                        // (Names are what hotkeys and filters refer to.)
                        ui.label(RichText::new(&src.name).color(TEXT));
                        let mut pick = None;
                        egui::ComboBox::from_id_salt(("audio_dev", i))
                            .width(320.0)
                            .selected_text(src.device.label())
                            .show_ui(ui, |ui| {
                                for dev in [AudioDevice::DefaultInput, AudioDevice::DefaultOutput]
                                    .into_iter()
                                    .chain(devices.iter().cloned())
                                    .chain(std::iter::once(AudioDevice::None))
                                {
                                    if ui
                                        .selectable_label(src.device == dev, dev.label())
                                        .clicked()
                                    {
                                        pick = Some(dev);
                                    }
                                }
                            }).named(format!("{} device", src.name));
                        if let Some(dev) = pick {
                            if dev != src.device {
                                src.set_device(dev);
                                changed = true;
                            }
                        }
                        if widgets::icon_button(ui, Icon::Trash, "Remove channel").clicked() {
                            remove = Some(i);
                        }
                        ui.end_row();
                    }
                });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Add mic").clicked() {
                    add = Some(AudioDevice::DefaultInput);
                }
                if ui.button("Add desktop audio").clicked() {
                    add = Some(AudioDevice::DefaultOutput);
                }
                if ui.button("Refresh devices").clicked() {
                    refresh = true;
                }
            });
        });
        ui.add_space(16.0);
        let mut device = self.monitoring_device.clone();
        let mut open_advanced = false;
        settings_card(ui, "Monitoring", |ui| {
            ui.label(
                RichText::new(
                    "Where channels you monitor (headphones button in the mixer) are played.",
                )
                .color(TEXT_DIM),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Monitoring device").color(TEXT_DIM));
                egui::ComboBox::from_id_salt("settings_monitoring_device")
                    .width(320.0)
                    .selected_text(device.clone().unwrap_or_else(|| "Default".into()))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut device, None, "Default");
                        for name in crate::core::audio::Monitor::outputs() {
                            let label = name.clone();
                            ui.selectable_value(&mut device, Some(name), label);
                        }
                    }).named("Monitoring device");
            });
            ui.add_space(8.0);
            if ui.button("Advanced Audio Properties…").clicked() {
                open_advanced = true;
            }
        });
        ui.add_space(16.0);
        settings_card(ui, "Virtual cable for Discord (VB-CABLE)", |ui| self.vbcable_card(ui));
        if device != self.monitoring_device {
            self.monitoring_device = device;
            self.save_settings_quietly();
        }
        if open_advanced {
            self.audio_props_open = true;
        }
        if refresh {
            self.audio_devices = crate::core::audio::list_devices();
            self.notify(format!("Found {} audio devices", self.audio_devices.len()));
        }
        if let Some(i) = remove {
            if i < self.mixer.sources.len() {
                let gone = self.mixer.sources.remove(i);
                self.notify(format!("Removed \"{}\"", gone.name));
                changed = true;
            }
        }
        if let Some(device) = add {
            let base = match &device {
                AudioDevice::DefaultInput => "Mic/Aux".to_string(),
                _ => "Desktop Audio".to_string(),
            };
            let name = unique_name(&base, self.mixer.sources.iter().map(|s| s.name.as_str()));
            self.mixer.sources.push(AudioSource::new(name, device, 0.0));
            changed = true;
        }
        if changed {
            self.mixer_dirty = true;
        }
    }
}

fn plugin_report_ui(ui: &mut Ui, r: &crate::plugin_protocol::HostReport) {
    let yours: Vec<_> = r.modules.iter().filter(|m| m.third_party).collect();
    let builtin: Vec<_> = r.modules.iter().filter(|m| !m.third_party).collect();
    let visible =
        |list: &[crate::plugin_protocol::TypeInfo]| -> Vec<crate::plugin_protocol::TypeInfo> {
            list.iter().filter(|t| !t.deprecated).cloned().collect()
        };
    let (inputs, filters, transitions) = (
        visible(&r.inputs),
        visible(&r.filters),
        visible(&r.transitions),
    );

    ui.horizontal_wrapped(|ui| {
        widgets::pill(
            ui,
            &format!("libobs {}", r.obs_version),
            ACCENT,
            ACCENT.linear_multiply(0.14),
            None,
        );
        widgets::pill(
            ui,
            &format!("{} plugins you installed", yours.len()),
            LIVE,
            LIVE.linear_multiply(0.14),
            None,
        );
        widgets::pill(
            ui,
            &format!("{} built-in modules", builtin.len()),
            TEXT_DIM,
            SURFACE_HI,
            None,
        );
        widgets::pill(
            ui,
            &format!(
                "{} sources · {} filters · {} transitions",
                inputs.len(),
                filters.len(),
                transitions.len()
            ),
            TEXT_DIM,
            SURFACE_HI,
            None,
        );
        if !r.failed.is_empty() {
            widgets::pill(
                ui,
                &format!("{} failed to load", r.failed.len()),
                REC,
                REC.linear_multiply(0.14),
                None,
            );
        }
    });
    ui.add_space(14.0);

    settings_card(ui, "Your plugins", |ui| {
        if yours.is_empty() {
            ui.label(
                RichText::new(
                    "No third-party plugins found (ProgramData or AppData \\obs-studio\\plugins).",
                )
                .color(MUTED),
            );
        }
        for m in &yours {
            ui.horizontal(|ui| {
                widgets::icon(ui, Icon::Layers, 18.0, ACCENT);
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(&m.name).font(font_sb(14.0)).color(TEXT));
                    let sub = if m.description.is_empty() {
                        m.file.clone()
                    } else {
                        m.description.clone()
                    };
                    ui.add(egui::Label::new(RichText::new(sub).color(MUTED)).wrap());
                });
            });
            ui.add_space(6.0);
        }
    });

    if !r.failed.is_empty() {
        ui.add_space(12.0);
        settings_card(ui, "Couldn't load", |ui| {
            ui.label(
                RichText::new("These were built for a different OBS version or are missing files:")
                    .color(TEXT_DIM),
            );
            for f in &r.failed {
                ui.label(RichText::new(f).color(REC));
            }
        });
    }

    ui.add_space(12.0);
    settings_card(ui, "What your plugins provide", |ui| {
        for (title, list) in [
            ("Sources", &inputs),
            ("Filters", &filters),
            ("Transitions", &transitions),
        ] {
            egui::CollapsingHeader::new(
                RichText::new(format!("{title} ({})", list.len())).color(TEXT),
            )
            .id_salt(("plugin_types", title))
            .default_open(title == "Sources")
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    for t in list.iter() {
                        let (fg, bg) = if t.video {
                            (TEXT_DIM, SURFACE_HI)
                        } else {
                            (LIVE, LIVE.linear_multiply(0.12))
                        };
                        widgets::pill(ui, &t.name, fg, bg, None).on_hover_text(t.id.as_str());
                    }
                });
            });
        }
        ui.add_space(6.0);
        ui.label(
            RichText::new("Plugin sources from your OBS scenes render live in OBS Next.")
                .font(font(12.5))
                .color(MUTED),
        );
    });

    if !r.disabled.is_empty() {
        ui.add_space(12.0);
        settings_card(ui, "Handled by OBS Next", |ui| {
            for m in &r.disabled {
                let why = if m == "obs-websocket" {
                    "replaced by the built-in WebSocket server (Settings → Advanced)"
                } else {
                    "adds to OBS Studio's own window, not needed here"
                };
                ui.label(RichText::new(format!("{m} — {why}")).color(TEXT_DIM));
            }
        });
    }

    ui.add_space(12.0);
    egui::CollapsingHeader::new(
        RichText::new(format!("Built-in OBS modules ({})", builtin.len())).color(TEXT_DIM),
    )
    .id_salt("builtin_modules")
    .show(ui, |ui| {
        for m in &builtin {
            ui.label(RichText::new(format!("{} — {}", m.name, m.file)).color(MUTED));
        }
    });
}
