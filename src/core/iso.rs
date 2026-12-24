//! ISO recordings: a scene recorded on its own file next to the main
//! recording (native; OBS Studio needs the Source Record plugin). The
//! render thread draws the scene into its own canvas; each recording has
//! its own FFmpeg, with the recording's first audio track from the mixer
//! (over loopback TCP, like the main recordings). The vertical canvas's
//! streams and recordings use the same recorders.
//!
//! - **GPU H.264 / HEVC** (NVENC / AMF / QSV presets, Windows): zero-copy,
//!   like the main outputs. The canvas is copied into a texture ring shared
//!   with the recorder's own Media Foundation encoder (`mf_encoder`), and
//!   FFmpeg only muxes (`-c:v copy`). Falls back to the path below if the
//!   hardware encoder can't start.
//! - Otherwise (x264, AV1): the canvas is converted to NV12 on the GPU,
//!   read back, and piped to FFmpeg, which encodes.

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::Arc;

use super::capture::SharedTextures;
use super::mf_encoder::{self, HwVideo};

/// Audio for an ISO file: the mixer and the track (0-based) to take.
pub struct IsoAudio {
    pub bus: Arc<super::audio_bus::AudioBus>,
    pub track: usize,
}

pub struct IsoRecorder {
    /// NV12 frames for FFmpeg (CPU path).
    tx: Option<SyncSender<Vec<u8>>>,
    /// Zero-copy path: the encoder (its canvas ring) and the slots to
    /// encode.
    hw: Option<(Arc<HwVideo>, SyncSender<usize>)>,
    child: Option<Child>,
    pub path: String,
    pub sent: u64,
    pub dropped: u64,
    /// Audio: the mix it holds running, and the writer's stop flag.
    audio: Option<(Arc<super::audio_bus::AudioBus>, Arc<AtomicBool>)>,
    /// Following the main recording's pause: frames and audio are left
    /// out (the file just goes on where it stopped, like OBS's pause).
    paused: Arc<AtomicBool>,
}

impl IsoRecorder {
    /// Start FFmpeg writing `<folder>/<name> ISO <date>.mkv` from raw NV12
    /// frames of `size` at the output frame rate.
    pub fn start(
        name: &str,
        folder: &str,
        codec: &str,
        bitrate: u32,
        (w, h): (u32, u32),
        audio: Option<IsoAudio>,
    ) -> Result<Self, String> {
        let dir = std::path::PathBuf::from(super::ffmpeg::recordings_folder(folder));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let safe: String = name
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || " -_".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let path = dir
            .join(format!(
                "{} ISO {}.mkv",
                safe.trim(),
                super::ffmpeg::timestamp()
            ))
            .display()
            .to_string();
        // Drawn on the main canvas, encoded at the output size.
        let canvas = super::video::canvas();
        Self::start_inner(
            None,
            &[],
            &path,
            path.clone(),
            codec,
            bitrate,
            2,
            (w, h),
            canvas,
            audio,
            true,
        )
    }

    /// Like `start`, to any FFmpeg target: a file (`muxer` None: by its
    /// extension) or a stream (`muxer` "flv" for RTMP, "mpegts" for SRT).
    /// `label` is what messages show (never the stream key).
    #[allow(clippy::too_many_arguments)]
    pub fn start_to(
        muxer: Option<&str>,
        target: &str,
        label: String,
        codec: &str,
        bitrate: u32,
        keyint_sec: u32,
        size: (u32, u32),
        audio: Option<IsoAudio>,
    ) -> Result<Self, String> {
        Self::start_with(
            muxer,
            &[],
            target,
            label,
            codec,
            bitrate,
            keyint_sec,
            size,
            audio,
        )
    }

    /// `start_to` with extra output options (before `-f`), e.g. a replay
    /// buffer's segment settings.
    #[allow(clippy::too_many_arguments)]
    pub fn start_with(
        muxer: Option<&str>,
        out_args: &[String],
        target: &str,
        label: String,
        codec: &str,
        bitrate: u32,
        keyint_sec: u32,
        size: (u32, u32),
        audio: Option<IsoAudio>,
    ) -> Result<Self, String> {
        // Extra canvases (vertical) are encoded at their own size.
        Self::start_inner(
            muxer, out_args, target, label, codec, bitrate, keyint_sec, size, size, audio, true,
        )
    }

