//! Non-Windows stand-in for `mf_encoder`: hardware encoding isn't available,
//! so sessions fall back to the GPU-NV12 → FFmpeg path.

use super::capture::SharedTextures;
use std::io::Write;
use std::sync::mpsc::SyncSender;
use std::sync::Arc;

pub struct HwVideo {
    pub ring: Arc<SharedTextures>,
}

impl HwVideo {
    pub fn new(
        _luid: (u32, i32),
        _canvas: (u32, u32),
        _output: (u32, u32),
        _fps: (u32, u32),
    ) -> Result<Self, String> {
        Err("hardware encoding via Media Foundation is Windows-only".into())
    }
}

pub fn spawn_session(
    _hw: Arc<HwVideo>,
    _bitrate_kbps: u32,
    _keyint_sec: u32,
    _out: Box<dyn Write + Send>,
    _on_first_input: Box<dyn FnOnce() + Send>,
) -> Result<SyncSender<usize>, String> {
    Err("hardware encoding via Media Foundation is Windows-only".into())
}
