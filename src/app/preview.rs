//! Preview panel: program canvas (or Preview | Program in studio mode),
//! canvas overlays and the control bar underneath.

use super::*;
use crate::ui::icons::{self, Icon};
use crate::ui::theme::*;
use crate::ui::widgets::Tone;
use egui::{
    pos2, vec2, Align, Align2, Color32, Layout, PopupCloseBehavior, Rect, Sense, Stroke,
    StrokeKind, Ui,
};

enum BarAction {
    Stream,
    Record,
    Studio,
    VirtualCam,
    SafeAreas,
    Import,
    Settings(SettingsPage),
    Help,
}

impl ObsNextApp {
    /// Pull the newest captured frame into an egui texture (~5 fps, downscaled).
    pub(super) fn refresh_preview_texture(&mut self, ctx: &Context) {
        let now = Instant::now();
        if now.duration_since(self.last_texture_update) < Duration::from_millis(200) {
            return;
        }
        let Some(scene) = self.compositor.current_scene() else {
            return;
        };
        // Program scene has no live capture: drop the stale frame so the canvas
        // shows the placeholder instead of the previous scene's image.
        let Some(item) = scene
            .items
            .iter()
            .find(|i| i.visible && i.source.active && i.source.latest_pixels.is_some())
        else {
            self.preview_texture = None;
            self.last_texture_seq = 0;
            return;
        };
        let Some(pixels) = &item.source.latest_pixels else {
            self.preview_texture = None;
            self.last_texture_seq = 0;
            return;
        };
        let Ok(frame) = pixels.try_lock() else { return };
        // Nothing new since the last upload: skip the conversion entirely.
        if frame.seq == self.last_texture_seq {
            return;
        }
        let src_w = frame.width as usize;
        let src_h = frame.height as usize;
        let buf = &frame.data;
        if src_w == 0 || src_h == 0 || buf.len() < src_w * src_h * 4 {
            return;
        }
        let max_w = 960usize;
        let scale = if src_w > max_w {
            src_w as f32 / max_w as f32
        } else {
            1.0
        };
        let dst_w = ((src_w as f32 / scale) as usize).max(1);
        let dst_h = ((src_h as f32 / scale) as usize).max(1);
        let mut rgba = Vec::with_capacity(dst_w * dst_h * 4);
        for y in 0..dst_h {
            let sy = ((y as f32 * scale) as usize).min(src_h - 1);
            let row = sy * src_w;
            for x in 0..dst_w {
                let sx = ((x as f32 * scale) as usize).min(src_w - 1);
                let i = (row + sx) * 4;
                // BGRA → RGBA, force opaque.
                rgba.extend_from_slice(&[buf[i + 2], buf[i + 1], buf[i], 255]);
            }
        }
        let seq = frame.seq;
        drop(frame);

        let image = egui::ColorImage::from_rgba_unmultiplied([dst_w, dst_h], &rgba);
        // Reuse the GPU texture instead of allocating a new one every update.
        match &mut self.preview_texture {
            Some(tex) => tex.set(image, egui::TextureOptions::LINEAR),
            None => {
                self.preview_texture =
                    Some(ctx.load_texture("preview", image, egui::TextureOptions::LINEAR))
            }
        }
        self.last_texture_update = now;
        self.last_texture_seq = seq;
    }

    pub(super) fn preview_panel(&mut self, ui: &mut Ui) {
        let full = ui.available_rect_before_wrap();
        let bar_h = 48.0;
        let canvas_area = Rect::from_min_max(
            full.min,
            pos2(
                full.max.x,
                (full.max.y - bar_h - 14.0).max(full.min.y + 80.0),
            ),
        );
        ui.allocate_rect(canvas_area, Sense::hover());

        if self.studio_mode {
            self.studio_canvases(ui, canvas_area);
        } else {
            self.program_canvas(ui, canvas_area);
        }

        ui.add_space(14.0);
        self.control_bar(ui, bar_h);
    }

