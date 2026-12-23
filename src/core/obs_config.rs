//! Read OBS Studio's own settings so moving to OBS Next is one click:
//! scene collections (`basic/scenes/*.json`) and profiles
//! (`basic/profiles/<name>/basic.ini`, `service.json`, `streamEncoder.json`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// `%APPDATA%\obs-studio` (or `~/.config/obs-studio`).
pub fn obs_config_dir() -> Option<PathBuf> {
    let dir = if let Some(ad) = std::env::var_os("APPDATA") {
        PathBuf::from(ad).join("obs-studio")
    } else if let Some(x) = std::env::var_os("XDG_CONFIG_HOME") {
        PathBuf::from(x).join("obs-studio")
    } else {
        PathBuf::from(std::env::var_os("HOME")?)
            .join(".config")
            .join("obs-studio")
    };
    dir.is_dir().then_some(dir)
}

/// Minimal INI reader: `[Section]` → key → value (OBS writes simple INIs).
pub fn read_ini(path: &Path) -> HashMap<String, HashMap<String, String>> {
    let mut out: HashMap<String, HashMap<String, String>> = HashMap::new();
    let Ok(text) = std::fs::read_to_string(path) else {
        return out;
    };
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.to_string();
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            out.entry(section.clone())
                .or_default()
                .insert(k.trim().to_string(), unescape(v.trim()));
        }
    }
    out
}

/// Qt-style ini values escape backslashes and may be quoted.
fn unescape(v: &str) -> String {
    let v = v
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(v);
    v.replace("\\\\", "\\")
}

fn ini_get<'a>(
    ini: &'a HashMap<String, HashMap<String, String>>,
    section: &str,
    key: &str,
) -> Option<&'a str> {
    ini.get(section)?
        .get(key)
        .map(|s| s.as_str())
        .filter(|s| !s.is_empty())
}

#[derive(Debug, Clone)]
pub struct CollectionEntry {
    pub name: String,
    pub path: PathBuf,
    pub current: bool,
}

#[derive(Debug, Clone)]
pub struct ProfileEntry {
    pub name: String,
    pub dir: PathBuf,
    pub current: bool,
}

/// The profile / collection OBS was last using (global.ini, or user.ini in OBS 31+).
fn current_names(dir: &Path) -> (Option<String>, Option<String>) {
    for file in ["user.ini", "global.ini"] {
        let ini = read_ini(&dir.join(file));
        let profile = ini_get(&ini, "Basic", "ProfileDir")
            .or_else(|| ini_get(&ini, "Basic", "Profile"))
            .map(String::from);
        let collection = ini_get(&ini, "Basic", "SceneCollectionFile")
            .or_else(|| ini_get(&ini, "Basic", "SceneCollection"))
            .map(String::from);
        if profile.is_some() || collection.is_some() {
            return (profile, collection);
        }
    }
    (None, None)
}

/// Scene collections and profiles found in OBS Studio's settings.
pub fn discover() -> (Vec<CollectionEntry>, Vec<ProfileEntry>) {
    let Some(dir) = obs_config_dir() else {
        return (Vec::new(), Vec::new());
    };
    let (cur_profile, cur_collection) = current_names(&dir);

    let mut collections = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir.join("basic").join("scenes")) {
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_string();
            // Display name lives inside the file.
            let name = std::fs::read_to_string(&path)
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .and_then(|v| v.get("name").and_then(|n| n.as_str()).map(String::from))
                .unwrap_or_else(|| stem.clone());
            let current = cur_collection
                .as_deref()
                .is_some_and(|c| c == stem || c == name);
            collections.push(CollectionEntry {
                name,
                path,
                current,
            });
        }
    }
    collections.sort_by(|a, b| b.current.cmp(&a.current).then(a.name.cmp(&b.name)));

    let mut profiles = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir.join("basic").join("profiles")) {
        for e in entries.flatten() {
            let path = e.path();
            if !path.is_dir() {
                continue;
            }
            let folder = e.file_name().to_string_lossy().into_owned();
            let ini = read_ini(&path.join("basic.ini"));
            let name = ini_get(&ini, "General", "Name")
                .unwrap_or(&folder)
                .to_string();
            let current = cur_profile
                .as_deref()
                .is_some_and(|p| p == folder || p == name);
            profiles.push(ProfileEntry {
                name,
                dir: path,
                current,
            });
        }
    }
    profiles.sort_by(|a, b| b.current.cmp(&a.current).then(a.name.cmp(&b.name)));
    (collections, profiles)
}

