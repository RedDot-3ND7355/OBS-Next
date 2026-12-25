//! What's playing, as Windows' media controls show it (the volume pop-up):
//! Spotify, browsers, YouTube Music, iTunes… No sign-in or keys.
//!
//! One thread reads it once a second, only while a Now Playing source has
//! asked in the last few seconds.

use super::chat_images::Frame;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Track {
    pub title: String,
    pub artist: String,
    /// The cover (straight-alpha RGBA), when the player gives one.
    pub art: Option<Arc<Frame>>,
    /// Seconds into the song when read (`read_at`), and its length (0:
    /// the player doesn't say).
    pub position: f64,
    pub duration: f64,
    pub playing: bool,
    pub read_at: Instant,
}

impl Track {
    /// Seconds into the song now.
    pub fn position_now(&self) -> f64 {
        let p = if self.playing {
            self.position + self.read_at.elapsed().as_secs_f64()
        } else {
            self.position
        };
        if self.duration > 0.0 {
            p.min(self.duration)
        } else {
            p
        }
    }
}

struct State {
    track: Option<Track>,
    wanted: Instant,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| {
        std::thread::Builder::new()
            .name("now-playing".into())
            .spawn(poll)
            .ok();
        Mutex::new(State {
            track: None,
            wanted: Instant::now(),
        })
    })
}

/// The song playing now (or paused), if any. Starts the reader.
pub fn current() -> Option<Track> {
    let mut s = state().lock().ok()?;
    s.wanted = Instant::now();
    s.track.clone()
}

fn poll() {
    let mut reader = backend::Reader::default();
    loop {
        let wanted = state()
            .lock()
            .map(|s| s.wanted.elapsed() < Duration::from_secs(5))
            .unwrap_or(false);
        if wanted {
            let t = reader.read();
            if let Ok(mut s) = state().lock() {
                s.track = t;
            }
        }
        std::thread::sleep(Duration::from_millis(if wanted { 1000 } else { 1500 }));
    }
}

fn decode_art(bytes: &[u8]) -> Option<Arc<Frame>> {
    let img = image::load_from_memory(bytes).ok()?;
    // Square (the middle), so the cover tile never stretches it.
    let (w, h) = (img.width(), img.height());
    let side = w.min(h);
    let img = img.crop_imm((w - side) / 2, (h - side) / 2, side, side).to_rgba8();
    let (w, h) = img.dimensions();
    (w > 0 && h > 0).then(|| {
        Arc::new(Frame {
            w,
            h,
            rgba: img.into_raw(),
            delay: 0.0,
        })
    })
}

#[cfg(windows)]
mod backend {
    use super::*;
    use win62::core::Interface;
    use win62::Media::Control::{
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionMediaProperties as Props,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };
    use win62::Storage::Streams::{DataReader, IInputStream};

    #[derive(Default)]
    pub struct Reader {
        com: bool,
        manager: Option<Manager>,
        /// The last song's title + artist and its cover.
        key: String,
        art: Option<Arc<Frame>>,
    }

    impl Reader {
        pub fn read(&mut self) -> Option<Track> {
            if !self.com {
                use win62::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                self.com = true;
            }
            if self.manager.is_none() {
                self.manager = Manager::RequestAsync().ok().and_then(|op| op.join().ok());
            }
            let session = self.manager.as_ref()?.GetCurrentSession().ok()?;
            let props = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
            let title = props.Title().ok()?.to_string();
            if title.trim().is_empty() {
                return None;
            }
            let artist = props.Artist().map(|a| a.to_string()).unwrap_or_default();
            let playing = session
                .GetPlaybackInfo()
                .and_then(|p| p.PlaybackStatus())
                .is_ok_and(|s| s == Status::Playing);
            let (mut position, mut duration) = (0.0, 0.0);
            if let Ok(tl) = session.GetTimelineProperties() {
                position = tl.Position().map_or(0, |t| t.Duration) as f64 / 1e7;
                duration = tl.EndTime().map_or(0, |t| t.Duration) as f64 / 1e7;
                // The position is as of its last update: move it on.
                if playing {
                    if let Ok(at) = tl.LastUpdatedTime() {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_nanos() as i64 / 100)
                            + 116_444_736_000_000_000;
                        let ago = (now - at.UniversalTime) as f64 / 1e7;
                        if (0.0..6.0 * 3600.0).contains(&ago) && at.UniversalTime > 0 {
                            position += ago;
                        }
                    }
                }
            }
            let key = format!("{title}\u{1}{artist}");
            if key != self.key {
                self.key = key;
                self.art = cover(&props);
            }
            Some(Track {
                title,
                artist,
                art: self.art.clone(),
                position: position.max(0.0),
                duration: duration.max(0.0),
                playing,
                read_at: Instant::now(),
            })
        }
    }

    fn cover(props: &Props) -> Option<Arc<Frame>> {
        let stream = props.Thumbnail().ok()?.OpenReadAsync().ok()?.join().ok()?;
        let size = stream.Size().ok()?;
        if size == 0 || size > 16 << 20 {
            return None;
        }
        let input: IInputStream = stream.cast().ok()?;
        let reader = DataReader::CreateDataReader(&input).ok()?;
        reader.LoadAsync(size as u32).ok()?.join().ok()?;
        let mut buf = vec![0u8; size as usize];
        reader.ReadBytes(&mut buf).ok()?;
        decode_art(&buf)
    }
}

#[cfg(not(windows))]
mod backend {
    use super::*;

    #[derive(Default)]
    pub struct Reader;

    impl Reader {
        pub fn read(&mut self) -> Option<Track> {
            let _ = decode_art;
            None
        }
    }
}

#[cfg(test)]
mod tests {
    /// Reads the media session (prints only whether there is one).
    #[test]
    #[ignore]
    fn reads_session() {
        let mut r = super::backend::Reader::default();
        let t = r.read();
        println!(
            "session: {}, cover: {}, length known: {}",
            t.is_some(),
            t.as_ref().is_some_and(|t| t.art.is_some()),
            t.as_ref().is_some_and(|t| t.duration > 0.0)
        );
    }
}
