//! Top bar: brand, Studio / Settings / Help navigation, live timers,
//! profile chip and the main menu (import, panels, layouts).

use super::*;
use crate::ui::icons::Icon;
use crate::ui::theme::*;
use egui::{
    pos2, vec2, Align, Align2, Color32, Layout, Margin, PopupCloseBehavior, Rect, RichText, Sense,
    Stroke, Ui,
};

enum MenuAction {
    Import,
    TogglePanel(Panel),
    SaveLayout,
    LoadLayout(String),
    ResetLayout,
}

impl ObsNextApp {
    pub(super) fn top_bar(&mut self, ctx: &Context) {
        egui::TopBottomPanel::top("top_bar")
            .exact_height(58.0)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(Margin::symmetric(18, 0)),
            )
            .show(ctx, |ui| {
                let full = ui.max_rect();
                ui.painter().hline(
                    (full.left() - 18.0)..=(full.right() + 18.0),
                    full.bottom() - 0.5,
                    Stroke::new(1.0, BORDER),
                );

                ui.horizontal_centered(|ui| {
                    widgets::logo(ui, 28.0, BG);
                    ui.add_space(4.0);
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.label(RichText::new("OBS").font(font_sb(17.0)).color(TEXT));
                    ui.label(RichText::new("Next").font(font_sb(17.0)).color(ACCENT));
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.add_space(26.0);

                    for (view, icon, label) in [
                        (View::Studio, Icon::Home, "Studio"),
                        (View::Settings, Icon::Gear, "Settings"),
                        (View::Help, Icon::Help, "Help"),
                    ] {
                        if widgets::nav_tab(ui, icon, label, self.view == view).clicked() {
                            self.set_view(view);
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        self.main_menu(ui);
                        ui.add_space(10.0);
                        self.timers(ui);
                        ui.add_space(14.0);
                        self.profile_chip(ui);
                    });
                });
            });
    }

    fn timers(&mut self, ui: &mut Ui) {
        // Right-to-left: stream timer sits right of the REC badge.
        let stream_text = match self.stream_started {
            Some(t) => widgets::format_hms(t.elapsed()),
            None => "00:00:00".into(),
        };
        ui.label(
            RichText::new(stream_text)
                .font(egui::FontId::monospace(15.0))
                .color(if self.is_streaming() { TEXT } else { MUTED }),
        )
        .on_hover_text("Stream uptime");

        if let Some(t) = self.record_started {
            ui.add_space(10.0);
            let blink = (self.clock.elapsed().as_secs_f32() * 1.6).sin() > -0.3;
            widgets::pill(
                ui,
                &format!("REC {}", widgets::format_hms(t.elapsed())),
                TEXT,
                REC.linear_multiply(0.22),
                Some(if blink { REC } else { REC.linear_multiply(0.3) }),
            );
        }
    }

    fn profile_chip(&mut self, ui: &mut Ui) {
        let live = self.is_streaming();
        let (rect, resp) = ui.allocate_exact_size(vec2(178.0, 42.0), Sense::click());
        if ui.is_rect_visible(rect) {
            let p = ui.painter();
            if resp.hovered() {
                p.rect_filled(rect, 9.0, SURFACE);
            }
            let c = pos2(rect.left() + 22.0, rect.center().y);
            widgets::paint_gradient(p, Rect::from_center_size(c, vec2(32.0, 32.0)), VIOLET, BLUE);
            widgets::round_corners(
                p,
                Rect::from_center_size(c, vec2(32.0, 32.0)),
                16.0,
                if resp.hovered() { SURFACE } else { BG },
            );
            if live {
                p.circle_stroke(c, 17.5, Stroke::new(1.5, LIVE));
            }
            let initial: String = self
                .profile_name
                .chars()
                .next()
                .unwrap_or('?')
                .to_uppercase()
                .collect();
            p.text(
                c,
                Align2::CENTER_CENTER,
                initial,
                font_sb(14.0),
                Color32::WHITE,
            );

            let tx = rect.left() + 46.0;
            let name = widgets::elided(
                ui,
                &self.profile_name,
                font_sb(14.0),
                TEXT,
                rect.right() - tx - 24.0,
            );
            let p = ui.painter();
            p.galley(pos2(tx, rect.center().y - 17.0), name, TEXT);
            p.circle_filled(
                pos2(tx + 4.0, rect.center().y + 9.0),
                3.5,
                if live { LIVE } else { MUTED },
            );
            p.text(
                pos2(tx + 12.0, rect.center().y + 9.0),
                Align2::LEFT_CENTER,
                if live { "Live" } else { "Offline" },
                font(12.5),
                if live { TEXT_DIM } else { MUTED },
            );
            crate::ui::icons::paint(
                p,
                Rect::from_center_size(
                    pos2(rect.right() - 12.0, rect.center().y),
                    vec2(14.0, 14.0),
                ),
                Icon::ChevronDown,
                TEXT_DIM,
            );
        }

        let id = ui.make_persistent_id("profile_popup");
        let mut open_settings = false;
        widgets::popup_menu(
            ui,
            &resp,
            id,
            PopupCloseBehavior::CloseOnClickOutside,
            |ui| {
                widgets::menu_label(ui, "PROFILE");
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.profile_name)
                            .desired_width(widgets::MENU_WIDTH - 20.0),
                    );
                });
                ui.add_space(4.0);
                widgets::menu_separator(ui);
                if widgets::menu_item(ui, Some(Icon::Gear), "Output settings").clicked() {
                    open_settings = true;
                }
            },
        );
        if open_settings {
            widgets::close_popup(ui);
            self.open_settings(SettingsPage::Output);
        }
    }

    fn main_menu(&mut self, ui: &mut Ui) {
        let resp = widgets::icon_button(ui, Icon::MoreVertical, "Menu");
        let id = ui.make_persistent_id("main_menu");
        let panels: Vec<(Panel, bool)> = Panel::DOCKABLE
            .iter()
            .map(|p| (p.clone(), self.panel_open(p)))
            .collect();
        let layouts = self.available_layouts.clone();
        let mut action = None;

        widgets::popup_menu(
            ui,
            &resp,
            id,
            PopupCloseBehavior::CloseOnClickOutside,
            |ui| {
                if widgets::menu_item(ui, Some(Icon::Folder), "Import OBS scene collection…")
                    .clicked()
                {
                    action = Some(MenuAction::Import);
                }
                widgets::menu_separator(ui);
                widgets::menu_label(ui, "PANELS");
                for (panel, open) in &panels {
                    if widgets::menu_check(ui, *open, panel.title()).clicked() {
                        action = Some(MenuAction::TogglePanel(panel.clone()));
                    }
                }
                widgets::menu_separator(ui);
                widgets::menu_label(ui, "LAYOUTS");
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.layout_name_buf)
                            .hint_text("Layout name")
                            .desired_width(widgets::MENU_WIDTH - 84.0),
                    );
                    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if ui.button("Save").clicked() || enter {
                        action = Some(MenuAction::SaveLayout);
                    }
                });
                ui.add_space(2.0);
                for name in &layouts {
                    if widgets::menu_item(ui, Some(Icon::Layout), name).clicked() {
                        action = Some(MenuAction::LoadLayout(name.clone()));
                    }
                }
                if widgets::menu_item(ui, Some(Icon::Refresh), "Reset to default layout").clicked()
                {
                    action = Some(MenuAction::ResetLayout);
                }
            },
        );

        let Some(action) = action else { return };
        match action {
            MenuAction::Import => {
                widgets::close_popup(ui);
                self.show_import_dialog = true;
            }
            // Keep the menu open so several panels can be toggled in a row.
            MenuAction::TogglePanel(p) => {
                self.view = View::Studio;
                self.toggle_panel(p);
            }
            MenuAction::SaveLayout => {
                let name = sanitize_layout_name(&self.layout_name_buf);
                if name.is_empty() {
                    self.notify("Give the layout a name first");
                } else {
                    self.save_layout(&name);
                    self.layout_name_buf.clear();
                }
            }
            MenuAction::LoadLayout(name) => {
                widgets::close_popup(ui);
                self.view = View::Studio;
                self.apply_layout(&name);
            }
            MenuAction::ResetLayout => {
                widgets::close_popup(ui);
                self.view = View::Studio;
                self.dock_state = Some(Self::default_dock());
                self.notify("Layout reset");
            }
        }
    }
}

/// Keep layout names filesystem-safe.
fn sanitize_layout_name(raw: &str) -> String {
    raw.trim()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim()
        .to_string()
}
