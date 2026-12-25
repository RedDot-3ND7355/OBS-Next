//! Multistream Chat: a source OBS Next draws itself, showing Twitch, YouTube
//! and Kick chat in one feed (the Chat panel's connections, see
//! `chat_bus`), with events (follows, subs, gifts, cheers, raids,
//! redemptions, Super Chats, memberships) and test messages.
//!
//! Each message becomes a card drawn once (`build_card`); frames then only
//! move and fade the cards, so a quiet chat costs nothing and a busy one
//! little. Animated emotes are drawn over their card every frame.

use super::capture::CapturedFrame;
use super::chat::{ChatMessage, Emote, Extra, Platform};
use super::chat_bus::{self, BusItem};
use super::chat_images;
use super::chat_overlay_draw::{self as draw, alpha, mix, obs, obs_rgba, on, Fonts, Img, Mask, Rgba};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub mod widgets;

// ---- Settings ------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CardStyle {
    /// Glowing cards with a role tile.
    #[default]
    Halo,
    /// Tinted bubbles, no glow.
    Bubbles,
    /// Text only (with a shadow).
    Minimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Flow {
    #[default]
    NewestBottom,
    NewestTop,
    /// A row along the bottom, newest on the right.
    Horizontal,
}

/// How often the chat redraws while something moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FrameRate {
    /// Every canvas frame (Settings → Video).
    #[default]
    Canvas,
    Fps30,
    Fps60,
}