    fn scene_name(&self, index: Option<usize>) -> String {
        index
            .and_then(|i| self.compositor.scenes.get(i))
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "No scene".into())
    }

    fn program_canvas(&mut self, ui: &mut Ui, area: Rect) {
        let rect = widgets::fit_aspect(area, 16.0 / 9.0);
        let name = self.scene_name(self.compositor.program_scene);
        self.paint_canvas(ui, rect, true, &name);

        let p = ui.painter();
        // Top-left: scene + live state.
        let mut x = rect.left() + 14.0;
        if self.is_streaming() {
            let r = widgets::paint_pill(
                p,
                pos2(x, rect.top() + 14.0),
                Align2::LEFT_TOP,
                "LIVE",
                Color32::WHITE,
                REC,
                Some(Color32::WHITE),
            );
            x = r.right() + 8.0;
        }
        widgets::paint_pill(
            p,
            pos2(x, rect.top() + 14.0),
            Align2::LEFT_TOP,
            &name,
            TEXT,
            Color32::from_black_alpha(170),
            None,
        );
        // Bottom-right: aspect.
        widgets::paint_pill(
            p,
            pos2(rect.right() - 14.0, rect.bottom() - 14.0),
            Align2::RIGHT_BOTTOM,
            "16:9 · 1080p60",
            TEXT,
            Color32::from_black_alpha(170),
            None,
        );

        self.canvas_options_chip(ui, rect);
    }

    /// "Preview ▾" chip in the canvas corner with view options.
    fn canvas_options_chip(&mut self, ui: &mut Ui, canvas: Rect) {
        let chip = Rect::from_min_size(
            pos2(canvas.right() - 124.0, canvas.top() + 12.0),
            vec2(110.0, 30.0),
        );
        let resp = ui.interact(chip, ui.id().with("canvas_opts"), Sense::click());
        let p = ui.painter();
        p.rect(
            chip,
            8.0,
            if resp.hovered() {
                Color32::from_black_alpha(220)
            } else {
                Color32::from_black_alpha(170)
            },
            Stroke::new(1.0, BORDER_HI),
            StrokeKind::Inside,
        );
        p.text(
            pos2(chip.left() + 14.0, chip.center().y),
            Align2::LEFT_CENTER,
            "Preview",
            font(13.5),
            TEXT,
        );
        icons::paint(
            p,
            Rect::from_center_size(pos2(chip.right() - 18.0, chip.center().y), vec2(13.0, 13.0)),
            Icon::ChevronDown,
            TEXT,
        );
        let id = ui.make_persistent_id("canvas_opts_popup");
        let show_safe = &mut self.show_safe_areas;
        widgets::popup_menu(ui, &resp, id, PopupCloseBehavior::CloseOnClick, |ui| {
            if widgets::menu_check(ui, *show_safe, "Safe areas & center guide").clicked() {
                *show_safe = !*show_safe;
            }
        });
    }

    fn studio_canvases(&mut self, ui: &mut Ui, area: Rect) {
        let gap = 96.0;
        let label_h = 30.0;
        let half_w = (area.width() - gap) / 2.0;
        let left_area = Rect::from_min_size(
            pos2(area.left(), area.top() + label_h),
            vec2(half_w, area.height() - label_h),
        );
        let right_area = Rect::from_min_size(
            pos2(area.right() - half_w, area.top() + label_h),
            vec2(half_w, area.height() - label_h),
        );
        let left = widgets::fit_aspect(left_area, 16.0 / 9.0);
        let right = widgets::fit_aspect(right_area, 16.0 / 9.0);

        let preview_name = self.scene_name(self.preview_scene);
        let program_name = self.scene_name(self.compositor.program_scene);
        let same = self.preview_scene == self.compositor.program_scene;
        self.paint_canvas(ui, left, same, &preview_name);
        self.paint_canvas(ui, right, true, &program_name);

        let p = ui.painter();
        p.rect_stroke(
            left,
            8.0,
            Stroke::new(2.0, LIVE.linear_multiply(0.8)),
            StrokeKind::Outside,
        );
        p.rect_stroke(
            right,
            8.0,
            Stroke::new(2.0, REC.linear_multiply(0.8)),
            StrokeKind::Outside,
        );
        for (r, tag, color, name) in [
            (left, "PREVIEW", LIVE, &preview_name),
            (right, "PROGRAM", REC, &program_name),
        ] {
            let y = r.top() - 16.0;
            p.circle_filled(pos2(r.left() + 5.0, y), 4.0, color);
            p.text(
                pos2(r.left() + 16.0, y),
                Align2::LEFT_CENTER,
                tag,
                font_sb(12.0),
                color,
            );
            p.text(
                pos2(r.left() + 84.0, y),
                Align2::LEFT_CENTER,
                name,
                font(13.0),
                TEXT_DIM,
            );
        }

        // Transition button between the two canvases.
        let btn = Rect::from_center_size(pos2(area.center().x, left.center().y), vec2(72.0, 64.0));
        let resp = ui.interact(btn, ui.id().with("transition_btn"), Sense::click());
        let enabled = !same;
        let p = ui.painter();
        let (bg, fg) = match (enabled, resp.hovered()) {
            (false, _) => (SURFACE, MUTED),
            (true, true) => (
                crate::ui::widgets::mix(ACCENT, Color32::WHITE, 0.18),
                ON_ACCENT,
            ),
            (true, false) => (ACCENT, ON_ACCENT),
        };
        p.rect(
            btn,
            12.0,
            bg,
            Stroke::new(
                1.0,
                if enabled {
                    Color32::TRANSPARENT
                } else {
                    BORDER
                },
            ),
            StrokeKind::Inside,
        );
        icons::paint(
            p,
            Rect::from_center_size(btn.center() - vec2(0.0, 9.0), vec2(20.0, 20.0)),
            Icon::Transition,
            fg,
        );
        p.text(
            btn.center() + vec2(0.0, 14.0),
            Align2::CENTER_CENTER,
            "Cut",
            font_sb(12.5),
            fg,
        );
        if enabled && resp.on_hover_text("Send preview to program").clicked() {
            self.transition();
        }
    }

    /// Video canvas. `program` canvases show the live capture when available.
    fn paint_canvas(&self, ui: &Ui, rect: Rect, program: bool, scene_name: &str) {
        let p = ui.painter();
        p.rect_filled(rect, 10.0, SUNKEN);
        let texture = if program {
            self.preview_texture.as_ref()
        } else {
            None
        };
        match texture {
            Some(tex) => {
                let aspect = tex.size()[0] as f32 / tex.size()[1].max(1) as f32;
                let img = widgets::fit_aspect(rect, aspect);
                p.image(
                    tex.id(),
                    img,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                widgets::round_corners(p, rect, 10.0, PANEL);
            }
            None if program => {
                widgets::paint_gradient(
                    p,
                    rect,
                    Color32::from_rgb(14, 22, 38),
                    Color32::from_rgb(22, 14, 40),
                );
                widgets::round_corners(p, rect, 10.0, PANEL);
                let c = rect.center();
                icons::paint(
                    p,
                    Rect::from_center_size(c - vec2(0.0, 26.0), vec2(40.0, 40.0)),
                    Icon::Monitor,
                    MUTED,
                );
                p.text(
                    c + vec2(0.0, 14.0),
                    Align2::CENTER_CENTER,
                    "No active capture",
                    font_sb(16.0),
                    TEXT_DIM,
                );
                p.text(
                    c + vec2(0.0, 38.0),
                    Align2::CENTER_CENTER,
                    "Add a Display Capture source to see it here",
                    font(13.0),
                    MUTED,
                );
            }
            None => {
                widgets::paint_scene_art(p, rect, scene_name);
                widgets::round_corners(p, rect, 10.0, PANEL);
            }
        }
        p.rect_stroke(rect, 10.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);

        if self.show_safe_areas {
            let guide = Stroke::new(1.0, Color32::from_white_alpha(70));
            p.rect_stroke(
                rect.shrink2(rect.size() * 0.05),
                0.0,
                guide,
                StrokeKind::Middle,
            );
            p.rect_stroke(
                rect.shrink2(rect.size() * 0.10),
                0.0,
                guide,
                StrokeKind::Middle,
            );
            let c = rect.center();
            let cross = Stroke::new(1.5, ACCENT.linear_multiply(0.8));
            p.line_segment([c - vec2(14.0, 0.0), c + vec2(14.0, 0.0)], cross);
            p.line_segment([c - vec2(0.0, 14.0), c + vec2(0.0, 14.0)], cross);
        }
    }

    fn control_bar(&mut self, ui: &mut Ui, h: f32) {
        let mut action = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let compact = ui.available_width() < 900.0;
            let label = |full: &'static str| if compact { "" } else { full };

            let streaming = self.is_streaming();
            let r = widgets::action_button(
                ui,
                Some(if streaming {
                    Icon::Stop
                } else {
                    Icon::Broadcast
                }),
                None,
                label(if streaming {
                    "Stop Streaming"
                } else {
                    "Start Streaming"
                }),
                if streaming {
                    Tone::Danger
                } else {
                    Tone::Primary
                },
                h,
            );
            if r.on_hover_text(if streaming {
                "Stop all live outputs"
            } else {
                "Go live on every enabled output"
            })
            .clicked()
            {
                action = Some(BarAction::Stream);
            }

            let recording = self.record_started.is_some();
            let r = widgets::action_button(
                ui,
                Some(if recording { Icon::Stop } else { Icon::Record }),
                Some(REC),
                label(if recording {
                    "Stop Recording"
                } else {
                    "Start Recording"
                }),
                if recording {
                    Tone::Toggled
                } else {
                    Tone::Secondary
                },
                h,
            );
            if r.clicked() {
                action = Some(BarAction::Record);
            }

            let r = widgets::action_button(
                ui,
                Some(Icon::Layout),
                None,
                label("Studio Mode"),
                if self.studio_mode {
                    Tone::Toggled
                } else {
                    Tone::Secondary
                },
                h,
            );
            if r.clicked() {
                action = Some(BarAction::Studio);
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let more =
                    widgets::action_button(ui, Some(Icon::More), None, "", Tone::Secondary, h);
                let id = ui.make_persistent_id("bar_more");
                widgets::popup_menu(ui, &more, id, PopupCloseBehavior::CloseOnClick, |ui| {
                    if widgets::menu_item(ui, Some(Icon::Gear), "Output settings").clicked() {
                        action = Some(BarAction::Settings(SettingsPage::Output));
                    }
                    if widgets::menu_item(ui, Some(Icon::Sliders), "All settings").clicked() {
                        action = Some(BarAction::Settings(SettingsPage::General));
                    }
                    if widgets::menu_item(ui, Some(Icon::Help), "Help").clicked() {
                        action = Some(BarAction::Help);
                    }
                });

                let tools = widgets::action_button(
                    ui,
                    Some(Icon::Sliders),
                    None,
                    label("Tools"),
                    Tone::Secondary,
                    h,
                );
                let id = ui.make_persistent_id("bar_tools");
                let safe = self.show_safe_areas;
                widgets::popup_menu(ui, &tools, id, PopupCloseBehavior::CloseOnClick, |ui| {
                    if widgets::menu_check(ui, safe, "Safe areas & center guide").clicked() {
                        action = Some(BarAction::SafeAreas);
                    }
                    if widgets::menu_item(ui, Some(Icon::Folder), "Import OBS scene collection…")
                        .clicked()
                    {
                        action = Some(BarAction::Import);
                    }
                });

                let r = widgets::action_button(
                    ui,
                    Some(Icon::Camera),
                    None,
                    label("Virtual Camera"),
                    if self.virtual_cam {
                        Tone::Toggled
                    } else {
                        Tone::Secondary
                    },
                    h,
                );
                if r.clicked() {
                    action = Some(BarAction::VirtualCam);
                }
            });
        });

        match action {
            Some(BarAction::Stream) => self.toggle_streaming(),
            Some(BarAction::Record) => self.toggle_recording(),
            Some(BarAction::Studio) => self.set_studio_mode(!self.studio_mode),
            Some(BarAction::VirtualCam) => {
                self.virtual_cam = !self.virtual_cam;
                self.notify(if self.virtual_cam {
                    "Virtual camera started"
                } else {
                    "Virtual camera stopped"
                });
            }
            Some(BarAction::SafeAreas) => self.show_safe_areas = !self.show_safe_areas,
            Some(BarAction::Import) => self.show_import_dialog = true,
            Some(BarAction::Settings(page)) => self.open_settings(page),
            Some(BarAction::Help) => self.set_view(View::Help),
            None => {}
        }
    }
}
