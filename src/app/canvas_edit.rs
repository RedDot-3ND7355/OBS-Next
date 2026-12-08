//! Direct manipulation on the editable canvas (Program, or Preview in Studio
//! Mode): click to select, drag to move (snaps to the canvas edges and
//! center), drag a corner to resize (keeps the aspect ratio; Shift frees
//! it), arrow keys nudge 1 px (Shift: 10 px). Locked items can't move.

use super::*;
use crate::core::transform::{
    fit_transform, Bounds, Transform, ALIGN_BOTTOM, ALIGN_LEFT, ALIGN_RIGHT, ALIGN_TOP,
};
use crate::ui::theme::*;
use egui::{pos2, vec2, Color32, CursorIcon, Pos2, Rect, RichText, Sense, Stroke, Ui};

/// Snap distance, in screen pixels.
const SNAP_PX: f32 = 8.0;
/// Corner handle hit radius, in screen pixels.
const HANDLE_PX: f32 = 9.0;

#[derive(Clone, Copy)]
enum Mode {
    Move,
    /// Corner index: 0 top-left, 1 top-right, 2 bottom-left, 3 bottom-right.
    Corner(usize),
}

pub(crate) struct Drag {
    scene: usize,
    item: usize,
    mode: Mode,
    start_mouse: [f32; 2],
    start: Transform,
    size: (u32, u32),
}

/// Interacting with a source on the canvas (OBS's "Interact": click and
/// type into a browser source).
pub(crate) struct Interact {
    pub source_id: u64,
    /// Last pointer position sent (source pixels), to skip repeats.
    last_move: Option<[i32; 2]>,
    /// Last press: when, where and how many in a row (double clicks).
    last_click: Option<(Instant, [i32; 2], u32)>,
}

impl Interact {
    pub fn new(source_id: u64) -> Self {
        Self {
            source_id,
            last_move: None,
            last_click: None,
        }
    }
}

/// A canvas point in an item's source pixels (inverse of its transform:
/// position, scale, rotation, crop, flips). `clamp`: points outside the
/// item map to its nearest edge instead of `None`.
fn canvas_to_source(t: &Transform, w: u32, h: u32, p: [f32; 2], clamp: bool) -> Option<[i32; 2]> {
    let c = t.pixel_corners(w, h);
    let (ax, ay) = (c[1][0] - c[0][0], c[1][1] - c[0][1]);
    let (bx, by) = (c[2][0] - c[0][0], c[2][1] - c[0][1]);
    let det = ax * by - ay * bx;
    if det.abs() < 1e-6 {
        return None;
    }
    let (dx, dy) = (p[0] - c[0][0], p[1] - c[0][1]);
    let mut u = (dx * by - dy * bx) / det;
    let mut v = (ax * dy - ay * dx) / det;
    if clamp {
        u = u.clamp(0.0, 1.0);
        v = v.clamp(0.0, 1.0);
    } else if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
        return None;
    }
    if t.scale[0] < 0.0 {
        u = 1.0 - u;
    }
    if t.scale[1] < 0.0 {
        v = 1.0 - v;
    }
    let [cl, ct, cr, cb] = t.crop;
    let cw = w.saturating_sub(cl + cr).max(1) as f32;
    let ch = h.saturating_sub(ct + cb).max(1) as f32;
    Some([
        (cl as f32 + u * cw).floor() as i32,
        (ct as f32 + v * ch).floor() as i32,
    ])
}

/// egui modifiers + held mouse buttons → OBS's `INTERACT_*` flags.
fn interact_flags(m: egui::Modifiers, buttons: [bool; 3]) -> u32 {
    let mut f = 0;
    if m.shift {
        f |= 1 << 1;
    }
    if m.ctrl || m.command {
        f |= 1 << 2;
    }
    if m.alt {
        f |= 1 << 3;
    }
    for (k, down) in buttons.iter().enumerate() {
        if *down {
            f |= 1 << (4 + k as u32);
        }
    }
    f
}

/// Keys that don't come as text: their Windows virtual-key codes.
fn virtual_key(key: egui::Key) -> Option<u32> {
    use egui::Key as K;
    Some(match key {
        K::Backspace => 0x08,
        K::Tab => 0x09,
        K::Enter => 0x0D,
        K::PageUp => 0x21,
        K::PageDown => 0x22,
        K::End => 0x23,
        K::Home => 0x24,
        K::ArrowLeft => 0x25,
        K::ArrowUp => 0x26,
        K::ArrowRight => 0x27,
        K::ArrowDown => 0x28,
        K::Insert => 0x2D,
        K::Delete => 0x2E,
        _ => return None,
    })
}

/// Shortcuts (Ctrl+A, Ctrl+Z…): the letter's virtual-key code.
fn letter_key(key: egui::Key) -> Option<u32> {
    let name = key.name();
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphabetic() => Some(c.to_ascii_uppercase() as u32),
        _ => None,
    }
}

