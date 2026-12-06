//! Properties window for plugin sources and their OBS filters.
//!
//! The UI is generated from the properties each plugin declares (sliders,
//! checkboxes, lists, colors, files, fonts, buttons, groups), exactly like
//! OBS Studio, so any plugin is configurable without custom code.

use super::*;
use crate::core::capture::{CaptureSource, ObsFilter};
use crate::core::plugin_runtime::{self, Sheet};
use crate::plugin_protocol::{Prop, PropKind};
use crate::ui::icons::Icon;
use crate::ui::theme::*;
use crate::ui::widgets::Tone;
use egui::{vec2, Align, Color32, Frame, Layout, Margin, RichText, Ui};
use serde_json::{json, Map, Value};

/// Send edits to the plugin at most this often (sliders being dragged).
const SEND_INTERVAL: Duration = Duration::from_millis(60);
/// Take the plugin's view of the settings once edits have settled.
const SETTLE: Duration = Duration::from_millis(400);

pub(crate) struct PropsWindow {
    source_id: u64,
    /// `None`: the source's own settings; `Some(id)`: one of its filters.
    selected: Option<u64>,
    /// Local copy being edited.
    settings: Map<String, Value>,
    loaded: Option<(Option<u64>, u64)>,
    requested: Option<(Option<u64>, Instant)>,
    dirty: bool,
    last_sent: Option<Instant>,
    last_edit: Option<Instant>,
    add_filter: Option<usize>,
}

impl PropsWindow {
    pub fn new(source_id: u64) -> Self {
        Self {
            source_id,
            selected: None,
            settings: Map::new(),
            loaded: None,
            requested: None,
            dirty: false,
            last_sent: None,
            last_edit: None,
            add_filter: None,
        }
    }

    fn select(&mut self, target: Option<u64>) {
        if self.selected != target {
            self.selected = target;
            self.loaded = None;
            self.requested = None;
            self.settings.clear();
            self.dirty = false;
        }
    }
}

/// What the window asks the app to do (applied after drawing).
enum Change {
    Settings(Value),
    Button(String),
    AddFilter(String, String),
    RemoveFilter(u64),
    EnableFilter(u64, bool),
    MoveFilter(u64, bool),
}

impl ObsNextApp {
    fn source_by_id(&mut self, id: u64) -> Option<&mut CaptureSource> {
        self.compositor
            .scenes
            .iter_mut()
            .chain(self.compositor.groups.iter_mut())
            .flat_map(|s| s.items.iter_mut())
            .map(|it| &mut it.source)
            .find(|s| s.id == id)
    }

    /// Video filter types from the last plugin scan: (id, name).
    fn filter_types(&self) -> Vec<(String, String)> {
        let crate::core::plugin_host::ScanState::Done(report) = self.plugin_host.state() else {
            return Vec::new();
        };
        let mut v: Vec<(String, String)> = report
            .filters
            .iter()
            .filter(|t| t.video && !t.deprecated)
            .map(|t| (t.id.clone(), t.name.clone()))
            .collect();
        v.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
        v
    }

