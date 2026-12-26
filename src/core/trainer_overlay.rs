//! The aim trainer's overlay design for the Input Overlay source ("Aim
//! Trainer" style): the controller and keyboard & mouse overlays from
//! overlays/ (overlay.html, overlaykbm.html), drawn natively. The drawing
//! code is ported almost line for line onto a small canvas-like rasterizer
//! (paths with arcTo / bezier curves, nonzero fill, strokes, clips, text), so
//! it looks the same as the web pages; the input comes from `global_input`
//! like the other style, so it works while a game is focused.

use super::capture::CapturedFrame;
use super::global_input::{self, std_pad, Snapshot};
use super::input_overlay::{InputOverlayConfig, KeyboardPreset};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use std::time::Instant;

type Rgba = [u8; 4];

fn hex(s: &str) -> Rgba {
    let s = s.trim_start_matches('#');
    let v = u32::from_str_radix(s, 16).unwrap_or(0);
    [(v >> 16) as u8, (v >> 8) as u8, v as u8, 255]
}

// ---- A tiny canvas ---------------------------------------------------------

#[derive(Default, Clone)]
struct Path {
    subs: Vec<(Vec<(f32, f32)>, bool)>,
}

impl Path {
    fn cur(&mut self) -> &mut Vec<(f32, f32)> {
        if self.subs.is_empty() {
            self.subs.push((Vec::new(), false));
        }
        &mut self.subs.last_mut().unwrap().0
    }

    fn last(&self) -> Option<(f32, f32)> {
        self.subs.last().and_then(|(p, _)| p.last().copied())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq)]
enum Baseline {
    Middle,
    Top,
}

type BBox = (usize, usize, usize, usize);

/// Coverage over a bounding box.
#[derive(Clone)]
struct Mask {
    bb: BBox,
    cov: Vec<f32>,
}

impl Mask {
    fn at(&self, x: usize, y: usize) -> f32 {
        let (x0, y0, x1, y1) = self.bb;
        if x < x0 || x >= x1 || y < y0 || y >= y1 {
            0.0
        } else {
            self.cov[(y - y0) * (x1 - x0) + (x - x0)]
        }
    }
}

/// Canvas units are scaled by `k` into pixels.
struct Ctx<'f> {
    w: usize,
    h: usize,
    /// Premultiplied RGBA.
    px: Vec<[f32; 4]>,
    k: f32,
    path: Path,
    alpha: f32,
    /// Clip mask over its bounding box (outside: clipped away).
    clip: Option<Mask>,
    saved: Vec<(Option<Mask>, f32)>,
    font: Option<&'f Font>,
}

impl<'f> Ctx<'f> {
    fn new(w: usize, h: usize, k: f32, font: Option<&'f Font>) -> Self {
        Self::new_from(w, h, k, font, &[])
    }

    /// Starting from a cached image (`px` empty or the wrong size: clear).
    fn new_from(w: usize, h: usize, k: f32, font: Option<&'f Font>, px: &[[f32; 4]]) -> Self {
        Self {
            w,
            h,
            px: if px.len() == w * h {
                px.to_vec()
            } else {
                vec![[0.0; 4]; w * h]
            },
            k,
            path: Path::default(),
            alpha: 1.0,
            clip: None,
            saved: Vec::new(),
            font,
        }
    }

    // Path building (canvas units).
    fn begin(&mut self) {
        self.path = Path::default();
    }

    fn move_to(&mut self, x: f32, y: f32) {
        let k = self.k;
        self.path.subs.push((vec![(x * k, y * k)], false));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let k = self.k;
        self.path.cur().push((x * k, y * k));
    }

    fn close(&mut self) {
        if let Some(s) = self.path.subs.last_mut() {
            s.1 = true;
            let start = s.0.first().copied();
            if let Some(p) = start {
                self.path.subs.push((vec![p], false));
            }
        }
    }

    /// Segments for a curve of this pixel length.
    fn steps(len_px: f32) -> usize {
        ((len_px / 3.0).ceil() as usize).clamp(4, 64)
    }

    fn arc(&mut self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) {
        let k = self.k;
        let sweep = (a1 - a0).min(std::f32::consts::TAU);
        let n = Self::steps(r * k * sweep.abs());
        let first = (cx + r * a0.cos(), cy + r * a0.sin());
        if self.path.last().is_some() {
            self.line_to(first.0, first.1);
        } else {
            self.move_to(first.0, first.1);
        }
        for i in 1..=n {
            let a = a0 + sweep * i as f32 / n as f32;
            self.line_to(cx + r * a.cos(), cy + r * a.sin());
        }
    }

    /// Full circle as its own closed subpath (canvas: beginPath + arc).
    fn circle(&mut self, cx: f32, cy: f32, r: f32) {
        self.move_to(cx + r, cy);
        let k = self.k;
        let n = Self::steps(r * k * std::f32::consts::TAU);
        for i in 1..=n {
            let a = std::f32::consts::TAU * i as f32 / n as f32;
            self.line_to(cx + r * a.cos(), cy + r * a.sin());
        }
        self.close();
    }

