//! "Move from OBS Studio": one-click import of scene collections, audio
//! devices and profiles (stream service, key, bitrate, encoder, recording
//! folder), found automatically in OBS Studio's settings folder.
//!
//! Source types OBS Next renders natively are mapped; everything else (plugin
//! sources, text, colour, media…) is kept with its full OBS settings as an
//! "OBS source", ready for the plugin host.

use super::*;
use crate::core::capture::ObsOrigin;
use crate::core::obs_config::{self, CollectionEntry, ProfileEntry, ProfileSettings};
use crate::core::transform::{Bounds, Transform};
use crate::ui::icons::Icon;
use crate::ui::theme::*;
use crate::ui::widgets::Tone;
use egui::{vec2, Align, Align2, Frame, Layout, Margin, RichText, Stroke, Ui};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

// ---- Parsed collection --------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct ImportedItem {
    pub name: String,
    pub type_id: String,
    pub settings: Value,
    pub visible: bool,
    pub locked: bool,
    pub volume: f32,
    pub muted: bool,
    /// OBS filters (raw entries from the collection).
    pub filters: Vec<Value>,
    /// Position/scale/crop in OBS, plus the canvas size it was made for.
    pub transform: Option<(Transform, Option<(f32, f32)>)>,
    /// A nested scene or a group instead of a source.
    pub container: Option<Container>,
}

#[derive(Clone, Debug)]
pub(crate) enum Container {
    Scene(String),
    Group(String),
}

/// A scene item's transform as OBS saved it.
fn item_transform(entry: &Value) -> Option<(Transform, Option<(f32, f32)>)> {
    let vec2 = |k: &str| -> Option<[f32; 2]> {
        let v = entry.get(k)?;
        Some([v.get("x")?.as_f64()? as f32, v.get("y")?.as_f64()? as f32])
    };
    let num = |k: &str| entry.get(k).and_then(|v| v.as_f64());
    let pos = vec2("pos")?;
    let t = Transform {
        pos,
        scale: vec2("scale").unwrap_or([1.0, 1.0]),
        rot: num("rot").unwrap_or(0.0) as f32,
        align: num("align").unwrap_or(5.0) as u32,
        bounds_type: Bounds::from_obs(num("bounds_type").unwrap_or(0.0) as u64),
        bounds: vec2("bounds").unwrap_or([0.0, 0.0]),
        bounds_align: num("bounds_align").unwrap_or(0.0) as u32,
        crop: [
            num("crop_left").unwrap_or(0.0).max(0.0) as u32,
            num("crop_top").unwrap_or(0.0).max(0.0) as u32,
            num("crop_right").unwrap_or(0.0).max(0.0) as u32,
            num("crop_bottom").unwrap_or(0.0).max(0.0) as u32,
        ],
    };
    let canvas = vec2("scale_ref")
        .map(|[w, h]| (w, h))
        .filter(|(w, h)| *w > 0.0 && *h > 0.0);
    Some((t, canvas))
}

#[derive(Clone, Debug)]
pub(crate) struct ImportedScene {
    pub name: String,
    pub items: Vec<ImportedItem>,
    /// Scenes used as sources inside this scene (not supported yet).
    pub nested: Vec<String>,
    /// Groups: their canvas size in OBS (cx, cy).
    pub size: Option<[f32; 2]>,
}

