//! Updates from the project's GitHub Releases.
//!
//! A check asks GitHub for the latest release (one small HTTPS request, no
//! data about the user); if its version is newer than this build, the app
//! offers it. Installing downloads the release's setup .exe to the temp
//! folder, starts it, and closes OBS Next so the installer can replace it
//! (the installer reopens OBS Next when it's done).
//!
//! Checks run at most once a day on their own (Settings → General can turn
//! that off), or whenever the user asks.

use std::sync::{Arc, Mutex};

const LATEST: &str = "https://api.github.com/repos/RedDot-3ND7355/OBS-Next/releases/latest";

/// A release newer than this build.
#[derive(Debug, Clone)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub page: String,
    /// The setup .exe's download link and size (bytes).
    pub installer: Option<(String, u64)>,
}

#[derive(Debug, Clone, Default)]
pub enum State {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    /// Downloading the installer: bytes so far, total (0: not known yet).
    Downloading(u64, u64),
    /// Downloaded and started: OBS Next should close now.
    Installing,
    Failed(String),
}

/// The update check / download, run on its own thread.
#[derive(Clone, Default)]
pub struct Updater {
    state: Arc<Mutex<State>>,
}

/// "v1.2.3" / "1.2.3-beta" → (1, 2, 3).
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let core = v.split(['-', '+']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((
        it.next()??,
        it.next().flatten().unwrap_or(0),
        it.next().flatten().unwrap_or(0),
    ))
}

/// Is `tag` newer than `current`?
pub fn is_newer(tag: &str, current: &str) -> bool {
    match (parse_version(tag), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// The latest release, if it's newer than this build.
fn fetch_latest() -> Result<Option<Release>, String> {
    let ua = concat!("OBS-Next/", env!("CARGO_PKG_VERSION"));
    let resp = super::http::request(
        "GET",
        LATEST,
        &[
            ("Accept", "application/vnd.github+json"),
            ("User-Agent", ua),
        ],
        None,
    )?;
    if resp.status == 404 {
        return Err("no releases published yet".into());
    }
    if !resp.ok() {
        return Err(resp.error());
    }
    let v = resp.json();
    let tag = v["tag_name"].as_str().unwrap_or_default().to_string();
    if v["draft"].as_bool() == Some(true) || !is_newer(&tag, env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    let assets = v["assets"].as_array().cloned().unwrap_or_default();
    let pick = |want: &dyn Fn(&str) -> bool| {
        assets.iter().find_map(|a| {
            let name = a["name"].as_str()?.to_ascii_lowercase();
            want(&name).then(|| {
                (
                    a["browser_download_url"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    a["size"].as_u64().unwrap_or(0),
                )
            })
        })
    };
    let installer = pick(&|n: &str| n.ends_with(".exe") && n.contains("setup"))
        .or_else(|| pick(&|n: &str| n.ends_with(".exe")));
    Ok(Some(Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        notes: v["body"].as_str().unwrap_or_default().to_string(),
        page: v["html_url"].as_str().unwrap_or_default().to_string(),
        installer,
    }))
}

impl Updater {
    pub fn state(&self) -> State {
        self.state.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn set(&self, s: State) {
        if let Ok(mut st) = self.state.lock() {
            *st = s;
        }
    }

    pub fn busy(&self) -> bool {
        matches!(
            self.state(),
            State::Checking | State::Downloading(..) | State::Installing
        )
    }

    /// Ask GitHub for the latest release (in the background).
    pub fn check(&self, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        self.set(State::Checking);
        let (me, ctx) = (self.clone(), ctx.clone());
        std::thread::spawn(move || {
            me.set(match fetch_latest() {
                Ok(Some(r)) => State::Available(r),
                Ok(None) => State::UpToDate,
                Err(e) => State::Failed(e),
            });
            ctx.request_repaint();
        });
    }

    /// Download the release's installer and start it.
    pub fn install(&self, release: &Release, ctx: &egui::Context) {
        let Some((url, size)) = release.installer.clone() else {
            self.set(State::Failed(
                "this release has no installer to download".into(),
            ));
            return;
        };
        let version = release.version.clone();
        self.set(State::Downloading(0, size));
        let (me, ctx) = (self.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = (|| -> Result<std::path::PathBuf, String> {
                // Up to 1 GB, following GitHub's redirect to its file host.
                let bytes = super::http::get_bytes(&url, 1 << 30)?;
                if size > 0 && bytes.len() as u64 != size {
                    return Err("the download was cut short".into());
                }
                me.set(State::Downloading(bytes.len() as u64, bytes.len() as u64));
                let path = std::env::temp_dir().join(format!("OBS-Next-Setup-{version}.exe"));
                std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
                Ok(path)
            })();
            match result {
                Ok(path) => {
                    // Inno Setup: no questions, closes OBS Next if still
                    // open, reopens it when done.
                    let started = std::process::Command::new(&path)
                        .args(["/SILENT", "/CLOSEAPPLICATIONS", "/RESTARTAPPLICATIONS"])
                        .spawn();
                    me.set(match started {
                        Ok(_) => State::Installing,
                        Err(e) => State::Failed(format!("couldn't start the installer: {e}")),
                    });
                }
                Err(e) => me.set(State::Failed(e)),
            }
            ctx.request_repaint();
        });
    }
}

/// Last automatic check (Unix seconds), to check at most once a day.
pub fn last_check_path() -> std::path::PathBuf {
    crate::app_config_dir().join("update-check")
}

pub fn due() -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let last: u64 = std::fs::read_to_string(last_check_path())
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    if now.saturating_sub(last) < 86_400 {
        return false;
    }
    let _ = std::fs::write(last_check_path(), now.to_string());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("0.2"), Some((0, 2, 0)));
        assert_eq!(parse_version("v2.0.0-beta.1"), Some((2, 0, 0)));
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("v0.1.10", "0.1.9"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("nightly", "0.1.0"));
    }
}
