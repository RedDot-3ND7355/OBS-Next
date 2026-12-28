//! The aim trainer's 3D controllers (overlays/overlay3d.html: a PlayStation
//! and an Xbox shape), built natively from the same geometry: an extruded,
//! bent body, lathed sticks and buttons, bumpers swept along the shoulder
//! and finger-shaped triggers in wells.
//!
//! Built in the page's layout units (the body is 340 × 232 units) and
//! scaled to millimetres at the end (`Kind::mm`).

use super::geom::{self, Cmd, Tris, P2};
use super::mesh::{self, Mesh, V3};
use super::{Glyph, Label, LightKind, Mat, Motion, Scene, M4};
use crate::core::global_input::std_pad;
use std::f32::consts::{FRAC_PI_2, PI};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Ps,
    Xbox,
}

impl Kind {
    /// Millimetres per layout unit (the real pads' widths).
    fn mm(self) -> f32 {
        match self {
            Kind::Ps => 160.0 / 328.0,
            Kind::Xbox => 153.0 / 340.0,
        }
    }
    fn xbox(self) -> bool {
        self == Kind::Xbox
    }
}

const U0: f32 = 170.0;
const V0: f32 = 130.0;
/// Body thickness before shaping.
const H: f32 = 34.0;

fn sh(u: f32, v: f32) -> P2 {
    [u - U0, -(v - V0)]
}

