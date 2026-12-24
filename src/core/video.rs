//! Video settings: base (canvas) resolution, output (scaled) resolution and
//! frame rate, like OBS Studio's Settings → Video.
//!
//! Read everywhere through cheap atomics. They change only through
//! `Engine::set_video`, which stops the render thread first, so the
//! compositor's textures and these values always agree.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};

/// How an image is resampled when its size changes: per scene item (OBS's
/// "Scale Filtering") and for the canvas going to the output resolution
/// (OBS's "Downscale Filter").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScaleFilter {
    /// Smooth and cheap (what a scene item uses unless set otherwise).
    #[default]
    Bilinear,
    /// Hard pixel edges (pixel art, retro games).
    Point,
    /// Sharper than bilinear, 16 samples.
    Bicubic,
    /// Sharpest, 36 samples.
    Lanczos,
    /// Averages every pixel it covers: best for strong downscaling.
    Area,
}

impl ScaleFilter {
    pub const ALL: [ScaleFilter; 5] = [
        ScaleFilter::Bilinear,
        ScaleFilter::Point,
        ScaleFilter::Bicubic,
        ScaleFilter::Lanczos,
        ScaleFilter::Area,
    ];

    /// The output downscale choices (OBS offers no point there).
    pub const DOWNSCALE: [ScaleFilter; 4] = [
        ScaleFilter::Bilinear,
        ScaleFilter::Area,
        ScaleFilter::Bicubic,
        ScaleFilter::Lanczos,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ScaleFilter::Bilinear => "Bilinear",
            ScaleFilter::Point => "Point",
            ScaleFilter::Bicubic => "Bicubic",
            ScaleFilter::Lanczos => "Lanczos",
            ScaleFilter::Area => "Area",
        }
    }

    /// The compositor shader's code for it.
    pub fn code(self) -> u32 {
        match self {
            ScaleFilter::Bilinear => 0,
            ScaleFilter::Point => 1,
            ScaleFilter::Bicubic => 2,
            ScaleFilter::Lanczos => 3,
            ScaleFilter::Area => 4,
        }
    }

    fn from_code(c: u8) -> Self {
        Self::ALL
            .into_iter()
            .find(|f| f.code() == c as u32)
            .unwrap_or_default()
    }

    /// OBS's names: a scene item's `scale_filter` ("disable" = ours by
    /// default), profiles' `ScaleType`.
    pub fn from_obs(s: &str) -> Option<Self> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "point" => ScaleFilter::Point,
            "bilinear" | "disable" => ScaleFilter::Bilinear,
            "bicubic" => ScaleFilter::Bicubic,
            "lanczos" => ScaleFilter::Lanczos,
            "area" => ScaleFilter::Area,
            _ => return None,
        })
    }

    /// libobs's `enum obs_scale_type`.
    pub fn obs_scale_type(self) -> i32 {
        match self {
            ScaleFilter::Point => 1,
            ScaleFilter::Bicubic => 2,
            ScaleFilter::Bilinear => 3,
            ScaleFilter::Lanczos => 4,
            ScaleFilter::Area => 5,
        }
    }
}

/// The YCbCr colour space encoders get (OBS's Advanced → Video → Color
/// Space). HDR spaces (Rec. 2100) need a 10-bit pipeline OBS Next doesn't
/// have yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ColorSpace {
    /// HD video (what nearly everything expects).
    #[default]
    Rec709,
    /// SD video (older players, some capture workflows).
    Rec601,
    /// Rec. 709 colours with the sRGB curve (OBS's "sRGB").
    Srgb,
}

impl ColorSpace {
    pub const ALL: [ColorSpace; 3] = [ColorSpace::Rec709, ColorSpace::Rec601, ColorSpace::Srgb];

