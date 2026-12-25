//! Projectors: Program, Preview, a Multiview, or one scene / group /
//! source (drawn on a canvas of its own, live) in their own window, put
//! fullscreen on any display (double-click, or F11; Esc leaves fullscreen,
//! then closes).

use super::*;
use crate::ui::theme::*;
use egui::{pos2, vec2, Color32, Rect, Sense, Stroke, StrokeKind, ViewportBuilder, ViewportId};

#[derive(Clone, PartialEq, Debug)]
pub(crate) enum ProjectorKind {
    Program,
    Preview,
    Multiview,
    /// One scene, group or source: (what, its name for the title).
    Solo(Solo, String),
}

impl ProjectorKind {
    fn title(&self) -> String {
        match self {
            ProjectorKind::Program => "Program".into(),
            ProjectorKind::Preview => "Preview".into(),
            ProjectorKind::Multiview => "Multiview".into(),
            ProjectorKind::Solo(_, name) => name.clone(),
        }
    }
}

pub(crate) struct Projector {
    id: u64,
    kind: ProjectorKind,
    fullscreen: bool,
    /// Fullscreen changed: tell the window once.
    apply_fullscreen: bool,
}

fn solo_key(id: u64) -> String {
    format!("projector:{id}")
}

/// Scenes shown under Preview / Program in the Multiview.
const MULTIVIEW_SCENES: usize = 8;