    fn arc_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, r: f32) {
        let k = self.k;
        let Some((px, py)) = self.path.last() else {
            self.move_to(x1, y1);
            return;
        };
        let (x0, y0) = (px / k, py / k);
        let (v1x, v1y) = (x0 - x1, y0 - y1);
        let (v2x, v2y) = (x2 - x1, y2 - y1);
        let l1 = (v1x * v1x + v1y * v1y).sqrt();
        let l2 = (v2x * v2x + v2y * v2y).sqrt();
        if r <= 0.0 || l1 < 1e-6 || l2 < 1e-6 {
            self.line_to(x1, y1);
            return;
        }
        let (u1x, u1y) = (v1x / l1, v1y / l1);
        let (u2x, u2y) = (v2x / l2, v2y / l2);
        let cos = (u1x * u2x + u1y * u2y).clamp(-1.0, 1.0);
        let angle = cos.acos();
        if angle < 1e-4 || (std::f32::consts::PI - angle) < 1e-4 {
            self.line_to(x1, y1);
            return;
        }
        let dist = r / (angle / 2.0).tan();
        let (t1x, t1y) = (x1 + u1x * dist, y1 + u1y * dist);
        let (t2x, t2y) = (x1 + u2x * dist, y1 + u2y * dist);
        let (bx, by) = (u1x + u2x, u1y + u2y);
        let bl = (bx * bx + by * by).sqrt().max(1e-6);
        let cd = r / (angle / 2.0).sin();
        let (cx, cy) = (x1 + bx / bl * cd, y1 + by / bl * cd);
        let a0 = (t1y - cy).atan2(t1x - cx);
        let a1 = (t2y - cy).atan2(t2x - cx);
        let mut d = a1 - a0;
        while d > std::f32::consts::PI {
            d -= std::f32::consts::TAU;
        }
        while d < -std::f32::consts::PI {
            d += std::f32::consts::TAU;
        }
        self.line_to(t1x, t1y);
        let n = Self::steps(r * k * d.abs());
        for i in 1..=n {
            let a = a0 + d * i as f32 / n as f32;
            self.line_to(cx + r * a.cos(), cy + r * a.sin());
        }
    }

    fn bezier_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) {
        let k = self.k;
        let (x0, y0) = self
            .path
            .last()
            .map(|(a, b)| (a / k, b / k))
            .unwrap_or((x, y));
        let len =
            ((c1x - x0).hypot(c1y - y0) + (c2x - c1x).hypot(c2y - c1y) + (x - c2x).hypot(y - c2y))
                * k;
        let n = Self::steps(len);
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let mt = 1.0 - t;
            let px = mt * mt * mt * x0
                + 3.0 * mt * mt * t * c1x
                + 3.0 * mt * t * t * c2x
                + t * t * t * x;
            let py = mt * mt * mt * y0
                + 3.0 * mt * mt * t * c1y
                + 3.0 * mt * t * t * c2y
                + t * t * t * y;
            self.line_to(px, py);
        }
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.move_to(x, y);
        self.line_to(x + w, y);
        self.line_to(x + w, y + h);
        self.line_to(x, y + h);
        self.close();
    }

    /// The pages' `rr`: rounded rectangle (new path).
    fn rr(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32) {
        self.begin();
        self.move_to(x + r, y);
        self.arc_to(x + w, y, x + w, y + h, r);
        self.arc_to(x + w, y + h, x, y + h, r);
        self.arc_to(x, y + h, x, y, r);
        self.arc_to(x, y, x + w, y, r);
        self.close();
    }

    /// The pages' `rrc`: per-corner radii (new path).
    #[allow(clippy::too_many_arguments)]
    fn rrc(&mut self, x: f32, y: f32, w: f32, h: f32, tl: f32, tr: f32, br: f32, bl: f32) {
        self.begin();
        self.move_to(x + tl, y);
        self.line_to(x + w - tr, y);
        self.arc_to(x + w, y, x + w, y + tr, tr);
        self.line_to(x + w, y + h - br);
        self.arc_to(x + w, y + h, x + w - br, y + h, br);
        self.line_to(x + bl, y + h);
        self.arc_to(x, y + h, x, y + h - bl, bl);
        self.line_to(x, y + tl);
        self.arc_to(x, y, x + tl, y, tl);
        self.close();
    }

    fn bbox(&self, pad: f32) -> Option<(usize, usize, usize, usize)> {
        let mut b = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (pts, _) in &self.path.subs {
            for &(x, y) in pts {
                b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
            }
        }
        if b.0 > b.2 {
            return None;
        }
        let x0 = (b.0 - pad).floor().max(0.0) as usize;
        let y0 = (b.1 - pad).floor().max(0.0) as usize;
        let x1 = ((b.2 + pad).ceil().max(0.0) as usize).min(self.w);
        let y1 = ((b.3 + pad).ceil().max(0.0) as usize).min(self.h);
        (x0 < x1 && y0 < y1).then_some((x0, y0, x1, y1))
    }

    /// Nonzero fill coverage of the current path over its bounding box.
    fn fill_coverage(&self) -> Option<((usize, usize, usize, usize), Vec<f32>)> {
        let bb = self.bbox(1.0)?;
        let (x0, y0, x1, y1) = bb;
        let bw = x1 - x0;
        let mut cov = vec![0.0f32; bw * (y1 - y0)];
        // Edges (each subpath closed implicitly).
        let mut edges: Vec<(f32, f32, f32, f32)> = Vec::new();
        for (pts, _) in &self.path.subs {
            if pts.len() < 2 {
                continue;
            }
            for i in 0..pts.len() {
                let a = pts[i];
                let b = pts[(i + 1) % pts.len()];
                if a.1 != b.1 {
                    edges.push((a.0, a.1, b.0, b.1));
                }
            }
        }
        const SUB: usize = 4;
        let mut xs: Vec<(f32, i32)> = Vec::new();
        for row in y0..y1 {
            for s in 0..SUB {
                let y = row as f32 + (s as f32 + 0.5) / SUB as f32;
                xs.clear();
                for &(ax, ay, bx, by) in &edges {
                    let (lo, hi, dir) = if ay < by { (ay, by, 1) } else { (by, ay, -1) };
                    if y < lo || y >= hi {
                        continue;
                    }
                    let t = (y - ay) / (by - ay);
                    xs.push((ax + (bx - ax) * t, dir));
                }
                if xs.len() < 2 {
                    continue;
                }
                xs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                let mut wind = 0;
                let line = &mut cov[(row - y0) * bw..(row - y0 + 1) * bw];
                for i in 0..xs.len() - 1 {
                    wind += xs[i].1;
                    if wind == 0 {
                        continue;
                    }
                    let (xa, xb) = (xs[i].0.max(x0 as f32), xs[i + 1].0.min(x1 as f32));
                    if xb <= xa {
                        continue;
                    }
                    let (pa, pb) = (xa.floor() as usize, (xb.ceil() as usize).min(x1));
                    for p in pa..pb {
                        let o = (xb.min(p as f32 + 1.0) - xa.max(p as f32)).max(0.0);
                        if p >= x0 && p < x1 {
                            line[p - x0] += o / SUB as f32;
                        }
                    }
                }
            }
        }
        Some((bb, cov))
    }

    /// Stroke coverage (round joins / caps) of the current path.
    fn stroke_coverage(&self, width_px: f32) -> Option<((usize, usize, usize, usize), Vec<f32>)> {
        let hw = width_px / 2.0;
        let bb = self.bbox(hw + 1.0)?;
        let (x0, y0, x1, y1) = bb;
        let bw = x1 - x0;
        let mut cov = vec![0.0f32; bw * (y1 - y0)];
        for (pts, closed) in &self.path.subs {
            let n = pts.len();
            let segs = if *closed { n } else { n.saturating_sub(1) };
            for i in 0..segs {
                let a = pts[i];
                let b = pts[(i + 1) % n];
                let sx0 = ((a.0.min(b.0) - hw - 1.0).floor().max(x0 as f32)) as usize;
                let sy0 = ((a.1.min(b.1) - hw - 1.0).floor().max(y0 as f32)) as usize;
                let sx1 = ((a.0.max(b.0) + hw + 1.0).ceil() as usize).min(x1);
                let sy1 = ((a.1.max(b.1) + hw + 1.0).ceil() as usize).min(y1);
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let len2 = (dx * dx + dy * dy).max(1e-9);
                for py in sy0..sy1 {
                    for px in sx0..sx1 {
                        let (cx, cy) = (px as f32 + 0.5, py as f32 + 0.5);
                        let t = (((cx - a.0) * dx + (cy - a.1) * dy) / len2).clamp(0.0, 1.0);
                        let d = ((cx - a.0 - dx * t).powi(2) + (cy - a.1 - dy * t).powi(2)).sqrt();
                        // Thin lines keep their weight as partial coverage.
                        let c = if hw < 0.5 {
                            (hw * 2.0) * (1.0 - d).clamp(0.0, 1.0)
                        } else {
                            (hw - d + 0.5).clamp(0.0, 1.0)
                        };
                        let slot = &mut cov[(py - y0) * bw + (px - x0)];
                        if c > *slot {
                            *slot = c;
                        }
                    }
                }
            }
        }
        Some((bb, cov))
    }

    fn paint(&mut self, cov: Option<((usize, usize, usize, usize), Vec<f32>)>, color: Rgba) {
        let Some(((x0, y0, x1, y1), cov)) = cov else {
            return;
        };
        let a = color[3] as f32 / 255.0 * self.alpha;
        if a <= 0.0 {
            return;
        }
        let c = [
            color[0] as f32 / 255.0,
            color[1] as f32 / 255.0,
            color[2] as f32 / 255.0,
        ];
        let bw = x1 - x0;
        for y in y0..y1 {
            for x in x0..x1 {
                let mut k = cov[(y - y0) * bw + (x - x0)].min(1.0);
                if k <= 0.0 {
                    continue;
                }
                if let Some(clip) = &self.clip {
                    k *= clip.at(x, y);
                    if k <= 0.0 {
                        continue;
                    }
                }
                let s = a * k;
                let d = &mut self.px[y * self.w + x];
                let inv = 1.0 - s;
                d[0] = c[0] * s + d[0] * inv;
                d[1] = c[1] * s + d[1] * inv;
                d[2] = c[2] * s + d[2] * inv;
                d[3] = s + d[3] * inv;
            }
        }
    }

    fn fill(&mut self, color: Rgba) {
        let cov = self.fill_coverage();
        self.paint(cov, color);
    }

    /// `lw` in canvas units.
    fn stroke(&mut self, color: Rgba, lw: f32) {
        let cov = self.stroke_coverage(lw * self.k);
        self.paint(cov, color);
    }

    fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Rgba) {
        let saved = std::mem::take(&mut self.path);
        self.rect(x, y, w, h);
        self.fill(color);
        self.path = saved;
    }

    fn save(&mut self) {
        self.saved.push((self.clip.clone(), self.alpha));
    }

    fn restore(&mut self) {
        if let Some((clip, alpha)) = self.saved.pop() {
            self.clip = clip;
            self.alpha = alpha;
        }
    }

    /// Intersect the clip with the current path.
    fn clip(&mut self) {
        let mask = match self.fill_coverage() {
            Some((bb, mut cov)) => {
                let (x0, y0, x1, _) = bb;
                let bw = x1 - x0;
                for (i, c) in cov.iter_mut().enumerate() {
                    *c = c.min(1.0);
                    if let Some(old) = &self.clip {
                        *c *= old.at(x0 + i % bw, y0 + i / bw);
                    }
                }
                Mask { bb, cov }
            }
            None => Mask {
                bb: (0, 0, 0, 0),
                cov: Vec::new(),
            },
        };
        self.clip = Some(mask);
    }

    /// Text in bold (the pages use "bold Npx system-ui").
    fn text(
        &mut self,
        s: &str,
        x: f32,
        y: f32,
        px: f32,
        align: Align,
        base: Baseline,
        color: Rgba,
    ) {
        let Some(font) = self.font else { return };
        let k = self.k;
        let size = px * k;
        let w = font.width(s, size);
        let x = x * k;
        let left = match align {
            Align::Left => x,
            Align::Center => x - w / 2.0,
            Align::Right => x - w,
        };
        let (asc, desc) = font.metrics(size);
        let baseline = match base {
            Baseline::Middle => y * k + (asc + desc) / 2.0,
            Baseline::Top => y * k + asc,
        };
        let glyphs = font.raster(s, left, baseline, size);
        for (x0, y0, gw, gh, cov) in glyphs {
            let (x1, y1) = (x0 + gw as i32, y0 + gh as i32);
            let cx0 = x0.max(0) as usize;
            let cy0 = y0.max(0) as usize;
            let cx1 = (x1.max(0) as usize).min(self.w);
            let cy1 = (y1.max(0) as usize).min(self.h);
            if cx0 >= cx1 || cy0 >= cy1 {
                continue;
            }
            let bw = cx1 - cx0;
            let mut c = vec![0.0f32; bw * (cy1 - cy0)];
            for yy in cy0..cy1 {
                for xx in cx0..cx1 {
                    let gx = xx as i32 - x0;
                    let gy = yy as i32 - y0;
                    c[(yy - cy0) * bw + (xx - cx0)] = cov[gy as usize * gw + gx as usize];
                }
            }
            self.paint(Some(((cx0, cy0, cx1, cy1), c)), color);
        }
    }

    fn measure(&self, s: &str, px: f32) -> f32 {
        self.font
            .map(|f| f.width(s, px * self.k) / self.k)
            .unwrap_or(s.len() as f32 * px * 0.6)
    }

    /// Premultiplied BGRA: the compositor takes transparent sources that
    /// way (it un-premultiplies them), so soft edges keep their colour.
    fn to_bgra(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.px.len() * 4];
        for (p, o) in self.px.iter().zip(out.chunks_exact_mut(4)) {
            let a = p[3];
            if a <= 0.0 {
                continue; // transparent (most of the image)
            }
            let a = a.min(1.0);
            o[0] = (p[2].min(a) * 255.0 + 0.5) as u8;
            o[1] = (p[1].min(a) * 255.0 + 0.5) as u8;
            o[2] = (p[0].min(a) * 255.0 + 0.5) as u8;
            o[3] = (a * 255.0 + 0.5) as u8;
        }
        out
    }
}