/// What a profile tells us about streaming and recording.
#[derive(Debug, Clone, Default)]
pub struct ProfileSettings {
    pub name: String,
    /// "Twitch", "YouTube - RTMPS", "Custom"…
    pub service: Option<String>,
    pub server: Option<String>,
    pub key: Option<String>,
    pub video_bitrate: Option<u32>,
    /// x264 / NVENC / AMF / QSV (our encoder names).
    pub encoder: Option<String>,
    pub recording_path: Option<String>,
    pub base_resolution: Option<(u32, u32)>,
    /// Output (scaled) resolution.
    pub output_resolution: Option<(u32, u32)>,
    /// Frame rate as (numerator, denominator).
    pub fps: Option<(u32, u32)>,
    /// Settings → Video → Downscale Filter (`ScaleType`).
    pub downscale: Option<super::video::ScaleFilter>,
    /// Advanced → Video: colour space and range.
    pub color_space: Option<super::video::ColorSpace>,
    pub color_range: Option<super::video::ColorRange>,
    /// Frontend hotkeys (`[Hotkeys]`): OBS action id (`OBSBasic.StartStreaming`…)
    /// → its bindings (`[{"key": "OBS_KEY_F9", "shift": true}, …]`).
    pub hotkeys: Vec<(String, Vec<serde_json::Value>)>,
    /// Recording file format (OBS's `RecFormat2`, mapped to ours).
    pub rec_format: Option<super::output::RecFormat>,
    /// Automatic file splitting: (every N minutes, at N MB); 0 = not that way.
    pub split: Option<(u32, u32)>,
    /// "Automatically remux to MP4".
    pub auto_remux: Option<bool>,
    /// Replay buffer on, keeping this many seconds.
    pub replay_seconds: Option<u32>,
    /// Stream reconnect: on/off, wait before retrying (s), tries. Only the
    /// keys the profile actually has.
    pub reconnect: Option<bool>,
    pub retry_delay_s: Option<u32>,
    pub max_retries: Option<u32>,
    /// Stream delay, seconds (Some(0): the profile has it off).
    pub stream_delay: Option<u32>,
    /// Audio sample rate (Hz) when the profile sets one we support.
    pub sample_rate: Option<u32>,
    /// Recording split "Manual" (split with the hotkey / button only).
    pub manual_split: bool,
    /// Profile settings OBS Next can't use yet, for the import report.
    pub not_imported: Vec<String>,
}

impl ProfileSettings {
    /// The profile's Settings → Video, if it has a canvas size.
    pub fn video(&self) -> Option<super::video::VideoSettings> {
        let (base_w, base_h) = self.base_resolution?;
        let (out_w, out_h) = self.output_resolution.unwrap_or((base_w, base_h));
        let (fps_num, fps_den) = self.fps.unwrap_or((30, 1));
        Some(
            super::video::VideoSettings {
                base_w,
                base_h,
                out_w,
                out_h,
                fps_num,
                fps_den,
                downscale: self.downscale.unwrap_or(super::video::ScaleFilter::Bicubic),
                color_space: self.color_space.unwrap_or_default(),
                color_range: self.color_range.unwrap_or_default(),
            }
            .sanitized(),
        )
    }
}

/// A `true`/`false` ini value (OBS writes them lowercase).
fn ini_bool(
    ini: &HashMap<String, HashMap<String, String>>,
    section: &str,
    key: &str,
) -> Option<bool> {
    match ini_get(ini, section, key)?.trim() {
        v if v.eq_ignore_ascii_case("true") || v == "1" => Some(true),
        v if v.eq_ignore_ascii_case("false") || v == "0" => Some(false),
        _ => None,
    }
}

/// OBS's recording format (`RecFormat2`) → ours, with a report note when
/// it doesn't come over exactly.
fn map_rec_format(f: &str) -> (super::output::RecFormat, Option<String>) {
    use super::output::RecFormat;
    match f.trim().to_ascii_lowercase().as_str() {
        "mkv" => (RecFormat::Mkv, None),
        "mp4" => (RecFormat::Mp4, None),
        "mov" => (RecFormat::Mov, None),
        // Hybrid MP4 is OBS's crash-safe MP4; fragmented MP4 is ours.
        "fragmented_mp4" | "hybrid_mp4" => (RecFormat::FragmentedMp4, None),
        "fragmented_mov" | "hybrid_mov" => (
            RecFormat::Mov,
            Some(format!(
                "Recording format \"{f}\": recording plain MOV (lost on a crash); \
                 pick Fragmented MP4 in Settings → Output to keep it crash-safe"
            )),
        ),
        other => (
            RecFormat::Mkv,
            Some(format!(
                "Recording format \"{other}\": recording MKV instead (OBS Next records MKV, MP4, fragmented MP4 or MOV)"
            )),
        ),
    }
}

