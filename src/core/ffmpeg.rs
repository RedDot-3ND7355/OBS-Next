//! FFmpeg-backed encoding.
//!
//! The Program canvas is converted to NV12 on the GPU, read back, and piped
//! into an `ffmpeg` process; the mixer's audio (48 kHz stereo f32) goes over a
//! local TCP socket as a second input. FFmpeg encodes and delivers:
//! - **Shared** outputs started together get ONE ffmpeg process (one encode),
//!   fanned out with FFmpeg's `tee` muxer — exactly what "Shared encoder" means.
//! - **Independent** outputs each get their own process (own bitrate / codec).
//!
//! Frames are paced to a constant frame rate per session: if the UI renders
//! late, the last frame is repeated; if ffmpeg falls behind, frames are dropped
//! (counted) rather than stalling the UI.
//!
//! A/V sync: a session's clock starts when FFmpeg reads its first video frame,
//! and audio is subscribed at that same moment, so both start together.
//!
//! **Hardware path** (NVENC / AMF / QSV presets on Windows): frames never leave
//! the GPU. The canvas is copied into a ring shared with a D3D11 device, the
//! GPU converts and Media Foundation's hardware encoder encodes it
//! (`mf_encoder`); FFmpeg only muxes the compressed H.264 (`-c:v copy`). If the
//! hardware path can't start, the session falls back to the NV12 path.

use super::audio_bus::{AudioBlock, AudioBus, SAMPLE_RATE};
use super::capture::SharedTextures;
use super::encode::EncoderMode;
use super::mf_encoder::{self, HwVideo};
use super::output::{Output, OutputSink};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Built-in encoder sessions' log, `%APPDATA%\\OBS-Next\\encoder.log`
/// (started fresh each run): FFmpeg's warnings and errors, and the audio
/// link. Stream keys are left out.
pub(crate) fn encoder_log(line: &str) {
    use std::sync::OnceLock;
    static FILE: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    let file = FILE.get_or_init(|| {
        let dir = std::path::PathBuf::from(std::env::var_os("APPDATA")?).join("OBS-Next");
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::File::create(dir.join("encoder.log"))
            .ok()
            .map(Mutex::new)
    });
    let Some(Ok(mut f)) = file.as_ref().map(|f| f.lock()) else {
        return;
    };
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    let _ = writeln!(f, "[{t:.3}] {line}");
}

/// Frame rate as FFmpeg writes it ("30", "30000/1001").
fn rate_arg() -> String {
    let (n, d) = super::video::fps_frac();
    if d == 1 {
        n.to_string()
    } else {
        format!("{n}/{d}")
    }
}

/// What a session belongs to, so Stop Streaming doesn't end a recording.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SessionKind {
    Stream,
    Record,
}

pub type Frame = Arc<Vec<u8>>;

struct Session {
    kind: SessionKind,
    /// Names of the outputs this process serves (names survive settings edits).
    outputs: Vec<String>,
    child: Child,
    /// Raw NV12 frames (software / fallback path).
    tx: Option<SyncSender<Frame>>,
    /// Ring-slot indices for the hardware encoder (zero-copy path).
    hw_tx: Option<SyncSender<usize>>,
    /// Set by the writer when FFmpeg consumed the first frame.
    started: Arc<Mutex<Option<Instant>>>,
    /// Tells the audio writer to finish.
    audio_stop: Arc<AtomicBool>,
    sent: u64,
    dropped: u64,
    /// Last few lines ffmpeg wrote to stderr, for error messages.
    log: Arc<Mutex<Vec<String>>>,
}

/// A session that ended by itself (crash, disconnect, bad key…).
pub struct SessionEnded {
    pub kind: SessionKind,
    pub outputs: Vec<String>,
    pub message: String,
}

pub struct EncodeManager {
    sessions: Vec<Session>,
    last_frame: Option<Frame>,
    audio: Arc<AudioBus>,
    /// GPU the compositor runs on (DX12 only); the hardware encoder must use it.
    adapter_luid: Option<(u32, i32)>,
    /// Shared D3D11 device / video processor / canvas ring, created on demand.
    hw: Option<Arc<HwVideo>>,
    /// Why hardware encoding is unavailable (so we don't retry every start).
    hw_error: Option<String>,
}

