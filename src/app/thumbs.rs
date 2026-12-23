//! Scene thumbnails kept between runs.
//!
//! The engine draws a scene's thumbnail only once the scene has been on
//! Program or Preview, so after a restart every card would be blank. On
//! exit the drawn ones are saved as small PNGs
//! (`thumbnails/<collection>/<scene>.png` in the config folder, names
//! hex-encoded so any scene name is a valid file name); at startup, and
//! when another collection is opened, they are loaded and shown until the
//! scene draws a fresh one.

use super::ObsNextApp;
use std::collections::HashMap;
use std::path::PathBuf;

/// The saved thumbnails of one collection, as egui textures.
#[derive(Default)]
pub(super) struct SavedThumbs {
    /// The collection these are for (`None` until loaded).
    collection: Option<String>,
    textures: HashMap<String, egui::TextureHandle>,
}

/// A name as a file stem: its UTF-8 bytes in hex.
fn stem(name: &str) -> String {
    name.bytes().map(|b| format!("{b:02x}")).collect()
}

fn file_name(scene: &str) -> String {
    format!("{}.png", stem(scene))
}

fn dir(collection: &str) -> PathBuf {
    crate::app_config_dir()
        .join("thumbnails")
        .join(stem(collection))
}

/// An RGBA8 PNG (as `Engine::save_thumbnails` writes them).
fn load_png(path: &std::path::Path) -> Option<egui::ColorImage> {
    let file = std::fs::File::open(path).ok()?;
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = decoder.read_info().ok()?;
    let (w, h) = (reader.info().width, reader.info().height);
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return None;
    }
    let mut buf = vec![0u8; w as usize * h as usize * 4];
    let out = reader.next_frame(&mut buf).ok()?;
    if out.color_type != png::ColorType::Rgba || out.bit_depth != png::BitDepth::Eight {
        return None;
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        &buf,
    ))
}

impl ObsNextApp {
    /// Load the active collection's saved thumbnails (once per collection).
    pub(super) fn load_saved_thumbnails(&mut self, ctx: &egui::Context) {
        if self.saved_thumbs.collection.as_deref() == Some(self.collection_name.as_str()) {
            return;
        }
        self.saved_thumbs.collection = Some(self.collection_name.clone());
        self.saved_thumbs.textures.clear();
        let dir = dir(&self.collection_name);
        // Only thumbnails at the current canvas shape (an old aspect would
        // look stretched on the card).
        let (cw, ch) = crate::core::video::canvas();
        let aspect = cw.max(1) as f32 / ch.max(1) as f32;
        for scene in &self.compositor.scenes {
            let Some(image) = load_png(&dir.join(file_name(&scene.name))) else {
                continue;
            };
            let [w, h] = image.size;
            if ((w as f32 / h as f32) / aspect - 1.0).abs() > 0.02 {
                continue;
            }
            let tex = ctx.load_texture(
                format!("saved thumbnail {}", scene.name),
                image,
                egui::TextureOptions::LINEAR,
            );
            self.saved_thumbs.textures.insert(scene.name.clone(), tex);
        }
    }

    /// A scene's thumbnail saved last run (until it draws a fresh one).
    pub(super) fn saved_thumbnail(&self, scene: &str) -> Option<egui::TextureId> {
        self.saved_thumbs.textures.get(scene).map(|t| t.id())
    }

    /// Save the thumbnails drawn this run (on exit).
    pub(super) fn save_thumbnails(&self) {
        let Some(engine) = self.engine.as_ref() else {
            return;
        };
        let dir = dir(&self.collection_name);
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let scenes: Vec<&str> = self
            .compositor
            .scenes
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        engine.save_thumbnails(&dir, &scenes, file_name);
    }
}
