//! What chat shows beyond the platforms' own data, like the StreamElements
//! dock or the browser extensions do: BTTV, FFZ and 7TV emotes (any word
//! that is one of their names), Twitch badge images, and Unicode emoji as
//! Twemoji images (egui has no colour emoji font).

use super::chat::{ChatMessage, Emote, Platform};
use super::http::request;
use std::collections::HashMap;

/// A BTTV / FFZ / 7TV emote.
#[derive(Clone, Debug, PartialEq)]
pub struct ThirdEmote {
    pub url: String,
    /// Drawn over the emote before it (hats, effects…).
    pub zero_width: bool,
    /// "7TV", "BTTV" or "FFZ".
    pub source: &'static str,
}

/// Emote name → emote.
pub type EmoteMap = HashMap<String, ThirdEmote>;

/// Badge "set/version" ("subscriber/12") → (image URL, title).
pub type Badges = HashMap<String, (String, String)>;

/// BTTV's overlay emotes (its API doesn't mark them).
const BTTV_ZERO_WIDTH: &[&str] = &[
    "SoSnowy", "IceCold", "SantaHat", "TopHat", "ReinDeer", "CandyCane", "cvMask", "cvHazmat",
];

fn get_json(url: &str) -> Option<serde_json::Value> {
    let r = request("GET", url, &[("Accept", "application/json")], None).ok()?;
    r.ok().then(|| r.json())
}

/// Ids that go into URLs: letters, digits, '_' and '-' only.
fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() < 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn add_bttv(out: &mut EmoteMap, list: &serde_json::Value) {
    for e in list.as_array().into_iter().flatten() {
        let (Some(id), Some(code)) = (e["id"].as_str(), e["code"].as_str()) else {
            continue;
        };
        if !safe_id(id) {
            continue;
        }
        out.entry(code.to_string()).or_insert(ThirdEmote {
            url: format!("https://cdn.betterttv.net/emote/{id}/2x"),
            zero_width: BTTV_ZERO_WIDTH.contains(&code) || e["modifier"].as_bool() == Some(true),
            source: "BTTV",
        });
    }
}

/// FFZ through BTTV's cache (same list shape, images given).
fn add_ffz(out: &mut EmoteMap, list: &serde_json::Value) {
    for e in list.as_array().into_iter().flatten() {
        let Some(code) = e["code"].as_str() else {
            continue;
        };
        let img = &e["images"];
        let Some(url) = img["2x"].as_str().or(img["1x"].as_str()) else {
            continue;
        };
        if !url.starts_with("https://") {
            continue;
        }
        out.entry(code.to_string()).or_insert(ThirdEmote {
            url: url.to_string(),
            zero_width: e["modifier"].as_bool() == Some(true),
            source: "FFZ",
        });
    }
}

/// A 7TV emote set's emotes.
fn add_7tv(out: &mut EmoteMap, set: &serde_json::Value) {
    for e in set["emotes"].as_array().into_iter().flatten() {
        let (Some(name), Some(id)) = (e["name"].as_str(), e["id"].as_str()) else {
            continue;
        };
        if !safe_id(id) {
            continue;
        }
        let flags = e["flags"].as_u64().unwrap_or(0);
        let data_flags = e["data"]["flags"].as_u64().unwrap_or(0);
        out.entry(name.to_string()).or_insert(ThirdEmote {
            url: format!("https://cdn.7tv.app/emote/{id}/2x.webp"),
            zero_width: flags & 1 != 0 || data_flags & 256 != 0,
            source: "7TV",
        });
    }
}

/// Everyone's emotes (7TV first: it wins a name used by several).
pub fn global_emotes() -> EmoteMap {
    let mut out = EmoteMap::new();
    if let Some(v) = get_json("https://7tv.io/v3/emote-sets/global") {
        add_7tv(&mut out, &v);
    }
    if let Some(v) = get_json("https://api.betterttv.net/3/cached/emotes/global") {
        add_bttv(&mut out, &v);
    }
    if let Some(v) = get_json("https://api.betterttv.net/3/cached/frankerfacez/emotes/global") {
        add_ffz(&mut out, &v);
    }
    out
}

/// A Twitch channel's own emotes on the three services.
pub fn channel_emotes(room_id: &str) -> EmoteMap {
    let mut out = EmoteMap::new();
    if !room_id.chars().all(|c| c.is_ascii_digit()) || room_id.is_empty() {
        return out;
    }
    if let Some(v) = get_json(&format!("https://7tv.io/v3/users/twitch/{room_id}")) {
        add_7tv(&mut out, &v["emote_set"]);
    }
    if let Some(v) = get_json(&format!(
        "https://api.betterttv.net/3/cached/users/twitch/{room_id}"
    )) {
        add_bttv(&mut out, &v["channelEmotes"]);
        add_bttv(&mut out, &v["sharedEmotes"]);
    }
    if let Some(v) = get_json(&format!(
        "https://api.betterttv.net/3/cached/frankerfacez/users/twitch/{room_id}"
    )) {
        add_ffz(&mut out, &v);
    }
    out
}

