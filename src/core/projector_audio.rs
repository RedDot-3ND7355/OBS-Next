//! A projector's sound: one track of the program mix (what the stream gets)
//! played on the default output, so an app sharing the projector window
//! (Discord's screen share) can pick it up.
//!
//! Windows' app-audio capture, which Discord uses, records what a process
//! plays after the app's own volume: muted, it records silence (measured,
//! and confirmed with Discord). It does record a stream on any output,
//! though, so it can play on one nobody listens to: VB-CABLE's "CABLE
//! Input" (see `core::vbcable`) is silent here, and Discord gets it either
//! from the shared window or as its microphone ("CABLE Output").
//!
//! By default it plays on the default output, following it when it
//! changes. It has an audio session of its own ("OBS Next projector" in
//! the Volume Mixer).

use super::audio_bus::{AudioBlock, AudioBus, SAMPLE_RATE, TRACKS};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

/// Plays while alive; dropping it stops the sound and lets the mix go.
pub struct ProjectorAudio {
    stop: Arc<AtomicBool>,
    track: Arc<AtomicUsize>,
    bus: Arc<AudioBus>,
}

impl ProjectorAudio {
    /// Play `track` (0-based) of the mix on `device` (an output's name;
    /// None: the default output, followed when it changes).
    pub fn start(bus: Arc<AudioBus>, track: usize, device: Option<String>) -> Self {
        let (tx, rx) = std::sync::mpsc::sync_channel::<AudioBlock>(64);
        bus.subscribe(tx);
        bus.hold();
        let stop = Arc::new(AtomicBool::new(false));
        let track = Arc::new(AtomicUsize::new(track.min(TRACKS - 1)));
        let (s, t) = (stop.clone(), track.clone());
        std::thread::Builder::new()
            .name("projector-audio".into())
            .spawn(move || backend::run(rx, &s, &t, device.as_deref()))
            .ok();
        Self { stop, track, bus }
    }

    pub fn set_track(&self, track: usize) {
        self.track.store(track.min(TRACKS - 1), Ordering::Relaxed);
    }
}

impl Drop for ProjectorAudio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.bus.release();
    }
}

#[cfg(windows)]
mod backend {
    use super::*;
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    use std::time::{Duration, Instant};
    use win62::core::GUID;
    use win62::Win32::Media::Audio::*;
    use win62::Win32::System::Com::*;

    /// Its own session: its own entry and volume in the Volume Mixer.
    const SESSION: GUID = GUID::from_u128(0x6b1f3c2e_8d4a_4f6e_9a1b_0e5d7c3a2f91);
    /// Most audio held in the output buffer: older blocks are dropped.
    const MAX_LATENCY_MS: u32 = 80;

    pub fn run(rx: Receiver<AudioBlock>, stop: &AtomicBool, track: &AtomicUsize, device: Option<&str>) {
        // SAFETY: COM on this thread for the WASAPI calls below.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        // The last error, said once (a missing device retries every second).
        let mut said = String::new();
        while !stop.load(Ordering::Relaxed) {
            // Plays until it stops, the device goes or the default output
            // changes; then opens the (new) default output.
            if let Err(e) = play(&rx, stop, track, device) {
                if e != said {
                    eprintln!("projector audio: {e}");
                    said = e;
                }
                // Drain meanwhile so the mix doesn't back up.
                let until = Instant::now() + Duration::from_secs(1);
                while Instant::now() < until && !stop.load(Ordering::Relaxed) {
                    if let Err(RecvTimeoutError::Disconnected) = rx.recv_timeout(Duration::from_millis(100)) {
                        return;
                    }
                }
            }
        }
        // SAFETY: matches CoInitializeEx above.
        unsafe { CoUninitialize() };
    }

    fn default_id(en: &IMMDeviceEnumerator) -> Option<String> {
        // SAFETY: plain COM calls; the id string is CoTaskMem, freed below.
        unsafe {
            let dev = en.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
            let id = dev.GetId().ok()?;
            let s = id.to_string().ok();
            CoTaskMemFree(Some(id.0 as *const _));
            s
        }
    }

