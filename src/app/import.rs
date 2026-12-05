//! Import an OBS Studio scene collection (.json): parse, preview, apply.

use super::*;
use crate::ui::icons::Icon;
use crate::ui::theme::*;
use crate::ui::widgets::Tone;
use egui::{vec2, Align, Align2, Frame, Layout, Margin, RichText, Stroke, Ui};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Debug)]
pub(crate) struct SourceInfo {
    pub name: String,
    pub source_type: String,
    pub is_nested: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct ImportedScene {
    pub name: String,
    pub sources: Vec<SourceInfo>,
    pub nested_count: usize,
    pub unknown_count: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct ImportSummary {
    pub collection_name: String,
    pub scenes: Vec<ImportedScene>,
    pub total_sources: usize,
    pub total_nested: usize,
    pub total_unknown: usize,
}

enum Mapped {
    Video(CaptureSource),
    Audio,
    Skip,
}

/// Map an OBS source id (e.g. "game_capture", "wasapi_input_capture") to ours.
fn map_source(src: &SourceInfo) -> Mapped {
    if src.is_nested {
        return Mapped::Skip;
    }
    let t = src.source_type.as_str();
    let has = |needle: &str| t.contains(needle);
    let name = src.name.clone();
    if has("wasapi") || has("pulse") || has("coreaudio") || has("alsa") || has("jack") {
        Mapped::Audio
    } else if has("monitor_capture")
        || has("display_capture")
        || has("screen_capture")
        || has("xshm")
        || has("game_capture")
    {
        Mapped::Video(CaptureSource::display(name, 0))
    } else if has("window_capture") || has("xcomposite") {
        Mapped::Video(CaptureSource::window(name, ""))
    } else if has("dshow") || has("av_capture") || has("v4l2") || has("video_capture") {
        Mapped::Video(CaptureSource::camera(name, "default"))
    } else if has("browser") {
        Mapped::Video(CaptureSource::browser(name, ""))
    } else {
        // image_source, color_source, text, media, unknown: placeholder until supported.
        Mapped::Video(CaptureSource::image(name, ""))
    }
}

impl ObsNextApp {
    pub(super) fn import_window(&mut self, ctx: &Context) {
        if !self.show_import_dialog {
            return;
        }
        let mut open = true;
        let mut close = false;
        let mut apply = false;

        egui::Window::new(RichText::new("Import OBS Scene Collection").font(font_sb(16.0)))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .pivot(Align2::CENTER_CENTER)
            .default_pos(ctx.screen_rect().center())
            .show(ctx, |ui| {
                // Fixed width: stops the window from growing every frame.
                ui.set_width(640.0);
                ui.label(
                    RichText::new("Pick a scene collection exported by OBS Studio (usually in %APPDATA%\\obs-studio\\basic\\scenes).")
                        .color(TEXT_DIM),
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.import_path)
                            .hint_text("Path to .json")
                            .desired_width(400.0),
                    );
                    if widgets::action_button(ui, Some(Icon::Folder), None, "Browse…", Tone::Secondary, 32.0).clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("OBS Scene Collection", &["json"])
                            .pick_file()
                        {
                            self.import_path = path.display().to_string();
                            self.run_import_preview();
                        }
                    }
                    if widgets::action_button(ui, None, None, "Preview", Tone::Secondary, 32.0).clicked() {
                        self.run_import_preview();
                    }
                });

                if let Some(err) = &self.import_error {
                    ui.add_space(8.0);
                    ui.colored_label(REC, err.as_str());
                }

                if let Some(summary) = &self.import_preview {
                    ui.add_space(12.0);
                    summary_ui(ui, summary);
                }

                ui.add_space(14.0);
                ui.allocate_ui_with_layout(vec2(ui.available_width(), 40.0), Layout::right_to_left(Align::Center), |ui| {
                    let can_import = self.import_preview.is_some();
                    let tone = if can_import { Tone::Primary } else { Tone::Secondary };
                    if widgets::action_button(ui, None, None, "Import", tone, 38.0).clicked() && can_import {
                        apply = true;
                    }
                    if widgets::action_button(ui, None, None, "Cancel", Tone::Secondary, 38.0).clicked() {
                        close = true;
                    }
                    if can_import {
                        ui.label(RichText::new("Replaces the current scenes").color(WARN));
                    }
                });
            });

        if apply {
            if let Some(summary) = self.import_preview.clone() {
                self.apply_import(&summary);
            }
            close = true;
        }
        if close || !open {
            self.show_import_dialog = false;
        }
    }

    fn run_import_preview(&mut self) {
        match Self::parse_obs_collection(&self.import_path) {
            Ok(preview) => {
                self.import_preview = Some(preview);
                self.import_error = None;
            }
            Err(e) => {
                self.import_error = Some(e);
                self.import_preview = None;
            }
        }
    }

    fn apply_import(&mut self, summary: &ImportSummary) {
        self.compositor.clear();
        let mut audio_added = 0;
        for scene in &summary.scenes {
            let mut s = Scene::new(&scene.name);
            for src in &scene.sources {
                match map_source(src) {
                    Mapped::Video(source) => s.add_item(source),
                    Mapped::Audio => {
                        if !self.mixer.has(&src.name) {
                            self.mixer
                                .sources
                                .push(AudioSource::new(src.name.clone(), 0.0));
                            audio_added += 1;
                        }
                    }
                    Mapped::Skip => {}
                }
            }
            self.compositor.add_scene(s);
        }
        self.preview_scene = self.compositor.program_scene;
        self.selected_source = None;
        self.imported_scenes = summary.scenes.clone();
        self.notify(format!(
            "Imported {} scenes from \"{}\"{}",
            summary.scenes.len(),
            summary.collection_name,
            if audio_added > 0 {
                format!(" · {audio_added} audio channels")
            } else {
                String::new()
            }
        ));
    }

    pub(crate) fn parse_obs_collection(path: &str) -> Result<ImportSummary, String> {
        let data = fs::read_to_string(path).map_err(|e| format!("Failed to read file: {}", e))?;
        let json: Value =
            serde_json::from_str(&data).map_err(|e| format!("Invalid JSON: {}", e))?;
        let collection_name = json
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Untitled Collection")
            .to_string();

        let mut all_sources: HashMap<String, (String, String)> = HashMap::new();
        if let Some(sources) = json.get("sources").and_then(|v| v.as_array()) {
            for src in sources {
                if let (Some(name), Some(id)) = (
                    src.get("name").and_then(|v| v.as_str()),
                    src.get("id").and_then(|v| v.as_str()),
                ) {
                    let versioned = src
                        .get("versioned_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or(id);
                    all_sources.insert(name.to_string(), (id.to_string(), versioned.to_string()));
                }
            }
        }

        let mut scenes = Vec::new();
        let (mut total_sources, mut total_nested, mut total_unknown) = (0, 0, 0);
        // OBS stores scenes as entries in "sources" with id "scene" / "group".
        let scene_entries = json
            .get("sources")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .chain(
                json.get("groups")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten(),
            );
        for src in scene_entries {
            let Some(id) = src.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            if id != "scene" && id != "group" {
                continue;
            }
            let scene_name = src
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Unnamed")
                .to_string();
            let mut scene_sources = Vec::new();
            let (mut nested_count, mut unknown_count) = (0, 0);
            if let Some(items) = src
                .get("settings")
                .and_then(|s| s.get("items"))
                .and_then(|i| i.as_array())
            {
                for item in items {
                    let Some(src_name) = item.get("name").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let (src_id, src_type) = all_sources
                        .get(src_name)
                        .cloned()
                        .unwrap_or(("unknown".into(), "unknown".into()));
                    let is_nested = src_id == "scene" || src_id == "group";
                    if is_nested {
                        nested_count += 1;
                    }
                    if src_type == "unknown" {
                        unknown_count += 1;
                    }
                    scene_sources.push(SourceInfo {
                        name: src_name.to_string(),
                        source_type: if is_nested {
                            format!("nested {}", src_id)
                        } else {
                            src_type
                        },
                        is_nested,
                    });
                }
            }
            total_sources += scene_sources.len();
            total_nested += nested_count;
            total_unknown += unknown_count;
            scenes.push(ImportedScene {
                name: scene_name,
                sources: scene_sources,
                nested_count,
                unknown_count,
            });
        }
        if scenes.is_empty() {
            return Err("No scenes found in this file".into());
        }
        Ok(ImportSummary {
            collection_name,
            scenes,
            total_sources,
            total_nested,
            total_unknown,
        })
    }
}

