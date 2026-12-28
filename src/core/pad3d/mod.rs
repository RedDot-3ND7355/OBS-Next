//! The Input Overlay's 3D style: controllers as lit, moving 3D models,
//! drawn on the GPU (an offscreen wgpu device of its own) and read back like
//! the other CPU-drawn sources.
//!
//! Models are the built-in ones (`build`, from each `PadSpec`) or the
//! user's own .glb / .gltf (`gltf_model`), whose parts move by their names
//! (button_a, stick_l, trigger_r, paddle_1, …).

mod build;
mod geom;
mod gltf_model;
mod kbm;
pub mod mesh;
mod render;
mod trainer;

use super::capture::CapturedFrame;
use super::global_input::{self, std_pad, Pad};
use super::input_overlay::{InputOverlayConfig, View3D};
use mesh::{Mesh, V3};
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Instant;

// ---- Scenes ----------------------------------------------------------------

/// Colours are linear RGB.
#[derive(Debug, Clone)]
pub struct Mat {
    /// Colour per zone (shell / plate / grip) and its roughness.
    pub zones: [V3; 3],
    pub rough: [f32; 3],
    pub metal: f32,
    pub clearcoat: f32,
    pub opacity: f32,
    /// glTF: index into `Scene::images` of the base colour texture.
    pub texture: Option<usize>,
}

/// How a part moves with the controller.
#[derive(Debug, Clone, Copy)]
pub enum Motion {
    Fixed,
    /// Pushed `depth` mm along `dir` while `button` is held (analog).
    Press { button: usize, dir: V3, depth: f32 },
    /// A back paddle: like `Press`, with the button its setting picks.
    Paddle { index: usize, dir: V3, depth: f32 },
    /// Tilts about `pivot` with the stick, up to `max` radians; clicks.
    Stick {
        right: bool,
        click: usize,
        pivot: V3,
        max: f32,
    },
    /// Turns about `axis` through `pivot` by the trigger's pull × `max`.
    Trigger {
        right: bool,
        pivot: V3,
        axis: V3,
        max: f32,
    },
    /// Rocks toward the pressed direction.
    Dpad { pivot: V3, max: f32 },
    /// Part of a d-pad that rocks like `Dpad`, sinks `depth` mm while any
    /// direction is held, and lights with `button` (none: never).
    DpadArm {
        button: Option<usize>,
        pivot: V3,
        max: f32,
        depth: f32,
    },
    /// A key or mouse button (virtual-key code): moves `depth` mm along
    /// `dir` while held. `private` keys light only while a game is in front.
    Key {
        vk: u32,
        private: bool,
        dir: V3,
        depth: f32,
    },
    /// The mouse wheel: sinks on a middle click, lights while scrolling.
    Wheel { depth: f32 },
    /// Dot `index` of the mouse trail (newest first; `Input::trail`), on
    /// the pad at height `y`.
    Trail { index: usize, y: f32 },
}

/// Lit regardless of input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LightKind {
    None,
    /// In the accent colour, this bright (light bars, rings).
    Accent(f32),
    /// White (the Xbox button).
    White(f32),
    /// The soft shadow under the model.
    Shadow,
    /// A stick's ring: brighter the further the stick (right?) is pushed.
    StickGlow(bool),
}

/// Symbols in the label atlas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Glyph {
    A,
    B,
    X,
    Y,
    Cross,
    Circle,
    Square,
    Triangle,
    /// Xbox View (two squares), Menu (three lines), Xbox button (a ring with
    /// an X), PlayStation button ("PS").
    View,
    Menu,
    Guide,
    PsLogo,
}

impl Glyph {
    pub const ALL: [Glyph; 12] = [
        Glyph::A,
        Glyph::B,
        Glyph::X,
        Glyph::Y,
        Glyph::Cross,
        Glyph::Circle,
        Glyph::Square,
        Glyph::Triangle,
        Glyph::View,
        Glyph::Menu,
        Glyph::Guide,
        Glyph::PsLogo,
    ];
    fn index(self) -> usize {
        Self::ALL.iter().position(|g| *g == self).unwrap_or(0)
    }

    /// Face buttons, pressed: the button's own colour (linear).
    pub fn lit(self) -> Option<V3> {
        use crate::core::pad_models::lit_color;
        let (ps, b) = match self {
            Glyph::A => (false, std_pad::A),
            Glyph::B => (false, std_pad::B),
            Glyph::X => (false, std_pad::X),
            Glyph::Y => (false, std_pad::Y),
            Glyph::Cross => (true, std_pad::A),
            Glyph::Circle => (true, std_pad::B),
            Glyph::Square => (true, std_pad::X),
            Glyph::Triangle => (true, std_pad::Y),
            _ => return None,
        };
        let c = lit_color(ps, b).unwrap_or([255; 3]);
        Some(lin_rgb([c[0], c[1], c[2], 255]))
    }
}

/// What's printed on a part's top: a symbol, or text (`Scene::texts`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Label {
    Glyph(Glyph),
    Text(usize),
}

#[derive(Debug, Clone)]
pub struct Part {
    pub mesh: usize,
    pub mat: Mat,
    pub motion: Motion,
    pub light: LightKind,
    /// Symbol or text on the top and its colour.
    pub label: Option<(Label, V3)>,
    /// Face buttons: the colour they light in when pressed (linear).
    pub lit: Option<V3>,
    /// Where the part sits in the model (glTF node transforms; identity
    /// for the built-in models, meshed in place).
    pub base: M4,
    /// Rides on the mouse (slides with its movement).
    pub mouse: bool,
}

/// RGBA8 (sRGB) images for glTF materials.
#[derive(Debug, Clone)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct Scene {
    pub meshes: Vec<Mesh>,
    pub parts: Vec<Part>,
    pub images: Vec<Image>,
    /// Text labels (keycaps): text and the label area's width / height.
    pub texts: Vec<(String, f32)>,
    /// Where trail dots may sit (mouse pad x0, z0, x1, z1), if any.
    pub trail_area: Option<[f32; 4]>,
    /// Bounds of the whole model (mm, at rest).
    pub lo: V3,
    pub hi: V3,
}

