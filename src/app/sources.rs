//! Sources panel: rows with visibility / lock toggles, per-row menu and a
//! pinned toolbar acting on the selected source.

use super::*;
use crate::core::capture::CaptureKind;
use crate::core::chat_overlay::widgets::WidgetKind;
use crate::ui::icons::{self, Icon};
use crate::ui::theme::*;
use egui::{
    pos2, vec2, Align, Color32, Id, Layout, PopupCloseBehavior, Rect, Response, RichText, Sense,
    Stroke, StrokeKind, Ui,
};

#[derive(Clone, Copy)]
enum NewSource {
    Display,
    Window,
    Camera,
    Browser,
    Image,
    InputOverlay,
    Chat,
    Alerts,
    Goal,
    Ticker,
    Timer,
    NowPlaying,
}

impl NewSource {
    const ALL: [NewSource; 12] = [
        NewSource::Display,
        NewSource::Window,
        NewSource::Camera,
        NewSource::Browser,
        NewSource::Image,
        NewSource::InputOverlay,
        NewSource::Chat,
        NewSource::Alerts,
        NewSource::Goal,
        NewSource::Ticker,
        NewSource::Timer,
        NewSource::NowPlaying,
    ];

    fn label(self) -> &'static str {
        match self {
            NewSource::Display => "Display Capture",
            NewSource::Window => "Window Capture",
            NewSource::Camera => "Video Capture Device",
            NewSource::Browser => "Browser Source",
            NewSource::Image => "Image",
            NewSource::InputOverlay => "Input Overlay",
            NewSource::Chat => "Multistream Chat",
            NewSource::Alerts => "Alerts Box",
            NewSource::Goal => "Goal Bar",
            NewSource::Ticker => "Events Ticker",
            NewSource::Timer => "Stream Timer",
            NewSource::NowPlaying => "Now Playing",
        }
    }

    fn icon(self) -> Icon {
        match self {
            NewSource::Display => Icon::Monitor,
            NewSource::Window => Icon::Window,
            NewSource::Camera => Icon::Camera,
            NewSource::Browser => Icon::Globe,
            NewSource::Image => Icon::Image,
            NewSource::InputOverlay => Icon::Gamepad,
            NewSource::Chat => Icon::Chat,
            NewSource::Alerts => Icon::Bell,
            NewSource::Goal => Icon::Sliders,
            NewSource::Ticker => Icon::Layers,
            NewSource::Timer => Icon::Clock,
            NewSource::NowPlaying => Icon::Music,
        }
    }
}

enum SourceAction {
    Select(usize),
    ToggleVisible(usize),
    ToggleLock(usize),
    Delete(usize),
    Duplicate(usize),
    MoveUp(usize),
    MoveDown(usize),
    Add(NewSource),
    /// OBS source type from a plugin: (type id, display name).
    AddPlugin(String, String),
    /// Another scene, shown inside this one.
    AddScene(String),
    /// Open the Properties window (plugin sources).
    Properties(usize),
    /// Show / hide a group's sources under its row.
    ToggleExpand(usize),
    /// Click and type into the source on the canvas (browser…).
    Interact(usize),
    Copy(usize),
    Paste,
    CopyTransform(usize),
    PasteTransform(usize),
    CopyFilters(usize),
    PasteFilters(usize),
    /// Keep it loaded off screen on / off.
    ToggleKeep(usize),
    /// A projector window / a PNG of just this source.
    Projector(usize),
    Screenshot(usize),
}

/// Something done to a source inside a group (by its index in the group).
enum GroupAction {
    /// Select it for editing on the canvas (the group's row index).
    Select {
        parent: usize,
        k: usize,
    },
    ToggleVisible(usize),
    ToggleLock(usize),
    Properties(usize),
    MoveUp(usize),
    MoveDown(usize),
    Remove(usize),
}

/// The Properties window for a source: nested scenes and groups open
/// their filters.
fn props_for(source: &crate::core::capture::CaptureSource) -> super::properties::PropsWindow {
    match &source.kind {
        CaptureKind::Scene { name } => {
            super::properties::PropsWindow::container(format!("scene:{name}"))
        }
        CaptureKind::Group { name } => {
            super::properties::PropsWindow::container(format!("group:{name}"))
        }
        _ => super::properties::PropsWindow::new(source.id),
    }
}

/// Subtitle of a source row: its type, and why it isn't showing.
fn kind_label_of(source: &crate::core::capture::CaptureSource) -> String {
    match &source.kind {
        CaptureKind::Obs { type_id } => {
            let label = crate::core::capture::obs_type_label(type_id)
                .map(String::from)
                .unwrap_or_else(|| format!("Plugin · {type_id}"));
            match source.error() {
                Some(_) => format!("{label} · unavailable (hover for why)"),
                None => label,
            }
        }
        CaptureKind::Scene { name } => format!("Scene · {name}"),
        kind => kind.label().to_string(),
    }
}

/// OBS source types OBS Next already renders natively: not offered again
/// under plugins. (Game Capture isn't one: OBS Next has no hook of its own,
/// so OBS's is offered.)
const NATIVE_OBS_TYPES: [&str; 6] = [
    "monitor_capture",
    "window_capture",
    "dshow_input",
    "browser_source",
    "image_source",
    "scene",
];