/// Bold UI font (Segoe UI Bold on Windows, egui's font elsewhere).
pub(crate) struct Font(ab_glyph::FontArc, GlyphCache);

/// Rasterized glyphs by (char, size, quarter-pixel x offset): labels are
/// drawn every frame, outlines only once.
type GlyphCache = std::cell::RefCell<std::collections::HashMap<(char, u32, u8), GlyphMap>>;

fn font(f: ab_glyph::FontArc) -> Font {
    Font(f, Default::default())
}

impl Font {
    pub(crate) fn load() -> Option<Self> {
        #[cfg(windows)]
        {
            let dir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
            for file in ["segoeuib.ttf", "seguisb.ttf", "segoeui.ttf"] {
                if let Some(f) = std::fs::read(format!("{dir}\\Fonts\\{file}"))
                    .ok()
                    .and_then(|b| ab_glyph::FontArc::try_from_vec(b).ok())
                {
                    return Some(font(f));
                }
            }
        }
        let defs = egui::FontDefinitions::default();
        let data = defs.font_data.get("Ubuntu-Light")?;
        ab_glyph::FontArc::try_from_vec(data.font.to_vec())
            .ok()
            .map(font)
    }

    fn width(&self, s: &str, size: f32) -> f32 {
        use ab_glyph::{Font as _, ScaleFont as _};
        let sf = self.0.as_scaled(size);
        s.chars().map(|c| sf.h_advance(self.0.glyph_id(c))).sum()
    }

    fn metrics(&self, size: f32) -> (f32, f32) {
        use ab_glyph::{Font as _, ScaleFont as _};
        let sf = self.0.as_scaled(size);
        (sf.ascent(), sf.descent())
    }

