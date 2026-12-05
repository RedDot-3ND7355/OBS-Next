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
use egui::{pos2, vec2, Align, Layout, Pos2, Rect, RichText, Sense, ViewportBuilder, ViewportId};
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
fn take_torn_off(
    dock: &mut DockState<Panel>,
    origin: Pos2,
    pointer: Option<Pos2>,
    mouse_down: bool,
) -> Vec<(Vec<Panel>, Rect)> {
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
        out.push((tabs, rect.translate(origin.to_vec2())));
    }
    out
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
        });
    }

    /// After the main dock is drawn: windows torn off it become OS windows.
    pub(super) fn adopt_torn_off(&mut self, dock: &mut DockState<Panel>, ctx: &Context) {
        let (pointer, down) = ctx.input(|i| (i.pointer.latest_pos(), i.pointer.any_down()));
        for (tabs, rect) in take_torn_off(dock, Self::viewport_origin(ctx), pointer, down) {
            self.pop_out(tabs, rect);
        }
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
        if let Some(main) = self.dock_state.as_mut() {
            for t in tabs {
                if main.find_tab(&t).is_none() {
                    main.push_to_focused_leaf(t);
                }
            }
        }
    }

    /// Draw every floating window (its own OS window, rendered each frame).
    pub(super) fn floating_windows(&mut self, ctx: &Context) {
        let mut floats = std::mem::take(&mut self.floating);
        let mut docked: Vec<u64> = Vec::new();
        let mut torn: Vec<(Vec<Panel>, Rect)> = Vec::new();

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

            ctx.show_viewport_immediate(vid, builder, |vctx, _class| {
                self.paint_window_background(vctx);

                // Header: title (drag to move) + Dock / close.
                egui::TopBottomPanel::top(egui::Id::new(("float_header", f.id)))
                    .exact_height(36.0)
                    .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 0)))
                    .show(vctx, |ui| {
                        let bar = ui.max_rect();
                        let drag = ui.interact(bar, ui.id().with("drag"), Sense::click_and_drag());
                        if drag.drag_started() {
                            vctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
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
                torn.extend(take_torn_off(
                    &mut f.dock,
                    Self::viewport_origin(vctx),
                    pointer,
                    down,
                ));

                if vctx.input(|i| i.viewport().close_requested()) {
                    dock_now = true;
                }
                if let Some(r) = vctx.input(|i| i.viewport().outer_rect) {
                    f.rect = [r.min.x, r.min.y, r.width(), r.height()];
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
        for (tabs, rect) in torn {
            self.pop_out(tabs, rect);
        }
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
        self.dock_state = Some(ws.main);
        self.floating = ws.floating;
        self.workspace_saved = text;
    }
}
