//! Keyboard, mouse and controllers for the whole PC, whatever window has
//! focus: one reader shared by the Input Overlay source and the overlay
//! server (the web input overlays).
//!
//! Keyboard and mouse come from Raw Input with RIDEV_INPUTSINK (the same way
//! the AimTrainerKbmOverlay companion reads them): every key, button, wheel
//! notch and raw mouse delta reaches us while a game is focused, and nothing
//! is blocked or changed for other apps. Controllers: XInput pads (Xbox and
//! anything mapped to XInput), and HID game controllers (PlayStation pads
//! over USB or Bluetooth, generic pads) also through Raw Input, mapped to the
//! browser's "standard" gamepad layout.
//!
//! Started on first use (an Input Overlay source, or a web input overlay);
//! read-only, nothing is stored or sent anywhere.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

/// Mouse button bits (as the overlays use them).
pub const MB_LEFT: u32 = 1;
pub const MB_RIGHT: u32 = 2;
pub const MB_MIDDLE: u32 = 4;
pub const MB_BACK: u32 = 8;
pub const MB_FORWARD: u32 = 16;

/// Standard gamepad button indices (the browser's Gamepad API layout).
pub mod std_pad {
    pub const A: usize = 0;
    pub const B: usize = 1;
    pub const X: usize = 2;
    pub const Y: usize = 3;
    pub const LB: usize = 4;
    pub const RB: usize = 5;
    pub const LT: usize = 6;
    pub const RT: usize = 7;
    pub const BACK: usize = 8;
    pub const START: usize = 9;
    pub const LS: usize = 10;
    pub const RS: usize = 11;
    pub const UP: usize = 12;
    pub const DOWN: usize = 13;
    pub const LEFT: usize = 14;
    pub const RIGHT: usize = 15;
    pub const HOME: usize = 16;
    pub const TOUCHPAD: usize = 17;
    /// Back paddles / extra buttons, past the browser's standard 18. Only
    /// pads that report their own (DualSense Edge: back buttons, then Fn)
    /// set these; most paddles send another button instead.
    pub const PADDLE1: usize = 18;
    pub const PADDLE2: usize = 19;
    pub const PADDLE3: usize = 20;
    pub const PADDLE4: usize = 21;
    /// The standard layout's buttons.
    pub const STANDARD: usize = 18;
    pub const COUNT: usize = 22;
}

/// One controller, in the standard layout.
#[derive(Debug, Clone, PartialEq)]
pub struct Pad {
    /// Like the browser's `Gamepad.id` (vendor/product inside, so pages can
    /// tell Xbox from PlayStation).
    pub id: String,
    /// 0–1 (triggers are analog).
    pub buttons: [f32; std_pad::COUNT],
    /// Left X, left Y, right X, right Y; -1–1, Y down positive.
    pub axes: [f32; 4],
}

impl Pad {
    fn new(id: String) -> Self {
        Self {
            id,
            buttons: [0.0; std_pad::COUNT],
            axes: [0.0; 4],
        }
    }
}

/// Everything held right now.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// Bumped whenever anything changed.
    pub seq: u64,
    /// Held keys as DOM `KeyboardEvent.code` names ("KeyW", "ShiftLeft"…).
    pub keys: Vec<String>,
    /// Held keys and mouse buttons as Windows virtual-key codes (bitset).
    pub vk: [u64; 4],
    /// `MB_*` bits.
    pub buttons: u32,
    /// Mouse movement (counts) and wheel (notches, down positive) since
    /// start: cumulative, so readers diff them.
    pub mx: f64,
    pub my: f64,
    pub wheel: f64,
    /// Connected controllers (XInput ones first).
    pub pads: Vec<Pad>,
}

impl Snapshot {
    pub fn vk_down(&self, vk: u32) -> bool {
        let v = vk as usize & 255;
        self.vk[v / 64] & (1 << (v % 64)) != 0
    }
}

#[derive(Default)]
struct State {
    snap: Snapshot,
    /// Held keys: code → virtual key, and when it went down (resync).
    held: HashMap<String, (u32, std::time::Instant)>,
    /// Keys GetAsyncKeyState called up once already (released on the 2nd).
    suspect: Vec<String>,
}

impl State {
    fn changed(&mut self) {
        self.snap.seq = self.snap.seq.wrapping_add(1);
    }

    fn rebuild_vk(&mut self) {
        let mut vk = [0u64; 4];
        let mut set = |v: u32| {
            let v = v as usize & 255;
            vk[v / 64] |= 1 << (v % 64);
        };
        for (code, (v, _)) in &self.held {
            // Numpad Enter has a bit of its own, not the main Enter's.
            if code != "NumpadEnter" {
                set(*v);
            }
            // Side-specific bits too, for full keyboards.
            if let Some(side) = side_vk(code) {
                set(side);
            }
        }
        for (bit, v) in [
            (MB_LEFT, 1),
            (MB_RIGHT, 2),
            (MB_MIDDLE, 4),
            (MB_BACK, 5),
            (MB_FORWARD, 6),
        ] {
            if self.snap.buttons & bit != 0 {
                set(v);
            }
        }
        self.snap.vk = vk;
        let mut keys: Vec<String> = self.held.keys().cloned().collect();
        keys.sort();
        self.snap.keys = keys;
    }

    fn key(&mut self, code: String, vk: u32, down: bool) {
        if down {
            if self.held.contains_key(&code) {
                return;
            }
            self.held.insert(code, (vk, std::time::Instant::now()));
        } else if self.held.remove(&code).is_none() {
            return;
        }
        self.rebuild_vk();
        self.changed();
    }

    fn button(&mut self, bit: u32, down: bool) {
        let b = if down {
            self.snap.buttons | bit
        } else {
            self.snap.buttons & !bit
        };
        if b != self.snap.buttons {
            self.snap.buttons = b;
            self.rebuild_vk();
            self.changed();
        }
    }

    fn mouse_move(&mut self, dx: f64, dy: f64) {
        if dx != 0.0 || dy != 0.0 {
            self.snap.mx += dx;
            self.snap.my += dy;
            self.changed();
        }
    }

    fn wheel(&mut self, notches: f64) {
        if notches != 0.0 {
            self.snap.wheel += notches;
            self.changed();
        }
    }

    fn set_pads(&mut self, pads: Vec<Pad>) {
        if pads != self.snap.pads {
            self.snap.pads = pads;
            self.changed();
        }
    }
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(State::default()))
}

static STARTED: AtomicBool = AtomicBool::new(false);

