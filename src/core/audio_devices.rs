//! Names of Windows audio endpoints, for the OBS importer.
//!
//! OBS saves audio devices by their Windows endpoint id
//! (`{0.0.1.00000000}.{guid}`); the mixer (cpal) knows devices by their
//! friendly name ("Microphone (Elgato Wave:3)"). This looks the name up.

/// Friendly name of a Windows audio endpoint id, if it exists on this PC.
/// `"default"` / empty ids give `None` (use the default device).
pub fn endpoint_name(id: &str) -> Option<String> {
    let id = id.trim();
    if id.is_empty() || id.eq_ignore_ascii_case("default") {
        return None;
    }
    #[cfg(windows)]
    {
        let id = id.to_string();
        // COM on a short-lived thread of its own, so the UI thread's COM
        // apartment (drag & drop, file dialogs) is never touched.
        std::thread::spawn(move || unsafe { lookup(&id) })
            .join()
            .ok()
            .flatten()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
unsafe fn lookup(id: &str) -> Option<String> {
    use win62::core::PCWSTR;
    use win62::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use win62::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator};
    use win62::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
        STGM_READ,
    };

    let initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
    let name = (|| {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let wide: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
        let device = enumerator.GetDevice(PCWSTR(wide.as_ptr())).ok()?;
        let store = device.OpenPropertyStore(STGM_READ).ok()?;
        // The friendly name is a string PROPVARIANT; it prints as its text.
        let value = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
        Some(value.to_string()).filter(|n| !n.is_empty())
    })();
    if initialized {
        CoUninitialize();
    }
    name
}