impl FrameRate {
    /// Canvas frames per chat frame (never faster than the canvas).
    fn every(self, canvas_fps: f64) -> u32 {
        let target = match self {
            FrameRate::Canvas => return 1,
            FrameRate::Fps30 => 30.0,
            FrameRate::Fps60 => 60.0,
        };
        ((canvas_fps / target).round() as u32).max(1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CardWidth {
    #[default]
    Full,
    Fit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Align {
    #[default]
    Left,
    Right,
    Center,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AccentMode {
    #[default]
    PerRole,
    OneColor,
    /// The colour each chatter picked (Twitch), else per role.
    ChatterColor,
}

/// A Multistream Chat source's settings (saved with the scene). Colours
/// are OBS colours (0xAABBGGRR).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatOverlayConfig {
    pub twitch: bool,
    pub youtube: bool,
    pub kick: bool,

    pub style: CardStyle,
    pub flow: Flow,
    pub width: u32,
    pub height: u32,
    pub card_width: CardWidth,
    pub align: Align,
    /// Horizontal flow: widest card.
    pub max_card_width: u32,
    pub zoom: u32,
    pub glow: u32,
    pub radius: u32,
    /// Card background opacity (%).
    pub opacity: u32,
    /// The whole chat's transparency (%): 0 solid, 100 invisible.
    pub transparency: u32,
    pub tilt_x: i32,
    pub tilt_y: i32,
    pub icons: bool,
    pub platform: bool,
    pub timestamps: bool,
    pub fade: bool,
    pub animate: bool,
    pub smooth: bool,
    pub frame_rate: FrameRate,

    pub accent_mode: AccentMode,
    pub accent: u32,
    pub c_host: u32,
    pub c_mod: u32,
    pub c_vip: u32,
    pub c_sub: u32,
    pub c_artist: u32,
    pub c_bot: u32,
    pub c_viewer: u32,
    pub card_color: u32,
    pub text_color: u32,
    pub outline: bool,

    pub tags: bool,
    pub tag_host: String,
    pub tag_mod: String,
    pub tag_vip: String,
    pub tag_sub: String,
    pub tag_artist: String,
    pub tag_bot: String,
    pub tier_tags: bool,
    /// "name:tag, name2:tag2".
    pub custom_tags: String,
    pub pronouns: bool,
    /// The chatter's picture in place of the role icon.
    pub avatars: bool,
    /// Twitch's badge images before the name.
    pub badge_images: bool,

    pub max_messages: u32,
    /// Seconds (0: stay).
    pub hide_after: u32,
    /// Lines of text per message (0: all).
    pub max_lines: u32,
    pub hide_commands: bool,
    pub ignored: String,
    pub bots: String,
    pub emote_size: u32,
    pub giant: bool,
    pub giant_size: u32,
    pub animate_emotes: bool,

    pub font: String,
    pub font_file: String,
    pub name_size: u32,
    pub text_size: u32,
    pub uppercase: bool,

    pub events: bool,
    pub events_only: bool,
    pub ev_follow: bool,
    pub ev_sub: bool,
    pub ev_gift: bool,
    pub ev_cheer: bool,
    pub min_bits: u32,
    pub ev_raid: bool,
    pub min_raid: u32,
    pub ev_redeem: bool,
    pub ev_money: bool,
    pub ev_member: bool,
    pub c_follow: u32,
    pub c_subev: u32,
    pub c_cheer: u32,
    pub c_raid: u32,
    pub c_redeem: u32,
    pub c_money: u32,
    pub t_follow: String,
    pub t_sub: String,
    pub t_resub: String,
    pub t_gift: String,
    pub t_cheer: String,
    pub t_raid: String,
    pub t_redeem: String,
    pub t_money: String,

    /// Used by the events ticker (`widgets`), never saved: events without
    /// the chatter's words.
    #[serde(skip)]
    pub compact: bool,
    /// Used by the alerts box and ticker (`widgets`), never saved: take the
    /// widgets' test buttons ("w:test_…"), not the chat's.
    #[serde(skip)]
    pub widget: bool,
}

impl Default for ChatOverlayConfig {
    fn default() -> Self {
        Self {
            twitch: true,
            youtube: true,
            kick: true,
            style: CardStyle::Halo,
            flow: Flow::NewestBottom,
            width: 520,
            height: 820,
            card_width: CardWidth::Full,
            align: Align::Left,
            max_card_width: 420,
            zoom: 100,
            glow: 70,
            radius: 16,
            opacity: 90,
            transparency: 0,
            tilt_x: 0,
            tilt_y: 0,
            icons: true,
            platform: true,
            timestamps: true,
            fade: true,
            animate: true,
            smooth: true,
            frame_rate: FrameRate::Canvas,
            accent_mode: AccentMode::PerRole,
            accent: obs(0x22d3ee),
            c_host: obs(0xff6b4a),
            c_mod: obs(0x34e3a0),
            c_vip: obs(0xff5fa2),
            c_sub: obs(0xa78bfa),
            c_artist: obs(0xffc94a),
            c_bot: obs(0x5ac8ff),
            c_viewer: obs(0xc9cce0),
            card_color: obs(0x0d0f1b),
            text_color: obs(0xe8eef5),
            outline: true,
            tags: true,
            tag_host: "Host".into(),
            tag_mod: "Mod".into(),
            tag_vip: "VIP".into(),
            tag_sub: "Sub".into(),
            tag_artist: "Artist".into(),
            tag_bot: "Bot".into(),
            tier_tags: true,
            custom_tags: String::new(),
            pronouns: false,
            avatars: false,
            badge_images: false,
            max_messages: 20,
            hide_after: 0,
            max_lines: 0,
            hide_commands: true,
            ignored: String::new(),
            bots: "Nightbot, StreamElements, Streamlabs, Moobot, Fossabot, WizeBot, Sery_Bot".into(),
            emote_size: 28,
            giant: true,
            giant_size: 84,
            animate_emotes: true,
            font: "Segoe UI".into(),
            font_file: String::new(),
            name_size: 15,
            text_size: 15,
            uppercase: false,
            events: true,
            events_only: false,
            ev_follow: true,
            ev_sub: true,
            ev_gift: true,
            ev_cheer: true,
            min_bits: 1,
            ev_raid: true,
            min_raid: 1,
            ev_redeem: true,
            ev_money: true,
            ev_member: true,
            c_follow: obs(0x5ac8ff),
            c_subev: obs(0xa78bfa),
            c_cheer: obs(0xc77dff),
            c_raid: obs(0xff8a3d),
            c_redeem: obs(0x34e3a0),
            c_money: obs(0xffd34a),
            t_follow: "just followed!".into(),
            t_sub: "subscribed with {tier}!".into(),
            t_resub: "resubscribed for {months} months!".into(),
            t_gift: "gifted {amount} subs!".into(),
            t_cheer: "cheered {amount} bits!".into(),
            t_raid: "is raiding with {amount} viewers!".into(),
            t_redeem: "redeemed {reward}".into(),
            t_money: "sent {amount}!".into(),
            compact: false,
            widget: false,
        }
    }
}

impl ChatOverlayConfig {
    /// As the properties sheet's settings.
    pub fn to_settings(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or_default()
    }

    /// With the sheet's values applied.
    pub fn with_settings(&self, v: &serde_json::Value) -> Self {
        let mut base = self.to_settings();
        if let (Some(b), Some(v)) = (base.as_object_mut(), v.as_object()) {
            for (k, x) in v {
                if b.contains_key(k) {
                    b.insert(k.clone(), x.clone());
                }
            }
        }
        serde_json::from_value(base).unwrap_or_else(|_| self.clone())
    }

    fn list(s: &str) -> Vec<String> {
        s.split([',', '\n', ';'])
            .map(|x| x.trim().trim_start_matches('@').to_lowercase())
            .filter(|x| !x.is_empty())
            .collect()
    }
}

// ---- Messages → entries ---------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Host,
    Mod,
    Vip,
    Sub,
    Artist,
    Bot,
    Viewer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ev {
    Follow,
    Sub,
    Gift,
    Cheer,
    Raid,
    Redeem,
    Money,
    Member,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Msg(Role),
    Event(Ev),
}

/// Icons (24-unit SVG paths, stroked).
fn icon(kind: Kind) -> &'static str {
    match kind {
        Kind::Msg(Role::Host) => "M12 10.6a1.4 1.4 0 1 0 0 2.8 1.4 1.4 0 0 0 0-2.8zM8 8a5.7 5.7 0 0 0 0 8M16 8a5.7 5.7 0 0 1 0 8M5.2 5.2a9.6 9.6 0 0 0 0 13.6M18.8 5.2a9.6 9.6 0 0 1 0 13.6",
        Kind::Msg(Role::Mod) => "M12 3l7 3v5.2c0 4.4-2.9 7.9-7 9.8-4.1-1.9-7-5.4-7-9.8V6zM9 12l2.2 2.2L15.2 10",
        Kind::Msg(Role::Vip) => "M7 4h10l4 5-9 11L3 9zM3 9h18M10 4l2 16 2-16",
        Kind::Msg(Role::Sub) => "M12 3.5l2.6 5.3 5.9.9-4.3 4.1 1 5.8-5.2-2.7-5.2 2.7 1-5.8-4.3-4.1 5.9-.9z",
        Kind::Msg(Role::Artist) => "M14.5 4.5l5 5-8 8a3 3 0 0 1-2.1.9H6.5v-2.9a3 3 0 0 1 .9-2.1zM12.5 6.5l5 5",
        Kind::Msg(Role::Bot) => "M5 9h14v10H5zM12 5v4M9 14h.01M15 14h.01M3 13v2M21 13v2",
        Kind::Msg(Role::Viewer) => "M4 5h16v11H10l-6 4z",
        Kind::Event(Ev::Follow) => "M12 20s-7-4.4-7-10a4 4 0 0 1 7-2.6A4 4 0 0 1 19 10c0 5.6-7 10-7 10z",
        Kind::Event(Ev::Sub) | Kind::Event(Ev::Member) => "M12 3.5l2.6 5.3 5.9.9-4.3 4.1 1 5.8-5.2-2.7-5.2 2.7 1-5.8-4.3-4.1 5.9-.9z",
        Kind::Event(Ev::Gift) => "M4 11h16v9H4zM3 7.5h18V11H3zM12 7.5V20M12 7.5c-1.6-2.8-4.8-3-4.8-1.2 0 1.4 2.6 1.2 4.8 1.2 2.2 0 4.8.2 4.8-1.2 0-1.8-3.2-1.6-4.8 1.2",
        Kind::Event(Ev::Cheer) => "M12 3l6 9-6 9-6-9zM6 12h12",
        Kind::Event(Ev::Raid) => "M5 19L19 5M12 5h7v7M5 12v7h7",
        Kind::Event(Ev::Redeem) => "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 7.5v9M7.5 12h9",
        Kind::Event(Ev::Money) => "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 6.8v10.4M14.6 9.4c0-1-1.1-1.6-2.6-1.6s-2.6.6-2.6 1.6 1.1 1.5 2.6 1.6 2.6.6 2.6 1.6-1.1 1.6-2.6 1.6-2.6-.6-2.6-1.6",
    }
}

fn platform_color(p: Platform) -> Rgba {
    match p {
        Platform::Twitch => draw::rgb3([0xa9, 0x70, 0xff]),
        Platform::YouTube => draw::rgb3([0xff, 0x4e, 0x45]),
        Platform::Kick => draw::rgb3([0x53, 0xfc, 0x18]),
    }
}

/// One card in the feed.
struct Entry {
    kind: Kind,
    platform: Platform,
    msg_id: String,
    user_id: String,
    name: String,
    login: String,
    color: Option<[u8; 3]>,
    /// Events: the event's line ("gifted 5 subs!").
    head: String,
    /// The chatter's words and their emotes.
    text: String,
    emotes: Vec<Emote>,
    /// "Tier 2" / "Tier 3" (subscribers), for the tier tag.
    tier: String,
    time: (u8, u8),
    born: Instant,
    card: Option<Card>,
    /// Shown position (top left of the card body); None until placed.
    pos: Option<(f32, f32)>,
    /// Fading out since.
    leaving: Option<(Instant, f32)>,
    /// The picture the platform sent ("": look it up), and Twitch's badges.
    avatar: String,
    badges: Vec<String>,
}

/// A drawn card.
struct Card {
    img: Img,
    /// The card's shape (for the event sheen), same size as `img`.
    shape: Mask,
    /// Body size and where it sits in `img`.
    w: f32,
    h: f32,
    m: f32,
    anims: Vec<AnimEmote>,
    /// Drawn before an image or pronouns arrived: draw again once they do.
    waiting: bool,
    generation: u64,
}

struct AnimEmote {
    url: String,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

fn local_hm() -> (u8, u8) {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct St {
            y: u16,
            mo: u16,
            dw: u16,
            d: u16,
            h: u16,
            mi: u16,
            s: u16,
            ms: u16,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetLocalTime(t: *mut St);
        }
        let mut t = St::default();
        unsafe { GetLocalTime(&mut t) };
        (t.h as u8, t.mi as u8)
    }
    #[cfg(not(windows))]
    {
        let s = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        (((s / 3600) % 24) as u8, ((s / 60) % 60) as u8)
    }
}

fn fill(t: &str, name: &str, amount: &str, months: u32, tier: &str, reward: &str) -> String {
    t.replace("{name}", name)
        .replace("{amount}", amount)
        .replace("{months}", &months.to_string())
        .replace("{tier}", tier)
        .replace("{reward}", reward)
}

/// The chatter's words in an event message (after the platform's text),
/// with their emotes moved to match.
fn said(m: &ChatMessage) -> (String, Vec<Emote>) {
    let s = &m.extra.said;
    if s.is_empty() || !m.text.ends_with(s.as_str()) {
        return (s.clone(), Vec::new());
    }
    let off = m.text.len() - s.len();
    let emotes = m
        .emotes
        .iter()
        .filter(|e| e.start >= off)
        .map(|e| Emote {
            start: e.start - off,
            end: e.end - off,
            ..e.clone()
        })
        .collect();
    (s.clone(), emotes)
}

fn role_of(m: &ChatMessage, bots: &[String]) -> Role {
    let has = |b: &str| m.badges.iter().any(|x| x == b || x.starts_with(&format!("{b}/")));
    if has("broadcaster") {
        Role::Host
    } else if bots.contains(&m.user.to_lowercase()) {
        // Bots are often moderators too: the bot tag says more.
        Role::Bot
    } else if has("moderator") {
        Role::Mod
    } else if has("vip") {
        Role::Vip
    } else if has("artist-badge") {
        Role::Artist
    } else if has("subscriber") || has("founder") || has("member") || has("og") {
        Role::Sub
    } else {
        Role::Viewer
    }
}

/// The subscriber badge's tier ("subscriber/3012" → Tier 3).
fn tier_of(m: &ChatMessage) -> String {
    m.badges
        .iter()
        .find_map(|b| b.strip_prefix("subscriber/"))
        .and_then(|v| v.parse::<u32>().ok())
        .map(|v| match v / 1000 {
            2 => "Tier 2".to_string(),
            3 => "Tier 3".to_string(),
            _ => String::new(),
        })
        .unwrap_or_default()
}

/// A chat message as an entry, if this source shows it.
fn entry(m: &ChatMessage, cfg: &ChatOverlayConfig, test: bool) -> Option<Entry> {
    if !test {
        let on = match m.platform {
            Platform::Twitch => cfg.twitch,
            Platform::YouTube => cfg.youtube,
            Platform::Kick => cfg.kick,
        };
        if !on || ChatOverlayConfig::list(&cfg.ignored).contains(&m.user.to_lowercase()) {
            return None;
        }
    }
    let x: &Extra = &m.extra;
    let ev = if m.event || x.bits > 0 {
        let k = x.kind.as_str();
        Some(match k {
            _ if x.bits > 0 => Ev::Cheer,
            "sub" | "giftpaidupgrade" | "primepaidupgrade" | "anongiftpaidupgrade" | "kicksub" => Ev::Sub,
            "resub" => Ev::Sub,
            "subgift" | "anonsubgift" | "submysterygift" | "anonsubmysterygift" | "kickgift"
            | "giftmember" => Ev::Gift,
            "raid" => Ev::Raid,
            "superchat" | "supersticker" => Ev::Money,
            "member" => Ev::Member,
            _ => Ev::Member,
        })
    } else {
        None
    };
    let mut e = Entry {
        kind: Kind::Msg(Role::Viewer),
        platform: m.platform,
        msg_id: m.id.clone(),
        user_id: m.user_id.clone(),
        name: m.user.clone(),
        login: m.user.to_lowercase(),
        color: m.color,
        head: String::new(),
        text: m.text.clone(),
        emotes: m.emotes.clone(),
        tier: tier_of(m),
        time: local_hm(),
        born: Instant::now(),
        card: None,
        pos: None,
        leaving: None,
        avatar: m.extra.avatar.clone(),
        badges: if m.platform == Platform::Twitch { m.badges.clone() } else { Vec::new() },
    };
    match ev {
        Some(ev) => {
            if !cfg.events || x.in_bundle {
                return None;
            }
            let ok = match ev {
                Ev::Sub => cfg.ev_sub,
                Ev::Gift => cfg.ev_gift,
                Ev::Cheer => cfg.ev_cheer && x.bits >= cfg.min_bits,
                Ev::Raid => cfg.ev_raid && x.amount >= cfg.min_raid,
                Ev::Money => cfg.ev_money,
                Ev::Member => cfg.ev_member,
                _ => true,
            };
            if !ok {
                return None;
            }
            let (text, emotes) = if ev == Ev::Cheer {
                (m.text.clone(), m.emotes.clone())
            } else {
                said(m)
            };
            let tier = if x.tier.is_empty() { "Tier 1" } else { x.tier.as_str() };
            e.head = match (ev, x.kind.as_str()) {
                (Ev::Sub, "resub") => fill(&cfg.t_resub, &m.user, "", x.months, tier, ""),
                (Ev::Sub, _) => fill(&cfg.t_sub, &m.user, "", x.months, tier, ""),
                (Ev::Gift, "subgift" | "anonsubgift") => {
                    fill(&cfg.t_gift, &m.user, "1", 0, tier, "").replace(" 1 subs", " a sub")
                }
                (Ev::Gift, "giftmember") => x.tier.clone(),
                (Ev::Gift, _) => fill(&cfg.t_gift, &m.user, &x.amount.max(1).to_string(), 0, tier, ""),
                (Ev::Cheer, _) => fill(&cfg.t_cheer, &m.user, &x.bits.to_string(), 0, "", ""),
                (Ev::Raid, _) => fill(&cfg.t_raid, &m.user, &x.amount.to_string(), 0, "", ""),
                (Ev::Money, _) => fill(&cfg.t_money, &m.user, &x.tier, 0, "", ""),
                (Ev::Member, "member") => x.tier.clone(),
                // Other platform events: their own words.
                _ => m.text.split(" — ").next().unwrap_or_default().to_string(),
            };
            if cfg.compact {
                e.text = String::new();
                e.emotes = Vec::new();
            } else {
                e.text = text;
                e.emotes = emotes;
            }
            e.kind = Kind::Event(ev);
        }
        None => {
            if cfg.events_only {
                return None;
            }
            if cfg.hide_commands && m.text.trim_start().starts_with('!') {
                return None;
            }
            e.kind = Kind::Msg(role_of(m, &ChatOverlayConfig::list(&cfg.bots)));
        }
    }
    Some(e)
}

/// EventSub's follows and redemptions as entries.
fn feed_entry(f: &super::eventsub::FeedEvent, cfg: &ChatOverlayConfig) -> Option<Entry> {
    use super::eventsub::FeedKind;
    if !cfg.events || !cfg.twitch {
        return None;
    }
    let (ev, head) = match f.kind {
        FeedKind::Follow if cfg.ev_follow => (Ev::Follow, fill(&cfg.t_follow, &f.user, "", 0, "", "")),
        FeedKind::Redemption if cfg.ev_redeem => {
            (Ev::Redeem, fill(&cfg.t_redeem, &f.user, &f.amount.to_string(), 0, "", &f.title))
        }
        _ => return None,
    };
    Some(Entry {
        kind: Kind::Event(ev),
        platform: Platform::Twitch,
        msg_id: String::new(),
        user_id: f.user_id.clone(),
        name: f.user.clone(),
        login: f.user.to_lowercase(),
        color: None,
        head,
        text: f.text.clone(),
        emotes: Vec::new(),
        tier: String::new(),
        time: local_hm(),
        born: Instant::now(),
        card: None,
        pos: None,
        leaving: None,
        avatar: String::new(),
        badges: Vec::new(),
    })
}

// ---- Test messages ------------------------------------------------------------------

fn emote(text: &str, word: &str, id: &str) -> Option<Emote> {
    let start = text.find(word)?;
    Some(Emote {
        start,
        end: start + word.len(),
        name: word.into(),
        url: format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0"),
        ..Default::default()
    })
}

fn test_message(kind: &str) -> Option<ChatMessage> {
    let mut m = ChatMessage {
        platform: Platform::Twitch,
        user: "GlowCaster".into(),
        color: Some([0xff, 0x7a, 0x59]),
        text: String::new(),
        badges: Vec::new(),
        event: false,
        at: SystemTime::now(),
        id: format!("test-{}", rand_id()),
        user_id: "test".into(),
        deleted: false,
        emotes: Vec::new(),
        extra: Extra::default(),
    };
    let ev = |m: &mut ChatMessage, k: &str| {
        m.event = true;
        m.extra.kind = k.into();
    };
    match kind {
        "test_host" => {
            m.badges = vec!["broadcaster/1".into()];
            m.text = "We're live on Twitch, YouTube and Kick: say hi wherever you are 👋".into();
        }
        "test_mod" => {
            m.user = "Ferro".into();
            m.badges = vec!["moderator/1".into()];
            m.text = "Reminder: be kind, and no spoilers past chapter 4 Kappa".into();
        }
        "test_vip" => {
            m.user = "NovaQuill".into();
            m.badges = vec!["vip/1".into()];
            m.text = "that jump was clean, clip it! LUL".into();
        }
        "test_sub" => {
            m.user = "Kitsu_ne".into();
            m.badges = vec!["subscriber/3012".into()];
            m.text = "tier 3 gang 💜 Kreygasm".into();
        }
        "test_artist" => {
            m.user = "InkWisp".into();
            m.badges = vec!["artist-badge/1".into()];
            m.text = "new emotes are almost done 🎨".into();
        }
        "test_bot" => {
            m.user = "Nightbot".into();
            m.text = "Follow on every platform: links with !socials".into();
        }
        "test_viewer" => {
            m.user = "tinyrobin".into();
            m.color = Some([0x7c, 0xc0, 0xff]);
            m.text = "first time here! this is a longer message to see how the chat wraps \
                      text over a few lines when somebody has a lot to say about the run 😄"
                .into();
        }
        "test_giant" => {
            m.user = "marlo".into();
            m.text = "Kreygasm".into();
        }
        "test_youtube" => {
            m.platform = Platform::YouTube;
            m.user = "Lumi Sato".into();
            m.color = None;
            m.badges = vec!["member".into()];
            m.text = "watching on YouTube, happy holidays everyone! 🎄".into();
        }
        "test_kick" => {
            m.platform = Platform::Kick;
            m.user = "pixelmoth".into();
            m.color = Some([0x53, 0xfc, 0x18]);
            m.text = "hello from Kick 💚".into();
        }
        "test_sub_event" => {
            ev(&mut m, "sub");
            m.user = "Kitsu_ne".into();
            m.extra.tier = "Tier 1".into();
        }
        "test_resub" => {
            ev(&mut m, "resub");
            m.user = "Kitsu_ne".into();
            m.extra.months = 14;
            m.extra.tier = "Tier 1".into();
            m.extra.said = "14 months and still here Kreygasm".into();
            m.text = m.extra.said.clone();
        }
        "test_gift" => {
            ev(&mut m, "submysterygift");
            m.user = "Ferro".into();
            m.extra.amount = 5;
        }
        "test_cheer" => {
            m.user = "Lumi".into();
            m.extra.bits = 500;
            m.text = "Cheer500 keep going!".into();
        }
        "test_raid" => {
            ev(&mut m, "raid");
            m.user = "StarlitRuns".into();
            m.extra.amount = 128;
        }
        "test_superchat" => {
            ev(&mut m, "superchat");
            m.platform = Platform::YouTube;
            m.user = "Lumi Sato".into();
            m.extra.tier = "$20.00".into();
            m.extra.said = "happy holidays, thanks for the streams!".into();
            m.text = m.extra.said.clone();
        }
        "test_member" => {
            ev(&mut m, "member");
            m.platform = Platform::YouTube;
            m.user = "Lumi Sato".into();
            m.extra.tier = "Member for 6 months".into();
        }
        "test_kick_gift" => {
            ev(&mut m, "kickgift");
            m.platform = Platform::Kick;
            m.user = "pixelmoth".into();
            m.extra.amount = 3;
        }
        _ => return None,
    }
    for (w, id) in [("Kappa", "25"), ("LUL", "425618"), ("Kreygasm", "41")] {
        if let Some(e) = emote(&m.text, w, id) {
            m.emotes.push(e);
        }
    }
    super::chat_extras::enrich(&mut m, &[]);
    Some(m)
}

fn test_feed(kind: &str) -> Option<super::eventsub::FeedEvent> {
    use super::eventsub::{FeedEvent, FeedKind};
    let (k, user, amount, title, text) = match kind {
        "test_follow" => (FeedKind::Follow, "PixelMoth", 0, "", ""),
        "test_redeem" => (FeedKind::Redemption, "NovaQuill", 500, "Hydrate!", "drink some water 💧"),
        _ => return None,
    };
    Some(FeedEvent {
        kind: k,
        user: user.into(),
        user_id: String::new(),
        amount,
        tier: String::new(),
        text: text.into(),
        title: title.into(),
        at: 0,
        id: String::new(),
    })
}

fn rand_id() -> u64 {
    use std::sync::atomic::AtomicU64;
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Ordering::Relaxed)
}

/// A test button was pressed (in any chat source's properties).
pub fn test(button: &str) {
    chat_bus::publish(BusItem::Test(button.to_string()));
}

// ---- Cards -----------------------------------------------------------------------------

/// Sizes and colours for drawing, from the settings.
struct Look<'a> {
    cfg: &'a ChatOverlayConfig,
    z: f32,
    glow: f32,
    text: Rgba,
    card: Rgba,
}

impl Look<'_> {
    fn accent(&self, e: &Entry) -> Rgba {
        let c = self.cfg;
        let by_role = |r: Role| {
            obs_rgba(match r {
                Role::Host => c.c_host,
                Role::Mod => c.c_mod,
                Role::Vip => c.c_vip,
                Role::Sub => c.c_sub,
                Role::Artist => c.c_artist,
                Role::Bot => c.c_bot,
                Role::Viewer => c.c_viewer,
            })
        };
        match (c.accent_mode, e.kind) {
            (AccentMode::OneColor, _) => obs_rgba(c.accent),
            (_, Kind::Event(ev)) => obs_rgba(match ev {
                Ev::Follow => c.c_follow,
                Ev::Sub | Ev::Gift | Ev::Member => c.c_subev,
                Ev::Cheer => c.c_cheer,
                Ev::Raid => c.c_raid,
                Ev::Redeem => c.c_redeem,
                Ev::Money => c.c_money,
            }),
            (AccentMode::ChatterColor, Kind::Msg(r)) => match e.color {
                // Too dark to read on the card: lighten.
                Some(col) => {
                    let v = draw::rgb3(col);
                    let l = 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2];
                    if l < 0.35 {
                        mix(v, [1.0; 4], 0.55)
                    } else {
                        v
                    }
                }
                None => by_role(r),
            },
            (_, Kind::Msg(r)) => by_role(r),
        }
    }

    fn tag(&self, e: &Entry) -> String {
        let c = self.cfg;
        match e.kind {
            Kind::Msg(Role::Host) => c.tag_host.clone(),
            Kind::Msg(Role::Mod) => c.tag_mod.clone(),
            Kind::Msg(Role::Vip) => c.tag_vip.clone(),
            Kind::Msg(Role::Sub) => c.tag_sub.clone(),
            Kind::Msg(Role::Artist) => c.tag_artist.clone(),
            Kind::Msg(Role::Bot) => c.tag_bot.clone(),
            _ => String::new(),
        }
    }
}