/// OBS's frame rate settings: FPSType 0 = common value ("29.97"),
/// 1 = whole number, 2 = fraction.
fn read_fps(ini: &HashMap<String, HashMap<String, String>>) -> Option<(u32, u32)> {
    let num = |k: &str| ini_get(ini, "Video", k).and_then(|v| v.trim().parse::<u32>().ok());
    match ini_get(ini, "Video", "FPSType").unwrap_or("0").trim() {
        "1" => num("FPSInt").map(|n| (n, 1)),
        "2" => num("FPSNum")
            .zip(num("FPSDen"))
            .filter(|(n, d)| *n > 0 && *d > 0),
        _ => {
            let common = ini_get(ini, "Video", "FPSCommon").unwrap_or("30").trim();
            Some(match common {
                "23.976" => (24000, 1001),
                "29.97" => (30000, 1001),
                "59.94" => (60000, 1001),
                "119.88" => (120000, 1001),
                other => (other.parse::<f64>().ok()?.round() as u32, 1),
            })
        }
    }
}

fn map_encoder(obs_id: &str) -> String {
    let id = obs_id.to_lowercase();
    let vendor = if id.contains("nvenc") {
        "NVENC"
    } else if id.contains("amf") || id.contains("amd") {
        "AMF"
    } else if id.contains("qsv") || id.contains("quicksync") {
        "QSV"
    } else {
        return "x264".to_string();
    };
    // GPU HEVC encoders (e.g. "jim_hevc_nvenc", "h265_texture_amf").
    if id.contains("hevc") || id.contains("h265") {
        format!("{vendor} HEVC")
    } else {
        vendor.to_string()
    }
}