    /// The hardware encoder for `codec` (GPU H.264 / HEVC presets), with a
    /// ring at `canvas` size encoded at `out`; `None`: FFmpeg encodes.
    fn hw_video(codec: &str, canvas: (u32, u32), out: (u32, u32)) -> Option<Arc<HwVideo>> {
        if codec == "x264" || super::encode::is_av1(codec) {
            return None;
        }
        let luid = (*super::capture::ADAPTER_LUID.lock().ok()?)?;
        // Even sizes, like the compositor's extra canvases.
        let canvas = (canvas.0.max(2) & !1, canvas.1.max(2) & !1);
        match HwVideo::new(luid, canvas, out, super::video::fps_frac()) {
            Ok(hw) => Some(Arc::new(hw)),
            Err(e) => {
                eprintln!("ISO: hardware encoder unavailable ({e}); FFmpeg encodes");
                None
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_inner(
        muxer: Option<&str>,
        out_args: &[String],
        target: &str,
        label: String,
        codec: &str,
        bitrate: u32,
        keyint_sec: u32,
        (w, h): (u32, u32),
        canvas: (u32, u32),
        audio: Option<IsoAudio>,
        allow_hw: bool,
    ) -> Result<Self, String> {
        let hw = if allow_hw {
            Self::hw_video(codec, canvas, (w, h))
        } else {
            None
        };
        let hevc = super::encode::is_hevc(codec);
        let name = label.clone();
        let (num, den) = super::video::fps_frac();
        let rate = if den == 1 {
            num.to_string()
        } else {
            format!("{num}/{den}")
        };
        let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y"]
            .into_iter()
            .map(String::from)
            .collect();
        if hw.is_some() {
            // Encoded on the GPU: raw H.264 / HEVC on stdin, stamped as it
            // arrives (it has no timestamps of its own), probed briefly.
            args.extend(
                [
                    "-thread_queue_size",
                    "64",
                    "-use_wallclock_as_timestamps",
                    "1",
                    "-probesize",
                    "1000000",
                    "-analyzeduration",
                    "500000",
                    "-f",
                    if hevc { "hevc" } else { "h264" },
                    "-framerate",
                ]
                .into_iter()
                .map(String::from),
            );
            args.push(rate);
            args.extend(["-i".to_string(), "-".into()]);
        } else {
            args.extend(
                ["-f", "rawvideo", "-pix_fmt", "nv12", "-s"]
                    .into_iter()
                    .map(String::from),
            );
            args.push(format!("{w}x{h}"));
            args.push("-framerate".into());
            args.push(rate);
            args.extend(super::video::ffmpeg_input_color_args());
            args.extend(
                ["-i", "-"]
                .into_iter()
                .map(String::from),
            );
        }
        // Audio over loopback TCP (FFmpeg connects to us).
        let listener = match &audio {
            Some(_) => Some(
                std::net::TcpListener::bind("127.0.0.1:0")
                    .map_err(|e| format!("Audio socket: {e}"))?,
            ),
            None => None,
        };
        if let Some(l) = &listener {
            let port = l.local_addr().map_err(|e| e.to_string())?.port();
            args.extend(
                [
                    "-thread_queue_size",
                    "1024",
                    "-probesize",
                    "32",
                    "-analyzeduration",
                    "1",
                    "-f",
                    "f32le",
                    "-ar",
                    "48000",
                    "-ac",
                    "2",
                    "-i",
                ]
                .into_iter()
                .map(String::from),
            );
            args.push(format!("tcp://127.0.0.1:{port}"));
            args.extend(["-map", "0:v", "-map", "1:a"].into_iter().map(String::from));
        }
        if hw.is_some() {
            args.extend(["-c:v".to_string(), "copy".into()]);
            if let Some(bsf) = super::video::vui_bsf(hevc) {
                args.extend(["-bsf:v".to_string(), bsf]);
            }
        } else {
            args.extend(super::ffmpeg::video_args(codec, bitrate, keyint_sec));
        }
        let (matrix, primaries, trc) = super::video::color_space().ffmpeg_tags();
        args.extend(
            [
                "-color_range",
                super::video::color_range().ffmpeg(),
                "-colorspace",
                matrix,
                "-color_primaries",
                primaries,
                "-color_trc",
                trc,
            ]
            .into_iter()
            .map(String::from),
        );
        if listener.is_some() {
            args.extend(
                ["-c:a", "aac", "-b:a", "160k"]
                    .into_iter()
                    .map(String::from),
            );
            let rate = super::audio_bus::output_rate();
            if rate != super::audio_bus::SAMPLE_RATE {
                args.extend(["-ar".to_string(), rate.to_string()]);
            }
        } else {
            args.push("-an".into());
        }
        args.extend(out_args.iter().cloned());
        if let Some(m) = muxer {
            args.push("-f".into());
            args.push(m.into());
        }
        args.push(target.to_string());

        let mut cmd = Command::new(super::ffmpeg::ffmpeg_path());
        cmd.args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Couldn't start FFmpeg: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("FFmpeg has no input")?;
        let (tx, hw) = match hw {
            Some(hw) => {
                let params = mf_encoder::SessionParams {
                    size: (w, h),
                    bitrate_kbps: bitrate,
                    keyint_sec,
                    hevc,
                };
                let rate = Arc::new(std::sync::atomic::AtomicU32::new(bitrate));
                match mf_encoder::spawn_session(
                    hw.clone(),
                    params,
                    rate,
                    Box::new(stdin),
                    Box::new(|| {}),
                ) {
                    Ok(slots) => (None, Some((hw, slots))),
                    Err(e) => {
                        // Not this way: FFmpeg encodes instead.
                        let _ = child.kill();
                        let _ = child.wait();
                        eprintln!("ISO: hardware encoder failed ({e}); FFmpeg encodes");
                        return Self::start_inner(
                            muxer,
                            out_args,
                            target,
                            label,
                            codec,
                            bitrate,
                            keyint_sec,
                            (w, h),
                            canvas,
                            audio,
                            false,
                        );
                    }
                }
            }
            None => {
                // A few frames of slack; more means the encoder can't keep up.
                let (tx, rx) = sync_channel::<Vec<u8>>(8);
                std::thread::Builder::new()
                    .name("iso writer".into())
                    .spawn(move || {
                        for frame in rx {
                            if stdin.write_all(&frame).is_err() {
                                break;
                            }
                        }
                        // Dropping stdin ends the file.
                    })
                    .map_err(|e| e.to_string())?;
                (Some(tx), None)
            }
        };
        let paused = Arc::new(AtomicBool::new(false));
        let audio = match (audio, listener) {
            (Some(a), Some(listener)) => {
                let stop = Arc::new(AtomicBool::new(false));
                let (btx, brx) = sync_channel(400);
                a.bus.hold();
                a.bus.subscribe(btx);
                // The mix, without what plays while paused.
                let (atx, arx) = sync_channel(400);
                let p = paused.clone();
                std::thread::Builder::new()
                    .name("iso audio pause".into())
                    .spawn(move || {
                        for chunk in brx {
                            if p.load(Ordering::Relaxed) {
                                continue;
                            }
                            if atx.send(chunk).is_err() {
                                break;
                            }
                        }
                    })
                    .map_err(|e| e.to_string())?;
                let (s, name) = (stop.clone(), format!("ISO {name}"));
                let track = a.track;
                std::thread::spawn(move || {
                    super::ffmpeg::write_audio(listener, arx, s, name, vec![track])
                });
                Some((a.bus, stop))
            }
            _ => None,
        };
        Ok(Self {
            tx,
            hw,
            child: Some(child),
            path: label,
            sent: 0,
            dropped: 0,
            audio,
            paused,
        })
    }

    /// Pause / resume with the main recording.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    /// Queue one frame (dropped if the encoder is behind).
    pub fn push(&mut self, frame: Vec<u8>) {
        if self.paused.load(Ordering::Relaxed) {
            return;
        }
        let Some(tx) = &self.tx else { return };
        match tx.try_send(frame) {
            Ok(()) => self.sent += 1,
            Err(TrySendError::Full(_)) => self.dropped += 1,
            Err(TrySendError::Disconnected(_)) => {
                self.dropped += 1;
                self.tx = None;
            }
        }
    }

    /// Still accepting frames (FFmpeg / the encoder hasn't quit).
    pub fn alive(&self) -> bool {
        self.tx.is_some() || self.hw.is_some()
    }

    /// Wants NV12 frames read back (FFmpeg encodes).
    pub fn needs_cpu(&self) -> bool {
        self.tx.is_some()
    }

    /// Zero-copy: the ring the compositor copies this canvas into.
    pub fn hw_ring(&self) -> Option<Arc<SharedTextures>> {
        self.hw.as_ref().map(|(hw, _)| hw.ring.clone())
    }

    /// A ring slot holds a new frame: encode it (dropped if behind).
    pub fn push_slot(&mut self, generation: u64, slot: usize) {
        if self.paused.load(Ordering::Relaxed) {
            return;
        }
        let Some((hw, tx)) = &self.hw else { return };
        if hw.ring.generation != generation {
            return;
        }
        match tx.try_send(slot) {
            Ok(()) => self.sent += 1,
            Err(TrySendError::Full(_)) => self.dropped += 1,
            Err(TrySendError::Disconnected(_)) => {
                self.dropped += 1;
                self.hw = None;
            }
        }
    }
}

impl Drop for IsoRecorder {
    /// Finish the file: close the input and let FFmpeg end on its own.
    fn drop(&mut self) {
        self.tx = None;
        // The encoder drains, then closes FFmpeg's input.
        self.hw = None;
        if let Some((bus, stop)) = self.audio.take() {
            stop.store(true, Ordering::SeqCst);
            bus.release();
        }
        if let Some(mut child) = self.child.take() {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}
