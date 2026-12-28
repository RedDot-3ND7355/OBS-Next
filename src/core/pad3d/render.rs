//! Draws a posed scene on a wgpu device of its own (4× MSAA, depth) and
//! reads it back as premultiplied BGRA, the way the compositor takes
//! transparent CPU sources.
//!
//! Its own device keeps it apart from the compositor and the interface
//! (their device's locks), and it only draws when the controller changes.

use super::{Camera, Drawn, Glyph, Scene};
use eframe::wgpu;

const SAMPLES: u32 = 4;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Size of one part's uniforms (WGSL `PartU`).
const PART_SIZE: u64 = 192;

const SHADER: &str = r#"
struct Globals {
  view_proj: mat4x4<f32>,
  eye: vec4<f32>,
  params: vec4<f32>,
};
struct PartU {
  model: mat4x4<f32>,
  zone0: vec4<f32>,
  zone1: vec4<f32>,
  zone2: vec4<f32>,
  emissive: vec4<f32>,
  label: vec4<f32>,
  label_color: vec4<f32>,
  misc: vec4<f32>,
};
@group(0) @binding(0) var<uniform> g: Globals;
@group(1) @binding(0) var<uniform> part: PartU;
@group(2) @binding(0) var tex: texture_2d<f32>;
@group(2) @binding(1) var samp: sampler;

struct VIn {
  @location(0) pos: vec3<f32>,
  @location(1) nrm: vec3<f32>,
  @location(2) zone: vec3<f32>,
  @location(3) ao: f32,
  @location(4) uv: vec2<f32>,
};
struct VOut {
  @builtin(position) clip: vec4<f32>,
  @location(0) wpos: vec3<f32>,
  @location(1) n: vec3<f32>,
  @location(2) zone: vec3<f32>,
  @location(3) ao: f32,
  @location(4) uv: vec2<f32>,
  @location(5) ln: vec3<f32>,
};

@vertex
fn vs(v: VIn) -> VOut {
  let w = part.model * vec4<f32>(v.pos, 1.0);
  var o: VOut;
  o.clip = g.view_proj * w;
  o.wpos = w.xyz;
  o.n = (part.model * vec4<f32>(v.nrm, 0.0)).xyz;
  o.zone = v.zone;
  o.ao = v.ao;
  o.uv = v.uv;
  o.ln = v.nrm;
  return o;
}

const PI: f32 = 3.14159265;

fn d_ggx(nh: f32, a: f32) -> f32 {
  let a2 = a * a;
  let d = nh * nh * (a2 - 1.0) + 1.0;
  return a2 / (PI * d * d);
}

fn v_smith(nv: f32, nl: f32, a: f32) -> f32 {
  let k = a * 0.5;
  return 0.25 / ((nv * (1.0 - k) + k) * (nl * (1.0 - k) + k));
}

fn fresnel(f0: vec3<f32>, vh: f32) -> vec3<f32> {
  return f0 + (vec3<f32>(1.0) - f0) * pow(1.0 - vh, 5.0);
}

fn lamp(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, c: vec3<f32>, diff: vec3<f32>, f0: vec3<f32>, rough: f32, cc: f32) -> vec3<f32> {
  let nl = max(dot(n, l), 0.0);
  if (nl <= 0.0) {
    return vec3<f32>(0.0);
  }
  let h = normalize(l + v);
  let nv = max(dot(n, v), 0.001);
  let nh = max(dot(n, h), 0.0);
  let vh = max(dot(v, h), 0.0);
  let a = max(rough * rough, 0.02);
  let spec = fresnel(f0, vh) * d_ggx(nh, a) * v_smith(nv, nl, a);
  let coat = 0.04 * d_ggx(nh, 0.1) * v_smith(nv, nl, 0.1) * cc;
  return (diff / PI + spec + vec3<f32>(coat)) * c * nl;
}

