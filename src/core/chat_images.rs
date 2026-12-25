//! Images for the Multistream Chat sources (emotes, emoji, every frame of
//! animated ones) and chatters' pronouns: each fetched once in the
//! background, a few at a time, and kept for every source.

use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const MAX_FETCHES: usize = 6;
const MAX_BYTES: usize = 4 << 20;
/// Largest side kept (giant emotes are drawn up to ~200 px).
const MAX_SIDE: u32 = 224;
const MAX_IMAGES: usize = 3000;
const MAX_FRAMES: usize = 80;

/// One frame: straight-alpha RGBA.
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
    /// Seconds shown.
    pub delay: f32,
}

pub struct Anim {
    pub frames: Vec<Frame>,
    /// Length of one loop (0: a still image).
    pub total: f32,
}

impl Anim {
    pub fn animated(&self) -> bool {
        self.frames.len() > 1 && self.total > 0.0
    }

    /// The frame showing `t` seconds in.
    pub fn at(&self, t: f64) -> &Frame {
        if !self.animated() {
            return &self.frames[0];
        }
        let mut t = (t % self.total as f64) as f32;
        for f in &self.frames {
            if t < f.delay {
                return f;
            }
            t -= f.delay;
        }
        &self.frames[0]
    }
}

enum Slot {
    Waiting,
    Ready(Arc<Anim>),
    Failed,
}

#[derive(Default)]
struct Cache {
    slots: HashMap<String, Slot>,
    queue: VecDeque<String>,
    loading: usize,
    /// Pronouns: login → shown text ("" none), None while asking.
    pronouns: HashMap<String, Option<String>>,
    /// Pronoun id → "He/Him".
    pronoun_names: Option<HashMap<String, (String, String, bool)>>,
    names_asked: bool,
    /// Avatars: "t:login" / "k:slug" → picture URL ("" none), None while asking.
    avatars: HashMap<String, Option<String>>,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);
/// Bumped whenever something finished loading.
static GENERATION: AtomicU64 = AtomicU64::new(0);

pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// Tests: an image and a chatter's picture, as if loaded.
#[cfg(test)]
pub fn put(url: &str, frame: Frame, avatar_of: Option<&str>) {
    with(|c| {
        c.slots.insert(url.to_string(), Slot::Ready(Arc::new(Anim { frames: vec![frame], total: 0.0 })));
        if let Some(key) = avatar_of {
            c.avatars.insert(key.to_string(), Some(url.to_string()));
        }
    });
}

/// Something cards wait for arrived (draw them again).
pub fn bump_generation() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

fn with<R>(f: impl FnOnce(&mut Cache) -> R) -> R {
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Cache::default))
}

/// The image, once loaded (asks for it the first time). `Err` when it
/// can't be loaded (show the text instead).
pub fn get(url: &str) -> Result<Option<Arc<Anim>>, ()> {
    let start = with(|c| match c.slots.get(url) {
        Some(Slot::Ready(a)) => Err(Ok(Some(a.clone()))),
        Some(Slot::Failed) => Err(Err(())),
        Some(Slot::Waiting) => Err(Ok(None)),
        None => {
            if c.slots.len() >= MAX_IMAGES {
                return Err(Err(()));
            }
            c.slots.insert(url.to_string(), Slot::Waiting);
            c.queue.push_back(url.to_string());
            Ok(())
        }
    });
    match start {
        Err(r) => r,
        Ok(()) => {
            pump();
            Ok(None)
        }
    }
}

/// Start waiting downloads, up to `MAX_FETCHES` at once.
fn pump() {
    loop {
        let next = with(|c| {
            if c.loading >= MAX_FETCHES {
                return None;
            }
            let url = c.queue.pop_front()?;
            c.loading += 1;
            Some(url)
        });
        let Some(url) = next else {
            return;
        };
        let spawned = std::thread::Builder::new()
            .name("chat image".into())
            .spawn(move || {
                let anim = super::http::get_bytes(&url, MAX_BYTES)
                    .ok()
                    .and_then(|b| decode(&b));
                with(|c| {
                    c.loading -= 1;
                    c.slots.insert(
                        url,
                        match anim {
                            Some(a) => Slot::Ready(Arc::new(a)),
                            None => Slot::Failed,
                        },
                    );
                });
                GENERATION.fetch_add(1, Ordering::Relaxed);
                pump();
            });
        if spawned.is_err() {
            with(|c| c.loading -= 1);
            return;
        }
    }
}

fn frame(mut img: image::RgbaImage, delay: f32) -> Frame {
    if img.width() > MAX_SIDE || img.height() > MAX_SIDE {
        let s = MAX_SIDE as f32 / img.width().max(img.height()) as f32;
        let (w, h) = (
            ((img.width() as f32 * s).round() as u32).max(1),
            ((img.height() as f32 * s).round() as u32).max(1),
        );
        img = image::imageops::resize(&img, w, h, image::imageops::FilterType::Triangle);
    }
    Frame {
        w: img.width(),
        h: img.height(),
        rgba: img.into_raw(),
        delay,
    }
}

fn animation(frames: image::Frames) -> Option<Anim> {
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
        out.push(frame(chunk[0].0.clone(), secs));
    }
    let total = if out.len() > 1 {
        out.iter().map(|f| f.delay).sum()
    } else {
        0.0
    };
    Some(Anim { frames: out, total })
}

