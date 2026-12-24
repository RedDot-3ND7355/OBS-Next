//! Stream delay for the built-in encoders (OBS's Advanced → Stream Delay):
//! viewers see the stream N seconds late, so they can't use it to find you
//! in a game (stream sniping).
//!
//! A delayed stream's encoder writes MPEG-TS to a local relay instead of the
//! server. The relay keeps everything that arrives, stamped with when it
//! arrived, and N seconds later hands it to a second FFmpeg that only copies
//! it (no re-encode) to the real destination. Pacing is kept because each
//! piece goes out exactly N seconds after it came in.
//!
//! Stopping works like OBS: the stream keeps going until what's buffered
//! has gone out (`draining`), unless it's cut short (`cancel_all`). OBS
//! encoders use libobs's own delay (see the plugin host).

use super::ffmpeg::{encoder_log, ffmpeg_path};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Sent to FFmpeg at once when it starts (see `send`).
const PREROLL: Duration = Duration::from_millis(2500);

/// Longest delay (s), like OBS's spin box.
pub const MAX_SECONDS: u32 = 1800;

static DELAY: AtomicU32 = AtomicU32::new(0);

/// Seconds streams are delayed (0: off). Applies to streams started after.
pub fn seconds() -> u32 {
    DELAY.load(Ordering::Relaxed)
}

pub fn set_seconds(s: u32) {
    DELAY.store(s.min(MAX_SECONDS), Ordering::Relaxed);
}

/// Shared between the relay's threads.
#[derive(Default)]
struct Queue {
    /// Pieces of the stream and when they arrived.
    chunks: VecDeque<(Instant, Vec<u8>)>,
    /// The encoder closed the connection (stream stopped or ended).
    input_done: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
    /// Stop sending at once (stream cut short, or failed).
    cancel: AtomicBool,
    /// Why sending failed.
    failure: Mutex<Option<String>>,
    /// Still sending (or waiting to).
    running: AtomicBool,
    name: String,
    delay: Duration,
}

/// One delayed destination.
pub struct Relay {
    port: u16,
    shared: Arc<Shared>,
}

fn relays() -> &'static Mutex<Vec<Arc<Shared>>> {
    static R: OnceLock<Mutex<Vec<Arc<Shared>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Vec::new()))
}

impl Relay {
    /// Start a relay for `name`'s destination (`muxer`, `target`), held
    /// back `delay_s` seconds.
    pub fn start(name: &str, muxer: &str, target: &str, delay_s: u32) -> Result<Self, String> {
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|e| format!("stream delay: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
            cancel: AtomicBool::new(false),
            failure: Mutex::new(None),
            running: AtomicBool::new(true),
            name: name.to_string(),
            delay: Duration::from_secs(delay_s as u64),
        });
        if let Ok(mut r) = relays().lock() {
            r.retain(|s| s.running.load(Ordering::SeqCst));
            r.push(shared.clone());
        }
        {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("stream-delay-in".into())
                .spawn(move || receive(listener, shared))
                .map_err(|e| e.to_string())?;
        }
        {
            let shared = shared.clone();
            let (muxer, target) = (muxer.to_string(), target.to_string());
            std::thread::Builder::new()
                .name("stream-delay-out".into())
                .spawn(move || send(shared, muxer, target))
                .map_err(|e| e.to_string())?;
        }
        encoder_log(&format!("{name}: stream delayed by {delay_s} s"));
        Ok(Self { port, shared })
    }

    /// Where the encoder writes instead: (muxer, URL).
    pub fn local_target(&self) -> (&'static str, String) {
        ("mpegts", format!("tcp://127.0.0.1:{}", self.port))
    }

    /// Why the delayed stream failed (the session is then ended).
    pub fn failure(&self) -> Option<String> {
        self.shared.failure.lock().ok().and_then(|f| f.clone())
    }

    /// Stop sending at once (the rest of the buffer is dropped).
    pub fn cancel(&self) {
        cancel(&self.shared);
    }
}

fn cancel(s: &Shared) {
    s.cancel.store(true, Ordering::SeqCst);
    s.wake.notify_all();
}