    /// The output named `name` (its friendly name, as the device lists show).
    unsafe fn named(en: &IMMDeviceEnumerator, name: &str) -> Option<IMMDevice> {
        use win62::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
        let list = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE).ok()?;
        for i in 0..list.GetCount().ok()? {
            let dev = list.Item(i).ok()?;
            let Ok(store) = dev.OpenPropertyStore(STGM_READ) else { continue };
            if store.GetValue(&PKEY_Device_FriendlyName).is_ok_and(|v| v.to_string() == name) {
                return Some(dev);
            }
        }
        None
    }

    fn play(rx: &Receiver<AudioBlock>, stop: &AtomicBool, track: &AtomicUsize, device: Option<&str>) -> Result<(), String> {
        let e = |e: win62::core::Error| e.to_string();
        // SAFETY: WASAPI shared-mode rendering; every pointer comes from the
        // API and is used within the buffer sizes it reports.
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(e)?;
            let dev = match device {
                Some(name) => named(&en, name).ok_or_else(|| format!("{name} isn't connected"))?,
                None => en.GetDefaultAudioEndpoint(eRender, eConsole).map_err(e)?,
            };
            let dev_id = default_id(&en);
            let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).map_err(e)?;
            // 48 kHz stereo float, the mix's own format: Windows converts
            // it to the device's.
            let fmt = WAVEFORMATEX {
                wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
                nChannels: 2,
                nSamplesPerSec: SAMPLE_RATE,
                nAvgBytesPerSec: SAMPLE_RATE * 8,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    2_000_000, // 200 ms buffer
                    0,
                    &fmt,
                    Some(&SESSION),
                )
                .map_err(e)?;
            if let Ok(ctl) = client.GetService::<IAudioSessionControl>() {
                let _ = ctl.SetDisplayName(&win62::core::HSTRING::from("OBS Next projector"), std::ptr::null());
            }
            let render: IAudioRenderClient = client.GetService().map_err(e)?;
            let size = client.GetBufferSize().map_err(e)?;
            let max_queued = SAMPLE_RATE * MAX_LATENCY_MS / 1000;
            let mut checked = Instant::now();
            let mut started = false;
            loop {
                if stop.load(Ordering::Relaxed) {
                    let _ = client.Stop();
                    return Ok(());
                }
                // Follow the default output (the one Discord records).
                if device.is_none() && checked.elapsed() > Duration::from_secs(2) {
                    checked = Instant::now();
                    if default_id(&en) != dev_id {
                        let _ = client.Stop();
                        return Ok(());
                    }
                }
                let block = match rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(b) => b,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                };
                let samples = &block[track.load(Ordering::Relaxed).min(TRACKS - 1)];
                let frames = (samples.len() / 2) as u32;
                let queued = client.GetCurrentPadding().map_err(e)?;
                // Too far behind (the mix ran ahead): skip this block.
                if queued > max_queued || size - queued < frames {
                    continue;
                }
                let p = render.GetBuffer(frames).map_err(e)? as *mut f32;
                std::ptr::copy_nonoverlapping(samples.as_ptr(), p, samples.len());
                render.ReleaseBuffer(frames, 0).map_err(e)?;
                if !started {
                    client.Start().map_err(e)?;
                    started = true;
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod backend {
    use super::*;
    pub fn run(rx: std::sync::mpsc::Receiver<AudioBlock>, stop: &AtomicBool, _t: &AtomicUsize, _d: Option<&str>) {
        while !stop.load(Ordering::Relaxed) {
            if let Err(std::sync::mpsc::RecvTimeoutError::Disconnected) = rx.recv_timeout(std::time::Duration::from_millis(200)) {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::audio::ChannelFeed;

    /// Plays a tone through the projector output for $PA_SECS (a probe
    /// records this process meanwhile). $PA_AMP: its level.
    #[test]
    #[ignore]
    fn plays_the_mix() {
        let secs: f32 = std::env::var("PA_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(4.0);
        let amp: f32 = std::env::var("PA_AMP").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0003);
        let bus = Arc::new(AudioBus::default());
        let feed = Arc::new(ChannelFeed::default());
        feed.rate.store(SAMPLE_RATE, Ordering::Relaxed);
        feed.gain.store(1.0f32.to_bits(), Ordering::Relaxed);
        bus.set_feeds(vec![feed.clone()]);
        let player = ProjectorAudio::start(bus.clone(), 0, std::env::var("PA_DEVICE").ok());
        eprintln!("pid {}", std::process::id());
        let start = std::time::Instant::now();
        let mut t = 0usize;
        while start.elapsed().as_secs_f32() < secs {
            // Keep ~40 ms queued, like a capture device would.
            let want = (start.elapsed().as_secs_f64() * SAMPLE_RATE as f64) as usize + 1920;
            let mut ring = feed.ring.lock().unwrap();
            while t < want {
                let v = amp * (t as f32 * 440.0 * std::f32::consts::TAU / SAMPLE_RATE as f32).sin();
                ring.push_back(v);
                ring.push_back(v);
                t += 1;
            }
            drop(ring);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        drop(player);
    }
}
