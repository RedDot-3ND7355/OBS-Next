//! Triangle meshes built the way three.js builds them (extrusions with
//! bevels, lathes, tori, capsules…), for the models ported from the aim
//! trainer's web overlays (overlays/overlay3d.html, overlaykbm3d.html).
//!
//! Shapes are 2D outlines (points, closed). Everything is made as plain
//! triangles (`Tris`) and shaded at the end (`Tris::finish`): normals are
//! smoothed across edges flatter than a crease angle.

use super::mesh::{self, Mesh, Vertex, V3};
use super::M4;
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, PI, TAU};

pub type P2 = [f32; 2];

/// Triangles (indexed positions).
#[derive(Debug, Clone, Default)]
pub struct Tris {
    pub pos: Vec<V3>,
    pub idx: Vec<u32>,
}

impl Tris {
    pub fn push(&mut self, p: V3) -> u32 {
        self.pos.push(p);
        self.pos.len() as u32 - 1
    }

    pub fn tri(&mut self, a: u32, b: u32, c: u32) {
        self.idx.extend_from_slice(&[a, b, c]);
    }

    pub fn append(&mut self, o: &Tris) {
        let base = self.pos.len() as u32;
        self.pos.extend_from_slice(&o.pos);
        self.idx.extend(o.idx.iter().map(|i| i + base));
    }

    pub fn map(mut self, f: impl Fn(V3) -> V3) -> Tris {
        for p in &mut self.pos {
            *p = f(*p);
        }
        self
    }

    pub fn transform(self, m: &M4) -> Tris {
        let m = *m;
        self.map(move |p| m.point(p))
    }

    pub fn translate(self, t: V3) -> Tris {
        self.map(move |p| mesh::add(p, t))
    }

    /// Turned `a` radians about the y axis (three.js `rotateY`).
    pub fn rotate_y(self, a: f32) -> Tris {
        let (s, c) = a.sin_cos();
        self.map(move |[x, y, z]| [x * c + z * s, y, -x * s + z * c])
    }

    /// Turned about the x axis (three.js `rotateX`).
    pub fn rotate_x(self, a: f32) -> Tris {
        let (s, c) = a.sin_cos();
        self.map(move |[x, y, z]| [x, y * c - z * s, y * s + z * c])
    }

    /// Turned about the z axis (three.js `rotateZ`).
    pub fn rotate_z(self, a: f32) -> Tris {
        let (s, c) = a.sin_cos();
        self.map(move |[x, y, z]| [x * c - y * s, x * s + y * c, z])
    }

    pub fn scale(self, k: V3) -> Tris {
        self.map(move |[x, y, z]| [x * k[0], y * k[1], z * k[2]])
    }

    /// Merge vertices closer than 1/200 unit (three.js weld in the web
    /// overlay), so the surface can be refined and bent smoothly.
    pub fn weld(&self) -> Tris {
        let mut map: HashMap<[i64; 3], u32> = HashMap::new();
        let mut out = Tris::default();
        let mut remap = Vec::with_capacity(self.pos.len());
        for p in &self.pos {
            let k = [
                (p[0] * 200.0).round() as i64,
                (p[1] * 200.0).round() as i64,
                (p[2] * 200.0).round() as i64,
            ];
            let i = *map.entry(k).or_insert_with(|| {
                out.pos.push(*p);
                out.pos.len() as u32 - 1
            });
            remap.push(i);
        }
        for t in self.idx.as_chunks::<3>().0.iter() {
            let (a, b, c) = (remap[t[0] as usize], remap[t[1] as usize], remap[t[2] as usize]);
            if a != b && b != c && c != a {
                out.tri(a, b, c);
            }
        }
        out
    }