fn ss(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Height of the body at layout (u, v) for a point `h` up its thickness
/// (0: underside, H: top face): grips droop and thicken toward the player,
/// the face domes, the back wall rises for the bumpers.
fn deform(kind: Kind, u: f32, v: f32, h: f32) -> f32 {
    let xb = kind.xbox();
    let gs = if xb { 146.0 } else { 140.0 };
    let g0 = ((v - gs) / (232.0 - gs)).clamp(0.0, 1.0);
    let g = g0 * g0 * (3.0 - 2.0 * g0) * 0.55 + g0 * 0.45;
    let t = h / H;
    let drop = if xb { 34.0 } else { 40.0 } * g * g;
    let thick = if xb { 10.0 } else { 13.0 } * g;
    let dx = (u - 170.0) / 178.0;
    let dome = 6.0 * (1.0 - dx * dx).max(0.0) * (1.0 - g * 0.6);
    let front = ss((52.0 - v) / 14.0) * 3.0;
    let rear = 18.0 * ss((96.0 - v) / 52.0) * (1.0 - dx * dx * 0.8).max(0.0);
    let under = -3.0 * (1.0 - dx * dx * 1.6).max(0.0) * (1.0 - g) * (1.0 - t);
    h + dome * t - drop - thick * (1.0 - t) - front * t + under - rear * (1.0 - t)
}

fn surf(kind: Kind, u: f32, v: f32) -> f32 {
    deform(kind, u, v, H)
}

/// Where a part sits on the face at (u, v), `dy` above it.
fn place(kind: Kind, u: f32, v: f32, dy: f32) -> V3 {
    [u - U0, surf(kind, u, v) + dy, v - V0]
}

fn body_path(kind: Kind) -> Vec<Cmd> {
    let p = |u: f32, v: f32| sh(u, v);
    let c = |a: (f32, f32), b: (f32, f32), e: (f32, f32)| Cmd::C(p(a.0, a.1), p(b.0, b.1), p(e.0, e.1));
    match kind {
        Kind::Ps => vec![
            Cmd::M(p(96.0, 40.0)),
            Cmd::L(p(244.0, 40.0)),
            c((284.0, 40.0), (304.0, 56.0), (317.0, 96.0)),
            c((331.0, 141.0), (337.0, 192.0), (321.0, 213.0)),
            c((304.0, 233.0), (274.0, 226.0), (261.0, 201.0)),
            c((249.0, 179.0), (239.0, 170.0), (214.0, 170.0)),
            Cmd::L(p(126.0, 170.0)),
            c((101.0, 170.0), (91.0, 179.0), (79.0, 201.0)),
            c((66.0, 226.0), (36.0, 233.0), (19.0, 213.0)),
            c((3.0, 192.0), (9.0, 141.0), (23.0, 96.0)),
            c((36.0, 56.0), (56.0, 40.0), (96.0, 40.0)),
        ],
        Kind::Xbox => vec![
            Cmd::M(p(170.0, 46.0)),
            c((200.0, 46.0), (222.0, 34.0), (254.0, 34.0)),
            c((294.0, 34.0), (318.0, 58.0), (327.0, 100.0)),
            c((337.0, 150.0), (341.0, 198.0), (320.0, 219.0)),
            c((298.0, 238.0), (266.0, 228.0), (252.0, 202.0)),
            c((244.0, 188.0), (234.0, 180.0), (214.0, 180.0)),
            Cmd::L(p(126.0, 180.0)),
            c((106.0, 180.0), (96.0, 188.0), (88.0, 202.0)),
            c((74.0, 228.0), (42.0, 238.0), (20.0, 219.0)),
            c((-1.0, 198.0), (3.0, 150.0), (13.0, 100.0)),
            c((22.0, 58.0), (46.0, 34.0), (86.0, 34.0)),
            c((118.0, 34.0), (140.0, 46.0), (170.0, 46.0)),
        ],
    }
}

/// sRGB hex → linear.
fn lin(hex: u32) -> V3 {
    let f = |v: u32| {
        let v = (v & 255) as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    [f(hex >> 16), f(hex >> 8), f(hex)]
}

fn mat(hex: u32, rough: f32, clearcoat: f32) -> Mat {
    let c = lin(hex);
    Mat {
        zones: [c, c, c],
        rough: [rough; 3],
        metal: 0.0,
        clearcoat,
        opacity: 1.0,
        texture: None,
    }
}

fn btn_profile(r: f32, ky: f32) -> Vec<(f32, f32)> {
    let mut p = vec![
        (0.0, 5.2),
        (r * 0.55, 5.2),
        (r * 0.75, 5.05),
        (r * 0.9, 4.6),
        (r * 0.99, 3.6),
        (r, 1.5),
        (r * 0.98, -4.0),
    ];
    for q in &mut p {
        q.1 *= ky;
    }
    p.reverse();
    p
}

const STICK_PROFILE: [(f32, f32); 13] = [
    (0.0, 22.6),
    (4.0, 22.8),
    (7.5, 23.4),
    (10.0, 24.4),
    (11.8, 25.2),
    (12.9, 24.6),
    (13.2, 23.2),
    (12.8, 21.4),
    (11.4, 20.2),
    (9.0, 19.6),
    (6.3, 19.2),
    (6.1, 16.0),
    (6.3, 0.0),
];

fn lathe_rev(p: &[(f32, f32)], seg: usize) -> Tris {
    let mut v = p.to_vec();
    v.reverse();
    geom::lathe(&v, seg)
}

/// The scene under construction: parts are made in layout units, scaled to
/// mm as they're added.
struct Build {
    sc: Scene,
    k: f32,
    kind: Kind,
}

impl Build {
    fn p(&self, v: V3) -> V3 {
        mesh::mul(v, self.k)
    }

    fn mesh(&self, t: &Tris, crease: f32, uv: Option<&dyn Fn(V3) -> [f32; 2]>) -> Mesh {
        let mut m = t.finish(crease, uv);
        for v in &mut m.verts {
            v.pos = mesh::mul(v.pos, self.k);
        }
        m
    }

    fn add(&mut self, t: &Tris, m: Mat, motion: Motion, light: LightKind) -> Option<usize> {
        let mesh = self.mesh(t, 50.0, None);
        self.sc.add_part(mesh, m, motion, light)
    }

    fn fixed(&mut self, t: &Tris, m: Mat) {
        self.add(t, m, Motion::Fixed, LightKind::None);
    }

    /// A part with a symbol on its top (centre `c`, half size `r`).
    #[allow(clippy::too_many_arguments)]
    fn labelled(&mut self, t: &Tris, m: Mat, motion: Motion, glyph: Glyph, ink: u32, c: V3, r: f32) {
        let uv = geom::top_uv(c[0], c[2], r, r);
        let mesh = self.mesh(t, 50.0, Some(&uv));
        if let Some(i) = self.sc.add_part(mesh, m, motion, LightKind::None) {
            let part = &mut self.sc.parts[i];
            part.label = Some((Label::Glyph(glyph), lin(ink)));
            part.lit = glyph.lit();
        }
    }

    fn press(&self, button: usize, depth: f32) -> Motion {
        Motion::Press {
            button,
            dir: [0.0, -1.0, 0.0],
            depth: depth * self.k,
        }
    }
}

/// The body: the outline extruded with deep rounded edges, refined and bent.
fn body(kind: Kind) -> Tris {
    let outline = geom::path(&body_path(kind), 18);
    let e = geom::extrude(&outline, H - 18.0, 9.0, 11.0, -11.0, 12);
    let (z0, z1) = e
        .pos
        .iter()
        .fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p[2]), b.max(p[2])));
    e.weld().refine(7.0).delaunay_caps().refine(4.5).delaunay_caps().map(|[sx, sy, sz]| {
        let (u, v) = (sx + U0, V0 - sy);
        let h = (sz - z0) / (z1 - z0) * H;
        [sx, deform(kind, u, v, h), v - V0]
    })
}

