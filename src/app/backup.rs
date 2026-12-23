//! One-file backup of everything OBS Next keeps (Settings → General →
//! Backup): settings.json, every profile, every scene collection and the
//! panel layout, as one JSON file (`.obsnext-backup`).
//!
//! - **Export** saves everything first, so the file matches what's on
//!   screen. Stream keys live in Windows Credential Manager, not in the
//!   profile files; they're put in the backup only when asked (then the
//!   file holds them as plain text).
//! - **Restore** adds the backup's profiles and collections, replacing ones
//!   with the same name (others on this PC are kept), replaces the settings
//!   and panel layout, and reloads them all. A backup of the current setup
//!   is written to `backups\` in the config folder first, so a restore can
//!   be undone. Stream keys in the file go back into Credential Manager.
//!
//! Not included: chat sign-ins (Twitch / Kick tokens), and the files that
//! sources use (images, videos): those stay where they are.

use super::library::{self, LibKind};
use super::*;
use crate::ui::icons::Icon;
use crate::ui::theme::*;
use crate::ui::widgets::Tone;
use egui::{Align, Layout, RichText, Ui};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

const FORMAT: &str = "obs-next-backup";
const VERSION: u32 = 1;
pub(super) const EXTENSION: &str = "obsnext-backup";

#[derive(Serialize, Deserialize)]
struct Backup {
    format: String,
    version: u32,
    #[serde(default)]
    app_version: String,
    #[serde(default)]
    created_unix: u64,
    /// Profiles carry their stream keys.
    #[serde(default)]
    stream_keys: bool,
    #[serde(default)]
    settings: Option<Value>,
    #[serde(default)]
    workspace: Option<Value>,
    #[serde(default)]
    profiles: BTreeMap<String, Value>,
    #[serde(default)]
    collections: BTreeMap<String, Value>,
}

/// A backup picked for restoring, waiting for "Restore" to be confirmed.
pub(super) struct Pending {
    path: PathBuf,
    backup: Backup,
}

/// Backup card state.
#[derive(Default)]
pub(super) struct BackupUi {
    /// Put stream keys in exported backups.
    pub include_keys: bool,
    pub pending: Option<Pending>,
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// UTC date and time of a Unix time: (year, month, day, hour, minute).
fn civil(unix: u64) -> (i64, u32, u32, u32, u32) {
    let days = (unix / 86_400) as i64;
    let secs = unix % 86_400;
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, (secs / 3600) as u32, (secs % 3600 / 60) as u32)
}

fn date_stamp(unix: u64) -> String {
    let (y, m, d, _, _) = civil(unix);
    format!("{y:04}-{m:02}-{d:02}")
}

fn time_stamp(unix: u64) -> String {
    let (y, m, d, h, min) = civil(unix);
    format!("{y:04}-{m:02}-{d:02} {h:02}-{min:02} UTC")
}

/// `name.json` files of a folder, by name.
fn read_dir_json(dir: &Path) -> Result<BTreeMap<String, Value>, String> {
    let mut out = BTreeMap::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(out); // none yet
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Some(name) = p.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        let text = fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
        out.insert(name, value);
    }
    Ok(out)
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

/// A profile for the backup: keys filled in from Credential Manager
/// (`with_keys`), or taken out (also any the file still held).
fn profile_for_backup(value: Value, with_keys: bool, missing: &mut Vec<String>) -> Value {
    let Ok(mut p) = serde_json::from_value::<persist::SavedProfile>(value.clone()) else {
        return value; // unknown shape: as it is
    };
    for o in &mut p.outputs {
        let OutputSink::Rtmp { key, .. } = &mut o.sink else {
            continue;
        };
        if !with_keys {
            key.clear();
        } else if key.is_empty() && !o.key_id.is_empty() {
            match crate::core::secrets::load(&o.key_id) {
                Ok(Some(k)) => *key = k,
                _ => missing.push(o.name.clone()),
            }
        }
    }
    serde_json::to_value(&p).unwrap_or(value)
}

/// A restored profile: keys in the file go into Credential Manager (the
/// file keeps their ids); a key that can't be stored stays in the file,
/// like `write_profile` does.
fn profile_for_restore(name: &str, value: Value) -> Value {
    let Ok(mut p) = serde_json::from_value::<persist::SavedProfile>(value.clone()) else {
        return value;
    };
    for o in &mut p.outputs {
        let OutputSink::Rtmp { key, .. } = &mut o.sink else {
            continue;
        };
        if key.trim().is_empty() {
            continue;
        }
        if o.key_id.is_empty() {
            o.key_id = crate::core::secrets::new_id();
        }
        let label = format!("{} ({name})", o.name);
        if crate::core::secrets::store(&o.key_id, &label, key).is_ok() {
            key.clear();
        }
    }
    serde_json::to_value(&p).unwrap_or(value)
}