/// Delayed streams still sending what they buffered after being stopped:
/// how many, and the longest wait left.
/// Any delayed stream still running (streaming, or playing out after Stop).
pub fn any_running() -> bool {
    relays()
        .lock()
        .is_ok_and(|r| r.iter().any(|s| s.running.load(Ordering::SeqCst)))
}

pub fn draining() -> Option<(usize, Duration)> {
    let r = relays().lock().ok()?;
    let mut n = 0;
    let mut left = Duration::ZERO;
    for s in r.iter().filter(|s| s.running.load(Ordering::SeqCst)) {
        let Ok(q) = s.queue.lock() else { continue };
        if !q.input_done {
            continue; // still streaming normally
        }
        n += 1;
        if let Some((at, _)) = q.chunks.back() {
            left = left.max((*at + s.delay).saturating_duration_since(Instant::now()));
        }
    }
    (n > 0).then_some((n, left))
}

/// End every delayed stream now, buffered or not (Stop pressed again).
pub fn cancel_all() {
    if let Ok(r) = relays().lock() {
        for s in r.iter() {
            cancel(s);
        }
    }
}

/// Take what the encoder sends, stamped with when it arrived.
fn receive(listener: TcpListener, shared: Arc<Shared>) {
    let finish = |shared: &Shared| {
        if let Ok(mut q) = shared.queue.lock() {
            q.input_done = true;
        }
        shared.wake.notify_all();
    };
    // FFmpeg connects when it opens its output (soon after starting).
    if listener.set_nonblocking(true).is_err() {
        finish(&shared);
        return;
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut stream = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if shared.cancel.load(Ordering::SeqCst) || Instant::now() > deadline {
                    finish(&shared);
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                finish(&shared);
                return;
            }
        }
    };
    let _ = stream.set_nonblocking(false);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if shared.cancel.load(Ordering::SeqCst) {
            break;
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if let Ok(mut q) = shared.queue.lock() {
                    q.chunks.push_back((Instant::now(), buf[..n].to_vec()));
                }
                shared.wake.notify_all();
            }
        }
    }
    finish(&shared);
}

/// N seconds after each piece arrived, pass it to the FFmpeg that sends to
/// the real destination (started when the first piece is due, so the
/// server doesn't sit on an idle connection meanwhile).
fn send(shared: Arc<Shared>, muxer: String, target: String) {
    let name = shared.name.clone();
    let fail = |why: String| {
        encoder_log(&format!("{name}: delayed stream failed: {why}"));
        if let Ok(mut f) = shared.failure.lock() {
            f.get_or_insert(why);
        }
    };
    let mut child: Option<std::process::Child> = None;
    let mut stdin: Option<std::process::ChildStdin> = None;
    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    // FFmpeg reads a little before it starts sending (to learn the video
    // size and codecs): the first moments go to it at once, so the
    // viewers' delay stays what was set instead of growing by that.
    let mut preroll: Option<Instant> = None;
    loop {
        if shared.cancel.load(Ordering::SeqCst) {
            break;
        }
        // Next piece once it's due (or the end).
        let next = {
            let Ok(mut q) = shared.queue.lock() else {
                break;
            };
            loop {
                if shared.cancel.load(Ordering::SeqCst) {
                    break None;
                }
                match q.chunks.front() {
                    Some((at, _)) => {
                        let early = match preroll {
                            Some(p) => *at <= p,
                            None => false,
                        };
                        let due = if early {
                            Instant::now()
                        } else {
                            *at + shared.delay
                        };
                        let now = Instant::now();
                        if due <= now {
                            break q.chunks.pop_front().map(|(_, c)| c);
                        }
                        let (g, _) = match shared.wake.wait_timeout(q, due - now) {
                            Ok(r) => r,
                            Err(_) => return,
                        };
                        q = g;
                    }
                    None if q.input_done => break None,
                    None => {
                        q = match shared.wake.wait(q) {
                            Ok(g) => g,
                            Err(_) => return,
                        };
                    }
                }
            }
        };
        let Some(chunk) = next else { break };
        if child.is_none() {
            // Everything that arrived within PREROLL of this first piece
            // goes out right after it.
            let first = Instant::now()
                .checked_sub(shared.delay)
                .unwrap_or_else(Instant::now);
            preroll = Some(first + PREROLL.min(shared.delay));
            match spawn_sender(&muxer, &target, &name, errors.clone()) {
                Ok(mut c) => {
                    stdin = c.stdin.take();
                    child = Some(c);
                }
                Err(e) => {
                    fail(e);
                    break;
                }
            }
        }
        let Some(pipe) = stdin.as_mut() else { break };
        if pipe.write_all(&chunk).is_err() {
            let why = errors
                .lock()
                .ok()
                .map(|e| e.join(" "))
                .filter(|e| !e.trim().is_empty())
                .unwrap_or_else(|| "the connection to the server closed".into());
            fail(why);
            break;
        }
    }
    // End of the stream: FFmpeg finishes sending and exits.
    drop(stdin);
    if let Some(mut c) = child {
        if shared.cancel.load(Ordering::SeqCst) {
            let _ = c.kill();
        }
        let status = c.wait();
        let cancelled = shared.cancel.load(Ordering::SeqCst);
        if !cancelled && status.is_ok_and(|s| !s.success()) {
            let why = errors.lock().ok().map(|e| e.join(" ")).unwrap_or_default();
            if !why.trim().is_empty() {
                fail(why);
            }
        }
    }
    shared.running.store(false, Ordering::SeqCst);
    encoder_log(&format!("{name}: delayed stream ended"));
}

