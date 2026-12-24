//! Reusable, painter-driven widgets shared by every panel.

use super::icons::{self, Icon};
use super::theme::*;
use crate::core::output::Service;
use egui::{
    pos2, text::LayoutJob, text::TextWrapping, vec2, Align2, Color32, FontId, Galley, Id, Mesh,
    Painter, PopupCloseBehavior, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui,
};
use std::sync::Arc;
use std::time::Duration;

pub const MENU_WIDTH: f32 = 230.0;

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(
        l(a.r(), b.r()),
        l(a.g(), b.g()),
        l(a.b(), b.b()),
        l(a.a(), b.a()),
    )
}

pub fn format_hms(d: Duration) -> String {
    let s = d.as_secs();
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

pub fn hash_str(s: &str) -> u32 {
    s.bytes().fold(2_166_136_261u32, |h, b| {
        (h ^ b as u32).wrapping_mul(16_777_619)
    })
}

/// Single-line galley that ends in "…" when it doesn't fit `max_width`.
pub fn elided(ui: &Ui, text: &str, font: FontId, color: Color32, max_width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping {
        max_width: max_width.max(8.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.fonts(|f| f.layout_job(job))
}

/// Fit an `aspect` (w/h) rectangle centered inside `area`.
pub fn fit_aspect(area: Rect, aspect: f32) -> Rect {
    let mut w = area.width();
    let mut h = w / aspect;
    if h > area.height() {
        h = area.height();
        w = h * aspect;
    }
    Rect::from_center_size(area.center(), vec2(w.max(1.0), h.max(1.0)))
}

// ---------------------------------------------------------------------------
// Painting primitives
// ---------------------------------------------------------------------------

/// Diagonal two-color gradient (top-left → bottom-right).
pub fn paint_gradient(painter: &Painter, rect: Rect, tl: Color32, br: Color32) {
    let mid = mix(tl, br, 0.5);
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), tl);
    mesh.colored_vertex(rect.right_top(), mid);
    mesh.colored_vertex(rect.right_bottom(), br);
    mesh.colored_vertex(rect.left_bottom(), mid);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// Paint `bg` over the square corners of `rect` so square content (gradients,
/// textures) looks like it has rounded corners of `radius`.
pub fn round_corners(painter: &Painter, rect: Rect, radius: f32, bg: Color32) {
    let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    if r <= 0.5 {
        return;
    }
    // (corner, arc center, start angle)
    let corners = [
        (
            rect.left_top(),
            rect.left_top() + vec2(r, r),
            std::f32::consts::PI,
        ),
        (
            rect.right_top(),
            rect.right_top() + vec2(-r, r),
            1.5 * std::f32::consts::PI,
        ),
        (rect.right_bottom(), rect.right_bottom() + vec2(-r, -r), 0.0),
        (
            rect.left_bottom(),
            rect.left_bottom() + vec2(r, -r),
            0.5 * std::f32::consts::PI,
        ),
    ];
    let n = 10u32;
    let mut mesh = Mesh::default();
    for (corner, c, a0) in corners {
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(corner, bg);
        for i in 0..=n {
            let a = a0 + std::f32::consts::FRAC_PI_2 * i as f32 / n as f32;
            mesh.colored_vertex(c + vec2(a.cos(), a.sin()) * r, bg);
        }
        for i in 0..n {
            mesh.add_triangle(base, base + 1 + i, base + 2 + i);
        }
    }
    painter.add(Shape::mesh(mesh));
}

/// Deterministic placeholder artwork for a scene (gradient sky + skyline),
/// used for thumbnails until scenes render real frames.
pub fn paint_scene_art(painter: &Painter, rect: Rect, seed: &str) {
    let h = hash_str(seed);
    let palettes = [
        (
            Color32::from_rgb(24, 32, 84),
            Color32::from_rgb(124, 40, 140),
            Color32::from_rgb(236, 72, 153),
        ),
        (
            Color32::from_rgb(10, 40, 70),
            Color32::from_rgb(20, 100, 140),
            ACCENT,
        ),
        (
            Color32::from_rgb(40, 20, 80),
            Color32::from_rgb(90, 50, 170),
            VIOLET,
        ),
        (
            Color32::from_rgb(70, 30, 60),
            Color32::from_rgb(220, 110, 70),
            Color32::from_rgb(251, 191, 36),
        ),
        (
            Color32::from_rgb(12, 30, 40),
            Color32::from_rgb(20, 110, 100),
            TEAL,
        ),
    ];
    let (a, b, glow) = palettes[(h % palettes.len() as u32) as usize];
    paint_gradient(painter, rect, a, b);
    painter.circle_filled(
        pos2(
            rect.left() + rect.width() * 0.68,
            rect.top() + rect.height() * 0.38,
        ),
        rect.height() * 0.26,
        glow.linear_multiply(0.30),
    );
    let n = 9;
    let bw = rect.width() / n as f32;
    for i in 0..n {
        let k = ((h.rotate_left(i * 3)) & 7) as f32 / 7.0;
        let top = rect.bottom() - rect.height() * (0.16 + 0.42 * k);
        let x = rect.left() + i as f32 * bw;
        painter.rect_filled(
            Rect::from_min_max(pos2(x + 1.0, top), pos2(x + bw - 1.0, rect.bottom())),
            0.0,
            Color32::from_rgba_premultiplied(5, 7, 14, 215),
        );
    }
}

pub fn service_color(service: Service) -> Color32 {
    match service {
        Service::Twitch => Color32::from_rgb(145, 70, 255),
        Service::YouTube => Color32::from_rgb(230, 33, 23),
        Service::Kick => Color32::from_rgb(83, 252, 24),
        Service::CustomRtmp => SLATE,
        Service::Recording => Color32::from_rgb(60, 70, 88),
        Service::ReplayBuffer => Color32::from_rgb(70, 88, 110),
    }
}

/// Neutral monogram badge for a destination (no third-party logos).
pub fn paint_service_badge(painter: &Painter, rect: Rect, service: Service) {
    let color = service_color(service);
    let radius = rect.height() * 0.26;
    painter.rect_filled(rect, radius, color.linear_multiply(0.22));
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, color.linear_multiply(0.6)),
        StrokeKind::Inside,
    );
    let inner = rect.shrink(rect.height() * 0.24);
    match service {
        Service::CustomRtmp => icons::paint(painter, inner, Icon::Broadcast, TEXT),
        Service::Recording => icons::paint(painter, inner, Icon::Record, REC),
        Service::ReplayBuffer => icons::paint(painter, inner, Icon::Refresh, TEXT),
        _ => {
            let letter = &service.label()[..1];
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                letter,
                font_sb(rect.height() * 0.5),
                mix(color, Color32::WHITE, 0.35),
            );
        }
    }
}