// A dark studio: a soft box above the front, a strip light to the right.
fn studio(r: vec3<f32>) -> vec3<f32> {
  let sky = mix(vec3<f32>(0.02, 0.02, 0.025), vec3<f32>(0.2, 0.21, 0.24), clamp(r.y * 0.5 + 0.5, 0.0, 1.0));
  let soft = smoothstep(0.72, 0.95, dot(r, normalize(vec3<f32>(-0.3, 0.9, 0.35)))) * 2.4;
  let strip = smoothstep(0.86, 0.97, dot(r, normalize(vec3<f32>(0.95, 0.3, -0.05)))) * 1.3;
  return sky + vec3<f32>(soft + strip);
}

fn aces(x: vec3<f32>) -> vec3<f32> {
  return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn srgb(c: vec3<f32>) -> vec3<f32> {
  let lo = c * 12.92;
  let hi = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - 0.055;
  return select(hi, lo, c <= vec3<f32>(0.0031308));
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
  let mode = part.misc.w;
  let texel = textureSampleLevel(tex, samp, i.uv, 0.0);
  if (mode > 0.5 && mode < 1.5) {
    // The soft shadow under the model.
    let d = length(i.uv * 2.0 - vec2<f32>(1.0));
    let a = pow(clamp(1.0 - d, 0.0, 1.0), 1.7) * 0.5 * g.params.x;
    return vec4<f32>(0.0, 0.0, 0.0, a);
  }
  // Facing away (the inside of a see-through shell): light the other side.
  var n = normalize(i.n);
  let to_eye = normalize(g.eye.xyz - i.wpos);
  if (dot(n, to_eye) < 0.0 && mode < 0.5 && part.misc.z < 0.999) {
    n = -n;
  }
  let zs = max(i.zone.x + i.zone.y + i.zone.z, 0.0001);
  let wz = i.zone / zs;
  var base = part.zone0.rgb * wz.x + part.zone1.rgb * wz.y + part.zone2.rgb * wz.z;
  let rough = clamp(part.zone0.a * wz.x + part.zone1.a * wz.y + part.zone2.a * wz.z, 0.05, 1.0);
  var emis = part.emissive.rgb;
  var alpha = part.misc.z;
  if (mode > 1.5) {
    base = base * texel.rgb;
    alpha = alpha * texel.a;
  }
  let on_top = i.ln.y > 0.6 && i.uv.x >= 0.0 && i.uv.x <= 1.0 && i.uv.y >= 0.0 && i.uv.y <= 1.0;
  if (part.label.z > part.label.x && on_top) {
    let auv = vec2<f32>(mix(part.label.x, part.label.z, i.uv.x), mix(part.label.y, part.label.w, i.uv.y));
    let a = textureSampleLevel(tex, samp, auv, 0.0).r;
    base = mix(base, part.label_color.rgb, a);
    // The print glows on its own (dark print on a lit key stays dark).
    emis = mix(emis, part.label_color.rgb * (0.3 + 2.2 * part.label_color.a), a);
  }
  let v = normalize(g.eye.xyz - i.wpos);
  let metal = part.misc.x;
  let cc = part.misc.y;
  let f0 = mix(vec3<f32>(0.04), base, metal);
  let diff = base * (1.0 - metal);
  var col = vec3<f32>(0.0);
  col += lamp(n, v, normalize(vec3<f32>(-0.45, 1.0, 0.55)), vec3<f32>(3.4, 3.3, 3.15), diff, f0, rough, cc);
  col += lamp(n, v, normalize(vec3<f32>(0.85, 0.45, 0.25)), vec3<f32>(0.9, 0.95, 1.1), diff, f0, rough, cc);
  col += lamp(n, v, normalize(vec3<f32>(0.1, 0.35, -1.0)), vec3<f32>(1.6, 1.6, 1.7), diff, f0, rough, cc);
  let hemi = mix(vec3<f32>(0.05, 0.05, 0.06), vec3<f32>(0.3, 0.31, 0.34), n.y * 0.5 + 0.5);
  col += diff * hemi * i.ao;
  let nv = max(dot(n, v), 0.0);
  let r = reflect(-v, n);
  let env = mix(studio(r), hemi, sqrt(rough));
  let fr = f0 + (vec3<f32>(1.0) - f0) * pow(1.0 - nv, 5.0) * (1.0 - rough * 0.7);
  col += env * fr * i.ao;
  col += studio(r) * (0.04 + 0.96 * pow(1.0 - nv, 5.0)) * cc * 0.35 * i.ao;
  col += emis;
  let out_a = clamp(alpha * g.params.x, 0.0, 1.0);
  return vec4<f32>(srgb(aces(col * 1.1)) * out_a, out_a);
}
"#;

struct Gpu {
    vb: wgpu::Buffer,
    ib: wgpu::Buffer,
    count: u32,
}

struct Targets {
    w: u32,
    h: u32,
    msaa: wgpu::TextureView,
    depth: wgpu::TextureView,
    resolve: wgpu::Texture,
    resolve_view: wgpu::TextureView,
    readback: wgpu::Buffer,
    row: u32,
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    opaque: wgpu::RenderPipeline,
    blended: wgpu::RenderPipeline,
    globals: wgpu::Buffer,
    globals_bg: wgpu::BindGroup,
    parts: wgpu::Buffer,
    parts_bg: wgpu::BindGroup,
    stride: u64,
    capacity: usize,
    part_layout: wgpu::BindGroupLayout,
    meshes: Vec<Gpu>,
    /// 0: the label atlas; then the scene's images.
    textures: Vec<wgpu::BindGroup>,
    /// Each label slot's atlas rectangle.
    rects: Vec<[f32; 4]>,
    targets: Option<Targets>,
}

/// Run a wgpu future to completion (they finish at once on native).
fn block_on<F: std::future::Future>(f: F) -> F::Output {
    pollster::block_on(f)
}

impl Renderer {
    pub fn new(scene: &Scene, font: Option<&ab_glyph::FontArc>) -> Result<Self, String> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: if cfg!(windows) {
                wgpu::Backends::DX12
            } else {
                wgpu::Backends::PRIMARY
            },
            ..Default::default()
        });
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
        }))
        .ok_or("no GPU adapter")?;
        let (device, queue) = block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("input overlay 3D"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
            },
            None,
        ))
        .map_err(|e| format!("GPU device: {e}"))?;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pad3d"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let uniform = |dynamic: bool| wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: dynamic,
                min_binding_size: None,
            },
            count: None,
        };
        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[uniform(false)],
        });
        let part_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[uniform(true)],
        });
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[&globals_layout, &part_layout, &tex_layout],
            push_constant_ranges: &[],
        });
        let attrs = wgpu::vertex_attr_array![
            0 => Float32x3,
            1 => Float32x3,
            2 => Float32x3,
            3 => Float32,
            4 => Float32x2
        ];
        let pipeline = |depth_write: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("pad3d"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    buffers: &[wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<super::mesh::Vertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &attrs,
                    }],
                    compilation_options: Default::default(),
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: depth_write,
                    depth_compare: wgpu::CompareFunction::LessEqual,
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: SAMPLES,
                    ..Default::default()
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: FORMAT,
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                multiview: None,
                cache: None,
            })
        };
        let opaque = pipeline(true);
        let blended = pipeline(false);
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 96,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &globals_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: globals.as_entire_binding(),
            }],
        });
        let align = device.limits().min_uniform_buffer_offset_alignment as u64;
        let stride = PART_SIZE.div_ceil(align) * align;
        let capacity = scene.parts.len().max(1);
        let (parts, parts_bg) = part_buffer(&device, &part_layout, stride, capacity);
        let meshes = scene
            .meshes
            .iter()
            .map(|m| {
                use wgpu::util::DeviceExt;
                let (v, i) = m.as_bytes();
                Gpu {
                    vb: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: None,
                        contents: v,
                        usage: wgpu::BufferUsages::VERTEX,
                    }),
                    ib: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: None,
                        contents: i,
                        usage: wgpu::BufferUsages::INDEX,
                    }),
                    count: m.idx.len() as u32,
                }
            })
            .collect();
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            ..Default::default()
        });
        let mut textures = Vec::new();
        let upload = |w: u32, h: u32, format: wgpu::TextureFormat, data: &[u8], bpp: u32| {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * bpp),
                    rows_per_image: None,
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            let view = tex.create_view(&Default::default());
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &tex_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&sampler),
                    },
                ],
            })
        };
        let (aw, ah, atlas, rects) = label_atlas(font, &scene.texts);
        textures.push(upload(aw, ah, wgpu::TextureFormat::R8Unorm, &atlas, 1));
        for img in &scene.images {
            textures.push(upload(
                img.width,
                img.height,
                wgpu::TextureFormat::Rgba8UnormSrgb,
                &img.rgba,
                4,
            ));
        }
        Ok(Self {
            device,
            queue,
            opaque,
            blended,
            globals,
            globals_bg,
            parts,
            parts_bg,
            stride,
            capacity,
            part_layout,
            meshes,
            textures,
            rects,
            targets: None,
        })
    }

    fn targets(&mut self, w: u32, h: u32) -> &Targets {
        if self.targets.as_ref().is_none_or(|t| t.w != w || t.h != h) {
            let tex = |format, samples, usage| {
                self.device.create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
            };
            let msaa = tex(FORMAT, SAMPLES, wgpu::TextureUsages::RENDER_ATTACHMENT);
            let depth = tex(DEPTH, SAMPLES, wgpu::TextureUsages::RENDER_ATTACHMENT);
            let resolve = tex(
                FORMAT,
                1,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            );
            let row = (w * 4).div_ceil(256) * 256;
            let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: row as u64 * h as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            self.targets = Some(Targets {
                w,
                h,
                msaa: msaa.create_view(&Default::default()),
                depth: depth.create_view(&Default::default()),
                resolve_view: resolve.create_view(&Default::default()),
                resolve,
                readback,
                row,
            });
        }
        self.targets.as_ref().unwrap()
    }

    /// Draw the posed parts and read the image back (premultiplied BGRA).
    /// `background`: sRGB RGBA behind it all; `dim`: no controller
    /// connected (drawn faded).
    pub fn draw(
        &mut self,
        cam: &Camera,
        parts: &[Drawn],
        shadow: bool,
        background: [u8; 4],
        dim: bool,
    ) -> Result<Vec<u8>, String> {
        if parts.len() > self.capacity {
            self.capacity = parts.len();
            let (b, bg) = part_buffer(&self.device, &self.part_layout, self.stride, self.capacity);
            self.parts = b;
            self.parts_bg = bg;
        }
        // Globals.
        let mut g = Vec::with_capacity(96);
        for col in cam.view_proj.0 {
            for v in col {
                g.extend_from_slice(&v.to_le_bytes());
            }
        }
        for v in [cam.eye[0], cam.eye[1], cam.eye[2], 1.0] {
            g.extend_from_slice(&v.to_le_bytes());
        }
        for v in [if dim { 0.45f32 } else { 1.0 }, 0.0, 0.0, 0.0] {
            g.extend_from_slice(&v.to_le_bytes());
        }
        self.queue.write_buffer(&self.globals, 0, &g);
        // Parts.
        let mut buf = vec![0u8; self.stride as usize * parts.len().max(1)];
        for (i, p) in parts.iter().enumerate() {
            let mut f: Vec<f32> = Vec::with_capacity(48);
            for col in p.model.0 {
                f.extend_from_slice(&col);
            }
            for z in 0..3 {
                f.extend_from_slice(&[p.zones[z][0], p.zones[z][1], p.zones[z][2], p.rough[z]]);
            }
            f.extend_from_slice(&[p.emissive[0], p.emissive[1], p.emissive[2], 0.0]);
            let (rect, color, glow) = p
                .label
                .map(|(slot, c, g)| (self.rects.get(slot).copied().unwrap_or([0.0; 4]), c, g))
                .unwrap_or(([0.0; 4], [0.0; 3], 0.0));
            f.extend_from_slice(&rect);
            f.extend_from_slice(&[color[0], color[1], color[2], glow]);
            let mode = if p.shadow {
                1.0
            } else if p.texture.is_some() {
                2.0
            } else {
                0.0
            };
            f.extend_from_slice(&[p.metal, p.clearcoat, p.opacity, mode]);
            let at = i * self.stride as usize;
            for (k, v) in f.iter().enumerate() {
                buf[at + k * 4..at + k * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        self.queue.write_buffer(&self.parts, 0, &buf);
        let (w, h) = (cam.width, cam.height);
        self.targets(w, h);
        let t = self.targets.as_ref().unwrap();
        // Order: shadow, solid parts, then see-through ones far to near.
        let mut solid = Vec::new();
        let mut clear = Vec::new();
        for (i, p) in parts.iter().enumerate() {
            if p.shadow {
                continue;
            }
            if p.opacity < 0.999 {
                let c = p.model.point([0.0; 3]);
                let d = super::mesh::len(super::mesh::sub(c, cam.eye));
                clear.push((i, d));
            } else {
                solid.push(i);
            }
        }
        clear.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let a = background[3] as f64 / 255.0;
            let ch = |c: u8| c as f64 / 255.0 * a;
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.msaa,
                    resolve_target: Some(&t.resolve_view),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: ch(background[0]),
                            g: ch(background[1]),
                            b: ch(background[2]),
                            a,
                        }),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_bind_group(0, &self.globals_bg, &[]);
            let scene_parts = parts;
            let draw = |pass: &mut wgpu::RenderPass, i: usize| {
                let p = &scene_parts[i];
                let Some(m) = self.meshes.get(p.mesh) else {
                    return;
                };
                let tex = p.texture.map(|t| t + 1).unwrap_or(0);
                let Some(tbg) = self.textures.get(tex).or(self.textures.first()) else {
                    return;
                };
                pass.set_bind_group(1, &self.parts_bg, &[(i as u64 * self.stride) as u32]);
                pass.set_bind_group(2, tbg, &[]);
                pass.set_vertex_buffer(0, m.vb.slice(..));
                pass.set_index_buffer(m.ib.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..m.count, 0, 0..1);
            };
            if shadow {
                pass.set_pipeline(&self.blended);
                for (i, p) in parts.iter().enumerate() {
                    if p.shadow {
                        draw(&mut pass, i);
                    }
                }
            }
            pass.set_pipeline(&self.opaque);
            for &i in &solid {
                draw(&mut pass, i);
            }
            pass.set_pipeline(&self.blended);
            for &(i, _) in &clear {
                draw(&mut pass, i);
            }
        }
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &t.resolve,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &t.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(t.row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(enc.finish()));
        let slice = t.readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r.is_ok());
        });
        // Our own device: waiting holds no one else up.
        let _ = self.device.poll(wgpu::Maintain::Wait);
        if !rx.recv().unwrap_or(false) {
            return Err("reading the frame back failed".into());
        }
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        {
            let data = slice.get_mapped_range();
            for y in 0..h as usize {
                let row = &data[y * t.row as usize..y * t.row as usize + w as usize * 4];
                for px in row.chunks_exact(4) {
                    out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                }
            }
        }
        t.readback.unmap();
        Ok(out)
    }

}

