//! GPU compositor (wgpu).
//!
//! Renders scenes into canvas textures (Settings → Video base resolution) on the same wgpu device that
//! egui uses. The canvases are registered as egui textures, so the Preview /
//! Program panels and scene thumbnails display them with zero copies.
//!
//! While encoding, the Program canvas is also converted to **NV12 on the GPU**
//! at the output resolution (BT.709, limited range — what H.264 encoders
//! consume natively; scaled in the same pass) and read back: 3.1 MB per
//! 1080p frame instead of 8.3 MB of RGBA, and no CPU colour conversion in
//! FFmpeg.
//!
//! The compositor owns only `wgpu::Device` / `wgpu::Queue` (both `Send`), so it
//! runs on the engine's render thread, independent of the UI.

use super::capture::{CapturedFrame, ADAPTER_LUID, GPU_INTEROP};
use eframe::egui_wgpu::RenderState;
use eframe::wgpu;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

/// What `gpu_priority::raise` set (shown in support info).
pub static GPU_PRIORITY: Mutex<String> = Mutex::new(String::new());

/// Wait for the GPU by polling, until `done` (or `limit` passes).
///
/// Not `device.poll(Maintain::Wait)`: wgpu holds the device's fence lock for
/// the whole of that wait, and every `queue.submit` (the UI's too) needs it.
/// When the GPU runs other work first (a game in focus gets the GPU's
/// priority, NVIDIA's drivers especially), such a wait took the interface
/// down with it. Here the lock is only taken for each quick poll.
pub(crate) fn wait_gpu(
    device: &wgpu::Device,
    mut done: impl FnMut() -> bool,
    limit: std::time::Duration,
) -> bool {
    let start = std::time::Instant::now();
    let mut spins = 0u32;
    loop {
        let _ = device.poll(wgpu::Maintain::Poll);
        if done() {
            return true;
        }
        if start.elapsed() >= limit {
            return false;
        }
        // Usually done within a millisecond: spin briefly, then nap.
        if spins < 64 {
            spins += 1;
            std::thread::yield_now();
        } else {
            std::thread::sleep(std::time::Duration::from_micros(250));
        }
    }
}

/// Wait (as `wait_gpu`) for everything submitted to `queue` so far.
pub(crate) fn wait_queue(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    limit: std::time::Duration,
) -> bool {
    let flag = Arc::new(AtomicBool::new(false));
    let f = flag.clone();
    queue.on_submitted_work_done(move || f.store(true, Ordering::Release));
    wait_gpu(device, || flag.load(Ordering::Acquire), limit)
}

/// Wait (as `wait_gpu`) for a `map_async` whose callback sends its result.
fn wait_mapped(
    device: &wgpu::Device,
    rx: &std::sync::mpsc::Receiver<bool>,
    limit: std::time::Duration,
) -> bool {
    let mut result = None;
    wait_gpu(
        device,
        || {
            if let Ok(r) = rx.try_recv() {
                result = Some(r);
            }
            result.is_some()
        },
        limit,
    );
    result.unwrap_or(false)
}

/// sRGB format: sampling decodes to linear, writing re-encodes, so colours pass
/// through untouched and blending happens in linear light.
const CANVAS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
/// Same canvas viewed without sRGB decoding: gives gamma-encoded R'G'B', which
/// is what the YUV matrix expects.
const CANVAS_RAW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const SOURCE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8UnormSrgb;

/// Row pitch for texture→buffer copies must be a multiple of 256.
fn padded_row(width: u32) -> u32 {
    (width + 255) & !255
}

const COMPOSITE_SHADER: &str = r#"
struct Quad {
    p01: vec4<f32>,    // clip-space corners: top-left.xy, top-right.xy
    p23: vec4<f32>,    // bottom-left.xy, bottom-right.xy
    uv: vec4<f32>,     // source u0, v0, u1, v1 (crop, flips)
    params: vec4<f32>, // x: opacity, y: 1 = use source alpha, z: 1 = color stage
    // Native filters (see core::native_filters):
    cc0: vec4<f32>,    // gamma exponent, contrast, brightness, saturation
    cc1: vec4<f32>,    // hue (rad), sharpness, key mode (0/1/2), 1 = premultiplied
    mul: vec4<f32>,    // color multiply rgb
    add: vec4<f32>,    // color add rgb
    key0: vec4<f32>,   // key color rgb
    key1: vec4<f32>,   // similarity, smoothness, spill, unused
    // (mul.w: scale filter, see ScaleFilter::code)
    scroll: vec4<f32>, // uv offset xy (wraps), texel size zw
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_samp: sampler;
@group(0) @binding(2) var<uniform> quad: Quad;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    // Triangle strip: 0=(0,0) 1=(1,0) 2=(0,1) 3=(1,1)
    let x = f32(i & 1u);
    let y = f32(i >> 1u);
    var out: VsOut;
    var p: vec2<f32>;
    switch i {
        case 0u: { p = quad.p01.xy; }
        case 1u: { p = quad.p01.zw; }
        case 2u: { p = quad.p23.xy; }
        default: { p = quad.p23.zw; }
    }
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(mix(quad.uv.x, quad.uv.z, x), mix(quad.uv.y, quad.uv.w, y));
    return out;
}

// ---- Scale filters (OBS's point / bicubic / lanczos / area) ----
fn cubic_w(x: f32) -> f32 {
    // Catmull-Rom: sharp, no blur at 1:1.
    let a = abs(x);
    if (a < 1.0) {
        return 1.5 * a * a * a - 2.5 * a * a + 1.0;
    }
    if (a < 2.0) {
        return -0.5 * a * a * a + 2.5 * a * a - 4.0 * a + 2.0;
    }
    return 0.0;
}

fn lanczos_w(x: f32) -> f32 {
    // Lanczos-3.
    let a = abs(x);
    if (a < 0.0001) {
        return 1.0;
    }
    if (a >= 3.0) {
        return 0.0;
    }
    let px = 3.14159265 * a;
    return 3.0 * sin(px) * sin(px / 3.0) / (px * px);
}

fn texel_src_tex(p: vec2<i32>, size: vec2<i32>) -> vec4<f32> {
    return textureLoad(src_tex, clamp(p, vec2<i32>(0), size - vec2<i32>(1)), 0);
}

/// `fp`: how many source texels one output pixel covers (from derivatives,
/// taken by the caller in uniform control flow).
fn scaled_src_tex(uv: vec2<f32>, mode: u32, fp: vec2<f32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(src_tex));
    let sf = vec2<f32>(size);
    if (mode == 1u) {
        return texel_src_tex(vec2<i32>(floor(uv * sf)), size);
    }
    if (mode == 4u) {
        // Area: the average of everything the pixel covers (bilinear when
        // enlarging).
        let n = clamp(ceil(fp - vec2<f32>(0.001)), vec2<f32>(1.0), vec2<f32>(8.0));
        if (n.x <= 1.0 && n.y <= 1.0) {
            return textureSampleLevel(src_tex, src_samp, uv, 0.0);
        }
        let step = fp / n / sf;
        let start = uv - fp * 0.5 / sf + step * 0.5;
        var acc = vec4<f32>(0.0);
        for (var j: i32 = 0; j < i32(n.y); j = j + 1) {
            for (var i: i32 = 0; i < i32(n.x); i = i + 1) {
                acc = acc + textureSampleLevel(src_tex, src_samp, start + vec2<f32>(f32(i), f32(j)) * step, 0.0);
            }
        }
        return acc / (n.x * n.y);
    }
    let pos = uv * sf - vec2<f32>(0.5);
    let base = floor(pos);
    let f = pos - base;
    let ib = vec2<i32>(base);
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    if (mode == 2u) {
        for (var j: i32 = -1; j <= 2; j = j + 1) {
            let wy = cubic_w(f32(j) - f.y);
            for (var i: i32 = -1; i <= 2; i = i + 1) {
                let w = cubic_w(f32(i) - f.x) * wy;
                acc = acc + texel_src_tex(ib + vec2<i32>(i, j), size) * w;
                wsum = wsum + w;
            }
        }
    } else {
        for (var j: i32 = -2; j <= 3; j = j + 1) {
            let wy = lanczos_w(f32(j) - f.y);
            for (var i: i32 = -2; i <= 3; i = i + 1) {
                let w = lanczos_w(f32(i) - f.x) * wy;
                acc = acc + texel_src_tex(ib + vec2<i32>(i, j), size) * w;
                wsum = wsum + w;
            }
        }
    }
    // (Sharp kernels overshoot a little at edges.)
    return clamp(acc / max(wsum, 0.00001), vec4<f32>(0.0), vec4<f32>(1.0));
}