#[derive(Clone, Debug)]
pub(crate) struct ImportedAudio {
    pub name: String,
    pub device: AudioDevice,
    pub volume: f32,
    pub muted: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ImportSummary {
    pub collection_name: String,
    pub scenes: Vec<ImportedScene>,
    pub audio: Vec<ImportedAudio>,
    pub native: usize,
    pub obs_only: usize,
    pub nested: usize,
    /// OBS groups (their own little scenes).
    pub groups: Vec<ImportedScene>,
}

/// How OBS Next will bring an OBS source type over.
enum Mapping {
    Native(CaptureSource),
    Audio(AudioDevice),
    /// Kept as an OBS source (plugin host).
    Obs,
}

fn obs_audio_device(type_id: &str, settings: &Value) -> AudioDevice {
    // Device ids from OBS (WASAPI endpoint ids) don't match cpal's device
    // names, so map to the defaults unless OBS used them already.
    let _ = settings.get("device_id");
    if type_id.contains("output") {
        AudioDevice::DefaultOutput
    } else {
        AudioDevice::DefaultInput
    }
}

fn map_item(item: &ImportedItem) -> Mapping {
    let t = item.type_id.as_str();
    let s = &item.settings;
    let _str_setting = |k: &str| {
        s.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let name = item.name.clone();
    let has = |needle: &str| t.contains(needle);

    if has("wasapi") || has("pulse_") || has("coreaudio") || has("alsa") || has("jack_") {
        return Mapping::Audio(obs_audio_device(t, s));
    }
    if has("monitor_capture") || has("xshm") || has("screen_capture") || has("display_capture") {
        let index = s.get("monitor").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let mut src = CaptureSource::display(name, index);
        let cursor = s
            .get("capture_cursor")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        src.set_display(index, !cursor);
        return Mapping::Native(src);
    }
    // Everything else (window/game capture, cameras, browser, images,
    // media, text, plugins…) runs as OBS's own source in the plugin host,
    // with its imported settings and filters.
    Mapping::Obs
}

pub(crate) fn parse_collection(path: &Path) -> Result<ImportSummary, String> {
    let data = fs::read_to_string(path).map_err(|e| format!("Couldn't read the file: {e}"))?;
    let json: Value =
        serde_json::from_str(&data).map_err(|e| format!("Not a valid OBS collection: {e}"))?;
    let collection_name = json
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("Untitled")
        .to_string();

    // Every source and group by name.
    let mut table: HashMap<String, &Value> = HashMap::new();
    for key in ["sources", "groups"] {
        for src in json
            .get(key)
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            if let Some(name) = src.get("name").and_then(|v| v.as_str()) {
                table.insert(name.to_string(), src);
            }
        }
    }
    let type_of = |src: &Value| -> String {
        src.get("versioned_id")
            .or_else(|| src.get("id"))
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string()
    };

    // Scene order as shown in OBS.
    let mut order: Vec<String> = json
        .get("scene_order")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|e| e.get("name").and_then(|n| n.as_str()).map(String::from))
        .collect();
    for src in json
        .get("sources")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        if src.get("id").and_then(|v| v.as_str()) == Some("scene") {
            if let Some(n) = src.get("name").and_then(|v| v.as_str()) {
                if !order.iter().any(|o| o == n) {
                    order.push(n.to_string());
                }
            }
        }
    }

    // Collect a scene's items, flattening groups (bottom-to-top, as in OBS).
    fn collect(
        scene: &Value,
        table: &HashMap<String, &Value>,
        type_of: &dyn Fn(&Value) -> String,
        items: &mut Vec<ImportedItem>,
        groups: &mut Vec<ImportedScene>,
        depth: usize,
    ) {
        let entries = scene
            .get("settings")
            .and_then(|s| s.get("items"))
            .and_then(|i| i.as_array());
        for entry in entries.into_iter().flatten() {
            let Some(name) = entry.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let visible = entry
                .get("visible")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let locked = entry
                .get("locked")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let Some(src) = table.get(name) else {
                items.push(ImportedItem {
                    name: name.to_string(),
                    type_id: "unknown".into(),
                    settings: Value::Null,
                    visible,
                    locked,
                    volume: 1.0,
                    muted: false,
                    filters: Vec::new(),
                    transform: item_transform(entry),
                    container: None,
                });
                continue;
            };
            let src: &Value = src;
            let t = type_of(src);
            let container_item = |c: Container| ImportedItem {
                name: name.to_string(),
                type_id: t.clone(),
                settings: Value::Null,
                visible,
                locked,
                volume: 1.0,
                muted: false,
                filters: Vec::new(),
                transform: item_transform(entry),
                container: Some(c),
            };
            if t == "group" && depth < 8 {
                // A real group: its items (in group space) + its size.
                if !groups.iter().any(|g| g.name == name) {
                    let mut inner = Vec::new();
                    collect(src, table, type_of, &mut inner, groups, depth + 1);
                    let settings = src.get("settings");
                    let dim = |k: &str| settings.and_then(|s| s.get(k)).and_then(|v| v.as_f64());
                    groups.push(ImportedScene {
                        name: name.to_string(),
                        items: inner,
                        nested: Vec::new(),
                        size: match (dim("cx"), dim("cy")) {
                            (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some([w as f32, h as f32]),
                            _ => None,
                        },
                    });
                }
                items.push(container_item(Container::Group(name.to_string())));
            } else if t == "scene" {
                items.push(container_item(Container::Scene(name.to_string())));
            } else {
                items.push(ImportedItem {
                    name: name.to_string(),
                    settings: src.get("settings").cloned().unwrap_or(Value::Null),
                    volume: src.get("volume").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32,
                    muted: src.get("muted").and_then(|v| v.as_bool()).unwrap_or(false),
                    filters: src
                        .get("filters")
                        .and_then(|f| f.as_array())
                        .cloned()
                        .unwrap_or_default(),
                    type_id: t,
                    visible,
                    locked,
                    transform: item_transform(entry),
                    container: None,
                });
            }
        }
    }

    let mut summary = ImportSummary {
        collection_name,
        ..Default::default()
    };
    for name in order {
        let Some(scene) = table.get(&name) else {
            continue;
        };
        let mut items = Vec::new();
        let mut groups = std::mem::take(&mut summary.groups);
        collect(scene, &table, &type_of, &mut items, &mut groups, 0);
        summary.groups = groups;
        let nested: Vec<String> = Vec::new();
        for it in items.iter().filter(|it| it.container.is_none()) {
            match map_item(it) {
                Mapping::Native(_) => summary.native += 1,
                Mapping::Obs => summary.obs_only += 1,
                Mapping::Audio(_) => {}
            }
        }
        summary.nested += nested.len();
        summary.scenes.push(ImportedScene {
            name,
            items,
            nested,
            size: None,
        });
    }

    // Global audio devices (Settings → Audio in OBS).
    if let Some(obj) = json.as_object() {
        let mut keys: Vec<&String> = obj
            .keys()
            .filter(|k| k.starts_with("DesktopAudioDevice") || k.starts_with("AuxAudioDevice"))
            .collect();
        keys.sort();
        for key in keys {
            let src = &obj[key];
            let t = type_of(src);
            let settings = src.get("settings").cloned().unwrap_or(Value::Null);
            summary.audio.push(ImportedAudio {
                name: src
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or(key)
                    .to_string(),
                device: obs_audio_device(&t, &settings),
                volume: src.get("volume").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32,
                muted: src.get("muted").and_then(|v| v.as_bool()).unwrap_or(false),
            });
        }
    }
    // Audio sources inside scenes become mixer channels too.
    for scene in &summary.scenes {
        for it in &scene.items {
            if let Mapping::Audio(device) = map_item(it) {
                if !summary.audio.iter().any(|a| a.name == it.name) {
                    summary.audio.push(ImportedAudio {
                        name: it.name.clone(),
                        device,
                        volume: it.volume,
                        muted: it.muted,
                    });
                }
            }
        }
    }
    if summary.scenes.is_empty() {
        return Err("No scenes found in this collection".into());
    }
    Ok(summary)
}

