//! Input Overlay: a source OBS Next draws itself, showing the keyboard, mouse
//! and controller as they're pressed.
//!
//! Browser input overlays only see the controller while their process has
//! focus (Chromium reads pads through Windows.Gaming.Input), so they freeze
//! as soon as a game is in front. Input comes from `global_input` (Raw Input
//! + XInput, whatever window is focused), shared with the web overlays OBS
//! Next serves.
//!
//! Only the keys in the chosen layout are shown, so typing in chat or a
//! password box never shows up as letters on stream.

use super::capture::CapturedFrame;
use super::global_input::{self, std_pad, Pad};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the overlay shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum OverlayLayout {
    /// Left-hand gaming keys (1–5, Q–T, A–G, Z–V, Shift, Ctrl, Alt, Space)
    /// and a mouse.
    #[default]
    KeyboardMouse,
    /// W A S D, Shift, Ctrl, Space and the mouse buttons.
    Wasd,
    /// Mouse buttons and wheel click only.
    Mouse,
    /// Xbox-style controller.
    Xbox,
    /// PlayStation-style controller.
    PlayStation,
}

impl OverlayLayout {
    pub const ALL: [OverlayLayout; 5] = [
        OverlayLayout::KeyboardMouse,
        OverlayLayout::Wasd,
        OverlayLayout::Mouse,
        OverlayLayout::Xbox,
        OverlayLayout::PlayStation,
    ];

    pub fn label(self) -> &'static str {
        match self {
            OverlayLayout::KeyboardMouse => "Keyboard + mouse",
            OverlayLayout::Wasd => "WASD + mouse (compact)",
            OverlayLayout::Mouse => "Mouse",
            OverlayLayout::Xbox => "Controller (Xbox)",
            OverlayLayout::PlayStation => "Controller (PlayStation)",
        }
    }

    fn key(self) -> &'static str {
        match self {
            OverlayLayout::KeyboardMouse => "keyboard_mouse",
            OverlayLayout::Wasd => "wasd",
            OverlayLayout::Mouse => "mouse",
            OverlayLayout::Xbox => "xbox",
            OverlayLayout::PlayStation => "playstation",
        }
    }

    fn from_key(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|l| l.key() == s)
            .unwrap_or_default()
    }

    pub fn is_pad(self) -> bool {
        matches!(self, OverlayLayout::Xbox | OverlayLayout::PlayStation)
    }
}

/// How it looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum OverlayStyle {
    /// OBS Next's own: flat keys, colours of your choice.
    #[default]
    Native,
    /// The aim trainer's overlay design (overlays/overlay*.html).
    Trainer,
}

impl OverlayStyle {
    pub const ALL: [OverlayStyle; 2] = [OverlayStyle::Native, OverlayStyle::Trainer];

    pub fn label(self) -> &'static str {
        match self {
            OverlayStyle::Native => "OBS Next",
            OverlayStyle::Trainer => "Aim Trainer",
        }
    }

    fn key(self) -> &'static str {
        match self {
            OverlayStyle::Native => "native",
            OverlayStyle::Trainer => "trainer",
        }
    }

    fn from_key(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|l| l.key() == s)
            .unwrap_or_default()
    }
    /// Default accent (pressed) colour.
    fn accent(self) -> [u8; 4] {
        match self {
            OverlayStyle::Native => [34, 211, 238, 255],
            OverlayStyle::Trainer => [0x4f, 0xd1, 0xc5, 255],
        }
    }
}

/// An Input Overlay source's settings (saved with the scene).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputOverlayConfig {
    pub style: OverlayStyle,
    pub layout: OverlayLayout,
    /// Aim Trainer style: the mouse movement pad (dot, trail, speed).
    pub trail: bool,
    /// Which controller (0: the first one connected).
    pub pad: u32,
    /// Drawing size (1 = keys about 44 px); scale the item for display size,
    /// this keeps it sharp.
    pub scale: f32,
    /// Colours, RGBA.
    pub key_color: [u8; 4],
    pub pressed_color: [u8; 4],
    pub text_color: [u8; 4],
    pub outline_color: [u8; 4],
    /// Panel behind everything (alpha 0: none).
    pub background: [u8; 4],
}

impl Default for InputOverlayConfig {
    fn default() -> Self {
        Self {
            style: OverlayStyle::Native,
            layout: OverlayLayout::KeyboardMouse,
            trail: true,
            pad: 0,
            scale: 1.5,
            key_color: [20, 26, 40, 200],
            pressed_color: [34, 211, 238, 255],
            text_color: [235, 240, 250, 255],
            outline_color: [90, 104, 130, 255],
            background: [0, 0, 0, 0],
        }
    }
}

impl InputOverlayConfig {
    /// As settings for the Properties window (colours the OBS way,
    /// 0xAABBGGRR, like the other colour pickers there).
    pub fn to_settings(&self) -> serde_json::Value {
        serde_json::json!({
            "style": self.style.key(),
            "trail": self.trail,
            "layout": self.layout.key(),
            "pad": self.pad,
            "scale": self.scale,
            "key_color": obs_color(self.key_color),
            "pressed_color": obs_color(self.pressed_color),
            "text_color": obs_color(self.text_color),
            "outline_color": obs_color(self.outline_color),
            "background": obs_color(self.background),
        })
    }