fn hue_rotate(c: vec3<f32>, a: f32) -> vec3<f32> {
    // Rotation around the grey axis.
    let k = vec3<f32>(0.57735);
    let ca = cos(a);
    return c * ca + cross(k, c) * sin(a) + k * dot(k, c) * (1.0 - ca);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Scroll: wrap inside the (cropped) source window.
    var uv = in.uv;
    if (quad.scroll.x != 0.0 || quad.scroll.y != 0.0) {
        let lo = quad.uv.xy;
        let size = quad.uv.zw - quad.uv.xy;
        uv = lo + fract((in.uv - lo) / size + quad.scroll.xy) * size;
    }
    var c = textureSample(src_tex, src_samp, uv);
    // Scale filter (Edit Transform): derivatives first, while every pixel
    // takes the same path.
    let tex_size = vec2<f32>(textureDimensions(src_tex));
    let footprint = max(abs(dpdx(uv * tex_size)), abs(dpdy(uv * tex_size)));
    let scale_mode = u32(quad.mul.w + 0.5);
    if (scale_mode != 0u) {
        c = scaled_src_tex(uv, scale_mode, footprint);
    }
    // Plugin host frames are premultiplied (like OBS's canvas): back to
    // straight colour for the filters and blending below.
    if (quad.cc1.w > 0.5 && c.a > 0.0) {
        c = vec4<f32>(min(c.rgb / c.a, vec3<f32>(1.0)), c.a);
    }

    // Sharpen (unsharp mask, 4 neighbours). Sampled unconditionally:
    // textureSample must stay in uniform control flow.
    let t = quad.scroll.zw;
    let n = textureSample(src_tex, src_samp, uv + vec2<f32>(0.0, -t.y)).rgb
        + textureSample(src_tex, src_samp, uv + vec2<f32>(0.0, t.y)).rgb
        + textureSample(src_tex, src_samp, uv + vec2<f32>(-t.x, 0.0)).rgb
        + textureSample(src_tex, src_samp, uv + vec2<f32>(t.x, 0.0)).rgb;
    let sharp = quad.cc1.y;
    if (sharp > 0.0) {
        c = vec4<f32>(max(c.rgb + (c.rgb * 4.0 - n) * sharp, vec3<f32>(0.0)), c.a);
    }

    // Desktop captures often carry alpha = 0, so only sources with real
    // transparency (plugin sources, keyed sources) use their alpha.
    var a = select(1.0, c.a, quad.params.y > 0.5);

    if (quad.params.z > 0.5) {
        // Filters work on gamma-encoded colour, like OBS.
        var rgb = pow(max(c.rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
        let mode = quad.cc1.z;
        if (mode > 0.5) {
            var dist: f32;
            if (mode < 1.5) {
                // Chroma key: distance in CbCr.
                let cb = vec3<f32>(-0.100644, -0.338572, 0.439216);
                let cr = vec3<f32>(0.439216, -0.398942, -0.040274);
                let p = vec2<f32>(dot(rgb, cb), dot(rgb, cr));
                let k = vec2<f32>(dot(quad.key0.rgb, cb), dot(quad.key0.rgb, cr));
                dist = distance(p, k);
            } else {
                dist = distance(rgb, quad.key0.rgb);
            }
            let base = dist - quad.key1.x;
            a = a * pow(clamp(base / quad.key1.y, 0.0, 1.0), 1.5);
            if (mode < 1.5) {
                let spill = pow(clamp(base / quad.key1.z, 0.0, 1.0), 1.5);
                let grey = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
                rgb = mix(vec3<f32>(grey), rgb, spill);
            }
        }
        rgb = pow(max(rgb, vec3<f32>(0.0)), vec3<f32>(quad.cc0.x));
        rgb = (rgb - 0.5) * quad.cc0.y + 0.5 + quad.cc0.z;
        let luma = dot(rgb, vec3<f32>(0.299, 0.587, 0.114));
        rgb = mix(vec3<f32>(luma), rgb, quad.cc0.w);
        if (quad.cc1.x != 0.0) {
            rgb = hue_rotate(rgb, quad.cc1.x);
        }
        rgb = rgb * quad.mul.rgb + quad.add.rgb;
        c = vec4<f32>(pow(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(2.2)), c.a);
    }
    let out_a = a * quad.params.x;
    // Blend modes other than Normal use OBS's equations, which expect
    // premultiplied colour.
    if (quad.params.w > 0.5) {
        return vec4<f32>(c.rgb * out_a, out_a);
    }
    return vec4<f32>(c.rgb, out_a);
}
"#;

/// How a scene item mixes with what's under it (OBS's blend modes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlendMode {
    #[default]
    Normal,
    Additive,
    Subtract,
    Screen,
    Multiply,
    Lighten,
    Darken,
}

impl BlendMode {
    pub const ALL: [BlendMode; 7] = [
        BlendMode::Normal,
        BlendMode::Additive,
        BlendMode::Subtract,
        BlendMode::Screen,
        BlendMode::Multiply,
        BlendMode::Lighten,
        BlendMode::Darken,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BlendMode::Normal => "Normal",
            BlendMode::Additive => "Additive",
            BlendMode::Subtract => "Subtract",
            BlendMode::Screen => "Screen",
            BlendMode::Multiply => "Multiply",
            BlendMode::Lighten => "Lighten",
            BlendMode::Darken => "Darken",
        }
    }

    /// OBS's `blend_type` value.
    pub fn from_obs(s: &str) -> Self {
        match s {
            "additive" => BlendMode::Additive,
            "subtract" => BlendMode::Subtract,
            "screen" => BlendMode::Screen,
            "multiply" => BlendMode::Multiply,
            "lighten" => BlendMode::Lighten,
            "darken" => BlendMode::Darken,
            _ => BlendMode::Normal,
        }
    }

    /// GPU blend state, matching OBS (premultiplied source; the canvas'
    /// alpha always composites "over").
    fn state(self) -> wgpu::BlendState {
        use wgpu::{BlendComponent as C, BlendFactor as F, BlendOperation as O};
        let comp = |src_factor, dst_factor, operation| C {
            src_factor,
            dst_factor,
            operation,
        };
        let over = comp(F::One, F::OneMinusSrcAlpha, O::Add);
        let color = match self {
            BlendMode::Normal => return wgpu::BlendState::ALPHA_BLENDING,
            BlendMode::Additive => comp(F::One, F::One, O::Add),
            BlendMode::Subtract => comp(F::One, F::One, O::ReverseSubtract),
            BlendMode::Screen => comp(F::One, F::OneMinusSrc, O::Add),
            BlendMode::Multiply => comp(F::Dst, F::OneMinusSrcAlpha, O::Add),
            // Min/max take no factors (they must be One).
            BlendMode::Lighten => comp(F::One, F::One, O::Max),
            BlendMode::Darken => comp(F::One, F::One, O::Min),
        };
        wgpu::BlendState { color, alpha: over }
    }
}

/// RGB → NV12 (Settings → Video's colour space and range; BT.709 limited
/// by default). The UV pass renders at half size; its
/// pixel centres sit between four luma pixels, so one bilinear sample is the
/// 2×2 average (standard 4:2:0 chroma siting for H.264).
const NV12_SHADER: &str = r#"
const MODE: u32 = 0u;
const KR: f32 = 0.2126;
const KB: f32 = 0.0722;
const FULL_RANGE: bool = false;
@group(0) @binding(0) var canvas: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> VsOut {
    // One oversized triangle covering the whole target.
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: VsOut;
    out.pos = vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.uv = uv;
    return out;
}

// ---- Scale filters (OBS's point / bicubic / lanczos / area) ----
fn cubic_w(x: f32) -> f32 {
    // Catmull-Rom: sharp, no blur at 1:1.
    let a = abs(x);
    if (a < 1.0) {
        return 1.5 * a * a * a - 2.5 * a * a + 1.0;
    }
    if (a < 2.0) {
        return -0.5 * a * a * a + 2.5 * a * a - 4.0 * a + 2.0;
    }
    return 0.0;
}

fn lanczos_w(x: f32) -> f32 {
    // Lanczos-3.
    let a = abs(x);
    if (a < 0.0001) {
        return 1.0;
    }
    if (a >= 3.0) {
        return 0.0;
    }
    let px = 3.14159265 * a;
    return 3.0 * sin(px) * sin(px / 3.0) / (px * px);
}

fn texel_canvas(p: vec2<i32>, size: vec2<i32>) -> vec4<f32> {
    return textureLoad(canvas, clamp(p, vec2<i32>(0), size - vec2<i32>(1)), 0);
}

/// `fp`: how many source texels one output pixel covers (from derivatives,
/// taken by the caller in uniform control flow).
fn scaled_canvas(uv: vec2<f32>, mode: u32, fp: vec2<f32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(canvas));
    let sf = vec2<f32>(size);
    if (mode == 1u) {
        return texel_canvas(vec2<i32>(floor(uv * sf)), size);
    }
    if (mode == 4u) {
        // Area: the average of everything the pixel covers (bilinear when
        // enlarging).
        let n = clamp(ceil(fp - vec2<f32>(0.001)), vec2<f32>(1.0), vec2<f32>(8.0));
        if (n.x <= 1.0 && n.y <= 1.0) {
            return textureSampleLevel(canvas, samp, uv, 0.0);
        }
        let step = fp / n / sf;
        let start = uv - fp * 0.5 / sf + step * 0.5;
        var acc = vec4<f32>(0.0);
        for (var j: i32 = 0; j < i32(n.y); j = j + 1) {
            for (var i: i32 = 0; i < i32(n.x); i = i + 1) {
                acc = acc + textureSampleLevel(canvas, samp, start + vec2<f32>(f32(i), f32(j)) * step, 0.0);
            }
        }
        return acc / (n.x * n.y);
    }
    let pos = uv * sf - vec2<f32>(0.5);
    let base = floor(pos);
    let f = pos - base;
    let ib = vec2<i32>(base);
    var acc = vec4<f32>(0.0);
    var wsum = 0.0;
    if (mode == 2u) {
        for (var j: i32 = -1; j <= 2; j = j + 1) {
            let wy = cubic_w(f32(j) - f.y);
            for (var i: i32 = -1; i <= 2; i = i + 1) {
                let w = cubic_w(f32(i) - f.x) * wy;
                acc = acc + texel_canvas(ib + vec2<i32>(i, j), size) * w;
                wsum = wsum + w;
            }
        }
    } else {
        for (var j: i32 = -2; j <= 3; j = j + 1) {
            let wy = lanczos_w(f32(j) - f.y);
            for (var i: i32 = -2; i <= 3; i = i + 1) {
                let w = lanczos_w(f32(i) - f.x) * wy;
                acc = acc + texel_canvas(ib + vec2<i32>(i, j), size) * w;
                wsum = wsum + w;
            }
        }
    }
    // (Sharp kernels overshoot a little at edges.)
    return clamp(acc / max(wsum, 0.00001), vec4<f32>(0.0), vec4<f32>(1.0));
}

/// Canvas → output resolution with Settings → Video's downscale filter
/// (`MODE`, set when the shader is made).
fn sample_canvas(uv: vec2<f32>) -> vec4<f32> {
    let sf = vec2<f32>(textureDimensions(canvas));
    let fp = max(abs(dpdx(uv * sf)), abs(dpdy(uv * sf)));
    if (MODE == 0u) {
        return textureSampleLevel(canvas, samp, uv, 0.0);
    }
    return scaled_canvas(uv, MODE, fp);
}

/// R'G'B' → Y', Cb, Cr (Cb / Cr in -0.5…0.5) for the colour space's
/// weights (`KR`, `KB`).
fn ycbcr(c: vec3<f32>) -> vec3<f32> {
    let y = KR * c.r + (1.0 - KR - KB) * c.g + KB * c.b;
    return vec3<f32>(y, (c.b - y) / (2.0 * (1.0 - KB)), (c.r - y) / (2.0 * (1.0 - KR)));
}

