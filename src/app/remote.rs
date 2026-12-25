//! Remote control: obs-websocket v5 requests and events, mapped onto OBS
//! Next's scenes, sources, mixer and outputs. Runs on the UI thread, which
//! owns that state; the server threads only move messages.

use crate::ui::widgets::Named;
use super::*;
use crate::core::audio::{db_to_lin, lin_to_db};
use crate::core::capture::CaptureKind;
use crate::core::websocket::{self, status, sub, Pending, Reply, Server, ServerConfig};
use serde_json::{json, Value};

/// Remote control settings (persisted).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct RemoteSettings {
    pub enabled: bool,
    pub port: u16,
    /// Empty = no authentication (not recommended).
    pub password: String,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: websocket::DEFAULT_PORT,
            password: websocket::random_token().chars().take(16).collect(),
        }
    }
}

/// Server state owned by the app.
#[derive(Default)]
pub(crate) struct Remote {
    /// Screenshots of what isn't on screen, waiting for its pictures:
    /// answered from `remote_shots` once they're there.
    shots: Vec<ShotJob>,
    pub settings: RemoteSettings,
    server: Option<Server>,
    pub error: Option<String>,
    last: Option<Snapshot>,
    /// Settings the server was (re)started with, to restart on change.
    running_with: Option<RemoteSettings>,
    pub show_password: bool,
}

impl Remote {
    pub fn listening_port(&self) -> Option<u16> {
        self.server.as_ref().map(|s| s.port())
    }
    pub fn clients(&self) -> usize {
        self.server.as_ref().map(|s| s.client_count()).unwrap_or(0)
    }
}

/// What remote clients get events about; compared every frame.
#[derive(Clone, PartialEq)]
struct Snapshot {
    scenes: Vec<String>,
    program: Option<String>,
    preview: Option<String>,
    studio: bool,
    streaming: bool,
    /// Stopped, but a delayed stream is still playing out.
    stream_stopping: bool,
    recording: bool,
    record_paused: bool,
    replay: bool,
    /// Replays saved so far (a change = `ReplayBufferSaved`).
    replays_saved: u64,
    audio: Vec<(String, bool, f32)>,
    /// (scene, item id, enabled, locked)
    items: Vec<(String, u64, bool, bool)>,
}

const REQUESTS: &[&str] = &[
    "GetVersion",
    "GetStats",
    "GetVideoSettings",
    "BroadcastCustomEvent",
    "GetHotkeyList",
    "GetProfileList",
    "GetSceneCollectionList",
    "SetCurrentProfile",
    "SetCurrentSceneCollection",
    "GetSceneList",
    "GetCurrentProgramScene",
    "SetCurrentProgramScene",
    "GetCurrentPreviewScene",
    "SetCurrentPreviewScene",
    "GetStudioModeEnabled",
    "SetStudioModeEnabled",
    "TriggerStudioModeTransition",
    "SaveSourceScreenshot",
    "GetSourceScreenshot",
    "GetSceneItemList",
    "GetSceneItemId",
    "GetSceneItemEnabled",
    "SetSceneItemEnabled",
    "GetSceneItemLocked",
    "SetSceneItemLocked",
    "GetSceneItemBlendMode",
    "SetSceneItemBlendMode",
    "GetInputList",
    "GetInputMute",
    "SetInputMute",
    "ToggleInputMute",
    "GetInputVolume",
    "SetInputVolume",
    "GetInputAudioTracks",
    "SetInputAudioTracks",
    "GetInputAudioBalance",
    "SetInputAudioBalance",
    "GetInputAudioSyncOffset",
    "SetInputAudioSyncOffset",
    "GetInputAudioMonitorType",
    "SetInputAudioMonitorType",
    "GetSourceActive",
    "GetSceneItemTransform",
    "SetSceneItemTransform",
    "GetSourceFilterList",
    "SetSourceFilterEnabled",
    "GetInputSettings",
    "SetInputSettings",
    "TriggerMediaInputAction",
    "GetMediaInputStatus",
    "SetMediaInputCursor",
    "OffsetMediaInputCursor",
    "GetVirtualCamStatus",
    "StartVirtualCam",
    "StopVirtualCam",
    "ToggleVirtualCam",
    "GetStreamStatus",
    "StartStream",
    "StopStream",
    "ToggleStream",
    "GetRecordStatus",
    "StartRecord",
    "StopRecord",
    "ToggleRecord",
    "PauseRecord",
    "ResumeRecord",
    "ToggleRecordPause",
    "SplitRecordFile",
    "GetReplayBufferStatus",
    "StartReplayBuffer",
    "StopReplayBuffer",
    "ToggleReplayBuffer",
    "SaveReplayBuffer",
    "GetLastReplayBufferReplay",
];

fn input_kind(kind: &CaptureKind) -> String {
    match kind {
        CaptureKind::Display { .. } => "monitor_capture".into(),
        CaptureKind::Window { .. } => "window_capture".into(),
        CaptureKind::Camera { .. } => "dshow_input".into(),
        CaptureKind::Browser { .. } => "browser_source".into(),
        CaptureKind::Image { .. } => "image_source".into(),
        CaptureKind::Obs { type_id } => type_id.clone(),
        CaptureKind::Scene { .. } => "scene".into(),
        CaptureKind::Group { .. } => "group".into(),
        CaptureKind::InputOverlay { .. } => "obs_next_input_overlay".into(),
        CaptureKind::Chat { .. } => "obs_next_chat".into(),
        CaptureKind::Widget { config } => match config.kind {
            crate::core::chat_overlay::widgets::WidgetKind::Alerts => "obs_next_alerts".into(),
            crate::core::chat_overlay::widgets::WidgetKind::Goal => "obs_next_goal".into(),
            crate::core::chat_overlay::widgets::WidgetKind::Ticker => "obs_next_ticker".into(),
            crate::core::chat_overlay::widgets::WidgetKind::Timer => "obs_next_timer".into(),
            crate::core::chat_overlay::widgets::WidgetKind::NowPlaying => "obs_next_now_playing".into(),
        },
    }
}

fn timecode(d: Duration) -> String {
    let ms = d.as_millis() as u64;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// Scenes are identified by name; this stands in for OBS's scene UUIDs.
fn scene_uuid(name: &str) -> String {
    format!("obsnext-scene-{name}")
}

/// A screenshot waiting for its solo canvas (see `Remote::shots`).
struct ShotJob {
    pending: Pending,
    key: String,
    since: std::time::Instant,
}

/// What a screenshot is of.
enum ShotOf {
    Canvas(Canvas),
    Solo(super::Solo),
}

/// Screenshot image formats (OBS takes Qt's; these are the ones clients use).
#[derive(Clone, Copy, PartialEq, Debug)]
enum ShotFormat {
    Png,
    Jpeg,
}

impl ShotFormat {
    fn mime(self) -> &'static str {
        match self {
            ShotFormat::Png => "image/png",
            ShotFormat::Jpeg => "image/jpeg",
        }
    }
}

/// `imageFormat` (required, like OBS); for a file, its extension is used
/// when the format is left out.
fn shot_format(d: &Value, path: Option<&str>) -> Result<ShotFormat, Reply> {
    let from_path = path
        .and_then(|p| std::path::Path::new(p).extension())
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    let Some(f) = str_field(d, "imageFormat")
        .map(|f| f.to_ascii_lowercase())
        .or(from_path)
    else {
        return Err(Reply::err(status::MISSING_REQUEST_FIELD, "Missing imageFormat"));
    };
    match f.as_str() {
        "png" => Ok(ShotFormat::Png),
        "jpg" | "jpeg" => Ok(ShotFormat::Jpeg),
        _ => Err(Reply::err(
            status::INVALID_REQUEST_FIELD_TYPE,
            "Unsupported imageFormat (png or jpg)",
        )),
    }
}

/// The size to scale a `w` x `h` screenshot to: OBS's rules (one side
/// given: the other follows; both: fit inside, keeping the aspect).
fn shot_size(w: u32, h: u32, want_w: Option<u32>, want_h: Option<u32>) -> (u32, u32) {
    let (fw, fh) = (w.max(1) as f64, h.max(1) as f64);
    let s = match (want_w, want_h) {
        (Some(a), Some(b)) => (a as f64 / fw).min(b as f64 / fh),
        (Some(a), None) => a as f64 / fw,
        (None, Some(b)) => b as f64 / fh,
        (None, None) => return (w, h),
    };
    (((fw * s).round() as u32).max(1), ((fh * s).round() as u32).max(1))
}

fn str_field<'a>(d: &'a Value, key: &str) -> Option<&'a str> {
    d.get(key).and_then(|v| v.as_str())
}

