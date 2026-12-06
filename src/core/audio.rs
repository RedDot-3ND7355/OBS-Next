//! Audio channels with real level metering.
//!
//! Each channel can be bound to a device:
//! - an input (microphone, line-in), or
//! - an output, captured in WASAPI *loopback* mode (what you hear: desktop audio).
//!
//! A meter runs on its own thread (cpal streams are not `Send` on every
//! platform) and publishes per-channel peak amplitudes through atomics. The UI
//! takes the peaks each frame, so the audio callback never waits on the UI.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// Live samples of one channel for the encoder mix (see `core::audio_bus`).
/// The device callback appends stereo frames at the device rate only while
/// `capture` is on, so nothing accumulates when nobody is encoding.
#[derive(Debug, Default)]
pub struct ChannelFeed {
    /// Interleaved stereo f32 at `rate`.
    pub ring: Mutex<VecDeque<f32>>,
    pub rate: AtomicU32,
    /// Post-fader gain (f32 bits): volume, or 0 when muted.
    pub gain: AtomicU32,
    pub capture: AtomicBool,
    /// Audio monitoring: also keep samples for the headphones output.
    pub monitor: AtomicBool,
    pub monitor_ring: Mutex<VecDeque<f32>>,
}

impl ChannelFeed {
    pub(crate) fn push(&self, frames: impl Iterator<Item = (f32, f32)> + Clone) {
        if self.monitor.load(Ordering::Relaxed) {
            if let Ok(mut ring) = self.monitor_ring.lock() {
                for (l, r) in frames.clone() {
                    ring.push_back(l);
                    ring.push_back(r);
                }
                let cap = (self.rate.load(Ordering::Relaxed).max(8_000) as usize) * 2;
                if ring.len() > cap {
                    let excess = ring.len() - cap;
                    ring.drain(..excess);
                }
            }
        }
        if !self.capture.load(Ordering::Relaxed) {
            return;
        }
        if let Ok(mut ring) = self.ring.lock() {
            for (l, r) in frames {
                ring.push_back(l);
                ring.push_back(r);
            }
            // Never hold more than ~1 s.
            let cap = (self.rate.load(Ordering::Relaxed).max(8_000) as usize) * 2;
            if ring.len() > cap {
                let excess = ring.len() - cap;
                ring.drain(..excess);
            }
        }
    }
}

/// Which device a mixer channel listens to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AudioDevice {
    /// Not bound to anything (meter stays empty).
    #[default]
    None,
    /// System default recording device.
    DefaultInput,
    /// System default playback device, captured via loopback.
    DefaultOutput,
    /// A specific recording device, by name.
    Input(String),
    /// A specific playback device (loopback), by name.
    Output(String),
    /// Audio of an OBS plugin source (media, browser…), by source name.
    Plugin(String),
}

impl AudioDevice {
    pub fn label(&self) -> String {
        match self {
            AudioDevice::None => "No device".into(),
            AudioDevice::DefaultInput => "Default microphone".into(),
            AudioDevice::DefaultOutput => "Default speakers".into(),
            AudioDevice::Input(n) | AudioDevice::Output(n) | AudioDevice::Plugin(n) => n.clone(),
        }
    }

    pub fn is_output(&self) -> bool {
        matches!(self, AudioDevice::DefaultOutput | AudioDevice::Output(_))
    }