@fragment
fn fs_y(in: VsOut) -> @location(0) vec4<f32> {
    let y = ycbcr(sample_canvas(in.uv).rgb).x;
    if (FULL_RANGE) {
        return vec4<f32>(y, 0.0, 0.0, 1.0);
    }
    return vec4<f32>(16.0 / 255.0 + y * (219.0 / 255.0), 0.0, 0.0, 1.0);
}

@fragment
fn fs_uv(in: VsOut) -> @location(0) vec4<f32> {
    let v = ycbcr(sample_canvas(in.uv).rgb);
    // Full range: chroma spans 0–255 around 128; limited: 16–240.
    var k = 224.0 / 255.0;
    if (FULL_RANGE) {
        k = 1.0;
    }
    return vec4<f32>(128.0 / 255.0 + v.y * k, 128.0 / 255.0 + v.z * k, 0.0, 1.0);
}
"#;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Canvas {
    Program = 0,
    Preview = 1,
}

/// One visible source to draw (bottom-to-top order within a list).
#[derive(Clone)]
pub struct PlanItem {
    pub id: u64,
    pub frame: Arc<Mutex<CapturedFrame>>,
    /// `None`: fit to the canvas.
    pub transform: Option<super::transform::Transform>,
    /// Blend with the source's own alpha (else drawn opaque).
    pub keep_alpha: bool,
    /// Native filters (display capture), folded for the shader.
    pub fx: super::native_filters::FilterParams,
    /// Nested scenes / groups this item sits in, innermost first:
    /// (that item's transform, size of the scene/group it scales).
    pub parents: Vec<(super::transform::Transform, (u32, u32))>,
    pub blend: BlendMode,
    /// Edit Transform → Scale filtering.
    pub scale: super::video::ScaleFilter,
}

/// Scene transition in progress on Program.
#[derive(Clone)]
pub struct TransitionPlan {
    /// The outgoing scene, drawn over the new one while it fades out.
    pub from: Vec<PlanItem>,
    pub start: std::time::Instant,
    pub duration: std::time::Duration,
    /// T-bar: progress set by hand instead of by time.
    pub manual: Option<f32>,
}

impl TransitionPlan {
    /// 0 → 1 over the duration.
    fn progress(&self) -> f32 {
        if let Some(t) = self.manual {
            return t.clamp(0.0, 1.0);
        }
        let d = self.duration.as_secs_f32();
        if d <= 0.0 {
            return 1.0;
        }
        (self.start.elapsed().as_secs_f32() / d).clamp(0.0, 1.0)
    }
}

/// What to draw this frame. Published by the UI, consumed by the render
/// thread, so rendering keeps going while the UI is idle or minimized.
/// An extra canvas drawn every frame: a scene recorded on its own (ISO)
/// or the vertical canvas. Converted to NV12 and read back for its FFmpeg
/// while `encode`; with `preview`, also shown in the UI.
#[derive(Clone)]
pub struct IsoPlan {
    pub key: String,
    pub items: Vec<PlanItem>,
    /// Canvas drawn on, and the size encoded (scaled from it).
    pub canvas: (u32, u32),
    pub out: (u32, u32),
    pub encode: bool,
    pub preview: bool,
    /// Cleared to transparent, not black (a source on its own keeps its
    /// alpha, like OBS's source screenshots).
    pub transparent: bool,
}

/// GPU side of one extra canvas.
struct IsoTarget {
    canvas: CanvasTarget,
    nv12: Nv12Converter,
    readback: Vec<ReadbackSlot>,
    counter: u64,
    /// Readback slot queued this frame (mapped after the submit).
    mapping: Option<usize>,
    size: (u32, u32),
    out: (u32, u32),
    /// Registered with egui (preview).
    egui: Option<egui::TextureId>,
    /// Hardware encoder rings this canvas is copied into (zero-copy
    /// recorders), opened: generation → (textures, next slot).
    hw: HashMap<u64, (Vec<wgpu::Texture>, usize)>,
    /// Drawn on transparent (`IsoPlan::transparent`) last frame.
    transparent: bool,
}

impl IsoTarget {
    fn layout(&self) -> (u32, u64, u64) {
        let row = padded_row(self.out.0);
        (
            row,
            row as u64 * self.out.1 as u64,
            row as u64 * (self.out.1 / 2) as u64,
        )
    }
}

#[derive(Clone, Default)]
pub struct RenderPlan {
    /// ISO recordings running (scene key and its items).
    pub iso: Vec<IsoPlan>,
    pub program: Vec<PlanItem>,
    /// Studio mode only.
    pub preview: Option<Vec<PlanItem>>,
    pub transition: Option<TransitionPlan>,
    /// An OBS transition (stinger, swipe…) running in the plugin host.
    pub obs_transition: Option<ObsTransitionPlan>,
    /// Scenes and groups with filters: drawn offscreen and copied to the
    /// plugin host first (their filtered frames are items in the lists
    /// above). Inner ones come before the ones containing them.
    pub containers: Vec<ContainerPlan>,
    /// Outputs with OBS's encoders run: copy Program into the plugin host's
    /// Program feed (canvas-sized) every frame.
    pub program_feed: Option<Arc<super::capture::SharedTextures>>,
    /// Names of the scenes on Program / Preview (their thumbnails are
    /// refreshed from `program` / `preview`).
    pub program_scene: Option<String>,
    pub preview_scene: Option<String>,
}

/// An OBS transition on Program: both scenes are drawn offscreen and copied
/// into the plugin host's feed textures; Program shows what the transition
/// renders from them (the outgoing scene until its first frame arrives).
#[derive(Clone)]
pub struct ObsTransitionPlan {
    pub from: Vec<PlanItem>,
    pub to: Vec<PlanItem>,
    /// Feed textures: [outgoing, incoming].
    pub feeds: Arc<super::capture::SharedTextures>,
    /// The transition's own frame, once it has one for this transition.
    pub output: Option<PlanItem>,
}

/// A scene or group with filters: its items are drawn into an offscreen
/// canvas of `size` and copied into the plugin host's feed texture, where
/// OBS filters run on it.
#[derive(Clone)]
pub struct ContainerPlan {
    /// The feed's id (keys its offscreen canvas).
    pub id: u64,
    pub items: Vec<PlanItem>,
    pub size: (u32, u32),
    pub feed: Arc<super::capture::SharedTextures>,
}

/// Offscreen canvas of a filtered scene/group and the feed texture it's
/// copied into (opened once per feed generation).
struct ContainerTarget {
    generation: u64,
    size: (u32, u32),
    canvas: CanvasTarget,
    feed: wgpu::Texture,
}

/// Where `draw` renders: a visible canvas, one of the offscreen scenes
/// for OBS transitions, or a scene thumbnail.
#[derive(Clone, Copy)]
enum Target<'a> {
    Canvas(Canvas),
    Feed(usize),
    View(&'a wgpu::TextureView),
    /// Like `View`, but cleared to transparent (a scene with filters is
    /// see-through where it has nothing, like in OBS).
    Clear(&'a wgpu::TextureView),
}

/// Width of scene thumbnails (height follows the canvas aspect).
pub const THUMB_WIDTH: u32 = 384;

/// A scene thumbnail texture (made on the UI thread, drawn by the render
/// thread while its scene is on Program or Preview).
pub struct Thumbnail {
    _texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub egui_id: egui::TextureId,
    /// Drawn at least once (until then the card shows a placeholder).
    pub drawn: AtomicBool,
}

impl Thumbnail {
    /// Make one at the canvas aspect and register it with egui.
    pub fn new(render_state: &RenderState) -> Self {
        let (cw, ch) = super::video::canvas();
        let h = ((THUMB_WIDTH as u64 * ch.max(1) as u64) / cw.max(1) as u64).clamp(1, 4096) as u32;
        let target = make_canvas(&render_state.device, "scene thumbnail", (THUMB_WIDTH, h));
        let egui_id = render_state.renderer.write().register_native_texture(
            &render_state.device,
            &target.view,
            wgpu::FilterMode::Linear,
        );
        Self {
            _texture: target.texture,
            view: target.view,
            egui_id,
            drawn: AtomicBool::new(false),
        }
    }
}

/// Uniform slot stride (wgpu's minimum dynamic-offset alignment).
const DRAW_STRIDE: u64 = 256;
/// Most quads drawn per frame (all canvases together).
const MAX_DRAWS: u64 = 1024;
const QUAD_BYTES: u64 = 176;

struct CanvasTarget {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

/// A source's GPU image: either our own texture filled from CPU pixels, or
/// (zero-copy) the capture's shared texture ring opened directly.
struct SourceTexture {
    size: (u32, u32),
    seq: u64,
    /// Shared-ring generation (0 = CPU-uploaded texture).
    generation: u64,
    /// CPU path: the texture we upload into.
    cpu_texture: Option<wgpu::Texture>,
    /// Zero-copy path: keeps the imported textures alive.
    _shared: Vec<wgpu::Texture>,
    /// One bind group per texture; `active` is the one to draw.
    bind_groups: Vec<wgpu::BindGroup>,
    active: usize,
}

/// GPU time of each compositor frame (Stats panel), from two timestamps
/// around the frame's commands. Needs the device's TIMESTAMP_QUERY feature
/// (requested in main.rs when the GPU has it); without it, no GPU time.
/// Read back a few frames later without waiting: a small ring of buffers.
struct GpuTimer {
    queries: wgpu::QuerySet,
    /// Resolved timestamps, one 256-byte block per slot.
    resolve: wgpu::Buffer,
    slots: Vec<(wgpu::Buffer, Arc<AtomicU8>)>,
    /// Nanoseconds per timestamp tick.
    period_ns: f64,
    next: usize,
    /// The slot this frame writes (between `begin` and `end`).
    current: Option<usize>,
    /// Frame GPU times read back since the last `take` (ms).
    done: Vec<f64>,
}

const TIMER_SLOTS: usize = 4;

impl GpuTimer {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("frame gpu time"),
            ty: wgpu::QueryType::Timestamp,
            count: (TIMER_SLOTS * 2) as u32,
        });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame gpu time resolve"),
            size: wgpu::QUERY_RESOLVE_BUFFER_ALIGNMENT * TIMER_SLOTS as u64,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let slots = (0..TIMER_SLOTS)
            .map(|_| {
                (
                    device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("frame gpu time readback"),
                        size: 16,
                        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                        mapped_at_creation: false,
                    }),
                    Arc::new(AtomicU8::new(SLOT_FREE)),
                )
            })
            .collect();
        Some(Self {
            queries,
            resolve,
            slots,
            period_ns: queue.get_timestamp_period() as f64,
            next: 0,
            current: None,
            done: Vec::new(),
        })
    }

    /// First timestamp of the frame (skipped while every slot is in use).
    fn begin(&mut self, encoder: &mut wgpu::CommandEncoder) {
        self.current = None;
        let i = self.next;
        if self.slots[i].1.load(Ordering::Acquire) != SLOT_FREE {
            return;
        }
        encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("frame start"),
            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                query_set: &self.queries,
                beginning_of_pass_write_index: Some((i * 2) as u32),
                end_of_pass_write_index: None,
            }),
        });
        self.current = Some(i);
    }

    /// Last timestamp, and the copy to the slot's readback buffer.
    fn end(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let Some(i) = self.current else {
            return;
        };
        encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("frame end"),
            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                query_set: &self.queries,
                beginning_of_pass_write_index: None,
                end_of_pass_write_index: Some((i * 2 + 1) as u32),
            }),
        });
        let offset = wgpu::QUERY_RESOLVE_BUFFER_ALIGNMENT * i as u64;
        let range = (i * 2) as u32..(i * 2 + 2) as u32;
        encoder.resolve_query_set(&self.queries, range, &self.resolve, offset);
        encoder.copy_buffer_to_buffer(&self.resolve, offset, &self.slots[i].0, 0, 16);
    }

    /// After the submit: map this frame's slot; read finished ones.
    fn after_submit(&mut self, device: &wgpu::Device) {
        if let Some(i) = self.current.take() {
            let state = self.slots[i].1.clone();
            state.store(SLOT_PENDING, Ordering::Release);
            self.slots[i]
                .0
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    state.store(
                        if result.is_ok() {
                            SLOT_READY
                        } else {
                            SLOT_FREE
                        },
                        Ordering::Release,
                    );
                });
            self.next = (i + 1) % TIMER_SLOTS;
        }
        let _ = device.poll(wgpu::Maintain::Poll);
        for (buffer, state) in &self.slots {
            if state.load(Ordering::Acquire) != SLOT_READY {
                continue;
            }
            {
                let data = buffer.slice(..).get_mapped_range();
                let t0 = u64::from_le_bytes(data[0..8].try_into().unwrap_or([0; 8]));
                let t1 = u64::from_le_bytes(data[8..16].try_into().unwrap_or([0; 8]));
                if t1 > t0 {
                    let ms = (t1 - t0) as f64 * self.period_ns / 1e6;
                    // A wild value (timer reset, GPU clock change) isn't a frame.
                    if ms < 1000.0 {
                        self.done.push(ms);
                    }
                }
            }
            buffer.unmap();
            state.store(SLOT_FREE, Ordering::Release);
        }
    }
}

