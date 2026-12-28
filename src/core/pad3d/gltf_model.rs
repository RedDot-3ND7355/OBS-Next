//! The user's own controller model (.glb / .gltf).
//!
//! Lay the controller flat (face up, +Y), the player's side toward +Z, as
//! Blender exports by default (its +Z up becomes glTF's +Y). Parts move by
//! the name of their object or of a parent (case, spaces, "_" / "-" and
//! Blender's ".001" endings don't matter; "button_" / "btn_" may lead):
//!
//! - a / b / x / y (or cross / circle / square / triangle)
//! - lb / rb (l1 / r1, bumper_l…), lt / rt (l2 / r2, trigger_l…): triggers
//!   turn about their object's origin
//! - stick_l / stick_r (ls / rs, l3 / r3): tilt about their origin
//! - dpad (rocks as one piece) or dpad_up / _down / _left / _right
//! - view / menu (back, select, share, create / start, options), home
//!   (guide, ps), touchpad
//! - paddle_1 … paddle_4 (p1 … p4), set in Properties like the built-ins
//! - light / lightbar / glow: lit in the accent colour
//!
//! The model is scaled to a controller's size (about 150 mm wide).

use super::mesh::{self, Mesh, Vertex, V3};
use super::{Image, LightKind, Mat, Motion, Part, Scene, M4};
use crate::core::global_input::std_pad;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Role {
    Button(usize),
    Bumper(usize),
    Trigger(bool),
    Stick(bool),
    Dpad,
    Paddle(usize),
    Light,
}

fn role_of(name: &str) -> Option<Role> {
    let base = name.split('.').next().unwrap_or(name);
    let s: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    let s = s
        .strip_prefix("button")
        .or_else(|| s.strip_prefix("btn"))
        .unwrap_or(&s);
    use std_pad::*;
    Some(match s {
        "a" | "cross" => Role::Button(A),
        "b" | "circle" => Role::Button(B),
        "x" | "square" => Role::Button(X),
        "y" | "triangle" => Role::Button(Y),
        "lb" | "l1" | "bumperl" | "leftbumper" | "lbumper" => Role::Bumper(LB),
        "rb" | "r1" | "bumperr" | "rightbumper" | "rbumper" => Role::Bumper(RB),
        "lt" | "l2" | "triggerl" | "lefttrigger" | "ltrigger" => Role::Trigger(false),
        "rt" | "r2" | "triggerr" | "righttrigger" | "rtrigger" => Role::Trigger(true),
        "ls" | "l3" | "stickl" | "leftstick" | "lstick" | "thumbstickl" => Role::Stick(false),
        "rs" | "r3" | "stickr" | "rightstick" | "rstick" | "thumbstickr" => Role::Stick(true),
        "dpad" => Role::Dpad,
        "dpadup" | "up" => Role::Button(UP),
        "dpaddown" | "down" => Role::Button(DOWN),
        "dpadleft" | "left" => Role::Button(LEFT),
        "dpadright" | "right" => Role::Button(RIGHT),
        "view" | "back" | "select" | "share" | "create" => Role::Button(BACK),
        "menu" | "start" | "options" => Role::Button(START),
        "home" | "guide" | "ps" => Role::Button(HOME),
        "touchpad" => Role::Button(TOUCHPAD),
        "paddle1" | "p1" => Role::Paddle(0),
        "paddle2" | "p2" => Role::Paddle(1),
        "paddle3" | "p3" => Role::Paddle(2),
        "paddle4" | "p4" => Role::Paddle(3),
        "light" | "lightbar" | "glow" => Role::Light,
        _ => return by_words(base),
    })
}