/// Small rounded label painted at an anchor (used for overlays on the canvas).
pub fn paint_pill(
    painter: &Painter,
    anchor: egui::Pos2,
    align: Align2,
    text: &str,
    fg: Color32,
    bg: Color32,
    dot: Option<Color32>,
) -> Rect {
    let galley = painter.layout_no_wrap(text.to_owned(), font_sb(11.0), fg);
    let dot_w = if dot.is_some() { 12.0 } else { 0.0 };
    let size = galley.size() + vec2(18.0 + dot_w, 8.0);
    let rect = align.anchor_size(anchor, size);
    painter.rect_filled(rect, size.y / 2.0, bg);
    if let Some(c) = dot {
        painter.circle_filled(pos2(rect.left() + 12.0, rect.center().y), 3.5, c);
    }
    painter.galley(
        pos2(
            rect.left() + 9.0 + dot_w,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        fg,
    );
    rect
}

pub fn pill(ui: &mut Ui, text: &str, fg: Color32, bg: Color32, dot: Option<Color32>) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font_sb(11.0), fg);
    let dot_w = if dot.is_some() { 12.0 } else { 0.0 };
    let size = galley.size() + vec2(18.0 + dot_w, 8.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    paint_pill(
        ui.painter(),
        rect.left_top(),
        Align2::LEFT_TOP,
        text,
        fg,
        bg,
        dot,
    );
    resp
}

