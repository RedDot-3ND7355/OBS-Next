//! Properties window for plugin sources and their OBS filters.
//!
//! The UI is generated from the properties each plugin declares (sliders,
//! checkboxes, lists, colors, files, fonts, buttons, groups), exactly like
//! OBS Studio, so any plugin is configurable without custom code.

use crate::ui::widgets::Named;
use super::*;
use crate::core::capture::{CaptureKind, CaptureSource, ObsFilter};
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
    /// Filters of a scene or group ("scene:Name" / "group:Name") instead
    /// of a source; `source_id` is then its feed in the plugin host.
    container: Option<String>,
    /// `None`: the source's own settings; `Some(id)`: one of its filters.
    selected: Option<u64>,
    /// Local copy being edited.
    settings: Map<String, Value>,
    loaded: Option<(Option<u64>, u64)>,
    requested: Option<(Option<u64>, Instant)>,
    /// Asked for settings and still waiting since (cleared once they
    /// arrive): a long wait shows what to do instead of spinning forever.
    waiting_since: Option<Instant>,
    dirty: bool,
    last_sent: Option<Instant>,
    last_edit: Option<Instant>,
    add_filter: Option<usize>,
}

impl PropsWindow {
    pub fn new(source_id: u64) -> Self {
        Self {
            source_id,
            container: None,
            selected: None,
            settings: Map::new(),
            loaded: None,
            requested: None,
            waiting_since: None,
            dirty: false,
            last_sent: None,
            last_edit: None,
            add_filter: None,
        }
    }

    /// Filters of a scene or group (`key`: "scene:Name" / "group:Name").
    pub fn container(key: String) -> Self {
        let mut w = Self::new(0);
        w.container = Some(key);
        w
    }

    /// The plugin host object changed (filters re-attached): fetch again.
    fn retarget(&mut self, id: u64) {
        if self.source_id != id {
            self.source_id = id;
            self.loaded = None;
            self.requested = None;
            self.waiting_since = None;
            self.settings.clear();
            self.dirty = false;
        }
    }

    fn select(&mut self, target: Option<u64>) {
        if self.selected != target {
            self.selected = target;
            self.loaded = None;
            self.requested = None;
            self.waiting_since = None;
            self.settings.clear();
            self.dirty = false;
        }
    }
}

/// The settings sheet of an output's OBS encoder (Settings → Output →
/// "Encoder settings…"). Edits go into the output draft (saved with the
/// page's Save button) and apply the next time the output starts.
pub(crate) struct EncoderPropsWindow {
    /// The output in `outputs_draft`, by position and name.
    output: usize,
    name: String,
    encoder: String,
    /// Only sheets newer than this are for this window.
    after: u64,
    /// The plugin host can't run.
    error: Option<String>,
    w: PropsWindow,
}

