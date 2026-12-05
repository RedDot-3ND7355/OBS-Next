//! Filters for OBS Next's own sources (display capture), run on the GPU in
//! the compositor's single draw per source: no extra passes, no copies.
//!
//! They use OBS Studio's filter ids and settings keys, so filters on
//! display captures imported from OBS apply as-is, and the Properties window
//! edits them with the same generated UI as plugin settings.

use super::capture::ObsFilter;
use crate::plugin_protocol::{ListItem, Prop, PropKind};
use serde_json::{json, Map, Value};

/// (OBS filter id, display name).
pub const NATIVE_FILTERS: &[(&str, &str)] = &[
    ("color_filter_v2", "Color Correction"),
    ("chroma_key_filter_v2", "Chroma Key"),
    ("color_key_filter_v2", "Color Key"),
    ("crop_filter", "Crop/Pad"),
    ("sharpness_filter_v2", "Sharpen"),
    ("scroll_filter", "Scroll"),
];

pub fn is_native(type_id: &str) -> bool {
    NATIVE_FILTERS.iter().any(|(id, _)| *id == type_id)
        // Older OBS versions of the same filters.
        || matches!(type_id, "color_filter" | "chroma_key_filter" | "color_key_filter" | "sharpness_filter")
}

fn prop(name: &str, label: &str, kind: PropKind) -> Prop {
    Prop {
        name: name.into(),
        label: label.into(),
        tooltip: String::new(),
        visible: true,
        enabled: true,
        kind,
    }
}

fn float(name: &str, label: &str, min: f64, max: f64, step: f64) -> Prop {
    prop(
        name,
        label,
        PropKind::Float {
            min,
            max,
            step,
            slider: true,
            suffix: String::new(),
        },
    )
}

fn int(name: &str, label: &str, min: i64, max: i64, suffix: &str) -> Prop {
    prop(
        name,
        label,
        PropKind::Int {
            min,
            max,
            step: 1,
            slider: true,
            suffix: suffix.into(),
        },
    )
}

fn key_color_list() -> Prop {
    let item = |label: &str, v: &str| ListItem {
        label: label.into(),
        value: json!(v),
        disabled: false,
    };
    prop(
        "key_color_type",
        "Key color type",
        PropKind::List {
            editable: false,
            format: 3,
            items: vec![
                item("Green", "green"),
                item("Blue", "blue"),
                item("Magenta", "magenta"),
                item("Custom", "custom"),
            ],
        },
    )
}

fn base_id(type_id: &str) -> &str {
    match type_id {
        "color_filter" => "color_filter_v2",
        "chroma_key_filter" => "chroma_key_filter_v2",
        "color_key_filter" => "color_key_filter_v2",
        "sharpness_filter" => "sharpness_filter_v2",
        other => other,
    }
}

/// Settings UI for a native filter (current values decide visibility).
pub fn props(type_id: &str, settings: &Map<String, Value>) -> Vec<Prop> {
    let custom = settings.get("key_color_type").and_then(|v| v.as_str()) == Some("custom");
    let mut key_color = prop("key_color", "Key color", PropKind::Color { alpha: false });
    key_color.visible = custom;
    match base_id(type_id) {
        "color_filter_v2" => vec![
            float("gamma", "Gamma", -3.0, 3.0, 0.01),
            float("contrast", "Contrast", -4.0, 4.0, 0.01),
            float("brightness", "Brightness", -1.0, 1.0, 0.0001),
            float("saturation", "Saturation", -1.0, 5.0, 0.01),
            float("hue_shift", "Hue shift", -180.0, 180.0, 0.01),
            float("opacity", "Opacity", 0.0, 1.0, 0.0001),
            prop(
                "color_multiply",
                "Color multiply",
                PropKind::Color { alpha: false },
            ),
            prop("color_add", "Color add", PropKind::Color { alpha: false }),
        ],
        "chroma_key_filter_v2" => vec![
            key_color_list(),
            key_color,
            int("similarity", "Similarity", 1, 1000, ""),
            int("smoothness", "Smoothness", 1, 1000, ""),
            int("spill", "Key color spill reduction", 1, 1000, ""),
            float("opacity", "Opacity", 0.0, 1.0, 0.0001),
            float("contrast", "Contrast", -4.0, 4.0, 0.01),
            float("brightness", "Brightness", -1.0, 1.0, 0.0001),
            float("gamma", "Gamma", -1.0, 1.0, 0.01),
        ],
        "color_key_filter_v2" => vec![
            key_color_list(),
            key_color,
            int("similarity", "Similarity", 1, 1000, ""),
            int("smoothness", "Smoothness", 1, 1000, ""),
            float("opacity", "Opacity", 0.0, 1.0, 0.0001),
            float("contrast", "Contrast", -4.0, 4.0, 0.01),
            float("brightness", "Brightness", -1.0, 1.0, 0.0001),
            float("gamma", "Gamma", -1.0, 1.0, 0.01),
        ],
        "crop_filter" => vec![
            int("left", "Left", 0, 8192, " px"),
            int("top", "Top", 0, 8192, " px"),
            int("right", "Right", 0, 8192, " px"),
            int("bottom", "Bottom", 0, 8192, " px"),
        ],
        "sharpness_filter_v2" => vec![float("sharpness", "Sharpness", 0.0, 1.0, 0.0001)],
        "scroll_filter" => vec![
            float("speed_x", "Horizontal speed", -500.0, 500.0, 0.1),
            float("speed_y", "Vertical speed", -500.0, 500.0, 0.1),
        ],
        _ => Vec::new(),
    }
}

