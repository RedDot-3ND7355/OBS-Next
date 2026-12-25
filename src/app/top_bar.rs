//! Top bar: brand, Studio / Settings / Help navigation, live timers,
//! profile chip and the main menu (import, panels, layouts).

use crate::ui::widgets::Named;
use super::*;
use crate::ui::icons::Icon;
use crate::ui::theme::*;
use egui::{
    pos2, vec2, Align, Align2, Color32, Layout, Margin, PopupCloseBehavior, Rect, RichText, Sense,
    Stroke, Ui,
};

enum MenuAction {
    Undo,
    Redo,
    Projector(super::projectors::ProjectorKind),
    Screenshot,
    Wizard,
    Import,
    Logs,
    CheckUpdates,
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
                    .fill(egui::Color32::TRANSPARENT)
                    // No right margin: window controls sit flush with the edge.
                    .inner_margin(Margin {
                        left: 18,
                        right: 0,
                        top: 0,
                        bottom: 0,
                    }),
            )
            .show(ctx, |ui| {
                let full = ui.max_rect();
                ui.painter().hline(
                    (full.left() - 18.0)..=full.right(),
                    full.bottom() - 0.5,
                    Stroke::new(1.0, BORDER),
                );

                // Title-bar drag / double-click-to-maximize. Registered before the
                // widgets so buttons and tabs placed on top still get their clicks.
                let drag = ui.interact(
                    full.expand2(vec2(18.0, 0.0)),
                    ui.id().with("title_bar_drag"),
                    // Not in the Tab order: there's nothing to do there by keyboard.
                    Sense::CLICK | Sense::DRAG,
                );
                let near_top_edge = ctx
                    .input(|i| i.pointer.press_origin())
                    .is_some_and(|p| p.y - ctx.screen_rect().top() < RESIZE_GRIP);
                if drag.double_clicked() {
                    toggle_maximized(ctx);
                } else if drag.drag_started_by(egui::PointerButton::Primary) && !near_top_edge {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }

                ui.horizontal_centered(|ui| {
                    widgets::logo(ui, 30.0, BG);
                    ui.add_space(4.0);
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.label(RichText::new("OBS").font(font_brand(19.0)).color(TEXT));
                    ui.label(RichText::new("Next").font(font_brand(19.0)).color(ACCENT));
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
                        ui.spacing_mut().item_spacing.x = 0.0;
                        window_controls(ui, ctx);
                        ui.add_space(10.0);
                        ui.spacing_mut().item_spacing.x = 8.0;
                        self.main_menu(ui);
                        ui.add_space(10.0);
                        self.timers(ui);
                        ui.add_space(14.0);
                        self.profile_chip(ui);
                        ui.add_space(12.0);
                        self.update_chip(ui);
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

        if let Some(t) = self.record_elapsed() {
            ui.add_space(10.0);
            let paused = self.is_record_paused();
            let blink = (self.clock.elapsed().as_secs_f32() * 1.6).sin() > -0.3;
            widgets::pill(
                ui,
                &format!(
                    "{} {}",
                    if paused { "PAUSED" } else { "REC" },
                    widgets::format_hms(t)
                ),
                TEXT,
                REC.linear_multiply(if paused { 0.1 } else { 0.22 }),
                Some(if blink && !paused {
                    REC
                } else {
                    REC.linear_multiply(0.3)
                }),
            );
        }
    }

    fn profile_chip(&mut self, ui: &mut Ui) {
        let live = self.is_streaming();
        let (rect, resp) = ui.allocate_exact_size(vec2(178.0, 42.0), Sense::click());
        widgets::accessible(ui, rect, &resp, "Account and profile");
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
        let mut close_menu = false;
        let mut import = false;
        widgets::popup_menu(
            ui,
            &resp,
            id,
            PopupCloseBehavior::CloseOnClickOutside,
            |ui| {
                widgets::menu_label(ui, "PROFILE");
                if self.library_ui(ui, super::library::LibKind::Profile) {
                    close_menu = true;
                }
                ui.add_space(4.0);
                widgets::menu_separator(ui);
                widgets::menu_label(ui, "SCENE COLLECTION");
                if self.library_ui(ui, super::library::LibKind::Collection) {
                    close_menu = true;
                }
                ui.add_space(4.0);
                widgets::menu_separator(ui);
                if widgets::menu_item(ui, Some(Icon::Folder), "Import from OBS Studio…").clicked()
                {
                    import = true;
                }
                if widgets::menu_item(ui, Some(Icon::Gear), "Output settings").clicked() {
                    open_settings = true;
                }
            },
        );
        if open_settings {
            widgets::close_popup(ui);
            self.open_settings(SettingsPage::Output);
        }
        if close_menu {
            widgets::close_popup(ui);
        }
        if import {
            widgets::close_popup(ui);
            self.show_import_dialog = true;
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
        let (can_undo, can_redo) = (self.can_undo(), self.can_redo());
        let mut action = None;

        widgets::popup_menu(
            ui,
            &resp,
            id,
            PopupCloseBehavior::CloseOnClickOutside,
            |ui| {
                widgets::menu_label(ui, "EDIT");
                if ui
                    .add_enabled_ui(can_undo, |ui| {
                        widgets::menu_item(ui, Some(Icon::ChevronLeft), "Undo  (Ctrl+Z)")
                    })
                    .inner
                    .clicked()
                {
                    action = Some(MenuAction::Undo);
                }
                if ui
                    .add_enabled_ui(can_redo, |ui| {
                        widgets::menu_item(ui, Some(Icon::ChevronRight), "Redo  (Ctrl+Y)")
                    })
                    .inner
                    .clicked()
                {
                    action = Some(MenuAction::Redo);
                }
                widgets::menu_separator(ui);
                if widgets::menu_item(ui, Some(Icon::Folder), "Import OBS scene collection…")
                    .clicked()
                {
                    action = Some(MenuAction::Import);
                }
                if widgets::menu_item(ui, Some(Icon::Help), "Setup wizard…").clicked() {
                    action = Some(MenuAction::Wizard);
                }
                if widgets::menu_item(ui, Some(Icon::Info), "View logs…").clicked() {
                    action = Some(MenuAction::Logs);
                }
                if widgets::menu_item(ui, Some(Icon::Refresh), "Check for updates…").clicked() {
                    action = Some(MenuAction::CheckUpdates);
                }
                widgets::menu_separator(ui);
                widgets::menu_label(ui, "PANELS");
                for (panel, open) in &panels {
                    if widgets::menu_check(ui, *open, panel.title()).clicked() {
                        action = Some(MenuAction::TogglePanel(panel.clone()));
                    }
                }
                widgets::menu_separator(ui);
                widgets::menu_label(ui, "VIEW");
                {
                    use super::projectors::ProjectorKind as K;
                    for (kind, label) in [
                        (K::Program, "Program projector"),
                        (K::Preview, "Preview projector"),
                        (K::Multiview, "Multiview projector"),
                    ] {
                        if widgets::menu_item(ui, Some(Icon::Monitor), label).clicked() {
                            action = Some(MenuAction::Projector(kind));
                        }
                    }
                }
                if widgets::menu_item(ui, Some(Icon::Image), "Screenshot of Program").clicked() {
                    action = Some(MenuAction::Screenshot);
                }
                widgets::menu_separator(ui);
                widgets::menu_label(ui, "LAYOUTS");
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.layout_name_buf)
                            .hint_text("Layout name")
                            .desired_width(widgets::MENU_WIDTH - 84.0),
                    ).named("Layout name");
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
            MenuAction::Projector(kind) => {
                widgets::close_popup(ui);
                self.open_projector(kind);
            }
            MenuAction::Wizard => {
                widgets::close_popup(ui);
                self.wizard = Some(super::wizard::Wizard::new());
            }
            MenuAction::Logs => {
                widgets::close_popup(ui);
                self.support.logs = Some(super::support::LogViewer::open(None));
            }
            MenuAction::CheckUpdates => {
                widgets::close_popup(ui);
                self.check_for_updates(ui.ctx());
            }
            MenuAction::Screenshot => {
                widgets::close_popup(ui);
                self.take_screenshot();
            }
            MenuAction::Undo => {
                widgets::close_popup(ui);
                self.undo();
            }
            MenuAction::Redo => {
                widgets::close_popup(ui);
                self.redo();
            }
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
                self.floating.clear();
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

// ---------------------------------------------------------------------------
// Custom window chrome (the native title bar is disabled in main.rs)
// ---------------------------------------------------------------------------

/// Width of the invisible resize border around the undecorated window.
const RESIZE_GRIP: f32 = 6.0;

pub(super) fn is_maximized(ctx: &Context) -> bool {
    ctx.input(|i| i.viewport().maximized.unwrap_or(false))
}

fn toggle_maximized(ctx: &Context) {
    let max = is_maximized(ctx);
    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
}

/// Minimize / maximize-restore / close, Windows-style (full height, 46px wide).
fn window_controls(ui: &mut Ui, ctx: &Context) {
    let h = ui.available_height();
    let maximized = is_maximized(ctx);
    // Right-to-left: close is added first so it ends up rightmost. The
    // places are taken first and the buttons made left to right, so Tab
    // visits them in the order they're seen.
    let buttons = [
        (Icon::Close, "Close", true),
        (
            if maximized {
                Icon::WinRestore
            } else {
                Icon::WinMaximize
            },
            if maximized { "Restore" } else { "Maximize" },
            false,
        ),
        (Icon::WinMinimize, "Minimize", false),
    ];
    let rects: Vec<Rect> = buttons
        .iter()
        .map(|_| ui.allocate_exact_size(vec2(46.0, h), Sense::hover()).0)
        .collect();
    for ((icon, tip, is_close), rect) in buttons.into_iter().zip(rects).rev() {
        let resp = ui.interact(rect, ui.id().with(("window_control", tip)), Sense::click());
        widgets::accessible(ui, rect, &resp, tip);
        let hovered = resp.hovered();
        let p = ui.painter();
        if hovered {
            // With native corners Windows clips the window itself, so a square
            // highlight follows its exact curve; a painted radius wouldn't match.
            let corner = if is_close && !maximized && !native_corners() {
                egui::CornerRadius {
                    nw: 0,
                    ne: WINDOW_RADIUS as u8,
                    sw: 0,
                    se: 0,
                }
            } else {
                egui::CornerRadius::ZERO
            };
            p.rect_filled(rect, corner, if is_close { REC } else { SURFACE_HI });
        }
        let color = if hovered && is_close {
            Color32::WHITE
        } else if hovered {
            TEXT
        } else {
            TEXT_DIM
        };
        crate::ui::icons::paint(
            p,
            Rect::from_center_size(rect.center(), vec2(13.0, 13.0)),
            icon,
            color,
        );
        if resp.on_hover_text(tip).clicked() {
            match icon {
                Icon::Close => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                Icon::WinMinimize => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                _ => toggle_maximized(ctx),
            }
        }
    }
}

/// Set when Windows rounds (and outlines) the window itself.
static NATIVE_CORNERS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(super) fn native_corners() -> bool {
    NATIVE_CORNERS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Rounded window corners from the OS (Windows 11).
///
/// The DX12 renderer can't present a transparent window, so painted rounded
/// corners would show square dark edges. Windows 11 instead clips the window
/// to smooth, anti-aliased rounded corners (with its shadow) and draws the
/// 1px outline along the curve. On Windows 10 this simply does nothing.
pub(crate) fn round_window_corners(cc: &eframe::CreationContext<'_>) {
    #[cfg(windows)]
    {
        use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
        let Ok(handle) = cc.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(h) = handle.as_raw() else {
            return;
        };
        if round_hwnd(h.hwnd.get()) {
            NATIVE_CORNERS.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
    #[cfg(not(windows))]
    let _ = cc;
}

/// Pop-out windows: find our window by its (unique) title and round it.
pub(crate) fn round_window_titled(title: &str) -> bool {
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        extern "system" {
            fn FindWindowW(class: *const u16, title: *const u16) -> isize;
        }
        let wide: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        let hwnd = unsafe { FindWindowW(std::ptr::null(), wide.as_ptr()) };
        hwnd != 0 && round_hwnd(hwnd)
    }
    #[cfg(not(windows))]
    {
        let _ = title;
        false
    }
}

/// Windows 11: rounded, anti-aliased corners (with shadow) and a 1px
/// border in our color along the curve. Returns false on Windows 10.
#[cfg(windows)]
fn round_hwnd(hwnd: isize) -> bool {
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            attr: u32,
            value: *const std::ffi::c_void,
            size: u32,
        ) -> i32;
    }
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWCP_ROUND: u32 = 2;
    // COLORREF is 0x00BBGGRR.
    let border: u32 =
        (BORDER_HI.b() as u32) << 16 | (BORDER_HI.g() as u32) << 8 | BORDER_HI.r() as u32;
    unsafe {
        let ok = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &DWMWCP_ROUND as *const u32 as *const _,
            4,
        ) >= 0;
        if ok {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &border as *const u32 as *const _,
                4,
            );
        }
        ok
    }
}

impl ObsNextApp {
    /// Rounded window background, painted under every panel (panels are
    /// transparent). Square when maximized, or when the OS rounds the window.
    pub(super) fn paint_window_background(&mut self, ctx: &Context) {
        let radius = if is_maximized(ctx) || native_corners() {
            0.0
        } else {
            WINDOW_RADIUS
        };
        ctx.layer_painter(egui::LayerId::background())
            .rect_filled(ctx.screen_rect(), radius, BG);
    }

    /// Edge resizing and a 1px outline, since the OS frame is gone.
    pub(super) fn window_frame(&mut self, ctx: &Context) {
        if is_maximized(ctx) {
            return;
        }
        let screen = ctx.screen_rect();
        // With native corners, Windows draws the outline along its curve.
        if !native_corners() {
            ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("window_outline"),
            ))
            .rect_stroke(
                screen,
                WINDOW_RADIUS,
                Stroke::new(1.0, BORDER_HI),
                egui::StrokeKind::Inside,
            );
        }

        resize_edges(ctx);
    }
}

/// Resizing a window without an OS frame by its edges (cursor + drag).
/// True while the pointer is on an edge.
pub(super) fn resize_edges(ctx: &Context) -> bool {
    {
        let screen = ctx.screen_rect();
        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
            return false;
        };
        let g = RESIZE_GRIP;
        let left = pos.x - screen.left() < g;
        let right = screen.right() - pos.x < g;
        let top = pos.y - screen.top() < g;
        let bottom = screen.bottom() - pos.y < g;

        use egui::viewport::ResizeDirection as Dir;
        use egui::CursorIcon as Cur;
        let edge = match (left, right, top, bottom) {
            (true, _, true, _) => Some((Dir::NorthWest, Cur::ResizeNorthWest)),
            (_, true, true, _) => Some((Dir::NorthEast, Cur::ResizeNorthEast)),
            (true, _, _, true) => Some((Dir::SouthWest, Cur::ResizeSouthWest)),
            (_, true, _, true) => Some((Dir::SouthEast, Cur::ResizeSouthEast)),
            (true, _, _, _) => Some((Dir::West, Cur::ResizeWest)),
            (_, true, _, _) => Some((Dir::East, Cur::ResizeEast)),
            (_, _, true, _) => Some((Dir::North, Cur::ResizeNorth)),
            (_, _, _, true) => Some((Dir::South, Cur::ResizeSouth)),
            _ => None,
        };
        if let Some((dir, cursor)) = edge {
            ctx.set_cursor_icon(cursor);
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            }
        }
        edge.is_some()
    }
}