impl ObsNextApp {
    /// What the screenshot is of: Program or Preview (Studio Mode) when
    /// the source is the scene there (or none is named); else that scene,
    /// group or source drawn on its own.
    fn shot_target(&self, d: &Value) -> Result<ShotOf, Reply> {
        let name = str_field(d, "sourceName")
            .map(str::to_string)
            .or_else(|| {
                str_field(d, "sourceUuid")
                    .map(|u| u.strip_prefix("obsnext-scene-").unwrap_or(u).to_string())
            })
            .unwrap_or_default();
        let scene = |i: Option<usize>| {
            i.and_then(|i| self.compositor.scenes.get(i))
                .map(|s| s.name.clone())
        };
        let program = scene(self.compositor.program_scene).unwrap_or_default();
        if name.is_empty() || name == program {
            return Ok(ShotOf::Canvas(Canvas::Program));
        }
        if self.studio_mode && scene(self.preview_scene).as_deref() == Some(name.as_str()) {
            return Ok(ShotOf::Canvas(Canvas::Preview));
        }
        if self.compositor.scenes.iter().any(|s| s.name == name) {
            return Ok(ShotOf::Solo(super::Solo::Scene(name)));
        }
        if self.compositor.groups.iter().any(|g| g.name == name) {
            return Ok(ShotOf::Solo(super::Solo::Group(name)));
        }
        // A source (the item with a picture, if it's in several scenes).
        let mut found = self.sources_iter().filter(|s| s.name == name && !s.is_container());
        let first = found.next().ok_or_else(|| {
            Reply::err(status::RESOURCE_NOT_FOUND, "No source with that name")
        })?;
        let with_picture = std::iter::once(first)
            .chain(found)
            .find(|s| s.latest_pixels.is_some())
            .unwrap_or(first);
        Ok(ShotOf::Solo(super::Solo::Source(with_picture.id)))
    }

    /// A screenshot of `canvas`, scaled as asked (`imageWidth` /
    /// `imageHeight`, 8-4096) and encoded (`imageCompressionQuality` for
    /// JPEG: 0-100, -1 = default).
    fn shot_bytes(
        &self,
        target: crate::core::engine::ShotTarget,
        d: &Value,
        format: ShotFormat,
    ) -> Result<Vec<u8>, Reply> {
        let dim = |k: &str| -> Result<Option<u32>, Reply> {
            match d.get(k).filter(|v| !v.is_null()) {
                None => Ok(None),
                Some(v) => match v.as_u64() {
                    Some(n @ 8..=4096) => Ok(Some(n as u32)),
                    _ => Err(Reply::err(
                        status::INVALID_REQUEST_FIELD_TYPE,
                        format!("{k} must be 8-4096"),
                    )),
                },
            }
        };
        let (want_w, want_h) = (dim("imageWidth")?, dim("imageHeight")?);
        let quality = match d.get("imageCompressionQuality").and_then(|v| v.as_i64()) {
            None | Some(-1) => 90,
            Some(q @ 0..=100) => q as u8,
            Some(_) => {
                return Err(Reply::err(
                    status::INVALID_REQUEST_FIELD_TYPE,
                    "imageCompressionQuality must be -1-100",
                ))
            }
        };
        let Some(engine) = &self.engine else {
            return Err(Reply::err(status::GENERIC_ERROR, "No renderer"));
        };
        // The renderer writes a PNG; read it back, then scale / convert.
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let tmp = std::env::temp_dir().join(format!(
            "obs-next-shot-{}-{}.png",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let shot = engine
            .screenshot_wait_of(target, tmp.clone(), Duration::from_secs(3))
            .and_then(|p| std::fs::read(&p).map_err(|e| e.to_string()));
        let _ = std::fs::remove_file(&tmp);
        let png = shot.map_err(|why| Reply::err(status::REQUEST_PROCESSING_FAILED, why))?;
        if format == ShotFormat::Png && want_w.is_none() && want_h.is_none() {
            return Ok(png);
        }
        let fail =
            |e: image::ImageError| Reply::err(status::REQUEST_PROCESSING_FAILED, e.to_string());
        let mut img =
            image::load_from_memory_with_format(&png, image::ImageFormat::Png).map_err(fail)?;
        let (w, h) = shot_size(img.width(), img.height(), want_w, want_h);
        if (w, h) != (img.width(), img.height()) {
            img = img.resize_exact(w, h, image::imageops::FilterType::Triangle);
        }
        let mut out = std::io::Cursor::new(Vec::new());
        match format {
            ShotFormat::Png => img.write_to(&mut out, image::ImageFormat::Png).map_err(fail)?,
            ShotFormat::Jpeg => {
                let rgb = img.to_rgb8();
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
                    .encode_image(&rgb)
                    .map_err(fail)?;
            }
        }
        Ok(out.into_inner())
    }

    /// Start/stop the server as settings change, answer requests, send events.
    pub(super) fn remote_tick(&mut self, ctx: &Context) {
        let want = self
            .remote
            .settings
            .enabled
            .then(|| self.remote.settings.clone());
        // Don't restart on every keystroke while the port/password is edited.
        let editing = ctx.memory(|m| m.focused().is_some());
        let restart = want != self.remote.running_with
            && !(editing && want.is_some() && self.remote.running_with.is_some());
        if restart {
            self.remote.server = None; // stop (and disconnect) first
            self.remote.last = None;
            self.remote.error = None;
            if let Some(s) = &want {
                let ctx = ctx.clone();
                let config = ServerConfig {
                    port: s.port,
                    password: s.password.clone(),
                };
                match Server::start(config, move || ctx.request_repaint()) {
                    Ok(server) => self.remote.server = Some(server),
                    Err(e) => self.remote.error = Some(e),
                }
            }
            self.remote.running_with = want;
        }
        let Some(server) = &self.remote.server else {
            return;
        };
        let requests = server.take_requests();
        for pending in requests {
            // Something off screen: drawn on its own once it has pictures.
            if matches!(
                pending.request_type.as_str(),
                "GetSourceScreenshot" | "SaveSourceScreenshot"
            ) {
                match self.start_solo_shot(&pending.request_type, &pending.data) {
                    Ok(Some(key)) => {
                        self.remote.shots.push(ShotJob {
                            pending,
                            key,
                            since: std::time::Instant::now(),
                        });
                        continue;
                    }
                    Ok(None) => {}
                    Err(r) => {
                        pending.answer(r);
                        continue;
                    }
                }
            }
            let reply = self.handle_remote(&pending.request_type, &pending.data);
            if pending.request_type == "BroadcastCustomEvent" && reply.code == status::SUCCESS {
                if let Some(server) = &self.remote.server {
                    let data = pending
                        .data
                        .get("eventData")
                        .cloned()
                        .unwrap_or(Value::Null);
                    server.emit(sub::GENERAL, "CustomEvent", data);
                }
            }
            pending.answer(reply);
        }
        self.remote_shots(ctx);
        self.remote_events();
    }

    /// A screenshot request for something that isn't on Program / Preview:
    /// give it a canvas of its own and return its key (answered later by
    /// `remote_shots`). `None`: a main canvas (answered right away).
    fn start_solo_shot(&mut self, request: &str, d: &Value) -> Result<Option<String>, Reply> {
        let path = (request == "SaveSourceScreenshot")
            .then(|| str_field(d, "imageFilePath"))
            .flatten();
        if request == "SaveSourceScreenshot" && path.is_none() {
            return Err(Reply::err(status::MISSING_REQUEST_FIELD, "Missing imageFilePath"));
        }
        shot_format(d, path)?;
        match self.shot_target(d)? {
            ShotOf::Canvas(_) => Ok(None),
            ShotOf::Solo(what) => {
                static K: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let key = format!(
                    "solo:{}",
                    K.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                );
                self.solo.push((key.clone(), what));
                Ok(Some(key))
            }
        }
    }

    /// Answer the solo screenshots whose pictures are there (or that
    /// waited too long), and let their canvases go.
    fn remote_shots(&mut self, ctx: &egui::Context) {
        if self.remote.shots.is_empty() {
            return;
        }
        for job in std::mem::take(&mut self.remote.shots) {
            let what = self
                .solo
                .iter()
                .find(|(k, _)| *k == job.key)
                .map(|(_, w)| w.clone());
            let ready = what.as_ref().is_some_and(|w| self.solo_ready(w));
            let late = job.since.elapsed() > Duration::from_millis(2500);
            if !ready && !late {
                self.remote.shots.push(job);
                continue;
            }
            // Scenes / groups: what's there once waited long enough (a
            // source in them may never show a picture, e.g. audio only).
            let anyway = late && matches!(what, Some(super::Solo::Scene(_) | super::Solo::Group(_)));
            let reply = if ready || anyway {
                self.publish_plan();
                let target = crate::core::engine::ShotTarget::Extra(job.key.clone());
                self.finish_shot(&job.pending.request_type, &job.pending.data, target)
            } else {
                Reply::err(
                    status::REQUEST_PROCESSING_FAILED,
                    "The source has no picture yet",
                )
            };
            self.solo.retain(|(k, _)| *k != job.key);
            job.pending.answer(reply);
        }
        // Keep checking (the UI may be idle otherwise).
        if !self.remote.shots.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(15));
        }
    }

    /// Take the screenshot and answer: the file written (Save…) or the
    /// image in the reply (Get…).
    fn finish_shot(
        &mut self,
        request: &str,
        d: &Value,
        target: crate::core::engine::ShotTarget,
    ) -> Reply {
        let path = str_field(d, "imageFilePath").map(str::to_string);
        let format = match shot_format(d, path.as_deref()) {
            Ok(f) => f,
            Err(r) => return r,
        };
        let bytes = match self.shot_bytes(target, d, format) {
            Ok(b) => b,
            Err(r) => return r,
        };
        if request == "SaveSourceScreenshot" {
            let Some(path) = path else {
                return Reply::err(status::MISSING_REQUEST_FIELD, "Missing imageFilePath");
            };
            // Written before the reply, like OBS (clients open the file
            // right away).
            return match std::fs::write(&path, bytes) {
                Ok(()) => Reply::done(),
                Err(e) => Reply::err(status::REQUEST_PROCESSING_FAILED, e.to_string()),
            };
        }
        Reply::ok(json!({
            "imageData": format!("data:{};base64,{}", format.mime(), websocket::base64(&bytes)),
        }))
    }