const SLOT_FREE: u8 = 0;
const SLOT_PENDING: u8 = 1;
const SLOT_READY: u8 = 2;

/// GPU → CPU copy of one NV12 frame. A ring of these lets the GPU fill frame N
/// while we read frame N-1, so readback never stalls rendering.
struct ReadbackSlot {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    order: u64,
}
const READBACK_SLOTS: usize = 3;

struct Nv12Converter {
    y_tex: wgpu::Texture,
    y_view: wgpu::TextureView,
    uv_tex: wgpu::Texture,
    uv_view: wgpu::TextureView,
    y_pipeline: wgpu::RenderPipeline,
    uv_pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
}

pub struct GpuCompositor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// One per blend mode (`BlendMode::ALL` order).
    pipelines: Vec<wgpu::RenderPipeline>,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    canvases: [CanvasTarget; 2],
    /// egui texture ids of the canvases (registered once on the UI thread).
    pub egui_ids: [egui::TextureId; 2],
    /// Whether the last render drew anything into each canvas.
    pub has_content: [bool; 2],
    /// When this render was due (set by the render loop); time-stamped
    /// captures pick the frame shown `CONTENT_DELAY` before it.
    pub tick_at: Option<std::time::Instant>,
    /// Per time-stamped source: when the screen showed the frame used last.
    pub chosen: HashMap<u64, std::time::Instant>,
    sources: HashMap<u64, SourceTexture>,
    nv12: Nv12Converter,
    readback: Vec<ReadbackSlot>,
    readback_counter: u64,
    /// ISO recordings' and the vertical canvas's targets, by key.
    iso: HashMap<String, IsoTarget>,
    /// Registers preview textures of extra canvases with egui.
    render_state: RenderState,
    /// D3D12 handle for opening the capture's shared textures (zero-copy).
    interop: Option<interop::D3d12Interop>,
    /// Hardware-encoder canvas ring (opened from the encoder's D3D11 device):
    /// (generation, textures).
    hw_ring: Option<(u64, Vec<wgpu::Texture>)>,
    /// OBS transitions: offscreen outgoing/incoming scenes, and the plugin
    /// host's feed textures they're copied into: (generation, textures).
    feed_canvases: Option<[CanvasTarget; 2]>,
    /// Scenes / groups with filters, by feed id.
    container_targets: HashMap<u64, ContainerTarget>,
    /// The plugin host's Program feed, opened: (generation, texture).
    program_feed: Option<(u64, wgpu::Texture)>,
    feed_targets: Option<(u64, Vec<wgpu::Texture>)>,
    hw_counter: usize,
    /// Per-draw quads (dynamic offsets), so one source can be drawn with
    /// different transforms on Program, Preview and during transitions.
    draw_uniforms: wgpu::Buffer,
    draw_cursor: u64,
    /// Canvas size (base resolution) these textures were made for.
    base: (u32, u32),
    /// NV12 / encoder size (output resolution).
    out: (u32, u32),
    /// GPU time per frame (when the GPU can time stamp).
    timer: Option<GpuTimer>,
    /// See `set_iso_outputs` / `take_iso_hw_slots`.
    iso_rings: HashMap<String, Vec<Arc<super::capture::SharedTextures>>>,
    iso_cpu: HashSet<String>,
    iso_hw_slots: Vec<(u64, usize)>,
}

