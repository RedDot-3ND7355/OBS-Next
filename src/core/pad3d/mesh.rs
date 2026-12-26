//! Shapes as signed distance functions, meshed with surface nets.
//!
//! Controllers are soft, blended shapes (grips flowing into the body,
//! rounded edges, wells around the sticks), which distance functions with a
//! smooth minimum describe in a few lines each. Each part is meshed once
//! (when the model is first shown); normals come from the field's gradient,
//! so the surface shades smoothly at any angle.

pub type V3 = [f32; 3];

pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn mul(a: V3, k: f32) -> V3 {
    [a[0] * k, a[1] * k, a[2] * k]
}
pub fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub fn len(a: V3) -> f32 {
    dot(a, a).sqrt()
}
pub fn norm(a: V3) -> V3 {
    let l = len(a);
    if l > 1e-8 {
        mul(a, 1.0 / l)
    } else {
        [0.0, 1.0, 0.0]
    }
}

// ---- Distance functions ------------------------------------------------------

pub use crate::core::pad_models::smin;

/// Smooth subtraction: `a` with `b` carved out.
pub fn ssub(a: f32, b: f32, k: f32) -> f32 {
    -smin(-a, b, k)
}

/// Smooth intersection.
pub fn sint(a: f32, b: f32, k: f32) -> f32 {
    -smin(-a, -b, k)
}

/// Box with half size `h` and rounded edges `r`, centred at the origin.
pub fn sd_box(p: V3, h: V3, r: f32) -> f32 {
    let q = [
        p[0].abs() - h[0] + r,
        p[1].abs() - h[1] + r,
        p[2].abs() - h[2] + r,
    ];
    let o = [q[0].max(0.0), q[1].max(0.0), q[2].max(0.0)];
    len(o) + q[0].max(q[1]).max(q[2]).min(0.0) - r
}

/// Vertical cylinder (axis y) of radius `r`, half height `h`, edges
/// rounded by `e`, centred at the origin.
pub fn sd_cyl(p: V3, r: f32, h: f32, e: f32) -> f32 {
    let dx = (p[0] * p[0] + p[2] * p[2]).sqrt() - r + e;
    let dy = p[1].abs() - h + e;
    let ox = dx.max(0.0);
    let oy = dy.max(0.0);
    (ox * ox + oy * oy).sqrt() + dx.max(dy).min(0.0) - e
}

pub fn sd_sphere(p: V3, r: f32) -> f32 {
    len(p) - r
}

/// Capsule from `a` (radius `ra`) to `b` (radius `rb`).
pub fn sd_capsule(p: V3, a: V3, b: V3, ra: f32, rb: f32) -> f32 {
    let ba = sub(b, a);
    let pa = sub(p, a);
    let t = (dot(pa, ba) / dot(ba, ba).max(1e-6)).clamp(0.0, 1.0);
    len(sub(pa, mul(ba, t))) - (ra + (rb - ra) * t)
}

/// Torus in the xz plane: ring radius `r`, tube radius `t`.
pub fn sd_torus(p: V3, r: f32, t: f32) -> f32 {
    let q = (p[0] * p[0] + p[2] * p[2]).sqrt() - r;
    (q * q + p[1] * p[1]).sqrt() - t
}

/// A 2D shape (distance `d2` in the xz plane) extruded `h` either side of
/// y = 0, edges rounded by `r`.
pub fn extrude(d2: f32, y: f32, h: f32, r: f32) -> f32 {
    let wx = d2 + r;
    let wy = y.abs() - h + r;
    let ox = wx.max(0.0);
    let oy = wy.max(0.0);
    wx.max(wy).min(0.0) + (ox * ox + oy * oy).sqrt() - r
}

/// Rotate `p` about the y axis by `a` radians (into a shape's frame).
pub fn rot_y(p: V3, a: f32) -> V3 {
    let (s, c) = a.sin_cos();
    [c * p[0] - s * p[2], p[1], s * p[0] + c * p[2]]
}

/// Rotate `p` about the x axis.
pub fn rot_x(p: V3, a: f32) -> V3 {
    let (s, c) = a.sin_cos();
    [p[0], c * p[1] - s * p[2], s * p[1] + c * p[2]]
}

// ---- Meshes --------------------------------------------------------------------

/// Vertex: position, normal, zone weights (which colour: shell / plate /
/// grip, blended), ambient occlusion, texture coordinate.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Vertex {
    pub pos: V3,
    pub nrm: V3,
    pub zone: V3,
    pub ao: f32,
    pub uv: [f32; 2],
}

#[derive(Debug, Clone, Default)]
pub struct Mesh {
    pub verts: Vec<Vertex>,
    pub idx: Vec<u32>,
}