/// Points evenly spaced along the body outline, as layout (u, v).
fn spaced_outline(kind: Kind, n: usize) -> Vec<(f32, f32)> {
    let mut pts = geom::path(&body_path(kind), 60);
    pts.push(pts[0]);
    let mut acc = vec![0.0f32];
    for w in pts.windows(2) {
        let d = ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt();
        acc.push(acc.last().unwrap() + d);
    }
    let total = *acc.last().unwrap();
    let mut out = Vec::with_capacity(n + 1);
    let mut j = 0;
    for i in 0..=n {
        let s = total * i as f32 / n as f32;
        while j + 1 < acc.len() - 1 && acc[j + 1] < s {
            j += 1;
        }
        let seg = (acc[j + 1] - acc[j]).max(1e-6);
        let t = ((s - acc[j]) / seg).clamp(0.0, 1.0);
        let x = pts[j][0] + (pts[j + 1][0] - pts[j][0]) * t;
        let y = pts[j][1] + (pts[j + 1][1] - pts[j][1]) * t;
        out.push((x + U0, V0 - y));
    }
    out
}

struct Layout {
    ls: (f32, f32),
    rs: (f32, f32),
    dp: (f32, f32),
    face: (f32, f32),
    sel: (f32, f32),
    sta: (f32, f32),
    home: (f32, f32),
    touch: Option<(f32, f32, f32, f32)>,
}

fn layout(kind: Kind) -> Layout {
    match kind {
        Kind::Ps => Layout {
            dp: (62.0, 90.0),
            face: (280.0, 92.0),
            ls: (111.0, 137.0),
            rs: (229.0, 137.0),
            sel: (103.0, 58.0),
            sta: (237.0, 58.0),
            home: (170.0, 141.0),
            touch: Some((114.0, 46.0, 112.0, 56.0)),
        },
        Kind::Xbox => Layout {
            ls: (88.0, 96.0),
            dp: (128.0, 137.0),
            face: (252.0, 96.0),
            rs: (212.0, 137.0),
            sel: (146.0, 98.0),
            sta: (194.0, 98.0),
            home: (170.0, 66.0),
            touch: None,
        },
    }
}

