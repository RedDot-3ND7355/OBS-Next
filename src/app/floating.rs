//! Pop-out panels: any panel can live in its own OS window, and each of
//! those windows is a full dock (tabs, splits) of its own.
//!
//! How it works: egui_dock lets a tab be torn off into a floating window
//! inside the main window (drag a tab out, or right-click → Eject). As soon
//! as that window is dropped, it's turned into a real OS window (an egui
//! viewport) at the same spot, so it can go anywhere: another monitor,
//! next to the game… The "Dock" button (or closing the window) puts its tabs
//! back into the main window. Floating windows are restored on launch.

use super::*;
use crate::ui::icons::Icon;
use crate::ui::theme::*;
use egui::{
    pos2, vec2, Align, Layout, Pos2, Rect, RichText, Sense, Vec2, ViewportBuilder, ViewportId,
};
use egui_dock::SurfaceIndex;

#[derive(Serialize, Deserialize)]
pub(crate) struct FloatingPanel {
    pub id: u64,
    pub dock: DockState<Panel>,
    /// Outer position + size on the desktop (points): x, y, w, h.
    pub rect: [f32; 4],
    /// Where the OS window was opened (kept fixed so moving it by hand isn't
    /// fought by re-applying a position every frame).
    #[serde(skip, default)]
    spawn: Option<[f32; 4]>,
    /// Windows rounded its corners (retried until the OS window exists).
    #[serde(skip, default)]
    rounded: bool,
    /// Header drag in progress: (cursor, window position) when it started.
    #[serde(skip, default)]
    drag_from: Option<(Pos2, Pos2)>,
}

/// From a tab's right-click menu.
#[derive(Clone, Copy, Debug)]
pub(crate) enum TabAction {
    /// Desktop position to open the window at.
    PopOut(Pos2),
    DockMain,
}

/// The mouse position on the desktop (points), from any viewport.
pub(crate) fn pointer_on_desktop(ctx: &Context) -> Pos2 {
    let origin = ctx
        .input(|i| i.viewport().inner_rect.map(|r| r.min))
        .unwrap_or(Pos2::ZERO);
    let p = ctx
        .input(|i| i.pointer.latest_pos())
        .unwrap_or(pos2(80.0, 80.0));
    origin + p.to_vec2()
}

/// Saved with the workspace (main dock + floating windows).
#[derive(Serialize, Deserialize)]
pub(crate) struct Workspace {
    pub main: DockState<Panel>,
    #[serde(default)]
    pub floating: Vec<FloatingPanel>,
}

fn workspace_path() -> PathBuf {
    crate::app_config_dir().join("workspace.json")
}

/// Turn egui_dock's in-window floating surfaces into (tabs, desktop rect),
/// removing them from `dock`. Waits until the user lets go of the window.
/// Remove every copy of `tab` from `dock`, leaving the rest of the layout.
fn remove_all(dock: &mut DockState<Panel>, tab: &Panel) {
    while let Some(loc) = dock.find_tab(tab) {
        if dock.remove_tab(loc).is_none() {
            break;
        }
    }
}

/// The layout still holds at least one panel.
pub(super) fn has_tabs(dock: &DockState<Panel>) -> bool {
    dock.iter_all_tabs().next().is_some()
}