/// When something last read the input (ms since `clock()` started): with
/// no reader for a while, the reader thread stops polling (see `win::run`).
static LAST_READ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn clock() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

fn mark_read() {
    LAST_READ.store(clock(), Ordering::Relaxed);
}

/// Nothing has read the input for a couple of seconds.
fn unread() -> bool {
    clock().saturating_sub(LAST_READ.load(Ordering::Relaxed)) > 2000
}

/// Start reading (once; later calls do nothing).
pub fn start() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("global-input".into())
        .spawn(|| {
            #[cfg(windows)]
            win::run();
        });
}

/// What's held right now (starts the reader if needed).
pub fn snapshot() -> Snapshot {
    mark_read();
    start();
    state().lock().map(|s| s.snap.clone()).unwrap_or_default()
}

/// Current change counter (cheap check before taking a snapshot).
pub fn seq() -> u64 {
    mark_read();
    state().lock().map(|s| s.snap.seq).unwrap_or(0)
}

/// Windows virtual key (+ scan code / E0 flag) → DOM `KeyboardEvent.code`.
pub fn key_code(vk: u32, scan: u32, e0: bool) -> String {
    let s = match vk {
        0x10 => {
            if scan == 0x36 {
                "ShiftRight"
            } else {
                "ShiftLeft"
            }
        }
        0x11 => {
            if e0 {
                "ControlRight"
            } else {
                "ControlLeft"
            }
        }
        0x12 => {
            if e0 {
                "AltRight"
            } else {
                "AltLeft"
            }
        }
        0x0D => {
            if e0 {
                "NumpadEnter"
            } else {
                "Enter"
            }
        }
        0xA0 => "ShiftLeft",
        0xA1 => "ShiftRight",
        0xA2 => "ControlLeft",
        0xA3 => "ControlRight",
        0xA4 => "AltLeft",
        0xA5 => "AltRight",
        0x08 => "Backspace",
        0x09 => "Tab",
        0x13 => "Pause",
        0x14 => "CapsLock",
        0x1B => "Escape",
        0x20 => "Space",
        0x21 => "PageUp",
        0x22 => "PageDown",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "ArrowLeft",
        0x26 => "ArrowUp",
        0x27 => "ArrowRight",
        0x28 => "ArrowDown",
        0x2C => "PrintScreen",
        0x2D => "Insert",
        0x2E => "Delete",
        0x5B => "MetaLeft",
        0x5C => "MetaRight",
        0x5D => "ContextMenu",
        0x6A => "NumpadMultiply",
        0x6B => "NumpadAdd",
        0x6D => "NumpadSubtract",
        0x6E => "NumpadDecimal",
        0x6F => "NumpadDivide",
        0x90 => "NumLock",
        0x91 => "ScrollLock",
        0xBA => "Semicolon",
        0xBB => "Equal",
        0xBC => "Comma",
        0xBD => "Minus",
        0xBE => "Period",
        0xBF => "Slash",
        0xC0 => "Backquote",
        0xDB => "BracketLeft",
        0xDC => "Backslash",
        0xDD => "BracketRight",
        0xDE => "Quote",
        0xE2 => "IntlBackslash",
        0x41..=0x5A => return format!("Key{}", (b'A' + (vk - 0x41) as u8) as char),
        0x30..=0x39 => return format!("Digit{}", vk - 0x30),
        0x60..=0x69 => return format!("Numpad{}", vk - 0x60),
        0x70..=0x87 => return format!("F{}", vk - 0x6F),
        _ => return format!("VK{vk:02X}"),
    };
    s.to_string()
}

/// Not a real key: the bit full keyboards light for Numpad Enter.
pub const VK_NUMPAD_ENTER: u32 = 0xE8;

/// The left / right virtual key of a side-specific key (both are set:
/// the generic one and this).
fn side_vk(code: &str) -> Option<u32> {
    Some(match code {
        "ShiftLeft" => 0xA0,
        "ShiftRight" => 0xA1,
        "ControlLeft" => 0xA2,
        "ControlRight" => 0xA3,
        "AltLeft" => 0xA4,
        "AltRight" => 0xA5,
        "NumpadEnter" => VK_NUMPAD_ENTER,
        _ => return None,
    })
}

/// Generic (left/right-less) virtual key for the bitset: the Input Overlay's
/// Shift / Ctrl / Alt keys light for either side.
fn generic_vk(vk: u32) -> u32 {
    match vk {
        0xA0 | 0xA1 => 0x10,
        0xA2 | 0xA3 => 0x11,
        0xA4 | 0xA5 => 0x12,
        v => v,
    }
}

// ---- HID controllers -------------------------------------------------------

/// Map one HID report's values to the standard layout.
/// `buttons`: pressed button usages (1-based). `values`: (usage, -1–1 or
/// 0–1 for hat/trigger handling below, raw for the hat).
#[derive(Debug, Default, Clone)]
pub(crate) struct HidReport {
    pub buttons: Vec<u16>,
    /// Generic desktop usage → normalized -1–1.
    pub axes: Vec<(u16, f32)>,
    /// Hat switch: 0–7 clockwise from up, `None` when centred.
    pub hat: Option<u8>,
}