impl EncoderPropsWindow {
    pub fn new(output: usize, name: &str, encoder: &str) -> Self {
        Self {
            output,
            name: name.to_string(),
            encoder: encoder.to_string(),
            after: plugin_runtime::encoder_sheet(encoder).map_or(0, |s| s.revision),
            error: None,
            w: PropsWindow::new(0),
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
        if let Some(key) = w.container.clone() {
            self.container_filters_window(ctx, w, &key);
            return;
        }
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
            if need {
                w.waiting_since.get_or_insert(now);
            } else {
                w.waiting_since = None;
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
                sheet_ui(
                    ui,
                    &mut w,
                    id,
                    true,
                    &filters,
                    &filter_types,
                    &sheet,
                    max_h,
                    &mut changes,
                );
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
        // Settings given to a shared source, for its other items.
        let mut shared_settings: Option<(String, String, Value)> = None;
        if let Some(source) = self.source_by_id(id) {
            for c in changes {
                match c {
                    Change::Settings(v) => {
                        match w.selected {
                            None if native
                                && matches!(source.kind, CaptureKind::InputOverlay { .. }) =>
                            {
                                if let CaptureKind::InputOverlay { config } = &source.kind {
                                    let next = config.with_settings(&v);
                                    source.set_input_overlay(next);
                                }
                            }
                            None if native => {
                                let index =
                                    v.get("monitor").and_then(|m| m.as_u64()).unwrap_or(0) as u32;
                                let cursor = v
                                    .get("capture_cursor")
                                    .and_then(|c| c.as_bool())
                                    .unwrap_or(true);
                                source.set_display(index, !cursor);
                            }
                            None => {
                                if let Some(o) = &source.obs_origin {
                                    shared_settings =
                                        Some((source.name.clone(), o.type_id.clone(), v.clone()));
                                }
                                source.set_obs_settings(v);
                            }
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
        // The other items of the same source (same name and type, in any
        // scene) save the same settings: the plugin host already runs them
        // as one, but each item keeps its own saved copy.
        if let Some((name, type_id, v)) = shared_settings {
            self.share_source_settings(id, &name, &type_id, &v);
        }
        if refresh {
            plugin_runtime::request_properties(id, w.selected);
            w.requested = Some((w.selected, now));
        }
        if open {
            self.props_window = Some(w);
        }
    }

    /// Copy `settings` to the saved copies of every other item that shares
    /// source `id` (same name and plugin type).
    pub(super) fn share_source_settings(&mut self, id: u64, name: &str, type_id: &str, settings: &Value) {
        let others = self
            .compositor
            .scenes
            .iter_mut()
            .chain(self.compositor.groups.iter_mut())
            .flat_map(|s| s.items.iter_mut())
            .map(|it| &mut it.source)
            .filter(|s| {
                s.id != id
                    && s.name == name
                    && s.obs_origin.as_ref().is_some_and(|o| o.type_id == type_id)
            });
        for s in others {
            // Same path as an edit of its own (a window capture's native
            // capture follows its settings too).
            s.set_obs_settings(settings.clone());
        }
    }
}

impl ObsNextApp {
    /// A scene or group by container key ("scene:Name" / "group:Name").
    fn container_mut(&mut self, key: &str) -> Option<&mut Scene> {
        if let Some(n) = key.strip_prefix("scene:") {
            self.compositor.scenes.iter_mut().find(|s| s.name == n)
        } else {
            let n = key.strip_prefix("group:")?;
            self.compositor.groups.iter_mut().find(|g| g.name == n)
        }
    }

    /// The filter list behind a Filters window key: a scene or group, or a
    /// mixer channel ("audio:Name").
    fn filters_mut(&mut self, key: &str) -> Option<&mut Vec<ObsFilter>> {
        if let Some(n) = key.strip_prefix("audio:") {
            let src = self.mixer.sources.iter_mut().find(|s| s.name == n)?;
            return Some(&mut src.filters);
        }
        self.container_mut(key).map(|c| &mut c.filters)
    }

    /// Audio filter types from the last plugin scan: (id, name).
    fn audio_filter_types(&self) -> Vec<(String, String)> {
        let crate::core::plugin_host::ScanState::Done(report) = self.plugin_host.state() else {
            return Vec::new();
        };
        let mut v: Vec<(String, String)> = report
            .filters
            .iter()
            .filter(|t| t.audio && !t.deprecated)
            .map(|t| (t.id.clone(), t.name.clone()))
            .collect();
        v.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
        v
    }

    /// Filters on a whole scene or group: the same filter list and
    /// generated settings as a source's, run in the plugin host on the
    /// container's image.
    fn container_filters_window(&mut self, ctx: &Context, mut w: PropsWindow, key: &str) {
        let audio = key.starts_with("audio:");
        let filter_types = if audio {
            self.audio_filter_types()
        } else {
            self.filter_types()
        };
        let plugins = self.obs_dir().is_some();
        let Some(list) = self.filters_mut(key) else {
            return; // scene / group / channel gone: close
        };
        let filters: Vec<ObsFilter> = list.clone();
        let title = key
            .split_once(':')
            .map(|(_, n)| n)
            .unwrap_or(key)
            .to_string();
        // Mixer channels: their sync offset is set here too.
        let sync_before = if audio {
            self.mixer
                .sources
                .iter()
                .find(|s| s.name == title)
                .map(|s| s.sync_ms)
        } else {
            None
        };
        let mut sync = sync_before;
        let id = if audio {
            self.audio_fx.get(key).map(|c| c.id)
        } else {
            self.container_fx.get(key).map(|c| c.id)
        };
        w.retarget(id.unwrap_or(0));
        // Something selected that still exists (else the first filter).
        if !w
            .selected
            .is_some_and(|f| filters.iter().any(|x| x.id == f))
        {
            w.select(filters.first().map(|f| f.id));
        }

        let now = Instant::now();
        let settled = w.last_edit.is_none_or_elapsed(SETTLE) && !w.dirty;
        let sheet: Option<Sheet> = match (id, w.selected) {
            (Some(id), Some(f)) => plugin_runtime::sheet(id, Some(f)),
            _ => None,
        };
        if let (Some(id), Some(_)) = (id, w.selected) {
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
        let kind = if audio {
            "mixer channel"
        } else if key.starts_with("group:") {
            "group"
        } else {
            "scene"
        };
        egui::Window::new(RichText::new(format!("Filters — {title}")).font(font_sb(16.0)))
            .id(egui::Id::new(("container_filters", key)))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.screen_rect().center())
            .show(ctx, |ui| {
                ui.set_width(760.0);
                if let Some(ms) = sync.as_mut() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Sync offset").color(TEXT_DIM));
                        ui.add(
                            egui::DragValue::new(ms)
                                .range(0..=crate::core::audio::MAX_SYNC_MS)
                                .speed(1.0)
                                .suffix(" ms"),
                        ).named("Sync offset");
                        ui.label(
                            RichText::new(
                                "Delays this channel, e.g. so your voice lines up with a slower webcam.",
                            )
                            .font(font(12.0))
                            .color(MUTED),
                        );
                    });
                    // What the filters themselves add (measured in the
                    // plugin host; the trip there and back is well under 1 ms).
                    if let Some(d) = id.and_then(plugin_runtime::audio_delay) {
                        ui.label(
                            RichText::new(format!("Filters add about {d:.0} ms of delay"))
                                .font(font(12.0))
                                .color(TEXT_DIM),
                        );
                    }
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);
                }
                if !plugins {
                    ui.label(
                        RichText::new(format!(
                            "Filters on a {kind} run in the plugin host: choose your OBS Studio install in Settings → Plugins."
                        ))
                        .color(WARN),
                    );
                    return;
                }
                if let Some(e) = id.and_then(source_error) {
                    ui.label(RichText::new(format!("These filters can't run: {e}")).color(WARN));
                    ui.add_space(6.0);
                }
                sheet_ui(
                    ui,
                    &mut w,
                    id.unwrap_or(0),
                    false,
                    &filters,
                    &filter_types,
                    &sheet,
                    max_h,
                    &mut changes,
                );
            });

        // Push edits (throttled), then apply list changes (a changed list
        // re-attaches the filters, see `sync_container_fx`).
        if w.dirty {
            w.last_edit = Some(now);
            if w.last_sent.is_none_or_elapsed(SEND_INTERVAL) {
                changes.push(Change::Settings(Value::Object(w.settings.clone())));
                w.dirty = false;
                w.last_sent = Some(now);
            }
        }
        let mut refresh = false;
        let selected = w.selected;
        // Mixer channels are saved with the collection when marked changed.
        if audio && !changes.is_empty() {
            self.mixer_dirty = true;
        }
        if let (Some(ms), true) = (sync, sync != sync_before) {
            if let Some(s) = self.mixer.sources.iter_mut().find(|s| s.name == title) {
                s.sync_ms = ms;
                self.mixer_dirty = true;
            }
        }
        if let Some(filters) = self.filters_mut(key) {
            for c in changes {
                match c {
                    Change::Settings(v) => {
                        if let Some(f) = selected {
                            if let Some(x) = filters.iter_mut().find(|x| x.id == f) {
                                x.settings = v.clone();
                            }
                            if let Some(id) = id {
                                plugin_runtime::update_filter(id, f, v);
                            }
                            refresh = true; // visibility may depend on values
                        }
                    }
                    Change::Button(name) => {
                        if let Some(id) = id {
                            plugin_runtime::press_button(id, selected, &name);
                        }
                    }
                    Change::AddFilter(tid, name) => {
                        let f = ObsFilter::new(tid, name, json!({}), true);
                        let fid = f.id;
                        filters.push(f);
                        w.select(Some(fid));
                    }
                    Change::RemoveFilter(f) => filters.retain(|x| x.id != f),
                    Change::MoveFilter(f, up) => {
                        if let Some(pos) = filters.iter().position(|x| x.id == f) {
                            let to = if up {
                                pos.checked_sub(1)
                            } else {
                                (pos + 1 < filters.len()).then_some(pos + 1)
                            };
                            if let Some(to) = to {
                                filters.swap(pos, to);
                            }
                        }
                    }
                    Change::EnableFilter(f, on) => {
                        if let Some(x) = filters.iter_mut().find(|x| x.id == f) {
                            x.enabled = on;
                        }
                        if let Some(id) = id {
                            plugin_runtime::set_filter_enabled(id, f, on);
                        }
                    }
                }
            }
        }
        if let (true, Some(id)) = (refresh, id) {
            plugin_runtime::request_properties(id, w.selected);
            w.requested = Some((w.selected, now));
        }
        if open {
            self.props_window = Some(w);
        }
    }

    /// Properties sheet of the OBS transition (Settings → Video): the
    /// plugin's own settings UI; edits go into `obs_transition.settings`
    /// (applied by `sync_obs_transition`, saved once they settle).
    pub(super) fn transition_properties_window(&mut self, ctx: &Context) {
        // Write edited settings to settings.json once typing has stopped.
        if self
            .tr_settings_dirty
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(1))
        {
            self.tr_settings_dirty = None;
            self.save_settings_quietly();
        }
        let Some(mut w) = self.tr_props_window.take() else {
            return;
        };
        let Some(t) = self.obs_tr.as_ref() else {
            return; // not an OBS transition anymore: close
        };
        // Recreated (other type, plugin host restarted…): start over.
        if t.id != w.source_id {
            w = PropsWindow::new(t.id);
        }
        let id = t.id;
        let title = t.def.name.clone();
        let error = source_error(id);
        let now = Instant::now();
        let settled = w.last_edit.is_none_or_elapsed(SETTLE) && !w.dirty;
        let sheet = plugin_runtime::sheet(id, None);
        if error.is_none() {
            let fresh = sheet
                .as_ref()
                .is_some_and(|s| w.loaded.map(|(_, r)| r < s.revision).unwrap_or(true));
            if let (true, true, Some(s)) = (fresh, settled, &sheet) {
                if let Value::Object(m) = &s.settings {
                    w.settings = m.clone();
                }
                w.loaded = Some((None, s.revision));
            }
            let asked_recently = w
                .requested
                .is_some_and(|(_, at)| now.duration_since(at) < Duration::from_secs(2));
            if w.loaded.is_none() && !asked_recently {
                plugin_runtime::request_properties(id, None);
                w.requested = Some((None, now));
            }
        }

        let mut open = true;
        let mut changes: Vec<Change> = Vec::new();
        let max_h = (ctx.screen_rect().height() - 160.0).max(240.0);
        egui::Window::new(
            RichText::new(format!("Transition properties — {title}")).font(font_sb(16.0)),
        )
        .id(egui::Id::new("transition_props_window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.screen_rect().center())
        .show(ctx, |ui| {
            ui.set_width(560.0);
            if let Some(e) = &error {
                ui.label(RichText::new(format!("This transition isn't running: {e}")).color(WARN));
                return;
            }
            match &sheet {
                Some(s) if w.loaded.is_some() => {
                    if s.props.iter().all(|p| !p.visible) {
                        ui.label(RichText::new("No settings").color(MUTED));
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("transition_props_scroll")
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
                                    egui::Grid::new("transition_props_grid")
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
                        ui.label(
                            RichText::new("Starting the transition in the plugin host…")
                                .color(TEXT_DIM),
                        );
                    });
                }
            }
        });

        // Edits (throttled) go into the saved definition; the plugin host
        // gets them through `sync_obs_transition`.
        if w.dirty {
            w.last_edit = Some(now);
            if w.last_sent.is_none_or_elapsed(SEND_INTERVAL) {
                changes.push(Change::Settings(Value::Object(w.settings.clone())));
                w.dirty = false;
                w.last_sent = Some(now);
            }
        }
        let mut refresh = false;
        for c in changes {
            match c {
                Change::Settings(v) => {
                    if let Some(def) = self.obs_transition.as_mut() {
                        def.settings = v;
                        self.tr_settings_dirty = Some(now);
                        refresh = true; // visibility may depend on values
                    }
                }
                Change::Button(name) => plugin_runtime::press_button(id, None, &name),
                _ => {}
            }
        }
        if refresh {
            // Apply now, so the refreshed sheet reflects the new values.
            self.sync_obs_transition();
            plugin_runtime::request_properties(id, None);
            w.requested = Some((None, now));
        }
        if open {
            self.tr_props_window = Some(w);
        } else if self.tr_settings_dirty.take().is_some() {
            self.save_settings_quietly();
        }
    }
}

/// The filter chain (left) and the generated settings of what's selected
/// (right). `own_settings`: list the source's own settings first (scenes
/// and groups only have filters).
#[allow(clippy::too_many_arguments)]
fn sheet_ui(
    ui: &mut Ui,
    w: &mut PropsWindow,
    id: u64,
    own_settings: bool,
    filters: &[ObsFilter],
    filter_types: &[(String, String)],
    sheet: &Option<Sheet>,
    max_h: f32,
    changes: &mut Vec<Change>,
) {
    ui.horizontal_top(|ui| {
        // ---- Left: source + filter chain ----
        ui.allocate_ui_with_layout(vec2(210.0, max_h), Layout::top_down(Align::Min), |ui| {
            ui.set_width(210.0);
            if own_settings {
                ui.label(RichText::new("SOURCE").font(font_sb(10.5)).color(MUTED));
                if ui
                    .selectable_label(w.selected.is_none(), "Settings")
                    .clicked()
                {
                    w.select(None);
                }
                ui.add_space(10.0);
            }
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
                        if widgets::icon_button(ui, Icon::Trash, "Remove filter").clicked() {
                            changes.push(Change::RemoveFilter(f.id));
                        }
                        // Order matters: filters run top to bottom.
                        if k + 1 < n_filters
                            && widgets::icon_button(ui, Icon::ArrowDown, "Move down").clicked()
                        {
                            changes.push(Change::MoveFilter(f.id, false));
                        }
                        if k > 0 && widgets::icon_button(ui, Icon::ArrowUp, "Move up").clicked() {
                            changes.push(Change::MoveFilter(f.id, true));
                        }
                    });
                });
            }
            ui.add_space(8.0);
            if filter_types.is_empty() {
                ui.label(
                    RichText::new("Scan plugins (Settings → Plugins) to add filters")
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
                            if ui.selectable_label(w.add_filter == Some(i), name).clicked() {
                                w.add_filter = Some(i);
                            }
                        }
                    }).named("Add filter");
                if let Some((tid, name)) = w.add_filter.and_then(|i| filter_types.get(i)) {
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
        });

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
                                                    &mut *changes,
                                                );
                                            }
                                        });
                                });
                        });
                }
                _ if !own_settings && w.selected.is_none() => {
                    ui.label(
                        RichText::new("Add a filter on the left to change how it looks.")
                            .color(TEXT_DIM),
                    );
                }
                _ => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Loading settings…").color(TEXT_DIM));
                    });
                    // No answer for a while: the plugin host is busy or
                    // stuck (a camera's settings wait on the camera, which
                    // another app may be holding).
                    if w.waiting_since.is_some_and(|t| t.elapsed() > Duration::from_secs(8)) {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(
                                "The plugin host hasn't sent these settings yet. A camera's settings \
                                 wait for the camera: close other apps using it (Discord, Teams, \
                                 NVIDIA Broadcast, a browser tab) and try again.",
                            )
                            .color(WARN),
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("Try again").clicked() {
                                w.requested = None;
                                w.waiting_since = Some(Instant::now());
                            }
                            if ui
                                .button("Restart the plugin host")
                                .on_hover_text("Restarts every OBS plugin source (a second or two)")
                                .clicked()
                            {
                                plugin_runtime::restart();
                                w.requested = None;
                                w.waiting_since = Some(Instant::now());
                            }
                        });
                    }
                }
            }
        });
    });
}