    /// From the Properties window's settings (missing values keep `self`'s).
    pub fn with_settings(&self, v: &serde_json::Value) -> Self {
        let color =
            |k: &str, old: [u8; 4]| v.get(k).and_then(|c| c.as_i64()).map(rgba).unwrap_or(old);
        let mut next = self.with_settings_raw(v, color);
        // Switching style with the other style's default accent: take this
        // style's default (the trainer's teal / OBS Next's cyan).
        if next.style != self.style && next.pressed_color == self.style.accent() {
            next.pressed_color = next.style.accent();
        }
        next
    }

    fn with_settings_raw(
        &self,
        v: &serde_json::Value,
        color: impl Fn(&str, [u8; 4]) -> [u8; 4],
    ) -> Self {
        Self {
            style: v
                .get("style")
                .and_then(|l| l.as_str())
                .map(OverlayStyle::from_key)
                .unwrap_or(self.style),
            trail: v
                .get("trail")
                .and_then(|t| t.as_bool())
                .unwrap_or(self.trail),
            layout: v
                .get("layout")
                .and_then(|l| l.as_str())
                .map(OverlayLayout::from_key)
                .unwrap_or(self.layout),
            pad: v
                .get("pad")
                .and_then(|p| p.as_u64())
                .map(|p| p.min(3) as u32)
                .unwrap_or(self.pad),
            scale: v
                .get("scale")
                .and_then(|s| s.as_f64())
                .map(|s| (s as f32).clamp(0.5, 4.0))
                .unwrap_or(self.scale),
            key_color: color("key_color", self.key_color),
            pressed_color: color("pressed_color", self.pressed_color),
            text_color: color("text_color", self.text_color),
            outline_color: color("outline_color", self.outline_color),
            background: color("background", self.background),
        }
    }
}

fn obs_color([r, g, b, a]: [u8; 4]) -> i64 {
    ((a as u32) << 24 | (b as u32) << 16 | (g as u32) << 8 | r as u32) as i64
}

