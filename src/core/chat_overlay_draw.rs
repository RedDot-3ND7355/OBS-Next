//! Drawing for the Multistream Chat sources, on the CPU: premultiplied RGBA
//! float images, rounded cards with glows, text (with fallback fonts for
//! symbols and CJK), stroked vector icons, emote images and the perspective
//! tilt.

use super::chat_images::Frame;
use ab_glyph::{Font as _, FontArc, PxScale, ScaleFont as _};
use std::sync::{Arc, OnceLock};

/// Straight RGBA, 0..1.
pub type Rgba = [f32; 4];

/// OBS colour (0xAABBGGRR).
pub fn obs_rgba(c: u32) -> Rgba {
    [
        (c & 0xff) as f32 / 255.0,
        ((c >> 8) & 0xff) as f32 / 255.0,
        ((c >> 16) & 0xff) as f32 / 255.0,
        ((c >> 24) & 0xff) as f32 / 255.0,
    ]
}

/// 0xRRGGBB (opaque) as an OBS colour.
pub const fn obs(rgb: u32) -> u32 {
    0xff00_0000 | ((rgb & 0xff) << 16) | (rgb & 0xff00) | ((rgb >> 16) & 0xff)
}

pub fn rgb3(c: [u8; 3]) -> Rgba {
    [
        c[0] as f32 / 255.0,
        c[1] as f32 / 255.0,
        c[2] as f32 / 255.0,
        1.0,
    ]
}

/// `t` of `a` over `b` (colours and alpha).
pub fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    [
        a[0] * t + b[0] * (1.0 - t),
        a[1] * t + b[1] * (1.0 - t),
        a[2] * t + b[2] * (1.0 - t),
        a[3] * t + b[3] * (1.0 - t),
    ]
}

pub fn alpha(c: Rgba, a: f32) -> Rgba {
    [c[0], c[1], c[2], c[3] * a]
}

/// Readable text on `bg`: near-black or white.
pub fn on(bg: Rgba) -> Rgba {
    let l = 0.2126 * bg[0] + 0.7152 * bg[1] + 0.0722 * bg[2];
    if l > 0.55 {
        [0.04, 0.05, 0.09, 1.0]
    } else {
        [1.0, 1.0, 1.0, 1.0]
    }
}

/// Coverage (0..1) per pixel.
#[derive(Clone)]
pub struct Mask {
    pub w: usize,
    pub h: usize,
    pub a: Vec<f32>,
}

impl Mask {
    pub fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            a: vec![0.0; w * h],
        }
    }

    fn add(&mut self, x: i32, y: i32, v: f32) {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h {
            return;
        }
        let p = &mut self.a[y as usize * self.w + x as usize];
        *p = (*p + v).min(1.0);
    }

    /// Soften by about `r` pixels (three box blurs).
    pub fn blur(&mut self, r: usize) {
        if r == 0 || self.w == 0 || self.h == 0 {
            return;
        }
        let (w, h) = (self.w, self.h);
        let mut tmp = vec![0.0f32; w.max(h)];
        for _ in 0..3 {
            for y in 0..h {
                let row = &mut self.a[y * w..(y + 1) * w];
                box_line(row, &mut tmp[..w], r);
            }
            let mut col = vec![0.0f32; h];
            for x in 0..w {
                for (y, c) in col.iter_mut().enumerate() {
                    *c = self.a[y * w + x];
                }
                box_line(&mut col, &mut tmp[..h], r);
                for (y, c) in col.iter().enumerate() {
                    self.a[y * w + x] = *c;
                }
            }
        }
    }
}

fn box_line(v: &mut [f32], tmp: &mut [f32], r: usize) {
    let n = v.len();
    let k = 1.0 / (2 * r + 1) as f32;
    let mut sum: f32 = v[..=r.min(n.saturating_sub(1))].iter().sum();
    for i in 0..n {
        tmp[i] = sum * k;
        if i + r + 1 < n {
            sum += v[i + r + 1];
        }
        if i >= r {
            sum -= v[i - r];
        }
    }
    v.copy_from_slice(&tmp[..n]);
}