fn kind_style(kind: &CaptureKind) -> (Icon, Color32) {
    match kind {
        CaptureKind::Display { .. } => (Icon::Monitor, VIOLET),
        CaptureKind::Window { .. } => (Icon::Window, TEAL),
        CaptureKind::Camera { .. } => (Icon::Camera, LIVE),
        CaptureKind::Browser { .. } => (Icon::Globe, BLUE),
        CaptureKind::Image { .. } => (Icon::Image, SLATE),
        CaptureKind::Obs { type_id } => match type_id.as_str() {
            "window_capture" => (Icon::Window, TEAL),
            "game_capture" | "monitor_capture" => (Icon::Monitor, VIOLET),
            "dshow_input" => (Icon::Camera, LIVE),
            "browser_source" => (Icon::Globe, BLUE),
            "image_source" | "slideshow" | "slideshow_v2" => (Icon::Image, SLATE),
            _ => (Icon::Layers, WARN),
        },
        CaptureKind::Scene { .. } => (Icon::Layout, ACCENT),
        CaptureKind::Group { .. } => (Icon::Folder, ACCENT),
        CaptureKind::InputOverlay { .. } => (Icon::Gamepad, TEAL),
        CaptureKind::Chat { .. } => (Icon::Chat, VIOLET),
        CaptureKind::Widget { config } => match config.kind {
            WidgetKind::Alerts => (Icon::Bell, VIOLET),
            WidgetKind::Goal => (Icon::Sliders, VIOLET),
            WidgetKind::Ticker => (Icon::Layers, VIOLET),
            WidgetKind::Timer => (Icon::Clock, VIOLET),
            WidgetKind::NowPlaying => (Icon::Music, VIOLET),
        },
    }
}

/// Popup listing source types; sets `action` when one is picked.
fn add_source_menu(
    ui: &Ui,
    resp: &Response,
    id: Id,
    plugins: &[(String, String)],
    scenes: &[String],
    action: &mut Option<SourceAction>,
) {
    widgets::popup_menu(ui, resp, id, PopupCloseBehavior::CloseOnClick, |ui| {
        widgets::menu_label(ui, "ADD SOURCE");
        for kind in NewSource::ALL {
            if widgets::menu_item(ui, Some(kind.icon()), kind.label()).clicked() {
                *action = Some(SourceAction::Add(kind));
            }
        }
        if !scenes.is_empty() {
            ui.add_space(4.0);
            widgets::menu_label(ui, "SCENES");
            for name in scenes {
                if widgets::menu_item(ui, Some(Icon::Layout), name).clicked() {
                    *action = Some(SourceAction::AddScene(name.clone()));
                }
            }
        }
        if !plugins.is_empty() {
            ui.add_space(4.0);
            widgets::menu_label(ui, "FROM OBS & PLUGINS");
            egui::ScrollArea::vertical()
                .id_salt("plugin_source_types")
                .max_height(220.0)
                .show(ui, |ui| {
                    for (type_id, name) in plugins {
                        if widgets::menu_item(ui, Some(Icon::Layers), name).clicked() {
                            *action = Some(SourceAction::AddPlugin(type_id.clone(), name.clone()));
                        }
                    }
                });
        }
    });
}

impl ObsNextApp {
    /// Sources of this type take mouse and keyboard input (OBS's Interact).
    fn is_interactive(&self, type_id: &str) -> bool {
        if type_id == "browser_source" {
            return true; // (also before a plugin scan)
        }
        match self.plugin_host.state() {
            crate::core::plugin_host::ScanState::Done(report) => report
                .inputs
                .iter()
                .any(|t| t.id == type_id && t.interactive),
            _ => false,
        }
    }

    /// Video source types from the last plugin scan, for Add Source.
    fn plugin_source_types(&self) -> Vec<(String, String)> {
        let crate::core::plugin_host::ScanState::Done(report) = self.plugin_host.state() else {
            return Vec::new();
        };
        let mut types: Vec<(String, String)> = report
            .inputs
            .iter()
            .filter(|t| t.video && !t.deprecated && !NATIVE_OBS_TYPES.contains(&t.id.as_str()))
            .map(|t| (t.id.clone(), t.name.clone()))
            .collect();
        types.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
        types
    }