/// A piece of a message's body.
enum Piece {
    Word { text: String, w: f32, space: f32 },
    Image { url: String, w: f32, h: f32, overlay: bool },
}

/// Text and emotes as pieces (words split at spaces).
fn pieces(fonts: &Fonts, text: &str, emotes: &[Emote], size: f32, emote_h: f32, emoji_h: f32, waiting: &mut bool) -> Vec<Piece> {
    let mut out = Vec::new();
    let space = fonts.width(" ", size, false);
    let words = |s: &str, out: &mut Vec<Piece>| {
        let parts: Vec<&str> = s.split(' ').collect();
        let n = parts.len();
        for (i, w) in parts.into_iter().enumerate() {
            let sp = if i + 1 < n { space } else { 0.0 };
            if w.is_empty() {
                if sp > 0.0 {
                    if let Some(Piece::Word { space, .. }) = out.last_mut() {
                        *space += sp;
                    }
                }
                continue;
            }
            out.push(Piece::Word {
                text: w.to_string(),
                w: fonts.width(w, size, false),
                space: sp,
            });
        }
    };
    let mut at = 0;
    for e in emotes {
        if e.start < at || e.end > text.len() || !text.is_char_boundary(e.start) || !text.is_char_boundary(e.end) {
            continue;
        }
        words(&text[at..e.start], &mut out);
        at = e.end;
        let h = if e.emoji { emoji_h } else { emote_h };
        match chat_images::get(&e.url) {
            Ok(Some(a)) => {
                let f = &a.frames[0];
                let w = h * f.w as f32 / f.h.max(1) as f32;
                out.push(Piece::Image {
                    url: e.url.clone(),
                    w,
                    h,
                    overlay: e.zero_width,
                });
            }
            Ok(None) => {
                *waiting = true;
                out.push(Piece::Image {
                    url: e.url.clone(),
                    w: h,
                    h,
                    overlay: e.zero_width,
                });
            }
            Err(()) => words(&e.name, &mut out),
        }
        // A space after the emote belongs to it.
        if text[at..].starts_with(' ') {
            at += 1;
            if let Some(Piece::Image { .. }) = out.last() {
                out.push(Piece::Word {
                    text: String::new(),
                    w: 0.0,
                    space,
                });
            }
        }
    }
    words(&text[at.min(text.len())..], &mut out);
    out
}