/// Point inside the convex quad (corners in TL, TR, BL, BR order).
fn quad_contains(c: &[[f32; 2]; 4], p: [f32; 2]) -> bool {
    let ring = [c[0], c[1], c[3], c[2]];
    let mut sign = 0.0f32;
    for i in 0..4 {
        let (a, b) = (ring[i], ring[(i + 1) % 4]);
        let cross = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        if cross != 0.0 {
            if sign != 0.0 && cross.signum() != sign {
                return false;
            }
            sign = cross.signum();
        }
    }
    true
}

impl ObsNextApp {
    /// The item's transform and source size, if its size is known yet.
    fn item_geometry(&self, scene: usize, item: usize) -> Option<(Transform, (u32, u32))> {
        let it = self.compositor.scenes.get(scene)?.items.get(item)?;
        // Nested scenes / groups have a size of their own, not frames.
        let size = match self.compositor.container_size(&it.source.kind) {
            Some(s) => s,
            None => {
                let f = it.source.last_frame.as_ref()?;
                (f.width.max(1), f.height.max(1))
            }
        };
        Some((
            it.transform
                .unwrap_or_else(|| fit_transform(size.0, size.1)),
            size,
        ))
    }

    pub(super) fn edit_canvas(&mut self, ui: &mut Ui, rect: Rect) {
        let Some(scene) = self.edit_scene_index() else {
            return;
        };
        // Interacting with a source: input goes to it, not to editing.
        if self.interact.is_some() {
            self.interact_canvas(ui, rect, scene);
            return;
        }
        let to_canvas = |p: Pos2| -> [f32; 2] {
            [
                (p.x - rect.left()) / rect.width() * crate::core::video::canvas_f().0,
                (p.y - rect.top()) / rect.height() * crate::core::video::canvas_f().1,
            ]
        };
        let to_screen = |p: [f32; 2]| -> Pos2 {
            pos2(
                rect.left() + p[0] / crate::core::video::canvas_f().0 * rect.width(),
                rect.top() + p[1] / crate::core::video::canvas_f().1 * rect.height(),
            )
        };
        let px_per_canvas = rect.width() / crate::core::video::canvas_f().0;

        let resp = ui.interact(
            rect,
            ui.id().with(("edit_canvas", scene)),
            Sense::click_and_drag(),
        );
        let mouse = resp.interact_pointer_pos().or(resp.hover_pos());
        let shift = ui.input(|i| i.modifiers.shift);

        // Topmost visible item under a canvas point.
        let pick = |app: &Self, p: [f32; 2]| -> Option<usize> {
            let items = &app.compositor.scenes.get(scene)?.items;
            (0..items.len()).rev().find(|&j| {
                items[j].visible
                    && app
                        .item_geometry(scene, j)
                        .is_some_and(|(t, (w, h))| quad_contains(&t.pixel_corners(w, h), p))
            })
        };
        // Corner handle of the selected item under a screen point.
        let selected = self.selected_source.filter(|&j| {
            self.compositor.scenes[scene]
                .items
                .get(j)
                .is_some_and(|it| it.visible)
        });
        let handle_at = |app: &Self, p: Pos2| -> Option<usize> {
            let j = selected?;
            let it = &app.compositor.scenes[scene].items[j];
            let (t, (w, h)) = app.item_geometry(scene, j)?;
            if it.locked || t.rot != 0.0 {
                return None;
            }
            let c = t.pixel_corners(w, h);
            (0..4).find(|&k| to_screen(c[k]).distance(p) <= HANDLE_PX)
        };

        // ---- Start / continue / end a drag ----
        if resp.drag_started() {
            if let Some(m) = mouse {
                let mode = match handle_at(self, m) {
                    Some(k) => Some((selected.unwrap_or(0), Mode::Corner(k))),
                    None => pick(self, to_canvas(m)).map(|j| (j, Mode::Move)),
                };
                self.canvas_drag = None;
                if let Some((j, mode)) = mode {
                    self.selected_source = Some(j);
                    let locked = self.compositor.scenes[scene].items[j].locked;
                    if let (false, Some((t, size))) = (locked, self.item_geometry(scene, j)) {
                        self.canvas_drag = Some(Drag {
                            scene,
                            item: j,
                            mode,
                            start_mouse: to_canvas(m),
                            start: t,
                            size,
                        });
                    }
                } else {
                    self.selected_source = None;
                }
            }
        } else if resp.clicked() {
            if let Some(m) = mouse {
                self.selected_source = pick(self, to_canvas(m));
            }
        }

        let mut guides: Vec<(Pos2, Pos2)> = Vec::new();
        if let (true, Some(d), Some(m)) = (resp.dragged(), &self.canvas_drag, mouse) {
            if d.scene == scene {
                let p = to_canvas(m);
                let snap = SNAP_PX / px_per_canvas;
                let (cw, ch) = crate::core::video::canvas_f();
                let mut t = d.start;
                match d.mode {
                    Mode::Move => {
                        let delta = [p[0] - d.start_mouse[0], p[1] - d.start_mouse[1]];
                        t.pos = [d.start.pos[0] + delta[0], d.start.pos[1] + delta[1]];
                        if t.rot == 0.0 {
                            // Snap box edges / center to the canvas edges / center.
                            let r = t.box_rect(d.size.0, d.size.1);
                            let mut best_x: Option<(f32, f32)> = None;
                            for (edge, target) in
                                [(r[0], 0.0), (r[2], cw), ((r[0] + r[2]) / 2.0, cw / 2.0)]
                            {
                                let off = target - edge;
                                if off.abs() < snap
                                    && best_x.map_or(true, |(o, _)| off.abs() < o.abs())
                                {
                                    best_x = Some((off, target));
                                }
                            }
                            let mut best_y: Option<(f32, f32)> = None;
                            for (edge, target) in
                                [(r[1], 0.0), (r[3], ch), ((r[1] + r[3]) / 2.0, ch / 2.0)]
                            {
                                let off = target - edge;
                                if off.abs() < snap
                                    && best_y.map_or(true, |(o, _)| off.abs() < o.abs())
                                {
                                    best_y = Some((off, target));
                                }
                            }
                            if let Some((off, x)) = best_x {
                                t.pos[0] += off;
                                guides.push((to_screen([x, 0.0]), to_screen([x, ch])));
                            }
                            if let Some((off, y)) = best_y {
                                t.pos[1] += off;
                                guides.push((to_screen([0.0, y]), to_screen([cw, y])));
                            }
                        }
                    }
                    Mode::Corner(k) => {
                        let r = d.start.box_rect(d.size.0, d.size.1);
                        let corners = [[r[0], r[1]], [r[2], r[1]], [r[0], r[3]], [r[2], r[3]]];
                        let fixed = corners[3 - k];
                        let (w0, h0) = (r[2] - r[0], r[3] - r[1]);
                        let mut nw = (p[0] - fixed[0]).abs().max(4.0);
                        let mut nh = (p[1] - fixed[1]).abs().max(4.0);
                        // Snap the moving corner to the canvas edges.
                        let mx = if k % 2 == 1 {
                            fixed[0] + nw
                        } else {
                            fixed[0] - nw
                        };
                        let my = if k >= 2 { fixed[1] + nh } else { fixed[1] - nh };
                        for target in [0.0, cw] {
                            if (mx - target).abs() < snap {
                                nw = (target - fixed[0]).abs().max(4.0);
                            }
                        }
                        for target in [0.0, ch] {
                            if (my - target).abs() < snap {
                                nh = (target - fixed[1]).abs().max(4.0);
                            }
                        }
                        if !shift {
                            let s = (nw / w0).max(nh / h0);
                            nw = w0 * s;
                            nh = h0 * s;
                        }
                        let x0 = if k % 2 == 1 { fixed[0] } else { fixed[0] - nw };
                        let y0 = if k >= 2 { fixed[1] } else { fixed[1] - nh };
                        t.set_box_rect(d.size.0, d.size.1, [x0, y0, x0 + nw, y0 + nh]);
                    }
                }
                let (si, ii) = (d.scene, d.item);
                if let Some(it) = self
                    .compositor
                    .scenes
                    .get_mut(si)
                    .and_then(|s| s.items.get_mut(ii))
                {
                    it.transform = Some(t);
                }
            }
        }
        if resp.drag_stopped() {
            self.canvas_drag = None;
        }

        // ---- Right-click menu ----
        if resp.secondary_clicked() {
            if let Some(m) = mouse {
                self.selected_source = pick(self, to_canvas(m));
            }
        }
        if resp.secondary_clicked() {
            self.canvas_menu_at = mouse;
        }
        if let Some(at) = self.canvas_menu_at {
            let area = egui::Area::new(ui.id().with(("canvas_menu", scene)))
                .order(egui::Order::Foreground)
                .fixed_pos(at)
                .show(ui.ctx(), |ui| {
                    egui::Frame::menu(ui.style())
                        .show(ui, |ui| {
                            ui.set_min_width(230.0);
                            self.canvas_menu(ui, scene)
                        })
                        .inner
                });
            let (pressed, pointer, escape) = ui.input(|i| {
                (
                    i.pointer.any_pressed(),
                    i.pointer.interact_pos(),
                    i.key_pressed(egui::Key::Escape),
                )
            });
            let outside = pressed
                && !resp.secondary_clicked()
                && pointer.is_some_and(|p| !area.response.rect.contains(p));
            if area.inner || outside || escape {
                self.canvas_menu_at = None;
            }
        }

        // ---- Keyboard nudge ----
        let typing = ui.ctx().memory(|m| m.focused().is_some());
        if let (Some(j), false, true) = (selected, typing, resp.hovered()) {
            let step = if shift { 10.0 } else { 1.0 };
            let (dx, dy) = ui.input(|i| {
                let k = |key| i.key_pressed(key);
                (
                    (k(egui::Key::ArrowRight) as i32 - k(egui::Key::ArrowLeft) as i32) as f32
                        * step,
                    (k(egui::Key::ArrowDown) as i32 - k(egui::Key::ArrowUp) as i32) as f32 * step,
                )
            });
            if dx != 0.0 || dy != 0.0 {
                if let Some((mut t, _)) = self.item_geometry(scene, j) {
                    let it = &mut self.compositor.scenes[scene].items[j];
                    if !it.locked {
                        t.pos = [t.pos[0] + dx, t.pos[1] + dy];
                        it.transform = Some(t);
                    }
                }
            }
        }

        // ---- Cursor ----
        if let Some(m) = resp.hover_pos() {
            let resize = |k: usize| {
                if k == 0 || k == 3 {
                    CursorIcon::ResizeNwSe
                } else {
                    CursorIcon::ResizeNeSw
                }
            };
            let icon = match self.canvas_drag.as_ref().map(|d| d.mode) {
                Some(Mode::Move) => Some(CursorIcon::Grabbing),
                Some(Mode::Corner(k)) => Some(resize(k)),
                None => match handle_at(self, m) {
                    Some(k) => Some(resize(k)),
                    None => pick(self, to_canvas(m)).map(|j| {
                        if self.compositor.scenes[scene].items[j].locked {
                            CursorIcon::NotAllowed
                        } else {
                            CursorIcon::Grab
                        }
                    }),
                },
            };
            if let Some(icon) = icon {
                ui.ctx().set_cursor_icon(icon);
            }
        }

        // ---- Selection outline + handles ----
        let p = ui.painter_at(rect);
        for (a, b) in guides {
            p.line_segment([a, b], Stroke::new(1.0, Color32::from_rgb(255, 80, 200)));
        }
        if let Some(j) = selected {
            if let Some((t, (w, h))) = self.item_geometry(scene, j) {
                let c = t.pixel_corners(w, h).map(to_screen);
                let locked = self.compositor.scenes[scene].items[j].locked;
                let color = if locked { MUTED } else { ACCENT };
                let ring = [c[0], c[1], c[3], c[2], c[0]];
                for pair in ring.windows(2) {
                    p.line_segment([pair[0], pair[1]], Stroke::new(1.5, color));
                }
                if !locked && t.rot == 0.0 {
                    for corner in c {
                        let r = Rect::from_center_size(corner, vec2(9.0, 9.0));
                        p.rect_filled(r, 2.0, Color32::WHITE);
                        p.rect_stroke(r, 2.0, Stroke::new(1.5, color), egui::StrokeKind::Inside);
                    }
                }
            }
        }
    }
}