    /// Best guess for a channel created only from a name (defaults, OBS import).
    pub fn guess_from_name(name: &str) -> Self {
        let n = name.to_lowercase();
        if n.contains("mic") || n.contains("input") || n.contains("aux") {
            AudioDevice::DefaultInput
        } else if n.contains("desktop") || n.contains("output") || n.contains("speaker") {
            AudioDevice::DefaultOutput
        } else {
            AudioDevice::None
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum MeterStatus {
    Idle,
    Starting,
    Running,
    Error(String),
}

/// Handle to a running meter thread. Dropping it stops the stream.
#[derive(Debug)]
pub struct MeterTap {
    /// Peak |sample| per stereo side since the last `take_peaks`, stored as f32 bits.
    peaks: Arc<[AtomicU32; 2]>,
    stop: Arc<AtomicBool>,
    status: Arc<Mutex<MeterStatus>>,
    /// Plugin source name, for `AudioDevice::Plugin` channels.
    plugin: Option<String>,
}

type PluginTap = (Arc<[AtomicU32; 2]>, Arc<ChannelFeed>);

fn plugin_taps() -> &'static Mutex<std::collections::HashMap<String, PluginTap>> {
    static TAPS: std::sync::OnceLock<Mutex<std::collections::HashMap<String, PluginTap>>> =
        std::sync::OnceLock::new();
    TAPS.get_or_init(Default::default)
}

/// Audio from the plugin host: interleaved stereo f32 at 48 kHz for the
/// plugin source `name` (meters + encoder mix, like any device).
pub fn push_plugin_audio(name: &str, interleaved: &[f32]) {
    let tap = plugin_taps().lock().ok().and_then(|t| t.get(name).cloned());
    if let Some((peaks, sink)) = tap {
        feed(&peaks, &sink, interleaved, 2, |v| v);
    }
}

impl MeterTap {
    pub fn spawn(device: AudioDevice, feed: Arc<ChannelFeed>) -> Self {
        let peaks = Arc::new([AtomicU32::new(0), AtomicU32::new(0)]);
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(MeterStatus::Starting));

        // Plugin audio arrives from the plugin host, not from a device.
        if let AudioDevice::Plugin(name) = &device {
            feed.rate.store(48_000, Ordering::Relaxed);
            if let Ok(mut taps) = plugin_taps().lock() {
                taps.insert(name.clone(), (peaks.clone(), feed));
            }
            if let Ok(mut s) = status.lock() {
                *s = MeterStatus::Running;
            }
            return Self {
                peaks,
                stop,
                status,
                plugin: Some(name.clone()),
            };
        }

        let (p, s, st, f) = (peaks.clone(), stop.clone(), status.clone(), feed);
        std::thread::Builder::new()
            .name("audio-meter".into())
            .spawn(move || {
                if let Err(e) = backend::run(&device, &p, &s, &st, &f) {
                    if let Ok(mut status) = st.lock() {
                        *status = MeterStatus::Error(e);
                    }
                }
            })
            .ok();

        Self {
            peaks,
            stop,
            status,
            plugin: None,
        }
    }

    /// Peak amplitudes (0.0 ..= 1.0+) since the previous call, then reset.
    pub fn take_peaks(&self) -> [f32; 2] {
        [
            f32::from_bits(self.peaks[0].swap(0, Ordering::Relaxed)),
            f32::from_bits(self.peaks[1].swap(0, Ordering::Relaxed)),
        ]
    }

    pub fn status(&self) -> MeterStatus {
        self.status
            .lock()
            .map(|s| s.clone())
            .unwrap_or(MeterStatus::Idle)
    }
}

impl Drop for MeterTap {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(name) = &self.plugin {
            if let Ok(mut taps) = plugin_taps().lock() {
                // Only if it's still ours (a newer tap may have replaced it).
                if taps
                    .get(name)
                    .is_some_and(|(p, _)| Arc::ptr_eq(p, &self.peaks))
                {
                    taps.remove(name);
                }
            }
        }
    }
}

/// Fold interleaved samples into the shared stereo peaks.
/// Non-negative f32 bit patterns sort like the floats, so `fetch_max` on the
/// bits is a lock-free float max.
fn feed<T: Copy>(
    peaks: &[AtomicU32; 2],
    sink: &ChannelFeed,
    data: &[T],
    channels: usize,
    to_f32: impl Fn(T) -> f32,
) {
    let channels = channels.max(1);
    let stereo = data.chunks(channels).map(|frame| {
        let a = to_f32(frame[0]);
        let b = if channels > 1 { to_f32(frame[1]) } else { a };
        (a, b)
    });
    let (mut l, mut r) = (0.0f32, 0.0f32);
    for (a, b) in stereo.clone() {
        l = l.max(a.abs());
        r = r.max(b.abs());
    }
    peaks[0].fetch_max(l.to_bits(), Ordering::Relaxed);
    peaks[1].fetch_max(r.to_bits(), Ordering::Relaxed);
    sink.push(stereo);
}

#[cfg(windows)]
mod backend {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::SampleFormat;

