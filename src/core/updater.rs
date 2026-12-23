//! Updates from the project's GitHub Releases.
//!
//! A check asks GitHub for the latest release (one small HTTPS request, no
//! data about the user); if its version is newer than this build, the app
//! offers it. Installing downloads the release's setup .exe to the temp
//! folder and checks it, then starts it once nothing is live, and closes
//! OBS Next so the installer can replace it (the installer reopens OBS Next
//! when it's done).
//!
//! Checks before anything runs:
//! - the download address must be this project's own GitHub release files
//!   (`DOWNLOADS`), whatever the API answer says;
//! - the file's SHA-256 must match the one GitHub records for the asset
//!   (the API's `digest`), or the `<installer>.sha256` file published next to
//!   it. Neither available: nothing is installed.
//! - (Once releases are signed, the installer's signature can be checked
//!   here too.)
//!
//! Checks run at most once a day on their own (Settings → General can turn
//! that off), or whenever the user asks.

use std::sync::{Arc, Mutex};

const LATEST: &str = "https://api.github.com/repos/RedDot-3ND7355/OBS-Next/releases/latest";
/// Where this project's release files live: installers from anywhere else
/// are never downloaded.
const DOWNLOADS: &str = "https://github.com/RedDot-3ND7355/OBS-Next/releases/download/";

/// A release newer than this build.
#[derive(Debug, Clone)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub page: String,
    /// The setup .exe's download link and size (bytes).
    pub installer: Option<(String, u64)>,
    /// The installer's SHA-256 (lower-case hex), from GitHub's record of
    /// the asset, else `None` (then the `.sha256` file is fetched).
    pub sha256: Option<String>,
    /// The published `<installer>.sha256` file's address, if any.
    pub sha256_file: Option<String>,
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
    /// Downloaded and checked; starts once nothing is live.
    Ready(std::path::PathBuf),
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
    let find = |want: &dyn Fn(&str) -> bool| {
        assets.iter().find(|a| {
            a["name"]
                .as_str()
                .is_some_and(|n| want(&n.to_ascii_lowercase()))
        })
    };
    let asset = find(&|n: &str| n.ends_with(".exe") && n.contains("setup"))
        .or_else(|| find(&|n: &str| n.ends_with(".exe")));
    let url_of = |a: &serde_json::Value| {
        a["browser_download_url"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    let installer = asset.map(|a| (url_of(a), a["size"].as_u64().unwrap_or(0)));
    // GitHub records each asset's SHA-256 ("sha256:<hex>").
    let sha256 = asset
        .and_then(|a| a["digest"].as_str())
        .and_then(|d| d.strip_prefix("sha256:"))
        .map(|h| h.to_ascii_lowercase());
    let sha256_file = asset
        .and_then(|a| a["name"].as_str())
        .map(|n| format!("{}.sha256", n.to_ascii_lowercase()))
        .and_then(|want| find(&|n: &str| n == want))
        .map(url_of);
    Ok(Some(Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        notes: v["body"].as_str().unwrap_or_default().to_string(),
        page: v["html_url"].as_str().unwrap_or_default().to_string(),
        installer,
        sha256,
        sha256_file,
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
            State::Checking | State::Downloading(..) | State::Ready(_) | State::Installing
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

    /// Download the release's installer and check it (`Ready` when done;
    /// `launch` starts it).
    pub fn install(&self, release: &Release, ctx: &egui::Context) {
        let Some((url, size)) = release.installer.clone() else {
            self.set(State::Failed(
                "this release has no installer to download".into(),
            ));
            return;
        };
        if !url.starts_with(DOWNLOADS) {
            self.set(State::Failed(
                "the installer isn't one of OBS Next's own release files".into(),
            ));
            return;
        }
        let release = release.clone();
        self.set(State::Downloading(0, size));
        let (me, ctx) = (self.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = (|| -> Result<std::path::PathBuf, String> {
                // The checksum first: without one, don't download at all.
                let want = match (&release.sha256, &release.sha256_file) {
                    (Some(h), _) => h.clone(),
                    (None, Some(f)) if f.starts_with(DOWNLOADS) => {
                        let text = super::http::get_bytes(f, 4096)?;
                        parse_sha256(&String::from_utf8_lossy(&text))
                            .ok_or("the release's checksum file is unreadable")?
                    }
                    _ => {
                        return Err("this release has no checksum, so it can't be checked: \
                                    download it from the release page instead"
                            .into())
                    }
                };
                // Up to 1 GB, following GitHub's redirect to its file host.
                let bytes = super::http::get_bytes(&url, 1 << 30)?;
                if size > 0 && bytes.len() as u64 != size {
                    return Err("the download was cut short".into());
                }
                if sha256_hex(&bytes) != want {
                    return Err("the download doesn't match the release's checksum".into());
                }
                me.set(State::Downloading(bytes.len() as u64, bytes.len() as u64));
                let path =
                    std::env::temp_dir().join(format!("OBS-Next-Setup-{}.exe", release.version));
                std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
                Ok(path)
            })();
            me.set(match result {
                Ok(path) => State::Ready(path),
                Err(e) => State::Failed(e),
            });
            ctx.request_repaint();
        });
    }

    /// Start a checked installer (call only when nothing is live).
    pub fn launch(&self, path: &std::path::Path) {
        // Inno Setup: no questions, closes OBS Next if still open, reopens
        // it when done.
        let started = std::process::Command::new(path)
            .args(["/SILENT", "/CLOSEAPPLICATIONS", "/RESTARTAPPLICATIONS"])
            .spawn();
        self.set(match started {
            Ok(_) => State::Installing,
            Err(e) => State::Failed(format!("couldn't start the installer: {e}")),
        });
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The hash in a `.sha256` file ("<hex>" or "<hex>  <name>").
fn parse_sha256(text: &str) -> Option<String> {
    let h = text.split_whitespace().next()?.to_ascii_lowercase();
    (h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())).then_some(h)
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
        let h = "a".repeat(64);
        assert_eq!(
            parse_sha256(&format!("{h}  OBS-Next-Setup-1.0.0.exe\n")),
            Some(h.clone())
        );
        assert_eq!(parse_sha256(&h.to_uppercase()), Some(h));
        assert_eq!(parse_sha256("not a hash"), None);
    }
}
