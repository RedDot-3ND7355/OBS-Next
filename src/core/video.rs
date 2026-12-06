//! Video settings: base (canvas) resolution, output (scaled) resolution and
//! frame rate, like OBS Studio's Settings → Video.
//!
//! Read everywhere through cheap atomics. They change only through
//! `Engine::set_video`, which stops the render thread first, so the
//! compositor's textures and these values always agree.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, Ordering};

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

/// The settings in effect.
pub fn current() -> VideoSettings {
    VideoSettings {
        base_w: BASE_W.load(Ordering::Relaxed),
        base_h: BASE_H.load(Ordering::Relaxed),
        out_w: OUT_W.load(Ordering::Relaxed),
        out_h: OUT_H.load(Ordering::Relaxed),
        fps_num: FPS_NUM.load(Ordering::Relaxed),
        fps_den: FPS_DEN.load(Ordering::Relaxed),
    }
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

/// Whole frames per second, rounded up (for APIs that only take integers).
pub fn fps_ceil() -> u32 {
    fps().ceil().max(1.0) as u32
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
        }
        .sanitized();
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
