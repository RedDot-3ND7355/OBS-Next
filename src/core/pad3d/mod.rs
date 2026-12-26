//! The Input Overlay's 3D style: controllers as lit, moving 3D models,
//! drawn on the GPU (an offscreen wgpu device of its own) and read back like
//! the other CPU-drawn sources.
//!
//! Models are the built-in ones (`build`, from each `PadSpec`) or the
//! user's own .glb / .gltf (`gltf_model`), whose parts move by their names
//! (button_a, stick_l, trigger_r, paddle_1, …).

mod build;
mod gltf_model;
pub mod mesh;
mod render;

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
}

impl Glyph {
    pub const ALL: [Glyph; 8] = [
        Glyph::A,
        Glyph::B,
        Glyph::X,
        Glyph::Y,
        Glyph::Cross,
        Glyph::Circle,
        Glyph::Square,
        Glyph::Triangle,
    ];
    fn index(self) -> usize {
        Self::ALL.iter().position(|g| *g == self).unwrap_or(0)
    }

    /// Pressed: the button's own colour (linear).
    pub fn lit(self) -> V3 {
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
        };
        let c = lit_color(ps, b).unwrap_or([255; 3]);
        lin_rgb([c[0], c[1], c[2], 255])
    }
}

#[derive(Debug, Clone)]
pub struct Part {
    pub mesh: usize,
    pub mat: Mat,
    pub motion: Motion,
    pub light: LightKind,
    /// Symbol on the top and its colour.
    pub label: Option<(Glyph, V3)>,
    /// Face buttons: the colour they light in when pressed (linear).
    pub lit: Option<V3>,
    /// Where the part sits in the model (glTF node transforms; identity
    /// for the built-in models, meshed in place).
    pub base: M4,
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
            label,
            lit: label.map(|(g, _)| g.lit()),
            base: M4::IDENTITY,
        });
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
    /// Atlas rectangle (u0, v0, u1, v1) and symbol colour, or none.
    /// Atlas rect, colour, glow (0..1, pressed).
    pub label: Option<([f32; 4], V3, f32)>,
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

/// Every part's transform and colours for this controller state.
pub fn pose(scene: &Scene, cfg: &InputOverlayConfig, pad: &Pad, tilt: M4) -> Vec<Drawn> {
    let accent = lin_rgb(cfg.pressed_color);
    let b = |i: usize| pad.buttons.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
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
            Motion::Dpad { pivot, max } => {
                let x = b(std_pad::RIGHT) - b(std_pad::LEFT);
                let z = b(std_pad::DOWN) - b(std_pad::UP);
                let any = b(std_pad::UP)
                    .max(b(std_pad::DOWN))
                    .max(b(std_pad::LEFT))
                    .max(b(std_pad::RIGHT));
                let m = M4::rotate_about(pivot, [0.0, 0.0, 1.0], -x * max)
                    * M4::rotate_about(pivot, [1.0, 0.0, 0.0], z * max);
                (m, any)
            }
        };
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
            _ => {}
        }
        let label = p.label.map(|(g, color)| {
            let i = g.index() as f32;
            let n = Glyph::ALL.len() as f32;
            let color = mix(color, g.lit(), pressed);
            ([i / n, 0.0, (i + 1.0) / n, 1.0], color, pressed)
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

/// The scene for these settings: the user's file if it loads, else the
/// built-in model. Returns it and, if the file failed, why.
pub fn scene_for(cfg: &InputOverlayConfig) -> (Arc<Scene>, Option<String>) {
    let body = (cfg.body_color[3] > 0).then(|| [cfg.body_color[0], cfg.body_color[1], cfg.body_color[2]]);
    let mut error = None;
    if !cfg.model_file.is_empty() {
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
    let key = format!("{}:{:?}", cfg.model.key(), body);
    if let Some(s) = cached(&key) {
        return (s, error);
    }
    let s = Arc::new(build::build(cfg.model.spec(), body));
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
    let base_w = 480.0 * config.scale.clamp(0.5, 4.0);
    let cam = camera(&scene, config.view, base_w);
    let mut pacer = super::input_overlay::Pacer::new();
    let mut last: Option<Option<Pad>> = None;
    let mut first = true;
    while super::input_overlay::keep_going(&config, shared, stop) {
        let (_tick, _dt) = pacer.wait();
        let snap = global_input::snapshot();
        let pad = snap.pads.get(config.pad as usize).cloned();
        if !first && last.as_ref() == Some(&pad) {
            continue;
        }
        first = false;
        let t0 = Instant::now();
        let p = pad.clone().unwrap_or(Pad {
            id: String::new(),
            buttons: [0.0; std_pad::COUNT],
            axes: [0.0; 4],
        });
        let tilt = if config.tilt {
            tilt_for(&scene, &p)
        } else {
            M4::IDENTITY
        };
        let parts = pose(&scene, &config, &p, tilt);
        let show_shadow = config.shadow && config.view != View3D::Back;
        let dim = pad.is_none();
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
        last = Some(pad);
    }
}

/// Render one still (tests and previews): (width, height, BGRA).
#[cfg(test)]
pub fn still(cfg: &InputOverlayConfig, pad: &Pad) -> Result<(u32, u32, Vec<u8>), String> {
    let (scene, _) = scene_for(cfg);
    let font = super::input_overlay::Font::load();
    let mut r = render::Renderer::new(&scene, font.as_ref().map(|f| &f.0))?;
    let cam = camera(&scene, cfg.view, 480.0 * cfg.scale);
    let tilt = if cfg.tilt {
        tilt_for(&scene, pad)
    } else {
        M4::IDENTITY
    };
    let parts = pose(&scene, cfg, pad, tilt);
    let data = r.draw(&cam, &parts, cfg.shadow && cfg.view != View3D::Back, cfg.background, false)?;
    Ok((cam.width, cam.height, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_png(path: &std::path::Path, w: u32, h: u32, bgra: &[u8]) {
        // Un-premultiply onto a dark grey (how it looks over a scene).
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        for p in bgra.chunks_exact(4) {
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
            let parts = pose(&scene, &cfg, &pad, tilt_for(&scene, &pad));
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