    /// Glyph coverage maps: (x, y, w, h, coverage).
    fn raster(&self, s: &str, x: f32, baseline: f32, size: f32) -> Vec<GlyphMap> {
        use ab_glyph::{Font as _, ScaleFont as _};
        let sf = self.0.as_scaled(size);
        let baseline = baseline.round();
        let mut out = Vec::new();
        let mut pen = x;
        let mut cache = self.1.borrow_mut();
        for ch in s.chars() {
            let id = self.0.glyph_id(ch);
            let whole = pen.floor();
            let quarter = ((pen - whole) * 4.0).round().min(3.0) as u8;
            pen += sf.h_advance(id);
            let key = (ch, size.to_bits(), quarter);
            if !cache.contains_key(&key) {
                // Drawn at the origin (plus the sub-pixel offset), moved below.
                let at = ab_glyph::point(quarter as f32 / 4.0, 0.0);
                let glyph = id.with_scale_and_position(size, at);
                let map = match self.0.outline_glyph(glyph) {
                    Some(o) => {
                        let b = o.px_bounds();
                        let (gw, gh) = (
                            b.width().ceil() as usize + 1,
                            b.height().ceil() as usize + 1,
                        );
                        let mut cov = vec![0.0f32; gw * gh];
                        o.draw(|gx, gy, v| {
                            let i = gy as usize * gw + gx as usize;
                            if i < cov.len() {
                                cov[i] = v;
                            }
                        });
                        (b.min.x.floor() as i32, b.min.y.floor() as i32, gw, gh, cov)
                    }
                    None => (0, 0, 0, 0, Vec::new()),
                };
                if cache.len() > 2048 {
                    cache.clear();
                }
                cache.insert(key, map);
            }
            let (gx, gy, gw, gh, cov) = &cache[&key];
            if *gw == 0 {
                continue;
            }
            out.push((
                gx + whole as i32,
                gy + baseline as i32,
                *gw,
                *gh,
                cov.clone(),
            ));
        }
        out
    }
}

/// A glyph's coverage: x, y, width, height, values.
type GlyphMap = (i32, i32, usize, usize, Vec<f32>);

// ---- Controller (overlay.html) ---------------------------------------------

const OFF: &str = "#262b36";
const EDGE: &str = "#3a4150";
const INK: &str = "#06110f";

struct PadLay {
    dp: (f32, f32),
    face: (f32, f32),
    ls: (f32, f32),
    rs: (f32, f32),
    sel: (f32, f32),
    sta: (f32, f32),
    home: (f32, f32),
    pad: bool,
}

const PS: PadLay = PadLay {
    dp: (62.0, 90.0),
    face: (280.0, 92.0),
    ls: (111.0, 137.0),
    rs: (229.0, 137.0),
    sel: (103.0, 58.0),
    sta: (237.0, 58.0),
    home: (170.0, 141.0),
    pad: true,
};

const XBOX: PadLay = PadLay {
    ls: (88.0, 96.0),
    dp: (128.0, 137.0),
    face: (252.0, 96.0),
    rs: (212.0, 137.0),
    sel: (146.0, 98.0),
    sta: (194.0, 98.0),
    home: (170.0, 66.0),
    pad: false,
};

const PAD_W: f32 = 340.0;
const PAD_H: f32 = 232.0;

/// `ovDraw` from overlay.html.
fn draw_pad(c: &mut Ctx, ps: bool, b: &[f32], a: &[f32], acc: Rgba) {
    let k = c.k;
    let small = k < 0.55;
    let lw = |w: f32| w.max(1.1 / k);
    let v = |i: usize| b.get(i).copied().unwrap_or(0.0);
    let p = |i: usize| v(i) > 0.5;
    let l = if ps { &PS } else { &XBOX };
    let (off, edge) = (hex(OFF), hex(EDGE));
    // Triggers (analog fill) + bumpers.
    for (i, x, lab) in [
        (std_pad::LT, 62.0, if ps { "L2" } else { "LT" }),
        (std_pad::RT, 218.0, if ps { "R2" } else { "RT" }),
    ] {
        c.rr(x, 4.0, 60.0, 24.0, 7.0);
        c.fill(hex("#0d0f14"));
        c.stroke(edge, lw(1.5));
        let f = v(i).clamp(0.0, 1.0);
        if f > 0.01 {
            c.save();
            c.rr(x, 4.0, 60.0, 24.0, 7.0);
            c.clip();
            c.fill_rect(x, 4.0 + 24.0 * (1.0 - f), 60.0, 24.0 * f, acc);
            c.restore();
        }
        if !small {
            let ink = if f > 0.55 { hex(INK) } else { hex("#9aa6bb") };
            c.text(
                lab,
                x + 30.0,
                16.0,
                11.0,
                Align::Center,
                Baseline::Middle,
                ink,
            );
        }
    }
    for (i, x) in [(std_pad::LB, 60.0), (std_pad::RB, 216.0)] {
        c.rr(x, 31.0, 64.0, 11.0, 5.0);
        c.fill(if p(i) { acc } else { hex("#14171e") });
        c.stroke(edge, lw(1.5));
    }
    // Body silhouette.
    c.begin();
    c.move_to(96.0, 40.0);
    c.line_to(244.0, 40.0);
    c.bezier_to(284.0, 40.0, 304.0, 56.0, 317.0, 96.0);
    c.bezier_to(331.0, 141.0, 337.0, 192.0, 321.0, 213.0);
    c.bezier_to(304.0, 233.0, 274.0, 226.0, 261.0, 201.0);
    let (aa, bb) = (170.0, 179.0);
    c.bezier_to(249.0, bb, 239.0, aa, 214.0, aa);
    c.line_to(126.0, aa);
    c.bezier_to(101.0, aa, 91.0, bb, 79.0, 201.0);
    c.bezier_to(66.0, 226.0, 36.0, 233.0, 19.0, 213.0);
    c.bezier_to(3.0, 192.0, 9.0, 141.0, 23.0, 96.0);
    c.bezier_to(36.0, 56.0, 56.0, 40.0, 96.0, 40.0);
    c.close();
    c.fill(hex("#050608"));
    c.stroke(hex("#1f2430"), lw(2.0));
    if l.pad {
        c.rr(114.0, 46.0, 112.0, 56.0, 8.0);
        c.fill(if p(std_pad::TOUCHPAD) {
            acc
        } else {
            hex("#0f1218")
        });
        c.stroke(edge, lw(1.2));
    }
    // D-pad.
    let (dx, dy) = l.dp;
    for (i, ox, oy, w, h) in [
        (std_pad::UP, -6.0, -21.0, 12.0, 15.0),
        (std_pad::DOWN, -6.0, 6.0, 12.0, 15.0),
        (std_pad::LEFT, -21.0, -6.0, 15.0, 12.0),
        (std_pad::RIGHT, 6.0, -6.0, 15.0, 12.0),
    ] {
        c.rr(dx + ox, dy + oy, w, h, 3.0);
        c.fill(if p(i) { acc } else { off });
        c.stroke(edge, lw(1.0));
    }
    c.fill_rect(dx - 6.0, dy - 6.0, 12.0, 12.0, off);
    // Face buttons (bottom, right, left, top).
    let (fx, fy) = l.face;
    let colors: [(&str, &str); 4] = if ps {
        [
            ("#6fa8ff", "x"),
            ("#ff6b6b", "o"),
            ("#ec8fd0", "s"),
            ("#38d39f", "t"),
        ]
    } else {
        [
            ("#5ee07a", "A"),
            ("#ff5a5a", "B"),
            ("#4fa3ff", "X"),
            ("#ffcf3a", "Y"),
        ]
    };
    for (i, ox, oy) in [
        (0usize, 0.0, 19.0),
        (1, 19.0, 0.0),
        (2, -19.0, 0.0),
        (3, 0.0, -19.0),
    ] {
        let (x, y) = (fx + ox, fy + oy);
        let (col, sym) = colors[i];
        let col = hex(col);
        let on = p(i);
        c.begin();
        c.circle(x, y, if small { 10.5 } else { 9.5 });
        c.fill(if on { col } else { off });
        c.stroke(
            if on || small { col } else { edge },
            lw(if small { 2.4 } else { 1.2 }),
        );
        if small {
            continue;
        }
        let ink = if on { hex("#06080c") } else { col };
        if ps {
            c.begin();
            match sym {
                "x" => {
                    c.move_to(x - 4.0, y - 4.0);
                    c.line_to(x + 4.0, y + 4.0);
                    c.move_to(x + 4.0, y - 4.0);
                    c.line_to(x - 4.0, y + 4.0);
                }
                "o" => c.circle(x, y, 4.3),
                "s" => c.rect(x - 4.0, y - 4.0, 8.0, 8.0),
                _ => {
                    c.move_to(x, y - 5.0);
                    c.line_to(x + 4.6, y + 3.2);
                    c.line_to(x - 4.6, y + 3.2);
                    c.close();
                }
            }
            c.stroke(ink, lw(1.8));
        } else {
            c.text(sym, x, y + 0.5, 11.0, Align::Center, Baseline::Middle, ink);
        }
    }
    // Small buttons.
    for (i, (x, y)) in [(std_pad::BACK, l.sel), (std_pad::START, l.sta)] {
        c.rr(x - 7.0, y - 4.0, 14.0, 8.0, 4.0);
        c.fill(if p(i) { acc } else { off });
        c.stroke(edge, lw(1.0));
    }
    {
        let (x, y) = l.home;
        c.begin();
        c.circle(x, y, if ps { 5.0 } else { 8.0 });
        c.fill(if p(std_pad::HOME) { acc } else { off });
        c.stroke(edge, lw(1.0));
    }
    // Sticks: live position + L3 / R3.
    for (i, ax, ay, (x, y)) in [(std_pad::LS, 0, 1, l.ls), (std_pad::RS, 2, 3, l.rs)] {
        let sx = a.get(ax).copied().unwrap_or(0.0).clamp(-1.0, 1.0);
        let sy = a.get(ay).copied().unwrap_or(0.0).clamp(-1.0, 1.0);
        let on = p(i);
        c.begin();
        c.circle(x, y, 21.0);
        c.fill(hex("#0c0e13"));
        c.stroke(edge, lw(1.4));
        c.begin();
        c.circle(x, y, 13.0);
        c.stroke(hex("#1a1e27"), lw(1.0));
        let m = sx.hypot(sy);
        if m > 0.05 {
            c.begin();
            c.move_to(x, y);
            c.line_to(x + sx * 13.0, y + sy * 13.0);
            c.alpha = 0.5;
            c.stroke(acc, lw(2.0));
            c.alpha = 1.0;
        }
        c.begin();
        c.circle(x + sx * 11.0, y + sy * 11.0, 11.0);
        c.fill(if on { acc } else { hex("#2c323e") });
        c.stroke(if m > 0.05 { acc } else { hex("#495266") }, lw(1.5));
    }
}