/// Names as bought models spell them: "LeftThumbstick_low",
/// "Trigger_R_geo", "DPad_Up", "Btn_Circle", "Shoulder_Left"... split into
/// words (on separators and camelCase), then matched by what they mention.
fn by_words(name: &str) -> Option<Role> {
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if !c.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && prev_lower && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        prev_lower = c.is_ascii_lowercase() || c.is_ascii_digit();
        cur.push(c.to_ascii_lowercase());
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    let has = |w: &[&str]| words.iter().any(|x| w.contains(&x.as_str()));
    let left = has(&["l", "left", "lft", "lb", "l1", "lt", "l2", "ls", "l3"]);
    let right = has(&["r", "right", "rgt", "rb", "r1", "rt", "r2", "rs", "r3"]);
    use std_pad::*;
    if has(&["paddle", "paddles"]) {
        let n = words.iter().find_map(|w| w.parse::<usize>().ok()).unwrap_or(1);
        return (1..=4).contains(&n).then(|| Role::Paddle(n - 1));
    }
    if has(&["dpad", "d"]) && has(&["pad", "dpad"]) || has(&["dpad", "cross"]) && has(&["up", "down", "left", "right"]) {
        return Some(if has(&["up"]) {
            Role::Button(UP)
        } else if has(&["down"]) {
            Role::Button(DOWN)
        } else if left {
            Role::Button(LEFT)
        } else if right {
            Role::Button(RIGHT)
        } else {
            Role::Dpad
        });
    }
    if left == right {
        // No side named: face and middle buttons.
        return Some(if has(&["triangle"]) {
            Role::Button(Y)
        } else if has(&["circle"]) {
            Role::Button(B)
        } else if has(&["square"]) {
            Role::Button(X)
        } else if has(&["cross"]) {
            Role::Button(A)
        } else if has(&["touchpad", "touch"]) {
            Role::Button(TOUCHPAD)
        } else if has(&["home", "guide", "ps", "logo", "nexus"]) {
            Role::Button(HOME)
        } else if has(&["view", "share", "create", "select", "back"]) {
            Role::Button(BACK)
        } else if has(&["menu", "options", "start"]) {
            Role::Button(START)
        } else if has(&["lightbar", "light", "glow", "led"]) {
            Role::Light
        } else {
            return None;
        });
    }
    if has(&["bumper", "shoulder", "lb", "rb", "l1", "r1"]) {
        return Some(Role::Bumper(if right { RB } else { LB }));
    }
    if has(&["trigger", "lt", "rt", "l2", "r2"]) {
        return Some(Role::Trigger(right));
    }
    if has(&["stick", "thumbstick", "joystick", "analog", "analogue", "thumb", "ls", "rs"]) {
        return Some(Role::Stick(right));
    }
    None
}

/// What each named node in a file was taken for: to check a bought model.
#[cfg(test)]
pub fn describe(path: &Path) -> Result<String, String> {
    let (doc, _, _) = gltf::import(path).map_err(|e| format!("couldn't read {}: {e}", path.display()))?;
    let mut out = String::new();
    for n in doc.nodes() {
        let name = n.name().unwrap_or("(no name)");
        let role = n.name().and_then(role_of);
        let mesh = if n.mesh().is_some() { "mesh" } else { "    " };
        out.push_str(&format!("{mesh} {name:<40} {}\n", role.map_or("-".into(), |r| format!("{r:?}"))));
    }
    Ok(out)
}

/// A part found in the file, before scaling.
struct Found {
    mesh: Mesh,
    world: M4,
    mat: Mat,
    role: Option<(Role, V3)>,
}

