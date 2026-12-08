//! Scenes panel: thumbnail cards, right-click actions and a pinned toolbar.

use super::*;
use crate::ui::icons::Icon;
use crate::ui::theme::*;
use egui::{pos2, vec2, Align, Color32, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui};

enum SceneAction {
    Select(usize),
    Activate(usize),
    Add,
    Duplicate(usize),
    MoveUp(usize),
    MoveDown(usize),
    Delete(usize),
    Rename(usize, String),
    /// Filters on the whole scene.
    Filters(usize),
}

impl ObsNextApp {
    pub(super) fn scenes_panel(&mut self, ui: &mut Ui) {
        let mut action = None;
        let count = self.compositor.scenes.len();

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "{count} scene{}",
                    if count == 1 { "" } else { "s" }
                ))
                .font(font(12.5))
                .color(MUTED),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::icon_button(ui, Icon::Plus, "Add scene").clicked() {
                    action = Some(SceneAction::Add);
                }
            });
        });
        ui.add_space(4.0);

        let footer_h = 46.0;
        let list_h = (ui.available_height() - footer_h).max(60.0);
        egui::ScrollArea::vertical()
            .id_salt("scenes_scroll")
            .max_height(list_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for i in 0..count {
                    self.scene_card(ui, i, &mut action);
                    ui.add_space(8.0);
                }
            });

        // Pinned toolbar.
        let line = ui.available_rect_before_wrap();
        ui.painter()
            .hline(line.x_range(), line.top(), Stroke::new(1.0, BORDER));
        ui.add_space(8.0);
        let sel = self.edit_scene_index();
        ui.horizontal(|ui| {
            let n = 4.0;
            let gap = ((ui.available_width() - n * 28.0) / (n - 1.0)).max(4.0);
            ui.spacing_mut().item_spacing.x = gap;
            if widgets::icon_button(ui, Icon::Plus, "Add scene").clicked() {
                action = Some(SceneAction::Add);
            }
            if widgets::icon_button(ui, Icon::Duplicate, "Duplicate scene").clicked() {
                if let Some(i) = sel {
                    action = Some(SceneAction::Duplicate(i));
                }
            }
            if widgets::icon_button(ui, Icon::ArrowDown, "Move scene down").clicked() {
                if let Some(i) = sel {
                    action = Some(SceneAction::MoveDown(i));
                }
            }
            if widgets::icon_button(ui, Icon::Trash, "Delete scene").clicked() {
                if let Some(i) = sel {
                    action = Some(SceneAction::Delete(i));
                }
            }
        });

        if let Some(a) = action {
            self.apply_scene_action(a);
        }
    }

    fn scene_card(&mut self, ui: &mut Ui, i: usize, action: &mut Option<SceneAction>) {
        let scene = &self.compositor.scenes[i];
        let name = scene.name.clone();
        let n_src = scene.items.len();
        let is_program = self.compositor.program_scene == Some(i);
        let is_preview = self.studio_mode && self.preview_scene == Some(i);
        let selected = if self.studio_mode {
            is_preview
        } else {
            is_program
        };

        let w = ui.available_width();
        let thumb_w = (w * 0.44).clamp(80.0, 150.0);
        let thumb_h = thumb_w * 9.0 / 16.0;
        let (rect, resp) = ui.allocate_exact_size(vec2(w, thumb_h + 16.0), Sense::click());

        if ui.is_rect_visible(rect) {
            let hovered = resp.hovered();
            let bg = if selected {
                SURFACE_HI
            } else if hovered {
                widgets::mix(SURFACE, SURFACE_HI, 0.5)
            } else {
                SURFACE
            };
            let p = ui.painter();
            p.rect(
                rect,
                12.0,
                bg,
                Stroke::new(
                    1.0,
                    if selected {
                        ACCENT.linear_multiply(0.5)
                    } else {
                        BORDER
                    },
                ),
                StrokeKind::Inside,
            );

            let thumb = Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(thumb_w, thumb_h));
            // A snapshot (every few seconds on screen, and as it leaves);
            // the live canvas only until the first one exists.
            let live = self.scene_thumbnail(&name).or_else(|| {
                if is_program {
                    self.canvas_texture(Canvas::Program)
                } else if is_preview {
                    self.canvas_texture(Canvas::Preview)
                } else {
                    None
                }
            });
            match live {
                Some(tex) => {
                    // Letterbox canvases that aren't 16:9 (vertical, ultrawide).
                    p.rect_filled(thumb, 7.0, Color32::BLACK);
                    let (cw, ch) = crate::core::video::canvas_f();
                    p.image(
                        tex,
                        widgets::fit_aspect(thumb, cw / ch),
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                None => {
                    // Not shown yet this session: nothing real to picture.
                    p.rect_filled(thumb, 7.0, SUNKEN);
                    p.text(
                        thumb.center(),
                        egui::Align2::CENTER_CENTER,
                        "Not shown yet",
                        font(10.5),
                        MUTED,
                    );
                }
            }
            widgets::round_corners(p, thumb, 7.0, bg);
            p.rect_stroke(
                thumb,
                7.0,
                Stroke::new(
                    if selected { 2.0 } else { 1.0 },
                    if selected { ACCENT } else { BORDER },
                ),
                StrokeKind::Outside,
            );

            let tx = thumb.right() + 12.0;
            let tw = rect.right() - tx - 10.0;
            if tw > 30.0 {
                let title = widgets::elided(ui, &name, font_sb(14.5), TEXT, tw);
                let sub = widgets::elided(
                    ui,
                    &format!(
                        "{} · {n_src} source{}",
                        crate::core::video::current().label(),
                        if n_src == 1 { "" } else { "s" }
                    ),
                    font(12.0),
                    MUTED,
                    tw,
                );
                let p = ui.painter();
                let cy = rect.center().y;
                p.galley(pos2(tx, cy - 20.0), title, TEXT);
                p.galley(pos2(tx, cy + 1.0), sub, MUTED);

                let badge = match (self.studio_mode, is_program, is_preview) {
                    (_, true, _) if self.is_streaming() => Some(("LIVE", REC)),
                    (true, true, _) => Some(("PROGRAM", REC)),
                    (true, false, true) => Some(("PREVIEW", LIVE)),
                    _ => None,
                };
                if let Some((text, color)) = badge {
                    if tw > 70.0 && rect.height() > 70.0 {
                        widgets::paint_pill(
                            p,
                            pos2(tx, cy + 22.0),
                            egui::Align2::LEFT_TOP,
                            text,
                            color,
                            color.linear_multiply(0.16),
                            Some(color),
                        );
                    }
                }
            }
        }

        if resp.double_clicked() {
            *action = Some(SceneAction::Activate(i));
        } else if resp.clicked() {
            *action = Some(SceneAction::Select(i));
        }

        let last = self.compositor.scenes.len().saturating_sub(1);
        let rename_buf = &mut self.rename_buf;
        resp.context_menu(|ui| {
            ui.set_min_width(220.0);
            ui.label(RichText::new("Rename").font(font(11.5)).color(MUTED));
            let edit = ui.add(
                egui::TextEdit::singleline(rename_buf)
                    .hint_text(name.as_str())
                    .desired_width(200.0),
            );
            let enter = edit.lost_focus() && ui.input(|inp| inp.key_pressed(egui::Key::Enter));
            if (ui.button("Apply name").clicked() || enter) && !rename_buf.trim().is_empty() {
                *action = Some(SceneAction::Rename(i, rename_buf.trim().to_string()));
                rename_buf.clear();
                ui.close_menu();
            }
            ui.separator();
            if ui.button("Filters…").clicked() {
                *action = Some(SceneAction::Filters(i));
                ui.close_menu();
            }
            if ui.button("Duplicate").clicked() {
                *action = Some(SceneAction::Duplicate(i));
                ui.close_menu();
            }
            if ui
                .add_enabled(i > 0, egui::Button::new("Move up"))
                .clicked()
            {
                *action = Some(SceneAction::MoveUp(i));
                ui.close_menu();
            }
            if ui
                .add_enabled(i < last, egui::Button::new("Move down"))
                .clicked()
            {
                *action = Some(SceneAction::MoveDown(i));
                ui.close_menu();
            }
            ui.separator();
            if ui
                .button(RichText::new("Delete scene").color(REC))
                .clicked()
            {
                *action = Some(SceneAction::Delete(i));
                ui.close_menu();
            }
        });
    }

    fn apply_scene_action(&mut self, action: SceneAction) {
        let len = self.compositor.scenes.len();
        match action {
            SceneAction::Select(i) => {
                if self.studio_mode {
                    self.preview_scene = Some(i);
                } else {
                    self.compositor.set_program(i);
                }
                self.selected_source = None;
            }
            SceneAction::Activate(i) => {
                self.compositor.set_program(i);
                if self.studio_mode {
                    self.preview_scene = Some(i);
                }
                self.selected_source = None;
            }
            SceneAction::Add => {
                let name = self.unique_scene_name("Scene");
                self.compositor.add_scene(Scene::new(name));
                let new = self.compositor.scenes.len() - 1;
                self.apply_scene_action(SceneAction::Select(new));
            }
            SceneAction::Duplicate(i) if i < len => {
                let base = format!("{} copy", self.compositor.scenes[i].name);
                let name = self.unique_scene_name(&base);
                let copy = self.compositor.scenes[i].duplicate(name);
                self.compositor.insert_scene(i + 1, copy);
                if let Some(p) = self.preview_scene {
                    if p > i {
                        self.preview_scene = Some(p + 1);
                    }
                }
            }
            SceneAction::Filters(i) if i < len => {
                let key = format!("scene:{}", self.compositor.scenes[i].name);
                self.props_window = Some(super::properties::PropsWindow::container(key));
            }
            SceneAction::MoveUp(i) if i > 0 && i < len => self.swap_scenes(i, i - 1),
            SceneAction::MoveDown(i) if i + 1 < len => self.swap_scenes(i, i + 1),
            SceneAction::Delete(i) if i < len => {
                if len <= 1 {
                    self.notify("Keep at least one scene");
                } else {
                    let name = self.compositor.scenes[i].name.clone();
                    self.remove_scene(i);
                    self.notify(format!("Deleted \"{name}\""));
                }
            }
            SceneAction::Rename(i, new_name) if i < len => {
                let old = std::mem::replace(&mut self.compositor.scenes[i].name, new_name.clone());
                // Scenes shown inside other scenes follow the rename.
                self.compositor.rename_scene_refs(&old, &new_name);
            }
            _ => {}
        }
    }
}
