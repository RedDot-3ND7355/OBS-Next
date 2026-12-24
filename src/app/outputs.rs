//! Dockable Controls and Outputs panels (quick view of the multi-output setup;
//! full configuration lives in Settings → Output).

use super::*;
use crate::ui::icons::Icon;
use crate::ui::theme::*;
use crate::ui::widgets::Tone;
use egui::{pos2, vec2, Align, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui};

impl ObsNextApp {
    pub(super) fn outputs_panel(&mut self, ui: &mut Ui) {
        let live = self.live_output_count();
        let total = self.outputs.len();
        let mut open_settings = false;

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{live} of {total} live"))
                    .font(font(12.5))
                    .color(MUTED),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::icon_button(ui, Icon::Gear, "Configure outputs").clicked() {
                    open_settings = true;
                }
            });
        });
        ui.add_space(4.0);

        egui::ScrollArea::vertical()
            .id_salt("outputs_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for o in self.outputs.iter_mut() {
                    let w = ui.available_width();
                    let (rect, _) = ui.allocate_exact_size(vec2(w, 54.0), Sense::hover());
                    let p = ui.painter();
                    p.rect(
                        rect,
                        10.0,
                        SURFACE,
                        Stroke::new(1.0, BORDER),
                        StrokeKind::Inside,
                    );
                    let badge = Rect::from_center_size(
                        pos2(rect.left() + 26.0, rect.center().y),
                        vec2(32.0, 32.0),
                    );
                    widgets::paint_service_badge(p, badge, o.service);

                    let tx = badge.right() + 10.0;
                    let tw = rect.right() - tx - 64.0;
                    let title = widgets::elided(ui, &o.name, font_sb(13.5), TEXT, tw);
                    let sub_text = format!("{} · {} kbps", o.encoder.label(), o.encoder.bitrate);
                    let sub = widgets::elided(ui, &sub_text, font(11.5), MUTED, tw - 12.0);
                    let p = ui.painter();
                    p.galley(pos2(tx, rect.center().y - 18.0), title, TEXT);
                    let dot = if o.status.is_live() {
                        LIVE
                    } else if o.enabled {
                        ACCENT_DEEP
                    } else {
                        BORDER_HI
                    };
                    p.circle_filled(pos2(tx + 3.5, rect.center().y + 9.0), 3.5, dot);
                    p.galley(pos2(tx + 12.0, rect.center().y + 2.0), sub, MUTED);

                    let switch_rect = Rect::from_center_size(
                        pos2(rect.right() - 32.0, rect.center().y),
                        vec2(44.0, 24.0),
                    );
                    let label = format!("Include {}", o.name);
                    let enabled = &mut o.enabled;
                    // Child UI: doesn't move the cursor, so rows keep their spacing.
                    let mut cell_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(switch_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    widgets::toggle_switch(&mut cell_ui, enabled, &label)
                        .on_hover_text("Include when going live / recording");
                    ui.add_space(4.0);
                }

                ui.add_space(4.0);
                if widgets::action_button_w(
                    ui,
                    Some(Icon::Plus),
                    None,
                    "Add or configure outputs",
                    Tone::Secondary,
                    38.0,
                    ui.available_width(),
                )
                .clicked()
                {
                    open_settings = true;
                }
            });

        if open_settings {
            self.open_settings(SettingsPage::Output);
        }
    }

    pub(super) fn controls_panel(&mut self, ui: &mut Ui) {
        let w = ui.available_width();
        let streaming = self.is_streaming();
        let recording = self.record_started.is_some();

        if widgets::action_button_w(
            ui,
            Some(if streaming {
                Icon::Stop
            } else {
                Icon::Broadcast
            }),
            None,
            if streaming {
                "Stop Streaming"
            } else {
                "Start Streaming"
            },
            if streaming {
                Tone::Danger
            } else {
                Tone::Primary
            },
            44.0,
            w,
        )
        .clicked()
        {
            self.toggle_streaming();
        }
        ui.add_space(4.0);
        // While recording: Stop and Pause / Resume side by side.
        let paused = self.is_record_paused();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            // Recording: Stop (half), Pause and Split (a quarter each).
            let width = if recording { (w - 8.0) / 2.0 } else { w };
            let small = (w - 8.0) / 4.0;
            if widgets::action_button_w(
                ui,
                Some(if recording { Icon::Stop } else { Icon::Record }),
                Some(REC),
                if recording {
                    "Stop Recording"
                } else {
                    "Start Recording"
                },
                if recording {
                    Tone::Toggled
                } else {
                    Tone::Secondary
                },
                40.0,
                width,
            )
            .clicked()
            {
                self.toggle_recording();
            }
            if recording
                && widgets::action_button_w(
                    ui,
                    Some(if paused { Icon::Record } else { Icon::Stop }),
                    None,
                    if paused { "Resume" } else { "Pause" },
                    if paused {
                        Tone::Toggled
                    } else {
                        Tone::Secondary
                    },
                    40.0,
                    small,
                )
                .clicked()
            {
                self.toggle_record_pause();
            }
            if recording {
                let r = ui.add_enabled_ui(!paused, |ui| {
                    widgets::action_button_w(
                        ui,
                        Some(Icon::Duplicate),
                        None,
                        "Split",
                        Tone::Secondary,
                        40.0,
                        small,
                    )
                    .on_hover_text("Continue the recording in a new file")
                });
                if r.inner.clicked() {
                    self.split_recording();
                }
            }
        });
        ui.add_space(4.0);
        // Replay buffer (the first click sets one up if there's none).
        let has_replay = self
            .outputs
            .iter()
            .any(|o| o.enabled && o.service == crate::core::output::Service::ReplayBuffer);
        {
            let on = self.replay_started.is_some();
            let gap = 4.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                let half = if on { (w - gap) / 2.0 } else { w };
                if widgets::action_button_w(
                    ui,
                    Some(if on { Icon::Stop } else { Icon::Refresh }),
                    None,
                    if on { "Stop Replay" } else { "Replay Buffer" },
                    if on { Tone::Toggled } else { Tone::Secondary },
                    40.0,
                    half,
                )
                .on_hover_text(if has_replay || on {
                    "Keep the last seconds, ready to save"
                } else {
                    "Set up a replay buffer (Settings → Output)"
                })
                .clicked()
                {
                    if has_replay || on {
                        self.toggle_replay_buffer();
                    } else {
                        self.setup_replay_buffer();
                    }
                }
                if on
                    && widgets::action_button_w(
                        ui,
                        Some(Icon::Check),
                        None,
                        "Save Replay",
                        Tone::Primary,
                        40.0,
                        half,
                    )
                    .on_hover_text("Write the last seconds to a file")
                    .clicked()
                {
                    self.save_replay();
                }
            });
            ui.add_space(4.0);
        }
        if widgets::action_button_w(
            ui,
            Some(Icon::Layout),
            None,
            "Studio Mode",
            if self.studio_mode {
                Tone::Toggled
            } else {
                Tone::Secondary
            },
            40.0,
            w,
        )
        .clicked()
        {
            self.set_studio_mode(!self.studio_mode);
        }
        ui.add_space(4.0);
        if widgets::action_button_w(
            ui,
            Some(Icon::Camera),
            None,
            "Virtual Camera",
            if self.virtual_cam {
                Tone::Toggled
            } else {
                Tone::Secondary
            },
            40.0,
            w,
        )
        .clicked()
        {
            self.virtual_cam = !self.virtual_cam;
        }

        ui.add_space(14.0);
        ui.label(RichText::new("OUTPUTS").font(font_sb(10.5)).color(MUTED));
        ui.add_space(2.0);
        // Only outputs that are on (turned-off ones live in Settings → Output).
        for o in self.outputs.iter().filter(|o| o.enabled) {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(10.0, 18.0), Sense::hover());
                let c = if o.status.is_live() {
                    LIVE
                } else if o.enabled {
                    ACCENT_DEEP
                } else {
                    BORDER_HI
                };
                ui.painter().circle_filled(r.center(), 3.5, c);
                ui.label(RichText::new(&o.name).color(if o.enabled { TEXT } else { MUTED }));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(o.status.label())
                            .font(font(12.0))
                            .color(MUTED),
                    );
                });
            });
        }
    }

    /// No replay buffer yet: add one (folder and encoder like the
    /// recording's) and show it in Settings → Output.
    pub(super) fn setup_replay_buffer(&mut self) {
        use crate::core::output::{Output, OutputSink, Service};
        let index = match self
            .outputs
            .iter()
            .position(|o| o.service == Service::ReplayBuffer)
        {
            Some(i) => {
                self.outputs[i].enabled = true;
                i
            }
            None => {
                let mut o = Output::for_service(Service::ReplayBuffer, 6000);
                if let Some(rec) = self
                    .outputs
                    .iter()
                    .find(|r| r.service == Service::Recording)
                {
                    o.sink = rec.sink.clone();
                    o.encoder = rec.encoder.clone();
                    o.encoder.active = false;
                }
                if !matches!(o.sink, OutputSink::File { .. }) {
                    o.sink = OutputSink::File {
                        path: String::new(),
                    };
                }
                self.outputs.push(o);
                self.outputs.len() - 1
            }
        };
        // The Output page shows the draft: keep its unsaved edits.
        let added = self.outputs[index].clone();
        let shown = if self.draft_dirty {
            match self
                .outputs_draft
                .iter()
                .position(|o| o.service == Service::ReplayBuffer)
            {
                Some(i) => {
                    self.outputs_draft[i].enabled = true;
                    i
                }
                None => {
                    self.outputs_draft.push(added);
                    self.outputs_draft.len() - 1
                }
            }
        } else {
            self.outputs_draft = self.outputs.clone();
            index
        };
        if let Err(e) = self.persist_settings() {
            self.notify(format!("Couldn't write settings file: {e}"));
        }
        self.open_settings(SettingsPage::Output);
        self.expanded_output = Some(shown);
        self.notify("Replay Buffer added — pick its length here, then press Replay Buffer");
    }
}