fn take_torn_off(
    dock: &mut DockState<Panel>,
    origin: Pos2,
    pointer: Option<Pos2>,
    mouse_down: bool,
    os_cursor: Option<Pos2>,
) -> Vec<Torn> {
    let mut out = Vec::new();
    if mouse_down {
        return out; // still being dragged: wait for the drop
    }
    for i in 1..dock.surfaces_count() {
        let surface = SurfaceIndex(i);
        let rect = match dock.get_window_state(surface) {
            Some(ws) if ws.rect().is_positive() && ws.rect().is_finite() => ws.rect(),
            // Not laid out yet: open it under the mouse.
            Some(_) => Rect::from_min_size(pointer.unwrap_or(pos2(80.0, 80.0)), vec2(480.0, 360.0)),
            None => continue,
        };
        let tabs: Vec<Panel> = dock
            .iter_all_tabs()
            .filter(|((s, _), _)| *s == surface)
            .map(|(_, t)| t.clone())
            .collect();
        if tabs.is_empty() {
            continue;
        }
        dock.remove_surface(surface);
        out.push(Torn {
            tabs,
            rect: rect.translate(origin.to_vec2()),
            // egui loses the pointer outside the window; the OS doesn't.
            drop: os_cursor.or(pointer.map(|p| origin + p.to_vec2())),
        });
    }
    out
}

/// Tabs torn off a window: where they'd open, and where they were dropped
/// (on the desktop) to dock them into another window instead.
struct Torn {
    tabs: Vec<Panel>,
    rect: Rect,
    drop: Option<Pos2>,
}

/// One of OBS Next's OS windows.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum WinId {
    Main,
    Float(u64),
}

/// Snap distance for windows, in points.
const SNAP: f32 = 14.0;

/// Snap a window at `pos` (size `size`) to the monitor's work area and to
/// other windows' edges (side by side, or aligned).
fn snap_window(pos: Pos2, size: Vec2, others: &[Rect], work: Option<Rect>) -> Pos2 {
    let me = Rect::from_min_size(pos, size);
    let mut best_x: Option<f32> = None;
    let mut best_y: Option<f32> = None;
    let mut try_x = |d: f32| {
        if d.abs() < SNAP && best_x.map_or(true, |b: f32| d.abs() < b.abs()) {
            best_x = Some(d);
        }
    };
    if let Some(w) = work {
        try_x(w.left() - me.left());
        try_x(w.right() - me.right());
    }
    for o in others {
        let overlap_y = me.top() < o.bottom() + SNAP && me.bottom() > o.top() - SNAP;
        if overlap_y {
            try_x(o.right() - me.left()); // to their right side
            try_x(o.left() - me.right()); // to their left side
            try_x(o.left() - me.left()); // aligned left edges
            try_x(o.right() - me.right()); // aligned right edges
        }
    }
    let mut try_y = |d: f32| {
        if d.abs() < SNAP && best_y.map_or(true, |b: f32| d.abs() < b.abs()) {
            best_y = Some(d);
        }
    };
    if let Some(w) = work {
        try_y(w.top() - me.top());
        try_y(w.bottom() - me.bottom());
    }
    for o in others {
        let overlap_x = me.left() < o.right() + SNAP && me.right() > o.left() - SNAP;
        if overlap_x {
            try_y(o.bottom() - me.top());
            try_y(o.top() - me.bottom());
            try_y(o.top() - me.top());
            try_y(o.bottom() - me.bottom());
        }
    }
    pos + vec2(best_x.unwrap_or(0.0), best_y.unwrap_or(0.0))
}

/// Mouse position and monitor work area on the desktop, in points.
mod desktop {
    use egui::{pos2, Pos2, Rect};

    #[cfg(windows)]
    mod ffi {
        #[repr(C)]
        #[derive(Default, Clone, Copy)]
        pub struct Point {
            pub x: i32,
            pub y: i32,
        }
        #[repr(C)]
        #[derive(Default, Clone, Copy)]
        pub struct WinRect {
            pub left: i32,
            pub top: i32,
            pub right: i32,
            pub bottom: i32,
        }
        #[repr(C)]
        #[derive(Default)]
        pub struct MonitorInfo {
            pub size: u32,
            pub monitor: WinRect,
            pub work: WinRect,
            pub flags: u32,
        }
        #[link(name = "user32")]
        extern "system" {
            pub fn GetCursorPos(p: *mut Point) -> i32;
            pub fn MonitorFromPoint(p: Point, flags: u32) -> isize;
            pub fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
        }
    }

