//! Real-time audio mix for encoding.
//!
//! A mixer thread produces 48 kHz stereo f32 in 10 ms blocks **on its own
//! clock**: every channel's device samples are resampled to 48 kHz, scaled by
//! its fader/mute, and summed. Missing input (e.g. WASAPI loopback sends
//! nothing while the PC is silent) becomes silence, so audio never runs short
//! of video and A/V stays in sync. Each FFmpeg session subscribes to the
//! blocks.
//!
//! There's one mix per audio track (1–6, like OBS): each channel is added
//! to the tracks it's on (`ChannelFeed::tracks_off`), and outputs pick the
//! tracks they carry.

use super::audio::ChannelFeed;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The mixer's rate (everything is mixed at 48 kHz).
pub const SAMPLE_RATE: u32 = 48_000;

/// Sample rates streams and recordings can use (Settings → Audio).
pub const OUTPUT_RATES: [u32; 2] = [48_000, 44_100];

static OUTPUT_RATE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(SAMPLE_RATE);

/// The rate streams and recordings are encoded at (the mix is converted
/// when it differs from `SAMPLE_RATE`).
pub fn output_rate() -> u32 {
    OUTPUT_RATE.load(Ordering::Relaxed)
}

pub fn set_output_rate(rate: u32) {
    let rate = if OUTPUT_RATES.contains(&rate) {
        rate
    } else {
        SAMPLE_RATE
    };
    OUTPUT_RATE.store(rate, Ordering::Relaxed);
}
/// 10 ms.
const BLOCK_FRAMES: usize = 480;

/// Audio tracks, like OBS's six.
pub const TRACKS: usize = 6;
/// Every track (a channel's default, like OBS).
pub const ALL_TRACKS: u8 = (1 << TRACKS) - 1;

/// 10 ms of every track: interleaved stereo f32, `BLOCK_FRAMES` frames each.
pub type AudioBlock = Arc<[Vec<f32>; TRACKS]>;

/// Tracks in a bit mask (bit 0 = track 1), as 0-based indices in order.
pub fn track_list(mask: u8) -> Vec<usize> {
    (0..TRACKS).filter(|t| mask & (1 << t) != 0).collect()
}

#[derive(Default)]
pub struct AudioBus {
    /// Channels to mix (published by the UI whenever the mixer changes).
    feeds: Mutex<Vec<Arc<ChannelFeed>>>,
    subscribers: Mutex<Vec<SyncSender<AudioBlock>>>,
    /// Bumped on every start/stop so an old mixer thread can never keep
    /// running alongside a new one. 0 = stopped.
    generation: AtomicU64,
    running_gen: AtomicU64,
    /// OBS Next's FFmpeg sessions want the mix (`start` / `stop`).
    encoding: std::sync::atomic::AtomicBool,
    /// Other users (outputs in the plugin host): `hold` / `release`.
    holds: std::sync::atomic::AtomicUsize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl AudioBus {
    pub fn set_feeds(&self, feeds: Vec<Arc<ChannelFeed>>) {
        *lock(&self.feeds) = feeds;
    }

    pub fn subscribe(&self, tx: SyncSender<AudioBlock>) {
        lock(&self.subscribers).push(tx);
    }

    /// Start the mixer thread for the encoders (no-op if already running).
    pub fn start(self: &Arc<Self>) {
        self.encoding.store(true, Ordering::SeqCst);
        self.run_thread();
    }

    /// The encoders are done; the mix keeps running while it's held.
    pub fn stop(&self) {
        self.encoding.store(false, Ordering::SeqCst);
        if self.holds.load(Ordering::SeqCst) == 0 {
            self.halt();
        }
    }

    /// Keep the mix running for another user (see `subscribe`).
    pub fn hold(self: &Arc<Self>) {
        self.holds.fetch_add(1, Ordering::SeqCst);
        self.run_thread();
    }

    pub fn release(&self) {
        let before = self
            .holds
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |h| {
                Some(h.saturating_sub(1))
            })
            .unwrap_or(0);
        if before <= 1 && !self.encoding.load(Ordering::SeqCst) {
            self.halt();
        }
    }

    fn run_thread(self: &Arc<Self>) {
        if self.running_gen.load(Ordering::SeqCst) != 0 {
            return;
        }
        let gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.running_gen.store(gen, Ordering::SeqCst);
        let bus = self.clone();
        std::thread::Builder::new()
            .name("audio-mix".into())
            .spawn(move || bus.run(gen))
            .ok();
    }

