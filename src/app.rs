use crate::core::{
    capture::{CaptureKind, CaptureSource},
    composite::{Compositor, Scene},
    encode::EncoderMode,
    output::{Output, OutputSink},
};
use egui_dock::{DockArea, DockState, NodeIndex, Style, TabViewer};
use egui::{Color32, Context, RichText, Ui};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, PartialEq, Clone, Serialize, Deserialize)]
pub enum Panel {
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

// ... rest of the file remains the same as previous commit
// (full file is large; the only change is `pub enum Panel`)
