//! Controller shells from traced silhouettes.
//!
//! A `Hull` is three outlines of the real controller: from the top (the
//! face), the side and the front edge. The shell is where all three agree
//! (each outline pushed straight through the controller, intersected), with
//! the creases rounded off: a "visual hull", which is close for shapes like
//! these that are smooth and have no deep hollows. Each outline is turned
//! into a grid of signed distances once, so the 3D builder can sample it
//! cheaply millions of times.

use std::sync::{Arc, Mutex, OnceLock};

use super::pad_models::V2;

/// Three outlines, in world millimetres (see `pad_hulls`).
#[derive(Debug, Clone, Copy)]
pub struct Hull {
    /// Unique per hull: keys the distance grid cache.
    pub id: u8,
    /// Seen from the face: (x, z).
    pub top: &'static [V2],
    /// From the left side: (y, z).
    pub side: &'static [V2],
    /// From the top edge: (x, y).
    pub front: &'static [V2],
    /// How much the creases between the outlines are rounded (mm).
    pub round: f32,
    /// The face's own smooth height, if measured (it then caps the shell).
    pub face: Option<Face>,
}

/// A face height y(x, z) as a polynomial: (x power, z power, coefficient),
/// x and z in units of 50 mm, held flat past the measured area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    pub terms: &'static [(u8, u8, f32)],
    pub x: (f32, f32),
    pub z: (f32, f32),
}

impl Face {
    pub fn height(&self, x: f32, z: f32) -> f32 {
        let x = x.clamp(self.x.0, self.x.1) / 50.0;
        let z = z.clamp(self.z.0, self.z.1) / 50.0;
        self.terms.iter().map(|&(i, j, c)| c * x.powi(i as i32) * z.powi(j as i32)).sum()
    }
}

/// Signed distance to a closed polygon (negative inside), exact.
pub fn poly_sd(poly: &[V2], p: V2) -> f32 {
    let n = poly.len();
    let mut d = f32::MAX;
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (a, b) = (poly[j], poly[i]);
        let (ex, ey) = (b.0 - a.0, b.1 - a.1);
        let (wx, wy) = (p.0 - a.0, p.1 - a.1);
        let t = ((wx * ex + wy * ey) / (ex * ex + ey * ey).max(1e-9)).clamp(0.0, 1.0);
        let (dx, dy) = (wx - ex * t, wy - ey * t);
        d = d.min(dx * dx + dy * dy);
        // Crossing test (even-odd).
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < a.0 + (p.1 - a.1) * ex / ey {
            inside = !inside;
        }
        j = i;
    }
    let d = d.sqrt();
    if inside {
        -d
    } else {
        d
    }
}

/// A polygon's signed distances on a regular grid, read back bilinearly.
pub struct Field {
    x0: f32,
    y0: f32,
    step: f32,
    w: usize,
    h: usize,
    d: Vec<f32>,
}

impl Field {
    pub fn new(poly: &[V2], step: f32, margin: f32) -> Field {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in poly {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        let (x0, y0) = (x0 - margin, y0 - margin);
        let w = ((x1 + margin - x0) / step).ceil() as usize + 1;
        let h = ((y1 + margin - y0) / step).ceil() as usize + 1;
        let mut d = vec![0.0; w * h];
        // Rows split over the cores: a few hundred thousand exact distances.
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(16);
        let rows = h.div_ceil(threads);
        std::thread::scope(|sc| {
            for (b, block) in d.chunks_mut(rows * w).enumerate() {
                sc.spawn(move || {
                    for (i, row) in block.chunks_mut(w).enumerate() {
                        let y = y0 + (b * rows + i) as f32 * step;
                        for (c, v) in row.iter_mut().enumerate() {
                            *v = poly_sd(poly, (x0 + c as f32 * step, y));
                        }
                    }
                });
            }
        });
        Field { x0, y0, step, w, h, d }
    }

    /// Bicubic (Catmull-Rom) read: smooth gradients, so the 3D normals
    /// don't show the grid.
    pub fn at(&self, p: V2) -> f32 {
        let fx = (p.0 - self.x0) / self.step;
        let fy = (p.1 - self.y0) / self.step;
        let mx = (self.w - 1) as f32;
        let my = (self.h - 1) as f32;
        let (cx, cy) = (fx.clamp(0.0, mx), fy.clamp(0.0, my));
        // Off the grid: the edge value plus how far past it (still a bound).
        let out = ((fx - cx).abs().max((fy - cy).abs())) * self.step;
        let (ix, iy) = (cx.floor() as isize, cy.floor() as isize);
        let (tx, ty) = (cx - ix as f32, cy - iy as f32);
        let wx = catmull(tx);
        let wy = catmull(ty);
        let mut v = 0.0;
        for (j, wyj) in wy.iter().enumerate() {
            let r = (iy + j as isize - 1).clamp(0, self.h as isize - 1) as usize * self.w;
            let mut row = 0.0;
            for (i, wxi) in wx.iter().enumerate() {
                let c = (ix + i as isize - 1).clamp(0, self.w as isize - 1) as usize;
                row += wxi * self.d[r + c];
            }
            v += wyj * row;
        }
        v + out
    }
}

/// Catmull-Rom weights for the four samples round t in [0, 1).
fn catmull(t: f32) -> [f32; 4] {
    let (t2, t3) = (t * t, t * t * t);
    [
        0.5 * (-t3 + 2.0 * t2 - t),
        0.5 * (3.0 * t3 - 5.0 * t2 + 2.0),
        0.5 * (-3.0 * t3 + 4.0 * t2 + t),
        0.5 * (t3 - t2),
    ]
}

/// The three grids of a hull.
pub struct Fields {
    pub top: Field,
    pub side: Field,
    pub front: Field,
    round: f32,
    face: Option<Face>,
}

/// Grids already built, by hull id.
type Cache = Mutex<Vec<(u8, Arc<Fields>)>>;

/// Built once per hull, then shared.
pub fn fields(h: &Hull) -> Arc<Fields> {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(Vec::new()));
    if let Some((_, f)) = cache.lock().unwrap().iter().find(|(id, _)| *id == h.id) {
        return f.clone();
    }
    // Small parts (bumpers, triggers) on a finer grid.
    let step = if h.round < 5.0 { 0.2 } else { 0.4 };
    let f = Arc::new(Fields {
        top: Field::new(h.top, step, 12.0),
        side: Field::new(h.side, step, 12.0),
        front: Field::new(h.front, step, 12.0),
        round: h.round,
        face: h.face,
    });
    cache.lock().unwrap().push((h.id, f.clone()));
    f
}