    pub(super) fn properties_window(&mut self, ctx: &Context) {
        let Some(mut w) = self.props_window.take() else {
            return;
        };
        let plugin_filter_types = self.filter_types();
        let Some(source) = self.source_by_id(w.source_id) else {
            return; // source removed: close
        };
        let id = source.id;
        let title = source.name.clone();
        // Native sources (display capture): settings + GPU filters, local.
        let native = !source.is_plugin();
        let running = native || source.active;
        let filter_types: Vec<(String, String)> = if native {
            crate::core::native_filters::NATIVE_FILTERS
                .iter()
                .map(|(id, name)| (id.to_string(), name.to_string()))
                .collect()
        } else {
            plugin_filter_types
        };
        let local_sheet = native.then(|| native_sheet(source, w.selected));
        let filters: Vec<ObsFilter> = source
            .obs_origin
            .as_ref()
            .map(|o| o.filters.clone())
            .unwrap_or_default();
        if w.selected
            .is_some_and(|f| !filters.iter().any(|x| x.id == f))
        {
            w.select(None);
        }

        // Fetch the sheet for what's selected; adopt the plugin's values
        // unless the user is mid-edit.
        let now = Instant::now();
        let settled = w.last_edit.is_none_or_elapsed(SETTLE) && !w.dirty;
        let sheet: Option<Sheet> = match local_sheet {
            Some(s) => {
                // Local values are the truth; take them unless mid-edit.
                if !w.dirty && (settled || w.loaded.map(|(t, _)| t) != Some(w.selected)) {
                    if let Value::Object(m) = &s.settings {
                        w.settings = m.clone();
                    }
                }
                w.loaded = Some((w.selected, s.revision));
                Some(s)
            }
            None => plugin_runtime::sheet(id, w.selected),
        };
        if running && !native {
            let fresh = sheet.as_ref().is_some_and(|s| {
                w.loaded
                    .map(|(t, r)| t != w.selected || r < s.revision)
                    .unwrap_or(true)
            });
            if let (true, true, Some(s)) = (fresh, settled, &sheet) {
                if let Value::Object(m) = &s.settings {
                    w.settings = m.clone();
                }
                w.loaded = Some((w.selected, s.revision));
            }
            let need = w.loaded.map(|(t, _)| t != w.selected).unwrap_or(true);
            let asked_recently = w.requested.is_some_and(|(t, at)| {
                t == w.selected && now.duration_since(at) < Duration::from_secs(2)
            });
            if need && !asked_recently {
                plugin_runtime::request_properties(id, w.selected);
                w.requested = Some((w.selected, now));
            }
        }

        let mut open = true;
        let mut changes: Vec<Change> = Vec::new();
        let max_h = (ctx.screen_rect().height() - 160.0).max(240.0);
        egui::Window::new(RichText::new(format!("Properties — {title}")).font(font_sb(16.0)))
            .id(egui::Id::new(("props_window", id)))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.screen_rect().center())
            .show(ctx, |ui| {
                ui.set_width(760.0);
                if !running {
                    ui.label(
                        RichText::new(match source_error(id) {
                            Some(e) => format!("This plugin source isn't running: {e}"),
                            None => "This plugin source isn't running yet.".into(),
                        })
                        .color(WARN),
                    );
                    return;
                }
                ui.horizontal_top(|ui| {
                    // ---- Left: source + filter chain ----
                    ui.allocate_ui_with_layout(
                        vec2(210.0, max_h),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(210.0);
                            ui.label(RichText::new("SOURCE").font(font_sb(10.5)).color(MUTED));
                            if ui
                                .selectable_label(w.selected.is_none(), "Settings")
                                .clicked()
                            {
                                w.select(None);
                            }
                            ui.add_space(10.0);
                            ui.label(RichText::new("FILTERS").font(font_sb(10.5)).color(MUTED));
                            if filters.is_empty() {
                                ui.label(RichText::new("No filters").color(MUTED));
                            }
                            let n_filters = filters.len();
                            for (k, f) in filters.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    let mut on = f.enabled;
                                    if ui.checkbox(&mut on, "").on_hover_text("Enabled").changed() {
                                        changes.push(Change::EnableFilter(f.id, on));
                                    }
                                    let label = if f.name.is_empty() {
                                        f.type_id.as_str()
                                    } else {
                                        f.name.as_str()
                                    };
                                    if ui
                                        .selectable_label(w.selected == Some(f.id), label)
                                        .clicked()
                                    {
                                        w.select(Some(f.id));
                                    }
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if widgets::icon_button(ui, Icon::Trash, "Remove filter")
                                            .clicked()
                                        {
                                            changes.push(Change::RemoveFilter(f.id));
                                        }
                                        // Order matters: filters run top to bottom.
                                        if k + 1 < n_filters
                                            && widgets::icon_button(
                                                ui,
                                                Icon::ArrowDown,
                                                "Move down",
                                            )
                                            .clicked()
                                        {
                                            changes.push(Change::MoveFilter(f.id, false));
                                        }
                                        if k > 0
                                            && widgets::icon_button(ui, Icon::ArrowUp, "Move up")
                                                .clicked()
                                        {
                                            changes.push(Change::MoveFilter(f.id, true));
                                        }
                                    });
                                });
                            }
                            ui.add_space(8.0);
                            if filter_types.is_empty() {
                                ui.label(
                                    RichText::new(
                                        "Scan plugins (Settings → Plugins) to add filters",
                                    )
                                    .font(font(12.0))
                                    .color(MUTED),
                                );
                            } else {
                                let current = w
                                    .add_filter
                                    .and_then(|i| filter_types.get(i))
                                    .map(|t| t.1.clone());
                                egui::ComboBox::from_id_salt(("add_filter", id))
                                    .width(200.0)
                                    .selected_text(current.unwrap_or_else(|| "Add filter…".into()))
                                    .show_ui(ui, |ui| {
                                        for (i, (_, name)) in filter_types.iter().enumerate() {
                                            if ui
                                                .selectable_label(w.add_filter == Some(i), name)
                                                .clicked()
                                            {
                                                w.add_filter = Some(i);
                                            }
                                        }
                                    });
                                if let Some((tid, name)) =
                                    w.add_filter.and_then(|i| filter_types.get(i))
                                {
                                    if widgets::action_button(
                                        ui,
                                        Some(Icon::Plus),
                                        None,
                                        "Add",
                                        Tone::Primary,
                                        32.0,
                                    )
                                    .clicked()
                                    {
                                        changes.push(Change::AddFilter(tid.clone(), name.clone()));
                                        w.add_filter = None;
                                    }
                                }
                            }
                        },
                    );

                    ui.separator();

                    // ---- Right: generated settings ----
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        match &sheet {
                            Some(s) if w.loaded.is_some_and(|(t, _)| t == w.selected) => {
                                if s.props.iter().all(|p| !p.visible) {
                                    ui.label(RichText::new("No settings").color(MUTED));
                                }
                                egui::ScrollArea::vertical()
                                    .id_salt(("props_scroll", id, w.selected))
                                    .max_height(max_h)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        Frame::new()
                                            .inner_margin(Margin {
                                                left: 0,
                                                right: 14,
                                                top: 0,
                                                bottom: 0,
                                            })
                                            .show(ui, |ui| {
                                                egui::Grid::new(("props_grid", id, w.selected))
                                                    .num_columns(2)
                                                    .spacing(vec2(16.0, 10.0))
                                                    .min_col_width(150.0)
                                                    .show(ui, |ui| {
                                                        for p in &s.props {
                                                            prop_ui(
                                                                ui,
                                                                p,
                                                                &mut w.settings,
                                                                &mut w.dirty,
                                                                &mut changes,
                                                            );
                                                        }
                                                    });
                                            });
                                    });
                            }
                            _ => {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(RichText::new("Loading settings…").color(TEXT_DIM));
                                });
                            }
                        }
                    });
                });
            });

        // Push edits (throttled), then apply list/filter changes.
        if w.dirty {
            w.last_edit = Some(now);
            if w.last_sent.is_none_or_elapsed(SEND_INTERVAL) {
                changes.push(Change::Settings(Value::Object(w.settings.clone())));
                w.dirty = false;
                w.last_sent = Some(now);
            }
        }
        let mut refresh = false;
        if let Some(source) = self.source_by_id(id) {
            for c in changes {
                match c {
                    Change::Settings(v) => {
                        match w.selected {
                            None if native => {
                                let index =
                                    v.get("monitor").and_then(|m| m.as_u64()).unwrap_or(0) as u32;
                                let cursor = v
                                    .get("capture_cursor")
                                    .and_then(|c| c.as_bool())
                                    .unwrap_or(true);
                                source.set_display(index, !cursor);
                            }
                            None => source.set_obs_settings(v),
                            Some(f) => source.set_filter_settings(f, v),
                        }
                        refresh = !native; // plugin visibility may depend on values
                    }
                    Change::Button(name) => plugin_runtime::press_button(id, w.selected, &name),
                    Change::AddFilter(tid, name) => {
                        let f = ObsFilter::new(tid, name, json!({}), true);
                        let fid = f.id;
                        source.add_filter(f);
                        w.select(Some(fid));
                    }
                    Change::RemoveFilter(f) => source.remove_filter(f),
                    Change::MoveFilter(f, up) => source.move_filter(f, up),
                    Change::EnableFilter(f, on) => source.set_filter_enabled(f, on),
                }
            }
        }
        if refresh {
            plugin_runtime::request_properties(id, w.selected);
            w.requested = Some((w.selected, now));
        }
        if open {
            self.props_window = Some(w);
        }
    }
}