impl ObsNextApp {
    pub(super) fn open_projector(&mut self, kind: ProjectorKind) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        self.projectors.push(Projector {
            id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            kind,
            fullscreen: false,
            apply_fullscreen: false,
        });
    }

    /// Single scene / source projectors: (extra canvas key, what it shows).
    pub(super) fn projector_solos(&self) -> Vec<(String, Solo)> {
        let mut v: Vec<(String, Solo)> = self
            .projectors
            .iter()
            .filter_map(|p| match &p.kind {
                ProjectorKind::Solo(what, _) => Some((solo_key(p.id), what.clone())),
                _ => None,
            })
            .collect();
        // The Multistream Chat's properties show it live.
        if let Some(id) = self.props_preview() {
            v.push((format!("props:{id}"), Solo::Source(id)));
        }
        v
    }

    /// A single scene / source projector's live picture.
    fn projector_solo(&self, ui: &egui::Ui, area: Rect, id: u64) {
        self.canvas_shown.set(true);
        let Some((tex, (w, h))) = self
            .engine
            .as_ref()
            .and_then(|e| e.iso_preview(&solo_key(id)))
        else {
            return;
        };
        let rect = widgets::fit_aspect(area, w.max(1) as f32 / h.max(1) as f32);
        ui.painter().image(
            tex,
            rect,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }

    pub(super) fn projector_windows(&mut self, ctx: &Context) {
        let mut list = std::mem::take(&mut self.projectors);
        let mut closed: Vec<u64> = Vec::new();
        let mut actions: Vec<MultiviewClick> = Vec::new();
        for pj in list.iter_mut() {
            let vid = ViewportId::from_hash_of(("obsnext-projector", pj.id));
            let title = format!("{} — Projector — OBS Next", pj.kind.title());
            let builder = ViewportBuilder::default()
                .with_title(title)
                .with_inner_size(vec2(960.0, 560.0))
                .with_min_inner_size(vec2(320.0, 180.0));
            ctx.show_viewport_immediate(vid, builder, |vctx, _class| {
                if pj.apply_fullscreen {
                    pj.apply_fullscreen = false;
                    vctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(pj.fullscreen));
                }
                let (close, esc, f11) = vctx.input(|i| {
                    (
                        i.viewport().close_requested(),
                        i.key_pressed(egui::Key::Escape),
                        i.key_pressed(egui::Key::F11),
                    )
                });
                if close {
                    closed.push(pj.id);
                }
                if esc {
                    if pj.fullscreen {
                        pj.fullscreen = false;
                        pj.apply_fullscreen = true;
                    } else {
                        closed.push(pj.id);
                    }
                }
                if f11 {
                    pj.fullscreen = !pj.fullscreen;
                    pj.apply_fullscreen = true;
                }
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(Color32::BLACK))
                    .show(vctx, |ui| {
                        let area = ui.max_rect();
                        let resp = ui.interact(area, ui.id().with("projector"), Sense::click());
                        match &pj.kind {
                            ProjectorKind::Solo(..) => self.projector_solo(ui, area, pj.id),
                            ProjectorKind::Program => {
                                self.projector_canvas(ui, area, Canvas::Program)
                            }
                            ProjectorKind::Preview => {
                                let canvas = if self.studio_mode {
                                    Canvas::Preview
                                } else {
                                    Canvas::Program
                                };
                                self.projector_canvas(ui, area, canvas)
                            }
                            ProjectorKind::Multiview => {
                                if let Some(a) = self.multiview(ui, area) {
                                    actions.push(a);
                                }
                            }
                        }
                        if resp.double_clicked() {
                            pj.fullscreen = !pj.fullscreen;
                            pj.apply_fullscreen = true;
                        }
                        resp.context_menu(|ui| {
                            widgets::menu_scroll(ui, |ui| {
                                let label = if pj.fullscreen {
                                    "Leave fullscreen  (Esc)"
                                } else {
                                    "Fullscreen  (F11 / double-click)"
                                };
                                if ui.button(label).clicked() {
                                    pj.fullscreen = !pj.fullscreen;
                                    pj.apply_fullscreen = true;
                                    ui.close_menu();
                                }
                                if ui.button("Close projector").clicked() {
                                    closed.push(pj.id);
                                    ui.close_menu();
                                }
                            });
                        });
                    });
            });
        }
        list.retain(|p| !closed.contains(&p.id));
        // Opened from inside a projector's menu while drawing: keep them.
        list.append(&mut self.projectors);
        self.projectors = list;
        for a in actions {
            match a {
                MultiviewClick::Preview(i) if self.studio_mode => {
                    self.preview_scene = Some(i);
                    self.selected_source = None;
                }
                MultiviewClick::Preview(i) | MultiviewClick::Program(i) => {
                    if self.compositor.program_scene != Some(i) {
                        self.compositor.set_program(i);
                        self.selected_source = None;
                    }
                }
            }
        }
    }

    /// A canvas filling `area` (letterboxed, no rounding or chrome).
    fn projector_canvas(&self, ui: &egui::Ui, area: Rect, canvas: Canvas) {
        let rect = widgets::fit_aspect(area, projector_aspect());
        if let Some(tex) = self.canvas_texture(canvas) {
            ui.painter().image(
                tex,
                rect,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
    }

    /// Preview and Program on top, the first scenes below (their latest
    /// snapshots; live when on screen). Click a scene: Preview in Studio
    /// Mode, else Program; double-click in Studio Mode: Program.
    fn multiview(&self, ui: &egui::Ui, area: Rect) -> Option<MultiviewClick> {
        let pad = 6.0;
        let top_h = area.height() * 0.6;
        let half = (area.width() - pad * 3.0) / 2.0;
        let top = |x: f32| {
            Rect::from_min_size(
                pos2(area.left() + pad + x * (half + pad), area.top() + pad),
                vec2(half, top_h - pad * 2.0),
            )
        };
        let preview_canvas = if self.studio_mode {
            Canvas::Preview
        } else {
            Canvas::Program
        };
        let p = ui.painter();
        let name = |i: Option<usize>| {
            i.and_then(|i| self.compositor.scenes.get(i))
                .map(|s| s.name.clone())
                .unwrap_or_default()
        };
        for (r, canvas, tag, color, scene) in [
            (
                top(0.0),
                preview_canvas,
                "PREVIEW",
                LIVE,
                name(if self.studio_mode {
                    self.preview_scene
                } else {
                    self.compositor.program_scene
                }),
            ),
            (
                top(1.0),
                Canvas::Program,
                "PROGRAM",
                REC,
                name(self.compositor.program_scene),
            ),
        ] {
            let inner = widgets::fit_aspect(r, projector_aspect());
            self.projector_canvas(ui, inner, canvas);
            p.rect_stroke(inner, 0.0, Stroke::new(3.0, color), StrokeKind::Outside);
            label(p, inner, &format!("{tag} · {scene}"));
        }

        // Scenes: two rows of four.
        let cols = 4.0;
        let cell_w = (area.width() - pad * (cols + 1.0)) / cols;
        let cell_h = (area.height() - top_h - pad * 2.0) / 2.0;
        let mut clicked = None;
        let program = self.compositor.program_scene;
        let preview = if self.studio_mode {
            self.preview_scene
        } else {
            None
        };
        for (i, scene) in self
            .compositor
            .scenes
            .iter()
            .take(MULTIVIEW_SCENES)
            .enumerate()
        {
            let (row, col) = ((i / 4) as f32, (i % 4) as f32);
            let cell = Rect::from_min_size(
                pos2(
                    area.left() + pad + col * (cell_w + pad),
                    area.top() + top_h + row * (cell_h + pad),
                ),
                vec2(cell_w, cell_h - pad),
            );
            let inner = widgets::fit_aspect(cell, projector_aspect());
            p.rect_filled(inner, 0.0, Color32::from_gray(18));
            // Live if it's on screen, else its latest snapshot.
            let tex = if program == Some(i) {
                self.canvas_texture(Canvas::Program)
            } else if preview == Some(i) {
                self.canvas_texture(Canvas::Preview)
            } else {
                None
            }
            .or_else(|| self.scene_thumbnail(&scene.name));
            if let Some(tex) = tex {
                p.image(
                    tex,
                    inner,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            let border = if program == Some(i) {
                Stroke::new(3.0, REC)
            } else if preview == Some(i) {
                Stroke::new(3.0, LIVE)
            } else {
                Stroke::new(1.0, Color32::from_gray(60))
            };
            p.rect_stroke(inner, 0.0, border, StrokeKind::Outside);
            label(p, inner, &format!("{}  {}", i + 1, scene.name));
            let resp = ui.interact(inner, ui.id().with(("mv_scene", i)), Sense::click());
            widgets::accessible(ui, inner, &resp, &format!("Scene {}", scene.name));
            if resp.double_clicked() && self.studio_mode {
                clicked = Some(MultiviewClick::Program(i));
            } else if resp.clicked() {
                clicked = Some(MultiviewClick::Preview(i));
            }
        }
        clicked
    }
}

pub(crate) enum MultiviewClick {
    Preview(usize),
    Program(usize),
}

/// A name tag at the bottom left of a view.
fn label(p: &egui::Painter, r: Rect, text: &str) {
    let galley = p.layout_no_wrap(text.to_string(), font_sb(13.0), Color32::WHITE);
    let bg = Rect::from_min_size(
        pos2(r.left() + 6.0, r.bottom() - galley.size().y - 12.0),
        galley.size() + vec2(12.0, 6.0),
    );
    p.rect_filled(bg, 4.0, Color32::from_black_alpha(180));
    p.galley(bg.min + vec2(6.0, 3.0), galley, Color32::WHITE);
}

fn projector_aspect() -> f32 {
    let (w, h) = crate::core::video::canvas();
    w.max(1) as f32 / h.max(1) as f32
}