    /// The OS cursor (stays right while the window moves under it).
    pub fn cursor(ppp: f32) -> Option<Pos2> {
        #[cfg(windows)]
        unsafe {
            let mut p = ffi::Point::default();
            if ffi::GetCursorPos(&mut p) != 0 {
                return Some(pos2(p.x as f32 / ppp, p.y as f32 / ppp));
            }
        }
        let _ = ppp;
        None
    }

    /// Work area (screen minus taskbar) of the monitor containing `at`.
    pub fn work_area(at: Pos2, ppp: f32) -> Option<Rect> {
        #[cfg(windows)]
        unsafe {
            let p = ffi::Point {
                x: (at.x * ppp) as i32,
                y: (at.y * ppp) as i32,
            };
            let monitor = ffi::MonitorFromPoint(p, 2); // MONITOR_DEFAULTTONEAREST
            let mut info = ffi::MonitorInfo {
                size: std::mem::size_of::<ffi::MonitorInfo>() as u32,
                ..Default::default()
            };
            if monitor != 0 && ffi::GetMonitorInfoW(monitor, &mut info) != 0 {
                let w = info.work;
                return Some(Rect::from_min_max(
                    pos2(w.left as f32 / ppp, w.top as f32 / ppp),
                    pos2(w.right as f32 / ppp, w.bottom as f32 / ppp),
                ));
            }
        }
        let _ = (at, ppp);
        None
    }
}

impl ObsNextApp {
    /// Desktop position of this viewport's content area.
    fn viewport_origin(ctx: &Context) -> Pos2 {
        ctx.input(|i| i.viewport().inner_rect.map(|r| r.min))
            .unwrap_or(Pos2::ZERO)
    }

    pub(super) fn pop_out(&mut self, tabs: Vec<Panel>, rect: Rect) {
        if tabs.is_empty() {
            return;
        }
        self.next_float_id += 1;
        let size = rect.size().max(vec2(320.0, 240.0));
        self.floating.push(FloatingPanel {
            id: self.next_float_id,
            dock: DockState::new(tabs),
            rect: [rect.min.x, rect.min.y - 36.0, size.x, size.y + 36.0],
            spawn: None,
            rounded: false,
            drag_from: None,
        });
    }

    /// After the main dock is drawn: windows torn off it become OS windows.
    pub(super) fn adopt_torn_off(&mut self, dock: &mut DockState<Panel>, ctx: &Context) {
        if let Some((tab, at)) = self.tab_dropped_outside(ctx, dock, WinId::Main) {
            self.place_torn(
                Torn {
                    tabs: vec![tab],
                    rect: Rect::from_min_size(at, vec2(480.0, 360.0)),
                    drop: Some(at),
                },
                WinId::Main,
            );
        }
        let (pointer, down) = ctx.input(|i| (i.pointer.latest_pos(), i.pointer.any_down()));
        let cursor = desktop::cursor(ctx.pixels_per_point());
        for torn in take_torn_off(dock, Self::viewport_origin(ctx), pointer, down, cursor) {
            self.place_torn(torn, WinId::Main);
        }
        self.watch_tab_drag(ctx, WinId::Main);
    }