// ---------------------------------------------------------------------------
// Icon buttons & popup menus
// ---------------------------------------------------------------------------

fn paint_icon_hit(ui: &Ui, rect: Rect, resp: &Response, icon: Icon, color: Color32, active: bool) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter();
    if active {
        p.rect_filled(rect, 7.0, ACCENT.linear_multiply(0.16));
    } else if resp.hovered() {
        p.rect_filled(rect, 7.0, SURFACE_HI);
    }
    let c = if resp.hovered() && !active {
        TEXT
    } else {
        color
    };
    let pad = (rect.height() * 0.24).max(5.0);
    icons::paint(p, rect.shrink(pad), icon, c);
}

pub fn icon_button(ui: &mut Ui, icon: Icon, tooltip: &str) -> Response {
    icon_button_ex(ui, icon, TEXT_DIM, false, tooltip)
}

pub fn icon_button_ex(
    ui: &mut Ui,
    icon: Icon,
    color: Color32,
    active: bool,
    tooltip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    paint_icon_hit(ui, rect, &resp, icon, color, active);
    accessible(ui, rect, &resp, tooltip);
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// Icon button at an explicit rect (for overlays inside custom-painted rows).
pub fn icon_hit(
    ui: &Ui,
    rect: Rect,
    id: Id,
    icon: Icon,
    color: Color32,
    tooltip: &str,
) -> Response {
    let resp = ui.interact(rect, id, Sense::click());
    paint_icon_hit(ui, rect, &resp, icon, color, false);
    accessible(ui, rect, &resp, tooltip);
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// Screen readers get the label (the focus ring is `paint_focus_ring`).
pub fn accessible(ui: &Ui, _rect: Rect, resp: &Response, label: &str) {
    accessible_as(ui, resp, egui::WidgetType::Button, None, label);
}

/// Give a widget the name screen readers say (for fields whose label is
/// separate text beside them: text boxes, combo boxes, sliders…).
pub trait Named {
    fn named(self, label: impl Into<String>) -> Self;
}

impl Named for Response {
    fn named(self, label: impl Into<String>) -> Self {
        let label = label.into();
        self.ctx.accesskit_node_builder(self.id, |node| node.set_label(label));
        self
    }
}

impl<T> Named for egui::InnerResponse<T> {
    fn named(mut self, label: impl Into<String>) -> Self {
        self.response = self.response.named(label);
        self
    }
}

/// Like `accessible`, for other kinds of widget; `selected` for tabs,
/// check boxes and switches.
pub fn accessible_as(
    ui: &Ui,
    resp: &Response,
    kind: egui::WidgetType,
    selected: Option<bool>,
    label: &str,
) {
    let enabled = ui.is_enabled();
    let text = label.to_string();
    resp.widget_info(|| match selected {
        Some(on) => egui::WidgetInfo::selected(kind, enabled, on, &text),
        None => egui::WidgetInfo::labeled(kind, enabled, &text),
    });
}

/// While moving around with Tab: a ring around whatever has keyboard focus
/// (every widget, built-in or custom). Call at the end of each window's
/// frame. A mouse press hides it until Tab is used again.
pub fn paint_focus_ring(ctx: &egui::Context) {
    let id = Id::new("keyboard_nav");
    let (tab, press) = ctx.input(|i| (i.key_pressed(egui::Key::Tab), i.pointer.any_pressed()));
    let mut on = ctx.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    if tab {
        on = true;
    } else if press {
        on = false;
    }
    ctx.data_mut(|d| d.insert_temp(id, on));
    if !on {
        return;
    }
    let Some(focused) = ctx.memory(|m| m.focused()) else {
        return;
    };
    let Some(resp) = ctx.read_response(focused) else {
        return;
    };
    ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, id))
        .rect_stroke(
            resp.rect.expand(2.0),
            6.0,
            Stroke::new(2.0, ACCENT),
            egui::StrokeKind::Outside,
        );
}