/// Sony controllers: DualShock 4 / DualSense (USB and Bluetooth "simple"
/// report). Others: buttons in order, axes X Y Z Rz.
pub(crate) fn map_hid(vendor: u32, report: &HidReport, pad: &mut Pad) {
    use std_pad::*;
    let sony = vendor == 0x054c;
    pad.buttons = [0.0; COUNT];
    for &u in &report.buttons {
        let idx = if sony {
            match u {
                1 => X,      // Square
                2 => A,      // Cross
                3 => B,      // Circle
                4 => Y,      // Triangle
                5 => LB,     // L1
                6 => RB,     // R1
                7 => LT,     // L2 (digital; the analog value wins below)
                8 => RT,     // R2
                9 => BACK,   // Share / Create
                10 => START, // Options
                11 => LS,
                12 => RS,
                13 => HOME,
                14 => TOUCHPAD,
                _ => continue,
            }
        } else {
            let i = u as usize - 1;
            if i >= STANDARD || (UP..=RIGHT).contains(&i) {
                continue; // d-pad comes from the hat
            }
            i
        };
        pad.buttons[idx] = 1.0;
    }
    pad.axes = [0.0; 4];
    for &(usage, v) in &report.axes {
        match usage {
            0x30 => pad.axes[0] = v,
            0x31 => pad.axes[1] = v,
            0x32 => pad.axes[2] = v,
            0x35 => pad.axes[3] = v,
            // Analog triggers (Rx / Ry), -1–1 → 0–1.
            0x33 => pad.buttons[LT] = pad.buttons[LT].max((v + 1.0) / 2.0),
            0x34 => pad.buttons[RT] = pad.buttons[RT].max((v + 1.0) / 2.0),
            _ => {}
        }
    }
    if let Some(h) = report.hat {
        let (up, right, down, left) = match h {
            0 => (1, 0, 0, 0),
            1 => (1, 1, 0, 0),
            2 => (0, 1, 0, 0),
            3 => (0, 1, 1, 0),
            4 => (0, 0, 1, 0),
            5 => (0, 0, 1, 1),
            6 => (0, 0, 0, 1),
            7 => (1, 0, 0, 1),
            _ => (0, 0, 0, 0),
        };
        pad.buttons[UP] = up as f32;
        pad.buttons[RIGHT] = right as f32;
        pad.buttons[DOWN] = down as f32;
        pad.buttons[LEFT] = left as f32;
    }
    // Quantize so sensor noise doesn't count as a change.
    for a in &mut pad.axes {
        let q = (*a * 100.0).round() / 100.0;
        *a = if q.abs() < 0.02 { 0.0 } else { q };
    }
    for b in &mut pad.buttons {
        *b = ((*b * 100.0).round() / 100.0).clamp(0.0, 1.0);
    }
}

/// DualShock 4 / DualSense reports read byte by byte, for every report
/// they send:
/// - `0x01` over USB, and the "simple" report over Bluetooth;
/// - `0x11` (DS4) / `0x31` (DualSense) over Bluetooth: the full reports a
///   pad switches to once an app such as Steam, a game or DS4Windows asks
///   for them. Windows describes these as vendor data, not as buttons and
///   axes, so the generic HID path saw nothing from such a pad.
///
/// True if `report` was one of these (and `pad` now holds it).
pub(crate) fn map_sony(product: u32, report: &[u8], pad: &mut Pad) -> bool {
    use std_pad::*;
    let dualsense = matches!(product, 0x0ce6 | 0x0df2);
    // (offset of the left stick X, DualSense full layout)
    let (b, full_ds) = match (report.first().copied(), report.len()) {
        // DS4 Bluetooth full report: two extra header bytes.
        (Some(0x11), n) if n >= 12 && !dualsense => (3, false),
        // DualSense Bluetooth full report: one extra header byte.
        (Some(0x31), n) if n >= 12 && dualsense => (2, true),
        // DualSense USB report (64 bytes): triggers before the buttons.
        (Some(0x01), n) if n >= 12 && dualsense && n >= 30 => (1, true),
        // DS4 USB, and the short Bluetooth report of both.
        (Some(0x01), n) if n >= 10 => (1, false),
        _ => return false,
    };
    let r = |i: usize| report.get(b + i).copied().unwrap_or(0);
    let stick = |v: u8| ((v as f32 - 127.5) / 127.5).clamp(-1.0, 1.0);
    let (face, shoulder, misc, l2, r2) = if full_ds {
        (r(7), r(8), r(9), r(4), r(5))
    } else {
        (r(4), r(5), r(6), r(7), r(8))
    };
    pad.axes = [stick(r(0)), stick(r(1)), stick(r(2)), stick(r(3))];
    pad.buttons = [0.0; COUNT];
    let on = |byte: u8, bit: u8| if byte & bit != 0 { 1.0 } else { 0.0 };
    pad.buttons[X] = on(face, 0x10); // Square
    pad.buttons[A] = on(face, 0x20); // Cross
    pad.buttons[B] = on(face, 0x40); // Circle
    pad.buttons[Y] = on(face, 0x80); // Triangle
    pad.buttons[LB] = on(shoulder, 0x01);
    pad.buttons[RB] = on(shoulder, 0x02);
    pad.buttons[LT] = l2 as f32 / 255.0;
    pad.buttons[RT] = r2 as f32 / 255.0;
    pad.buttons[BACK] = on(shoulder, 0x10); // Share / Create
    pad.buttons[START] = on(shoulder, 0x20); // Options
    pad.buttons[LS] = on(shoulder, 0x40);
    pad.buttons[RS] = on(shoulder, 0x80);
    pad.buttons[HOME] = on(misc, 0x01);
    pad.buttons[TOUCHPAD] = on(misc, 0x02);
    if product == 0x0df2 && full_ds {
        // DualSense Edge: back buttons and Fn (when not remapped).
        pad.buttons[PADDLE1] = on(misc, 0x40);
        pad.buttons[PADDLE2] = on(misc, 0x80);
        pad.buttons[PADDLE3] = on(misc, 0x10);
        pad.buttons[PADDLE4] = on(misc, 0x20);
    }
    let (up, right, down, left) = match face & 0x0f {
        0 => (1.0, 0.0, 0.0, 0.0),
        1 => (1.0, 1.0, 0.0, 0.0),
        2 => (0.0, 1.0, 0.0, 0.0),
        3 => (0.0, 1.0, 1.0, 0.0),
        4 => (0.0, 0.0, 1.0, 0.0),
        5 => (0.0, 0.0, 1.0, 1.0),
        6 => (0.0, 0.0, 0.0, 1.0),
        7 => (1.0, 0.0, 0.0, 1.0),
        _ => (0.0, 0.0, 0.0, 0.0),
    };
    pad.buttons[UP] = up;
    pad.buttons[RIGHT] = right;
    pad.buttons[DOWN] = down;
    pad.buttons[LEFT] = left;
    // Same quantizing as `map_hid`, so sensor noise isn't a change.
    for a in &mut pad.axes {
        let q = (*a * 100.0).round() / 100.0;
        *a = if q.abs() < 0.02 { 0.0 } else { q };
    }
    for v in &mut pad.buttons {
        *v = ((*v * 100.0).round() / 100.0).clamp(0.0, 1.0);
    }
    true
}

/// `Gamepad.id` for a HID pad.
pub(crate) fn hid_pad_id(vendor: u32, product: u32) -> String {
    let name = match (vendor, product) {
        (0x054c, 0x05c4 | 0x09cc | 0x0ba0) => "DUALSHOCK 4 Wireless Controller",
        (0x054c, 0x0ce6) => "DualSense Wireless Controller",
        (0x054c, 0x0df2) => "DualSense Edge Wireless Controller",
        (0x054c, _) => "Sony Wireless Controller",
        _ => "HID Gamepad",
    };
    format!("{name} (STANDARD GAMEPAD Vendor: {vendor:04x} Product: {product:04x})")
}

