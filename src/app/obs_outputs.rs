//! Outputs encoded with OBS's own encoders (x264, NVENC, AMF, QSV, HEVC,
//! AV1…) and outputs (RTMP, SRT, WHIP, recording), run by libobs in the
//! plugin host. An output uses them when its encoder is "OBS (…)".
//!
//! While any of them runs, Program is copied into a feed texture in the
//! plugin host every frame (see `RenderPlan::program_feed`) and OBS Next's
//! audio tracks the outputs carry are streamed into program audio feeds
//! there (one per track; libobs mix t holds track t).

use super::*;
use crate::core::ffmpeg::SessionKind;
use crate::core::plugin_runtime;
use crate::plugin_protocol::{OutputSpec, OutputState, OutputTarget};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// Plugin host ids of the Program video and audio feeds.
pub(crate) const PROGRAM_FEED: u64 = 1 << 59;
/// Track 1's program audio feed; track t (0-based) is this + t.
const PROGRAM_AUDIO: u64 = (1 << 59) + 1;
/// Tracks OBS encoders can carry: libobs has six mixes, and the first is
/// the transitions' sound, so OBS Next's tracks 1–5 go to mixes 1–5.
pub(crate) const OBS_TRACKS: usize = 5;

fn program_audio_id(track: usize) -> u64 {
    PROGRAM_AUDIO + track as u64
}

/// Program going to the plugin host, and the outputs using it.
pub(crate) struct ObsPipeline {
    /// Stops the audio forwarder.
    stop_audio: Arc<AtomicBool>,
    /// Tracks with a program audio feed in the plugin host (bit 0 = track 1).
    tracks: Arc<AtomicU8>,
    bus: Arc<crate::core::audio_bus::AudioBus>,
    /// Running outputs: (plugin host id, output name, stream or record).
    running: Vec<(u64, String, SessionKind)>,
}

impl ObsPipeline {
    /// Bytes the running OBS-encoder outputs of `kind` have written.
    pub(crate) fn output_bytes(&self, kind: SessionKind) -> u64 {
        self.running
            .iter()
            .filter(|(_, _, k)| *k == kind)
            .map(|(id, _, _)| plugin_runtime::output_bytes(*id))
            .sum()
    }

    fn start(bus: Arc<crate::core::audio_bus::AudioBus>) -> Self {
        let size = crate::core::video::canvas();
        plugin_runtime::attach_feed(PROGRAM_FEED, "OBS Next Program", size, true, Vec::new());
        // The tracks in use (`ensure_tracks`), 10 ms blocks at 48 kHz, on
        // to the plugin host.
        let (tx, rx) = std::sync::mpsc::sync_channel::<crate::core::audio_bus::AudioBlock>(64);
        bus.subscribe(tx);
        bus.hold();
        let stop_audio = Arc::new(AtomicBool::new(false));
        let stop = stop_audio.clone();
        let tracks = Arc::new(AtomicU8::new(0));
        let wanted = tracks.clone();
        std::thread::Builder::new()
            .name("obs-output-audio".into())
            .spawn(move || {
                // Wakes now and then so it ends (and unsubscribes) even
                // when the mix has stopped.
                while !stop.load(Ordering::Relaxed) {
                    let block = match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                        Ok(b) => b,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    let mask = wanted.load(Ordering::Relaxed);
                    for (t, track) in block.iter().enumerate().take(OBS_TRACKS) {
                        if mask & (1 << t) != 0 {
                            plugin_runtime::send_audio(
                                program_audio_id(t),
                                crate::core::audio_bus::SAMPLE_RATE,
                                track.chunks_exact(2).map(|f| (f[0], f[1])),
                            );
                        }
                    }
                }
            })
            .ok();
        Self {
            stop_audio,
            tracks,
            bus,
            running: Vec::new(),
        }
    }

    /// Make the program audio feeds for `tracks` (0-based, below
    /// `OBS_TRACKS`) that don't exist yet; they stay until `stop`.
    fn ensure_tracks(&self, tracks: &[usize]) {
        for &t in tracks.iter().filter(|&&t| t < OBS_TRACKS) {
            let bit = 1u8 << t;
            if self.tracks.load(Ordering::Relaxed) & bit == 0 {
                plugin_runtime::attach_program_audio(program_audio_id(t), t as u8 + 1);
                self.tracks.fetch_or(bit, Ordering::Relaxed);
            }
        }
    }