fn summary_ui(ui: &mut Ui, summary: &ImportSummary) {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12)
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(&summary.collection_name)
                    .font(font_sb(16.0))
                    .color(TEXT),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                widgets::pill(
                    ui,
                    &format!("{} scenes", summary.scenes.len()),
                    ACCENT,
                    ACCENT.linear_multiply(0.14),
                    None,
                );
                widgets::pill(
                    ui,
                    &format!("{} sources", summary.total_sources),
                    TEXT_DIM,
                    SURFACE_HI,
                    None,
                );
                if summary.total_nested > 0 {
                    widgets::pill(
                        ui,
                        &format!("{} nested", summary.total_nested),
                        WARN,
                        WARN.linear_multiply(0.14),
                        None,
                    );
                }
                if summary.total_unknown > 0 {
                    widgets::pill(
                        ui,
                        &format!("{} unknown", summary.total_unknown),
                        REC,
                        REC.linear_multiply(0.14),
                        None,
                    );
                }
            });
            ui.add_space(10.0);
            egui::ScrollArea::vertical()
                .max_height(280.0)
                .show(ui, |ui| {
                    for scene in &summary.scenes {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&scene.name).font(font_sb(14.0)).color(TEXT));
                            let mut extra = format!("{} sources", scene.sources.len());
                            if scene.nested_count > 0 {
                                extra.push_str(&format!(" · {} nested", scene.nested_count));
                            }
                            if scene.unknown_count > 0 {
                                extra.push_str(&format!(" · {} unknown", scene.unknown_count));
                            }
                            ui.label(RichText::new(extra).color(MUTED));
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                            for src in &scene.sources {
                                let (fg, bg) = if src.source_type == "unknown" {
                                    (REC, REC.linear_multiply(0.14))
                                } else if src.is_nested {
                                    (WARN, WARN.linear_multiply(0.14))
                                } else {
                                    (TEXT_DIM, SURFACE_HI)
                                };
                                widgets::pill(ui, &src.name, fg, bg, None)
                                    .on_hover_text(src.source_type.as_str());
                            }
                        });
                        ui.add_space(8.0);
                    }
                });
        });
}