// ---- Dialog state -------------------------------------------------------------

#[derive(Default)]
pub(crate) struct ImportState {
    discovered: bool,
    collections: Vec<CollectionEntry>,
    profiles: Vec<ProfileEntry>,
    collection: Option<usize>,
    profile: Option<usize>,
    /// A collection file picked by hand (outside OBS's folder).
    custom_file: Option<PathBuf>,
    preview: Option<ImportSummary>,
    profile_preview: Option<ProfileSettings>,
    error: Option<String>,
    want_scenes: bool,
    want_audio: bool,
    want_outputs: bool,
}

impl ImportState {
    fn discover(&mut self) {
        let (collections, profiles) = obs_config::discover();
        self.collection = (!collections.is_empty()).then_some(0);
        self.profile = (!profiles.is_empty()).then_some(0);
        self.collections = collections;
        self.profiles = profiles;
        self.want_scenes = true;
        self.want_audio = true;
        self.want_outputs = true;
        self.discovered = true;
        self.refresh_previews();
    }

    fn collection_path(&self) -> Option<PathBuf> {
        self.custom_file.clone().or_else(|| {
            self.collection
                .and_then(|i| self.collections.get(i))
                .map(|c| c.path.clone())
        })
    }

    fn refresh_previews(&mut self) {
        self.error = None;
        self.preview = None;
        if let Some(path) = self.collection_path() {
            match parse_collection(&path) {
                Ok(p) => self.preview = Some(p),
                Err(e) => self.error = Some(e),
            }
        }
        self.profile_preview = self
            .profile
            .and_then(|i| self.profiles.get(i))
            .map(obs_config::read_profile);
    }
}

