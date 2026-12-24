//! Settings → Video: base (canvas) resolution, output (scaled) resolution and
//! frame rate. Saved with the profile, like OBS Studio.

use crate::ui::widgets::Named;
use super::settings::settings_card;
use super::ObsNextApp;
use crate::core::capture::CaptureKind;
use crate::core::video::{self, VideoSettings, COMMON_FPS, COMMON_RESOLUTIONS};
use crate::ui::theme::{TEXT_DIM, WARN};
use egui::{vec2, RichText, Ui};

/// Output sizes offered for a canvas: OBS Studio's downscale steps.
const OUTPUT_STEPS: &[f32] = &[1.0, 1.25, 1.5, 1.6667, 2.0, 2.5, 3.0];

impl ObsNextApp {
    /// Apply new video settings: rebuild the canvases, keep scenes laid out
    /// the same on the new canvas, restart the plugin host at the new rate.
    pub(super) fn apply_video(&mut self, v: VideoSettings) -> Result<(), String> {
        let v = v.sanitized();
        let before = video::current();
        if v == before {
            return Ok(());
        }
        match &mut self.engine {
            Some(engine) => engine.set_video(v)?,
            None => video::store(v),
        }
        if (v.base_w, v.base_h) != (before.base_w, before.base_h) {
            self.rescale_scenes((before.base_w, before.base_h));
        }
        crate::core::plugin_runtime::restart();
        Ok(())
    }

    /// Scale every scene's item positions and sizes from a `from`-sized
    /// canvas to the current one, so layouts look the same. Items inside
    /// groups keep the group's own coordinates (the group item scales them).
    pub(super) fn rescale_scenes(&mut self, from: (u32, u32)) {
        let (fw, fh) = (from.0 as f32, from.1 as f32);
        if from == video::canvas() || fw <= 0.0 || fh <= 0.0 {
            return;
        }
        // Vertical scenes have their own canvas.
        for scene in self
            .compositor
            .scenes
            .iter_mut()
            .filter(|s| s.size.is_none())
        {
            for item in &mut scene.items {
                if let Some(t) = item.transform {
                    item.transform = Some(match item.source.kind {
                        // A nested scene is canvas-sized on both sides.
                        CaptureKind::Scene { .. } => t.rescaled_container(fw, fh),
                        _ => t.rescaled(fw, fh),
                    });
                }
            }
        }
    }