/// OBS defaults, merged under `settings`.
pub fn with_defaults(type_id: &str, settings: &Value) -> Map<String, Value> {
    let defaults = match base_id(type_id) {
        "color_filter_v2" => json!({
            "gamma": 0.0, "contrast": 0.0, "brightness": 0.0, "saturation": 0.0,
            "hue_shift": 0.0, "opacity": 1.0,
            "color_multiply": 0xFFFF_FFFFu32, "color_add": 0
        }),
        "chroma_key_filter_v2" => json!({
            "key_color_type": "green", "key_color": 0xFF00_FF00u32,
            "similarity": 400, "smoothness": 80, "spill": 100,
            "opacity": 1.0, "contrast": 0.0, "brightness": 0.0, "gamma": 0.0
        }),
        "color_key_filter_v2" => json!({
            "key_color_type": "green", "key_color": 0xFF00_FF00u32,
            "similarity": 80, "smoothness": 50,
            "opacity": 1.0, "contrast": 0.0, "brightness": 0.0, "gamma": 0.0
        }),
        "crop_filter" => json!({ "left": 0, "top": 0, "right": 0, "bottom": 0 }),
        "sharpness_filter_v2" => json!({ "sharpness": 0.08 }),
        "scroll_filter" => json!({ "speed_x": 0.0, "speed_y": 0.0 }),
        _ => json!({}),
    };
    let mut out = defaults.as_object().cloned().unwrap_or_default();
    if let Some(s) = settings.as_object() {
        for (k, v) in s {
            out.insert(k.clone(), v.clone());
        }
    }
    // Old filters stored opacity as 0..100.
    if !type_id.ends_with("_v2") && type_id != "crop_filter" && type_id != "scroll_filter" {
        if let Some(o) = out.get("opacity").and_then(|v| v.as_f64()) {
            if o > 1.0 {
                out.insert("opacity".into(), json!(o / 100.0));
            }
        }
    }
    out
}

/// Everything the composite shader needs for one source (all filters folded
/// into one set of parameters, applied in OBS's usual order).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilterParams {
    /// Extra crop from Crop/Pad filters: left, top, right, bottom.
    pub crop: [u32; 4],
    /// Color stage enabled (any of the below differ from identity).
    pub color: bool,
    pub gamma: f32,
    pub contrast: f32,
    pub brightness: f32,
    pub saturation: f32,
    /// Radians.
    pub hue: f32,
    pub opacity: f32,
    pub multiply: [f32; 3],
    pub add: [f32; 3],
    /// 0 none, 1 chroma key, 2 color key.
    pub key_mode: u32,
    pub key_color: [f32; 3],
    pub similarity: f32,
    pub smoothness: f32,
    pub spill: f32,
    pub sharpness: f32,
    /// Scroll offset in source pixels (wraps).
    pub scroll: [f32; 2],
}

impl Default for FilterParams {
    fn default() -> Self {
        Self {
            crop: [0; 4],
            color: false,
            gamma: 1.0,
            contrast: 1.0,
            brightness: 0.0,
            saturation: 1.0,
            hue: 0.0,
            opacity: 1.0,
            multiply: [1.0; 3],
            add: [0.0; 3],
            key_mode: 0,
            key_color: [0.0, 1.0, 0.0],
            similarity: 0.4,
            smoothness: 0.08,
            spill: 0.1,
            sharpness: 0.0,
            scroll: [0.0; 2],
        }
    }
}