    /// Split edges longer than `max_len` until none are (conforming, like
    /// the web overlay's `weldRefine`), at most 8 passes.
    pub fn refine(mut self, max_len: f32) -> Tris {
        let l2 = max_len * max_len;
        for _ in 0..8 {
            let mut mids: HashMap<(u32, u32), u32> = HashMap::new();
            let key = |a: u32, b: u32| if a < b { (a, b) } else { (b, a) };
            let long = |pos: &Vec<V3>, a: u32, b: u32| {
                let d = mesh::sub(pos[a as usize], pos[b as usize]);
                mesh::dot(d, d) > l2
            };
            for t in self.idx.as_chunks::<3>().0.iter() {
                for e in 0..3 {
                    let (a, b) = (t[e], t[(e + 1) % 3]);
                    if long(&self.pos, a, b) && !mids.contains_key(&key(a, b)) {
                        let m = mesh::mul(mesh::add(self.pos[a as usize], self.pos[b as usize]), 0.5);
                        self.pos.push(m);
                        mids.insert(key(a, b), self.pos.len() as u32 - 1);
                    }
                }
            }
            if mids.is_empty() {
                break;
            }
            let m = |a: u32, b: u32| mids.get(&key(a, b)).copied();
            let mut out = Vec::with_capacity(self.idx.len() * 2);
            for t in self.idx.as_chunks::<3>().0.iter() {
                let mut v = [t[0], t[1], t[2]];
                for _ in 0..3 {
                    let [a, b, c] = v;
                    let (mab, mbc, mca) = (m(a, b), m(b, c), m(c, a));
                    let n = mab.is_some() as u8 + mbc.is_some() as u8 + mca.is_some() as u8;
                    let done = match (n, mab, mbc, mca) {
                        (0, ..) => {
                            out.extend_from_slice(&[a, b, c]);
                            true
                        }
                        (3, Some(ab), Some(bc), Some(ca)) => {
                            out.extend_from_slice(&[a, ab, ca, ab, b, bc, ca, bc, c, ab, bc, ca]);
                            true
                        }
                        (1, Some(ab), _, _) => {
                            out.extend_from_slice(&[a, ab, c, ab, b, c]);
                            true
                        }
                        (2, Some(ab), Some(bc), _) => {
                            out.extend_from_slice(&[ab, b, bc, a, ab, bc, a, bc, c]);
                            true
                        }
                        _ => false,
                    };
                    if done {
                        break;
                    }
                    v = [v[1], v[2], v[0]];
                }
            }
            self.idx = out;
        }
        self
    }

