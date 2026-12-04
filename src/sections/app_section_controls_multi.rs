            Panel::AudioMixer => {
                ui.heading("Audio Mixer");
                ui.separator();
                ui.add_space(6.0);

                for (label, mut volume) in [("Desktop Audio", 0.75f32), ("Mic/Aux", 0.60f32)] {
                    ui.label(RichText::new(label).strong());
                    ui.add(egui::Slider::new(&mut volume, 0.0..=1.0).show_value(false));
                    ui.add_space(8.0);
                }
            }
            Panel::Controls => {
                ui.heading("Controls");
                ui.separator();
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    if ui
                        .button(RichText::new("Start Streaming").color(Color32::from_rgb(0, 212, 255)))
                        .clicked()
                    {}
                    if ui.button("Start Recording").clicked() {}
                });

                ui.add_space(12.0);
                ui.label(RichText::new("Outputs").weak());
                ui.add_space(4.0);

                for output in self.outputs.iter_mut() {
                    let status_color = if output.status.is_live() {
                        Color32::from_rgb(0, 212, 255)
                    } else {
                        Color32::from_rgb(120, 120, 120)
                    };

                    egui::Frame::none()
                        .fill(Color32::from_rgb(40, 40, 40))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&output.name).strong());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(RichText::new(output.status.label()).color(status_color).small());
                                });
                            });
                            ui.add_space(2.0);
                            ui.label(format!("{} · {} kbps", output.sink.label(), output.encoder.bitrate));
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                let btn_text = if output.status.is_live() { "Stop" } else { "Start" };
                                if ui.small_button(btn_text).clicked() {
                                    if output.status.is_live() {
                                        output.stop();
                                    } else {
                                        let _ = output.start();
                                    }
                                }
                            });
                        });
                    ui.add_space(6.0);
                }
            }
            Panel::MultiOutput => {
                ui.heading("Multi-Output");
                ui.separator();
                ui.add_space(4.0);
                ui.label(RichText::new("Independent encoder = separate encode per output (higher CPU). Shared = one encode, multiple destinations.").small().weak());
                ui.add_space(8.0);

                let mut to_remove = None;
                for (i, output) in self.outputs.iter_mut().enumerate() {
                    egui::Frame::none()
                        .fill(Color32::from_rgb(40, 40, 40))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(10.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&output.name).strong());
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let color = if output.status.is_live() {
                                        Color32::from_rgb(0, 212, 255)
                                    } else {
                                        Color32::GRAY
                                    };
                                    ui.label(RichText::new(output.status.label()).color(color));
                                });
                            });
                            ui.add_space(6.0);

                            match &mut output.sink {
                                OutputSink::Rtmp { server, key } => {
                                    ui.horizontal(|ui| {
                                        ui.label("Server:");
                                        ui.add(egui::TextEdit::singleline(server).desired_width(220.0));
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label("Key:");
                                        ui.add(egui::TextEdit::singleline(key).password(true).desired_width(220.0));
                                    });
                                }
                                OutputSink::File { path } => {
                                    ui.horizontal(|ui| {
                                        ui.label("Path:");
                                        ui.add(egui::TextEdit::singleline(path).desired_width(220.0));
                                    });
                                }
                                OutputSink::VirtualCam => {
                                    ui.label("Virtual Camera");
                                }
                            }

                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.label("Bitrate:");
                                ui.add(egui::DragValue::new(&mut output.encoder.bitrate).range(100..=50000).suffix(" kbps"));
                            });
                            ui.add_space(4.0);
                            let mut independent = matches!(output.encoder.mode, EncoderMode::Independent);
                            if ui.checkbox(&mut independent, "Independent encoder").changed() {
                                output.encoder.mode = if independent { EncoderMode::Independent } else { EncoderMode::Shared };
                            }

                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                let btn = if output.status.is_live() { "Stop" } else { "Start" };
                                if ui.button(btn).clicked() {
                                    if output.status.is_live() {
                                        output.stop();
                                    } else {
                                        let _ = output.start();
                                    }
                                }
                                if ui.button("Remove").clicked() {
                                    to_remove = Some(i);
                                }
                            });
                        });
                    ui.add_space(8.0);
                }

                if let Some(i) = to_remove {
                    self.outputs.remove(i);
                }

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("+ Twitch").clicked() {
                        self.outputs.push(Output::rtmp("Twitch", "rtmp://live.twitch.tv/app", "", 6000, false));
                    }
                    if ui.button("+ YouTube").clicked() {
                        self.outputs.push(Output::rtmp("YouTube", "rtmp://a.rtmp.youtube.com/live2", "", 6000, false));
                    }
                    if ui.button("+ Custom RTMP").clicked() {
                        self.outputs.push(Output::rtmp("Custom RTMP", "", "", 6000, false));
                    }
                    if ui.button("+ Recording").clicked() {
                        self.outputs.push(Output::file("Recording", "", 6000, false));
                    }
                });
            }
