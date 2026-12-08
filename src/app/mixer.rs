//! Audio mixer: vertical channel strips with real, post-fader level meters
//! (fed by `core::audio` from WASAPI input / loopback devices), a draggable
//! fader, peak hold, dB readout, device picker and mute.

use super::*;
use crate::core::audio::{db_to_lin, list_devices, AudioDevice, MeterStatus};
use crate::ui::icons::{self, Icon};
use crate::ui::theme::*;
use egui::{
    pos2, vec2, Align, Align2, Color32, CursorIcon, Layout, PopupCloseBehavior, Rect, RichText,
    Sense, Stroke, StrokeKind, Ui, UiBuilder,
};

const MIN_DB: f32 = -60.0;
/// Narrowest a channel strip gets before the mixer scrolls sideways.
const MIN_STRIP_W: f32 = 96.0;
/// Space kept below the strips for the horizontal scroll bar.
const SCROLLBAR_ROOM: f32 = 10.0;

enum StripAction {
    Remove(usize),
    /// Open the channel's audio filters.
    Filters(usize),
}

impl ObsNextApp {
    pub(super) fn mixer_panel(&mut self, ui: &mut Ui) {
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        // Channels in use (a hidden plugin source's channel isn't listed).
        let n = self.mixer.sources.iter().filter(|s| s.active).count();
        let mut add: Option<AudioDevice> = None;
        let mut refresh_devices = false;
        let devices = self.audio_devices.clone();

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{n} channel{}", if n == 1 { "" } else { "s" }))
                    .font(font(12.5))
                    .color(MUTED),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let resp = widgets::icon_button(ui, Icon::Plus, "Add audio channel");
                let id = ui.make_persistent_id("mixer_add");
                widgets::popup_menu(ui, &resp, id, PopupCloseBehavior::CloseOnClick, |ui| {
                    widgets::menu_label(ui, "ADD CHANNEL");
                    for (dev, icon) in [
                        (AudioDevice::DefaultInput, Icon::Mic),
                        (AudioDevice::DefaultOutput, Icon::Speaker),
                    ] {
                        if widgets::menu_item(ui, Some(icon), &dev.label()).clicked() {
                            add = Some(dev);
                        }
                    }
                    if !devices.is_empty() {
                        widgets::menu_separator(ui);
                        widgets::menu_label(ui, "DEVICES");
                        for dev in &devices {
                            let icon = if dev.is_output() {
                                Icon::Speaker
                            } else {
                                Icon::Mic
                            };
                            if widgets::menu_item(ui, Some(icon), &dev.label()).clicked() {
                                add = Some(dev.clone());
                            }
                        }
                    }
                    widgets::menu_separator(ui);
                    if widgets::menu_item(ui, Some(Icon::Refresh), "Refresh device list").clicked()
                    {
                        refresh_devices = true;
                    }
                });
            });
        });
        ui.add_space(6.0);

        let area = ui.available_rect_before_wrap();
        ui.allocate_rect(area, Sense::hover());
        let mut action = None;
        let mut changed = false;
        if n == 0 {
            ui.painter().text(
                area.center(),
                Align2::CENTER_CENTER,
                "No audio channels",
                font(13.5),
                MUTED,
            );
        } else {
            // Strips share the width, but never get narrower than
            // `MIN_STRIP_W`: past that the mixer scrolls sideways.
            let strip_w = (area.width() / n as f32).max(MIN_STRIP_W);
            let content_w = strip_w * n as f32;
            let sources = &mut self.mixer.sources;
            let mut draw = |ui: &mut Ui, area: Rect| {
                let mut slot = 0;
                for (i, src) in sources.iter_mut().enumerate() {
                    if !src.active {
                        src.sync_gain(); // stays silent
                        continue;
                    }
                    let strip = Rect::from_min_size(
                        pos2(area.left() + slot as f32 * strip_w, area.top()),
                        vec2(strip_w, area.height()),
                    );
                    slot += 1;
                    let levels = src.update_meter(dt);
                    channel_strip(
                        ui,
                        strip,
                        i,
                        src,
                        levels,
                        &devices,
                        &mut action,
                        &mut changed,
                    );
                }
            };
            if content_w <= area.width() + 0.5 {
                draw(ui, area);
            } else {
                let mut child = ui.new_child(UiBuilder::new().max_rect(area));
                egui::ScrollArea::horizontal()
                    .id_salt("mixer_scroll")
                    .auto_shrink([false, false])
                    // Dragging is for the faders, not for scrolling.
                    .drag_to_scroll(false)
                    .show(&mut child, |ui| {
                        // Room for the scroll bar under the mute buttons.
                        let h = (ui.available_height() - SCROLLBAR_ROOM).max(0.0);
                        let (rect, _) = ui.allocate_exact_size(vec2(content_w, h), Sense::hover());
                        draw(ui, rect);
                    });
            }
        }

        if refresh_devices {
            self.audio_devices = list_devices();
            self.notify(format!("Found {} audio devices", self.audio_devices.len()));
        }
        if let Some(device) = add {
            let base = match &device {
                AudioDevice::DefaultInput => "Mic/Aux".to_string(),
                AudioDevice::DefaultOutput => "Desktop Audio".to_string(),
                other => other.label(),
            };
            let name = unique_name(&base, self.mixer.sources.iter().map(|s| s.name.as_str()));
            self.mixer.sources.push(AudioSource::new(name, device, 0.0));
            changed = true;
        }
        if let Some(StripAction::Filters(i)) = action {
            if let Some(src) = self.mixer.sources.get(i) {
                self.props_window = Some(super::properties::PropsWindow::container(format!(
                    "audio:{}",
                    src.name
                )));
            }
        }
        if let Some(StripAction::Remove(i)) = action {
            if i < self.mixer.sources.len() {
                let removed = self.mixer.sources.remove(i);
                self.notify(format!("Removed \"{}\"", removed.name));
                changed = true;
            }
        }
        if changed {
            self.mixer_dirty = true;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn channel_strip(
    ui: &Ui,
    r: Rect,
    i: usize,
    src: &mut AudioSource,
    levels: [f32; 2],
    devices: &[AudioDevice],
    action: &mut Option<StripAction>,
    changed: &mut bool,
) {
    let painter = ui.painter().clone();
    let inner = r.shrink2(vec2(8.0, 0.0));
    if i > 0 {
        painter.vline(r.left(), r.y_range(), Stroke::new(1.0, BORDER));
    }

    // Header: name + settings.
    let name = widgets::elided(ui, &src.name, font_sb(13.0), TEXT, inner.width());
    painter.galley(inner.left_top(), name, TEXT);
    // Device line (replaces the static "dB" caption): live dot + device name.
    let status = src.meter_status();
    let (dot, dev_color, tip) = match &status {
        MeterStatus::Running => (LIVE, TEXT_DIM, src.device.label()),
        MeterStatus::Starting => (WARN, MUTED, "Connecting…".to_string()),
        MeterStatus::Idle => (
            BORDER_HI,
            MUTED,
            "Pick a device in the channel options".to_string(),
        ),
        MeterStatus::Error(e) => (REC, REC, e.clone()),
    };
    let dev_y = inner.top() + 34.0;
    painter.circle_filled(pos2(inner.left() + 3.5, dev_y), 3.5, dot);
    let dev_text = match &status {
        MeterStatus::Error(_) => "Device error".to_string(),
        _ => src.device.label(),
    };
    let dev_galley = widgets::elided(ui, &dev_text, font(11.5), dev_color, inner.width() - 44.0);
    let dev_rect = Rect::from_min_size(
        pos2(inner.left() + 11.0, dev_y - dev_galley.size().y / 2.0),
        dev_galley.size(),
    );
    painter.galley(dev_rect.min, dev_galley, dev_color);
    ui.interact(dev_rect, ui.id().with(("mix_dev", i)), Sense::hover())
        .on_hover_text(tip);
    let gear_rect = Rect::from_center_size(
        pos2(inner.right() - 12.0, inner.top() + 34.0),
        vec2(26.0, 26.0),
    );
    let gear = widgets::icon_hit(
        ui,
        gear_rect,
        ui.id().with(("mix_gear", i)),
        Icon::Gear,
        TEXT_DIM,
        "Channel options",
    );
    let menu_id = ui.make_persistent_id(("mix_gear_popup", i));
    widgets::popup_menu(ui, &gear, menu_id, PopupCloseBehavior::CloseOnClick, |ui| {
        if widgets::menu_check(ui, src.muted, "Mute").clicked() {
            src.muted = !src.muted;
            *changed = true;
        }
        // Hear it in your headphones. Not for desktop audio (it would echo).
        if !src.device.is_output()
            && widgets::menu_check(ui, src.monitor, "Monitor (hear in headphones)").clicked()
        {
            src.monitor = !src.monitor;
            *changed = true;
        }
        if widgets::menu_item(ui, Some(Icon::Refresh), "Reset to 0 dB").clicked() {
            src.volume = 1.0;
            *changed = true;
        }
        // Noise suppression, gate, compressor… (OBS's audio filters, run in
        // the plugin host). Plugin sources have their own filters.
        let n = src.filters.len();
        let label = match (n, src.sync_ms) {
            (0, 0) => "Filters & sync offset…".to_string(),
            (0, ms) => format!("Filters & sync offset ({ms} ms)…"),
            (n, _) => format!("Filters ({n}) & sync offset…"),
        };
        if !matches!(src.device, AudioDevice::Plugin(_))
            && widgets::menu_item(ui, Some(Icon::Sliders), &label).clicked()
        {
            *action = Some(StripAction::Filters(i));
        }
        widgets::menu_separator(ui);
        widgets::menu_label(ui, "DEVICE");
        let mut pick = None;
        for dev in [AudioDevice::DefaultInput, AudioDevice::DefaultOutput]
            .into_iter()
            .chain(devices.iter().cloned())
            .chain(std::iter::once(AudioDevice::None))
        {
            if widgets::menu_check(ui, src.device == dev, &dev.label()).clicked() {
                pick = Some(dev);
            }
        }
        if let Some(dev) = pick {
            src.set_device(dev);
            *changed = true;
        }
        if widgets::menu_item(ui, Some(Icon::Refresh), "Reconnect").clicked() {
            src.restart_meter();
        }
        widgets::menu_separator(ui);
        if widgets::menu_item_colored(ui, Some(Icon::Trash), "Remove channel", REC).clicked() {
            *action = Some(StripAction::Remove(i));
        }
    });

    let meter_top = inner.top() + 58.0;
    let meter_bot = inner.bottom() - 70.0;
    let gain_db = src.volume_db();

    if meter_bot - meter_top > 40.0 {
        let span = meter_bot - meter_top;
        let y_for = |db: f32| meter_bot - ((db.clamp(MIN_DB, 0.0) - MIN_DB) / -MIN_DB) * span;

        let bar_w = 7.0;
        let bars_w = bar_w * 2.0 + 3.0;
        let scale_w = 28.0;
        let group_w = bars_w + 8.0 + scale_w;
        let gx = inner.center().x - group_w / 2.0;

        for (k, level) in levels.iter().copied().enumerate() {
            let x0 = gx + k as f32 * (bar_w + 3.0);
            let bar = Rect::from_min_max(pos2(x0, meter_top), pos2(x0 + bar_w, meter_bot));
            painter.rect_filled(bar, 2.0, SUNKEN);
            for (lo, hi, color) in [(MIN_DB, -20.0, LIVE), (-20.0, -9.0, WARN), (-9.0, 0.0, REC)] {
                let zone =
                    Rect::from_min_max(pos2(bar.left(), y_for(hi)), pos2(bar.right(), y_for(lo)));
                painter.rect_filled(zone, 0.0, color.linear_multiply(0.10));
                if level > lo {
                    let lit = Rect::from_min_max(
                        pos2(bar.left(), y_for(level.min(hi))),
                        pos2(bar.right(), y_for(lo)),
                    );
                    painter.rect_filled(lit, 0.0, color);
                }
            }
            // Segment gaps.
            let mut y = meter_top + 3.0;
            while y < meter_bot {
                painter.hline(bar.x_range(), y, Stroke::new(1.0, PANEL));
                y += 4.0;
            }
        }

        // Peak hold tick across both bars.
        if src.hold_db > MIN_DB {
            let y = y_for(src.hold_db);
            let color = if src.hold_db > -9.0 {
                REC
            } else if src.hold_db > -20.0 {
                WARN
            } else {
                LIVE
            };
            painter.hline(gx..=gx + bars_w, y, Stroke::new(2.0, color));
        }

        // Scale.
        let sx = gx + bars_w + 6.0;
        for db in [0, -10, -20, -30, -40, -50, -60] {
            let y = y_for(db as f32);
            painter.hline(sx..=sx + 4.0, y, Stroke::new(1.0, BORDER_HI));
            painter.text(
                pos2(sx + 8.0, y),
                Align2::LEFT_CENTER,
                db.to_string(),
                font(10.5),
                MUTED,
            );
        }

        // Fader.
        let fader_area = Rect::from_min_max(
            pos2(gx - 12.0, meter_top - 8.0),
            pos2(gx + bars_w + 12.0, meter_bot + 8.0),
        );
        let resp = ui
            .interact(
                fader_area,
                ui.id().with(("fader", i)),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(CursorIcon::ResizeVertical);
        if resp.double_clicked() {
            src.volume = 1.0;
            *changed = true;
        } else if resp.dragged() || resp.clicked() {
            *changed |= resp.clicked();
            if let Some(pos) = resp.interact_pointer_pos() {
                let frac = ((meter_bot - pos.y) / span).clamp(0.0, 1.0);
                src.volume = if frac <= 0.0 {
                    0.0
                } else {
                    db_to_lin(MIN_DB + frac * -MIN_DB)
                };
            }
        }
        if resp.drag_stopped() {
            *changed = true;
        }
        let knob_y = y_for(src.volume_db());
        let knob =
            Rect::from_center_size(pos2(gx + bars_w / 2.0, knob_y), vec2(bars_w + 18.0, 12.0));
        let knob_fill = if resp.dragged() || resp.hovered() {
            Color32::WHITE
        } else {
            Color32::from_rgb(206, 214, 226)
        };
        painter.rect(
            knob,
            3.0,
            knob_fill,
            Stroke::new(1.0, Color32::from_black_alpha(120)),
            StrokeKind::Outside,
        );
        painter.hline(
            (knob.left() + 4.0)..=(knob.right() - 4.0),
            knob.center().y,
            Stroke::new(1.5, SUNKEN),
        );
    }

    // Readout + mute.
    let readout = if src.muted {
        "Muted".to_string()
    } else if gain_db.is_finite() {
        format!("{gain_db:.1} dB")
    } else {
        "-inf dB".to_string()
    };
    painter.text(
        pos2(inner.center().x, inner.bottom() - 54.0),
        Align2::CENTER_CENTER,
        readout,
        font_sb(13.0),
        if src.muted { REC } else { TEXT_DIM },
    );

    let btn = Rect::from_center_size(
        pos2(inner.center().x, inner.bottom() - 20.0),
        vec2(inner.width().min(60.0), 32.0),
    );
    let resp = ui.interact(btn, ui.id().with(("mute", i)), Sense::click());
    let (bg, stroke, fg) = if src.muted {
        (REC.linear_multiply(0.18), REC.linear_multiply(0.7), REC)
    } else if resp.hovered() {
        (SURFACE_HI, BORDER_HI, TEXT)
    } else {
        (SURFACE, BORDER, TEXT_DIM)
    };
    painter.rect(btn, 8.0, bg, Stroke::new(1.0, stroke), StrokeKind::Inside);
    let is_mic = src.name.to_lowercase().contains("mic");
    let icon = match (is_mic, src.muted) {
        (true, false) => Icon::Mic,
        (true, true) => Icon::MicMuted,
        (false, false) => Icon::Speaker,
        (false, true) => Icon::SpeakerMuted,
    };
    icons::paint(
        &painter,
        Rect::from_center_size(btn.center(), vec2(17.0, 17.0)),
        icon,
        fg,
    );
    if resp
        .on_hover_text(if src.muted { "Unmute" } else { "Mute" })
        .clicked()
    {
        src.muted = !src.muted;
        *changed = true;
    }
}
