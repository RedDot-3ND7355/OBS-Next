//! Keyboard and mouse in 3D, the aim trainer's way
//! (overlays/overlaykbm3d.html): dark keycaps on a slightly tilted case and
//! a mouse on its pad, beside it. The keys come from the flat style's
//! layouts (`input_overlay::keycaps`), so every keyboard preset works, with
//! the same privacy rule (letters on the full keyboards light only while a
//! game is in front).
//!
//! Built in the page's units (a key is 27 units apart) and scaled to mm.

use super::geom::{self, Tris};
use super::mesh::{self, Mesh, V3};
use super::{Label, LightKind, Mat, Motion, Scene};
use crate::core::input_overlay::{self, InputOverlayConfig};

/// Key pitch (units) and keycap depth.
const P: f32 = 27.0;
const KH: f32 = 24.0;
/// Millimetres per unit (a real key pitch is 19.05 mm).
const K: f32 = 19.05 / 27.0;
/// The mouse is drawn a little larger than life so it reads next to the
/// keyboard.
const MS3: f32 = 1.22;

const VK_LBUTTON: u32 = 0x01;
const VK_RBUTTON: u32 = 0x02;
const VK_XBUTTON1: u32 = 0x05;
const VK_XBUTTON2: u32 = 0x06;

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

/// Units → mm, after placing with `at` (units).
fn finish(t: &Tris, crease: f32, uv: Option<&dyn Fn(V3) -> [f32; 2]>, scale: f32) -> Mesh {
    let mut m = t.finish(crease, uv);
    for v in &mut m.verts {
        v.pos = mesh::mul(v.pos, scale);
    }
    m
}

// ---- The mouse's shape (units, before MS3) -------------------------------------

const MLEN: f32 = 118.0;
const MHALF: f32 = 59.0;
/// Buttons: from this far back (0 back – 1 front) to the front, a gap of
/// ±UG between them.
const TC: f32 = 0.57;
const UG: f32 = 0.1;

fn hw_at(t: f32) -> f32 {
    let u = (2.0 * t - 1.0) * 0.9;
    37.0 * (1.0 - u.abs().powf(2.4)).max(0.0).sqrt() * (0.9 + 0.1 * (1.0 - t))
}
fn y_at_t(t: f32) -> f32 {
    -MHALF + t * MLEN
}
fn t_at_y(y: f32) -> f32 {
    ((y + MHALF) / MLEN).clamp(0.0, 1.0)
}
/// Shell height at (u across −1–1, t back to front): flat sides rising to
/// a domed top, humped toward the palm.
fn hh(u: f32, t: f32) -> f32 {
    // Rounded down to the pad at both ends.
    let ends = (1.0 - (2.0 * t - 1.0).abs().powi(5)).max(0.0).powf(0.35);
    22.0 * (0.5 + 0.5 * (-((t - 0.36) / 0.42).powi(2)).exp()) * (1.0 - u.abs().powf(2.3)).max(0.0).powf(0.42) * ends
}
fn in_btn(u: f32, t: f32) -> bool {
    t > TC - 0.01 && u.abs() > UG - 0.02
}

/// A grid surface over (u, t), with skirts dropped `drop` below the edges
/// named in `skirts` ("t0", "t1", "u0", "u1").
#[allow(clippy::too_many_arguments)]
fn grid(u0: f32, u1: f32, t0: f32, t1: f32, nu: usize, nt: usize, f: &dyn Fn(f32, f32) -> V3, skirts: &[&str], drop: f32) -> Tris {
    let mut out = Tris::default();
    let at = |i: usize, j: usize| (j * (nu + 1) + i) as u32;
    for j in 0..=nt {
        for i in 0..=nu {
            let u = u0 + (u1 - u0) * i as f32 / nu as f32;
            let t = t0 + (t1 - t0) * (1.0 - (std::f32::consts::PI * j as f32 / nt as f32).cos()) / 2.0;
            out.push(f(u, t));
        }
    }
    for j in 0..nt {
        for i in 0..nu {
            let (a, b, c, d) = (at(i, j), at(i + 1, j), at(i, j + 1), at(i + 1, j + 1));
            out.tri(a, b, c);
            out.tri(b, d, c);
        }
    }
    let edge = |out: &mut Tris, list: Vec<u32>, flip: bool| {
        let base = out.pos.len() as u32;
        for &k in &list {
            let p = out.pos[k as usize];
            out.push([p[0], p[1] - drop, p[2]]);
        }
        for q in 0..list.len() - 1 {
            let (a, b, c, d) = (list[q], list[q + 1], base + q as u32, base + q as u32 + 1);
            if flip {
                out.tri(a, c, b);
                out.tri(b, c, d);
            } else {
                out.tri(a, b, c);
                out.tri(b, d, c);
            }
        }
    };
    // Skirts wound to face outward (back edge faces +z, front −z, …).
    if skirts.contains(&"t0") {
        edge(&mut out, (0..=nu).map(|i| at(i, 0)).collect(), true);
    }
    if skirts.contains(&"t1") {
        edge(&mut out, (0..=nu).map(|i| at(i, nt)).collect(), false);
    }
    if skirts.contains(&"u0") {
        edge(&mut out, (0..=nt).map(|j| at(0, j)).collect(), false);
    }
    if skirts.contains(&"u1") {
        edge(&mut out, (0..=nt).map(|j| at(nu, j)).collect(), true);
    }
    out
}