impl Mesh {
    pub fn as_bytes(&self) -> (&[u8], &[u8]) {
        // Safety: `Vertex` is repr(C) plain floats; u32 indices.
        unsafe {
            (
                std::slice::from_raw_parts(
                    self.verts.as_ptr() as *const u8,
                    std::mem::size_of_val(self.verts.as_slice()),
                ),
                std::slice::from_raw_parts(
                    self.idx.as_ptr() as *const u8,
                    std::mem::size_of_val(self.idx.as_slice()),
                ),
            )
        }
    }
}

/// How a mesh is shaded besides its shape.
pub struct Look<'a> {
    /// Zone weights at a point (shell, plate, grip), or `None`: all shell.
    pub zone: Option<&'a (dyn Fn(V3) -> V3 + Sync)>,
    /// Texture coordinate at a point (labels on button tops).
    pub uv: Option<&'a (dyn Fn(V3) -> [f32; 2] + Sync)>,
    /// Bake ambient occlusion from the field itself.
    pub ao: bool,
}

impl Look<'_> {
    pub const PLAIN: Look<'static> = Look {
        zone: None,
        uv: None,
        ao: true,
    };
}

/// Mesh the surface `f = 0` inside `lo`–`hi`, cells `step` wide.
pub fn mesh(f: &(dyn Fn(V3) -> f32 + Sync), lo: V3, hi: V3, step: f32, look: &Look) -> Mesh {
    let n = [
        ((hi[0] - lo[0]) / step).ceil() as usize + 2,
        ((hi[1] - lo[1]) / step).ceil() as usize + 2,
        ((hi[2] - lo[2]) / step).ceil() as usize + 2,
    ];
    let lo = [lo[0] - step * 0.5, lo[1] - step * 0.5, lo[2] - step * 0.5];
    let at = |i: usize, j: usize, k: usize| {
        [
            lo[0] + i as f32 * step,
            lo[1] + j as f32 * step,
            lo[2] + k as f32 * step,
        ]
    };
    let id = |i: usize, j: usize, k: usize| (k * n[1] + j) * n[0] + i;
    // Sample the field (slices of z across threads).
    let mut field = vec![0.0f32; n[0] * n[1] * n[2]];
    let threads = std::thread::available_parallelism()
        .map(|t| t.get())
        .unwrap_or(4)
        .clamp(1, 16);
    let slab = n[0] * n[1];
    let per = n[2].div_ceil(threads);
    std::thread::scope(|s| {
        for (t, chunk) in field.chunks_mut(slab * per).enumerate() {
            s.spawn(move || {
                for (zi, plane) in chunk.chunks_mut(slab).enumerate() {
                    let k = t * per + zi;
                    for j in 0..n[1] {
                        for i in 0..n[0] {
                            plane[j * n[0] + i] = f(at(i, j, k));
                        }
                    }
                }
            });
        }
    });
    // One vertex per cell the surface crosses: the mean of its edge
    // crossings, then pulled onto the surface.
    const CORNERS: [[usize; 3]; 8] = [
        [0, 0, 0],
        [1, 0, 0],
        [0, 1, 0],
        [1, 1, 0],
        [0, 0, 1],
        [1, 0, 1],
        [0, 1, 1],
        [1, 1, 1],
    ];
    const EDGES: [[usize; 2]; 12] = [
        [0, 1],
        [2, 3],
        [4, 5],
        [6, 7],
        [0, 2],
        [1, 3],
        [4, 6],
        [5, 7],
        [0, 4],
        [1, 5],
        [2, 6],
        [3, 7],
    ];
    let cells = (n[0] - 1) * (n[1] - 1) * (n[2] - 1);
    let cid = |i: usize, j: usize, k: usize| (k * (n[1] - 1) + j) * (n[0] - 1) + i;
    let mut cell_vert = vec![u32::MAX; cells];
    let mut points: Vec<V3> = Vec::new();
    for k in 0..n[2] - 1 {
        for j in 0..n[1] - 1 {
            for i in 0..n[0] - 1 {
                let mut v = [0.0f32; 8];
                let mut inside = 0;
                for (c, o) in CORNERS.iter().enumerate() {
                    v[c] = field[id(i + o[0], j + o[1], k + o[2])];
                    if v[c] < 0.0 {
                        inside += 1;
                    }
                }
                if inside == 0 || inside == 8 {
                    continue;
                }
                let mut sum = [0.0f32; 3];
                let mut count = 0.0;
                for e in EDGES {
                    let (a, b) = (v[e[0]], v[e[1]]);
                    if (a < 0.0) != (b < 0.0) {
                        let t = a / (a - b);
                        let pa = CORNERS[e[0]];
                        let pb = CORNERS[e[1]];
                        for d in 0..3 {
                            sum[d] += pa[d] as f32 + (pb[d] as f32 - pa[d] as f32) * t;
                        }
                        count += 1.0;
                    }
                }
                let base = at(i, j, k);
                let p = [
                    base[0] + sum[0] / count * step,
                    base[1] + sum[1] / count * step,
                    base[2] + sum[2] / count * step,
                ];
                cell_vert[cid(i, j, k)] = points.len() as u32;
                points.push(p);
            }
        }
    }
    // Quads: one for each grid edge the surface crosses, joining the four
    // cells around it.
    let mut idx = Vec::new();
    let mut quad = |a: u32, b: u32, c: u32, d: u32, flip: bool| {
        if [a, b, c, d].contains(&u32::MAX) {
            return;
        }
        if flip {
            idx.extend_from_slice(&[a, c, b, a, d, c]);
        } else {
            idx.extend_from_slice(&[a, b, c, a, c, d]);
        }
    };
    for k in 1..n[2] - 1 {
        for j in 1..n[1] - 1 {
            for i in 1..n[0] - 1 {
                let here = field[id(i, j, k)] < 0.0;
                // Edge along x.
                if i < n[0] - 1 && (field[id(i + 1, j, k)] < 0.0) != here {
                    quad(
                        cell_vert[cid(i, j - 1, k - 1)],
                        cell_vert[cid(i, j, k - 1)],
                        cell_vert[cid(i, j, k)],
                        cell_vert[cid(i, j - 1, k)],
                        here,
                    );
                }
                // Edge along y.
                if j < n[1] - 1 && (field[id(i, j + 1, k)] < 0.0) != here {
                    quad(
                        cell_vert[cid(i - 1, j, k - 1)],
                        cell_vert[cid(i - 1, j, k)],
                        cell_vert[cid(i, j, k)],
                        cell_vert[cid(i, j, k - 1)],
                        here,
                    );
                }
                // Edge along z.
                if k < n[2] - 1 && (field[id(i, j, k + 1)] < 0.0) != here {
                    quad(
                        cell_vert[cid(i - 1, j - 1, k)],
                        cell_vert[cid(i, j - 1, k)],
                        cell_vert[cid(i, j, k)],
                        cell_vert[cid(i - 1, j, k)],
                        here,
                    );
                }
            }
        }
    }
    drop(field);
    // Vertices: pull onto the surface, normals from the gradient, then AO,
    // zones and texture coordinates (across threads; the field is dear).
    let eps = step * 0.35;
    let grad = |p: V3| {
        norm([
            f([p[0] + eps, p[1], p[2]]) - f([p[0] - eps, p[1], p[2]]),
            f([p[0], p[1] + eps, p[2]]) - f([p[0], p[1] - eps, p[2]]),
            f([p[0], p[1], p[2] + eps]) - f([p[0], p[1], p[2] - eps]),
        ])
    };
    let mut verts = vec![Vertex::default(); points.len()];
    let per = points.len().div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (chunk, pts) in verts.chunks_mut(per).zip(points.chunks(per)) {
            s.spawn(move || {
                for (v, &p0) in chunk.iter_mut().zip(pts) {
                    let mut p = p0;
                    for _ in 0..2 {
                        let d = f(p);
                        let g = grad(p);
                        p = sub(p, mul(g, d));
                    }
                    let nrm = grad(p);
                    let ao = if look.ao { occlusion(f, p, nrm) } else { 1.0 };
                    *v = Vertex {
                        pos: p,
                        nrm,
                        zone: look.zone.map(|z| z(p)).unwrap_or([1.0, 0.0, 0.0]),
                        ao,
                        uv: look.uv.map(|u| u(p)).unwrap_or([0.0, 0.0]),
                    };
                }
            });
        }
    });
    Mesh { verts, idx }
}

