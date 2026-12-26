//! Controller models for the Input Overlay: each one's outline, where its
//! sticks and buttons sit, its back paddles and colours. The flat (2D) and
//! 3D drawings are both built from these.
//!
//! Units are millimetres, seen from the front (the side the player looks at):
//! x to the right, y toward the player (down in a top view), z up out of
//! the face. The origin is the middle of the controller.
//!
//! The Xbox One / 360, DualSense and DualShock 4 shells are traced from
//! dimensioned drawings (`pad_hulls`), and their sticks and buttons placed
//! where those drawings put them; the pro pads and GameSir pads share the
//! closest of those shells. No logos: only layouts and silhouettes.

use serde::{Deserialize, Serialize};

use super::pad_hulls;
use super::pad_shape::Hull;

pub type V2 = (f32, f32);

/// The controllers there are presets for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PadModel {
    #[default]
    XboxSeries,
    XboxOne,
    Xbox360,
    XboxElite2,
    ScufInstinctPro,
    GameSirG7Se,
    GameSirT4Kaleid,
    GameSirCyclone2,
    DualSense,
    DualShock4,
    DualSenseEdge,
    ScufReflex,
}

impl PadModel {
    pub const ALL: [PadModel; 12] = [
        PadModel::XboxSeries,
        PadModel::XboxOne,
        PadModel::Xbox360,
        PadModel::XboxElite2,
        PadModel::DualSense,
        PadModel::DualShock4,
        PadModel::DualSenseEdge,
        PadModel::ScufInstinctPro,
        PadModel::ScufReflex,
        PadModel::GameSirG7Se,
        PadModel::GameSirT4Kaleid,
        PadModel::GameSirCyclone2,
    ];

    pub fn key(self) -> &'static str {
        match self {
            PadModel::XboxSeries => "xbox_series",
            PadModel::XboxOne => "xbox_one",
            PadModel::Xbox360 => "xbox_360",
            PadModel::XboxElite2 => "xbox_elite2",
            PadModel::ScufInstinctPro => "scuf_instinct_pro",
            PadModel::GameSirG7Se => "gamesir_g7_se",
            PadModel::GameSirT4Kaleid => "gamesir_t4_kaleid",
            PadModel::GameSirCyclone2 => "gamesir_cyclone2",
            PadModel::DualSense => "dualsense",
            PadModel::DualShock4 => "dualshock4",
            PadModel::DualSenseEdge => "dualsense_edge",
            PadModel::ScufReflex => "scuf_reflex",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.key() == s)
    }

    pub fn label(self) -> &'static str {
        self.spec().label
    }

    /// PlayStation-style labels (L1 / R1, symbols).
    pub fn ps(self) -> bool {
        self.spec().ps
    }

    pub fn spec(self) -> &'static PadSpec {
        match self {
            PadModel::XboxSeries => &XBOX_SERIES,
            PadModel::XboxOne => &XBOX_ONE,
            PadModel::Xbox360 => &XBOX_360,
            PadModel::XboxElite2 => &XBOX_ELITE2,
            PadModel::ScufInstinctPro => &SCUF_INSTINCT,
            PadModel::GameSirG7Se => &GAMESIR_G7,
            PadModel::GameSirT4Kaleid => &GAMESIR_T4K,
            PadModel::GameSirCyclone2 => &GAMESIR_CYCLONE2,
            PadModel::DualSense => &DUALSENSE,
            PadModel::DualShock4 => &DUALSHOCK4,
            PadModel::DualSenseEdge => &DUALSENSE_EDGE,
            PadModel::ScufReflex => &SCUF_REFLEX,
        }
    }
}