// ---- Keyboard & mouse (overlaykbm.html) -------------------------------------

const P: f32 = 27.0;
const KH: f32 = 24.0;
const MW: f32 = 70.0;
const MHT: f32 = 118.0;
const PADW: f32 = 96.0;
const GAP: f32 = 14.0;
const GAIN: f64 = 0.11;

type Row = (f32, &'static [(&'static str, &'static str, f32)]);

const FULL: [Row; 6] = [
    (0.0, &[("Escape", "Esc", 1.0)]),
    (
        0.0,
        &[
            ("Backquote", "`", 1.0),
            ("Digit1", "1", 1.0),
            ("Digit2", "2", 1.0),
            ("Digit3", "3", 1.0),
            ("Digit4", "4", 1.0),
            ("Digit5", "5", 1.0),
        ],
    ),
    (
        0.0,
        &[
            ("Tab", "Tab", 1.5),
            ("KeyQ", "Q", 1.0),
            ("KeyW", "W", 1.0),
            ("KeyE", "E", 1.0),
            ("KeyR", "R", 1.0),
            ("KeyT", "T", 1.0),
        ],
    ),
    (
        0.0,
        &[
            ("CapsLock", "Caps", 1.75),
            ("KeyA", "A", 1.0),
            ("KeyS", "S", 1.0),
            ("KeyD", "D", 1.0),
            ("KeyF", "F", 1.0),
            ("KeyG", "G", 1.0),
        ],
    ),
    (
        0.0,
        &[
            ("ShiftLeft", "Shift", 2.25),
            ("KeyZ", "Z", 1.0),
            ("KeyX", "X", 1.0),
            ("KeyC", "C", 1.0),
            ("KeyV", "V", 1.0),
            ("KeyB", "B", 1.0),
        ],
    ),
    (
        0.0,
        &[
            ("ControlLeft", "Ctrl", 1.25),
            ("MetaLeft", "Win", 1.25),
            ("AltLeft", "Alt", 1.25),
            ("Space", "Space", 4.0),
        ],
    ),
];

const COMPACT: [Row; 4] = [
    (
        0.5,
        &[
            ("KeyQ", "Q", 1.0),
            ("KeyW", "W", 1.0),
            ("KeyE", "E", 1.0),
            ("KeyR", "R", 1.0),
        ],
    ),
    (
        0.75,
        &[
            ("KeyA", "A", 1.0),
            ("KeyS", "S", 1.0),
            ("KeyD", "D", 1.0),
            ("KeyF", "F", 1.0),
        ],
    ),
    (
        0.0,
        &[
            ("ShiftLeft", "Shift", 1.25),
            ("KeyZ", "Z", 1.0),
            ("KeyX", "X", 1.0),
            ("KeyC", "C", 1.0),
        ],
    ),
    (
        0.0,
        &[
            ("ControlLeft", "Ctrl", 1.25),
            ("AltLeft", "Alt", 1.25),
            ("Space", "Space", 3.5),
        ],
    ),
];

/// The trainer's default bindings (drawn a little brighter, like the page
/// does before the trainer sends its own).
const BOUND: [&str; 10] = [
    "Space",
    "ShiftLeft",
    "Escape",
    "KeyR",
    "KeyW",
    "KeyS",
    "KeyA",
    "KeyD",
    "Digit1",
    "Digit2",
];

/// What the keyboard & mouse overlay shows.
struct Kbm {
    rows: &'static [Row],
    show_keys: bool,
    show_mouse: bool,
    trail: bool,
    w: f32,
    h: f32,
    kx: f32,
    ky: f32,
    mx: f32,
    my: f32,
    px: f32,
    py: f32,
}

impl Kbm {
    fn new(cfg: &InputOverlayConfig) -> Self {
        let trail = cfg.trail;
        // The trainer's two keyboards: compact (WASD) and its full one,
        // which every bigger preset uses.
        let rows: &'static [Row] = if cfg.keyboard == KeyboardPreset::Wasd {
            &COMPACT
        } else {
            &FULL
        };
        let (show_keys, show_mouse) = (cfg.show_keyboard || !cfg.show_mouse, cfg.show_mouse);
        let full = rows.len() == FULL.len();
        let kbw = if full { 7.75 * P } else { 5.2 * P };
        let kbh = rows.len() as f32 * P;
        let body_h =
            (if show_keys { kbh } else { 0.0 }).max(if show_mouse { MHT + 6.0 } else { 0.0 });
        let w = ((if show_keys { kbw + 6.0 } else { 0.0 })
            + (if show_mouse {
                MW + 14.0 + if trail { GAP + PADW } else { 0.0 } + 6.0
            } else {
                0.0
            })
            + (if show_keys && show_mouse { GAP } else { 0.0 }))
        .round();
        let h = (body_h + 22.0).round();
        let mx = (if show_keys { kbw + 6.0 + GAP } else { 0.0 }) + 10.0;
        Self {
            rows,
            show_keys,
            show_mouse,
            trail,
            w,
            h,
            kx: 4.0,
            ky: 4.0,
            mx,
            my: 6.0,
            px: mx + MW + GAP + 8.0,
            py: 6.0,
        }
    }

    fn drawn(&self, code: &str) -> bool {
        FULL.iter()
            .chain(COMPACT.iter())
            .any(|(_, r)| r.iter().any(|(c, _, _)| *c == code))
    }
}