    fn remote_snapshot(&self) -> Snapshot {
        let name = |i: Option<usize>| {
            i.and_then(|i| self.compositor.scenes.get(i))
                .map(|s| s.name.clone())
        };
        Snapshot {
            scenes: self
                .compositor
                .scenes
                .iter()
                .map(|s| s.name.clone())
                .collect(),
            program: name(self.compositor.program_scene),
            preview: if self.studio_mode {
                name(self.preview_scene)
            } else {
                None
            },
            studio: self.studio_mode,
            streaming: self.is_streaming(),
            stream_stopping: !self.is_streaming()
                && (crate::core::stream_delay::any_running()
                    || self.obs_outputs_running(SessionKind::Stream)),
            recording: self.record_started.is_some(),
            record_paused: self.is_record_paused(),
            replay: self.replay_started.is_some(),
            replays_saved: self.replays_saved,
            audio: self
                .mixer
                .sources
                .iter()
                .map(|a| {
                    (
                        a.name.clone(),
                        a.muted,
                        (a.volume * 1000.0).round() / 1000.0,
                    )
                })
                .collect(),
            items: self
                .compositor
                .scenes
                .iter()
                .flat_map(|s| {
                    s.items
                        .iter()
                        .map(|it| (s.name.clone(), it.source.id, it.visible, it.locked))
                })
                .collect(),
        }
    }

    /// Compare with the last frame and tell clients what changed (whatever
    /// changed it: the UI, a hotkey or another remote client).
    fn remote_events(&mut self) {
        // A split's new file: FFmpeg creates it a moment after the split.
        if let Some(at) = self.record_split_at {
            let new_file = self
                .newest_recording()
                .filter(|(created, _)| *created >= at)
                .map(|(_, path)| path);
            let waited = at.elapsed().unwrap_or_default() > Duration::from_secs(10);
            if new_file.is_some() || waited || self.record_started.is_none() {
                self.record_split_at = None;
            }
            if let (Some(path), Some(server)) = (new_file, &self.remote.server) {
                server.emit(
                    sub::OUTPUTS,
                    "RecordFileChanged",
                    json!({ "newOutputPath": path }),
                );
            }
        }
        let Some(server) = &self.remote.server else {
            return;
        };
        let now = self.remote_snapshot();
        let Some(prev) = self.remote.last.replace(now.clone()) else {
            return;
        };
        if prev == now || server.client_count() == 0 {
            return;
        }
        if prev.scenes != now.scenes {
            server.emit(
                sub::SCENES,
                "SceneListChanged",
                json!({ "scenes": self.scene_list_json() }),
            );
        }
        if prev.program != now.program {
            if let Some(name) = &now.program {
                server.emit(
                    sub::SCENES,
                    "CurrentProgramSceneChanged",
                    json!({ "sceneName": name, "sceneUuid": scene_uuid(name) }),
                );
            }
        }
        if prev.preview != now.preview {
            if let Some(name) = &now.preview {
                server.emit(
                    sub::SCENES,
                    "CurrentPreviewSceneChanged",
                    json!({ "sceneName": name, "sceneUuid": scene_uuid(name) }),
                );
            }
        }
        if prev.studio != now.studio {
            server.emit(
                sub::UI,
                "StudioModeStateChanged",
                json!({ "studioModeEnabled": now.studio }),
            );
        }
        let output_state = |on: bool| {
            if on {
                "OBS_WEBSOCKET_OUTPUT_STARTED"
            } else {
                "OBS_WEBSOCKET_OUTPUT_STOPPED"
            }
        };
        // A delayed stream: STOPPING when stopped, STOPPED once the delay
        // has played out (like OBS).
        let stream_event = if prev.streaming != now.streaming {
            Some(if now.streaming {
                (true, "OBS_WEBSOCKET_OUTPUT_STARTED")
            } else if now.stream_stopping {
                (true, "OBS_WEBSOCKET_OUTPUT_STOPPING")
            } else {
                (false, "OBS_WEBSOCKET_OUTPUT_STOPPED")
            })
        } else if prev.stream_stopping && !now.stream_stopping && !now.streaming {
            Some((false, "OBS_WEBSOCKET_OUTPUT_STOPPED"))
        } else {
            None
        };
        if let Some((active, state)) = stream_event {
            server.emit(
                sub::OUTPUTS,
                "StreamStateChanged",
                json!({ "outputActive": active, "outputState": state }),
            );
        }
        if prev.recording != now.recording {
            let mut data = json!({ "outputActive": now.recording, "outputState": output_state(now.recording) });
            if !now.recording {
                data["outputPath"] = json!(self.recorded_file());
            }
            server.emit(sub::OUTPUTS, "RecordStateChanged", data);
        }
        if now.recording && prev.recording && prev.record_paused != now.record_paused {
            let state = if now.record_paused {
                "OBS_WEBSOCKET_OUTPUT_PAUSED"
            } else {
                "OBS_WEBSOCKET_OUTPUT_RESUMED"
            };
            server.emit(
                sub::OUTPUTS,
                "RecordStateChanged",
                json!({ "outputActive": true, "outputState": state }),
            );
        }
        if prev.replay != now.replay {
            server.emit(
                sub::OUTPUTS,
                "ReplayBufferStateChanged",
                json!({ "outputActive": now.replay, "outputState": output_state(now.replay) }),
            );
        }
        if prev.replays_saved != now.replays_saved {
            server.emit(
                sub::OUTPUTS,
                "ReplayBufferSaved",
                json!({ "savedReplayPath": self.last_replay.clone().unwrap_or_default() }),
            );
        }
        for (name, muted, volume) in &now.audio {
            let Some((_, pm, pv)) = prev.audio.iter().find(|(n, ..)| n == name) else {
                continue;
            };
            if pm != muted {
                server.emit(
                    sub::INPUTS,
                    "InputMuteStateChanged",
                    json!({ "inputName": name, "inputMuted": muted }),
                );
            }
            if pv != volume {
                server.emit(
                    sub::INPUTS,
                    "InputVolumeChanged",
                    json!({ "inputName": name, "inputVolumeMul": volume, "inputVolumeDb": lin_to_db(*volume) }),
                );
            }
        }
        for (scene, id, enabled, locked) in &now.items {
            let Some((_, _, pe, pl)) = prev.items.iter().find(|(s, i, ..)| s == scene && i == id)
            else {
                continue;
            };
            if pe != enabled {
                server.emit(
                    sub::SCENE_ITEMS,
                    "SceneItemEnableStateChanged",
                    json!({ "sceneName": scene, "sceneUuid": scene_uuid(scene), "sceneItemId": id, "sceneItemEnabled": enabled }),
                );
            }
            if pl != locked {
                server.emit(
                    sub::SCENE_ITEMS,
                    "SceneItemLockStateChanged",
                    json!({ "sceneName": scene, "sceneUuid": scene_uuid(scene), "sceneItemId": id, "sceneItemLocked": locked }),
                );
            }
        }
    }

    /// obs-websocket order: last scene first, `sceneIndex` counted from the bottom.
    fn scene_list_json(&self) -> Vec<Value> {
        let n = self.compositor.scenes.len();
        self.compositor
            .scenes
            .iter()
            .enumerate()
            .rev()
            .map(|(i, s)| json!({ "sceneName": s.name, "sceneUuid": scene_uuid(&s.name), "sceneIndex": n - 1 - i }))
            .collect()
    }

    /// The file the recording that just stopped wrote (obs-websocket's
    /// `outputPath` is the file, not the folder): the most recently created
    /// recording in the Recording output's folder. The folder if there's none.
    fn recorded_file(&self) -> String {
        self.newest_recording()
            .map_or_else(|| self.recording_folder(), |(_, path)| path)
    }

