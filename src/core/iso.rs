//! ISO recordings: a scene recorded on its own file next to the main
//! recording (native; OBS Studio needs the Source Record plugin). The
//! render thread draws the scene into its own canvas, converts it to NV12
//! and reads it back; each frame is piped to its own FFmpeg, with the
//! recording's first audio track from the mixer (over loopback TCP, like
//! the main recordings).

use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::Arc;

/// Audio for an ISO file: the mixer and the track (0-based) to take.
pub struct IsoAudio {
    pub bus: Arc<super::audio_bus::AudioBus>,
    pub track: usize,
}

pub struct IsoRecorder {
    tx: Option<SyncSender<Vec<u8>>>,
    child: Option<Child>,
    pub path: String,
    pub sent: u64,
    pub dropped: u64,
    /// Audio: the mix it holds running, and the writer's stop flag.
    audio: Option<(Arc<super::audio_bus::AudioBus>, Arc<AtomicBool>)>,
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
        Self::start_to(None, &path, path.clone(), codec, bitrate, 2, (w, h), audio)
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
        (w, h): (u32, u32),
        audio: Option<IsoAudio>,
    ) -> Result<Self, String> {
        let name = label.clone();
        let (num, den) = super::video::fps_frac();
        let mut args: Vec<String> = [
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "nv12",
            "-s",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        args.push(format!("{w}x{h}"));
        args.push("-framerate".into());
        args.push(format!("{num}/{den}"));
        args.extend(
            ["-color_range", "tv", "-colorspace", "bt709", "-i", "-"]
                .into_iter()
                .map(String::from),
        );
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
        args.extend(super::ffmpeg::video_args(codec, bitrate, keyint_sec));
        if listener.is_some() {
            args.extend(
                ["-c:a", "aac", "-b:a", "160k"]
                    .into_iter()
                    .map(String::from),
            );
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
        let audio = match (audio, listener) {
            (Some(a), Some(listener)) => {
                let stop = Arc::new(AtomicBool::new(false));
                let (atx, arx) = sync_channel(400);
                a.bus.hold();
                a.bus.subscribe(atx);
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
            tx: Some(tx),
            child: Some(child),
            path: label,
            sent: 0,
            dropped: 0,
            audio,
        })
    }

    /// Queue one frame (dropped if the encoder is behind).
    pub fn push(&mut self, frame: Vec<u8>) {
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

    /// Still accepting frames (FFmpeg hasn't quit).
    pub fn alive(&self) -> bool {
        self.tx.is_some()
    }
}

impl Drop for IsoRecorder {
    /// Finish the file: close the input and let FFmpeg end on its own.
    fn drop(&mut self) {
        self.tx = None;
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