    fn stop(self) {
        self.stop_audio.store(true, Ordering::Relaxed);
        self.bus.release();
        plugin_runtime::detach(PROGRAM_FEED);
        let mask = self.tracks.load(Ordering::Relaxed);
        for t in crate::core::audio_bus::track_list(mask) {
            plugin_runtime::detach(program_audio_id(t));
        }
    }
}

/// Where an output goes, for libobs. Custom servers pick the protocol from
/// the address: srt:// (SRT), https:// (WHIP, the key is its bearer
/// token), else RTMP.
fn target_of(o: &Output) -> Result<OutputTarget, String> {
    use crate::core::output::OutputSink;
    match &o.sink {
        OutputSink::Rtmp { server, key } => {
            let server = server.trim();
            if server.is_empty() {
                return Err(format!("{}: no server URL set", o.name));
            }
            if server.starts_with("srt://") {
                Ok(OutputTarget::Srt {
                    url: server.to_string(),
                })
            } else if server.starts_with("https://") || server.starts_with("http://") {
                Ok(OutputTarget::Whip {
                    url: server.to_string(),
                    token: key.trim().to_string(),
                })
            } else if key.trim().is_empty() {
                Err(format!("{}: no stream key set", o.name))
            } else {
                Ok(OutputTarget::Rtmp {
                    server: server.to_string(),
                    key: key.trim().to_string(),
                    dyn_bitrate: o.adaptive_bitrate,
                })
            }
        }
        OutputSink::File { path } if o.service == crate::core::output::Service::ReplayBuffer => {
            let directory = crate::core::ffmpeg::recordings_folder(path);
            std::fs::create_dir_all(&directory).map_err(|e| format!("{}: {e}", o.name))?;
            Ok(OutputTarget::Replay {
                directory,
                seconds: o.replay_seconds.clamp(5, 600),
            })
        }
        OutputSink::File { path } => {
            let format = o.file_format();
            Ok(OutputTarget::File {
                path: crate::core::ffmpeg::recording_file(&o.name, path, format.extension())?,
                split_sec: o.split_minutes.min(24 * 60) * 60,
                split_mb: o.split_mb,
                directory: crate::core::ffmpeg::recordings_folder(path),
                muxer_settings: format
                    .movflags()
                    .map(|f| format!("movflags={}", f.trim_start_matches('+')))
                    .unwrap_or_default(),
            })
        }
        OutputSink::VirtualCam => Err("the virtual camera isn't an encoder output".into()),
    }
}

/// Twitch's RTMP ingest only takes H.264: HEVC and AV1 need Twitch's
/// Enhanced Broadcasting, which OBS Next doesn't do. (Twitch connects,
/// then closes the connection as soon as video arrives.)
fn codec_refused(o: &Output, codec: &str) -> Option<String> {
    use crate::core::output::Service;
    if o.service == Service::Twitch && matches!(codec, "hevc" | "av1") {
        Some(format!(
            "{}: only H.264 works on Twitch — pick an H.264 encoder (HEVC/AV1 there need \
             Enhanced Broadcasting, not supported yet)",
            o.name
        ))
    } else {
        None
    }
}

