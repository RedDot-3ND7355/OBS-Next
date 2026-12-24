//! Color tokens, typography and global egui / egui_dock styling.
//!
//! Palette follows the mockups: deep navy surfaces, cool grey text and a
//! single cyan accent. Status colors (live / rec / warn) are reserved for
//! state, never for decoration.

use egui::{
    Color32, Context, CornerRadius, FontDefinitions, FontFamily, FontId, Margin, Stroke, TextStyle,
};

// ---- Surfaces -------------------------------------------------------------
/// App / window background (behind panels).
pub const BG: Color32 = Color32::from_rgb(8, 12, 19);
/// Dock panel body.
pub const PANEL: Color32 = Color32::from_rgb(14, 19, 28);
/// Cards, rows, inputs.
pub const SURFACE: Color32 = Color32::from_rgb(20, 27, 38);
/// Hovered / selected cards and rows.
pub const SURFACE_HI: Color32 = Color32::from_rgb(28, 38, 53);
/// Deepest fill (video canvas, meter troughs, text inputs).
pub const SUNKEN: Color32 = Color32::from_rgb(9, 13, 20);
pub const BORDER: Color32 = Color32::from_rgb(33, 44, 60);
/// Corner radius of the (undecorated) app window: dock panels are rounded 12px
/// and inset 8px, so 20px keeps the corners concentric.
pub const WINDOW_RADIUS: f32 = 20.0;
pub const BORDER_HI: Color32 = Color32::from_rgb(50, 64, 86);

// ---- Text -----------------------------------------------------------------
pub const TEXT: Color32 = Color32::from_rgb(232, 238, 245);
pub const TEXT_DIM: Color32 = Color32::from_rgb(170, 182, 198);
pub const MUTED: Color32 = Color32::from_rgb(116, 130, 150);

// ---- Accent & status ------------------------------------------------------
pub const ACCENT: Color32 = Color32::from_rgb(34, 211, 238);
pub const ACCENT_DEEP: Color32 = Color32::from_rgb(8, 145, 178);
/// Text / icons drawn on top of the accent fill.
pub const ON_ACCENT: Color32 = Color32::from_rgb(3, 22, 30);
pub const LIVE: Color32 = Color32::from_rgb(34, 197, 94);
pub const REC: Color32 = Color32::from_rgb(239, 68, 68);
pub const WARN: Color32 = Color32::from_rgb(234, 179, 8);

// ---- Source-type tints ----------------------------------------------------
pub const VIOLET: Color32 = Color32::from_rgb(139, 92, 246);
pub const BLUE: Color32 = Color32::from_rgb(59, 130, 246);
pub const TEAL: Color32 = Color32::from_rgb(20, 184, 166);
pub const SLATE: Color32 = Color32::from_rgb(100, 116, 139);

/// The wordmark's font ("OBS Next" in the title bar and splash): Chakra
/// Petch Bold, shipped in the app (assets/fonts, SIL Open Font License).
pub fn brand() -> FontFamily {
    FontFamily::Name("brand".into())
}

pub fn font_brand(size: f32) -> FontId {
    FontId::new(size, brand())
}

/// Semibold family (Segoe UI Semibold on Windows, falls back to the default font).
pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

pub fn font(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn font_sb(size: f32) -> FontId {
    FontId::new(size, semibold())
}

pub fn setup(ctx: &Context) {
    install_fonts(ctx);

    let mut style = (*ctx.style()).clone();
    style.text_styles = [
        (TextStyle::Heading, FontId::new(20.0, semibold())),
        (TextStyle::Body, FontId::proportional(13.5)),
        (TextStyle::Button, FontId::proportional(13.5)),
        (TextStyle::Small, FontId::proportional(11.5)),
        (TextStyle::Monospace, FontId::monospace(12.5)),
    ]
    .into();

    let v = &mut style.visuals;
    v.dark_mode = true;
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.extreme_bg_color = SUNKEN;
    v.faint_bg_color = SURFACE;
    v.code_bg_color = SURFACE;
    v.hyperlink_color = ACCENT;
    v.window_corner_radius = CornerRadius::same(12);
    v.menu_corner_radius = CornerRadius::same(10);
    v.selection.bg_fill = ACCENT.linear_multiply(0.28);
    v.selection.stroke = Stroke::new(1.0, ACCENT);

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = PANEL;
    w.noninteractive.weak_bg_fill = PANEL;
    w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);

    w.inactive.bg_fill = SURFACE;
    w.inactive.weak_bg_fill = SURFACE;
    w.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);

    w.hovered.bg_fill = SURFACE_HI;
    w.hovered.weak_bg_fill = SURFACE_HI;
    w.hovered.bg_stroke = Stroke::new(1.0, BORDER_HI);
    w.hovered.fg_stroke = Stroke::new(1.0, TEXT);

    w.active.bg_fill = SURFACE_HI;
    w.active.weak_bg_fill = SURFACE_HI;
    w.active.bg_stroke = Stroke::new(1.0, ACCENT);
    w.active.fg_stroke = Stroke::new(1.0, TEXT);

    w.open.bg_fill = SURFACE_HI;
    w.open.weak_bg_fill = SURFACE_HI;
    w.open.bg_stroke = Stroke::new(1.0, BORDER_HI);
    w.open.fg_stroke = Stroke::new(1.0, TEXT);

    for wv in [
        &mut w.noninteractive,
        &mut w.inactive,
        &mut w.hovered,
        &mut w.active,
        &mut w.open,
    ] {
        wv.corner_radius = CornerRadius::same(7);
    }

    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.interact_size.y = 30.0;
    style.spacing.menu_margin = Margin::same(6);
    style.spacing.window_margin = Margin::same(14);

    ctx.set_style(style);
}