impl GpuCompositor {
    /// Create on the UI thread (registers the canvases with egui), then move
    /// to the render thread.
    pub fn new(render_state: &RenderState) -> Self {
        let device = render_state.device.clone();
        let queue = render_state.queue.clone();

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compositor shader"),
            source: wgpu::ShaderSource::Wgsl(COMPOSITE_SHADER.into()),
        });

        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("compositor source layout"),
            entries: &[
                texture_entry(0),
                sampler_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(QUAD_BYTES),
                    },
                    count: None,
                },
            ],
        });

        let pipelines = BlendMode::ALL
            .iter()
            .map(|mode| {
                make_pipeline(
                    &device,
                    "compositor pipeline",
                    &layout,
                    &shader,
                    "vs_main",
                    "fs_main",
                    CANVAS_FORMAT,
                    wgpu::PrimitiveTopology::TriangleStrip,
                    Some(mode.state()),
                )
            })
            .collect();

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("compositor sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let base = super::video::canvas();
        let out = super::video::output();
        let canvases = [
            make_canvas(&device, "program canvas", base),
            make_canvas(&device, "preview canvas", base),
        ];
        let egui_ids = {
            let mut renderer = render_state.renderer.write();
            [
                renderer.register_native_texture(
                    &device,
                    &canvases[0].view,
                    wgpu::FilterMode::Linear,
                ),
                renderer.register_native_texture(
                    &device,
                    &canvases[1].view,
                    wgpu::FilterMode::Linear,
                ),
            ]
        };

        let nv12 = Nv12Converter::new(
            &device,
            &canvases[Canvas::Program as usize].texture,
            &sampler,
            out,
            super::video::downscale(),
        );

        // Zero-copy capture needs wgpu on DX12 (to open D3D11 shared handles).
        let interop = interop::D3d12Interop::from_wgpu(&device);
        GPU_INTEROP.store(interop.is_some(), Ordering::Relaxed);
        if let Ok(mut luid) = ADAPTER_LUID.lock() {
            *luid = interop.as_ref().map(|i| i.adapter_luid());
        }
        // A game in focus mustn't starve the compositor (see gpu_priority).
        let prio = super::gpu_priority::raise(interop.as_ref().map(|i| i.adapter_luid()));
        eprintln!("GPU priority: {prio}");
        if let Ok(mut p) = GPU_PRIORITY.lock() {
            *p = prio;
        }

        let draw_uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("draw quads"),
            size: DRAW_STRIDE * MAX_DRAWS,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            device,
            queue,
            pipelines,
            layout,
            sampler,
            canvases,
            egui_ids,
            has_content: [false; 2],
            tick_at: None,
            chosen: HashMap::new(),
            sources: HashMap::new(),
            nv12,
            readback: Vec::new(),
            readback_counter: 0,
            iso: HashMap::new(),
            render_state: render_state.clone(),
            interop,
            hw_ring: None,
            hw_counter: 0,
            feed_canvases: None,
            feed_targets: None,
            container_targets: HashMap::new(),
            program_feed: None,
            draw_uniforms,
            draw_cursor: 0,
            base,
            out,
            timer: None,
            iso_rings: HashMap::new(),
            iso_cpu: HashSet::new(),
            iso_hw_slots: Vec::new(),
        }
        .with_timer()
    }

    fn with_timer(mut self) -> Self {
        self.timer = GpuTimer::new(&self.device, &self.queue);
        self
    }

    /// GPU times (ms) of the frames finished since the last call; `None`
    /// when this GPU can't measure them.
    pub fn take_gpu_times(&mut self) -> Option<Vec<f64>> {
        self.timer.as_mut().map(|t| std::mem::take(&mut t.done))
    }

    /// Bytes per NV12 row in the readback buffer, and the Y plane's size.
    fn readback_layout(&self) -> (u32, u64, u64) {
        let row = padded_row(self.out.0);
        let y = row as u64 * self.out.1 as u64;
        let uv = row as u64 * (self.out.1 / 2) as u64;
        (row, y, uv)
    }

    /// LUID of the GPU wgpu runs on (DX12 only), so the hardware encoder can
    /// create its D3D11 device on the same adapter.
    pub fn adapter_luid(&self) -> Option<(u32, i32)> {
        self.interop.as_ref().map(|i| i.adapter_luid())
    }

    /// Upload new source frames and render Program (and Preview, if planned).
    /// With `encode`, also converts Program to NV12 and queues a readback.
    /// Upload new source frames and render Program (and Preview, if planned).
    ///
    /// - `encode`: also convert Program to NV12 and queue a CPU readback
    ///   (software / fallback encoders).
    /// - `hw_ring`: also copy Program into the hardware encoder's shared ring;
    ///   returns the slot written, once the GPU has finished it.
    pub fn render(
        &mut self,
        plan: &RenderPlan,
        encode: bool,
        hw_ring: Option<&super::capture::SharedTextures>,
    ) -> Option<usize> {
        self.set_readback(encode);
        let hw_targets = hw_ring.and_then(|ring| self.ensure_hw_ring(ring));

        let obs = plan.obs_transition.as_ref();
        let all = plan
            .program
            .iter()
            .chain(plan.preview.iter().flatten())
            .chain(plan.transition.iter().flat_map(|t| t.from.iter()))
            .chain(plan.containers.iter().flat_map(|c| c.items.iter()))
            .chain(plan.iso.iter().flat_map(|p| p.items.iter()))
            .chain(
                obs.into_iter()
                    .flat_map(|o| o.from.iter().chain(o.to.iter()).chain(o.output.iter())),
            );
        for item in all.clone() {
            self.upload(item);
        }
        // Free textures of sources that aren't drawn anymore.
        let alive: HashSet<u64> = all.map(|i| i.id).collect();
        self.sources.retain(|id, _| alive.contains(id));

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("compositor frame"),
            });
        if let Some(t) = self.timer.as_mut() {
            t.begin(&mut encoder);
        }

        self.draw_cursor = 0;
        let fading = plan
            .transition
            .as_ref()
            .map(|t| (t.from.as_slice(), 1.0 - t.progress()))
            .filter(|(_, o)| *o > 0.0);
        // OBS transition: both scenes offscreen → the helper's feeds;
        // Program shows the transition's output.
        let feeds_ready = obs.is_some_and(|o| self.ensure_feeds(&o.feeds));
        let mut fed = self.draw_containers(&mut encoder, &plan.containers);
        let program_items: &[PlanItem] = match obs {
            Some(o) if feeds_ready => {
                self.draw(&mut encoder, Target::Feed(0), &o.from, None);
                self.draw(&mut encoder, Target::Feed(1), &o.to, None);
                self.copy_feeds(&mut encoder);
                fed = true;
                match &o.output {
                    Some(out) => std::slice::from_ref(out),
                    None => &o.from,
                }
            }
            _ => &plan.program,
        };
        self.has_content[Canvas::Program as usize] = self.draw(
            &mut encoder,
            Target::Canvas(Canvas::Program),
            program_items,
            fading,
        );
        self.has_content[Canvas::Preview as usize] = match &plan.preview {
            Some(items) => self.draw(&mut encoder, Target::Canvas(Canvas::Preview), items, None),
            None => false,
        };

        let mut mapping = None;
        if encode {
            self.nv12.encode(&mut encoder);
            if let Some(i) = self
                .readback
                .iter()
                .position(|s| s.state.load(Ordering::Acquire) == SLOT_FREE)
            {
                let (row, y_bytes, _) = self.readback_layout();
                let (ow, oh) = self.out;
                let slot = &mut self.readback[i];
                copy_plane(&mut encoder, &self.nv12.y_tex, &slot.buffer, 0, ow, oh, row);
                copy_plane(
                    &mut encoder,
                    &self.nv12.uv_tex,
                    &slot.buffer,
                    y_bytes,
                    ow / 2,
                    oh / 2,
                    row,
                );
                slot.state.store(SLOT_PENDING, Ordering::Release);
                self.readback_counter += 1;
                slot.order = self.readback_counter;
                mapping = Some(i);
            }
        }

        // ISO recordings: each scene into its own canvas → NV12 → readback.
        let mut iso = std::mem::take(&mut self.iso);
        self.iso_hw_slots.clear();
        // Gone, or a new size / preview: dropped (and made again).
        let stale: Vec<String> = iso
            .iter()
            .filter(|(k, t)| {
                !plan.iso.iter().any(|p| {
                    &p.key == *k
                        && p.canvas == t.size
                        && p.out == t.out
                        && p.preview == t.egui.is_some()
                })
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in stale {
            if let Some(t) = iso.remove(&k) {
                if let Some(id) = t.egui {
                    self.render_state.renderer.write().free_texture(&id);
                }
            }
        }
        for p in &plan.iso {
            if !iso.contains_key(&p.key) {
                let t = self.new_iso_target(p.canvas, p.out, p.preview);
                iso.insert(p.key.clone(), t);
            }
            let Some(t) = iso.get_mut(&p.key) else {
                continue;
            };
            t.transparent = p.transparent;
            let target = if p.transparent {
                Target::Clear(&t.canvas.view)
            } else {
                Target::View(&t.canvas.view)
            };
            self.draw(&mut encoder, target, &p.items, None);
            t.mapping = None;
            // Zero-copy recorders: the canvas into each one's ring.
            let rings = self.iso_rings.get(&p.key).cloned().unwrap_or_default();
            t.hw.retain(|g, _| rings.iter().any(|r| r.generation == *g));
            if p.encode {
                for ring in &rings {
                    if (ring.width, ring.height) != t.size || ring.handles.is_empty() {
                        continue;
                    }
                    if !t.hw.contains_key(&ring.generation) {
                        let Some(interop) = self.interop.as_ref() else {
                            continue;
                        };
                        let opened: Result<Vec<_>, String> = ring
                            .handles
                            .iter()
                            .map(|&h| {
                                interop.import(
                                    &self.device,
                                    h,
                                    ring.width,
                                    ring.height,
                                    CANVAS_RAW_FORMAT,
                                    wgpu::TextureUsages::COPY_DST,
                                )
                            })
                            .collect();
                        match opened {
                            Ok(textures) => {
                                t.hw.insert(ring.generation, (textures, 0));
                            }
                            Err(e) => {
                                eprintln!("couldn't open an ISO encoder ring: {e}");
                                continue;
                            }
                        }
                    }
                    let Some((textures, next)) = t.hw.get_mut(&ring.generation) else {
                        continue;
                    };
                    let slot = *next % textures.len();
                    *next = next.wrapping_add(1);
                    encoder.copy_texture_to_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &t.canvas.texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::TexelCopyTextureInfo {
                            texture: &textures[slot],
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::Extent3d {
                            width: t.size.0,
                            height: t.size.1,
                            depth_or_array_layers: 1,
                        },
                    );
                    self.iso_hw_slots.push((ring.generation, slot));
                }
            }
            // NV12 readback only for recorders FFmpeg encodes for.
            if !p.encode || !self.iso_cpu.contains(&p.key) {
                continue;
            }
            t.nv12.encode(&mut encoder);
            if let Some(i) = t
                .readback
                .iter()
                .position(|s| s.state.load(Ordering::Acquire) == SLOT_FREE)
            {
                let (row, y_bytes, _) = t.layout();
                let (ow, oh) = t.out;
                let slot = &mut t.readback[i];
                copy_plane(&mut encoder, &t.nv12.y_tex, &slot.buffer, 0, ow, oh, row);
                copy_plane(
                    &mut encoder,
                    &t.nv12.uv_tex,
                    &slot.buffer,
                    y_bytes,
                    ow / 2,
                    oh / 2,
                    row,
                );
                slot.state.store(SLOT_PENDING, Ordering::Release);
                t.counter += 1;
                slot.order = t.counter;
                t.mapping = Some(i);
            }
        }
        self.iso = iso;

        // Outputs in the plugin host: Program into its feed.
        if self.copy_program_feed(&mut encoder, plan.program_feed.as_deref()) {
            fed = true;
        }

        // Hardware encoder: GPU copy of the canvas into the shared ring.
        let mut hw_slot = None;
        if let Some(count) = hw_targets {
            let slot = self.hw_counter % count;
            self.hw_counter = self.hw_counter.wrapping_add(1);
            if let Some((_, targets)) = &self.hw_ring {
                // Same bytes; the ring is the non-sRGB twin of the canvas format.
                encoder.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.canvases[Canvas::Program as usize].texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: &targets[slot],
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d {
                        width: self.base.0,
                        height: self.base.1,
                        depth_or_array_layers: 1,
                    },
                );
                hw_slot = Some(slot);
            }
        }

        if let Some(t) = self.timer.as_mut() {
            t.end(&mut encoder);
        }
        self.queue.submit(Some(encoder.finish()));
        if let Some(t) = self.timer.as_mut() {
            t.after_submit(&self.device);
        }

        if hw_slot.is_some() || fed || !self.iso_hw_slots.is_empty() {
            // The encoder / plugin host read these from another API (D3D11),
            // so the copies must be complete before they look.
            if !wait_queue(&self.device, &self.queue, std::time::Duration::from_secs(2)) {
                eprintln!("GPU busy for 2 s (another program has its priority?)");
            }
        }

        for t in self.iso.values() {
            if let Some(i) = t.mapping {
                let state = t.readback[i].state.clone();
                t.readback[i]
                    .buffer
                    .slice(..)
                    .map_async(wgpu::MapMode::Read, move |result| {
                        state.store(
                            if result.is_ok() {
                                SLOT_READY
                            } else {
                                SLOT_FREE
                            },
                            Ordering::Release,
                        );
                    });
            }
        }
        // Map after the submit that contains the copy.
        if let Some(i) = mapping {
            let state = self.readback[i].state.clone();
            self.readback[i]
                .buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    state.store(
                        if result.is_ok() {
                            SLOT_READY
                        } else {
                            SLOT_FREE
                        },
                        Ordering::Release,
                    );
                });
        }
        hw_slot
    }

    /// A canvas's pixels (RGBA, sRGB, no padding) for screenshots. Waits
    /// for the GPU.
    pub fn read_canvas(&self, canvas: Canvas) -> Option<(u32, u32, Vec<u8>)> {
        self.read_texture(&self.canvases[canvas as usize].texture, self.base)
    }

    /// An extra canvas's pixels (see `read_canvas`), once it has been
    /// drawn: `None` until the plan that adds it has been rendered.
    pub fn read_extra(&self, key: &str) -> Option<(u32, u32, Vec<u8>)> {
        let t = self.iso.get(key)?;
        let (w, h, mut px) = self.read_texture(&t.canvas.texture, t.size)?;
        // The canvas holds premultiplied colour; images want it straight.
        if t.transparent {
            for p in px.chunks_exact_mut(4) {
                let a = p[3] as u32;
                if a > 0 && a < 255 {
                    for c in &mut p[..3] {
                        *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
        }
        Some((w, h, px))
    }

    fn read_texture(&self, texture: &wgpu::Texture, (w, h): (u32, u32)) -> Option<(u32, u32, Vec<u8>)> {
        let row = (w * 4).div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screenshot"),
            size: row as u64 * h as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("screenshot"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r.is_ok());
        });
        if !wait_mapped(&self.device, &rx, std::time::Duration::from_secs(5)) {
            return None;
        }
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        {
            let data = slice.get_mapped_range();
            for y in 0..h as usize {
                let start = y * row as usize;
                out.extend_from_slice(&data[start..start + w as usize * 4]);
            }
        }
        buffer.unmap();
        Some((w, h, out))
    }

    /// A thumbnail's pixels (RGBA, sRGB, no padding), to keep it between
    /// runs. Waits for the GPU.
    pub fn read_thumbnail(
        render_state: &RenderState,
        thumb: &Thumbnail,
    ) -> Option<(u32, u32, Vec<u8>)> {
        let texture = &thumb._texture;
        let (w, h) = (texture.width(), texture.height());
        let device = &render_state.device;
        let row = (w * 4).div_ceil(256) * 256;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("thumbnail readback"),
            size: row as u64 * h as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("thumbnail readback"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        render_state.queue.submit(Some(encoder.finish()));
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r.is_ok());
        });
        if !wait_mapped(device, &rx, std::time::Duration::from_secs(3)) {
            return None;
        }
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        {
            let data = slice.get_mapped_range();
            for y in 0..h as usize {
                let start = y * row as usize;
                out.extend_from_slice(&data[start..start + w as usize * 4]);
            }
        }
        buffer.unmap();
        Some((w, h, out))
    }

    /// Redraw scene thumbnails from the items of the last `render` (their
    /// sources are already uploaded). Each clip-space quad lands at the
    /// same place on the smaller target. Marks the ones drawn.
    pub fn draw_thumbnails(&mut self, jobs: &[(&Thumbnail, &[PlanItem])]) {
        if jobs.is_empty() {
            return;
        }
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("scene thumbnails"),
            });
        for (thumb, items) in jobs {
            self.draw(&mut encoder, Target::View(&thumb.view), items, None);
            thumb.drawn.store(true, Ordering::Relaxed);
        }
        self.queue.submit(Some(encoder.finish()));
    }

    /// Open the hardware encoder's ring (once per generation). Returns its size.
    fn ensure_hw_ring(&mut self, ring: &super::capture::SharedTextures) -> Option<usize> {
        if self.hw_ring.as_ref().map(|(g, _)| *g) != Some(ring.generation) {
            // A ring made for another canvas size can't take our copy.
            if (ring.width, ring.height) != self.base {
                self.hw_ring = None;
                return None;
            }
            let interop = self.interop.as_ref()?;
            let opened: Result<Vec<_>, String> = ring
                .handles
                .iter()
                .map(|&h| {
                    interop.import(
                        &self.device,
                        h,
                        ring.width,
                        ring.height,
                        CANVAS_RAW_FORMAT,
                        wgpu::TextureUsages::COPY_DST,
                    )
                })
                .collect();
            match opened {
                Ok(textures) => self.hw_ring = Some((ring.generation, textures)),
                Err(e) => {
                    eprintln!("couldn't open hardware encoder ring: {e}");
                    self.hw_ring = None;
                    return None;
                }
            }
        }
        self.hw_ring.as_ref().map(|(_, t)| t.len())
    }

    /// Copy the Program canvas into the plugin host's Program feed (opened
    /// once per generation). True if copied.
    fn copy_program_feed(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        feed: Option<&super::capture::SharedTextures>,
    ) -> bool {
        let Some(feed) = feed else {
            self.program_feed = None;
            return false;
        };
        if (feed.width, feed.height) != self.base || feed.handles.len() != 1 {
            return false;
        }
        if self.program_feed.as_ref().map(|(g, _)| *g) != Some(feed.generation) {
            let Some(interop) = self.interop.as_ref() else {
                return false;
            };
            match interop.import(
                &self.device,
                feed.handles[0],
                feed.width,
                feed.height,
                CANVAS_RAW_FORMAT,
                wgpu::TextureUsages::COPY_DST,
            ) {
                Ok(t) => self.program_feed = Some((feed.generation, t)),
                Err(e) => {
                    eprintln!("couldn't open the Program feed: {e}");
                    self.program_feed = None;
                    return false;
                }
            }
        }
        let Some((_, target)) = &self.program_feed else {
            return false;
        };
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.canvases[Canvas::Program as usize].texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyTextureInfo {
                texture: target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::Extent3d {
                width: self.base.0,
                height: self.base.1,
                depth_or_array_layers: 1,
            },
        );
        true
    }

    /// Scenes / groups with filters: draw each offscreen and copy it into
    /// its feed texture in the plugin host. True if any was copied (the
    /// helper reads them through D3D11, so the frame must be waited for).
    fn draw_containers(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        containers: &[ContainerPlan],
    ) -> bool {
        // Taken out while drawing (`draw` borrows `self`).
        let mut targets = std::mem::take(&mut self.container_targets);
        targets.retain(|id, _| containers.iter().any(|c| c.id == *id));
        let mut copied = false;
        for c in containers {
            let feed = &c.feed;
            if (feed.width, feed.height) != c.size || feed.handles.len() != 1 {
                continue;
            }
            let stale = targets.get(&c.id).map_or(true, |t| {
                t.generation != feed.generation || t.size != c.size
            });
            if stale {
                targets.remove(&c.id);
                let Some(interop) = self.interop.as_ref() else {
                    continue;
                };
                match interop.import(
                    &self.device,
                    feed.handles[0],
                    feed.width,
                    feed.height,
                    CANVAS_RAW_FORMAT,
                    wgpu::TextureUsages::COPY_DST,
                ) {
                    Ok(tex) => {
                        targets.insert(
                            c.id,
                            ContainerTarget {
                                generation: feed.generation,
                                size: c.size,
                                canvas: make_canvas(&self.device, "filtered scene", c.size),
                                feed: tex,
                            },
                        );
                    }
                    Err(e) => {
                        eprintln!("couldn't open a scene feed: {e}");
                        continue;
                    }
                }
            }
            let Some(t) = targets.get(&c.id) else {
                continue;
            };
            self.draw(encoder, Target::Clear(&t.canvas.view), &c.items, None);
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &t.canvas.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &t.feed,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: c.size.0,
                    height: c.size.1,
                    depth_or_array_layers: 1,
                },
            );
            copied = true;
        }
        self.container_targets = targets;
        copied
    }

    /// Offscreen scene canvases and the plugin host's feed textures (opened
    /// once per generation). False if they can't be used.
    fn ensure_feeds(&mut self, feeds: &super::capture::SharedTextures) -> bool {
        if (feeds.width, feeds.height) != self.base || feeds.handles.len() != 2 {
            return false;
        }
        if self.feed_targets.as_ref().map(|(g, _)| *g) != Some(feeds.generation) {
            let Some(interop) = self.interop.as_ref() else {
                return false;
            };
            let opened: Result<Vec<_>, String> = feeds
                .handles
                .iter()
                .map(|&h| {
                    interop.import(
                        &self.device,
                        h,
                        feeds.width,
                        feeds.height,
                        CANVAS_RAW_FORMAT,
                        wgpu::TextureUsages::COPY_DST,
                    )
                })
                .collect();
            match opened {
                Ok(t) => self.feed_targets = Some((feeds.generation, t)),
                Err(e) => {
                    eprintln!("couldn't open the OBS transition feeds: {e}");
                    self.feed_targets = None;
                    return false;
                }
            }
        }
        if self.feed_canvases.is_none() {
            self.feed_canvases = Some([
                make_canvas(&self.device, "transition from", self.base),
                make_canvas(&self.device, "transition to", self.base),
            ]);
        }
        true
    }

    /// Copy the offscreen scenes into the feed textures.
    fn copy_feeds(&self, encoder: &mut wgpu::CommandEncoder) {
        let (Some(canvases), Some((_, targets))) = (&self.feed_canvases, &self.feed_targets) else {
            return;
        };
        for (canvas, target) in canvases.iter().zip(targets) {
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &canvas.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: target,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: self.base.0,
                    height: self.base.1,
                    depth_or_array_layers: 1,
                },
            );
        }
    }

    /// Readback buffers (~10 MB) exist only while encoding.
    fn set_readback(&mut self, on: bool) {
        if on && self.readback.is_empty() {
            let (_, y_bytes, uv_bytes) = self.readback_layout();
            self.readback = (0..READBACK_SLOTS)
                .map(|_| ReadbackSlot {
                    buffer: self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("nv12 readback"),
                        size: y_bytes + uv_bytes,
                        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    }),
                    state: Arc::new(AtomicU8::new(SLOT_FREE)),
                    order: 0,
                })
                .collect();
        } else if !on && !self.readback.is_empty() {
            self.readback.clear();
        }
    }

    fn new_iso_target(&self, size: (u32, u32), out: (u32, u32), preview: bool) -> IsoTarget {
        let size = (size.0.max(2) & !1, size.1.max(2) & !1);
        let out = (out.0.max(2) & !1, out.1.max(2) & !1);
        let canvas = make_canvas(&self.device, "extra canvas", size);
        let nv12 = Nv12Converter::new(
            &self.device,
            &canvas.texture,
            &self.sampler,
            out,
            super::video::downscale(),
        );
        let row = padded_row(out.0) as u64;
        let (y_bytes, uv_bytes) = (row * out.1 as u64, row * (out.1 / 2) as u64);
        let readback = (0..READBACK_SLOTS + 1)
            .map(|_| ReadbackSlot {
                buffer: self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("iso readback"),
                    size: y_bytes + uv_bytes,
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                state: Arc::new(AtomicU8::new(SLOT_FREE)),
                order: 0,
            })
            .collect();
        let egui = preview.then(|| {
            self.render_state.renderer.write().register_native_texture(
                &self.device,
                &canvas.view,
                wgpu::FilterMode::Linear,
            )
        });
        IsoTarget {
            canvas,
            nv12,
            readback,
            counter: 0,
            mapping: None,
            size,
            out,
            egui,
            hw: HashMap::new(),
            transparent: false,
        }
    }

    /// Before `render`: per extra canvas (plan key), the hardware encoder
    /// rings to copy it into, and the canvases whose NV12 is read back
    /// (recorders that FFmpeg encodes for). A canvas in neither is drawn
    /// (its preview) but not converted or read back.
    pub fn set_iso_outputs(
        &mut self,
        rings: HashMap<String, Vec<Arc<super::capture::SharedTextures>>>,
        cpu: HashSet<String>,
    ) {
        self.iso_rings = rings;
        self.iso_cpu = cpu;
    }

    /// Ring slots written by the last `render`: (ring generation, slot).
    pub fn take_iso_hw_slots(&mut self) -> Vec<(u64, usize)> {
        std::mem::take(&mut self.iso_hw_slots)
    }

    /// Preview textures of extra canvases: key → (egui texture, size).
    pub fn iso_previews(&self) -> Vec<(String, egui::TextureId, (u32, u32))> {
        self.iso
            .iter()
            .filter_map(|(k, t)| Some((k.clone(), t.egui?, t.size)))
            .collect()
    }

    /// Finished ISO frames (tightly packed NV12), oldest first, by key.
    pub fn take_iso_frames(&mut self) -> Vec<(String, Vec<u8>)> {
        if self.iso.is_empty() {
            return Vec::new();
        }
        let _ = self.device.poll(wgpu::Maintain::Poll);
        let mut out = Vec::new();
        for (key, t) in &self.iso {
            let (row, y_bytes, _) = t.layout();
            let (ow, oh) = (t.out.0 as usize, t.out.1 as usize);
            let row = row as usize;
            let mut ready: Vec<usize> = (0..t.readback.len())
                .filter(|&i| t.readback[i].state.load(Ordering::Acquire) == SLOT_READY)
                .collect();
            ready.sort_by_key(|&i| t.readback[i].order);
            for i in ready {
                let slot = &t.readback[i];
                {
                    let view = slot.buffer.slice(..).get_mapped_range();
                    let mut frame = Vec::with_capacity(ow * oh * 3 / 2);
                    for y in 0..oh {
                        let start = y * row;
                        frame.extend_from_slice(&view[start..start + ow]);
                    }
                    let uv_base = y_bytes as usize;
                    for y in 0..oh / 2 {
                        let start = uv_base + y * row;
                        frame.extend_from_slice(&view[start..start + ow]);
                    }
                    out.push((key.clone(), frame));
                }
                slot.buffer.unmap();
                slot.state.store(SLOT_FREE, Ordering::Release);
            }
        }
        out
    }

    /// Newest finished frame as tightly packed NV12, if any.
    pub fn take_nv12(&mut self) -> Option<Vec<u8>> {
        if self.readback.is_empty() {
            return None;
        }
        // Drive pending map callbacks without blocking.
        let _ = self.device.poll(wgpu::Maintain::Poll);

        let mut ready: Vec<usize> = (0..self.readback.len())
            .filter(|&i| self.readback[i].state.load(Ordering::Acquire) == SLOT_READY)
            .collect();
        ready.sort_by_key(|&i| self.readback[i].order);

        let (row, y_bytes, _) = self.readback_layout();
        let (ow, oh) = (self.out.0 as usize, self.out.1 as usize);
        let row = row as usize;
        let mut newest = None;
        for i in ready {
            let slot = &self.readback[i];
            {
                let view = slot.buffer.slice(..).get_mapped_range();
                let mut out = Vec::with_capacity(ow * oh * 3 / 2);
                // Strip the 256-byte row padding from both planes.
                for y in 0..oh {
                    let start = y * row;
                    out.extend_from_slice(&view[start..start + ow]);
                }
                let uv_base = y_bytes as usize;
                for y in 0..oh / 2 {
                    let start = uv_base + y * row;
                    out.extend_from_slice(&view[start..start + ow]);
                }
                newest = Some(out);
            }
            slot.buffer.unmap();
            slot.state.store(SLOT_FREE, Ordering::Release);
        }
        newest
    }

    fn upload(&mut self, item: &PlanItem) {
        let Ok(frame) = item.frame.try_lock() else {
            return;
        };
        let (w, h) = (frame.width, frame.height);
        if w == 0 || h == 0 {
            return;
        }

        // Zero-copy: just point at the newest slot of the shared ring.
        if let Some(shared) = frame.shared.clone() {
            let current = self.sources.get(&item.id).map(|s| s.generation);
            if current != Some(shared.generation) {
                match self.import_shared(&shared) {
                    Ok(src) => {
                        self.sources.insert(item.id, src);
                    }
                    Err(e) => {
                        // Tell captures to fall back to CPU frames from now on.
                        eprintln!("zero-copy import failed, falling back to CPU path: {e}");
                        GPU_INTEROP.store(false, Ordering::Relaxed);
                        self.interop = None;
                        return;
                    }
                }
            }
            let slot = match pick_by_time(&frame.times, self.tick_at) {
                Some((slot, shown)) => {
                    self.chosen.insert(item.id, shown);
                    slot
                }
                None => frame.slot,
            };
            if let Some(src) = self.sources.get_mut(&item.id) {
                src.active = slot.min(src.bind_groups.len().saturating_sub(1));
                src.seq = frame.seq;
            }
            return;
        }

        // CPU path: upload pixels when they changed.
        if frame.data.len() < (w * h * 4) as usize {
            return;
        }
        let fresh = self
            .sources
            .get(&item.id)
            .map(|s| s.seq == frame.seq && s.generation == 0)
            .unwrap_or(false);
        if fresh {
            return;
        }
        let reusable = self
            .sources
            .get(&item.id)
            .map(|s| s.size == (w, h) && s.cpu_texture.is_some())
            .unwrap_or(false);
        if !reusable {
            let tex = self.make_cpu_source(w, h);
            self.sources.insert(item.id, tex);
        }
        let Some(src) = self.sources.get_mut(&item.id) else {
            return;
        };
        let Some(texture) = &src.cpu_texture else {
            return;
        };
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &frame.data[..(w * h * 4) as usize],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * w),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        src.seq = frame.seq;
    }

    fn source_bind_group(&self, view: &wgpu::TextureView) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("source bind group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.draw_uniforms,
                        offset: 0,
                        size: wgpu::BufferSize::new(QUAD_BYTES),
                    }),
                },
            ],
        })
    }

    fn make_cpu_source(&self, w: u32, h: u32) -> SourceTexture {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("source texture"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SOURCE_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.source_bind_group(&view);
        SourceTexture {
            size: (w, h),
            seq: u64::MAX,
            generation: 0,
            cpu_texture: Some(texture),
            _shared: Vec::new(),
            bind_groups: vec![bind_group],
            active: 0,
        }
    }

    /// Open every slot of a capture's shared texture ring as wgpu textures.
    fn import_shared(
        &self,
        shared: &super::capture::SharedTextures,
    ) -> Result<SourceTexture, String> {
        let interop = self.interop.as_ref().ok_or("no D3D12 interop")?;
        let mut textures = Vec::with_capacity(shared.handles.len());
        let mut bind_groups = Vec::with_capacity(shared.handles.len());
        for &handle in &shared.handles {
            let tex = interop.import(
                &self.device,
                handle,
                shared.width,
                shared.height,
                SOURCE_FORMAT,
                wgpu::TextureUsages::TEXTURE_BINDING,
            )?;
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            bind_groups.push(self.source_bind_group(&view));
            textures.push(tex);
        }
        Ok(SourceTexture {
            size: (shared.width, shared.height),
            seq: u64::MAX,
            generation: shared.generation,
            cpu_texture: None,
            _shared: textures,
            bind_groups,
            active: 0,
        })
    }

    /// Draw items bottom-to-top. Returns whether anything was drawn.
    /// Draw items bottom-to-top, then `overlay` (a transition's outgoing
    /// scene) at the given opacity. Returns whether anything was drawn.
    fn draw(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target: Target,
        items: &[PlanItem],
        overlay: Option<(&[PlanItem], f32)>,
    ) -> bool {
        let layers = items.iter().map(|it| (it, 1.0f32)).chain(
            overlay
                .into_iter()
                .flat_map(|(list, o)| list.iter().map(move |it| (it, o))),
        );
        // (source id, uniform offset, blend mode)
        let mut draws: Vec<(u64, u32, BlendMode)> = Vec::new();
        let mut bytes: Vec<u8> = Vec::new();
        let first = self.draw_cursor;
        for (item, opacity) in layers {
            let Some(src) = self.sources.get(&item.id) else {
                continue;
            };
            if self.draw_cursor >= MAX_DRAWS {
                break;
            }
            let (w, h) = src.size;
            let fx = &item.fx;
            let place = if fx.crop == [0; 4] && item.parents.is_empty() {
                match &item.transform {
                    Some(t) => t.place(w, h),
                    None => super::transform::fit(w, h),
                }
            } else {
                // Crop/Pad filter: crops before the item transform (like OBS);
                // then through any nested scenes / groups.
                let mut t = item
                    .transform
                    .unwrap_or_else(|| super::transform::fit_transform_cropped(w, h, fx.crop));
                for k in 0..4 {
                    t.crop[k] += fx.crop[k];
                }
                t.place_in(w, h, &item.parents)
            };
            let c = place.corners;
            let keyed = fx.key_mode != 0;
            #[rustfmt::skip]
            let quad: [f32; 44] = [
                c[0][0], c[0][1], c[1][0], c[1][1],
                c[2][0], c[2][1], c[3][0], c[3][1],
                place.uv[0], place.uv[1], place.uv[2], place.uv[3],
                opacity * fx.opacity,
                if item.keep_alpha || keyed { 1.0 } else { 0.0 },
                if fx.color { 1.0 } else { 0.0 },
                if item.blend == BlendMode::Normal { 0.0 } else { 1.0 },
                fx.gamma, fx.contrast, fx.brightness, fx.saturation,
                fx.hue, fx.sharpness, fx.key_mode as f32,
                if item.keep_alpha { 1.0 } else { 0.0 },
                fx.multiply[0], fx.multiply[1], fx.multiply[2], item.scale.code() as f32,
                fx.add[0], fx.add[1], fx.add[2], 0.0,
                fx.key_color[0], fx.key_color[1], fx.key_color[2], 0.0,
                fx.similarity, fx.smoothness, fx.spill, 0.0,
                fx.scroll[0] / w.max(1) as f32, fx.scroll[1] / h.max(1) as f32,
                1.0 / w.max(1) as f32, 1.0 / h.max(1) as f32,
            ];
            let offset = self.draw_cursor * DRAW_STRIDE;
            bytes.resize(((self.draw_cursor - first) * DRAW_STRIDE) as usize, 0);
            bytes.extend(quad.iter().flat_map(|v| v.to_le_bytes()));
            draws.push((item.id, offset as u32, item.blend));
            self.draw_cursor += 1;
        }
        if !bytes.is_empty() {
            self.queue
                .write_buffer(&self.draw_uniforms, first * DRAW_STRIDE, &bytes);
        }

        let view = match target {
            Target::Canvas(c) => &self.canvases[c as usize].view,
            Target::Feed(i) => match &self.feed_canvases {
                Some(f) => &f[i.min(1)].view,
                None => return false,
            },
            Target::View(v) | Target::Clear(v) => v,
        };
        let clear = match target {
            Target::Clear(_) => wgpu::Color::TRANSPARENT,
            _ => wgpu::Color::BLACK,
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("compositor pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        let mut current: Option<BlendMode> = None;
        for (id, offset, blend) in &draws {
            if current != Some(*blend) {
                let i = BlendMode::ALL.iter().position(|m| m == blend).unwrap_or(0);
                pass.set_pipeline(&self.pipelines[i]);
                current = Some(*blend);
            }
            if let Some(src) = self.sources.get(id) {
                pass.set_bind_group(0, &src.bind_groups[src.active], &[*offset]);
                pass.draw(0..4, 0..1);
            }
        }
        !draws.is_empty()
    }
}

impl Nv12Converter {
    /// Planes at the output size: sampling the canvas scales it, with
    /// `scale` (Settings → Video → Downscale filter).
    fn new(
        device: &wgpu::Device,
        program: &wgpu::Texture,
        sampler: &wgpu::Sampler,
        (ow, oh): (u32, u32),
        scale: super::video::ScaleFilter,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("nv12 shader"),
            source: wgpu::ShaderSource::Wgsl({
                // Settings → Video: downscale filter, colour space, range.
                let (kr, kb) = super::video::color_space().kr_kb();
                NV12_SHADER
                    .replace(
                        "const MODE: u32 = 0u;",
                        &format!("const MODE: u32 = {}u;", scale.code()),
                    )
                    .replace(
                        "const KR: f32 = 0.2126;",
                        &format!("const KR: f32 = {kr:?};"),
                    )
                    .replace(
                        "const KB: f32 = 0.0722;",
                        &format!("const KB: f32 = {kb:?};"),
                    )
                    .replace(
                        "const FULL_RANGE: bool = false;",
                        &format!(
                            "const FULL_RANGE: bool = {};",
                            super::video::color_range().is_full()
                        ),
                    )
                    .into()
            }),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("nv12 layout"),
            entries: &[texture_entry(0), sampler_entry(1)],
        });
        let raw_view = program.create_view(&wgpu::TextureViewDescriptor {
            label: Some("program canvas (raw)"),
            format: Some(CANVAS_RAW_FORMAT),
            ..Default::default()
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("nv12 bind group"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&raw_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });

        let plane = |label: &str, w: u32, h: u32, format: wgpu::TextureFormat| {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            (tex, view)
        };
        let (y_tex, y_view) = plane("nv12 Y", ow, oh, wgpu::TextureFormat::R8Unorm);
        let (uv_tex, uv_view) = plane("nv12 UV", ow / 2, oh / 2, wgpu::TextureFormat::Rg8Unorm);

        let y_pipeline = make_pipeline(
            device,
            "nv12 Y",
            &layout,
            &shader,
            "vs_full",
            "fs_y",
            wgpu::TextureFormat::R8Unorm,
            wgpu::PrimitiveTopology::TriangleList,
            None,
        );
        let uv_pipeline = make_pipeline(
            device,
            "nv12 UV",
            &layout,
            &shader,
            "vs_full",
            "fs_uv",
            wgpu::TextureFormat::Rg8Unorm,
            wgpu::PrimitiveTopology::TriangleList,
            None,
        );

        Self {
            y_tex,
            y_view,
            uv_tex,
            uv_view,
            y_pipeline,
            uv_pipeline,
            bind_group,
        }
    }

    fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        for (view, pipeline) in [
            (&self.y_view, &self.y_pipeline),
            (&self.uv_view, &self.uv_pipeline),
        ] {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("nv12 pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

// ---- helpers ----------------------------------------------------------------

fn make_canvas(device: &wgpu::Device, label: &str, (w, h): (u32, u32)) -> CanvasTarget {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: CANVAS_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        // Allows the non-sRGB view used by the NV12 converter.
        view_formats: &[CANVAS_RAW_FORMAT],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    CanvasTarget { texture, view }
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn make_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::BindGroupLayout,
    shader: &wgpu::ShaderModule,
    vs: &str,
    fs: &str,
    format: wgpu::TextureFormat,
    topology: wgpu::PrimitiveTopology,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[layout],
        push_constant_ranges: &[],
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vs),
            buffers: &[],
            compilation_options: Default::default(),
        },
        primitive: wgpu::PrimitiveState {
            topology,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fs),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        multiview: None,
        cache: None,
    })
}