/// Pieces placed on lines: (piece index, x, line) and line heights.
struct Lines {
    spots: Vec<(usize, f32, usize)>,
    heights: Vec<f32>,
    widest: f32,
    cut: bool,
}

fn break_lines(fonts: &Fonts, ps: &mut Vec<Piece>, max_w: f32, line_h: f32, size: f32, max_lines: usize) -> Lines {
    // Words wider than a line: split them.
    let mut i = 0;
    while i < ps.len() {
        if let Piece::Word { text, w, space } = &ps[i] {
            if *w > max_w && text.chars().count() > 1 {
                let (text, space) = (text.clone(), *space);
                let mut head = String::new();
                let mut rest = String::new();
                for ch in text.chars() {
                    if rest.is_empty() && fonts.width(&format!("{head}{ch}"), size, false) <= max_w {
                        head.push(ch);
                    } else {
                        rest.push(ch);
                    }
                }
                if head.is_empty() {
                    i += 1;
                    continue;
                }
                let hw = fonts.width(&head, size, false);
                let rw = fonts.width(&rest, size, false);
                ps[i] = Piece::Word { text: head, w: hw, space: 0.0 };
                ps.insert(i + 1, Piece::Word { text: rest, w: rw, space });
            }
        }
        i += 1;
    }
    let mut spots = Vec::new();
    let mut heights = vec![line_h];
    let (mut x, mut line) = (0.0f32, 0usize);
    let mut widest = 0.0f32;
    let mut last_img: Option<(f32, f32)> = None;
    let mut cut = false;
    for (i, p) in ps.iter().enumerate() {
        let (w, h, space, overlay) = match p {
            Piece::Word { w, space, .. } => (*w, 0.0, *space, false),
            Piece::Image { w, h, overlay, .. } => (*w, *h, 0.0, *overlay),
        };
        if overlay {
            if let Some((lx, lw)) = last_img {
                spots.push((i, lx + (lw - w) / 2.0, line));
                continue;
            }
        }
        if x > 0.0 && x + w > max_w + 0.5 {
            if max_lines > 0 && line + 1 >= max_lines {
                cut = true;
                break;
            }
            line += 1;
            heights.push(line_h);
            x = 0.0;
        }
        spots.push((i, x, line));
        if h > 0.0 {
            heights[line] = heights[line].max(h + 2.0);
            last_img = Some((x, w));
        }
        widest = widest.max(x + w);
        x += w + space;
    }
    Lines {
        spots,
        heights,
        widest,
        cut,
    }
}

/// Text drawn into a card: a small coverage mask for it, painted with an
/// optional glow or shadow under it.
#[allow(clippy::too_many_arguments)]
fn text(img: &mut Img, fonts: &Fonts, s: &str, x: f32, baseline: f32, size: f32, bold: bool, color: Rgba, glow: Option<(Rgba, f32)>) -> f32 {
    if s.is_empty() {
        return x;
    }
    let (asc, desc) = fonts.metrics(size, bold);
    let pad = glow.map_or(2.0, |g| g.1 * 2.0 + 2.0).ceil();
    let w = fonts.width(s, size, bold);
    let ox = (x - pad).floor();
    let oy = (baseline - asc - pad).floor();
    let mut m = Mask::new((w + pad * 2.0 + 2.0) as usize, (asc + desc + pad * 2.0 + 2.0) as usize);
    let end = fonts.draw(&mut m, s, x - ox, baseline - oy, size, bold);
    if let Some((gc, r)) = glow {
        if gc[3] > 0.0 && r >= 0.5 {
            let mut g = m.clone();
            g.blur(r.round() as usize);
            // Blurring thins it out: lift it back.
            g.a.iter_mut().for_each(|v| *v = (*v * 2.2).min(1.0));
            img.mask(&g, ox as i32, oy as i32, gc);
        }
    }
    img.mask(&m, ox as i32, oy as i32, color);
    end + ox
}

/// An image in a rounded square (`r` = half the size: a circle).
fn rounded_image(img: &mut Img, f: &chat_images::Frame, x: f32, y: f32, s: f32, r: f32) {
    let n = s.ceil() as usize;
    if n == 0 {
        return;
    }
    let mut t = Img::new(n, n);
    t.image(f, 0.0, 0.0, s, s, 1.0);
    let rr = r.min(s / 2.0);
    for py in 0..n {
        for px in 0..n {
            let qx = (px as f32 + 0.5 - s / 2.0).abs() - (s / 2.0 - rr);
            let qy = (py as f32 + 0.5 - s / 2.0).abs() - (s / 2.0 - rr);
            let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - rr;
            let k = (0.5 - d).clamp(0.0, 1.0);
            for c in t.px[py * n + px].iter_mut() {
                *c *= k;
            }
        }
    }
    img.blit(&t, x, y, 1.0);
}

/// A chatter's picture, if shown and loaded (`waiting` while it loads).
fn avatar_of(e: &Entry, waiting: &mut bool) -> Option<Arc<chat_images::Anim>> {
    let url = if e.avatar.is_empty() {
        match chat_images::avatar(e.platform, &e.login) {
            Some(u) => u,
            None => {
                *waiting = true;
                return None;
            }
        }
    } else {
        e.avatar.clone()
    };
    if url.is_empty() {
        return None;
    }
    match chat_images::get(&url) {
        Ok(Some(a)) => Some(a),
        Ok(None) => {
            *waiting = true;
            None
        }
        Err(()) => None,
    }
}

/// Twitch's badge images for a chatter, those loaded (`waiting` for the rest).
fn badge_images(e: &Entry, waiting: &mut bool) -> Vec<Arc<chat_images::Anim>> {
    if e.badges.is_empty() {
        return Vec::new();
    }
    let Some(set) = super::chat_bus::badges() else {
        *waiting = true;
        return Vec::new();
    };
    e.badges
        .iter()
        .filter_map(|b| set.get(b))
        .filter_map(|(url, _)| match chat_images::get(url) {
            Ok(Some(a)) => Some(a),
            Ok(None) => {
                *waiting = true;
                None
            }
            Err(()) => None,
        })
        .take(4)
        .collect()
}

fn icon_into(img: &mut Img, kind: Kind, x: f32, y: f32, size: f32, color: Rgba, glow: Option<(Rgba, f32)>) {
    path_into(img, icon(kind), x, y, size, color, glow)
}

/// A stroked 24-unit SVG path, `size` px, with an optional glow.
fn path_into(img: &mut Img, d: &str, x: f32, y: f32, size: f32, color: Rgba, glow: Option<(Rgba, f32)>) {
    let paths = draw::parse_path(d);
    let pad = glow.map_or(2.0, |g| g.1 * 2.0 + 2.0).ceil();
    let ox = (x - pad).floor();
    let oy = (y - pad).floor();
    let n = (size + pad * 2.0 + 2.0) as usize;
    let mut m = Mask::new(n, n);
    draw::stroke(&mut m, &paths, x - ox, y - oy, size, (size / 24.0 * 1.9).max(1.2));
    if let Some((gc, r)) = glow {
        if gc[3] > 0.0 && r >= 0.5 {
            let mut g = m.clone();
            g.blur(r.round() as usize);
            g.a.iter_mut().for_each(|v| *v = (*v * 2.0).min(1.0));
            img.mask(&g, ox as i32, oy as i32, gc);
        }
    }
    img.mask(&m, ox as i32, oy as i32, color);
}

