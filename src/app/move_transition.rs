//! Move transition (native; OBS Studio needs the Move plugin for this):
//! sources with the same name in both scenes glide from their old place,
//! size, rotation and crop to the new one; the others fade out / in.

use crate::core::gpu::PlanItem;
use crate::core::transform::{fit_transform, Transform};

/// Where and how big an item shows, independent of how its transform is
/// written (alignment, bounding box…).
#[derive(Clone, Copy)]
struct Shown {
    /// Top-left corner (before rotation, it's the rotation's pivot).
    top_left: [f32; 2],
    /// Shown size in canvas pixels (negative: flipped).
    size: [f32; 2],
    rot: f32,
    crop: [f32; 4],
}

fn shown(t: &Transform, w: u32, h: u32) -> Shown {
    let c = t.pixel_corners(w, h);
    let dist = |a: [f32; 2], b: [f32; 2]| ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
    let sign = |v: f32| if v < 0.0 { -1.0 } else { 1.0 };
    Shown {
        top_left: c[0],
        size: [
            dist(c[0], c[1]) * sign(t.scale[0]),
            dist(c[0], c[2]) * sign(t.scale[1]),
        ],
        rot: t.rot,
        crop: t.crop.map(|v| v as f32),
    }
}

/// A transform drawing a `w`×`h` source as `s`.
fn to_transform(s: Shown, w: u32, h: u32) -> Transform {
    let crop = s.crop.map(|v| v.max(0.0).round() as u32);
    let cw = w.saturating_sub(crop[0] + crop[2]).max(1) as f32;
    let ch = h.saturating_sub(crop[1] + crop[3]).max(1) as f32;
    Transform {
        pos: s.top_left,
        scale: [s.size[0] / cw, s.size[1] / ch],
        rot: s.rot,
        crop,
        ..Default::default()
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Shortest way round (350° → 10° turns 20°, not 340°).
fn lerp_angle(a: f32, b: f32, t: f32) -> f32 {
    let d = (b - a + 540.0).rem_euclid(360.0) - 180.0;
    a + d * t
}

fn source_size(it: &PlanItem) -> Option<(u32, u32)> {
    let f = it.frame.lock().ok()?;
    (f.width > 0 && f.height > 0).then_some((f.width, f.height))
}

/// Ease in and out.
pub(crate) fn ease(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    p * p * (3.0 - 2.0 * p)
}

/// Apply the move at progress `p` (0 → 1): `to` items matched by name in
/// `from` get in-between transforms; unmatched `to` items fade in. Returns
/// the `from` items that had no match (they fade out over the new scene).
/// Only items placed straight on the scene move (not ones inside groups
/// or nested scenes).
pub(crate) fn apply(
    from: Vec<PlanItem>,
    from_names: &std::collections::HashMap<u64, String>,
    to: &mut [PlanItem],
    to_names: &std::collections::HashMap<u64, String>,
    p: f32,
) -> Vec<PlanItem> {
    let e = ease(p);
    let mut left: Vec<Option<PlanItem>> = from.into_iter().map(Some).collect();
    for it in to.iter_mut() {
        let name = it
            .parents
            .is_empty()
            .then(|| to_names.get(&it.id))
            .flatten();
        let found = name.and_then(|name| {
            left.iter().position(|o| {
                o.as_ref()
                    .is_some_and(|f| f.parents.is_empty() && from_names.get(&f.id) == Some(name))
            })
        });
        let Some(k) = found else {
            it.fx.opacity *= e;
            continue;
        };
        let Some(old) = left[k].take() else { continue };
        let (Some((ow, oh)), Some((nw, nh))) = (source_size(&old), source_size(it)) else {
            continue;
        };
        let a = shown(
            &old.transform.unwrap_or_else(|| fit_transform(ow, oh)),
            ow,
            oh,
        );
        let b = shown(
            &it.transform.unwrap_or_else(|| fit_transform(nw, nh)),
            nw,
            nh,
        );
        let mid = Shown {
            top_left: [
                lerp(a.top_left[0], b.top_left[0], e),
                lerp(a.top_left[1], b.top_left[1], e),
            ],
            size: [lerp(a.size[0], b.size[0], e), lerp(a.size[1], b.size[1], e)],
            rot: lerp_angle(a.rot, b.rot, e),
            crop: [0, 1, 2, 3].map(|i| lerp(a.crop[i], b.crop[i], e)),
        };
        it.transform = Some(to_transform(mid, nw, nh));
    }
    left.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shown_round_trips() {
        let t = Transform {
            pos: [100.0, 50.0],
            scale: [0.5, 0.5],
            ..Default::default()
        };
        let s = shown(&t, 1920, 1080);
        let back = to_transform(s, 1920, 1080);
        assert!((back.pos[0] - 100.0).abs() < 0.01 && (back.pos[1] - 50.0).abs() < 0.01);
        assert!((back.scale[0] - 0.5).abs() < 0.001 && (back.scale[1] - 0.5).abs() < 0.001);
    }

    #[test]
    fn angle_takes_short_way() {
        assert!((lerp_angle(350.0, 10.0, 0.5) - 360.0).abs() < 0.01);
    }
}