    /// Flip edges inside flat faces lying at constant z (the caps of an
    /// extrusion, before it is bent) until every triangle pair is
    /// Delaunay: ear clipping and refining leave long slivers there, which
    /// shade as streaks and seams once the face is curved.
    pub fn delaunay_caps(mut self) -> Tris {
        const NONE: u32 = u32::MAX;
        let pos = &self.pos;
        let z_of = |i: u32| pos[i as usize][2];
        let flat = |t: &[u32; 3]| (z_of(t[1]) - z_of(t[0])).abs() < 1e-4 && (z_of(t[2]) - z_of(t[0])).abs() < 1e-4;
        let mut tris: Vec<[u32; 3]> = self.idx.as_chunks::<3>().0.to_vec();
        // Neighbour across each edge (t[e], t[e + 1]) of a flat triangle.
        let mut adj = vec![[NONE; 3]; tris.len()];
        {
            let mut edges: HashMap<(u32, u32), u32> = HashMap::new();
            for (f, t) in tris.iter().enumerate() {
                if flat(t) {
                    for e in 0..3 {
                        edges.insert((t[e], t[(e + 1) % 3]), f as u32);
                    }
                }
            }
            for (f, t) in tris.iter().enumerate() {
                if flat(t) {
                    for e in 0..3 {
                        if let Some(&g) = edges.get(&(t[(e + 1) % 3], t[e])) {
                            adj[f][e] = g;
                        }
                    }
                }
            }
        }
        let p2 = |i: u32| [pos[i as usize][0], pos[i as usize][1]];
        let orient = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        // d inside (a, b, c)'s circle, sign-corrected for winding.
        let inside = |a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]| {
            let o = orient(a, b, c);
            let r = |p: [f32; 2]| [p[0] - d[0], p[1] - d[1], (p[0] - d[0]).powi(2) + (p[1] - d[1]).powi(2)];
            let (a, b, c) = (r(a), r(b), r(c));
            let det = a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0]);
            det * o.signum() > 1e-6 * (a[2] + b[2] + c[2]).max(1.0).powi(2)
        };
        // Point h's link that went to `old` across edge {x, y} at `new`.
        let relink = |adj: &mut Vec<[u32; 3]>, tris: &Vec<[u32; 3]>, h: u32, old: u32, new: u32, x: u32, y: u32| {
            if h == NONE {
                return;
            }
            let t = tris[h as usize];
            for k in 0..3 {
                let (p, q) = (t[k], t[(k + 1) % 3]);
                if adj[h as usize][k] == old && ((p == x && q == y) || (p == y && q == x)) {
                    adj[h as usize][k] = new;
                }
            }
        };
        let mut stack: Vec<(u32, u8)> = Vec::new();
        for (f, t) in tris.iter().enumerate() {
            if flat(t) {
                stack.extend((0..3).map(|e| (f as u32, e as u8)));
            }
        }
        let mut budget = stack.len() * 40;
        while let Some((f, e)) = stack.pop() {
            if budget == 0 {
                break;
            }
            budget -= 1;
            let (fi, e) = (f as usize, e as usize);
            let g = adj[fi][e];
            if g == NONE {
                continue;
            }
            let t = tris[fi];
            let (a, b, c) = (t[e], t[(e + 1) % 3], t[(e + 2) % 3]);
            let u = tris[g as usize];
            let Some(j) = (0..3).find(|&j| u[j] == b && u[(j + 1) % 3] == a) else { continue };
            let d = u[(j + 2) % 3];
            let (pa, pb, pc, pd) = (p2(a), p2(b), p2(c), p2(d));
            let s = orient(pa, pb, pc).signum();
            // Only a convex pair can flip: both new triangles keep the winding.
            if orient(pa, pd, pc) * s <= 1e-5 || orient(pd, pb, pc) * s <= 1e-5 || !inside(pa, pb, pc, pd) {
                continue;
            }
            let (f_bc, f_ca) = (adj[fi][(e + 1) % 3], adj[fi][(e + 2) % 3]);
            let gi = g as usize;
            let (g_ad, g_db) = (adj[gi][(j + 1) % 3], adj[gi][(j + 2) % 3]);
            tris[fi] = [a, d, c];
            adj[fi] = [g_ad, g, f_ca];
            tris[gi] = [d, b, c];
            adj[gi] = [g_db, f_bc, f];
            relink(&mut adj, &tris, g_ad, g, f, a, d);
            relink(&mut adj, &tris, f_bc, f, g, b, c);
            stack.extend([(f, 0), (f, 2), (g, 0), (g, 1)]);
        }
        self.idx = tris.into_iter().flatten().collect();
        self
    }

    /// Wind every triangle outward (positive volume about the centre):
    /// three.js leaves some shapes inside out and lights them both ways.
    pub fn outward(mut self) -> Tris {
        if self.pos.is_empty() {
            return self;
        }
        let n = self.pos.len() as f32;
        let c = self.pos.iter().fold([0.0; 3], |a, p| mesh::add(a, *p));
        let c = mesh::mul(c, 1.0 / n);
        let mut vol = 0.0;
        for t in self.idx.as_chunks::<3>().0.iter() {
            let a = mesh::sub(self.pos[t[0] as usize], c);
            let b = mesh::sub(self.pos[t[1] as usize], c);
            let d = mesh::sub(self.pos[t[2] as usize], c);
            vol += mesh::dot(a, mesh::cross(b, d));
        }
        if vol < 0.0 {
            for t in self.idx.as_chunks_mut::<3>().0.iter_mut() {
                t.swap(1, 2);
            }
        }
        self
    }

    /// Shaded mesh: normals averaged across edges whose faces are within
    /// `crease` degrees; `uv` (label coordinates) per point, or none.
    pub fn finish(&self, crease: f32, uv: Option<&dyn Fn(V3) -> [f32; 2]>) -> Mesh {
        let cos_c = crease.to_radians().cos();
        let mut face_n = Vec::with_capacity(self.idx.len() / 3);
        for t in self.idx.as_chunks::<3>().0.iter() {
            let (a, b, c) = (self.pos[t[0] as usize], self.pos[t[1] as usize], self.pos[t[2] as usize]);
            face_n.push(mesh::cross(mesh::sub(b, a), mesh::sub(c, a)));
        }
        let qk = |p: V3| {
            [
                (p[0] * 1000.0).round() as i64,
                (p[1] * 1000.0).round() as i64,
                (p[2] * 1000.0).round() as i64,
            ]
        };
        let mut around: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
        for (f, t) in self.idx.as_chunks::<3>().0.iter().enumerate() {
            for &i in t {
                around.entry(qk(self.pos[i as usize])).or_default().push(f);
            }
        }
        let mut out = Mesh::default();
        for (f, t) in self.idx.as_chunks::<3>().0.iter().enumerate() {
            let me = mesh::norm(face_n[f]);
            for &i in t {
                let p = self.pos[i as usize];
                let mut n = [0.0; 3];
                for &g in &around[&qk(p)] {
                    let gn = face_n[g];
                    if mesh::dot(mesh::norm(gn), me) >= cos_c {
                        n = mesh::add(n, gn);
                    }
                }
                let n = if mesh::len(n) > 1e-12 { mesh::norm(n) } else { me };
                out.verts.push(Vertex {
                    pos: p,
                    nrm: n,
                    zone: [1.0, 0.0, 0.0],
                    ao: 1.0,
                    uv: uv.map(|f| f(p)).unwrap_or([-1.0, -1.0]),
                });
            }
            let k = out.verts.len() as u32;
            out.idx.extend_from_slice(&[k - 3, k - 2, k - 1]);
        }
        out
    }
}