impl EncodeManager {
    pub fn new(audio: Arc<AudioBus>) -> Self {
        Self {
            sessions: Vec::new(),
            last_frame: None,
            audio,
            adapter_luid: None,
            hw: None,
            hw_error: None,
        }
    }

    pub fn set_adapter_luid(&mut self, luid: Option<(u32, i32)>) {
        self.adapter_luid = luid;
    }

    /// Whether any session needs NV12 frames read back to the CPU.
    pub fn needs_cpu_frames(&self) -> bool {
        self.sessions.iter().any(|s| s.tx.is_some())
    }

    /// The ring the compositor should copy Program into (hardware sessions).
    pub fn hw_ring(&self) -> Option<Arc<SharedTextures>> {
        if self.sessions.iter().any(|s| s.hw_tx.is_some()) {
            self.hw.as_ref().map(|h| h.ring.clone())
        } else {
            None
        }
    }

    /// A ring slot finished rendering: hand it to every hardware session.
    pub fn push_hw_frame(&mut self, slot: usize) {
        for s in &mut self.sessions {
            if let Some(tx) = &s.hw_tx {
                match tx.try_send(slot) {
                    Ok(()) => s.sent += 1,
                    Err(TrySendError::Full(_)) => s.dropped += 1,
                    Err(TrySendError::Disconnected(_)) => {}
                }
            }
        }
    }

    fn ensure_hw(&mut self) -> Option<Arc<HwVideo>> {
        if self.hw.is_none() && self.hw_error.is_none() {
            let created = match self.adapter_luid {
                Some(luid) => {
                    let v = super::video::current();
                    HwVideo::new(
                        luid,
                        (v.base_w, v.base_h),
                        (v.out_w, v.out_h),
                        (v.fps_num, v.fps_den),
                    )
                }
                None => Err("GPU interop unavailable (not running on DX12)".into()),
            };
            match created {
                Ok(hw) => self.hw = Some(Arc::new(hw)),
                Err(e) => {
                    eprintln!("hardware encoding unavailable: {e}");
                    encoder_log(&format!("hardware encoding unavailable: {e}"));
                    self.hw_error = Some(e);
                }
            }
        }
        self.hw.clone()
    }

    /// Video settings changed: the hardware encoder's ring and converter
    /// are made again (at the new sizes) by the next session.
    pub fn reset_hw(&mut self) {
        self.hw = None;
        self.hw_error = None;
    }

    /// GPU readback is only needed while something is encoding.
    pub fn is_active(&self) -> bool {
        !self.sessions.is_empty()
    }

    pub fn is_running(&self, kind: SessionKind) -> bool {
        self.sessions.iter().any(|s| s.kind == kind)
    }

    pub fn dropped_frames(&self) -> u64 {
        self.sessions.iter().map(|s| s.dropped).sum()
    }

    /// Start encoding for `outputs`. Returns per-output results by name.
    pub fn start(
        &mut self,
        kind: SessionKind,
        outputs: &[&Output],
    ) -> Vec<(String, Result<(), String>)> {
        let mut results = Vec::new();
        let (shared, independent): (Vec<&Output>, Vec<&Output>) = outputs
            .iter()
            .copied()
            .partition(|o| o.encoder.mode == EncoderMode::Shared);

        let mut groups: Vec<Vec<&Output>> = Vec::new();
        if !shared.is_empty() {
            groups.push(shared);
        }
        groups.extend(independent.into_iter().map(|o| vec![o]));

        for group in groups {
            let names: Vec<String> = group.iter().map(|o| o.name.clone()).collect();
            // Hardware presets try the zero-copy path first, then fall back.
            let wants_hw = group[0].encoder.codec != "x264";
            let hw = if wants_hw { self.ensure_hw() } else { None };
            let attempt = match hw {
                Some(hw) => match spawn_session(kind, &group, &self.audio, Some(hw)) {
                    Ok(s) => Ok(s),
                    Err(e) => {
                        eprintln!("hardware encoder failed ({e}); falling back to FFmpeg encoding");
                        encoder_log(&format!(
                            "hardware encoder failed ({e}); falling back to FFmpeg encoding"
                        ));
                        spawn_session(kind, &group, &self.audio, None)
                    }
                },
                None => spawn_session(kind, &group, &self.audio, None),
            };
            match attempt {
                Ok(session) => {
                    for n in &names {
                        results.push((n.clone(), Ok(())));
                    }
                    self.sessions.push(session);
                    self.audio.start();
                }
                Err(e) => {
                    for n in &names {
                        results.push((n.clone(), Err(e.clone())));
                    }
                }
            }
        }
        results
    }