/// Mouse motion state (`M` in the page).
#[derive(Default)]
struct Motion {
    spd: f64,
    vx: f64,
    vy: f64,
    px: f64,
    py: f64,
    wf: f64,
    trail: Vec<(f64, f64, f64)>,
}

impl Motion {
    fn disp(&self) -> (f64, f64) {
        let r = (PADW / 2.0 - 8.0) as f64;
        let m = self.px.hypot(self.py);
        if m < 1e-3 {
            return (0.0, 0.0);
        }
        let k = r * (m / r).tanh() / m;
        (self.px * k, self.py * k)
    }

    /// `step` from the page; `t` in ms.
    fn step(&mut self, dt: f64, dx: f64, dy: f64, dw: f64, t: f64) -> bool {
        let dt = dt.clamp(0.001, 0.1);
        let ex = 1.0 - (-dt * 14.0).exp();
        self.vx += (dx / dt - self.vx) * ex;
        self.vy += (dy / dt - self.vy) * ex;
        self.spd = self.vx.hypot(self.vy);
        if self.spd < 2.0 {
            self.spd = 0.0;
            self.vx = 0.0;
            self.vy = 0.0;
        }
        self.px = (self.px + dx * GAIN) * (-dt * 4.0).exp();
        self.py = (self.py + dy * GAIN) * (-dt * 4.0).exp();
        if self.px.abs() < 0.25 {
            self.px = 0.0;
        }
        if self.py.abs() < 0.25 {
            self.py = 0.0;
        }
        self.wf += dw * 0.9;
        self.wf *= (-dt * 6.0).exp();
        if self.wf.abs() < 0.02 {
            self.wf = 0.0;
        }
        let d = self.disp();
        if dx != 0.0 || dy != 0.0 || self.px != 0.0 || self.py != 0.0 {
            self.trail.push((d.0, d.1, t));
        }
        self.trail.retain(|p| t - p.2 <= 650.0);
        if self.trail.len() > 80 {
            let cut = self.trail.len() - 80;
            self.trail.drain(..cut);
        }
        self.spd > 0.0
            || self.px != 0.0
            || self.py != 0.0
            || self.wf != 0.0
            || !self.trail.is_empty()
    }
}

/// Short key names (the page's `KB.label`).
fn key_label(code: &str) -> String {
    let named = match code {
        "Space" => "Space",
        "ShiftLeft" => "Shift",
        "ShiftRight" => "RShift",
        "ControlLeft" => "Ctrl",
        "ControlRight" => "RCtrl",
        "AltLeft" => "Alt",
        "AltRight" => "RAlt",
        "MetaLeft" => "Win",
        "Tab" => "Tab",
        "CapsLock" => "Caps",
        "Escape" => "Esc",
        "Enter" => "Enter",
        "Backspace" => "Bksp",
        "ArrowUp" => "↑",
        "ArrowDown" => "↓",
        "ArrowLeft" => "←",
        "ArrowRight" => "→",
        _ => "",
    };
    if !named.is_empty() {
        return named.into();
    }
    if let Some(n) = code.strip_prefix("Numpad") {
        if n.len() == 1 {
            return format!("N{n}");
        }
    }
    code.trim_start_matches("Left")
        .trim_start_matches("Right")
        .to_string()
}

/// Held keys outside the drawn keyboard worth showing: never letters,
/// digits or punctuation, so typing elsewhere doesn't appear on stream.
fn extra_shown(code: &str) -> bool {
    !(code.starts_with("Key")
        || code.starts_with("Digit")
        || (code.starts_with("Numpad") && code.len() == 7)
        || matches!(
            code,
            "Semicolon"
                | "Equal"
                | "Comma"
                | "Minus"
                | "Period"
                | "Slash"
                | "Backquote"
                | "BracketLeft"
                | "BracketRight"
                | "Backslash"
                | "Quote"
                | "IntlBackslash"
                | "NumpadDecimal"
                | "NumpadMultiply"
                | "NumpadAdd"
                | "NumpadSubtract"
                | "NumpadDivide"
        ))
}