pub fn load(path: &Path) -> Result<Scene, String> {
    let (doc, buffers, images) =
        gltf::import(path).map_err(|e| format!("couldn't read {}: {e}", path.display()))?;
    let scene = doc
        .default_scene()
        .or_else(|| doc.scenes().next())
        .ok_or("the file has no scene")?;
    // PlayStation symbols named anywhere: face buttons light in PS colours.
    let ps = doc.nodes().any(|n| {
        let s = n.name().unwrap_or("").to_ascii_lowercase();
        ["cross", "circle", "square", "triangle"].iter().any(|w| s.contains(w))
    });
    let mut found = Vec::new();
    for node in scene.nodes() {
        visit(&node, M4::IDENTITY, None, &buffers, &mut found);
    }
    if found.is_empty() {
        return Err("the file has no meshes".into());
    }
    // Images, as RGBA8.
    let mut out_images = Vec::new();
    let mut image_slot = vec![None; images.len()];
    for (i, img) in images.iter().enumerate() {
        use gltf::image::Format;
        let rgba: Option<Vec<u8>> = match img.format {
            Format::R8G8B8A8 => Some(img.pixels.clone()),
            Format::R8G8B8 => Some(img.pixels.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect()),
            Format::R8 => Some(img.pixels.iter().flat_map(|&v| [v, v, v, 255]).collect()),
            Format::R8G8 => Some(img.pixels.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect()),
            _ => None,
        };
        if let Some(rgba) = rgba {
            image_slot[i] = Some(out_images.len());
            out_images.push(Image {
                width: img.width,
                height: img.height,
                rgba,
            });
        }
    }
    // Scale to about 150 mm wide.
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for f in &found {
        for v in &f.mesh.verts {
            let p = f.world.point(v.pos);
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
    }
    let size = (hi[0] - lo[0]).max(hi[2] - lo[2]).max(1e-6);
    let k = 150.0 / size;
    let s = M4::scale(k);
    let mut sc = Scene {
        images: out_images,
        ..Default::default()
    };
    for f in found {
        let mut mat = f.mat;
        mat.texture = mat.texture.and_then(|t| image_slot.get(t).copied().flatten());
        let base = s * f.world;
        let (motion, light) = match f.role {
            None => (Motion::Fixed, LightKind::None),
            Some((role, pivot)) => {
                let pivot = mesh::mul(pivot, k);
                // Press depth from the part's height.
                let (plo, phi) = bounds_in(&f.mesh, &base);
                let depth = ((phi[1] - plo[1]) * 0.3).clamp(0.4, 1.6);
                // An origin left at the model's origin: use the part's base.
                let pivot = if mesh::len(pivot) < 1e-3 {
                    [(plo[0] + phi[0]) / 2.0, plo[1], (plo[2] + phi[2]) / 2.0]
                } else {
                    pivot
                };
                match role {
                    Role::Button(button) => (
                        Motion::Press {
                            button,
                            dir: [0.0, -1.0, 0.0],
                            depth,
                        },
                        LightKind::None,
                    ),
                    Role::Bumper(button) => (
                        Motion::Press {
                            button,
                            dir: [0.0, -0.4, 0.92],
                            depth: 1.0,
                        },
                        LightKind::None,
                    ),
                    Role::Trigger(right) => (
                        Motion::Trigger {
                            right,
                            pivot,
                            axis: [1.0, 0.0, 0.0],
                            max: 0.38,
                        },
                        LightKind::None,
                    ),
                    Role::Stick(right) => (
                        Motion::Stick {
                            right,
                            click: if right { std_pad::RS } else { std_pad::LS },
                            pivot,
                            max: 0.35,
                        },
                        LightKind::None,
                    ),
                    Role::Dpad => (Motion::Dpad { pivot, max: 0.14 }, LightKind::None),
                    Role::Paddle(index) => (
                        Motion::Paddle {
                            index,
                            dir: [0.0, 1.0, 0.0],
                            depth: 1.2,
                        },
                        LightKind::None,
                    ),
                    Role::Light => (Motion::Fixed, LightKind::Accent(1.0)),
                }
            }
        };
        let lit = match motion {
            Motion::Press { button, .. } => crate::core::pad_models::lit_color(ps, button).map(|c| {
                let l = |v: u8| ((v as f32 / 255.0 + 0.055) / 1.055).powf(2.4);
                [l(c[0]), l(c[1]), l(c[2])]
            }),
            _ => None,
        };
        sc.meshes.push(f.mesh);
        sc.parts.push(Part {
            mesh: sc.meshes.len() - 1,
            mat,
            motion,
            light,
            label: None,
            lit,
            base,
            mouse: false,
        });
    }
    sc.finish();
    Ok(sc)
}

fn bounds_in(m: &Mesh, t: &M4) -> (V3, V3) {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for v in &m.verts {
        let p = t.point(v.pos);
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    (lo, hi)
}

fn visit(
    node: &gltf::Node,
    parent: M4,
    inherited: Option<(Role, V3)>,
    buffers: &[gltf::buffer::Data],
    out: &mut Vec<Found>,
) {
    let world = parent * M4(node.transform().matrix());
    // A named part: it and everything under it move together, about its
    // origin.
    let role = node
        .name()
        .and_then(role_of)
        .map(|r| (r, world.point([0.0; 3])))
        .or(inherited);
    if let Some(m) = node.mesh() {
        for prim in m.primitives() {
            if prim.mode() != gltf::mesh::Mode::Triangles {
                continue;
            }
            let reader = prim.reader(|b| buffers.get(b.index()).map(|d| &d.0[..]));
            let Some(pos) = reader.read_positions() else {
                continue;
            };
            let pos: Vec<[f32; 3]> = pos.collect();
            let idx: Vec<u32> = reader
                .read_indices()
                .map(|i| i.into_u32().collect())
                .unwrap_or_else(|| (0..pos.len() as u32).collect());
            let nrm: Vec<[f32; 3]> = match reader.read_normals() {
                Some(n) => n.collect(),
                None => smooth_normals(&pos, &idx),
            };
            let uv: Vec<[f32; 2]> = reader
                .read_tex_coords(0)
                .map(|t| t.into_f32().collect())
                .unwrap_or_default();
            let verts = pos
                .iter()
                .enumerate()
                .map(|(i, &p)| Vertex {
                    pos: p,
                    nrm: nrm.get(i).copied().unwrap_or([0.0, 1.0, 0.0]),
                    zone: [1.0, 0.0, 0.0],
                    ao: 1.0,
                    uv: uv.get(i).copied().unwrap_or([0.0, 0.0]),
                })
                .collect();
            let material = prim.material();
            let pbr = material.pbr_metallic_roughness();
            let [r, g, b, a] = pbr.base_color_factor();
            let rough = pbr.roughness_factor().clamp(0.05, 1.0);
            let texture = pbr
                .base_color_texture()
                .map(|t| t.texture().source().index());
            let opaque = material.alpha_mode() == gltf::material::AlphaMode::Opaque;
            out.push(Found {
                mesh: Mesh { verts, idx },
                world,
                mat: Mat {
                    zones: [[r, g, b]; 3],
                    rough: [rough; 3],
                    metal: pbr.metallic_factor().clamp(0.0, 1.0),
                    clearcoat: 0.2,
                    opacity: if opaque { 1.0 } else { a.clamp(0.05, 1.0) },
                    texture,
                },
                role,
            });
        }
    }
    for child in node.children() {
        visit(&child, world, role, buffers, out);
    }
}

fn smooth_normals(pos: &[[f32; 3]], idx: &[u32]) -> Vec<[f32; 3]> {
    let mut n = vec![[0.0f32; 3]; pos.len()];
    for t in idx.chunks_exact(3) {
        let (a, b, c) = (t[0] as usize, t[1] as usize, t[2] as usize);
        if a >= pos.len() || b >= pos.len() || c >= pos.len() {
            continue;
        }
        let f = mesh::cross(mesh::sub(pos[b], pos[a]), mesh::sub(pos[c], pos[a]));
        for i in [a, b, c] {
            n[i] = mesh::add(n[i], f);
        }
    }
    n.into_iter().map(mesh::norm).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bought_model_names() {
        use std_pad::*;
        for (name, role) in [
            ("LeftThumbstick_low", Role::Stick(false)),
            ("Trigger_R_geo", Role::Trigger(true)),
            ("DPad_Up", Role::Button(UP)),
            ("dpad_left.001", Role::Button(LEFT)),
            ("Btn_Circle", Role::Button(B)),
            ("Shoulder_Left", Role::Bumper(LB)),
            ("R1_button", Role::Bumper(RB)),
            ("Xbox_Guide_Button", Role::Button(HOME)),
            ("Back_Paddle_3", Role::Paddle(2)),
            ("Joystick_R_Cap", Role::Stick(true)),
        ] {
            assert_eq!(role_of(name), Some(role), "{name}");
        }
        assert_eq!(role_of("Body_Shell"), None);
        assert_eq!(role_of("Screw_04"), None);
    }

    /// Lists what a file's parts were taken for ($PAD3D_GLB).
    #[test]
    #[ignore]
    fn describe_file() {
        let f = std::env::var("PAD3D_GLB").expect("PAD3D_GLB");
        eprintln!("{}", describe(Path::new(&f)).unwrap());
    }

    #[test]
    fn part_names() {
        assert_eq!(role_of("Button_A"), Some(Role::Button(std_pad::A)));
        assert_eq!(role_of("cross.001"), Some(Role::Button(std_pad::A)));
        assert_eq!(role_of("Stick-L"), Some(Role::Stick(false)));
        assert_eq!(role_of("R2"), Some(Role::Trigger(true)));
        assert_eq!(role_of("btn_options"), Some(Role::Button(std_pad::START)));
        assert_eq!(role_of("Paddle 3"), Some(Role::Paddle(2)));
        assert_eq!(role_of("LightBar"), Some(Role::Light));
        assert_eq!(role_of("Body"), None);
    }
}
