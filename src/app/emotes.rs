//! Chat emote images: each URL fetched once in the background (a few at a
//! time), decoded (PNG / GIF / WebP, first frame) and kept as a texture.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{channel, Receiver, Sender};

/// Downloads at the same time.
const MAX_FETCHES: usize = 4;
/// Largest file accepted, and largest side kept (bigger ones are scaled).
const MAX_BYTES: usize = 2 << 20;
const MAX_SIDE: u32 = 112;
/// Different emotes remembered; past this, new ones show as text.
const MAX_EMOTES: usize = 4000;

enum Slot {
    Waiting,
    Loading,
    Ready(egui::TextureHandle, [f32; 2]),
    Failed,
}

type Fetched = (String, Option<egui::ColorImage>);

pub(crate) struct EmoteCache {
    slots: HashMap<String, Slot>,
    queue: VecDeque<String>,
    loading: usize,
    tx: Sender<Fetched>,
    rx: Receiver<Fetched>,
}

impl Default for EmoteCache {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            slots: HashMap::new(),
            queue: VecDeque::new(),
            loading: 0,
            tx,
            rx,
        }
    }
}

impl EmoteCache {
    /// The emote's texture and size in pixels, once loaded; asks for it the
    /// first time.
    pub fn get(&mut self, url: &str) -> Option<(egui::TextureId, [f32; 2])> {
        match self.slots.get(url) {
            Some(Slot::Ready(t, size)) => Some((t.id(), *size)),
            Some(_) => None,
            None => {
                if self.slots.len() < MAX_EMOTES {
                    self.slots.insert(url.to_string(), Slot::Waiting);
                    self.queue.push_back(url.to_string());
                }
                None
            }
        }
    }

    /// Take finished downloads (as textures) and start waiting ones.
    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok((url, image)) = self.rx.try_recv() {
            self.loading = self.loading.saturating_sub(1);
            let slot = match image {
                Some(img) => {
                    let size = [img.size[0] as f32, img.size[1] as f32];
                    let tex =
                        ctx.load_texture(format!("emote {url}"), img, egui::TextureOptions::LINEAR);
                    Slot::Ready(tex, size)
                }
                None => Slot::Failed,
            };
            self.slots.insert(url, slot);
        }
        while self.loading < MAX_FETCHES {
            let Some(url) = self.queue.pop_front() else {
                break;
            };
            self.loading += 1;
            self.slots.insert(url.clone(), Slot::Loading);
            let (tx, ctx) = (self.tx.clone(), ctx.clone());
            let started = std::thread::Builder::new()
                .name("emote".into())
                .spawn(move || {
                    let image = fetch(&url);
                    let _ = tx.send((url, image));
                    ctx.request_repaint();
                });
            if started.is_err() {
                self.loading -= 1;
            }
        }
    }
}

/// Download and decode one emote (None: it can't be shown).
fn fetch(url: &str) -> Option<egui::ColorImage> {
    let bytes = crate::core::http::get_bytes(url, MAX_BYTES).ok()?;
    let mut img = image::load_from_memory(&bytes).ok()?;
    if img.width() > MAX_SIDE || img.height() > MAX_SIDE {
        img = img.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Triangle);
    }
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width() as usize, rgba.height() as usize);
    (w > 0 && h > 0).then(|| egui::ColorImage::from_rgba_unmultiplied([w, h], rgba.as_raw()))
}
