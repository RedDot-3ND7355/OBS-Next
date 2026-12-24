//! Profiles and scene collections, like OBS Studio:
//!
//! - a **profile** holds the outputs (services, stream keys, encoders,
//!   recording folder): `%APPDATA%\OBS-Next\profiles\<name>.json`;
//! - a **scene collection** holds the scenes, sources, layouts, plugin
//!   settings, filters and mixer: `…\collections\<name>.json`.
//!
//! Both can be created (empty or as a copy), switched, renamed and deleted.
//! Importing from OBS Studio creates new ones instead of overwriting.

use crate::ui::widgets::Named;
use super::*;
use crate::ui::theme::*;
use egui::{RichText, Ui};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LibKind {
    Profile,
    Collection,
}

impl LibKind {
    fn noun(self) -> &'static str {
        match self {
            LibKind::Profile => "profile",
            LibKind::Collection => "scene collection",
        }
    }
    pub(super) fn dir(self) -> PathBuf {
        crate::app_config_dir().join(match self {
            LibKind::Profile => "profiles",
            LibKind::Collection => "collections",
        })
    }
    pub(super) fn path(self, name: &str) -> PathBuf {
        self.dir().join(format!("{}.json", file_safe(name)))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LibOp {
    New,
    Duplicate,
    Rename,
}

/// Inline "name it" editor state for the library menus.
#[derive(Default)]
pub(crate) struct LibEdit {
    pub op: Option<(LibKind, LibOp)>,
    pub name: String,
    /// Delete waiting for a second click.
    pub confirm_delete: Option<(LibKind, String)>,
}

/// Windows-safe file name.
fn file_safe(name: &str) -> String {
    name.trim()
        .chars()
        .map(|c| {
            if r#"\/:*?"<>|"#.contains(c) || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect()
}

pub(super) fn collection_path(name: &str) -> PathBuf {
    LibKind::Collection.path(name)
}

pub(super) fn list(kind: LibKind) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(kind.dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            (p.extension().and_then(|x| x.to_str()) == Some("json"))
                .then(|| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
                .flatten()
        })
        .collect();
    names.sort_by_key(|n| n.to_lowercase());
    names
}

pub(super) fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|e| e.to_string())?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

impl ObsNextApp {
    fn lib_current(&self, kind: LibKind) -> &str {
        match kind {
            LibKind::Profile => &self.profile_name,
            LibKind::Collection => &self.collection_name,
        }
    }

    /// A name not used yet ("Name", "Name 2", …).
    pub(super) fn lib_unique(&self, kind: LibKind, base: &str) -> String {
        let taken = list(kind);
        let base = file_safe(base);
        let base = if base.is_empty() {
            "Untitled".to_string()
        } else {
            base
        };
        if !taken.iter().any(|t| t.eq_ignore_ascii_case(&base)) {
            return base;
        }
        (2..)
            .map(|i| format!("{base} {i}"))
            .find(|n| !taken.iter().any(|t| t.eq_ignore_ascii_case(n)))
            .unwrap_or(base)
    }

    /// Write the active profile's outputs to its file. Stream keys go to
    /// Windows Credential Manager and the file keeps only their ids; a key
    /// that can't be stored there (and read back) stays in the file, so no
    /// key is ever lost.
    pub(super) fn write_profile(&mut self) -> Result<(), String> {
        let mut saved = self.outputs.clone();
        let mut failed = None;
        for (o, s) in self.outputs.iter_mut().zip(saved.iter_mut()) {
            let crate::core::output::OutputSink::Rtmp { key, .. } = &mut s.sink else {
                continue;
            };
            if key.trim().is_empty() {
                // Key removed: forget the stored one too.
                if !o.key_id.is_empty() {
                    crate::core::secrets::delete(&o.key_id);
                    o.key_id.clear();
                    s.key_id.clear();
                }
                continue;
            }
            if o.key_id.is_empty() {
                o.key_id = crate::core::secrets::new_id();
                s.key_id = o.key_id.clone();
            }
            let label = format!("{} ({})", o.name, self.profile_name);
            match crate::core::secrets::store(&o.key_id, &label, key) {
                Ok(()) => key.clear(),
                Err(e) => failed = Some(format!("{}: {e}", o.name)),
            }
        }
        // The Output page's draft needs the new ids too, or saving it later
        // would store the same keys again under new ids.
        for d in &mut self.outputs_draft {
            if d.key_id.is_empty() {
                if let Some(o) = self
                    .outputs
                    .iter()
                    .find(|o| o.name == d.name && o.service == d.service)
                {
                    d.key_id = o.key_id.clone();
                }
            }
        }
        if let Some(e) = failed {
            if !self.key_store_warned {
                self.key_store_warned = true;
                eprintln!("stream key kept in the profile file: {e}");
            }
        }
        let json = serde_json::to_string_pretty(&super::persist::SavedProfile {
            outputs: saved,
            video: Some(crate::core::video::current()),
        })
        .map_err(|e| e.to_string())?;
        write_atomic(&LibKind::Profile.path(&self.profile_name), &json)
    }

    /// Fill in stream keys kept in Windows Credential Manager.
    fn load_stream_keys(&mut self) {
        let mut missing = Vec::new();
        for o in self.outputs.iter_mut().filter(|o| !o.key_id.is_empty()) {
            let crate::core::output::OutputSink::Rtmp { key, .. } = &mut o.sink else {
                continue;
            };
            if !key.is_empty() {
                continue; // the file still had it (store failed last time)
            }
            match crate::core::secrets::load(&o.key_id) {
                Ok(Some(k)) => *key = k,
                Ok(None) => missing.push(o.name.clone()),
                Err(e) => missing.push(format!("{} ({e})", o.name)),
            }
        }
        if !missing.is_empty() {
            self.notify(format!(
                "Stream key not found in Windows Credential Manager for: {} — paste it again in Settings → Output",
                missing.join(", ")
            ));
        }
    }

    /// Load the active profile's outputs (first run: keep the defaults).
    pub(super) fn load_profile(&mut self) {
        let Ok(text) = fs::read_to_string(LibKind::Profile.path(&self.profile_name)) else {
            return; // created on the next save
        };
        match serde_json::from_str::<super::persist::SavedProfile>(&text) {
            Ok(p) => {
                self.outputs = p.outputs;
                self.load_stream_keys();
                self.outputs_draft = self.outputs.clone();
                self.draft_dirty = false;
                // Profiles saved before video settings existed keep the
                // current ones.
                if let Some(v) = p.video {
                    self.video_draft = None;
                    if let Err(e) = self.apply_video(v) {
                        self.notify(format!("Video settings: {e}"));
                    }
                }
            }
            Err(e) => self.notify(format!(
                "Couldn't read profile \"{}\": {e}",
                self.profile_name
            )),
        }
    }

    fn busy(&mut self) -> bool {
        let busy =
            self.is_streaming() || self.record_started.is_some() || self.replay_started.is_some();
        if busy {
            self.notify("Stop streaming and recording first");
        }
        busy
    }

    pub(super) fn switch_profile(&mut self, name: &str) {
        if name == self.profile_name || self.busy() {
            return;
        }
        self.save_settings_quietly(); // current profile first
        self.profile_name = name.to_string();
        self.saved_profile_name = self.profile_name.clone();
        self.load_profile();
        self.save_settings_quietly();
        self.notify(format!("Profile \"{name}\""));
    }

    pub(super) fn switch_collection(&mut self, name: &str) {
        if name == self.collection_name {
            return;
        }
        self.autosave_scenes(true); // current collection first
        let text = fs::read_to_string(collection_path(name)).ok();
        self.collection_name = name.to_string();
        match text {
            Some(t) => self.apply_scenes_json(&t),
            None => self.reset_scenes(),
        }
        self.save_settings_quietly();
        self.notify(format!("Scene collection \"{name}\""));
    }

    /// Empty collection: one blank scene, default mixer.
    pub(super) fn reset_scenes(&mut self) {
        self.compositor.clear();
        self.compositor.add_scene(Scene::new("Scene"));
        self.compositor.set_program(0);
        self.preview_scene = Some(0);
        self.last_program = None;
        self.transition_from = None;
        self.selected_source = None;
        self.mixer.sources = vec![
            AudioSource::new("Desktop Audio", AudioDevice::DefaultOutput, 0.0),
            AudioSource::new("Mic/Aux", AudioDevice::DefaultInput, 0.0),
        ];
        self.mixer_dirty = true;
        self.scenes_saved.clear();
        self.autosave_scenes(true);
    }

    /// New (empty, or a copy of the current one) profile/collection; switch to it.
    pub(super) fn lib_create(&mut self, kind: LibKind, name: &str, copy: bool) {
        let name = self.lib_unique(kind, name);
        match kind {
            LibKind::Profile => {
                if self.busy() {
                    return;
                }
                self.save_settings_quietly();
                self.profile_name = name.clone();
                self.saved_profile_name = name.clone();
                // A copy gets its own stored keys (same keys, new ids), so
                // changing one profile's key doesn't change the other's.
                for o in &mut self.outputs {
                    o.key_id.clear();
                }
                if !copy {
                    self.outputs = default_outputs();
                    self.outputs_draft = self.outputs.clone();
                    self.draft_dirty = false;
                }
                self.save_settings_quietly();
            }
            LibKind::Collection => {
                self.autosave_scenes(true);
                self.collection_name = name.clone();
                if copy {
                    self.scenes_saved.clear();
                    self.autosave_scenes(true);
                } else {
                    self.reset_scenes();
                }
                self.save_settings_quietly();
            }
        }
        self.notify(format!("Created {} \"{name}\"", kind.noun()));
    }

    pub(super) fn lib_rename(&mut self, kind: LibKind, new_name: &str) {
        let old = self.lib_current(kind).to_string();
        let new_name = file_safe(new_name);
        if new_name.is_empty() || new_name == old {
            return;
        }
        if list(kind)
            .iter()
            .any(|n| n.eq_ignore_ascii_case(&new_name) && !n.eq_ignore_ascii_case(&old))
        {
            self.notify(format!(
                "A {} named \"{new_name}\" already exists",
                kind.noun()
            ));
            return;
        }
        let _ = fs::rename(kind.path(&old), kind.path(&new_name));
        match kind {
            LibKind::Profile => {
                self.profile_name = new_name.clone();
                self.saved_profile_name = new_name.clone();
            }
            LibKind::Collection => self.collection_name = new_name.clone(),
        }
        self.save_settings_quietly();
        self.autosave_scenes(true);
        self.notify(format!("Renamed to \"{new_name}\""));
    }

    /// Delete the current profile/collection and switch to another one.
    pub(super) fn lib_delete(&mut self, kind: LibKind) {
        let current = self.lib_current(kind).to_string();
        let others: Vec<String> = list(kind).into_iter().filter(|n| *n != current).collect();
        let Some(next) = others.first().cloned() else {
            self.notify(format!("Can't delete the only {}", kind.noun()));
            return;
        };
        if kind == LibKind::Profile && self.busy() {
            return;
        }
        match kind {
            LibKind::Profile => {
                // Its stored keys go with it.
                for o in &self.outputs {
                    if !o.key_id.is_empty() {
                        crate::core::secrets::delete(&o.key_id);
                    }
                }
                self.profile_name = next.clone();
                self.saved_profile_name = next.clone();
                self.load_profile();
            }
            LibKind::Collection => {
                self.collection_name = next.clone();
                match fs::read_to_string(collection_path(&next)) {
                    Ok(t) => self.apply_scenes_json(&t),
                    Err(_) => self.reset_scenes(),
                }
            }
        }
        let _ = fs::remove_file(kind.path(&current));
        self.save_settings_quietly();
        self.notify(format!("Deleted \"{current}\" · now using \"{next}\""));
    }

    /// Picker + New / Duplicate / Rename / Delete for profiles or collections.
    /// Returns true when an action was taken (menus close).
    pub(super) fn library_ui(&mut self, ui: &mut Ui, kind: LibKind) -> bool {
        // Make sure the current one exists on disk so it's listed.
        let mut names = list(kind);
        let current = self.lib_current(kind).to_string();
        if !names.iter().any(|n| *n == current) {
            names.push(current.clone());
            names.sort_by_key(|n| n.to_lowercase());
        }
        let mut done = false;
        for name in &names {
            let is_current = *name == current;
            if widgets::menu_check(ui, is_current, name).clicked() && !is_current {
                match kind {
                    LibKind::Profile => self.switch_profile(name),
                    LibKind::Collection => self.switch_collection(name),
                }
                done = true;
            }
        }

        let editing = self
            .lib_edit
            .op
            .filter(|(k, _)| *k == kind)
            .map(|(_, op)| op);
        if let Some(op) = editing {
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.lib_edit.name)
                        .hint_text(format!("{} name", kind.noun()))
                        .desired_width(widgets::MENU_WIDTH - 96.0),
                ).named("Name");
                edit.request_focus();
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let label = match op {
                    LibOp::Rename => "Rename",
                    _ => "Create",
                };
                if ui.button(label).clicked() || enter {
                    let name = self.lib_edit.name.trim().to_string();
                    if !name.is_empty() {
                        match op {
                            LibOp::New => self.lib_create(kind, &name, false),
                            LibOp::Duplicate => self.lib_create(kind, &name, true),
                            LibOp::Rename => self.lib_rename(kind, &name),
                        }
                        done = true;
                    }
                    self.lib_edit.op = None;
                }
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.lib_edit.op = None;
                }
            });
        } else {
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                let mut start = |op: LibOp, initial: String| {
                    self.lib_edit.op = Some((kind, op));
                    self.lib_edit.name = initial;
                    self.lib_edit.confirm_delete = None;
                };
                if ui
                    .small_button("New")
                    .on_hover_text(format!("New empty {}", kind.noun()))
                    .clicked()
                {
                    start(LibOp::New, String::new());
                }
                if ui
                    .small_button("Duplicate")
                    .on_hover_text(format!("Copy this {}", kind.noun()))
                    .clicked()
                {
                    start(LibOp::Duplicate, format!("{current} copy"));
                }
                if ui.small_button("Rename").clicked() {
                    start(LibOp::Rename, current.clone());
                }
                let confirming = self
                    .lib_edit
                    .confirm_delete
                    .as_ref()
                    .is_some_and(|(k, n)| *k == kind && *n == current);
                let del = ui.add(
                    egui::Button::new(
                        RichText::new(if confirming {
                            "Really delete?"
                        } else {
                            "Delete"
                        })
                        .color(REC),
                    )
                    .small(),
                );
                if del.clicked() {
                    if confirming {
                        self.lib_edit.confirm_delete = None;
                        self.lib_delete(kind);
                        done = true;
                    } else {
                        self.lib_edit.confirm_delete = Some((kind, current.clone()));
                    }
                }
            });
        }
        done
    }
}

/// Outputs of a brand-new profile.
fn default_outputs() -> Vec<Output> {
    vec![
        Output::for_service(crate::core::output::Service::Twitch, 6000),
        Output::for_service(crate::core::output::Service::Recording, 8000),
    ]
}