/// Copy one NV12 plane (`w` texels wide; 1 or 2 bytes each → the output
/// width in bytes either way) into the readback buffer at `offset`, rows
/// `row` bytes apart.
fn copy_plane(
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    buffer: &wgpu::Buffer,
    offset: u64,
    w: u32,
    h: u32,
    row: u32,
) {
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset,
                bytes_per_row: Some(row),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
}

/// Aspect-fit a `w`×`h` source into the canvas, centered. Returns clip-space
/// [x0, y0, x1, y1] (y up). Scene item transforms will replace this later.
/// D3D12 side of zero-copy capture (Windows, wgpu on DX12 only).
#[cfg(windows)]
mod interop {
    use eframe::wgpu;
    use win58::Win32::Foundation::HANDLE;
    use win58::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Resource};

    pub struct D3d12Interop {
        device: ID3D12Device,
    }

    impl D3d12Interop {
        /// `None` unless wgpu is running on DX12.
        pub fn from_wgpu(device: &wgpu::Device) -> Option<Self> {
            let raw = unsafe {
                device.as_hal::<wgpu::hal::api::Dx12, _, _>(|d| d.map(|d| d.raw_device().clone()))
            };
            raw.map(|device| Self { device })
        }

        pub fn adapter_luid(&self) -> (u32, i32) {
            let luid = unsafe { self.device.GetAdapterLuid() };
            (luid.LowPart, luid.HighPart)
        }

        /// Open an NT handle from the capture's D3D11 device as a wgpu texture.
        pub fn import(
            &self,
            device: &wgpu::Device,
            handle: isize,
            width: u32,
            height: u32,
            format: wgpu::TextureFormat,
            usage: wgpu::TextureUsages,
        ) -> Result<wgpu::Texture, String> {
            let mut resource: Option<ID3D12Resource> = None;
            unsafe {
                self.device
                    .OpenSharedHandle(HANDLE(handle as _), &mut resource)
            }
            .map_err(|e| e.to_string())?;
            let resource = resource.ok_or("OpenSharedHandle returned nothing")?;

            let size = wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            };
            let hal_texture = unsafe {
                wgpu::hal::dx12::Device::texture_from_raw(
                    resource,
                    format,
                    wgpu::TextureDimension::D2,
                    size,
                    1,
                    1,
                )
            };
            let desc = wgpu::TextureDescriptor {
                label: Some("zero-copy capture"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            };
            Ok(unsafe {
                device.create_texture_from_hal::<wgpu::hal::api::Dx12>(hal_texture, &desc)
            })
        }
    }
}