// ---- 2D shapes ---------------------------------------------------------------

/// Path commands for `path_shape` (points already in shape space).
pub enum Cmd {
    M(P2),
    L(P2),
    /// Cubic bezier: two controls, end.
    C(P2, P2, P2),
    /// Quadratic bezier: control, end.
    Q(P2, P2),
    /// Catmull-Rom spline through these points (three.js `splineThru`).
    S(Vec<P2>),
}

/// A closed outline from path commands, curves cut into `seg` pieces
/// (three.js `Shape.getPoints`).
pub fn path(cmds: &[Cmd], seg: usize) -> Vec<P2> {
    let mut out: Vec<P2> = Vec::new();
    let mut cur = [0.0, 0.0];
    let push = |out: &mut Vec<P2>, p: P2| {
        if out.last().is_none_or(|q| (q[0] - p[0]).abs() > 1e-6 || (q[1] - p[1]).abs() > 1e-6) {
            out.push(p);
        }
    };
    for c in cmds {
        match c {
            Cmd::M(p) => {
                cur = *p;
                push(&mut out, cur);
            }
            Cmd::L(p) => {
                cur = *p;
                push(&mut out, cur);
            }
            Cmd::C(a, b, e) => {
                for i in 1..=seg {
                    let t = i as f32 / seg as f32;
                    let u = 1.0 - t;
                    let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                    let p = [
                        w[0] * cur[0] + w[1] * a[0] + w[2] * b[0] + w[3] * e[0],
                        w[0] * cur[1] + w[1] * a[1] + w[2] * b[1] + w[3] * e[1],
                    ];
                    push(&mut out, p);
                }
                cur = *e;
            }
            Cmd::Q(a, e) => {
                for i in 1..=seg {
                    let t = i as f32 / seg as f32;
                    let u = 1.0 - t;
                    let p = [
                        u * u * cur[0] + 2.0 * u * t * a[0] + t * t * e[0],
                        u * u * cur[1] + 2.0 * u * t * a[1] + t * t * e[1],
                    ];
                    push(&mut out, p);
                }
                cur = *e;
            }
            Cmd::S(pts) => {
                let mut all = vec![cur];
                all.extend_from_slice(pts);
                let n = seg * all.len();
                for i in 1..=n {
                    push(&mut out, catmull(&all, i as f32 / n as f32));
                }
                cur = *all.last().unwrap();
            }
        }
    }
    // Closed: drop a repeated first point.
    if out.len() > 2 {
        let (f, l) = (out[0], *out.last().unwrap());
        if (f[0] - l[0]).abs() < 1e-5 && (f[1] - l[1]).abs() < 1e-5 {
            out.pop();
        }
    }
    out
}

/// three.js `SplineCurve.getPoint`.
fn catmull(p: &[P2], t: f32) -> P2 {
    let n = p.len();
    let point = (n - 1) as f32 * t;
    let i = (point.floor() as usize).min(n - 1);
    let w = point - i as f32;
    let p0 = p[if i == 0 { 0 } else { i - 1 }];
    let p1 = p[i];
    let p2 = p[(i + 1).min(n - 1)];
    let p3 = p[(i + 2).min(n - 1)];
    let f = |a: f32, b: f32, c: f32, d: f32| {
        let v0 = (c - a) * 0.5;
        let v1 = (d - b) * 0.5;
        let (t2, t3) = (w * w, w * w * w);
        (2.0 * b - 2.0 * c + v0 + v1) * t3 + (-3.0 * b + 3.0 * c - 2.0 * v0 - v1) * t2 + v0 * w + b
    };
    [f(p0[0], p1[0], p2[0], p3[0]), f(p0[1], p1[1], p2[1], p3[1])]
}