/// XInput state → standard layout.
pub(crate) fn map_xinput(buttons: u16, lt: u8, rt: u8, lx: i16, ly: i16, rx: i16, ry: i16) -> Pad {
    use std_pad::*;
    let mut pad = Pad::new("Xbox 360 Controller (XInput STANDARD GAMEPAD)".into());
    for (mask, idx) in [
        (0x1000u16, A),
        (0x2000, B),
        (0x4000, X),
        (0x8000, Y),
        (0x0100, LB),
        (0x0200, RB),
        (0x0020, BACK),
        (0x0010, START),
        (0x0040, LS),
        (0x0080, RS),
        (0x0001, UP),
        (0x0002, DOWN),
        (0x0004, LEFT),
        (0x0008, RIGHT),
        (0x0400, HOME),
    ] {
        if buttons & mask != 0 {
            pad.buttons[idx] = 1.0;
        }
    }
    pad.buttons[LT] = ((lt as f32 / 255.0) * 100.0).round() / 100.0;
    pad.buttons[RT] = ((rt as f32 / 255.0) * 100.0).round() / 100.0;
    let n = |v: i16, flip: bool| {
        let f = (v as f32 / 32767.0).clamp(-1.0, 1.0);
        let f = if flip { -f } else { f };
        let q = (f * 100.0).round() / 100.0;
        // XInput's own dead zone (~24%).
        if q.abs() < 0.24 {
            0.0
        } else {
            q
        }
    };
    pad.axes = [n(lx, false), n(ly, true), n(rx, false), n(ry, true)];
    pad
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::time::{Duration, Instant};

    type WndProc = unsafe extern "system" fn(isize, u32, usize, isize) -> isize;

    #[repr(C)]
    struct WndClassExW {
        size: u32,
        style: u32,
        proc_: WndProc,
        cls_extra: i32,
        wnd_extra: i32,
        instance: isize,
        icon: isize,
        cursor: isize,
        background: isize,
        menu_name: *const u16,
        class_name: *const u16,
        icon_sm: isize,
    }

    #[repr(C)]
    struct Msg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: [i32; 2],
        private: u32,
    }

    #[repr(C)]
    struct RawInputDevice {
        usage_page: u16,
        usage: u16,
        flags: u32,
        target: isize,
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(wc: *const WndClassExW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class: *const u16,
            name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: isize,
            menu: isize,
            instance: isize,
            param: *mut c_void,
        ) -> isize;
        fn DefWindowProcW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn PeekMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32, remove: u32) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn MsgWaitForMultipleObjects(
            count: u32,
            handles: *const isize,
            wait_all: i32,
            ms: u32,
            wake_mask: u32,
        ) -> u32;
        fn RegisterRawInputDevices(devs: *const RawInputDevice, count: u32, size: u32) -> i32;
        fn GetRawInputData(
            h: isize,
            cmd: u32,
            data: *mut c_void,
            size: *mut u32,
            header: u32,
        ) -> u32;
        fn GetRawInputDeviceInfoW(h: isize, cmd: u32, data: *mut c_void, size: *mut u32) -> u32;
        fn GetAsyncKeyState(vk: i32) -> i16;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> isize;
    }

    const WM_INPUT: u32 = 0x00FF;
    const WM_INPUT_DEVICE_CHANGE: u32 = 0x00FE;
    const RID_INPUT: u32 = 0x1000_0003;
    const RIDI_PREPARSEDDATA: u32 = 0x2000_0005;
    const RIDI_DEVICENAME: u32 = 0x2000_0007;
    const RIDI_DEVICEINFO: u32 = 0x2000_000b;
    const RIDEV_INPUTSINK: u32 = 0x0000_0100;
    const RIDEV_DEVNOTIFY: u32 = 0x0000_2000;
    const HWND_MESSAGE: isize = -3;
    const RIM_TYPEMOUSE: u32 = 0;
    const RIM_TYPEKEYBOARD: u32 = 1;
    const RIM_TYPEHID: u32 = 2;
    const PM_REMOVE: u32 = 1;
    const QS_ALLINPUT: u32 = 0x04FF;
    const HIDP_STATUS_SUCCESS: i32 = 0x0011_0000;

    /// RAWINPUTHEADER size (24 on 64-bit).
    const HEADER: usize = 8 + 2 * std::mem::size_of::<usize>();

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn run() {
        let xinput = XInput::load();
        let hid = Hid::load();
        let mut reader = Reader {
            hid,
            devices: HashMap::new(),
            hid_pads: Vec::new(),
            last_abs: None,
            buf: vec![0u64; 64],
        };
        let raw = unsafe { reader.register() };
        if !raw {
            eprintln!("global input: raw input unavailable, polling keys instead");
        }
        let mut last_pads = Instant::now() - Duration::from_secs(1);
        let mut last_resync = Instant::now();
        let mut xpads = XPads::default();
        loop {
            // Nobody reading (overlay sources removed, web overlays closed):
            // only Raw Input messages wake the thread (they keep held keys
            // right for when a reader comes back); no polling every 4 ms.
            let idle = super::unread();
            unsafe {
                MsgWaitForMultipleObjects(
                    0,
                    std::ptr::null(),
                    0,
                    if idle { 250 } else { 4 },
                    QS_ALLINPUT,
                );
                let mut msg: Msg = std::mem::zeroed();
                while PeekMessageW(&mut msg, 0, 0, 0, PM_REMOVE) != 0 {
                    match msg.message {
                        WM_INPUT => reader.input(msg.lparam),
                        WM_INPUT_DEVICE_CHANGE if msg.wparam == 2 => reader.removed(msg.lparam),
                        _ => {}
                    }
                    DispatchMessageW(&msg);
                }
            }
            let now = Instant::now();
            if !idle && now.duration_since(last_pads) >= Duration::from_millis(8) {
                last_pads = now;
                let mut pads: Vec<Pad> = xinput
                    .as_ref()
                    .map(|x| x.pads(&mut xpads, now))
                    .unwrap_or_default();
                pads.extend(reader.hid_pads.iter().map(|(_, p)| p.clone()));
                if let Ok(mut s) = state().lock() {
                    s.set_pads(pads);
                    if !raw {
                        poll_keys(&mut s);
                    }
                }
            }
            if raw && now.duration_since(last_resync) >= Duration::from_millis(250) {
                last_resync = now;
                if let Ok(mut s) = state().lock() {
                    resync(&mut s);
                }
            }
        }
    }

    /// A key-up can be missed (e.g. released on the secure desktop): drop
    /// keys Windows calls up twice in a row.
    fn resync(s: &mut State) {
        let now = Instant::now();
        let mut up = Vec::new();
        for (code, (vk, since)) in &s.held {
            if now.duration_since(*since) < Duration::from_millis(250) {
                continue;
            }
            if unsafe { GetAsyncKeyState(*vk as i32) } >= 0 {
                up.push(code.clone());
            }
        }
        let release: Vec<String> = up
            .iter()
            .filter(|c| s.suspect.contains(c))
            .cloned()
            .collect();
        s.suspect = up;
        for code in release {
            s.key(code, 0, false);
        }
    }

    /// No raw input: poll every key (no left/right Shift distinction).
    fn poll_keys(s: &mut State) {
        for vk in 8u32..=254 {
            if matches!(vk, 0x10..=0x12) {
                continue; // generic modifiers: the L/R ones below
            }
            let down = unsafe { GetAsyncKeyState(vk as i32) } < 0;
            let code = key_code(vk, 0, false);
            if down != s.held.contains_key(&code) {
                s.key(code, generic_vk(vk), down);
            }
        }
        for (vk, bit) in [
            (1, MB_LEFT),
            (2, MB_RIGHT),
            (4, MB_MIDDLE),
            (5, MB_BACK),
            (6, MB_FORWARD),
        ] {
            let down = unsafe { GetAsyncKeyState(vk) } < 0;
            s.button(bit, down);
        }
    }

    struct HidDevice {
        vendor: u32,
        product: u32,
        /// `None`: not a controller we read (XInput pads, other HID).
        caps: Option<HidCaps>,
    }

    struct HidCaps {
        preparsed: Vec<u64>,
        /// Generic-desktop values: (usage, report id, logical min, max, bits).
        values: Vec<(u16, u8, i32, i32, u16)>,
        hat: Option<(u8, i32, i32)>,
        max_buttons: u32,
    }

    struct Reader {
        hid: Option<Hid>,
        devices: HashMap<isize, HidDevice>,
        /// HID controllers seen, by device handle (in arrival order).
        hid_pads: Vec<(isize, Pad)>,
        last_abs: Option<(i32, i32)>,
        buf: Vec<u64>,
    }

    impl Reader {
        unsafe fn register(&mut self) -> bool {
            let class = wide("ObsNextGlobalInput");
            let instance = GetModuleHandleW(std::ptr::null());
            let wc = WndClassExW {
                size: std::mem::size_of::<WndClassExW>() as u32,
                style: 0,
                proc_: DefWindowProcW,
                cls_extra: 0,
                wnd_extra: 0,
                instance,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: std::ptr::null(),
                class_name: class.as_ptr(),
                icon_sm: 0,
            };
            RegisterClassExW(&wc);
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                0,
                instance,
                std::ptr::null_mut(),
            );
            if hwnd == 0 {
                return false;
            }
            let flags = RIDEV_INPUTSINK | RIDEV_DEVNOTIFY;
            let dev = |page: u16, usage: u16| RawInputDevice {
                usage_page: page,
                usage,
                flags,
                target: hwnd,
            };
            // Keyboard + mouse first: they matter most.
            let kbm = [dev(1, 6), dev(1, 2)];
            let ok = RegisterRawInputDevices(
                kbm.as_ptr(),
                kbm.len() as u32,
                std::mem::size_of::<RawInputDevice>() as u32,
            ) != 0;
            // Joysticks and gamepads (fine if it fails: XInput still works).
            let pads = [dev(1, 4), dev(1, 5)];
            RegisterRawInputDevices(
                pads.as_ptr(),
                pads.len() as u32,
                std::mem::size_of::<RawInputDevice>() as u32,
            );
            ok
        }

        unsafe fn input(&mut self, handle: isize) {
            let mut size = 0u32;
            GetRawInputData(
                handle,
                RID_INPUT,
                std::ptr::null_mut(),
                &mut size,
                HEADER as u32,
            );
            if size == 0 || size > 1 << 16 {
                return;
            }
            let words = (size as usize).div_ceil(8);
            if self.buf.len() < words {
                self.buf.resize(words, 0);
            }
            let ptr = self.buf.as_mut_ptr() as *mut u8;
            let got = GetRawInputData(
                handle,
                RID_INPUT,
                ptr as *mut c_void,
                &mut size,
                HEADER as u32,
            );
            if got == u32::MAX || (got as usize) < HEADER {
                return;
            }
            let bytes = std::slice::from_raw_parts_mut(ptr, got as usize);
            let rd16 = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
            let rd32 =
                |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
            let kind = rd32(bytes, 0);
            let device = if std::mem::size_of::<usize>() == 8 {
                i64::from_le_bytes(bytes[8..16].try_into().unwrap()) as isize
            } else {
                rd32(bytes, 8) as i32 as isize
            };
            let d = &bytes[HEADER..];
            match kind {
                RIM_TYPEKEYBOARD if d.len() >= 12 => {
                    let scan = rd16(d, 0) as u32;
                    let flags = rd16(d, 2);
                    let vk = rd16(d, 6) as u32;
                    if vk == 0xFF || vk == 0 {
                        return; // fake keys (Shift around Pause…)
                    }
                    let down = flags & 1 == 0;
                    let code = key_code(vk, scan, flags & 2 != 0);
                    if let Ok(mut s) = state().lock() {
                        s.key(code, generic_vk(vk), down);
                    }
                }
                RIM_TYPEMOUSE if d.len() >= 20 => {
                    let mflags = rd16(d, 0);
                    let bf = rd16(d, 4);
                    let bd = rd16(d, 6) as i16;
                    let x = rd32(d, 12) as i32;
                    let y = rd32(d, 16) as i32;
                    let Ok(mut s) = state().lock() else { return };
                    if mflags & 1 != 0 {
                        // Absolute devices (tablets, remote desktop): deltas.
                        if let Some((px, py)) = self.last_abs {
                            s.mouse_move((x - px) as f64, (y - py) as f64);
                        }
                        self.last_abs = Some((x, y));
                    } else {
                        s.mouse_move(x as f64, y as f64);
                    }
                    for (down, up, bit) in [
                        (0x0001, 0x0002, MB_LEFT),
                        (0x0004, 0x0008, MB_RIGHT),
                        (0x0010, 0x0020, MB_MIDDLE),
                        (0x0040, 0x0080, MB_BACK),
                        (0x0100, 0x0200, MB_FORWARD),
                    ] {
                        if bf & down != 0 {
                            s.button(bit, true);
                        }
                        if bf & up != 0 {
                            s.button(bit, false);
                        }
                    }
                    if bf & 0x0400 != 0 {
                        // One notch toward you = +1 (like the overlays).
                        s.wheel(-(bd as f64) / 120.0);
                    }
                }
                RIM_TYPEHID if d.len() >= 8 => {
                    let each = rd32(d, 0) as usize;
                    let count = rd32(d, 4) as usize;
                    if each == 0 || 8 + each * count > d.len() {
                        return;
                    }
                    let reports: Vec<Vec<u8>> = (0..count)
                        .map(|i| d[8 + i * each..8 + (i + 1) * each].to_vec())
                        .collect();
                    for mut r in reports {
                        self.hid_report(device, &mut r);
                    }
                }
                _ => {}
            }
        }

        fn removed(&mut self, device: isize) {
            self.devices.remove(&device);
            self.hid_pads.retain(|(h, _)| *h != device);
        }

        unsafe fn hid_report(&mut self, device: isize, report: &mut [u8]) {
            let Some(hid) = &self.hid else { return };
            if !self.devices.contains_key(&device) {
                let dev = describe(hid, device);
                self.devices.insert(device, dev);
            }
            let Some(dev) = self.devices.get(&device) else {
                return;
            };
            // PlayStation pads: their reports, read directly (the full
            // Bluetooth ones have no buttons or axes in their description).
            if dev.vendor == 0x054c {
                let (vendor, product) = (dev.vendor, dev.product);
                let slot = match self.hid_pads.iter().position(|(h, _)| *h == device) {
                    Some(i) => i,
                    None => {
                        self.hid_pads
                            .push((device, Pad::new(hid_pad_id(vendor, product))));
                        self.hid_pads.len() - 1
                    }
                };
                if map_sony(product, report, &mut self.hid_pads[slot].1) {
                    return;
                }
                // Anything else (motion, battery…): not input; unless the
                // generic path below can read it.
            }
            let Some(caps) = &dev.caps else { return };
            let pp = caps.preparsed.as_ptr() as *const c_void;
            let rid = report.first().copied().unwrap_or(0);
            let mut out = HidReport::default();
            // Buttons.
            let mut len = caps.max_buttons.max(1);
            let mut usages = vec![0u16; len as usize];
            if (hid.get_usages)(
                0,
                0x09,
                0,
                usages.as_mut_ptr(),
                &mut len,
                pp,
                report.as_mut_ptr(),
                report.len() as u32,
            ) == HIDP_STATUS_SUCCESS
            {
                out.buttons = usages[..len as usize].to_vec();
            }
            // Values.
            let mut any = false;
            for &(usage, report_id, min, max, bits) in &caps.values {
                if report_id != 0 && report_id != rid {
                    continue;
                }
                let mut v = 0u32;
                if (hid.get_usage_value)(
                    0,
                    0x01,
                    0,
                    usage,
                    &mut v,
                    pp,
                    report.as_mut_ptr(),
                    report.len() as u32,
                ) != HIDP_STATUS_SUCCESS
                {
                    continue;
                }
                any = true;
                let v = signed(v, min, bits);
                let span = (max as i64 - min as i64).max(1) as f32;
                let f = ((v as i64 - min as i64) as f32 / span) * 2.0 - 1.0;
                out.axes.push((usage, f.clamp(-1.0, 1.0)));
            }
            if let Some((report_id, min, max)) = caps.hat {
                if report_id == 0 || report_id == rid {
                    let mut v = 0u32;
                    if (hid.get_usage_value)(
                        0,
                        0x01,
                        0,
                        0x39,
                        &mut v,
                        pp,
                        report.as_mut_ptr(),
                        report.len() as u32,
                    ) == HIDP_STATUS_SUCCESS
                    {
                        any = true;
                        let h = v as i64 - min as i64;
                        out.hat = (h >= 0 && h <= (max - min) as i64 && h < 8).then_some(h as u8);
                    }
                }
            }
            if !any && out.buttons.is_empty() {
                return; // another report (battery, touchpad…)
            }
            let vendor = dev.vendor;
            let slot = match self.hid_pads.iter().position(|(h, _)| *h == device) {
                Some(i) => i,
                None => {
                    let (vid, pid) = device_ids(device);
                    self.hid_pads.push((device, Pad::new(hid_pad_id(vid, pid))));
                    self.hid_pads.len() - 1
                }
            };
            map_hid(vendor, &out, &mut self.hid_pads[slot].1);
        }
    }

    /// Sign-extend a raw value when the logical range is signed.
    fn signed(v: u32, min: i32, bits: u16) -> i32 {
        if min < 0 && bits > 0 && bits < 32 && v & (1 << (bits - 1)) != 0 {
            (v as i64 - (1i64 << bits)) as i32
        } else {
            v as i32
        }
    }

    unsafe fn device_ids(device: isize) -> (u32, u32) {
        let mut info = [0u32; 8];
        info[0] = 32;
        let mut size = 32u32;
        if GetRawInputDeviceInfoW(
            device,
            RIDI_DEVICEINFO,
            info.as_mut_ptr() as *mut c_void,
            &mut size,
        ) == u32::MAX
        {
            return (0, 0);
        }
        // RID_DEVICE_INFO: cbSize, dwType, then RID_DEVICE_INFO_HID.
        (info[2], info[3])
    }

    unsafe fn device_name(device: isize) -> String {
        let mut chars = 0u32;
        GetRawInputDeviceInfoW(device, RIDI_DEVICENAME, std::ptr::null_mut(), &mut chars);
        if chars == 0 || chars > 4096 {
            return String::new();
        }
        let mut buf = vec![0u16; chars as usize];
        let n = GetRawInputDeviceInfoW(
            device,
            RIDI_DEVICENAME,
            buf.as_mut_ptr() as *mut c_void,
            &mut chars,
        );
        if n == u32::MAX {
            return String::new();
        }
        String::from_utf16_lossy(&buf)
            .trim_end_matches('\0')
            .to_string()
    }

    /// Read a HID device's report layout (once per device).
    unsafe fn describe(hid: &Hid, device: isize) -> HidDevice {
        let (vendor, product) = device_ids(device);
        let skip = HidDevice {
            vendor,
            product,
            caps: None,
        };
        // XInput pads also show up as HID ("IG_" in the name): XInput reads
        // those (with separate triggers), so skip them here.
        if device_name(device).to_ascii_uppercase().contains("IG_") {
            return skip;
        }
        let mut size = 0u32;
        GetRawInputDeviceInfoW(device, RIDI_PREPARSEDDATA, std::ptr::null_mut(), &mut size);
        if size == 0 || size > 1 << 20 {
            return skip;
        }
        let mut preparsed = vec![0u64; (size as usize).div_ceil(8)];
        if GetRawInputDeviceInfoW(
            device,
            RIDI_PREPARSEDDATA,
            preparsed.as_mut_ptr() as *mut c_void,
            &mut size,
        ) == u32::MAX
        {
            return skip;
        }
        let pp = preparsed.as_ptr() as *const c_void;
        let mut caps = [0u16; 32];
        if (hid.get_caps)(pp, caps.as_mut_ptr() as *mut c_void) != HIDP_STATUS_SUCCESS {
            return skip;
        }
        let n_buttons = caps[23];
        let n_values = caps[24];
        // HIDP_BUTTON_CAPS / HIDP_VALUE_CAPS are 72 bytes each.
        let mut max_buttons = 0u32;
        if n_buttons > 0 {
            let mut len = n_buttons;
            let mut b = vec![0u64; (72 * len as usize).div_ceil(8)];
            if (hid.get_button_caps)(0, b.as_mut_ptr() as *mut u8, &mut len, pp)
                == HIDP_STATUS_SUCCESS
            {
                let b = std::slice::from_raw_parts(b.as_ptr() as *const u8, 72 * len as usize);
                for c in b.chunks(72) {
                    let page = u16::from_le_bytes([c[0], c[1]]);
                    if page != 0x09 {
                        continue;
                    }
                    let is_range = c[12] != 0;
                    let (lo, hi) = if is_range {
                        (
                            u16::from_le_bytes([c[56], c[57]]),
                            u16::from_le_bytes([c[58], c[59]]),
                        )
                    } else {
                        let u = u16::from_le_bytes([c[56], c[57]]);
                        (u, u)
                    };
                    max_buttons += (hi.saturating_sub(lo) as u32) + 1;
                }
            }
        }
        let mut values = Vec::new();
        let mut hat = None;
        if n_values > 0 {
            let mut len = n_values;
            let mut b = vec![0u64; (72 * len as usize).div_ceil(8)];
            if (hid.get_value_caps)(0, b.as_mut_ptr() as *mut u8, &mut len, pp)
                == HIDP_STATUS_SUCCESS
            {
                let b = std::slice::from_raw_parts(b.as_ptr() as *const u8, 72 * len as usize);
                for c in b.chunks(72) {
                    let page = u16::from_le_bytes([c[0], c[1]]);
                    if page != 0x01 {
                        continue;
                    }
                    let report_id = c[2];
                    let bits = u16::from_le_bytes([c[18], c[19]]);
                    let min = i32::from_le_bytes([c[40], c[41], c[42], c[43]]);
                    let max = i32::from_le_bytes([c[44], c[45], c[46], c[47]]);
                    let is_range = c[12] != 0;
                    let (lo, hi) = if is_range {
                        (
                            u16::from_le_bytes([c[56], c[57]]),
                            u16::from_le_bytes([c[58], c[59]]),
                        )
                    } else {
                        let u = u16::from_le_bytes([c[56], c[57]]);
                        (u, u)
                    };
                    for usage in lo..=hi.min(lo.saturating_add(16)) {
                        match usage {
                            0x39 => hat = Some((report_id, min, max)),
                            0x30..=0x35 => values.push((usage, report_id, min, max, bits)),
                            _ => {}
                        }
                    }
                }
            }
        }
        if values.is_empty() && max_buttons == 0 {
            return skip;
        }
        HidDevice {
            vendor,
            product,
            caps: Some(HidCaps {
                preparsed,
                values,
                hat,
                max_buttons: max_buttons.max(32),
            }),
        }
    }

    type GetCaps = unsafe extern "system" fn(*const c_void, *mut c_void) -> i32;
    type GetCapsList = unsafe extern "system" fn(i32, *mut u8, *mut u16, *const c_void) -> i32;
    type GetUsages = unsafe extern "system" fn(
        i32,
        u16,
        u16,
        *mut u16,
        *mut u32,
        *const c_void,
        *mut u8,
        u32,
    ) -> i32;
    type GetUsageValue =
        unsafe extern "system" fn(i32, u16, u16, u16, *mut u32, *const c_void, *mut u8, u32) -> i32;
    type GetState = unsafe extern "system" fn(u32, *mut [u8; 16]) -> u32;

    /// hid.dll, loaded at run time.
    struct Hid {
        _lib: libloading::Library,
        get_caps: GetCaps,
        get_button_caps: GetCapsList,
        get_value_caps: GetCapsList,
        get_usages: GetUsages,
        get_usage_value: GetUsageValue,
    }

    impl Hid {
        fn load() -> Option<Self> {
            unsafe {
                let lib = libloading::Library::new("hid.dll").ok()?;
                let get_caps = *lib.get::<GetCaps>(b"HidP_GetCaps\0").ok()?;
                let get_button_caps = *lib.get::<GetCapsList>(b"HidP_GetButtonCaps\0").ok()?;
                let get_value_caps = *lib.get::<GetCapsList>(b"HidP_GetValueCaps\0").ok()?;
                let get_usages = *lib.get::<GetUsages>(b"HidP_GetUsages\0").ok()?;
                let get_usage_value = *lib.get::<GetUsageValue>(b"HidP_GetUsageValue\0").ok()?;
                Some(Self {
                    _lib: lib,
                    get_caps,
                    get_button_caps,
                    get_value_caps,
                    get_usages,
                    get_usage_value,
                })
            }
        }
    }

    /// XInput, loaded at run time (xinput1_4 ships with Windows 8+).
    /// Which XInput slots were empty, and since when they were last asked.
    #[derive(Default)]
    struct XPads {
        empty_since: [Option<Instant>; 4],
    }

    struct XInput {
        _lib: libloading::Library,
        get_state: GetState,
    }

    impl XInput {
        fn load() -> Option<Self> {
            for name in ["xinput1_4.dll", "xinput9_1_0.dll", "xinput1_3.dll"] {
                unsafe {
                    let Ok(lib) = libloading::Library::new(name) else {
                        continue;
                    };
                    let get_state = match lib.get::<GetState>(b"XInputGetState\0") {
                        Ok(f) => *f,
                        Err(_) => continue,
                    };
                    return Some(Self {
                        _lib: lib,
                        get_state,
                    });
                }
            }
            None
        }

        /// Connected XInput pads (XINPUT_STATE: packet u32, then
        /// XINPUT_GAMEPAD: buttons u16, LT u8, RT u8, LX LY RX RY i16).
        /// Empty slots are asked again only once a second: XInputGetState
        /// is slow for them (Microsoft advises against polling them often).
        fn pads(&self, slots: &mut XPads, now: Instant) -> Vec<Pad> {
            let mut out = Vec::new();
            for i in 0..4 {
                let slot = i as usize;
                if slots.empty_since[slot].is_some_and(|t| now.duration_since(t) < Duration::from_secs(1)) {
                    continue;
                }
                let mut s = [0u8; 16];
                if unsafe { (self.get_state)(i, &mut s) } != 0 {
                    slots.empty_since[slot] = Some(now);
                    continue;
                }
                slots.empty_since[slot] = None;
                let r16 = |o: usize| i16::from_le_bytes([s[o], s[o + 1]]);
                out.push(map_xinput(
                    u16::from_le_bytes([s[4], s[5]]),
                    s[6],
                    s[7],
                    r16(8),
                    r16(10),
                    r16(12),
                    r16(14),
                ));
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sony_reports() {
        use std_pad::*;
        let mut pad = Pad::new("t".into());
        // DS4 over Bluetooth, full report 0x11: Cross + R1, d-pad right,
        // left stick fully left, R2 half pressed.
        let mut r = vec![0u8; 78];
        r[0] = 0x11;
        r[3] = 0; // LX
        r[4] = 128; // LY
        r[5] = 128;
        r[6] = 128;
        r[7] = 0x20 | 2; // Cross, hat right
        r[8] = 0x02; // R1
        r[9] = 0x01; // PS
        r[11] = 128; // R2
        assert!(map_sony(0x09cc, &r, &mut pad));
        assert_eq!(pad.buttons[A], 1.0);
        assert_eq!(pad.buttons[RB], 1.0);
        assert_eq!(pad.buttons[RIGHT], 1.0);
        assert_eq!(pad.buttons[UP], 0.0);
        assert_eq!(pad.buttons[HOME], 1.0);
        assert!((pad.buttons[RT] - 0.5).abs() < 0.01);
        assert_eq!(pad.axes[0], -1.0);
        assert_eq!(pad.axes[1], 0.0);
        // DS4 over USB / Bluetooth simple: the same at offset 1; hat 8 = none.
        let mut r = vec![0u8; 64];
        r[0] = 0x01;
        r[1..5].copy_from_slice(&[128, 255, 128, 128]);
        r[5] = 0x80 | 8; // Triangle
        r[8] = 255; // L2
        assert!(map_sony(0x05c4, &r, &mut pad));
        assert_eq!(pad.buttons[Y], 1.0);
        assert_eq!(pad.buttons[LT], 1.0);
        assert_eq!(pad.axes[1], 1.0);
        assert_eq!(pad.buttons[UP] + pad.buttons[DOWN], 0.0);
        // DualSense over Bluetooth, full report 0x31: Square, L3.
        let mut r = vec![0u8; 78];
        r[0] = 0x31;
        r[2..6].copy_from_slice(&[128, 128, 255, 128]);
        r[9] = 0x10 | 8; // Square, no hat
        r[10] = 0x40; // L3
        assert!(map_sony(0x0ce6, &r, &mut pad));
        assert_eq!(pad.buttons[X], 1.0);
        assert_eq!(pad.buttons[LS], 1.0);
        assert_eq!(pad.axes[2], 1.0);
        // Not input (e.g. a feature / battery report).
        assert!(!map_sony(0x09cc, &[0x05, 0, 0], &mut pad));
    }

    #[test]
    fn codes() {
        assert_eq!(key_code(0x57, 0x11, false), "KeyW");
        assert_eq!(key_code(0x10, 0x36, false), "ShiftRight");
        assert_eq!(key_code(0x10, 0x2A, false), "ShiftLeft");
        assert_eq!(key_code(0x11, 0x1D, true), "ControlRight");
        assert_eq!(key_code(0x31, 0, false), "Digit1");
        assert_eq!(key_code(0x70, 0, false), "F1");
        assert_eq!(key_code(0x87, 0, false), "F24");
        assert_eq!(key_code(0x65, 0, false), "Numpad5");
    }

    #[test]
    fn state_tracks_keys_and_buttons() {
        let mut s = State::default();
        s.key("ShiftLeft".into(), 0x10, true);
        s.button(MB_LEFT, true);
        assert!(s.snap.vk_down(0x10));
        assert!(s.snap.vk_down(0x01));
        assert_eq!(s.snap.keys, vec!["ShiftLeft".to_string()]);
        let seq = s.snap.seq;
        s.key("ShiftLeft".into(), 0x10, true); // repeat: no change
        assert_eq!(s.snap.seq, seq);
        s.key("ShiftLeft".into(), 0x10, false);
        assert!(!s.snap.vk_down(0x10));
    }

    #[test]
    fn dualsense_mapping() {
        let mut pad = Pad::new(hid_pad_id(0x054c, 0x0ce6));
        let r = HidReport {
            buttons: vec![2, 5, 14],
            axes: vec![(0x30, 1.0), (0x31, -1.0), (0x33, 1.0), (0x34, -1.0)],
            hat: Some(2),
        };
        map_hid(0x054c, &r, &mut pad);
        assert_eq!(pad.buttons[std_pad::A], 1.0); // Cross
        assert_eq!(pad.buttons[std_pad::LB], 1.0);
        assert_eq!(pad.buttons[std_pad::TOUCHPAD], 1.0);
        assert_eq!(pad.buttons[std_pad::RIGHT], 1.0);
        assert_eq!(pad.buttons[std_pad::LT], 1.0);
        assert_eq!(pad.buttons[std_pad::RT], 0.0);
        assert_eq!(pad.axes, [1.0, -1.0, 0.0, 0.0]);
        assert!(pad.id.contains("054c") && pad.id.contains("DualSense"));
    }

    #[test]
    fn xinput_mapping() {
        let p = map_xinput(0x1000 | 0x0001, 255, 0, 32767, 32767, 0, -32768);
        assert_eq!(p.buttons[std_pad::A], 1.0);
        assert_eq!(p.buttons[std_pad::UP], 1.0);
        assert_eq!(p.buttons[std_pad::LT], 1.0);
        assert_eq!(p.axes, [1.0, -1.0, 0.0, 1.0]);
    }
}