/// Draw an entry's card, `avail` pixels wide at most.
fn build_card(e: &Entry, look: &Look, fonts: &Fonts, avail: f32) -> Card {
    let cfg = look.cfg;
    let z = look.z;
    let style = cfg.style;
    let halo = style == CardStyle::Halo;
    let event = matches!(e.kind, Kind::Event(_));
    let mut waiting = false;
    let pic = if cfg.avatars && !event { avatar_of(e, &mut waiting) } else { None };
    let tile = halo && (cfg.icons || pic.is_some());
    let inline_pic = pic.is_some() && !tile;
    let inline_icon = !halo && cfg.icons && !inline_pic;
    let badge_imgs = if cfg.badge_images && !event { badge_images(e, &mut waiting) } else { Vec::new() };
    let a = look.accent(e);
    let g = if halo { look.glow } else { 0.0 };
    let minimal = style == CardStyle::Minimal;
    let m = if halo { (28.0 * z).ceil() } else { (10.0 * z).ceil() };

    let name_size = cfg.name_size as f32 * z;
    let text_size = cfg.text_size as f32 * z;
    let small = 11.0 * z;
    let (pl, pr, pt, pb) = if minimal {
        (4.0 * z, 4.0 * z, 4.0 * z, 5.0 * z)
    } else if tile {
        (11.0 * z, 14.0 * z, 11.0 * z, 12.0 * z)
    } else {
        (14.0 * z, 14.0 * z, 10.0 * z, 11.0 * z)
    };
    let tile_s = 40.0 * z;
    let gap = 12.0 * z;
    let lead = if tile { tile_s + gap } else { 0.0 };

    // Header pieces.
    let name = if cfg.uppercase { e.name.to_uppercase() } else { e.name.clone() };
    let pron = if cfg.pronouns && e.platform == Platform::Twitch {
        match chat_images::pronouns(&e.login) {
            Some(p) => p,
            None => {
                waiting = true;
                String::new()
            }
        }
    } else {
        String::new()
    };
    let mut tags: Vec<(String, Rgba)> = Vec::new();
    if cfg.tags {
        let t = look.tag(e);
        if !t.is_empty() {
            tags.push((t, a));
        }
        if cfg.tier_tags && matches!(e.kind, Kind::Msg(Role::Sub)) && !e.tier.is_empty() {
            tags.push((e.tier.replace("Tier ", "T"), a));
        }
        for item in cfg.custom_tags.split([',', '\n']) {
            if let Some((u, t)) = item.split_once(':') {
                if u.trim().trim_start_matches('@').eq_ignore_ascii_case(&e.name) && !t.trim().is_empty() {
                    tags.push((t.trim().to_string(), a));
                }
            }
        }
    }
    let tag_size = 10.0 * z;
    let tag_pad = 6.0 * z;
    let tag_w = |t: &str| fonts.width(&t.to_uppercase(), tag_size, true) + tag_pad * 2.0;
    let plat_w = if cfg.platform {
        7.0 * z + 5.0 * z + fonts.width(e.platform.label(), small, true)
    } else {
        0.0
    };
    let time = format!("{:02}:{:02}", e.time.0, e.time.1);
    let time_w = if cfg.timestamps { fonts.width(&time, small, false) } else { 0.0 };
    let av_s = (name_size * 1.4).round();
    let icon_w = if inline_pic {
        av_s + 7.0 * z
    } else if inline_icon {
        name_size * 1.15 + 6.0 * z
    } else {
        0.0
    };
    let badge_s = (name_size * 1.05).round();
    let icon_w = icon_w + badge_imgs.len() as f32 * (badge_s + 4.0 * z) + if badge_imgs.is_empty() { 0.0 } else { 2.0 * z };
    let hgap = 8.0 * z;
    let name_w = fonts.width(&name, name_size, true);
    let pron_w = if pron.is_empty() { 0.0 } else { fonts.width(&pron, small, false) + hgap };
    let tags_w: f32 = tags.iter().map(|t| tag_w(&t.0) + hgap).sum();
    let extras_w = pron_w + tags_w + if plat_w > 0.0 { plat_w + hgap } else { 0.0 };
    let header_w = icon_w + name_w + hgap + extras_w + if time_w > 0.0 { time_w + hgap } else { 0.0 };

    // Body.
    let max_cw = (avail - pl - pr - lead).max(40.0 * z);
    let line_h = text_size * 1.45;
    let only_emotes = !e.emotes.is_empty() && {
        let mut t = e.text.clone();
        for em in e.emotes.iter().rev() {
            if em.end <= t.len() && t.is_char_boundary(em.start) && t.is_char_boundary(em.end) {
                t.replace_range(em.start..em.end, "");
            }
        }
        t.trim().is_empty()
    };
    let emote_h = if cfg.giant && only_emotes && !event {
        cfg.giant_size as f32 * z
    } else {
        cfg.emote_size as f32 * z
    };
    let emoji_h = if cfg.giant && only_emotes && !event {
        cfg.giant_size as f32 * z * 0.8
    } else {
        text_size * 1.2
    };
    // Big emotes: Twitch's larger image.
    let emotes: Vec<Emote> = if emote_h > 60.0 {
        e.emotes
            .iter()
            .map(|em| Emote {
                url: match em.url.strip_suffix("/2.0") {
                    Some(base) if em.url.contains("static-cdn.jtvnw.net") => format!("{base}/3.0"),
                    _ => em.url.clone(),
                },
                ..em.clone()
            })
            .collect()
    } else {
        e.emotes.clone()
    };
    let mut ps = pieces(fonts, &e.text, &emotes, text_size, emote_h, emoji_h, &mut waiting);
    let lines = break_lines(fonts, &mut ps, max_cw, line_h, text_size, cfg.max_lines as usize);
    let head_line = if event && !e.head.is_empty() {
        Some(fonts.fit(&e.head, text_size, true, max_cw))
    } else {
        None
    };
    let head_w = head_line.as_ref().map_or(0.0, |h| fonts.width(h, text_size, true));
    let body_h: f32 = if ps.is_empty() { 0.0 } else { lines.heights.iter().sum() };
    let head_h = if head_line.is_some() { line_h } else { 0.0 };
    let header_h = (name_size * 1.35).max(small * 1.6).max(if inline_pic { av_s } else { 0.0 });
    let gap_hb = 4.0 * z;

    let content_w = match cfg.card_width {
        CardWidth::Fit => header_w.max(lines.widest).max(head_w).min(max_cw),
        CardWidth::Full => max_cw,
    };
    let content_w = if cfg.flow == Flow::Horizontal {
        header_w.max(lines.widest).max(head_w).min(max_cw)
    } else {
        content_w
    };
    let cw = (content_w + pl + pr + lead).ceil();
    let inner_h = header_h + if head_h + body_h > 0.0 { gap_hb + head_h + body_h } else { 0.0 };
    let ch = (pt + inner_h.max(if tile { tile_s } else { 0.0 }) + pb).ceil();

    let iw = (cw + 2.0 * m) as usize;
    let ih = (ch + 2.0 * m) as usize;
    let mut img = Img::new(iw, ih);
    let mut shape = Mask::new(iw, ih);
    let (x0, y0) = (m, m);
    let r = (cfg.radius as f32 * z).min(ch / 2.0);
    let op = cfg.opacity as f32 / 100.0;

    // Card.
    if !minimal {
        if g > 0.0 {
            let reach = 24.0 * z * (0.5 + g * 0.5);
            img.rrect_glow(x0, y0, cw, ch, r, reach, alpha(a, if event { 0.75 } else { 0.55 } * g));
        }
        let bg = match style {
            CardStyle::Bubbles => mix(a, look.card, 0.22),
            _ if event => mix(a, look.card, 0.15),
            _ => look.card,
        };
        let bg = alpha(bg, look.card[3] * op);
        img.rrect(x0, y0, cw, ch, r, bg);
        if cfg.outline && halo {
            let bw = if event { 1.5 * z } else { z.max(1.0) };
            img.rrect_stroke(x0, y0, cw, ch, r, bw, alpha(a, if event { 0.8 } else { 0.5 }));
        }
        if halo {
            // A faint top highlight.
            img.shape((x0, y0, x0 + cw, y0 + 2.0 * z + 1.0), [1.0, 1.0, 1.0, 0.06], |px, py| {
                let inside = 0.5 - {
                    let rr = r.min(cw / 2.0);
                    let qx = (px - (x0 + cw / 2.0)).abs() - (cw / 2.0 - rr);
                    let qy = (py - (y0 + ch / 2.0)).abs() - (ch / 2.0 - rr);
                    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - rr
                };
                if py < y0 + 1.0 * z.max(1.0) { inside } else { 0.0 }
            });
        }
        for y in 0..ih {
            for x in 0..iw {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let rr = r.min(cw / 2.0);
                let qx = (px - (x0 + cw / 2.0)).abs() - (cw / 2.0 - rr);
                let qy = (py - (y0 + ch / 2.0)).abs() - (ch / 2.0 - rr);
                let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - rr;
                shape.a[y * iw + x] = (0.5 - d).clamp(0.0, 1.0);
            }
        }
    }

    // Tile and icon.
    let tglow = |rad: f32| if g > 0.0 { Some((alpha(a, 0.85 * g), rad)) } else { None };
    if let (true, Some(an)) = (tile, &pic) {
        let (tx, ty) = (x0 + pl, y0 + pt);
        let r = tile_s / 2.0;
        if g > 0.0 {
            img.rrect_glow(tx, ty, tile_s, tile_s, r, 14.0 * z, alpha(a, 0.5 * g));
        }
        rounded_image(&mut img, an.at(0.0), tx, ty, tile_s, r);
        img.rrect_stroke(tx, ty, tile_s, tile_s, r, 1.5 * z, alpha(a, 0.8));
    } else if tile {
        let (tx, ty) = (x0 + pl, y0 + pt);
        let tr = 12.0 * z;
        if g > 0.0 {
            img.rrect_glow(tx, ty, tile_s, tile_s, tr, 14.0 * z, alpha(a, 0.5 * g));
        }
        img.rrect(tx, ty, tile_s, tile_s, tr, mix(a, look.card, 0.16));
        img.rrect_stroke(tx, ty, tile_s, tile_s, tr, z.max(1.0), alpha(a, 0.62));
        let is = 22.0 * z;
        icon_into(&mut img, e.kind, tx + (tile_s - is) / 2.0, ty + (tile_s - is) / 2.0, is, a, tglow(3.0 * z));
    }

    // Header line.
    let shadow = |c: Rgba| -> Option<(Rgba, f32)> {
        if minimal {
            Some(([0.0, 0.0, 0.0, 0.85 * c[3]], 2.5 * z))
        } else {
            None
        }
    };
    let cx = x0 + pl + lead;
    let (nasc, ndesc) = fonts.metrics(name_size, true);
    let hb = y0 + pt + (header_h + nasc - ndesc) / 2.0;
    let mut x = cx;
    if inline_icon {
        let s = name_size * 1.15;
        icon_into(&mut img, e.kind, x, y0 + pt + (header_h - s) / 2.0, s, a, shadow(a));
        x += s + 6.0 * z;
    }
    if let (true, Some(an)) = (inline_pic, &pic) {
        let ay = y0 + pt + (header_h - av_s) / 2.0;
        rounded_image(&mut img, an.at(0.0), x, ay, av_s, av_s / 2.0);
        if !minimal {
            img.rrect_stroke(x, ay, av_s, av_s, av_s / 2.0, z.max(1.0), alpha(a, 0.7));
        }
        x += av_s + 7.0 * z;
    }
    for an in &badge_imgs {
        let f = an.at(0.0);
        let bw = (badge_s * f.w as f32 / f.h.max(1) as f32).min(badge_s * 2.0);
        img.image(f, x, y0 + pt + (header_h - badge_s) / 2.0, bw, badge_s, 1.0);
        x += badge_s + 4.0 * z;
    }
    if !badge_imgs.is_empty() {
        x += 2.0 * z;
    }
    let room = content_w - icon_w - extras_w - if time_w > 0.0 { time_w + hgap } else { 0.0 };
    let shown_name = fonts.fit(&name, name_size, true, room.max(30.0 * z));
    let name_glow = if g > 0.0 { Some((alpha(a, 0.75 * g), 4.0 * z)) } else { shadow(a) };
    x = text(&mut img, fonts, &shown_name, x, hb, name_size, true, a, name_glow) + hgap;
    let mid = y0 + pt + header_h / 2.0;
    if !pron.is_empty() {
        let dim = [0.67, 0.71, 0.78, 1.0];
        let (sa, sd) = fonts.metrics(small, false);
        x = text(&mut img, fonts, &pron, x, mid + (sa - sd) / 2.0, small, false, dim, shadow(dim)) + hgap;
    }
    for (t, c) in &tags {
        let t = t.to_uppercase();
        let w = tag_w(&t);
        let h = tag_size * 1.7;
        img.rrect(x, mid - h / 2.0, w, h, 6.0 * z, *c);
        let (ta, td) = fonts.metrics(tag_size, true);
        text(&mut img, fonts, &t, x + tag_pad, mid + (ta - td) / 2.0, tag_size, true, on(*c), None);
        x += w + hgap;
    }
    if cfg.platform {
        let pc = platform_color(e.platform);
        img.circle(x + 3.5 * z, mid, 3.5 * z, pc);
        let dim = [0.67, 0.71, 0.78, 1.0];
        let (sa, sd) = fonts.metrics(small, true);
        text(&mut img, fonts, e.platform.label(), x + 12.0 * z, mid + (sa - sd) / 2.0, small, true, dim, shadow(dim));
    }
    if cfg.timestamps {
        let muted = [0.45, 0.51, 0.6, 1.0];
        let (sa, sd) = fonts.metrics(small, false);
        let tx = cx + content_w - time_w;
        text(&mut img, fonts, &time, tx, mid + (sa - sd) / 2.0, small, false, muted, shadow(muted));
    }

    // Body.
    let mut y = y0 + pt + header_h + gap_hb;
    let (asc, desc) = fonts.metrics(text_size, false);
    let tc = look.text;
    if let Some(h) = &head_line {
        let (ba, bd) = fonts.metrics(text_size, true);
        text(&mut img, fonts, h, cx, y + (line_h + ba - bd) / 2.0, text_size, true, tc, shadow(tc));
        y += head_h;
    }
    let mut anims = Vec::new();
    let mut line_tops = Vec::with_capacity(lines.heights.len());
    let mut acc = y;
    for h in &lines.heights {
        line_tops.push(acc);
        acc += h;
    }
    for &(i, px, line) in &lines.spots {
        let top = line_tops[line];
        let lh = lines.heights[line];
        match &ps[i] {
            Piece::Word { text: t, .. } => {
                if t.is_empty() {
                    continue;
                }
                let base = top + (lh + asc - desc) / 2.0;
                text(&mut img, fonts, t, cx + px, base, text_size, false, tc, shadow(tc));
            }
            Piece::Image { url, w, h, .. } => {
                let (ix, iy) = (cx + px, top + (lh - h) / 2.0);
                if let Ok(Some(an)) = chat_images::get(url) {
                    if an.animated() && cfg.animate_emotes {
                        anims.push(AnimEmote {
                            url: url.clone(),
                            x: ix,
                            y: iy,
                            w: *w,
                            h: *h,
                        });
                    } else {
                        img.image(&an.frames[0], ix, iy, *w, *h, 1.0);
                    }
                }
            }
        }
    }
    if lines.cut {
        if let Some(&(_, _, last)) = lines.spots.last() {
            let top = line_tops[last];
            let base = top + (lines.heights[last] + asc - desc) / 2.0;
            text(&mut img, fonts, "…", cx + content_w - fonts.width("…", text_size, false), base, text_size, false, tc, None);
        }
    }

    Card {
        img,
        shape,
        w: cw,
        h: ch,
        m,
        anims,
        waiting,
        generation: chat_images::generation(),
    }
}

