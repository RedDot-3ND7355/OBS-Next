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
    pub fps: Option<u32>,
}

fn map_encoder(obs_id: &str) -> String {
    let id = obs_id.to_lowercase();
    if id.contains("nvenc") {
        "NVENC"
    } else if id.contains("amf") || id.contains("amd") {
        "AMF"
    } else if id.contains("qsv") || id.contains("quicksync") {
        "QSV"
    } else {
        "x264"
    }
    .to_string()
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
    p.fps = ini_get(&ini, "Video", "FPSCommon").and_then(|v| v.parse().ok());
    p
}