impl Scene {
    pub fn add(&mut self, mesh: Mesh, mat: Mat, motion: Motion, light: LightKind, label: Option<(Glyph, V3)>) {
        if mesh.idx.is_empty() {
            return;
        }
        self.meshes.push(mesh);
        self.parts.push(Part {
            mesh: self.meshes.len() - 1,
            mat,
            motion,
            light,
            label: label.map(|(g, c)| (Label::Glyph(g), c)),
            lit: label.and_then(|(g, _)| g.lit()),
            base: M4::IDENTITY,
            mouse: false,
        });
    }

    /// Add a part, all settings given (returns its index, if added).
    pub fn add_part(&mut self, mesh: Mesh, mat: Mat, motion: Motion, light: LightKind) -> Option<usize> {
        if mesh.idx.is_empty() {
            return None;
        }
        self.meshes.push(mesh);
        self.parts.push(Part {
            mesh: self.meshes.len() - 1,
            mat,
            motion,
            light,
            label: None,
            lit: None,
            base: M4::IDENTITY,
            mouse: false,
        });
        Some(self.parts.len() - 1)
    }

    /// A text label's index (added once).
    pub fn text(&mut self, s: &str, aspect: f32) -> usize {
        if let Some(i) = self
            .texts
            .iter()
            .position(|(t, a)| t == s && (a - aspect).abs() < 0.02)
        {
            return i;
        }
        self.texts.push((s.to_string(), aspect));
        self.texts.len() - 1
    }

    /// Work out the bounds and add the shadow under the model.
    pub fn finish(&mut self) {
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        for p in &self.parts {
            let m = &self.meshes[p.mesh];
            for v in &m.verts {
                let q = p.base.point(v.pos);
                for i in 0..3 {
                    lo[i] = lo[i].min(q[i]);
                    hi[i] = hi[i].max(q[i]);
                }
            }
        }
        if lo[0] > hi[0] {
            lo = [0.0; 3];
            hi = [0.0; 3];
        }
        self.lo = lo;
        self.hi = hi;
        // Shadow: a quad under the model, faded out in the shader.
        let (cx, cz) = ((lo[0] + hi[0]) / 2.0, (lo[2] + hi[2]) / 2.0);
        let (hx, hz) = ((hi[0] - lo[0]) * 0.62, (hi[2] - lo[2]) * 0.66);
        let y = lo[1] - 6.0;
        let corner = |sx: f32, sz: f32| mesh::Vertex {
            pos: [cx + sx * hx, y, cz + sz * hz],
            nrm: [0.0, 1.0, 0.0],
            zone: [1.0, 0.0, 0.0],
            ao: 1.0,
            uv: [(sx + 1.0) / 2.0, (sz + 1.0) / 2.0],
        };
        let quad = Mesh {
            verts: vec![corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)],
            idx: vec![0, 2, 1, 0, 3, 2],
        };
        self.meshes.push(quad);
        self.parts.insert(
            0,
            Part {
                mesh: self.meshes.len() - 1,
                mat: build_plain(),
                motion: Motion::Fixed,
                light: LightKind::Shadow,
                label: None,
                lit: None,
                base: M4::IDENTITY,
                mouse: false,
            },
        );
    }
}

fn build_plain() -> Mat {
    Mat {
        zones: [[0.0; 3]; 3],
        rough: [1.0; 3],
        metal: 0.0,
        clearcoat: 0.0,
        opacity: 1.0,
        texture: None,
    }
}

// ---- Math ------------------------------------------------------------------

/// Column-major 4×4 matrix.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct M4(pub [[f32; 4]; 4]);