    pub fn label(self) -> &'static str {
        match self {
            ColorSpace::Rec709 => "Rec. 709",
            ColorSpace::Rec601 => "Rec. 601",
            ColorSpace::Srgb => "sRGB",
        }
    }

    /// Luma weights of red and blue (Kr, Kb).
    pub fn kr_kb(self) -> (f32, f32) {
        match self {
            ColorSpace::Rec601 => (0.299, 0.114),
            ColorSpace::Rec709 | ColorSpace::Srgb => (0.2126, 0.0722),
        }
    }

    /// FFmpeg's names: (matrix, primaries, transfer).
    pub fn ffmpeg_tags(self) -> (&'static str, &'static str, &'static str) {
        match self {
            ColorSpace::Rec709 => ("bt709", "bt709", "bt709"),
            ColorSpace::Rec601 => ("smpte170m", "smpte170m", "smpte170m"),
            ColorSpace::Srgb => ("bt709", "bt709", "iec61966-2-1"),
        }
    }

    /// H.264 / HEVC VUI codes: (matrix, primaries, transfer).
    pub fn vui_codes(self) -> (u8, u8, u8) {
        match self {
            ColorSpace::Rec709 => (1, 1, 1),
            ColorSpace::Rec601 => (6, 6, 6),
            // sRGB: BT.709 primaries and matrix, IEC 61966-2-1 transfer.
            ColorSpace::Srgb => (1, 1, 13),
        }
    }

    /// libobs's `enum video_colorspace`.
    pub fn obs_value(self) -> i32 {
        match self {
            ColorSpace::Rec601 => 1,
            ColorSpace::Rec709 => 2,
            ColorSpace::Srgb => 3,
        }
    }

    /// OBS profiles' `ColorSpace` ("709", "601", "sRGB", "2100PQ"…);
    /// `None` for what OBS Next can't do.
    pub fn from_obs(s: &str) -> Option<Self> {
        match s.trim() {
            "709" => Some(ColorSpace::Rec709),
            "601" => Some(ColorSpace::Rec601),
            "sRGB" | "srgb" => Some(ColorSpace::Srgb),
            _ => None,
        }
    }

    fn code(self) -> u8 {
        match self {
            ColorSpace::Rec709 => 0,
            ColorSpace::Rec601 => 1,
            ColorSpace::Srgb => 2,
        }
    }

    fn from_code(c: u8) -> Self {
        Self::ALL
            .into_iter()
            .find(|s| s.code() == c)
            .unwrap_or_default()
    }
}

/// Limited (16–235, what video uses) or full (0–255) range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ColorRange {
    #[default]
    Limited,
    Full,
}

impl ColorRange {
    pub const ALL: [ColorRange; 2] = [ColorRange::Limited, ColorRange::Full];

    pub fn label(self) -> &'static str {
        match self {
            ColorRange::Limited => "Limited",
            ColorRange::Full => "Full",
        }
    }

    pub fn is_full(self) -> bool {
        self == ColorRange::Full
    }

    /// FFmpeg's `-color_range`.
    pub fn ffmpeg(self) -> &'static str {
        match self {
            ColorRange::Limited => "tv",
            ColorRange::Full => "pc",
        }
    }

    /// libobs's `enum video_range_type`.
    pub fn obs_value(self) -> i32 {
        match self {
            ColorRange::Limited => 1,
            ColorRange::Full => 2,
        }
    }

    /// OBS profiles' `ColorRange` ("Partial" / "Full").
    pub fn from_obs(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "partial" => Some(ColorRange::Limited),
            "full" => Some(ColorRange::Full),
            _ => None,
        }
    }
}

fn default_downscale() -> ScaleFilter {
    // OBS Studio's default.
    ScaleFilter::Bicubic
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoSettings {
    /// Canvas the scenes are composed on.
    pub base_w: u32,
    pub base_h: u32,
    /// What outputs (stream, recording, virtual camera) receive.
    pub out_w: u32,
    pub out_h: u32,
    /// Frame rate as a fraction (30000/1001 = 29.97).
    pub fps_num: u32,
    pub fps_den: u32,
    /// How the canvas is scaled to the output resolution.
    #[serde(default = "default_downscale")]
    pub downscale: ScaleFilter,
    /// What encoders get: colour space and range.
    #[serde(default)]
    pub color_space: ColorSpace,
    #[serde(default)]
    pub color_range: ColorRange,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            base_w: 1920,
            base_h: 1080,
            out_w: 1920,
            out_h: 1080,
            fps_num: 30,
            fps_den: 1,
            downscale: default_downscale(),
            color_space: ColorSpace::Rec709,
            color_range: ColorRange::Limited,
        }
    }
}

