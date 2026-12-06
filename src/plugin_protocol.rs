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
pub struct TypeInfo {
    pub id: String,
    pub name: String,
    pub video: bool,
    pub audio: bool,
    /// Hidden in OBS's own menus (superseded versions).
    pub deprecated: bool,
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
    /// Run an OBS transition source (created with `Create`) from the
    /// "from" scene feed to the "to" feed. Fixed-length transitions (stinger)
    /// ignore `duration_ms`.
    TransitionStart {
        id: u64,
        duration_ms: u32,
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
    /// Textures OBS transitions read the two scenes from: OBS Next copies the
    /// outgoing scene into `handles[0]` and the incoming one into `handles[1]`
    /// (RGBA, canvas-sized, NT handles in the helper's process).
    TransitionFeeds {
        width: u32,
        height: u32,
        handles: Vec<isize>,
    },
    /// An OBS transition finished (or couldn't start).
    TransitionEnded {
        id: u64,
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