fn write_json(path: &Path, value: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    library::write_atomic(path, &text)
}

fn backups_dir() -> PathBuf {
    crate::app_config_dir().join("backups")
}

impl ObsNextApp {
    /// Everything as it is now (saved to disk first).
    fn make_backup(&mut self, with_keys: bool) -> Result<(Backup, Vec<String>), String> {
        self.autosave_scenes(true);
        self.autosave_workspace();
        self.persist_settings()?;
        let dir = crate::app_config_dir();
        let mut missing = Vec::new();
        let profiles = read_dir_json(&LibKind::Profile.dir())?
            .into_iter()
            .map(|(n, v)| (n, profile_for_backup(v, with_keys, &mut missing)))
            .collect();
        let backup = Backup {
            format: FORMAT.into(),
            version: VERSION,
            app_version: env!("CARGO_PKG_VERSION").into(),
            created_unix: now_unix(),
            stream_keys: with_keys,
            settings: read_json(&persist::settings_path()),
            workspace: read_json(&dir.join("workspace.json")),
            profiles,
            collections: read_dir_json(&LibKind::Collection.dir())?,
        };
        Ok((backup, missing))
    }

    fn write_backup(backup: &Backup, path: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(backup).map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, text).map_err(|e| e.to_string())?;
        fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    /// Export button: pick where, then write it.
    fn export_backup(&mut self) {
        let with_keys = self.backup_ui.include_keys;
        let Some(path) = rfd::FileDialog::new()
            .set_title("Export OBS Next backup")
            .set_file_name(format!(
                "OBS Next backup {}.{EXTENSION}",
                date_stamp(now_unix())
            ))
            .add_filter("OBS Next backup", &[EXTENSION])
            .save_file()
        else {
            return;
        };
        let result = self
            .make_backup(with_keys)
            .and_then(|(b, missing)| Self::write_backup(&b, &path).map(|()| (b, missing)));
        match result {
            Ok((b, missing)) => {
                let mut msg = format!(
                    "Backup saved: {} profile{}, {} scene collection{}",
                    b.profiles.len(),
                    if b.profiles.len() == 1 { "" } else { "s" },
                    b.collections.len(),
                    if b.collections.len() == 1 { "" } else { "s" },
                );
                if !missing.is_empty() {
                    msg.push_str(&format!(
                        " · no stored key found for: {}",
                        missing.join(", ")
                    ));
                }
                self.notify(msg);
            }
            Err(e) => self.notify(format!("Couldn't save the backup: {e}")),
        }
    }