/// Build the keyboard and / or mouse for these settings.
pub fn build(cfg: &InputOverlayConfig) -> Scene {
    let mut sc = Scene::default();
    let show_k = cfg.show_keyboard || !cfg.show_mouse;
    let show_m = cfg.show_mouse;
    let (caps, kw, kh) = input_overlay::keycaps(cfg.keyboard);
    let (wk_units, hk_units) = (kw * P, kh * P);
    let wk = if show_k { wk_units + 12.0 } else { 0.0 };
    let (pw, pl) = (150.0, 196.0);
    let wm = if show_m { pw * MS3 } else { 0.0 };
    let gap = if show_k && show_m { 16.0 } else { 0.0 };
    let total = wk + wm + gap;

    if show_k {
        // The case, with the keys on top; tilted, its back raised.
        let kx = -total / 2.0 + wk / 2.0;
        let place = move |t: Tris| t.rotate_x(-0.1).translate([kx, 3.0, 0.0]);
        let case = geom::flat_extrude(&geom::rrect(wk_units + 12.0, hk_units + 12.0, 9.0, 10), 6.0, 1.6, 3);
        sc.add_part(finish(&place(case), 50.0, None, K), mat(0x15181e, 0.55, 0.2), Motion::Fixed, LightKind::None);
        let key_dir = {
            // Down the tilted case.
            let (s, c) = (-0.1f32).sin_cos();
            [0.0, -c, -s]
        };
        for cap in &caps {
            let w = cap.w * P - 3.4;
            let h = cap.h * P - (P - (KH - 0.4));
            let cx = -wk_units / 2.0 + (cap.x + cap.w / 2.0) * P;
            let cz = -hk_units / 2.0 + (cap.y + cap.h / 2.0) * P;
            let r = 4.5f32.min(w / 2.0 - 0.5).min(h / 2.0 - 0.5);
            let shape = geom::rrect(w, h, r, 6);
            let t = geom::flat_extrude(&shape, 7.5, 1.8, 3).translate([cx, 6.8, cz]);
            let (pw_, ph_) = (w * 0.9, h * 0.78);
            let uv = geom::top_uv(cx, cz, pw_ / 2.0, ph_ / 2.0);
            // Label coordinates before the tilt (on the flat key), then
            // placed.
            let m = t.finish(50.0, Some(&uv));
            let placed = {
                let mut m = m;
                for v in &mut m.verts {
                    let q = Tris {
                        pos: vec![v.pos, mesh::add(v.pos, v.nrm)],
                        idx: Vec::new(),
                    };
                    let q = place(q);
                    v.pos = mesh::mul(q.pos[0], K);
                    v.nrm = mesh::norm(mesh::sub(q.pos[1], q.pos[0]));
                }
                m
            };
            let motion = Motion::Key {
                vk: cap.vk,
                private: cap.private,
                dir: key_dir,
                depth: 3.6 * K,
            };
            if let Some(i) = sc.add_part(placed, mat(0x20242c, 0.5, 0.3), motion, LightKind::None) {
                let text = sc.text(cap.label, pw_ / ph_);
                let part = &mut sc.parts[i];
                part.label = Some((Label::Text(text), lin(0xd3dbea)));
            }
        }
    }

    if show_m {
        let mx = total / 2.0 - wm / 2.0;
        let k = K * MS3;
        let at = move |t: Tris| t.translate([mx / MS3, 0.0, 0.0]);
        // The pad and its glowing stitched edge.
        let pad = geom::flat_extrude(&geom::rrect(pw, pl, 14.0, 12), 2.2, 1.0, 3);
        sc.add_part(finish(&at(pad), 50.0, None, k), mat(0x0d0f14, 1.0, 0.0), Motion::Fixed, LightKind::None);
        let stitch = geom::ring(&geom::rrect(pw - 6.0, pl - 6.0, 12.0, 12), &geom::rrect(pw - 8.4, pl - 8.4, 10.5, 12), 0.5)
            .rotate_x(-std::f32::consts::FRAC_PI_2)
            .translate([0.0, 3.4, 0.0]);
        sc.add_part(finish(&at(stitch), 50.0, None, k), mat(0x000000, 0.5, 0.0), Motion::Fixed, LightKind::Accent(0.3));
        // Trail dots, drawn just above the pad (placed each frame).
        let dot = geom::disc(2.6, 18);
        for index in 0..super::TRAIL {
            sc.add_part(finish(&dot, 50.0, None, k), mat(0x000000, 0.6, 0.0), Motion::Trail { index, y: 3.3 * k }, LightKind::None);
        }
        let (cx, hx, hz) = (mx * K, (pw / 2.0 - 8.0) * k, (pl / 2.0 - 8.0) * k);
        sc.trail_area = Some([cx - hx, -hz, cx + hx, hz]);
        let pad_top = 3.5;
        let lift = pad_top + 1.1;
        let ride = |sc: &mut Scene, t: Tris, m: Mat, motion: Motion, light: LightKind| {
            let mesh = finish(&at(t.translate([0.0, lift, 0.0])), 50.0, None, k);
            if let Some(i) = sc.add_part(mesh, m, motion, light) {
                sc.parts[i].mouse = true;
            }
        };
        // Shell: one smooth surface, carved a little under the buttons so
        // they have room to travel.
        let shell = grid(
            -1.0,
            1.0,
            0.0,
            1.0,
            48,
            72,
            &|u, t| {
                let (h, b) = (hw_at(t), if in_btn(u, t) { 1.0 } else { 0.0 });
                [u * h, hh(u, t) - 4.6 * b, -y_at_t(t)]
            },
            &["t0", "t1"],
            1.6,
        );
        ride(&mut sc, shell, mat(0x1b1e25, 0.5, 0.3), Motion::Fixed, LightKind::None);
        for (vk, (u0, u1)) in [(VK_LBUTTON, (-0.965, -UG)), (VK_RBUTTON, (UG, 0.965))] {
            let b = grid(
                u0,
                u1,
                TC + 0.012,
                0.985,
                16,
                30,
                &|u, t| [u * hw_at(t), hh(u, t) - 1.2, -y_at_t(t)],
                &["t0", "t1", "u0", "u1"],
                4.5,
            );
            let motion = Motion::Key {
                vk,
                private: false,
                dir: [0.0, -1.0, 0.0],
                depth: 0.5 * k,
            };
            ride(&mut sc, b, mat(0x20242c, 0.42, 0.45), motion, LightKind::None);
        }
        // Wheel, in the gap between the buttons.
        let wt = 0.78;
        let wheel = geom::cylinder(7.0, 6.0, 14)
            .rotate_z(std::f32::consts::FRAC_PI_2)
            .translate([0.0, hh(0.0, wt) - 0.6, -y_at_t(wt)]);
        ride(&mut sc, wheel, mat(0x15181d, 0.8, 0.0), Motion::Wheel { depth: 1.6 * k }, LightKind::None);
        // Side buttons on the left edge: forward (upper), back (lower).
        for (vk, yy) in [(VK_XBUTTON2, 22.0), (VK_XBUTTON1, 5.0)] {
            let t = t_at_y(yy);
            let hx = hw_at(t);
            let side = geom::flat_extrude(&geom::rrect(6.0, 13.0, 2.2, 6), 4.0, 0.8, 2)
                .translate([-hx - 0.4, hh(-0.9, t) + 0.6, -yy]);
            let motion = Motion::Key {
                vk,
                private: false,
                dir: [1.0, 0.0, 0.0],
                depth: 1.6 * k,
            };
            ride(&mut sc, side, mat(0x20242c, 0.45, 0.4), motion, LightKind::None);
        }
        // A soft accent mark near the palm.
        let logo = geom::disc(5.5, 24)
            .scale([1.5, 1.0, 0.6])
            .translate([0.0, hh(0.0, 0.14) + 0.5, -y_at_t(0.14)]);
        ride(&mut sc, logo, mat(0x000000, 0.6, 0.0), Motion::Fixed, LightKind::Accent(0.18));
    }
    sc.finish();
    sc
}
