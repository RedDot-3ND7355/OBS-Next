//! The built-in 3D controllers, modelled from their `PadSpec`.
//!
//! World space: millimetres, x right, y up out of the face, z toward the
//! player (the spec's front-view y). The shell is the spec's outline
//! extruded with soft edges, grips hanging down and back, wells carved for
//! the sticks and buttons; every moving part is a mesh of its own.

use super::mesh::*;
use super::{Glyph, LightKind, Mat, Motion, Scene};
use crate::core::global_input::std_pad;
use crate::core::pad_models::{self, DpadKind, Light, PadSpec, SmallShape};
use crate::core::pad_shape::{self, Fields};
use std::sync::Arc;

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The shell: the traced hull (or the simple body), with wells and holes
/// carved where the sticks and buttons go, each at the face's own height
/// there (the face isn't flat).
pub struct Shell {
    s: &'static PadSpec,
    hull: Option<Arc<Fields>>,
    cuts: Vec<Cut>,
    /// Left bumper and trigger centres (the right ones are mirrored).
    pub bumper: V3,
    pub trigger: V3,
    /// Measured bumper / trigger shapes, if the model has them.
    bumper_f: Option<Arc<Fields>>,
    trigger_f: Option<Arc<Fields>>,
    /// The trigger's hinge and the half size of its box (measured ones).
    pub trigger_pivot: V3,
    pub part_half: (V3, V3),
    /// Middle of the top edge, a little behind the face (DS4 light bar).
    pub top_edge: V3,
}

enum Cut {
    /// Upright cylinder: centre, radius, half height, edge round, blend.
    Cyl(V3, f32, f32, f32, f32),
    /// Box: centre, half size, edge round, blend.
    Box(V3, V3, f32, f32),
}

impl Shell {
    pub fn new(s: &'static PadSpec) -> Shell {
        let mut sh = Shell {
            s,
            hull: s.hull.as_ref().map(pad_shape::fields),
            cuts: Vec::new(),
            bumper: [0.0; 3],
            trigger: [0.0; 3],
            bumper_f: s.bumper_hull.as_ref().map(pad_shape::fields),
            trigger_f: s.trigger_hull.as_ref().map(pad_shape::fields),
            trigger_pivot: [0.0; 3],
            part_half: ([0.0; 3], [0.0; 3]),
            top_edge: [0.0; 3],
        };
        let base = |p: V3| sh.base(p);
        // The face's height round a spot: the highest of a few samples.
        let face = |c: (f32, f32), r: f32| {
            let mut y = top_at(&base, c.0, c.1);
            for (dx, dz) in [(r, 0.0), (-r, 0.0), (0.0, r), (0.0, -r)] {
                y = y.max(top_at(&base, c.0 + dx, c.1 + dz));
            }
            y
        };
        let mut cuts = Vec::new();
        for c in [s.lstick, s.rstick] {
            let y = face(c, s.well);
            cuts.push(Cut::Cyl([c.0, y + 1.2, c.1], s.well, 2.6, 0.6, 1.4));
        }
        for (_, (fx, fy)) in pad_models::face_buttons(s) {
            let c = (s.face.0 + fx, s.face.1 + fy);
            let y = face(c, s.face_r);
            cuts.push(Cut::Cyl([c.0, y + 0.8, c.1], s.face_r + 0.7, 1.8, 0.3, 0.7));
        }
        let dr = match s.dpad_kind {
            DpadKind::Disc => s.dpad_size * 0.6,
            DpadKind::Hybrid => s.dpad_size * 0.56,
            _ => s.dpad_size * 0.55,
        };
        let y = face(s.dpad, dr * 0.8);
        cuts.push(Cut::Cyl([s.dpad.0, y + 0.9, s.dpad.1], dr, 1.6, 0.4, 1.0));
        if let Some((c, w, h)) = s.touchpad {
            // A measured face: the touchpad follows it (`Shell::sd`).
            if !sh.curved_pad() {
                let y = face(c, w.min(h) * 0.4);
                cuts.push(Cut::Box([c.0, y + 0.9, c.1], [w / 2.0 + 0.8, 1.6, h / 2.0 + 0.8], 3.0, 0.8));
            }
        }
        // The top edge at (x, y): march in from beyond it.
        let edge = |x: f32, y: f32| {
            let mut z = -90.0;
            for _ in 0..400 {
                let d = base([x, y, z]);
                if d < 0.05 {
                    break;
                }
                z += d.max(0.05);
            }
            z
        };
        // Bumper on the top edge just under the face's height there; the
        // trigger below it toward the back, in a pocket of its own.
        let bx = s.bumper.0;
        let fy = top_at(&base, bx, edge(bx, 0.0) + 9.0);
        let by = fy - 4.0;
        let bumper = [bx, by, edge(bx, by) + 1.2];
        let (tx, tw) = s.trigger;
        let ty = by - 11.0;
        let trigger = [tx, ty, edge(tx, ty) + 2.5];
        if s.trigger_hull.is_none() {
            for side in [-1.0f32, 1.0] {
                let c = [-side * tx, ty - 1.0, trigger[2] + 3.0];
                cuts.push(Cut::Box(c, [tw / 2.0 + 1.6, 8.5, 7.0], 2.5, 1.5));
            }
        }
        let my = top_at(&base, 0.0, edge(0.0, 0.0) + 9.0) - 13.0;
        let top_edge = [0.0, my, edge(0.0, my)];
        sh.cuts = cuts;
        sh.bumper = bumper;
        sh.trigger = trigger;
        sh.trigger_pivot = [tx, by - 2.0, bumper[2] + 2.5];
        // Measured parts: centred on their own outlines; the trigger
        // hinges at its top front edge.
        let mid = |h: &pad_shape::Hull| {
            let (x0, z0, x1, z1) = h.top_bounds();
            let (y0, y1) = h.depth();
            ([(x0 + x1) / 2.0, (y0 + y1) / 2.0, (z0 + z1) / 2.0], [(x1 - x0) / 2.0, (y1 - y0) / 2.0, (z1 - z0) / 2.0])
        };
        if let Some(h) = &s.bumper_hull {
            let (c, half) = mid(h);
            sh.bumper = c;
            sh.part_half.0 = half;
        }
        if let Some(h) = &s.trigger_hull {
            let (c, half) = mid(h);
            sh.trigger = c;
            sh.part_half.1 = half;
            sh.trigger_pivot = [c[0], c[1] + half[1], c[2] - half[2]];
        }
        sh.top_edge = top_edge;
        sh
    }