fn rgba(v: i64) -> [u8; 4] {
    let v = v as u32;
    [v as u8, (v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8]
}

// ---- Layouts ---------------------------------------------------------------

/// What lights an element up.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Bind {
    /// A Windows virtual-key code (keys and mouse buttons).
    Key(u32),
    /// Standard gamepad button index.
    Button(usize),
    /// Analog trigger (right?).
    Trigger(bool),
    /// Analog stick (right?); clicks with the given button.
    Stick(bool, usize),
    /// Mouse wheel: middle click, and lights up/down as it scrolls.
    Wheel,
    /// Mouse movement: a dot that follows the motion.
    Motion,
    /// Drawn only (mouse body, controller body).
    None,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Shape {
    /// x, y, w, h, corner radius.
    Rect(f32, f32, f32, f32, f32),
    /// cx, cy, radius.
    Circle(f32, f32, f32),
}

/// Label drawn on an element.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Mark {
    Text(&'static str),
    /// PlayStation symbols.
    Cross,
    Ring,
    Square,
    Triangle,
    None,
}

#[derive(Debug, Clone, Copy)]
struct El {
    shape: Shape,
    bind: Bind,
    mark: Mark,
}

struct Layout {
    width: f32,
    height: f32,
    elements: Vec<El>,
}

const VK_LBUTTON: u32 = 0x01;
const VK_RBUTTON: u32 = 0x02;
const VK_XBUTTON1: u32 = 0x05;
const VK_XBUTTON2: u32 = 0x06;

/// Keyboard grid unit (px at scale 1) and the margin around everything.
const U: f32 = 50.0;
const MARGIN: f32 = 10.0;

fn key(x: f32, y: f32, w: f32, vk: u32, label: &'static str) -> El {
    El {
        shape: Shape::Rect(
            MARGIN + x * U + 3.0,
            MARGIN + y * U + 3.0,
            w * U - 6.0,
            U - 6.0,
            8.0,
        ),
        bind: Bind::Key(vk),
        mark: Mark::Text(label),
    }
}

/// A mouse at grid position (x, y), `w` × `h` units.
fn mouse(out: &mut Vec<El>, x: f32, y: f32, w: f32, h: f32) {
    let (x0, y0) = (MARGIN + x * U, MARGIN + y * U);
    let (mw, mh) = (w * U, h * U);
    let half = mw / 2.0;
    out.push(El {
        shape: Shape::Rect(x0, y0, mw, mh, mw * 0.45),
        bind: Bind::None,
        mark: Mark::None,
    });
    let bh = mh * 0.4;
    out.push(El {
        shape: Shape::Rect(x0 + 5.0, y0 + 5.0, half - 8.0, bh, 14.0),
        bind: Bind::Key(VK_LBUTTON),
        mark: Mark::Text("L"),
    });
    out.push(El {
        shape: Shape::Rect(x0 + half + 3.0, y0 + 5.0, half - 8.0, bh, 14.0),
        bind: Bind::Key(VK_RBUTTON),
        mark: Mark::Text("R"),
    });
    // Wheel (click / scroll), between the buttons.
    out.push(El {
        shape: Shape::Rect(x0 + half - 6.0, y0 + bh * 0.25, 12.0, bh * 0.55, 6.0),
        bind: Bind::Wheel,
        mark: Mark::None,
    });
    // Movement.
    out.push(El {
        shape: Shape::Circle(x0 + half, y0 + mh * 0.72, mw * 0.2),
        bind: Bind::Motion,
        mark: Mark::None,
    });
    // Side buttons on the left edge.
    let sy = y0 + bh + 18.0;
    out.push(El {
        shape: Shape::Rect(x0 + 6.0, sy, 14.0, mh * 0.13, 6.0),
        bind: Bind::Key(VK_XBUTTON2),
        mark: Mark::None,
    });
    out.push(El {
        shape: Shape::Rect(x0 + 6.0, sy + mh * 0.13 + 6.0, 14.0, mh * 0.13, 6.0),
        bind: Bind::Key(VK_XBUTTON1),
        mark: Mark::None,
    });
}

fn layout(kind: OverlayLayout) -> Layout {
    let mut e = Vec::new();
    match kind {
        OverlayLayout::KeyboardMouse => {
            e.push(key(0.0, 0.0, 1.0, 0x1B, "Esc"));
            for (i, (vk, l)) in [
                (0x31, "1"),
                (0x32, "2"),
                (0x33, "3"),
                (0x34, "4"),
                (0x35, "5"),
            ]
            .into_iter()
            .enumerate()
            {
                e.push(key(1.0 + i as f32, 0.0, 1.0, vk, l));
            }
            e.push(key(0.0, 1.0, 1.5, 0x09, "Tab"));
            for (i, (vk, l)) in [
                (0x51, "Q"),
                (0x57, "W"),
                (0x45, "E"),
                (0x52, "R"),
                (0x54, "T"),
            ]
            .into_iter()
            .enumerate()
            {
                e.push(key(1.5 + i as f32, 1.0, 1.0, vk, l));
            }
            e.push(key(0.0, 2.0, 1.75, 0x14, "Caps"));
            for (i, (vk, l)) in [
                (0x41, "A"),
                (0x53, "S"),
                (0x44, "D"),
                (0x46, "F"),
                (0x47, "G"),
            ]
            .into_iter()
            .enumerate()
            {
                e.push(key(1.75 + i as f32, 2.0, 1.0, vk, l));
            }
            e.push(key(0.0, 3.0, 2.25, 0x10, "Shift"));
            for (i, (vk, l)) in [(0x5A, "Z"), (0x58, "X"), (0x43, "C"), (0x56, "V")]
                .into_iter()
                .enumerate()
            {
                e.push(key(2.25 + i as f32, 3.0, 1.0, vk, l));
            }
            e.push(key(0.0, 4.0, 1.5, 0x11, "Ctrl"));
            e.push(key(1.5, 4.0, 1.25, 0x12, "Alt"));
            e.push(key(2.75, 4.0, 3.75, 0x20, "Space"));
            mouse(&mut e, 7.1, 0.3, 2.4, 4.5);
            Layout {
                width: 9.5 * U + 2.0 * MARGIN,
                height: 5.0 * U + 2.0 * MARGIN,
                elements: e,
            }
        }
        OverlayLayout::Wasd => {
            e.push(key(1.0, 0.0, 1.0, 0x57, "W"));
            e.push(key(0.0, 1.0, 1.0, 0x41, "A"));
            e.push(key(1.0, 1.0, 1.0, 0x53, "S"));
            e.push(key(2.0, 1.0, 1.0, 0x44, "D"));
            e.push(key(0.0, 2.0, 1.5, 0x10, "Shift"));
            e.push(key(1.5, 2.0, 1.5, 0x11, "Ctrl"));
            e.push(key(0.0, 3.0, 3.0, 0x20, "Space"));
            mouse(&mut e, 3.5, 0.0, 2.0, 4.0);
            Layout {
                width: 5.5 * U + 2.0 * MARGIN,
                height: 4.0 * U + 2.0 * MARGIN,
                elements: e,
            }
        }
        OverlayLayout::Mouse => {
            mouse(&mut e, 0.0, 0.0, 2.4, 4.0);
            Layout {
                width: 2.4 * U + 2.0 * MARGIN,
                height: 4.0 * U + 2.0 * MARGIN,
                elements: e,
            }
        }
        OverlayLayout::Xbox | OverlayLayout::PlayStation => pad_layout(kind),
    }
}

fn pad_layout(kind: OverlayLayout) -> Layout {
    let ps = kind == OverlayLayout::PlayStation;
    let mut e = Vec::new();
    let text = |t: &'static str| Mark::Text(t);
    // Body.
    e.push(El {
        shape: Shape::Rect(10.0, 30.0, 420.0, 260.0, 110.0),
        bind: Bind::None,
        mark: Mark::None,
    });
    // Triggers and bumpers.
    let (lt, rt, lb, rb) = if ps {
        ("L2", "R2", "L1", "R1")
    } else {
        ("LT", "RT", "LB", "RB")
    };
    e.push(El {
        shape: Shape::Rect(70.0, 4.0, 70.0, 34.0, 9.0),
        bind: Bind::Trigger(false),
        mark: text(lt),
    });
    e.push(El {
        shape: Shape::Rect(300.0, 4.0, 70.0, 34.0, 9.0),
        bind: Bind::Trigger(true),
        mark: text(rt),
    });
    e.push(El {
        shape: Shape::Rect(55.0, 46.0, 100.0, 24.0, 11.0),
        bind: Bind::Button(std_pad::LB),
        mark: text(lb),
    });
    e.push(El {
        shape: Shape::Rect(285.0, 46.0, 100.0, 24.0, 11.0),
        bind: Bind::Button(std_pad::RB),
        mark: text(rb),
    });
    // Sticks and d-pad: Xbox has the left stick up top, PlayStation the d-pad.
    let (lstick, dpad) = if ps {
        ((170.0, 220.0), (115.0, 135.0))
    } else {
        ((115.0, 135.0), (170.0, 220.0))
    };
    let rstick = (275.0, 220.0);
    e.push(El {
        shape: Shape::Circle(lstick.0, lstick.1, 38.0),
        bind: Bind::Stick(false, std_pad::LS),
        mark: Mark::None,
    });
    e.push(El {
        shape: Shape::Circle(rstick.0, rstick.1, 38.0),
        bind: Bind::Stick(true, std_pad::RS),
        mark: Mark::None,
    });
    let (dx, dy) = dpad;
    for (rect, mask) in [
        ((dx - 13.0, dy - 41.0, 26.0, 29.0), std_pad::UP),
        ((dx - 13.0, dy + 12.0, 26.0, 29.0), std_pad::DOWN),
        ((dx - 41.0, dy - 13.0, 29.0, 26.0), std_pad::LEFT),
        ((dx + 12.0, dy - 13.0, 29.0, 26.0), std_pad::RIGHT),
    ] {
        e.push(El {
            shape: Shape::Rect(rect.0, rect.1, rect.2, rect.3, 6.0),
            bind: Bind::Button(mask),
            mark: Mark::None,
        });
    }
    // Face buttons.
    let (fx, fy) = (330.0, 135.0);
    for ((ox, oy), mask, xbox, sym) in [
        ((0.0, -31.0), std_pad::Y, "Y", Mark::Triangle),
        ((0.0, 31.0), std_pad::A, "A", Mark::Cross),
        ((-31.0, 0.0), std_pad::X, "X", Mark::Square),
        ((31.0, 0.0), std_pad::B, "B", Mark::Ring),
    ] {
        e.push(El {
            shape: Shape::Circle(fx + ox, fy + oy, 16.0),
            bind: Bind::Button(mask),
            mark: if ps { sym } else { text(xbox) },
        });
    }
    // View / Menu (Share / Options).
    e.push(El {
        shape: Shape::Rect(190.0, 128.0, 26.0, 15.0, 7.0),
        bind: Bind::Button(std_pad::BACK),
        mark: Mark::None,
    });
    e.push(El {
        shape: Shape::Rect(224.0, 128.0, 26.0, 15.0, 7.0),
        bind: Bind::Button(std_pad::START),
        mark: Mark::None,
    });
    Layout {
        width: 440.0,
        height: 300.0,
        elements: e,
    }
}

// ---- Input -----------------------------------------------------------------

/// What the overlay shows right now (compared to skip redraws).
#[derive(Debug, Default, Clone, PartialEq)]
struct InputState {
    /// Held keys / mouse buttons (virtual-key bitset).
    keys: [u64; 4],
    pad: Option<Pad>,
    /// Scrolling: -1 up, 1 down, 0 still.
    wheel: i8,
    /// Movement dot offset, -80–80 each way.
    motion: (i16, i16),
}

impl InputState {
    fn key(&self, vk: u32) -> bool {
        let vk = vk as usize & 255;
        self.keys[vk / 64] & (1 << (vk % 64)) != 0
    }
}

/// Turns the shared input into what this overlay draws: wheel flashes and
/// a smoothed movement dot.
struct Tracker {
    pad: Option<usize>,
    last: Option<(f64, f64, f64)>,
    wheel_dir: i8,
    wheel_until: Option<std::time::Instant>,
    velocity: (f64, f64),
}

impl Tracker {
    fn new(config: &InputOverlayConfig) -> Self {
        Self {
            pad: config.layout.is_pad().then_some(config.pad as usize),
            last: None,
            wheel_dir: 0,
            wheel_until: None,
            velocity: (0.0, 0.0),
        }
    }

    /// Called every tick (~8 ms).
    /// `now`: when this frame will be shown; `dt`: seconds since the last.
    fn read(&mut self, now: Instant, dt: f64) -> InputState {
        let snap = global_input::snapshot();
        let (dx, dy, dw) = match self.last {
            Some((mx, my, w)) => (snap.mx - mx, snap.my - my, snap.wheel - w),
            None => (0.0, 0.0, 0.0),
        };
        self.last = Some((snap.mx, snap.my, snap.wheel));
        if dw != 0.0 {
            self.wheel_dir = if dw > 0.0 { 1 } else { -1 };
            self.wheel_until = Some(now + Duration::from_millis(160));
        } else if self.wheel_until.is_some_and(|t| now >= t) {
            self.wheel_dir = 0;
            self.wheel_until = None;
        }
        // Smoothed velocity in counts per 8 ms (frame-rate independent).
        let per8 = 0.008 / dt.max(0.001);
        let a = 1.0 - (-dt * 36.0).exp();
        let (vx, vy) = self.velocity;
        let (vx, vy) = (vx + (dx * per8 - vx) * a, vy + (dy * per8 - vy) * a);
        let still = vx.abs() + vy.abs() < 0.05;
        self.velocity = if still { (0.0, 0.0) } else { (vx, vy) };
        let len = (vx * vx + vy * vy).sqrt();
        let motion = if still {
            (0, 0)
        } else {
            let k = 80.0 / (len + 6.0);
            ((vx * k).round() as i16, (vy * k).round() as i16)
        };
        InputState {
            keys: snap.vk,
            pad: self.pad.and_then(|i| snap.pads.get(i).cloned()),
            wheel: self.wheel_dir,
            motion,
        }
    }
}

// ---- Drawing ---------------------------------------------------------------

/// A premultiplied RGBA float canvas.
struct Canvas {
    w: usize,
    h: usize,
    px: Vec<[f32; 4]>,
}

impl Canvas {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            px: vec![[0.0; 4]; w * h],
        }
    }

    /// Paint `color` (straight RGBA) where `coverage(x, y)` (pixel centre)
    /// is above 0, inside the bounding box.
    fn paint(
        &mut self,
        bbox: (f32, f32, f32, f32),
        color: [u8; 4],
        coverage: impl Fn(f32, f32) -> f32,
    ) {
        if color[3] == 0 {
            return;
        }
        let a = color[3] as f32 / 255.0;
        let c = [
            color[0] as f32 / 255.0 * a,
            color[1] as f32 / 255.0 * a,
            color[2] as f32 / 255.0 * a,
            a,
        ];
        let x0 = (bbox.0.floor().max(0.0)) as usize;
        let y0 = (bbox.1.floor().max(0.0)) as usize;
        let x1 = (bbox.2.ceil().max(0.0) as usize).min(self.w);
        let y1 = (bbox.3.ceil().max(0.0) as usize).min(self.h);
        for y in y0..y1 {
            for x in x0..x1 {
                let cov = coverage(x as f32 + 0.5, y as f32 + 0.5).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let d = &mut self.px[y * self.w + x];
                let k = 1.0 - c[3] * cov;
                for i in 0..4 {
                    d[i] = c[i] * cov + d[i] * k;
                }
            }
        }
    }

    /// Straight-alpha BGRA bytes (what CPU frames carry).
    fn to_bgra(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len() * 4);
        for p in &self.px {
            let a = p[3].clamp(0.0, 1.0);
            let un = |c: f32| {
                if a > 0.0 {
                    ((c / a).clamp(0.0, 1.0) * 255.0 + 0.5) as u8
                } else {
                    0
                }
            };
            out.extend_from_slice(&[un(p[2]), un(p[1]), un(p[0]), (a * 255.0 + 0.5) as u8]);
        }
        out
    }
}