pub fn read_profile(entry: &ProfileEntry) -> ProfileSettings {
    let ini = read_ini(&entry.dir.join("basic.ini"));
    let advanced = ini_get(&ini, "Output", "Mode") == Some("Advanced");

    let mut p = ProfileSettings {
        name: entry.name.clone(),
        ..Default::default()
    };

    // Stream service (service.json).
    if let Some(svc) = std::fs::read_to_string(entry.dir.join("service.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
    {
        let ty = svc.get("type").and_then(|v| v.as_str()).unwrap_or_default();
        let settings = svc.get("settings");
        let get = |k: &str| {
            settings
                .and_then(|s| s.get(k))
                .and_then(|v| v.as_str())
                .map(String::from)
                .filter(|s| !s.is_empty())
        };
        p.service = if ty == "rtmp_custom" {
            Some("Custom".to_string())
        } else {
            get("service")
        };
        p.server = get("server").filter(|s| s != "auto");
        p.key = get("key");
    }

    if advanced {
        p.encoder = ini_get(&ini, "AdvOut", "Encoder").map(map_encoder);
        p.recording_path = ini_get(&ini, "AdvOut", "RecFilePath").map(String::from);
        p.video_bitrate = std::fs::read_to_string(entry.dir.join("streamEncoder.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| v.get("bitrate").and_then(|b| b.as_u64()))
            .map(|b| b as u32);
    } else {
        p.encoder = ini_get(&ini, "SimpleOutput", "StreamEncoder").map(map_encoder);
        p.recording_path = ini_get(&ini, "SimpleOutput", "FilePath").map(String::from);
        p.video_bitrate = ini_get(&ini, "SimpleOutput", "VBitrate").and_then(|v| v.parse().ok());
    }

    let cx = ini_get(&ini, "Video", "BaseCX").and_then(|v| v.parse().ok());
    let cy = ini_get(&ini, "Video", "BaseCY").and_then(|v| v.parse().ok());
    p.base_resolution = cx.zip(cy);
    let ox = ini_get(&ini, "Video", "OutputCX").and_then(|v| v.parse().ok());
    let oy = ini_get(&ini, "Video", "OutputCY").and_then(|v| v.parse().ok());
    p.output_resolution = ox.zip(oy);
    p.fps = read_fps(&ini);
    p.downscale = ini_get(&ini, "Video", "ScaleType").and_then(super::video::ScaleFilter::from_obs);
    // Advanced → Video. OBS Next encodes 8-bit 4:2:0 (NV12): other formats
    // and HDR (Rec. 2100) are reported.
    if let Some(cs) = ini_get(&ini, "Video", "ColorSpace") {
        p.color_space = super::video::ColorSpace::from_obs(cs);
        if p.color_space.is_none() {
            p.not_imported.push(format!(
                "Color space {} (HDR needs 10-bit video, which OBS Next doesn't do yet)",
                cs.trim()
            ));
        }
    }
    p.color_range =
        ini_get(&ini, "Video", "ColorRange").and_then(super::video::ColorRange::from_obs);
    if let Some(f) = ini_get(&ini, "Video", "ColorFormat") {
        let f = f.trim();
        if !matches!(f, "NV12" | "I420") {
            p.not_imported.push(format!(
                "Color format {f} (OBS Next encodes NV12, 8-bit 4:2:0)"
            ));
        }
    }

    if let Some(section) = ini.get("Hotkeys") {
        let mut keys: Vec<&String> = section.keys().collect();
        keys.sort();
        for key in keys {
            let bindings = parse_bindings(&section[key], "bindings");
            if !bindings.is_empty() {
                p.hotkeys.push((key.clone(), bindings));
            }
            // The replay buffer's "Save" hotkey is stored under its output.
            if key == "ReplayBuffer" {
                let save = parse_bindings(&section[key], "ReplayBuffer.Save");
                if !save.is_empty() {
                    p.hotkeys.push(("ReplayBuffer.Save".into(), save));
                }
            }
        }
    }

    // Recording: format, file splitting (Advanced mode only), MP4 copies.
    let out_section = if advanced { "AdvOut" } else { "SimpleOutput" };
    let rec_format = ini_get(&ini, out_section, "RecFormat2")
        .or_else(|| ini_get(&ini, out_section, "RecFormat"));
    if let Some(f) = rec_format {
        let (format, note) = map_rec_format(f);
        p.rec_format = Some(format);
        if let Some(note) = note {
            p.not_imported.push(note);
        }
    }
    if advanced && ini_bool(&ini, "AdvOut", "RecSplitFile") == Some(true) {
        let num = |k: &str| ini_get(&ini, "AdvOut", k).and_then(|v| v.trim().parse::<u32>().ok());
        let kind = ini_get(&ini, "AdvOut", "RecSplitFileType").unwrap_or("Time");
        if kind.eq_ignore_ascii_case("Time") {
            // Minutes (OBS multiplies by 60 for the output).
            p.split = Some((num("RecSplitFileTime").unwrap_or(15).clamp(1, 24 * 60), 0));
        } else if kind.eq_ignore_ascii_case("Size") {
            p.split = Some((
                0,
                num("RecSplitFileSize").unwrap_or(2048).clamp(10, 1_000_000),
            ));
        } else {
            p.manual_split = true;
        }
    }
    p.auto_remux = ini_bool(&ini, "Video", "AutoRemux");

    // Replay buffer (seconds; OBS's default is 20).
    if ini_bool(&ini, out_section, "RecRB") == Some(true) {
        let secs = ini_get(&ini, out_section, "RecRBTime")
            .and_then(|v| v.trim().parse::<u32>().ok())
            .unwrap_or(20);
        p.replay_seconds = Some(secs);
    }

    // Stream reconnecting.
    p.reconnect = ini_bool(&ini, "Output", "Reconnect");
    p.retry_delay_s = ini_get(&ini, "Output", "RetryDelay").and_then(|v| v.trim().parse().ok());
    p.max_retries = ini_get(&ini, "Output", "MaxRetries").and_then(|v| v.trim().parse().ok());

    // Audio sample rate: 44.1 or 48 kHz (what OBS offers).
    if let Some(rate) = ini_get(&ini, "Audio", "SampleRate") {
        match rate.trim().parse::<u32>() {
            Ok(r @ (44_100 | 48_000)) => p.sample_rate = Some(r),
            _ => p.not_imported.push(format!(
                "Audio sample rate {} Hz (OBS Next offers 44.1 and 48 kHz)",
                rate.trim()
            )),
        }
    }
    // Stream delay (OBS's default is 20 s when turned on).
    match ini_bool(&ini, "Output", "DelayEnable") {
        Some(true) => {
            let secs = ini_get(&ini, "Output", "DelaySec")
                .and_then(|v| v.trim().parse::<u32>().ok())
                .unwrap_or(20);
            p.stream_delay = Some(secs.clamp(1, super::stream_delay::MAX_SECONDS));
        }
        Some(false) => p.stream_delay = Some(0),
        None => {}
    }
    p
}

/// Bindings from a `[Hotkeys]` value: `{"<field>": [...]}` as JSON (field
/// "bindings" for frontend actions), which OBS may store with escaped
/// newlines and quotes.
fn parse_bindings(raw: &str, field: &str) -> Vec<serde_json::Value> {
    let parse = |t: &str| serde_json::from_str::<serde_json::Value>(t).ok();
    let value = parse(raw).or_else(|| parse(&raw.replace("\\n", "\n").replace("\\\"", "\"")));
    value
        .as_ref()
        .and_then(|v| v.get(field))
        .and_then(|b| b.as_array())
        .cloned()
        .unwrap_or_default()
}

/// Whether OBS Studio was in Studio Mode when it last closed
/// (`[BasicWindow] PreviewProgramMode` in user.ini, or global.ini before OBS 31).
pub fn studio_mode() -> Option<bool> {
    let dir = obs_config_dir()?;
    ["user.ini", "global.ini"].iter().find_map(|f| {
        let ini = read_ini(&dir.join(f));
        ini_get(&ini, "BasicWindow", "PreviewProgramMode").map(|v| v.eq_ignore_ascii_case("true"))
    })
}