/// Settings UI for a native source (or one of its GPU filters), built here.
fn native_sheet(source: &CaptureSource, selected: Option<u64>) -> Sheet {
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
        None if matches!(source.kind, CaptureKind::InputOverlay { .. }) => {
            input_overlay_sheet(source)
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

/// Input Overlay settings: layout, controller, size and colours.
fn input_overlay_sheet(source: &CaptureSource) -> Sheet {
    use crate::core::input_overlay::{OverlayLayout, OverlayStyle};
    use crate::plugin_protocol::ListItem;
    let CaptureKind::InputOverlay { config } = &source.kind else {
        return Sheet {
            props: Vec::new(),
            settings: json!({}),
            revision: 0,
        };
    };
    let prop = |name: &str, label: &str, visible: bool, kind: PropKind| Prop {
        name: name.into(),
        label: label.into(),
        tooltip: String::new(),
        visible,
        enabled: true,
        kind,
    };
    let is_pad = matches!(
        config.layout,
        OverlayLayout::Xbox | OverlayLayout::PlayStation
    );
    let layouts = OverlayLayout::ALL
        .into_iter()
        .map(|l| ListItem {
            label: l.label().into(),
            value: config_layout_value(l),
            disabled: false,
        })
        .collect();
    let pads = (0..4)
        .map(|i| ListItem {
            label: format!("Controller {}", i + 1),
            value: json!(i),
            disabled: false,
        })
        .collect();
    let trainer = config.style == OverlayStyle::Trainer;
    let styles = OverlayStyle::ALL
        .into_iter()
        .map(|st| ListItem {
            label: st.label().into(),
            value: crate::core::input_overlay::InputOverlayConfig {
                style: st,
                ..Default::default()
            }
            .to_settings()["style"]
                .clone(),
            disabled: false,
        })
        .collect();
    // The Aim Trainer style has its own palette; only the accent is yours.
    let color = |name: &str, label: &str, visible: bool| {
        prop(name, label, visible, PropKind::Color { alpha: true })
    };
    let mut settings = config.to_settings();
    let note = if is_pad {
        "Reads Xbox, PlayStation (USB or Bluetooth) and most other controllers while any \
         game has focus. Controller 1 is the first one connected."
    } else {
        "Works while any game has focus, including the mouse wheel and movement. Typing \
         elsewhere never shows up on stream: only the keys drawn here light up (the Aim \
         Trainer style also lists held arrows, F-keys and similar, never letters or digits)."
    };
    let port = crate::core::overlay_server::port().unwrap_or(crate::core::overlay_server::PORTS[0]);
    settings["_about"] = json!(format!(
        "{note}\n\nPrefer the web versions (including 3D)? Add a Browser Source with \
         http://127.0.0.1:{port}/overlay (controller), /overlay3d, /overlaykbm (keyboard & \
         mouse) or /overlaykbm3d. Help → Input overlays has copy buttons."
    ));
    Sheet {
        props: vec![
            prop(
                "style",
                "Style",
                true,
                PropKind::List {
                    editable: false,
                    format: 3,
                    items: styles,
                },
            ),
            prop(
                "layout",
                "Layout",
                true,
                PropKind::List {
                    editable: false,
                    format: 3,
                    items: layouts,
                },
            ),
            prop(
                "pad",
                "Controller",
                is_pad,
                PropKind::List {
                    editable: false,
                    format: 1,
                    items: pads,
                },
            ),
            prop(
                "scale",
                "Drawing size",
                true,
                PropKind::Float {
                    min: 0.5,
                    max: 4.0,
                    step: 0.1,
                    slider: true,
                    suffix: "×".into(),
                },
            ),
            prop(
                "trail",
                "Movement pad (trail and speed)",
                trainer && !is_pad,
                PropKind::Bool,
            ),
            color("key_color", "Key colour", !trainer),
            color(
                "pressed_color",
                if trainer {
                    "Accent colour"
                } else {
                    "Pressed colour"
                },
                true,
            ),
            color("text_color", "Label colour", !trainer),
            color("outline_color", "Outline colour", !trainer),
            color("background", "Background", true),
            prop("_about", "", true, PropKind::Text { mode: 3 }),
        ],
        settings,
        revision: 0,
    }
}

/// A layout's value in the Layout list (as `to_settings` writes it).
fn config_layout_value(l: crate::core::input_overlay::OverlayLayout) -> Value {
    let c = crate::core::input_overlay::InputOverlayConfig {
        layout: l,
        ..Default::default()
    };
    c.to_settings()["layout"].clone()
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
            let r = r.named(&p.label);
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
            let r = r.named(&p.label);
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
            let r = r.named(&p.label);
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
            let r = r.named(&p.label);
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
                let r = r.named(&p.label);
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
                    }).named(&p.label);
                if *editable {
                    let mut v = s
                        .get(&p.name)
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let r = ui.add(egui::TextEdit::singleline(&mut v).desired_width(160.0));
                    let r = r.named(&p.label);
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
            if egui::color_picker::color_edit_button_srgba(ui, &mut c, mode)
                .named(&p.label)
                .changed() {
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
                let r = ui.add(egui::TextEdit::singleline(&mut face).desired_width(200.0)).named("Font");
                if r.lost_focus() {
                    changed = true;
                }
                if ui
                    .add(
                        egui::DragValue::new(&mut size)
                            .range(1..=1024)
                            .suffix(" pt"),
                    ).named("Font size")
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

impl ObsNextApp {
    pub(super) fn encoder_properties_window(&mut self, ctx: &Context) {
        let Some(mut ew) = self.enc_props_window.take() else {
            return;
        };
        // The output went, or uses another encoder now: close.
        let Some(o) = self
            .outputs_draft
            .get(ew.output)
            .filter(|o| o.name == ew.name && o.encoder.obs_encoder() == Some(ew.encoder.as_str()))
        else {
            return;
        };
        let title = o.name.clone();
        let encoder = ew.encoder.clone();
        let encoder_name = self
            .obs_video_encoders()
            .into_iter()
            .find(|(id, _)| *id == encoder)
            .map_or_else(|| encoder.clone(), |(_, n)| n);
        let now = Instant::now();
        let w = &mut ew.w;
        let settled = w.last_edit.is_none_or_elapsed(SETTLE) && !w.dirty;
        let sheet = plugin_runtime::encoder_sheet(&encoder).filter(|s| s.revision > ew.after);
        let fresh = sheet
            .as_ref()
            .is_some_and(|s| w.loaded.map(|(_, r)| r < s.revision).unwrap_or(true));
        if let (true, true, Some(s)) = (fresh, settled, &sheet) {
            if let Value::Object(m) = &s.settings {
                w.settings = m.clone();
            }
            w.loaded = Some((None, s.revision));
        }
        let asked_recently = w
            .requested
            .is_some_and(|(_, at)| now.duration_since(at) < Duration::from_secs(2));
        if w.loaded.is_none() && !asked_recently {
            ew.error = (!plugin_runtime::request_encoder_properties(
                &encoder,
                o.encoder.obs_settings_for(&encoder),
            ))
            .then(|| "The plugin host isn't running (Settings → Plugins)".to_string());
            w.requested = Some((None, now));
        }

        let mut open = true;
        let mut changes: Vec<Change> = Vec::new();
        let mut reset = false;
        let max_h = (ctx.screen_rect().height() - 200.0).max(240.0);
        egui::Window::new(RichText::new(format!("Encoder settings — {title}")).font(font_sb(16.0)))
            .id(egui::Id::new("encoder_props_window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.screen_rect().center())
            .show(ctx, |ui| {
                ui.set_width(560.0);
                ui.label(RichText::new(format!("OBS · {encoder_name}")).color(TEXT_DIM));
                ui.label(
                    RichText::new(
                        "Used the next time this output starts. Save in Settings → Output to keep.",
                    )
                    .font(font(12.5))
                    .color(MUTED),
                );
                ui.add_space(8.0);
                if let Some(e) = &ew.error {
                    ui.label(RichText::new(e).color(WARN));
                    return;
                }
                match &sheet {
                    Some(s) if w.loaded.is_some() => {
                        if s.props.iter().all(|p| !p.visible) {
                            ui.label(RichText::new("This encoder has no settings").color(MUTED));
                        }
                        egui::ScrollArea::vertical()
                            .id_salt("encoder_props_scroll")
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
                                        egui::Grid::new("encoder_props_grid")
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
                        ui.add_space(8.0);
                        if ui.button("Reset to defaults").clicked() {
                            reset = true;
                        }
                    }
                    _ => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new("Loading settings…").color(TEXT_DIM));
                        });
                    }
                }
            });

        // Edits (throttled) go into the draft; the sheet is fetched again
        // since what's shown can depend on the values (rate control…).
        let mut edited = None;
        if w.dirty {
            w.last_edit = Some(now);
            if w.last_sent.is_none_or_elapsed(SEND_INTERVAL) {
                edited = Some(Value::Object(w.settings.clone()));
                w.dirty = false;
                w.last_sent = Some(now);
            }
        }
        let index = ew.output;
        if let Some(o) = self.outputs_draft.get_mut(index) {
            if reset {
                o.encoder.obs_settings.remove(&encoder);
                o.encoder.keyint_sec = 2;
                self.draft_dirty = true;
                ew.after = plugin_runtime::encoder_sheet(&encoder).map_or(0, |s| s.revision);
                ew.w = PropsWindow::new(0);
            } else if let Some(v) = edited {
                o.encoder.set_obs_settings(&encoder, v);
                self.draft_dirty = true;
                plugin_runtime::request_encoder_properties(
                    &encoder,
                    o.encoder.obs_settings_for(&encoder),
                );
                ew.w.requested = Some((None, now));
            }
        }
        let _ = changes; // encoder sheets have no buttons that matter here
        if open {
            self.enc_props_window = Some(ew);
        }
    }
}