fn service_for(name: &str) -> Service {
    let n = name.to_lowercase();
    if n.contains("twitch") {
        Service::Twitch
    } else if n.contains("youtube") {
        Service::YouTube
    } else if n.contains("kick") {
        Service::Kick
    } else {
        Service::CustomRtmp
    }
}

fn mask_key(key: &str) -> String {
    let tail: String = key
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("••••••••{tail}")
}

// ---- UI + apply ---------------------------------------------------------------

impl ObsNextApp {
    pub(super) fn import_window(&mut self, ctx: &Context) {
        if !self.show_import_dialog {
            return;
        }
        if !self.import.discovered {
            self.import.discover();
        }
        let mut open = true;
        let mut close = false;
        let mut apply = false;
        let mut refresh = false;

        egui::Window::new(RichText::new("Move from OBS Studio").font(font_sb(16.0)))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .pivot(Align2::CENTER_CENTER)
            .default_pos(ctx.screen_rect().center())
            .show(ctx, |ui| {
                ui.set_width(700.0);
                let st = &mut self.import;
                // Everything but the buttons scrolls, so the dialog always fits the window.
                let body_max = (ctx.screen_rect().height() - 170.0).max(160.0);
                egui::ScrollArea::vertical()
                    .id_salt("import_body")
                    .max_height(body_max)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin { left: 0, right: 14, top: 0, bottom: 0 })
                    .show(ui, |ui| {

                if st.collections.is_empty() && st.profiles.is_empty() && st.custom_file.is_none() {
                    ui.label(
                        RichText::new("OBS Studio settings weren't found on this PC. You can still pick a scene collection file.")
                            .color(TEXT_DIM),
                    );
                } else {
                    ui.label(
                        RichText::new("Found your OBS Studio settings. Pick what to bring over:")
                            .color(TEXT_DIM),
                    );
                }
                ui.add_space(10.0);

                ui.columns(2, |cols| {
                    // Scene collections.
                    cols[0].label(RichText::new("SCENE COLLECTION").font(font_sb(10.5)).color(MUTED));
                    for (i, c) in st.collections.iter().enumerate() {
                        let selected = st.custom_file.is_none() && st.collection == Some(i);
                        let label = if c.current { format!("{} (current)", c.name) } else { c.name.clone() };
                        if cols[0].selectable_label(selected, label).clicked() {
                            st.collection = Some(i);
                            st.custom_file = None;
                            refresh = true;
                        }
                    }
                    if let Some(f) = &st.custom_file {
                        let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let _ = cols[0].selectable_label(true, name);
                    }
                    if widgets::action_button(&mut cols[0], Some(Icon::Folder), None, "Other file…", Tone::Secondary, 30.0).clicked() {
                        if let Some(path) = rfd::FileDialog::new().add_filter("OBS Scene Collection", &["json"]).pick_file() {
                            st.custom_file = Some(path);
                            refresh = true;
                        }
                    }

                    // Profiles.
                    cols[1].label(RichText::new("PROFILE").font(font_sb(10.5)).color(MUTED));
                    if st.profiles.is_empty() {
                        cols[1].label(RichText::new("No profiles found").color(MUTED));
                    }
                    for (i, p) in st.profiles.iter().enumerate() {
                        let label = if p.current { format!("{} (current)", p.name) } else { p.name.clone() };
                        if cols[1].selectable_label(st.profile == Some(i), label).clicked() {
                            st.profile = Some(i);
                            refresh = true;
                        }
                    }
                });

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut st.want_scenes, "Scenes & sources");
                    ui.checkbox(&mut st.want_audio, "Audio devices");
                    ui.checkbox(&mut st.want_outputs, "Stream & recording settings");
                });

                if let Some(err) = &st.error {
                    ui.add_space(8.0);
                    ui.colored_label(REC, err.as_str());
                }
                if let Some(summary) = &st.preview {
                    ui.add_space(10.0);
                    summary_ui(ui, summary);
                }
                if st.want_outputs {
                    if let Some(p) = &st.profile_preview {
                        ui.add_space(10.0);
                        profile_ui(ui, p);
                    }
                }

                });
                });

                ui.add_space(14.0);
                ui.allocate_ui_with_layout(vec2(ui.available_width(), 40.0), Layout::right_to_left(Align::Center), |ui| {
                    let can_import = (st.want_scenes || st.want_audio) && st.preview.is_some()
                        || st.want_outputs && st.profile_preview.is_some();
                    let tone = if can_import { Tone::Primary } else { Tone::Secondary };
                    if widgets::action_button(ui, None, None, "Import", tone, 38.0).clicked() && can_import {
                        apply = true;
                    }
                    if widgets::action_button(ui, None, None, "Cancel", Tone::Secondary, 38.0).clicked() {
                        close = true;
                    }
                    if can_import && st.want_scenes {
                        ui.label(RichText::new("Added as a new scene collection").color(TEXT_DIM));
                    }
                });
            });

        if refresh {
            self.import.refresh_previews();
        }
        if apply {
            self.apply_import();
            close = true;
        }
        if close || !open {
            self.show_import_dialog = false;
            // Rescan next time (OBS settings may have changed).
            self.import.discovered = false;
        }
    }

    fn apply_import(&mut self) {
        let summary = self.import.preview.clone();
        let profile = self.import.profile_preview.clone();
        // OBS canvas size, for collections that don't record it per item.
        let obs_canvas = profile
            .as_ref()
            .and_then(|p| p.base_resolution)
            .map(|(w, h)| (w as f32, h as f32));
        let (want_scenes, want_audio, want_outputs) = (
            self.import.want_scenes,
            self.import.want_audio,
            self.import.want_outputs,
        );
        let mut done = Vec::new();

        if let (true, Some(summary)) = (want_scenes, &summary) {
            // A new scene collection named after the OBS one (nothing is overwritten).
            self.autosave_scenes(true);
            self.collection_name = self.lib_unique(
                super::library::LibKind::Collection,
                &summary.collection_name,
            );
            self.scenes_saved.clear();
            self.compositor.clear();
            for scene in &summary.scenes {
                let s = build_scene(scene, obs_canvas, true);
                self.compositor.add_scene(s);
            }
            // Groups keep OBS's coordinates inside the group; the group's own
            // transform (rescaled with its scene) places all of it.
            for group in &summary.groups {
                let mut g = build_scene(group, obs_canvas, false);
                g.size = group.size.or(Some([
                    obs_canvas.map(|c| c.0).unwrap_or(1920.0),
                    obs_canvas.map(|c| c.1).unwrap_or(1080.0),
                ]));
                self.compositor.groups.push(g);
            }
            self.preview_scene = self.compositor.program_scene;
            self.selected_source = None;
            done.push(format!("{} scenes", summary.scenes.len()));
        }

        if let (true, Some(summary)) = (want_audio, &summary) {
            if !summary.audio.is_empty() {
                self.mixer.sources = summary
                    .audio
                    .iter()
                    .map(|a| {
                        let mut src = AudioSource::new(a.name.clone(), a.device.clone(), 0.0);
                        src.volume = a.volume.clamp(0.0, 1.0);
                        src.muted = a.muted;
                        src
                    })
                    .collect();
                self.mixer_dirty = true;
                done.push(format!("{} audio channels", summary.audio.len()));
            }
        }

        if let (true, Some(p)) = (want_outputs, &profile) {
            if self.is_streaming() || self.record_started.is_some() {
                self.notify("Stop streaming and recording before importing output settings");
            } else {
                // A new profile named after the OBS one.
                self.save_settings_quietly();
                self.profile_name = self.lib_unique(super::library::LibKind::Profile, &p.name);
                self.saved_profile_name = self.profile_name.clone();
                self.apply_profile(p);
                done.push(format!("profile \"{}\"", p.name));
            }
        }

        self.autosave_scenes(true);
        self.save_settings_quietly();
        if done.is_empty() {
            self.notify("Nothing to import");
        } else {
            self.notify(format!("Imported {}", done.join(", ")));
        }
    }

    /// Stream service + key, bitrate, encoder and recording folder → outputs.
    fn apply_profile(&mut self, p: &ProfileSettings) {
        let codec = p.encoder.clone().unwrap_or_else(|| "x264".into());
        let mode = if codec == "x264" {
            EncoderMode::Shared
        } else {
            EncoderMode::Independent
        };

        if let Some(service_name) = &p.service {
            let service = service_for(service_name);
            let idx = match self.outputs.iter().position(|o| o.service == service) {
                Some(i) => i,
                None => {
                    self.outputs
                        .push(Output::for_service(service, service.default_bitrate()));
                    self.outputs.len() - 1
                }
            };
            let o = &mut self.outputs[idx];
            let server = p
                .server
                .clone()
                .unwrap_or_else(|| service.default_server().to_string());
            o.sink = OutputSink::Rtmp {
                server,
                key: p.key.clone().unwrap_or_default(),
            };
            if let Some(b) = p.video_bitrate {
                o.encoder.bitrate = b;
            }
            o.encoder.codec = codec.clone();
            o.encoder.mode = mode;
            o.enabled = true;
        }

        if let Some(path) = &p.recording_path {
            let idx = match self
                .outputs
                .iter()
                .position(|o| o.service == Service::Recording)
            {
                Some(i) => i,
                None => {
                    self.outputs
                        .push(Output::for_service(Service::Recording, 6000));
                    self.outputs.len() - 1
                }
            };
            let o = &mut self.outputs[idx];
            o.sink = OutputSink::File { path: path.clone() };
            o.encoder.codec = codec;
            o.encoder.mode = mode;
            if let Some(b) = p.video_bitrate {
                o.encoder.bitrate = b.max(o.encoder.bitrate);
            }
        }

        self.outputs_draft = self.outputs.clone();
        self.draft_dirty = false;
        self.save_settings_quietly();
    }
}