    /// The face's height round (x, z): the highest of a few samples.
    pub fn face_at(&self, c: (f32, f32), r: f32) -> f32 {
        let base = |p: V3| self.base(p);
        let mut y = top_at(&base, c.0, c.1);
        for (dx, dz) in [(r, 0.0), (-r, 0.0), (0.0, r), (0.0, -r)] {
            y = y.max(top_at(&base, c.0 + dx, c.1 + dz));
        }
        y
    }

    /// Whether the touchpad is a layer on a measured, curved face.
    pub fn curved_pad(&self) -> bool {
        self.s.touchpad.is_some() && self.s.hull.is_some_and(|h| h.face.is_some())
    }

    /// The curved touchpad grown by `grow`: a skin from `below` under the
    /// face to `above` over it.
    pub fn pad_layer(&self, p: V3, grow: f32, below: f32, above: f32) -> f32 {
        let Some((c, w, h)) = self.s.touchpad else {
            return f32::MAX;
        };
        let rect = pad_models::sd_round_rect((p[0], p[2]), c, (w / 2.0 + grow, h / 2.0 + grow), 3.0 + grow);
        let d = self.base(p);
        rect.max(d - above).max(-(d + below))
    }

    /// The shell before carving.
    fn base(&self, p: V3) -> f32 {
        match &self.hull {
            Some(f) => {
                let mut d = f.sd(p);
                if let Some((r, top, rise)) = self.s.stick_boss {
                    // Housings: upright cylinders round the sticks, down to
                    // the back shell, their tops tilted toward the player.
                    let (sx, sz) = self.s.rstick;
                    let (dx, dz) = (p[0].abs() - sx, p[2] - sz);
                    let e = 2.0;
                    let radial = (dx * dx + dz * dz).sqrt() - r + e;
                    let lid = (p[1] - (top + rise * dz)) / (1.0 + rise * rise).sqrt();
                    let vert = lid.max(-4.0 - p[1]) + e;
                    let boss = (radial.max(0.0).powi(2) + vert.max(0.0).powi(2)).sqrt() + radial.max(vert).min(0.0) - e;
                    d = smin(d, boss, 1.5);
                }
                d
            }
            None => legacy_body(self.s, p),
        }
    }