/// `draw` from overlaykbm.html.
/// `layers`: (static, moving). The static layer (keys, mouse body, pad
/// background) is drawn once per key / button change and cached; the moving
/// one (wheel, palm strip, trail, dot, speed) every frame on top. Nothing in
/// the moving layer overlaps static parts drawn after it in the page, so the
/// result is the same as drawing in the page's order.
#[allow(clippy::too_many_arguments)]
fn draw_kbm(
    c: &mut Ctx,
    g: &Kbm,
    keys: &[String],
    b: u32,
    m: &Motion,
    t: f64,
    acc: Rgba,
    layers: (bool, bool),
) {
    let (fixed, moving_layer) = layers;
    let k = c.k;
    let small = k < 0.55;
    let lw = |w: f32| w.max(1.1 / k);
    let (off, edge, dim) = (hex(OFF), hex(EDGE), hex("#1b1f28"));
    let held = |code: &str| keys.iter().any(|x| x == code);
    if fixed && g.show_keys {
        for (ri, (offx, row)) in g.rows.iter().enumerate() {
            let mut x = g.kx + offx * P;
            let y = g.ky + ri as f32 * P;
            for &(code, lab, wu) in row.iter() {
                let w = wu * P - 3.0;
                let on = held(code);
                let is_b = BOUND.contains(&code);
                c.rr(x, y, w, KH, 5.0);
                c.fill(if on {
                    acc
                } else if is_b {
                    off
                } else {
                    dim
                });
                c.stroke(
                    if on {
                        acc
                    } else if is_b {
                        edge
                    } else {
                        hex("#2a303c")
                    },
                    lw(if is_b { 1.2 } else { 1.0 }),
                );
                if !small {
                    let size = if lab.chars().count() > 3 { 9.0 } else { 11.0 };
                    let ink = if on {
                        hex(INK)
                    } else if is_b {
                        hex("#c3cbdb")
                    } else {
                        hex("#6c778c")
                    };
                    c.text(
                        lab,
                        x + w / 2.0,
                        y + KH / 2.0 + 0.5,
                        size,
                        Align::Center,
                        Baseline::Middle,
                        ink,
                    );
                }
                x += wu * P;
            }
        }
        // Held keys that aren't drawn (arrows, F-keys, right-hand modifiers…).
        let extra: Vec<&String> = keys
            .iter()
            .filter(|k| !g.drawn(k) && extra_shown(k))
            .collect();
        if !extra.is_empty() && !small {
            let txt = format!(
                "+ {}",
                extra
                    .iter()
                    .take(5)
                    .map(|k| key_label(k))
                    .collect::<Vec<_>>()
                    .join(" · ")
            );
            let tw = c.measure(&txt, 11.0) + 14.0;
            c.rr(g.kx, g.h - 19.0, tw, 15.0, 7.0);
            c.fill(acc);
            c.text(
                &txt,
                g.kx + 7.0,
                g.h - 11.5,
                11.0,
                Align::Left,
                Baseline::Middle,
                hex(INK),
            );
        } else if !extra.is_empty() {
            c.rr(g.kx, g.h - 14.0, 24.0, 8.0, 4.0);
            c.fill(acc);
        }
    }
    if g.show_mouse {
        let (x, y, w, h) = (g.mx, g.my, MW, MHT);
        let sp = 3.5;
        let bw = (w - sp) / 2.0;
        let bh = 50.0;
        let btn = |c: &mut Ctx, bx: f32, r: [f32; 4], on: bool, lab: &str| {
            c.rrc(bx, y + 2.0, bw - 1.0, bh, r[0], r[1], r[2], r[3]);
            c.fill(if on { acc } else { off });
            c.stroke(if on { acc } else { edge }, lw(1.2));
            if !small {
                let ink = if on { hex(INK) } else { hex("#9aa6bb") };
                c.text(
                    lab,
                    bx + (bw - 1.0) / 2.0,
                    y + 2.0 + bh - 13.0,
                    10.0,
                    Align::Center,
                    Baseline::Middle,
                    ink,
                );
            }
        };
        if fixed {
            c.rrc(x, y, w, h, 32.0, 32.0, 28.0, 28.0);
            c.fill(hex("#050608"));
            c.stroke(hex("#1f2430"), lw(2.0));
            btn(c, x + 2.0, [30.0, 2.0, 2.0, 2.0], b & 1 != 0, "LMB");
            btn(
                c,
                x + w - bw - 1.0,
                [2.0, 30.0, 2.0, 2.0],
                b & 2 != 0,
                "RMB",
            );
            // Side buttons: forward (upper), back (lower).
            for (bit, yy) in [(16u32, y + 58.0), (8, y + 74.0)] {
                let on = b & bit != 0;
                c.rr(x - 5.0, yy, 9.0, 13.0, 3.0);
                c.fill(if on { acc } else { off });
                c.stroke(if on { acc } else { edge }, lw(1.1));
            }
        }
        if moving_layer {
            // Wheel (lights on middle click; scrolling lights a half).
            let wf = m.wf.abs().min(1.0) as f32;
            let w_on = b & 4 != 0;
            c.rr(x + w / 2.0 - 5.0, y + 12.0, 10.0, 24.0, 4.0);
            c.fill(if w_on { acc } else { hex("#0d0f14") });
            c.stroke(if w_on || wf > 0.05 { acc } else { edge }, lw(1.2));
            if wf > 0.05 && !w_on {
                c.save();
                c.rr(x + w / 2.0 - 5.0, y + 12.0, 10.0, 24.0, 4.0);
                c.clip();
                c.alpha = (wf * 1.2).min(1.0);
                let top = if m.wf > 0.0 { y + 12.0 } else { y + 24.0 };
                c.fill_rect(x + w / 2.0 - 5.0, top, 10.0, 12.0, acc);
                c.restore();
            }
            if !small {
                c.begin();
                for yy in [18.0, 24.0, 30.0] {
                    c.move_to(x + w / 2.0 - 3.0, y + yy);
                    c.line_to(x + w / 2.0 + 3.0, y + yy);
                }
                c.stroke(if w_on { hex(INK) } else { hex("#5b667c") }, lw(1.4));
            }
            // Palm strip.
            c.rr(x + w / 2.0 - 9.0, y + h - 26.0, 18.0, 5.0, 2.5);
            c.alpha = (0.25 + m.spd / 2500.0).min(1.0) as f32;
            c.fill(if (m.spd / 1500.0).min(1.0) > 0.03 {
                acc
            } else {
                hex("#161a22")
            });
            c.alpha = 1.0;
        }
        // Movement pad: dot, fading trail, velocity arrow, speed bar.
        if g.trail {
            let (px, py) = (g.px, g.py);
            let r = PADW / 2.0 - 4.0;
            let (cx, cy) = (px + PADW / 2.0, py + PADW / 2.0);
            let sy = py + PADW + 8.0;
            if fixed {
                c.rr(px, py, PADW, PADW, 10.0);
                c.fill(hex("#0c0e13"));
                c.stroke(edge, lw(1.4));
                c.begin();
                c.circle(cx, cy, r * 0.55);
                c.stroke(hex("#1a1e27"), lw(1.0));
                c.begin();
                c.circle(cx, cy, r);
                c.move_to(cx - r, cy);
                c.line_to(cx + r, cy);
                c.move_to(cx, cy - r);
                c.line_to(cx, cy + r);
                c.stroke(hex("#1a1e27"), lw(1.0));
                c.rr(px, sy, PADW, 7.0, 3.5);
                c.fill(hex("#0d0f14"));
                c.stroke(edge, lw(1.0));
            }
            if moving_layer {
                let tr = &m.trail;
                for i in 1..tr.len() {
                    let age = (1.0 - (t - tr[i].2) / 650.0).max(0.0) as f32;
                    if age <= 0.0 {
                        continue;
                    }
                    c.begin();
                    c.move_to(cx + tr[i - 1].0 as f32, cy + tr[i - 1].1 as f32);
                    c.line_to(cx + tr[i].0 as f32, cy + tr[i].1 as f32);
                    c.alpha = age * 0.85;
                    c.stroke(acc, lw(1.0 + 2.2 * age));
                }
                c.alpha = 1.0;
                let d = m.disp();
                let (ddx, ddy) = (d.0 as f32, d.1 as f32);
                let moving = m.spd > 8.0;
                if moving {
                    let mm = m.vx.hypot(m.vy).max(1e-9);
                    let al = (r * 0.5).min(6.0 + (m.spd / 160.0) as f32);
                    c.begin();
                    c.move_to(cx + ddx, cy + ddy);
                    c.line_to(
                        cx + ddx + (m.vx / mm) as f32 * al,
                        cy + ddy + (m.vy / mm) as f32 * al,
                    );
                    c.alpha = 0.55;
                    c.stroke(acc, lw(2.0));
                    c.alpha = 1.0;
                }
                c.begin();
                c.circle(cx + ddx, cy + ddy, 6.0);
                c.fill(if moving { acc } else { hex("#2c323e") });
                c.stroke(if moving { acc } else { hex("#495266") }, lw(1.5));
                let f = ((1.0 + m.spd).log10() / 4.0).min(1.0) as f32;
                if f > 0.02 {
                    c.save();
                    c.rr(px, sy, PADW, 7.0, 3.5);
                    c.clip();
                    c.fill_rect(px, sy, PADW * f, 7.0, acc);
                    c.restore();
                }
                if !small {
                    let txt = if m.spd < 1.0 {
                        "idle".to_string()
                    } else {
                        format!("{} counts/s", ((m.spd / 10.0).round() * 10.0) as i64)
                    };
                    c.text(
                        &txt,
                        px + PADW,
                        sy + 10.0,
                        9.0,
                        Align::Right,
                        Baseline::Top,
                        hex("#7d879a"),
                    );
                }
            }
        }
    }
}

