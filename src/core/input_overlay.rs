//! Input Overlay: a source OBS Next draws itself, showing the keyboard, mouse
//! and controller as they're pressed.
//!
//! Browser input overlays only see the controller while their process has
//! focus (Chromium reads pads through Windows.Gaming.Input), so they freeze
//! as soon as a game is in front. Input comes from `global_input` (Raw Input
//! + XInput, whatever window is focused), shared with the web overlays OBS
//! Next serves.
//!
//! Only the keys in the chosen layout are shown. The small layouts (gaming
//! keys, WASD) never include enough to spell anything; the full keyboards
//! light letters, digits and punctuation only while a game is in front
//! (`focus`), so typing in chat or a password box never shows up on stream.

use super::capture::CapturedFrame;
use super::global_input::{self, std_pad, Pad};
use super::pad_models::{self, PadModel, PadSpec};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the overlay shows.
///
/// `Wasd`, `Mouse`, `Xbox` and `PlayStation` are how earlier versions saved
/// these (now a keyboard preset, the mouse toggle and a controller model);
/// they're turned into the new settings when loaded (`migrated`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum OverlayLayout {
    /// Keyboard and / or mouse (`keyboard`, `show_keyboard`, `show_mouse`).
    #[default]
    KeyboardMouse,
    /// A controller (`model`).
    Controller,
    Wasd,
    Mouse,
    Xbox,
    PlayStation,
}

impl OverlayLayout {
    pub const ALL: [OverlayLayout; 2] = [OverlayLayout::KeyboardMouse, OverlayLayout::Controller];

    pub fn label(self) -> &'static str {
        match self {
            OverlayLayout::KeyboardMouse | OverlayLayout::Wasd | OverlayLayout::Mouse => {
                "Keyboard & mouse"
            }
            _ => "Controller",
        }
    }

    fn key(self) -> &'static str {
        match self {
            OverlayLayout::KeyboardMouse => "keyboard_mouse",
            OverlayLayout::Controller => "controller",
            OverlayLayout::Wasd => "wasd",
            OverlayLayout::Mouse => "mouse",
            OverlayLayout::Xbox => "xbox",
            OverlayLayout::PlayStation => "playstation",
        }
    }

    fn from_key(s: &str) -> Self {
        [
            OverlayLayout::KeyboardMouse,
            OverlayLayout::Controller,
            OverlayLayout::Wasd,
            OverlayLayout::Mouse,
            OverlayLayout::Xbox,
            OverlayLayout::PlayStation,
        ]
        .into_iter()
        .find(|l| l.key() == s)
        .unwrap_or_default()
    }

    pub fn is_pad(self) -> bool {
        matches!(
            self,
            OverlayLayout::Controller | OverlayLayout::Xbox | OverlayLayout::PlayStation
        )
    }
}

/// Which keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum KeyboardPreset {
    /// Left-hand gaming keys (1–5, Q–T, A–G, Z–V, Shift, Ctrl, Alt, Space).
    #[default]
    Gaming,
    /// W A S D, Shift, Ctrl, Space.
    Wasd,
    /// 60%: the main block.
    Sixty,
    /// 65%: main block, arrows and a column of navigation keys.
    SixtyFive,
    /// 75%: 65% plus the F-key row, packed tight.
    SeventyFive,
    /// Tenkeyless: full keyboard without the number pad.
    Tkl,
    /// Full size, with the number pad.
    Full,
}

impl KeyboardPreset {
    pub const ALL: [KeyboardPreset; 7] = [
        KeyboardPreset::Gaming,
        KeyboardPreset::Wasd,
        KeyboardPreset::Sixty,
        KeyboardPreset::SixtyFive,
        KeyboardPreset::SeventyFive,
        KeyboardPreset::Tkl,
        KeyboardPreset::Full,
    ];

    pub fn label(self) -> &'static str {
        match self {
            KeyboardPreset::Gaming => "Gaming keys (left hand)",
            KeyboardPreset::Wasd => "WASD (compact)",
            KeyboardPreset::Sixty => "60%",
            KeyboardPreset::SixtyFive => "65%",
            KeyboardPreset::SeventyFive => "75%",
            KeyboardPreset::Tkl => "Tenkeyless (TKL)",
            KeyboardPreset::Full => "Full size",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            KeyboardPreset::Gaming => "gaming",
            KeyboardPreset::Wasd => "wasd",
            KeyboardPreset::Sixty => "60",
            KeyboardPreset::SixtyFive => "65",
            KeyboardPreset::SeventyFive => "75",
            KeyboardPreset::Tkl => "tkl",
            KeyboardPreset::Full => "full",
        }
    }

    fn from_key(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.key() == s)
    }

    /// Has letters / digits that only light while a game is in front.
    pub fn is_full(self) -> bool {
        !matches!(self, KeyboardPreset::Gaming | KeyboardPreset::Wasd)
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
    /// Controllers as lit 3D models (`pad3d`).
    Model3D,
}

impl OverlayStyle {
    pub const ALL: [OverlayStyle; 3] = [
        OverlayStyle::Native,
        OverlayStyle::Model3D,
        OverlayStyle::Trainer,
    ];

    pub fn label(self) -> &'static str {
        match self {
            OverlayStyle::Native => "OBS Next (flat)",
            OverlayStyle::Model3D => "3D model",
            OverlayStyle::Trainer => "Aim Trainer",
        }
    }

    fn key(self) -> &'static str {
        match self {
            OverlayStyle::Native => "native",
            OverlayStyle::Trainer => "trainer",
            OverlayStyle::Model3D => "3d",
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
            OverlayStyle::Native | OverlayStyle::Model3D => [34, 211, 238, 255],
            OverlayStyle::Trainer => [0x4f, 0xd1, 0xc5, 255],
        }
    }
}

/// Where the 3D camera looks from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum View3D {
    /// From the player's seat, a little above.
    #[default]
    Front,
    /// Straight down on the face.
    Top,
    /// Turned to show the left / right side.
    Left,
    Right,
    /// From behind and below: triggers and back paddles.
    Back,
}

impl View3D {
    pub const ALL: [View3D; 5] = [
        View3D::Front,
        View3D::Top,
        View3D::Left,
        View3D::Right,
        View3D::Back,
    ];

    pub fn label(self) -> &'static str {
        match self {
            View3D::Front => "Front (player's view)",
            View3D::Top => "Top down",
            View3D::Left => "Angled left",
            View3D::Right => "Angled right",
            View3D::Back => "Back (triggers and paddles)",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            View3D::Front => "front",
            View3D::Top => "top",
            View3D::Left => "left",
            View3D::Right => "right",
            View3D::Back => "back",
        }
    }

    fn from_key(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.key() == s)
    }
}

/// Which 3D controller model: a built-in one (`model`), one of the aim
/// trainer's, or the user's own file (`model_file`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Model3D {
    Built,
    TrainerPs,
    TrainerXbox,
    File,
}

