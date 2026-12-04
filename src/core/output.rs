use super::encode::{EncoderMode, EncoderSession};

#[derive(Debug, Clone, PartialEq)]
pub enum OutputStatus {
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

#[derive(Debug, Clone)]
pub enum OutputSink {
    Rtmp {
        server: String,
        key: String,
    },
    File {
        path: String,
    },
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

#[derive(Debug)]
pub struct Output {
    pub name: String,
    pub sink: OutputSink,
    pub encoder: EncoderSession,
    pub status: OutputStatus,
}

impl Output {
    pub fn rtmp(name: impl Into<String>, server: impl Into<String>, key: impl Into<String>, bitrate: u32, independent: bool) -> Self {
        let mode = if independent { EncoderMode::Independent } else { EncoderMode::Shared };
        Self {
            name: name.into(),
            sink: OutputSink::Rtmp {
                server: server.into(),
                key: key.into(),
            },
            encoder: EncoderSession::new(bitrate, mode),
            status: OutputStatus::Idle,
        }
    }

    pub fn file(name: impl Into<String>, path: impl Into<String>, bitrate: u32, independent: bool) -> Self {
        let mode = if independent { EncoderMode::Independent } else { EncoderMode::Shared };
        Self {
            name: name.into(),
            sink: OutputSink::File { path: path.into() },
            encoder: EncoderSession::new(bitrate, mode),
            status: OutputStatus::Idle,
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
