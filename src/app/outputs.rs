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
                    let enabled = &mut o.enabled;
                    // Child UI: doesn't move the cursor, so rows keep their spacing.
                    let mut cell_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(switch_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    widgets::toggle_switch(&mut cell_ui, enabled)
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
            w,
        )
        .clicked()
        {
            self.toggle_recording();
        }
        ui.add_space(4.0);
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
        for o in &self.outputs {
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
}