    /// Outline seen from the face, (x, z).
    fn outline(&self, x: f32, z: f32) -> f32 {
        match &self.hull {
            Some(f) => f.top.at((x, z)),
            None => self.s.outline_sd((x, z)),
        }
    }

    /// The left bumper (the right one mirrors it): a strip cut from the
    /// shell's own edge, so it follows the model's shoulder (Xbox bumpers
    /// wrap round the corner, PlayStation ones run along the top).
    pub fn bumper_sd(&self, p: V3) -> f32 {
        if let Some(f) = &self.bumper_f {
            return f.sd(p);
        }
        let (bx, bw) = self.s.bumper;
        let o = self.outline(p[0], p[2]);
        let band = (o - 0.7).max(-(o + 7.5));
        let span = (p[0] - bx).abs() - bw / 2.0;
        let slab = (p[1] - self.bumper[1]).abs() - 3.2;
        let wrap = p[2] - (self.bumper[2] + 13.0);
        pad_shape::smax(pad_shape::smax(band, slab, 1.6), span.max(wrap), 2.5)
    }

    pub fn sd(&self, p: V3) -> f32 {
        let mut d = self.base(p);
        if self.bumper != [0.0; 3] {
            // The bumpers' slots.
            let q = [-(p[0].abs()), p[1], p[2]];
            d = ssub(d, self.bumper_sd(q) - 0.5, 0.6);
            if let Some(f) = &self.trigger_f {
                d = ssub(d, f.sd(q) - 0.8, 0.8);
            }
        }
        if self.curved_pad() {
            d = ssub(d, self.pad_layer(p, 0.8, 1.6, 4.0), 0.5);
        }
        for c in &self.cuts {
            d = match *c {
                Cut::Cyl(c, r, h, round, k) => ssub(d, sd_cyl(sub(p, c), r, h, round), k),
                Cut::Box(c, half, round, k) => ssub(d, sd_box(sub(p, c), half, round), k),
            };
        }
        d
    }

    /// (y0, y1): from the bottom of the grips to above the face.
    pub fn depth(&self) -> (f32, f32) {
        match &self.s.hull {
            Some(h) => {
                let (y0, y1) = h.depth();
                (y0 - 2.0, y1 + 4.0)
            }
            None => {
                let t = self.s.body.thick / 2.0;
                (-t - self.s.body.grip_drop - 22.0, t + 4.0)
            }
        }
    }
}

/// The simple body: outline extruded, grips as capsules.
fn legacy_body(s: &PadSpec, p: V3) -> f32 {
    let b = &s.body;
    let t = b.thick / 2.0;
    // Middle block: the outline's centre part, extruded with soft edges.
    let mid = pad_models::sd_round_rect(
        (p[0], p[2]),
        (0.0, (b.top + b.bottom) / 2.0),
        (b.half_w, (b.bottom - b.top) / 2.0),
        b.corner,
    );
    // The face is a little domed: thinner toward the edges.
    let dome = 1.5 * (1.0 - (p[0] / 70.0).powi(2)).max(0.0);
    let y = p[1] - dome * 0.5;
    let slab = extrude(mid, y, t + dome * 0.5, (t * 0.85).min(10.0));
    // Grips: flattened capsules from the shoulders, hanging down and back.
    let q = [-(p[0].abs()), p[1] * 1.18, p[2]];
    let a = [b.grip_top.0, -t * 0.35 * 1.18, b.grip_top.1];
    let e = [b.grip_end.0, -b.grip_drop * 1.18, b.grip_end.1];
    let grip = sd_capsule(q, a, e, b.grip_r.0 * 0.92, b.grip_r.1 * 0.92) / 1.18;
    let d = smin(slab, grip, 9.0);
    // The back bulges a little in the middle (battery / handle).
    let belly = sd_box(sub(p, [0.0, -t * 0.55, (b.top + b.bottom) / 2.0 + 4.0]), [b.half_w * 0.62, t * 0.55, 20.0], 9.0);
    smin(d, belly, 8.0)
}