    /// Restore button: pick a file and check it (restored once confirmed).
    fn pick_restore(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Restore OBS Next backup")
            .add_filter("OBS Next backup", &[EXTENSION])
            .pick_file()
        else {
            return;
        };
        let parsed = fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::from_str::<Backup>(&t).map_err(|e| e.to_string()));
        match parsed {
            Ok(b) if b.format != FORMAT => self.notify("That file isn't an OBS Next backup"),
            Ok(b) if b.version > VERSION => {
                self.notify("That backup is from a newer OBS Next: update OBS Next to restore it")
            }
            Ok(backup) => self.backup_ui.pending = Some(Pending { path, backup }),
            Err(e) => self.notify(format!("Couldn't read the backup: {e}")),
        }
    }

    /// Write the confirmed backup's files and reload everything from them.
    fn restore_backup(&mut self, backup: Backup) {
        if self.any_output_running() {
            self.notify("Stop streaming and recording first");
            return;
        }
        // Undo point: the current setup (keys stay in Credential Manager).
        let safety = backups_dir().join(format!(
            "Before restore {}.{EXTENSION}",
            time_stamp(now_unix())
        ));
        match self.make_backup(false) {
            Ok((current, _)) => {
                if let Err(e) = Self::write_backup(&current, &safety) {
                    self.notify(format!(
                        "Restore cancelled: couldn't back up the current setup ({e})"
                    ));
                    return;
                }
            }
            Err(e) => {
                self.notify(format!(
                    "Restore cancelled: couldn't back up the current setup ({e})"
                ));
                return;
            }
        }

        let result = (|| -> Result<(), String> {
            for (name, value) in backup.profiles {
                let value = profile_for_restore(&name, value);
                write_json(&LibKind::Profile.path(&name), &value)?;
            }
            for (name, value) in &backup.collections {
                write_json(&LibKind::Collection.path(name), value)?;
            }
            if let Some(s) = &backup.settings {
                write_json(&persist::settings_path(), s)?;
            }
            if let Some(w) = &backup.workspace {
                write_json(&crate::app_config_dir().join("workspace.json"), w)?;
            }
            Ok(())
        })();
        // Reloaded either way (part of it may be written), but a failure is
        // what's reported: the success message mustn't replace it.
        let failure = result.err().map(|e| {
            format!(
                "Restore stopped part way ({e}). Your previous setup is in {}",
                safety.display()
            )
        });

        // Reload, like at startup.
        let rate = self.sample_rate;
        self.load_saved_settings();
        self.saved_profile_name = self.profile_name.clone();
        self.load_profile();
        self.scenes_saved.clear();
        match fs::read_to_string(library::collection_path(&self.collection_name)) {
            Ok(text) => self.apply_scenes_json(&text),
            Err(_) => self.reset_scenes(),
        }
        self.load_workspace();
        crate::core::plugin_runtime::set_obs_dir(self.obs_dir());
        if self.sample_rate != rate {
            crate::core::plugin_runtime::restart();
        }
        self.notify(failure.unwrap_or_else(|| {
            format!(
                "Backup restored. Your previous setup was saved in {}",
                safety.display()
            )
        }));
    }

    /// Settings → General → Backup.
    pub(super) fn backup_card(&mut self, ui: &mut Ui) {
        let mut export = false;
        let mut pick = false;
        let mut confirm = false;
        let mut cancel = false;
        let mut open_folder = false;
        super::settings::settings_card(ui, "Backup", |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(
                        "Settings, every profile and scene collection, and your panel layout \
                         in one file: keep it safe, or move to another PC.",
                    )
                    .color(TEXT_DIM),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::action_button(
                        ui,
                        Some(Icon::ArrowUp),
                        None,
                        "Restore…",
                        Tone::Secondary,
                        34.0,
                    )
                    .clicked()
                    {
                        pick = true;
                    }
                    if widgets::action_button(
                        ui,
                        Some(Icon::ArrowDown),
                        None,
                        "Export backup…",
                        Tone::Secondary,
                        34.0,
                    )
                    .clicked()
                    {
                        export = true;
                    }
                });
            });
            ui.add_space(8.0);
            ui.checkbox(&mut self.backup_ui.include_keys, "Include stream keys")
                .on_hover_text(
                    "Off: profiles come back without their keys on another PC (on this PC \
                     they're still in Windows Credential Manager). On: the keys are in the \
                     file as plain text, so keep it private.",
                );
            ui.label(
                RichText::new(
                    "Not included: chat sign-ins, and the images / videos your sources use \
                     (they stay where they are).",
                )
                .font(font(12.0))
                .color(MUTED),
            );

            if let Some(p) = &self.backup_ui.pending {
                ui.add_space(12.0);
                let b = &p.backup;
                let file = p
                    .path
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let made = if b.created_unix > 0 {
                    format!(" (made {})", date_stamp(b.created_unix))
                } else {
                    String::new()
                };
                ui.label(
                    RichText::new(format!(
                        "Restore \"{file}\"{made}: {} profile{}, {} scene collection{}{}?",
                        b.profiles.len(),
                        if b.profiles.len() == 1 { "" } else { "s" },
                        b.collections.len(),
                        if b.collections.len() == 1 { "" } else { "s" },
                        if b.stream_keys {
                            ", with stream keys"
                        } else {
                            ""
                        },
                    ))
                    .color(TEXT),
                );
                ui.label(
                    RichText::new(
                        "Profiles and collections with the same names are replaced, others on \
                         this PC are kept; settings and panel layout are replaced. Your current \
                         setup is backed up first.",
                    )
                    .font(font(12.0))
                    .color(TEXT_DIM),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if widgets::action_button(
                        ui,
                        Some(Icon::Check),
                        None,
                        "Restore",
                        Tone::Primary,
                        32.0,
                    )
                    .clicked()
                    {
                        confirm = true;
                    }
                    if widgets::action_button(ui, None, None, "Cancel", Tone::Secondary, 32.0)
                        .clicked()
                    {
                        cancel = true;
                    }
                });
            } else if backups_dir().is_dir() {
                ui.add_space(4.0);
                if ui
                    .link(RichText::new("Open the automatic backups folder").font(font(12.0)))
                    .clicked()
                {
                    open_folder = true;
                }
            }
        });
        if export {
            self.export_backup();
        }
        if pick {
            self.pick_restore();
        }
        if cancel {
            self.backup_ui.pending = None;
        }
        if confirm {
            if let Some(p) = self.backup_ui.pending.take() {
                self.restore_backup(p.backup);
            }
        }
        if open_folder {
            #[cfg(windows)]
            let _ = std::process::Command::new("explorer")
                .arg(backups_dir())
                .spawn();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(civil(0), (1970, 1, 1, 0, 0));
        assert_eq!(civil(951_782_400), (2000, 2, 29, 0, 0));
        assert_eq!(civil(1_798_000_000), (2026, 12, 23, 4, 26));
    }
}