/// The nine anchor points, as OBS shows them.
const ALIGNMENTS: [(u32, &str); 9] = [
    (ALIGN_TOP | ALIGN_LEFT, "Top left"),
    (ALIGN_TOP, "Top"),
    (ALIGN_TOP | ALIGN_RIGHT, "Top right"),
    (ALIGN_LEFT, "Left"),
    (0, "Center"),
    (ALIGN_RIGHT, "Right"),
    (ALIGN_BOTTOM | ALIGN_LEFT, "Bottom left"),
    (ALIGN_BOTTOM, "Bottom"),
    (ALIGN_BOTTOM | ALIGN_RIGHT, "Bottom right"),
];

const BOUNDS: [(Bounds, &str); 7] = [
    (Bounds::None, "No bounds"),
    (Bounds::Stretch, "Stretch to bounds"),
    (Bounds::ScaleInner, "Scale to inner bounds"),
    (Bounds::ScaleOuter, "Scale to outer bounds"),
    (Bounds::ScaleToWidth, "Scale to width of bounds"),
    (Bounds::ScaleToHeight, "Scale to height of bounds"),
    (Bounds::MaxOnly, "Maximum size only"),
];

fn align_name(a: u32) -> &'static str {
    ALIGNMENTS
        .iter()
        .find(|(v, _)| *v == a)
        .map(|(_, n)| *n)
        .unwrap_or("Custom")
}

