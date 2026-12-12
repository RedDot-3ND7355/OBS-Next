use super::encode::{EncoderMode, EncoderSession};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Default)]
pub enum OutputStatus {
    #[default]
    Idle,
    Connecting,
    Live,
    Error(String),
}

impl OutputStatus {
    pub fn label(&self) -> String {
        match self {
            OutputStatus::Idle => "Idle".into(),
            OutputStatus::Connecting => "Connecting".into(),
            OutputStatus::Live => "Live".into(),
            OutputStatus::Error(e) => format!("Error: {}", e),
        }
    }

    pub fn is_live(&self) -> bool {
        matches!(self, OutputStatus::Live)
    }
}

/// Where an output delivers to. Drives defaults and how the UI presents it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Service {
    Twitch,
    YouTube,
    Kick,
    CustomRtmp,
    Recording,
    /// Keeps the last seconds in memory; "Save Replay" writes them to disk.
    ReplayBuffer,
}

impl Service {
    pub const ALL: [Service; 6] = [
        Service::Twitch,
        Service::YouTube,
        Service::Kick,
        Service::CustomRtmp,
        Service::Recording,
        Service::ReplayBuffer,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Service::Twitch => "Twitch",
            Service::YouTube => "YouTube",
            Service::Kick => "Kick",
            Service::CustomRtmp => "Custom RTMP",
            Service::Recording => "Recording",
            Service::ReplayBuffer => "Replay Buffer",
        }
    }

    pub fn tagline(&self) -> &'static str {
        match self {
            Service::Twitch => "Live stream to Twitch",
            Service::YouTube => "Live stream to YouTube",
            Service::Kick => "Live stream to Kick",
            Service::CustomRtmp => "Custom server: rtmp://, srt:// or https:// (WHIP)",
            Service::Recording => "Record to disk",
            Service::ReplayBuffer => "Keep the last seconds; save them with a hotkey",
        }
    }

    /// Default ingest URL. Empty when the service hands out per-account URLs.
    pub fn default_server(&self) -> &'static str {
        match self {
            Service::Twitch => "rtmp://live.twitch.tv/app",
            Service::YouTube => "rtmp://a.rtmp.youtube.com/live2",
            _ => "",
        }
    }

    pub fn default_bitrate(&self) -> u32 {
        match self {
            Service::YouTube => 8000,
            Service::CustomRtmp => 4500,
            _ => 6000,
        }
    }

    pub fn is_stream(&self) -> bool {
        !matches!(self, Service::Recording | Service::ReplayBuffer)
    }

    /// Which Start button runs it.
    pub fn session(&self) -> super::ffmpeg::SessionKind {
        use super::ffmpeg::SessionKind;
        match self {
            Service::Recording => SessionKind::Record,
            Service::ReplayBuffer => SessionKind::Replay,
            _ => SessionKind::Stream,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum OutputSink {
    Rtmp { server: String, key: String },
    File { path: String },
    VirtualCam,
}

impl OutputSink {
    pub fn label(&self) -> &str {
        match self {
            OutputSink::Rtmp { .. } => "RTMP",
            OutputSink::File { .. } => "File",
            OutputSink::VirtualCam => "Virtual Cam",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Output {
    pub name: String,
    pub service: Service,
    /// Included when the user presses Start Streaming / Start Recording.
    pub enabled: bool,
    pub sink: OutputSink,
    pub encoder: EncoderSession,
    /// Replay Buffer: seconds kept.
    #[serde(default = "default_replay_seconds")]
    pub replay_seconds: u32,
    /// Recording: start a new file every this many minutes (0 = never).
    #[serde(default)]
    pub split_minutes: u32,
    /// Recording: start a new file at this size, MB (0 = never; OBS
    /// encoders only).
    #[serde(default)]
    pub split_mb: u32,
    /// Recording: also make an MP4 copy of each file when it's done.
    #[serde(default)]
    pub remux_mp4: bool,
    /// Audio tracks carried (bit 0 = track 1); streams carry the first one
    /// chosen (see `tracks`).
    #[serde(default = "default_tracks")]
    pub audio_tracks: u8,
    /// Recording: the file format.
    #[serde(default)]
    pub format: RecFormat,
    /// Streams: lower the bitrate while the connection can't keep up
    /// (OBS encoders: libobs's dynamic bitrate; built-in: GPU encoders).
    #[serde(default)]
    pub adaptive_bitrate: bool,
    /// Its stream key's id in Windows Credential Manager (the profile file
    /// then has an empty key; see `core::secrets`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key_id: String,
    /// Sends the vertical canvas (9:16) instead of the main one.
    #[serde(default)]
    pub vertical: bool,
    /// Runtime state, never saved.
    #[serde(skip)]
    pub status: OutputStatus,
}

fn default_replay_seconds() -> u32 {
    30
}

fn default_tracks() -> u8 {
    1
}

/// A recording's file format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RecFormat {
    /// Survives crashes (the default, like OBS).
    #[default]
    Mkv,
    /// Plays everywhere, but the whole file is lost if recording doesn't
    /// stop cleanly (crash, power cut).
    Mp4,
    /// MP4 written in pieces: survives crashes, plays in most editors.
    FragmentedMp4,
    /// QuickTime; lost on a crash like MP4.
    Mov,
}

impl RecFormat {
    pub const ALL: [RecFormat; 4] = [
        RecFormat::Mkv,
        RecFormat::Mp4,
        RecFormat::FragmentedMp4,
        RecFormat::Mov,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            RecFormat::Mkv => "MKV",
            RecFormat::Mp4 => "MP4",
            RecFormat::FragmentedMp4 => "Fragmented MP4",
            RecFormat::Mov => "MOV",
        }
    }

    pub fn extension(&self) -> &'static str {
        match self {
            RecFormat::Mkv => "mkv",
            RecFormat::Mp4 | RecFormat::FragmentedMp4 => "mp4",
            RecFormat::Mov => "mov",
        }
    }

    /// FFmpeg's muxer for it.
    pub fn muxer(&self) -> &'static str {
        match self {
            RecFormat::Mkv => "matroska",
            RecFormat::Mp4 | RecFormat::FragmentedMp4 => "mp4",
            RecFormat::Mov => "mov",
        }
    }

    /// FFmpeg `-movflags` for it. `delay_moov`: the header waits for the
    /// first video packet (the GPU path's H.264 carries its headers there).
    pub fn movflags(&self) -> Option<&'static str> {
        match self {
            RecFormat::FragmentedMp4 => Some("+frag_keyframe+empty_moov+delay_moov"),
            _ => None,
        }
    }

    /// A file that's still readable after a crash.
    pub fn crash_safe(&self) -> bool {
        matches!(self, RecFormat::Mkv | RecFormat::FragmentedMp4)
    }
}