    pub fn run(
        device: &AudioDevice,
        peaks: &Arc<[AtomicU32; 2]>,
        stop: &Arc<AtomicBool>,
        status: &Arc<Mutex<MeterStatus>>,
        sink: &Arc<ChannelFeed>,
    ) -> Result<(), String> {
        let host = cpal::default_host();
        let dev = match device {
            AudioDevice::None => {
                *status.lock().map_err(|e| e.to_string())? = MeterStatus::Idle;
                return Ok(());
            }
            AudioDevice::DefaultInput => host.default_input_device(),
            AudioDevice::DefaultOutput => host.default_output_device(),
            AudioDevice::Input(name) => host
                .input_devices()
                .ok()
                .and_then(|mut it| it.find(|d| d.name().map(|n| &n == name).unwrap_or(false))),
            AudioDevice::Output(name) => host
                .output_devices()
                .ok()
                .and_then(|mut it| it.find(|d| d.name().map(|n| &n == name).unwrap_or(false))),
            AudioDevice::Plugin(_) => return Ok(()), // fed by the plugin host
        }
        .ok_or_else(|| format!("{} not found", device.label()))?;

        // Output devices opened as input = WASAPI loopback (cpal does this transparently).
        let config = if device.is_output() {
            dev.default_output_config()
        } else {
            dev.default_input_config()
        }
        .map_err(|e| e.to_string())?;
        let channels = config.channels() as usize;
        sink.rate.store(config.sample_rate().0, Ordering::Relaxed);
        let stream_config = config.config();
        let err_fn = |e: cpal::StreamError| eprintln!("audio meter stream error: {e}");

        let stream = match config.sample_format() {
            SampleFormat::F32 => {
                let (p, k) = (peaks.clone(), sink.clone());
                dev.build_input_stream(
                    &stream_config,
                    move |data: &[f32], _: &cpal::InputCallbackInfo| {
                        feed(&p, &k, data, channels, |s| s)
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::I16 => {
                let (p, k) = (peaks.clone(), sink.clone());
                dev.build_input_stream(
                    &stream_config,
                    move |data: &[i16], _: &cpal::InputCallbackInfo| {
                        feed(&p, &k, data, channels, |s| s as f32 / 32_768.0)
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::I32 => {
                let (p, k) = (peaks.clone(), sink.clone());
                dev.build_input_stream(
                    &stream_config,
                    move |data: &[i32], _: &cpal::InputCallbackInfo| {
                        feed(&p, &k, data, channels, |s| s as f32 / 2_147_483_648.0)
                    },
                    err_fn,
                    None,
                )
            }
            SampleFormat::U16 => {
                let (p, k) = (peaks.clone(), sink.clone());
                dev.build_input_stream(
                    &stream_config,
                    move |data: &[u16], _: &cpal::InputCallbackInfo| {
                        feed(&p, &k, data, channels, |s| (s as f32 - 32_768.0) / 32_768.0)
                    },
                    err_fn,
                    None,
                )
            }
            other => return Err(format!("Unsupported sample format {other:?}")),
        }
        .map_err(|e| e.to_string())?;

        stream.play().map_err(|e| e.to_string())?;
        *status.lock().map_err(|e| e.to_string())? = MeterStatus::Running;

        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        drop(stream);
        Ok(())
    }

    /// (device, display name) for every input and loopback-capable output.
    pub fn run_monitor(
        feeds: &Arc<Mutex<Vec<Arc<ChannelFeed>>>>,
        stop: &Arc<AtomicBool>,
    ) -> Result<(), String> {
        let host = cpal::default_host();
        let dev = host.default_output_device().ok_or("no output device")?;
        let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
        let channels = cfg.channels() as usize;
        let rate = cfg.sample_rate().0;
        let format = cfg.sample_format();
        let config: cpal::StreamConfig = cfg.into();
        let err = |e| eprintln!("monitor output error: {e}");
        let stream = match format {
            SampleFormat::F32 => {
                let feeds = feeds.clone();
                dev.build_output_stream(
                    &config,
                    move |data: &mut [f32], _| fill_monitor(data, channels, rate, &feeds),
                    err,
                    None,
                )
            }
            SampleFormat::I16 => {
                let feeds = feeds.clone();
                let mut tmp: Vec<f32> = Vec::new();
                dev.build_output_stream(
                    &config,
                    move |data: &mut [i16], _| {
                        tmp.resize(data.len(), 0.0);
                        fill_monitor(&mut tmp, channels, rate, &feeds);
                        for (d, s) in data.iter_mut().zip(&tmp) {
                            *d = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                        }
                    },
                    err,
                    None,
                )
            }
            other => return Err(format!("unsupported output format {other:?}")),
        }
        .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Ok(())
    }

    pub fn list_devices() -> Vec<AudioDevice> {
        let host = cpal::default_host();
        let mut out = Vec::new();
        if let Ok(devs) = host.input_devices() {
            out.extend(devs.filter_map(|d| d.name().ok()).map(AudioDevice::Input));
        }
        if let Ok(devs) = host.output_devices() {
            out.extend(devs.filter_map(|d| d.name().ok()).map(AudioDevice::Output));
        }
        out
    }
}

#[cfg(not(windows))]
mod backend {
    use super::*;

    pub fn run(
        _device: &AudioDevice,
        _peaks: &Arc<[AtomicU32; 2]>,
        _stop: &Arc<AtomicBool>,
        _status: &Arc<Mutex<MeterStatus>>,
        _sink: &Arc<ChannelFeed>,
    ) -> Result<(), String> {
        Err("Audio metering is only implemented on Windows so far".into())
    }

    pub fn run_monitor(
        _feeds: &Arc<Mutex<Vec<Arc<ChannelFeed>>>>,
        _stop: &Arc<AtomicBool>,
    ) -> Result<(), String> {
        Err("Audio monitoring is only implemented on Windows so far".into())
    }

    pub fn list_devices() -> Vec<AudioDevice> {
        Vec::new()
    }
}

/// Every input device and every output device (as loopback), by name.
pub fn list_devices() -> Vec<AudioDevice> {
    backend::list_devices()
}

#[derive(Debug)]
pub struct AudioSource {
    pub name: String,
    pub device: AudioDevice,
    /// Linear gain, 0.0 ..= 1.0 (1.0 = 0 dB).
    pub volume: f32,
    pub muted: bool,
    /// Heard on the monitoring output (headphones).
    pub monitor: bool,
    meter: Option<MeterTap>,
    /// Samples for the encoder mix (shared with the device callback).
    pub feed: Arc<ChannelFeed>,
    /// Displayed level per side in dBFS (with fall-off) and peak hold.
    pub display_db: [f32; 2],
    pub hold_db: f32,
    pub hold_age: f32,
}

impl AudioSource {
    pub fn new(name: impl Into<String>, device: AudioDevice, volume_db: f32) -> Self {
        let mut s = Self {
            name: name.into(),
            device,
            volume: db_to_lin(volume_db),
            muted: false,
            monitor: false,
            meter: None,
            feed: Arc::new(ChannelFeed::default()),
            display_db: [f32::NEG_INFINITY; 2],
            hold_db: f32::NEG_INFINITY,
            hold_age: 0.0,
        };
        s.sync_gain();
        s.restart_meter();
        s
    }

    pub fn volume_db(&self) -> f32 {
        lin_to_db(self.volume)
    }

    /// Rebind to a device (stops the old stream, starts a new one).
    pub fn set_device(&mut self, device: AudioDevice) {
        self.device = device;
        self.restart_meter();
    }

    pub fn restart_meter(&mut self) {
        self.meter = None; // drop = stop
        self.display_db = [f32::NEG_INFINITY; 2];
        self.hold_db = f32::NEG_INFINITY;
        if self.device != AudioDevice::None {
            self.meter = Some(MeterTap::spawn(self.device.clone(), self.feed.clone()));
        }
    }

    /// Publish volume/mute to the encoder mix.
    pub fn sync_gain(&self) {
        let gain = if self.muted { 0.0 } else { self.volume };
        self.feed.gain.store(gain.to_bits(), Ordering::Relaxed);
    }

    pub fn meter_status(&self) -> MeterStatus {
        self.meter
            .as_ref()
            .map(|m| m.status())
            .unwrap_or(MeterStatus::Idle)
    }

    /// Advance meter ballistics by `dt` seconds. Post-fader (like OBS): the
    /// meter reflects volume and mute. Returns the displayed [L, R] in dBFS.
    pub fn update_meter(&mut self, dt: f32) -> [f32; 2] {
        const FALL_DB_PER_SEC: f32 = 26.0;
        const HOLD_SECS: f32 = 1.5;
        self.sync_gain();
        let raw = self
            .meter
            .as_ref()
            .map(|m| m.take_peaks())
            .unwrap_or([0.0; 2]);
        let gain = if self.muted { 0.0 } else { self.volume };
        for (k, peak) in raw.iter().enumerate() {
            let db = lin_to_db(peak * gain);
            let fallen = self.display_db[k] - FALL_DB_PER_SEC * dt;
            self.display_db[k] = if db > fallen { db } else { fallen.max(-120.0) };
        }
        let top = self.display_db[0].max(self.display_db[1]);
        self.hold_age += dt;
        if top >= self.hold_db || self.hold_age > HOLD_SECS {
            self.hold_db = top;
            self.hold_age = 0.0;
        }
        self.display_db
    }
}

#[derive(Debug, Default)]
/// Audio monitoring: plays monitored channels on the default output device
/// (post-fader). Dropping it stops the output stream.
pub struct Monitor {
    feeds: Arc<Mutex<Vec<Arc<ChannelFeed>>>>,
    stop: Arc<AtomicBool>,
}

impl Monitor {
    pub fn start() -> Self {
        let feeds: Arc<Mutex<Vec<Arc<ChannelFeed>>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (f, s) = (feeds.clone(), stop.clone());
        std::thread::Builder::new()
            .name("audio-monitor".into())
            .spawn(move || {
                if let Err(e) = backend::run_monitor(&f, &s) {
                    eprintln!("audio monitoring unavailable: {e}");
                }
            })
            .ok();
        Self { feeds, stop }
    }

    pub fn set_feeds(&self, feeds: Vec<Arc<ChannelFeed>>) {
        if let Ok(mut f) = self.feeds.lock() {
            *f = feeds;
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Mix the monitored channels into an output buffer (`channels` per frame,
/// `rate` Hz). Latency is kept under ~200 ms.
fn fill_monitor(out: &mut [f32], channels: usize, rate: u32, feeds: &Mutex<Vec<Arc<ChannelFeed>>>) {
    out.fill(0.0);
    let channels = channels.max(1);
    let frames = out.len() / channels;
    let list = feeds.lock().map(|l| l.clone()).unwrap_or_default();
    for f in list {
        let gain = f32::from_bits(f.gain.load(Ordering::Relaxed));
        let src_rate = f.rate.load(Ordering::Relaxed).max(8_000);
        let Ok(mut ring) = f.monitor_ring.lock() else {
            continue;
        };
        let max = (src_rate as usize / 5) * 2;
        if ring.len() > max {
            let excess = ring.len() - max;
            ring.drain(..excess);
        }
        let avail = ring.len() / 2;
        let step = src_rate as f32 / rate.max(1) as f32;
        let mut pos = 0.0f32;
        for i in 0..frames {
            let k = pos as usize;
            if k >= avail {
                break;
            }
            out[i * channels] += ring[2 * k] * gain;
            if channels > 1 {
                out[i * channels + 1] += ring[2 * k + 1] * gain;
            }
            pos += step;
        }
        let used = (pos as usize).min(avail);
        ring.drain(..used * 2);
    }
}

pub struct AudioMixer {
    pub sources: Vec<AudioSource>,
}

impl AudioMixer {
    pub fn set_volume(&mut self, name: &str, volume: f32) {
        if let Some(src) = self.sources.iter_mut().find(|s| s.name == name) {
            src.volume = volume.clamp(0.0, 1.0);
        }
    }

    pub fn has(&self, name: &str) -> bool {
        self.sources.iter().any(|s| s.name == name)
    }

    /// Current channel feeds, for the encoder mix.
    pub fn feeds(&self) -> Vec<Arc<ChannelFeed>> {
        self.sources.iter().map(|s| s.feed.clone()).collect()
    }
}

pub fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0).clamp(0.0, 1.0)
}

pub fn lin_to_db(v: f32) -> f32 {
    if v <= 1e-6 {
        f32::NEG_INFINITY
    } else {
        20.0 * v.log10()
    }
}