fn summary_ui(ui: &mut Ui, summary: &ImportSummary) {
    card(ui, |ui| {
        ui.label(
            RichText::new(&summary.collection_name)
                .font(font_sb(16.0))
                .color(TEXT),
        );
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            widgets::pill(
                ui,
                &format!("{} scenes", summary.scenes.len()),
                ACCENT,
                ACCENT.linear_multiply(0.14),
                None,
            );
            widgets::pill(
                ui,
                &format!("{} sources", summary.native),
                TEXT_DIM,
                SURFACE_HI,
                None,
            );
            if !summary.audio.is_empty() {
                widgets::pill(
                    ui,
                    &format!("{} audio", summary.audio.len()),
                    LIVE,
                    LIVE.linear_multiply(0.14),
                    None,
                );
            }
            if summary.obs_only > 0 {
                widgets::pill(
                    ui,
                    &format!("{} via plugin host", summary.obs_only),
                    WARN,
                    WARN.linear_multiply(0.14),
                    None,
                )
                .on_hover_text("Rendered live by the plugin host, with their OBS settings");
            }
            if summary.nested > 0 {
                widgets::pill(
                    ui,
                    &format!("{} nested scenes skipped", summary.nested),
                    MUTED,
                    SURFACE_HI,
                    None,
                );
            }
        });
        ui.add_space(8.0);
        ui.scope(|ui| {
            for scene in &summary.scenes {
                ui.label(RichText::new(&scene.name).font(font_sb(13.5)).color(TEXT));
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    for it in &scene.items {
                        let (fg, bg) = match map_item(it) {
                            Mapping::Native(_) => (TEXT_DIM, SURFACE_HI),
                            Mapping::Audio(_) => (LIVE, LIVE.linear_multiply(0.12)),
                            Mapping::Obs => (WARN, WARN.linear_multiply(0.12)),
                        };
                        widgets::pill(ui, &it.name, fg, bg, None)
                            .on_hover_text(it.type_id.as_str());
                    }
                });
                ui.add_space(6.0);
            }
        });
    });
}