impl M4 {
    pub const IDENTITY: M4 = M4([
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);

    pub fn translate(t: V3) -> M4 {
        let mut m = Self::IDENTITY;
        m.0[3] = [t[0], t[1], t[2], 1.0];
        m
    }

    pub fn scale(k: f32) -> M4 {
        let mut m = Self::IDENTITY;
        m.0[0][0] = k;
        m.0[1][1] = k;
        m.0[2][2] = k;
        m
    }

    /// Rotation about a unit `axis` by `a` radians.
    pub fn rotate(axis: V3, a: f32) -> M4 {
        let [x, y, z] = mesh::norm(axis);
        let (s, c) = a.sin_cos();
        let t = 1.0 - c;
        M4([
            [t * x * x + c, t * x * y + s * z, t * x * z - s * y, 0.0],
            [t * x * y - s * z, t * y * y + c, t * y * z + s * x, 0.0],
            [t * x * z + s * y, t * y * z - s * x, t * z * z + c, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// Rotation about `axis` through `pivot`.
    pub fn rotate_about(pivot: V3, axis: V3, a: f32) -> M4 {
        M4::translate(pivot) * M4::rotate(axis, a) * M4::translate(mesh::mul(pivot, -1.0))
    }

    pub fn point(&self, p: V3) -> V3 {
        let m = &self.0;
        let w = m[0][3] * p[0] + m[1][3] * p[1] + m[2][3] * p[2] + m[3][3];
        let w = if w.abs() > 1e-8 { w } else { 1.0 };
        [
            (m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0]) / w,
            (m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1]) / w,
            (m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2]) / w,
        ]
    }

    /// Camera at `eye` looking at `at`.
    pub fn look_at(eye: V3, at: V3, up: V3) -> M4 {
        let f = mesh::norm(mesh::sub(at, eye));
        let s = mesh::norm(mesh::cross(f, up));
        let u = mesh::cross(s, f);
        M4([
            [s[0], u[0], -f[0], 0.0],
            [s[1], u[1], -f[1], 0.0],
            [s[2], u[2], -f[2], 0.0],
            [-mesh::dot(s, eye), -mesh::dot(u, eye), mesh::dot(f, eye), 1.0],
        ])
    }

    /// Off-centre perspective (depth 0–1): the near plane's edges
    /// `l`–`r`, `b`–`t` at distance `n`, far plane at `f`.
    pub fn frustum(l: f32, r: f32, b: f32, t: f32, n: f32, f: f32) -> M4 {
        M4([
            [2.0 * n / (r - l), 0.0, 0.0, 0.0],
            [0.0, 2.0 * n / (t - b), 0.0, 0.0],
            [(r + l) / (r - l), (t + b) / (t - b), f / (n - f), -1.0],
            [0.0, 0.0, n * f / (n - f), 0.0],
        ])
    }
}

impl std::ops::Mul for M4 {
    type Output = M4;
    fn mul(self, o: M4) -> M4 {
        let mut r = [[0.0f32; 4]; 4];
        for (c, col) in r.iter_mut().enumerate() {
            for (row, v) in col.iter_mut().enumerate() {
                *v = (0..4).map(|k| self.0[k][row] * o.0[c][k]).sum();
            }
        }
        M4(r)
    }
}

// ---- Posing ----------------------------------------------------------------

/// One part, ready to draw.
pub struct Drawn {
    pub mesh: usize,
    pub model: M4,
    pub zones: [V3; 3],
    pub rough: [f32; 3],
    pub emissive: V3,
    pub metal: f32,
    pub clearcoat: f32,
    pub opacity: f32,
    /// Label slot in the atlas (`Glyph` index, then `Scene::texts`), its
    /// colour and glow (0..1, pressed).
    pub label: Option<(usize, V3, f32)>,
    pub texture: Option<usize>,
    pub shadow: bool,
}

fn lin_rgb(c: [u8; 4]) -> V3 {
    let f = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    [f(c[0]), f(c[1]), f(c[2])]
}

fn mix(a: V3, b: V3, t: f32) -> V3 {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// What's held right now: the controller, and the keyboard and mouse.
#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub pad: Pad,
    /// Held keys / mouse buttons (virtual-key bitset).
    pub keys: [u64; 4],
    /// Scrolling: -1 up, 1 down, 0 still.
    pub wheel: i8,
    /// Mouse movement, -1–1 each way (x right, y toward the player).
    pub motion: (f32, f32),
    /// A game is in front (private keys light).
    pub game: bool,
    /// Mouse trail dots, newest first: x, z (mm) and strength (0: gone).
    pub trail: [[f32; 3]; TRAIL],
}

impl Input {
    pub fn idle() -> Input {
        Input {
            pad: Pad {
                id: String::new(),
                buttons: [0.0; std_pad::COUNT],
                axes: [0.0; 4],
            },
            keys: [0; 4],
            wheel: 0,
            motion: (0.0, 0.0),
            game: false,
            trail: [[0.0; 3]; TRAIL],
        }
    }

    pub fn from_pad(pad: &Pad) -> Input {
        Input {
            pad: pad.clone(),
            ..Input::idle()
        }
    }

    fn key(&self, vk: u32) -> bool {
        let vk = vk as usize & 255;
        self.keys[vk / 64] & (1 << (vk % 64)) != 0
    }
}

/// How far the mouse slides on its pad (mm, at full speed).
pub const MOUSE_SLIDE: f32 = 16.0;

/// Dots in the mouse trail, and how long each lasts (s) and drifts back
/// (mm/s) from where it dropped.
pub const TRAIL: usize = 28;
const TRAIL_LIFE: f32 = 0.7;
const TRAIL_DRIFT: f32 = 42.0;

/// The mouse shell's centre and half size (at rest), if there's a mouse.
fn mouse_box(scene: &Scene) -> Option<(V3, V3)> {
    scene.parts.iter().find(|p| p.mouse).map(|p| {
        let m = &scene.meshes[p.mesh];
        let (lo, hi) = m.verts.iter().fold(([f32::MAX; 3], [f32::MIN; 3]), |(lo, hi), v| {
            (
                [lo[0].min(v.pos[0]), lo[1].min(v.pos[1]), lo[2].min(v.pos[2])],
                [hi[0].max(v.pos[0]), hi[1].max(v.pos[1]), hi[2].max(v.pos[2])],
            )
        });
        (mesh::mul(mesh::add(lo, hi), 0.5), mesh::mul(mesh::sub(hi, lo), 0.5))
    })
}

/// The fading dots the mouse leaves on its pad (like the web overlay): one
/// drops at its trailing edge every 16 ms while it moves, then drifts
/// back the way it came, shrinking as it fades.
pub struct Trail {
    /// Where each dot dropped, the way it drifts (unit x, z), and when.
    dots: std::collections::VecDeque<([f32; 2], [f32; 2], f32)>,
    last: f32,
    mouse: Option<(V3, V3)>,
    area: Option<[f32; 4]>,
}

impl Trail {
    pub fn new(scene: &Scene) -> Trail {
        Trail {
            dots: Default::default(),
            last: f32::MIN,
            mouse: mouse_box(scene),
            area: scene.trail_area,
        }
    }

    /// Add this moment's dot (at `now` seconds) and fill `input.trail`.
    pub fn update(&mut self, input: &mut Input, now: f32) {
        let (Some((c, half)), Some(area)) = (self.mouse, self.area) else {
            return;
        };
        let (mx, my) = (input.motion.0.clamp(-1.0, 1.0), input.motion.1.clamp(-1.0, 1.0));
        let len = (mx * mx + my * my).sqrt();
        if len > 0.05 && now - self.last >= 0.016 {
            let d = [mx / len, my / len];
            // Distance from the centre to the shell's edge that way (an
            // ellipse the size of the shell), plus a little gap.
            let r = 1.0 / ((d[0] / half[0]).powi(2) + (d[1] / half[2]).powi(2)).sqrt() + 3.0;
            let at = [c[0] + mx * MOUSE_SLIDE - d[0] * r, c[2] + my * MOUSE_SLIDE - d[1] * r];
            self.dots.push_back((at, [-d[0], -d[1]], now));
            if self.dots.len() > TRAIL {
                self.dots.pop_front();
            }
            self.last = now;
        }
        while self.dots.front().is_some_and(|d| now - d.2 > TRAIL_LIFE) {
            self.dots.pop_front();
        }
        input.trail = [[0.0; 3]; TRAIL];
        for (slot, (at, dir, t)) in input.trail.iter_mut().zip(self.dots.iter().rev()) {
            let age = (now - t).max(0.0);
            let x = at[0] + dir[0] * TRAIL_DRIFT * age;
            let z = at[1] + dir[1] * TRAIL_DRIFT * age;
            let a = 1.0 - age / TRAIL_LIFE;
            let inside = x > area[0] && x < area[2] && z > area[1] && z < area[3];
            if a > 0.02 && inside {
                *slot = [x, z, a];
            }
        }
    }
}

/// The mouse's offset and lean for this movement.
fn mouse_pose(scene: &Scene, input: &Input) -> M4 {
    let (mx, my) = input.motion;
    let (mx, my) = (mx.clamp(-1.0, 1.0), my.clamp(-1.0, 1.0));
    let c = mouse_box(scene).map(|b| b.0).unwrap_or([0.0; 3]);
    M4::translate([mx * MOUSE_SLIDE, 0.0, my * MOUSE_SLIDE])
        * M4::rotate_about(c, [0.0, 0.0, 1.0], -mx * 0.1)
        * M4::rotate_about(c, [1.0, 0.0, 0.0], my * 0.1)
}

/// Every part's transform and colours for this input.
pub fn pose(scene: &Scene, cfg: &InputOverlayConfig, input: &Input, tilt: M4) -> Vec<Drawn> {
    let accent = lin_rgb(cfg.pressed_color);
    let pad = &input.pad;
    let b = |i: usize| pad.buttons.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
    let mouse = if scene.parts.iter().any(|p| p.mouse) {
        mouse_pose(scene, input)
    } else {
        M4::IDENTITY
    };
    let dpad = |pivot: V3, max: f32| {
        let x = b(std_pad::RIGHT) - b(std_pad::LEFT);
        let z = b(std_pad::DOWN) - b(std_pad::UP);
        M4::rotate_about(pivot, [0.0, 0.0, 1.0], -x * max) * M4::rotate_about(pivot, [1.0, 0.0, 0.0], z * max)
    };
    let any_dir = b(std_pad::UP)
        .max(b(std_pad::DOWN))
        .max(b(std_pad::LEFT))
        .max(b(std_pad::RIGHT));
    let mut out = Vec::with_capacity(scene.parts.len());
    for p in &scene.parts {
        let (m, pressed) = match p.motion {
            Motion::Fixed => (M4::IDENTITY, 0.0),
            Motion::Press { button, dir, depth } => {
                let v = b(button);
                (M4::translate(mesh::mul(dir, depth * v)), v)
            }
            Motion::Paddle { index, dir, depth } => {
                let v = b(cfg.paddle_button(index));
                (M4::translate(mesh::mul(dir, depth * v)), v)
            }
            Motion::Stick {
                right,
                click,
                pivot,
                max,
            } => {
                let (x, y) = if right {
                    (pad.axes[2], pad.axes[3])
                } else {
                    (pad.axes[0], pad.axes[1])
                };
                let c = b(click);
                let m = M4::rotate_about(pivot, [0.0, 0.0, 1.0], -x * max)
                    * M4::rotate_about(pivot, [1.0, 0.0, 0.0], y * max)
                    * M4::translate([0.0, -1.2 * c, 0.0]);
                (m, c)
            }
            Motion::Trigger {
                right,
                pivot,
                axis,
                max,
            } => {
                let v = b(if right { std_pad::RT } else { std_pad::LT });
                (M4::rotate_about(pivot, axis, v * max), v)
            }
            Motion::Dpad { pivot, max } => (dpad(pivot, max), any_dir),
            Motion::DpadArm {
                button,
                pivot,
                max,
                depth,
            } => {
                let own = button.map(b).unwrap_or(0.0);
                let sink = if button.is_some() { own } else { any_dir };
                (dpad(pivot, max) * M4::translate([0.0, -depth * sink, 0.0]), own)
            }
            Motion::Key {
                vk,
                private,
                dir,
                depth,
            } => {
                let on = input.key(vk) && (!private || input.game);
                let v = if on { 1.0 } else { 0.0 };
                (M4::translate(mesh::mul(dir, depth * v)), v)
            }
            Motion::Wheel { depth } => {
                let click = if input.key(0x04) { 1.0 } else { 0.0 };
                let roll = if input.wheel != 0 { 0.8f32 } else { 0.0 };
                (M4::translate([0.0, -depth * click, 0.0]), roll.max(click))
            }
            Motion::Trail { index, y } => {
                // Accent dots that fade out (drawn see-through).
                let [x, z, a] = input.trail[index];
                let s = if a > 0.0 { 0.5 + 0.7 * a } else { 0.0 };
                out.push(Drawn {
                    mesh: p.mesh,
                    model: tilt * M4::translate([x, y, z]) * M4::scale(s),
                    zones: [accent; 3],
                    rough: p.mat.rough,
                    emissive: mesh::mul(accent, 1.6 * a),
                    metal: 0.0,
                    clearcoat: 0.0,
                    opacity: (a * 0.7).max(0.001),
                    label: None,
                    texture: None,
                    shadow: false,
                });
                continue;
            }
        };
        let m = if p.mouse { mouse * m } else { m };
        let mut zones = p.mat.zones;
        // Pressed: tinted toward the accent, and glowing a little. Face
        // buttons light in their own colour instead (their symbol glows).
        let own = p.lit;
        let tint = own.unwrap_or(accent);
        let k = if own.is_some() { 0.3 } else { 0.55 };
        if pressed > 0.0 {
            for z in &mut zones {
                *z = mix(*z, tint, k * pressed);
            }
        }
        let mut emissive = mesh::mul(tint, if own.is_some() { 0.2 } else { 0.45 } * pressed);
        match p.light {
            LightKind::Accent(k) => emissive = mesh::add(emissive, mesh::mul(accent, 1.6 * k)),
            LightKind::White(k) => emissive = mesh::add(emissive, [0.9 * k, 0.92 * k, 0.95 * k]),
            LightKind::StickGlow(right) => {
                let (x, y) = if right {
                    (pad.axes[2], pad.axes[3])
                } else {
                    (pad.axes[0], pad.axes[1])
                };
                let mag = (x * x + y * y).sqrt().min(1.0);
                emissive = mesh::add(emissive, mesh::mul(accent, 0.05 + 1.5 * mag));
            }
            _ => {}
        }
        let label = p.label.map(|(l, color)| match l {
            Label::Glyph(g) => {
                // Face buttons light in their own colour; other symbols
                // just glow.
                let color = mix(color, g.lit().unwrap_or(color), pressed);
                (g.index(), color, pressed)
            }
            // Keycaps: dark print on the lit key.
            Label::Text(i) => (
                Glyph::ALL.len() + i,
                mix(color, [0.002, 0.006, 0.005], pressed),
                0.0,
            ),
        });
        out.push(Drawn {
            mesh: p.mesh,
            model: tilt * m * p.base,
            zones,
            rough: p.mat.rough,
            emissive,
            metal: p.mat.metal,
            clearcoat: p.mat.clearcoat,
            opacity: p.mat.opacity,
            label,
            texture: p.mat.texture,
            shadow: p.light == LightKind::Shadow,
        });
    }
    out
}

// ---- Camera ----------------------------------------------------------------

pub struct Camera {
    pub view_proj: M4,
    pub eye: V3,
    pub width: u32,
    pub height: u32,
}

/// Camera for `view`, fitted round the model; the image is `base_w` pixels
/// wide (height from the model's shape).
pub fn camera(scene: &Scene, view: View3D, base_w: f32) -> Camera {
    let (lo, hi) = (scene.lo, scene.hi);
    let c = mesh::mul(mesh::add(lo, hi), 0.5);
    let ext = mesh::sub(hi, lo);
    let radius = mesh::len(ext) * 0.5;
    let deg = |d: f32| d.to_radians();
    let (dir, up) = match view {
        View3D::Front => (
            [0.0, deg(44.0).sin(), deg(44.0).cos()],
            [0.0, 1.0, 0.0],
        ),
        View3D::Top => ([0.0, 1.0, 0.0001], [0.0, 0.0, -1.0]),
        View3D::Left | View3D::Right => {
            let s = if view == View3D::Left { -1.0 } else { 1.0 };
            let (yaw, pitch) = (deg(32.0) * s, deg(42.0));
            (
                [yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos()],
                [0.0, 1.0, 0.0],
            )
        }
        View3D::Back => ([0.0, deg(-22.0).sin(), -deg(22.0).cos()], [0.0, 1.0, 0.0]),
    };
    let dist = radius * 4.0;
    let eye = mesh::add(c, mesh::mul(mesh::norm(dir), dist));
    let view_m = M4::look_at(eye, c, up);
    // Fit the frustum round the model's corners, with room for tilting.
    let pad = mesh::mul(ext, 0.07);
    let (lo, hi) = (mesh::sub(lo, pad), mesh::add(hi, pad));
    let mut l = f32::MAX;
    let mut r = f32::MIN;
    let mut bt = f32::MAX;
    let mut t = f32::MIN;
    for i in 0..8 {
        let p = [
            if i & 1 == 0 { lo[0] } else { hi[0] },
            if i & 2 == 0 { lo[1] } else { hi[1] },
            if i & 4 == 0 { lo[2] } else { hi[2] },
        ];
        let q = view_m.point(p);
        let z = (-q[2]).max(1.0);
        l = l.min(q[0] / z);
        r = r.max(q[0] / z);
        bt = bt.min(q[1] / z);
        t = t.max(q[1] / z);
    }
    let aspect = ((r - l) / (t - bt).max(1e-4)).clamp(0.6, 3.0);
    let width = base_w.round().max(16.0) as u32;
    let height = (base_w / aspect).round().max(16.0) as u32;
    let near = (dist - radius * 2.0).max(1.0);
    let far = dist + radius * 2.0;
    // `l`..`t` are tangents (at distance 1): scale them to the near plane.
    let proj = M4::frustum(l * near, r * near, bt * near, t * near, near, far);
    Camera {
        view_proj: proj * view_m,
        eye,
        width,
        height,
    }
}

/// Small tilt toward the left stick (the "react to sticks" setting).
fn tilt_for(scene: &Scene, pad: &Pad) -> M4 {
    let c = mesh::mul(mesh::add(scene.lo, scene.hi), 0.5);
    M4::rotate_about(c, [0.0, 0.0, 1.0], -pad.axes[0] * 0.07)
        * M4::rotate_about(c, [1.0, 0.0, 0.0], pad.axes[1] * 0.05)
}

// ---- Models ----------------------------------------------------------------

/// Built models, kept while OBS Next runs (meshing takes a moment).
static CACHE: Mutex<Option<HashMap<String, Arc<Scene>>>> = Mutex::new(None);

/// The scene for these settings: the keyboard and mouse, the user's file
/// if it loads, an aim trainer model, or the built-in model. Returns it and,
/// if the file failed, why.
pub fn scene_for(cfg: &InputOverlayConfig) -> (Arc<Scene>, Option<String>) {
    use super::input_overlay::Model3D;
    if !cfg.layout.is_pad() {
        let key = format!(
            "kbm:{}:{}:{}",
            cfg.keyboard.key(),
            cfg.show_keyboard || !cfg.show_mouse,
            cfg.show_mouse
        );
        if let Some(s) = cached(&key) {
            return (s, None);
        }
        let s = Arc::new(kbm::build(cfg));
        store(key, s.clone());
        return (s, None);
    }
    let body = (cfg.body_color[3] > 0).then(|| [cfg.body_color[0], cfg.body_color[1], cfg.body_color[2]]);
    let mut error = None;
    let shape = cfg.shape3d();
    if shape == Model3D::File {
        if cfg.model_file.is_empty() {
            error = Some("no file picked".to_string());
        } else {
            let key = format!("file:{}", cfg.model_file);
            if let Some(s) = cached(&key) {
                return (s, None);
            }
            match gltf_model::load(std::path::Path::new(&cfg.model_file)) {
                Ok(s) => {
                    let s = Arc::new(s);
                    store(key, s.clone());
                    return (s, None);
                }
                Err(e) => error = Some(e),
            }
        }
    }
    let trainer = match shape {
        Model3D::TrainerPs => Some(trainer::Kind::Ps),
        Model3D::TrainerXbox => Some(trainer::Kind::Xbox),
        _ => None,
    };
    let key = match trainer {
        Some(k) => format!("trainer:{k:?}:{body:?}"),
        None => format!("{}:{:?}", cfg.model.key(), body),
    };
    if let Some(s) = cached(&key) {
        return (s, error);
    }
    let s = Arc::new(match trainer {
        Some(k) => trainer::build(k, body),
        None => build::build(cfg.model.spec(), body),
    });
    store(key, s.clone());
    (s, error)
}

fn cached(key: &str) -> Option<Arc<Scene>> {
    CACHE.lock().ok()?.as_ref()?.get(key).cloned()
}

fn store(key: String, s: Arc<Scene>) {
    if let Ok(mut c) = CACHE.lock() {
        let map = c.get_or_insert_with(HashMap::new);
        // A few models at most (each is a few MB).
        if map.len() >= 6 {
            map.clear();
        }
        map.insert(key, s);
    }
}

// ---- Running ---------------------------------------------------------------

/// Draw the 3D style until `stop` or the settings change. Falls back to the
/// flat style if there's no GPU to draw on.
pub fn run(
    config: InputOverlayConfig,
    shared: &Mutex<InputOverlayConfig>,
    frame: &Mutex<CapturedFrame>,
    stop: &AtomicBool,
    font: Option<&ab_glyph::FontArc>,
) {
    let (scene, error) = scene_for(&config);
    if let Some(e) = &error {
        eprintln!("[input overlay] 3D model file: {e}; using the built-in model");
    }
    let mut renderer = match render::Renderer::new(&scene, font) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[input overlay] 3D: {e}; drawing flat instead");
            super::input_overlay::run_flat(config, shared, frame, stop);
            return;
        }
    };
    let base_w = image_width(&scene, &config);
    let cam = camera(&scene, config.view, base_w);
    let mut pacer = super::input_overlay::Pacer::new();
    let kbm = !config.layout.is_pad();
    let mut tracker = super::input_overlay::Tracker::new(&config);
    let mut trail = (kbm && config.trail).then(|| Trail::new(&scene));
    let started = Instant::now();
    let mut last: Option<(Option<Pad>, Input)> = None;
    while super::input_overlay::keep_going(&config, shared, stop) {
        let (tick, dt) = pacer.wait();
        let (pad, input) = if kbm {
            let st = tracker.read(tick, dt);
            let mut input = Input {
                keys: st.keys,
                wheel: st.wheel,
                motion: (st.motion.0 as f32 / 80.0, st.motion.1 as f32 / 80.0),
                game: st.game,
                ..Input::idle()
            };
            if let Some(t) = &mut trail {
                t.update(&mut input, started.elapsed().as_secs_f32());
            }
            (None, input)
        } else {
            let snap = global_input::snapshot();
            let pad = snap.pads.get(config.pad as usize).cloned();
            let input = pad.as_ref().map(Input::from_pad).unwrap_or_else(Input::idle);
            (pad, input)
        };
        let now = (pad, input);
        if last.as_ref() == Some(&now) {
            continue;
        }
        let t0 = Instant::now();
        let (pad, input) = &now;
        let tilt = if config.tilt && !kbm {
            tilt_for(&scene, &input.pad)
        } else {
            M4::IDENTITY
        };
        let parts = pose(&scene, &config, input, tilt);
        let show_shadow = config.shadow && config.view != View3D::Back;
        let dim = !kbm && pad.is_none();
        match renderer.draw(&cam, &parts, show_shadow, config.background, dim) {
            Ok(data) => {
                pacer.rendered(t0.elapsed());
                if let Ok(mut f) = frame.lock() {
                    f.width = cam.width;
                    f.height = cam.height;
                    f.data = data;
                    f.shared = None;
                    f.seq = f.seq.wrapping_add(1);
                }
            }
            Err(e) => {
                eprintln!("[input overlay] 3D draw failed: {e}; drawing flat instead");
                super::input_overlay::run_flat(config, shared, frame, stop);
                return;
            }
        }
        last = Some(now);
    }
}