    /// The Video card on Settings → Video.
    pub(super) fn video_card(&mut self, ui: &mut Ui) {
        let current = video::current();
        let mut draft = self.video_draft.unwrap_or(current);
        let live =
            self.is_streaming() || self.record_started.is_some() || self.replay_started.is_some();
        let mut apply = false;
        let mut revert = false;

        settings_card(ui, "Video", |ui| {
            ui.label(
                RichText::new(
                    "Scenes are composed on the base canvas. Streams, recordings and the \
                     virtual camera get the output resolution, scaled on the GPU.",
                )
                .color(TEXT_DIM),
            );
            ui.add_space(10.0);
            ui.add_enabled_ui(!live, |ui| {
                egui::Grid::new("video_grid")
                    .num_columns(2)
                    .spacing(vec2(18.0, 12.0))
                    .min_col_width(140.0)
                    .show(ui, |ui| {
                        // Base (canvas) resolution.
                        ui.label(RichText::new("Base (canvas)").color(TEXT_DIM));
                        ui.horizontal(|ui| {
                            let before = (draft.base_w, draft.base_h);
                            egui::ComboBox::from_id_salt("video_base")
                                .selected_text(format!("{}×{}", draft.base_w, draft.base_h))
                                .width(130.0)
                                .show_ui(ui, |ui| {
                                    for &(w, h) in COMMON_RESOLUTIONS {
                                        let on = (draft.base_w, draft.base_h) == (w, h);
                                        if ui.selectable_label(on, format!("{w}×{h}")).clicked() {
                                            draft.base_w = w;
                                            draft.base_h = h;
                                        }
                                    }
                                }).named("Base (canvas) resolution");
                            size_fields(ui, "Base", &mut draft.base_w, &mut draft.base_h);
                            // A new canvas: keep the output at the same scale step.
                            if (draft.base_w, draft.base_h) != before {
                                let k = before.0 as f32 / draft.out_w.max(1) as f32;
                                let (w, h) = scaled(draft.base_w, draft.base_h, k);
                                draft.out_w = w;
                                draft.out_h = h;
                            }
                        });
                        ui.end_row();

                        // Output (scaled) resolution.
                        ui.label(RichText::new("Output (scaled)").color(TEXT_DIM));
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("video_out")
                                .selected_text(format!("{}×{}", draft.out_w, draft.out_h))
                                .width(130.0)
                                .show_ui(ui, |ui| {
                                    let mut seen = Vec::new();
                                    for &k in OUTPUT_STEPS {
                                        let (w, h) = scaled(draft.base_w, draft.base_h, k);
                                        if seen.contains(&(w, h)) {
                                            continue;
                                        }
                                        seen.push((w, h));
                                        let label = if k == 1.0 {
                                            format!("{w}×{h} (no scaling)")
                                        } else {
                                            format!("{w}×{h}")
                                        };
                                        if ui
                                            .selectable_label(
                                                (draft.out_w, draft.out_h) == (w, h),
                                                label,
                                            )
                                            .clicked()
                                        {
                                            draft.out_w = w;
                                            draft.out_h = h;
                                        }
                                    }
                                }).named("Output (scaled) resolution");
                            size_fields(ui, "Output", &mut draft.out_w, &mut draft.out_h);
                        });
                        ui.end_row();

                        // Frame rate.
                        ui.label(RichText::new("Frame rate").color(TEXT_DIM));
                        egui::ComboBox::from_id_salt("video_fps")
                            .selected_text(format!(
                                "{} fps",
                                video::fps_label(draft.fps_num, draft.fps_den)
                            ))
                            .width(130.0)
                            .show_ui(ui, |ui| {
                                for &(label, num, den) in COMMON_FPS {
                                    let on = draft.fps_num as u64 * den as u64
                                        == num as u64 * draft.fps_den as u64;
                                    if ui.selectable_label(on, format!("{label} fps")).clicked() {
                                        draft.fps_num = num;
                                        draft.fps_den = den;
                                    }
                                }
                            }).named("Frame rate");
                        ui.end_row();

                        // Downscale filter (canvas → output).
                        ui.label(RichText::new("Downscale filter").color(TEXT_DIM));
                        egui::ComboBox::from_id_salt("video_downscale")
                            .selected_text(draft.downscale.label())
                            .width(130.0)
                            .show_ui(ui, |ui| {
                                for f in video::ScaleFilter::DOWNSCALE {
                                    ui.selectable_value(&mut draft.downscale, f, f.label());
                                }
                            }).named("Downscale filter")
                            .response
                            .on_hover_text(
                                "How the canvas is scaled to the output resolution (built-in \
                                 encoders, OBS encoders and the virtual camera). Bicubic is OBS's \
                                 default; Lanczos is sharpest; Area suits big reductions. No \
                                 effect when output and canvas are the same size.",
                            );
                        ui.end_row();

                        // Colour space and range (OBS: Advanced → Video).
                        ui.label(RichText::new("Color space").color(TEXT_DIM));
                        egui::ComboBox::from_id_salt("video_color_space")
                            .selected_text(draft.color_space.label())
                            .width(130.0)
                            .show_ui(ui, |ui| {
                                for c in video::ColorSpace::ALL {
                                    ui.selectable_value(&mut draft.color_space, c, c.label());
                                }
                            }).named("Color space")
                            .response
                            .on_hover_text(
                                "How colours are encoded in streams, recordings and the virtual \
                                 camera. Rec. 709 is right for nearly everything; Rec. 601 for \
                                 older SD workflows; sRGB keeps Rec. 709 colours with the sRGB \
                                 curve (like OBS).",
                            );
                        ui.end_row();
                        ui.label(RichText::new("Color range").color(TEXT_DIM));
                        egui::ComboBox::from_id_salt("video_color_range")
                            .selected_text(draft.color_range.label())
                            .width(130.0)
                            .show_ui(ui, |ui| {
                                for r in video::ColorRange::ALL {
                                    ui.selectable_value(&mut draft.color_range, r, r.label());
                                }
                            }).named("Color range")
                            .response
                            .on_hover_text(
                                "Limited (16–235) is what video players and platforms expect. \
                                 Full (0–255) only if everything downstream is set for it, or \
                                 blacks and whites look washed out or crushed.",
                            );
                        ui.end_row();
                    });
            });

            let clean = draft.sanitized();
            let dirty = clean != current;
            ui.add_space(10.0);
            if live {
                ui.label(
                    RichText::new("Stop streaming and recording to change video settings.")
                        .color(WARN),
                );
            } else if dirty {
                let mut notes = Vec::new();
                if (clean.base_w, clean.base_h) != (current.base_w, current.base_h) {
                    notes.push("Scenes will be rescaled to the new canvas.");
                }
                if (clean.out_w, clean.out_h) != (draft.out_w, draft.out_h) {
                    notes.push(
                        "Sizes are rounded to even numbers, output no larger than the canvas.",
                    );
                }
                for n in notes {
                    ui.label(RichText::new(n).color(TEXT_DIM));
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(format!("Apply ({})", clean.label())).clicked() {
                        apply = true;
                    }
                    if ui.button("Revert").clicked() {
                        revert = true;
                    }
                });
            } else {
                ui.label(
                    RichText::new(format!(
                        "Running at {}×{} → {}.",
                        current.base_w,
                        current.base_h,
                        current.label()
                    ))
                    .color(TEXT_DIM),
                );
            }
        });

        self.video_draft = (draft != current).then_some(draft);
        if revert {
            self.video_draft = None;
        }
        if apply {
            match self.apply_video(draft) {
                Ok(()) => {
                    self.video_draft = None;
                    if let Err(e) = self.write_profile() {
                        self.notify(format!("Couldn't save the profile: {e}"));
                    }
                    self.notify(format!("Video: {}", video::current().label()));
                }
                Err(e) => self.notify(e),
            }
        }
    }
}

/// Width × height number fields.
fn size_fields(ui: &mut Ui, what: &str, w: &mut u32, h: &mut u32) {
    ui.add(egui::DragValue::new(w).range(64..=8192).speed(2.0)).named(format!("{what} width"));
    ui.label(RichText::new("×").color(TEXT_DIM));
    ui.add(egui::DragValue::new(h).range(64..=8192).speed(2.0)).named(format!("{what} height"));
}

/// The canvas divided by `k`, rounded to even pixels.
fn scaled(w: u32, h: u32, k: f32) -> (u32, u32) {
    let k = if k.is_finite() && k >= 1.0 { k } else { 1.0 };
    let even = |v: f32| ((v / 2.0).round() as u32 * 2).max(64);
    (even(w as f32 / k), even(h as f32 / k))
}