    pub(super) fn sources_panel(&mut self, ui: &mut Ui) {
        let mut action = None;
        let plugin_types = self.plugin_source_types();
        // Other scenes can be added as sources (not this one).
        let other_scenes: Vec<String> = self
            .edit_scene_index()
            .map(|me| {
                self.compositor
                    .scenes
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != me)
                    .map(|(_, s)| s.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let Some(scene_idx) = self.edit_scene_index() else {
            ui.label(RichText::new("No scene selected").color(MUTED));
            return;
        };
        let count = self.compositor.scenes[scene_idx].items.len();
        if self.selected_source.is_some_and(|s| s >= count) {
            self.selected_source = None;
        }

        ui.horizontal(|ui| {
            let scene_name = self.compositor.scenes[scene_idx].name.clone();
            ui.label(
                RichText::new(format!("{count} in {scene_name}"))
                    .font(font(12.5))
                    .color(MUTED),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let add = widgets::icon_button(ui, Icon::Plus, "Add source");
                add_source_menu(
                    ui,
                    &add,
                    ui.make_persistent_id("src_add_header"),
                    &plugin_types,
                    &other_scenes,
                    &mut action,
                );
            });
        });
        ui.add_space(4.0);

        let footer_h = 46.0;
        let list_h = (ui.available_height() - footer_h).max(60.0);
        egui::ScrollArea::vertical()
            .id_salt("sources_scroll")
            .max_height(list_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if count == 0 {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("No sources yet")
                                .font(font_sb(14.0))
                                .color(TEXT_DIM),
                        );
                        ui.label(
                            RichText::new("Use + to add a capture, camera or overlay").color(MUTED),
                        );
                    });
                }
                let mut group_action = None;
                for j in 0..count {
                    self.source_row(ui, scene_idx, j, &mut action);
                    // An expanded group: its sources, indented under it.
                    let group = match &self.compositor.scenes[scene_idx].items[j].source.kind {
                        CaptureKind::Group { name } if self.expanded_groups.contains(name) => {
                            Some(name.clone())
                        }
                        _ => None,
                    };
                    if let Some(g) = group {
                        self.group_rows(ui, j, &g, &mut group_action);
                    }
                    ui.add_space(4.0);
                }
                if let Some((g, a)) = group_action {
                    self.apply_group_action(&g, a);
                }
            });

        // Pinned toolbar.
        let line = ui.available_rect_before_wrap();
        ui.painter()
            .hline(line.x_range(), line.top(), Stroke::new(1.0, BORDER));
        ui.add_space(8.0);
        let sel = self.selected_source;
        let sel_locked = sel
            .and_then(|j| self.compositor.scenes[scene_idx].items.get(j))
            .is_some_and(|it| it.locked);
        ui.horizontal(|ui| {
            let n = 5.0;
            let gap = ((ui.available_width() - n * 28.0) / (n - 1.0)).max(4.0);
            ui.spacing_mut().item_spacing.x = gap;
            let add = widgets::icon_button(ui, Icon::Plus, "Add source");
            add_source_menu(
                ui,
                &add,
                ui.make_persistent_id("src_add_footer"),
                &plugin_types,
                &other_scenes,
                &mut action,
            );
            if widgets::icon_button(ui, Icon::Duplicate, "Duplicate source").clicked() {
                if let Some(j) = sel {
                    action = Some(SourceAction::Duplicate(j));
                }
            }
            if widgets::icon_button(ui, Icon::Trash, "Remove source").clicked() {
                if let Some(j) = sel {
                    action = Some(SourceAction::Delete(j));
                }
            }
            if widgets::icon_button(ui, Icon::ArrowDown, "Move source down").clicked() {
                if let Some(j) = sel {
                    action = Some(SourceAction::MoveDown(j));
                }
            }
            let lock_icon = if sel_locked { Icon::Lock } else { Icon::Unlock };
            if widgets::icon_button_ex(
                ui,
                lock_icon,
                if sel_locked { ACCENT } else { TEXT_DIM },
                false,
                "Lock / unlock source",
            )
            .clicked()
            {
                if let Some(j) = sel {
                    action = Some(SourceAction::ToggleLock(j));
                }
            }
        });

        if let Some(a) = action {
            self.apply_source_action(scene_idx, a);
        }
    }

    fn source_row(
        &mut self,
        ui: &mut Ui,
        scene_idx: usize,
        j: usize,
        action: &mut Option<SourceAction>,
    ) {
        let keep = self.compositor.scenes[scene_idx].items[j].keep_loaded;
        let clip = (
            self.clip.has_source(),
            self.clip.has_transform(),
            self.clip.has_filters(),
        );
        let item = &self.compositor.scenes[scene_idx].items[j];
        let name = item.source.name.clone();
        let kind_label = match &item.source.kind {
            // OBS source rendered live by the plugin host.
            CaptureKind::Obs { type_id } => {
                let label = crate::core::capture::obs_type_label(type_id)
                    .map(String::from)
                    .unwrap_or_else(|| format!("Plugin · {type_id}"));
                match item.source.error() {
                    Some(_) => format!("{label} · unavailable (hover for why)"),
                    // On screen but nothing rendered yet (see the plugin log).
                    None if item.source.active
                        && item.source.is_showing()
                        && item.source.last_frame.is_none() =>
                    {
                        format!("{label} · waiting for first frame")
                    }
                    None => label,
                }
            }
            CaptureKind::Scene { name } => format!("Scene · {name}"),
            CaptureKind::Group { name } => {
                let n = self
                    .compositor
                    .groups
                    .iter()
                    .find(|g| &g.name == name)
                    .map(|g| g.items.len())
                    .unwrap_or(0);
                format!("Group · {n} sources")
            }
            kind => kind.label().to_string(),
        };
        let (kind_icon, tint) = kind_style(&item.source.kind);
        let group = match &item.source.kind {
            CaptureKind::Group { name } => Some(self.expanded_groups.contains(name)),
            _ => None,
        };
        let visible = item.visible;
        let locked = item.locked;
        let active = item.source.active;
        // Every source has Properties & filters now (plugin or native).
        let is_plugin = true;
        let interactive = match &item.source.kind {
            CaptureKind::Obs { type_id } => self.is_interactive(type_id),
            _ => false,
        };
        let selected = self.selected_source == Some(j);
        let last = self.compositor.scenes[scene_idx].items.len() - 1;

        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(vec2(w, 52.0), Sense::click());
        widgets::accessible_as(
            ui,
            &resp,
            egui::WidgetType::SelectableLabel,
            Some(selected),
            &format!("Source {}", self.compositor.scenes[scene_idx].items[j].source.name),
        );
        let row_hovered = ui.rect_contains_pointer(rect);
        let resp = match self.compositor.scenes[scene_idx].items[j].source.error() {
            Some(e) => resp.on_hover_text(e),
            None => resp,
        };

        if ui.is_rect_visible(rect) {
            let p = ui.painter();
            let bg = if selected {
                SURFACE_HI
            } else if row_hovered {
                widgets::mix(PANEL, SURFACE_HI, 0.6)
            } else {
                PANEL
            };
            p.rect(
                rect,
                10.0,
                bg,
                Stroke::new(
                    1.0,
                    if selected {
                        BORDER_HI
                    } else {
                        Color32::TRANSPARENT
                    },
                ),
                StrokeKind::Inside,
            );

            // Type badge.
            let badge =
                Rect::from_center_size(pos2(rect.left() + 58.0, rect.center().y), vec2(32.0, 32.0));
            p.rect_filled(
                badge,
                8.0,
                tint.linear_multiply(if visible { 0.22 } else { 0.08 }),
            );
            icons::paint(
                p,
                badge.shrink(8.0),
                kind_icon,
                if visible { tint } else { MUTED },
            );
            if active {
                p.circle_filled(badge.right_bottom() - vec2(3.0, 3.0), 4.0, LIVE);
                p.circle_stroke(
                    badge.right_bottom() - vec2(3.0, 3.0),
                    4.0,
                    Stroke::new(1.5, bg),
                );
            }

            let tx = badge.right() + 12.0;
            // (Groups have an expand arrow too.)
            let tw = rect.right() - tx - if group.is_some() { 102.0 } else { 70.0 };
            let title = widgets::elided(
                ui,
                &name,
                font_sb(13.5),
                if visible { TEXT } else { MUTED },
                tw,
            );
            let sub = widgets::elided(ui, &kind_label, font(12.0), MUTED, tw);
            let p = ui.painter();
            p.galley(pos2(tx, rect.center().y - 18.0), title, TEXT);
            p.galley(pos2(tx, rect.center().y + 2.0), sub, MUTED);
        }

        // Interactive overlays (registered after the row so they win clicks).
        let eye_rect =
            Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), vec2(30.0, 30.0));
        let eye = widgets::icon_hit(
            ui,
            eye_rect,
            ui.id().with(("src_eye", scene_idx, j)),
            if visible { Icon::Eye } else { Icon::EyeOff },
            if visible { ACCENT } else { MUTED },
            if visible { "Hide" } else { "Show" },
        );
        if eye.clicked() {
            *action = Some(SourceAction::ToggleVisible(j));
        }

        let more_rect =
            Rect::from_center_size(pos2(rect.right() - 22.0, rect.center().y), vec2(30.0, 30.0));
        let more = widgets::icon_hit(
            ui,
            more_rect,
            ui.id().with(("src_more", scene_idx, j)),
            Icon::More,
            TEXT_DIM,
            "Source options",
        );

        if locked || row_hovered {
            let lock_rect = Rect::from_center_size(
                pos2(rect.right() - 54.0, rect.center().y),
                vec2(28.0, 28.0),
            );
            let lock = widgets::icon_hit(
                ui,
                lock_rect,
                ui.id().with(("src_lock", scene_idx, j)),
                if locked { Icon::Lock } else { Icon::Unlock },
                if locked { ACCENT } else { MUTED },
                if locked { "Unlock" } else { "Lock" },
            );
            if lock.clicked() {
                *action = Some(SourceAction::ToggleLock(j));
            }
        }

        if let Some(open) = group {
            let arrow_rect = Rect::from_center_size(
                pos2(rect.right() - 86.0, rect.center().y),
                vec2(28.0, 28.0),
            );
            let arrow = widgets::icon_hit(
                ui,
                arrow_rect,
                ui.id().with(("src_expand", scene_idx, j)),
                if open {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                TEXT_DIM,
                if open {
                    "Hide the sources in this group"
                } else {
                    "Show the sources in this group"
                },
            );
            if arrow.clicked() {
                *action = Some(SourceAction::ToggleExpand(j));
            }
        }

        let menu_id = ui.make_persistent_id(("src_more_popup", scene_idx, j));
        widgets::popup_menu(ui, &more, menu_id, PopupCloseBehavior::CloseOnClick, |ui| {
            row_menu(
                ui,
                j,
                visible,
                locked,
                is_plugin,
                interactive,
                last,
                clip,
                keep,
                action,
            );
        });
        // Right-click the row: same menu.
        resp.context_menu(|ui| {
            widgets::menu_scroll(ui, |ui| {
                if row_menu(
                    ui,
                    j,
                    visible,
                    locked,
                    is_plugin,
                    interactive,
                    last,
                    clip,
                    keep,
                    action,
                ) {
                    ui.close_menu();
                }
            });
        });

        if is_plugin && resp.double_clicked() {
            *action = Some(SourceAction::Properties(j));
        } else if resp.clicked() {
            *action = Some(SourceAction::Select(j));
        }
    }

    /// The sources of an expanded group, indented under its row.
    fn group_rows(
        &mut self,
        ui: &mut Ui,
        parent: usize,
        group: &str,
        action: &mut Option<(String, GroupAction)>,
    ) {
        let Some(g) = self.compositor.groups.iter().find(|g| g.name == group) else {
            return;
        };
        // (name, subtitle, icon, tint, visible, locked, error)
        let rows: Vec<_> = g
            .items
            .iter()
            .map(|it| {
                let (icon, tint) = kind_style(&it.source.kind);
                (
                    it.source.name.clone(),
                    kind_label_of(&it.source),
                    icon,
                    tint,
                    it.visible,
                    it.locked,
                    it.source.error(),
                )
            })
            .collect();
        let indent = 26.0;
        if rows.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(indent + 12.0);
                ui.label(RichText::new("Empty group").font(font(12.0)).color(MUTED));
            });
            return;
        }
        let last = rows.len() - 1;
        for (k, (name, sub, icon, tint, visible, locked, error)) in rows.into_iter().enumerate() {
            ui.add_space(3.0);
            let w = ui.available_width();
            let (outer, resp) = ui.allocate_exact_size(vec2(w, 40.0), Sense::click());
            widgets::accessible(ui, outer, &resp, &format!("Source {name}"));
            let rect = Rect::from_min_max(pos2(outer.left() + indent, outer.top()), outer.max);
            let resp = match &error {
                Some(e) => resp.on_hover_text(e),
                None => resp,
            };
            let hovered = ui.rect_contains_pointer(rect);
            let selected = self.selected_source == Some(parent)
                && self
                    .selected_child
                    .as_ref()
                    .is_some_and(|(g, c)| g == group && *c == k);
            if ui.is_rect_visible(outer) {
                let p = ui.painter();
                // Tree line from the group row.
                let x = outer.left() + indent / 2.0;
                p.vline(
                    x,
                    outer.top() - 4.0..=rect.center().y,
                    Stroke::new(1.0, BORDER),
                );
                p.hline(x..=rect.left(), rect.center().y, Stroke::new(1.0, BORDER));
                let bg = if selected {
                    SURFACE_HI
                } else if hovered {
                    widgets::mix(PANEL, SURFACE_HI, 0.6)
                } else {
                    PANEL
                };
                p.rect_filled(rect, 8.0, bg);
                if selected {
                    p.rect_stroke(
                        rect,
                        8.0,
                        Stroke::new(1.0, ACCENT.linear_multiply(0.5)),
                        egui::StrokeKind::Inside,
                    );
                }
                let badge = Rect::from_center_size(
                    pos2(rect.left() + 48.0, rect.center().y),
                    vec2(24.0, 24.0),
                );
                p.rect_filled(
                    badge,
                    6.0,
                    tint.linear_multiply(if visible { 0.22 } else { 0.08 }),
                );
                icons::paint(
                    p,
                    badge.shrink(5.0),
                    icon,
                    if visible { tint } else { MUTED },
                );
                let tx = badge.right() + 10.0;
                let tw = (rect.right() - tx - 70.0).max(10.0);
                let title = widgets::elided(
                    ui,
                    &name,
                    font_sb(12.5),
                    if visible { TEXT } else { MUTED },
                    tw,
                );
                let subtitle = widgets::elided(ui, &sub, font(11.0), MUTED, tw);
                let p = ui.painter();
                p.galley(pos2(tx, rect.center().y - 15.0), title, TEXT);
                p.galley(pos2(tx, rect.center().y + 1.0), subtitle, MUTED);
            }
            let eye = widgets::icon_hit(
                ui,
                Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(26.0, 26.0)),
                ui.id().with(("grp_eye", group, k)),
                if visible { Icon::Eye } else { Icon::EyeOff },
                if visible { ACCENT } else { MUTED },
                if visible { "Hide" } else { "Show" },
            );
            if eye.clicked() {
                *action = Some((group.to_string(), GroupAction::ToggleVisible(k)));
            }
            if locked || hovered {
                let lock = widgets::icon_hit(
                    ui,
                    Rect::from_center_size(
                        pos2(rect.right() - 50.0, rect.center().y),
                        vec2(26.0, 26.0),
                    ),
                    ui.id().with(("grp_lock", group, k)),
                    if locked { Icon::Lock } else { Icon::Unlock },
                    if locked { ACCENT } else { MUTED },
                    if locked { "Unlock" } else { "Lock" },
                );
                if lock.clicked() {
                    *action = Some((group.to_string(), GroupAction::ToggleLock(k)));
                }
            }
            let more = widgets::icon_hit(
                ui,
                Rect::from_center_size(
                    pos2(rect.right() - 20.0, rect.center().y),
                    vec2(26.0, 26.0),
                ),
                ui.id().with(("grp_more", group, k)),
                Icon::More,
                TEXT_DIM,
                "Source options",
            );
            let mut picked = None;
            let menu = |ui: &mut Ui, picked: &mut Option<GroupAction>| {
                if widgets::menu_item(
                    ui,
                    Some(if visible { Icon::EyeOff } else { Icon::Eye }),
                    if visible { "Hide" } else { "Show" },
                )
                .clicked()
                {
                    *picked = Some(GroupAction::ToggleVisible(k));
                }
                if widgets::menu_item(
                    ui,
                    Some(if locked { Icon::Unlock } else { Icon::Lock }),
                    if locked { "Unlock" } else { "Lock" },
                )
                .clicked()
                {
                    *picked = Some(GroupAction::ToggleLock(k));
                }
                if widgets::menu_item(ui, Some(Icon::Sliders), "Properties & filters…").clicked()
                {
                    *picked = Some(GroupAction::Properties(k));
                }
                if k > 0 && widgets::menu_item(ui, Some(Icon::ArrowUp), "Move up").clicked() {
                    *picked = Some(GroupAction::MoveUp(k));
                }
                if k < last && widgets::menu_item(ui, Some(Icon::ArrowDown), "Move down").clicked()
                {
                    *picked = Some(GroupAction::MoveDown(k));
                }
                widgets::menu_separator(ui);
                if widgets::menu_item_colored(ui, Some(Icon::Trash), "Remove", REC).clicked() {
                    *picked = Some(GroupAction::Remove(k));
                }
            };
            let menu_id = ui.make_persistent_id(("grp_more_popup", group, k));
            widgets::popup_menu(ui, &more, menu_id, PopupCloseBehavior::CloseOnClick, |ui| {
                menu(ui, &mut picked)
            });
            resp.context_menu(|ui| {
                widgets::menu_scroll(ui, |ui| {
                    menu(ui, &mut picked);
                    if picked.is_some() {
                        ui.close_menu();
                    }
                });
            });
            if resp.double_clicked() {
                picked = Some(GroupAction::Properties(k));
            } else if resp.clicked() && picked.is_none() {
                picked = Some(GroupAction::Select { parent, k });
            }
            if let Some(a) = picked {
                *action = Some((group.to_string(), a));
            }
        }
    }

    fn apply_group_action(&mut self, group: &str, action: GroupAction) {
        match action {
            GroupAction::Select { parent, k } => {
                self.selected_source = Some(parent);
                self.selected_child = Some((group.to_string(), k));
                return;
            }
            // The order changes: nothing inside the group stays selected.
            GroupAction::MoveUp(_) | GroupAction::MoveDown(_) | GroupAction::Remove(_) => {
                self.selected_child = None;
                self.child_drag = None;
            }
            _ => {}
        }
        let Some(g) = self.compositor.groups.iter_mut().find(|g| g.name == group) else {
            return;
        };
        let len = g.items.len();
        let mut message = None;
        let mut props = None;
        match action {
            GroupAction::ToggleVisible(k) if k < len => g.items[k].visible = !g.items[k].visible,
            GroupAction::ToggleLock(k) if k < len => g.items[k].locked = !g.items[k].locked,
            GroupAction::Properties(k) if k < len => props = Some(props_for(&g.items[k].source)),
            GroupAction::MoveUp(k) if k > 0 && k < len => {
                if g.items[k].locked || g.items[k - 1].locked {
                    message = Some("Locked sources can't be reordered".to_string());
                } else {
                    g.items.swap(k, k - 1);
                }
            }
            GroupAction::MoveDown(k) if k + 1 < len => {
                if g.items[k].locked || g.items[k + 1].locked {
                    message = Some("Locked sources can't be reordered".to_string());
                } else {
                    g.items.swap(k, k + 1);
                }
            }
            GroupAction::Remove(k) if k < len => {
                if g.items[k].locked {
                    message = Some("Source is locked — unlock it to remove".to_string());
                } else {
                    let name = g.items[k].source.name.clone();
                    g.remove_item(k);
                    message = Some(format!("Removed \"{name}\" from the group"));
                }
            }
            _ => {}
        }
        if props.is_some() {
            self.props_window = props;
        }
        if let Some(m) = message {
            self.notify(m);
        }
    }

    fn apply_source_action(&mut self, scene_idx: usize, action: SourceAction) {
        // Clipboard actions work on the selected source.
        match action {
            SourceAction::Copy(j) => {
                self.selected_source = Some(j);
                return self.copy_source();
            }
            SourceAction::Paste => return self.paste_source(),
            SourceAction::CopyTransform(j) => {
                self.selected_source = Some(j);
                return self.copy_transform();
            }
            SourceAction::PasteTransform(j) => {
                self.selected_source = Some(j);
                return self.paste_transform();
            }
            SourceAction::CopyFilters(j) => {
                self.selected_source = Some(j);
                return self.copy_filters();
            }
            SourceAction::PasteFilters(j) => {
                self.selected_source = Some(j);
                return self.paste_filters();
            }
            _ => {}
        }
        let Some(scene) = self.compositor.scenes.get_mut(scene_idx) else {
            return;
        };
        let len = scene.items.len();
        let mut message = None;
        match action {
            SourceAction::Select(j) => {
                self.selected_source = Some(j);
                self.selected_child = None;
            }
            SourceAction::ToggleVisible(j) if j < len => {
                scene.items[j].visible = !scene.items[j].visible
            }
            SourceAction::ToggleLock(j) if j < len => {
                scene.items[j].locked = !scene.items[j].locked
            }
            SourceAction::ToggleKeep(j) if j < len => {
                scene.items[j].keep_loaded = !scene.items[j].keep_loaded
            }
            SourceAction::Delete(j) if j < len => {
                if scene.items[j].locked {
                    message = Some("Source is locked — unlock it to remove".to_string());
                } else {
                    let name = scene.items[j].source.name.clone();
                    scene.remove_item(j);
                    self.selected_source = None;
                    message = Some(format!("Removed \"{name}\""));
                }
            }
            SourceAction::Duplicate(j) if j < len => {
                let base = scene.items[j].source.name.clone();
                let name = unique_name(&base, scene.items.iter().map(|it| it.source.name.as_str()));
                let copy = scene.items[j].source.duplicate(name);
                let visible = scene.items[j].visible;
                let transform = scene.items[j].transform;
                let blend = scene.items[j].blend;
                let scale_filter = scene.items[j].scale_filter;
                scene.items.insert(
                    j + 1,
                    crate::core::composite::SceneItem {
                        source: copy,
                        visible,
                        locked: false,
                        transform,
                        blend,
                        scale_filter,
                        keep_loaded: false,
                    },
                );
                self.selected_source = Some(j + 1);
            }
            SourceAction::MoveUp(j) if j > 0 && j < len => {
                if scene.items[j].locked || scene.items[j - 1].locked {
                    message = Some("Locked sources can't be reordered".to_string());
                } else {
                    scene.items.swap(j, j - 1);
                    self.selected_source = Some(j - 1);
                }
            }
            SourceAction::MoveDown(j) if j + 1 < len => {
                if scene.items[j].locked || scene.items[j + 1].locked {
                    message = Some("Locked sources can't be reordered".to_string());
                } else {
                    scene.items.swap(j, j + 1);
                    self.selected_source = Some(j + 1);
                }
            }
            SourceAction::Add(kind) => {
                let name = unique_name(
                    kind.label(),
                    scene.items.iter().map(|it| it.source.name.as_str()),
                );
                let mut source = match kind {
                    NewSource::Display => CaptureSource::display(name, 0),
                    NewSource::Window => CaptureSource::window(name, ""),
                    NewSource::Camera => CaptureSource::camera(name, "default"),
                    NewSource::Browser => CaptureSource::browser(name, "about:blank"),
                    NewSource::Image => CaptureSource::image(name, ""),
                    NewSource::InputOverlay => CaptureSource::input_overlay(name),
                    NewSource::Chat => CaptureSource::chat(name),
                    NewSource::Alerts => CaptureSource::widget(name, WidgetKind::Alerts),
                    NewSource::Goal => CaptureSource::widget(name, WidgetKind::Goal),
                    NewSource::Ticker => CaptureSource::widget(name, WidgetKind::Ticker),
                    NewSource::Timer => CaptureSource::widget(name, WidgetKind::Timer),
                    NewSource::NowPlaying => CaptureSource::widget(name, WidgetKind::NowPlaying),
                };
                let id = source.id;
                if source.kind.is_local() {
                    let _ = source.start();
                }
                if !matches!(kind, NewSource::Display) {
                    // Pick the window / camera / URL / file / layout right away.
                    self.props_window = Some(super::properties::PropsWindow::new(id));
                }
                scene.add_item(source);
                self.selected_source = Some(scene.items.len() - 1);
            }
            SourceAction::Properties(j) if j < len => {
                self.selected_source = Some(j);
                // Nested scenes and groups: their filters.
                self.props_window = Some(props_for(&scene.items[j].source));
            }
            SourceAction::Interact(j) if j < len => {
                self.selected_source = Some(j);
                let id = scene.items[j].source.id;
                self.start_interact(id);
            }
            SourceAction::Projector(j) | SourceAction::Screenshot(j) if j < len => {
                let src = &scene.items[j].source;
                let name = src.name.clone();
                let what = match &src.kind {
                    CaptureKind::Scene { name } => Solo::Scene(name.clone()),
                    CaptureKind::Group { name } => Solo::Group(name.clone()),
                    _ => Solo::Source(src.id),
                };
                if matches!(action, SourceAction::Projector(_)) {
                    self.open_projector(super::projectors::ProjectorKind::Solo(what, name));
                } else {
                    self.screenshot_solo(what, name);
                }
            }
            SourceAction::ToggleExpand(j) if j < len => {
                if let CaptureKind::Group { name } = &scene.items[j].source.kind {
                    if !self.expanded_groups.remove(name) {
                        self.expanded_groups.insert(name.clone());
                    }
                }
            }
            SourceAction::AddScene(name) => {
                let label =
                    unique_name(&name, scene.items.iter().map(|it| it.source.name.as_str()));
                scene.add_item(CaptureSource::scene(label, name));
                self.selected_source = Some(scene.items.len() - 1);
            }
            SourceAction::AddPlugin(type_id, label) => {
                let name =
                    unique_name(&label, scene.items.iter().map(|it| it.source.name.as_str()));
                let mut source = CaptureSource::obs(name, type_id.clone());
                source.obs_origin = Some(crate::core::capture::ObsOrigin {
                    type_id,
                    settings: serde_json::json!({}),
                    filters: Vec::new(),
                });
                // Started (and shown) by `sync_plugin_sources`.
                self.props_window = Some(super::properties::PropsWindow::new(source.id));
                scene.add_item(source);
                self.selected_source = Some(scene.items.len() - 1);
            }
            _ => {}
        }
        if let Some(m) = message {
            self.notify(m);
        }
    }
}