/// How wide the image is: 480 px × drawing size for a controller, wider for
/// keyboards (so the keycaps stay readable).
fn image_width(scene: &Scene, cfg: &InputOverlayConfig) -> f32 {
    let base = 480.0 * cfg.scale.clamp(0.5, 4.0);
    if cfg.layout.is_pad() {
        base
    } else {
        base * ((scene.hi[0] - scene.lo[0]) / 190.0).clamp(1.0, 2.8)
    }
}

/// Render one still (tests and previews): (width, height, BGRA).
#[cfg(test)]
pub fn still(cfg: &InputOverlayConfig, pad: &Pad) -> Result<(u32, u32, Vec<u8>), String> {
    still_input(cfg, &Input::from_pad(pad))
}

/// Render one still for this input (tests).
#[cfg(test)]
pub fn still_input(cfg: &InputOverlayConfig, input: &Input) -> Result<(u32, u32, Vec<u8>), String> {
    let (scene, _) = scene_for(cfg);
    let font = super::input_overlay::Font::load();
    let mut r = render::Renderer::new(&scene, font.as_ref().map(|f| &f.0))?;
    let cam = camera(&scene, cfg.view, image_width(&scene, cfg));
    let tilt = if cfg.tilt && cfg.layout.is_pad() {
        tilt_for(&scene, &input.pad)
    } else {
        M4::IDENTITY
    };
    let parts = pose(&scene, cfg, input, tilt);
    let data = r.draw(&cam, &parts, cfg.shadow && cfg.view != View3D::Back, cfg.background, false)?;
    Ok((cam.width, cam.height, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_png(path: &std::path::Path, w: u32, h: u32, bgra: &[u8]) {
        // Un-premultiply onto a dark grey (how it looks over a scene).
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for p in bgra.as_chunks::<4>().0 {
            let a = p[3] as f32 / 255.0;
            let bg = 34.0 * (1.0 - a);
            rgb.extend_from_slice(&[
                (p[2] as f32 + bg).min(255.0) as u8,
                (p[1] as f32 + bg).min(255.0) as u8,
                (p[0] as f32 + bg).min(255.0) as u8,
            ]);
        }
        let file = std::fs::File::create(path).unwrap();
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().unwrap().write_image_data(&rgb).unwrap();
    }

    /// Renders every model (and views) to PNGs in $PAD3D_SHOTS.
    #[test]
    #[ignore]
    fn shots() {
        use crate::core::input_overlay::OverlayLayout;
        use crate::core::pad_models::PadModel;
        let dir = std::path::PathBuf::from(std::env::var("PAD3D_SHOTS").expect("PAD3D_SHOTS"));
        std::fs::create_dir_all(&dir).unwrap();
        let only = std::env::var("PAD3D_ONLY").unwrap_or_default();
        let idle = Pad {
            id: String::new(),
            buttons: [0.0; std_pad::COUNT],
            axes: [0.0; 4],
        };
        let mut busy = idle.clone();
        busy.buttons[std_pad::A] = 1.0;
        busy.buttons[std_pad::RB] = 1.0;
        busy.buttons[std_pad::LT] = 0.8;
        busy.buttons[std_pad::UP] = 1.0;
        busy.buttons[std_pad::PADDLE1] = 1.0;
        busy.axes = [0.9, -0.5, 0.0, 0.0];
        for m in PadModel::ALL {
            if !only.is_empty() && !m.key().contains(&only) {
                continue;
            }
            // $PAD3D_VIEWS: e.g. "front,left"; default front (all with $PAD3D_ONLY).
            let pick = std::env::var("PAD3D_VIEWS").unwrap_or_default();
            let views: Vec<View3D> = if !pick.is_empty() {
                View3D::ALL.into_iter().filter(|v| pick.split(',').any(|k| k == v.key())).collect()
            } else if only.is_empty() {
                vec![View3D::Front]
            } else {
                View3D::ALL.to_vec()
            };
            for view in views {
                for (name, pad) in [("idle", &idle), ("busy", &busy)] {
                    let cfg = InputOverlayConfig {
                        layout: OverlayLayout::Controller,
                        model: m,
                        view,
                        scale: 1.5,
                        ..Default::default()
                    };
                    let t = std::time::Instant::now();
                    let (w, h, data) = still(&cfg, pad).unwrap();
                    eprintln!("{} {:?} {name}: {w}x{h} in {:?}", m.key(), view, t.elapsed());
                    save_png(&dir.join(format!("{}_{}_{name}.png", m.key(), view.key())), w, h, &data);
                }
            }
        }
    }

    /// `input` after half a second of the mouse sweeping round to its
    /// direction (the trail filled in).
    fn swept(scene: &Scene, input: Input) -> Input {
        let mut trail = Trail::new(scene);
        let (fx, fy) = input.motion;
        let end = fy.atan2(fx);
        let mut out = input.clone();
        for step in 0..=32 {
            let t = step as f32 * 0.016;
            let a = end - 1.4 * (1.0 - t / 0.512);
            out = Input {
                motion: (a.cos(), a.sin()),
                ..input.clone()
            };
            trail.update(&mut out, t);
        }
        out
    }

    #[test]
    fn mouse_trail_fills_and_fades() {
        use crate::core::input_overlay::OverlayLayout;
        let cfg = InputOverlayConfig {
            layout: OverlayLayout::KeyboardMouse,
            ..Default::default()
        };
        let scene = scene_for(&cfg).0;
        assert_eq!(scene.parts.iter().filter(|p| matches!(p.motion, Motion::Trail { .. })).count(), TRAIL);
        let moving = Input {
            motion: (1.0, 0.0),
            ..Input::idle()
        };
        let lit = swept(&scene, moving.clone());
        let n = lit.trail.iter().filter(|d| d[2] > 0.0).count();
        assert!(n >= 10, "only {n} dots");
        // Moving right: the dots sit left of where the mouse is.
        let (c, _) = mouse_box(&scene).unwrap();
        assert!(lit.trail[0][0] < c[0] + MOUSE_SLIDE);
        // A still mouse leaves nothing after the dots fade.
        let mut trail = Trail::new(&scene);
        let mut i = moving;
        trail.update(&mut i, 0.0);
        let mut still = Input::idle();
        trail.update(&mut still, 1.0);
        assert!(still.trail.iter().all(|d| d[2] == 0.0));
    }

    /// Renders the aim trainer's models and the 3D keyboards to PNGs in
    /// $PAD3D_SHOTS ($PAD3D_VIEWS picks cameras, default front).
    #[test]
    #[ignore]
    fn web_shots() {
        use crate::core::input_overlay::{KeyboardPreset, Model3D, OverlayLayout};
        let dir = std::path::PathBuf::from(std::env::var("PAD3D_SHOTS").expect("PAD3D_SHOTS"));
        std::fs::create_dir_all(&dir).unwrap();
        let pick = std::env::var("PAD3D_VIEWS").unwrap_or_default();
        let only = std::env::var("PAD3D_ONLY").unwrap_or_default();
        let views: Vec<View3D> = if pick.is_empty() {
            vec![View3D::Front]
        } else {
            View3D::ALL.into_iter().filter(|v| pick.split(',').any(|k| k == v.key())).collect()
        };
        let mut busy = Input::idle();
        for b in [std_pad::A, std_pad::B, std_pad::RB, std_pad::UP, std_pad::HOME] {
            busy.pad.buttons[b] = 1.0;
        }
        busy.pad.buttons[std_pad::LT] = 1.0;
        busy.pad.axes = [0.9, -0.5, 0.0, 0.0];
        for (name, shape) in [("trainer_ps", Model3D::TrainerPs), ("trainer_xbox", Model3D::TrainerXbox)] {
            if !only.is_empty() && !name.contains(&only) {
                continue;
            }
            for &view in &views {
                for (state, input) in [("idle", Input::idle()), ("busy", busy.clone())] {
                    let cfg = InputOverlayConfig {
                        layout: OverlayLayout::Controller,
                        model3d: Some(shape),
                        view,
                        scale: 1.5,
                        ..Default::default()
                    };
                    let t = Instant::now();
                    let (w, h, data) = still_input(&cfg, &input).unwrap();
                    eprintln!("{name} {view:?} {state}: {w}x{h} in {:?}", t.elapsed());
                    save_png(&dir.join(format!("{name}_{}_{state}.png", view.key())), w, h, &data);
                }
            }
        }
        let mut keys = Input::idle();
        for vk in [0x57u32, 0x41, 0x10, 0xA0, 0x20, 0x01, 0x26] {
            keys.keys[vk as usize / 64] |= 1 << (vk % 64);
        }
        keys.motion = (0.8, -0.3);
        keys.game = true;
        for preset in KeyboardPreset::ALL {
            let name = format!("kbm_{}", preset.key());
            if !only.is_empty() && !name.contains(&only) {
                continue;
            }
            for &view in &views {
                for (state, mut input) in [("idle", Input::idle()), ("busy", keys.clone())] {
                    let cfg = InputOverlayConfig {
                        layout: OverlayLayout::KeyboardMouse,
                        keyboard: preset,
                        view,
                        scale: 1.5,
                        ..Default::default()
                    };
                    if state == "busy" {
                        input = swept(&scene_for(&cfg).0, input);
                    }
                    let t = Instant::now();
                    let (w, h, data) = still_input(&cfg, &input).unwrap();
                    eprintln!("{name} {view:?} {state}: {w}x{h} in {:?}", t.elapsed());
                    save_png(&dir.join(format!("{name}_{}_{state}.png", view.key())), w, h, &data);
                }
            }
        }
    }

    /// Loads $PAD3D_GLB and renders it pressed and at rest into
    /// $PAD3D_SHOTS.
    #[test]
    #[ignore]
    fn own_model() {
        use crate::core::input_overlay::OverlayLayout;
        let file = std::env::var("PAD3D_GLB").expect("PAD3D_GLB");
        let dir = std::path::PathBuf::from(std::env::var("PAD3D_SHOTS").expect("PAD3D_SHOTS"));
        let scene = gltf_model::load(std::path::Path::new(&file)).unwrap();
        let moving = scene
            .parts
            .iter()
            .filter(|p| !matches!(p.motion, Motion::Fixed))
            .count();
        assert_eq!(moving, 2, "button_a and Stick_L move");
        let cfg = InputOverlayConfig {
            layout: OverlayLayout::Controller,
            model_file: file,
            ..Default::default()
        };
        let mut pad = Pad {
            id: String::new(),
            buttons: [0.0; std_pad::COUNT],
            axes: [0.0; 4],
        };
        let (w, h, d) = still(&cfg, &pad).unwrap();
        save_png(&dir.join("glb_idle.png"), w, h, &d);
        pad.buttons[std_pad::A] = 1.0;
        pad.axes = [1.0, 0.0, 0.0, 0.0];
        let (w, h, d2) = still(&cfg, &pad).unwrap();
        save_png(&dir.join("glb_busy.png"), w, h, &d2);
        assert_ne!(d, d2);
    }

    /// Renders $PAD3D_GLB from every camera, at rest and pressed, into
    /// $PAD3D_SHOTS (glb_<view>_<idle|busy>.png).
    #[test]
    #[ignore]
    fn glb_shots() {
        use crate::core::input_overlay::OverlayLayout;
        let file = std::env::var("PAD3D_GLB").expect("PAD3D_GLB");
        let dir = std::path::PathBuf::from(std::env::var("PAD3D_SHOTS").expect("PAD3D_SHOTS"));
        eprintln!("{}", gltf_model::describe(std::path::Path::new(&file)).unwrap());
        let idle = Pad {
            id: String::new(),
            buttons: [0.0; std_pad::COUNT],
            axes: [0.0; 4],
        };
        let mut busy = idle.clone();
        for b in [std_pad::A, std_pad::X, std_pad::RB, std_pad::UP, std_pad::HOME] {
            busy.buttons[b] = 1.0;
        }
        busy.buttons[std_pad::LT] = 1.0;
        busy.axes = [0.9, -0.5, -0.6, 0.6];
        for view in View3D::ALL {
            for (name, pad) in [("idle", &idle), ("busy", &busy)] {
                let cfg = InputOverlayConfig {
                    layout: OverlayLayout::Controller,
                    model_file: file.clone(),
                    view,
                    scale: 1.5,
                    ..Default::default()
                };
                let (w, h, data) = still(&cfg, pad).unwrap();
                save_png(&dir.join(format!("glb_{}_{name}.png", view.key())), w, h, &data);
            }
        }
    }

    /// Steady-state cost of one frame (draw + read back).
    #[test]
    #[ignore]
    fn frame_cost() {
        use crate::core::input_overlay::OverlayLayout;
        let cfg = InputOverlayConfig {
            layout: OverlayLayout::Controller,
            scale: 1.5,
            ..Default::default()
        };
        let t = Instant::now();
        let (scene, _) = scene_for(&cfg);
        eprintln!("model built in {:?}", t.elapsed());
        let t = Instant::now();
        let mut r = render::Renderer::new(&scene, None).unwrap();
        eprintln!("renderer ready in {:?}", t.elapsed());
        let cam = camera(&scene, cfg.view, 480.0 * cfg.scale);
        let mut pad = Pad {
            id: String::new(),
            buttons: [0.0; std_pad::COUNT],
            axes: [0.0; 4],
        };
        let mut worst = std::time::Duration::ZERO;
        let t = Instant::now();
        for i in 0..120 {
            pad.axes[0] = (i as f32 * 0.1).sin();
            pad.buttons[std_pad::RT] = (i % 10) as f32 / 10.0;
            let f = Instant::now();
            let parts = pose(&scene, &cfg, &Input::from_pad(&pad), tilt_for(&scene, &pad));
            r.draw(&cam, &parts, true, [0; 4], false).unwrap();
            worst = worst.max(f.elapsed());
        }
        eprintln!(
            "{}x{}: {:?} a frame, worst {:?}",
            cam.width,
            cam.height,
            t.elapsed() / 120,
            worst
        );
    }

    #[test]
    fn matrices() {
        let m = M4::translate([1.0, 2.0, 3.0]) * M4::rotate([0.0, 1.0, 0.0], std::f32::consts::FRAC_PI_2);
        let p = m.point([1.0, 0.0, 0.0]);
        assert!((p[0] - 1.0).abs() < 1e-5 && (p[2] - 2.0).abs() < 1e-5, "{p:?}");
        let r = M4::rotate_about([5.0, 0.0, 0.0], [0.0, 0.0, 1.0], std::f32::consts::PI);
        let q = r.point([6.0, 0.0, 0.0]);
        assert!((q[0] - 4.0).abs() < 1e-4, "{q:?}");
    }
}