/// Zone weights on the shell: (shell, plate, grip rubber).
fn zones(s: &PadSpec, p: V3) -> V3 {
    let b = &s.body;
    let t = b.thick / 2.0;
    let plate = if s.colors.plate != s.colors.body {
        // The middle of the face (DualSense's dark centre).
        let d = if s.plate.is_empty() {
            pad_models::sd_round_rect((p[0], p[2]), (0.0, -6.0), (33.0, 30.0), 16.0)
        } else {
            pad_shape::poly_sd(s.plate, (p[0], p[2]))
        };
        // Measured shells: the whole front half; else fade in up the face.
        let up = if s.hull.is_some_and(|h| h.face.is_some()) {
            smoothstep(-1.5, 0.5, p[1])
        } else {
            smoothstep(t * 0.2, t * 0.6, p[1])
        };
        smoothstep(0.6, -0.6, d) * up
    } else {
        0.0
    };
    let grip = if s.textured_grips {
        smoothstep(4.0, 14.0, p[2] - b.grip_top.1)
            * smoothstep(t * 0.7, t * 0.1, p[1])
            * smoothstep(30.0, 42.0, p[0].abs())
    } else {
        0.0
    };
    let plate = plate * (1.0 - grip);
    [(1.0 - plate - grip).max(0.0), plate, grip]
}

/// Height of the shell's surface at (x, z), marching down from above.
fn top_at(f: &dyn Fn(V3) -> f32, x: f32, z: f32) -> f32 {
    march(f, x, z, 60.0, -1.0)
}

/// Height of the underside at (x, z).
fn bottom_at(f: &dyn Fn(V3) -> f32, x: f32, z: f32) -> f32 {
    march(f, x, z, -80.0, 1.0)
}

fn march(f: &dyn Fn(V3) -> f32, x: f32, z: f32, from: f32, dir: f32) -> f32 {
    let mut y = from;
    for _ in 0..200 {
        let d = f([x, y, z]);
        if d < 0.02 {
            return y;
        }
        y += dir * d.max(0.05);
        if y.abs() > 100.0 {
            break;
        }
    }
    0.0
}