    /// The most recently created recording in the Recording folder, and
    /// when it was created.
    fn newest_recording(&self) -> Option<(std::time::SystemTime, String)> {
        let folder = self.recording_folder();
        const MEDIA: [&str; 6] = ["mkv", "mp4", "mov", "flv", "ts", "m3u8"];
        std::fs::read_dir(&folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                e.path()
                    .extension()
                    .and_then(|x| x.to_str())
                    .is_some_and(|x| MEDIA.contains(&x.to_ascii_lowercase().as_str()))
            })
            // Created, not modified: after a split the old file is still
            // being finished (written) while the new one is the current.
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                Some((m.created().or_else(|_| m.modified()).ok()?, e.path()))
            })
            .max_by_key(|(t, _)| *t)
            .map(|(t, p)| (t, p.to_string_lossy().into_owned()))
    }

    /// Bytes written by the outputs of `kind`: built-in (FFmpeg) and OBS
    /// encoders (plugin host).
    fn output_bytes(&self, kind: SessionKind) -> u64 {
        let builtin = self
            .engine
            .as_ref()
            .map_or(0, |e| e.encoders().output_bytes(kind));
        let obs = self
            .obs_pipeline
            .as_ref()
            .map_or(0, |p| p.output_bytes(kind));
        builtin + obs
    }

    fn recording_folder(&self) -> String {
        self.outputs
            .iter()
            .find_map(|o| match &o.sink {
                OutputSink::File { path }
                    if o.service == crate::core::output::Service::Recording =>
                {
                    Some(path.clone())
                }
                _ => None,
            })
            .unwrap_or_default()
    }

    fn find_scene(&self, d: &Value) -> Result<usize, Reply> {
        let name = str_field(d, "sceneName");
        let uuid = str_field(d, "sceneUuid");
        if name.is_none() && uuid.is_none() {
            return Err(Reply::err(
                status::MISSING_REQUEST_FIELD,
                "Missing sceneName or sceneUuid",
            ));
        }
        self.compositor
            .scenes
            .iter()
            .position(|s| {
                Some(s.name.as_str()) == name || uuid == Some(scene_uuid(&s.name).as_str())
            })
            .ok_or_else(|| Reply::err(status::RESOURCE_NOT_FOUND, "No scene with that name"))
    }

    fn find_item(&self, d: &Value) -> Result<(usize, usize), Reply> {
        let scene = self.find_scene(d)?;
        let id = d
            .get("sceneItemId")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| Reply::err(status::MISSING_REQUEST_FIELD, "Missing sceneItemId"))?;
        self.compositor.scenes[scene]
            .items
            .iter()
            .position(|it| it.source.id == id)
            .map(|i| (scene, i))
            .ok_or_else(|| Reply::err(status::RESOURCE_NOT_FOUND, "No scene item with that id"))
    }

    fn sources_iter(&self) -> impl Iterator<Item = &crate::core::capture::CaptureSource> {
        self.compositor
            .scenes
            .iter()
            .chain(self.compositor.groups.iter())
            .flat_map(|s| s.items.iter().map(|it| &it.source))
    }

    fn find_source_by_name(
        &self,
        d: &Value,
    ) -> Result<&crate::core::capture::CaptureSource, Reply> {
        let name = str_field(d, "sourceName")
            .ok_or_else(|| Reply::err(status::MISSING_REQUEST_FIELD, "Missing sourceName"))?;
        self.sources_iter()
            .find(|s| s.name == name)
            .ok_or_else(|| Reply::err(status::RESOURCE_NOT_FOUND, "No source with that name"))
    }

    fn find_source_by_name_mut(
        &mut self,
        d: &Value,
    ) -> Result<&mut crate::core::capture::CaptureSource, Reply> {
        let name = str_field(d, "sourceName")
            .ok_or_else(|| Reply::err(status::MISSING_REQUEST_FIELD, "Missing sourceName"))?
            .to_string();
        self.compositor
            .scenes
            .iter_mut()
            .chain(self.compositor.groups.iter_mut())
            .flat_map(|s| s.items.iter_mut().map(|it| &mut it.source))
            .find(|s| s.name == name)
            .ok_or_else(|| Reply::err(status::RESOURCE_NOT_FOUND, "No source with that name"))
    }

    fn find_input(&self, d: &Value) -> Result<&crate::core::capture::CaptureSource, Reply> {
        let name = str_field(d, "inputName")
            .ok_or_else(|| Reply::err(status::MISSING_REQUEST_FIELD, "Missing inputName"))?;
        self.sources_iter()
            .find(|s| s.name == name)
            .ok_or_else(|| Reply::err(status::RESOURCE_NOT_FOUND, "No input with that name"))
    }

    fn find_input_mut(
        &mut self,
        d: &Value,
    ) -> Result<&mut crate::core::capture::CaptureSource, Reply> {
        let name = str_field(d, "inputName")
            .ok_or_else(|| Reply::err(status::MISSING_REQUEST_FIELD, "Missing inputName"))?
            .to_string();
        self.compositor
            .scenes
            .iter_mut()
            .chain(self.compositor.groups.iter_mut())
            .flat_map(|s| s.items.iter_mut().map(|it| &mut it.source))
            .find(|s| s.name == name)
            .ok_or_else(|| Reply::err(status::RESOURCE_NOT_FOUND, "No input with that name"))
    }

    fn find_audio(&self, d: &Value) -> Result<usize, Reply> {
        let name = str_field(d, "inputName")
            .ok_or_else(|| Reply::err(status::MISSING_REQUEST_FIELD, "Missing inputName"))?;
        if let Some(i) = self.mixer.sources.iter().position(|a| a.name == name) {
            return Ok(i);
        }
        let is_input = self
            .compositor
            .scenes
            .iter()
            .any(|s| s.items.iter().any(|it| it.source.name == name));
        Err(if is_input {
            Reply::err(status::INVALID_RESOURCE_STATE, "That input has no audio")
        } else {
            Reply::err(status::RESOURCE_NOT_FOUND, "No input with that name")
        })
    }

    pub(super) fn handle_remote(&mut self, request: &str, d: &Value) -> Reply {
        let flag = |key: &str| -> Result<bool, Reply> {
            match d.get(key) {
                Some(Value::Bool(b)) => Ok(*b),
                Some(_) => Err(Reply::err(
                    status::INVALID_REQUEST_FIELD_TYPE,
                    format!("{key} must be a boolean"),
                )),
                None => Err(Reply::err(
                    status::MISSING_REQUEST_FIELD,
                    format!("Missing {key}"),
                )),
            }
        };
        macro_rules! tryr {
            ($e:expr) => {
                match $e {
                    Ok(v) => v,
                    Err(r) => return r,
                }
            };
        }
        let stream_time = self.stream_started.map(|t| t.elapsed()).unwrap_or_default();
        let record_time = self.record_elapsed().unwrap_or_default();
        let fps = crate::core::video::fps();

        match request {
            // ---- General ----
            "GetVersion" => Reply::ok(json!({
                "obsVersion": format!("OBS Next {}", env!("CARGO_PKG_VERSION")),
                "obsWebSocketVersion": websocket::PROTOCOL_VERSION,
                "rpcVersion": 1,
                "availableRequests": REQUESTS,
                "supportedImageFormats": [],
                "platform": std::env::consts::OS,
                "platformDescription": "OBS Next",
            })),
            "GetVideoSettings" => {
                let v = crate::core::video::current();
                Reply::ok(json!({
                    "fpsNumerator": v.fps_num,
                    "fpsDenominator": v.fps_den,
                    "baseWidth": v.base_w,
                    "baseHeight": v.base_h,
                    "outputWidth": v.out_w,
                    "outputHeight": v.out_h,
                }))
            }
            "GetStats" => {
                // The Stats panel's numbers (they used to be zeros here).
                self.cpu.update();
                let render = self
                    .engine
                    .as_ref()
                    .map(|e| e.render_stats())
                    .unwrap_or_default();
                let sent: u64 = self.engine.as_ref().map_or(0, |e| {
                    let enc = e.encoders();
                    enc.frame_counts(SessionKind::Stream).0
                        + enc.frame_counts(SessionKind::Record).0
                });
                // OBS-encoder outputs aren't counted by ours: their time × fps.
                let total = if sent > 0 {
                    sent
                } else {
                    (stream_time.max(record_time).as_secs_f64() * fps) as u64
                };
                let disk = super::stats::disk_free_mb(&self.recording_folder()).unwrap_or(0.0);
                Reply::ok(json!({
                    "cpuUsage": self.cpu.percent,
                    "memoryUsage": super::stats::process_memory_mb().unwrap_or(0.0),
                    "availableDiskSpace": disk,
                    "activeFps": if render.fps > 0.0 { render.fps } else { fps },
                    "averageFrameRenderTime": render.avg_render_ms,
                    "renderSkippedFrames": render.late_total,
                    "renderTotalFrames": render.frames_total,
                    "outputSkippedFrames": self.dropped_frames(),
                    "outputTotalFrames": total,
                    "webSocketSessionIncomingMessages": 0,
                    "webSocketSessionOutgoingMessages": 0,
                }))
            }
            "BroadcastCustomEvent" => match d.get("eventData") {
                Some(Value::Object(_)) => Reply::done(),
                _ => Reply::err(status::MISSING_REQUEST_FIELD, "Missing eventData object"),
            },
            "GetHotkeyList" => Reply::ok(json!({ "hotkeys": [] })),
            "GetProfileList" => Reply::ok(json!({
                "currentProfileName": self.profile_name,
                "profiles": super::library::list(super::library::LibKind::Profile),
            })),
            "GetSceneCollectionList" => Reply::ok(json!({
                "currentSceneCollectionName": self.collection_name,
                "sceneCollections": super::library::list(super::library::LibKind::Collection),
            })),
            "SetCurrentProfile" => match str_field(d, "profileName") {
                Some(name)
                    if super::library::list(super::library::LibKind::Profile)
                        .iter()
                        .any(|n| n == name) =>
                {
                    let name = name.to_string();
                    self.switch_profile(&name);
                    Reply::done()
                }
                Some(_) => Reply::err(status::RESOURCE_NOT_FOUND, "No profile with that name"),
                None => Reply::err(status::MISSING_REQUEST_FIELD, "Missing profileName"),
            },
            "SetCurrentSceneCollection" => match str_field(d, "sceneCollectionName") {
                Some(name)
                    if super::library::list(super::library::LibKind::Collection)
                        .iter()
                        .any(|n| n == name) =>
                {
                    let name = name.to_string();
                    self.switch_collection(&name);
                    Reply::done()
                }
                Some(_) => Reply::err(
                    status::RESOURCE_NOT_FOUND,
                    "No scene collection with that name",
                ),
                None => Reply::err(status::MISSING_REQUEST_FIELD, "Missing sceneCollectionName"),
            },

            // ---- Scenes ----
            "GetSceneList" => {
                let name = |i: Option<usize>| {
                    i.and_then(|i| self.compositor.scenes.get(i))
                        .map(|s| json!(s.name))
                        .unwrap_or(Value::Null)
                };
                let preview = if self.studio_mode {
                    name(self.preview_scene)
                } else {
                    Value::Null
                };
                Reply::ok(json!({
                    "currentProgramSceneName": name(self.compositor.program_scene),
                    "currentProgramSceneUuid": name(self.compositor.program_scene).as_str().map(scene_uuid),
                    "currentPreviewSceneName": preview.clone(),
                    "currentPreviewSceneUuid": preview.as_str().map(scene_uuid),
                    "scenes": self.scene_list_json(),
                }))
            }
            "GetCurrentProgramScene" => match self
                .compositor
                .program_scene
                .and_then(|i| self.compositor.scenes.get(i))
            {
                Some(s) => Reply::ok(json!({
                    "sceneName": s.name, "sceneUuid": scene_uuid(&s.name),
                    "currentProgramSceneName": s.name, "currentProgramSceneUuid": scene_uuid(&s.name),
                })),
                None => Reply::err(status::RESOURCE_NOT_FOUND, "No program scene"),
            },
            "SetCurrentProgramScene" => {
                let i = tryr!(self.find_scene(d));
                self.compositor.set_program(i);
                if !self.studio_mode {
                    self.preview_scene = Some(i);
                }
                self.selected_source = None;
                Reply::done()
            }
            "GetCurrentPreviewScene" | "SetCurrentPreviewScene" | "TriggerStudioModeTransition"
                if !self.studio_mode =>
            {
                Reply::err(status::STUDIO_MODE_NOT_ACTIVE, "Studio mode is off")
            }
            "GetCurrentPreviewScene" => match self
                .preview_scene
                .and_then(|i| self.compositor.scenes.get(i))
            {
                Some(s) => Reply::ok(json!({
                    "sceneName": s.name, "sceneUuid": scene_uuid(&s.name),
                    "currentPreviewSceneName": s.name, "currentPreviewSceneUuid": scene_uuid(&s.name),
                })),
                None => Reply::err(status::RESOURCE_NOT_FOUND, "No preview scene"),
            },
            "SetCurrentPreviewScene" => {
                let i = tryr!(self.find_scene(d));
                self.preview_scene = Some(i);
                self.selected_source = None;
                Reply::done()
            }
            "TriggerStudioModeTransition" => {
                self.transition();
                Reply::done()
            }
            // Program / Preview (others are drawn on their own first: see
            // `start_solo_shot`): scaled and in the format asked for.
            "SaveSourceScreenshot" | "GetSourceScreenshot" => match self.shot_target(d) {
                Ok(ShotOf::Canvas(c)) => {
                    self.finish_shot(request, d, crate::core::engine::ShotTarget::Canvas(c))
                }
                Ok(ShotOf::Solo(_)) => Reply::err(
                    status::REQUEST_PROCESSING_FAILED,
                    "Only answered from the request queue",
                ),
                Err(r) => r,
            },
            "GetStudioModeEnabled" => Reply::ok(json!({ "studioModeEnabled": self.studio_mode })),
            "SetStudioModeEnabled" => {
                let on = tryr!(flag("studioModeEnabled"));
                self.set_studio_mode(on);
                Reply::done()
            }

            // ---- Scene items ----
            "GetSceneItemList" => {
                let s = tryr!(self.find_scene(d));
                let items: Vec<Value> = self.compositor.scenes[s]
                    .items
                    .iter()
                    .enumerate()
                    .map(|(i, it)| {
                        json!({
                            "sceneItemId": it.source.id,
                            "sceneItemIndex": i,
                            "sourceName": it.source.name,
                            "sourceUuid": format!("obsnext-source-{}", it.source.id),
                            "sourceType": "OBS_SOURCE_TYPE_INPUT",
                            "inputKind": input_kind(&it.source.kind),
                            "isGroup": null,
                            "sceneItemEnabled": it.visible,
                            "sceneItemLocked": it.locked,
                            "sceneItemBlendMode": blend_name(it.blend),
                        })
                    })
                    .collect();
                Reply::ok(json!({ "sceneItems": items }))
            }
            "GetSceneItemId" => {
                let s = tryr!(self.find_scene(d));
                let name = tryr!(str_field(d, "sourceName").ok_or_else(|| Reply::err(
                    status::MISSING_REQUEST_FIELD,
                    "Missing sourceName"
                )));
                let offset = d.get("searchOffset").and_then(|v| v.as_i64()).unwrap_or(0);
                let mut matches = self.compositor.scenes[s]
                    .items
                    .iter()
                    .filter(|it| it.source.name == name);
                let found = if offset < 0 {
                    matches.last()
                } else {
                    matches.nth(offset as usize)
                };
                match found {
                    Some(it) => Reply::ok(json!({ "sceneItemId": it.source.id })),
                    None => Reply::err(
                        status::RESOURCE_NOT_FOUND,
                        "No source with that name in the scene",
                    ),
                }
            }
            "GetSceneItemEnabled" => {
                let (s, i) = tryr!(self.find_item(d));
                Reply::ok(json!({ "sceneItemEnabled": self.compositor.scenes[s].items[i].visible }))
            }
            "SetSceneItemEnabled" => {
                let (s, i) = tryr!(self.find_item(d));
                let on = tryr!(flag("sceneItemEnabled"));
                self.compositor.scenes[s].items[i].visible = on;
                Reply::done()
            }
            "GetSceneItemLocked" => {
                let (s, i) = tryr!(self.find_item(d));
                Reply::ok(json!({ "sceneItemLocked": self.compositor.scenes[s].items[i].locked }))
            }
            "GetSceneItemBlendMode" => {
                let (s, i) = tryr!(self.find_item(d));
                Reply::ok(json!({
                    "sceneItemBlendMode": blend_name(self.compositor.scenes[s].items[i].blend)
                }))
            }
            "SetSceneItemBlendMode" => {
                let (s, i) = tryr!(self.find_item(d));
                let Some(mode) = str_field(d, "sceneItemBlendMode").and_then(blend_from_name)
                else {
                    return Reply::err(
                        status::INVALID_REQUEST_FIELD_TYPE,
                        "Unknown sceneItemBlendMode",
                    );
                };
                self.compositor.scenes[s].items[i].blend = mode;
                Reply::done()
            }
            "SetSceneItemLocked" => {
                let (s, i) = tryr!(self.find_item(d));
                let on = tryr!(flag("sceneItemLocked"));
                self.compositor.scenes[s].items[i].locked = on;
                Reply::done()
            }

            // ---- Inputs ----
            "GetInputList" => {
                let filter = str_field(d, "inputKind");
                let mut inputs: Vec<Value> = Vec::new();
                let mut seen = std::collections::HashSet::new();
                for a in &self.mixer.sources {
                    let kind = if a.device.is_output() {
                        "wasapi_output_capture"
                    } else {
                        "wasapi_input_capture"
                    };
                    if seen.insert(a.name.clone()) && filter.map_or(true, |f| f == kind) {
                        inputs.push(json!({ "inputName": a.name, "inputKind": kind, "unversionedInputKind": kind }));
                    }
                }
                for s in &self.compositor.scenes {
                    for it in &s.items {
                        let kind = input_kind(&it.source.kind);
                        if seen.insert(it.source.name.clone()) && filter.map_or(true, |f| f == kind)
                        {
                            inputs.push(json!({
                                "inputName": it.source.name,
                                "inputUuid": format!("obsnext-source-{}", it.source.id),
                                "inputKind": kind,
                                "unversionedInputKind": kind,
                            }));
                        }
                    }
                }
                Reply::ok(json!({ "inputs": inputs }))
            }
            "GetInputMute" => {
                let a = tryr!(self.find_audio(d));
                Reply::ok(json!({ "inputMuted": self.mixer.sources[a].muted }))
            }
            "SetInputMute" => {
                let a = tryr!(self.find_audio(d));
                let on = tryr!(flag("inputMuted"));
                self.mixer.sources[a].muted = on;
                self.mixer.sources[a].sync_gain();
                self.mixer_dirty = true;
                Reply::done()
            }
            "ToggleInputMute" => {
                let a = tryr!(self.find_audio(d));
                let src = &mut self.mixer.sources[a];
                src.muted = !src.muted;
                src.sync_gain();
                let muted = src.muted;
                self.mixer_dirty = true;
                Reply::ok(json!({ "inputMuted": muted }))
            }
            "GetInputVolume" => {
                let a = tryr!(self.find_audio(d));
                let v = self.mixer.sources[a].volume;
                Reply::ok(json!({ "inputVolumeMul": v, "inputVolumeDb": lin_to_db(v) }))
            }
            "SetInputVolume" => {
                let a = tryr!(self.find_audio(d));
                let v = match (
                    d.get("inputVolumeMul").and_then(|v| v.as_f64()),
                    d.get("inputVolumeDb").and_then(|v| v.as_f64()),
                ) {
                    (Some(mul), _) => mul as f32,
                    (None, Some(db)) => db_to_lin(db as f32),
                    _ => {
                        return Reply::err(
                            status::MISSING_REQUEST_FIELD,
                            "Missing inputVolumeMul or inputVolumeDb",
                        )
                    }
                };
                // OBS Next's faders top out at 0 dB.
                self.mixer.sources[a].volume = v.clamp(0.0, 1.0);
                self.mixer.sources[a].sync_gain();
                self.mixer_dirty = true;
                Reply::done()
            }
            "GetInputAudioBalance" => {
                let a = tryr!(self.find_audio(d));
                Reply::ok(json!({ "inputAudioBalance": self.mixer.sources[a].balance }))
            }
            "SetInputAudioBalance" => {
                let a = tryr!(self.find_audio(d));
                let Some(b) = d.get("inputAudioBalance").and_then(|v| v.as_f64()) else {
                    return Reply::err(status::MISSING_REQUEST_FIELD, "Missing inputAudioBalance");
                };
                self.mixer.sources[a].balance = (b as f32).clamp(0.0, 1.0);
                self.mixer.sources[a].sync_gain();
                self.mixer_dirty = true;
                Reply::done()
            }
            // obs-websocket: milliseconds (OBS Next keeps 0 ..= 2000, delays only).
            "GetInputAudioSyncOffset" => {
                let a = tryr!(self.find_audio(d));
                Reply::ok(json!({ "inputAudioSyncOffset": self.mixer.sources[a].sync_ms }))
            }
            "SetInputAudioSyncOffset" => {
                let a = tryr!(self.find_audio(d));
                let Some(ms) = d.get("inputAudioSyncOffset").and_then(|v| v.as_i64()) else {
                    return Reply::err(
                        status::MISSING_REQUEST_FIELD,
                        "Missing inputAudioSyncOffset",
                    );
                };
                self.mixer.sources[a].sync_ms =
                    ms.clamp(0, crate::core::audio::MAX_SYNC_MS as i64) as u32;
                self.mixer.sources[a].sync_gain();
                self.mixer_dirty = true;
                Reply::done()
            }
            "GetInputAudioMonitorType" => {
                let a = tryr!(self.find_audio(d));
                let src = &self.mixer.sources[a];
                let t = match (src.monitor, src.monitor_only) {
                    (false, _) => "OBS_MONITORING_TYPE_NONE",
                    (true, true) => "OBS_MONITORING_TYPE_MONITOR_ONLY",
                    (true, false) => "OBS_MONITORING_TYPE_MONITOR_AND_OUTPUT",
                };
                Reply::ok(json!({ "monitorType": t }))
            }
            "SetInputAudioMonitorType" => {
                let a = tryr!(self.find_audio(d));
                let (monitor, only) = match d.get("monitorType").and_then(|v| v.as_str()) {
                    Some("OBS_MONITORING_TYPE_NONE") => (false, false),
                    Some("OBS_MONITORING_TYPE_MONITOR_ONLY") => (true, true),
                    Some("OBS_MONITORING_TYPE_MONITOR_AND_OUTPUT") => (true, false),
                    _ => {
                        return Reply::err(
                            status::INVALID_REQUEST_FIELD_TYPE,
                            "monitorType: OBS_MONITORING_TYPE_NONE, _MONITOR_ONLY or _MONITOR_AND_OUTPUT",
                        )
                    }
                };
                let src = &mut self.mixer.sources[a];
                src.monitor = monitor;
                src.monitor_only = only;
                src.sync_gain();
                self.mixer_dirty = true;
                Reply::done()
            }
            // Tracks as obs-websocket has them: {"1": true, …, "6": false}.
            "GetInputAudioTracks" => {
                let a = tryr!(self.find_audio(d));
                let mask = self.mixer.sources[a].tracks;
                let tracks: serde_json::Map<String, Value> = (0..crate::core::audio_bus::TRACKS)
                    .map(|t| ((t + 1).to_string(), Value::Bool(mask & (1 << t) != 0)))
                    .collect();
                Reply::ok(json!({ "inputAudioTracks": tracks }))
            }
            "SetInputAudioTracks" => {
                let a = tryr!(self.find_audio(d));
                let Some(set) = d.get("inputAudioTracks").and_then(|v| v.as_object()) else {
                    return Reply::err(status::MISSING_REQUEST_FIELD, "Missing inputAudioTracks");
                };
                let mut mask = self.mixer.sources[a].tracks;
                for (k, v) in set {
                    let (Some(t), Some(on)) = (
                        k.parse::<usize>()
                            .ok()
                            .filter(|t| (1..=crate::core::audio_bus::TRACKS).contains(t)),
                        v.as_bool(),
                    ) else {
                        return Reply::err(
                            status::INVALID_REQUEST_FIELD_TYPE,
                            "inputAudioTracks: keys \"1\"–\"6\" with true/false",
                        );
                    };
                    if on {
                        mask |= 1 << (t - 1);
                    } else {
                        mask &= !(1 << (t - 1));
                    }
                }
                self.mixer.sources[a].tracks = mask;
                self.mixer.sources[a].sync_gain();
                self.mixer_dirty = true;
                Reply::done()
            }
            "GetSourceActive" => {
                let name = tryr!(str_field(d, "sourceName").ok_or_else(|| Reply::err(
                    status::MISSING_REQUEST_FIELD,
                    "Missing sourceName"
                )));
                let on_air = |idx: Option<usize>| {
                    idx.and_then(|i| self.compositor.scenes.get(i))
                        .map(|s| {
                            s.items
                                .iter()
                                .any(|it| it.visible && it.source.name == name)
                        })
                        .unwrap_or(false)
                };
                let active = on_air(self.compositor.program_scene);
                let showing = active || (self.studio_mode && on_air(self.preview_scene));
                Reply::ok(json!({ "videoActive": active, "videoShowing": showing }))
            }

            "GetSceneItemTransform" => {
                let (si, ii) = tryr!(self.find_item(d));
                let it = &self.compositor.scenes[si].items[ii];
                let size = self
                    .compositor
                    .container_size(&it.source.kind)
                    .or_else(|| it.source.last_frame.as_ref().map(|f| (f.width, f.height)));
                let (w, h) = size.unwrap_or((0, 0));
                let t = it
                    .transform
                    .unwrap_or_else(|| crate::core::transform::fit_transform(w.max(1), h.max(1)));
                Reply::ok(json!({ "sceneItemTransform": transform_json(&t, w, h) }))
            }
            "SetSceneItemTransform" => {
                let (si, ii) = tryr!(self.find_item(d));
                let Some(v) = d.get("sceneItemTransform").filter(|v| v.is_object()) else {
                    return Reply::err(status::MISSING_REQUEST_FIELD, "Missing sceneItemTransform");
                };
                let it = &self.compositor.scenes[si].items[ii];
                let (w, h) = self
                    .compositor
                    .container_size(&it.source.kind)
                    .or_else(|| it.source.last_frame.as_ref().map(|f| (f.width, f.height)))
                    .unwrap_or((1, 1));
                let mut t = it
                    .transform
                    .unwrap_or_else(|| crate::core::transform::fit_transform(w.max(1), h.max(1)));
                apply_transform_json(&mut t, v);
                self.compositor.scenes[si].items[ii].transform = Some(t);
                Reply::done()
            }
            "GetSourceFilterList" => {
                let src = tryr!(self.find_source_by_name(d));
                let filters: Vec<Value> = src
                    .obs_origin
                    .as_ref()
                    .map(|o| {
                        o.filters
                            .iter()
                            .enumerate()
                            .map(|(i, f)| {
                                json!({
                                    "filterName": f.name,
                                    "filterKind": f.type_id,
                                    "filterIndex": i,
                                    "filterEnabled": f.enabled,
                                    "filterSettings": f.settings,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Reply::ok(json!({ "filters": filters }))
            }
            "SetSourceFilterEnabled" => {
                let on = tryr!(flag("filterEnabled"));
                let fname = tryr!(str_field(d, "filterName").ok_or_else(|| Reply::err(
                    status::MISSING_REQUEST_FIELD,
                    "Missing filterName"
                )));
                let fname = fname.to_string();
                let src = tryr!(self.find_source_by_name_mut(d));
                let fid = src
                    .obs_origin
                    .as_ref()
                    .and_then(|o| o.filters.iter().find(|f| f.name == fname))
                    .map(|f| f.id);
                match fid {
                    Some(fid) => {
                        src.set_filter_enabled(fid, on);
                        Reply::done()
                    }
                    None => Reply::err(status::RESOURCE_NOT_FOUND, "No filter with that name"),
                }
            }
            "GetInputSettings" => {
                let src = tryr!(self.find_input(d));
                Reply::ok(json!({
                    "inputSettings": src.obs_origin.as_ref().map(|o| o.settings.clone()).unwrap_or_else(|| json!({})),
                    "inputKind": input_kind(&src.kind),
                }))
            }
            "SetInputSettings" => {
                let Some(new) = d.get("inputSettings").filter(|v| v.is_object()).cloned() else {
                    return Reply::err(
                        status::MISSING_REQUEST_FIELD,
                        "Missing inputSettings object",
                    );
                };
                let overlay = d.get("overlay").and_then(|v| v.as_bool()).unwrap_or(true);
                let src = tryr!(self.find_input_mut(d));
                if !src.is_plugin() {
                    return Reply::err(
                        status::INVALID_RESOURCE_STATE,
                        "This input has no OBS settings",
                    );
                }
                let mut settings = if overlay {
                    src.obs_origin
                        .as_ref()
                        .map(|o| o.settings.clone())
                        .unwrap_or_else(|| json!({}))
                } else {
                    json!({})
                };
                if let (Some(dst), Some(add)) = (settings.as_object_mut(), new.as_object()) {
                    for (k, v) in add {
                        dst.insert(k.clone(), v.clone());
                    }
                }
                let (id, name) = (src.id, src.name.clone());
                let type_id = src.obs_origin.as_ref().map(|o| o.type_id.clone());
                src.set_obs_settings(settings.clone());
                // An input in several scenes is one source: all its items.
                if let Some(t) = type_id {
                    self.share_source_settings(id, &name, &t, &settings);
                }
                Reply::done()
            }
            "TriggerMediaInputAction" => {
                let src = tryr!(self.find_input(d));
                let action = match str_field(d, "mediaAction").unwrap_or("") {
                    "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_PLAY" => "play",
                    "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_PAUSE" => "pause",
                    "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_STOP" => "stop",
                    "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_RESTART" => "restart",
                    "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_NEXT" => "next",
                    "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_PREVIOUS" => "previous",
                    _ => {
                        return Reply::err(
                            status::INVALID_REQUEST_FIELD_TYPE,
                            "Unknown mediaAction",
                        )
                    }
                };
                if !src.is_plugin() {
                    return Reply::err(status::INVALID_RESOURCE_STATE, "Not a media input");
                }
                crate::core::plugin_runtime::media(src.id, action);
                Reply::done()
            }

            "GetMediaInputStatus" => {
                let src = tryr!(self.find_input(d));
                if !src.is_plugin() {
                    return Reply::err(status::INVALID_RESOURCE_STATE, "Not a media input");
                }
                let Some((state, time, length)) =
                    crate::core::plugin_runtime::media_status(src.id, Duration::from_millis(500))
                else {
                    return Reply::err(
                        status::REQUEST_PROCESSING_FAILED,
                        "The plugin host didn't answer",
                    );
                };
                let ms = |v: i64| if v < 0 { Value::Null } else { json!(v) };
                Reply::ok(json!({
                    "mediaState": media_state_name(state),
                    "mediaDuration": ms(length),
                    "mediaCursor": ms(time),
                }))
            }
            "SetMediaInputCursor" | "OffsetMediaInputCursor" => {
                let src = tryr!(self.find_input(d));
                if !src.is_plugin() {
                    return Reply::err(status::INVALID_RESOURCE_STATE, "Not a media input");
                }
                let target = if request == "SetMediaInputCursor" {
                    match d.get("mediaCursor").and_then(Value::as_f64) {
                        Some(v) if v >= 0.0 => v as i64,
                        _ => {
                            return Reply::err(
                                status::MISSING_REQUEST_FIELD,
                                "Missing mediaCursor (ms, 0 or more)",
                            )
                        }
                    }
                } else {
                    let Some(offset) = d.get("mediaCursorOffset").and_then(Value::as_f64) else {
                        return Reply::err(
                            status::MISSING_REQUEST_FIELD,
                            "Missing mediaCursorOffset",
                        );
                    };
                    let now = crate::core::plugin_runtime::media_status(
                        src.id,
                        Duration::from_millis(500),
                    )
                    .map_or(-1, |(_, t, _)| t);
                    if now < 0 {
                        return Reply::err(
                            status::INVALID_RESOURCE_STATE,
                            "The media's position isn't known",
                        );
                    }
                    (now + offset as i64).max(0)
                };
                crate::core::plugin_runtime::media_seek(src.id, target);
                Reply::done()
            }

            // ---- Outputs ----
            "GetVirtualCamStatus" => Reply::ok(json!({ "outputActive": self.virtual_cam })),
            "StartVirtualCam" if self.virtual_cam => {
                Reply::err(status::OUTPUT_RUNNING, "Already running")
            }
            "StopVirtualCam" if !self.virtual_cam => {
                Reply::err(status::OUTPUT_NOT_RUNNING, "Not running")
            }
            "StartVirtualCam" | "StopVirtualCam" | "ToggleVirtualCam" => {
                self.toggle_virtual_camera();
                Reply::ok(json!({ "outputActive": self.virtual_cam }))
            }
            "GetStreamStatus" => Reply::ok(json!({
                "outputActive": self.is_streaming(),
                // Back to "connecting" after the first seconds: a retry.
                "outputReconnecting": self.is_streaming()
                    && stream_time >= Duration::from_secs(5)
                    && self.outputs.iter().any(|o| {
                        o.enabled
                            && o.service.session() == SessionKind::Stream
                            && o.status == crate::core::output::OutputStatus::Connecting
                    }),
                "outputTimecode": timecode(stream_time),
                "outputDuration": stream_time.as_millis() as u64,
                "outputCongestion": 0.0,
                "outputBytes": self.output_bytes(SessionKind::Stream),
                "outputSkippedFrames": self.dropped_frames(),
                "outputTotalFrames": (stream_time.as_secs_f64() * fps) as u64,
            })),
            "StartStream" if self.is_streaming() => {
                Reply::err(status::OUTPUT_RUNNING, "Already streaming")
            }
            "StopStream" if !self.is_streaming() => {
                Reply::err(status::OUTPUT_NOT_RUNNING, "Not streaming")
            }
            "StartStream" | "StopStream" => {
                self.toggle_streaming();
                Reply::done()
            }
            "ToggleStream" => {
                self.toggle_streaming();
                Reply::ok(json!({ "outputActive": self.is_streaming() }))
            }
            "GetRecordStatus" => Reply::ok(json!({
                "outputActive": self.record_started.is_some(),
                "outputPaused": self.is_record_paused(),
                "outputTimecode": timecode(record_time),
                "outputDuration": record_time.as_millis() as u64,
                "outputBytes": self.output_bytes(SessionKind::Record),
            })),
            "StartRecord" if self.record_started.is_some() => {
                Reply::err(status::OUTPUT_RUNNING, "Already recording")
            }
            "StopRecord" if self.record_started.is_none() => {
                Reply::err(status::OUTPUT_NOT_RUNNING, "Not recording")
            }
            "StartRecord" => {
                self.toggle_recording();
                Reply::done()
            }
            "StopRecord" => {
                self.toggle_recording();
                Reply::ok(json!({ "outputPath": self.recorded_file() }))
            }
            "ToggleRecord" => {
                self.toggle_recording();
                Reply::ok(json!({ "outputActive": self.record_started.is_some() }))
            }
            "PauseRecord" | "ResumeRecord" | "ToggleRecordPause"
                if self.record_started.is_none() =>
            {
                Reply::err(status::OUTPUT_NOT_RUNNING, "Not recording")
            }
            "PauseRecord" if self.is_record_paused() => {
                Reply::err(status::OUTPUT_PAUSED, "Recording is already paused")
            }
            "ResumeRecord" if !self.is_record_paused() => {
                Reply::err(status::OUTPUT_NOT_PAUSED, "Recording isn't paused")
            }
            "PauseRecord" | "ResumeRecord" | "ToggleRecordPause" => {
                self.toggle_record_pause();
                Reply::done()
            }
            "SplitRecordFile" if self.record_started.is_none() => {
                Reply::err(status::OUTPUT_NOT_RUNNING, "Not recording")
            }
            "SplitRecordFile" if self.is_record_paused() => {
                Reply::err(status::OUTPUT_PAUSED, "Recording is paused")
            }
            "SplitRecordFile" => {
                self.split_recording();
                Reply::done()
            }
            "GetReplayBufferStatus" => {
                Reply::ok(json!({ "outputActive": self.replay_started.is_some() }))
            }
            "StartReplayBuffer" if self.replay_started.is_some() => {
                Reply::err(status::OUTPUT_RUNNING, "The replay buffer is already on")
            }
            "StopReplayBuffer" | "SaveReplayBuffer" if self.replay_started.is_none() => {
                Reply::err(status::OUTPUT_NOT_RUNNING, "The replay buffer is off")
            }
            "StartReplayBuffer" | "StopReplayBuffer" => {
                self.toggle_replay_buffer();
                Reply::done()
            }
            "ToggleReplayBuffer" => {
                self.toggle_replay_buffer();
                Reply::ok(json!({ "outputActive": self.replay_started.is_some() }))
            }
            "SaveReplayBuffer" => {
                self.save_replay();
                Reply::done()
            }
            "GetLastReplayBufferReplay" => Reply::ok(json!({
                "savedReplayPath": self.last_replay.clone().unwrap_or_default(),
            })),

            other => Reply::err(
                status::UNKNOWN_REQUEST_TYPE,
                format!("{other} isn't supported by OBS Next yet"),
            ),
        }
    }

    // ---- Settings → Advanced: Remote control ----------------------------------

    pub(super) fn remote_settings_card(&mut self, ui: &mut egui::Ui) {
        use crate::ui::theme::*;
        use egui::RichText;
        let mut changed = false;
        let r = &mut self.remote;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Enable WebSocket server").color(TEXT));
                ui.label(
                    RichText::new("obs-websocket v5 compatible: Stream Deck, Touch Portal, Streamer.bot, Companion…")
                        .font(font(12.5))
                        .color(MUTED),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::toggle_switch(ui, &mut r.settings.enabled, "Enable WebSocket server").clicked() {
                    changed = true;
                }
            });
        });
        ui.add_space(12.0);
        egui::Grid::new("remote_grid")
            .num_columns(2)
            .spacing(egui::vec2(18.0, 12.0))
            .min_col_width(140.0)
            .show(ui, |ui| {
                ui.label(RichText::new("Port").color(TEXT_DIM));
                let mut port = r.settings.port;
                if ui
                    .add(egui::DragValue::new(&mut port).range(1024..=65535)).named("Port")
                    .changed()
                {
                    r.settings.port = port;
                }
                ui.end_row();

                ui.label(RichText::new("Password").color(TEXT_DIM));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut r.settings.password)
                            .password(!r.show_password)
                            .desired_width(220.0),
                    ).named("Password");
                    if ui
                        .small_button(if r.show_password { "Hide" } else { "Show" })
                        .clicked()
                    {
                        r.show_password = !r.show_password;
                    }
                    if ui.small_button("Generate").clicked() {
                        r.settings.password = websocket::random_token().chars().take(16).collect();
                        changed = true;
                    }
                    if ui.small_button("Copy").clicked() {
                        ui.ctx().copy_text(r.settings.password.clone());
                    }
                });
                ui.end_row();

                ui.label(RichText::new("Status").color(TEXT_DIM));
                let (dot, text) = if let Some(e) = &r.error {
                    (REC, e.clone())
                } else if let Some(port) = r.listening_port() {
                    let n = r.clients();
                    let ip = local_ip().unwrap_or_else(|| "this PC's IP".into());
                    (
                        LIVE,
                        format!(
                            "Listening on {ip}:{port} · {n} client{}",
                            if n == 1 { "" } else { "s" }
                        ),
                    )
                } else {
                    (MUTED, "Off".to_string())
                };
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 4.0, dot);
                    ui.label(RichText::new(text).color(TEXT));
                });
                ui.end_row();
            });
        if r.settings.password.is_empty() && r.settings.enabled {
            ui.add_space(6.0);
            ui.label(
                RichText::new("No password: anyone on your network can control OBS Next.")
                    .color(WARN),
            );
        }
        // Port/password edits apply (restart the server) once the field is left.
        let editing = ui.ctx().memory(|m| m.focused().is_some());
        if changed
            || (!editing
                && self
                    .remote
                    .running_with
                    .as_ref()
                    .is_some_and(|w| *w != self.remote.settings))
        {
            self.save_settings_quietly();
        }
    }
}