/// Settings UI for a native source (or one of its GPU filters), built here.
fn native_sheet(source: &CaptureSource, selected: Option<u64>) -> Sheet {
    use crate::core::capture::CaptureKind;
    use crate::core::native_filters;
    use crate::plugin_protocol::ListItem;
    match selected {
        Some(fid) => {
            let f = source
                .obs_origin
                .as_ref()
                .and_then(|o| o.filters.iter().find(|f| f.id == fid));
            match f {
                Some(f) => {
                    let settings = native_filters::with_defaults(&f.type_id, &f.settings);
                    let props = if native_filters::is_native(&f.type_id) {
                        native_filters::props(&f.type_id, &settings)
                    } else {
                        vec![Prop {
                            name: "_".into(),
                            label: "Not available on this source".into(),
                            tooltip: String::new(),
                            visible: true,
                            enabled: true,
                            kind: PropKind::Text { mode: 3 },
                        }]
                    };
                    let mut settings = settings;
                    if !native_filters::is_native(&f.type_id) {
                        settings.insert(
                            "_".into(),
                            json!(format!(
                                "\"{}\" runs on plugin sources only. Kept from your OBS import, but not applied to display capture.",
                                f.type_id
                            )),
                        );
                    }
                    Sheet {
                        props,
                        settings: Value::Object(settings),
                        revision: 0,
                    }
                }
                None => Sheet {
                    props: Vec::new(),
                    settings: json!({}),
                    revision: 0,
                },
            }
        }
        None => {
            let (index, hide) = match source.kind {
                CaptureKind::Display { index, hide_cursor } => (index, hide_cursor),
                _ => (0, false),
            };
            let monitors = crate::core::capture::monitor_names();
            let items = monitors
                .iter()
                .enumerate()
                .map(|(i, name)| ListItem {
                    label: name.clone(),
                    value: json!(i),
                    disabled: false,
                })
                .collect();
            let prop = |name: &str, label: &str, kind: PropKind| Prop {
                name: name.into(),
                label: label.into(),
                tooltip: String::new(),
                visible: true,
                enabled: true,
                kind,
            };
            Sheet {
                props: vec![
                    prop(
                        "monitor",
                        "Display",
                        PropKind::List {
                            editable: false,
                            format: 1,
                            items,
                        },
                    ),
                    prop("capture_cursor", "Capture cursor", PropKind::Bool),
                ],
                settings: json!({ "monitor": index, "capture_cursor": !hide }),
                revision: 0,
            }
        }
    }
}