fn decode(bytes: &[u8]) -> Option<Anim> {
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
    let f = frame(img.to_rgba8(), 0.0);
    (f.w > 0 && f.h > 0).then(|| Anim {
        frames: vec![f],
        total: 0.0,
    })
}

// ---- Pronouns (pronouns.alejo.io, what Twitch chat extensions use) ----------

const PRONOUNS: &str = "https://api.pronouns.alejo.io/v1";

fn get_json(url: &str) -> Option<serde_json::Value> {
    let r = super::http::request("GET", url, &[("Accept", "application/json")], None).ok()?;
    r.ok().then(|| r.json())
}

/// A chatter's picture URL, once known (`Some("")`: none). Twitch from
/// api.ivr.fi (public), Kick from its channel page; YouTube sends it with
/// each message. Looked up once per chatter.
pub fn avatar(platform: super::chat::Platform, login: &str) -> Option<String> {
    use super::chat::Platform;
    let login = login.to_lowercase();
    let prefix = match platform {
        Platform::Twitch => "t",
        Platform::Kick => "k",
        Platform::YouTube => return Some(String::new()),
    };
    if login.is_empty() || !login.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Some(String::new());
    }
    let key = format!("{prefix}:{login}");
    let ask = with(|c| match c.avatars.get(&key) {
        Some(known) => Err(known.clone()),
        None if c.avatars.len() > 5000 => Err(Some(String::new())),
        None => {
            c.avatars.insert(key.clone(), None);
            Ok(())
        }
    });
    if let Err(known) = ask {
        return known;
    }
    std::thread::spawn(move || {
        let url = match platform {
            Platform::Twitch => get_json(&format!("https://api.ivr.fi/v2/twitch/user?login={login}"))
                .and_then(|v| v[0]["logo"].as_str().map(str::to_string))
                // The small size (70 px) is plenty.
                .map(|u| u.replace("-300x300.", "-70x70."))
                .unwrap_or_default(),
            _ => super::chat::kick_avatar(&login.replace('_', "-")).unwrap_or_default(),
        };
        with(|c| c.avatars.insert(key, Some(url)));
        GENERATION.fetch_add(1, Ordering::Relaxed);
    });
    None
}

/// A Twitch chatter's pronouns ("She/Her"), once known; `Some("")` when
/// they haven't set any.
pub fn pronouns(login: &str) -> Option<String> {
    let login = login.to_lowercase();
    if login.is_empty()
        || !login
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Some(String::new());
    }
    let (known, ask_names, ask_user) = with(|c| {
        let ask_names = !c.names_asked;
        c.names_asked = true;
        match c.pronouns.get(&login) {
            Some(Some(p)) => (Some(Some(p.clone())), ask_names, false),
            Some(None) => (Some(None), ask_names, false),
            None => {
                if c.pronouns.len() > 5000 {
                    return (Some(Some(String::new())), ask_names, false);
                }
                c.pronouns.insert(login.clone(), None);
                (None, ask_names, true)
            }
        }
    });
    if ask_names {
        std::thread::spawn(|| {
            let mut names = HashMap::new();
            if let Some(v) = get_json(&format!("{PRONOUNS}/pronouns")) {
                for (id, p) in v.as_object().into_iter().flatten() {
                    names.insert(
                        id.clone(),
                        (
                            p["subject"].as_str().unwrap_or_default().to_string(),
                            p["object"].as_str().unwrap_or_default().to_string(),
                            p["singular"].as_bool().unwrap_or(false),
                        ),
                    );
                }
            }
            with(|c| c.pronoun_names = Some(names));
            GENERATION.fetch_add(1, Ordering::Relaxed);
        });
    }
    if ask_user {
        let l = login.clone();
        std::thread::spawn(move || {
            let ids = get_json(&format!("{PRONOUNS}/users/{l}")).map(|v| {
                (
                    v["pronoun_id"].as_str().unwrap_or_default().to_string(),
                    v["alt_pronoun_id"].as_str().map(str::to_string),
                )
            });
            // Wait (a little) for the names list.
            for _ in 0..50 {
                if with(|c| c.pronoun_names.is_some()) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let text = with(|c| {
                let names = c.pronoun_names.as_ref();
                match (&ids, names) {
                    (Some((id, alt)), Some(n)) => match n.get(id) {
                        Some((s, _, true)) => s.clone(),
                        Some((s, o, false)) => match alt.as_ref().and_then(|a| n.get(a)) {
                            Some((s2, _, _)) => format!("{s}/{s2}"),
                            None => format!("{s}/{o}"),
                        },
                        None => String::new(),
                    },
                    _ => String::new(),
                }
            });
            with(|c| c.pronouns.insert(l, Some(text)));
            GENERATION.fetch_add(1, Ordering::Relaxed);
        });
    }
    known.flatten()
}

#[cfg(test)]
mod avatar_tests {
    /// Looks up two public accounts' pictures (network).
    #[test]
    #[ignore]
    fn looks_up_avatars() {
        use crate::core::chat::Platform;
        for (p, login) in [(Platform::Twitch, "twitch"), (Platform::Kick, "kick")] {
            let mut url = super::avatar(p, login);
            for _ in 0..100 {
                if url.is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
                url = super::avatar(p, login);
            }
            let url = url.unwrap_or_default();
            println!("{p:?}: found {}, https {}", !url.is_empty(), url.starts_with("https://"));
        }
    }
}