/// This PC's LAN address, for connecting from a phone or another PC.
/// (A UDP "connect" picks the outgoing interface; nothing is sent.)
fn local_ip() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:80").ok()?;
    Some(s.local_addr().ok()?.ip().to_string())
}

fn bounds_name(b: crate::core::transform::Bounds) -> &'static str {
    use crate::core::transform::Bounds;
    match b {
        Bounds::None => "OBS_BOUNDS_NONE",
        Bounds::Stretch => "OBS_BOUNDS_STRETCH",
        Bounds::ScaleInner => "OBS_BOUNDS_SCALE_INNER",
        Bounds::ScaleOuter => "OBS_BOUNDS_SCALE_OUTER",
        Bounds::ScaleToWidth => "OBS_BOUNDS_SCALE_TO_WIDTH",
        Bounds::ScaleToHeight => "OBS_BOUNDS_SCALE_TO_HEIGHT",
        Bounds::MaxOnly => "OBS_BOUNDS_MAX_ONLY",
    }
}

/// obs-websocket's `sceneItemTransform` object.
fn transform_json(t: &crate::core::transform::Transform, w: u32, h: u32) -> Value {
    let r = t.box_rect(w.max(1), h.max(1));
    json!({
        "positionX": t.pos[0], "positionY": t.pos[1], "rotation": t.rot,
        "scaleX": t.scale[0], "scaleY": t.scale[1],
        "width": r[2] - r[0], "height": r[3] - r[1],
        "sourceWidth": w, "sourceHeight": h,
        "alignment": t.align,
        "boundsType": bounds_name(t.bounds_type),
        "boundsAlignment": t.bounds_align,
        "boundsWidth": t.bounds[0], "boundsHeight": t.bounds[1],
        "cropLeft": t.crop[0], "cropTop": t.crop[1], "cropRight": t.crop[2], "cropBottom": t.crop[3],
    })
}