/// Signed distance to a rounded rectangle (negative inside).
fn sd_rect(px: f32, py: f32, (x, y, w, h, r): (f32, f32, f32, f32, f32)) -> f32 {
    let r = r.min(w / 2.0).min(h / 2.0);
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    let qx = (px - cx).abs() - (w / 2.0 - r);
    let qy = (py - cy).abs() - (h / 2.0 - r);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - r
}

fn sd_circle(px: f32, py: f32, (cx, cy, r): (f32, f32, f32)) -> f32 {
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r
}

/// Distance to the segment a–b.
fn sd_segment(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (bax, bay) = (b.0 - a.0, b.1 - a.1);
    let (pax, pay) = (px - a.0, py - a.1);
    let len2 = (bax * bax + bay * bay).max(1e-6);
    let t = ((pax * bax + pay * bay) / len2).clamp(0.0, 1.0);
    ((pax - bax * t).powi(2) + (pay - bay * t).powi(2)).sqrt()
}

/// Coverage of a filled shape from its distance.
fn fill(d: f32) -> f32 {
    0.5 - d
}

/// Coverage of an inner outline `width` wide.
fn outline(d: f32, width: f32) -> f32 {
    fill((d + width / 2.0).abs() - width / 2.0)
}

fn shape_sd(shape: Shape, s: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| match shape {
        Shape::Rect(rx, ry, w, h, r) => sd_rect(x, y, (rx * s, ry * s, w * s, h * s, r * s)),
        Shape::Circle(cx, cy, r) => sd_circle(x, y, (cx * s, cy * s, r * s)),
    }
}