    /// A tab dragged out of this window and released outside it: take it out
    /// of `dock` and return it with the desktop drop point. Works whether or
    /// not egui_dock tore it off into a floating surface first.
    fn tab_dropped_outside(
        &mut self,
        ctx: &Context,
        dock: &mut DockState<Panel>,
        me: WinId,
    ) -> Option<(Panel, Pos2)> {
        let (pressed, released, origin) = ctx.input(|i| {
            (
                i.pointer.any_pressed(),
                i.pointer.any_released(),
                i.pointer.press_origin(),
            )
        });
        // Was the press on a tab bar? Checked at the press and again when the
        // drag starts (egui_dock focuses the grabbed tab's leaf by then).
        let on_tab_bar = |dock: &mut DockState<Panel>| {
            origin
                .zip(dock.find_active_focused().map(|(r, _)| r))
                .is_some_and(|(p, body)| {
                    let band = Rect::from_min_max(
                        pos2(
                            body.left() - 12.0,
                            body.top() - theme::DOCK_TAB_BAR_HEIGHT - theme::DOCK_BODY_MARGIN - 8.0,
                        ),
                        pos2(body.right() + 12.0, body.top() + 4.0),
                    );
                    band.contains(p)
                })
        };
        if pressed {
            let hit = on_tab_bar(dock);
            self.tab_press.insert(me, hit);
            self.tab_dragging.insert(me, false);
        }
        if ctx.dragged_id().is_some() && self.tab_dragging.get(&me) != Some(&true) {
            if self.tab_press.get(&me) != Some(&true) && on_tab_bar(dock) {
                self.tab_press.insert(me, true);
            }
            if self.tab_press.get(&me) == Some(&true) {
                self.tab_dragging.insert(me, true);
            }
        }
        if !released {
            return None;
        }
        let was_tab_drag =
            self.tab_press.remove(&me) == Some(true) && self.tab_dragging.remove(&me) == Some(true);
        if !was_tab_drag {
            return None;
        }
        let at = desktop::cursor(ctx.pixels_per_point())?;
        if self.drops_on_self(at, me) {
            return None; // dropped inside: egui_dock handled it
        }
        let tab = dock.find_active_focused().map(|(_, t)| t.clone())?;
        // Just this tab (its leaf and an emptied floating surface go too).
        // Not `retain_tabs`: it treats every split node as an empty leaf
        // and removes it, which emptied the whole main window.
        remove_all(dock, &tab);
        Some((tab, at))
    }

    /// Torn-off tabs: into the window they were dropped on, else a new window.
    fn place_torn(&mut self, torn: Torn, from: WinId) {
        match torn.drop.and_then(|p| self.window_at(p, from)) {
            Some(target) => self.dock_into(target, torn.tabs),
            None => self.pop_out(torn.tabs, torn.rect),
        }
    }

    /// Would a drop at `at` land back in window `me`? Pop-outs float above
    /// the main window, so over a pop-out the main window doesn't count.
    fn drops_on_self(&self, at: Pos2, me: WinId) -> bool {
        let inside = self.window_rects.get(&me).is_some_and(|r| r.contains(at));
        let over_popout = matches!(self.window_at(at, me), Some(WinId::Float(_)));
        inside && !(me == WinId::Main && over_popout)
    }

    /// Topmost OBS Next window under a desktop point (pop-outs over main).
    fn window_at(&self, p: Pos2, except: WinId) -> Option<WinId> {
        let hit =
            |id: WinId| id != except && self.window_rects.get(&id).is_some_and(|r| r.contains(p));
        self.floating
            .iter()
            .rev()
            .map(|f| WinId::Float(f.id))
            .find(|id| hit(*id))
            .or_else(|| hit(WinId::Main).then_some(WinId::Main))
    }

    fn dock_into(&mut self, target: WinId, tabs: Vec<Panel>) {
        let dock = match target {
            WinId::Main => self.dock_state.as_mut(),
            WinId::Float(id) => self
                .floating
                .iter_mut()
                .find(|f| f.id == id)
                .map(|f| &mut f.dock),
        };
        match dock {
            Some(dock) => {
                for t in tabs {
                    if dock.find_tab(&t).is_none() {
                        dock.push_to_focused_leaf(t);
                    }
                }
            }
            None => self.pop_out(
                tabs,
                Rect::from_min_size(pos2(120.0, 120.0), vec2(480.0, 360.0)),
            ),
        }
    }

