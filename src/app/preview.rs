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

        // A vertical scene picked: the vertical canvas, to edit it.
        if !self.vertical_main_canvas(ui, canvas_area) {
            if self.studio_mode {
                self.studio_canvases(ui, canvas_area);
            } else {
                self.program_canvas(ui, canvas_area);
            }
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
        let rect = widgets::fit_aspect(area, canvas_aspect());
        let name = self.scene_name(self.compositor.program_scene);
        self.paint_canvas(ui, rect, Canvas::Program, &name);
        self.edit_canvas(ui, rect);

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
            &{
                let v = crate::core::video::current();
                format!("{} · {}", aspect_label(v.base_w, v.base_h), v.label())
            },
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
        widgets::accessible(ui, chip, &resp, "Canvas options");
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
        let mut open = None;
        widgets::popup_menu(ui, &resp, id, PopupCloseBehavior::CloseOnClick, |ui| {
            if widgets::menu_check(ui, *show_safe, "Safe areas & center guide").clicked() {
                *show_safe = !*show_safe;
            }
            widgets::menu_separator(ui);
            widgets::menu_label(ui, "PROJECTORS");
            for kind in [
                super::projectors::ProjectorKind::Program,
                super::projectors::ProjectorKind::Preview,
                super::projectors::ProjectorKind::Multiview,
            ] {
                let label = match kind {
                    super::projectors::ProjectorKind::Program => "Program projector",
                    super::projectors::ProjectorKind::Preview => "Preview projector",
                    super::projectors::ProjectorKind::Multiview => "Multiview",
                };
                if widgets::menu_item(ui, Some(Icon::Monitor), label).clicked() {
                    open = Some(kind);
                }
            }
        });
        if let Some(kind) = open {
            self.open_projector(kind);
        }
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
        let left = widgets::fit_aspect(left_area, canvas_aspect());
        let right = widgets::fit_aspect(right_area, canvas_aspect());

        let preview_name = self.scene_name(self.preview_scene);
        let program_name = self.scene_name(self.compositor.program_scene);
        let same = self.preview_scene == self.compositor.program_scene;
        self.paint_canvas(ui, left, Canvas::Preview, &preview_name);
        self.paint_canvas(ui, right, Canvas::Program, &program_name);
        // Edit the Preview scene; Program is what's live.
        self.edit_canvas(ui, left);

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
        widgets::accessible(ui, btn, &resp, "Transition to program");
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
        let kind = match self.transition.kind {
            TransitionKind::Cut => "Cut",
            TransitionKind::Fade => "Fade",
            TransitionKind::Move => "Move",
            TransitionKind::Obs => self
                .obs_transition
                .as_ref()
                .map(|t| t.name.as_str())
                .unwrap_or("Transition"),
        };
        let kind: String = kind.chars().take(9).collect();
        p.text(
            btn.center() + vec2(0.0, 14.0),
            Align2::CENTER_CENTER,
            kind,
            font_sb(12.5),
            fg,
        );
        if enabled
            && self.tbar.is_none()
            && resp
                .on_hover_text("Send Preview to Program with the chosen transition")
                .clicked()
        {
            self.transition();
        }

        // Quick transitions: always a cut / a short fade.
        let quick_w = 34.0;
        for (k, (label, fade, tip)) in [
            ("Cut", false, "Cut to Preview now"),
            ("Fade", true, "Quick 300 ms fade to Preview"),
        ]
        .into_iter()
        .enumerate()
        {
            let r = Rect::from_min_size(
                pos2(
                    btn.center().x - quick_w - 2.0 + k as f32 * (quick_w + 4.0),
                    btn.top() - 34.0,
                ),
                vec2(quick_w, 26.0),
            );
            let qr = ui.interact(r, ui.id().with(("quick_tr", k)), Sense::click());
            let p = ui.painter();
            let hot = enabled && qr.hovered();
            p.rect(
                r,
                6.0,
                if hot { SURFACE_HI } else { SURFACE },
                Stroke::new(1.0, BORDER),
                StrokeKind::Inside,
            );
            p.text(
                r.center(),
                Align2::CENTER_CENTER,
                label,
                font(11.5),
                if enabled { TEXT } else { MUTED },
            );
            if enabled && self.tbar.is_none() && qr.on_hover_text(tip).clicked() {
                self.quick_transition(fade);
            }
        }

        // T-bar: pull down to fade Preview in by hand.
        let bar_top = btn.bottom() + 14.0;
        let bar_bottom = left.bottom().min(bar_top + 180.0);
        if bar_bottom - bar_top > 60.0 {
            let track = Rect::from_min_max(
                pos2(btn.center().x - 5.0, bar_top),
                pos2(btn.center().x + 5.0, bar_bottom),
            );
            let hit = track.expand2(vec2(14.0, 6.0));
            let tr = ui.interact(hit, ui.id().with("tbar"), Sense::drag());
            widgets::accessible_as(ui, &tr, egui::WidgetType::Slider, None, "Transition bar");
            let t = self.tbar.unwrap_or(0.0);
            let p = ui.painter();
            p.rect_filled(track, 5.0, SUNKEN);
            p.rect_stroke(track, 5.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
            let fill = Rect::from_min_max(
                track.min,
                pos2(track.max.x, track.top() + track.height() * t),
            );
            p.rect_filled(fill, 5.0, ACCENT.linear_multiply(0.7));
            let handle = Rect::from_center_size(
                pos2(track.center().x, track.top() + track.height() * t),
                vec2(30.0, 12.0),
            );
            p.rect(
                handle,
                4.0,
                if tr.hovered() || tr.dragged() {
                    TEXT
                } else {
                    TEXT_DIM
                },
                Stroke::new(1.0, BORDER_HI),
                StrokeKind::Inside,
            );
            if enabled || self.tbar.is_some() {
                if tr.dragged() {
                    if let Some(pos) = tr.interact_pointer_pos() {
                        let t = (pos.y - track.top()) / track.height();
                        self.tbar_move(t);
                    }
                }
                if tr.drag_stopped() {
                    self.tbar_release();
                }
                tr.on_hover_text(
                    "T-bar: drag down to blend Preview in; let go past the middle to keep it",
                );
            }
        }
    }

    /// Video canvas. `program` canvases show the live capture when available.
    /// Video canvas showing the GPU compositor's output for `canvas`.
    fn paint_canvas(&self, ui: &Ui, rect: Rect, canvas: Canvas, scene_name: &str) {
        let p = ui.painter();
        p.rect_filled(rect, 10.0, SUNKEN);
        let program = canvas == Canvas::Program;
        match self.canvas_texture(canvas) {
            Some(tex) => {
                // Canvas is 16:9 like `rect`, so it fills the frame exactly.
                p.image(
                    tex,
                    rect,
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
                // Empty Preview: its scene's last frame, else plain.
                if let Some(tex) = self.scene_thumbnail(scene_name) {
                    p.image(
                        tex,
                        rect,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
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
                widgets::accessible(ui, more.rect, &more, "More actions");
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
            Some(BarAction::VirtualCam) => self.toggle_virtual_camera(),
            Some(BarAction::SafeAreas) => self.show_safe_areas = !self.show_safe_areas,
            Some(BarAction::Import) => self.show_import_dialog = true,
            Some(BarAction::Settings(page)) => self.open_settings(page),
            Some(BarAction::Help) => self.set_view(View::Help),
            None => {}
        }
    }
}

/// "16:9", "9:16", "21:9", "4:3"… for a canvas size.
fn aspect_label(w: u32, h: u32) -> String {
    fn gcd(a: u32, b: u32) -> u32 {
        if b == 0 {
            a
        } else {
            gcd(b, a % b)
        }
    }
    let g = gcd(w, h).max(1);
    let (a, b) = (w / g, h / g);
    match (a, b) {
        // Ultrawide sizes reduce to odd ratios; show the familiar name.
        (64, 27) | (43, 18) | (12, 5) => "21:9".into(),
        (8, 5) => "16:10".into(),
        _ if a > 50 || b > 50 => format!("{:.2}:1", w as f32 / h.max(1) as f32),
        _ => format!("{a}:{b}"),
    }
}

/// Width / height of the canvas (Settings → Video base resolution).
fn canvas_aspect() -> f32 {
    let (w, h) = crate::core::video::canvas_f();
    w / h.max(1.0)
}