/// The shell, seen from the front: a rounded middle block and two grips
/// (tapered capsules), blended together.
#[derive(Debug, Clone, Copy)]
pub struct Body {
    /// Middle block: half width, top and bottom edge, corner radius.
    pub half_w: f32,
    pub top: f32,
    pub bottom: f32,
    pub corner: f32,
    /// Left grip: from `grip_top` (radius `grip_r.0`) to `grip_end`
    /// (radius `grip_r.1`); the right one is its mirror.
    pub grip_top: V2,
    pub grip_end: V2,
    pub grip_r: (f32, f32),
    /// How softly the parts blend (mm).
    pub blend: f32,
    /// Thickness of the face (mm) and how far the grips hang below it.
    pub thick: f32,
    pub grip_drop: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DpadKind {
    /// One piece, cross-shaped (Xbox One).
    Plus,
    /// Dished disc with a raised cross on it (Xbox Series).
    Hybrid,
    /// Round disc (360, Elite).
    Disc,
    /// Four separate arrow buttons (PlayStation).
    Split,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SmallShape {
    Round(f32),
    /// Width, height.
    Pill(f32, f32),
}

/// A small button on the face: view / menu / share / home / mute.
#[derive(Debug, Clone, Copy)]
pub struct Small {
    pub pos: V2,
    /// `std_pad` index; `None`: drawn only (mute).
    pub button: Option<usize>,
    pub shape: SmallShape,
    /// The middle "home" button (lit, a little bigger).
    pub home: bool,
}

/// A back paddle (or extra button), in front-view coordinates (as if seen
/// through the controller).
#[derive(Debug, Clone, Copy)]
pub struct Paddle {
    pub pos: V2,
    /// Length (along `angle`) and width.
    pub size: (f32, f32),
    /// Degrees from vertical.
    pub angle: f32,
    /// On the back (paddles) or the face (DualSense Edge Fn buttons).
    pub back: bool,
    pub label: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Light {
    None,
    /// A strip on each side of the touchpad (DualSense).
    TouchpadSides,
    /// Bar on the top edge, facing away (DualShock 4).
    TopEdge,
    /// Inside a clear shell (T4 Kaleid), and rings round the sticks.
    Shell,
    /// Rings round the sticks.
    StickRings,
}

/// Colours, sRGB.
#[derive(Debug, Clone, Copy)]
pub struct Colors {
    pub body: [u8; 3],
    /// Face plate / middle (DualSense's black centre); same as body if none.
    pub plate: [u8; 3],
    pub buttons: [u8; 3],
    pub sticks: [u8; 3],
    /// Face button symbols: coloured (Xbox / DS4) or plain.
    pub colored_symbols: bool,
    pub symbol: [u8; 3],
}

#[derive(Debug, Clone, Copy)]
pub struct PadSpec {
    pub label: &'static str,
    pub ps: bool,
    pub body: Body,
    pub lstick: V2,
    pub rstick: V2,
    pub dpad: V2,
    pub face: V2,
    /// Stick cap radius, face button radius and their distance from the
    /// cluster's middle.
    pub stick_r: f32,
    /// Radius of the well round each stick.
    pub well: f32,
    pub face_r: f32,
    pub face_gap: f32,
    pub dpad_kind: DpadKind,
    pub dpad_size: f32,
    pub small: &'static [Small],
    /// Touchpad: centre, width, height.
    pub touchpad: Option<(V2, f32, f32)>,
    pub light: Light,
    /// Bumpers / triggers: x of their middle (left side) and width.
    pub bumper: (f32, f32),
    pub trigger: (f32, f32),
    pub paddles: &'static [Paddle],
    pub colors: Colors,
    /// Clear plastic shell.
    pub clear: bool,
    /// Grip texture (Elite / SCUF / Edge rubber).
    pub textured_grips: bool,
    /// Traced shell; `body` is only a fallback when there's none.
    pub hull: Option<Hull>,
    /// Outline of the face plate (`colors.plate`), front view; empty: a
    /// rounded block in the middle.
    pub plate: &'static [V2],
    /// Measured shapes of the left bumper and trigger (the right ones are
    /// mirrored), in place; `None`: simple ones fitted to the shell.
    pub bumper_hull: Option<Hull>,
    pub trigger_hull: Option<Hull>,
    /// Round housings the sticks stand in (DualShock 4): radius, top
    /// height (y) at the stick, and how much the top rises toward the player
    /// (per mm of z).
    pub stick_boss: Option<(f32, f32, f32)>,
}

impl PadSpec {
    /// Front-view bounds of everything drawn: (x0, y0, x1, y1) in mm.
    pub fn bounds(&self) -> (f32, f32, f32, f32) {
        if let Some(h) = &self.hull {
            let (x0, z0, x1, z1) = h.top_bounds();
            return (x0, z0 - 14.0, x1, z1);
        }
        let b = &self.body;
        let gx = b.grip_top.0.abs().max(b.grip_end.0.abs());
        let half = (b.half_w).max(gx + b.grip_r.0.max(b.grip_r.1));
        let bottom = (b.bottom).max(b.grip_end.1 + b.grip_r.1);
        (-half, b.top - 14.0, half, bottom)
    }

    /// Front-view signed distance of the shell's outline (negative inside).
    pub fn outline_sd(&self, p: V2) -> f32 {
        match &self.hull {
            Some(h) => h.top_sd(p),
            None => self.body.sd(p),
        }
    }

    /// The top edge (y of the outline's highest point).
    pub fn top(&self) -> f32 {
        match &self.hull {
            Some(h) => h.top_bounds().1,
            None => self.body.top,
        }
    }

    /// The lower edge of the middle, between the grips.
    pub fn chin(&self) -> f32 {
        let mut y = 0.0;
        while y < 120.0 && self.outline_sd((0.0, y)) < 0.0 {
            y += 0.5;
        }
        y
    }
}

// ---- Signed distances (front view) ----------------------------------------

/// Polynomial smooth minimum.
pub fn smin(a: f32, b: f32, k: f32) -> f32 {
    if k <= 0.0 {
        return a.min(b);
    }
    let h = (0.5 + 0.5 * (b - a) / k).clamp(0.0, 1.0);
    b + (a - b) * h - k * h * (1.0 - h)
}

pub fn sd_round_rect(p: V2, c: V2, half: V2, r: f32) -> f32 {
    let r = r.min(half.0).min(half.1);
    let qx = (p.0 - c.0).abs() - (half.0 - r);
    let qy = (p.1 - c.1).abs() - (half.1 - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// Capsule from `a` (radius `ra`) to `b` (radius `rb`).
pub fn sd_uneven_capsule(p: V2, a: V2, b: V2, ra: f32, rb: f32) -> f32 {
    // Rotate so a→b is the +y axis (iq's sdUnevenCapsule).
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let h = (dx * dx + dy * dy).sqrt().max(1e-4);
    let (ux, uy) = (dx / h, dy / h);
    let (px, py) = (p.0 - a.0, p.1 - a.1);
    let x = (px * uy - py * ux).abs();
    let y = px * ux + py * uy;
    let b2 = (ra - rb) / h;
    let a2 = (1.0 - b2 * b2).max(0.0).sqrt();
    let k = -x * b2 + y * a2; // dot((x,y), (-b, a))
    if k < 0.0 {
        return (x * x + y * y).sqrt() - ra;
    }
    if k > a2 * h {
        return (x * x + (y - h) * (y - h)).sqrt() - rb;
    }
    x * a2 + y * b2 - ra
}

impl Body {
    /// Front-view signed distance of the shell (negative inside).
    pub fn sd(&self, p: V2) -> f32 {
        let cy = (self.top + self.bottom) / 2.0;
        let mid = sd_round_rect(
            p,
            (0.0, cy),
            (self.half_w, (self.bottom - self.top) / 2.0),
            self.corner,
        );
        // The grips are mirrored, so measure on the left side.
        let q = (-(p.0.abs()), p.1);
        let grip = sd_uneven_capsule(q, self.grip_top, self.grip_end, self.grip_r.0, self.grip_r.1);
        smin(mid, grip, self.blend)
    }
}

// ---- The presets ------------------------------------------------------------

use super::global_input::std_pad;

const fn round(pos: V2, button: usize, r: f32) -> Small {
    Small {
        pos,
        button: Some(button),
        shape: SmallShape::Round(r),
        home: false,
    }
}

const fn pill(pos: V2, button: usize, w: f32, h: f32) -> Small {
    Small {
        pos,
        button: Some(button),
        shape: SmallShape::Pill(w, h),
        home: false,
    }
}

const fn home(pos: V2, r: f32) -> Small {
    Small {
        pos,
        button: Some(std_pad::HOME),
        shape: SmallShape::Round(r),
        home: true,
    }
}

const fn paddle(pos: V2, size: (f32, f32), angle: f32, label: &'static str) -> Paddle {
    Paddle {
        pos,
        size,
        angle,
        back: true,
        label,
    }
}

const XBOX_BODY: Body = Body {
    half_w: 50.0,
    top: -40.0,
    bottom: 24.0,
    corner: 24.0,
    grip_top: (-48.0, -14.0),
    grip_end: (-52.0, 44.0),
    grip_r: (24.0, 19.0),
    blend: 12.0,
    thick: 30.0,
    grip_drop: 16.0,
};

const XBOX_SMALL: [Small; 4] = [
    round((-11.2, -14.2), std_pad::BACK, 3.6),
    round((11.2, -14.2), std_pad::START, 3.6),
    // Share: XInput doesn't report it, so it's drawn but never lights.
    Small {
        pos: (0.0, -5.9),
        button: None,
        shape: SmallShape::Pill(7.6, 4.6),
        home: false,
    },
    home((0.0, -29.7), 5.7),
];

const XBOX_ONE_SMALL: [Small; 3] = [
    round((-11.1, -8.4), std_pad::BACK, 3.7),
    round((11.2, -8.4), std_pad::START, 3.7),
    home((0.0, -24.9), 6.4),
];

const XBOX_COLORS: Colors = Colors {
    body: [0x10, 0x11, 0x13],
    plate: [0x10, 0x11, 0x13],
    buttons: [0x15, 0x16, 0x18],
    sticks: [0x1a, 0x1b, 0x1e],
    colored_symbols: true,
    symbol: [0xe8, 0xea, 0xee],
};

pub const XBOX_SERIES: PadSpec = PadSpec {
    label: "Xbox Series X|S",
    ps: false,
    body: XBOX_BODY,
    lstick: (-39.6, -13.6),
    rstick: (20.3, 9.6),
    dpad: (-20.0, 10.8),
    face: (40.2, -13.8),
    stick_r: 8.6,
    well: 12.4,
    face_r: 5.2,
    face_gap: 10.2,
    dpad_kind: DpadKind::Hybrid,
    dpad_size: 23.6,
    small: &XBOX_SMALL,
    touchpad: None,
    light: Light::None,
    bumper: (-35.5, 37.1),
    trigger: (-43.9, 22.8),
    paddles: &[],
    colors: XBOX_COLORS,
    clear: false,
    textured_grips: false,
    hull: Some(pad_hulls::XBOX_SERIES),
    plate: &[],
    bumper_hull: Some(pad_hulls::XBOX_SERIES_BUMPER),
    trigger_hull: Some(pad_hulls::XBOX_SERIES_TRIGGER),
    stick_boss: None,
};

/// Xbox One: its own drawing's shell and layout.
pub const XBOX_ONE: PadSpec = PadSpec {
    label: "Xbox One",
    small: &XBOX_ONE_SMALL,
    lstick: (-38.7, -8.4),
    rstick: (19.8, 15.4),
    dpad: (-19.7, 15.4),
    face: (41.9, -8.4),
    stick_r: 8.8,
    well: 12.7,
    face_r: 5.3,
    face_gap: 11.0,
    dpad_kind: DpadKind::Plus,
    dpad_size: 23.0,
    bumper: (-41.0, 30.0),
    trigger: (-46.0, 17.0),
    hull: Some(pad_hulls::XBOX_ONE),
    bumper_hull: None,
    trigger_hull: None,
    stick_boss: None,
    ..XBOX_SERIES
};

const X360_SMALL: [Small; 3] = [
    round((-17.3, -9.9), std_pad::BACK, 3.9),
    round((17.3, -9.9), std_pad::START, 3.9),
    home((0.0, -10.2), 8.0),
];

pub const XBOX_360: PadSpec = PadSpec {
    label: "Xbox 360",
    body: Body {
        half_w: 48.0,
        top: -38.0,
        bottom: 24.0,
        corner: 28.0,
        grip_top: (-46.0, -12.0),
        grip_end: (-54.0, 46.0),
        grip_r: (25.0, 20.0),
        blend: 16.0,
        thick: 32.0,
        grip_drop: 18.0,
    },
    lstick: (-45.1, -11.6),
    rstick: (22.2, 16.1),
    dpad: (-22.2, 16.1),
    face: (45.5, -11.2),
    stick_r: 9.0,
    well: 15.0,
    face_r: 5.5,
    face_gap: 12.2,
    dpad_kind: DpadKind::Disc,
    dpad_size: 26.0,
    small: &X360_SMALL,
    bumper: (-46.0, 27.0),
    trigger: (-47.0, 17.0),
    hull: Some(pad_hulls::XBOX_360),
    bumper_hull: None,
    trigger_hull: None,
    stick_boss: None,
    colors: Colors {
        body: [0xe9, 0xe9, 0xe6],
        plate: [0xe9, 0xe9, 0xe6],
        buttons: [0x2a, 0x2c, 0x30],
        sticks: [0x8d, 0x90, 0x96],
        colored_symbols: true,
        symbol: [0xe8, 0xea, 0xee],
    },
    ..XBOX_SERIES
};

const ELITE_PADDLES: [Paddle; 4] = [
    paddle((-39.0, 6.0), (22.0, 7.0), 12.0, "P1"),
    paddle((-48.0, 11.0), (22.0, 7.0), 18.0, "P3"),
    paddle((39.0, 6.0), (22.0, 7.0), -12.0, "P2"),
    paddle((48.0, 11.0), (22.0, 7.0), -18.0, "P4"),
];

pub const XBOX_ELITE2: PadSpec = PadSpec {
    label: "Xbox Elite Series 2",
    dpad_kind: DpadKind::Disc,
    paddles: &ELITE_PADDLES,
    colors: Colors {
        body: [0x1b, 0x1c, 0x1f],
        plate: [0x1b, 0x1c, 0x1f],
        buttons: [0x10, 0x11, 0x13],
        sticks: [0x7c, 0x80, 0x88],
        colored_symbols: false,
        symbol: [0xd8, 0xdb, 0xe2],
    },
    textured_grips: true,
    ..XBOX_SERIES
};

const SCUF_PADDLES: [Paddle; 4] = [
    paddle((-38.0, 6.0), (30.0, 6.0), 4.0, "P1"),
    paddle((-47.0, 9.0), (30.0, 6.0), 8.0, "P3"),
    paddle((38.0, 6.0), (30.0, 6.0), -4.0, "P2"),
    paddle((47.0, 9.0), (30.0, 6.0), -8.0, "P4"),
];

pub const SCUF_INSTINCT: PadSpec = PadSpec {
    label: "SCUF Instinct Pro",
    paddles: &SCUF_PADDLES,
    colors: Colors {
        body: [0x16, 0x17, 0x19],
        plate: [0x16, 0x17, 0x19],
        buttons: [0x0e, 0x0f, 0x11],
        sticks: [0x15, 0x16, 0x18],
        colored_symbols: false,
        symbol: [0xe8, 0xea, 0xee],
    },
    textured_grips: true,
    ..XBOX_SERIES
};

const GAMESIR_BACK: [Paddle; 2] = [
    paddle((-42.0, 8.0), (16.0, 8.0), 10.0, "L4"),
    paddle((42.0, 8.0), (16.0, 8.0), -10.0, "R4"),
];

pub const GAMESIR_G7: PadSpec = PadSpec {
    label: "GameSir G7 SE",
    body: Body {
        half_w: 51.0,
        top: -40.0,
        bottom: 23.0,
        corner: 20.0,
        grip_top: (-49.0, -13.0),
        grip_end: (-53.0, 44.0),
        grip_r: (23.0, 18.0),
        blend: 9.0,
        thick: 30.0,
        grip_drop: 16.0,
    },
    small: &XBOX_SMALL,
    paddles: &GAMESIR_BACK,
    colors: Colors {
        body: [0xee, 0xef, 0xf1],
        plate: [0xee, 0xef, 0xf1],
        buttons: [0x2b, 0x2d, 0x31],
        sticks: [0x2b, 0x2d, 0x31],
        colored_symbols: false,
        symbol: [0xee, 0xef, 0xf1],
    },
    ..XBOX_SERIES
};

pub const GAMESIR_T4K: PadSpec = PadSpec {
    label: "GameSir T4 Kaleid",
    body: Body {
        half_w: 50.0,
        top: -39.0,
        bottom: 24.0,
        corner: 26.0,
        grip_top: (-47.0, -12.0),
        grip_end: (-53.0, 45.0),
        grip_r: (24.0, 19.0),
        blend: 14.0,
        thick: 31.0,
        grip_drop: 17.0,
    },
    small: &XBOX_ONE_SMALL,
    paddles: &GAMESIR_BACK,
    light: Light::Shell,
    colors: Colors {
        body: [0x9a, 0xa3, 0xb3],
        plate: [0x9a, 0xa3, 0xb3],
        buttons: [0xd8, 0xdc, 0xe4],
        sticks: [0x24, 0x26, 0x2b],
        colored_symbols: false,
        symbol: [0x30, 0x33, 0x3a],
    },
    clear: true,
    ..XBOX_SERIES
};

pub const GAMESIR_CYCLONE2: PadSpec = PadSpec {
    label: "GameSir Cyclone 2",
    body: Body {
        half_w: 49.0,
        top: -38.0,
        bottom: 23.0,
        corner: 22.0,
        grip_top: (-47.0, -12.0),
        grip_end: (-51.0, 43.0),
        grip_r: (23.0, 18.5),
        blend: 11.0,
        thick: 29.0,
        grip_drop: 15.0,
    },
    small: &XBOX_ONE_SMALL,
    paddles: &GAMESIR_BACK,
    light: Light::StickRings,
    colors: Colors {
        body: [0x1c, 0x1d, 0x21],
        plate: [0x1c, 0x1d, 0x21],
        buttons: [0x12, 0x13, 0x15],
        sticks: [0x1e, 0x1f, 0x23],
        colored_symbols: false,
        symbol: [0xe4, 0xe7, 0xec],
    },
    ..XBOX_SERIES
};

const PS_BODY: Body = Body {
    half_w: 52.0,
    top: -40.0,
    bottom: 26.0,
    corner: 20.0,
    grip_top: (-50.0, -10.0),
    grip_end: (-56.0, 52.0),
    grip_r: (22.0, 17.0),
    blend: 12.0,
    thick: 28.0,
    grip_drop: 20.0,
};

const DS_SMALL: [Small; 4] = [
    pill((-37.3, -30.7), std_pad::BACK, 4.4, 7.0),
    pill((37.3, -30.7), std_pad::START, 4.4, 7.0),
    home((0.0, 8.3), 4.6),
    Small {
        pos: (0.0, 17.5),
        button: None,
        // Mute: not reported either.
        shape: SmallShape::Pill(7.4, 2.9),
        home: false,
    },
];

pub const DUALSENSE: PadSpec = PadSpec {
    label: "DualSense (PS5)",
    ps: true,
    body: PS_BODY,
    lstick: (-25.5, 8.2),
    rstick: (25.5, 8.2),
    dpad: (-49.6, -13.3),
    face: (49.7, -13.2),
    stick_r: 9.4,
    well: 11.0,
    face_r: 5.0,
    face_gap: 11.6,
    dpad_kind: DpadKind::Split,
    dpad_size: 27.0,
    small: &DS_SMALL,
    touchpad: Some(((0.0, -24.4), 58.0, 32.0)),
    light: Light::TouchpadSides,
    bumper: (-51.9, 18.9),
    trigger: (-52.6, 25.1),
    paddles: &[],
    colors: Colors {
        body: [0xf2, 0xf2, 0xf0],
        plate: [0x18, 0x19, 0x1c],
        buttons: [0x22, 0x23, 0x27],
        sticks: [0x1d, 0x1e, 0x22],
        colored_symbols: false,
        symbol: [0xb8, 0xbd, 0xc8],
    },
    clear: false,
    textured_grips: false,
    hull: Some(pad_hulls::DUALSENSE),
    plate: &pad_hulls::DUALSENSE_PLATE,
    bumper_hull: Some(pad_hulls::DUALSENSE_BUMPER),
    trigger_hull: Some(pad_hulls::DUALSENSE_TRIGGER),
    stick_boss: None,
};

const DS4_SMALL: [Small; 3] = [
    pill((-31.6, -27.4), std_pad::BACK, 4.4, 9.0),
    pill((31.6, -27.4), std_pad::START, 4.4, 9.0),
    home((0.0, 6.6), 4.0),
];

pub const DUALSHOCK4: PadSpec = PadSpec {
    label: "DualShock 4 (PS4)",
    body: Body {
        half_w: 54.0,
        top: -40.0,
        bottom: 24.0,
        corner: 16.0,
        grip_top: (-50.0, -10.0),
        grip_end: (-55.0, 50.0),
        grip_r: (21.0, 16.5),
        blend: 10.0,
        thick: 27.0,
        grip_drop: 19.0,
    },
    lstick: (-24.2, 6.7),
    rstick: (24.2, 6.7),
    dpad: (-49.1, -13.0),
    face: (49.3, -13.2),
    stick_r: 9.6,
    well: 9.8,
    face_r: 5.0,
    face_gap: 11.3,
    dpad_size: 25.5,
    small: &DS4_SMALL,
    touchpad: Some(((0.0, -23.4), 51.0, 25.8)),
    bumper: (-49.6, 22.4),
    trigger: (-49.5, 20.5),
    hull: Some(pad_hulls::DUALSHOCK4),
    bumper_hull: Some(pad_hulls::DUALSHOCK4_BUMPER),
    trigger_hull: Some(pad_hulls::DUALSHOCK4_TRIGGER),
    stick_boss: Some((15.1, 19.0, 0.2)),
    light: Light::TopEdge,
    colors: Colors {
        body: [0x1a, 0x1b, 0x1f],
        plate: [0x1a, 0x1b, 0x1f],
        buttons: [0x12, 0x13, 0x16],
        sticks: [0x14, 0x15, 0x18],
        colored_symbols: true,
        symbol: [0xb8, 0xbd, 0xc8],
    },
    ..DUALSENSE
};

const EDGE_PADDLES: [Paddle; 4] = [
    paddle((-44.0, 12.0), (16.0, 9.0), 14.0, "LB"),
    paddle((44.0, 12.0), (16.0, 9.0), -14.0, "RB"),
    Paddle {
        pos: (-21.0, 24.0),
        size: (6.0, 3.0),
        angle: 90.0,
        back: false,
        label: "Fn",
    },
    Paddle {
        pos: (21.0, 24.0),
        size: (6.0, 3.0),
        angle: 90.0,
        back: false,
        label: "Fn",
    },
];

pub const DUALSENSE_EDGE: PadSpec = PadSpec {
    label: "DualSense Edge",
    paddles: &EDGE_PADDLES,
    colors: Colors {
        body: [0xf2, 0xf2, 0xf0],
        plate: [0x14, 0x15, 0x18],
        buttons: [0x1e, 0x1f, 0x23],
        sticks: [0x16, 0x17, 0x1a],
        colored_symbols: false,
        symbol: [0xb8, 0xbd, 0xc8],
    },
    textured_grips: true,
    ..DUALSENSE
};

const REFLEX_PADDLES: [Paddle; 4] = [
    paddle((-40.0, 8.0), (30.0, 6.0), 4.0, "P1"),
    paddle((-50.0, 12.0), (30.0, 6.0), 8.0, "P3"),
    paddle((40.0, 8.0), (30.0, 6.0), -4.0, "P2"),
    paddle((50.0, 12.0), (30.0, 6.0), -8.0, "P4"),
];

pub const SCUF_REFLEX: PadSpec = PadSpec {
    label: "SCUF Reflex",
    paddles: &REFLEX_PADDLES,
    colors: Colors {
        body: [0x18, 0x19, 0x1c],
        plate: [0x18, 0x19, 0x1c],
        buttons: [0x10, 0x11, 0x13],
        sticks: [0x15, 0x16, 0x19],
        colored_symbols: false,
        symbol: [0xb8, 0xbd, 0xc8],
    },
    textured_grips: true,
    ..DUALSENSE
};

/// Face button symbol colours (Xbox letters / DS4 symbols), sRGB:
/// A / Cross, B / Circle, X / Square, Y / Triangle.
pub fn symbol_color(spec: &PadSpec, button: usize) -> [u8; 3] {
    if !spec.colors.colored_symbols {
        return spec.colors.symbol;
    }
    lit_color(spec.ps, button).unwrap_or(spec.colors.symbol)
}

/// The colour a face button lights in when pressed (its letter / symbol
/// colour), on every model: Xbox green A, red B, blue X, yellow Y;
/// PlayStation blue cross, red circle, pink square, green triangle.
pub fn lit_color(ps: bool, button: usize) -> Option<[u8; 3]> {
    Some(match (ps, button) {
        (false, std_pad::A) => [0x5d, 0xc2, 0x4a],
        (false, std_pad::B) => [0xe2, 0x3b, 0x3b],
        (false, std_pad::X) => [0x2f, 0x8f, 0xe8],
        (false, std_pad::Y) => [0xf2, 0xb8, 0x1e],
        (true, std_pad::A) => [0x7d, 0xa6, 0xf0],
        (true, std_pad::B) => [0xf0, 0x6e, 0x78],
        (true, std_pad::X) => [0xe8, 0x8c, 0xd8],
        (true, std_pad::Y) => [0x4d, 0xd6, 0xb4],
        _ => return None,
    })
}

/// Face buttons: (std_pad index, offset from the cluster's middle).
pub fn face_buttons(spec: &PadSpec) -> [(usize, V2); 4] {
    let g = spec.face_gap;
    [
        (std_pad::Y, (0.0, -g)),
        (std_pad::A, (0.0, g)),
        (std_pad::X, (-g, 0.0)),
        (std_pad::B, (g, 0.0)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip_and_bodies_hold_their_parts() {
        for m in PadModel::ALL {
            assert_eq!(PadModel::from_key(m.key()), Some(m));
            let s = m.spec();
            // Sticks, d-pad and face buttons sit on the shell.
            for p in [s.lstick, s.rstick, s.dpad, s.face] {
                assert!(s.outline_sd(p) < -4.0, "{}: {:?} off the body", s.label, p);
            }
            let (x0, y0, x1, y1) = s.bounds();
            assert!(x0 < -60.0 && x1 > 60.0 && y0 < -40.0 && y1 > 30.0, "{}", s.label);
            // The outline is closed: far away is outside.
            assert!(s.outline_sd((0.0, 80.0)) > 0.0);
            assert!(s.outline_sd((90.0, 0.0)) > 0.0);
        }
    }
}