/// Rounded rectangle, centred (the web overlays' `rrShape`).
pub fn rrect(w: f32, h: f32, r: f32, seg: usize) -> Vec<P2> {
    let (x, y) = (-w / 2.0, -h / 2.0);
    path(
        &[
            Cmd::M([x + r, y]),
            Cmd::L([x + w - r, y]),
            Cmd::Q([x + w, y], [x + w, y + r]),
            Cmd::L([x + w, y + h - r]),
            Cmd::Q([x + w, y + h], [x + w - r, y + h]),
            Cmd::L([x + r, y + h]),
            Cmd::Q([x, y + h], [x, y + h - r]),
            Cmd::L([x, y + r]),
            Cmd::Q([x, y], [x + r, y]),
        ],
        seg,
    )
}

fn area(p: &[P2]) -> f32 {
    let mut a = 0.0;
    for i in 0..p.len() {
        let (q, r) = (p[i], p[(i + 1) % p.len()]);
        a += q[0] * r[1] - r[0] * q[1];
    }
    a / 2.0
}

/// Triangulate a simple polygon (ear clipping). Returns index triples,
/// counter-clockwise when the polygon is.
pub fn triangulate(p: &[P2]) -> Vec<[usize; 3]> {
    let n = p.len();
    if n < 3 {
        return Vec::new();
    }
    let ccw = area(p) > 0.0;
    let mut v: Vec<usize> = if ccw { (0..n).collect() } else { (0..n).rev().collect() };
    let mut out = Vec::with_capacity(n - 2);
    let cross = |a: P2, b: P2, c: P2| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let inside = |a: P2, b: P2, c: P2, q: P2| {
        cross(a, b, q) >= -1e-7 && cross(b, c, q) >= -1e-7 && cross(c, a, q) >= -1e-7
    };
    // Clip the best-shaped ear each time (largest smallest angle), so the
    // caps don't fill with slivers that shade badly once bent.
    let min_angle = |a: P2, b: P2, c: P2| {
        let ang = |p: P2, q: P2, r: P2| {
            let (ux, uy) = (q[0] - p[0], q[1] - p[1]);
            let (vx, vy) = (r[0] - p[0], r[1] - p[1]);
            let d = ((ux * ux + uy * uy) * (vx * vx + vy * vy)).sqrt().max(1e-12);
            ((ux * vx + uy * vy) / d).clamp(-1.0, 1.0).acos()
        };
        ang(a, b, c).min(ang(b, c, a)).min(ang(c, a, b))
    };
    while v.len() > 3 {
        let m = v.len();
        let mut best: Option<(usize, f32)> = None;
        for i in 0..m {
            let (ia, ib, ic) = (v[(i + m - 1) % m], v[i], v[(i + 1) % m]);
            let (a, b, c) = (p[ia], p[ib], p[ic]);
            if cross(a, b, c) <= 1e-9 {
                continue;
            }
            let blocked = v
                .iter()
                .any(|&j| j != ia && j != ib && j != ic && inside(a, b, c, p[j]));
            if blocked {
                continue;
            }
            let q = min_angle(a, b, c);
            if best.is_none_or(|(_, bq)| q > bq) {
                best = Some((i, q));
            }
        }
        let i = best.map(|(i, _)| i).unwrap_or(0);
        out.push([v[(i + m - 1) % m], v[i], v[(i + 1) % m]]);
        v.remove(i);
    }
    if v.len() == 3 {
        out.push([v[0], v[1], v[2]]);
    }
    if !ccw {
        for t in &mut out {
            t.swap(1, 2);
        }
    }
    out
}

/// How far to move each point so both its edges move out by one unit
/// (three.js `getBevelVec`, for a counter-clockwise outline).
fn bevel_vecs(p: &[P2]) -> Vec<P2> {
    let n = p.len();
    (0..n)
        .map(|i| {
            let (a, b, c) = (p[(i + n - 1) % n], p[i], p[(i + 1) % n]);
            let e1 = [b[0] - a[0], b[1] - a[1]];
            let e2 = [c[0] - b[0], c[1] - b[1]];
            let nl = |e: P2| {
                let l = (e[0] * e[0] + e[1] * e[1]).sqrt().max(1e-9);
                // Right of the direction of travel: outward for CCW.
                [e[1] / l, -e[0] / l]
            };
            let (n1, n2) = (nl(e1), nl(e2));
            let d = 1.0 + n1[0] * n2[0] + n1[1] * n2[1];
            let mut v = if d > 1e-4 {
                [(n1[0] + n2[0]) / d, (n1[1] + n2[1]) / d]
            } else {
                n1
            };
            let l2 = v[0] * v[0] + v[1] * v[1];
            if l2 > 2.0 {
                let k = (2.0 / l2).sqrt();
                v = [v[0] * k, v[1] * k];
            }
            v
        })
        .collect()
}