/// Apply the fields present in a `sceneItemTransform` object.
fn apply_transform_json(t: &mut crate::core::transform::Transform, v: &Value) {
    use crate::core::transform::Bounds;
    let f = |k: &str| v.get(k).and_then(|x| x.as_f64());
    if let Some(x) = f("positionX") {
        t.pos[0] = x as f32;
    }
    if let Some(x) = f("positionY") {
        t.pos[1] = x as f32;
    }
    if let Some(x) = f("rotation") {
        t.rot = x as f32;
    }
    if let Some(x) = f("scaleX") {
        t.scale[0] = x as f32;
    }
    if let Some(x) = f("scaleY") {
        t.scale[1] = x as f32;
    }
    if let Some(x) = f("alignment") {
        t.align = x as u32;
    }
    if let Some(x) = f("boundsAlignment") {
        t.bounds_align = x as u32;
    }
    if let Some(x) = f("boundsWidth") {
        t.bounds[0] = x as f32;
    }
    if let Some(x) = f("boundsHeight") {
        t.bounds[1] = x as f32;
    }
    for (k, key) in ["cropLeft", "cropTop", "cropRight", "cropBottom"]
        .iter()
        .enumerate()
    {
        if let Some(x) = f(key) {
            t.crop[k] = x.max(0.0) as u32;
        }
    }
    if let Some(b) = v.get("boundsType").and_then(|x| x.as_str()) {
        t.bounds_type = match b {
            "OBS_BOUNDS_STRETCH" => Bounds::Stretch,
            "OBS_BOUNDS_SCALE_INNER" => Bounds::ScaleInner,
            "OBS_BOUNDS_SCALE_OUTER" => Bounds::ScaleOuter,
            "OBS_BOUNDS_SCALE_TO_WIDTH" => Bounds::ScaleToWidth,
            "OBS_BOUNDS_SCALE_TO_HEIGHT" => Bounds::ScaleToHeight,
            "OBS_BOUNDS_MAX_ONLY" => Bounds::MaxOnly,
            _ => Bounds::None,
        };
    }
}