/// Polynomial smooth maximum (rounded intersection), radius `k`.
pub fn smax(a: f32, b: f32, k: f32) -> f32 {
    let h = (0.5 - 0.5 * (b - a) / k).clamp(0.0, 1.0);
    b + (a - b) * h + k * h * (1.0 - h)
}

impl Fields {
    /// The shell: all three outlines intersected, creases rounded by `r`.
    pub fn sd(&self, p: [f32; 3]) -> f32 {
        let a = self.top.at((p[0], p[2]));
        let b = self.side.at((p[1], p[2]));
        let c = self.front.at((p[0], p[1]));
        let d = smax(smax(a, b, self.round), c, self.round);
        match &self.face {
            Some(f) => smax(d, p[1] - f.height(p[0], p[2]), self.round * 0.6),
            None => d,
        }
    }
}

impl Hull {
    /// Outline seen from the face, signed distance in (x, z).
    pub fn top_sd(&self, p: V2) -> f32 {
        fields(self).top.at(p)
    }

    /// Bounds of the top outline: (x0, z0, x1, z1).
    pub fn top_bounds(&self) -> (f32, f32, f32, f32) {
        bounds(self.top)
    }

    /// (y0, y1): back and face extremes.
    pub fn depth(&self) -> (f32, f32) {
        let (y0, _, y1, _) = bounds(self.side);
        (y0, y1)
    }
}

fn bounds(poly: &[V2]) -> (f32, f32, f32, f32) {
    poly.iter().fold((f32::MAX, f32::MAX, f32::MIN, f32::MIN), |b, &(x, y)| {
        (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polygon_distances() {
        let sq: [V2; 4] = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        assert!((poly_sd(&sq, (5.0, 5.0)) + 5.0).abs() < 1e-4);
        assert!((poly_sd(&sq, (13.0, 5.0)) - 3.0).abs() < 1e-4);
        let f = Field::new(&sq, 0.5, 4.0);
        assert!((f.at((5.0, 5.0)) + 5.0).abs() < 0.05);
        assert!((f.at((12.0, 5.0)) - 2.0).abs() < 0.05);
        assert!(f.at((40.0, 5.0)) > 20.0, "off the grid stays outside");
    }

    #[test]
    fn hulls_are_the_right_size() {
        use crate::core::pad_hulls::*;
        for (h, w, tall) in [
            (DUALSENSE, 160.0, 106.0),
            (DUALSHOCK4, 161.0, 105.0),
            (XBOX_ONE, 153.0, 102.0),
            (XBOX_360, 154.0, 105.0),
            (XBOX_SERIES, 153.0, 109.0),
        ] {
            let (x0, z0, x1, z1) = h.top_bounds();
            assert!(((x1 - x0) - w).abs() < 3.0, "{} wide", x1 - x0);
            assert!(((z1 - z0) - tall).abs() < 3.0, "{} tall", z1 - z0);
            let f = fields(&h);
            // Middle of the face is inside; well past the edges is not.
            assert!(f.sd([0.0, 0.0, -20.0]) < 0.0);
            assert!(f.sd([0.0, 40.0, -20.0]) > 0.0);
            assert!(f.sd([95.0, 0.0, 0.0]) > 0.0);
        }
    }
}