    /// While a tab is dragged past this window's edge, light up the window
    /// it would land in.
    fn watch_tab_drag(&mut self, ctx: &Context, me: WinId) {
        let down = ctx.input(|i| i.pointer.any_down());
        if !down || ctx.dragged_id().is_none() || self.tab_press.get(&me) != Some(&true) {
            return;
        }
        let Some(at) = desktop::cursor(ctx.pixels_per_point()) else {
            return;
        };
        if self.drops_on_self(at, me) {
            return;
        }
        if let Some(target) = self.window_at(at, me) {
            self.next_drop_target = Some(target);
        }
    }

    /// "Drop to add as a tab" highlight on the window under a dragged tab.
    pub(super) fn paint_drop_target(&self, ctx: &Context, me: WinId) {
        if self.drop_target != Some(me) {
            return;
        }
        let rect = ctx.screen_rect().shrink(6.0);
        let p = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("drop_target"),
        ));
        p.rect_filled(rect, 12.0, ACCENT.linear_multiply(0.12));
        p.rect_stroke(
            rect,
            12.0,
            egui::Stroke::new(2.0, ACCENT),
            egui::StrokeKind::Inside,
        );
        p.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Drop to add as a tab",
            font_sb(18.0),
            TEXT,
        );
    }

    /// Apply a tab menu action (after every dock has been drawn).
    fn apply_tab_action(&mut self) {
        let Some((panel, action)) = self.tab_action.take() else {
            return;
        };
        match action {
            TabAction::PopOut(at) => {
                let mut removed = self.floating_remove(&panel);
                if !removed {
                    if let Some(main) = self.dock_state.as_mut() {
                        if let Some(loc) = main.find_tab(&panel) {
                            main.remove_tab(loc);
                            removed = true;
                        }
                    }
                }
                if removed {
                    self.pop_out(
                        vec![panel],
                        Rect::from_min_size(at - vec2(40.0, 10.0), vec2(520.0, 380.0)),
                    );
                }
            }
            TabAction::DockMain => {
                if self.floating_remove(&panel) {
                    if let Some(main) = self.dock_state.as_mut() {
                        main.push_to_focused_leaf(panel);
                    }
                }
            }
        }
        self.floating
            .retain(|f| f.dock.iter_all_tabs().next().is_some());
    }

    pub(super) fn floating_has(&self, panel: &Panel) -> bool {
        self.floating
            .iter()
            .any(|f| f.dock.find_tab(panel).is_some())
    }

    /// Remove a panel from whichever floating window holds it.
    pub(super) fn floating_remove(&mut self, panel: &Panel) -> bool {
        for f in &mut self.floating {
            if let Some(loc) = f.dock.find_tab(panel) {
                f.dock.remove_tab(loc);
                return true;
            }
        }
        false
    }

    fn dock_back(&mut self, f: FloatingPanel) {
        let tabs: Vec<Panel> = f.dock.iter_all_tabs().map(|(_, t)| t.clone()).collect();
        let Some(main) = self.dock_state.as_mut() else {
            return;
        };
        let tabs: Vec<Panel> = tabs
            .into_iter()
            .filter(|t| main.find_tab(t).is_none())
            .collect();
        if tabs.is_empty() {
            return;
        }
        // Every panel was out (or the layout was emptied): start the main
        // window's layout again from these.
        if !has_tabs(main) {
            *main = DockState::new(tabs);
            return;
        }
        for t in tabs {
            if main.find_active_focused().is_some() {
                main.push_to_focused_leaf(t);
            } else {
                // No focused tab (e.g. after a layout change): the first leaf.
                main.push_to_first_leaf(t);
            }
        }
    }

    /// Draw every floating window (its own OS window, rendered each frame).
    pub(super) fn floating_windows(&mut self, ctx: &Context) {
        let mut floats = std::mem::take(&mut self.floating);
        let mut docked: Vec<u64> = Vec::new();
        let mut torn: Vec<(Torn, WinId)> = Vec::new();

        for f in floats.iter_mut() {
            let titles: Vec<&'static str> =
                f.dock.iter_all_tabs().map(|(_, t)| t.title()).collect();
            let title = titles.join(" · ");
            let spawn = *f.spawn.get_or_insert(f.rect);
            let window_title = format!("{title} — OBS Next");
            if !f.rounded {
                // Same rounded corners as the main window (once it exists).
                f.rounded = super::top_bar::round_window_titled(&window_title);
            }
            let builder = ViewportBuilder::default()
                .with_title(window_title.clone())
                .with_position(pos2(spawn[0], spawn[1]))
                .with_inner_size(vec2(spawn[2], spawn[3]))
                .with_min_inner_size(vec2(260.0, 180.0))
                .with_decorations(false)
                .with_transparent(true);
            let vid = ViewportId::from_hash_of(("obsnext-floating", f.id));
            let mut dock_now = false;
            // Other windows to snap to.
            let others: Vec<Rect> = self
                .window_rects
                .iter()
                .filter(|(id, _)| **id != WinId::Float(f.id))
                .map(|(_, r)| *r)
                .collect();

            ctx.show_viewport_immediate(vid, builder, |vctx, _class| {
                self.paint_window_background(vctx);
                crate::ui::widgets::paint_focus_ring(vctx);

                // Header: title (drag to move) + Dock / close.
                egui::TopBottomPanel::top(egui::Id::new(("float_header", f.id)))
                    .exact_height(36.0)
                    .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 0)))
                    .show(vctx, |ui| {
                        let bar = ui.max_rect();
                        let drag = ui.interact(bar, ui.id().with("drag"), Sense::click_and_drag());
                        // Moved by hand (not the OS) so it can snap.
                        let ppp = vctx.pixels_per_point();
                        let outer = vctx.input(|i| i.viewport().outer_rect);
                        if drag.drag_started() {
                            f.drag_from = desktop::cursor(ppp).zip(outer.map(|r| r.min));
                        }
                        if drag.dragged() {
                            if let (Some((c0, w0)), Some(c), Some(outer)) =
                                (f.drag_from, desktop::cursor(ppp), outer)
                            {
                                let want = w0 + (c - c0);
                                let work = desktop::work_area(c, ppp);
                                let at = snap_window(want, outer.size(), &others, work);
                                vctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(at));
                            }
                        }
                        if drag.drag_stopped() {
                            f.drag_from = None;
                        }
                        ui.allocate_ui_with_layout(
                            bar.size(),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                crate::ui::icons::paint(
                                    ui.painter(),
                                    Rect::from_center_size(
                                        pos2(bar.left() + 8.0, bar.center().y),
                                        vec2(14.0, 14.0),
                                    ),
                                    Icon::Layers,
                                    ACCENT,
                                );
                                ui.add_space(20.0);
                                ui.label(RichText::new(&title).font(font_sb(13.5)).color(TEXT));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if widgets::icon_button(
                                        ui,
                                        Icon::Close,
                                        "Close (panels go back to the main window)",
                                    )
                                    .clicked()
                                    {
                                        dock_now = true;
                                    }
                                    if widgets::icon_button(
                                        ui,
                                        Icon::Layout,
                                        "Dock back into the main window",
                                    )
                                    .clicked()
                                    {
                                        dock_now = true;
                                    }
                                });
                            },
                        );
                    });

                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(egui::Color32::TRANSPARENT)
                            .inner_margin(egui::Margin::same(8)),
                    )
                    .show(vctx, |ui| {
                        self.rendering_float = Some(f.id);
                        DockArea::new(&mut f.dock)
                            .id(egui::Id::new(("float_dock", f.id)))
                            .style(theme::dock_style(vctx))
                            .show_leaf_collapse_buttons(false)
                            .show_leaf_close_all_buttons(false)
                            .window_bounds(Rect::EVERYTHING)
                            .show_inside(ui, self);
                        self.rendering_float = None;
                    });
                self.window_frame(vctx);

                // Tabs torn off this window become windows too.
                let (pointer, down) =
                    vctx.input(|i| (i.pointer.latest_pos(), i.pointer.any_down()));
                let me = WinId::Float(f.id);
                if let Some((tab, at)) = self.tab_dropped_outside(vctx, &mut f.dock, me) {
                    torn.push((
                        Torn {
                            tabs: vec![tab],
                            rect: Rect::from_min_size(at, vec2(480.0, 360.0)),
                            drop: Some(at),
                        },
                        me,
                    ));
                }
                let cursor = desktop::cursor(vctx.pixels_per_point());
                torn.extend(
                    take_torn_off(
                        &mut f.dock,
                        Self::viewport_origin(vctx),
                        pointer,
                        down,
                        cursor,
                    )
                    .into_iter()
                    .map(|t| (t, me)),
                );
                self.watch_tab_drag(vctx, WinId::Float(f.id));
                self.paint_drop_target(vctx, WinId::Float(f.id));

                if vctx.input(|i| i.viewport().close_requested()) {
                    dock_now = true;
                }
                if let Some(r) = vctx.input(|i| i.viewport().outer_rect) {
                    f.rect = [r.min.x, r.min.y, r.width(), r.height()];
                    self.window_rects.insert(WinId::Float(f.id), r);
                }
            });

            let empty = f.dock.iter_all_tabs().next().is_none();
            if dock_now || empty {
                docked.push(f.id);
            }
        }

        for f in floats {
            if docked.contains(&f.id) {
                self.dock_back(f);
            } else {
                self.floating.push(f);
            }
        }
        // Windows created meanwhile (pop_out) were pushed to self.floating already.
        for (t, from) in torn {
            self.place_torn(t, from);
        }
        // Forget windows that closed.
        let alive: Vec<WinId> = self.floating.iter().map(|f| WinId::Float(f.id)).collect();
        self.window_rects
            .retain(|id, _| *id == WinId::Main || alive.contains(id));
        self.apply_tab_action();
    }

    // ---- Workspace persistence ----------------------------------------------

    fn workspace_json(&self) -> Option<String> {
        #[derive(Serialize)]
        struct WorkspaceRef<'a> {
            main: &'a DockState<Panel>,
            floating: &'a [FloatingPanel],
        }
        let main = self.dock_state.as_ref()?;
        serde_json::to_string(&WorkspaceRef {
            main,
            floating: &self.floating,
        })
        .ok()
    }

    /// Save the panel arrangement when it changes (checked with the scenes).
    pub(super) fn autosave_workspace(&mut self) {
        let Some(json) = self.workspace_json() else {
            return;
        };
        if json != self.workspace_saved {
            let path = workspace_path();
            let tmp = path.with_extension("json.tmp");
            if fs::create_dir_all(crate::app_config_dir()).is_ok()
                && fs::write(&tmp, &json).is_ok()
                && fs::rename(&tmp, &path).is_ok()
            {
                self.workspace_saved = json;
            }
        }
    }

    pub(super) fn load_workspace(&mut self) {
        let Ok(text) = fs::read_to_string(workspace_path()) else {
            return;
        };
        let Ok(ws) = serde_json::from_str::<Workspace>(&text) else {
            return;
        };
        self.next_float_id = ws.floating.iter().map(|f| f.id).max().unwrap_or(0);
        // A layout saved with no panels in the main window (an older
        // version could empty it): the default layout, minus what's open in
        // floating windows.
        let mut main = ws.main;
        if !has_tabs(&main) {
            main = Self::default_dock();
            for f in &ws.floating {
                for (_, t) in f.dock.iter_all_tabs() {
                    remove_all(&mut main, t);
                }
            }
            if !has_tabs(&main) {
                main = Self::default_dock();
            }
        }
        self.dock_state = Some(main);
        self.floating = ws.floating;
        self.workspace_saved = text;
    }
}