impl VideoSettings {
    /// Keep values encoders and the GPU accept: even sizes (4:2:0 video)
    /// between 64 and 8192, output no larger than the canvas, a sane rate.
    pub fn sanitized(mut self) -> Self {
        let even = |v: u32| (v.clamp(64, 8192)) & !1;
        self.base_w = even(self.base_w);
        self.base_h = even(self.base_h);
        self.out_w = even(self.out_w).min(self.base_w);
        self.out_h = even(self.out_h).min(self.base_h);
        if self.downscale == ScaleFilter::Point {
            self.downscale = ScaleFilter::Bilinear;
        }
        if self.fps_num == 0 || self.fps_den == 0 {
            self.fps_num = 30;
            self.fps_den = 1;
        }
        let fps = self.fps();
        if !(1.0..=240.0).contains(&fps) {
            self.fps_num = 30;
            self.fps_den = 1;
        }
        self
    }

    pub fn fps(&self) -> f64 {
        self.fps_num as f64 / self.fps_den.max(1) as f64
    }

    /// "1080p30", "1440p59.94", "1920×1200 @ 60"…
    pub fn label(&self) -> String {
        let fps = fps_label(self.fps_num, self.fps_den);
        let (w, h) = (self.out_w, self.out_h);
        if w * 9 == h * 16 {
            format!("{h}p{fps}")
        } else {
            format!("{w}×{h} @ {fps}")
        }
    }
}

/// "30", "29.97", "59.94"…
pub fn fps_label(num: u32, den: u32) -> String {
    let fps = num as f64 / den.max(1) as f64;
    if (fps - fps.round()).abs() < 1e-6 {
        format!("{}", fps.round() as u32)
    } else {
        format!("{:.2}", fps)
    }
}

/// Common frame rates offered in Settings → Video: (label, num, den).
pub const COMMON_FPS: &[(&str, u32, u32)] = &[
    ("24", 24, 1),
    ("25", 25, 1),
    ("29.97", 30000, 1001),
    ("30", 30, 1),
    ("48", 48, 1),
    ("50", 50, 1),
    ("59.94", 60000, 1001),
    ("60", 60, 1),
    ("120", 120, 1),
    ("144", 144, 1),
];

/// Common resolutions offered for base and output (w, h).
pub const COMMON_RESOLUTIONS: &[(u32, u32)] = &[
    (3840, 2160),
    (2560, 1440),
    (1920, 1080),
    (1600, 900),
    (1280, 720),
    (1080, 1920),
    (2560, 1080),
    (3440, 1440),
    (1920, 1200),
    (1080, 1080),
];

static BASE_W: AtomicU32 = AtomicU32::new(1920);
static BASE_H: AtomicU32 = AtomicU32::new(1080);
static OUT_W: AtomicU32 = AtomicU32::new(1920);
static OUT_H: AtomicU32 = AtomicU32::new(1080);
static FPS_NUM: AtomicU32 = AtomicU32::new(30);
static FPS_DEN: AtomicU32 = AtomicU32::new(1);
static DOWNSCALE: AtomicU8 = AtomicU8::new(2); // bicubic
static COLOR_SPACE: AtomicU8 = AtomicU8::new(0); // Rec. 709
static FULL_RANGE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The settings in effect.
pub fn current() -> VideoSettings {
    VideoSettings {
        base_w: BASE_W.load(Ordering::Relaxed),
        base_h: BASE_H.load(Ordering::Relaxed),
        out_w: OUT_W.load(Ordering::Relaxed),
        out_h: OUT_H.load(Ordering::Relaxed),
        fps_num: FPS_NUM.load(Ordering::Relaxed),
        fps_den: FPS_DEN.load(Ordering::Relaxed),
        downscale: downscale(),
        color_space: color_space(),
        color_range: color_range(),
    }
}

/// The colour space encoders get.
pub fn color_space() -> ColorSpace {
    ColorSpace::from_code(COLOR_SPACE.load(Ordering::Relaxed))
}

/// The colour range encoders get.
pub fn color_range() -> ColorRange {
    if FULL_RANGE.load(Ordering::Relaxed) {
        ColorRange::Full
    } else {
        ColorRange::Limited
    }
}

/// How the canvas is scaled to the output resolution.
pub fn downscale() -> ScaleFilter {
    ScaleFilter::from_code(DOWNSCALE.load(Ordering::Relaxed))
}

