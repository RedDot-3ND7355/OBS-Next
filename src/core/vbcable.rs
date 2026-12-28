//! VB-CABLE: VB-Audio's virtual audio cable (www.vb-cable.com), a
//! donationware driver by Vincent Burel. What's played into "CABLE Input"
//! comes out of the "CABLE Output" microphone and nowhere else, so a
//! projector can play into it unheard: Discord still gets the sound from
//! the shared projector window, or from CABLE Output as its microphone.
//!
//! OBS Next doesn't ship it: on request it downloads VB-Audio's own package
//! from their site, checks it against the hash of the release it was tested
//! with, and runs their setup (elevated, without its window). VB-Audio's
//! licensing allows a silent install as long as the user can tell it's
//! theirs and can donate: the UI says so and links to their page.

use std::sync::{Arc, Mutex};

/// VB-Audio's page (origin, donations, uninstall).
pub const SITE: &str = "https://vb-audio.com/Cable/";
const PACK_URL: &str = "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack46.zip";
/// SHA-256 of VBCABLE_Driver_Pack46.zip (Nov 2026): anything else is refused.
const PACK_SHA256: &str = "bc44e8974191a5a2427d6c979e2dab08dbb09925f3f435dfa2f0ba3e45b6eb90";
/// Win32 ERROR_CANCELLED: the UAC prompt was declined.
const CANCELLED: i32 = 1223;

#[derive(Clone, Debug, PartialEq, Default)]
pub enum State {
    #[default]
    Idle,
    Working(&'static str),
    Done,
    Failed(String),
}

pub type Shared = Arc<Mutex<State>>;

/// The cable's playback side ("CABLE Input (VB-Audio Virtual Cable)"), if
/// it's installed.
pub fn cable_input(outputs: &[String]) -> Option<String> {
    outputs
        .iter()
        .find(|n| n.starts_with("CABLE Input") && n.contains("VB-Audio"))
        .cloned()
}

fn set(state: &Shared, s: State) {
    if let Ok(mut g) = state.lock() {
        *g = s;
    }
}

/// Download and install VB-CABLE on a thread of its own; `state` follows it.
pub fn install(state: Shared) {
    set(&state, State::Working("Downloading VB-CABLE from vb-audio.com…"));
    std::thread::Builder::new()
        .name("vbcable-install".into())
        .spawn(move || {
            let r = run(&state);
            set(&state, match r {
                Ok(()) => State::Done,
                Err(e) => State::Failed(e),
            });
        })
        .ok();
}

fn run(state: &Shared) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    let zip = super::http::get_bytes(PACK_URL, 16 << 20).map_err(|e| format!("Couldn't download VB-CABLE ({e})"))?;
    let hash: String = Sha256::digest(&zip).iter().map(|b| format!("{b:02x}")).collect();
    if hash != PACK_SHA256 {
        return Err("The VB-CABLE download isn't the package OBS Next knows (it may have been updated): install it from vb-audio.com instead".into());
    }
    set(state, State::Working("Installing VB-CABLE (allow it in the prompt)…"));
    let dir = std::env::temp_dir().join("OBS-Next-VB-CABLE");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let r = (|| {
        let zip_path = dir.join("VBCABLE_Driver_Pack46.zip");
        std::fs::write(&zip_path, &zip).map_err(|e| e.to_string())?;
        // Windows' own tar unpacks zips (Windows 10 and later).
        let tar = std::env::var_os("SystemRoot")
            .map(|r| std::path::PathBuf::from(r).join("System32").join("tar.exe"))
            .unwrap_or_else(|| "tar.exe".into());
        let ok = quiet(&tar)
            .arg("-xf")
            .arg(&zip_path)
            .arg("-C")
            .arg(&dir)
            .status()
            .map_err(|e| e.to_string())?
            .success();
        let setup = dir.join("VBCABLE_Setup_x64.exe");
        if !ok || !setup.exists() {
            return Err("Couldn't unpack VB-CABLE".to_string());
        }
        // Elevated, silent (-i install, -h no window), waited for.
        let q = |p: &std::path::Path| p.to_string_lossy().replace('\'', "''");
        let script = format!(
            "try {{ $p = Start-Process -FilePath '{}' -ArgumentList '-i','-h' -WorkingDirectory '{}' -Verb RunAs -Wait -PassThru; exit $p.ExitCode }} catch {{ exit {CANCELLED} }}",
            q(&setup),
            q(&dir)
        );
        let code = quiet("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .status()
            .map_err(|e| e.to_string())?
            .code()
            .unwrap_or(-1);
        match code {
            0 => Ok(()),
            CANCELLED => Err("VB-CABLE wasn't installed (the prompt was declined)".into()),
            c => Err(format!("VB-CABLE's setup failed (code {c})")),
        }
    })();
    let _ = std::fs::remove_dir_all(&dir);
    r?;
    // Its devices take a moment to appear.
    for _ in 0..20 {
        if cable_input(&super::audio::Monitor::outputs()).is_some() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Err("VB-CABLE installed, but its devices haven't appeared yet: restart Windows to finish".into())
}

fn quiet(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_cable() {
        let outs = vec![
            "Headphones (Arctis)".to_string(),
            "CABLE In 16ch (VB-Audio Virtual Cable)".to_string(),
            "CABLE Input (VB-Audio Virtual Cable)".to_string(),
        ];
        assert_eq!(cable_input(&outs).as_deref(), Some("CABLE Input (VB-Audio Virtual Cable)"));
        assert_eq!(cable_input(&outs[..2]), None);
    }
}