// ---- Feed -------------------------------------------------------------------------------

const ENTER: f32 = 0.45;
const LEAVE: f32 = 0.45;

struct Feed {
    cfg: ChatOverlayConfig,
    fonts: Option<Fonts>,
    font_key: String,
    entries: Vec<Entry>,
    frame: Img,
    /// When the last frame was drawn (for smooth movement).
    last: Option<Instant>,
}

fn ease_out_back(t: f32) -> f32 {
    let c1 = 1.4;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

impl Feed {
    fn new(cfg: ChatOverlayConfig) -> Self {
        let mut f = Feed {
            cfg: cfg.clone(),
            fonts: None,
            font_key: String::new(),
            entries: Vec::new(),
            frame: Img::new(1, 1),
            last: None,
        };
        f.configure(cfg);
        f
    }

    fn size(&self) -> (usize, usize) {
        (
            self.cfg.width.clamp(64, 3840) as usize,
            self.cfg.height.clamp(64, 3840) as usize,
        )
    }

    fn configure(&mut self, cfg: ChatOverlayConfig) {
        let key = if cfg.font == "Custom file" { cfg.font_file.clone() } else { cfg.font.clone() };
        if self.fonts.is_none() || key != self.font_key {
            self.fonts = Fonts::load(&key).or_else(Fonts::default_fonts);
            self.font_key = key;
        }
        self.cfg = cfg;
        let (w, h) = self.size();
        if self.frame.w != w || self.frame.h != h {
            self.frame = Img::new(w, h);
        }
        for e in &mut self.entries {
            e.card = None;
        }
        let max = self.cfg.max_messages.clamp(1, 100) as usize;
        if self.entries.len() > max {
            let n = self.entries.len() - max;
            self.entries.drain(..n);
        }
    }

    fn look(&self) -> Look<'_> {
        let z = self.cfg.zoom.clamp(40, 300) as f32 / 100.0;
        Look {
            cfg: &self.cfg,
            z,
            glow: self.cfg.glow.min(100) as f32 / 100.0,
            text: obs_rgba(self.cfg.text_color),
            card: obs_rgba(self.cfg.card_color),
        }
    }

    fn margin(&self) -> f32 {
        let z = self.cfg.zoom.clamp(40, 300) as f32 / 100.0;
        if self.cfg.style == CardStyle::Halo {
            (28.0 * z).ceil()
        } else {
            (10.0 * z).ceil()
        }
    }

    fn avail(&self) -> f32 {
        let (w, _) = self.size();
        let full = w as f32 - 2.0 * self.margin();
        let z = self.cfg.zoom.clamp(40, 300) as f32 / 100.0;
        if self.cfg.flow == Flow::Horizontal {
            (self.cfg.max_card_width as f32 * z).min(full)
        } else {
            full
        }
    }

    fn push(&mut self, e: Entry) {
        self.entries.push(e);
        let max = self.cfg.max_messages.clamp(1, 100) as usize;
        if self.entries.len() > max {
            let n = self.entries.len() - max;
            self.entries.drain(..n);
        }
    }

    fn take(&mut self, item: BusItem) {
        match item {
            BusItem::Message(m) => {
                if let Some(e) = entry(&m, &self.cfg, false) {
                    self.push(e);
                }
            }
            BusItem::Feed(f) => {
                if let Some(e) = feed_entry(&f, &self.cfg) {
                    self.push(e);
                }
            }
            BusItem::Deleted(id) => {
                let now = Instant::now();
                for e in self.entries.iter_mut().filter(|e| !id.is_empty() && e.msg_id == id) {
                    e.leaving.get_or_insert((now, 0.25));
                }
            }
            BusItem::Cleared(user) => {
                let now = Instant::now();
                for e in self.entries.iter_mut() {
                    if user.as_ref().is_none_or(|u| !u.is_empty() && *u == e.user_id) {
                        e.leaving.get_or_insert((now, 0.25));
                    }
                }
            }
            BusItem::Test(kind) => {
                // The chat takes its own tests, the widgets theirs.
                let kind = match (self.cfg.widget, kind.strip_prefix("w:")) {
                    (true, Some(k)) => k.to_string(),
                    (false, None) => kind,
                    _ => return,
                };
                if kind == "test_clear" {
                    self.entries.clear();
                } else if let Some(m) = test_message(&kind) {
                    if let Some(e) = entry(&m, &self.cfg, true) {
                        self.push(e);
                    }
                } else if let Some(f) = test_feed(&kind) {
                    let mut cfg = self.cfg.clone();
                    cfg.twitch = true;
                    if let Some(e) = feed_entry(&f, &cfg) {
                        self.push(e);
                    }
                }
            }
        }
    }

    /// Draw missing cards (and ones waiting for an image that arrived).
    fn cards(&mut self) {
        let generation = chat_images::generation();
        let avail = self.avail();
        let Some(fonts) = self.fonts.take() else {
            return;
        };
        let look_cfg = self.cfg.clone();
        let look = Look {
            cfg: &look_cfg,
            ..self.look()
        };
        for e in &mut self.entries {
            let redo = match &e.card {
                None => true,
                Some(c) => c.waiting && c.generation != generation,
            };
            if redo {
                e.card = Some(build_card(e, &look, &fonts, avail));
            }
        }
        self.fonts = Some(fonts);
    }

    /// Move everything for `now`; true while something is still moving.
    fn step(&mut self, now: Instant) -> bool {
        let dt = self
            .last
            .map(|l| now.saturating_duration_since(l).as_secs_f32())
            .unwrap_or(0.0)
            .min(0.1);
        self.last = Some(now);
        let (w, h) = self.size();
        let (w, h) = (w as f32, h as f32);
        let m = self.margin();
        let z = self.cfg.zoom.clamp(40, 300) as f32 / 100.0;
        let gap = 10.0 * z;
        let cfg = &self.cfg;
        // Hidden after a while.
        if cfg.hide_after > 0 {
            for e in &mut self.entries {
                if e.leaving.is_none() && e.born.elapsed().as_secs_f32() > cfg.hide_after as f32 {
                    e.leaving = Some((now, LEAVE));
                }
            }
        }
        self.entries
            .retain(|e| e.leaving.is_none_or(|(t, d)| now.saturating_duration_since(t).as_secs_f32() < d));
        let mut moving = false;
        let mut cursor = match cfg.flow {
            Flow::NewestBottom => h - m,
            Flow::NewestTop => m,
            Flow::Horizontal => w - m,
        };
        let mut gone = 0;
        let n = self.entries.len();
        for (i, e) in self.entries.iter_mut().enumerate().rev() {
            let Some(card) = &e.card else {
                continue;
            };
            let (cw, ch) = (card.w, card.h);
            let target = match cfg.flow {
                Flow::NewestBottom => {
                    let y = cursor - ch;
                    cursor = y - gap;
                    (align_x(cfg.align, w, m, cw), y)
                }
                Flow::NewestTop => {
                    let y = cursor;
                    cursor = y + ch + gap;
                    (align_x(cfg.align, w, m, cw), y)
                }
                Flow::Horizontal => {
                    let x = cursor - cw;
                    cursor = x - gap;
                    (x, h - m - ch)
                }
            };
            let pos = match e.pos {
                Some(p) if cfg.smooth => {
                    let k = 1.0 - (-dt * 11.0).exp();
                    let np = (p.0 + (target.0 - p.0) * k, p.1 + (target.1 - p.1) * k);
                    if (np.0 - target.0).abs() < 0.25 && (np.1 - target.1).abs() < 0.25 {
                        target
                    } else {
                        moving = true;
                        np
                    }
                }
                _ => target,
            };
            e.pos = Some(pos);
            if cfg.animate && e.born.elapsed().as_secs_f32() < ENTER + 1.6 {
                moving = true;
            }
            if e.leaving.is_some() {
                moving = true;
            }
            if !card.anims.is_empty() {
                moving = true;
            }
            // Far off the canvas: forget it.
            let off = match cfg.flow {
                Flow::NewestBottom => target.1 + ch < -m,
                Flow::NewestTop => target.1 > h + m,
                Flow::Horizontal => target.0 + cw < -m,
            };
            if off && pos == target && gone == 0 {
                gone = i + 1;
            }
            let _ = n;
        }
        if gone > 0 {
            self.entries.drain(..gone);
        }
        moving
    }

    /// Draw the frame for `now`.
    fn render(&mut self, now: Instant) {
        self.frame.clear();
        let cfg = &self.cfg;
        let z = cfg.zoom.clamp(40, 300) as f32 / 100.0;
        let t_now = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        for e in &self.entries {
            let (Some(card), Some(pos)) = (&e.card, e.pos) else {
                continue;
            };
            let age = now.saturating_duration_since(e.born).as_secs_f32();
            let mut opacity = 1.0;
            let (mut dx, mut dy) = (0.0, 0.0);
            if cfg.animate && age < ENTER {
                let t = (age / ENTER).clamp(0.0, 1.0);
                opacity = t.min(1.0);
                let off = (1.0 - ease_out_back(t)) * 18.0 * z;
                match cfg.flow {
                    Flow::NewestBottom => dy = off,
                    Flow::NewestTop => dy = -off,
                    Flow::Horizontal => dx = off,
                }
            }
            if let Some((t, d)) = e.leaving {
                let k = 1.0 - (now.saturating_duration_since(t).as_secs_f32() / d).clamp(0.0, 1.0);
                opacity *= k;
            }
            let (x, y) = (pos.0 - card.m + dx, pos.1 - card.m + dy);
            self.frame.blit(&card.img, x, y, opacity);
            for an in &card.anims {
                if let Ok(Some(a)) = chat_images::get(&an.url) {
                    self.frame.image(a.at(t_now), x + an.x, y + an.y, an.w, an.h, opacity);
                }
            }
            // Events: a light sweeps across once.
            if cfg.animate && matches!(e.kind, Kind::Event(_)) && cfg.style != CardStyle::Minimal {
                let t = (age - 0.3) / 1.3;
                if (0.0..1.0).contains(&t) {
                    let look = self.look_accent(e);
                    sheen(&mut self.frame, card, x, y, t, look, opacity);
                }
            }
        }
        let (w, h) = (self.frame.w as f32, self.frame.h as f32);
        if cfg.fade {
            match cfg.flow {
                Flow::NewestBottom => self.frame.fade_rows(h * 0.3, 0.0),
                Flow::NewestTop => self.frame.fade_rows(h * 0.7, h),
                Flow::Horizontal => self.frame.fade_cols(w * 0.3, 0.0),
            }
        }
    }

    fn look_accent(&self, e: &Entry) -> Rgba {
        self.look().accent(e)
    }

    fn output(&self) -> Img {
        let (tx, ty) = (self.cfg.tilt_x.clamp(-60, 60), self.cfg.tilt_y.clamp(-60, 60));
        let mut out = if tx == 0 && ty == 0 {
            self.frame.clone()
        } else {
            self.frame.perspective(tx as f32, ty as f32)
        };
        let k = 1.0 - self.cfg.transparency.min(100) as f32 / 100.0;
        if k < 1.0 {
            // Premultiplied: scaling every channel fades it evenly.
            for p in out.px.iter_mut() {
                for c in p.iter_mut() {
                    *c *= k;
                }
            }
        }
        out
    }
}