/// three.js `ExtrudeGeometry` (one step): the outline from z = 0 to
/// `depth`, with rounded bevels `thick` deep and `size` wide (`offset`
/// moves the whole outline), in `segs` steps. Shape (x, y) stays (x, y).
pub fn extrude(shape: &[P2], depth: f32, thick: f32, size: f32, offset: f32, segs: usize) -> Tris {
    let mut s: Vec<P2> = shape.to_vec();
    if area(&s) < 0.0 {
        s.reverse();
    }
    let n = s.len();
    let mv = bevel_vecs(&s);
    let at = |i: usize, k: f32| [s[i][0] + mv[i][0] * k, s[i][1] + mv[i][1] * k];
    let bevel = thick > 0.0 || size > 0.0;
    let mut layers: Vec<(f32, f32)> = Vec::new(); // (z, outline shift)
    if bevel {
        for b in 0..segs {
            let t = b as f32 / segs as f32;
            layers.push((-thick * (t * FRAC_PI_2).cos(), size * (t * FRAC_PI_2).sin() + offset));
        }
        layers.push((0.0, size + offset));
        layers.push((depth, size + offset));
        for b in (0..segs).rev() {
            let t = b as f32 / segs as f32;
            layers.push((depth + thick * (t * FRAC_PI_2).cos(), size * (t * FRAC_PI_2).sin() + offset));
        }
    } else {
        layers.push((0.0, 0.0));
        layers.push((depth, 0.0));
    }
    let mut out = Tris::default();
    for &(z, k) in &layers {
        for i in 0..n {
            let q = at(i, k);
            out.push([q[0], q[1], z]);
        }
    }
    // Side walls.
    for l in 0..layers.len() - 1 {
        for i in 0..n {
            let j = (i + 1) % n;
            let (a, b) = ((l * n + i) as u32, (l * n + j) as u32);
            let (c, d) = (((l + 1) * n + j) as u32, ((l + 1) * n + i) as u32);
            out.tri(a, b, c);
            out.tri(a, c, d);
        }
    }
    // Caps (triangulated as they are, moved in by the bevel's offset).
    let cap_k = layers[0].1;
    let cap: Vec<P2> = (0..n).map(|i| at(i, cap_k)).collect();
    let tris = triangulate(&cap);
    let top = ((layers.len() - 1) * n) as u32;
    for t in &tris {
        out.tri(t[0] as u32, t[2] as u32, t[1] as u32);
        out.tri(top + t[0] as u32, top + t[1] as u32, top + t[2] as u32);
    }
    out.outward()
}

/// The web overlays' `flatExtrude`: an extrusion standing up (shape y →
/// −z, depth along +y), bevel as wide as it's deep, offset −bevel/2.
pub fn flat_extrude(shape: &[P2], depth: f32, bevel: f32, segs: usize) -> Tris {
    extrude(shape, depth, bevel, bevel, -bevel * 0.5, segs).rotate_x(-FRAC_PI_2)
}

/// A flat ring between two outlines with as many points (lying in xy,
/// z from 0 to `depth`).
pub fn ring(outer: &[P2], inner: &[P2], depth: f32) -> Tris {
    let n = outer.len().min(inner.len());
    let mut out = Tris::default();
    for &z in &[0.0, depth] {
        for p in &outer[..n] {
            out.push([p[0], p[1], z]);
        }
        for p in &inner[..n] {
            out.push([p[0], p[1], z]);
        }
    }
    let at = |layer: usize, inner: bool, i: usize| (layer * 2 * n + if inner { n } else { 0 } + i % n) as u32;
    for i in 0..n {
        for l in 0..2 {
            let (a, b, c, d) = (at(l, false, i), at(l, false, i + 1), at(l, true, i + 1), at(l, true, i));
            out.tri(a, b, c);
            out.tri(a, c, d);
        }
        for inner in [false, true] {
            let (a, b, c, d) = (at(0, inner, i), at(0, inner, i + 1), at(1, inner, i + 1), at(1, inner, i));
            out.tri(a, b, c);
            out.tri(a, c, d);
        }
    }
    out
}

