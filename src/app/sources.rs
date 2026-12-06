//! Sources panel: rows with visibility / lock toggles, per-row menu and a
//! pinned toolbar acting on the selected source.

use super::*;
use crate::core::capture::CaptureKind;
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
}

impl NewSource {
    const ALL: [NewSource; 5] = [
        NewSource::Display,
        NewSource::Window,
        NewSource::Camera,
        NewSource::Browser,
        NewSource::Image,
    ];

    fn label(self) -> &'static str {
        match self {
            NewSource::Display => "Display Capture",
            NewSource::Window => "Window Capture",
            NewSource::Camera => "Video Capture Device",
            NewSource::Browser => "Browser Source",
            NewSource::Image => "Image",
        }
    }

    fn icon(self) -> Icon {
        match self {
            NewSource::Display => Icon::Monitor,
            NewSource::Window => Icon::Window,
            NewSource::Camera => Icon::Camera,
            NewSource::Browser => Icon::Globe,
            NewSource::Image => Icon::Image,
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
}

/// OBS source types OBS Next already renders natively (or audio-only ones,
/// which belong in the mixer): not offered again under plugins.
const NATIVE_OBS_TYPES: [&str; 7] = [
    "monitor_capture",
    "window_capture",
    "game_capture",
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
                for j in 0..count {
                    self.source_row(ui, scene_idx, j, &mut action);
                    ui.add_space(4.0);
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
        let visible = item.visible;
        let locked = item.locked;
        let active = item.source.active;
        // Every source has Properties & filters now (plugin or native).
        let is_plugin = true;
        let selected = self.selected_source == Some(j);
        let last = self.compositor.scenes[scene_idx].items.len() - 1;

        let w = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(vec2(w, 52.0), Sense::click());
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
            let tw = rect.right() - tx - 70.0;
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
            "",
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

        let menu_id = ui.make_persistent_id(("src_more_popup", scene_idx, j));
        widgets::popup_menu(ui, &more, menu_id, PopupCloseBehavior::CloseOnClick, |ui| {
            row_menu(ui, j, visible, locked, is_plugin, last, action);
        });
        // Right-click the row: same menu.
        resp.context_menu(|ui| {
            if row_menu(ui, j, visible, locked, is_plugin, last, action) {
                ui.close_menu();
            }
        });

        if is_plugin && resp.double_clicked() {
            *action = Some(SourceAction::Properties(j));
        } else if resp.clicked() {
            *action = Some(SourceAction::Select(j));
        }
    }

    fn apply_source_action(&mut self, scene_idx: usize, action: SourceAction) {
        let Some(scene) = self.compositor.scenes.get_mut(scene_idx) else {
            return;
        };
        let len = scene.items.len();
        let mut message = None;
        match action {
            SourceAction::Select(j) => self.selected_source = Some(j),
            SourceAction::ToggleVisible(j) if j < len => {
                scene.items[j].visible = !scene.items[j].visible
            }
            SourceAction::ToggleLock(j) if j < len => {
                scene.items[j].locked = !scene.items[j].locked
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
                scene.items.insert(
                    j + 1,
                    crate::core::composite::SceneItem {
                        source: copy,
                        visible,
                        locked: false,
                        transform,
                        blend,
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
                };
                let id = source.id;
                if matches!(kind, NewSource::Display) {
                    let _ = source.start();
                } else {
                    // Pick the window / camera / URL / file right away.
                    self.props_window = Some(super::properties::PropsWindow::new(id));
                }
                scene.add_item(source);
                self.selected_source = Some(scene.items.len() - 1);
            }
            SourceAction::Properties(j) if j < len => {
                self.selected_source = Some(j);
                self.props_window = Some(super::properties::PropsWindow::new(
                    scene.items[j].source.id,
                ));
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
fn row_menu(
    ui: &mut Ui,
    j: usize,
    visible: bool,
    locked: bool,
    is_plugin: bool,
    last: usize,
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
    if widgets::menu_item(ui, Some(Icon::Duplicate), "Duplicate").clicked() {
        *action = Some(SourceAction::Duplicate(j));
    }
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