/// Toggle a popup below `resp` when it is clicked.
pub fn popup_menu<R>(
    ui: &Ui,
    resp: &Response,
    id: Id,
    close: PopupCloseBehavior,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<R> {
    if resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
    }
    egui::popup::popup_below_widget(ui, id, resp, close, |ui| {
        ui.set_min_width(MENU_WIDTH);
        // Screen readers: the popup's area (egui's `<popup id>.with("move")`)
        // is a menu.
        ui.ctx().accesskit_node_builder(id.with("move"), |node| {
            node.set_role(egui::accesskit::Role::Menu);
            node.set_label("Menu");
        });
        // Down to the window's bottom edge. Little room below (a button low
        // in the window, like the mixer's): the whole window's height, and
        // the menu is moved up to fit, instead of a tiny scrolling box.
        // Measured from the button, which stays put: measuring from the
        // popup (which egui moves to keep on screen) changed the height
        // every frame, and the menu jumped around.
        let screen = ui.ctx().screen_rect();
        let below = screen.bottom() - resp.rect.bottom() - 24.0;
        let room = if below < 320.0 {
            screen.height() - 32.0
        } else {
            below
        };
        menu_scroll_within(ui, room, add)
    })
}

/// A menu's contents, scrolling only when they're taller than the window
/// (the menu is kept on screen, so it never runs past the window's edge).
pub fn menu_scroll<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let room = ui.ctx().screen_rect().height() - 32.0;
    menu_scroll_within(ui, room, add)
}

/// `menu_scroll` with at most `room` points of height. As tall as that
/// (not egui's 400-point default for scroll areas in popups) whenever the
/// contents don't fit, so there's as little to scroll as possible.
fn menu_scroll_within<R>(ui: &mut Ui, room: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let room = room.max(120.0);
    egui::ScrollArea::vertical()
        .max_height(room)
        .min_scrolled_height(room)
        .auto_shrink([true, true])
        // Wheel / scroll bar only: dragging the menu's rows would scroll it,
        // and the drag also put the scroll area in the Tab order.
        .drag_to_scroll(false)
        .show(ui, add)
        .inner
}

/// A menu row's text, cut with "…" to fit its row; the full text shows on
/// hover when it was cut.
fn menu_text(ui: &Ui, rect: Rect, x: f32, label: &str, color: Color32, resp: &Response) {
    let max = (rect.right() - 10.0 - x).max(8.0);
    let galley = elided(ui, label, font(13.5), color, max);
    let cut = galley.size().x + 0.5
        < ui.fonts(|f| {
            f.layout_no_wrap(label.to_owned(), font(13.5), color)
                .size()
                .x
        });
    ui.painter().galley(
        pos2(x, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    if cut {
        resp.clone().on_hover_text(label);
    }
}

pub fn close_popup(ui: &Ui) {
    ui.memory_mut(|m| m.close_popup());
}

pub fn menu_item(ui: &mut Ui, icon: Option<Icon>, label: &str) -> Response {
    menu_item_colored(ui, icon, label, TEXT)
}

pub fn menu_item_colored(ui: &mut Ui, icon: Option<Icon>, label: &str, color: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(MENU_WIDTH, 32.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(rect, 6.0, SURFACE_HI);
        }
        let mut x = rect.left() + 10.0;
        if let Some(i) = icon {
            let c = if resp.hovered() {
                ACCENT
            } else {
                mix(color, MUTED, 0.35)
            };
            icons::paint(
                p,
                Rect::from_center_size(pos2(x + 8.0, rect.center().y), vec2(16.0, 16.0)),
                i,
                c,
            );
            x += 28.0;
        }
        menu_text(ui, rect, x, label, color, &resp);
    }
    accessible(ui, rect, &resp, label);
    resp
}

/// Menu row with a check mark slot on the left.
pub fn menu_check(ui: &mut Ui, checked: bool, label: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(MENU_WIDTH, 32.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(rect, 6.0, SURFACE_HI);
        }
        let box_rect =
            Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(16.0, 16.0));
        if checked {
            p.rect_filled(box_rect, 4.0, ACCENT);
            icons::paint(p, box_rect.shrink(2.0), Icon::Check, ON_ACCENT);
        } else {
            p.rect_stroke(
                box_rect,
                4.0,
                Stroke::new(1.2, BORDER_HI),
                StrokeKind::Inside,
            );
        }
        menu_text(ui, rect, rect.left() + 38.0, label, TEXT, &resp);
    }
    accessible_as(ui, &resp, egui::WidgetType::Checkbox, Some(checked), label);
    resp
}