/// Hide/Lock/Properties/Duplicate/Move/Remove for one source row.
/// Returns true if something was picked.
#[allow(clippy::too_many_arguments)]
fn row_menu(
    ui: &mut Ui,
    j: usize,
    visible: bool,
    locked: bool,
    is_plugin: bool,
    interactive: bool,
    last: usize,
    clip: (bool, bool, bool),
    keep: bool,
    action: &mut Option<SourceAction>,
) -> bool {
    let before = action.is_some();
    if widgets::menu_item(
        ui,
        Some(if visible { Icon::EyeOff } else { Icon::Eye }),
        if visible { "Hide" } else { "Show" },
    )
    .clicked()
    {
        *action = Some(SourceAction::ToggleVisible(j));
    }
    if widgets::menu_item(
        ui,
        Some(if locked { Icon::Unlock } else { Icon::Lock }),
        if locked { "Unlock" } else { "Lock" },
    )
    .clicked()
    {
        *action = Some(SourceAction::ToggleLock(j));
    }
    if is_plugin && widgets::menu_item(ui, Some(Icon::Sliders), "Properties & filters…").clicked()
    {
        *action = Some(SourceAction::Properties(j));
    }
    if is_plugin
        && widgets::menu_check(ui, keep, "Keep loaded off screen")
            .on_hover_text(
                "Keeps running while hidden or off screen: instant to show, videos don't restart",
            )
            .clicked()
    {
        *action = Some(SourceAction::ToggleKeep(j));
    }
    if interactive && widgets::menu_item(ui, Some(Icon::Globe), "Interact").clicked() {
        *action = Some(SourceAction::Interact(j));
    }
    if widgets::menu_item(ui, Some(Icon::Duplicate), "Duplicate").clicked() {
        *action = Some(SourceAction::Duplicate(j));
    }
    if widgets::menu_item(ui, Some(Icon::Monitor), "Open projector").clicked() {
        *action = Some(SourceAction::Projector(j));
    }
    if widgets::menu_item(ui, Some(Icon::Image), "Screenshot").clicked() {
        *action = Some(SourceAction::Screenshot(j));
    }
    widgets::menu_separator(ui);
    let (has_source, has_transform, has_filters) = clip;
    if widgets::menu_item(ui, Some(Icon::Duplicate), "Copy  (Ctrl+C)").clicked() {
        *action = Some(SourceAction::Copy(j));
    }
    if has_source && widgets::menu_item(ui, Some(Icon::Duplicate), "Paste  (Ctrl+V)").clicked() {
        *action = Some(SourceAction::Paste);
    }
    if widgets::menu_item(ui, Some(Icon::Layout), "Copy transform").clicked() {
        *action = Some(SourceAction::CopyTransform(j));
    }
    if has_transform
        && !locked
        && widgets::menu_item(ui, Some(Icon::Layout), "Paste transform").clicked()
    {
        *action = Some(SourceAction::PasteTransform(j));
    }
    if is_plugin && widgets::menu_item(ui, Some(Icon::Sliders), "Copy filters").clicked() {
        *action = Some(SourceAction::CopyFilters(j));
    }
    if is_plugin
        && has_filters
        && widgets::menu_item(ui, Some(Icon::Sliders), "Paste filters").clicked()
    {
        *action = Some(SourceAction::PasteFilters(j));
    }
    widgets::menu_separator(ui);
    if j > 0 && widgets::menu_item(ui, Some(Icon::ArrowUp), "Move up").clicked() {
        *action = Some(SourceAction::MoveUp(j));
    }
    if j < last && widgets::menu_item(ui, Some(Icon::ArrowDown), "Move down").clicked() {
        *action = Some(SourceAction::MoveDown(j));
    }
    widgets::menu_separator(ui);
    if widgets::menu_item_colored(ui, Some(Icon::Trash), "Remove", REC).clicked() {
        *action = Some(SourceAction::Delete(j));
    }
    action.is_some() && !before
}