/// obs-websocket's name for a blend mode (`OBS_BLEND_SCREEN`…).
fn blend_name(b: crate::core::gpu::BlendMode) -> String {
    let lower = serde_json::to_value(b)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "normal".into());
    format!("OBS_BLEND_{}", lower.to_ascii_uppercase())
}

fn blend_from_name(name: &str) -> Option<crate::core::gpu::BlendMode> {
    let lower = name.strip_prefix("OBS_BLEND_")?.to_ascii_lowercase();
    serde_json::from_value(json!(lower)).ok()
}

/// obs-websocket's `ObsMediaInputState` for libobs's `obs_media_state`.
fn media_state_name(state: i32) -> &'static str {
    match state {
        1 => "OBS_MEDIA_STATE_PLAYING",
        2 => "OBS_MEDIA_STATE_OPENING",
        3 => "OBS_MEDIA_STATE_BUFFERING",
        4 => "OBS_MEDIA_STATE_PAUSED",
        5 => "OBS_MEDIA_STATE_STOPPED",
        6 => "OBS_MEDIA_STATE_ENDED",
        7 => "OBS_MEDIA_STATE_ERROR",
        _ => "OBS_MEDIA_STATE_NONE",
    }
}

#[cfg(test)]
mod shot_tests {
    use super::*;

    #[test]
    fn scaling_like_obs() {
        assert_eq!(shot_size(1920, 1080, None, None), (1920, 1080));
        assert_eq!(shot_size(1920, 1080, Some(640), None), (640, 360));
        assert_eq!(shot_size(1920, 1080, None, Some(540)), (960, 540));
        assert_eq!(shot_size(1920, 1080, Some(400), Some(400)), (400, 225));
    }

    #[test]
    fn formats() {
        let d = json!({ "imageFormat": "JPG" });
        assert_eq!(shot_format(&d, None).ok(), Some(ShotFormat::Jpeg));
        assert_eq!(shot_format(&json!({}), Some("C:/a/b.png")).ok(), Some(ShotFormat::Png));
        assert!(shot_format(&json!({}), None).is_err());
        assert!(shot_format(&json!({ "imageFormat": "tiff" }), None).is_err());
    }
}
