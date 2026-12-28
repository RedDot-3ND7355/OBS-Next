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
    /// Settings the plugin host corrected (a webcam at a new USB path):
    /// into the saved scenes, so the next start opens it straight away.
    pub(super) fn poll_settings_fixed(&mut self) {
        for (items, patch) in crate::core::plugin_runtime::take_settings_fixed() {
            let Some(patch) = patch.as_object() else { continue };
            for id in items {
                let Some(source) = self.source_by_id(id) else { continue };
                if let Some(o) = &mut source.obs_origin {
                    if let Some(s) = o.settings.as_object_mut() {
                        s.extend(patch.clone());
                    }
                }
            }
            self.scenes_activity = true;
        }
        // Goal bars counted up: saved with the scene.
        for (id, count) in crate::core::chat_overlay::widgets::take_goal_progress() {
            if let Some(source) = self.source_by_id(id) {
                source.set_goal_count(count);
                self.scenes_activity = true;
            }
        }
    }

    /// The source whose properties show it live (a Multistream Chat).
    pub(super) fn props_preview(&self) -> Option<u64> {
        let w = self.props_window.as_ref()?;
        if w.container.is_some() {
            return None;
        }
        self.source_by_id_ref(w.source_id)
            .filter(|s| matches!(s.kind, CaptureKind::Chat { .. } | CaptureKind::Widget { .. }))
            .map(|s| s.id)
    }

    /// The first Multistream Chat's settings ("Copy look from a chat source").
    fn first_chat_config(&self) -> Option<crate::core::chat_overlay::ChatOverlayConfig> {
        self.compositor
            .scenes
            .iter()
            .chain(self.compositor.groups.iter())
            .flat_map(|s| s.items.iter())
            .find_map(|it| match &it.source.kind {
                CaptureKind::Chat { config } => Some(config.clone()),
                _ => None,
            })
    }

    fn source_by_id_ref(&self, id: u64) -> Option<&CaptureSource> {
        self.compositor
            .scenes
            .iter()
            .chain(self.compositor.groups.iter())
            .flat_map(|s| s.items.iter())
            .map(|it| &it.source)
            .find(|s| s.id == id)
    }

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
        let is_chat = matches!(source.kind, CaptureKind::Chat { .. } | CaptureKind::Widget { .. });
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
        let preview = if is_chat {
            self.canvas_shown.set(true);
            self.engine
                .as_ref()
                .and_then(|e| e.iso_preview(&format!("props:{id}")))
        } else {
            None
        };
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
                    preview,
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
        let chat_look = self.first_chat_config();
        let mut notice: Option<String> = None;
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
                            None if native && matches!(source.kind, CaptureKind::Chat { .. }) => {
                                if let CaptureKind::Chat { config } = &source.kind {
                                    let next = config.with_settings(&v);
                                    source.set_chat(next);
                                }
                            }
                            None if native && matches!(source.kind, CaptureKind::Widget { .. }) => {
                                if let CaptureKind::Widget { config } = &source.kind {
                                    let next = config.with_settings(&v);
                                    source.set_widget(next);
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
                    Change::Button(name)
                        if native && matches!(source.kind, CaptureKind::Chat { .. }) =>
                    {
                        crate::core::chat_overlay::test(&name)
                    }
                    Change::Button(name)
                        if native && matches!(source.kind, CaptureKind::Widget { .. }) =>
                    {
                        let CaptureKind::Widget { config } = &source.kind else {
                            continue;
                        };
                        let mut next = config.clone();
                        match name.as_str() {
                            "goal_add1" => next.goal_current += 1,
                            "goal_add5" => next.goal_current += 5,
                            "goal_sub1" => next.goal_current = next.goal_current.saturating_sub(1),
                            "goal_reset" => next.goal_current = 0,
                            t if t.starts_with("timer_") => {
                                let now = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map_or(0, |d| d.as_millis() as u64);
                                next.timer_button(t, now);
                            }
                            "copy_chat_look" => match &chat_look {
                                Some(c) => next.copy_look(c),
                                None => {
                                    notice = Some("Add a Multistream Chat source first: its look is copied from there".into())
                                }
                            },
                            test => crate::core::chat_overlay::test(&format!("w:{test}")),
                        }
                        source.set_widget(next);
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
        if let Some(n) = notice {
            self.notify(n);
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
                    None,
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
    preview: Option<(egui::TextureId, (u32, u32))>,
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
            // A live look at the source (Multistream Chat).
            if let Some((tex, (pw, ph))) = preview {
                ui.add_space(14.0);
                ui.label(RichText::new("PREVIEW").font(font_sb(10.5)).color(MUTED));
                let aspect = pw.max(1) as f32 / ph.max(1) as f32;
                let width = 210.0f32.min(340.0 * aspect);
                let size = vec2(width, width / aspect);
                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                ui.painter().rect_filled(rect, 6.0, Color32::from_rgb(10, 14, 23));
                ui.painter().image(
                    tex,
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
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
        None if matches!(source.kind, CaptureKind::Chat { .. }) => chat_sheet(source),
        None if matches!(source.kind, CaptureKind::Widget { .. }) => widget_sheet(source),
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

/// Input Overlay settings: style, what it shows (keyboard / mouse or a
/// controller model), the 3D view, size and colours.
fn input_overlay_sheet(source: &CaptureSource) -> Sheet {
    use crate::core::global_input::std_pad;
    use crate::core::input_overlay::{
        KeyboardPreset, Model3D, OverlayLayout, OverlayStyle, View3D, MODELS_3D, PADDLE_OWN,
    };
    use crate::core::pad_models::PadModel;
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
    let list = |items: Vec<(String, Value)>| PropKind::List {
        editable: false,
        format: 3,
        items: items
            .into_iter()
            .map(|(label, value)| ListItem {
                label,
                value,
                disabled: false,
            })
            .collect(),
    };
    let int_list = |items: Vec<(String, i64)>| PropKind::List {
        editable: false,
        format: 1,
        items: items
            .into_iter()
            .map(|(label, value)| ListItem {
                label,
                value: json!(value),
                disabled: false,
            })
            .collect(),
    };
    let is_pad = config.layout.is_pad();
    let trainer = config.style == OverlayStyle::Trainer;
    let three_d = config.draws_3d();
    let spec = config.model.spec();
    let ps = spec.ps;
    let mut settings = config.to_settings();
    let styles = OverlayStyle::ALL
        .into_iter()
        .map(|st| {
            let c = crate::core::input_overlay::InputOverlayConfig {
                style: st,
                ..Default::default()
            };
            (st.label().to_string(), c.to_settings()["style"].clone())
        })
        .collect();
    let layouts = OverlayLayout::ALL
        .into_iter()
        .map(|l| (l.label().to_string(), config_layout_value(l)))
        .collect();
    let keyboards = KeyboardPreset::ALL
        .into_iter()
        .map(|k| (k.label().to_string(), json!(k.key())))
        .collect();
    let models = PadModel::ALL
        .into_iter()
        .map(|m| (m.label().to_string(), json!(m.key())))
        .collect();
    // 3D: one entry per shape, the aim trainer's two, then the user's file.
    let mut models3d: Vec<(String, Value)> = vec![
        ("Aim Trainer PlayStation".to_string(), json!("trainer_ps")),
        ("Aim Trainer Xbox".to_string(), json!("trainer_xbox")),
    ];
    let mut shown: Vec<PadModel> = MODELS_3D.to_vec();
    if !shown.contains(&config.model) && config.shape3d() == Model3D::Built {
        shown.push(config.model);
    }
    models3d.extend(shown.into_iter().map(|m| (m.label().to_string(), json!(m.key()))));
    models3d.push(("Own model file…".to_string(), json!("file")));
    let own_file = config.shape3d() == Model3D::File;
    let views = View3D::ALL
        .into_iter()
        .map(|v| (v.label().to_string(), json!(v.key())))
        .collect();
    let pads = (0..4).map(|i| (format!("Controller {}", i + 1), i)).collect();
    // What each paddle can light with.
    let own = if config.model == PadModel::DualSenseEdge {
        "Its own button"
    } else {
        "Nothing (the pad doesn't report it)"
    };
    let names: [(usize, &str, &str); 16] = [
        (std_pad::A, "A", "Cross"),
        (std_pad::B, "B", "Circle"),
        (std_pad::X, "X", "Square"),
        (std_pad::Y, "Y", "Triangle"),
        (std_pad::LB, "LB", "L1"),
        (std_pad::RB, "RB", "R1"),
        (std_pad::LT, "LT", "L2"),
        (std_pad::RT, "RT", "R2"),
        (std_pad::LS, "Left stick click", "L3"),
        (std_pad::RS, "Right stick click", "R3"),
        (std_pad::UP, "D-pad up", "D-pad up"),
        (std_pad::DOWN, "D-pad down", "D-pad down"),
        (std_pad::LEFT, "D-pad left", "D-pad left"),
        (std_pad::RIGHT, "D-pad right", "D-pad right"),
        (std_pad::BACK, "View", "Create"),
        (std_pad::START, "Menu", "Options"),
    ];
    let paddle_items = || {
        let mut v = vec![(own.to_string(), PADDLE_OWN as i64)];
        v.extend(
            names
                .iter()
                .map(|(i, x, p)| (format!("Same as {}", if ps { p } else { x }), *i as i64)),
        );
        v
    };
    let color = |name: &str, label: &str, visible: bool| {
        prop(name, label, visible, PropKind::Color { alpha: true })
    };
    let mut props = vec![
        prop("style", "Style", true, list(styles)),
        prop("layout", "Shows", true, list(layouts)),
        // Keyboard & mouse.
        prop("show_keyboard", "Keyboard", !is_pad, PropKind::Bool),
        prop(
            "keyboard",
            "Keyboard layout",
            !is_pad && config.show_keyboard,
            list(keyboards),
        ),
        prop("show_mouse", "Mouse", !is_pad, PropKind::Bool),
        prop(
            "games",
            "Also games (programs)",
            !is_pad && config.show_keyboard && config.keyboard.is_full() && !trainer,
            PropKind::Text { mode: 0 },
        ),
        // Controller.
        prop("model", "Controller model", is_pad && !three_d, list(models)),
        prop("model3d", "Controller model", is_pad && three_d, list(models3d)),
        prop("pad", "Controller", is_pad, int_list(pads)),
    ];
    for (i, p) in spec.paddles.iter().enumerate() {
        let label = if p.back {
            format!("Back paddle {}", p.label)
        } else {
            format!("{} button {}", p.label, if p.pos.0 < 0.0 { "(left)" } else { "(right)" })
        };
        props.push(prop(
            &format!("paddle_{}", i + 1),
            &label,
            is_pad && !trainer,
            int_list(paddle_items()),
        ));
    }
    props.extend([
        // 3D.
        prop("view", "Camera", three_d, list(views)),
        prop("tilt", "Tilt with the left stick", three_d && is_pad, PropKind::Bool),
        prop("shadow", "Shadow underneath", three_d, PropKind::Bool),
        prop("custom_body", "Own body colour", three_d && is_pad && !own_file, PropKind::Bool),
        prop(
            "body_color",
            "Body colour",
            three_d && is_pad && config.body_color[3] > 0 && !own_file,
            PropKind::Color { alpha: false },
        ),
        prop(
            "model_file",
            "Model file (.glb / .gltf)",
            three_d && is_pad && own_file,
            PropKind::Path {
                mode: 0,
                filter: "3D models (*.glb *.gltf)".into(),
                default_path: String::new(),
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
            if three_d { "Mouse trail" } else { "Movement pad (trail and speed)" },
            (trainer || three_d) && !is_pad && config.show_mouse,
            PropKind::Bool,
        ),
        color("key_color", "Key colour", !trainer && !three_d),
        color(
            "pressed_color",
            if trainer || three_d {
                "Accent colour"
            } else {
                "Pressed colour"
            },
            true,
        ),
        color("text_color", "Label colour", !trainer && !three_d),
        color("outline_color", "Outline colour", !trainer && !three_d),
        color("background", "Background", true),
        prop("_about", "", true, PropKind::Text { mode: 3 }),
    ]);
    let note = if is_pad {
        let mut n = String::from(
            "Reads Xbox, PlayStation (USB or Bluetooth) and most other controllers while any \
             game has focus. Controller 1 is the first one connected.",
        );
        if !spec.paddles.is_empty() && !trainer {
            n.push_str(
                "\n\nMost back paddles send another button (whatever they're mapped to), so \
                 pick that button for each one to light it. The DualSense Edge reports its \
                 own back and Fn buttons.",
            );
        }
        if three_d && own_file {
            n.push_str(
                "\n\nOwn 3D model: a .glb / .gltf lying flat (face up, the player's side \
                 toward +Z, as Blender exports). Parts move by name: a, b, x, y, lb, rb, lt, \
                 rt, stick_l, stick_r, dpad (or dpad_up…), view, menu, home, touchpad, \
                 paddle_1…4, light. Sticks and triggers turn about their object's origin.",
            );
        }
        n
    } else if config.show_keyboard && config.keyboard.is_full() && !trainer {
        "Works while any game has focus, including the mouse wheel and movement. Letters, \
         digits and punctuation light up only while a game is in front (a fullscreen or \
         borderless window, or a program listed above, e.g. \"valorant, cs2\"), so typing \
         in a browser, Discord or OBS Next never shows on stream. Modifiers, F-keys, \
         arrows and Space always light."
            .to_string()
    } else {
        "Works while any game has focus, including the mouse wheel and movement. Typing \
         elsewhere never shows up on stream: only the keys drawn here light up (the Aim \
         Trainer style also lists held arrows, F-keys and similar, never letters or digits)."
            .to_string()
    };
    let port = crate::core::overlay_server::port().unwrap_or(crate::core::overlay_server::PORTS[0]);
    settings["_about"] = json!(format!(
        "{note}\n\nPrefer the web versions? Add a Browser Source with \
         http://127.0.0.1:{port}/overlay (controller), /overlay3d, /overlaykbm (keyboard & \
         mouse) or /overlaykbm3d. Help → Input overlays has copy buttons."
    ));
    Sheet {
        props,
        settings,
        revision: 0,
    }
}

/// Multistream Chat settings: platforms, look, colours, tags, messages,
/// text, events and test buttons.
fn chat_sheet(source: &CaptureSource) -> Sheet {
    use crate::core::chat_overlay::ChatOverlayConfig;
    use crate::plugin_protocol::ListItem;
    let CaptureKind::Chat { config } = &source.kind else {
        return Sheet {
            props: Vec::new(),
            settings: json!({}),
            revision: 0,
        };
    };
    let c: &ChatOverlayConfig = config;
    let p = |name: &str, label: &str, kind: PropKind| Prop {
        name: name.into(),
        label: label.into(),
        tooltip: String::new(),
        visible: true,
        enabled: true,
        kind,
    };
    let hidden = |mut x: Prop, show: bool| {
        x.visible = show;
        x
    };
    let tip = |mut x: Prop, t: &str| {
        x.tooltip = t.into();
        x
    };
    let int = |name: &str, label: &str, min: i64, max: i64, step: i64, suffix: &str| {
        p(
            name,
            label,
            PropKind::Int {
                min,
                max,
                step,
                slider: true,
                suffix: suffix.into(),
            },
        )
    };
    let num = |name: &str, label: &str, min: i64, max: i64, suffix: &str| {
        p(
            name,
            label,
            PropKind::Int {
                min,
                max,
                step: 1,
                slider: false,
                suffix: suffix.into(),
            },
        )
    };
    let b = |name: &str, label: &str| p(name, label, PropKind::Bool);
    let color = |name: &str, label: &str| p(name, label, PropKind::Color { alpha: false });
    let text = |name: &str, label: &str| p(name, label, PropKind::Text { mode: 0 });
    let list = |name: &str, label: &str, items: &[(&str, &str)]| {
        p(
            name,
            label,
            PropKind::List {
                editable: false,
                format: 3,
                items: items
                    .iter()
                    .map(|(v, l)| ListItem {
                        label: (*l).into(),
                        value: json!(v),
                        disabled: false,
                    })
                    .collect(),
            },
        )
    };
    let group = |name: &str, label: &str, checkable: bool, props: Vec<Prop>| {
        p(name, label, PropKind::Group { checkable, props })
    };
    let button = |name: &str, label: &str| p(name, label, PropKind::Button);
    let mut fonts: Vec<(&str, &str)> = crate::core::chat_overlay_draw::FONTS
        .iter()
        .map(|f| (f.0, f.0))
        .collect();
    fonts.push(("Custom file", "Font file…"));
    let one = c.accent_mode == crate::core::chat_overlay::AccentMode::OneColor;
    let horizontal = c.flow == crate::core::chat_overlay::Flow::Horizontal;
    let halo = c.style == crate::core::chat_overlay::CardStyle::Halo;
    let mut settings = c.to_settings();
    settings["_about"] = json!(
        "Chat from the channels in Settings → Chat (Twitch, YouTube and Kick), with \
         BTTV / FFZ / 7TV emotes when they're on there. Follows and channel point \
         redemptions need Twitch sign-in (Settings → Chat). Use the test buttons at \
         the bottom to see every kind of message."
    );
    let props = vec![
        p("_about", "", PropKind::Text { mode: 3 }),
        group(
            "g_platforms",
            "Platforms",
            false,
            vec![b("twitch", "Twitch"), b("youtube", "YouTube"), b("kick", "Kick")],
        ),
        group(
            "g_look",
            "Look",
            false,
            vec![
                list(
                    "style",
                    "Style",
                    &[
                        ("Halo", "Halo (glowing cards)"),
                        ("Bubbles", "Bubbles"),
                        ("Minimal", "Minimal (text only)"),
                    ],
                ),
                list(
                    "flow",
                    "Layout",
                    &[
                        ("NewestBottom", "Vertical, newest at the bottom"),
                        ("NewestTop", "Vertical, newest at the top"),
                        ("Horizontal", "Horizontal, newest on the right"),
                    ],
                ),
                num("width", "Source width", 64, 3840, " px"),
                num("height", "Source height", 64, 3840, " px"),
                hidden(
                    list(
                        "card_width",
                        "Card width",
                        &[("Full", "Full width"), ("Fit", "Fit the message")],
                    ),
                    !horizontal,
                ),
                hidden(
                    list(
                        "align",
                        "Align cards",
                        &[("Left", "Left"), ("Right", "Right"), ("Center", "Center")],
                    ),
                    !horizontal,
                ),
                hidden(int("max_card_width", "Widest card", 120, 1600, 10, " px"), horizontal),
                int("zoom", "Zoom", 60, 200, 5, "%"),
                hidden(int("glow", "Glow strength", 0, 100, 5, "%"), halo),
                int("radius", "Corner roundness", 0, 40, 1, " px"),
                int("opacity", "Card opacity", 0, 100, 5, "%"),
                int("transparency", "Chat transparency", 0, 100, 5, "%"),
                int("tilt_y", "Tilt left / right", -40, 40, 1, "°"),
                int("tilt_x", "Tilt back / forward", -40, 40, 1, "°"),
                b("icons", "Role icons"),
                b("platform", "Platform name"),
                b("timestamps", "Timestamps"),
                b("fade", "Fade old messages"),
                b("animate", "Animate new messages"),
                tip(
                    b("smooth", "Smooth scrolling"),
                    "Turn off for a very fast chat",
                ),
                tip(
                    list(
                        "frame_rate",
                        "Frame rate",
                        &[
                            ("Canvas", "Same as the canvas"),
                            ("Fps30", "30 fps"),
                            ("Fps60", "60 fps"),
                        ],
                    ),
                    "How smoothly the chat moves. Never above the canvas's frame rate (Settings → Video); 30 fps uses about half the CPU while it moves",
                ),
            ],
        ),
        group(
            "g_colors",
            "Colours",
            false,
            vec![
                list(
                    "accent_mode",
                    "Accent colours",
                    &[
                        ("PerRole", "Per role"),
                        ("OneColor", "One colour for everything"),
                        ("ChatterColor", "Each chatter's own colour"),
                    ],
                ),
                hidden(color("accent", "Accent"), one),
                hidden(color("c_host", "Streamer"), !one),
                hidden(color("c_mod", "Moderator"), !one),
                hidden(color("c_vip", "VIP"), !one),
                hidden(color("c_sub", "Subscriber / member"), !one),
                hidden(color("c_artist", "Artist"), !one),
                hidden(color("c_bot", "Bot"), !one),
                hidden(color("c_viewer", "Viewer"), !one),
                color("card_color", "Card background"),
                color("text_color", "Message text"),
                hidden(b("outline", "Card outline"), halo),
            ],
        ),
        group(
            "g_tags",
            "Tags",
            false,
            vec![
                b("tags", "Show role tags"),
                text("tag_host", "Streamer tag"),
                text("tag_mod", "Moderator tag"),
                text("tag_vip", "VIP tag"),
                text("tag_sub", "Subscriber tag"),
                text("tag_artist", "Artist tag"),
                text("tag_bot", "Bot tag"),
                b("tier_tags", "Tier 2 / Tier 3 tags"),
                tip(
                    text("custom_tags", "Custom tags"),
                    "name:tag, name2:tag2 (an empty role tag hides it)",
                ),
                tip(
                    b("pronouns", "Pronouns (Twitch)"),
                    "From pronouns.alejo.io, the pronouns chatters set there",
                ),
                tip(
                    b("avatars", "Profile pictures"),
                    "In place of the role icon. Twitch's come from api.ivr.fi, Kick's from kick.com; YouTube sends them",
                ),
                tip(b("badge_images", "Badge images (Twitch)"), "Twitch's own badges before the name"),
            ],
        ),
        group(
            "g_messages",
            "Messages",
            false,
            vec![
                int("max_messages", "Messages kept", 1, 100, 1, ""),
                tip(
                    int("hide_after", "Hide after", 0, 600, 5, " s"),
                    "0: messages stay until pushed out",
                ),
                tip(
                    int("max_lines", "Lines per message", 0, 20, 1, ""),
                    "0: no limit",
                ),
                b("hide_commands", "Hide commands (messages starting with !)"),
                tip(
                    text("ignored", "Ignored users"),
                    "Names separated by commas",
                ),
                tip(
                    text("bots", "Bots (shown with the bot tag)"),
                    "Names separated by commas",
                ),
                int("emote_size", "Emote size", 16, 96, 1, " px"),
                b("giant", "Bigger emotes in emote-only messages"),
                hidden(int("giant_size", "Big emote size", 32, 220, 2, " px"), c.giant),
                b("animate_emotes", "Animate GIF emotes"),
            ],
        ),
        group(
            "g_text",
            "Text",
            false,
            vec![
                list("font", "Font", &fonts),
                hidden(
                    p(
                        "font_file",
                        "Font file",
                        PropKind::Path {
                            mode: 0,
                            filter: "Fonts (*.ttf *.otf *.ttc)".into(),
                            default_path: String::new(),
                        },
                    ),
                    c.font == "Custom file",
                ),
                int("name_size", "Name size", 8, 48, 1, " px"),
                int("text_size", "Message size", 8, 48, 1, " px"),
                b("uppercase", "Names in capitals"),
            ],
        ),
        group(
            "g_events",
            "Events",
            false,
            vec![
                b("events", "Show events"),
                b("events_only", "Events only (no messages)"),
                tip(b("ev_follow", "Follows"), "Needs Twitch sign-in"),
                b("ev_sub", "Subscriptions"),
                b("ev_gift", "Gifted subs / memberships"),
                b("ev_cheer", "Cheers"),
                hidden(num("min_bits", "Smallest cheer shown", 1, 100000, " bits"), c.ev_cheer),
                b("ev_raid", "Raids"),
                hidden(num("min_raid", "Smallest raid shown", 1, 100000, " viewers"), c.ev_raid),
                tip(b("ev_redeem", "Channel point redemptions"), "Needs Twitch sign-in"),
                b("ev_money", "Super Chats and Super Stickers"),
                b("ev_member", "New YouTube members"),
                hidden(color("c_follow", "Follow colour"), !one),
                hidden(color("c_subev", "Sub / gift / member colour"), !one),
                hidden(color("c_cheer", "Cheer colour"), !one),
                hidden(color("c_raid", "Raid colour"), !one),
                hidden(color("c_redeem", "Redemption colour"), !one),
                hidden(color("c_money", "Super Chat colour"), !one),
                tip(
                    text("t_follow", "Follow text"),
                    "{name}, {amount}, {months}, {tier}, {reward} are filled in",
                ),
                text("t_sub", "Sub text"),
                text("t_resub", "Resub text"),
                text("t_gift", "Gift text"),
                text("t_cheer", "Cheer text"),
                text("t_raid", "Raid text"),
                text("t_redeem", "Redemption text"),
                text("t_money", "Super Chat text"),
            ],
        ),
        group(
            "g_test",
            "Test",
            false,
            vec![
                button("test_host", "Streamer"),
                button("test_mod", "Moderator"),
                button("test_vip", "VIP"),
                button("test_sub", "Subscriber"),
                button("test_artist", "Artist"),
                button("test_bot", "Bot"),
                button("test_viewer", "Long message"),
                button("test_giant", "Emotes only"),
                button("test_youtube", "YouTube"),
                button("test_kick", "Kick"),
                button("test_follow", "Follow"),
                button("test_sub_event", "Subscription"),
                button("test_resub", "Resub"),
                button("test_gift", "Gifted subs"),
                button("test_cheer", "Cheer"),
                button("test_raid", "Raid"),
                button("test_redeem", "Redemption"),
                button("test_superchat", "Super Chat"),
                button("test_member", "Member"),
                button("test_kick_gift", "Kick gift"),
                button("test_clear", "Clear chat"),
            ],
        ),
    ];
    Sheet {
        props,
        settings,
        revision: 0,
    }
}

/// Alerts box, goal bar and events ticker settings, in the chat sheet's
/// sections.
fn widget_sheet(source: &CaptureSource) -> Sheet {
    use crate::core::chat_overlay::widgets::{Sound, WidgetAccent, WidgetConfig, WidgetKind};
    use crate::core::chat_overlay::CardStyle;
    use crate::plugin_protocol::ListItem;
    let CaptureKind::Widget { config } = &source.kind else {
        return Sheet {
            props: Vec::new(),
            settings: json!({}),
            revision: 0,
        };
    };
    let c: &WidgetConfig = config;
    let p = |name: &str, label: &str, kind: PropKind| Prop {
        name: name.into(),
        label: label.into(),
        tooltip: String::new(),
        visible: true,
        enabled: true,
        kind,
    };
    let hidden = |mut x: Prop, show: bool| {
        x.visible = show;
        x
    };
    let tip = |mut x: Prop, t: &str| {
        x.tooltip = t.into();
        x
    };
    let int = |name: &str, label: &str, min: i64, max: i64, step: i64, suffix: &str| {
        p(
            name,
            label,
            PropKind::Int {
                min,
                max,
                step,
                slider: true,
                suffix: suffix.into(),
            },
        )
    };
    let num = |name: &str, label: &str, min: i64, max: i64, suffix: &str| {
        p(
            name,
            label,
            PropKind::Int {
                min,
                max,
                step: 1,
                slider: false,
                suffix: suffix.into(),
            },
        )
    };
    let b = |name: &str, label: &str| p(name, label, PropKind::Bool);
    let color = |name: &str, label: &str| p(name, label, PropKind::Color { alpha: false });
    let text = |name: &str, label: &str| p(name, label, PropKind::Text { mode: 0 });
    let list = |name: &str, label: &str, items: &[(&str, &str)]| {
        p(
            name,
            label,
            PropKind::List {
                editable: false,
                format: 3,
                items: items
                    .iter()
                    .map(|(v, l)| ListItem {
                        label: (*l).into(),
                        value: json!(v),
                        disabled: false,
                    })
                    .collect(),
            },
        )
    };
    let group = |name: &str, label: &str, props: Vec<Prop>| {
        p(
            name,
            label,
            PropKind::Group {
                checkable: false,
                props,
            },
        )
    };
    let button = |name: &str, label: &str| p(name, label, PropKind::Button);
    let path = |name: &str, label: &str| {
        p(
            name,
            label,
            PropKind::Path {
                mode: 0,
                filter: "Sounds (*.wav *.mp3 *.ogg *.m4a *.flac)".into(),
                default_path: String::new(),
            },
        )
    };
    let mut fonts: Vec<(&str, &str)> = crate::core::chat_overlay_draw::FONTS
        .iter()
        .map(|f| (f.0, f.0))
        .collect();
    fonts.push(("Custom file", "Font file…"));
    let one = c.accent_mode == WidgetAccent::OneColor;
    let halo = c.style == CardStyle::Halo;
    let kind = c.kind;
    let alerts = kind == WidgetKind::Alerts;
    let goal = kind == WidgetKind::Goal;
    let ticker = kind == WidgetKind::Ticker;
    let timer = kind == WidgetKind::Timer;
    let np = kind == WidgetKind::NowPlaying;
    // Timer and Now Playing: no events, one accent colour.
    let plain = timer || np;
    let countdown = c.timer_mode == crate::core::chat_overlay::widgets::TimerMode::Countdown;
    let mut settings = c.to_settings();
    settings["_about"] = json!(match kind {
        WidgetKind::Alerts =>
            "Follows, subs, gifts, cheers, raids, redemptions, Super Chats and memberships from \
             the channels in Settings → Chat, one at a time. Sounds play on this source's own \
             mixer channel (turn on monitoring there to hear them yourself). Follows and \
             redemptions need Twitch sign-in.",
        WidgetKind::Goal =>
            "Fills up with new subs, follows or bits from the channels in Settings → Chat. The \
             count is saved with the scene; test alerts never count toward it.",
        WidgetKind::Ticker =>
            "The latest follows, subs, gifts, cheers, raids, redemptions, Super Chats and \
             memberships in a row, newest on the right.",
        WidgetKind::Timer =>
            "A countdown (Start, Pause, Reset and a minute more or less under Controls) or the \
             time since the stream started.",
        WidgetKind::NowPlaying =>
            "The song Windows' media controls show (the volume pop-up): Spotify, browsers, \
             YouTube Music and other players, with its cover. Nothing to sign in to.",
    });

    let mut look = vec![
        list(
            "style",
            "Style",
            &[
                ("Halo", "Halo (glowing cards)"),
                ("Bubbles", "Bubbles"),
                ("Minimal", "Minimal (text only)"),
            ],
        ),
    ];
    if alerts {
        look.push(list(
            "entrance",
            "Comes in",
            &[
                ("Drop", "Drop from the top"),
                ("Rise", "Rise from the bottom"),
                ("Slide", "Slide from the side"),
                ("Fade", "Fade"),
            ],
        ));
        look.push(int("duration", "Shown for", 1, 30, 1, " s"));
        look.push(int("pause", "Pause between alerts", 0, 10, 1, " s"));
    }
    look.extend([
        num("width", "Source width", 64, 3840, " px"),
        num("height", "Source height", 64, 3840, " px"),
        int("zoom", "Zoom", 60, 300, 5, "%"),
        hidden(int("glow", "Glow strength", 0, 100, 5, "%"), halo),
        int("radius", "Corner roundness", 0, 40, 1, " px"),
        int("opacity", "Card opacity", 0, 100, 5, "%"),
        int("transparency", "Transparency", 0, 100, 5, "%"),
        b("icons", if plain { "Icon" } else { "Event icons" }),
    ]);
    if !goal && !plain {
        look.push(b("platform", "Platform name"));
    }
    if alerts {
        look.push(b("sheen", "Sweep of light"));
        look.push(b("timer_bar", "Time-left bar"));
        look.push(tip(
            b("said", "The chatter's message"),
            "Resubs, cheers and Super Chats can carry a message",
        ));
    }
    if ticker {
        look.push(int("ticker_count", "Events shown", 1, 30, 1, ""));
        look.push(b("fade", "Fade the oldest"));
    }
    look.push(tip(
        button("copy_chat_look", "Copy chat look"),
        "Use the style, colours and font of your Multistream Chat source",
    ));

    let mut colors = if plain {
        vec![color("accent", "Accent")]
    } else {
        vec![
            list(
                "accent_mode",
                "Accent colours",
                &[("PerEvent", if goal { "By goal type" } else { "Per event" }), ("OneColor", "One colour for everything")],
            ),
            hidden(color("accent", "Accent"), one),
        ]
    };
    if plain {
    } else if goal {
        colors.extend([
            hidden(color("c_subev", "Sub goal colour"), !one),
            hidden(color("c_follow", "Follow goal colour"), !one),
            hidden(color("c_cheer", "Bits goal colour"), !one),
        ]);
    } else {
        colors.extend([
            hidden(color("c_follow", "Follow"), !one),
            hidden(color("c_subev", "Sub / gift / member"), !one),
            hidden(color("c_cheer", "Cheer"), !one),
            hidden(color("c_raid", "Raid"), !one),
            hidden(color("c_redeem", "Redemption"), !one),
            hidden(color("c_money", "Super Chat"), !one),
        ]);
    }
    colors.extend([
        color("card_color", "Card background"),
        color("text_color", "Text"),
        hidden(b("outline", "Card outline"), halo),
    ]);

    let mut props = vec![p("_about", "", PropKind::Text { mode: 3 })];
    if !plain {
        props.push(group(
            "g_platforms",
            "Platforms",
            vec![b("twitch", "Twitch"), b("youtube", "YouTube"), b("kick", "Kick")],
        ));
    }
    if timer {
        props.push(group(
            "g_timer",
            "Timer",
            vec![
                list("timer_mode", "Shows", &[("Countdown", "A countdown"), ("Uptime", "Time since going live")]),
                hidden(tip(num("countdown_secs", "Length", 1, 86_400, " s"), "300 s = 5 minutes"), countdown),
                hidden(text("countdown_title", "Title"), countdown),
                hidden(tip(text("end_text", "At zero, show"), "Empty: stays at 00:00"), countdown),
                hidden(b("timer_bar", "Progress bar"), countdown),
                hidden(text("uptime_title", "Title"), !countdown),
                hidden(b("hide_offline", "Hide while not streaming"), !countdown),
                int("clock_size", "Clock size", 16, 200, 2, " px"),
            ],
        ));
    }
    if np {
        props.push(group(
            "g_np",
            "Now Playing",
            vec![
                b("np_art", "Album art"),
                b("np_progress", "Progress bar"),
                b("np_hide_paused", "Hide while paused"),
            ],
        ));
    }
    if goal {
        props.push(group(
            "g_goal",
            "Goal",
            vec![
                list(
                    "goal_kind",
                    "Counts",
                    &[("Subs", "Subs, gifted subs and members"), ("Follows", "Follows (Twitch sign-in)"), ("Bits", "Bits")],
                ),
                text("goal_title", "Title"),
                num("goal_target", "Target", 1, 10_000_000, ""),
                num("goal_current", "Now at", 0, 10_000_000, ""),
            ],
        ));
    }
    props.push(group("g_look", "Look", look));
    props.push(group("g_colors", "Colours", colors));
    props.push(group(
        "g_text",
        "Text",
        vec![
            list("font", "Font", &fonts),
            hidden(
                p(
                    "font_file",
                    "Font file",
                    PropKind::Path {
                        mode: 0,
                        filter: "Fonts (*.ttf *.otf *.ttc)".into(),
                        default_path: String::new(),
                    },
                ),
                c.font == "Custom file",
            ),
            int("name_size", if goal || plain { "Title size" } else { "Name size" }, 8, 48, 1, " px"),
            hidden(int("text_size", if np { "Artist size" } else { "Event text size" }, 8, 48, 1, " px"), !goal && !timer),
        ],
    ));
    if !goal && !plain {
        props.push(group(
            "g_events",
            "Events",
            vec![
                tip(b("ev_follow", "Follows"), "Needs Twitch sign-in"),
                b("ev_sub", "Subscriptions"),
                b("ev_gift", "Gifted subs / memberships"),
                b("ev_cheer", "Cheers"),
                hidden(num("min_bits", "Smallest cheer", 1, 100000, " bits"), c.ev_cheer),
                b("ev_raid", "Raids"),
                hidden(num("min_raid", "Smallest raid", 1, 100000, " viewers"), c.ev_raid),
                tip(b("ev_redeem", "Channel point redemptions"), "Needs Twitch sign-in"),
                b("ev_money", "Super Chats and Super Stickers"),
                b("ev_member", "New YouTube members"),
                tip(
                    text("t_follow", "Follow text"),
                    "{name}, {amount}, {months}, {tier}, {reward} are filled in",
                ),
                text("t_sub", "Sub text"),
                text("t_resub", "Resub text"),
                text("t_gift", "Gift text"),
                text("t_cheer", "Cheer text"),
                text("t_raid", "Raid text"),
                text("t_redeem", "Redemption text"),
                text("t_money", "Super Chat text"),
            ],
        ));
    }
    if alerts {
        let sounds: &[(&str, &str)] = &[
            ("Chime", "Soft chime"),
            ("Sparkle", "Sparkle"),
            ("Coins", "Coins"),
            ("Horn", "Horn"),
            ("Pop", "Pop"),
            ("File", "Sound file…"),
            ("None", "None"),
        ];
        let mut s = vec![
            b("sound", "Play sounds"),
            hidden(int("volume", "Volume", 0, 100, 5, "%"), c.sound),
        ];
        for (key, label, now) in [
            ("follow", "Follow", c.s_follow),
            ("sub", "Sub / resub", c.s_sub),
            ("gift", "Gifted subs", c.s_gift),
            ("cheer", "Cheer", c.s_cheer),
            ("raid", "Raid", c.s_raid),
            ("redeem", "Redemption", c.s_redeem),
            ("money", "Super Chat", c.s_money),
            ("member", "Member", c.s_member),
        ] {
            s.push(hidden(list(&format!("s_{key}"), label, sounds), c.sound));
            s.push(hidden(
                path(&format!("f_{key}"), &format!("{label} sound file")),
                c.sound && now == Sound::File,
            ));
        }
        props.push(group("g_sounds", "Sounds", s));
    }
    if timer {
        props.push(hidden(
            group(
                "g_test",
                "Controls",
                vec![
                    button("timer_start", "Start / pause"),
                    button("timer_reset", "Reset"),
                    button("timer_add", "Add a minute"),
                    button("timer_take", "Take a minute"),
                ],
            ),
            countdown,
        ));
    }
    if !plain {
    props.push(group(
        "g_test",
        "Test",
        if goal {
            vec![
                button("goal_add1", "Add 1"),
                button("goal_add5", "Add 5"),
                button("goal_sub1", "Take 1 away"),
                button("goal_reset", "Start over"),
            ]
        } else {
            vec![
                button("test_follow", "Follow"),
                button("test_sub_event", "Subscription"),
                button("test_resub", "Resub"),
                button("test_gift", "Gifted subs"),
                button("test_cheer", "Cheer"),
                button("test_raid", "Raid"),
                button("test_redeem", "Redemption"),
                button("test_superchat", "Super Chat"),
                button("test_member", "Member"),
                button("test_kick_gift", "Kick gift"),
                button("test_clear", if alerts { "Clear queue" } else { "Clear" }),
            ]
        },
    ));
    }
    Sheet {
        props,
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
        // OBS Next's own sheets: "g_" groups fold (only Look starts open);
        // a group of buttons only shows them side by side.
        PropKind::Group {
            checkable: false,
            props,
        } if p.name.starts_with("g_") => {
            let key = egui::Id::new(("props_fold", &p.name));
            let mut open = ui
                .ctx()
                .data(|d| d.get_temp::<bool>(key))
                .unwrap_or(p.name == "g_look");
            let head = ui
                .horizontal(|ui| {
                    let chevron = if open { Icon::ChevronDown } else { Icon::ChevronRight };
                    widgets::icon(ui, chevron, 14.0, TEXT_DIM);
                    ui.label(RichText::new(&p.label).font(font_sb(13.5)).color(TEXT));
                })
                .response;
            let head = ui
                .interact(head.rect, key.with("head"), egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if head.clicked() {
                open = !open;
                ui.ctx().data_mut(|d| d.insert_temp(key, open));
            }
            ui.end_row();
            if open {
                if props.iter().all(|q| matches!(q.kind, PropKind::Button)) {
                    // Three to a row, fixed size (a wrapping row inside the
                    // grid is measured as one very tall cell).
                    ui.label("");
                    egui::Grid::new(key.with("buttons"))
                        .num_columns(3)
                        .spacing(vec2(6.0, 6.0))
                        .show(ui, |ui| {
                            for (i, q) in props.iter().enumerate() {
                                let b = egui::Button::new(
                                    RichText::new(&q.label).font(font_sb(12.0)),
                                );
                                if ui
                                    .add_enabled_ui(q.enabled, |ui| ui.add_sized(vec2(108.0, 26.0), b))
                                    .inner
                                    .clicked()
                                {
                                    changes.push(Change::Button(q.name.clone()));
                                }
                                if i % 3 == 2 {
                                    ui.end_row();
                                }
                            }
                        });
                    ui.end_row();
                } else {
                    for inner in props {
                        prop_ui(ui, inner, s, dirty, changes);
                    }
                }
            }
            return;
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::chat_overlay::widgets::WidgetKind;

    fn names(props: &[Prop], out: &mut Vec<(String, bool)>) {
        for p in props {
            match &p.kind {
                PropKind::Group { props, .. } => names(props, out),
                PropKind::Button => out.push((p.name.clone(), true)),
                _ => out.push((p.name.clone(), false)),
            }
        }
    }

    /// Every control of the widget sheets is a real setting, and every
    /// button does something.
    #[test]
    fn widget_sheets_match_their_settings() {
        for kind in [WidgetKind::Alerts, WidgetKind::Goal, WidgetKind::Ticker, WidgetKind::Timer, WidgetKind::NowPlaying] {
            let source = CaptureSource::widget("W", kind);
            let sheet = widget_sheet(&source);
            let mut all = Vec::new();
            names(&sheet.props, &mut all);
            assert!(all.len() > 12, "{kind:?}");
            for (name, button) in all {
                if button {
                    let known = name.starts_with("goal_")
                        || name.starts_with("timer_")
                        || name == "copy_chat_look"
                        || name == "test_clear"
                        || crate::core::chat_overlay::widgets::is_widget_test(&name);
                    assert!(known, "{kind:?}: button {name}");
                } else {
                    assert!(sheet.settings.get(&name).is_some(), "{kind:?}: {name} isn't a setting");
                }
            }
        }
    }
}