/// Prefer Segoe UI (already on every Windows install) for a crisper,
/// mockup-like look. Falls back to egui's bundled fonts elsewhere; the bundled
/// emoji fonts stay in the fallback chain either way.
#[allow(unused_mut)]
fn install_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let base: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mut regular = base.clone();
    let mut bold = base;

    #[cfg(windows)]
    {
        let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        let load = |file: &str| std::fs::read(format!("{dir}\\Fonts\\{file}")).ok();
        if let Some(bytes) = load("segoeui.ttf") {
            fonts.font_data.insert(
                "segoe".into(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            regular.insert(0, "segoe".into());
            bold.insert(0, "segoe".into());
        }
        if let Some(bytes) = load("seguisb.ttf") {
            fonts.font_data.insert(
                "segoe_sb".into(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            bold.insert(0, "segoe_sb".into());
        }
    }

    fonts.font_data.insert(
        "chakra_bold".into(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../../assets/fonts/ChakraPetch-Bold.ttf"
        ))),
    );
    let mut brand_fonts = vec!["chakra_bold".to_string()];
    brand_fonts.extend(bold.iter().cloned());
    fonts.families.insert(brand(), brand_fonts);

    fonts.families.insert(FontFamily::Proportional, regular);
    fonts.families.insert(semibold(), bold);
    ctx.set_fonts(fonts);
}

/// Dock styling: flat navy panels, slim tab bars, invisible separators that
/// light up cyan on hover/drag.
/// Docked panel geometry (shared with the card outline in `TabViewer::ui`).
pub const DOCK_TAB_BAR_HEIGHT: f32 = 36.0;
pub const DOCK_BODY_MARGIN: f32 = 10.0;
pub const DOCK_RADIUS: f32 = 12.0;

pub fn dock_style(ctx: &Context) -> egui_dock::Style {
    let mut s = egui_dock::Style::from_egui(ctx.style().as_ref());
    s.main_surface_border_stroke = Stroke::NONE;

    s.separator.width = 8.0;
    s.separator.color_idle = BG;
    s.separator.color_hovered = ACCENT_DEEP;
    s.separator.color_dragged = ACCENT;

    s.tab_bar.bg_fill = PANEL;
    s.tab_bar.height = DOCK_TAB_BAR_HEIGHT;
    s.tab_bar.hline_color = BORDER;
    // Too many tabs for the width: they scroll with the wheel over the tab
    // row. egui_dock's scroll bar would sit under the row, pushing the body
    // down and stretching the selected tab's outline with it.
    s.tab_bar.show_scroll_bar_on_overflow = false;

    s.tab.tab_body.bg_fill = PANEL;
    // The card outline is drawn around tab bar + body together.
    s.tab.tab_body.stroke = Stroke::NONE;
    s.tab.tab_body.inner_margin = Margin::same(DOCK_BODY_MARGIN as i8);

    s.tab.active.bg_fill = PANEL;
    s.tab.active.text_color = TEXT;
    s.tab.active.outline_color = BORDER;
    s.tab.focused.bg_fill = PANEL;
    s.tab.focused.text_color = TEXT;
    s.tab.focused.outline_color = BORDER;
    s.tab.inactive.bg_fill = PANEL;
    s.tab.inactive.text_color = MUTED;
    s.tab.inactive.outline_color = Color32::TRANSPARENT;
    s.tab.hovered.bg_fill = SURFACE;
    s.tab.hovered.text_color = TEXT;
    s.tab.active_with_kb_focus = s.tab.active.clone();
    s.tab.focused_with_kb_focus = s.tab.focused.clone();
    s.tab.inactive_with_kb_focus = s.tab.inactive.clone();
    s.tab.hline_below_active_tab_name = true;

    // Tab close ✕: quiet until hovered, soft rounded highlight.
    s.buttons.close_tab_color = MUTED;
    s.buttons.close_tab_active_color = TEXT;
    s.buttons.close_tab_bg_fill = SURFACE_HI;

    // Rounded "card" panels: tab bar on top, body below.
    let r = 12u8;
    s.tab_bar.corner_radius = CornerRadius {
        nw: r,
        ne: r,
        sw: 0,
        se: 0,
    };
    s.tab.tab_body.corner_radius = CornerRadius {
        nw: 0,
        ne: 0,
        sw: r,
        se: r,
    };
    for t in [
        &mut s.tab.active,
        &mut s.tab.inactive,
        &mut s.tab.focused,
        &mut s.tab.hovered,
        &mut s.tab.active_with_kb_focus,
        &mut s.tab.inactive_with_kb_focus,
        &mut s.tab.focused_with_kb_focus,
    ] {
        t.corner_radius = CornerRadius {
            nw: 8,
            ne: 8,
            sw: 0,
            se: 0,
        };
    }
    s
}
