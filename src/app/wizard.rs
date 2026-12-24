//! First-run setup: import from OBS Studio, or pick what it's for, the
//! video size and frame rate, and where to stream; the encoder follows the
//! graphics card (NVIDIA → NVENC, AMD → AMF, Intel → QSV, else x264).

use crate::ui::widgets::Named;
use super::*;
use crate::ui::theme::*;
use egui::{vec2, RichText};

pub(crate) struct Wizard {
    step: usize,
    stream: bool,
    /// (width, height)
    size: (u32, u32),
    fps: u32,
    service: Service,
    server: String,
    key: String,
}

impl Wizard {
    pub fn new() -> Self {
        Self {
            step: 0,
            stream: true,
            size: (1920, 1080),
            fps: 60,
            service: Service::Twitch,
            server: Service::Twitch.default_server().into(),
            key: String::new(),
        }
    }
}

/// The GPU encoder for a PCI vendor id (None: software).
pub(crate) fn gpu_codec(vendor: Option<u32>) -> Option<&'static str> {
    match vendor? {
        0x10DE => Some("NVENC"),
        0x1002 | 0x1022 => Some("AMF"),
        0x8086 => Some("QSV"),
        _ => None,
    }
}

/// A sensible stream bitrate (kbps) for a size and frame rate on a service.
fn stream_bitrate(service: Service, (w, h): (u32, u32), fps: u32) -> u32 {
    let px = w as u64 * h as u64;
    let base = if px >= 2560 * 1440 {
        9000
    } else if px >= 1920 * 1080 {
        6000
    } else {
        4500
    };
    let base = if fps > 30 { base } else { base * 2 / 3 };
    match service {
        // Twitch's ingest caps around 6000 (8000 for partners).
        Service::Twitch | Service::Kick => base.min(6000),
        Service::YouTube => base.max(4500),
        _ => base,
    }
}

enum Done {
    Apply,
    Import,
    Skip,
}

