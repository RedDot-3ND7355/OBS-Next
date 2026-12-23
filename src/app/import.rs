//! "Move from OBS Studio": one-click import of scene collections (scenes,
//! sources, filters, transition, hotkeys), audio devices (by device, with
//! monitoring) and profiles (stream service, key, bitrate, encoder, recording
//! folder, resolution, frame rate, hotkeys), found automatically in OBS
//! Studio's settings folder. What can't come over is listed in a report.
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
    /// Audio inputs/outputs: the device, resolved once when reading.
    pub device: Option<AudioDevice>,
    /// OBS "Audio Monitoring" (0 off, 1 monitor only, 2 monitor and output).
    pub monitoring: u32,
    /// Item blend mode (`blend_type`).
    pub blend: crate::core::gpu::BlendMode,
    /// Item scale filtering (`scale_filter`).
    pub scale_filter: crate::core::video::ScaleFilter,
    /// Audio sync offset (ms; OBS stores nanoseconds, can be negative —
    /// only delays are kept).
    pub sync_ms: u32,
    /// Audio tracks it's on (OBS `mixers`, bit 0 = track 1).
    pub tracks: u8,
    /// Audio balance (0 left … 1 right) and mono downmix.
    pub balance: f32,
    pub mono: bool,
}

/// A source's audio balance (OBS `balance`; 0.5 = center).
fn balance_of(src: &Value) -> f32 {
    src.get("balance")
        .and_then(|v| v.as_f64())
        .map_or(0.5, |b| (b as f32).clamp(0.0, 1.0))
}

/// "Downmix to Mono" (OBS source flag `OBS_SOURCE_FLAG_FORCE_MONO`, 1 << 1).
fn mono_of(src: &Value) -> bool {
    src.get("flags")
        .and_then(|v| v.as_u64())
        .is_some_and(|f| f & (1 << 1) != 0)
}

/// A source's audio tracks (OBS `mixers`; every track when missing).
fn tracks_of(src: &Value) -> u8 {
    src.get("mixers")
        .and_then(|v| v.as_u64())
        .map_or(crate::core::audio_bus::ALL_TRACKS, |m| {
            (m as u8) & crate::core::audio_bus::ALL_TRACKS
        })
}

/// A source's audio sync offset in ms (OBS: `sync`, in nanoseconds).
fn sync_of(src: &Value) -> u32 {
    let ns = src.get("sync").and_then(|v| v.as_i64()).unwrap_or(0);
    (ns.max(0) / 1_000_000).min(crate::core::audio::MAX_SYNC_MS as i64) as u32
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
    /// OBS filters on the whole scene / group (raw entries).
    pub filters: Vec<Value>,
}

#[derive(Clone, Debug)]
pub(crate) struct ImportedAudio {
    pub name: String,
    pub device: AudioDevice,
    pub volume: f32,
    pub muted: bool,
    /// Heard in headphones (OBS "Audio Monitoring" on).
    pub monitor: bool,
    /// "Monitor Only (mute output)".
    pub monitor_only: bool,
    pub balance: f32,
    pub mono: bool,
    /// OBS audio filters on it (raw entries).
    pub filters: Vec<Value>,
    /// Sync offset (ms).
    pub sync_ms: u32,
    /// Audio tracks (bit 0 = track 1).
    pub tracks: u8,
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
    /// Scene transition and its duration (ms).
    pub transition: Option<TransitionSettings>,
    /// The OBS transition itself, for stinger/swipe/… (`kind == Obs`).
    pub obs_transition: Option<ObsTransitionDef>,
    /// Scenes on Program / Preview when OBS closed.
    pub program: Option<String>,
    pub preview: Option<String>,
    /// Scene, source and mute hotkeys saved in the collection.
    pub hotkeys: Vec<super::hotkeys::Binding>,
    /// Plugin sources (media, browser…) with non-default volume, mute or
    /// monitoring: their mixer channels are created up front with these.
    pub plugin_audio: Vec<ImportedAudio>,
    /// What can't come over, for the import report.
    pub not_imported: Vec<String>,
}

/// How OBS Next will bring an OBS source type over.
enum Mapping {
    Native(CaptureSource),
    Audio(AudioDevice),
    /// Kept as an OBS source (plugin host).
    Obs,
}