/// Ambient occlusion from the field: how much nearby surface crowds the
/// space just outside this point.
fn occlusion(f: &(dyn Fn(V3) -> f32 + Sync), p: V3, n: V3) -> f32 {
    let mut occ = 0.0;
    let mut w = 1.0;
    for i in 1..=5 {
        let h = i as f32 * 1.6;
        let d = f(add(p, mul(n, h)));
        occ += (h - d).max(0.0) * w;
        w *= 0.6;
    }
    (1.0 - occ * 0.09).clamp(0.35, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meshes_a_sphere() {
        let m = mesh(
            &|p| sd_sphere(p, 10.0),
            [-11.0; 3],
            [11.0; 3],
            1.0,
            &Look::PLAIN,
        );
        assert!(m.verts.len() > 500 && m.idx.len() > 1000);
        assert_eq!(m.idx.len() % 3, 0);
        for v in &m.verts {
            // On the surface, normals pointing out.
            assert!((len(v.pos) - 10.0).abs() < 0.05, "{:?}", v.pos);
            assert!(dot(norm(v.pos), v.nrm) > 0.98);
        }
        // Triangles wind outward (counter-clockwise seen from outside).
        let mut out = 0;
        for t in m.idx.chunks(3) {
            let (a, b, c) = (
                m.verts[t[0] as usize].pos,
                m.verts[t[1] as usize].pos,
                m.verts[t[2] as usize].pos,
            );
            let n = cross(sub(b, a), sub(c, a));
            if dot(n, a) > 0.0 {
                out += 1;
            }
        }
        let total = m.idx.len() / 3;
        assert!(out == total || out == 0, "{out} of {total} agree");
    }
}
