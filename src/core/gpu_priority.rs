//! GPU scheduling priority, as OBS Studio sets it (libobs-d3d11).
//!
//! Windows gives the program in the foreground (a game) the GPU first; a
//! program behind it waits its turn, and with a busy game that turn can come
//! late: frames drop, the preview stutters, the interface freezes. OBS
//! raises its process's GPU scheduling class: HIGH with hardware-accelerated
//! GPU scheduling (HAGS) on, REALTIME without it (REALTIME needs
//! administrator rights; HIGH is used when it's refused).

/// What was set, for the log ("GPU priority: high (HAGS on)").
pub fn raise(adapter_luid: Option<(u32, i32)>) -> String {
    #[cfg(windows)]
    {
        imp::raise(adapter_luid)
    }
    #[cfg(not(windows))]
    {
        let _ = adapter_luid;
        "unchanged (not Windows)".into()
    }
}

/// The calling thread runs above normal (the render thread): the game in
/// focus gets Windows' foreground boost, this keeps frames on time.
pub fn raise_thread() {
    #[cfg(windows)]
    unsafe {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentThread() -> isize;
            fn SetThreadPriority(thread: isize, priority: i32) -> i32;
        }
        const THREAD_PRIORITY_HIGHEST: i32 = 2;
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    #[repr(C)]
    struct Luid {
        low: u32,
        high: i32,
    }
    #[repr(C)]
    struct OpenFromLuid {
        luid: Luid,
        adapter: u32,
    }
    #[repr(C)]
    struct QueryInfo {
        adapter: u32,
        kind: i32,
        data: *mut c_void,
        size: u32,
    }
    #[repr(C)]
    struct CloseAdapter {
        adapter: u32,
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn D3DKMTSetProcessSchedulingPriorityClass(process: isize, class: i32) -> i32;
        fn D3DKMTOpenAdapterFromLuid(args: *mut OpenFromLuid) -> i32;
        fn D3DKMTQueryAdapterInfo(args: *const QueryInfo) -> i32;
        fn D3DKMTCloseAdapter(args: *const CloseAdapter) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
    }

    const KMTQAITYPE_WDDM_2_7_CAPS: i32 = 70;
    const CLASS_HIGH: i32 = 4;
    const CLASS_REALTIME: i32 = 5;

    /// Hardware-accelerated GPU scheduling on for this adapter (None: unknown).
    fn hags(luid: (u32, i32)) -> Option<bool> {
        unsafe {
            let mut open = OpenFromLuid {
                luid: Luid {
                    low: luid.0,
                    high: luid.1,
                },
                adapter: 0,
            };
            if D3DKMTOpenAdapterFromLuid(&mut open) != 0 {
                return None;
            }
            let mut caps = 0u32;
            let q = QueryInfo {
                adapter: open.adapter,
                kind: KMTQAITYPE_WDDM_2_7_CAPS,
                data: &mut caps as *mut u32 as *mut c_void,
                size: 4,
            };
            let ok = D3DKMTQueryAdapterInfo(&q) == 0;
            D3DKMTCloseAdapter(&CloseAdapter {
                adapter: open.adapter,
            });
            // Bit 0: supported, bit 1: enabled.
            ok.then_some(caps & 0b10 != 0)
        }
    }

    pub fn raise(adapter_luid: Option<(u32, i32)>) -> String {
        let hags = adapter_luid.and_then(hags);
        let set = |class| unsafe { D3DKMTSetProcessSchedulingPriorityClass(GetCurrentProcess(), class) == 0 };
        let note = match hags {
            Some(true) => "HAGS on",
            Some(false) => "HAGS off",
            None => "HAGS unknown",
        };
        if hags != Some(true) && set(CLASS_REALTIME) {
            return format!("realtime ({note})");
        }
        if set(CLASS_HIGH) {
            return format!("high ({note})");
        }
        format!("unchanged ({note}; Windows refused)")
    }
}