fn align_x(a: Align, w: f32, m: f32, cw: f32) -> f32 {
    match a {
        Align::Left => m,
        Align::Right => w - m - cw,
        Align::Center => (w - cw) / 2.0,
    }
}

/// A diagonal band of light across a card at `t` (0..1).
fn sheen(f: &mut Img, card: &Card, x: f32, y: f32, t: f32, accent: Rgba, opacity: f32) {
    let (ix, iy) = (x.round() as i64, y.round() as i64);
    let span = card.img.w as f32 + card.img.h as f32 * 0.4;
    let c = -0.3 * span + t * 1.6 * span;
    let bw = 0.12 * span;
    let col = mix(accent, [1.0; 4], 0.45);
    for sy in 0..card.img.h {
        let ty = iy + sy as i64;
        if ty < 0 || ty as usize >= f.h {
            continue;
        }
        for sx in 0..card.img.w {
            let cov = card.shape.a[sy * card.img.w + sx];
            if cov <= 0.0 {
                continue;
            }
            let tx = ix + sx as i64;
            if tx < 0 || tx as usize >= f.w {
                continue;
            }
            let u = sx as f32 + sy as f32 * 0.4;
            let d = (u - c) / bw;
            let a = (-d * d).exp() * 0.22 * cov * opacity;
            if a < 0.004 {
                continue;
            }
            let p = &mut f.px[ty as usize * f.w + tx as usize];
            let k = 1.0 - a;
            p[0] = col[0] * a + p[0] * k;
            p[1] = col[1] * a + p[1] * k;
            p[2] = col[2] * a + p[2] * k;
            p[3] = a + p[3] * k;
        }
    }
}

// ---- Running -------------------------------------------------------------------------------

fn publish(frame: &Mutex<CapturedFrame>, img: &Img) {
    // Transparent sources reach the compositor premultiplied.
    let data = img.to_bgra_premultiplied();
    if let Ok(mut f) = frame.lock() {
        f.width = img.w as u32;
        f.height = img.h as u32;
        f.data = data;
        f.shared = None;
        f.seq = f.seq.wrapping_add(1);
    }
}