fn profile_ui(ui: &mut Ui, p: &ProfileSettings) {
    card(ui, |ui| {
        ui.label(
            RichText::new(format!("Profile: {}", p.name))
                .font(font_sb(14.5))
                .color(TEXT),
        );
        ui.add_space(6.0);
        egui::Grid::new("import_profile")
            .num_columns(2)
            .spacing(vec2(16.0, 4.0))
            .show(ui, |ui| {
                let row = |ui: &mut Ui, k: &str, v: String| {
                    ui.label(RichText::new(k).color(TEXT_DIM));
                    ui.label(RichText::new(v).color(TEXT));
                    ui.end_row();
                };
                row(
                    ui,
                    "Service",
                    p.service.clone().unwrap_or_else(|| "—".into()),
                );
                if let Some(server) = &p.server {
                    row(ui, "Server", server.clone());
                }
                row(
                    ui,
                    "Stream key",
                    p.key.as_deref().map(mask_key).unwrap_or_else(|| "—".into()),
                );
                row(
                    ui,
                    "Encoder",
                    p.encoder.clone().unwrap_or_else(|| "x264".into()),
                );
                if let Some(b) = p.video_bitrate {
                    row(ui, "Bitrate", format!("{b} kbps"));
                }
                if let Some(path) = &p.recording_path {
                    row(ui, "Recordings", path.clone());
                }
                if let (Some((w, h)), fps) = (p.base_resolution, p.fps) {
                    row(
                        ui,
                        "Canvas",
                        format!(
                            "{w}×{h}{}",
                            fps.map(|f| format!(" @ {f}")).unwrap_or_default()
                        ),
                    );
                }
            });
    });
}

fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12)
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

fn obs_filters(raw: &[Value]) -> Vec<crate::core::capture::ObsFilter> {
    raw.iter()
        .map(|f| {
            let get = |k: &str| f.get(k).and_then(|v| v.as_str()).unwrap_or_default();
            let t = if get("versioned_id").is_empty() {
                get("id")
            } else {
                get("versioned_id")
            };
            crate::core::capture::ObsFilter::new(
                t,
                get("name"),
                f.get("settings")
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({})),
                f.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
            )
        })
        .collect()
}

/// An imported scene (or group) as an OBS Next scene. `rescale`: map OBS
/// canvas coordinates to ours (scenes yes; group contents stay in group space).
fn build_scene(scene: &ImportedScene, obs_canvas: Option<(f32, f32)>, rescale: bool) -> Scene {
    let mut s = Scene::new(&scene.name);
    for it in &scene.items {
        let mut source = match &it.container {
            Some(Container::Scene(name)) => CaptureSource::scene(&it.name, name),
            Some(Container::Group(name)) => CaptureSource::group(name),
            None => match map_item(it) {
                Mapping::Native(src) => src,
                Mapping::Audio(_) => continue, // → mixer
                Mapping::Obs => CaptureSource::obs(&it.name, &it.type_id),
            },
        };
        if it.container.is_none() {
            source.obs_origin = Some(ObsOrigin {
                type_id: it.type_id.clone(),
                settings: it.settings.clone(),
                filters: obs_filters(&it.filters),
            });
        }
        if matches!(
            source.kind,
            crate::core::capture::CaptureKind::Display { .. }
        ) {
            let _ = source.start();
        }
        s.add_item(source);
        if let Some(last) = s.items.last_mut() {
            last.visible = it.visible;
            last.locked = it.locked;
            if let Some((t, canvas)) = it.transform {
                last.transform = Some(if rescale {
                    let (w, h) = canvas.or(obs_canvas).unwrap_or((1920.0, 1080.0));
                    match it.container {
                        // A nested scene is canvas-sized on both sides: same scale.
                        Some(Container::Scene(_)) => t.rescaled_container(w, h),
                        _ => t.rescaled(w, h),
                    }
                } else {
                    t
                });
            }
        }
    }
    s
}