fn shape_bbox(shape: Shape, s: f32) -> (f32, f32, f32, f32) {
    match shape {
        Shape::Rect(x, y, w, h, _) => (
            x * s - 1.0,
            y * s - 1.0,
            (x + w) * s + 1.0,
            (y + h) * s + 1.0,
        ),
        Shape::Circle(cx, cy, r) => (
            (cx - r) * s - 1.0,
            (cy - r) * s - 1.0,
            (cx + r) * s + 1.0,
            (cy + r) * s + 1.0,
        ),
    }
}

fn shape_center(shape: Shape) -> (f32, f32, f32, f32) {
    match shape {
        Shape::Rect(x, y, w, h, _) => (x + w / 2.0, y + h / 2.0, w, h),
        Shape::Circle(cx, cy, r) => (cx, cy, r * 2.0, r * 2.0),
    }
}

/// Text drawing (Segoe UI Semibold on Windows, egui's font otherwise).
pub(crate) struct Font(ab_glyph::FontArc);

impl Font {
    pub(crate) fn load() -> Option<Self> {
        #[cfg(windows)]
        {
            let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
            for file in ["seguisb.ttf", "segoeui.ttf"] {
                if let Some(f) = std::fs::read(format!("{dir}\\Fonts\\{file}"))
                    .ok()
                    .and_then(|b| ab_glyph::FontArc::try_from_vec(b).ok())
                {
                    return Some(Font(f));
                }
            }
        }
        let defs = egui::FontDefinitions::default();
        let data = defs.font_data.get("Ubuntu-Light")?;
        ab_glyph::FontArc::try_from_vec(data.font.to_vec())
            .ok()
            .map(Font)
    }

