use super::encode::EncoderSession;

#[derive(Debug, Clone, PartialEq)]
pub enum OutputStatus {
    Idle,
    Connecting,
    Live,
    Error(String),
}

#[derive(Debug)]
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

#[derive(Debug)]
pub struct Output {
    pub name: String,
    pub sink: OutputSink,
    pub encoder: EncoderSession,
    pub status: OutputStatus,
}

impl Output {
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