/// three.js `LatheGeometry`: profile points (radius, y) turned about y.
pub fn lathe(profile: &[(f32, f32)], seg: usize) -> Tris {
    let n = profile.len();
    let mut out = Tris::default();
    for i in 0..=seg {
        let phi = i as f32 / seg as f32 * TAU;
        let (s, c) = phi.sin_cos();
        for &(r, y) in profile {
            out.push([r * s, y, r * c]);
        }
    }
    for i in 0..seg {
        for j in 0..n - 1 {
            let base = (j + i * n) as u32;
            let (a, b, c, d) = (base, base + n as u32, base + n as u32 + 1, base + 1);
            out.tri(a, b, d);
            out.tri(c, d, b);
        }
    }
    out.outward()
}

/// Torus lying flat (round the y axis): ring radius `r`, tube `t`.
pub fn torus(r: f32, t: f32, radial: usize, tubular: usize) -> Tris {
    let mut out = Tris::default();
    for j in 0..=radial {
        let v = j as f32 / radial as f32 * TAU;
        for i in 0..=tubular {
            let u = i as f32 / tubular as f32 * TAU;
            let rr = r + t * v.cos();
            out.push([rr * u.cos(), t * v.sin(), rr * u.sin()]);
        }
    }
    let w = (tubular + 1) as u32;
    for j in 1..=radial as u32 {
        for i in 1..=tubular as u32 {
            let a = w * j + i - 1;
            let b = w * (j - 1) + i - 1;
            let c = w * (j - 1) + i;
            let d = w * j + i;
            out.tri(a, b, d);
            out.tri(b, c, d);
        }
    }
    out.outward()
}

/// Cylinder along y, centred, radius `r`, height `h`.
pub fn cylinder(r: f32, h: f32, seg: usize) -> Tris {
    lathe(&[(0.0, -h / 2.0), (r, -h / 2.0), (r, -h / 2.0), (r, h / 2.0), (r, h / 2.0), (0.0, h / 2.0)], seg)
}

/// Capsule along y: radius `r`, straight part `len` long.
pub fn capsule(r: f32, len: f32, cap: usize, seg: usize) -> Tris {
    let mut prof = Vec::new();
    for i in 0..=cap {
        let a = -FRAC_PI_2 + i as f32 / cap as f32 * FRAC_PI_2;
        prof.push((r * a.cos(), -len / 2.0 + r * a.sin()));
    }
    for i in 0..=cap {
        let a = i as f32 / cap as f32 * FRAC_PI_2;
        prof.push((r * a.cos(), len / 2.0 + r * a.sin()));
    }
    lathe(&prof, seg)
}

pub fn sphere(r: f32, w: usize, h: usize) -> Tris {
    let prof: Vec<(f32, f32)> = (0..=h)
        .map(|i| {
            let a = -FRAC_PI_2 + i as f32 / h as f32 * PI;
            (r * a.cos(), r * a.sin())
        })
        .collect();
    lathe(&prof, w)
}

/// Box centred at the origin.
pub fn cuboid(w: f32, h: f32, d: f32) -> Tris {
    let (x, y, z) = (w / 2.0, h / 2.0, d / 2.0);
    let mut out = Tris::default();
    let faces: [[V3; 4]; 6] = [
        [[x, -y, -z], [x, y, -z], [x, y, z], [x, -y, z]],
        [[-x, -y, z], [-x, y, z], [-x, y, -z], [-x, -y, -z]],
        [[-x, y, -z], [-x, y, z], [x, y, z], [x, y, -z]],
        [[-x, -y, z], [-x, -y, -z], [x, -y, -z], [x, -y, z]],
        [[-x, -y, z], [x, -y, z], [x, y, z], [-x, y, z]],
        [[x, -y, -z], [-x, -y, -z], [-x, y, -z], [x, y, -z]],
    ];
    for f in faces {
        let i: Vec<u32> = f.iter().map(|p| out.push(*p)).collect();
        out.tri(i[0], i[1], i[2]);
        out.tri(i[0], i[2], i[3]);
    }
    out.outward()
}