    /// Draw `text` centred at (cx, cy), at most `max_w` wide.
    fn draw(
        &self,
        c: &mut Canvas,
        text: &str,
        cx: f32,
        cy: f32,
        px: f32,
        max_w: f32,
        color: [u8; 4],
    ) {
        use ab_glyph::{Font as _, ScaleFont as _};
        let mut size = px;
        let width = |size: f32| {
            let sf = self.0.as_scaled(size);
            text.chars()
                .map(|ch| sf.h_advance(self.0.glyph_id(ch)))
                .sum::<f32>()
        };
        let mut w = width(size);
        if w > max_w && w > 0.0 {
            size *= max_w / w;
            w = width(size);
        }
        let sf = self.0.as_scaled(size);
        let baseline = cy + (sf.ascent() + sf.descent()) / 2.0;
        let mut x = cx - w / 2.0;
        // Rasterize each glyph into a coverage map, then paint it.
        for ch in text.chars() {
            let id = self.0.glyph_id(ch);
            let glyph = id.with_scale_and_position(size, ab_glyph::point(x, baseline));
            x += sf.h_advance(id);
            let Some(outlined) = self.0.outline_glyph(glyph) else {
                continue;
            };
            let b = outlined.px_bounds();
            let (gw, gh) = (
                b.width().ceil() as usize + 1,
                b.height().ceil() as usize + 1,
            );
            let mut cov = vec![0.0f32; gw * gh];
            outlined.draw(|gx, gy, v| {
                let i = gy as usize * gw + gx as usize;
                if i < cov.len() {
                    cov[i] = v;
                }
            });
            let (ox, oy) = (b.min.x.floor(), b.min.y.floor());
            c.paint((ox, oy, ox + gw as f32, oy + gh as f32), color, |px, py| {
                let gx = (px - b.min.x).floor();
                let gy = (py - b.min.y).floor();
                if gx < 0.0 || gy < 0.0 {
                    return 0.0;
                }
                cov.get(gy as usize * gw + gx as usize)
                    .copied()
                    .unwrap_or(0.0)
            });
        }
    }
}

/// Draw the overlay for this input state.
fn render(
    layout: &Layout,
    cfg: &InputOverlayConfig,
    st: &InputState,
    font: Option<&Font>,
) -> (u32, u32, Vec<u8>) {
    let s = cfg.scale.clamp(0.5, 4.0);
    let (w, h) = (
        (layout.width * s).ceil() as usize,
        (layout.height * s).ceil() as usize,
    );
    let mut c = Canvas::new(w.max(1), h.max(1));
    if cfg.background[3] > 0 {
        let r = 16.0 * s;
        c.paint((0.0, 0.0, w as f32, h as f32), cfg.background, |x, y| {
            fill(sd_rect(x, y, (0.0, 0.0, w as f32, h as f32, r)))
        });
    }
    let line = (2.0 * s).max(1.0);
    let pad = st.pad.clone().unwrap_or(Pad {
        id: String::new(),
        buttons: [0.0; std_pad::COUNT],
        axes: [0.0; 4],
    });
    let pad_connected = st.pad.is_some();

    for el in &layout.elements {
        let sd = shape_sd(el.shape, s);
        let bbox = shape_bbox(el.shape, s);
        let (ecx, ecy, ew, eh) = shape_center(el.shape);
        match el.bind {
            Bind::None => {
                // Bodies: a soft fill and an outline.
                let mut body = cfg.key_color;
                body[3] = (body[3] as f32 * 0.45) as u8;
                c.paint(bbox, body, |x, y| fill(sd(x, y)));
                c.paint(bbox, cfg.outline_color, |x, y| outline(sd(x, y), line));
            }
            Bind::Trigger(right) => {
                let v = pad.buttons[if right { std_pad::RT } else { std_pad::LT }];
                c.paint(bbox, cfg.key_color, |x, y| fill(sd(x, y)));
                if v > 0.0 {
                    // Pressed part fills from the bottom.
                    let Shape::Rect(_, ry, _, rh, _) = el.shape else {
                        continue;
                    };
                    let top = (ry + rh * (1.0 - v)) * s;
                    c.paint(bbox, cfg.pressed_color, |x, y| {
                        fill(sd(x, y)).min(y - top + 0.5)
                    });
                }
                c.paint(bbox, cfg.outline_color, |x, y| outline(sd(x, y), line));
            }
            Bind::Stick(right, click) => {
                let Shape::Circle(cx, cy, r) = el.shape else {
                    continue;
                };
                c.paint(bbox, cfg.key_color, |x, y| fill(sd(x, y)));
                c.paint(bbox, cfg.outline_color, |x, y| outline(sd(x, y), line));
                let (sx, sy) = if right {
                    (pad.axes[2], pad.axes[3])
                } else {
                    (pad.axes[0], pad.axes[1])
                };
                let travel = r * 0.5;
                let kx = cx + sx * travel;
                let ky = cy + sy * travel;
                let kr = r * 0.5;
                let knob = if pad.buttons[click] > 0.5 {
                    cfg.pressed_color
                } else {
                    cfg.outline_color
                };
                let kb = (
                    (kx - kr) * s - 1.0,
                    (ky - kr) * s - 1.0,
                    (kx + kr) * s + 1.0,
                    (ky + kr) * s + 1.0,
                );
                c.paint(kb, knob, |x, y| {
                    fill(sd_circle(x, y, (kx * s, ky * s, kr * s)))
                });
            }
            Bind::Wheel => {
                let down = st.key(0x04);
                let color = if down {
                    cfg.pressed_color
                } else {
                    cfg.key_color
                };
                c.paint(bbox, color, |x, y| fill(sd(x, y)));
                if st.wheel != 0 {
                    // Light the half it scrolls toward.
                    let mid = ecy * s;
                    let dir = st.wheel as f32;
                    c.paint(bbox, cfg.pressed_color, |x, y| {
                        fill(sd(x, y)).min((y - mid) * dir + 0.5)
                    });
                }
                c.paint(bbox, cfg.outline_color, |x, y| outline(sd(x, y), line));
            }
            Bind::Motion => {
                let Shape::Circle(cx, cy, r) = el.shape else {
                    continue;
                };
                let mut ring = cfg.outline_color;
                ring[3] = (ring[3] as f32 * 0.6) as u8;
                c.paint(bbox, ring, |x, y| outline(sd(x, y), line));
                let moving = st.motion != (0, 0);
                let kx = cx + st.motion.0 as f32 / 80.0 * r * 0.7;
                let ky = cy + st.motion.1 as f32 / 80.0 * r * 0.7;
                let kr = r * 0.28;
                let dot = if moving {
                    cfg.pressed_color
                } else {
                    cfg.outline_color
                };
                let kb = (
                    (kx - kr) * s - 1.0,
                    (ky - kr) * s - 1.0,
                    (kx + kr) * s + 1.0,
                    (ky + kr) * s + 1.0,
                );
                c.paint(kb, dot, |x, y| {
                    fill(sd_circle(x, y, (kx * s, ky * s, kr * s)))
                });
            }
            Bind::Key(_) | Bind::Button(_) => {
                let down = match el.bind {
                    Bind::Key(vk) => st.key(vk),
                    Bind::Button(i) => pad.buttons[i] > 0.5,
                    _ => false,
                };
                let color = if down {
                    cfg.pressed_color
                } else {
                    cfg.key_color
                };
                c.paint(bbox, color, |x, y| fill(sd(x, y)));
                c.paint(bbox, cfg.outline_color, |x, y| outline(sd(x, y), line));
                // Labels on pressed keys use the key colour for contrast.
                let ink = if down {
                    contrast(cfg.pressed_color, cfg.text_color)
                } else {
                    cfg.text_color
                };
                let (mx, my) = (ecx * s, ecy * s);
                let m = ew.min(eh) * s;
                match el.mark {
                    Mark::Text(t) => {
                        if let Some(f) = font {
                            let px = (eh * 0.42).min(20.0) * s;
                            f.draw(&mut c, t, mx, my, px, ew * s * 0.82, ink);
                        }
                    }
                    Mark::Cross => {
                        let k = m * 0.22;
                        let wdt = m * 0.07;
                        c.paint(bbox, ink, |x, y| {
                            fill(sd_segment(x, y, (mx - k, my - k), (mx + k, my + k)) - wdt).max(
                                fill(sd_segment(x, y, (mx - k, my + k), (mx + k, my - k)) - wdt),
                            )
                        });
                    }
                    Mark::Ring => {
                        let rr = m * 0.22;
                        c.paint(bbox, ink, |x, y| {
                            outline(sd_circle(x, y, (mx, my, rr)), m * 0.08)
                        });
                    }
                    Mark::Square => {
                        let k = m * 0.2;
                        c.paint(bbox, ink, |x, y| {
                            outline(
                                sd_rect(x, y, (mx - k, my - k, 2.0 * k, 2.0 * k, 1.0)),
                                m * 0.08,
                            )
                        });
                    }
                    Mark::Triangle => {
                        let k = m * 0.24;
                        let (a, b, d) = (
                            (mx, my - k),
                            (mx - k, my + k * 0.75),
                            (mx + k, my + k * 0.75),
                        );
                        let wdt = m * 0.04;
                        c.paint(bbox, ink, |x, y| {
                            let dd = sd_segment(x, y, a, b)
                                .min(sd_segment(x, y, b, d))
                                .min(sd_segment(x, y, d, a));
                            fill(dd - wdt)
                        });
                    }
                    Mark::None => {}
                }
            }
        }
    }

    // A controller layout with no pad connected: say so, dimmed.
    if cfg.layout.is_pad() && !pad_connected {
        if let Some(f) = font {
            let mut ink = cfg.text_color;
            ink[3] = (ink[3] as f32 * 0.7) as u8;
            let label = format!("Controller {} not connected", cfg.pad + 1);
            f.draw(
                &mut c,
                &label,
                w as f32 / 2.0,
                h as f32 - 14.0 * s,
                13.0 * s,
                w as f32 * 0.9,
                ink,
            );
        }
    }
    (w as u32, h as u32, c.to_bgra())
}