/// OBSNEXT_CHAT_DIAG: a line to chat-diag.log in the app's data folder.
pub fn diag_log(line: &str) {
    use std::io::Write;
    let path = crate::app_config_dir().join("chat-diag.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

/// Run a Multistream Chat source until `stop`. `shared` holds its settings.
pub fn run(
    shared: Arc<Mutex<ChatOverlayConfig>>,
    frame: Arc<Mutex<CapturedFrame>>,
    stop: Arc<AtomicBool>,
) {
    run_with(move || shared.lock().ok().map(|c| c.clone()), frame, stop)
}

/// The chat's loop, with its settings from `settings` (the events ticker
/// runs it with settings made from its own).
fn run_with(
    mut settings: impl FnMut() -> Option<ChatOverlayConfig>,
    frame: Arc<Mutex<CapturedFrame>>,
    stop: Arc<AtomicBool>,
) {
    let rx = chat_bus::subscribe();
    let Some(cfg) = settings() else {
        return;
    };
    let mut feed = Feed::new(cfg);
    let mut pacer = super::input_overlay::Pacer::new();
    let mut dirty = true;
    let mut moving = false;
    let mut generation = chat_images::generation();
    let diag = std::env::var_os("OBSNEXT_CHAT_DIAG").is_some();
    let (mut frames, mut cost, mut diag_at) = (0u32, Duration::ZERO, Instant::now());
    let (mut last_pub, mut max_gap, mut long) = (None::<Instant>, Duration::ZERO, 0u32);
    while !stop.load(Ordering::Relaxed) {
        // Wait: for the next frame while moving, else for news.
        let tick = if moving {
            // 30 fps on a 60 fps canvas: every other canvas frame.
            let mut tick = pacer.wait().0;
            for _ in 1..feed.cfg.frame_rate.every(super::video::fps()) {
                tick = pacer.wait().0;
            }
            tick
        } else {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(item) => {
                    feed.take(item);
                    dirty = true;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return,
            }
            feed.last = None;
            Instant::now()
        };
        while let Ok(item) = rx.try_recv() {
            feed.take(item);
            dirty = true;
        }
        if let Some(cfg) = settings() {
            if cfg != feed.cfg {
                feed.configure(cfg);
                dirty = true;
            }
        }
        let g = chat_images::generation();
        if g != generation {
            generation = g;
            dirty |= feed.entries.iter().any(|e| e.card.as_ref().is_some_and(|c| c.waiting));
        }
        let hide = feed.cfg.hide_after as f32;
        if hide > 0.0
            && feed
                .entries
                .iter()
                .any(|e| e.leaving.is_none() && e.born.elapsed().as_secs_f32() > hide)
        {
            dirty = true;
        }
        if !(dirty || moving) {
            continue;
        }
        let started = Instant::now();
        feed.cards();
        moving = feed.step(tick);
        feed.render(tick);
        let out = feed.output();
        publish(&frame, &out);
        pacer.rendered(started.elapsed());
        dirty = false;
        if diag {
            frames += 1;
            cost += started.elapsed();
            let now = Instant::now();
            if let Some(l) = last_pub {
                let gap = now - l;
                if gap < Duration::from_millis(200) {
                    max_gap = max_gap.max(gap);
                    if gap > Duration::from_secs_f64(1.5 / super::video::fps().max(1.0)) {
                        long += 1;
                    }
                }
            }
            last_pub = Some(now);
            if diag_at.elapsed() >= Duration::from_secs(1) {
                diag_log(&format!(
                    "chat diag: {frames} frames/s, {:.2} ms each, worst gap {:.1} ms, {long} gaps > 1.5 frames, moving {moving}",
                    cost.as_secs_f64() * 1000.0 / frames.max(1) as f64,
                    max_gap.as_secs_f64() * 1000.0
                ));
                (frames, cost, diag_at, max_gap, long) = (0, Duration::ZERO, now, Duration::ZERO, 0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(text: &str, badges: &[&str]) -> ChatMessage {
        ChatMessage {
            platform: Platform::Twitch,
            user: "Someone".into(),
            color: None,
            text: text.into(),
            badges: badges.iter().map(|b| b.to_string()).collect(),
            event: false,
            at: SystemTime::now(),
            id: "1".into(),
            user_id: "2".into(),
            deleted: false,
            emotes: Vec::new(),
            extra: Extra::default(),
        }
    }

    #[test]
    fn settings_round_trip() {
        let c = ChatOverlayConfig::default();
        let mut v = c.to_settings();
        v["style"] = serde_json::json!("Minimal");
        v["zoom"] = serde_json::json!(130);
        v["unknown"] = serde_json::json!(1);
        let d = c.with_settings(&v);
        assert_eq!(d.style, CardStyle::Minimal);
        assert_eq!(d.zoom, 130);
        assert_eq!(ChatOverlayConfig::default().with_settings(&d.to_settings()), d);
        // Saved scenes from before a setting existed still load.
        let old: ChatOverlayConfig = serde_json::from_str(r#"{"glow": 10}"#).unwrap();
        assert_eq!(old.glow, 10);
        assert_eq!(old.text_size, ChatOverlayConfig::default().text_size);
    }

    #[test]
    fn roles_and_filters() {
        let cfg = ChatOverlayConfig::default();
        let kind = |m: &ChatMessage| entry(m, &cfg, false).map(|e| e.kind);
        assert_eq!(kind(&msg("hi", &["broadcaster/1"])), Some(Kind::Msg(Role::Host)));
        assert_eq!(kind(&msg("hi", &["moderator/1"])), Some(Kind::Msg(Role::Mod)));
        assert_eq!(kind(&msg("hi", &["subscriber/12"])), Some(Kind::Msg(Role::Sub)));
        assert_eq!(kind(&msg("hi", &[])), Some(Kind::Msg(Role::Viewer)));
        let mut bot = msg("hi", &["moderator/1"]);
        bot.user = "Nightbot".into();
        assert_eq!(kind(&bot), Some(Kind::Msg(Role::Bot)));
        assert_eq!(kind(&msg("!socials", &[])), None);
        let mut off = cfg.clone();
        off.twitch = false;
        assert!(entry(&msg("hi", &[]), &off, false).is_none());
        // Tests always show.
        assert!(entry(&msg("hi", &[]), &off, true).is_some());
        assert_eq!(tier_of(&msg("x", &["subscriber/3012"])), "Tier 3");
    }

    #[test]
    fn events() {
        let cfg = ChatOverlayConfig::default();
        let mut m = msg("Someone subscribed at Tier 1. They've subscribed for 14 months! — still here", &[]);
        m.event = true;
        m.extra.kind = "resub".into();
        m.extra.months = 14;
        m.extra.said = "still here".into();
        let e = entry(&m, &cfg, false).unwrap();
        assert_eq!(e.kind, Kind::Event(Ev::Sub));
        assert_eq!(e.head, "resubscribed for 14 months!");
        assert_eq!(e.text, "still here");

        // One sub of a gift bundle: the bundle's own event says it.
        let mut g = msg("", &[]);
        g.event = true;
        g.extra.kind = "subgift".into();
        g.extra.in_bundle = true;
        assert!(entry(&g, &cfg, false).is_none());

        let mut c = msg("Cheer500 nice", &[]);
        c.extra.bits = 500;
        let e = entry(&c, &cfg, false).unwrap();
        assert_eq!(e.kind, Kind::Event(Ev::Cheer));
        assert_eq!(e.head, "cheered 500 bits!");
        let mut high = cfg.clone();
        high.min_bits = 1000;
        assert!(entry(&c, &high, false).is_none());

        let mut s = msg("Super Chat $5.00 — thanks", &[]);
        s.platform = Platform::YouTube;
        s.event = true;
        s.extra.kind = "superchat".into();
        s.extra.tier = "$5.00".into();
        s.extra.said = "thanks".into();
        let e = entry(&s, &cfg, false).unwrap();
        assert_eq!(e.kind, Kind::Event(Ev::Money));
        assert_eq!(e.head, "sent $5.00!");

        let mut only = cfg.clone();
        only.events_only = true;
        assert!(entry(&msg("hi", &[]), &only, false).is_none());
        let mut none = cfg.clone();
        none.events = false;
        assert!(entry(&s, &none, false).is_none());
    }

    #[test]
    fn every_test_button_makes_something() {
        let cfg = ChatOverlayConfig::default();
        for b in [
            "test_host", "test_mod", "test_vip", "test_sub", "test_artist", "test_bot",
            "test_viewer", "test_giant", "test_youtube", "test_kick", "test_sub_event",
            "test_resub", "test_gift", "test_cheer", "test_raid", "test_superchat",
            "test_member", "test_kick_gift",
        ] {
            let m = test_message(b).unwrap_or_else(|| panic!("{b}"));
            assert!(entry(&m, &cfg, true).is_some(), "{b}");
        }
        for b in ["test_follow", "test_redeem"] {
            assert!(feed_entry(&test_feed(b).unwrap(), &cfg).is_some(), "{b}");
        }
    }

    #[test]
    fn frame_rates() {
        assert_eq!(FrameRate::Canvas.every(60.0), 1);
        assert_eq!(FrameRate::Fps30.every(60.0), 2);
        assert_eq!(FrameRate::Fps30.every(59.94), 2);
        assert_eq!(FrameRate::Fps30.every(30.0), 1);
        assert_eq!(FrameRate::Fps60.every(60.0), 1);
        assert_eq!(FrameRate::Fps60.every(120.0), 2);
        assert_eq!(FrameRate::Fps60.every(30.0), 1);
    }

    #[test]
    fn icons_parse() {
        for k in [
            Kind::Msg(Role::Host),
            Kind::Msg(Role::Mod),
            Kind::Msg(Role::Vip),
            Kind::Msg(Role::Sub),
            Kind::Msg(Role::Artist),
            Kind::Msg(Role::Bot),
            Kind::Msg(Role::Viewer),
            Kind::Event(Ev::Follow),
            Kind::Event(Ev::Gift),
            Kind::Event(Ev::Cheer),
            Kind::Event(Ev::Raid),
            Kind::Event(Ev::Redeem),
            Kind::Event(Ev::Money),
        ] {
            let p = draw::parse_path(icon(k));
            assert!(!p.is_empty(), "{k:?}");
            for line in &p {
                for &(x, y) in line {
                    assert!((-1.0..=25.0).contains(&x) && (-1.0..=25.0).contains(&y), "{k:?} {x},{y}");
                }
            }
        }
    }
}

#[cfg(test)]
mod bench {
    use super::*;

    /// Frame cost with a full chat scrolling (run with --ignored --nocapture).
    #[test]
    #[ignore]
    fn frame_cost() {
        for (name, tilt) in [("flat", 0), ("tilted", 12)] {
            let mut cfg = ChatOverlayConfig::default();
            cfg.tilt_y = tilt;
            let mut feed = Feed::new(cfg);
            for b in ["test_host", "test_mod", "test_vip", "test_viewer", "test_sub", "test_raid",
                      "test_cheer", "test_bot", "test_youtube", "test_kick", "test_viewer", "test_host"] {
                feed.take(BusItem::Test(b.into()));
            }
            feed.cards();
            let frame = Mutex::new(CapturedFrame::default());
            let mut t = Instant::now();
            let (mut draw, mut conv) = (Duration::ZERO, Duration::ZERO);
            let n = 120;
            for _ in 0..n {
                t += Duration::from_millis(16);
                let a = Instant::now();
                feed.step(t);
                feed.render(t);
                let out = feed.output();
                let b = Instant::now();
                publish(&frame, &out);
                draw += b - a;
                conv += b.elapsed();
            }
            println!("{name}: draw {:?}/frame, convert+publish {:?}/frame",
                     draw / n, conv / n);
        }
    }
}
