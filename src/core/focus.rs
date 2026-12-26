//! Is a game in front? Full keyboards in the Input Overlay light letters and
//! digits only then, so typing in a browser, Discord or OBS Next itself
//! (passwords, chat) never shows up on stream.
//!
//! A game here is a window that fills its monitor (fullscreen or borderless,
//! how nearly every game runs), or Windows saying a fullscreen Direct3D app
//! is running, or a program the user listed. Browsers, chat apps and OBS
//! Next itself never count, even fullscreen.

use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Programs that are never a game (lowercase file names).
const NEVER: [&str; 16] = [
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "opera.exe",
    "opera_gx.exe",
    "brave.exe",
    "vivaldi.exe",
    "discord.exe",
    "slack.exe",
    "teams.exe",
    "ms-teams.exe",
    "explorer.exe",
    "notepad.exe",
    "obs64.exe",
    "obs-next.exe",
    "windowsterminal.exe",
];

struct Cache {
    at: Option<Instant>,
    extra: String,
    game: bool,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache {
    at: None,
    extra: String::new(),
    game: false,
});

/// True if the window in front is a game. `extra`: more program names that
/// count (comma or space separated, "game.exe" or "game"). Checked at most
/// every 200 ms.
pub fn game_focused(extra: &str) -> bool {
    let Ok(mut c) = CACHE.lock() else {
        return false;
    };
    if c.extra == extra && c.at.is_some_and(|t| t.elapsed() < Duration::from_millis(200)) {
        return c.game;
    }
    c.game = check(extra);
    c.at = Some(Instant::now());
    c.extra = extra.to_string();
    c.game
}

/// Program names from a list like "valorant, cs2.exe  r5apex".
fn listed(extra: &str) -> Vec<String> {
    extra
        .split([',', ' ', ';'])
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .map(|s| if s.ends_with(".exe") { s } else { format!("{s}.exe") })
        .collect()
}

/// Whether `exe` (lowercase) running a window that `fills` its monitor,
/// with Windows saying `d3d_fullscreen`, counts as a game.
fn decide(exe: &str, own: bool, fills: bool, d3d_fullscreen: bool, extra: &str) -> bool {
    if own || exe.is_empty() || NEVER.contains(&exe) {
        return false;
    }
    if listed(extra).iter().any(|e| e == exe) {
        return true;
    }
    fills || d3d_fullscreen
}

#[cfg(windows)]
fn check(extra: &str) -> bool {
    use sys::*;
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd == 0 {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let own = pid == std::process::id();
        let mut exe = String::new();
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process != 0 {
            let mut name = [0u16; 1024];
            let mut size = name.len() as u32;
            if QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut size) != 0 {
                let path = String::from_utf16_lossy(&name[..size as usize]);
                exe = path
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or_default()
                    .to_lowercase();
            }
            CloseHandle(process);
        }
        // Fills its monitor?
        let mut r = Rect::default();
        let mut fills = false;
        if GetWindowRect(hwnd, &mut r) != 0 {
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MonitorInfo {
                size: std::mem::size_of::<MonitorInfo>() as u32,
                ..Default::default()
            };
            if mon != 0 && GetMonitorInfoW(mon, &mut mi) != 0 {
                let m = mi.monitor;
                fills = r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom;
            }
        }
        // The desktop and shell windows "fill" the screen too.
        let mut class = [0u16; 64];
        let n = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
        let class = String::from_utf16_lossy(&class[..n]);
        if matches!(class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd") {
            return false;
        }
        let mut state = 0i32;
        let d3d = SHQueryUserNotificationState(&mut state) == 0 && state == QUNS_RUNNING_D3D_FULL_SCREEN;
        decide(&exe, own, fills, d3d, extra)
    }
}

#[cfg(not(windows))]
fn check(_extra: &str) -> bool {
    false
}

#[cfg(windows)]
mod sys {
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    pub struct Rect {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }
    #[repr(C)]
    #[derive(Default)]
    pub struct MonitorInfo {
        pub size: u32,
        pub monitor: Rect,
        pub work: Rect,
        pub flags: u32,
    }
    pub const MONITOR_DEFAULTTONEAREST: u32 = 2;
    pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    pub const QUNS_RUNNING_D3D_FULL_SCREEN: i32 = 3;
    #[link(name = "user32")]
    extern "system" {
        pub fn GetForegroundWindow() -> isize;
        pub fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
        pub fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
        pub fn MonitorFromWindow(hwnd: isize, flags: u32) -> isize;
        pub fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
        pub fn GetClassNameW(hwnd: isize, name: *mut u16, max: i32) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        pub fn QueryFullProcessImageNameW(
            process: isize,
            flags: u32,
            name: *mut u16,
            size: *mut u32,
        ) -> i32;
        pub fn CloseHandle(handle: isize) -> i32;
    }
    #[link(name = "shell32")]
    extern "system" {
        pub fn SHQueryUserNotificationState(state: *mut i32) -> i32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_counts_as_a_game() {
        // Fullscreen game: yes. Windowed game: only if listed.
        assert!(decide("cs2.exe", false, true, false, ""));
        assert!(!decide("cs2.exe", false, false, false, ""));
        assert!(decide("cs2.exe", false, false, false, "valorant, cs2"));
        assert!(decide("game.exe", false, false, true, ""));
        // Browsers / chat / OBS Next: never, even fullscreen or listed.
        assert!(!decide("chrome.exe", false, true, true, "chrome"));
        assert!(!decide("discord.exe", false, true, false, ""));
        assert!(!decide("whatever.exe", true, true, true, ""));
        assert!(!decide("", false, true, true, ""));
        assert_eq!(listed("Valorant  r5apex.exe;x"), ["valorant.exe", "r5apex.exe", "x.exe"]);
    }
}
