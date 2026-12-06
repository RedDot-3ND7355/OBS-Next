//! Global hotkeys.
//!
//! Like OBS Studio, keys are *polled* (GetAsyncKeyState, 100×/s) on a small
//! background thread instead of registered with the OS: hotkeys work while a
//! game has focus, never swallow the key from that game, and report releases
//! too (push-to-talk).

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

/// A key (Windows virtual-key code) plus modifiers. Mouse side buttons are
/// VK_XBUTTON1/2 (0x05/0x06).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct Combo {
    pub vk: u32,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub win: bool,
}

impl Combo {
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".into());
        }
        if self.shift {
            parts.push("Shift".into());
        }
        if self.alt {
            parts.push("Alt".into());
        }
        if self.win {
            parts.push("Win".into());
        }
        parts.push(vk_name(self.vk));
        parts.join(" + ")
    }
}

pub fn vk_name(vk: u32) -> String {
    match vk {
        0x05 => "Mouse 4".into(),
        0x06 => "Mouse 5".into(),
        0x04 => "Middle mouse".into(),
        0x08 => "Backspace".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x13 => "Pause".into(),
        0x14 => "Caps Lock".into(),
        0x20 => "Space".into(),
        0x21 => "Page Up".into(),
        0x22 => "Page Down".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x25 => "Left".into(),
        0x26 => "Up".into(),
        0x27 => "Right".into(),
        0x28 => "Down".into(),
        0x2C => "Print Screen".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(vk).map(String::from).unwrap_or_default(),
        0x60..=0x69 => format!("Num {}", vk - 0x60),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x91 => "Scroll Lock".into(),
        0xBA => ";".into(),
        0xBB => "=".into(),
        0xBC => ",".into(),
        0xBD => "-".into(),
        0xBE => ".".into(),
        0xBF => "/".into(),
        0xC0 => "`".into(),
        0xDB => "[".into(),
        0xDC => "\\".into(),
        0xDD => "]".into(),
        other => format!("Key {other:#04X}"),
    }
}

/// egui key → Windows virtual-key code (for binding hotkeys in the UI).
#[rustfmt::skip]
pub fn vk_from_egui(key: egui::Key) -> Option<u32> {
    use egui::Key::*;
    Some(match key {
        A => 0x41, B => 0x42, C => 0x43, D => 0x44, E => 0x45, F => 0x46, G => 0x47,
        H => 0x48, I => 0x49, J => 0x4A, K => 0x4B, L => 0x4C, M => 0x4D, N => 0x4E,
        O => 0x4F, P => 0x50, Q => 0x51, R => 0x52, S => 0x53, T => 0x54, U => 0x55,
        V => 0x56, W => 0x57, X => 0x58, Y => 0x59, Z => 0x5A,
        Num0 => 0x30, Num1 => 0x31, Num2 => 0x32, Num3 => 0x33, Num4 => 0x34,
        Num5 => 0x35, Num6 => 0x36, Num7 => 0x37, Num8 => 0x38, Num9 => 0x39,
        F1 => 0x70, F2 => 0x71, F3 => 0x72, F4 => 0x73, F5 => 0x74, F6 => 0x75,
        F7 => 0x76, F8 => 0x77, F9 => 0x78, F10 => 0x79, F11 => 0x7A, F12 => 0x7B,
        F13 => 0x7C, F14 => 0x7D, F15 => 0x7E, F16 => 0x7F, F17 => 0x80, F18 => 0x81,
        F19 => 0x82, F20 => 0x83,
        ArrowLeft => 0x25, ArrowUp => 0x26, ArrowRight => 0x27, ArrowDown => 0x28,
        Space => 0x20, Enter => 0x0D, Tab => 0x09, Backspace => 0x08,
        Insert => 0x2D, Delete => 0x2E, Home => 0x24, End => 0x23,
        PageUp => 0x21, PageDown => 0x22,
        Minus => 0xBD, Plus | Equals => 0xBB, Comma => 0xBC, Period => 0xBE,
        Slash => 0xBF, Backtick => 0xC0, Semicolon => 0xBA,
        OpenBracket => 0xDB, CloseBracket => 0xDD, Backslash => 0xDC,
        _ => return None,
    })
}

/// Polls the bound combos; reports (binding index, pressed/released).
pub struct HotkeyEngine {
    combos: Arc<Mutex<Vec<Combo>>>,
    events: Receiver<(usize, bool)>,
    /// While binding a key in Settings, hotkeys don't fire.
    pub paused: Arc<AtomicBool>,
}

impl HotkeyEngine {
    pub fn start(wake: impl Fn() + Send + 'static) -> Self {
        let combos: Arc<Mutex<Vec<Combo>>> = Arc::default();
        let paused = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        {
            let (combos, paused) = (combos.clone(), paused.clone());
            std::thread::Builder::new()
                .name("hotkeys".into())
                .spawn(move || {
                    let mut down: Vec<bool> = Vec::new();
                    loop {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        let list = combos.lock().map(|c| c.clone()).unwrap_or_default();
                        down.resize(list.len(), false);
                        let skip = paused.load(Ordering::Relaxed);
                        let mut any = false;
                        for (i, c) in list.iter().enumerate() {
                            let now = !skip && platform::held(c);
                            if now != down[i] {
                                down[i] = now;
                                if tx.send((i, now)).is_err() {
                                    return; // app closed
                                }
                                any = true;
                            }
                        }
                        if any {
                            wake();
                        }
                    }
                })
                .ok();
        }
        Self {
            combos,
            events: rx,
            paused,
        }
    }

    /// Replace the bound combos (indexes match the app's binding list).
    pub fn set(&self, combos: Vec<Combo>) {
        if let Ok(mut c) = self.combos.lock() {
            if *c != combos {
                *c = combos;
            }
        }
    }