/// The FFmpeg that copies the delayed stream to the server.
fn spawn_sender(
    muxer: &str,
    target: &str,
    name: &str,
    errors: Arc<Mutex<Vec<String>>>,
) -> Result<std::process::Child, String> {
    let mut args: Vec<String> = [
        "-hide_banner",
        "-loglevel",
        "level+warning",
        "-probesize",
        "2000000",
        "-analyzeduration",
        "1500000",
        "-f",
        "mpegts",
        "-i",
        "pipe:0",
        "-map",
        "0",
        "-c",
        "copy",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if muxer == "flv" {
        // A live stream has no final size / duration to write back.
        args.extend(["-flvflags".into(), "no_duration_filesize".into()]);
    }
    args.extend(["-f".into(), muxer.into(), target.into()]);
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
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("couldn't start FFmpeg for the delayed stream: {e}"))?;
    if let Some(stderr) = child.stderr.take() {
        let name = name.to_string();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                encoder_log(&format!("ffmpeg ({name}, delayed): {line}"));
                let tag = ["[error] ", "[fatal] ", "[panic] "]
                    .iter()
                    .find(|t| line.contains(*t));
                if let Some(tag) = tag {
                    if let Ok(mut e) = errors.lock() {
                        e.push(super::ffmpeg::redact_urls(&line.replacen(tag, "", 1)));
                        let excess = e.len().saturating_sub(4);
                        e.drain(..excess);
                    }
                }
            }
        });
    }
    Ok(child)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pieces come out `delay` after they went in, in order (no FFmpeg:
    /// the queue logic only).
    #[test]
    fn queue_releases_after_delay() {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
            cancel: AtomicBool::new(false),
            failure: Mutex::new(None),
            running: AtomicBool::new(true),
            name: "t".into(),
            delay: Duration::from_millis(200),
        });
        let t0 = Instant::now();
        {
            let mut q = shared.queue.lock().unwrap();
            q.chunks.push_back((t0, vec![1]));
            q.chunks
                .push_back((t0 + Duration::from_millis(50), vec![2]));
        }
        let due = |q: &Queue| q.chunks.front().map(|(at, _)| *at + shared.delay);
        let q = shared.queue.lock().unwrap();
        assert!(due(&q).unwrap() >= t0 + Duration::from_millis(200));
    }

    #[test]
    fn clamps_seconds() {
        set_seconds(5000);
        assert_eq!(seconds(), MAX_SECONDS);
        set_seconds(0);
        assert_eq!(seconds(), 0);
    }
}