/// Signed distance to a rounded rectangle (negative inside).
fn sd_rrect(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let cx = x + w / 2.0;
    let cy = y + h / 2.0;
    let qx = (px - cx).abs() - (w / 2.0 - r);
    let qy = (py - cy).abs() - (h / 2.0 - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// Premultiplied RGBA image.
#[derive(Clone)]
pub struct Img {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[f32; 4]>,
}

impl Img {
    pub fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            px: vec![[0.0; 4]; w * h],
        }
    }

    pub fn clear(&mut self) {
        self.px.iter_mut().for_each(|p| *p = [0.0; 4]);
    }

    #[inline]
    fn over(&mut self, i: usize, c: Rgba, cov: f32) {
        let a = c[3] * cov;
        if a <= 0.0 {
            return;
        }
        let d = &mut self.px[i];
        let k = 1.0 - a;
        d[0] = c[0] * a + d[0] * k;
        d[1] = c[1] * a + d[1] * k;
        d[2] = c[2] * a + d[2] * k;
        d[3] = a + d[3] * k;
    }

    fn bounds(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> (usize, usize, usize, usize) {
        (
            x0.floor().max(0.0) as usize,
            y0.floor().max(0.0) as usize,
            (x1.ceil().max(0.0) as usize).min(self.w),
            (y1.ceil().max(0.0) as usize).min(self.h),
        )
    }

    /// Paint `c` with coverage `f(x, y)` (pixel centres) inside a box.
    pub fn shape(&mut self, b: (f32, f32, f32, f32), c: Rgba, f: impl Fn(f32, f32) -> f32) {
        if c[3] <= 0.0 {
            return;
        }
        let (x0, y0, x1, y1) = self.bounds(b.0, b.1, b.2, b.3);
        for y in y0..y1 {
            for x in x0..x1 {
                let cov = f(x as f32 + 0.5, y as f32 + 0.5).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.over(y * self.w + x, c, cov);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgba) {
        self.shape((x - 1.0, y - 1.0, x + w + 1.0, y + h + 1.0), c, |px, py| {
            0.5 - sd_rrect(px, py, x, y, w, h, r)
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rrect_stroke(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, width: f32, c: Rgba) {
        self.shape((x - 1.0, y - 1.0, x + w + 1.0, y + h + 1.0), c, |px, py| {
            let d = sd_rrect(px, py, x, y, w, h, r);
            // Inside edge band of `width`.
            (0.5 - d).min(d + width + 0.5)
        });
    }

    /// A soft halo outside a rounded rectangle, `reach` pixels wide.
    #[allow(clippy::too_many_arguments)]
    pub fn rrect_glow(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, reach: f32, c: Rgba) {
        if reach <= 0.5 {
            return;
        }
        let b = (x - reach, y - reach, x + w + reach, y + h + reach);
        self.shape(b, c, |px, py| {
            let d = sd_rrect(px, py, x, y, w, h, r);
            if d <= 0.0 {
                return 0.0;
            }
            let t = 1.0 - d / reach;
            if t <= 0.0 {
                0.0
            } else {
                t * t * t
            }
        });
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, c: Rgba) {
        self.shape((cx - r - 1.0, cy - r - 1.0, cx + r + 1.0, cy + r + 1.0), c, |px, py| {
            0.5 + r - ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
        });
    }

    /// Paint a coverage mask whose top left is at (ox, oy).
    pub fn mask(&mut self, m: &Mask, ox: i32, oy: i32, c: Rgba) {
        if c[3] <= 0.0 {
            return;
        }
        for my in 0..m.h {
            let y = oy + my as i32;
            if y < 0 || y as usize >= self.h {
                continue;
            }
            for mx in 0..m.w {
                let x = ox + mx as i32;
                if x < 0 || x as usize >= self.w {
                    continue;
                }
                let v = m.a[my * m.w + mx];
                if v > 0.0 {
                    self.over(y as usize * self.w + x as usize, c, v);
                }
            }
        }
    }

    /// Draw `src` with its top left at (x, y) (sub-pixel), faded.
    pub fn blit(&mut self, src: &Img, x: f32, y: f32, opacity: f32) {
        if opacity <= 0.0 {
            return;
        }
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let (ix, iy) = (x.floor() as i64, y.floor() as i64);
        // Weights of the four source pixels around each target pixel.
        let w00 = (1.0 - fx) * (1.0 - fy);
        let w10 = fx * (1.0 - fy);
        let w01 = (1.0 - fx) * fy;
        let w11 = fx * fy;
        let exact = fx < 0.01 && fy < 0.01;
        let sw = src.w as i64;
        let sh = src.h as i64;
        let get = |sx: i64, sy: i64| -> [f32; 4] {
            if sx < 0 || sy < 0 || sx >= sw || sy >= sh {
                [0.0; 4]
            } else {
                src.px[(sy * sw + sx) as usize]
            }
        };
        let y0 = iy.max(0);
        let y1 = (iy + sh + 1).min(self.h as i64);
        let x0 = ix.max(0);
        let x1 = (ix + sw + 1).min(self.w as i64);
        for ty in y0..y1 {
            let sy = ty - iy;
            for tx in x0..x1 {
                let sx = tx - ix;
                let s = if exact {
                    get(sx, sy)
                } else {
                    let a = get(sx, sy);
                    let b = get(sx - 1, sy);
                    let c = get(sx, sy - 1);
                    let d = get(sx - 1, sy - 1);
                    [
                        a[0] * w00 + b[0] * w10 + c[0] * w01 + d[0] * w11,
                        a[1] * w00 + b[1] * w10 + c[1] * w01 + d[1] * w11,
                        a[2] * w00 + b[2] * w10 + c[2] * w01 + d[2] * w11,
                        a[3] * w00 + b[3] * w10 + c[3] * w01 + d[3] * w11,
                    ]
                };
                if s[3] <= 0.0 {
                    continue;
                }
                let k = 1.0 - s[3] * opacity;
                let p = &mut self.px[ty as usize * self.w + tx as usize];
                p[0] = s[0] * opacity + p[0] * k;
                p[1] = s[1] * opacity + p[1] * k;
                p[2] = s[2] * opacity + p[2] * k;
                p[3] = s[3] * opacity + p[3] * k;
            }
        }
    }

    /// Draw an image frame scaled into (x, y, w, h).
    pub fn image(&mut self, f: &Frame, x: f32, y: f32, w: f32, h: f32, opacity: f32) {
        if f.w == 0 || f.h == 0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let (x0, y0, x1, y1) = self.bounds(x, y, x + w, y + h);
        let (fw, fh) = (f.w as usize, f.h as usize);
        let sx = f.w as f32 / w;
        let sy = f.h as f32 / h;
        // Shrinking a lot: average a few source pixels per target pixel.
        let taps = (sx.max(sy).ceil() as usize).clamp(1, 4);
        for ty in y0..y1 {
            for tx in x0..x1 {
                let mut acc = [0.0f32; 4];
                for j in 0..taps {
                    for i in 0..taps {
                        let u = ((tx as f32 + (i as f32 + 0.5) / taps as f32 - x) * sx - 0.5)
                            .clamp(0.0, (fw - 1) as f32);
                        let v = ((ty as f32 + (j as f32 + 0.5) / taps as f32 - y) * sy - 0.5)
                            .clamp(0.0, (fh - 1) as f32);
                        let (u0, v0) = (u.floor() as usize, v.floor() as usize);
                        let (u1, v1) = ((u0 + 1).min(fw - 1), (v0 + 1).min(fh - 1));
                        let (du, dv) = (u - u0 as f32, v - v0 as f32);
                        for (px, py, wt) in [
                            (u0, v0, (1.0 - du) * (1.0 - dv)),
                            (u1, v0, du * (1.0 - dv)),
                            (u0, v1, (1.0 - du) * dv),
                            (u1, v1, du * dv),
                        ] {
                            let o = (py * fw + px) * 4;
                            let a = f.rgba[o + 3] as f32 / 255.0 * wt;
                            acc[0] += f.rgba[o] as f32 / 255.0 * a;
                            acc[1] += f.rgba[o + 1] as f32 / 255.0 * a;
                            acc[2] += f.rgba[o + 2] as f32 / 255.0 * a;
                            acc[3] += a;
                        }
                    }
                }
                let n = (taps * taps) as f32;
                // Edge pixels: only the covered part.
                let cov = ((tx as f32 + 1.0).min(x + w) - (tx as f32).max(x)).clamp(0.0, 1.0)
                    * ((ty as f32 + 1.0).min(y + h) - (ty as f32).max(y)).clamp(0.0, 1.0)
                    * opacity
                    / n;
                let s = [acc[0] * cov, acc[1] * cov, acc[2] * cov, acc[3] * cov];
                if s[3] <= 0.0 {
                    continue;
                }
                let k = 1.0 - s[3];
                let p = &mut self.px[ty * self.w + tx];
                p[0] = s[0] + p[0] * k;
                p[1] = s[1] + p[1] * k;
                p[2] = s[2] + p[2] * k;
                p[3] = s[3] + p[3] * k;
            }
        }
    }

    /// Fade rows out towards `clear_y` from `solid_y` (either way round).
    pub fn fade_rows(&mut self, solid_y: f32, clear_y: f32) {
        if (solid_y - clear_y).abs() < 1.0 {
            return;
        }
        for y in 0..self.h {
            let t = ((y as f32 + 0.5 - clear_y) / (solid_y - clear_y)).clamp(0.0, 1.0);
            if t >= 1.0 {
                continue;
            }
            let k = t * t * (3.0 - 2.0 * t);
            for p in &mut self.px[y * self.w..(y + 1) * self.w] {
                p.iter_mut().for_each(|v| *v *= k);
            }
        }
    }

    /// Same for columns.
    pub fn fade_cols(&mut self, solid_x: f32, clear_x: f32) {
        if (solid_x - clear_x).abs() < 1.0 {
            return;
        }
        for x in 0..self.w {
            let t = ((x as f32 + 0.5 - clear_x) / (solid_x - clear_x)).clamp(0.0, 1.0);
            if t >= 1.0 {
                continue;
            }
            let k = t * t * (3.0 - 2.0 * t);
            for y in 0..self.h {
                self.px[y * self.w + x].iter_mut().for_each(|v| *v *= k);
            }
        }
    }

    /// Premultiplied BGRA bytes (what the compositor takes from
    /// transparent sources).
    pub fn to_bgra_premultiplied(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.px.len() * 4);
        let q = |c: f32| (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        for p in &self.px {
            out.extend_from_slice(&[q(p[2]), q(p[1]), q(p[0]), q(p[3])]);
        }
        out
    }

    /// The image seen tilted: `rot_x` leans it back (+) / forward (−),
    /// `rot_y` turns it left / right (degrees). Kept inside the same size.
    pub fn perspective(&self, rot_x: f32, rot_y: f32) -> Img {
        let (w, h) = (self.w as f32, self.h as f32);
        let (ax, ay) = (rot_x.to_radians(), rot_y.to_radians());
        let f = 1.8 * w.max(h);
        let project = |x: f32, y: f32| {
            let (px, py) = (x - w / 2.0, y - h / 2.0);
            // Around Y, then X.
            let (x1, z1) = (px * ay.cos(), -px * ay.sin());
            let (y2, z2) = (py * ax.cos() - z1 * ax.sin(), py * ax.sin() + z1 * ax.cos());
            let s = f / (f + z2);
            (x1 * s, y2 * s)
        };
        let src = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)];
        let mut dst: Vec<(f32, f32)> = src.iter().map(|&(x, y)| project(x, y)).collect();
        let (minx, maxx) = dst
            .iter()
            .fold((f32::MAX, f32::MIN), |a, p| (a.0.min(p.0), a.1.max(p.0)));
        let (miny, maxy) = dst
            .iter()
            .fold((f32::MAX, f32::MIN), |a, p| (a.0.min(p.1), a.1.max(p.1)));
        let k = (w / (maxx - minx)).min(h / (maxy - miny)).min(1.0);
        let (cx, cy) = ((minx + maxx) / 2.0, (miny + maxy) / 2.0);
        for p in &mut dst {
            *p = ((p.0 - cx) * k + w / 2.0, (p.1 - cy) * k + h / 2.0);
        }
        let mut out = Img::new(self.w, self.h);
        // Target → source.
        let Some(m) = homography(&dst, &src) else {
            return self.clone();
        };
        let sw = self.w as i64;
        let sh = self.h as i64;
        let get = |x: i64, y: i64| -> [f32; 4] {
            if x < 0 || y < 0 || x >= sw || y >= sh {
                [0.0; 4]
            } else {
                self.px[(y * sw + x) as usize]
            }
        };
        for ty in 0..self.h {
            for tx in 0..self.w {
                let (qx, qy) = (tx as f32 + 0.5, ty as f32 + 0.5);
                let d = m[6] * qx + m[7] * qy + 1.0;
                if d.abs() < 1e-6 {
                    continue;
                }
                let u = (m[0] * qx + m[1] * qy + m[2]) / d - 0.5;
                let v = (m[3] * qx + m[4] * qy + m[5]) / d - 0.5;
                if u < -1.0 || v < -1.0 || u > w || v > h {
                    continue;
                }
                let (u0, v0) = (u.floor(), v.floor());
                let (du, dv) = (u - u0, v - v0);
                let (u0, v0) = (u0 as i64, v0 as i64);
                let a = get(u0, v0);
                let b = get(u0 + 1, v0);
                let c = get(u0, v0 + 1);
                let e = get(u0 + 1, v0 + 1);
                let mut s = [0.0; 4];
                for i in 0..4 {
                    s[i] = (a[i] * (1.0 - du) + b[i] * du) * (1.0 - dv)
                        + (c[i] * (1.0 - du) + e[i] * du) * dv;
                }
                out.px[ty * self.w + tx] = s;
            }
        }
        out
    }
}

/// The projective map taking `from[i]` to `to[i]` (8 numbers; the 9th is 1).
#[allow(clippy::needless_range_loop)]
fn homography(from: &[(f32, f32)], to: &[(f32, f32)]) -> Option<[f32; 8]> {
    let mut a = [[0.0f64; 9]; 8];
    for i in 0..4 {
        let (x, y) = (from[i].0 as f64, from[i].1 as f64);
        let (u, v) = (to[i].0 as f64, to[i].1 as f64);
        a[2 * i] = [x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y, u];
        a[2 * i + 1] = [0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y, v];
    }
    for c in 0..8 {
        let p = (c..8).max_by(|&i, &j| a[i][c].abs().total_cmp(&a[j][c].abs()))?;
        if a[p][c].abs() < 1e-9 {
            return None;
        }
        a.swap(c, p);
        for r in 0..8 {
            if r != c {
                let f = a[r][c] / a[c][c];
                for k in c..9 {
                    a[r][k] -= f * a[c][k];
                }
            }
        }
    }
    let mut out = [0.0f32; 8];
    for i in 0..8 {
        out[i] = (a[i][8] / a[i][i]) as f32;
    }
    Some(out)
}

// ---- Text --------------------------------------------------------------------

/// The fonts a source writes with.
pub struct Fonts {
    regular: FontArc,
    bold: FontArc,
    fallback: Arc<Vec<FontArc>>,
}

fn load_font(path: &str) -> Option<FontArc> {
    let data = std::fs::read(path).ok()?;
    if path.to_lowercase().ends_with(".ttc") {
        return ab_glyph::FontVec::try_from_vec_and_index(data, 0)
            .ok()
            .map(FontArc::new);
    }
    FontArc::try_from_vec(data).ok()
}

fn windows_font(file: &str) -> Option<FontArc> {
    let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    load_font(&format!("{dir}\\Fonts\\{file}")).or_else(|| {
        // Fonts installed for this user only.
        let local = std::env::var("LOCALAPPDATA").ok()?;
        load_font(&format!("{local}\\Microsoft\\Windows\\Fonts\\{file}"))
    })
}

/// Fonts for what the chosen one lacks: symbols, CJK, Korean, Indic…
fn fallback() -> Arc<Vec<FontArc>> {
    static FB: OnceLock<Arc<Vec<FontArc>>> = OnceLock::new();
    FB.get_or_init(|| {
        let mut v: Vec<FontArc> = [
            "segoeui.ttf",
            "seguisym.ttf",
            "msyh.ttc",
            "YuGothM.ttc",
            "malgun.ttf",
            "Nirmala.ttc",
            "ebrima.ttf",
            "seguihis.ttf",
        ]
        .iter()
        .filter_map(|f| windows_font(f))
        .collect();
        // egui's own fonts as a last resort.
        let defs = egui::FontDefinitions::default();
        for d in defs.font_data.values() {
            if let Ok(f) = FontArc::try_from_vec(d.font.to_vec()) {
                v.push(f);
            }
        }
        Arc::new(v)
    })
    .clone()
}

/// Font choices: (shown name, regular file, bold file).
pub const FONTS: &[(&str, &str, &str)] = &[
    ("Segoe UI", "segoeui.ttf", "seguisb.ttf"),
    ("Bahnschrift", "bahnschrift.ttf", "bahnschrift.ttf"),
    ("Arial", "arial.ttf", "arialbd.ttf"),
    ("Verdana", "verdana.ttf", "verdanab.ttf"),
    ("Tahoma", "tahoma.ttf", "tahomabd.ttf"),
    ("Trebuchet MS", "trebuc.ttf", "trebucbd.ttf"),
    ("Georgia", "georgia.ttf", "georgiab.ttf"),
    ("Comic Sans MS", "comic.ttf", "comicbd.ttf"),
    ("Consolas", "consola.ttf", "consolab.ttf"),
    ("Candara", "Candara.ttf", "Candarab.ttf"),
    ("Corbel", "corbel.ttf", "corbelb.ttf"),
    ("Franklin Gothic", "framd.ttf", "framd.ttf"),
    ("Impact", "impact.ttf", "impact.ttf"),
    ("Chakra Petch (OBS Next)", "", ""),
];

impl Fonts {
    /// `name` from `FONTS`, or a font file's path.
    pub fn load(name: &str) -> Option<Fonts> {
        let fallback = fallback();
        let (regular, bold) = if name == "Chakra Petch (OBS Next)" {
            (
                FontArc::try_from_slice(include_bytes!("../../assets/fonts/ChakraPetch-SemiBold.ttf"))
                    .ok()?,
                FontArc::try_from_slice(include_bytes!("../../assets/fonts/ChakraPetch-Bold.ttf"))
                    .ok()?,
            )
        } else if let Some((_, r, b)) = FONTS.iter().find(|f| f.0 == name) {
            let r = windows_font(r);
            let b = windows_font(b).or_else(|| r.clone());
            (r?, b?)
        } else if !name.is_empty() {
            let f = load_font(name)?;
            (f.clone(), f)
        } else {
            return None;
        };
        Some(Fonts {
            regular,
            bold,
            fallback,
        })
    }

    /// Segoe UI, or anything that loads.
    pub fn default_fonts() -> Option<Fonts> {
        Self::load("Segoe UI").or_else(|| {
            let fb = fallback();
            let f = fb.first()?.clone();
            Some(Fonts {
                regular: f.clone(),
                bold: f,
                fallback: fb,
            })
        })
    }

    fn face(&self, ch: char, bold: bool) -> &FontArc {
        let main = if bold { &self.bold } else { &self.regular };
        if main.glyph_id(ch).0 != 0 || ch.is_whitespace() {
            return main;
        }
        self.fallback
            .iter()
            .find(|f| f.glyph_id(ch).0 != 0)
            .unwrap_or(main)
    }

    /// The scale that makes `size` the font's em (like CSS sizes).
    fn scale(f: &FontArc, size: f32) -> PxScale {
        let em = f.units_per_em().unwrap_or(1000.0);
        PxScale::from(size * f.height_unscaled() / em)
    }

    /// (ascent, descent as a positive number) at `size`.
    pub fn metrics(&self, size: f32, bold: bool) -> (f32, f32) {
        let f = if bold { &self.bold } else { &self.regular };
        let s = f.as_scaled(Self::scale(f, size));
        (s.ascent(), -s.descent())
    }

    pub fn width(&self, text: &str, size: f32, bold: bool) -> f32 {
        text.chars()
            .filter(|c| !c.is_control())
            .map(|ch| {
                let f = self.face(ch, bold);
                f.as_scaled(Self::scale(f, size)).h_advance(f.glyph_id(ch))
            })
            .sum()
    }

    /// Write `text` into `m` from (x, baseline); returns the end x.
    pub fn draw(&self, m: &mut Mask, text: &str, x: f32, baseline: f32, size: f32, bold: bool) -> f32 {
        let mut x = x;
        for ch in text.chars().filter(|c| !c.is_control()) {
            let f = self.face(ch, bold);
            let scale = Self::scale(f, size);
            let id = f.glyph_id(ch);
            let g = id.with_scale_and_position(scale, ab_glyph::point(x, baseline));
            x += f.as_scaled(scale).h_advance(id);
            let Some(o) = f.outline_glyph(g) else {
                continue;
            };
            let b = o.px_bounds();
            let (ox, oy) = (b.min.x as i32, b.min.y as i32);
            o.draw(|gx, gy, v| m.add(ox + gx as i32, oy + gy as i32, v));
        }
        x
    }

    /// The longest start of `text` (ending in "…") that fits `max_w`.
    pub fn fit(&self, text: &str, size: f32, bold: bool, max_w: f32) -> String {
        if self.width(text, size, bold) <= max_w {
            return text.to_string();
        }
        let mut s: String = text.to_string();
        while !s.is_empty() {
            s.pop();
            let t = format!("{}…", s.trim_end());
            if self.width(&t, size, bold) <= max_w {
                return t;
            }
        }
        "…".into()
    }
}

// ---- Icons (SVG path data, stroked) ------------------------------------------

/// Polylines of an SVG path (M L H V C S Q A Z, absolute or relative).
pub fn parse_path(d: &str) -> Vec<Vec<(f32, f32)>> {
    let mut toks: Vec<Result<char, f32>> = Vec::new();
    let b = d.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i] as char;
        if c.is_ascii_alphabetic() {
            toks.push(Ok(c));
            i += 1;
        } else if c == '-' || c == '.' || c.is_ascii_digit() {
            let s = i;
            let mut dot = c == '.';
            i += 1;
            while i < b.len() {
                let c = b[i] as char;
                if c.is_ascii_digit() {
                    i += 1;
                } else if c == '.' && !dot {
                    dot = true;
                    i += 1;
                } else if (c == 'e' || c == 'E') && i + 1 < b.len() {
                    i += 1;
                    if b[i] == b'-' || b[i] == b'+' {
                        i += 1;
                    }
                } else {
                    break;
                }
            }
            if let Ok(v) = d[s..i].parse::<f32>() {
                toks.push(Err(v));
            }
        } else {
            i += 1;
        }
    }
    let mut out: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut cur: Vec<(f32, f32)> = Vec::new();
    let (mut x, mut y) = (0.0f32, 0.0f32);
    let (mut sx, mut sy) = (0.0, 0.0);
    let mut last_ctrl: Option<(f32, f32)> = None;
    let mut cmd = 'M';
    let mut k = 0;
    let num = |k: &mut usize| -> Option<f32> {
        match toks.get(*k) {
            Some(Err(v)) => {
                *k += 1;
                Some(*v)
            }
            _ => None,
        }
    };
    while k < toks.len() {
        if let Ok(c) = toks[k] {
            cmd = c;
            k += 1;
            if c == 'Z' || c == 'z' {
                if !cur.is_empty() {
                    cur.push((sx, sy));
                    out.push(std::mem::take(&mut cur));
                }
                x = sx;
                y = sy;
                continue;
            }
        }
        let rel = cmd.is_ascii_lowercase();
        let (bx, by) = if rel { (x, y) } else { (0.0, 0.0) };
        match cmd.to_ascii_uppercase() {
            'M' => {
                let (Some(a), Some(b)) = (num(&mut k), num(&mut k)) else { break };
                if cur.len() > 1 {
                    out.push(std::mem::take(&mut cur));
                }
                cur.clear();
                x = bx + a;
                y = by + b;
                sx = x;
                sy = y;
                cur.push((x, y));
                cmd = if rel { 'l' } else { 'L' };
                last_ctrl = None;
            }
            'L' => {
                let (Some(a), Some(b)) = (num(&mut k), num(&mut k)) else { break };
                x = bx + a;
                y = by + b;
                cur.push((x, y));
                last_ctrl = None;
            }
            'H' => {
                let Some(a) = num(&mut k) else { break };
                x = if rel { x + a } else { a };
                cur.push((x, y));
                last_ctrl = None;
            }
            'V' => {
                let Some(a) = num(&mut k) else { break };
                y = if rel { y + a } else { a };
                cur.push((x, y));
                last_ctrl = None;
            }
            'C' | 'S' => {
                let (c1, c2, e) = if cmd.eq_ignore_ascii_case(&'C') {
                    let v: Vec<f32> = (0..6).filter_map(|_| num(&mut k)).collect();
                    if v.len() < 6 {
                        break;
                    }
                    ((bx + v[0], by + v[1]), (bx + v[2], by + v[3]), (bx + v[4], by + v[5]))
                } else {
                    let v: Vec<f32> = (0..4).filter_map(|_| num(&mut k)).collect();
                    if v.len() < 4 {
                        break;
                    }
                    let c1 = last_ctrl.map_or((x, y), |(cx, cy)| (2.0 * x - cx, 2.0 * y - cy));
                    (c1, (bx + v[0], by + v[1]), (bx + v[2], by + v[3]))
                };
                for s in 1..=12 {
                    let t = s as f32 / 12.0;
                    let u = 1.0 - t;
                    cur.push((
                        u * u * u * x + 3.0 * u * u * t * c1.0 + 3.0 * u * t * t * c2.0 + t * t * t * e.0,
                        u * u * u * y + 3.0 * u * u * t * c1.1 + 3.0 * u * t * t * c2.1 + t * t * t * e.1,
                    ));
                }
                last_ctrl = Some(c2);
                x = e.0;
                y = e.1;
            }
            'Q' => {
                let v: Vec<f32> = (0..4).filter_map(|_| num(&mut k)).collect();
                if v.len() < 4 {
                    break;
                }
                let (c, e) = ((bx + v[0], by + v[1]), (bx + v[2], by + v[3]));
                for s in 1..=10 {
                    let t = s as f32 / 10.0;
                    let u = 1.0 - t;
                    cur.push((
                        u * u * x + 2.0 * u * t * c.0 + t * t * e.0,
                        u * u * y + 2.0 * u * t * c.1 + t * t * e.1,
                    ));
                }
                x = e.0;
                y = e.1;
                last_ctrl = None;
            }
            'A' => {
                let v: Vec<f32> = (0..7).filter_map(|_| num(&mut k)).collect();
                if v.len() < 7 {
                    break;
                }
                let (ex, ey) = (bx + v[5], by + v[6]);
                arc(&mut cur, (x, y), v[0], v[1], v[2], v[3] != 0.0, v[4] != 0.0, (ex, ey));
                x = ex;
                y = ey;
                last_ctrl = None;
            }
            _ => {
                k += 1;
            }
        }
    }
    if cur.len() > 1 {
        out.push(cur);
    }
    out
}

/// An SVG elliptical arc as points (endpoint parameterization).
#[allow(clippy::too_many_arguments)]
fn arc(
    out: &mut Vec<(f32, f32)>,
    (x1, y1): (f32, f32),
    rx: f32,
    ry: f32,
    rot: f32,
    large: bool,
    sweep: bool,
    (x2, y2): (f32, f32),
) {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx < 1e-6 || ry < 1e-6 {
        out.push((x2, y2));
        return;
    }
    let phi = rot.to_radians();
    let (c, s) = (phi.cos(), phi.sin());
    let dx = (x1 - x2) / 2.0;
    let dy = (y1 - y2) / 2.0;
    let x1p = c * dx + s * dy;
    let y1p = -s * dx + c * dy;
    let lam = x1p * x1p / (rx * rx) + y1p * y1p / (ry * ry);
    if lam > 1.0 {
        rx *= lam.sqrt();
        ry *= lam.sqrt();
    }
    let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let mut co = (num / den).max(0.0).sqrt();
    if large == sweep {
        co = -co;
    }
    let cxp = co * rx * y1p / ry;
    let cyp = -co * ry * x1p / rx;
    let cx = c * cxp - s * cyp + (x1 + x2) / 2.0;
    let cy = s * cxp + c * cyp + (y1 + y2) / 2.0;
    let ang = |ux: f32, uy: f32, vx: f32, vy: f32| {
        let a = (ux * vx + uy * vy) / ((ux * ux + uy * uy).sqrt() * (vx * vx + vy * vy).sqrt());
        let a = a.clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 {
            -a
        } else {
            a
        }
    };
    let t1 = ang(1.0, 0.0, (x1p - cxp) / rx, (y1p - cyp) / ry);
    let mut dt = ang(
        (x1p - cxp) / rx,
        (y1p - cyp) / ry,
        (-x1p - cxp) / rx,
        (-y1p - cyp) / ry,
    );
    if !sweep && dt > 0.0 {
        dt -= std::f32::consts::TAU;
    } else if sweep && dt < 0.0 {
        dt += std::f32::consts::TAU;
    }
    let n = ((dt.abs() / std::f32::consts::TAU) * 32.0).ceil().max(2.0) as usize;
    for i in 1..=n {
        let t = t1 + dt * i as f32 / n as f32;
        let (px, py) = (rx * t.cos(), ry * t.sin());
        out.push((c * px - s * py + cx, s * px + c * py + cy));
    }
}

/// Stroke polylines (in a 24-unit box) into `m`, `size` pixels square at
/// (ox, oy), lines `width` pixels wide with round ends.
pub fn stroke(m: &mut Mask, paths: &[Vec<(f32, f32)>], ox: f32, oy: f32, size: f32, width: f32) {
    let k = size / 24.0;
    let segs: Vec<((f32, f32), (f32, f32))> = paths
        .iter()
        .flat_map(|p| {
            let p: Vec<(f32, f32)> = p.iter().map(|&(x, y)| (ox + x * k, oy + y * k)).collect();
            let mut v: Vec<((f32, f32), (f32, f32))> =
                p.windows(2).map(|w| (w[0], w[1])).collect();
            if p.len() == 1 {
                v.push((p[0], p[0]));
            }
            v
        })
        .collect();
    if segs.is_empty() {
        return;
    }
    let hw = width / 2.0;
    let pad = hw + 1.5;
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for (a, b) in &segs {
        x0 = x0.min(a.0).min(b.0);
        y0 = y0.min(a.1).min(b.1);
        x1 = x1.max(a.0).max(b.0);
        y1 = y1.max(a.1).max(b.1);
    }
    let (ix0, iy0) = ((x0 - pad).floor().max(0.0) as usize, (y0 - pad).floor().max(0.0) as usize);
    let (ix1, iy1) = (
        ((x1 + pad).ceil().max(0.0) as usize).min(m.w),
        ((y1 + pad).ceil().max(0.0) as usize).min(m.h),
    );
    for py in iy0..iy1 {
        for px in ix0..ix1 {
            let (x, y) = (px as f32 + 0.5, py as f32 + 0.5);
            let mut best = f32::MAX;
            for (a, b) in &segs {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let l2 = dx * dx + dy * dy;
                let t = if l2 > 0.0 {
                    (((x - a.0) * dx + (y - a.1) * dy) / l2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (qx, qy) = (a.0 + t * dx - x, a.1 + t * dy - y);
                best = best.min(qx * qx + qy * qy);
            }
            let cov = (hw - best.sqrt() + 0.5).clamp(0.0, 1.0);
            if cov > 0.0 {
                let p = &mut m.a[py * m.w + px];
                *p = p.max(cov);
            }
        }
    }
}