/// Badge sets (Helix's `data` or IVR's top-level list: same shape).
fn add_badges(out: &mut Badges, v: &serde_json::Value) {
    let list = if v["data"].is_array() { &v["data"] } else { v };
    for set in list.as_array().into_iter().flatten() {
        let Some(set_id) = set["set_id"].as_str() else {
            continue;
        };
        for ver in set["versions"].as_array().into_iter().flatten() {
            let (Some(id), Some(url)) = (ver["id"].as_str(), ver["image_url_2x"].as_str()) else {
                continue;
            };
            if !url.starts_with("https://") {
                continue;
            }
            let title = ver["title"].as_str().unwrap_or(set_id).to_string();
            out.insert(format!("{set_id}/{id}"), (url.to_string(), title));
        }
    }
}

/// Twitch's badge images: global, then the channel's own (sub and bits
/// badges) over them. Through Twitch when signed in, else IVR's public
/// mirror of the same data.
pub fn badges(room_id: &str, helix: Option<&super::twitch::Helix>) -> Badges {
    let mut out = Badges::new();
    let digits = !room_id.is_empty() && room_id.chars().all(|c| c.is_ascii_digit());
    if let Some(h) = helix {
        if let Ok(v) = h.get("chat/badges/global") {
            add_badges(&mut out, &v);
        }
        if digits {
            if let Ok(v) = h.get(&format!("chat/badges?broadcaster_id={room_id}")) {
                add_badges(&mut out, &v);
            }
        }
    }
    if out.is_empty() {
        if let Some(v) = get_json("https://api.ivr.fi/v2/twitch/badges/global") {
            add_badges(&mut out, &v);
        }
        if digits {
            if let Some(v) = get_json(&format!(
                "https://api.ivr.fi/v2/twitch/badges/channel?id={room_id}"
            )) {
                add_badges(&mut out, &v);
            }
        }
    }
    out
}

// ---- Emoji ------------------------------------------------------------------

/// Pictographs that are emoji on their own.
fn is_pictograph(c: char) -> bool {
    matches!(c as u32,
        0x1F000..=0x1FAFF   // emoticons, symbols, transport, flags, …
        | 0x2600..=0x27BF   // misc symbols, dingbats
        | 0x2B50 | 0x2B55 | 0x2B1B | 0x2B1C | 0x2B05..=0x2B07
        | 0x231A | 0x231B | 0x23E9..=0x23F3 | 0x23F8..=0x23FA
        | 0x3030 | 0x303D | 0x3297 | 0x3299)
}

/// Text symbols that are emoji only with U+FE0F after them (©, ™, ↔…).
fn is_text_symbol(c: char) -> bool {
    matches!(c as u32,
        0xA9 | 0xAE | 0x203C | 0x2049 | 0x2122 | 0x2139 | 0x2194..=0x21AA
        | 0x2328 | 0x23CF | 0x24C2 | 0x25AA..=0x25FE | 0x2934 | 0x2935)
}

fn is_modifier(c: char) -> bool {
    matches!(c as u32, 0x1F3FB..=0x1F3FF | 0xFE0F | 0x20E3 | 0xE0020..=0xE007F)
}

fn is_regional(c: char) -> bool {
    (0x1F1E6..=0x1F1FF).contains(&(c as u32))
}

/// Emoji in `text`: byte ranges and their Twemoji image.
pub fn emoji(text: &str) -> Vec<(usize, usize, String)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let (start, c) = chars[i];
        let next = chars.get(i + 1).map(|x| x.1);
        let keycap = matches!(c, '0'..='9' | '#' | '*')
            && (next == Some('\u{20E3}')
                || (next == Some('\u{FE0F}') && chars.get(i + 2).map(|x| x.1) == Some('\u{20E3}')));
        let begins = is_pictograph(c)
            || keycap
            || (is_text_symbol(c) && next == Some('\u{FE0F}'));
        if !begins {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        if is_regional(c) {
            // Flags are pairs of letters.
            if next.is_some_and(is_regional) {
                j += 1;
            }
        } else {
            loop {
                match chars.get(j).map(|x| x.1) {
                    Some(m) if is_modifier(m) => j += 1,
                    // Joined sequences (family, profession…).
                    Some('\u{200D}') if chars.get(j + 1).is_some_and(|x| is_pictograph(x.1)) => {
                        j += 2
                    }
                    _ => break,
                }
            }
        }
        let end = chars.get(j).map(|x| x.0).unwrap_or(text.len());
        let seq = &text[start..end];
        let joined = seq.contains('\u{200D}');
        let code: Vec<String> = seq
            .chars()
            // Twemoji names drop U+FE0F unless the sequence is joined.
            .filter(|&ch| joined || ch != '\u{FE0F}')
            .map(|ch| format!("{:x}", ch as u32))
            .collect();
        out.push((
            start,
            end,
            format!(
                "https://cdn.jsdelivr.net/gh/jdecked/twemoji@15.1.0/assets/72x72/{}.png",
                code.join("-")
            ),
        ));
        i = j;
    }
    out
}