/// OBS's own audio device sources (mic / desktop audio). Application audio
/// capture is not one of them: it runs in the plugin host.
fn is_audio_type(t: &str) -> bool {
    !t.contains("process_output")
        && (t.contains("wasapi")
            || t.contains("pulse_")
            || t.contains("coreaudio")
            || t.contains("alsa")
            || t.contains("jack_"))
}

/// The device an OBS audio source used: its Windows endpoint id is looked up
/// to the device name the mixer knows; "default" stays the default device.
fn obs_audio_device(type_id: &str, settings: &Value) -> AudioDevice {
    let output = type_id.contains("output");
    let id = settings
        .get("device_id")
        .and_then(|v| v.as_str())
        .unwrap_or("default");
    match crate::core::audio_devices::endpoint_name(id) {
        Some(name) if output => AudioDevice::Output(name),
        Some(name) => AudioDevice::Input(name),
        None if output => AudioDevice::DefaultOutput,
        None => AudioDevice::DefaultInput,
    }
}

fn scale_filter_of(entry: &Value) -> crate::core::video::ScaleFilter {
    entry
        .get("scale_filter")
        .and_then(|v| v.as_str())
        .and_then(crate::core::video::ScaleFilter::from_obs)
        .unwrap_or_default()
}

fn blend_of(entry: &Value) -> crate::core::gpu::BlendMode {
    entry
        .get("blend_type")
        .and_then(|v| v.as_str())
        .map(crate::core::gpu::BlendMode::from_obs)
        .unwrap_or_default()
}

fn monitoring_of(src: &Value) -> u32 {
    src.get("monitoring_type")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32
}