/// Replay length range (seconds).
pub const REPLAY_SECONDS: std::ops::RangeInclusive<u32> = 5..=600;

impl Output {
    pub fn for_service(service: Service, bitrate: u32) -> Self {
        let sink = match service {
            Service::Recording | Service::ReplayBuffer => OutputSink::File {
                path: String::new(),
            },
            s => OutputSink::Rtmp {
                server: s.default_server().into(),
                key: String::new(),
            },
        };
        Self {
            name: service.label().into(),
            service,
            enabled: true,
            sink,
            encoder: EncoderSession::new(bitrate, EncoderMode::Shared),
            replay_seconds: default_replay_seconds(),
            split_minutes: 0,
            split_mb: 0,
            remux_mp4: false,
            audio_tracks: default_tracks(),
            format: RecFormat::Mkv,
            adaptive_bitrate: false,
            key_id: String::new(),
            vertical: false,
            status: OutputStatus::Idle,
        }
    }

    /// The audio tracks it carries (0-based, at least one). A stream
    /// carries one: the first chosen.
    pub fn tracks(&self) -> Vec<usize> {
        let mut t = super::audio_bus::track_list(self.audio_tracks);
        if t.is_empty() {
            t.push(0);
        }
        if self.service.is_stream() {
            t.truncate(1);
        }
        t
    }

    /// Recording format (replay saves and streams aren't recordings).
    pub fn file_format(&self) -> RecFormat {
        if self.service == Service::Recording {
            self.format
        } else {
            RecFormat::Mkv
        }
    }

    /// Human label for the bitrate tier shown in the outputs table.
    pub fn quality_label(&self) -> &'static str {
        match self.encoder.bitrate {
            b if b >= 8000 => "Higher Quality",
            b if b >= 6000 => "High Quality",
            b if b >= 4000 => "Medium Quality",
            _ => "Low Quality",
        }
    }

    pub fn start(&mut self) -> Result<(), String> {
        self.status = OutputStatus::Connecting;
        self.encoder.start()?;
        self.status = OutputStatus::Live;
        Ok(())
    }

    pub fn stop(&mut self) {
        self.encoder.stop();
        self.status = OutputStatus::Idle;
    }
}
