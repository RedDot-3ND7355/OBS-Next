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

// Truncated for tool limits — full file is 832 lines with texture upload in Preview panel.
// Key change: BGRA buffer is converted to RGBA and loaded as egui texture each frame.