fn part_buffer(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    stride: u64,
    count: usize,
) -> (wgpu::Buffer, wgpu::BindGroup) {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: stride * count as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &buffer,
                offset: 0,
                size: wgpu::BufferSize::new(PART_SIZE),
            }),
        }],
    });
    (buffer, bg)
}

/// Draw `text` centred at (cx, cy), `size` px, into a coverage image `w`
/// wide (clipped to the rectangle x0..x1, y0..y1).
#[allow(clippy::too_many_arguments)]
fn draw_text(
    px: &mut [u8],
    w: usize,
    font: &ab_glyph::FontArc,
    text: &str,
    (cx, cy): (f32, f32),
    size: f32,
    (x0, y0, x1, y1): (i32, i32, i32, i32),
) {
    use ab_glyph::{Font as _, ScaleFont as _};
    let sf = font.as_scaled(size);
    let width: f32 = text.chars().map(|ch| sf.h_advance(font.glyph_id(ch))).sum();
    let baseline = cy + (sf.ascent() + sf.descent()) / 2.0;
    let mut x = cx - width / 2.0;
    for ch in text.chars() {
        let id = font.glyph_id(ch);
        let glyph = id.with_scale_and_position(size, ab_glyph::point(x, baseline));
        x += sf.h_advance(id);
        if let Some(o) = font.outline_glyph(glyph) {
            let b = o.px_bounds();
            o.draw(|gx, gy, v| {
                let px_x = b.min.x as i32 + gx as i32;
                let px_y = b.min.y as i32 + gy as i32;
                if (x0..x1).contains(&px_x) && (y0..y1).contains(&px_y) {
                    let i = px_y as usize * w + px_x as usize;
                    px[i] = px[i].max((v.clamp(0.0, 1.0) * 255.0) as u8);
                }
            });
        }
    }
}

