// Drop this into the Panel::Preview match arm

            Panel::Preview => {
                ui.vertical_centered(|ui| {
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("Program Preview")
                            .size(24.0)
                            .color(Color32::from_rgb(180, 180, 180)),
                    );
                    ui.add_space(4.0);
                    let desc = self.compositor.preview_description();
                    ui.label(RichText::new(desc).weak());
                    ui.add_space(8.0);

                    if let Some(scene) = self.compositor.current_scene() {
                        if let Some(item) = scene.items.iter().find(|i| i.visible && i.source.active) {
                            if let Some(pixels) = &item.source.latest_pixels {
                                if let Ok(buf) = pixels.lock() {
                                    if !buf.is_empty() {
                                        let w = item.source.last_frame.as_ref().map(|f| f.width as usize).unwrap_or(320);
                                        let h = item.source.last_frame.as_ref().map(|f| f.height as usize).unwrap_or(180);
                                        if buf.len() >= w * h * 4 {
                                            let mut rgba = Vec::with_capacity(w * h * 4);
                                            for chunk in buf.chunks_exact(4).take(w * h) {
                                                rgba.extend_from_slice(&[chunk[2], chunk[1], chunk[0], chunk[3]]);
                                            }
                                            let color_image = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
                                            let texture = ui.ctx().load_texture(
                                                "preview",
                                                color_image,
                                                egui::TextureOptions::LINEAR,
                                            );
                                            let size = egui::vec2(320.0, 320.0 * (h as f32 / w.max(1) as f32));
                                            ui.image((texture.id(), size));
                                        }
                                    }
                                }
                            }
                        }
                    }

                    ui.add_space(8.0);
                    ui.label(RichText::new("Tip: Drag panel tabs to undock them into floating windows.").small().weak());
                });
            }