/// Build the trainer's PlayStation or Xbox controller. `body`: the shell
/// colour (sRGB), or its own.
pub fn build(kind: Kind, body_color: Option<[u8; 3]>) -> Scene {
    let mut b = Build {
        sc: Scene::default(),
        k: kind.mm(),
        kind,
    };
    let xb = kind.xbox();
    let lay = layout(kind);
    let body_hex = body_color
        .map(|c| (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32)
        .unwrap_or(0x1b1e25);
    let body_m = mat(body_hex, 0.62, 0.12);
    let well_m = || mat(0x07080b, 0.9, 0.0);
    let btn_m = || mat(0x22262e, 0.42, 0.45);

    // ---- Body: smooth all over (welded), like the page.
    {
        let t = body(kind);
        let m = b.mesh(&t, 180.0, None);
        b.sc.add_part(m, body_m.clone(), Motion::Fixed, LightKind::None);
    }

    // ---- Sticks.
    for (right, click, (u, v)) in [(false, std_pad::LS, lay.ls), (true, std_pad::RS, lay.rs)] {
        b.fixed(&geom::cylinder(17.0, 1.2, 48).translate(place(kind, u, v, 0.1)), well_m());
        b.fixed(&geom::torus(18.3, 2.4, 14, 56).translate(place(kind, u, v, 0.2)), body_m.clone());
        let pv = place(kind, u, v, -5.0);
        let motion = Motion::Stick {
            right,
            click,
            pivot: b.p(pv),
            max: 0.42,
        };
        b.add(&lathe_rev(&STICK_PROFILE, 48).translate(pv), mat(0x111318, 0.85, 0.0), motion, LightKind::None);
        let ring = geom::torus(12.4, 0.85, 10, 48).translate(mesh::add(pv, [0.0, 24.9, 0.0]));
        b.add(&ring, mat(0x1d2129, 0.4, 0.0), motion, LightKind::StickGlow(right));
        let ridge = geom::torus(7.8, 0.45, 8, 40).translate(mesh::add(pv, [0.0, 23.25, 0.0]));
        b.add(&ridge, well_m(), motion, LightKind::None);
    }

    // ---- Face buttons.
    {
        let (fu, fv) = lay.face;
        let r = if xb { 8.4 } else { 8.6 };
        let sym: [(u32, Glyph, Glyph); 4] = [
            (if xb { 0x5ee07a } else { 0x6fa8ff }, Glyph::A, Glyph::Cross),
            (if xb { 0xff5a5a } else { 0xff6b6b }, Glyph::B, Glyph::Circle),
            (if xb { 0x4fa3ff } else { 0xec8fd0 }, Glyph::X, Glyph::Square),
            (if xb { 0xffcf3a } else { 0x38d39f }, Glyph::Y, Glyph::Triangle),
        ];
        let buttons = [std_pad::A, std_pad::B, std_pad::X, std_pad::Y];
        for (i, (ou, ov)) in [(0.0, 19.0), (19.0, 0.0), (-19.0, 0.0), (0.0, -19.0)].into_iter().enumerate() {
            let (u, v) = (fu + ou, fv + ov);
            let (ink, xg, pg) = sym[i];
            b.fixed(&geom::torus(r + 1.3, 1.1, 10, 40).translate(place(kind, u, v, 0.2)), well_m());
            let c = place(kind, u, v, 0.0);
            let m = if xb { mat(0x1c2027, 0.25, 0.8) } else { btn_m() };
            let t = lathe_rev(&btn_profile(r, 1.0), 40).translate(c);
            let motion = b.press(buttons[i], 2.6);
            b.labelled(&t, m, motion, if xb { xg } else { pg }, ink, c, r * 0.66);
        }
    }

    // ---- D-pad.
    {
        let (du, dv) = lay.dp;
        let g = place(kind, du, dv, 0.0);
        let pivot = b.p(g);
        if !xb {
            let cup = [
                (26.6, -3.5),
                (26.7, 0.5),
                (26.0, 1.5),
                (24.8, 1.8),
                (24.0, 1.4),
                (23.4, 0.9),
                (12.0, 0.8),
                (0.0, 0.8),
            ];
            b.fixed(&lathe_rev(&cup, 64).translate(g), well_m());
            let arrow = geom::path(
                &[
                    Cmd::M([0.0, 4.5]),
                    Cmd::L([5.6, 9.5]),
                    Cmd::L([5.6, 19.5]),
                    Cmd::Q([5.6, 21.5], [3.6, 21.5]),
                    Cmd::L([-3.6, 21.5]),
                    Cmd::Q([-5.6, 21.5], [-5.6, 19.5]),
                    Cmd::L([-5.6, 9.5]),
                ],
                8,
            );
            let key = geom::flat_extrude(&arrow, 3.2, 1.2, 3);
            let tri = geom::flat(&[[0.0, 2.2], [-1.905, -1.1], [1.905, -1.1]]);
            for (button, ang) in [
                (std_pad::UP, 0.0),
                (std_pad::DOWN, PI),
                (std_pad::LEFT, FRAC_PI_2),
                (std_pad::RIGHT, -FRAC_PI_2),
            ] {
                let motion = Motion::DpadArm {
                    button: Some(button),
                    pivot,
                    max: 0.08,
                    depth: 1.5 * b.k,
                };
                let t = key.clone().translate([0.0, 2.5, 0.0]).rotate_y(ang).translate(g);
                b.add(&t, btn_m(), motion, LightKind::None);
                let a = tri.clone().translate([0.0, 6.95, -16.0]).rotate_y(ang).translate(g);
                b.add(&a, mat(0x5a6273, 0.6, 0.0), motion, LightKind::None);
            }
        } else {
            let still = Motion::DpadArm {
                button: None,
                pivot,
                max: 0.11,
                depth: 0.0,
            };
            b.add(&geom::torus(19.0, 1.6, 10, 48).translate(mesh::add(g, [0.0, 0.2, 0.0])), well_m(), still, LightKind::None);
            let (w, l, r) = (6.2, 19.0, 2.5);
            let cross = geom::path(
                &[
                    Cmd::M([-w, l - r]),
                    Cmd::Q([-w, l], [-w + r, l]),
                    Cmd::L([w - r, l]),
                    Cmd::Q([w, l], [w, l - r]),
                    Cmd::L([w, w]),
                    Cmd::L([l - r, w]),
                    Cmd::Q([l, w], [l, w - r]),
                    Cmd::L([l, -w + r]),
                    Cmd::Q([l, -w], [l - r, -w]),
                    Cmd::L([w, -w]),
                    Cmd::L([w, -l + r]),
                    Cmd::Q([w, -l], [w - r, -l]),
                    Cmd::L([-w + r, -l]),
                    Cmd::Q([-w, -l], [-w, -l + r]),
                    Cmd::L([-w, -w]),
                    Cmd::L([-l + r, -w]),
                    Cmd::Q([-l, -w], [-l, -w + r]),
                    Cmd::L([-l, w - r]),
                    Cmd::Q([-l, w], [-l + r, w]),
                    Cmd::L([-w, w]),
                ],
                8,
            );
            let sink = Motion::DpadArm {
                button: None,
                pivot,
                max: 0.11,
                depth: 0.8 * b.k,
            };
            let top = 0.6 + 3.4 + 1.3 + 0.1;
            let t = geom::flat_extrude(&cross, 3.4, 1.3, 3).translate(mesh::add(g, [0.0, 0.6, 0.0]));
            b.add(&t, mat(0x2a2f38, 0.58, 0.12), sink, LightKind::None);
            b.add(&geom::disc(4.2, 32).translate(mesh::add(g, [0.0, top, 0.0])), well_m(), sink, LightKind::None);
            // Each arm lights on its own (the page glows just the pressed one).
            let arm = geom::flat(&geom::rrect(9.4, 10.4, 2.4, 6).iter().map(|p| [p[0], p[1] + 12.4]).collect::<Vec<_>>());
            for (button, ang) in [
                (std_pad::UP, 0.0),
                (std_pad::DOWN, PI),
                (std_pad::LEFT, FRAC_PI_2),
                (std_pad::RIGHT, -FRAC_PI_2),
            ] {
                let motion = Motion::DpadArm {
                    button: Some(button),
                    pivot,
                    max: 0.11,
                    depth: 0.8 * b.k,
                };
                let t = arm.clone().rotate_y(ang).translate(mesh::add(g, [0.0, top, 0.0]));
                b.add(&t, mat(0x2a2f38, 0.58, 0.12), motion, LightKind::None);
            }
        }
    }

    // ---- Touchpad and light bars (PlayStation).
    if let Some((x, y, w, h)) = lay.touch {
        let (u, v) = (x + w / 2.0, y + h / 2.0);
        b.fixed(&geom::flat_extrude(&geom::rrect(w + 4.0, h + 4.0, 10.0, 12), 1.0, 0.6, 3).translate(place(kind, u, v, -1.4)), well_m());
        let t = geom::flat_extrude(&geom::rrect(w, h, 8.0, 12), 1.6, 1.2, 4).translate(place(kind, u, v, -0.6));
        let motion = b.press(std_pad::TOUCHPAD, 1.6);
        b.add(&t, mat(0x121519, 0.5, 0.25), motion, LightKind::None);
        let light = || mat(0x000000, 0.4, 0.0);
        let lb = geom::flat_extrude(&geom::rrect(w - 10.0, 2.6, 1.3, 6), 1.2, 0.5, 3).translate(place(kind, u, y - 2.4, -0.9));
        b.add(&lb, light(), Motion::Fixed, LightKind::Accent(1.0));
        let lbf = geom::cuboid(84.0, 4.0, 8.0).translate([0.0, deform(kind, 170.0, 40.0, H * 0.74), 40.0 - V0 + 3.4]);
        b.add(&lbf, light(), Motion::Fixed, LightKind::Accent(1.0));
        let usb = geom::cuboid(13.0, 3.4, 1.4).translate([0.0, deform(kind, 170.0, 40.0, H * 0.28), 40.0 - V0 - 0.3]);
        b.fixed(&usb, mat(0x050608, 0.9, 0.0));
    }

    // ---- Share / options / view / menu.
    for (button, (u, v)) in [(std_pad::BACK, lay.sel), (std_pad::START, lay.sta)] {
        let left = button == std_pad::BACK;
        let motion = b.press(button, 1.4);
        if !xb {
            // A flattened pill, angled outward.
            let a = if left { 0.32 } else { -0.32 };
            let t = geom::capsule(2.6, 6.5, 6, 18)
                .scale([1.0, 1.0, 0.7])
                .rotate_z(a)
                .rotate_x(FRAC_PI_2)
                .translate(place(kind, u, v, 0.8));
            b.add(&t, btn_m(), motion, LightKind::None);
        } else {
            let c = place(kind, u, v, 0.0);
            let t = lathe_rev(&btn_profile(4.8, 0.6), 32).translate(c);
            let glyph = if left { Glyph::View } else { Glyph::Menu };
            b.labelled(&t, btn_m(), motion, glyph, 0xc9d1e0, c, 3.2);
        }
    }

    // ---- Home.
    {
        let (u, v) = lay.home;
        let r = if xb { 10.5 } else { 5.6 };
        let c = place(kind, u, v, if xb { -1.0 } else { 0.0 });
        let m = if xb { mat(0x262a33, 0.25, 0.9) } else { btn_m() };
        let t = lathe_rev(&btn_profile(r, 0.75), 40).translate(c);
        let motion = b.press(std_pad::HOME, 1.4);
        b.labelled(&t, m, motion, if xb { Glyph::Guide } else { Glyph::PsLogo }, 0xe9eef8, c, r * 0.78);
        b.fixed(&geom::torus(r + 1.2, 0.9, 10, 40).translate(place(kind, u, v, 0.2)), well_m());
    }

    shoulders(&mut b);

    let mut sc = b.sc;
    sc.finish();
    sc
}

/// Bumpers (curved bars swept along the shoulder outline) and triggers
/// (finger-shaped paddles hinged under them, in dark wells in the back
/// wall).
///
/// Touched up from the page to match the real pads (the measured models'
/// proportions): the bumpers sit on the top edge only, as deep bars down
/// the upper back wall, and the triggers are as wide and as tall as the
/// real ones, hanging nearly to the bottom of the shell.
fn shoulders(b: &mut Build) {
    let kind = b.kind;
    let xb = kind.xbox();
    let outline = spaced_outline(kind, 900);
    // u range, how far down the outline, how far out / in from it, height,
    // where it's widest (0–1 along), and the trigger's width.
    struct Bs {
        ua: f32,
        ub: f32,
        vmax: f32,
        w: f32,
        inset: f32,
        depth: f32,
        peak: f32,
        tw: f32,
    }
    let bs = if xb {
        Bs { ua: 50.0, ub: 130.0, vmax: 62.0, w: 5.5, inset: 15.0, depth: 18.0, peak: 0.32, tw: 44.0 }
    } else {
        Bs { ua: 46.0, ub: 94.0, vmax: 66.0, w: 4.5, inset: 14.0, depth: 16.0, peak: 0.42, tw: 37.0 }
    };
    for (right, bumper) in [(false, std_pad::LB), (true, std_pad::RB)] {
        let (lo, hi) = if right { (340.0 - bs.ub, 340.0 - bs.ua) } else { (bs.ua, bs.ub) };
        let mut pts: Vec<(f32, f32)> = outline
            .iter()
            .copied()
            .filter(|p| p.0 >= lo && p.0 <= hi && p.1 < bs.vmax)
            .collect();
        // Outer corner first.
        pts.sort_by(|a, c| if right { c.0.total_cmp(&a.0) } else { a.0.total_cmp(&c.0) });
        let n = pts.len();
        if n < 4 {
            continue;
        }
        let nor: Vec<(f32, f32)> = (0..n)
            .map(|i| {
                let (a, c) = (pts[i.saturating_sub(1)], pts[(i + 1).min(n - 1)]);
                let (tu, tv) = (c.0 - a.0, c.1 - a.1);
                let l = (tu * tu + tv * tv).sqrt().max(1e-6);
                let (mut nu, mut nv) = (tv / l, -tu / l);
                if nu * (pts[i].0 - 170.0) + nv * (pts[i].1 - 130.0) < 0.0 {
                    nu = -nu;
                    nv = -nv;
                }
                (nu, nv)
            })
            .collect();
        let wid = |t: f32| {
            let base = bs.w * (PI * (0.08 + t * 0.92).min(1.0)).sin().max(0.0).powf(0.55);
            let taper = if t < bs.peak { 1.0 } else { 1.0 - 0.45 * (t - bs.peak) / (1.0 - bs.peak) };
            (base * taper).max(1.2)
        };
        let mut outer = Vec::with_capacity(n);
        let mut inner = Vec::with_capacity(n);
        for (i, p) in pts.iter().enumerate() {
            let t = i as f32 / (n - 1) as f32;
            let (nu, nv) = nor[i];
            let w = wid(t);
            outer.push(sh(p.0 + nu * w, p.1 + nv * w));
            inner.push(sh(p.0 - nu * bs.inset, p.1 - nv * bs.inset));
        }
        inner.reverse();
        let mut shape = outer;
        shape.extend(inner);
        let mid = pts[(n as f32 * 0.4).round() as usize];
        // Its top just under the face at the back edge.
        let top = deform(kind, mid.0, mid.1 + 8.0, H) - 1.0;
        let base_y = top - bs.depth;
        let t = geom::extrude(&shape, bs.depth - 4.4, 2.2, 2.2, -1.6, 4)
            .rotate_x(-FRAC_PI_2)
            .translate([0.0, base_y + 2.2, 0.0]);
        let motion = b.press(bumper, 2.0);
        b.add(&t, mat(if xb { 0x23272f } else { 0x1f232a }, 0.24, 0.85), motion, LightKind::None);

        // Trigger: side profile (p outward from the hinge, y up).
        let ti0 = ((n as f32 * bs.peak).round() as usize).min(n - 1);
        let tp = pts[ti0];
        let (tnu, tnv) = nor[ti0];
        let v2 = |x: f32, y: f32| [x, y];
        let out: Vec<P2> = if xb {
            vec![v2(4.0, 2.0), v2(9.5, 2.2), v2(13.5, -1.2), v2(15.4, -6.5), v2(14.6, -12.5), v2(14.6, -18.5), v2(16.2, -24.2)]
        } else {
            vec![v2(4.0, 1.6), v2(8.8, 1.4), v2(11.8, -1.8), v2(12.9, -6.5), v2(12.2, -11.5), v2(12.9, -16.5), v2(15.2, -20.6)]
        };
        let tip: Vec<P2> = if xb {
            vec![v2(15.6, -27.4), v2(12.6, -28.6)]
        } else {
            vec![v2(14.6, -23.2), v2(11.6, -24.0)]
        };
        let inn: Vec<P2> = if xb {
            vec![v2(9.8, -24.6), v2(7.4, -18.0), v2(6.0, -11.0), v2(4.1, -5.0), v2(1.4, -1.3)]
        } else {
            vec![v2(8.8, -20.6), v2(6.4, -14.5), v2(5.1, -9.0), v2(3.4, -4.0), v2(1.1, -1.0)]
        };
        // Hinged just under the bumper, reaching nearly to the bottom of the
        // shell: the page's profile, stretched to that height.
        let hinge_y = base_y - 1.0;
        let floor = deform(kind, tp.0, tp.1 + 10.0, 0.0) + 3.0;
        let th0 = if xb { 28.6 } else { 24.0 };
        let sy = ((hinge_y - floor) / (th0 + 2.0)).clamp(1.0, 2.2);
        let stretch = |v: &Vec<P2>| v.iter().map(|p| [p[0], p[1] * sy]).collect::<Vec<P2>>();
        let (out, tip, inn) = (stretch(&out), stretch(&tip), stretch(&inn));
        let mut through = out.clone();
        through.extend_from_slice(&tip);
        through.extend_from_slice(&inn);
        let prof = geom::path(&[Cmd::M([0.0, 0.6]), Cmd::S(through)], 16);
        let (tw, th) = (bs.tw, th0 * sy);
        let curve = if xb { 0.011 } else { 0.009 };
        let paddle = geom::extrude(&prof, tw, 3.2, 2.0, 0.0, 6)
            .translate([0.0, 0.0, -tw / 2.0])
            .map(|[x, y, z]| {
                let f = (-y / th).clamp(0.0, 1.0);
                // The PlayStation's flares wider at the tip, the Xbox's narrows.
                let z = z * if xb { 1.0 - 0.08 * f } else { 1.0 + 0.2 * f * f };
                // Curved across the width: the finger face is dished.
                [x + curve * z * z, y, z]
            })
            .rotate_y(FRAC_PI_2);
        let mut paddle = paddle;
        if xb {
            // Grippy dots on the finger face.
            let mut line = out.clone();
            line.push(tip[0]);
            let pts_on = arc_points(&line, 300);
            let dot = geom::sphere(0.62, 10, 8);
            let half = tw / 2.0 - 6.0;
            let mut a = 0.38f32;
            let mut row = 0;
            while a <= 0.86 + 1e-4 {
                let q = pts_on[((a * 300.0).round() as usize).min(300)];
                let f = (-q[1] / th).clamp(0.0, 1.0);
                let mut w = -half;
                while w <= half + 0.01 {
                    let z = w * (1.0 - 0.08 * f) + if row % 2 == 1 { 1.6 } else { 0.0 };
                    if z.abs() <= half + 1.5 {
                        paddle.append(&dot.clone().translate([z, q[1], -(q[0] + 2.0 + 0.011 * z * z + 0.15)]));
                    }
                    w += 3.2;
                }
                a += 0.06;
                row += 1;
            }
        }
        // The hinge, turned to face out of the shoulder.
        let ang = (-tnu).atan2(-tnv);
        let piv = [tp.0 + tnu * 0.5 - U0, hinge_y, tp.1 + tnv * 0.5 - V0];
        let frame = M4::translate(piv) * M4::rotate([0.0, 1.0, 0.0], ang);
        let axis = [ang.cos(), 0.0, -ang.sin()];
        let motion = Motion::Trigger {
            right,
            pivot: b.p(piv),
            axis,
            max: -0.52,
        };
        let tm = if xb { mat(0x1c1f26, 0.5, 0.25) } else { mat(0x1a1d23, 0.4, 0.45) };
        b.add(&paddle.transform(&frame), tm, motion, LightKind::None);
        // The dark well in the back wall the paddle swings into, and its
        // glossy lip.
        let w_top = hinge_y + 1.5;
        let w_bot = hinge_y - th - 2.0;
        let wh = (w_top - w_bot).max(10.0);
        let ow = tw + 9.0;
        let wy = (w_top + w_bot) / 2.0 - hinge_y;
        let well = geom::extrude(&geom::rrect(ow, wh, (wh / 2.0 - 0.5).min(6.0), 8), 10.0, 0.6, 0.6, 0.0, 2)
            .translate([0.0, 0.0, -10.0])
            .rotate_y(PI)
            .translate([0.0, wy, -0.2]);
        b.fixed(&well.transform(&frame), mat(0x030405, 0.95, 0.0));
        let rim = geom::ring(
            &geom::rrect(ow + 5.0, wh + 4.0, (wh / 2.0 + 1.5).min(8.0), 10),
            &geom::rrect(ow, wh, (wh / 2.0 - 0.5).min(6.0), 10),
            1.4,
        )
        .translate([0.0, 0.0, -1.4])
        .rotate_y(PI)
        .translate([0.0, wy, 0.0]);
        b.fixed(&rim.transform(&frame), mat(0x2a2e37, 0.3, 0.7));
    }
}

/// `n + 1` points evenly spaced along a Catmull-Rom curve through `pts`.
fn arc_points(pts: &[P2], n: usize) -> Vec<P2> {
    let dense = geom::path(&[Cmd::M(pts[0]), Cmd::S(pts[1..].to_vec())], 40);
    let mut acc = vec![0.0f32];
    for w in dense.windows(2) {
        acc.push(acc.last().unwrap() + ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt());
    }
    let total = *acc.last().unwrap();
    let mut j = 0;
    (0..=n)
        .map(|i| {
            let s = total * i as f32 / n as f32;
            while j + 2 < acc.len() && acc[j + 1] < s {
                j += 1;
            }
            let t = ((s - acc[j]) / (acc[j + 1] - acc[j]).max(1e-6)).clamp(0.0, 1.0);
            [
                dense[j][0] + (dense[j + 1][0] - dense[j][0]) * t,
                dense[j][1] + (dense[j + 1][1] - dense[j][1]) * t,
            ]
        })
        .collect()
}