fn lin(c: [u8; 3]) -> V3 {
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

fn scale3(c: V3, k: f32) -> V3 {
    [c[0] * k, c[1] * k, c[2] * k]
}

/// Plain material: one colour.
fn plain(c: V3, rough: f32) -> Mat {
    Mat {
        zones: [c, c, c],
        rough: [rough; 3],
        metal: 0.0,
        clearcoat: 0.3,
        opacity: 1.0,
        texture: None,
    }
}

/// A part meshed from `f` inside a box round `centre` (half size `half`).
fn part(f: &(dyn Fn(V3) -> f32 + Sync), centre: V3, half: V3, step: f32, look: &Look) -> super::mesh::Mesh {
    mesh(
        f,
        sub(centre, half),
        add(centre, half),
        step,
        look,
    )
}

/// Build a model's scene. `body`: the shell colour (sRGB), or the model's.
pub fn build(s: &'static PadSpec, body: Option<[u8; 3]>) -> Scene {
    let shell = Shell::new(s);
    let sh = |p: V3| shell.sd(p);
    let (sy0, sy1) = shell.depth();
    let mut sc = Scene::default();
    let shell_c = lin(body.unwrap_or(s.colors.body));
    let rubber = if s.colors.body[0] > 0x80 {
        scale3(lin(s.colors.plate), 1.4)
    } else {
        scale3(shell_c, 0.55)
    };
    let mut shell_mat = Mat {
        zones: [shell_c, lin(s.colors.plate), rubber],
        rough: [0.5, 0.36, 0.9],
        metal: 0.0,
        clearcoat: if s.clear { 0.9 } else { 0.25 },
        opacity: if s.clear { 0.55 } else { 1.0 },
        texture: None,
    };
    if s.clear {
        shell_mat.rough = [0.12, 0.12, 0.3];
    } else if !s.ps {
        // Xbox-style pads: dark satin plastic.
        shell_mat.rough = [0.48, 0.4, 0.9];
        shell_mat.clearcoat = 0.12;
    }
    // ---- Shell.
    let (x0, y0, x1, y1) = s.bounds();
    let zone = move |p: V3| zones(s, p);
    let shell_mesh = mesh(
        &sh,
        [x0 - 2.0, sy0, y0 + 4.0],
        [x1 + 2.0, sy1, y1 + 4.0],
        0.6,
        &Look {
            zone: Some(&zone),
            uv: None,
            ao: true,
        },
    );
    sc.add(shell_mesh, shell_mat, Motion::Fixed, LightKind::None, None);
    if s.light == Light::Shell {
        // Glow inside the clear shell.
        let core = |p: V3| shell.sd(p) + 6.0;
        let m = mesh(
            &core,
            [x0, sy0, y0 + 6.0],
            [x1, sy1 - 4.0, y1],
            1.2,
            &Look::PLAIN,
        );
        sc.add(m, plain([0.03, 0.035, 0.04], 0.6), Motion::Fixed, LightKind::Accent(0.06), None);
    }

    let btn_c = lin(s.colors.buttons);
    let stick_c = lin(s.colors.sticks);
    let elite = s.textured_grips && !s.ps && s.paddles.len() == 4 && s.label.contains("Elite");

    // ---- Sticks.
    for (right, c, click) in [(false, s.lstick, std_pad::LS), (true, s.rstick, std_pad::RS)] {
        let sy = shell.face_at(c, s.well);
        let base = [c.0, sy - 1.5, c.1];
        let r = s.stick_r;
        let stick = move |p: V3| {
            let q = sub(p, base);
            let shaft = sd_cyl(sub(q, [0.0, 3.0, 0.0]), 3.4, 4.5, 0.5);
            let dome = sd_sphere(sub(q, [0.0, -2.5, 0.0]), r * 1.05).max(-q[1] - 1.0);
            let cap_c = [0.0, 8.6, 0.0];
            let mut cap = sd_cyl(sub(q, cap_c), r, 1.7, 1.3);
            // Dished top.
            cap = ssub(cap, sd_sphere(sub(q, [0.0, 8.6 + 1.7 + r * 1.9, 0.0]), r * 2.0), 0.6);
            // Grip ring round the rim.
            let ring = sd_torus(sub(q, [0.0, 9.6, 0.0]), r - 0.9, 0.7);
            let mut d = smin(smin(shaft, cap, 1.2), dome, 1.5);
            d = d.min(ring);
            d
        };
        let m = part(&stick, add(base, [0.0, 4.5, 0.0]), [r + 2.0, 9.0, r + 2.0], 0.3, &Look::PLAIN);
        sc.add(
            m,
            plain(stick_c, 0.75),
            Motion::Stick {
                right,
                click,
                pivot: [c.0, sy - 4.0, c.1],
                max: 0.3,
            },
            LightKind::None,
            None,
        );
        if s.light == Light::StickRings || s.light == Light::Shell {
            let rc = [c.0, sy - 0.2, c.1];
            let ring = move |p: V3| sd_torus(sub(p, rc), r * 1.6 + 0.2, 0.75);
            let m = part(&ring, rc, [r * 1.6 + 2.0, 2.0, r * 1.6 + 2.0], 0.25, &Look::PLAIN);
            sc.add(m, plain([0.0; 3], 0.4), Motion::Fixed, LightKind::Accent(1.0), None);
        }
    }

    // ---- Face buttons.
    for (button, (fx, fy)) in pad_models::face_buttons(s) {
        let c = (s.face.0 + fx, s.face.1 + fy);
        let sy = shell.face_at(c, s.face_r);
        let centre = [c.0, sy + 0.2, c.1];
        let r = s.face_r;
        let f = move |p: V3| {
            let q = sub(p, centre);
            let body = sd_cyl(q, r, 1.6, 0.9);
            // Domed top, no wider than the button.
            let dome = sd_sphere(sub(q, [0.0, -r * 2.2 + 1.9, 0.0]), r * 2.2).max((q[0] * q[0] + q[2] * q[2]).sqrt() - r);
            smin(body, dome, 0.5)
        };
        let uv = move |p: V3| [(p[0] - c.0) / (2.0 * r) + 0.5, (p[2] - c.1) / (2.0 * r) + 0.5];
        let m = part(
            &f,
            centre,
            [r + 1.0, 3.0, r + 1.0],
            0.22,
            &Look {
                zone: None,
                uv: Some(&uv),
                ao: false,
            },
        );
        let glyph = match (s.ps, button) {
            (false, std_pad::A) => Glyph::A,
            (false, std_pad::B) => Glyph::B,
            (false, std_pad::X) => Glyph::X,
            (false, _) => Glyph::Y,
            (true, std_pad::A) => Glyph::Cross,
            (true, std_pad::B) => Glyph::Circle,
            (true, std_pad::X) => Glyph::Square,
            (true, _) => Glyph::Triangle,
        };
        let mut mat = plain(btn_c, 0.28);
        mat.clearcoat = 0.8;
        if s.clear {
            mat.opacity = 0.88;
        }
        sc.add(
            m,
            mat,
            Motion::Press {
                button,
                dir: [0.0, -1.0, 0.0],
                depth: 1.3,
            },
            LightKind::None,
            Some((glyph, lin(pad_models::symbol_color(s, button)))),
        );
    }

    // ---- D-pad.
    let sz = s.dpad_size;
    let (dx, dz) = s.dpad;
    let dy = shell.face_at((dx, dz), sz * 0.44) + 0.1;
    let dc = [dx, dy, dz];
    let arm = sz * 0.34;
    match s.dpad_kind {
        DpadKind::Split => {
            // Four arrow buttons.
            for (mask, dir) in [
                (std_pad::UP, [0.0, -1.0]),
                (std_pad::DOWN, [0.0, 1.0]),
                (std_pad::LEFT, [-1.0, 0.0]),
                (std_pad::RIGHT, [1.0, 0.0]),
            ] {
                let (ux, uz) = (dir[0], dir[1]);
                let mid = [dx + ux * sz * 0.3, dy, dz + uz * sz * 0.3];
                let ang = uz.atan2(ux);
                let f = move |p: V3| {
                    // Long along x (outward), the inner end pointed.
                    let q = rot_y(sub(p, mid), -ang);
                    let b = sd_box(q, [sz * 0.17, 1.6, arm * 0.48], 1.0);
                    let tip_x = -sz * 0.17 - arm * 0.12;
                    let wedge = (q[2].abs() - (q[0] - tip_x)) * std::f32::consts::FRAC_1_SQRT_2;
                    sint(b, wedge, 0.6)
                };
                let m = part(&f, mid, [sz * 0.3, 3.0, sz * 0.3], 0.22, &Look::PLAIN);
                sc.add(
                    m,
                    plain(btn_c, 0.32),
                    Motion::Press {
                        button: mask,
                        dir: [0.0, -1.0, 0.0],
                        depth: 1.1,
                    },
                    LightKind::None,
                    None,
                );
            }
        }
        kind => {
            let disc = kind == DpadKind::Disc;
            let hybrid = kind == DpadKind::Hybrid;
            let f = move |p: V3| {
                let q = sub(p, dc);
                if hybrid {
                    // Disc, its top dished; a low faceted cross stands up
                    // from the dish.
                    let r = sz / 2.0;
                    let disc = sd_cyl(sub(q, [0.0, -0.8, 0.0]), r, 1.6, 1.0);
                    let dish = sd_sphere(sub(q, [0.0, 0.8 + 3.0 * r, 0.0]), 3.0 * r);
                    let cup = ssub(disc, dish, 0.6);
                    let arm = sz * 0.36;
                    let plus = sd_box(sub(q, [0.0, -0.2, 0.0]), [r * 0.86, 1.1, arm / 2.0], 0.9)
                        .min(sd_box(sub(q, [0.0, -0.2, 0.0]), [arm / 2.0, 1.1, r * 0.86], 0.9));
                    let d = smin(cup, plus, 0.5);
                    return ssub(d, sd_sphere(sub(q, [0.0, 0.9 + sz * 0.3, 0.0]), sz * 0.3), 0.4);
                }
                let plus = sd_box(q, [sz / 2.0, 1.8, arm / 2.0], 1.2)
                    .min(sd_box(q, [arm / 2.0, 1.8, sz / 2.0], 1.2));
                let mut d = if disc {
                    smin(sd_cyl(sub(q, [0.0, -0.6, 0.0]), sz * 0.55, 1.2, 0.8), plus, 0.4)
                } else {
                    plus
                };
                // Dimple in the middle.
                d = ssub(d, sd_sphere(sub(q, [0.0, 1.8 + sz * 0.3, 0.0]), sz * 0.33), 0.4);
                d
            };
            let m = part(&f, dc, [sz * 0.62, 3.0, sz * 0.62], 0.22, &Look::PLAIN);
            let mut mat = plain(btn_c, 0.3);
            if disc && s.textured_grips {
                mat = plain([0.32, 0.33, 0.36], 0.25);
                mat.metal = 0.9;
            }
            sc.add(
                m,
                mat,
                Motion::Dpad {
                    pivot: [dx, dy - 3.0, dz],
                    max: 0.14,
                },
                LightKind::None,
                None,
            );
        }
    }

    // ---- Bumpers and triggers on the top edge.
    let (bx, bw) = s.bumper;
    let (tx, tw) = s.trigger;
    for (side, x) in [(-1.0f32, bx), (1.0, -bx)] {
        let right = side > 0.0;
        let measured = s.bumper_hull.is_some();
        let bxm = if measured { shell.bumper[0] * -side } else { x };
        let c = [bxm, shell.bumper[1], shell.bumper[2] + if measured { 0.0 } else { 3.0 }];
        let bhalf = if measured {
            add(shell.part_half.0, [2.0; 3])
        } else {
            [bw / 2.0 + 3.0, 5.0, 14.0]
        };
        let sh_ref = &shell;
        // The right bumper is the left one mirrored.
        let flip = if right { -1.0 } else { 1.0 };
        let f = move |p: V3| sh_ref.bumper_sd([p[0] * flip, p[1], p[2]]);
        let m = part(&f, c, bhalf, 0.3, &Look::PLAIN);
        sc.add(
            m,
            plain(btn_c, 0.4),
            Motion::Press {
                button: if right { std_pad::RB } else { std_pad::LB },
                dir: [0.0, -0.4, 0.92],
                depth: 1.2,
            },
            LightKind::None,
            None,
        );
        // Trigger: hangs under the bumper, curling toward the back.
        let tx = if right { -tx } else { tx };
        let tc = [tx, shell.trigger[1], shell.trigger[2]];
        let tf = shell.trigger_f.clone();
        let (tc, thalf) = match &tf {
            Some(_) => ([shell.trigger[0] * -side, tc[1], tc[2]], add(shell.part_half.1, [2.0; 3])),
            None => (tc, [tw / 2.0 + 2.0, 12.0, 12.0]),
        };
        let f = move |p: V3| match &tf {
            Some(f) => f.sd([p[0] * flip, p[1], p[2]]),
            None => {
                let q = rot_x(sub(p, tc), -0.55);
                let blade = sd_box(q, [tw / 2.0, 7.5, 3.2], 2.6);
                // Curved face: carve a cylinder (along x) from the front.
                let scoop = (q[1] * q[1] + (q[2] + 14.5).powi(2)).sqrt() - 12.5;
                ssub(blade, scoop, 1.0)
            }
        };
        let m = part(&f, tc, thalf, 0.25, &Look::PLAIN);
        let tp = shell.trigger_pivot;
        let tpivot = [tp[0].abs() * side, tp[1], tp[2]];
        sc.add(
            m,
            plain(scale3(btn_c, 1.1), 0.45),
            Motion::Trigger {
                right,
                pivot: tpivot,
                axis: [1.0, 0.0, 0.0],
                max: 0.42,
            },
            LightKind::None,
            None,
        );
    }

    // ---- Small buttons.
    for sm in s.small {
        let (x, z) = sm.pos;
        let sy = top_at(&sh, x, z);
        let c = [x, sy + 0.1, z];
        let shape = sm.shape;
        let f = move |p: V3| {
            let q = sub(p, c);
            match shape {
                SmallShape::Round(r) => sd_cyl(q, r, 1.0, 0.7),
                SmallShape::Pill(w, h) => sd_box(q, [w / 2.0, 1.0, h / 2.0], (w.min(h) / 2.0).min(1.6)),
            }
        };
        let ext = match shape {
            SmallShape::Round(r) => r + 1.0,
            SmallShape::Pill(w, h) => w.max(h) / 2.0 + 1.0,
        };
        let m = part(&f, c, [ext, 2.5, ext], 0.2, &Look::PLAIN);
        let light = if sm.home && !s.ps {
            LightKind::White(0.55)
        } else {
            LightKind::None
        };
        let motion = match sm.button {
            Some(button) => Motion::Press {
                button,
                dir: [0.0, -1.0, 0.0],
                depth: 0.7,
            },
            None => Motion::Fixed,
        };
        let mat = if sm.home && !s.ps {
            plain(scale3(btn_c, 1.3), 0.25)
        } else {
            plain(btn_c, 0.35)
        };
        sc.add(m, mat, motion, light, None);
    }

    // ---- Touchpad and light bars.
    if let Some((c, w, h)) = s.touchpad {
        let sy = shell.face_at(c, w.min(h) * 0.4);
        let tc = [c.0, sy - 0.2, c.1];
        let curved = shell.curved_pad();
        let sh_ref = &shell;
        let f = move |p: V3| {
            if curved {
                sh_ref.pad_layer(p, 0.0, 1.8, 0.3)
            } else {
                sd_box(sub(p, tc), [w / 2.0, 1.2, h / 2.0], 2.8)
            }
        };
        let half_y = if curved { 12.0 } else { 2.5 };
        let m = part(&f, [tc[0], tc[1] - if curved { 6.0 } else { 0.0 }, tc[2]], [w / 2.0 + 1.0, half_y, h / 2.0 + 1.0], 0.3, &Look::PLAIN);
        sc.add(
            m,
            plain(shell_c, 0.42),
            Motion::Press {
                button: std_pad::TOUCHPAD,
                dir: [0.0, -1.0, 0.0],
                depth: 0.6,
            },
            LightKind::None,
            None,
        );
        if s.light == Light::TouchpadSides {
            for side in [-1.0f32, 1.0] {
                let a = [c.0 + side * (w / 2.0 + 1.6), sy + 0.5, c.1 - h / 2.0 + 1.5];
                let e = [c.0 + side * (w / 2.0 + 3.6), sy + 0.2, c.1 + h / 2.0 + 3.0];
                // Laid on the face: a few segments, each end on the surface.
                let pts: Vec<V3> = (0..=6)
                    .map(|i| {
                        let t = i as f32 / 6.0;
                        let (x, z) = (a[0] + (e[0] - a[0]) * t, a[2] + (e[2] - a[2]) * t);
                        [x, shell.face_at((x, z), 0.0) + 0.15, z]
                    })
                    .collect();
                let (lo, hi) = pts.iter().fold(([f32::MAX; 3], [f32::MIN; 3]), |(lo, hi), p| {
                    ([lo[0].min(p[0]), lo[1].min(p[1]), lo[2].min(p[2])], [hi[0].max(p[0]), hi[1].max(p[1]), hi[2].max(p[2])])
                });
                let f = move |p: V3| pts.windows(2).map(|s| sd_capsule(p, s[0], s[1], 0.75, 0.75)).fold(f32::MAX, f32::min);
                let mid = mul(add(lo, hi), 0.5);
                let half = [(hi[0] - lo[0]) / 2.0 + 2.0, (hi[1] - lo[1]) / 2.0 + 2.0, (hi[2] - lo[2]) / 2.0 + 2.0];
                let m = part(&f, mid, half, 0.2, &Look::PLAIN);
                sc.add(m, plain([0.0; 3], 0.4), Motion::Fixed, LightKind::Accent(1.0), None);
            }
        }
    }
    if s.light == Light::TopEdge {
        let c = [0.0, shell.top_edge[1], shell.top_edge[2] + 0.6];
        let f = move |p: V3| sd_box(sub(p, c), [20.0, 2.2, 1.6], 1.0);
        let m = part(&f, c, [22.0, 4.0, 4.0], 0.3, &Look::PLAIN);
        sc.add(m, plain([0.0; 3], 0.4), Motion::Fixed, LightKind::Accent(1.0), None);
    }

    // ---- Paddles (back) and Edge Fn buttons (face).
    for (i, pd) in s.paddles.iter().enumerate() {
        let (x, z) = pd.pos;
        let ang = pd.angle.to_radians();
        let (l, w) = pd.size;
        if pd.back {
            let y = bottom_at(&sh, x, z) - 1.6;
            let c = [x, y, z];
            let f = move |p: V3| {
                let q = rot_y(sub(p, c), ang);
                sd_box(q, [w / 2.0, 1.1, l / 2.0], 1.0)
            };
            let m = part(&f, c, [l / 2.0 + 2.0, 3.0, l / 2.0 + 2.0], 0.25, &Look::PLAIN);
            let mut mat = plain(scale3(btn_c, 1.5), 0.3);
            if elite {
                mat = plain([0.42, 0.43, 0.46], 0.22);
                mat.metal = 0.95;
            }
            sc.add(
                m,
                mat,
                Motion::Paddle {
                    index: i,
                    dir: [0.0, 1.0, 0.0],
                    depth: 1.4,
                },
                LightKind::None,
                None,
            );
        } else {
            let y = top_at(&sh, x, z);
            let c = [x, y, z];
            let f = move |p: V3| sd_box(sub(p, c), [l / 2.0, 0.9, w / 2.0], (w / 2.0).min(1.3));
            let m = part(&f, c, [l / 2.0 + 1.0, 2.0, l / 2.0 + 1.0], 0.2, &Look::PLAIN);
            sc.add(
                m,
                plain(btn_c, 0.35),
                Motion::Paddle {
                    index: i,
                    dir: [0.0, -1.0, 0.0],
                    depth: 0.6,
                },
                LightKind::None,
                None,
            );
        }
    }
    sc.finish();
    sc
}