/// Other platforms: no zero-copy yet (the CPU upload path is used).
#[cfg(not(windows))]
mod interop {
    use eframe::wgpu;

    pub struct D3d12Interop;

    impl D3d12Interop {
        pub fn from_wgpu(_device: &wgpu::Device) -> Option<Self> {
            None
        }

        pub fn import(
            &self,
            _device: &wgpu::Device,
            _handle: isize,
            _width: u32,
            _height: u32,
            _format: wgpu::TextureFormat,
            _usage: wgpu::TextureUsages,
        ) -> Result<wgpu::Texture, String> {
            Err("zero-copy capture is Windows-only".into())
        }

        pub fn adapter_luid(&self) -> (u32, i32) {
            (0, 0)
        }
    }
}

/// How old (screen time) a time-stamped capture frame is when used: enough
/// that it has surely arrived and been copied, so the choice never depends
/// on delivery jitter.
const CONTENT_DELAY: std::time::Duration = std::time::Duration::from_millis(10);

/// The newest frame shown at or before `tick − CONTENT_DELAY` (else the
/// oldest kept). `None` without timestamps.
fn pick_by_time(
    times: &[(usize, std::time::Instant)],
    tick: Option<std::time::Instant>,
) -> Option<(usize, std::time::Instant)> {
    let first = *times.first()?;
    let Some(target) = tick.and_then(|t| t.checked_sub(CONTENT_DELAY)) else {
        return times.last().copied();
    };
    Some(
        times
            .iter()
            .rev()
            .find(|(_, shown)| *shown <= target)
            .copied()
            .unwrap_or(first),
    )
}