impl ObsNextApp {
    /// Start interacting with a source of the edited scene (keyboard focus
    /// goes to it).
    pub(super) fn start_interact(&mut self, source_id: u64) {
        self.stop_interact();
        crate::core::plugin_runtime::interact(
            source_id,
            crate::plugin_protocol::InteractEvent::Focus { on: true },
        );
        self.interact = Some(Interact::new(source_id));
    }

    pub(super) fn stop_interact(&mut self) {
        use crate::plugin_protocol::InteractEvent as E;
        if let Some(st) = self.interact.take() {
            let id = st.source_id;
            crate::core::plugin_runtime::interact(
                id,
                E::Move {
                    x: 0,
                    y: 0,
                    modifiers: 0,
                    leave: true,
                },
            );
            crate::core::plugin_runtime::interact(id, E::Focus { on: false });
        }
    }

    /// The canvas while interacting: pointer and keys go to the source, in
    /// its own pixels. Esc (or Done) ends it.
    fn interact_canvas(&mut self, ui: &mut Ui, rect: Rect, scene: usize) {
        use crate::plugin_protocol::InteractEvent as E;
        let Some(id) = self.interact.as_ref().map(|s| s.source_id) else {
            return;
        };
        let Some(j) = self.compositor.scenes[scene]
            .items
            .iter()
            .position(|it| it.source.id == id)
        else {
            // Not in the edited scene (removed, or another scene picked).
            self.stop_interact();
            return;
        };
        let name = self.compositor.scenes[scene].items[j].source.name.clone();
        let (cw, ch) = crate::core::video::canvas_f();
        let to_canvas = |p: Pos2| -> [f32; 2] {
            [
                (p.x - rect.left()) / rect.width() * cw,
                (p.y - rect.top()) / rect.height() * ch,
            ]
        };
        let to_screen = |p: [f32; 2]| -> Pos2 {
            pos2(
                rect.left() + p[0] / cw * rect.width(),
                rect.top() + p[1] / ch * rect.height(),
            )
        };

        let resp = ui.interact(
            rect,
            ui.id().with(("interact_canvas", id)),
            Sense::click_and_drag(),
        );
        // Keep the keyboard (other widgets don't take the typing).
        resp.request_focus();
        let geometry = self.item_geometry(scene, j);

        // Outline + what's going on.
        let p = ui.painter();
        if let Some((t, (w, h))) = &geometry {
            let c = t.pixel_corners(*w, *h).map(to_screen);
            let stroke = Stroke::new(2.0, ACCENT);
            for (a, b) in [(0, 1), (1, 3), (3, 2), (2, 0)] {
                p.line_segment([c[a], c[b]], stroke);
            }
        }
        // Sized to its text, and drawn without moving the panel's layout
        // (the controls below the canvas stay where they are).
        let label = p.layout_no_wrap(
            format!("Interacting with {name} · Esc to stop"),
            font(12.5),
            Color32::WHITE,
        );
        let bar_w = (label.size().x + 24.0).min(rect.width() - 86.0).max(60.0);
        let bar = Rect::from_min_size(rect.left_top() + vec2(10.0, 10.0), vec2(bar_w, 30.0));
        p.rect_filled(bar, 8.0, Color32::from_black_alpha(190));
        p.with_clip_rect(bar.shrink(4.0)).galley(
            pos2(bar.left() + 12.0, bar.center().y - label.size().y / 2.0),
            label,
            Color32::WHITE,
        );
        let done_rect = Rect::from_min_size(bar.right_top() + vec2(6.0, 0.0), vec2(60.0, 30.0));
        let mut done_ui = ui.new_child(egui::UiBuilder::new().max_rect(done_rect));
        let done = done_ui.add_sized(done_rect.size(), egui::Button::new("Done"));

        let Some((t, (w, h))) = geometry else {
            if done.clicked() {
                self.stop_interact();
            }
            return; // no frame yet
        };
        let (events, mods, buttons) = ui.input(|i| {
            (
                i.events.clone(),
                i.modifiers,
                [
                    i.pointer.primary_down(),
                    i.pointer.middle_down(),
                    i.pointer.secondary_down(),
                ],
            )
        });
        let flags = interact_flags(mods, buttons);
        let at = |pos: Pos2, clamp: bool| canvas_to_source(&t, w, h, to_canvas(pos), clamp);
        let mut stop = done.clicked();
        let mut out: Vec<E> = Vec::new();
        let hover = ui.input(|i| i.pointer.hover_pos());
        let key = |text: String, vkey: u32, modifiers: u32| {
            [
                E::Key {
                    modifiers,
                    text: text.clone(),
                    vkey,
                    up: false,
                },
                E::Key {
                    modifiers,
                    text,
                    vkey,
                    up: true,
                },
            ]
        };
        let st = self.interact.as_mut();
        let Some(st) = st else { return };
        for ev in events {
            match ev {
                egui::Event::PointerMoved(pos)
                    if rect.contains(pos) && !done_rect.contains(pos) =>
                {
                    match at(pos, false) {
                        Some(xy) if st.last_move != Some(xy) => {
                            st.last_move = Some(xy);
                            out.push(E::Move {
                                x: xy[0],
                                y: xy[1],
                                modifiers: flags,
                                leave: false,
                            });
                        }
                        Some(_) => {}
                        None if st.last_move.is_some() => {
                            st.last_move = None;
                            out.push(E::Move {
                                x: 0,
                                y: 0,
                                modifiers: flags,
                                leave: true,
                            });
                        }
                        None => {}
                    }
                }
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    ..
                } => {
                    if done_rect.contains(pos) {
                        continue;
                    }
                    let b = match button {
                        egui::PointerButton::Primary => 0,
                        egui::PointerButton::Middle => 1,
                        egui::PointerButton::Secondary => 2,
                        _ => continue,
                    };
                    // Presses on the item; releases anywhere (end of a drag).
                    let Some(xy) = at(pos, !pressed) else {
                        continue;
                    };
                    let clicks = if pressed {
                        let n = match st.last_click {
                            Some((when, p, n))
                                if when.elapsed() < Duration::from_millis(450)
                                    && (p[0] - xy[0]).abs() < 4
                                    && (p[1] - xy[1]).abs() < 4 =>
                            {
                                n + 1
                            }
                            _ => 1,
                        };
                        st.last_click = Some((Instant::now(), xy, n));
                        n
                    } else {
                        st.last_click.map_or(1, |(_, _, n)| n)
                    };
                    out.push(E::Click {
                        x: xy[0],
                        y: xy[1],
                        modifiers: flags,
                        button: b,
                        up: !pressed,
                        clicks,
                    });
                }
                egui::Event::MouseWheel { unit, delta, .. } => {
                    let Some(xy) = hover.and_then(|p| at(p, false)) else {
                        continue;
                    };
                    // Like Qt's angle delta: 120 per wheel notch.
                    let k = match unit {
                        egui::MouseWheelUnit::Point => 1.0,
                        egui::MouseWheelUnit::Line => 120.0,
                        egui::MouseWheelUnit::Page => 360.0,
                    };
                    out.push(E::Wheel {
                        x: xy[0],
                        y: xy[1],
                        modifiers: flags,
                        dx: (delta.x * k) as i32,
                        dy: (delta.y * k) as i32,
                    });
                }
                egui::Event::Text(text) => {
                    for c in text.chars() {
                        out.extend(key(c.to_string(), 0, flags));
                    }
                }
                egui::Event::Paste(text) => {
                    for c in text.chars() {
                        out.extend(key(c.to_string(), 0, flags));
                    }
                }
                egui::Event::Copy => out.extend(key(String::new(), 'C' as u32, flags)),
                egui::Event::Cut => out.extend(key(String::new(), 'X' as u32, flags)),
                egui::Event::Key {
                    key: egui::Key::Escape,
                    pressed: true,
                    ..
                } => stop = true,
                egui::Event::Key {
                    key: k,
                    pressed,
                    modifiers,
                    ..
                } => {
                    let vkey = virtual_key(k).or_else(|| {
                        // Letters only as shortcuts (typing comes as text).
                        (modifiers.ctrl || modifiers.command)
                            .then(|| letter_key(k))
                            .flatten()
                    });
                    if let Some(vkey) = vkey {
                        out.push(E::Key {
                            modifiers: interact_flags(modifiers, buttons),
                            text: String::new(),
                            vkey,
                            up: !pressed,
                        });
                    }
                }
                _ => {}
            }
        }
        for e in out {
            crate::core::plugin_runtime::interact(id, e);
        }
        ui.ctx().set_cursor_icon(CursorIcon::Default);
        if stop {
            self.stop_interact();
        }
    }

    fn set_item_transform(&mut self, scene: usize, item: usize, t: Option<Transform>) {
        if let Some(it) = self
            .compositor
            .scenes
            .get_mut(scene)
            .and_then(|s| s.items.get_mut(item))
        {
            if !it.locked {
                it.transform = t;
            }
        }
    }

    /// Right-click menu on the canvas (acts on the selected item).
    /// Returns true when the menu should close.
    fn canvas_menu(&mut self, ui: &mut Ui, scene: usize) -> bool {
        let mut close = false;
        let Some(j) = self.selected_source else {
            ui.label(RichText::new("Right-click a source to edit it").color(MUTED));
            return false;
        };
        let Some((t, (w, h))) = self.item_geometry(scene, j) else {
            ui.label(RichText::new("Waiting for this source's first frame…").color(MUTED));
            return false;
        };
        let item = &self.compositor.scenes[scene].items[j];
        let (locked, visible, plugin, id, name) = (
            item.locked,
            item.visible,
            item.source.is_plugin(),
            item.source.id,
            item.source.name.clone(),
        );
        ui.label(RichText::new(&name).font(font_sb(13.0)).color(TEXT));
        ui.separator();
        let (cw, ch) = crate::core::video::canvas_f();
        let mut set: Option<Option<Transform>> = None;

        ui.add_enabled_ui(!locked, |ui| {
            if ui.button("Edit transform…").clicked() {
                self.transform_edit = Some(id);
                close = true;
            }
            ui.separator();
            if ui.button("Fit to screen").clicked() {
                set = Some(Some(Transform {
                    pos: [cw / 2.0, ch / 2.0],
                    align: 0,
                    bounds_type: Bounds::ScaleInner,
                    bounds: [cw, ch],
                    bounds_align: 0,
                    ..t
                }));
            }
            if ui.button("Stretch to screen").clicked() {
                set = Some(Some(Transform {
                    pos: [cw / 2.0, ch / 2.0],
                    align: 0,
                    bounds_type: Bounds::Stretch,
                    bounds: [cw, ch],
                    bounds_align: 0,
                    rot: 0.0,
                    ..t
                }));
            }
            let center = |t: Transform, x: bool, y: bool| {
                let r = t.box_rect(w, h);
                let mut t = t;
                if x {
                    t.pos[0] += cw / 2.0 - (r[0] + r[2]) / 2.0;
                }
                if y {
                    t.pos[1] += ch / 2.0 - (r[1] + r[3]) / 2.0;
                }
                t
            };
            if ui.button("Center to screen").clicked() {
                set = Some(Some(center(t, true, true)));
            }
            if ui.button("Center horizontally").clicked() {
                set = Some(Some(center(t, true, false)));
            }
            if ui.button("Center vertically").clicked() {
                set = Some(Some(center(t, false, true)));
            }
            ui.separator();
            if ui.button("Flip horizontal").clicked() {
                set = Some(Some(Transform {
                    scale: [-t.scale[0], t.scale[1]],
                    ..t
                }));
            }
            if ui.button("Flip vertical").clicked() {
                set = Some(Some(Transform {
                    scale: [t.scale[0], -t.scale[1]],
                    ..t
                }));
            }
            for (label, deg) in [
                ("Rotate 90° clockwise", 90.0),
                ("Rotate 90° counter-clockwise", -90.0),
                ("Rotate 180°", 180.0),
            ] {
                if ui.button(label).clicked() {
                    set = Some(Some(Transform {
                        rot: (t.rot + deg).rem_euclid(360.0),
                        ..t
                    }));
                }
            }
            ui.separator();
            if ui.button("Reset transform").clicked() {
                // Plugin sources: native size at the top-left; captures: fit.
                set = Some(plugin.then(Transform::default));
            }
        });
        if let Some(t) = set {
            self.set_item_transform(scene, j, t);
            close = true;
        }
        ui.separator();
        if ui.button(if locked { "Unlock" } else { "Lock" }).clicked() {
            self.compositor.scenes[scene].items[j].locked = !locked;
            close = true;
        }
        if ui.button(if visible { "Hide" } else { "Show" }).clicked() {
            self.compositor.scenes[scene].items[j].visible = !visible;
            close = true;
        }
        if ui.button("Properties & filters…").clicked() {
            self.props_window = Some(super::properties::PropsWindow::new(id));
            close = true;
        }
        if ui
            .add_enabled(
                !locked,
                egui::Button::new(RichText::new("Remove").color(REC)),
            )
            .clicked()
        {
            self.compositor.scenes[scene].remove_item(j);
            self.selected_source = None;
            close = true;
        }
        close
    }

    /// Exact numbers for position, size, rotation, alignment, bounds, crop.
    pub(super) fn transform_window(&mut self, ctx: &Context) {
        let Some(id) = self.transform_edit else {
            return;
        };
        let found = self
            .compositor
            .scenes
            .iter()
            .enumerate()
            .find_map(|(si, s)| {
                s.items
                    .iter()
                    .position(|it| it.source.id == id)
                    .map(|j| (si, j))
            });
        let Some((scene, j)) = found else {
            self.transform_edit = None;
            return;
        };
        let Some((mut t, (w, h))) = self.item_geometry(scene, j) else {
            return;
        };
        let item = &self.compositor.scenes[scene].items[j];
        let (name, locked, plugin) = (
            item.source.name.clone(),
            item.locked,
            item.source.is_plugin(),
        );
        let blend_before = item.blend;
        let mut blend = blend_before;
        let before = t;
        let mut open = true;
        let mut reset = false;

        egui::Window::new(RichText::new(format!("Edit transform — {name}")).font(font_sb(15.0)))
            .id(egui::Id::new(("transform_window", id)))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_pos(ctx.screen_rect().center() - vec2(220.0, 200.0))
            .show(ctx, |ui| {
                if locked {
                    ui.label(RichText::new("This source is locked.").color(WARN));
                }
                ui.add_enabled_ui(!locked, |ui| {
                    egui::Grid::new(("transform_grid", id))
                        .num_columns(2)
                        .spacing(vec2(16.0, 8.0))
                        .min_col_width(110.0)
                        .show(ui, |ui| {
                            let label = |ui: &mut Ui, s: &str| {
                                ui.label(RichText::new(s).color(TEXT_DIM));
                            };
                            label(ui, "Position");
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::DragValue::new(&mut t.pos[0])
                                        .speed(1.0)
                                        .prefix("x ")
                                        .suffix(" px"),
                                );
                                ui.add(
                                    egui::DragValue::new(&mut t.pos[1])
                                        .speed(1.0)
                                        .prefix("y ")
                                        .suffix(" px"),
                                );
                            });
                            ui.end_row();

                            label(ui, "Rotation");
                            ui.add(
                                egui::DragValue::new(&mut t.rot)
                                    .speed(0.5)
                                    .range(-360.0..=360.0)
                                    .suffix("°"),
                            );
                            ui.end_row();

                            label(ui, "Size");
                            let r = t.box_rect(w, h);
                            let (mut bw, mut bh) = (r[2] - r[0], r[3] - r[1]);
                            let changed = ui
                                .horizontal(|ui| {
                                    let a = ui.add(
                                        egui::DragValue::new(&mut bw)
                                            .speed(1.0)
                                            .range(1.0..=16384.0)
                                            .prefix("w ")
                                            .suffix(" px"),
                                    );
                                    let b = ui.add(
                                        egui::DragValue::new(&mut bh)
                                            .speed(1.0)
                                            .range(1.0..=16384.0)
                                            .prefix("h ")
                                            .suffix(" px"),
                                    );
                                    a.changed() || b.changed()
                                })
                                .inner;
                            if changed {
                                t.set_box_rect(w, h, [r[0], r[1], r[0] + bw, r[1] + bh]);
                            }
                            ui.end_row();

                            label(ui, "Positional alignment");
                            let mut align = t.align;
                            egui::ComboBox::from_id_salt(("align", id))
                                .selected_text(align_name(align))
                                .show_ui(ui, |ui| {
                                    for (v, n) in ALIGNMENTS {
                                        ui.selectable_value(&mut align, v, n);
                                    }
                                });
                            if align != t.align {
                                // Keep the item where it is; only the anchor moves.
                                let r = t.box_rect(w, h);
                                t.align = align;
                                t.set_box_rect(w, h, r);
                            }
                            ui.end_row();

                            label(ui, "Bounding box");
                            let mut bt = t.bounds_type;
                            egui::ComboBox::from_id_salt(("bounds", id))
                                .selected_text(
                                    BOUNDS
                                        .iter()
                                        .find(|(b, _)| *b == bt)
                                        .map(|(_, n)| *n)
                                        .unwrap_or(""),
                                )
                                .show_ui(ui, |ui| {
                                    for (b, n) in BOUNDS {
                                        ui.selectable_value(&mut bt, b, n);
                                    }
                                });
                            if bt != t.bounds_type {
                                // Start the bounds at the item's current box.
                                let r = t.box_rect(w, h);
                                if t.bounds_type == Bounds::None {
                                    t.bounds = [r[2] - r[0], r[3] - r[1]];
                                } else if bt == Bounds::None {
                                    t.scale =
                                        [1.0f32.copysign(t.scale[0]), 1.0f32.copysign(t.scale[1])];
                                }
                                t.bounds_type = bt;
                                if bt == Bounds::None {
                                    t.set_box_rect(w, h, r);
                                }
                            }
                            ui.end_row();

                            if t.bounds_type != Bounds::None {
                                label(ui, "Bounds alignment");
                                let mut ba = t.bounds_align;
                                egui::ComboBox::from_id_salt(("bounds_align", id))
                                    .selected_text(align_name(ba))
                                    .show_ui(ui, |ui| {
                                        for (v, n) in ALIGNMENTS {
                                            ui.selectable_value(&mut ba, v, n);
                                        }
                                    });
                                t.bounds_align = ba;
                                ui.end_row();
                            }

                            label(ui, "Crop");
                            ui.horizontal(|ui| {
                                for (k, p) in ["L ", "T ", "R ", "B "].iter().enumerate() {
                                    let max = if k % 2 == 0 { w } else { h };
                                    ui.add(
                                        egui::DragValue::new(&mut t.crop[k])
                                            .range(0..=max.saturating_sub(1))
                                            .prefix(*p),
                                    );
                                }
                            });
                            ui.end_row();

                            label(ui, "Blend mode");
                            egui::ComboBox::from_id_salt(("blend", id))
                                .selected_text(blend.label())
                                .show_ui(ui, |ui| {
                                    for mode in crate::core::gpu::BlendMode::ALL {
                                        ui.selectable_value(&mut blend, mode, mode.label());
                                    }
                                });
                            ui.end_row();
                        });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Reset").clicked() {
                            reset = true;
                        }
                        ui.label(
                            RichText::new({
                                let (cw, ch) = crate::core::video::canvas();
                                format!("Source: {w}×{h} px · canvas {cw}×{ch}")
                            })
                            .font(font(12.0))
                            .color(MUTED),
                        );
                    });
                });
            });

        if blend != blend_before && !locked {
            if let Some(item) = self.compositor.scenes[scene].items.get_mut(j) {
                item.blend = blend;
            }
        }
        if reset {
            self.set_item_transform(scene, j, plugin.then(Transform::default));
        } else if t != before {
            self.set_item_transform(scene, j, Some(t));
        }
        if !open {
            self.transform_edit = None;
        }
    }
}