/// Text colour readable on `bg`: the configured one, or dark on light keys.
fn contrast(bg: [u8; 4], text: [u8; 4]) -> [u8; 4] {
    let lum = |c: [u8; 4]| 0.2126 * c[0] as f32 + 0.7152 * c[1] as f32 + 0.0722 * c[2] as f32;
    if (lum(bg) - lum(text)).abs() > 90.0 {
        text
    } else if lum(bg) > 128.0 {
        [12, 16, 24, 255]
    } else {
        [245, 248, 252, 255]
    }
}

/// Run an Input Overlay until `stop`. `shared` holds its settings: when they
/// change, the drawing starts over with them (same thread, fonts kept).
pub fn run(
    shared: Arc<Mutex<InputOverlayConfig>>,
    frame: Arc<Mutex<CapturedFrame>>,
    stop: Arc<AtomicBool>,
) {
    global_input::start();
    let mut font: Option<Option<Font>> = None;
    let mut trainer_font: Option<Option<super::trainer_overlay::Font>> = None;
    while !stop.load(Ordering::Relaxed) {
        let Some(config) = current(&shared) else {
            return;
        };
        if config.style == OverlayStyle::Trainer {
            let font = trainer_font.get_or_insert_with(super::trainer_overlay::Font::load);
            super::trainer_overlay::run(config, &shared, &frame, &stop, font.as_ref());
        } else {
            let font = font.get_or_insert_with(Font::load);
            run_native(config, &shared, &frame, &stop, font.as_ref());
        }
    }
}

fn current(shared: &Mutex<InputOverlayConfig>) -> Option<InputOverlayConfig> {
    shared.lock().ok().map(|c| c.clone())
}

