//! Crash reports, kept on this PC and sent only if the user chooses to.
//!
//! - A panic writes `crashes/crash-<time>.txt` in the config folder: the
//!   message, where it happened, a backtrace, the version and Windows build.
//! - `session.lock` is created at start and removed on a normal exit. If
//!   it's still there at the next start, OBS Next ended without exiting
//!   normally (a panic, or a hard crash that leaves no report of its own).
//! - Either way, the next start offers to open a GitHub issue prefilled
//!   with the report, which the user reads and submits themselves (nothing
//!   is sent automatically), or to look at the logs.

use std::path::PathBuf;

/// Where new issues go (the project's GitHub repository).
pub const ISSUES_URL: &str = "https://github.com/RedDot-3ND7355/OBS-Next/issues/new";

pub fn crashes_dir() -> PathBuf {
    crate::app_config_dir().join("crashes")
}

fn session_lock() -> PathBuf {
    crate::app_config_dir().join("session.lock")
}

/// Written with each crash report, so a panic on another thread (the app
/// kept running and exited normally) is still offered next time.
fn pending() -> PathBuf {
    crashes_dir().join("pending")
}

/// What the last run left behind.
#[derive(Debug, Clone)]
pub struct LastCrash {
    /// The crash report written by the panic hook, if it got that far.
    pub report: Option<(PathBuf, String)>,
}

/// Seconds since 1970, and as "YYYY-MM-DD HH-MM-SS" (UTC).
fn now() -> (u64, String) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        secs,
        format!(
            "{y:04}-{m:02}-{d:02} {:02}-{:02}-{:02}",
            rem / 3600,
            rem % 3600 / 60,
            rem % 60
        ),
    )
}

/// "Windows 10.0.26100" (or the OS family elsewhere).
pub fn os_version() -> String {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct OsVersionInfo {
            size: u32,
            major: u32,
            minor: u32,
            build: u32,
            platform: u32,
            csd: [u16; 128],
        }
        #[link(name = "ntdll")]
        extern "system" {
            fn RtlGetVersion(info: *mut OsVersionInfo) -> i32;
        }
        let mut info = OsVersionInfo {
            size: std::mem::size_of::<OsVersionInfo>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform: 0,
            csd: [0; 128],
        };
        if unsafe { RtlGetVersion(&mut info) } == 0 {
            return format!("Windows {}.{}.{}", info.major, info.minor, info.build);
        }
        "Windows".into()
    }
    #[cfg(not(windows))]
    {
        std::env::consts::OS.to_string()
    }
}

static LAST: std::sync::Mutex<Option<LastCrash>> = std::sync::Mutex::new(None);

/// What the previous run left behind (once; `None`: it exited normally, or
/// it's the first run).
pub fn take_last() -> Option<LastCrash> {
    LAST.lock().ok().and_then(|mut l| l.take())
}

/// Install the panic hook and mark the session as running (the previous
/// run's state goes to `take_last`).
pub fn start() {
    let _ = std::fs::create_dir_all(crashes_dir());
    // A panic leaves `pending` with its report; the lock alone means a hard
    // crash with no report (the newest one on disk is from an earlier crash,
    // already offered).
    let panicked = pending().exists();
    let previous = (session_lock().exists() || panicked).then(|| LastCrash {
        report: if panicked { newest_report() } else { None },
    });
    let _ = std::fs::remove_file(pending());
    if let Ok(mut l) = LAST.lock() {
        *l = previous;
    }
    let _ = std::fs::write(session_lock(), now().1);

    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "(no message)".into());
        let place = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        let backtrace = std::backtrace::Backtrace::force_capture();
        let (_, stamp) = now();
        let report = format!(
            "OBS Next {} crashed\n\nTime (UTC): {stamp}\nSystem: {}\nThread: {thread}\nWhere: {place}\nMessage: {message}\n\nBacktrace:\n{backtrace}\n",
            env!("CARGO_PKG_VERSION"),
            os_version(),
        );
        let path = crashes_dir().join(format!("crash-{stamp}.txt"));
        let _ = std::fs::write(&path, &report);
        let _ = std::fs::write(pending(), path.display().to_string());
        default(info);
    }));
}

/// A normal exit: the next start won't ask about a crash.
pub fn end() {
    let _ = std::fs::remove_file(session_lock());
}

/// The newest crash report (path, text), if any.
pub fn newest_report() -> Option<(PathBuf, String)> {
    list_reports().into_iter().next().and_then(|p| {
        let text = std::fs::read_to_string(&p).ok()?;
        Some((p, text))
    })
}

/// Crash reports, newest first.
pub fn list_reports() -> Vec<PathBuf> {
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(crashes_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    files.into_iter().map(|(_, p)| p).collect()
}

/// Percent-encode for a URL query value.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// A new-issue link with the report filled in (cut to fit a URL; the user
/// can attach the whole file).
pub fn issue_url(crash: &LastCrash) -> String {
    let (title, details) = match &crash.report {
        Some((_, text)) => {
            let first = text
                .lines()
                .find_map(|l| l.strip_prefix("Message: "))
                .unwrap_or("crash");
            let title: String = first.chars().take(80).collect();
            (format!("Crash: {title}"), text.clone())
        }
        None => (
            "OBS Next closed unexpectedly".to_string(),
            format!(
                "OBS Next {} closed without a crash report (a hard crash).\nSystem: {}\n",
                env!("CARGO_PKG_VERSION"),
                os_version()
            ),
        ),
    };
    // Long backtraces go past what browsers and GitHub accept in a link.
    let mut details: String = details.chars().take(5000).collect();
    if details.len() < crash.report.as_ref().map_or(0, |r| r.1.len()) {
        details.push_str("\n… (cut: please attach the full report file, its folder opens with this page)");
    }
    let body = format!(
        "**What were you doing when it happened?**\n\n\n**Crash report**\n```\n{details}\n```\n"
    );
    format!(
        "{ISSUES_URL}?title={}&body={}&labels=crash",
        encode(&title),
        encode(&body)
    )
}

/// Open a link in the default browser.
pub fn open_url(url: &str) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

/// Show a file or folder in Explorer.
pub fn reveal(path: &std::path::Path) {
    #[cfg(windows)]
    {
        let mut cmd = std::process::Command::new("explorer");
        if path.is_file() {
            cmd.arg("/select,").arg(path);
        } else {
            cmd.arg(path);
        }
        let _ = cmd.spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_queries() {
        assert_eq!(encode("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
    }

    #[test]
    fn issue_link_has_title_and_body() {
        let c = LastCrash {
            report: Some((
                PathBuf::from("x.txt"),
                "OBS Next crashed\nMessage: index out of bounds\n".into(),
            )),
        };
        let url = issue_url(&c);
        assert!(url.starts_with(ISSUES_URL));
        assert!(url.contains("title=Crash%3A%20index%20out%20of%20bounds"));
        assert!(url.contains("&body="));
    }
}