    pub fn events(&self) -> Vec<(usize, bool)> {
        self.events.try_iter().collect()
    }
}

#[cfg(windows)]
mod platform {
    use super::Combo;

    #[link(name = "user32")]
    extern "system" {
        fn GetAsyncKeyState(vk: i32) -> i16;
    }

    fn is_down(vk: i32) -> bool {
        unsafe { GetAsyncKeyState(vk) as u16 & 0x8000 != 0 }
    }

    /// The key is down with exactly these modifiers.
    pub fn held(c: &Combo) -> bool {
        if c.vk == 0 || !is_down(c.vk as i32) {
            return false;
        }
        let ctrl = is_down(0x11);
        let shift = is_down(0x10);
        let alt = is_down(0x12);
        let win = is_down(0x5B) || is_down(0x5C);
        ctrl == c.ctrl && shift == c.shift && alt == c.alt && win == c.win
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn held(_c: &super::Combo) -> bool {
        false // global hotkeys: Windows only for now
    }
}

/// Windows virtual-key code for an OBS key name (`OBS_KEY_F1`,
/// `OBS_KEY_NUM5`, `OBS_KEY_MOUSE4`…), as saved in OBS's hotkey bindings.
pub fn vk_from_obs(name: &str) -> Option<u32> {
    let k = name.strip_prefix("OBS_KEY_")?;
    // Letters and digits.
    if k.len() == 1 {
        let c = k.as_bytes()[0];
        if c.is_ascii_uppercase() || c.is_ascii_digit() {
            return Some(c as u32);
        }
    }
    // Function keys F1–F24.
    if let Some(n) = k.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=24).contains(&n) {
            return Some(0x6F + n);
        }
    }
    // Numpad digits.
    if let Some(n) = k.strip_prefix("NUM").and_then(|n| n.parse::<u32>().ok()) {
        if n <= 9 {
            return Some(0x60 + n);
        }
    }
    Some(match k {
        "NUMASTERISK" => 0x6A,
        "NUMPLUS" => 0x6B,
        "NUMMINUS" => 0x6D,
        "NUMPERIOD" | "NUMCOMMA" => 0x6E,
        "NUMSLASH" => 0x6F,
        "NUMLOCK" => 0x90,
        "SPACE" => 0x20,
        "RETURN" | "ENTER" | "NUMENTER" => 0x0D,
        "ESCAPE" => 0x1B,
        "TAB" => 0x09,
        "BACKSPACE" => 0x08,
        "INSERT" => 0x2D,
        "DELETE" => 0x2E,
        "HOME" => 0x24,
        "END" => 0x23,
        "PAGEUP" => 0x21,
        "PAGEDOWN" => 0x22,
        "LEFT" => 0x25,
        "UP" => 0x26,
        "RIGHT" => 0x27,
        "DOWN" => 0x28,
        "PAUSE" => 0x13,
        "PRINT" => 0x2C,
        "SCROLLLOCK" => 0x91,
        "CAPSLOCK" => 0x14,
        "MINUS" => 0xBD,
        "EQUAL" | "PLUS" => 0xBB,
        "BRACKETLEFT" => 0xDB,
        "BRACKETRIGHT" => 0xDD,
        "BACKSLASH" => 0xDC,
        "SEMICOLON" => 0xBA,
        "APOSTROPHE" => 0xDE,
        "COMMA" => 0xBC,
        "PERIOD" => 0xBE,
        "SLASH" => 0xBF,
        "ASCIITILDE" | "QUOTELEFT" => 0xC0,
        // Left/right clicks would fire constantly: not imported.
        "MOUSE3" => 0x04,
        "MOUSE4" => 0x05,
        "MOUSE5" => 0x06,
        _ => return None,
    })
}

/// A combo from one OBS binding (`{"key": "OBS_KEY_F1", "shift": true, …}`).
pub fn combo_from_obs(binding: &serde_json::Value) -> Option<Combo> {
    let vk = vk_from_obs(binding.get("key")?.as_str()?)?;
    let flag = |k: &str| binding.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
    Some(Combo {
        vk,
        ctrl: flag("control"),
        shift: flag("shift"),
        alt: flag("alt"),
        win: flag("command"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        let c = Combo {
            vk: 0x70,
            ctrl: true,
            shift: true,
            ..Default::default()
        };
        assert_eq!(c.label(), "Ctrl + Shift + F1");
        assert_eq!(vk_name(0x05), "Mouse 4");
        assert_eq!(vk_name(0x41), "A");
        assert_eq!(vk_name(0x63), "Num 3");
    }

    #[test]
    fn obs_key_names() {
        assert_eq!(vk_from_obs("OBS_KEY_A"), Some(0x41));
        assert_eq!(vk_from_obs("OBS_KEY_7"), Some(0x37));
        assert_eq!(vk_from_obs("OBS_KEY_F1"), Some(0x70));
        assert_eq!(vk_from_obs("OBS_KEY_F24"), Some(0x87));
        assert_eq!(vk_from_obs("OBS_KEY_NUM3"), Some(0x63));
        assert_eq!(vk_from_obs("OBS_KEY_MOUSE4"), Some(0x05));
        assert_eq!(vk_from_obs("OBS_KEY_MOUSE1"), None);
        assert_eq!(vk_from_obs("OBS_KEY_NONE"), None);
        let c = combo_from_obs(
            &serde_json::json!({"key": "OBS_KEY_F9", "shift": true, "control": true}),
        )
        .unwrap();
        assert_eq!(
            (c.vk, c.ctrl, c.shift, c.alt, c.win),
            (0x78, true, true, false, false)
        );
    }
}