/// Still drawing with `config`: not stopped, settings unchanged.
pub(crate) fn keep_going(
    config: &InputOverlayConfig,
    shared: &Mutex<InputOverlayConfig>,
    stop: &AtomicBool,
) -> bool {
    !stop.load(Ordering::Relaxed) && shared.lock().is_ok_and(|c| *c == *config)
}

/// The default style: read input ~120 times a second, and redraw into
/// `frame` whenever something changed.
fn run_native(
    config: InputOverlayConfig,
    shared: &Mutex<InputOverlayConfig>,
    frame: &Mutex<CapturedFrame>,
    stop: &AtomicBool,
    font: Option<&Font>,
) {
    let layout = layout(config.layout);
    let mut tracker = Tracker::new(&config);
    let mut last: Option<InputState> = None;
    let mut pacer = Pacer::new();
    while keep_going(&config, shared, stop) {
        let (tick, dt) = pacer.wait();
        let state = tracker.read(tick, dt);
        if last.as_ref() != Some(&state) {
            let started = Instant::now();
            let (w, h, data) = render(&layout, &config, &state, font);
            pacer.rendered(started.elapsed());
            if let Ok(mut f) = frame.lock() {
                f.width = w;
                f.height = h;
                f.data = data;
                f.shared = None;
                f.seq = f.seq.wrapping_add(1);
            }
            last = Some(state);
        }
    }
}

/// Paces a CPU-drawn source to the compositor's frames: wakes just before
/// each output frame (by how long drawing takes, plus a margin), so every
/// frame gets a fresh image drawn for the moment it's shown. Browser
/// sources are smooth for the same reason (the render thread phase-locks to
/// them).
pub(crate) struct Pacer {
    last: Option<Instant>,
    /// Smoothed drawing time.
    cost: Duration,
}

impl Pacer {
    pub(crate) fn new() -> Self {
        Self {
            last: None,
            cost: Duration::from_millis(4),
        }
    }

    /// Sleep until it's time to draw the next frame. Returns that frame's
    /// time and the seconds since the previous one.
    pub(crate) fn wait(&mut self) -> (Instant, f64) {
        let now = Instant::now();
        let (anchor, period) = super::engine::frame_clock().unwrap_or_else(|| {
            let p = Duration::from_secs_f64(1.0 / super::video::fps().max(1.0));
            (self.last.map(|l| l + p).unwrap_or(now), p)
        });
        let period = period.max(Duration::from_millis(4));
        let lead = (self.cost.mul_f32(1.25) + Duration::from_millis(2)).min(period.mul_f32(0.9));
        // The first frame on the compositor's grid we can still make, and
        // not one we've already drawn.
        let mut earliest = now + lead;
        if let Some(l) = self.last {
            earliest = earliest.max(l + period / 2);
        }
        let n = if earliest > anchor {
            ((earliest - anchor).as_secs_f64() / period.as_secs_f64()).ceil()
        } else {
            -(((anchor - earliest).as_secs_f64() / period.as_secs_f64()).floor())
        };
        let tick = if n >= 0.0 {
            anchor + period.mul_f64(n)
        } else {
            anchor.checked_sub(period.mul_f64(-n)).unwrap_or(anchor)
        };
        if let Some(wake) = tick.checked_sub(lead) {
            let now = Instant::now();
            if wake > now {
                std::thread::sleep(wake - now);
            }
        }
        let dt = self
            .last
            .map(|l| tick.saturating_duration_since(l).as_secs_f64())
            .unwrap_or(period.as_secs_f64());
        self.last = Some(tick);
        (tick, dt.max(0.001))
    }

    /// How long drawing took (sets how early to wake).
    pub(crate) fn rendered(&mut self, took: Duration) {
        // Follows slow frames at once, recovers slowly: a missed frame is
        // what shows as a stutter.
        self.cost = took.max(self.cost.mul_f32(0.95));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip() {
        let mut c = InputOverlayConfig::default();
        c.layout = OverlayLayout::PlayStation;
        c.style = OverlayStyle::Trainer;
        c.trail = false;
        c.pad = 2;
        c.pressed_color = [1, 2, 3, 4];
        let back = InputOverlayConfig::default().with_settings(&c.to_settings());
        assert_eq!(back, c);
        // Switching style swaps a default accent, keeps a custom one.
        let d = InputOverlayConfig::default();
        let t = d.with_settings(&serde_json::json!({ "style": "trainer" }));
        assert_eq!(t.pressed_color, [0x4f, 0xd1, 0xc5, 255]);
        let n = c.with_settings(&serde_json::json!({ "style": "native" }));
        assert_eq!(n.pressed_color, [1, 2, 3, 4]);
    }

    #[test]
    fn draws_every_layout() {
        for l in OverlayLayout::ALL {
            let cfg = InputOverlayConfig {
                layout: l,
                scale: 1.0,
                ..Default::default()
            };
            let lay = layout(l);
            let mut st = InputState::default();
            st.keys = [u64::MAX; 4];
            st.pad = Some(Pad {
                id: String::new(),
                buttons: [1.0; std_pad::COUNT],
                axes: [1.0, -1.0, 0.0, 0.0],
            });
            st.wheel = 1;
            st.motion = (12, -5);
            let (w, h, data) = render(&lay, &cfg, &st, None);
            assert_eq!(data.len(), (w * h * 4) as usize);
            // Something was drawn, and the corners stay transparent.
            assert!(data.chunks(4).any(|p| p[3] > 0));
            assert_eq!(data[3], 0);
        }
    }
}