/// Canvas size in pixels.
pub fn canvas() -> (u32, u32) {
    (
        BASE_W.load(Ordering::Relaxed),
        BASE_H.load(Ordering::Relaxed),
    )
}

/// Canvas size as floats (for layout math).
pub fn canvas_f() -> (f32, f32) {
    let (w, h) = canvas();
    (w as f32, h as f32)
}

/// Output size in pixels.
pub fn output() -> (u32, u32) {
    (OUT_W.load(Ordering::Relaxed), OUT_H.load(Ordering::Relaxed))
}

/// Frame rate as (num, den).
pub fn fps_frac() -> (u32, u32) {
    (
        FPS_NUM.load(Ordering::Relaxed),
        FPS_DEN.load(Ordering::Relaxed).max(1),
    )
}

pub fn fps() -> f64 {
    let (n, d) = fps_frac();
    n as f64 / d as f64
}

/// Apply new settings. Only `Engine::set_video` (render thread stopped)
/// and startup (before the engine exists) may call this.
pub(crate) fn store(v: VideoSettings) {
    let v = v.sanitized();
    BASE_W.store(v.base_w, Ordering::Relaxed);
    BASE_H.store(v.base_h, Ordering::Relaxed);
    OUT_W.store(v.out_w, Ordering::Relaxed);
    OUT_H.store(v.out_h, Ordering::Relaxed);
    FPS_NUM.store(v.fps_num, Ordering::Relaxed);
    FPS_DEN.store(v.fps_den, Ordering::Relaxed);
    DOWNSCALE.store(v.downscale.code() as u8, Ordering::Relaxed);
    COLOR_SPACE.store(v.color_space.code(), Ordering::Relaxed);
    FULL_RANGE.store(v.color_range.is_full(), Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_and_labels() {
        let v = VideoSettings {
            base_w: 2561,
            base_h: 1441,
            out_w: 4000,
            out_h: 3000,
            fps_num: 60000,
            fps_den: 1001,
            downscale: ScaleFilter::Point,
            color_space: ColorSpace::Rec601,
            color_range: ColorRange::Full,
        }
        .sanitized();
        assert_eq!(v.downscale, ScaleFilter::Bilinear);
        assert_eq!((v.base_w, v.base_h), (2560, 1440));
        assert_eq!((v.out_w, v.out_h), (2560, 1440));
        assert_eq!(v.label(), "1440p59.94");
        let d = VideoSettings::default();
        assert_eq!(d.label(), "1080p30");
        let bad = VideoSettings { fps_num: 0, ..d }.sanitized();
        assert_eq!(bad.fps_num, 30);
        assert_eq!(fps_label(30000, 1001), "29.97");
    }
}

/// What raw NV12 frames are, as FFmpeg input options (before `-i`). Newer
/// FFmpeg takes the colour description from the frames, so primaries and
/// transfer have to be given here too: output-side `-color_primaries` /
/// `-color_trc` alone left them "unknown" in x264 files.
pub fn ffmpeg_input_color_args() -> Vec<String> {
    let (matrix, primaries, trc) = color_space().ffmpeg_tags();
    [
        "-color_range",
        color_range().ffmpeg(),
        "-colorspace",
        matrix,
        "-color_primaries",
        primaries,
        "-color_trc",
        trc,
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

/// Bitstream filter that writes Settings → Video's colour description into
/// a hardware encoder's H.264 stream (FFmpeg only copies it, and the Media
/// Foundation encoder tags BT.709 whatever it's told). Filler units (its CBR
/// padding) go first: `h264_metadata` can't parse them and would reject
/// every packet. None for HEVC: `hevc_metadata` can't read AMD's SPS and
/// fails the whole recording, so HEVC keeps the encoder's own tags.
pub fn vui_bsf(hevc: bool) -> Option<String> {
    if hevc {
        return None;
    }
    let (m, p, t) = color_space().vui_codes();
    let full = u8::from(color_range() == ColorRange::Full);
    Some(format!(
        "filter_units=remove_types=12,h264_metadata=video_full_range_flag={full}:colour_primaries={p}:transfer_characteristics={t}:matrix_coefficients={m}"
    ))
}