/// Plugin sources that send their sound through OBS (and so get a mixer
/// channel): media, cameras, app audio, and browsers / captures set to.
fn plugin_has_audio(t: &str, settings: &Value) -> bool {
    let flag = |k: &str| settings.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
    t.contains("ffmpeg_source")
        || t.contains("vlc_source")
        || t.contains("dshow_input")
        || t.contains("process_output")
        || t.contains("ndi_source")
        || (t.contains("browser_source") && flag("reroute_audio"))
        || ((t.contains("game_capture") || t.contains("window_capture")) && flag("capture_audio"))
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

    if is_audio_type(t) {
        return Mapping::Audio(item.device.clone().unwrap_or(if t.contains("output") {
            AudioDevice::DefaultOutput
        } else {
            AudioDevice::DefaultInput
        }));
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
                    device: None,
                    monitoring: 0,
                    blend: blend_of(entry),
                    scale_filter: scale_filter_of(entry),
                    sync_ms: 0,
                    tracks: crate::core::audio_bus::ALL_TRACKS,
                    balance: 0.5,
                    mono: false,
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
                device: None,
                monitoring: 0,
                blend: blend_of(entry),
                scale_filter: scale_filter_of(entry),
                sync_ms: 0,
                tracks: crate::core::audio_bus::ALL_TRACKS,
                balance: 0.5,
                mono: false,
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
                        filters: raw_filters(src),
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
                    filters: raw_filters(src),
                    device: is_audio_type(&t)
                        .then(|| obs_audio_device(&t, src.get("settings").unwrap_or(&Value::Null))),
                    monitoring: monitoring_of(src),
                    blend: blend_of(entry),
                    scale_filter: scale_filter_of(entry),
                    sync_ms: sync_of(src),
                    tracks: tracks_of(src),
                    balance: balance_of(src),
                    mono: mono_of(src),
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
            filters: raw_filters(scene),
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
                monitor: monitoring_of(src) != 0,
                monitor_only: monitoring_of(src) == 1,
                balance: balance_of(src),
                mono: mono_of(src),
                filters: raw_filters(src),
                sync_ms: sync_of(src),
                tracks: tracks_of(src),
            });
        }
    }
    // Audio sources inside scenes become mixer channels too.
    for scene in &summary.scenes {
        for it in &scene.items {
            match map_item(it) {
                Mapping::Audio(device) => {
                    if !summary.audio.iter().any(|a| a.name == it.name) {
                        summary.audio.push(ImportedAudio {
                            name: it.name.clone(),
                            device,
                            volume: it.volume,
                            muted: it.muted,
                            monitor: it.monitoring != 0,
                            monitor_only: it.monitoring == 1,
                            balance: it.balance,
                            mono: it.mono,
                            filters: it.filters.clone(),
                            sync_ms: it.sync_ms,
                            tracks: it.tracks,
                        });
                    }
                }
                Mapping::Obs if it.container.is_none() => {
                    let custom = it.volume != 1.0
                        || it.muted
                        || it.monitoring != 0
                        || it.mono
                        || (it.balance - 0.5).abs() > 1e-4
                        || it.sync_ms != 0
                        || it.tracks != crate::core::audio_bus::ALL_TRACKS;
                    if custom
                        && plugin_has_audio(&it.type_id, &it.settings)
                        && !summary.plugin_audio.iter().any(|a| a.name == it.name)
                    {
                        summary.plugin_audio.push(ImportedAudio {
                            name: it.name.clone(),
                            device: AudioDevice::Plugin(it.name.clone()),
                            volume: it.volume,
                            muted: it.muted,
                            monitor: it.monitoring != 0,
                            monitor_only: it.monitoring == 1,
                            balance: it.balance,
                            mono: it.mono,
                            // (A plugin source's filters stay on the source.)
                            filters: Vec::new(),
                            sync_ms: it.sync_ms,
                            tracks: it.tracks,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    if summary.scenes.is_empty() {
        return Err("No scenes found in this collection".into());
    }

    // Transition, Program/Preview, hotkeys, and what can't come over.
    let (transition, obs_transition) = read_transition(&json);
    summary.transition = Some(transition);
    summary.obs_transition = obs_transition;
    let scene_name = |k: &str| {
        json.get(k)
            .and_then(|v| v.as_str())
            .filter(|n| summary.scenes.iter().any(|s| s.name == *n))
            .map(String::from)
    };
    summary.program = scene_name("current_program_scene").or_else(|| scene_name("current_scene"));
    summary.preview = scene_name("current_preview_scene");
    summary.hotkeys = collection_hotkeys(&json, &mut summary.not_imported);
    collection_notes(&json, &mut summary.not_imported);
    Ok(summary)
}

/// OBS's current transition: Fade and Cut come over (with the duration);
/// others fall back to Fade and are reported.
fn read_transition(json: &Value) -> (TransitionSettings, Option<ObsTransitionDef>) {
    let duration_ms = json
        .get("transition_duration")
        .and_then(|v| v.as_u64())
        .unwrap_or(300)
        .clamp(50, 20_000) as u32;
    let name = json
        .get("current_transition")
        .and_then(|v| v.as_str())
        .unwrap_or("Fade");
    let entry = json
        .get("transitions")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .find(|t| t.get("name").and_then(|n| n.as_str()) == Some(name));
    let id = entry
        .and_then(|t| t.get("id").and_then(|i| i.as_str()))
        .unwrap_or(match name {
            "Cut" => "cut_transition",
            _ => "fade_transition",
        });
    match id {
        "cut_transition" => (
            TransitionSettings {
                kind: TransitionKind::Cut,
                duration_ms,
            },
            None,
        ),
        "fade_transition" => (
            TransitionSettings {
                kind: TransitionKind::Fade,
                duration_ms,
            },
            None,
        ),
        // Stinger, swipe, slide, luma wipe, plugin transitions: run as OBS's
        // own transition in the plugin host, with their settings.
        other => (
            TransitionSettings {
                kind: TransitionKind::Obs,
                duration_ms,
            },
            Some(ObsTransitionDef {
                type_id: other.to_string(),
                name: name.to_string(),
                settings: entry
                    .and_then(|t| t.get("settings"))
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({})),
            }),
        ),
    }
}

/// Hotkeys stored with the collection's scenes and sources: switch scene,
/// show/hide an item, mute/unmute, push-to-talk/-mute.
fn collection_hotkeys(json: &Value, notes: &mut Vec<String>) -> Vec<super::hotkeys::Binding> {
    use super::hotkeys::{Binding, HotkeyAction};
    use crate::core::hotkeys::combo_from_obs;

    let mut out: Vec<Binding> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut sources: Vec<&Value> = Vec::new();
    for key in ["sources", "groups"] {
        sources.extend(
            json.get(key)
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten(),
        );
    }
    if let Some(obj) = json.as_object() {
        sources.extend(
            obj.iter()
                .filter(|(k, _)| {
                    k.starts_with("DesktopAudioDevice") || k.starts_with("AuxAudioDevice")
                })
                .map(|(_, v)| v),
        );
    }
    for src in sources {
        let Some(name) = src.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(hotkeys) = src.get("hotkeys").and_then(|h| h.as_object()) else {
            continue;
        };
        let is_scene = src.get("id").and_then(|v| v.as_str()) == Some("scene");
        // Item ids → names, for show/hide hotkeys.
        let item_name = |id: &str| {
            src.get("settings")
                .and_then(|s| s.get("items"))
                .and_then(|i| i.as_array())
                .into_iter()
                .flatten()
                .find(|it| it.get("id").map(|v| v.to_string()).as_deref() == Some(id))
                .and_then(|it| it.get("name").and_then(|n| n.as_str()))
                .map(String::from)
        };
        for (key, bindings) in hotkeys {
            let Some(list) = bindings.as_array().filter(|l| !l.is_empty()) else {
                continue;
            };
            let action = if is_scene {
                if key == "OBSBasic.SelectScene" {
                    Some(HotkeyAction::SwitchScene(name.to_string()))
                } else if let Some(id) = key.strip_prefix("libobs.show_scene_item.") {
                    item_name(id).map(|source| HotkeyAction::ShowSource {
                        scene: name.to_string(),
                        source,
                    })
                } else if let Some(id) = key.strip_prefix("libobs.hide_scene_item.") {
                    item_name(id).map(|source| HotkeyAction::HideSource {
                        scene: name.to_string(),
                        source,
                    })
                } else {
                    None
                }
            } else {
                match key.as_str() {
                    "libobs.mute" => Some(HotkeyAction::Mute(name.to_string())),
                    "libobs.unmute" => Some(HotkeyAction::Unmute(name.to_string())),
                    "libobs.push-to-talk" => Some(HotkeyAction::PushToTalk(name.to_string())),
                    "libobs.push-to-mute" => Some(HotkeyAction::PushToMute(name.to_string())),
                    _ => None,
                }
            };
            match action {
                Some(action) => {
                    for b in list {
                        if let Some(combo) = combo_from_obs(b) {
                            let binding = Binding {
                                action: action.clone(),
                                combo,
                            };
                            if !out.contains(&binding) {
                                out.push(binding);
                            }
                        }
                    }
                }
                None => skipped.push(format!("{name}: {key}")),
            }
        }
    }
    if !skipped.is_empty() {
        notes.push(format!(
            "{} source hotkey{} OBS Next has no action for yet ({})",
            skipped.len(),
            if skipped.len() == 1 { "" } else { "s" },
            skipped
                .iter()
                .take(4)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
                + if skipped.len() > 4 { ", …" } else { "" }
        ));
    }
    out
}

/// Settings in the collection OBS Next can't use yet.
fn collection_notes(json: &Value, notes: &mut Vec<String>) {
    let mut balance = Vec::new();
    for src in json
        .get("sources")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        let name = src.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        let id = src.get("id").and_then(|v| v.as_str()).unwrap_or("");
        // (Filters on scenes and groups come over with them.)
        if id != "scene" && id != "group" {
            // (Sync offsets come over with the mixer channels.)
            let b = src.get("balance").and_then(|v| v.as_f64()).unwrap_or(0.5);
            if (b - 0.5).abs() > 1e-3 {
                balance.push(name.to_string());
            }
        }
    }
    let list = |v: &[String]| {
        v.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
            + if v.len() > 4 { ", …" } else { "" }
    };
    if !balance.is_empty() {
        notes.push(format!("Audio balance ({})", list(&balance)));
    }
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
    /// Shown after an import (kept when the dialog closes).
    report: Option<ImportReport>,
}

pub(crate) struct ImportReport {
    imported: Vec<String>,
    skipped: Vec<String>,
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// OBS frontend hotkeys (profile `[Hotkeys]`) → our actions; the OBS ids
/// with no action yet are returned for the report.
fn profile_hotkeys(raw: &[(String, Vec<Value>)]) -> (Vec<super::hotkeys::Binding>, Vec<String>) {
    use super::hotkeys::{Binding, HotkeyAction};
    let mut out = Vec::new();
    let mut skipped = Vec::new();
    for (id, bindings) in raw {
        let action = match id.as_str() {
            "OBSBasic.StartStreaming" => Some(HotkeyAction::StartStream),
            "OBSBasic.StopStreaming" => Some(HotkeyAction::StopStream),
            "OBSBasic.StartRecording" => Some(HotkeyAction::StartRecord),
            "OBSBasic.StopRecording" => Some(HotkeyAction::StopRecord),
            "OBSBasic.PauseRecording" => Some(HotkeyAction::PauseRecord),
            "OBSBasic.UnpauseRecording" => Some(HotkeyAction::UnpauseRecord),
            "OBSBasic.SplitFile" => Some(HotkeyAction::SplitRecord),
            "OBSBasic.StartReplayBuffer" => Some(HotkeyAction::StartReplay),
            "OBSBasic.StopReplayBuffer" => Some(HotkeyAction::StopReplay),
            "ReplayBuffer.Save" => Some(HotkeyAction::SaveReplay),
            "OBSBasic.EnablePreviewProgram"
            | "OBSBasic.DisablePreviewProgram"
            | "OBSBasic.TogglePreviewProgram" => Some(HotkeyAction::ToggleStudioMode),
            "OBSBasic.Transition" => Some(HotkeyAction::Transition),
            "OBSBasic.Screenshot" => Some(HotkeyAction::Screenshot),
            _ => None,
        };
        match action {
            Some(action) => {
                for b in bindings {
                    if let Some(combo) = crate::core::hotkeys::combo_from_obs(b) {
                        let binding = Binding {
                            action: action.clone(),
                            combo,
                        };
                        if !out.contains(&binding) {
                            out.push(binding);
                        }
                    }
                }
            }
            None => skipped.push(id.trim_start_matches("OBSBasic.").to_string()),
        }
    }
    (out, skipped)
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
        self.import_report_window(ctx);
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
        let mut report_skipped: Vec<String> = Vec::new();

        // The profile's resolution and frame rate first, so imported scenes
        // are laid out on the canvas they were made for.
        if let (true, Some(v)) = (want_outputs, profile.as_ref().and_then(|p| p.video())) {
            if self.is_streaming() || self.record_started.is_some() || self.replay_started.is_some()
            {
                self.notify(
                    "Stop streaming, recording and the replay buffer before importing video settings",
                );
            } else {
                match self.apply_video(v) {
                    Ok(()) => {
                        let v = crate::core::video::current();
                        let fps = crate::core::video::fps_label(v.fps_num, v.fps_den);
                        done.push(if (v.base_w, v.base_h) == (v.out_w, v.out_h) {
                            format!("video {}×{} @ {fps} fps", v.base_w, v.base_h)
                        } else {
                            format!(
                                "video {}×{} canvas → {}×{} output @ {fps} fps",
                                v.base_w, v.base_h, v.out_w, v.out_h
                            )
                        });
                    }
                    Err(e) => self.notify(format!("Video settings: {e}")),
                }
            }
        }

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
            // The scenes OBS had on Program / Preview, and Studio Mode.
            let find = |n: &Option<String>, scenes: &[Scene]| {
                n.as_ref()
                    .and_then(|n| scenes.iter().position(|s| &s.name == n))
            };
            let program = find(&summary.program, &self.compositor.scenes);
            let preview = find(&summary.preview, &self.compositor.scenes);
            if let Some(i) = program {
                self.compositor.set_program(i);
                self.last_program = Some(self.compositor.scenes[i].name.clone());
            }
            self.transition_from = None;
            self.preview_scene = preview.or(self.compositor.program_scene);
            self.selected_source = None;
            if let Some(on) = obs_config::studio_mode() {
                self.studio_mode = on;
            }
            done.push(format!("{} scenes", summary.scenes.len()));

            if let Some(t) = summary.transition {
                self.transition = t;
                done.push(match (&summary.obs_transition, t.kind) {
                    (Some(def), TransitionKind::Obs) => {
                        self.use_obs_transition(def.clone());
                        format!("\"{}\" transition (runs in the plugin host)", def.name)
                    }
                    (_, TransitionKind::Cut) => "Cut transition".to_string(),
                    _ => format!("Fade transition ({} ms)", t.duration_ms),
                });
            }
            let added = self.add_hotkeys(summary.hotkeys.iter().cloned());
            if added > 0 {
                done.push(format!("{added} scene/source hotkey{}", plural(added)));
            }
            report_skipped.extend(summary.not_imported.iter().cloned());
        }

        if let (true, Some(summary)) = (want_audio, &summary) {
            if !summary.audio.is_empty() {
                self.mixer.sources = summary
                    .audio
                    .iter()
                    .chain(&summary.plugin_audio)
                    .map(|a| {
                        let mut src = AudioSource::new(a.name.clone(), a.device.clone(), 0.0);
                        src.volume = a.volume.clamp(0.0, 1.0);
                        src.muted = a.muted;
                        src.monitor = a.monitor;
                        src.filters = obs_filters(&a.filters);
                        src.sync_ms = a.sync_ms;
                        src.tracks = a.tracks;
                        src.monitor_only = a.monitor_only;
                        src.balance = a.balance;
                        src.mono = a.mono;
                        src
                    })
                    .collect();
                self.mixer_dirty = true;
                let named = summary
                    .audio
                    .iter()
                    .filter(|a| matches!(a.device, AudioDevice::Input(_) | AudioDevice::Output(_)))
                    .count();
                done.push(format!(
                    "{} audio channel{}{}",
                    summary.audio.len(),
                    plural(summary.audio.len()),
                    if named > 0 {
                        format!(" ({named} on their own device)")
                    } else {
                        String::new()
                    }
                ));
                let monitored = summary
                    .audio
                    .iter()
                    .chain(&summary.plugin_audio)
                    .filter(|a| a.monitor)
                    .count();
                if monitored > 0 {
                    done.push(format!(
                        "monitoring on {monitored} channel{}",
                        plural(monitored)
                    ));
                }
                if !summary.plugin_audio.is_empty() {
                    done.push(format!(
                        "volume/mute of {} media & browser source{}",
                        summary.plugin_audio.len(),
                        plural(summary.plugin_audio.len())
                    ));
                }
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
                let details = self.apply_profile(p);
                done.push(format!("profile \"{}\"", p.name));
                done.extend(details);

                let (bindings, skipped) = profile_hotkeys(&p.hotkeys);
                let added = self.add_hotkeys(bindings.into_iter());
                if added > 0 {
                    done.push(format!("{added} stream/record hotkey{}", plural(added)));
                }
                if !skipped.is_empty() {
                    report_skipped.push(format!(
                        "Hotkeys OBS Next has no action for yet: {}",
                        skipped.join(", ")
                    ));
                }
                report_skipped.extend(p.not_imported.iter().cloned());
            }
        }

        self.autosave_scenes(true);
        self.save_settings_quietly();
        if done.is_empty() {
            self.notify("Nothing to import");
        } else {
            self.notify(format!("Imported {}", done.join(", ")));
            self.import.report = Some(ImportReport {
                imported: done,
                skipped: report_skipped,
            });
        }
    }

    /// Add hotkey bindings, skipping exact duplicates. Returns how many were new.
    fn add_hotkeys(&mut self, bindings: impl Iterator<Item = super::hotkeys::Binding>) -> usize {
        let mut added = 0;
        for b in bindings {
            if !self.hotkeys.bindings.contains(&b) {
                self.hotkeys.bindings.push(b);
                added += 1;
            }
        }
        added
    }

    /// What the last import brought over and what it couldn't.
    fn import_report_window(&mut self, ctx: &Context) {
        let Some(report) = &self.import.report else {
            return;
        };
        let mut open = true;
        let mut done = false;
        egui::Window::new(RichText::new("Import report").font(font_sb(16.0)))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .pivot(Align2::CENTER_CENTER)
            .default_pos(ctx.screen_rect().center())
            .show(ctx, |ui| {
                ui.set_width(560.0);
                let max = (ctx.screen_rect().height() - 200.0).max(160.0);
                egui::ScrollArea::vertical()
                    .max_height(max)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("BROUGHT OVER")
                                .font(font_sb(10.5))
                                .color(MUTED),
                        );
                        ui.add_space(4.0);
                        for line in &report.imported {
                            ui.horizontal(|ui| {
                                widgets::icon(ui, Icon::Check, 14.0, LIVE);
                                ui.label(RichText::new(line).color(TEXT));
                            });
                        }
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new("NOT BROUGHT OVER YET")
                                .font(font_sb(10.5))
                                .color(MUTED),
                        );
                        ui.add_space(4.0);
                        if report.skipped.is_empty() {
                            ui.label(
                                RichText::new("Nothing: everything came over.").color(TEXT_DIM),
                            );
                        }
                        for line in &report.skipped {
                            ui.label(RichText::new(format!("•  {line}")).color(TEXT_DIM));
                        }
                    });
                ui.add_space(12.0);
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), 40.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        if widgets::action_button(ui, None, None, "Done", Tone::Primary, 38.0)
                            .clicked()
                        {
                            done = true;
                        }
                    },
                );
            });
        if done || !open {
            self.import.report = None;
        }
    }

    /// Stream service + key, bitrate, encoder and recording folder → outputs.
    /// Bring an OBS profile's outputs over. Returns report lines for the
    /// recording, replay and reconnect settings that came with it.
    fn apply_profile(&mut self, p: &ProfileSettings) -> Vec<String> {
        let mut details = Vec::new();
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
            o.encoder.codec = codec.clone();
            o.encoder.mode = mode;
            if let Some(b) = p.video_bitrate {
                o.encoder.bitrate = b.max(o.encoder.bitrate);
            }

            // Format, file splitting, MP4 copies.
            if let Some(f) = p.rec_format {
                o.format = f;
                details.push(format!("recording format {}", f.label()));
            }
            if let Some((minutes, mb)) = p.split {
                o.split_minutes = minutes;
                o.split_mb = mb;
                if minutes > 0 {
                    details.push(format!("new recording file every {minutes} min"));
                } else if mb > 0 {
                    details.push(format!(
                        "new recording file at {mb} MB{}",
                        if o.encoder.obs_encoder().is_some() {
                            ""
                        } else {
                            " (with an OBS encoder; the built-in ones split by time)"
                        }
                    ));
                }
            }
            if let (Some(remux), crate::core::output::RecFormat::Mkv) = (p.auto_remux, o.format) {
                o.remux_mp4 = remux;
                if remux {
                    details.push("MP4 copy of each recording".into());
                }
            }
        }

        // Replay buffer: on in OBS → an enabled Replay Buffer output, saving
        // next to the recordings like OBS does.
        if let Some(secs) = p.replay_seconds {
            let idx = match self
                .outputs
                .iter()
                .position(|o| o.service == Service::ReplayBuffer)
            {
                Some(i) => i,
                None => {
                    self.outputs
                        .push(Output::for_service(Service::ReplayBuffer, 6000));
                    self.outputs.len() - 1
                }
            };
            let o = &mut self.outputs[idx];
            let range = crate::core::output::REPLAY_SECONDS;
            o.replay_seconds = secs.clamp(*range.start(), *range.end());
            o.enabled = true;
            if let Some(path) = &p.recording_path {
                o.sink = OutputSink::File { path: path.clone() };
            }
            o.encoder.codec = codec.clone();
            o.encoder.mode = mode;
            if let Some(b) = p.video_bitrate {
                o.encoder.bitrate = b.max(o.encoder.bitrate);
            }
            details.push(format!("replay buffer ({} s)", o.replay_seconds));
        }

        // Reconnecting (only what the profile sets; the rest keeps ours).
        let before = self.reconnect;
        if let Some(on) = p.reconnect {
            self.reconnect.enabled = on;
        }
        if let Some(d) = p.retry_delay_s {
            self.reconnect.first_wait_s = d.clamp(1, 30);
        }
        if let Some(n) = p.max_retries {
            self.reconnect.max_tries = n.clamp(1, 100);
        }
        if self.reconnect != before || p.reconnect.is_some() {
            details.push(if self.reconnect.enabled {
                format!(
                    "reconnect ({} tries, {} s apart)",
                    self.reconnect.max_tries, self.reconnect.first_wait_s
                )
            } else {
                "no reconnecting (as in OBS)".to_string()
            });
        }

        // Stream delay (on with its seconds, or off).
        if let Some(secs) = p.stream_delay {
            let before = self.stream_delay;
            self.stream_delay.enabled = secs > 0;
            if secs > 0 {
                self.stream_delay.seconds = secs;
            }
            crate::core::stream_delay::set_seconds(self.stream_delay.effective());
            if self.stream_delay != before || secs > 0 {
                details.push(if secs > 0 {
                    format!("stream delay ({secs} s)")
                } else {
                    "no stream delay (as in OBS)".to_string()
                });
            }
        }
        // Audio sample rate (streams and recordings).
        if let Some(rate) = p.sample_rate {
            if rate != self.sample_rate && !self.any_output_running() {
                self.set_sample_rate(rate);
                details.push(format!("audio at {:.1} kHz", rate as f32 / 1000.0));
            }
        }
        if p.manual_split {
            details.push(
                "manual file splitting (Split Recording: hotkey, or the button next to Pause)"
                    .into(),
            );
        }

        self.outputs_draft = self.outputs.clone();
        self.draft_dirty = false;
        self.save_settings_quietly();
        details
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
            if !summary.hotkeys.is_empty() {
                widgets::pill(
                    ui,
                    &format!("{} hotkeys", summary.hotkeys.len()),
                    TEXT_DIM,
                    SURFACE_HI,
                    None,
                );
            }
            if let Some(t) = summary.transition {
                widgets::pill(
                    ui,
                    &format!(
                        "{} {} ms",
                        match (t.kind, &summary.obs_transition) {
                            (TransitionKind::Obs, Some(d)) => d.name.as_str(),
                            (TransitionKind::Cut, _) => "Cut",
                            _ => "Fade",
                        },
                        t.duration_ms
                    ),
                    TEXT_DIM,
                    SURFACE_HI,
                    None,
                );
            }
            if !summary.not_imported.is_empty() {
                widgets::pill(
                    ui,
                    &format!("{} not supported yet", summary.not_imported.len()),
                    MUTED,
                    SURFACE_HI,
                    None,
                )
                .on_hover_text(summary.not_imported.join("\n"));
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
                if let Some(f) = p.rec_format {
                    let split = match p.split {
                        Some((m, _)) if m > 0 => format!(", new file every {m} min"),
                        Some((_, mb)) if mb > 0 => format!(", new file at {mb} MB"),
                        _ => String::new(),
                    };
                    row(ui, "Format", format!("{}{split}", f.label()));
                }
                if let Some(secs) = p.replay_seconds {
                    row(ui, "Replay buffer", format!("{secs} s"));
                }
                if !p.hotkeys.is_empty() {
                    row(ui, "Hotkeys", format!("{}", p.hotkeys.len()));
                }
                if let Some(v) = p.video() {
                    row(
                        ui,
                        "Video",
                        if (v.base_w, v.base_h) == (v.out_w, v.out_h) {
                            format!(
                                "{}×{} @ {} fps",
                                v.base_w,
                                v.base_h,
                                crate::core::video::fps_label(v.fps_num, v.fps_den)
                            )
                        } else {
                            format!(
                                "{}×{} → {}×{} @ {} fps",
                                v.base_w,
                                v.base_h,
                                v.out_w,
                                v.out_h,
                                crate::core::video::fps_label(v.fps_num, v.fps_den)
                            )
                        },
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

/// A source's (or scene's) OBS filter entries, as saved in the collection.
fn raw_filters(src: &Value) -> Vec<Value> {
    src.get("filters")
        .and_then(|f| f.as_array())
        .cloned()
        .unwrap_or_default()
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
    s.filters = obs_filters(&scene.filters);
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
        if source.kind.is_local() {
            let _ = source.start();
        }
        s.add_item(source);
        if let Some(last) = s.items.last_mut() {
            last.visible = it.visible;
            last.locked = it.locked;
            last.blend = it.blend;
            last.scale_filter = it.scale_filter;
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