pub fn menu_label(ui: &mut Ui, label: &str) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(egui::RichText::new(label).font(font_sb(10.5)).color(MUTED));
    });
}

pub fn menu_separator(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(MENU_WIDTH, 9.0), Sense::hover());
    ui.painter().hline(
        (rect.left() + 6.0)..=(rect.right() - 6.0),
        rect.center().y,
        Stroke::new(1.0, BORDER),
    );
}

// ---------------------------------------------------------------------------
// Buttons
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Cyan fill — the one main action on screen.
    Primary,
    /// Outlined neutral.
    Secondary,
    /// Red fill — stop / destructive while live.
    Danger,
    /// Outlined neutral that is currently switched on.
    Toggled,
}

pub fn action_button(
    ui: &mut Ui,
    icon: Option<Icon>,
    icon_color: Option<Color32>,
    label: &str,
    tone: Tone,
    height: f32,
) -> Response {
    action_button_w(ui, icon, icon_color, label, tone, height, 0.0)
}

/// Button with optional leading icon. Empty `label` gives a square icon button.
pub fn action_button_w(
    ui: &mut Ui,
    icon: Option<Icon>,
    icon_color: Option<Color32>,
    label: &str,
    tone: Tone,
    height: f32,
    min_width: f32,
) -> Response {
    let text_color = match tone {
        Tone::Primary => ON_ACCENT,
        Tone::Danger => Color32::WHITE,
        Tone::Toggled => ACCENT,
        Tone::Secondary => TEXT,
    };
    let galley = (!label.is_empty()).then(|| {
        ui.painter()
            .layout_no_wrap(label.to_owned(), font_sb(14.0), text_color)
    });
    let icon_sz = 18.0;
    let pad = 18.0;
    let gap = 10.0;
    let content_w = match (&galley, icon) {
        (Some(g), Some(_)) => icon_sz + gap + g.size().x,
        (Some(g), None) => g.size().x,
        (None, _) => icon_sz,
    };
    let w = if galley.is_some() {
        content_w + pad * 2.0
    } else {
        height
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w.max(min_width), height), Sense::click());

    if ui.is_rect_visible(rect) {
        let hov = resp.hovered();
        let (bg, stroke) = match tone {
            Tone::Primary => (
                if hov {
                    mix(ACCENT, Color32::WHITE, 0.18)
                } else {
                    ACCENT
                },
                Stroke::NONE,
            ),
            Tone::Danger => (
                if hov {
                    mix(REC, Color32::WHITE, 0.12)
                } else {
                    REC
                },
                Stroke::NONE,
            ),
            Tone::Secondary => (
                if hov { SURFACE_HI } else { SURFACE },
                Stroke::new(1.0, if hov { BORDER_HI } else { BORDER }),
            ),
            Tone::Toggled => (
                ACCENT.linear_multiply(0.14),
                Stroke::new(1.0, ACCENT.linear_multiply(0.8)),
            ),
        };
        let p = ui.painter();
        p.rect(rect, 9.0, bg, stroke, StrokeKind::Inside);
        let ic = icon_color.unwrap_or(match tone {
            Tone::Primary => ON_ACCENT,
            Tone::Danger => Color32::WHITE,
            Tone::Toggled => ACCENT,
            Tone::Secondary => TEXT_DIM,
        });
        let start_x = rect.center().x - content_w / 2.0;
        match galley {
            Some(g) => {
                let mut x = start_x;
                if let Some(i) = icon {
                    let r = Rect::from_center_size(
                        pos2(x + icon_sz / 2.0, rect.center().y),
                        vec2(icon_sz, icon_sz),
                    );
                    icons::paint(p, r, i, ic);
                    x += icon_sz + gap;
                }
                p.galley(pos2(x, rect.center().y - g.size().y / 2.0), g, text_color);
            }
            None => {
                if let Some(i) = icon {
                    icons::paint(
                        p,
                        Rect::from_center_size(rect.center(), vec2(icon_sz, icon_sz)),
                        i,
                        ic,
                    );
                }
            }
        }
    }
    // Icon-only buttons: the caller names it with `accessible`.
    if !label.is_empty() {
        let on = (tone == Tone::Toggled).then_some(true);
        accessible_as(ui, &resp, egui::WidgetType::Button, on, label);
    }
    resp
}

