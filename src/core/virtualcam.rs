//! Virtual camera: feeds the "OBS Virtual Camera" device that OBS Studio's
//! installer registers, so Discord, Zoom, Teams, browsers… can pick OBS
//! Next's Program as a webcam.
//!
//! The device reads frames from a named shared-memory queue
//! ("OBSVirtualCamVideo"): a header, then three NV12 frame slots, each with
//! a 32-byte frame header (timestamp) and 32-byte alignment. We write the
//! same layout OBS Studio's virtual camera output writes.

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, Ordering};

    const NAME: &str = "OBSVirtualCamVideo";
    const FRAME_HEADER_SIZE: usize = 32;
    const STATE_STARTING: u32 = 1;
    const STATE_READY: u32 = 2;
    const STATE_STOPPING: u32 = 3;

    #[repr(C)]
    struct QueueHeader {
        write_idx: u32,
        read_idx: u32,
        state: u32,
        offsets: [u32; 3],
        kind: u32,
        cx: u32,
        cy: u32,
        /// Frame interval in 100 ns units.
        interval: u64,
        reserved: [u32; 8],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> isize;
        fn CreateFileMappingW(
            file: isize,
            attrs: *const c_void,
            protect: u32,
            size_high: u32,
            size_low: u32,
            name: *const u16,
        ) -> isize;
        fn MapViewOfFile(
            handle: isize,
            access: u32,
            off_high: u32,
            off_low: u32,
            bytes: usize,
        ) -> *mut c_void;
        fn UnmapViewOfFile(base: *const c_void) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }
    const FILE_MAP_READ: u32 = 0x0004;
    const FILE_MAP_ALL_ACCESS: u32 = 0xF001F;
    const PAGE_READWRITE: u32 = 0x04;

    /// `%APPDATA%\obs-virtualcam.txt` ("WxHxINTERVAL"), as OBS Studio writes
    /// it: the camera device reads it to announce the right size and rate to
    /// apps that open it before frames arrive.
    fn write_res_file(width: u32, height: u32, interval: u64) {
        let Some(dir) = std::env::var_os("APPDATA") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let file = dir.join("obs-virtualcam.txt");
        let tmp = dir.join("obs-virtualcam.txt.tmp");
        let text = format!("{width}x{height}x{interval}");
        if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, &file).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    fn align32(n: usize) -> usize {
        (n + 31) & !31
    }

    pub struct VirtualCam {
        handle: isize,
        base: *mut u8,
        frame_size: usize,
        offsets: [usize; 3],
    }

    // The mapping is only touched from the render thread.
    unsafe impl Send for VirtualCam {}

    impl VirtualCam {
        pub fn start(width: u32, height: u32, fps: (u32, u32)) -> Result<Self, String> {
            let name: Vec<u16> = NAME.encode_utf16().chain(Some(0)).collect();
            let frame_size = (width * height * 3 / 2) as usize;
            let mut size = align32(std::mem::size_of::<QueueHeader>());
            let mut offsets = [0usize; 3];
            for off in &mut offsets {
                *off = size;
                size = align32(size + frame_size + FRAME_HEADER_SIZE);
            }
            let interval = 10_000_000 * fps.1.max(1) as u64 / fps.0.max(1) as u64;
            write_res_file(width, height, interval);
            unsafe {
                // Someone (OBS Studio) already feeds it.
                let existing = OpenFileMappingW(FILE_MAP_READ, 0, name.as_ptr());
                if existing != 0 {
                    CloseHandle(existing);
                    return Err(
                        "the virtual camera is already in use (is OBS Studio's running?)".into(),
                    );
                }
                let handle = CreateFileMappingW(
                    -1,
                    std::ptr::null(),
                    PAGE_READWRITE,
                    0,
                    size as u32,
                    name.as_ptr(),
                );
                if handle == 0 {
                    return Err("couldn't create the virtual camera queue".into());
                }
                let base = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, 0) as *mut u8;
                if base.is_null() {
                    CloseHandle(handle);
                    return Err("couldn't map the virtual camera queue".into());
                }
                let header = QueueHeader {
                    write_idx: 0,
                    read_idx: 0,
                    state: STATE_STARTING,
                    offsets: offsets.map(|o| o as u32),
                    kind: 0, // video
                    cx: width,
                    cy: height,
                    interval,
                    reserved: [0; 8],
                };
                std::ptr::write_volatile(base as *mut QueueHeader, header);
                Ok(Self {
                    handle,
                    base,
                    frame_size,
                    offsets,
                })
            }
        }

        fn field(&self, offset: usize) -> &AtomicU32 {
            unsafe { &*(self.base.add(offset) as *const AtomicU32) }
        }

        /// One tightly packed NV12 frame (`width × height × 1.5` bytes).
        /// Frames of any other size are skipped: copying them would shear
        /// the picture for every app reading the camera.
        pub fn push(&mut self, nv12: &[u8], timestamp_ns: u64) {
            if nv12.len() != self.frame_size {
                return;
            }
            // write_idx is field 0, read_idx field 1, state field 2.
            let inc = self.field(0).fetch_add(1, Ordering::AcqRel).wrapping_add(1);
            let slot = self.offsets[(inc % 3) as usize];
            unsafe {
                std::ptr::write_volatile(self.base.add(slot) as *mut u64, timestamp_ns);
                std::ptr::copy_nonoverlapping(
                    nv12.as_ptr(),
                    self.base.add(slot + FRAME_HEADER_SIZE),
                    self.frame_size,
                );
            }
            self.field(4).store(inc, Ordering::Release);
            self.field(8).store(STATE_READY, Ordering::Release);
        }
    }

    impl Drop for VirtualCam {
        fn drop(&mut self) {
            self.field(8).store(STATE_STOPPING, Ordering::Release);
            unsafe {
                UnmapViewOfFile(self.base as *const c_void);
                CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub struct VirtualCam;
    impl VirtualCam {
        pub fn start(_w: u32, _h: u32, _fps: (u32, u32)) -> Result<Self, String> {
            Err("The virtual camera is Windows-only for now".into())
        }
        pub fn push(&mut self, _nv12: &[u8], _ts: u64) {}
    }
}

pub use imp::VirtualCam;