    /// Stop every session of `kind`. FFmpeg finalizes files in the background.
    pub fn stop(&mut self, kind: SessionKind) {
        let (stopping, keep): (Vec<Session>, Vec<Session>) =
            self.sessions.drain(..).partition(|s| s.kind == kind);
        self.sessions = keep;
        for mut s in stopping {
            // Closing the frame channel ends the writer thread, which closes
            // ffmpeg's stdin → ffmpeg flushes and exits cleanly.
            s.tx = None;
            s.hw_tx = None; // encoder drains, then closes FFmpeg's input
            s.audio_stop.store(true, Ordering::SeqCst);
            std::thread::spawn(move || {
                let _ = s.child.wait();
            });
        }
        if self.sessions.is_empty() {
            self.audio.stop();
            self.last_frame = None;
        }
    }

    /// Newest program frame from the GPU.
    pub fn push_frame(&mut self, frame: Frame) {
        self.last_frame = Some(frame);
    }

    /// Feed each session up to its constant-rate frame count, and report
    /// sessions that ended on their own.
    pub fn pump(&mut self) -> Vec<SessionEnded> {
        let mut ended = Vec::new();
        let mut i = 0;
        while i < self.sessions.len() {
            let s = &mut self.sessions[i];
            if let Ok(Some(status)) = s.child.try_wait() {
                let log = s.log.lock().map(|l| l.join(" ")).unwrap_or_default();
                let message = if log.trim().is_empty() {
                    format!("FFmpeg exited ({status})")
                } else {
                    log
                };
                encoder_log(&format!(
                    "session {} ended by itself: {message}",
                    s.outputs.join(", ")
                ));
                let s = self.sessions.remove(i);
                s.audio_stop.store(true, Ordering::SeqCst);
                if self.sessions.is_empty() {
                    self.audio.stop();
                }
                ended.push(SessionEnded {
                    kind: s.kind,
                    outputs: s.outputs,
                    message,
                });
                continue;
            }

            if let (Some(frame), Some(tx)) = (&self.last_frame, &s.tx) {
                let started = *s.started.lock().unwrap_or_else(|e| e.into_inner());
                let Some(started) = started else {
                    // Prime FFmpeg with one frame; the clock starts once it's read.
                    if s.sent == 0 && tx.try_send(frame.clone()).is_ok() {
                        s.sent = 1;
                    }
                    i += 1;
                    continue;
                };
                let fps = super::video::fps();
                let due = (started.elapsed().as_secs_f64() * fps) as u64 + 1;
                // After a long stall (e.g. window hidden), skip ahead instead of
                // flooding ffmpeg with duplicates.
                if due > s.sent + (fps * 2.0).ceil() as u64 {
                    s.dropped += due - s.sent - 1;
                    s.sent = due - 1;
                }
                while s.sent < due {
                    match tx.try_send(frame.clone()) {
                        Ok(()) => {}
                        Err(TrySendError::Full(_)) => s.dropped += 1,
                        Err(TrySendError::Disconnected(_)) => break,
                    }
                    s.sent += 1;
                }
            }
            i += 1;
        }
        ended
    }
}

impl Drop for EncodeManager {
    fn drop(&mut self) {
        self.stop(SessionKind::Stream);
        self.stop(SessionKind::Record);
    }
}

/// `ffmpeg.exe` next to our executable wins; otherwise rely on PATH.
fn ffmpeg_path() -> std::path::PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let name = if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        };
        let local = exe.with_file_name(name);
        if local.exists() {
            return local;
        }
    }
    "ffmpeg".into()
}