/// Top-bar navigation tab with an underline when active.
pub fn nav_tab(ui: &mut Ui, icon: Icon, label: &str, active: bool) -> Response {
    let f = if active { font_sb(14.5) } else { font(14.5) };
    let measure = ui
        .painter()
        .layout_no_wrap(label.to_owned(), f.clone(), TEXT);
    let w = 18.0 + 8.0 + measure.size().x + 28.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, ui.available_height()), Sense::click());
    accessible_as(ui, &resp, egui::WidgetType::SelectableLabel, Some(active), label);
    if ui.is_rect_visible(rect) {
        let color = if active {
            ACCENT
        } else if resp.hovered() {
            TEXT
        } else {
            TEXT_DIM
        };
        let p = ui.painter();
        let icon_rect = Rect::from_center_size(
            pos2(rect.left() + 14.0 + 9.0, rect.center().y),
            vec2(18.0, 18.0),
        );
        icons::paint(p, icon_rect, icon, color);
        p.text(
            pos2(icon_rect.right() + 8.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            f,
            color,
        );
        if active {
            let bar = Rect::from_min_max(
                pos2(rect.left() + 8.0, rect.bottom() - 2.5),
                pos2(rect.right() - 8.0, rect.bottom()),
            );
            p.rect_filled(bar, 1.5, ACCENT);
        }
    }
    resp
}

/// Settings sidebar row.
pub fn side_nav_item(ui: &mut Ui, icon: Icon, label: &str, active: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::click());
    accessible_as(ui, &resp, egui::WidgetType::SelectableLabel, Some(active), label);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        if active {
            p.rect_filled(rect, 9.0, SURFACE_HI);
            p.rect_filled(
                Rect::from_min_max(
                    pos2(rect.left(), rect.top() + 9.0),
                    pos2(rect.left() + 3.0, rect.bottom() - 9.0),
                ),
                1.5,
                ACCENT,
            );
        } else if resp.hovered() {
            p.rect_filled(rect, 9.0, SURFACE);
        }
        let (ic, tc) = if active {
            (ACCENT, TEXT)
        } else {
            (TEXT_DIM, TEXT_DIM)
        };
        icons::paint(
            p,
            Rect::from_center_size(pos2(rect.left() + 26.0, rect.center().y), vec2(19.0, 19.0)),
            icon,
            ic,
        );
        p.text(
            pos2(rect.left() + 50.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            if active { font_sb(15.0) } else { font(15.0) },
            tc,
        );
    }
    resp
}

/// iOS-style switch; `label` is what screen readers say for it.
pub fn toggle_switch(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let size = vec2(44.0, 24.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    accessible_as(ui, &resp, egui::WidgetType::Checkbox, Some(*on), label);
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool(resp.id, *on);
        let p = ui.painter();
        let bg = mix(SURFACE_HI, ACCENT, t);
        p.rect(
            rect,
            rect.height() / 2.0,
            bg,
            Stroke::new(1.0, mix(BORDER_HI, ACCENT, t)),
            StrokeKind::Inside,
        );
        let r = rect.height() / 2.0 - 3.0;
        let x = egui::lerp((rect.left() + r + 3.0)..=(rect.right() - r - 3.0), t);
        p.circle_filled(
            pos2(x, rect.center().y),
            r,
            mix(TEXT_DIM, Color32::WHITE, t),
        );
    }
    resp
}

/// Brand mark + optional wordmark.
pub fn logo(ui: &mut Ui, size: f32, bg: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    icons::paint_logo(ui.painter(), rect, bg);
    resp
}

/// Paint an icon in a fixed-size slot that takes part in layout.
pub fn icon(ui: &mut Ui, icon: Icon, size: f32, color: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    icons::paint(ui.painter(), rect, icon, color);
    resp
}