/// The built-in models the 3D style lists (one per shape; the brands that
/// share a shell stay in the flat style's list).
pub const MODELS_3D: [PadModel; 7] = [
    PadModel::XboxSeries,
    PadModel::XboxElite2,
    PadModel::XboxOne,
    PadModel::Xbox360,
    PadModel::DualSense,
    PadModel::DualSenseEdge,
    PadModel::DualShock4,
];

/// What a back paddle lights with: its own report (DualSense Edge), or the
/// button it's mapped to (most paddles just send that button).
pub const PADDLE_OWN: i32 = -1;

/// An Input Overlay source's settings (saved with the scene).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputOverlayConfig {
    pub style: OverlayStyle,
    pub layout: OverlayLayout,
    /// Keyboard & mouse: which keyboard, and which of the two to show.
    pub keyboard: KeyboardPreset,
    pub show_keyboard: bool,
    pub show_mouse: bool,
    /// More programs that count as games for the full keyboards' letters
    /// (besides fullscreen ones), e.g. "valorant, cs2".
    pub games: String,
    /// Controller: which model it looks like.
    pub model: PadModel,
    /// Each back paddle: `PADDLE_OWN` or the `std_pad` button it mirrors.
    pub paddles: [i32; 4],
    /// 3D: camera, tilting with the sticks, the shadow below, and the body
    /// colour (alpha 0: the model's own).
    pub view: View3D,
    pub tilt: bool,
    pub shadow: bool,
    pub body_color: [u8; 4],
    /// 3D: a .glb / .gltf to use instead of the built-in model (empty: none).
    pub model_file: String,
    /// 3D: which model (none: saved before there was a choice, so the file
    /// if there is one).
    pub model3d: Option<Model3D>,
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
            keyboard: KeyboardPreset::Gaming,
            show_keyboard: true,
            show_mouse: true,
            games: String::new(),
            model: PadModel::XboxSeries,
            paddles: [PADDLE_OWN; 4],
            view: View3D::Front,
            tilt: true,
            shadow: true,
            body_color: [0, 0, 0, 0],
            model_file: String::new(),
            model3d: None,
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

/// Loads a saved config, turning earlier versions' layouts into the new
/// settings (for `CaptureKind`'s `deserialize_with`).
pub fn load_config<'de, D: serde::Deserializer<'de>>(d: D) -> Result<InputOverlayConfig, D::Error> {
    InputOverlayConfig::deserialize(d).map(InputOverlayConfig::migrated)
}

impl InputOverlayConfig {
    /// Earlier versions' layouts as the new settings.
    pub fn migrated(mut self) -> Self {
        match self.layout {
            OverlayLayout::Wasd => {
                self.layout = OverlayLayout::KeyboardMouse;
                self.keyboard = KeyboardPreset::Wasd;
            }
            OverlayLayout::Mouse => {
                self.layout = OverlayLayout::KeyboardMouse;
                self.show_keyboard = false;
                self.show_mouse = true;
            }
            OverlayLayout::Xbox => {
                self.layout = OverlayLayout::Controller;
                self.model = PadModel::XboxSeries;
            }
            OverlayLayout::PlayStation => {
                self.layout = OverlayLayout::Controller;
                self.model = PadModel::DualSense;
            }
            _ => {}
        }
        if !self.show_keyboard && !self.show_mouse {
            self.show_keyboard = true;
        }
        self
    }

    pub fn draws_3d(&self) -> bool {
        self.style == OverlayStyle::Model3D
    }

    /// Which 3D model is picked.
    pub fn shape3d(&self) -> Model3D {
        self.model3d.unwrap_or(if self.model_file.is_empty() {
            Model3D::Built
        } else {
            Model3D::File
        })
    }