fn video_args(codec: &str, bitrate: u32, keyint_sec: u32) -> Vec<String> {
    let mut a: Vec<String> = match codec {
        "NVENC" => vec!["-c:v", "h264_nvenc", "-preset", "p4"],
        "AMF" => vec!["-c:v", "h264_amf", "-quality", "speed"],
        "QSV" => vec!["-c:v", "h264_qsv", "-preset", "veryfast"],
        _ => vec!["-c:v", "libx264", "-preset", "veryfast"],
    }
    .into_iter()
    .map(String::from)
    .collect();
    a.extend(
        [
            "-b:v".to_string(),
            format!("{bitrate}k"),
            "-maxrate".into(),
            format!("{bitrate}k"),
            "-bufsize".into(),
            format!("{}k", bitrate * 2),
            // Keyframe interval (Twitch / YouTube expect 2 s).
            "-g".into(),
            ((super::video::fps() * keyint_sec.clamp(1, 20) as f64).round() as u32).to_string(),
            // Hardware encoders take NV12 as-is; x264 wants planar 4:2:0
            // (a cheap plane shuffle, no colour math).
            "-pix_fmt".into(),
            if codec == "x264" { "yuv420p" } else { "nv12" }.into(),
        ]
        .into_iter(),
    );
    a
}

/// Destination for one output: (muxer, target).
fn destination(o: &Output) -> Result<(&'static str, String), String> {
    match &o.sink {
        OutputSink::Rtmp { server, key } => {
            if server.trim().is_empty() {
                return Err(format!("{}: no server URL set", o.name));
            }
            // SRT: the whole address is the URL (stream id inside it).
            if server.trim().starts_with("srt://") {
                return Ok(("mpegts", server.trim().to_string()));
            }
            if server.trim().starts_with("https://") || server.trim().starts_with("http://") {
                return Err(format!(
                    "{}: WHIP needs an OBS encoder (pick one under Encoder)",
                    o.name
                ));
            }
            if key.trim().is_empty() {
                return Err(format!("{}: no stream key set", o.name));
            }
            Ok((
                "flv",
                format!("{}/{}", server.trim().trim_end_matches('/'), key.trim()),
            ))
        }
        OutputSink::File { path } => Ok(("matroska", recording_file(&o.name, path)?)),
        OutputSink::VirtualCam => Err("Virtual camera isn't an FFmpeg output".into()),
    }
}

/// A new recording file in `folder` (default: Videos): "OBS-Next <date>.mkv".
/// MKV survives crashes (MP4 doesn't); remux later if needed.
pub fn recording_file(output: &str, folder: &str) -> Result<String, String> {
    let dir = if folder.trim().is_empty() {
        default_recordings_dir()
    } else {
        std::path::PathBuf::from(folder.trim())
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("{output}: {e}"))?;
    Ok(dir
        .join(format!("OBS-Next {}.mkv", timestamp()))
        .display()
        .to_string())
}

fn default_recordings_dir() -> std::path::PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| std::path::PathBuf::from(h).join("Videos"))
        .unwrap_or_else(|| "recordings".into())
}

/// UTC "YYYY-MM-DD HH-MM-SS" without pulling in a date crate.
fn timestamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}-{:02}-{:02}",
        rem / 3600,
        (rem / 60) % 60,
        rem % 60
    )
}