impl ObsNextApp {
    pub(super) fn wizard_window(&mut self, ctx: &Context) {
        let Some(mut w) = self.wizard.take() else {
            return;
        };
        let codec = gpu_codec(self.gpu_vendor);
        let mut done = None;
        egui::Window::new(RichText::new("Welcome to OBS Next").font(font_sb(17.0)))
            .id(egui::Id::new("first_run_wizard"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .fixed_size(vec2(460.0, 0.0))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
                match w.step {
                    0 => {
                        ui.label(
                            RichText::new(
                                "Coming from OBS Studio? Bring your scenes, sources, \
                                 profiles and hotkeys over as they are.",
                            )
                            .color(TEXT_DIM),
                        );
                        if ui
                            .add_sized([440.0, 34.0], egui::Button::new("Import from OBS Studio…"))
                            .clicked()
                        {
                            done = Some(Done::Import);
                        }
                        if ui
                            .add_sized([440.0, 34.0], egui::Button::new("Set up from scratch"))
                            .clicked()
                        {
                            w.step = 1;
                        }
                    }
                    1 => {
                        ui.label(RichText::new("What will you use it for?").color(TEXT));
                        ui.radio_value(&mut w.stream, true, "Streaming (and recording)");
                        ui.radio_value(&mut w.stream, false, "Recording only");
                        ui.add_space(4.0);
                        ui.label(RichText::new("Video").color(TEXT));
                        ui.horizontal(|ui| {
                            for (label, size) in [
                                ("1280×720", (1280, 720)),
                                ("1920×1080", (1920, 1080)),
                                ("2560×1440", (2560, 1440)),
                            ] {
                                ui.selectable_value(&mut w.size, size, label);
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut w.fps, 30, "30 fps");
                            ui.selectable_value(&mut w.fps, 60, "60 fps");
                        });
                        if w.fps == 60 && w.size.1 >= 1440 && w.stream {
                            ui.label(
                                RichText::new(
                                    "1440p60 needs a lot of upload bandwidth; most \
                                     services cap at 1080p.",
                                )
                                .color(WARN),
                            );
                        }
                    }
                    2 if w.stream => {
                        ui.label(RichText::new("Where do you stream?").color(TEXT));
                        ui.horizontal(|ui| {
                            for s in [
                                Service::Twitch,
                                Service::YouTube,
                                Service::Kick,
                                Service::CustomRtmp,
                            ] {
                                if ui.selectable_label(w.service == s, s.label()).clicked() {
                                    w.service = s;
                                    w.server = s.default_server().into();
                                }
                            }
                        });
                        ui.label(RichText::new("Server").color(TEXT_DIM));
                        ui.add_sized(
                            [440.0, 28.0],
                            egui::TextEdit::singleline(&mut w.server)
                                .hint_text("rtmp://… (Kick: from your dashboard)"),
                        ).named("Server");
                        ui.label(RichText::new("Stream key").color(TEXT_DIM));
                        ui.add_sized(
                            [440.0, 28.0],
                            egui::TextEdit::singleline(&mut w.key)
                                .password(true)
                                .hint_text("Can be added later in Settings → Stream"),
                        ).named("Stream key");
                    }
                    _ => {
                        let bitrate = stream_bitrate(w.service, w.size, w.fps);
                        ui.label(RichText::new("All set:").color(TEXT));
                        let enc = match codec {
                            Some(c) => format!("{c} (your graphics card's encoder)"),
                            None => "x264 (software; no supported GPU encoder found)".into(),
                        };
                        for line in [
                            format!("Video: {}×{} at {} fps", w.size.0, w.size.1, w.fps),
                            format!("Encoder: {enc}"),
                            if w.stream {
                                format!("Stream: {} at {bitrate} kbps", w.service.label())
                            } else {
                                "No stream output".into()
                            },
                            "Recording: MKV in your Videos folder (crash-safe; \
                             turn on an MP4 copy in Settings → Output)"
                                .into(),
                        ] {
                            ui.label(RichText::new(format!("•  {line}")).color(TEXT_DIM));
                        }
                    }
                }
                ui.add_space(6.0);
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .button("Skip")
                        .on_hover_text("Keep the defaults")
                        .clicked()
                    {
                        done = Some(Done::Skip);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let last = 3;
                        if w.step >= 1 {
                            let label = if w.step == last { "Finish" } else { "Next" };
                            if ui.button(RichText::new(label).strong()).clicked() {
                                if w.step == last {
                                    done = Some(Done::Apply);
                                } else {
                                    w.step += 1;
                                    if w.step == 2 && !w.stream {
                                        w.step = 3;
                                    }
                                }
                            }
                            if ui.button("Back").clicked() {
                                w.step -= 1;
                                if w.step == 2 && !w.stream {
                                    w.step = 1;
                                }
                            }
                        }
                    });
                });
            });
        match done {
            None => self.wizard = Some(w),
            Some(Done::Skip) => self.save_settings_quietly(),
            Some(Done::Import) => {
                self.show_import_dialog = true;
                self.save_settings_quietly();
            }
            Some(Done::Apply) => self.apply_wizard(&w, codec),
        }
    }

    fn apply_wizard(&mut self, w: &Wizard, codec: Option<&str>) {
        let video = crate::core::video::VideoSettings {
            base_w: w.size.0,
            base_h: w.size.1,
            out_w: w.size.0,
            out_h: w.size.1,
            fps_num: w.fps,
            fps_den: 1,
            downscale: crate::core::video::downscale(),
            color_space: crate::core::video::color_space(),
            color_range: crate::core::video::color_range(),
        };
        if let Err(e) = self.apply_video(video) {
            self.notify(format!("Couldn't apply the video settings: {e}"));
        }
        let gpu = |o: &mut Output| {
            if let Some(c) = codec {
                o.encoder.mode = EncoderMode::Independent;
                o.encoder.codec = c.into();
            }
        };
        let mut outputs = Vec::new();
        if w.stream {
            let mut s = Output::for_service(w.service, stream_bitrate(w.service, w.size, w.fps));
            s.sink = OutputSink::Rtmp {
                server: w.server.trim().to_string(),
                key: w.key.trim().to_string(),
            };
            gpu(&mut s);
            outputs.push(s);
        }
        // Recording: higher quality than the stream.
        let rec_bitrate = if w.size.1 >= 1440 { 20000 } else { 12000 };
        let mut rec = Output::for_service(Service::Recording, rec_bitrate);
        gpu(&mut rec);
        outputs.push(rec);
        self.outputs = outputs;
        self.outputs_draft = self.outputs.clone();
        match self.persist_settings() {
            Ok(()) => self.notify("You're set up. Add a source with + in the Sources panel."),
            Err(e) => self.notify(format!("Couldn't save the settings: {e}")),
        }
    }
}
