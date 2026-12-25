//! Messages between OBS Next and its plugin host process.
//!
//! Shared by the app (`mod plugin_protocol`) and the helper binary
//! (`src/bin/obs-next-plugin-host.rs`, via `#[path]`). The helper prints one
//! JSON `HostReport` line on stdout.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HostReport {
    /// libobs version string, e.g. "31.0.2".
    pub obs_version: String,
    /// Folder obs.dll was loaded from.
    pub obs_dir: String,
    pub modules: Vec<ModuleInfo>,
    pub inputs: Vec<TypeInfo>,
    pub filters: Vec<TypeInfo>,
    pub transitions: Vec<TypeInfo>,
    /// OBS encoders (x264, NVENC, AMF, QSV, AAC, Opus…).
    #[serde(default)]
    pub encoders: Vec<EncoderInfo>,
    /// Modules libobs couldn't load (file names).
    pub failed: Vec<String>,
    /// OBS Studio UI-only modules skipped on purpose (OBS Next replaces them
    /// or they need OBS Studio's window).
    #[serde(default)]
    pub disabled: Vec<String>,
    /// Set when the host itself couldn't start libobs.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ModuleInfo {
    pub name: String,
    pub file: String,
    pub description: String,
    pub path: String,
    /// Installed by the user (not shipped with OBS).
    pub third_party: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EncoderInfo {
    pub id: String,
    pub name: String,
    /// "h264", "hevc", "av1", "aac", "opus"…
    pub codec: String,
    /// Video (else audio).
    pub video: bool,
    /// Hidden in OBS's lists: deprecated, or an internal fallback copy of
    /// another encoder (e.g. AMF's non-texture H.264).
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TypeInfo {
    pub id: String,
    pub name: String,
    pub video: bool,
    pub audio: bool,
    /// Hidden in OBS's own menus (superseded versions).
    pub deprecated: bool,
    /// Takes mouse and keyboard input (OBS's "Interact", e.g. browser).
    #[serde(default)]
    pub interactive: bool,
}

// ---- Live mode (`--serve`) ------------------------------------------------------
//
// The app writes one `HostCmd` JSON line per command on the helper's stdin;
// the helper answers with `HostEvent` lines on stdout. Video never goes
// through the pipe: each source renders into a ring of D3D11 shared textures
// (NT handles) on the same GPU as OBS Next, which the app duplicates into its
// own process and samples zero-copy. Closing stdin shuts the helper down.

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HostCmd {
    /// Create an OBS source (`settings`: the source's OBS settings object).
    Create {
        id: u64,
        type_id: String,
        name: String,
        settings: serde_json::Value,
        /// On screen now (only showing sources are rendered).
        showing: bool,
    },
    /// The source entered or left Program/Preview.
    Show {
        id: u64,
        showing: bool,
    },
    Update {
        id: u64,
        settings: serde_json::Value,
    },
    Destroy {
        id: u64,
    },
    /// Send `Properties` for the source, or for one of its filters.
    GetProperties {
        id: u64,
        #[serde(default)]
        filter: Option<u64>,
    },
    /// Send `EncoderProperties` for the OBS encoder type `encoder`, laid out
    /// for `settings` (visibility follows the values, like rate control).
    EncoderProperties {
        encoder: String,
        settings: serde_json::Value,
    },
    /// Update a filter's settings (sources use `Update`).
    UpdateFilter {
        id: u64,
        filter: u64,
        settings: serde_json::Value,
    },
    /// Click a button property (answered with fresh `Properties`).
    PressButton {
        id: u64,
        #[serde(default)]
        filter: Option<u64>,
        name: String,
    },
    /// Append an OBS filter to the source's filter chain.
    AddFilter {
        id: u64,
        filter: u64,
        type_id: String,
        name: String,
        settings: serde_json::Value,
        enabled: bool,
    },
    RemoveFilter {
        id: u64,
        filter: u64,
    },
    SetFilterEnabled {
        id: u64,
        filter: u64,
        enabled: bool,
    },
    /// Move a filter one step up (earlier) or down the chain.
    MoveFilter {
        id: u64,
        filter: u64,
        up: bool,
    },
    /// Media sources: "play_pause" / "play" / "pause" / "restart" / "stop" / "next" / "previous".
    Media {
        id: u64,
        action: String,
    },
    /// Media sources: jump to `ms` from the start.
    MediaSeek {
        id: u64,
        ms: i64,
    },
    /// Media sources: answer with `HostEvent::MediaStatus`.
    MediaQuery {
        id: u64,
    },
    /// Run an OBS transition source (created with `Create`) from the
    /// "from" scene feed to the "to" feed. Fixed-length transitions (stinger)
    /// ignore `duration_ms`.
    TransitionStart {
        id: u64,
        duration_ms: u32,
        /// Echoed in `TransitionEnded`, so a late end of an earlier run
        /// can't end this one.
        #[serde(default)]
        run: u64,
        /// Its own two scenes instead of the canvas-sized pair: "scene feed"
        /// sources (`CreateFeed`), outgoing then incoming (vertical canvas).
        #[serde(default)]
        feeds: Option<[u64; 2]>,
        /// Its size for this run (default: the canvas).
        #[serde(default)]
        size: Option<[u32; 2]>,
    },
    /// A "scene feed" source: OBS Next copies an image (a scene or group
    /// with filters) into its texture (see `FeedTexture`); filters added
    /// to it with `AddFilter` run on that image, and its frames come back
    /// like any source's.
    CreateFeed {
        id: u64,
        name: String,
        width: u32,
        height: u32,
        showing: bool,
    },
    /// An audio-only source for a mixer channel's filters: OBS Next sends
    /// the channel's audio to it on the audio socket; filters added with
    /// `AddFilter` run on it and the result comes back like a source's audio.
    CreateAudio {
        id: u64,
        name: String,
        /// OBS Next's own audio mix for outputs run in the plugin host
        /// (`OutputStart`): mixed into a libobs track, not sent back.
        #[serde(default)]
        program: bool,
        /// With `program`: which of OBS Next's tracks (1–5) this feed
        /// carries; it goes to libobs mix `track` (mix 0 is the
        /// transitions'). 0: track 1.
        #[serde(default)]
        track: u8,
    },
    /// Mouse / keyboard input for an interactive source (OBS's "Interact").
    Interact {
        id: u64,
        event: InteractEvent,
    },
    /// Stream or record with OBS's own encoders and outputs, from the
    /// Program feed (a `CreateFeed` source) and the program audio
    /// (`CreateAudio` with `program`). Answered with `OutputState`.
    OutputStart {
        id: u64,
        spec: OutputSpec,
    },
    OutputStop {
        id: u64,
    },
    /// Pause or resume a recording.
    OutputPause {
        id: u64,
        paused: bool,
    },
    /// Replay buffer output: write its buffer to a file (`OutputState::Saved`).
    OutputSave {
        id: u64,
    },
    /// Recording output: continue in a new file (manual split).
    OutputSplit {
        id: u64,
    },
}

/// An output run by libobs in the plugin host.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputSpec {
    /// The Program feed (`CreateFeed` id).
    pub feed: u64,
    /// Encoded size and frame rate (the Program feed is scaled to it).
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub video_encoder: String,
    pub video_settings: serde_json::Value,
    pub audio_encoder: String,
    pub audio_settings: serde_json::Value,
    /// OBS Next audio tracks to carry (1–5, in order), one audio encoder
    /// each; their program audio feeds must exist. Empty: track 1.
    #[serde(default)]
    pub audio_tracks: Vec<u8>,
    pub target: OutputTarget,
    /// Streams: (tries, seconds between) for libobs's reconnecting; (0, _)
    /// turns it off. None: libobs's defaults.
    #[serde(default)]
    pub reconnect: Option<(u32, u32)>,
    /// Streams: Settings → Stream → Stream delay, seconds (0: off).
    #[serde(default)]
    pub delay_sec: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum OutputTarget {
    Rtmp {
        server: String,
        key: String,
        /// libobs's dynamic bitrate (lower it while the connection is
        /// congested).
        #[serde(default)]
        dyn_bitrate: bool,
    },
    Srt {
        url: String,
    },
    /// WebRTC (WHIP) endpoint, with its bearer token.
    Whip {
        url: String,
        token: String,
    },
    /// A recording (format from the extension, e.g. `.mkv`). With
    /// `split_sec` / `split_mb` (0 = off) libobs starts new files in
    /// `directory` as it goes.
    File {
        path: String,
        #[serde(default)]
        split_sec: u32,
        #[serde(default)]
        split_mb: u32,
        #[serde(default)]
        directory: String,
        /// FFmpeg muxer options (e.g. `movflags=…` for fragmented MP4).
        #[serde(default)]
        muxer_settings: String,
    },
    /// Replay buffer: keeps `seconds` in memory; saves go to `directory`.
    Replay {
        directory: String,
        seconds: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum OutputState {
    /// Connected / writing.
    Live,
    Reconnecting,
    /// Ended (`error`: why, if it wasn't asked to stop).
    Stopped {
        error: Option<String>,
    },
    /// A replay buffer wrote a file (still running).
    Saved,
}

/// Input for an interactive source. Coordinates are in the source's own
/// pixels; `modifiers` are OBS's `INTERACT_*` flags.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum InteractEvent {
    Move {
        x: i32,
        y: i32,
        modifiers: u32,
        /// The pointer left the source.
        leave: bool,
    },
    Click {
        x: i32,
        y: i32,
        modifiers: u32,
        /// 0 left, 1 middle, 2 right.
        button: i32,
        up: bool,
        clicks: u32,
    },
    Wheel {
        x: i32,
        y: i32,
        modifiers: u32,
        dx: i32,
        dy: i32,
    },
    /// A key: `text` for typed characters, `vkey` (Windows virtual-key
    /// code) for keys like Backspace or arrows.
    Key {
        modifiers: u32,
        text: String,
        vkey: u32,
        up: bool,
    },
    Focus {
        on: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HostEvent {
    /// libobs and plugins are loaded; commands are accepted from now on.
    Ready {
        obs_version: String,
    },
    /// The host couldn't start (no further events follow).
    Fatal {
        message: String,
    },
    /// A source's texture ring was (re)created: helper-process NT handles,
    /// one per slot. `ring` increases with every new ring of that source.
    Ring {
        id: u64,
        ring: u32,
        width: u32,
        height: u32,
        handles: Vec<isize>,
    },
    /// `slot` of ring `ring` now holds the source's newest finished frame.
    Frame {
        id: u64,
        ring: u32,
        slot: usize,
    },
    SourceError {
        id: u64,
        message: String,
    },
    /// Bytes an output started with `OutputStart` has written so far
    /// (libobs `obs_output_get_total_bytes`), sent when it changes.
    OutputBytes {
        id: u64,
        bytes: u64,
    },
    /// Answer to `MediaQuery`: libobs's `obs_media_state` (0 none, 1
    /// playing, 2 opening, 3 buffering, 4 paused, 5 stopped, 6 ended,
    /// 7 error), position and length in ms (-1: unknown).
    MediaStatus {
        id: u64,
        state: i32,
        time_ms: i64,
        duration_ms: i64,
    },
    /// Textures OBS transitions read the two scenes from: OBS Next copies the
    /// outgoing scene into `handles[0]` and the incoming one into `handles[1]`
    /// (RGBA, canvas-sized, NT handles in the helper's process).
    TransitionFeeds {
        width: u32,
        height: u32,
        handles: Vec<isize>,
    },
    /// The texture of a `CreateFeed` source (RGBA, `width`×`height`, an NT
    /// handle in the helper's process) for OBS Next to copy its image into.
    FeedTexture {
        id: u64,
        width: u32,
        height: u32,
        handle: isize,
    },
    /// An output started with `OutputStart` changed state.
    OutputState {
        id: u64,
        state: OutputState,
    },
    /// An OBS transition finished (or couldn't start).
    TransitionEnded {
        id: u64,
        /// The `run` of the `TransitionStart` this answers.
        #[serde(default)]
        run: u64,
    },
    /// How long a mixer channel's filters hold its audio (audio feed `id`),
    /// measured in the plugin host; sent every 2 s.
    AudioDelay {
        id: u64,
        ms: f32,
    },
    /// An OBS encoder's settings UI + values (defaults filled in).
    EncoderProperties {
        encoder: String,
        props: Vec<Prop>,
        settings: serde_json::Value,
    },
    /// The helper changed a source's settings by itself (a webcam found
    /// again at a new USB path): merge `settings` into the saved ones.
    SettingsFixed {
        id: u64,
        settings: serde_json::Value,
    },
    /// Settings UI description + current values (defaults filled in).
    Properties {
        id: u64,
        #[serde(default)]
        filter: Option<u64>,
        props: Vec<Prop>,
        settings: serde_json::Value,
    },
}

/// One OBS property (obs-properties.h), flattened for the settings UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prop {
    /// Settings key.
    pub name: String,
    pub label: String,
    #[serde(default)]
    pub tooltip: String,
    pub visible: bool,
    pub enabled: bool,
    pub kind: PropKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PropKind {
    Bool,
    Int {
        min: i64,
        max: i64,
        step: i64,
        slider: bool,
        suffix: String,
    },
    Float {
        min: f64,
        max: f64,
        step: f64,
        slider: bool,
        suffix: String,
    },
    /// mode: 0 text, 1 password, 2 multiline, 3 info (read-only label).
    Text {
        mode: u8,
    },
    /// mode: 0 open file, 1 save file, 2 folder.
    Path {
        mode: u8,
        filter: String,
        default_path: String,
    },
    /// format: 1 int, 2 float, 3 string, 4 bool.
    List {
        editable: bool,
        format: u8,
        items: Vec<ListItem>,
    },
    Color {
        alpha: bool,
    },
    Button,
    /// Settings value is an object {face, style, size, flags}.
    Font,
    Group {
        checkable: bool,
        props: Vec<Prop>,
    },
    /// Not editable here yet (frame rate, editable list…).
    Unsupported {
        kind: i32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListItem {
    pub label: String,
    pub value: serde_json::Value,
    pub disabled: bool,
}

/// Settings keys of OBS's Video Capture Device (`dshow_input`) holding a
/// device id.
pub const DSHOW_DEVICE_KEYS: [&str; 2] = ["video_device_id", "audio_device_id"];

/// A DirectShow device saved as `saved` ("Name:path", OBS's encoding: '#'
/// is "#22", ':' is "#3A") that isn't in `available` (id, usable) any more:
/// the same device at its new path, if there's exactly one.
/// Only a renamed path counts: another camera of the same model is never
/// taken for it (two identical webcams, one unplugged).
///
/// Windows renames a USB device's path when it comes back through another
/// port or hub, or re-enumerates at boot: `…mi_00#9&3ac30af8&0&0000#…`
/// becomes `…mi_00#a&3ac30af8&0&0000#…` (only the first field of the
/// instance part). OBS only accepts the exact path, so the camera stayed
/// off and the list showed it twice (the saved one greyed out).
pub fn moved_device(saved: &str, available: &[(String, bool)]) -> Option<String> {
    fn split(id: &str) -> Option<(String, Vec<String>)> {
        let (name, path) = id.split_once(':')?;
        let dec = |s: &str| s.replace("#3A", ":").replace("#3a", ":").replace("#22", "#");
        let path = dec(path).to_ascii_lowercase();
        Some((dec(name), path.split('#').map(str::to_string).collect()))
    }
    // The path without the part Windows changes.
    fn key(seg: &[String]) -> Vec<String> {
        seg.iter()
            .enumerate()
            .map(|(i, s)| {
                let parts: Vec<&str> = s.split('&').collect();
                if i >= 2 && parts.len() >= 3 && parts[0].len() <= 2 {
                    parts[1..].join("&")
                } else {
                    s.clone()
                }
            })
            .collect()
    }
    if saved.is_empty() || available.iter().any(|(id, ok)| *ok && id == saved) {
        return None;
    }
    let (name, seg) = split(saved)?;
    let same_name: Vec<(&String, Vec<String>)> = available
        .iter()
        .filter(|(id, ok)| *ok && id != saved)
        .filter_map(|(id, _)| split(id).filter(|(n, _)| *n == name).map(|(_, s)| (id, s)))
        .collect();
    // The same device: its path equal but for the renamed part.
    let k = key(&seg);
    let found: Vec<&String> = same_name
        .iter()
        .filter(|(_, s)| key(s) == k)
        .map(|(id, _)| *id)
        .collect();
    (found.len() == 1).then(|| found[0].clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "AnkerWork C310 Webcam:\\\\?\\usb#22vid_291a&pid_3367&mi_00#229&3ac30af8&0&0000#22{65e8773d-8f56-11d0-a3b9-00a0c9223196}\\global";
    const NEW: &str = "AnkerWork C310 Webcam:\\\\?\\usb#22vid_291a&pid_3367&mi_00#22a&3ac30af8&0&0000#22{65e8773d-8f56-11d0-a3b9-00a0c9223196}\\global";
    const OTHER: &str = "USB Live camera:\\\\?\\usb#22vid_0c45&pid_6366&mi_00#227&183af011&0&0000#22{65e8773d-8f56-11d0-a3b9-00a0c9223196}\\global";

    fn list(ids: &[&str]) -> Vec<(String, bool)> {
        ids.iter().map(|s| (s.to_string(), true)).collect()
    }

    #[test]
    fn moved_webcam_is_found_again() {
        assert_eq!(moved_device(OLD, &list(&[OTHER, NEW])), Some(NEW.to_string()));
        // OBS lists the missing saved one greyed out.
        let mut l = list(&[NEW, OTHER]);
        l.push((OLD.to_string(), false));
        assert_eq!(moved_device(OLD, &l), Some(NEW.to_string()));
    }

    #[test]
    fn leaves_working_and_unknown_devices_alone() {
        assert_eq!(moved_device(OLD, &list(&[OLD, NEW])), None);
        assert_eq!(moved_device(OLD, &list(&[OTHER])), None);
        assert_eq!(moved_device("", &list(&[NEW])), None);
        assert_eq!(moved_device("garbage", &list(&[NEW])), None);
    }

    #[test]
    fn two_identical_webcams_are_not_guessed() {
        let twin = NEW.replace("3ac30af8", "11111111").replace("#22a&", "#22b&");
        let other_twin = NEW.replace("3ac30af8", "22222222");
        // The same one at a new path is still found…
        assert_eq!(moved_device(OLD, &list(&[NEW, &twin])), Some(NEW.to_string()));
        // …but never another one of that model in its place.
        assert_eq!(moved_device(OLD, &list(&[&twin, &other_twin])), None);
        assert_eq!(moved_device(OLD, &list(&[&twin, OTHER])), None);
    }
}
