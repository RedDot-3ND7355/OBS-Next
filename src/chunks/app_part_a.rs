use crate::core::{
    capture::{CaptureKind, CaptureSource},
    composite::{Compositor, Scene},
    encode::EncoderMode,
    output::{Output, OutputSink, OutputStatus},
};
use egui_dock::{DockArea, DockState, NodeIndex, Style, TabViewer};
use egui::{Color32, Context, RichText, Rounding, Stroke, Ui};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, PartialEq, Clone, Serialize, Deserialize)]
enum Panel {
    Preview,
    Scenes,
    Sources,
    AudioMixer,
    Controls,
    MultiOutput,
}

impl Panel {
    fn title(&self) -> &str {
        match self {
            Panel::Preview => "Preview",
            Panel::Scenes => "Scenes",
            Panel::Sources => "Sources",
            Panel::AudioMixer => "Audio Mixer",
            Panel::Controls => "Controls",
            Panel::MultiOutput => "Multi-Output",
        }
    }
}

#[derive(Clone, Debug)]
struct SourceInfo {
    name: String,
    source_type: String,
    is_nested: bool,
}

#[derive(Clone, Debug)]
struct ImportedScene {
    name: String,
    sources: Vec<SourceInfo>,
    nested_count: usize,
    unknown_count: usize,
}

#[derive(Clone, Debug)]
struct ImportSummary {
    collection_name: String,
    scenes: Vec<ImportedScene>,
    total_sources: usize,
    total_nested: usize,
    total_unknown: usize,
}

pub struct ObsNextApp {
    dock_state: DockState<Panel>,
    compositor: Compositor,
    outputs: Vec<Output>,
    imported_scenes: Vec<ImportedScene>,
    show_import_dialog: bool,
    import_path: String,
    import_preview: Option<ImportSummary>,
    import_error: Option<String>,
    layout_name: String,
    available_layouts: Vec<String>,
    preview_texture: Option<egui::TextureHandle>,
}
