//! Scene item transforms, matching OBS Studio's model: position + alignment,
//! scale (negative = flip), rotation, crop, and optional bounding boxes.
//! Units are canvas pixels (Settings → Video base resolution).

use super::video::canvas_f;
use serde::{Deserialize, Serialize};

/// Alignment bits (OBS_ALIGN_*); 0 = centered on both axes.
pub const ALIGN_LEFT: u32 = 1;
pub const ALIGN_RIGHT: u32 = 2;
pub const ALIGN_TOP: u32 = 4;
pub const ALIGN_BOTTOM: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Default)]
pub enum Bounds {
    #[default]
    None,
    Stretch,
    /// Fit inside, keep aspect.
    ScaleInner,
    /// Cover, keep aspect.
    ScaleOuter,
    ScaleToWidth,
    ScaleToHeight,
    /// Like ScaleInner but never enlarges.
    MaxOnly,
}

impl Bounds {
    pub fn from_obs(v: u64) -> Self {
        match v {
            1 => Bounds::Stretch,
            2 => Bounds::ScaleInner,
            3 => Bounds::ScaleOuter,
            4 => Bounds::ScaleToWidth,
            5 => Bounds::ScaleToHeight,
            6 => Bounds::MaxOnly,
            _ => Bounds::None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transform {
    pub pos: [f32; 2],
    pub scale: [f32; 2],
    /// Degrees, clockwise.
    pub rot: f32,
    pub align: u32,
    pub bounds_type: Bounds,
    pub bounds: [f32; 2],
    pub bounds_align: u32,
    /// Source pixels removed: left, top, right, bottom.
    pub crop: [u32; 4],
}

impl Default for Transform {
    /// Native size at the top-left corner (what OBS does for new sources).
    fn default() -> Self {
        Self {
            pos: [0.0, 0.0],
            scale: [1.0, 1.0],
            rot: 0.0,
            align: ALIGN_LEFT | ALIGN_TOP,
            bounds_type: Bounds::None,
            bounds: [0.0, 0.0],
            bounds_align: 0,
            crop: [0; 4],
        }
    }
}

/// Where a source lands on the canvas.
pub struct Placement {
    /// Clip-space corners: top-left, top-right, bottom-left, bottom-right.
    pub corners: [[f32; 2]; 4],
    /// Source texture coordinates u0, v0, u1, v1 (crop + flips).
    pub uv: [f32; 4],
}

pub fn align_offset(align: u32, w: f32, h: f32) -> (f32, f32) {
    let x = if align & ALIGN_LEFT != 0 {
        0.0
    } else if align & ALIGN_RIGHT != 0 {
        w
    } else {
        w / 2.0
    };
    let y = if align & ALIGN_TOP != 0 {
        0.0
    } else if align & ALIGN_BOTTOM != 0 {
        h
    } else {
        h / 2.0
    };
    (x, y)
}

fn to_clip(x: f32, y: f32) -> [f32; 2] {
    [x / canvas_f().0 * 2.0 - 1.0, 1.0 - y / canvas_f().1 * 2.0]
}

impl Transform {
    /// Map a point of the source (in its pixels, e.g. a nested scene's
    /// canvas) to where it lands on the parent canvas.
    pub fn map_point(&self, src_w: u32, src_h: u32, p: [f32; 2]) -> [f32; 2] {
        let c = self.pixel_corners(src_w, src_h);
        let [cl, ct, cr, cb] = self.crop;
        let cw = src_w.saturating_sub(cl + cr).max(1) as f32;
        let ch = src_h.saturating_sub(ct + cb).max(1) as f32;
        let mut u = (p[0] - cl as f32) / cw;
        let mut v = (p[1] - ct as f32) / ch;
        if self.scale[0] < 0.0 {
            u = 1.0 - u;
        }
        if self.scale[1] < 0.0 {
            v = 1.0 - v;
        }
        // The item is a parallelogram: c0 + u·(c1 − c0) + v·(c2 − c0).
        [
            c[0][0] + (c[1][0] - c[0][0]) * u + (c[2][0] - c[0][0]) * v,
            c[0][1] + (c[1][1] - c[0][1]) * u + (c[2][1] - c[0][1]) * v,
        ]
    }

    /// Scale a transform authored on a `from`-sized canvas to ours.
    pub fn rescaled(mut self, from_w: f32, from_h: f32) -> Self {
        if from_w <= 0.0 || from_h <= 0.0 {
            return self;
        }
        let (cw, ch) = canvas_f();
        let (kx, ky) = (cw / from_w, ch / from_h);
        self.pos = [self.pos[0] * kx, self.pos[1] * ky];
        self.scale = [self.scale[0] * kx, self.scale[1] * ky];
        self.bounds = [self.bounds[0] * kx, self.bounds[1] * ky];
        self
    }

    /// Like `rescaled`, for a source that is itself canvas-sized (a nested
    /// scene): its size changes with the canvas, so the scale stays.
    pub fn rescaled_container(self, from_w: f32, from_h: f32) -> Self {
        let scale = self.scale;
        let mut t = self.rescaled(from_w, from_h);
        t.scale = scale;
        t
    }

    /// `place`, then through each parent (innermost first): items of nested
    /// scenes and groups. Parents are (transform, size of what it scales).
    pub fn place_in(
        &self,
        src_w: u32,
        src_h: u32,
        parents: &[(Transform, (u32, u32))],
    ) -> Placement {
        let mut p = self.place(src_w, src_h);
        if !parents.is_empty() {
            let mut px = self.pixel_corners(src_w, src_h);
            for (t, (w, h)) in parents {
                px = px.map(|q| t.map_point(*w, *h, q));
            }
            p.corners = px.map(|[x, y]| to_clip(x, y));
        }
        p
    }

    pub fn place(&self, src_w: u32, src_h: u32) -> Placement {
        let px = self.pixel_corners(src_w, src_h);
        let [cl, ct, cr, cb] = self.crop;
        let mut uv = [
            cl as f32 / src_w.max(1) as f32,
            ct as f32 / src_h.max(1) as f32,
            (src_w as f32 - cr as f32) / src_w.max(1) as f32,
            (src_h as f32 - cb as f32) / src_h.max(1) as f32,
        ];
        if self.scale[0] < 0.0 {
            uv.swap(0, 2);
        }
        if self.scale[1] < 0.0 {
            uv.swap(1, 3);
        }
        Placement {
            corners: px.map(|[x, y]| to_clip(x, y)),
            uv,
        }
    }

    /// Source size after crop (never 0).
    fn cropped(&self, src_w: u32, src_h: u32) -> (f32, f32) {
        let [cl, ct, cr, cb] = self.crop;
        (
            src_w.saturating_sub(cl + cr).max(1) as f32,
            src_h.saturating_sub(ct + cb).max(1) as f32,
        )
    }

    /// The box `pos`/`align` refer to, unrotated, in canvas pixels:
    /// x0, y0, x1, y1 (the bounding box if set, else the item itself).
    pub fn box_rect(&self, src_w: u32, src_h: u32) -> [f32; 4] {
        let (cw, ch) = self.cropped(src_w, src_h);
        let (bw, bh) = match self.bounds_type {
            Bounds::None => (cw * self.scale[0].abs(), ch * self.scale[1].abs()),
            _ => (self.bounds[0].max(1.0), self.bounds[1].max(1.0)),
        };
        let (ax, ay) = align_offset(self.align, bw, bh);
        let (x0, y0) = (self.pos[0] - ax, self.pos[1] - ay);
        [x0, y0, x0 + bw, y0 + bh]
    }

    /// Put the (unrotated) box at `rect`, scaling the item or its bounds.
    pub fn set_box_rect(&mut self, src_w: u32, src_h: u32, rect: [f32; 4]) {
        let (w, h) = ((rect[2] - rect[0]).max(1.0), (rect[3] - rect[1]).max(1.0));
        match self.bounds_type {
            Bounds::None => {
                let (cw, ch) = self.cropped(src_w, src_h);
                self.scale = [
                    (w / cw).copysign(self.scale[0]),
                    (h / ch).copysign(self.scale[1]),
                ];
            }
            _ => self.bounds = [w, h],
        }
        let (ax, ay) = align_offset(self.align, w, h);
        self.pos = [rect[0] + ax, rect[1] + ay];
    }

    /// The item's corners in canvas pixels: top-left, top-right,
    /// bottom-left, bottom-right (rotation included).
    pub fn pixel_corners(&self, src_w: u32, src_h: u32) -> [[f32; 2]; 4] {
        let [cl, ct, cr, cb] = self.crop;
        let cw = src_w.saturating_sub(cl + cr).max(1) as f32;
        let ch = src_h.saturating_sub(ct + cb).max(1) as f32;
        let (sx, sy) = (self.scale[0].abs(), self.scale[1].abs());

        // Item size, and its offset inside the box `pos`/`align` refer to.
        let (iw, ih, box_w, box_h, ox, oy) = match self.bounds_type {
            Bounds::None => (cw * sx, ch * sy, cw * sx, ch * sy, 0.0, 0.0),
            b => {
                let (bw, bh) = (self.bounds[0].max(1.0), self.bounds[1].max(1.0));
                let (fx, fy) = (bw / cw, bh / ch);
                let (iw, ih) = match b {
                    Bounds::Stretch => (bw, bh),
                    Bounds::ScaleInner => (cw * fx.min(fy), ch * fx.min(fy)),
                    Bounds::ScaleOuter => (cw * fx.max(fy), ch * fx.max(fy)),
                    Bounds::ScaleToWidth => (bw, ch * fx),
                    Bounds::ScaleToHeight => (cw * fy, bh),
                    Bounds::MaxOnly => {
                        let s = fx.min(fy).min(1.0);
                        (cw * s, ch * s)
                    }
                    Bounds::None => unreachable!(),
                };
                let (ax, ay) = align_offset(self.bounds_align, bw - iw, bh - ih);
                (iw, ih, bw, bh, ax, ay)
            }
        };
        let (ax, ay) = align_offset(self.align, box_w, box_h);
        let (rs, rc) = self.rot.to_radians().sin_cos();
        let corner = |x: f32, y: f32| {
            // Box space → around the anchor (pos) → rotate → canvas.
            let (dx, dy) = (ox + x - ax, oy + y - ay);
            [
                self.pos[0] + dx * rc - dy * rs,
                self.pos[1] + dx * rs + dy * rc,
            ]
        };
        [
            corner(0.0, 0.0),
            corner(iw, 0.0),
            corner(0.0, ih),
            corner(iw, ih),
        ]
    }
}

/// The explicit transform equal to `fit` (to start editing a fitted item).
pub fn fit_transform(src_w: u32, src_h: u32) -> Transform {
    let (cw, ch) = canvas_f();
    fit_transform_in(src_w, src_h, cw, ch)
}

/// `fit_transform` on a `cw`×`ch` canvas (e.g. the vertical one).
pub fn fit_transform_in(src_w: u32, src_h: u32, cw: f32, ch: f32) -> Transform {
    let s = (cw / src_w.max(1) as f32).min(ch / src_h.max(1) as f32);
    let (w, h) = (src_w as f32 * s, src_h as f32 * s);
    Transform {
        pos: [(cw - w) / 2.0, (ch - h) / 2.0],
        scale: [s, s],
        ..Default::default()
    }
}

/// Like `fit_transform`, fitting the source after `crop` (the crop itself
/// is added by the caller).
pub fn fit_transform_cropped(src_w: u32, src_h: u32, crop: [u32; 4]) -> Transform {
    let w = src_w.saturating_sub(crop[0] + crop[2]).max(1);
    let h = src_h.saturating_sub(crop[1] + crop[3]).max(1);
    fit_transform(w, h)
}

/// No transform: fit inside the canvas, centered (OBS Next's default for
/// captures and cameras).
pub fn fit(src_w: u32, src_h: u32) -> Placement {
    let (cw, ch) = canvas_f();
    let s = (cw / src_w.max(1) as f32).min(ch / src_h.max(1) as f32);
    let (w, h) = (src_w as f32 * s, src_h as f32 * s);
    let (x0, y0) = ((cw - w) / 2.0, (ch - h) / 2.0);
    Placement {
        corners: [
            to_clip(x0, y0),
            to_clip(x0 + w, y0),
            to_clip(x0, y0 + h),
            to_clip(x0 + w, y0 + h),
        ],
        uv: [0.0, 0.0, 1.0, 1.0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_left_native_size() {
        let p = Transform::default().place(192, 108);
        assert_eq!(p.corners[0], [-1.0, 1.0]);
        assert!((p.corners[3][0] - (-0.8)).abs() < 1e-5);
        assert!((p.corners[3][1] - 0.8).abs() < 1e-5);
    }

    #[test]
    fn box_roundtrip() {
        let mut t = Transform {
            pos: [960.0, 540.0],
            align: 0,
            scale: [-0.5, 0.5],
            ..Default::default()
        };
        let r = t.box_rect(800, 600);
        assert_eq!(r, [760.0, 390.0, 1160.0, 690.0]);
        t.set_box_rect(800, 600, [0.0, 0.0, 800.0, 600.0]);
        assert_eq!(t.scale, [-1.0, 1.0]);
        assert_eq!(t.pos, [400.0, 300.0]);
        let f = fit_transform(1000, 1000);
        assert_eq!(f.box_rect(1000, 1000), [420.0, 0.0, 1500.0, 1080.0]);
    }

    #[test]
    fn centered_bounds_inner() {
        let t = Transform {
            pos: [960.0, 540.0],
            align: 0,
            bounds_type: Bounds::ScaleInner,
            bounds: [1920.0, 1080.0],
            ..Default::default()
        };
        let p = t.place(1000, 1000); // square → 1080×1080, centered
        assert!((p.corners[0][0] - (-(1080.0 / 1920.0))).abs() < 1e-4);
        assert!((p.corners[0][1] - 1.0).abs() < 1e-4);
    }
}