impl ObsNextApp {
    /// An OBS encoder's codec ("h264", "hevc", "av1"…), from the last scan.
    fn obs_encoder_codec(&self, id: &str) -> Option<String> {
        let crate::core::plugin_host::ScanState::Done(report) = self.plugin_host.state() else {
            return None;
        };
        report
            .encoders
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.codec.clone())
    }

    /// OBS video encoders from the last plugin scan: (id, name), H.264 first.
    pub(super) fn obs_video_encoders(&self) -> Vec<(String, String)> {
        let crate::core::plugin_host::ScanState::Done(report) = self.plugin_host.state() else {
            return Vec::new();
        };
        let mut v: Vec<(String, String, String)> = report
            .encoders
            .iter()
            .filter(|e| e.video && !e.hidden)
            .map(|e| (e.id.clone(), e.name.clone(), e.codec.clone()))
            .collect();
        let rank = |codec: &str| match codec {
            "h264" => 0,
            "hevc" => 1,
            "av1" => 2,
            _ => 3,
        };
        v.sort_by(|a, b| {
            rank(&a.2)
                .cmp(&rank(&b.2))
                .then(a.1.to_lowercase().cmp(&b.1.to_lowercase()))
        });
        // Same name twice (two plugins registering one encoder): keep one.
        let mut seen = std::collections::HashSet::new();
        v.into_iter()
            .filter(|(_, name, _)| seen.insert(name.clone()))
            .map(|(id, name, _)| (id, name))
            .collect()
    }

    /// Start outputs that use OBS encoders. Results by output name; they
    /// go live when the plugin host says so (`poll_obs_outputs`).
    pub(super) fn start_obs_outputs(
        &mut self,
        kind: SessionKind,
        targets: &[Output],
    ) -> Vec<(String, Result<(), String>)> {
        let mut results = Vec::new();
        if targets.is_empty() {
            return results;
        }
        if self.obs_dir().is_none() {
            for o in targets {
                results.push((
                    o.name.clone(),
                    Err("OBS encoders need OBS Studio's plugins (Settings → Plugins)".into()),
                ));
            }
            return results;
        }
        if self.obs_pipeline.is_none() {
            let Some(bus) = self.engine.as_ref().map(|e| e.audio_bus()) else {
                for o in targets {
                    results.push((o.name.clone(), Err("GPU engine unavailable".into())));
                }
                return results;
            };
            self.obs_pipeline = Some(ObsPipeline::start(bus));
        }
        let v = crate::core::video::current();
        for o in targets {
            let Some(encoder) = o.encoder.obs_encoder() else {
                continue;
            };
            if let Some(e) = self
                .obs_encoder_codec(encoder)
                .and_then(|codec| codec_refused(o, &codec))
            {
                results.push((o.name.clone(), Err(e)));
                continue;
            }
            let tracks = o.tracks();
            if tracks.iter().any(|&t| t >= OBS_TRACKS) {
                results.push((
                    o.name.clone(),
                    Err(format!(
                        "{}: OBS encoders can carry audio tracks 1–5 only (untick track 6)",
                        o.name
                    )),
                ));
                continue;
            }
            let target = match target_of(o) {
                Ok(t) => t,
                Err(e) => {
                    results.push((o.name.clone(), Err(e)));
                    continue;
                }
            };
            if let Some(p) = self.obs_pipeline.as_ref() {
                p.ensure_tracks(&tracks);
            }
            // WebRTC (WHIP) carries Opus; the rest AAC.
            let audio_encoder = if matches!(target, OutputTarget::Whip { .. }) {
                "ffmpeg_opus"
            } else {
                "ffmpeg_aac"
            };
            static NEXT_ID: std::sync::atomic::AtomicU64 =
                std::sync::atomic::AtomicU64::new(1 << 58);
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let spec = OutputSpec {
                feed: PROGRAM_FEED,
                // Own output size, else Settings → Video's (even sizes).
                width: o
                    .encoder
                    .scale
                    .map_or(v.out_w, |(w, _)| w.clamp(16, 8192) & !1),
                height: o
                    .encoder
                    .scale
                    .map_or(v.out_h, |(_, h)| h.clamp(16, 8192) & !1),
                fps_num: v.fps_num,
                fps_den: v.fps_den,
                video_encoder: encoder.to_string(),
                // Settings → Output → Encoder settings…; unset ones keep
                // OBS's defaults.
                video_settings: o.encoder.obs_settings_for(encoder),
                audio_encoder: audio_encoder.to_string(),
                audio_settings: serde_json::json!({
                    "bitrate": o.encoder.audio_bitrate.clamp(32, 512),
                }),
                audio_tracks: tracks.iter().map(|&t| t as u8 + 1).collect(),
                reconnect: Some(if self.reconnect.enabled {
                    (
                        self.reconnect.max_tries,
                        self.reconnect.first_wait_s.clamp(1, 30),
                    )
                } else {
                    (0, 1)
                }),
                delay_sec: if kind == SessionKind::Stream {
                    self.stream_delay.effective()
                } else {
                    0
                },
                target,
            };
            plugin_runtime::start_output(id, spec);
            if let Some(p) = self.obs_pipeline.as_mut() {
                p.running.push((id, o.name.clone(), kind));
            }
            results.push((o.name.clone(), Ok(())));
        }
        if self
            .obs_pipeline
            .as_ref()
            .is_some_and(|p| p.running.is_empty())
        {
            if let Some(p) = self.obs_pipeline.take() {
                p.stop();
            }
        }
        results
    }

    /// Pause or resume recordings with OBS encoders.
    pub(super) fn pause_obs_outputs(&mut self, paused: bool) {
        if let Some(p) = &self.obs_pipeline {
            for (id, _, k) in &p.running {
                if *k == SessionKind::Record {
                    plugin_runtime::pause_output(*id, paused);
                }
            }
        }
    }

    /// Recordings with OBS encoders: continue in new files. How many.
    pub(super) fn split_obs_recordings(&mut self) -> usize {
        let ids: Vec<u64> = self.obs_pipeline.as_ref().map_or(Vec::new(), |p| {
            p.running
                .iter()
                .filter(|(_, _, k)| *k == SessionKind::Record)
                .map(|(id, _, _)| *id)
                .collect()
        });
        for id in &ids {
            plugin_runtime::split_output(*id);
        }
        ids.len()
    }

    /// Replay buffers with OBS encoders: save what they hold.
    pub(super) fn save_obs_replays(&mut self) -> bool {
        let ids: Vec<u64> = self.obs_pipeline.as_ref().map_or(Vec::new(), |p| {
            p.running
                .iter()
                .filter(|(_, _, k)| *k == SessionKind::Replay)
                .map(|(id, _, _)| *id)
                .collect()
        });
        for id in &ids {
            plugin_runtime::save_output(*id);
        }
        !ids.is_empty()
    }

    /// Stop the OBS-encoder outputs of `kind` (they report back when done).
    pub(super) fn stop_obs_outputs(&mut self, kind: SessionKind) {
        if let Some(p) = &self.obs_pipeline {
            for (id, _, k) in &p.running {
                if *k == kind {
                    plugin_runtime::stop_output(*id);
                }
            }
        }
    }

    /// Any OBS-encoder output of `kind` running.
    pub(super) fn obs_outputs_running(&self, kind: SessionKind) -> bool {
        self.obs_pipeline
            .as_ref()
            .is_some_and(|p| p.running.iter().any(|(_, _, k)| *k == kind))
    }

    /// The Program feed to copy into, while OBS-encoder outputs run.
    pub(super) fn program_feed(&self) -> Option<Arc<crate::core::capture::SharedTextures>> {
        self.obs_pipeline
            .as_ref()
            .and_then(|_| plugin_runtime::feed_texture(PROGRAM_FEED))
    }

    /// State changes from the plugin host: live, reconnecting, ended.
    pub(super) fn poll_obs_outputs(&mut self) {
        let events = plugin_runtime::take_output_events();
        if events.is_empty() {
            return;
        }
        for (id, state) in events {
            let Some(p) = self.obs_pipeline.as_mut() else {
                break;
            };
            let Some(pos) = p.running.iter().position(|(i, _, _)| *i == id) else {
                continue;
            };
            let (_, name, kind) = p.running[pos].clone();
            let ended = matches!(state, OutputState::Stopped { .. });
            if ended {
                p.running.remove(pos);
            }
            let mut message = None;
            if let Some(o) = self.outputs.iter_mut().find(|o| o.name == name) {
                match state {
                    OutputState::Live => o.status = OutputStatus::Live,
                    OutputState::Reconnecting => o.status = OutputStatus::Connecting,
                    OutputState::Stopped { error: None } => {
                        o.stop();
                        // MP4 copies of what it wrote (files it named too,
                        // when splitting).
                        if o.remux_mp4
                            && kind == SessionKind::Record
                            && o.file_format() == crate::core::output::RecFormat::Mkv
                        {
                            if let crate::core::output::OutputSink::File { path } = &o.sink {
                                let folder = crate::core::ffmpeg::recordings_folder(path);
                                let since = self.record_since;
                                std::thread::spawn(move || {
                                    crate::core::ffmpeg::remux_new_recordings(&folder, since)
                                });
                            }
                        }
                    }
                    OutputState::Stopped { error: Some(e) } => {
                        o.stop();
                        o.status = OutputStatus::Error(e.clone());
                        message = Some(format!("{name} stopped: {e}"));
                    }
                    OutputState::Saved => {
                        let folder = match &o.sink {
                            crate::core::output::OutputSink::File { path } => {
                                crate::core::ffmpeg::recordings_folder(path)
                            }
                            _ => String::new(),
                        };
                        message = Some(format!("Replay saved to {folder}"));
                        self.last_replay = Some(folder);
                        self.replays_saved += 1;
                    }
                }
            }
            if let Some(m) = message {
                self.notify(m);
            }
            // Nothing left of this kind: the session is over.
            if ended && !self.obs_outputs_running(kind) {
                let ffmpeg = self
                    .engine
                    .as_ref()
                    .is_some_and(|e| e.encoders().is_running(kind));
                if !ffmpeg {
                    self.set_session_started(kind, None);
                }
            }
        }
        if self
            .obs_pipeline
            .as_ref()
            .is_some_and(|p| p.running.is_empty())
        {
            if let Some(p) = self.obs_pipeline.take() {
                p.stop();
            }
        }
    }
}