    /// The 3D model choice as the Properties window's list value.
    pub fn model3d_key(&self) -> &'static str {
        match self.shape3d() {
            Model3D::Built => self.model.key(),
            Model3D::TrainerPs => "trainer_ps",
            Model3D::TrainerXbox => "trainer_xbox",
            Model3D::File => "file",
        }
    }

    /// As settings for the Properties window (colours the OBS way,
    /// 0xAABBGGRR, like the other colour pickers there).
    pub fn to_settings(&self) -> serde_json::Value {
        serde_json::json!({
            "style": self.style.key(),
            "trail": self.trail,
            "layout": self.layout.key(),
            "keyboard": self.keyboard.key(),
            "show_keyboard": self.show_keyboard,
            "show_mouse": self.show_mouse,
            "games": self.games,
            "model": self.model.key(),
            "paddle_1": self.paddles[0],
            "paddle_2": self.paddles[1],
            "paddle_3": self.paddles[2],
            "paddle_4": self.paddles[3],
            "view": self.view.key(),
            "tilt": self.tilt,
            "shadow": self.shadow,
            "custom_body": self.body_color[3] > 0,
            "body_color": obs_color([self.body_color[0], self.body_color[1], self.body_color[2], 255]),
            "model_file": self.model_file,
            "model3d": self.model3d_key(),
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
        let mut next = self.with_settings_raw(v, color).migrated();
        // Switching style with the other style's default accent: take this
        // style's default (the trainer's teal / OBS Next's cyan).
        if next.style != self.style && next.pressed_color == self.style.accent() {
            next.pressed_color = next.style.accent();
        }
        // Another model: its paddles start as their own again.
        if next.model != self.model {
            next.paddles = [PADDLE_OWN; 4];
        }
        next
    }

    fn with_settings_raw(
        &self,
        v: &serde_json::Value,
        color: impl Fn(&str, [u8; 4]) -> [u8; 4],
    ) -> Self {
        let str_of = |k: &str| v.get(k).and_then(|l| l.as_str());
        let bool_of = |k: &str, old: bool| v.get(k).and_then(|t| t.as_bool()).unwrap_or(old);
        let mut paddles = self.paddles;
        for (i, p) in paddles.iter_mut().enumerate() {
            if let Some(n) = v.get(format!("paddle_{}", i + 1)).and_then(|n| n.as_i64()) {
                *p = (n as i32).clamp(PADDLE_OWN, std_pad::STANDARD as i32 - 1);
            }
        }
        let custom_body = bool_of("custom_body", self.body_color[3] > 0);
        let body_color = if custom_body {
            let mut c = color("body_color", self.body_color);
            c[3] = 255;
            c
        } else {
            [0, 0, 0, 0]
        };
        // The flat style's model list and the 3D one: whichever changed.
        let mut model = self.model;
        let mut model3d = self.model3d;
        if let Some(m) = str_of("model").and_then(PadModel::from_key) {
            if m != self.model {
                model = m;
                model3d = Some(Model3D::Built);
            }
        }
        if let Some(k) = str_of("model3d") {
            if k != self.model3d_key() {
                match k {
                    "trainer_ps" => {
                        model3d = Some(Model3D::TrainerPs);
                        model = PadModel::DualShock4;
                    }
                    "trainer_xbox" => {
                        model3d = Some(Model3D::TrainerXbox);
                        model = PadModel::XboxSeries;
                    }
                    "file" => model3d = Some(Model3D::File),
                    k => {
                        if let Some(m) = PadModel::from_key(k) {
                            model = m;
                            model3d = Some(Model3D::Built);
                        }
                    }
                }
            }
        }
        Self {
            style: str_of("style").map(OverlayStyle::from_key).unwrap_or(self.style),
            trail: bool_of("trail", self.trail),
            layout: str_of("layout").map(OverlayLayout::from_key).unwrap_or(self.layout),
            keyboard: str_of("keyboard")
                .and_then(KeyboardPreset::from_key)
                .unwrap_or(self.keyboard),
            show_keyboard: bool_of("show_keyboard", self.show_keyboard),
            show_mouse: bool_of("show_mouse", self.show_mouse),
            games: str_of("games").map(str::to_string).unwrap_or_else(|| self.games.clone()),
            model,
            model3d,
            paddles,
            view: str_of("view").and_then(View3D::from_key).unwrap_or(self.view),
            tilt: bool_of("tilt", self.tilt),
            shadow: bool_of("shadow", self.shadow),
            body_color,
            model_file: str_of("model_file")
                .map(|s| s.trim().trim_matches('"').to_string())
                .unwrap_or_else(|| self.model_file.clone()),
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

    /// The button a paddle lights with (`paddles` index → `std_pad` index).
    pub fn paddle_button(&self, i: usize) -> usize {
        match self.paddles.get(i).copied().unwrap_or(PADDLE_OWN) {
            n if n >= 0 => n as usize,
            _ => std_pad::PADDLE1 + i.min(3),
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
    /// A controller's shell: model, where its origin is (px) and px per mm.
    Body(PadModel, f32, f32, f32),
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

/// A face button's own colour, from its label (letters: Xbox, symbols:
/// PlayStation).
fn face_lit(el: &El) -> Option<[u8; 4]> {
    let Bind::Button(b) = el.bind else {
        return None;
    };
    let ps = match el.mark {
        Mark::Cross | Mark::Ring | Mark::Square | Mark::Triangle => true,
        Mark::Text("A" | "B" | "X" | "Y") => false,
        _ => return None,
    };
    pad_models::lit_color(ps, b).map(|c| [c[0], c[1], c[2], 255])
}

#[derive(Debug, Clone, Copy)]
struct El {
    shape: Shape,
    bind: Bind,
    mark: Mark,
    /// Lights only while a game is in front (full keyboards' letters).
    private: bool,
}

struct Layout {
    width: f32,
    height: f32,
    elements: Vec<El>,
    /// Controllers: where "not connected" goes (between the grips).
    notice_y: f32,
}

const VK_LBUTTON: u32 = 0x01;
const VK_RBUTTON: u32 = 0x02;
const VK_XBUTTON1: u32 = 0x05;
const VK_XBUTTON2: u32 = 0x06;

/// Keyboard grid unit (px at scale 1) and the margin around everything.
const U: f32 = 50.0;
const MARGIN: f32 = 10.0;

fn key(x: f32, y: f32, w: f32, vk: u32, label: &'static str) -> El {
    key_wh(x, y, w, 1.0, vk, label, false)
}

/// A key `w` × `h` units at grid (x, y); `private`: lights only while a
/// game is in front.
fn key_wh(x: f32, y: f32, w: f32, h: f32, vk: u32, label: &'static str, private: bool) -> El {
    El {
        shape: Shape::Rect(
            MARGIN + x * U + 3.0,
            MARGIN + y * U + 3.0,
            w * U - 6.0,
            h * U - 6.0,
            8.0,
        ),
        bind: Bind::Key(vk),
        mark: Mark::Text(label),
        private,
    }
}

fn el(shape: Shape, bind: Bind, mark: Mark) -> El {
    El {
        shape,
        bind,
        mark,
        private: false,
    }
}

/// A mouse at grid position (x, y), `w` × `h` units.
fn mouse(out: &mut Vec<El>, x: f32, y: f32, w: f32, h: f32) {
    let (x0, y0) = (MARGIN + x * U, MARGIN + y * U);
    let (mw, mh) = (w * U, h * U);
    let half = mw / 2.0;
    out.push(el(Shape::Rect(x0, y0, mw, mh, mw * 0.45), Bind::None, Mark::None));
    let bh = mh * 0.4;
    out.push(el(
        Shape::Rect(x0 + 5.0, y0 + 5.0, half - 8.0, bh, 14.0),
        Bind::Key(VK_LBUTTON),
        Mark::Text("L"),
    ));
    out.push(el(
        Shape::Rect(x0 + half + 3.0, y0 + 5.0, half - 8.0, bh, 14.0),
        Bind::Key(VK_RBUTTON),
        Mark::Text("R"),
    ));
    // Wheel (click / scroll), between the buttons.
    out.push(el(
        Shape::Rect(x0 + half - 6.0, y0 + bh * 0.25, 12.0, bh * 0.55, 6.0),
        Bind::Wheel,
        Mark::None,
    ));
    // Movement.
    out.push(el(
        Shape::Circle(x0 + half, y0 + mh * 0.72, mw * 0.2),
        Bind::Motion,
        Mark::None,
    ));
    // Side buttons on the left edge.
    let sy = y0 + bh + 18.0;
    out.push(el(
        Shape::Rect(x0 + 6.0, sy, 14.0, mh * 0.13, 6.0),
        Bind::Key(VK_XBUTTON2),
        Mark::None,
    ));
    out.push(el(
        Shape::Rect(x0 + 6.0, sy + mh * 0.13 + 6.0, 14.0, mh * 0.13, 6.0),
        Bind::Key(VK_XBUTTON1),
        Mark::None,
    ));
}

/// One keyboard key: label, virtual key, width (units). vk 0: a gap.
type K = (&'static str, u32, f32);

/// Letters, digits and punctuation: what typing shows. Lit on the full
/// keyboards only while a game is in front.
fn is_text_key(vk: u32) -> bool {
    matches!(vk, 0x30..=0x39 | 0x41..=0x5A | 0x60..=0x6F | 0xBA..=0xC0 | 0xDB..=0xDE | 0xE2)
}

/// A row of keys from grid (x, y). Returns where it ends.
fn row(e: &mut Vec<El>, x: f32, y: f32, keys: &[K], private: bool) -> f32 {
    let mut x = x;
    for &(label, vk, w) in keys {
        if vk != 0 {
            e.push(key_wh(x, y, w, 1.0, vk, label, private && is_text_key(vk)));
        }
        x += w;
    }
    x
}

const NUM_ROW: [K; 13] = [
    ("1", 0x31, 1.0),
    ("2", 0x32, 1.0),
    ("3", 0x33, 1.0),
    ("4", 0x34, 1.0),
    ("5", 0x35, 1.0),
    ("6", 0x36, 1.0),
    ("7", 0x37, 1.0),
    ("8", 0x38, 1.0),
    ("9", 0x39, 1.0),
    ("0", 0x30, 1.0),
    ("-", 0xBD, 1.0),
    ("=", 0xBB, 1.0),
    ("Backspace", 0x08, 2.0),
];
const TOP_ROW: [K; 14] = [
    ("Tab", 0x09, 1.5),
    ("Q", 0x51, 1.0),
    ("W", 0x57, 1.0),
    ("E", 0x45, 1.0),
    ("R", 0x52, 1.0),
    ("T", 0x54, 1.0),
    ("Y", 0x59, 1.0),
    ("U", 0x55, 1.0),
    ("I", 0x49, 1.0),
    ("O", 0x4F, 1.0),
    ("P", 0x50, 1.0),
    ("[", 0xDB, 1.0),
    ("]", 0xDD, 1.0),
    ("\\", 0xDC, 1.5),
];
const HOME_ROW: [K; 13] = [
    ("Caps", 0x14, 1.75),
    ("A", 0x41, 1.0),
    ("S", 0x53, 1.0),
    ("D", 0x44, 1.0),
    ("F", 0x46, 1.0),
    ("G", 0x47, 1.0),
    ("H", 0x48, 1.0),
    ("J", 0x4A, 1.0),
    ("K", 0x4B, 1.0),
    ("L", 0x4C, 1.0),
    (";", 0xBA, 1.0),
    ("'", 0xDE, 1.0),
    ("Enter", 0x0D, 2.25),
];
const SHIFT_KEYS: [K; 11] = [
    ("Shift", 0xA0, 2.25),
    ("Z", 0x5A, 1.0),
    ("X", 0x58, 1.0),
    ("C", 0x43, 1.0),
    ("V", 0x56, 1.0),
    ("B", 0x42, 1.0),
    ("N", 0x4E, 1.0),
    ("M", 0x4D, 1.0),
    (",", 0xBC, 1.0),
    (".", 0xBE, 1.0),
    ("/", 0xBF, 1.0),
];
const FKEYS: [(&str, u32); 12] = [
    ("F1", 0x70),
    ("F2", 0x71),
    ("F3", 0x72),
    ("F4", 0x73),
    ("F5", 0x74),
    ("F6", 0x75),
    ("F7", 0x76),
    ("F8", 0x77),
    ("F9", 0x78),
    ("F10", 0x79),
    ("F11", 0x7A),
    ("F12", 0x7B),
];

/// The main block (number row to space bar) at grid (x, y), 15 units wide.
/// `esc_first`: Esc in place of the backtick (60% / 65% / 75% boards).
/// `compact_right`: the right side shrunk for arrows (65% / 75%).
fn main_block(e: &mut Vec<El>, x: f32, y: f32, esc_first: bool, compact_right: bool) {
    let first: K = if esc_first {
        ("Esc", 0x1B, 1.0)
    } else {
        ("`", 0xC0, 1.0)
    };
    let x1 = row(e, x, y, &[first], true);
    row(e, x1, y, &NUM_ROW, true);
    row(e, x, y + 1.0, &TOP_ROW, true);
    row(e, x, y + 2.0, &HOME_ROW, true);
    let x3 = row(e, x, y + 3.0, &SHIFT_KEYS, true);
    let rshift = if compact_right { 1.75 } else { 2.75 };
    row(e, x3, y + 3.0, &[("Shift", 0xA1, rshift)], true);
    if compact_right {
        row(
            e,
            x,
            y + 4.0,
            &[
                ("Ctrl", 0xA2, 1.25),
                ("Win", 0x5B, 1.25),
                ("Alt", 0xA4, 1.25),
                ("Space", 0x20, 6.25),
                ("Alt", 0xA5, 1.0),
                ("Ctrl", 0xA3, 1.0),
            ],
            true,
        );
    } else {
        row(
            e,
            x,
            y + 4.0,
            &[
                ("Ctrl", 0xA2, 1.25),
                ("Win", 0x5B, 1.25),
                ("Alt", 0xA4, 1.25),
                ("Space", 0x20, 6.25),
                ("Alt", 0xA5, 1.25),
                ("Win", 0x5C, 1.25),
                ("Menu", 0x5D, 1.25),
                ("Ctrl", 0xA3, 1.25),
            ],
            true,
        );
    }
}

/// Arrows with the up arrow at grid (x + 1, y) and the rest below it.
fn arrows(e: &mut Vec<El>, x: f32, y: f32) {
    e.push(key(x + 1.0, y, 1.0, 0x26, "↑"));
    e.push(key(x, y + 1.0, 1.0, 0x25, "←"));
    e.push(key(x + 1.0, y + 1.0, 1.0, 0x28, "↓"));
    e.push(key(x + 2.0, y + 1.0, 1.0, 0x27, "→"));
}

/// A keyboard preset's keys. Returns (width, height) in units.
fn keyboard(e: &mut Vec<El>, preset: KeyboardPreset) -> (f32, f32) {
    match preset {
        KeyboardPreset::Gaming => {
            e.push(key(0.0, 0.0, 1.0, 0x1B, "Esc"));
            for (i, (vk, l)) in [(0x31, "1"), (0x32, "2"), (0x33, "3"), (0x34, "4"), (0x35, "5")]
                .into_iter()
                .enumerate()
            {
                e.push(key(1.0 + i as f32, 0.0, 1.0, vk, l));
            }
            e.push(key(0.0, 1.0, 1.5, 0x09, "Tab"));
            for (i, (vk, l)) in [(0x51, "Q"), (0x57, "W"), (0x45, "E"), (0x52, "R"), (0x54, "T")]
                .into_iter()
                .enumerate()
            {
                e.push(key(1.5 + i as f32, 1.0, 1.0, vk, l));
            }
            e.push(key(0.0, 2.0, 1.75, 0x14, "Caps"));
            for (i, (vk, l)) in [(0x41, "A"), (0x53, "S"), (0x44, "D"), (0x46, "F"), (0x47, "G")]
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
            (6.5, 5.0)
        }
        KeyboardPreset::Wasd => {
            e.push(key(1.0, 0.0, 1.0, 0x57, "W"));
            e.push(key(0.0, 1.0, 1.0, 0x41, "A"));
            e.push(key(1.0, 1.0, 1.0, 0x53, "S"));
            e.push(key(2.0, 1.0, 1.0, 0x44, "D"));
            e.push(key(0.0, 2.0, 1.5, 0x10, "Shift"));
            e.push(key(1.5, 2.0, 1.5, 0x11, "Ctrl"));
            e.push(key(0.0, 3.0, 3.0, 0x20, "Space"));
            (3.0, 4.0)
        }
        KeyboardPreset::Sixty => {
            main_block(e, 0.0, 0.0, true, false);
            (15.0, 5.0)
        }
        KeyboardPreset::SixtyFive | KeyboardPreset::SeventyFive => {
            let y = if preset == KeyboardPreset::SeventyFive {
                e.push(key(0.0, 0.0, 1.0, 0x1B, "Esc"));
                for (i, (l, vk)) in FKEYS.into_iter().enumerate() {
                    // Groups of four, a small gap between them.
                    let gx = 1.25 + i as f32 + (i / 4) as f32 * 0.25;
                    e.push(key(gx, 0.0, 1.0, vk, l));
                }
                e.push(key(15.0, 0.0, 1.0, 0x2C, "PrtSc"));
                1.25
            } else {
                0.0
            };
            main_block(e, 0.0, y, preset == KeyboardPreset::SixtyFive, true);
            e.push(key(15.0, y, 1.0, 0x2E, "Del"));
            e.push(key(15.0, y + 1.0, 1.0, 0x21, "PgUp"));
            e.push(key(15.0, y + 2.0, 1.0, 0x22, "PgDn"));
            e.push(key(15.0, y + 3.0, 1.0, 0x23, "End"));
            arrows(e, 13.0, y + 3.0);
            (16.0, y + 5.0)
        }
        KeyboardPreset::Tkl | KeyboardPreset::Full => {
            e.push(key(0.0, 0.0, 1.0, 0x1B, "Esc"));
            for (i, (l, vk)) in FKEYS.into_iter().enumerate() {
                let gx = 2.0 + i as f32 + (i / 4) as f32 * 0.5;
                e.push(key(gx, 0.0, 1.0, vk, l));
            }
            let y = 1.25;
            main_block(e, 0.0, y, false, false);
            let nx = 15.25;
            for (i, (l, vk)) in [("PrtSc", 0x2C), ("ScrLk", 0x91), ("Pause", 0x13)]
                .into_iter()
                .enumerate()
            {
                e.push(key(nx + i as f32, 0.0, 1.0, vk, l));
            }
            for (i, (l, vk)) in [("Ins", 0x2D), ("Home", 0x24), ("PgUp", 0x21)]
                .into_iter()
                .enumerate()
            {
                e.push(key(nx + i as f32, y, 1.0, vk, l));
            }
            for (i, (l, vk)) in [("Del", 0x2E), ("End", 0x23), ("PgDn", 0x22)]
                .into_iter()
                .enumerate()
            {
                e.push(key(nx + i as f32, y + 1.0, 1.0, vk, l));
            }
            arrows(e, nx, y + 3.0);
            if preset == KeyboardPreset::Tkl {
                return (nx + 3.0, y + 5.0);
            }
            let px = nx + 3.25;
            let np = |e: &mut Vec<El>, x: f32, yy: f32, w: f32, h: f32, vk: u32, l: &'static str| {
                e.push(key_wh(px + x, y + yy, w, h, vk, l, is_text_key(vk)));
            };
            np(e, 0.0, 0.0, 1.0, 1.0, 0x90, "Num");
            np(e, 1.0, 0.0, 1.0, 1.0, 0x6F, "/");
            np(e, 2.0, 0.0, 1.0, 1.0, 0x6A, "*");
            np(e, 3.0, 0.0, 1.0, 1.0, 0x6D, "-");
            for (i, (vk, l)) in [(0x67, "7"), (0x68, "8"), (0x69, "9")].into_iter().enumerate() {
                np(e, i as f32, 1.0, 1.0, 1.0, vk, l);
            }
            np(e, 3.0, 1.0, 1.0, 2.0, 0x6B, "+");
            for (i, (vk, l)) in [(0x64, "4"), (0x65, "5"), (0x66, "6")].into_iter().enumerate() {
                np(e, i as f32, 2.0, 1.0, 1.0, vk, l);
            }
            for (i, (vk, l)) in [(0x61, "1"), (0x62, "2"), (0x63, "3")].into_iter().enumerate() {
                np(e, i as f32, 3.0, 1.0, 1.0, vk, l);
            }
            np(e, 3.0, 3.0, 1.0, 2.0, global_input::VK_NUMPAD_ENTER, "Enter");
            np(e, 0.0, 4.0, 2.0, 1.0, 0x60, "0");
            np(e, 2.0, 4.0, 1.0, 1.0, 0x6E, ".");
            (px + 4.0, y + 5.0)
        }
    }
}

/// A key of a keyboard preset, for the 3D style: where it is (key units),
/// what it reads and lights with.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cap {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub vk: u32,
    pub label: &'static str,
    pub private: bool,
}

/// A keyboard preset's keys and its size (units).
pub(crate) fn keycaps(preset: KeyboardPreset) -> (Vec<Cap>, f32, f32) {
    let mut e = Vec::new();
    let (w, h) = keyboard(&mut e, preset);
    let caps = e
        .iter()
        .filter_map(|el| match (el.shape, el.bind, el.mark) {
            (Shape::Rect(x, y, kw, kh, _), Bind::Key(vk), Mark::Text(label)) => Some(Cap {
                x: (x - 3.0 - MARGIN) / U,
                y: (y - 3.0 - MARGIN) / U,
                w: (kw + 6.0) / U,
                h: (kh + 6.0) / U,
                vk,
                label,
                private: el.private,
            }),
            _ => None,
        })
        .collect();
    (caps, w, h)
}

fn layout(cfg: &InputOverlayConfig) -> Layout {
    if cfg.layout.is_pad() {
        return pad_layout(cfg);
    }
    let mut e = Vec::new();
    let (kw, kh) = if cfg.show_keyboard || !cfg.show_mouse {
        keyboard(&mut e, cfg.keyboard)
    } else {
        (0.0, 0.0)
    };
    let mut w = kw;
    let mut h = kh;
    if cfg.show_mouse {
        // Beside the keyboard, as tall as it (within reason).
        let (mw, mh) = if kh > 0.0 {
            (2.4, (kh - 0.2).clamp(3.6, 4.5))
        } else {
            (2.4, 4.0)
        };
        let mx = if kw > 0.0 { kw + 0.6 } else { 0.0 };
        let my = if kh > mh { kh - mh } else { 0.0 };
        mouse(&mut e, mx, my + if kh > 0.0 && kh <= mh { 0.3 } else { 0.0 }, mw, mh);
        w = mx + mw;
        h = h.max(mh + if kh > 0.0 && kh <= mh { 0.3 } else { 0.0 });
    }
    Layout {
        width: w * U + 2.0 * MARGIN,
        height: h * U + 2.0 * MARGIN,
        elements: e,
        notice_y: 0.0,
    }
}

/// Pixels per millimetre for flat controllers at drawing size 1.
const PAD_K: f32 = 2.8;

/// A controller model, flat, from its spec.
fn pad_layout(cfg: &InputOverlayConfig) -> Layout {
    let spec: &PadSpec = cfg.model.spec();
    let ps = spec.ps;
    let (x0, y0, x1, y1) = spec.bounds();
    let k = PAD_K;
    let (ox, oy) = (MARGIN - x0 * k, MARGIN - y0 * k);
    let at = |(x, y): (f32, f32)| (ox + x * k, oy + y * k);
    let rect = |(cx, cy): (f32, f32), w: f32, h: f32, r: f32| {
        let (px, py) = at((cx, cy));
        Shape::Rect(px - w * k / 2.0, py - h * k / 2.0, w * k, h * k, r * k)
    };
    let circle = |c: (f32, f32), r: f32| {
        let (px, py) = at(c);
        Shape::Circle(px, py, r * k)
    };
    let mut e = Vec::new();
    let text = |t: &'static str| Mark::Text(t);
    let top = spec.top();
    // Triggers (behind the shell's top edge) and bumpers.
    let (lt, rt, lb, rb) = if ps {
        ("L2", "R2", "L1", "R1")
    } else {
        ("LT", "RT", "LB", "RB")
    };
    let (tx, tw) = spec.trigger;
    e.push(el(rect((tx, top - 9.0), tw, 10.0, 3.0), Bind::Trigger(false), text(lt)));
    e.push(el(rect((-tx, top - 9.0), tw, 10.0, 3.0), Bind::Trigger(true), text(rt)));
    // Back paddles peek out under the grips (they're behind the shell).
    let back: Vec<(usize, &pad_models::Paddle)> = spec
        .paddles
        .iter()
        .enumerate()
        .filter(|(_, p)| p.back)
        .collect();
    // Spread out from the middle, inner ones first on each side.
    let strip = y1 + 3.0;
    for side in [-1.0f32, 1.0] {
        let mut mine: Vec<&(usize, &pad_models::Paddle)> =
            back.iter().filter(|(_, p)| p.pos.0.signum() == side).collect();
        mine.sort_by(|a, b| a.1.pos.0.abs().total_cmp(&b.1.pos.0.abs()));
        for (j, &&(i, p)) in mine.iter().enumerate() {
            e.push(el(
                rect((side * (24.0 + 21.0 * j as f32), strip + 4.0), 18.0, 7.0, 3.5),
                Bind::Button(cfg.paddle_button(i)),
                text(p.label),
            ));
        }
    }
    e.push(el(
        Shape::Body(cfg.model, ox, oy, k),
        Bind::None,
        Mark::None,
    ));
    let (bx, bw) = spec.bumper;
    e.push(el(rect((bx, top - 1.0), bw, 7.5, 3.5), Bind::Button(std_pad::LB), text(lb)));
    e.push(el(rect((-bx, top - 1.0), bw, 7.5, 3.5), Bind::Button(std_pad::RB), text(rb)));
    if let Some((c, w, h)) = spec.touchpad {
        e.push(el(rect(c, w, h, 4.0), Bind::Button(std_pad::TOUCHPAD), Mark::None));
    }
    // Sticks.
    let well = spec.well;
    e.push(el(circle(spec.lstick, well), Bind::Stick(false, std_pad::LS), Mark::None));
    e.push(el(circle(spec.rstick, well), Bind::Stick(true, std_pad::RS), Mark::None));
    // D-pad.
    let s = spec.dpad_size;
    let (dx, dy) = spec.dpad;
    if matches!(spec.dpad_kind, pad_models::DpadKind::Disc | pad_models::DpadKind::Hybrid) {
        e.push(el(circle(spec.dpad, s * 0.56), Bind::None, Mark::None));
    }
    let arm = s * 0.36;
    let len = s / 2.0 - s * 0.16;
    let mid = s * 0.16 + len / 2.0;
    for (c, w, h, mask) in [
        ((dx, dy - mid), arm, len, std_pad::UP),
        ((dx, dy + mid), arm, len, std_pad::DOWN),
        ((dx - mid, dy), len, arm, std_pad::LEFT),
        ((dx + mid, dy), len, arm, std_pad::RIGHT),
    ] {
        e.push(el(rect(c, w, h, 1.6), Bind::Button(mask), Mark::None));
    }
    // Face buttons.
    for (mask, (fx, fy)) in pad_models::face_buttons(spec) {
        let mark = match (ps, mask) {
            (true, std_pad::Y) => Mark::Triangle,
            (true, std_pad::A) => Mark::Cross,
            (true, std_pad::X) => Mark::Square,
            (true, _) => Mark::Ring,
            (false, std_pad::Y) => text("Y"),
            (false, std_pad::A) => text("A"),
            (false, std_pad::X) => text("X"),
            (false, _) => text("B"),
        };
        e.push(el(
            circle((spec.face.0 + fx, spec.face.1 + fy), spec.face_r),
            Bind::Button(mask),
            mark,
        ));
    }
    // View / menu / share / home / mute.
    for sm in spec.small {
        let shape = match sm.shape {
            pad_models::SmallShape::Round(r) => circle(sm.pos, r),
            pad_models::SmallShape::Pill(w, h) => rect(sm.pos, w, h, w.min(h) / 2.0),
        };
        let bind = sm.button.map(Bind::Button).unwrap_or(Bind::None);
        e.push(el(shape, bind, Mark::None));
    }
    // Front extra buttons (DualSense Edge Fn).
    for (i, p) in spec.paddles.iter().enumerate().filter(|(_, p)| !p.back) {
        e.push(el(
            rect(p.pos, p.size.0, p.size.1, p.size.1 / 2.0),
            Bind::Button(cfg.paddle_button(i)),
            Mark::None,
        ));
    }
    let extra = if back.is_empty() { 0.0 } else { 11.0 };
    Layout {
        width: (x1 - x0) * k + 2.0 * MARGIN,
        height: (y1 - y0 + extra) * k + 2.0 * MARGIN,
        elements: e,
        notice_y: oy + (spec.chin() + 9.0) * k,
    }
}

// ---- Input -----------------------------------------------------------------

/// What the overlay shows right now (compared to skip redraws).
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct InputState {
    /// Held keys / mouse buttons (virtual-key bitset).
    pub keys: [u64; 4],
    pub pad: Option<Pad>,
    /// Scrolling: -1 up, 1 down, 0 still.
    pub wheel: i8,
    /// Movement dot offset, -80–80 each way.
    pub motion: (i16, i16),
    /// A game is in front (full keyboards light their letters).
    pub game: bool,
}

impl InputState {
    fn key(&self, vk: u32) -> bool {
        let vk = vk as usize & 255;
        self.keys[vk / 64] & (1 << (vk % 64)) != 0
    }
}

/// Turns the shared input into what this overlay draws: wheel flashes and
/// a smoothed movement dot.
pub(crate) struct Tracker {
    pad: Option<usize>,
    /// Full keyboard: check whether a game is in front (with these extra
    /// program names).
    games: Option<String>,
    last: Option<(f64, f64, f64)>,
    wheel_dir: i8,
    wheel_until: Option<std::time::Instant>,
    velocity: (f64, f64),
}

impl Tracker {
    pub(crate) fn new(config: &InputOverlayConfig) -> Self {
        Self {
            pad: config.layout.is_pad().then_some(config.pad as usize),
            games: (!config.layout.is_pad() && config.show_keyboard && config.keyboard.is_full())
                .then(|| config.games.clone()),
            last: None,
            wheel_dir: 0,
            wheel_until: None,
            velocity: (0.0, 0.0),
        }
    }

    /// Called every tick (~8 ms).
    /// `now`: when this frame will be shown; `dt`: seconds since the last.
    pub(crate) fn read(&mut self, now: Instant, dt: f64) -> InputState {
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
            game: self
                .games
                .as_deref()
                .is_some_and(super::focus::game_focused),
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

    /// Premultiplied BGRA bytes: the compositor takes transparent sources
    /// that way (it un-premultiplies them), so soft edges keep their colour.
    fn to_bgra(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len() * 4);
        for p in &self.px {
            let a = p[3].clamp(0.0, 1.0);
            let q = |c: f32| (c.clamp(0.0, a) * 255.0 + 0.5) as u8;
            out.extend_from_slice(&[q(p[2]), q(p[1]), q(p[0]), (a * 255.0 + 0.5) as u8]);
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
        Shape::Body(m, ox, oy, k) => {
            let k = k * s;
            m.spec().outline_sd(((x - ox * s) / k, (y - oy * s) / k)) * k
        }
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
        Shape::Body(m, ox, oy, k) => {
            let (x0, y0, x1, y1) = m.spec().bounds();
            (
                (ox + x0 * k) * s - 1.0,
                (oy + y0 * k) * s - 1.0,
                (ox + x1 * k) * s + 1.0,
                (oy + y1 * k) * s + 1.0,
            )
        }
    }
}

fn shape_center(shape: Shape) -> (f32, f32, f32, f32) {
    match shape {
        Shape::Rect(x, y, w, h, _) => (x + w / 2.0, y + h / 2.0, w, h),
        Shape::Circle(cx, cy, r) => (cx, cy, r * 2.0, r * 2.0),
        Shape::Body(_, ox, oy, _) => (ox, oy, 0.0, 0.0),
    }
}

/// Text drawing (Segoe UI Semibold on Windows, egui's font otherwise).
pub(crate) struct Font(pub(crate) ab_glyph::FontArc);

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
                    Bind::Key(_) if el.private && !st.game => false,
                    Bind::Key(vk) => st.key(vk),
                    Bind::Button(i) => pad.buttons[i] > 0.5,
                    _ => false,
                };
                // Face buttons light in their own colour (green A, blue
                // cross...); everything else in the pressed colour.
                let lit = face_lit(el).unwrap_or(cfg.pressed_color);
                let color = if down { lit } else { cfg.key_color };
                c.paint(bbox, color, |x, y| fill(sd(x, y)));
                c.paint(bbox, cfg.outline_color, |x, y| outline(sd(x, y), line));
                // Labels on pressed keys use the key colour for contrast.
                let ink = if down {
                    contrast(lit, cfg.text_color)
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
                layout.notice_y * s,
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
        if config.draws_3d() {
            let font = font.get_or_insert_with(Font::load);
            super::pad3d::run(config, &shared, &frame, &stop, font.as_ref().map(|f| &f.0));
        } else if config.style == OverlayStyle::Trainer {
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

/// The flat style for `config` (the 3D style's fallback without a GPU).
pub(crate) fn run_flat(
    config: InputOverlayConfig,
    shared: &Mutex<InputOverlayConfig>,
    frame: &Mutex<CapturedFrame>,
    stop: &AtomicBool,
) {
    let font = Font::load();
    run_native(config, shared, frame, stop, font.as_ref());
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
    let layout = layout(&config);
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
        c.layout = OverlayLayout::Controller;
        c.model = PadModel::DualSenseEdge;
        c.style = OverlayStyle::Trainer;
        c.keyboard = KeyboardPreset::Tkl;
        c.show_mouse = false;
        c.games = "valorant".into();
        c.paddles = [std_pad::A as i32, PADDLE_OWN, 3, PADDLE_OWN];
        c.view = View3D::Back;
        c.tilt = false;
        c.body_color = [10, 20, 30, 255];
        c.model_file = "C:\\pads\\mine.glb".into();
        c.model3d = Some(Model3D::File);
        c.trail = false;
        c.pad = 2;
        c.pressed_color = [1, 2, 3, 4];
        let mut base = InputOverlayConfig::default();
        base.model = PadModel::DualSenseEdge;
        let back = base.with_settings(&c.to_settings());
        assert_eq!(back, c);
        // Saved before the 3D model choice: a file means the file.
        let mut old = c.clone();
        old.model3d = None;
        assert_eq!(old.shape3d(), Model3D::File);
        // Picking the aim trainer's PlayStation pad, then a built-in one.
        let t = base.with_settings(&serde_json::json!({ "model3d": "trainer_ps" }));
        assert_eq!((t.shape3d(), t.model), (Model3D::TrainerPs, PadModel::DualShock4));
        let s = t.with_settings(&serde_json::json!({ "model3d": "xbox_one", "model": "dualshock4" }));
        assert_eq!((s.shape3d(), s.model), (Model3D::Built, PadModel::XboxOne));
        // The flat style's list changing takes over.
        let f = s.with_settings(&serde_json::json!({ "model3d": "xbox_one", "model": "dualsense" }));
        assert_eq!((f.shape3d(), f.model), (Model3D::Built, PadModel::DualSense));
        // Switching style swaps a default accent, keeps a custom one.
        let d = InputOverlayConfig::default();
        let t = d.with_settings(&serde_json::json!({ "style": "trainer" }));
        assert_eq!(t.pressed_color, [0x4f, 0xd1, 0xc5, 255]);
        let n = c.with_settings(&serde_json::json!({ "style": "native" }));
        assert_eq!(n.pressed_color, [1, 2, 3, 4]);
        // Body colour off: the model's own.
        let off = c.with_settings(&serde_json::json!({ "custom_body": false }));
        assert_eq!(off.body_color[3], 0);
    }

    #[test]
    fn earlier_layouts_load_as_new_settings() {
        let load = |v: serde_json::Value| load_config(v).unwrap();
        let x = load(serde_json::json!({ "layout": "Xbox" }));
        assert_eq!((x.layout, x.model), (OverlayLayout::Controller, PadModel::XboxSeries));
        let p = load(serde_json::json!({ "layout": "PlayStation", "pad": 1 }));
        assert_eq!((p.layout, p.model, p.pad), (OverlayLayout::Controller, PadModel::DualSense, 1));
        let w = load(serde_json::json!({ "layout": "Wasd" }));
        assert_eq!((w.layout, w.keyboard), (OverlayLayout::KeyboardMouse, KeyboardPreset::Wasd));
        let m = load(serde_json::json!({ "layout": "Mouse" }));
        assert!(!m.show_keyboard && m.show_mouse);
        // And through the Properties window's keys.
        let d = InputOverlayConfig::default();
        let m = d.with_settings(&serde_json::json!({ "layout": "mouse" }));
        assert_eq!(m.layout, OverlayLayout::KeyboardMouse);
        assert!(!m.show_keyboard);
        // Never both hidden.
        let none = d.with_settings(&serde_json::json!({ "show_keyboard": false, "show_mouse": false }));
        assert!(none.show_keyboard);
    }

    fn all_pressed() -> InputState {
        let mut st = InputState::default();
        st.keys = [u64::MAX; 4];
        st.pad = Some(Pad {
            id: String::new(),
            buttons: [1.0; std_pad::COUNT],
            axes: [1.0, -1.0, 0.0, 0.0],
        });
        st.wheel = 1;
        st.motion = (12, -5);
        st
    }

    fn configs() -> Vec<InputOverlayConfig> {
        let mut out = Vec::new();
        for k in KeyboardPreset::ALL {
            for (kb, ms) in [(true, true), (true, false), (false, true)] {
                out.push(InputOverlayConfig {
                    keyboard: k,
                    show_keyboard: kb,
                    show_mouse: ms,
                    scale: 1.0,
                    ..Default::default()
                });
            }
        }
        for m in PadModel::ALL {
            out.push(InputOverlayConfig {
                layout: OverlayLayout::Controller,
                model: m,
                scale: 1.0,
                ..Default::default()
            });
        }
        out
    }

    #[test]
    fn draws_every_layout() {
        for cfg in configs() {
            let lay = layout(&cfg);
            let (w, h, data) = render(&lay, &cfg, &all_pressed(), None);
            assert_eq!(data.len(), (w * h * 4) as usize);
            // Something was drawn, and the corners stay transparent.
            assert!(data.chunks(4).any(|p| p[3] > 0));
            assert_eq!(data[3], 0, "{:?} {:?}", cfg.keyboard, cfg.model);
            // Nothing outside the drawing.
            for e in &lay.elements {
                let (x0, y0, x1, y1) = shape_bbox(e.shape, 1.0);
                assert!(x0 >= -1.5 && y0 >= -1.5, "{:?}", e.shape);
                assert!(x1 <= lay.width + 1.5 && y1 <= lay.height + 1.5, "{:?} {:?}", cfg.model, e.shape);
            }
        }
    }

    /// Flat drawings of every keyboard and controller, as PNGs in
    /// $PAD3D_SHOTS.
    #[test]
    #[ignore]
    fn flat_shots() {
        let dir = std::path::PathBuf::from(std::env::var("PAD3D_SHOTS").expect("PAD3D_SHOTS"));
        let font = Font::load();
        let mut st = all_pressed();
        st.keys = [0; 4];
        for vk in [0x57u32, 0xA0, 0x20, 0x01, 0x26] {
            st.keys[vk as usize / 64] |= 1 << (vk % 64);
        }
        st.game = true;
        if let Some(p) = &mut st.pad {
            p.buttons = [0.0; std_pad::COUNT];
            p.buttons[std_pad::A] = 1.0;
            p.buttons[std_pad::RT] = 0.6;
            p.buttons[std_pad::PADDLE1] = 1.0;
        }
        for (i, cfg) in configs().into_iter().enumerate() {
            if !cfg.show_keyboard && !cfg.layout.is_pad() && i > 2 {
                continue;
            }
            let lay = layout(&cfg);
            let (w, h, data) = render(&lay, &cfg, &st, font.as_ref());
            let name = if cfg.layout.is_pad() {
                format!("flat_{}", cfg.model.key())
            } else {
                format!("flat_kb_{}_{}{}", cfg.keyboard.key(), cfg.show_keyboard as u8, cfg.show_mouse as u8)
            };
            let mut rgb = Vec::new();
            for p in data.chunks_exact(4) {
                let bg = 34.0 * (1.0 - p[3] as f32 / 255.0);
                rgb.extend_from_slice(&[(p[2] as f32 + bg) as u8, (p[1] as f32 + bg) as u8, (p[0] as f32 + bg) as u8]);
            }
            let f = std::fs::File::create(dir.join(format!("{name}.png"))).unwrap();
            let mut e = png::Encoder::new(std::io::BufWriter::new(f), w, h);
            e.set_color(png::ColorType::Rgb);
            e.write_header().unwrap().write_image_data(&rgb).unwrap();
        }
    }

    #[test]
    fn full_keyboards_hide_typing_unless_a_game_is_in_front() {
        let cfg = InputOverlayConfig {
            keyboard: KeyboardPreset::Full,
            show_mouse: false,
            ..Default::default()
        };
        let lay = layout(&cfg);
        let private: Vec<u32> = lay
            .elements
            .iter()
            .filter(|e| e.private)
            .filter_map(|e| match e.bind {
                Bind::Key(vk) => Some(vk),
                _ => None,
            })
            .collect();
        // Letters, digits, punctuation, number pad: private.
        for vk in [0x41, 0x5A, 0x30, 0x39, 0xBC, 0x65, 0x6B] {
            assert!(private.contains(&vk), "{vk:#x}");
        }
        // Modifiers, F-keys, arrows, space: always.
        let public = |vk: u32| {
            lay.elements
                .iter()
                .any(|e| e.bind == Bind::Key(vk) && !e.private)
        };
        for vk in [0x20, 0x70, 0x26, 0xA0, 0xA3, 0x1B, 0x0D] {
            assert!(public(vk), "{vk:#x}");
        }
        // Drawn with "A" held: lit only with a game in front.
        let mut st = InputState::default();
        st.keys[1] |= 1 << (0x41 - 64);
        let (_, _, dark) = render(&lay, &cfg, &st, None);
        st.game = true;
        let (_, _, lit) = render(&lay, &cfg, &st, None);
        assert_ne!(dark, lit);
        let (_, _, idle) = render(&lay, &cfg, &InputState::default(), None);
        st.game = false;
        assert_eq!(dark, idle);
        // The gaming keys are as before: always.
        let g = layout(&InputOverlayConfig::default());
        assert!(g.elements.iter().all(|e| !e.private));
    }

    #[test]
    fn paddles_follow_their_mapping() {
        let mut cfg = InputOverlayConfig {
            layout: OverlayLayout::Controller,
            model: PadModel::XboxElite2,
            ..Default::default()
        };
        assert_eq!(cfg.paddle_button(0), std_pad::PADDLE1);
        cfg.paddles[0] = std_pad::A as i32;
        assert_eq!(cfg.paddle_button(0), std_pad::A);
        let lay = layout(&cfg);
        let lit = lay
            .elements
            .iter()
            .filter(|e| e.bind == Bind::Button(std_pad::A))
            .count();
        assert_eq!(lit, 2, "A and paddle 1");
    }
}
