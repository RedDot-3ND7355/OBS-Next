//! Saving and loading user settings (outputs + profile) between sessions.
//!
//! Stored outside the project folder so stream keys never end up in git:
//! - Windows: `%APPDATA%\OBS-Next\settings.json`
//! - Linux/macOS: `$XDG_CONFIG_HOME/obs-next/settings.json` or `~/.config/obs-next/settings.json`

use super::*;

const SETTINGS_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct SavedSettings {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    profile_name: Option<String>,
    /// `None` = never saved (keep defaults); `Some(vec![])` = user removed all outputs.
    #[serde(default)]
    outputs: Option<Vec<Output>>,
}

fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("APPDATA") {
        PathBuf::from(dir).join("OBS-Next")
    } else if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME") {
        PathBuf::from(dir).join("obs-next")
    } else if let Some(home) = std::env::var_os("HOME") {
        PathBuf::from(home).join(".config").join("obs-next")
    } else {
        PathBuf::from("config")
    }
}

pub(super) fn settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

impl ObsNextApp {
    /// Apply saved settings on startup. A missing file just means first run.
    pub(super) fn load_saved_settings(&mut self) {
        let path = settings_path();
        let Ok(text) = fs::read_to_string(&path) else {
            return;
        };
        match serde_json::from_str::<SavedSettings>(&text) {
            Ok(saved) => {
                if let Some(name) = saved.profile_name.filter(|n| !n.trim().is_empty()) {
                    self.profile_name = name;
                }
                if let Some(outputs) = saved.outputs {
                    self.outputs = outputs;
                    self.outputs_draft = self.outputs.clone();
                }
            }
            Err(e) => {
                // Keep the broken file for inspection instead of overwriting it silently.
                let backup = path.with_extension("json.bak");
                let _ = fs::copy(&path, &backup);
                self.notify(format!(
                    "Couldn't read saved settings ({e}); using defaults"
                ));
            }
        }
    }

    /// Write current outputs + profile. Writes to a temp file then renames, so
    /// a crash mid-write can't leave a half-written settings file.
    pub(super) fn persist_settings(&mut self) -> Result<(), String> {
        let saved = SavedSettings {
            version: SETTINGS_VERSION,
            profile_name: Some(self.profile_name.clone()),
            outputs: Some(self.outputs.clone()),
        };
        let json = serde_json::to_string_pretty(&saved).map_err(|e| e.to_string())?;
        let path = settings_path();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Persist and report problems as a notification.
    pub(super) fn save_settings_quietly(&mut self) {
        if let Err(e) = self.persist_settings() {
            self.notify(format!("Couldn't save settings: {e}"));
        }
    }
}