/// The label atlas, as coverage: the symbols (one 64 px cell each, `Glyph`
/// order) in the first row, then the scene's texts (keycaps, 48 px tall and
/// as wide as their key's top). Returns it and each label's rectangle (u0,
/// v0, u1, v1): the symbols', then the texts'.
fn label_atlas(
    font: Option<&ab_glyph::FontArc>,
    texts: &[(String, f32)],
) -> (u32, u32, Vec<u8>, Vec<[f32; 4]>) {
    const CELL: usize = 64;
    const TEXT_H: usize = 48;
    let n = Glyph::ALL.len();
    let w = 1024usize.max(CELL * n);
    // Lay the texts out in rows.
    let mut places = Vec::with_capacity(texts.len());
    let (mut x, mut y) = (0usize, CELL);
    for (_, aspect) in texts {
        let tw = ((TEXT_H as f32 * aspect.clamp(0.3, 12.0)).round() as usize).clamp(8, w);
        if x + tw > w {
            x = 0;
            y += TEXT_H;
        }
        places.push((x, y, tw));
        x += tw;
    }
    let h = if texts.is_empty() { CELL } else { y + TEXT_H };
    let mut px = vec![0u8; w * h];
    let seg = |p: (f32, f32), a: (f32, f32), b: (f32, f32)| {
        let (bax, bay) = (b.0 - a.0, b.1 - a.1);
        let (pax, pay) = (p.0 - a.0, p.1 - a.1);
        let t = ((pax * bax + pay * bay) / (bax * bax + bay * bay)).clamp(0.0, 1.0);
        ((pax - bax * t).powi(2) + (pay - bay * t).powi(2)).sqrt()
    };
    let rect_line = |p: (f32, f32), x0: f32, y0: f32, x1: f32, y1: f32| {
        let qx = (p.0 - (x0 + x1) / 2.0).abs() - (x1 - x0) / 2.0;
        let qy = (p.1 - (y0 + y1) / 2.0).abs() - (y1 - y0) / 2.0;
        let out = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0);
        out.abs()
    };
    // The Xbox button's two strokes (quadratic curves), as polylines.
    let curve = |a: (f32, f32), c: (f32, f32), b: (f32, f32)| -> Vec<(f32, f32)> {
        (0..=12)
            .map(|i| {
                let t = i as f32 / 12.0;
                let u = 1.0 - t;
                (
                    u * u * a.0 + 2.0 * u * t * c.0 + t * t * b.0,
                    u * u * a.1 + 2.0 * u * t * c.1 + t * t * b.1,
                )
            })
            .collect()
    };
    let c = CELL as f32 / 2.0;
    let strokes = [
        curve((c - 13.5, c - 15.0), (c, c - 2.0), (c + 13.5, c + 15.0)),
        curve((c + 13.5, c - 15.0), (c, c - 2.0), (c - 13.5, c + 15.0)),
    ];
    let poly = |p: (f32, f32), pts: &[(f32, f32)]| {
        pts.windows(2).map(|w| seg(p, w[0], w[1])).fold(f32::MAX, f32::min)
    };
    for (gi, g) in Glyph::ALL.iter().enumerate() {
        let ox = gi * CELL;
        let line = 3.4;
        let k = 15.0;
        let dist = |x: f32, y: f32| -> Option<f32> {
            let p = (x, y);
            Some(match g {
                Glyph::Cross => seg(p, (c - k, c - k), (c + k, c + k)).min(seg(p, (c - k, c + k), (c + k, c - k))) - line,
                Glyph::Circle => (((x - c).powi(2) + (y - c).powi(2)).sqrt() - k).abs() - line,
                Glyph::Square => {
                    let qx = (x - c).abs() - k * 0.9;
                    let qy = (y - c).abs() - k * 0.9;
                    (qx.max(qy)).abs() - line
                }
                Glyph::Triangle => {
                    let a = (c, c - k * 1.05);
                    let b = (c - k * 1.1, c + k * 0.75);
                    let d = (c + k * 1.1, c + k * 0.75);
                    seg(p, a, b).min(seg(p, b, d)).min(seg(p, d, a)) - line
                }
                Glyph::View => rect_line(p, c - 13.0, c - 10.0, c + 3.0, c + 4.0)
                    .min(rect_line(p, c - 3.0, c - 4.0, c + 13.0, c + 10.0))
                    - 2.0,
                Glyph::Menu => [-9.0f32, 0.0, 9.0]
                    .iter()
                    .map(|dy| seg(p, (c - 13.0, c + dy), (c + 13.0, c + dy)))
                    .fold(f32::MAX, f32::min)
                    - 2.3,
                Glyph::Guide => {
                    let ring = (((x - c).powi(2) + (y - c).powi(2)).sqrt() - 22.0).abs() - 2.0;
                    ring.min(poly(p, &strokes[0]) - 2.8).min(poly(p, &strokes[1]) - 2.8)
                }
                _ => return None,
            })
        };
        let letter = match g {
            Glyph::A => Some("A"),
            Glyph::B => Some("B"),
            Glyph::X => Some("X"),
            Glyph::Y => Some("Y"),
            Glyph::PsLogo => Some("PS"),
            _ => None,
        };
        if let Some(t) = letter {
            let Some(font) = font else { continue };
            let size = if t.len() > 1 { 30.0 } else { 46.0 };
            draw_text(
                &mut px,
                w,
                font,
                t,
                (ox as f32 + c, c),
                size,
                (ox as i32, 0, (ox + CELL) as i32, CELL as i32),
            );
            continue;
        }
        for y in 0..CELL {
            for x in 0..CELL {
                if let Some(d) = dist(x as f32 + 0.5, y as f32 + 0.5) {
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    px[y * w + ox + x] = (cov * 255.0) as u8;
                }
            }
        }
    }
    let (fw, fh) = (w as f32, h as f32);
    let mut rects: Vec<[f32; 4]> = (0..n)
        .map(|i| [(i * CELL) as f32 / fw, 0.0, ((i + 1) * CELL) as f32 / fw, CELL as f32 / fh])
        .collect();
    for ((text, _), &(x, y, tw)) in texts.iter().zip(&places) {
        if let Some(font) = font {
            let len = text.chars().count().max(1) as f32;
            let size = (TEXT_H as f32 * 0.62).min(tw as f32 * 0.8 / (len * 0.62).max(1.0));
            draw_text(
                &mut px,
                w,
                font,
                text,
                (x as f32 + tw as f32 / 2.0, y as f32 + TEXT_H as f32 / 2.0),
                size,
                (x as i32, y as i32, (x + tw) as i32, (y + TEXT_H) as i32),
            );
        }
        rects.push([x as f32 / fw, y as f32 / fh, (x + tw) as f32 / fw, (y + TEXT_H) as f32 / fh]);
    }
    (w as u32, h as u32, px, rects)
}