fn rgb(v: i64) -> [f32; 3] {
    let v = v as u32;
    [
        (v & 0xFF) as f32 / 255.0,
        ((v >> 8) & 0xFF) as f32 / 255.0,
        ((v >> 16) & 0xFF) as f32 / 255.0,
    ]
}

/// OBS's gamma mapping: slider -3..3 → exponent.
fn gamma_exp(g: f64) -> f32 {
    (if g < 0.0 { -g + 1.0 } else { 1.0 / (g + 1.0) }) as f32
}

/// Fold the enabled native filters of a source; `time` drives Scroll.
pub fn params(filters: &[ObsFilter], time: f32) -> FilterParams {
    let mut p = FilterParams::default();
    for f in filters
        .iter()
        .filter(|f| f.enabled && is_native(&f.type_id))
    {
        let s = with_defaults(&f.type_id, &f.settings);
        let num = |k: &str| s.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0);
        let key_color = || -> [f32; 3] {
            match s
                .get("key_color_type")
                .and_then(|v| v.as_str())
                .unwrap_or("green")
            {
                "blue" => [0.0, 0.0, 1.0],
                "magenta" => [1.0, 0.0, 1.0],
                "custom" => rgb(num("key_color") as i64),
                _ => [0.0, 1.0, 0.0],
            }
        };
        match base_id(&f.type_id) {
            "color_filter_v2" => {
                p.color = true;
                p.gamma *= gamma_exp(num("gamma"));
                p.contrast *= (num("contrast") + 1.0) as f32;
                p.brightness += num("brightness") as f32;
                p.saturation *= (num("saturation") + 1.0) as f32;
                p.hue += (num("hue_shift") as f32).to_radians();
                p.opacity *= num("opacity").clamp(0.0, 1.0) as f32;
                let m = rgb(num("color_multiply") as i64);
                let a = rgb(num("color_add") as i64);
                for k in 0..3 {
                    p.multiply[k] *= m[k];
                    p.add[k] += a[k];
                }
            }
            id @ ("chroma_key_filter_v2" | "color_key_filter_v2") => {
                p.key_mode = if id.starts_with("chroma") { 1 } else { 2 };
                p.key_color = key_color();
                p.similarity = num("similarity") as f32 / 1000.0;
                p.smoothness = (num("smoothness") as f32 / 1000.0).max(0.001);
                p.spill = (num("spill") as f32 / 1000.0).max(0.001);
                // Their own small color stage.
                p.color = true;
                p.opacity *= num("opacity").clamp(0.0, 1.0) as f32;
                p.contrast *= (num("contrast") + 1.0) as f32;
                p.brightness += num("brightness") as f32;
                p.gamma *= gamma_exp(num("gamma"));
            }
            "crop_filter" => {
                for (k, key) in ["left", "top", "right", "bottom"].iter().enumerate() {
                    p.crop[k] += num(key).max(0.0) as u32;
                }
            }
            "sharpness_filter_v2" => p.sharpness += num("sharpness") as f32,
            "scroll_filter" => {
                p.scroll[0] += num("speed_x") as f32 * time;
                p.scroll[1] += num("speed_y") as f32 * time;
            }
            _ => {}
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter(id: &str, settings: Value) -> ObsFilter {
        ObsFilter::new(id, id, settings, true)
    }

    #[test]
    fn identity_without_filters() {
        assert_eq!(params(&[], 1.0), FilterParams::default());
    }

    #[test]
    fn folds_obs_settings() {
        let p = params(
            &[
                filter(
                    "color_filter_v2",
                    json!({ "gamma": 1.0, "saturation": -1.0, "opacity": 0.5 }),
                ),
                filter("crop_filter", json!({ "left": 10, "bottom": 20 })),
                filter(
                    "chroma_key_filter_v2",
                    json!({ "key_color_type": "blue", "similarity": 300 }),
                ),
            ],
            0.0,
        );
        assert!(p.color);
        assert!((p.gamma - 0.5).abs() < 1e-6);
        assert_eq!(p.saturation, 0.0);
        assert_eq!(p.opacity, 0.5);
        assert_eq!(p.crop, [10, 0, 0, 20]);
        assert_eq!(p.key_mode, 1);
        assert_eq!(p.key_color, [0.0, 0.0, 1.0]);
        assert!((p.similarity - 0.3).abs() < 1e-6);
    }
}