fn spawn_session(
    kind: SessionKind,
    group: &[&Output],
    audio: &Arc<AudioBus>,
    hw: Option<Arc<HwVideo>>,
) -> Result<Session, String> {
    let lead = group.first().ok_or("empty output group")?;
    let dests = group
        .iter()
        .map(|o| destination(o))
        .collect::<Result<Vec<_>, _>>()?;

    // Audio arrives over loopback TCP: we listen, FFmpeg connects as a client.
    let listener =
        std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| format!("Audio socket: {e}"))?;
    let audio_port = listener.local_addr().map_err(|e| e.to_string())?.port();

    // Warnings too (for encoder.log), tagged with their level.
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "level+warning".into(),
    ];
    if hw.is_some() {
        // Video: H.264 already encoded on the GPU, on stdin. Raw H.264 has
        // no timestamps, and without them FFmpeg stops reading the audio
        // after a few seconds (no sound) and holds the stream back: each
        // packet is stamped with the time it arrives. Probing is kept
        // short (the first packet carries everything needed).
        args.extend(
            [
                "-thread_queue_size",
                "64",
                "-use_wallclock_as_timestamps",
                "1",
                "-fflags",
                "+nobuffer",
                "-probesize",
                "1000000",
                "-analyzeduration",
                "500000",
                "-f",
                "h264",
                "-framerate",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        args.extend([rate_arg(), "-i".into(), "-".into()]);
    } else {
        // Video: NV12 frames (converted on the GPU) on stdin.
        args.extend(
            [
                "-thread_queue_size",
                "64",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "nv12",
                "-video_size",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        args.extend([
            {
                let (w, h) = super::video::output();
                format!("{w}x{h}")
            },
            "-framerate".into(),
            rate_arg(),
            "-color_range".into(),
            "tv".into(),
            "-colorspace".into(),
            "bt709".into(),
            "-i".into(),
            "-".into(),
        ]);
    }
    args.extend([
        // Audio: the mixer's 48 kHz stereo float stream (format given, so
        // nothing to probe).
        "-thread_queue_size".into(),
        "1024".into(),
        "-analyzeduration".into(),
        "0".into(),
        "-f".into(),
        "f32le".into(),
        "-ar".into(),
        SAMPLE_RATE.to_string(),
        "-ac".into(),
        "2".into(),
        "-i".into(),
        format!("tcp://127.0.0.1:{audio_port}"),
        "-map".into(),
        "0:v".into(),
        "-map".into(),
        "1:a".into(),
    ]);
    if hw.is_some() {
        args.extend(["-c:v".to_string(), "copy".into()]);
    } else {
        args.extend(video_args(
            &lead.encoder.codec,
            lead.encoder.bitrate,
            lead.encoder.keyint_sec,
        ));
    }
    args.extend(
        [
            "-color_range",
            "tv",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-c:a",
            "aac",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    args.extend([
        "-b:a".to_string(),
        format!("{}k", lead.encoder.audio_bitrate.clamp(32, 512)),
    ]);
    // `-shortest` holds packets back to line the streams up (latency);
    // the GPU path ends video and audio together anyway.
    if hw.is_none() {
        args.push("-shortest".into());
    }

    if dests.len() == 1 {
        let (muxer, target) = &dests[0];
        args.extend(["-f".to_string(), muxer.to_string(), target.clone()]);
    } else {
        // One encode, many destinations. `onfail=ignore` keeps the others
        // alive if one destination drops.
        let tee = dests
            .iter()
            .map(|(muxer, target)| format!("[f={muxer}:onfail=ignore]{}", tee_escape(target)))
            .collect::<Vec<_>>()
            .join("|");
        args.extend([
            "-flags".to_string(),
            "+global_header".into(),
            "-f".into(),
            "tee".into(),
            tee,
        ]);
    }

    let names = group
        .iter()
        .map(|o| o.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let shown: Vec<&str> = args
        .iter()
        .map(|a| {
            if dests
                .iter()
                .any(|(_, t)| !t.is_empty() && a.contains(t.as_str()))
            {
                "<destination>"
            } else {
                a.as_str()
            }
        })
        .collect();
    encoder_log(&format!(
        "{kind:?} session for {names} ({}): ffmpeg {}",
        if hw.is_some() {
            "GPU H.264 via Media Foundation"
        } else {
            "FFmpeg encodes"
        },
        shown.join(" ")
    ));

    let mut cmd = Command::new(ffmpeg_path());
    cmd.args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "FFmpeg not found — install it (winget install Gyan.FFmpeg) or put ffmpeg.exe next to OBS Next".to_string()
        } else {
            format!("Couldn't start FFmpeg: {e}")
        }
    })?;

    // stderr → rolling log for error reporting.
    let log = Arc::new(Mutex::new(Vec::new()));
    if let Some(stderr) = child.stderr.take() {
        let log = log.clone();
        let names = names.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                encoder_log(&format!("ffmpeg ({names}): {line}"));
                // Errors make the message shown when FFmpeg quits.
                let error = ["[error] ", "[fatal] ", "[panic] "]
                    .iter()
                    .find(|tag| line.contains(*tag));
                let Some(tag) = error else {
                    continue;
                };
                let line = line.replacen(tag, "", 1);
                if let Ok(mut l) = log.lock() {
                    l.push(line);
                    let excess = l.len().saturating_sub(4);
                    l.drain(..excess);
                }
            }
        });
    }

    let (atx, arx) = sync_channel::<AudioBlock>(400); // up to 4 s buffered
    let started: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
    let audio_stop = Arc::new(AtomicBool::new(false));
    let stdin = child.stdin.take().ok_or("FFmpeg stdin unavailable")?;

    // Starts the session clock and the audio feed together.
    let start_clock = {
        let started = started.clone();
        let audio = audio.clone();
        let names = names.clone();
        move || {
            *started.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            audio.subscribe(atx);
            encoder_log(&format!(
                "{names}: first video frame in; audio mix subscribed"
            ));
        }
    };

    let (tx, hw_tx) = match hw {
        Some(hw) => {
            // Zero-copy: the hardware encoder writes H.264 straight into FFmpeg.
            match mf_encoder::spawn_session(
                hw,
                lead.encoder.bitrate,
                lead.encoder.keyint_sec,
                Box::new(stdin),
                Box::new(start_clock),
            ) {
                Ok(slots) => (None, Some(slots)),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(e);
                }
            }
        }
        None => {
            // Frame writer: a small queue so a slow encoder drops frames
            // instead of stalling the render thread.
            let (tx, rx) = sync_channel::<Frame>(3);
            let mut stdin = stdin;
            std::thread::Builder::new()
                .name("ffmpeg-video".into())
                .spawn(move || {
                    let mut start_clock = Some(start_clock);
                    for frame in rx {
                        if stdin.write_all(&frame).is_err() {
                            break;
                        }
                        // First frame consumed: start the clock and audio together.
                        if let Some(f) = start_clock.take() {
                            f();
                        }
                    }
                    // Dropping stdin here signals end-of-stream to ffmpeg.
                })
                .map_err(|e| e.to_string())?;
            (Some(tx), None)
        }
    };
    {
        let stop = audio_stop.clone();
        std::thread::Builder::new()
            .name("ffmpeg-audio".into())
            .spawn(move || write_audio(listener, arx, stop, names))
            .map_err(|e| e.to_string())?;
    }

    Ok(Session {
        kind,
        outputs: group.iter().map(|o| o.name.clone()).collect(),
        child,
        tx,
        hw_tx,
        started,
        audio_stop,
        sent: 0,
        dropped: 0,
        log,
    })
}