// ---- Running ----------------------------------------------------------------

enum Design {
    Pad { ps: bool },
    Kbm(Kbm),
}

/// Draw one frame. Returns (width, height, BGRA).
fn render(
    design: &Design,
    cfg: &InputOverlayConfig,
    snap: &Snapshot,
    motion: &Motion,
    t: f64,
    font: Option<&Font>,
    base: &mut Option<(String, Vec<[f32; 4]>)>,
) -> (u32, u32, Vec<u8>) {
    // The pages draw at 1/3 of their size slider; our "Drawing size" 1 is
    // the page's default (scale=3).
    let k = cfg.scale.clamp(0.5, 4.0);
    let (uw, uh) = match design {
        Design::Pad { .. } => (PAD_W, PAD_H),
        Design::Kbm(g) => (g.w, g.h),
    };
    let (w, h) = (
        (uw * k).round().max(1.0) as usize,
        (uh * k).round().max(1.0) as usize,
    );
    let acc = cfg.pressed_color;
    let mut c = match design {
        Design::Kbm(g) => {
            // Static layer: redrawn only when keys / buttons change.
            let sig = format!("{:?}|{}|{w}x{h}", snap.keys, snap.buttons);
            if base.as_ref().map(|b| &b.0) != Some(&sig) {
                let mut s = Ctx::new(w, h, k, font);
                if cfg.background[3] > 0 {
                    s.fill_rect(0.0, 0.0, uw, uh, cfg.background);
                }
                draw_kbm(
                    &mut s,
                    g,
                    &snap.keys,
                    snap.buttons,
                    motion,
                    t,
                    acc,
                    (true, false),
                );
                *base = Some((sig, s.px));
            }
            let mut c = Ctx::new_from(w, h, k, font, &base.as_ref().unwrap().1);
            draw_kbm(
                &mut c,
                g,
                &snap.keys,
                snap.buttons,
                motion,
                t,
                acc,
                (false, true),
            );
            c
        }
        Design::Pad { .. } => {
            let mut c = Ctx::new(w, h, k, font);
            if cfg.background[3] > 0 {
                c.fill_rect(0.0, 0.0, uw, uh, cfg.background);
            }
            c
        }
    };
    match design {
        Design::Pad { ps } => {
            let pad = snap.pads.get(cfg.pad as usize);
            let (b, a): (Vec<f32>, Vec<f32>) = match pad {
                Some(p) => (p.buttons.to_vec(), p.axes.to_vec()),
                None => (Vec::new(), vec![0.0; 4]),
            };
            draw_pad(&mut c, *ps, &b, &a, acc);
        }
        Design::Kbm(_) => {}
    }
    (w as u32, h as u32, c.to_bgra())
}

/// Run the Aim Trainer style until `stop` (~60 frames a second while
/// something moves, nothing while idle).
/// Returns when `stop` is set or the settings in `shared` change.
pub(crate) fn run(
    config: InputOverlayConfig,
    shared: &Mutex<InputOverlayConfig>,
    frame: &Mutex<CapturedFrame>,
    stop: &AtomicBool,
    font: Option<&Font>,
) {
    let design = if config.layout.is_pad() {
        Design::Pad {
            ps: config.model.ps(),
        }
    } else {
        Design::Kbm(Kbm::new(&config))
    };
    let start = Instant::now();
    let mut motion = Motion::default();
    let mut last_in: Option<(f64, f64, f64)> = None;
    let mut last_sig = String::new();
    let mut animating = true;
    let mut pacer = super::input_overlay::Pacer::new();
    let mut base = None;
    while super::input_overlay::keep_going(&config, shared, stop) {
        // Drawn for the moment the frame is shown, on the output's frames.
        let (tick, dt) = pacer.wait();
        if !super::input_overlay::keep_going(&config, shared, stop) {
            break;
        }
        let snap = global_input::snapshot();
        let t = tick.saturating_duration_since(start).as_secs_f64() * 1000.0;
        let (dx, dy, dw) = match last_in {
            Some((mx, my, wh)) => (snap.mx - mx, snap.my - my, snap.wheel - wh),
            None => (0.0, 0.0, 0.0),
        };
        last_in = Some((snap.mx, snap.my, snap.wheel));
        let anim = matches!(design, Design::Kbm(_)) && motion.step(dt, dx, dy, dw, t);
        let sig = match &design {
            Design::Kbm(_) => format!("{:?}|{}", snap.keys, snap.buttons),
            Design::Pad { .. } => format!("{:?}", snap.pads.get(config.pad as usize)),
        };
        if anim || animating || sig != last_sig {
            let started = Instant::now();
            let (w, h, data) = render(
                &design,
                &config,
                &snap,
                &motion,
                t,
                font,
                &mut base,
            );
            pacer.rendered(started.elapsed());
            if let Ok(mut f) = frame.lock() {
                f.width = w;
                f.height = h;
                f.data = data;
                f.shared = None;
                f.seq = f.seq.wrapping_add(1);
            }
            last_sig = sig;
        }
        // One more frame after motion stops, so the last one is at rest.
        animating = anim;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_keys_privacy() {
        assert!(extra_shown("ArrowUp"));
        assert!(extra_shown("F5"));
        assert!(extra_shown("ShiftRight"));
        assert!(!extra_shown("KeyH"));
        assert!(!extra_shown("Digit7"));
        assert!(!extra_shown("Numpad5"));
        assert!(!extra_shown("Comma"));
    }

    #[test]
    fn fills_and_clips() {
        let mut c = Ctx::new(40, 40, 1.0, None);
        c.rr(5.0, 5.0, 30.0, 30.0, 6.0);
        c.fill([255, 0, 0, 255]);
        let centre = c.px[20 * 40 + 20];
        assert!(centre[3] > 0.99 && centre[0] > 0.99);
        // Rounded corner stays clear.
        assert!(c.px[5 * 40 + 5][3] < 0.2);
        c.save();
        c.rr(0.0, 0.0, 20.0, 40.0, 0.0);
        c.clip();
        c.fill_rect(0.0, 0.0, 40.0, 40.0, [0, 0, 255, 255]);
        c.restore();
        assert!(c.px[20 * 40 + 10][2] > 0.99);
        assert!(c.px[20 * 40 + 30][0] > 0.99); // outside the clip: still red
    }
}