fn source_error(id: u64) -> Option<String> {
    plugin_runtime::source_error(id)
}

trait ElapsedExt {
    fn is_none_or_elapsed(&self, d: Duration) -> bool;
}

impl ElapsedExt for Option<Instant> {
    fn is_none_or_elapsed(&self, d: Duration) -> bool {
        self.map_or(true, |t| t.elapsed() >= d)
    }
}

/// OBS colors are 0xAABBGGRR.
fn to_color(v: i64) -> Color32 {
    let v = v as u32;
    Color32::from_rgba_unmultiplied(v as u8, (v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8)
}

fn from_color(c: Color32, alpha: bool) -> i64 {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    let a = if alpha { a } else { 255 };
    ((a as u32) << 24 | (b as u32) << 16 | (g as u32) << 8 | r as u32) as i64
}

/// "Images (*.png *.jpg);;All files (*.*)" → rfd filters.
fn path_filters(dialog: rfd::FileDialog, filter: &str) -> rfd::FileDialog {
    let mut dialog = dialog;
    for part in filter.split(";;") {
        let (name, rest) = part.split_once('(').unwrap_or((part, ""));
        let exts: Vec<String> = rest
            .trim_end_matches(')')
            .split_whitespace()
            .filter_map(|p| p.strip_prefix("*."))
            .filter(|e| *e != "*")
            .map(String::from)
            .collect();
        if !exts.is_empty() {
            dialog = dialog.add_filter(name.trim(), &exts);
        }
    }
    dialog
}

fn prop_ui(
    ui: &mut Ui,
    p: &Prop,
    s: &mut Map<String, Value>,
    dirty: &mut bool,
    changes: &mut Vec<Change>,
) {
    if !p.visible {
        return;
    }
    let label = |ui: &mut Ui| {
        let r = ui.label(RichText::new(&p.label).color(TEXT_DIM));
        if !p.tooltip.is_empty() {
            r.on_hover_text(&p.tooltip);
        }
    };
    match &p.kind {
        PropKind::Group { checkable, props } => {
            ui.end_row();
            let mut on = s.get(&p.name).and_then(|v| v.as_bool()).unwrap_or(true);
            if *checkable {
                if ui
                    .checkbox(
                        &mut on,
                        RichText::new(&p.label).font(font_sb(13.5)).color(TEXT),
                    )
                    .changed()
                {
                    s.insert(p.name.clone(), json!(on));
                    *dirty = true;
                }
            } else {
                ui.label(RichText::new(&p.label).font(font_sb(13.5)).color(TEXT));
            }
            ui.end_row();
            if on || !*checkable {
                for inner in props {
                    prop_ui(ui, inner, s, dirty, changes);
                }
            }
            return;
        }
        PropKind::Button => {
            ui.label("");
            if ui
                .add_enabled(p.enabled, egui::Button::new(&p.label))
                .on_hover_text(&p.tooltip)
                .clicked()
            {
                changes.push(Change::Button(p.name.clone()));
            }
            ui.end_row();
            return;
        }
        PropKind::Text { mode: 3 } => {
            // Informational text spans both columns.
            label(ui);
            let text = s.get(&p.name).and_then(|v| v.as_str()).unwrap_or_default();
            ui.add(egui::Label::new(RichText::new(text).color(MUTED)).wrap());
            ui.end_row();
            return;
        }
        PropKind::Bool => {
            ui.label("");
            let mut v = s.get(&p.name).and_then(|v| v.as_bool()).unwrap_or(false);
            let r = ui.add_enabled(p.enabled, egui::Checkbox::new(&mut v, &p.label));
            if !p.tooltip.is_empty() {
                r.clone().on_hover_text(&p.tooltip);
            }
            if r.changed() {
                s.insert(p.name.clone(), json!(v));
                *dirty = true;
            }
            ui.end_row();
            return;
        }
        _ => {}
    }

    label(ui);
    ui.add_enabled_ui(p.enabled, |ui| match &p.kind {
        PropKind::Int {
            min,
            max,
            step,
            slider,
            suffix,
        } => {
            let mut v = s.get(&p.name).and_then(|v| v.as_i64()).unwrap_or(0);
            let r = if *slider && max > min {
                ui.add(
                    egui::Slider::new(&mut v, *min..=*max)
                        .step_by(*step as f64)
                        .suffix(suffix),
                )
            } else {
                ui.add(
                    egui::DragValue::new(&mut v)
                        .range(*min..=*max)
                        .speed(*step as f64)
                        .suffix(suffix),
                )
            };
            if r.changed() {
                s.insert(p.name.clone(), json!(v));
                *dirty = true;
            }
        }
        PropKind::Float {
            min,
            max,
            step,
            slider,
            suffix,
        } => {
            let mut v = s.get(&p.name).and_then(|v| v.as_f64()).unwrap_or(0.0);
            let r = if *slider && max > min {
                ui.add(
                    egui::Slider::new(&mut v, *min..=*max)
                        .step_by(*step)
                        .suffix(suffix),
                )
            } else {
                ui.add(
                    egui::DragValue::new(&mut v)
                        .range(*min..=*max)
                        .speed(step.max(0.01))
                        .suffix(suffix),
                )
            };
            if r.changed() {
                s.insert(p.name.clone(), json!(v));
                *dirty = true;
            }
        }
        PropKind::Text { mode } => {
            let mut v = s
                .get(&p.name)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let edit = match mode {
                1 => egui::TextEdit::singleline(&mut v).password(true),
                2 => egui::TextEdit::multiline(&mut v).desired_rows(4),
                _ => egui::TextEdit::singleline(&mut v),
            };
            let r = ui.add(edit.desired_width(f32::INFINITY));
            if r.changed() {
                s.insert(p.name.clone(), json!(v));
            }
            // Text applies when you leave the field (no reload per keystroke).
            if r.lost_focus() {
                *dirty = true;
            }
        }
        PropKind::Path {
            mode,
            filter,
            default_path,
        } => {
            let mut v = s
                .get(&p.name)
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut v).desired_width(ui.available_width() - 90.0),
                );
                if r.changed() {
                    s.insert(p.name.clone(), json!(v.clone()));
                }
                if r.lost_focus() {
                    *dirty = true;
                }
                if ui.button("Browse…").clicked() {
                    let mut dialog = rfd::FileDialog::new();
                    let start = if v.is_empty() {
                        default_path.clone()
                    } else {
                        v.clone()
                    };
                    if !start.is_empty() {
                        let start = std::path::Path::new(&start);
                        let dir = if start.is_dir() {
                            Some(start)
                        } else {
                            start.parent()
                        };
                        if let Some(d) = dir {
                            dialog = dialog.set_directory(d);
                        }
                    }
                    let picked = match mode {
                        2 => dialog.pick_folder(),
                        1 => path_filters(dialog, filter).save_file(),
                        _ => path_filters(dialog, filter).pick_file(),
                    };
                    if let Some(path) = picked {
                        s.insert(
                            p.name.clone(),
                            json!(path.display().to_string().replace('\\', "/")),
                        );
                        *dirty = true;
                    }
                }
            });
        }
        PropKind::List {
            editable, items, ..
        } => {
            let current = s.get(&p.name).cloned().unwrap_or(Value::Null);
            let shown = items
                .iter()
                .find(|i| i.value == current)
                .map(|i| i.label.clone())
                .unwrap_or_else(|| current.as_str().map(String::from).unwrap_or_default());
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt(("prop_list", &p.name))
                    .width(320.0)
                    .selected_text(shown)
                    .show_ui(ui, |ui| {
                        for item in items {
                            let r = ui.add_enabled(
                                !item.disabled,
                                egui::SelectableLabel::new(item.value == current, &item.label),
                            );
                            if r.clicked() {
                                s.insert(p.name.clone(), item.value.clone());
                                *dirty = true;
                            }
                        }
                    });
                if *editable {
                    let mut v = s
                        .get(&p.name)
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let r = ui.add(egui::TextEdit::singleline(&mut v).desired_width(160.0));
                    if r.changed() {
                        s.insert(p.name.clone(), json!(v));
                    }
                    if r.lost_focus() {
                        *dirty = true;
                    }
                }
            });
        }
        PropKind::Color { alpha } => {
            let mut c = to_color(
                s.get(&p.name)
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0xFFFF_FFFF),
            );
            let mode = if *alpha {
                egui::color_picker::Alpha::OnlyBlend
            } else {
                egui::color_picker::Alpha::Opaque
            };
            if egui::color_picker::color_edit_button_srgba(ui, &mut c, mode).changed() {
                s.insert(p.name.clone(), json!(from_color(c, *alpha)));
                *dirty = true;
            }
        }
        PropKind::Font => {
            let mut font = s.get(&p.name).cloned().unwrap_or_else(|| json!({}));
            let mut face = font
                .get("face")
                .and_then(|v| v.as_str())
                .unwrap_or("Arial")
                .to_string();
            let mut size = font.get("size").and_then(|v| v.as_i64()).unwrap_or(72);
            let mut changed = false;
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut face).desired_width(200.0));
                if r.lost_focus() {
                    changed = true;
                }
                if ui
                    .add(
                        egui::DragValue::new(&mut size)
                            .range(1..=1024)
                            .suffix(" pt"),
                    )
                    .changed()
                {
                    changed = true;
                }
            });
            if !font.is_object() {
                font = json!({});
            }
            font["face"] = json!(face);
            font["size"] = json!(size);
            s.insert(p.name.clone(), font);
            if changed {
                *dirty = true;
            }
        }
        PropKind::Unsupported { .. } => {
            ui.label(RichText::new("Not editable in OBS Next yet").color(MUTED));
        }
        PropKind::Bool | PropKind::Button | PropKind::Group { .. } => {}
    });
    ui.end_row();
}