/// A flat filled outline facing up (+y), shape y → −z.
pub fn flat(shape: &[P2]) -> Tris {
    let mut out = Tris::default();
    for p in shape {
        out.push([p[0], 0.0, -p[1]]);
    }
    for t in triangulate(shape) {
        out.tri(t[0] as u32, t[2] as u32, t[1] as u32);
    }
    // Facing up.
    if let Some(t) = out.idx.as_chunks::<3>().0.iter().next() {
        let (a, b, c) = (out.pos[t[0] as usize], out.pos[t[1] as usize], out.pos[t[2] as usize]);
        if mesh::cross(mesh::sub(b, a), mesh::sub(c, a))[1] < 0.0 {
            for t in out.idx.as_chunks_mut::<3>().0.iter_mut() {
                t.swap(1, 2);
            }
        }
    }
    out
}

/// Disc facing up.
pub fn disc(r: f32, seg: usize) -> Tris {
    let pts: Vec<P2> = (0..seg)
        .map(|i| {
            let a = i as f32 / seg as f32 * TAU;
            [r * a.cos(), r * a.sin()]
        })
        .collect();
    flat(&pts)
}

/// Label coordinates for a top face: (0, 0)–(1, 1) over the square of
/// half size `half` round (cx, cz) (wider than tall: `half_x`, `half_z`).
pub fn top_uv(cx: f32, cz: f32, half_x: f32, half_z: f32) -> impl Fn(V3) -> [f32; 2] {
    move |p: V3| [(p[0] - cx) / (2.0 * half_x) + 0.5, (p[2] - cz) / (2.0 * half_z) + 0.5]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(t: &Tris) -> f32 {
        t.idx
            .as_chunks::<3>().0.iter()
            .map(|f| {
                let (a, b, c) = (t.pos[f[0] as usize], t.pos[f[1] as usize], t.pos[f[2] as usize]);
                mesh::dot(a, mesh::cross(b, c)) / 6.0
            })
            .sum()
    }

    #[test]
    fn extruded_square_is_closed_and_outward() {
        let sq = rrect(10.0, 10.0, 0.001, 1);
        let t = extrude(&sq, 4.0, 0.0, 0.0, 0.0, 1);
        let v = volume(&t);
        assert!((v - 400.0).abs() < 2.0, "{v}");
        let b = extrude(&sq, 4.0, 1.0, 1.0, -0.5, 3);
        assert!(volume(&b) > 400.0);
    }

    #[test]
    fn cap_flips_leave_delaunay_and_closed() {
        // A long thin outline: ear clipping leaves slivers on its caps.
        let sh = rrect(120.0, 30.0, 6.0, 8);
        let t = extrude(&sh, 10.0, 2.0, 2.0, -1.0, 3).weld().refine(7.0);
        let v0 = volume(&t);
        let d = t.delaunay_caps();
        assert!((volume(&d) - v0).abs() < v0.abs() * 1e-4, "volume changed");
        // Every edge still has exactly one twin (closed, consistently wound).
        let mut edges = HashMap::new();
        for c in d.idx.as_chunks::<3>().0 {
            for e in 0..3 {
                *edges.entry((c[e], c[(e + 1) % 3])).or_insert(0) += 1;
            }
        }
        assert!(edges.iter().all(|(&(a, b), &n)| n == 1 && edges.get(&(b, a)) == Some(&1)));
        // A second pass finds nothing to flip.
        let again = d.clone().delaunay_caps();
        assert_eq!(again.idx, d.idx);
    }

    #[test]
    fn concave_outline_triangulates() {
        // An L shape.
        let l = [[0.0, 0.0], [4.0, 0.0], [4.0, 1.0], [1.0, 1.0], [1.0, 4.0], [0.0, 4.0]];
        let t = triangulate(&l);
        assert_eq!(t.len(), 4);
        let a: f32 = t
            .iter()
            .map(|f| area(&[l[f[0]], l[f[1]], l[f[2]]]))
            .sum();
        assert!((a - 7.0).abs() < 1e-4, "{a}");
    }

    #[test]
    fn lathe_and_torus_point_out() {
        assert!(volume(&sphere(5.0, 24, 12)) > 450.0);
        assert!(volume(&torus(10.0, 2.0, 12, 32)) > 700.0);
        let r = refine_check();
        assert!(r > 4);
    }

    fn refine_check() -> usize {
        let sq = rrect(20.0, 20.0, 0.001, 1);
        let t = extrude(&sq, 4.0, 0.0, 0.0, 0.0, 1).weld();
        let n0 = t.idx.len();
        t.refine(3.0).idx.len() / n0.max(1)
    }
}