    fn halt(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.running_gen.store(0, Ordering::SeqCst);
    }

    fn run(&self, gen: u64) {
        let start = Instant::now();
        let mut produced: u64 = 0;
        let mut states: HashMap<usize, Resampler> = HashMap::new();
        let mut scratch: Vec<f32> = Vec::with_capacity(BLOCK_FRAMES * 2);

        while self.running_gen.load(Ordering::SeqCst) == gen {
            let feeds = lock(&self.feeds).clone();
            for f in &feeds {
                f.capture.store(true, Ordering::Relaxed);
            }
            // Drop state of channels that were removed.
            states.retain(|k, _| feeds.iter().any(|f| Arc::as_ptr(f) as usize == *k));

            let due = (start.elapsed().as_secs_f64() * SAMPLE_RATE as f64) as u64;
            // If we fell far behind (system hiccup), skip ahead instead of bursting.
            if due > produced + SAMPLE_RATE as u64 / 2 {
                produced = due - BLOCK_FRAMES as u64;
            }
            while produced + BLOCK_FRAMES as u64 <= due {
                let mut block: [Vec<f32>; TRACKS] =
                    std::array::from_fn(|_| vec![0.0f32; BLOCK_FRAMES * 2]);
                for f in &feeds {
                    // Read once (the device ring is consumed), then added
                    // to each track the channel is on.
                    scratch.clear();
                    scratch.resize(BLOCK_FRAMES * 2, 0.0);
                    let st = states.entry(Arc::as_ptr(f) as usize).or_default();
                    st.mix_into(f, &mut scratch);
                    let off = f.tracks_off.load(Ordering::Relaxed);
                    for (t, track) in block.iter_mut().enumerate() {
                        if off & (1 << t) == 0 {
                            for (o, s) in track.iter_mut().zip(&scratch) {
                                *o += *s;
                            }
                        }
                    }
                }
                for track in block.iter_mut() {
                    for s in track.iter_mut() {
                        *s = s.clamp(-1.0, 1.0);
                    }
                }
                let block = Arc::new(block);
                lock(&self.subscribers).retain(|tx| match tx.try_send(block.clone()) {
                    Ok(()) | Err(TrySendError::Full(_)) => true,
                    Err(TrySendError::Disconnected(_)) => false,
                });
                produced += BLOCK_FRAMES as u64;
            }
            std::thread::sleep(Duration::from_millis(4));
        }

        // Stop buffering, unless a newer mixer already took over.
        if self.running_gen.load(Ordering::SeqCst) == 0 {
            for f in lock(&self.feeds).iter() {
                f.capture.store(false, Ordering::Relaxed);
                lock(&f.ring).clear();
            }
        }
    }
}

/// Linear-interpolating resampler from a channel's device rate to 48 kHz.
#[derive(Default)]
struct Resampler {
    pos: f64,
    prev: (f32, f32),
    cur: (f32, f32),
}

impl Resampler {
    fn mix_into(&mut self, feed: &ChannelFeed, out: &mut [f32]) {
        let rate = feed.rate.load(Ordering::Relaxed);
        if rate == 0 {
            return;
        }
        let gain = f32::from_bits(feed.gain.load(Ordering::Relaxed));
        let step = rate as f64 / SAMPLE_RATE as f64;
        let mut ring = lock(&feed.ring);

        // Device clocks drift: keep latency bounded (≤ 200 ms → trim to 60 ms).
        let have = ring.len() / 2;
        if have > rate as usize / 5 {
            let keep = rate as usize * 6 / 100;
            let drop = (have - keep) * 2;
            ring.drain(..drop);
        }

        for frame in out.chunks_mut(2) {
            self.pos += step;
            while self.pos >= 1.0 {
                self.prev = self.cur;
                self.cur = match (ring.pop_front(), ring.pop_front()) {
                    (Some(l), Some(r)) => (l, r),
                    _ => (0.0, 0.0), // underrun → silence
                };
                self.pos -= 1.0;
            }
            let t = self.pos as f32;
            let l = self.prev.0 + (self.cur.0 - self.prev.0) * t;
            let r = self.prev.1 + (self.cur.1 - self.prev.1) * t;
            let (l, r) = feed.shape(l, r);
            frame[0] += l * gain;
            frame[1] += r * gain;
        }
    }
}
