            Panel::Scenes => {
                ui.heading("Scenes");
                ui.separator();
                ui.add_space(4.0);

                let current = self.compositor.program_scene;
                for (i, scene) in self.compositor.scenes.iter().enumerate() {
                    let selected = current == Some(i);
                    let bg = if selected {
                        Color32::from_rgb(0, 212, 255).linear_multiply(0.15)
                    } else {
                        Color32::from_rgb(40, 40, 40)
                    };

                    let response = egui::Frame::none()
                        .fill(bg)
                        .rounding(Rounding::same(6.0))
                        .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let text = if selected {
                                    RichText::new(&scene.name)
                                        .color(Color32::from_rgb(0, 212, 255))
                                        .strong()
                                } else {
                                    RichText::new(&scene.name)
                                };
                                ui.label(text);
                            });
                        });

                    if response.response.clicked() {
                        self.compositor.set_program(i);
                    }
                    ui.add_space(4.0);
                }

                ui.add_space(8.0);
                if ui.button("+ Add Scene").clicked() {
                    self.compositor.add_scene(Scene::new("New Scene"));
                }
            }
            Panel::Sources => {
                ui.heading("Sources");
                ui.separator();
                ui.add_space(4.0);

                if let Some(scene) = self.compositor.current_scene() {
                    if scene.items.is_empty() {
                        ui.label(RichText::new("No sources in this scene").weak());
                    } else {
                        for item in &scene.items {
                            egui::Frame::none()
                                .fill(Color32::from_rgb(40, 40, 40))
                                .rounding(Rounding::same(6.0))
                                .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(&item.source.name);
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            let kind_label = match &item.source.kind {
                                                CaptureKind::Display { .. } => "Display",
                                                CaptureKind::Window { .. } => "Window",
                                                CaptureKind::Camera { .. } => "Camera",
                                                CaptureKind::Browser { .. } => "Browser",
                                                CaptureKind::Image { .. } => "Image",
                                            };
                                            ui.label(RichText::new(kind_label).small().weak());
                                        });
                                    });
                                });
                            ui.add_space(4.0);
                        }
                    }
                }

                ui.add_space(8.0);
                if ui.button("+ Add Source").clicked() {}
            }