/// Escape characters that are special inside a tee target.
fn tee_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '|' | '[' | ']') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Accept FFmpeg's audio connection, then stream f32le blocks into it.
fn write_audio(
    listener: std::net::TcpListener,
    rx: std::sync::mpsc::Receiver<AudioBlock>,
    stop: Arc<AtomicBool>,
    names: String,
) {
    // Don't block forever if FFmpeg dies before connecting.
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    let opened = Instant::now();
    let deadline = opened + Duration::from_secs(20);
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if stop.load(Ordering::SeqCst) || Instant::now() > deadline {
                    encoder_log(&format!(
                        "{names}: FFmpeg never opened the audio input (no audio)"
                    ));
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => {
                encoder_log(&format!("{names}: audio socket failed: {e}"));
                return;
            }
        }
    };
    encoder_log(&format!(
        "{names}: FFmpeg opened the audio input after {} ms",
        opened.elapsed().as_millis()
    ));
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);

    // What went out, for encoder.log: blocks, and the loudest sample.
    let (mut blocks, mut peak) = (0u64, 0.0f32);
    let mut reported = Instant::now();
    let mut bytes = Vec::with_capacity(480 * 2 * 4);
    while !stop.load(Ordering::SeqCst) {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(block) => {
                bytes.clear();
                for s in block.iter() {
                    bytes.extend_from_slice(&s.to_le_bytes());
                    peak = peak.max(s.abs());
                }
                if let Err(e) = stream.write_all(&bytes) {
                    encoder_log(&format!("{names}: audio write failed: {e}"));
                    break;
                }
                blocks += 1;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if reported.elapsed() >= Duration::from_secs(10) {
            reported = Instant::now();
            encoder_log(&format!(
                "{names}: audio sent {:.1} s, loudest {peak:.3} (0 = silence)",
                blocks as f64 / 100.0
            ));
            peak = 0.0;
        }
    }
    encoder_log(&format!(
        "{names}: audio ended after {:.1} s",
        blocks as f64 / 100.0
    ));
    // Dropping the socket = end of audio input for FFmpeg.
}
