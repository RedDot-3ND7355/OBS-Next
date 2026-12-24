//! Chat images (emotes, badges, emoji): each URL fetched once in the
//! background (a few at a time), decoded (PNG / GIF / WebP, every frame of
//! animated ones) and kept as textures.

use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::sync::mpsc::{channel, Receiver, Sender};

/// Downloads at the same time.
const MAX_FETCHES: usize = 6;
/// Largest file accepted, and largest side kept (bigger ones are scaled).
const MAX_BYTES: usize = 4 << 20;
const MAX_SIDE: u32 = 112;
/// Different images remembered; past this, new ones show as text.
const MAX_EMOTES: usize = 4000;
/// Frames kept of an animation (longer ones skip frames, same speed).
const MAX_FRAMES: usize = 60;

/// Decoded frames: images and how long each shows (seconds).
type Frames = Vec<(egui::ColorImage, f32)>;

enum Slot {
    Waiting,
    Loading,
    Ready {
        frames: Vec<(egui::TextureHandle, f32)>,
        /// Length of one loop (0: still image).
        total: f32,
        size: [f32; 2],
    },
    Failed,
}

type Fetched = (String, Option<Frames>);

pub(crate) struct EmoteCache {
    slots: HashMap<String, Slot>,
    queue: VecDeque<String>,
    loading: usize,
    tx: Sender<Fetched>,
    rx: Receiver<Fetched>,
    /// The frame's time (seconds), from `poll`.
    now: f64,
    /// Play animations (else their first frame).
    pub animate: bool,
    /// An animation was shown since `take_next_change`: its next frame is
    /// due in this many seconds.
    next_change: Option<f32>,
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
            now: 0.0,
            animate: true,
            next_change: None,
        }
    }
}

impl EmoteCache {
    /// The image's texture now (animations move on with time) and its size
    /// in pixels, once loaded; asks for it the first time.
    pub fn get(&mut self, url: &str) -> Option<(egui::TextureId, [f32; 2])> {
        match self.slots.get(url) {
            Some(Slot::Ready {
                frames,
                total,
                size,
            }) => {
                if *total <= 0.0 || !self.animate || frames.len() < 2 {
                    return Some((frames[0].0.id(), *size));
                }
                let mut t = (self.now % *total as f64) as f32;
                for (tex, d) in frames {
                    if t < *d {
                        let left = *d - t;
                        self.next_change = Some(self.next_change.map_or(left, |n| n.min(left)));
                        return Some((tex.id(), *size));
                    }
                    t -= d;
                }
                Some((frames[0].0.id(), *size))
            }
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

    /// When an animation shown since the last call next changes (seconds).
    pub fn take_next_change(&mut self) -> Option<f32> {
        self.next_change.take()
    }

    /// Take finished downloads (as textures) and start waiting ones.
    pub fn poll(&mut self, ctx: &egui::Context) {
        self.now = ctx.input(|i| i.time);
        while let Ok((url, frames)) = self.rx.try_recv() {
            self.loading = self.loading.saturating_sub(1);
            let slot = match frames {
                Some(frames) if !frames.is_empty() => {
                    let size = [frames[0].0.size[0] as f32, frames[0].0.size[1] as f32];
                    let total: f32 = if frames.len() > 1 {
                        frames.iter().map(|f| f.1).sum()
                    } else {
                        0.0
                    };
                    let frames = frames
                        .into_iter()
                        .enumerate()
                        .map(|(i, (img, d))| {
                            let tex = ctx.load_texture(
                                format!("emote {url} {i}"),
                                img,
                                egui::TextureOptions::LINEAR,
                            );
                            (tex, d)
                        })
                        .collect();
                    Slot::Ready {
                        frames,
                        total,
                        size,
                    }
                }
                _ => Slot::Failed,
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
                    let frames = crate::core::http::get_bytes(&url, MAX_BYTES)
                        .ok()
                        .and_then(|b| decode(&b));
                    let _ = tx.send((url, frames));
                    ctx.request_repaint();
                });
            if started.is_err() {
                self.loading -= 1;
            }
        }
    }
}

fn to_color_image(mut img: image::RgbaImage) -> Option<egui::ColorImage> {
    if img.width() > MAX_SIDE || img.height() > MAX_SIDE {
        let s = MAX_SIDE as f32 / img.width().max(img.height()) as f32;
        let (w, h) = (
            ((img.width() as f32 * s).round() as u32).max(1),
            ((img.height() as f32 * s).round() as u32).max(1),
        );
        img = image::imageops::resize(&img, w, h, image::imageops::FilterType::Triangle);
    }
    let (w, h) = (img.width() as usize, img.height() as usize);
    (w > 0 && h > 0).then(|| egui::ColorImage::from_rgba_unmultiplied([w, h], img.as_raw()))
}

/// Every frame of an animation (at most `MAX_FRAMES`: longer ones keep
/// every n-th frame, each shown for the frames it stands for).
fn animation(frames: image::Frames) -> Option<Frames> {
    let mut all = Vec::new();
    for f in frames.take(1000) {
        let f = f.ok()?;
        let (n, d) = f.delay().numer_denom_ms();
        let ms = if d == 0 { 100.0 } else { n as f32 / d as f32 };
        // Browsers show very short delays as 100 ms.
        let secs = if ms <= 10.0 { 0.1 } else { ms / 1000.0 };
        all.push((f.into_buffer(), secs));
    }
    if all.is_empty() {
        return None;
    }
    let step = all.len().div_ceil(MAX_FRAMES);
    let mut out = Vec::new();
    for chunk in all.chunks(step) {
        let secs: f32 = chunk.iter().map(|c| c.1).sum();
        out.push((to_color_image(chunk[0].0.clone())?, secs));
    }
    Some(out)
}

/// Decode an image file: all frames of an animated GIF / WebP.
fn decode(bytes: &[u8]) -> Option<Frames> {
    use image::AnimationDecoder;
    match image::guess_format(bytes).ok()? {
        image::ImageFormat::Gif => {
            let d = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).ok()?;
            return animation(d.into_frames());
        }
        image::ImageFormat::WebP => {
            let d = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
            if d.has_animation() {
                return animation(d.into_frames());
            }
        }
        _ => {}
    }
    let img = image::load_from_memory(bytes).ok()?;
    Some(vec![(to_color_image(img.to_rgba8())?, 0.0)])
}
