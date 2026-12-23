//! The refresh rate of the monitor a window is on, so UI frames can be
//! paced to what the screen actually shows (60, 144, 240 Hz…).

/// Refresh rate (Hz) of the monitor at this desktop point (physical pixels),
/// or `None` if Windows doesn't say (or on other systems).
#[cfg(windows)]
pub fn refresh_hz(x: f32, y: f32) -> Option<f64> {
    use win62::Win32::Foundation::POINT;
    use win62::Win32::Graphics::Gdi::{
        EnumDisplaySettingsW, GetMonitorInfoW, MonitorFromPoint, DEVMODEW,
        ENUM_CURRENT_SETTINGS, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
    };
    use win62::core::PCWSTR;

    unsafe {
        let monitor = MonitorFromPoint(POINT { x: x as i32, y: y as i32 }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(monitor, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
            return None;
        }
        let mut mode = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if !EnumDisplaySettingsW(PCWSTR(info.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode)
            .as_bool()
        {
            return None;
        }
        // 0 and 1 mean "the hardware default".
        (mode.dmDisplayFrequency > 1).then_some(mode.dmDisplayFrequency as f64)
    }
}

#[cfg(not(windows))]
pub fn refresh_hz(_x: f32, _y: f32) -> Option<f64> {
    None
}