/// Add the words that are BTTV / FFZ / 7TV emotes (Twitch only) and the
/// emoji to a message's emotes. `sets` are searched in order (the
/// channel's own first).
pub fn enrich(m: &mut ChatMessage, sets: &[&EmoteMap]) {
    let taken = |emotes: &[Emote], a: usize, b: usize| {
        emotes.iter().any(|e| a < e.end && e.start < b)
    };
    let mut added = Vec::new();
    if m.platform == Platform::Twitch && sets.iter().any(|s| !s.is_empty()) {
        let mut at = 0;
        for word in m.text.split(' ') {
            let (a, b) = (at, at + word.len());
            at = b + 1;
            if word.is_empty() || taken(&m.emotes, a, b) {
                continue;
            }
            if let Some(e) = sets.iter().find_map(|s| s.get(word)) {
                added.push(Emote {
                    start: a,
                    end: b,
                    name: word.to_string(),
                    url: e.url.clone(),
                    zero_width: e.zero_width,
                    emoji: false,
                });
            }
        }
    }
    for (a, b, url) in emoji(&m.text) {
        if !taken(&m.emotes, a, b) && !taken(&added, a, b) {
            added.push(Emote {
                start: a,
                end: b,
                name: m.text[a..b].to_string(),
                url,
                zero_width: false,
                emoji: true,
            });
        }
    }
    if !added.is_empty() {
        m.emotes.extend(added);
        m.emotes.sort_by_key(|e| e.start);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(text: &str) -> Vec<String> {
        emoji(text)
            .into_iter()
            .map(|(_, _, u)| {
                u.rsplit('/')
                    .next()
                    .unwrap()
                    .trim_end_matches(".png")
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn finds_emoji() {
        assert_eq!(names("hi 😀 there"), vec!["1f600"]);
        // Skin tone, heart with FE0F, flag, joined family, keycap.
        assert_eq!(names("👍🏽"), vec!["1f44d-1f3fd"]);
        assert_eq!(names("❤️"), vec!["2764"]);
        assert_eq!(names("🇨🇦"), vec!["1f1e8-1f1e6"]);
        assert_eq!(
            names("👨‍👩‍👧"),
            vec!["1f468-200d-1f469-200d-1f467"]
        );
        assert_eq!(names("#️⃣"), vec!["23-20e3"]);
        // Plain text and symbols without FE0F stay text.
        assert!(names("a © 1 # ->").is_empty());
        assert_eq!(names("😀😀").len(), 2);
    }

    #[test]
    fn enriches_words_and_emoji() {
        let mut set = EmoteMap::new();
        set.insert(
            "KEKW".into(),
            ThirdEmote {
                url: "https://x/1".into(),
                zero_width: false,
                source: "7TV",
            },
        );
        let mut m = ChatMessage {
            platform: Platform::Twitch,
            user: "a".into(),
            color: None,
            text: "lol KEKW 😀 KEKWx".into(),
            badges: Vec::new(),
            event: false,
            at: std::time::SystemTime::now(),
            id: String::new(),
            user_id: String::new(),
            deleted: false,
            emotes: Vec::new(),
            extra: Default::default(),
        };
        enrich(&mut m, &[&set]);
        assert_eq!(m.emotes.len(), 2);
        assert_eq!(&m.text[m.emotes[0].start..m.emotes[0].end], "KEKW");
        assert!(m.emotes[1].emoji);
        // Running it again adds nothing.
        enrich(&mut m, &[&set]);
        assert_eq!(m.emotes.len(), 2);
    }
}

#[cfg(test)]
mod live {
    /// Real loads (network): `cargo test -- --ignored live`.
    #[test]
    #[ignore]
    fn live_loads() {
        let g = super::global_emotes();
        assert!(g.len() > 100, "global {}", g.len());
        assert!(g.values().any(|e| e.zero_width));
        // A big public channel's id (Twitch's own channel).
        let c = super::channel_emotes("71092938");
        let b = super::badges("12826", None);
        let gb = super::badges("", None);
        assert!(gb.contains_key("moderator/1") && gb.contains_key("broadcaster/1"));
        eprintln!("global {} channel {} badges {} global badges {}", g.len(), c.len(), b.len(), gb.len());
    }
}
