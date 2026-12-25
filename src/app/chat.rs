//! Chat panel (Twitch, Kick, YouTube) and Settings → Chat: channels and
//! the look, with a preview. Twitch's look by default, with what its chat
//! (and the StreamElements dock) shows: badge images, BTTV / FFZ / 7TV
//! emotes, animated emotes, emoji, replies, announcements; and, signed
//! in, its moderator tools (icons, chat settings, commands).

use crate::ui::widgets::Named;
use super::settings::settings_card;
use super::*;
use crate::core::chat::{self, ChatClient, ChatEvent, ChatMessage, Platform};
use crate::core::chat_extras::{self, Badges, EmoteMap};
use crate::ui::icons::Icon;
use crate::ui::widgets::Tone;
use crate::ui::theme::*;
use egui::text::{LayoutJob, TextFormat};
use egui::{vec2, Color32, FontFamily, FontId, RichText, Ui};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub(crate) enum NameColors {
    /// The colour each viewer picked on the platform.
    #[default]
    Viewer,
    /// One colour for every name.
    Single,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub(crate) enum ChatFont {
    #[default]
    Regular,
    Monospace,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ChatStyle {
    pub font: ChatFont,
    pub size: f32,
    /// Space between messages (px).
    pub gap: f32,
    pub background: [u8; 4],
    pub text: [u8; 3],
    pub names: NameColors,
    pub name_color: [u8; 3],
    pub bold_names: bool,
    pub badges: bool,
    /// Emotes as images (else their names).
    pub emotes: bool,
    pub time: bool,
    pub platform: bool,
    /// Each message on its own rounded card.
    pub bubbles: bool,
    pub bubble: [u8; 4],
    /// Subs, raids, gifts.
    pub highlight: [u8; 3],
    pub max_messages: usize,
    /// Play animated emotes (else their first frame).
    pub animated: bool,
    /// BTTV, FFZ and 7TV emotes.
    pub third_party: bool,
    /// Delete / time out / ban icons on each message (signed in).
    pub mod_icons: bool,
}

impl Default for ChatStyle {
    /// Twitch's own look.
    fn default() -> Self {
        Self::twitch()
    }
}

impl ChatStyle {
    /// Like Twitch's chat (dark theme).
    pub fn twitch() -> Self {
        Self {
            font: ChatFont::Regular,
            size: 13.5,
            gap: 6.0,
            background: [24, 24, 27, 255],
            text: [239, 239, 241],
            names: NameColors::Viewer,
            name_color: [169, 112, 255],
            bold_names: true,
            badges: true,
            emotes: true,
            time: false,
            platform: true,
            bubbles: false,
            bubble: [31, 31, 35, 255],
            highlight: [191, 148, 255],
            max_messages: 300,
            animated: true,
            third_party: true,
            mod_icons: true,
        }
    }

    /// Clean, dark and simple (the earlier default).
    pub fn simple() -> Self {
        Self {
            font: ChatFont::Regular,
            size: 14.0,
            gap: 4.0,
            background: [13, 18, 26, 255],
            text: [226, 232, 240],
            names: NameColors::Viewer,
            name_color: [125, 211, 252],
            bold_names: true,
            badges: true,
            emotes: true,
            time: false,
            platform: true,
            bubbles: false,
            bubble: [24, 31, 43, 255],
            highlight: [250, 204, 21],
            max_messages: 300,
            animated: true,
            third_party: true,
            mod_icons: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub(crate) struct ChatSettings {
    pub twitch: String,
    pub kick: String,
    /// Kick chatroom id, when kick.com won't say it.
    pub kick_chatroom: String,
    /// YouTube: an @handle, channel link / id or video link.
    pub youtube: String,
    pub style: ChatStyle,
    /// Your Twitch application's Client ID (for signing in).
    pub twitch_client_id: String,
    /// Your Kick app's Client ID (its secret is in Credential Manager).
    pub kick_client_id: String,
    /// Don't use the Twitch account even when signed in (no typing or
    /// moderation in the panel).
    pub read_only: bool,
}

/// (twitch, kick, kick chatroom, youtube).
type Channels = (String, String, String, String);

pub(crate) struct ChatState {
    pub settings: ChatSettings,
    clients: Vec<ChatClient>,
    /// (twitch, kick, kick chatroom, youtube) the clients were made for.
    connected_with: Option<Channels>,
    /// Channels typed in Settings but not connected yet, and since when:
    /// they apply once typing pauses (not on every key).
    typed: Option<(Channels, std::time::Instant)>,
    tx: std::sync::mpsc::Sender<ChatEvent>,
    rx: std::sync::mpsc::Receiver<ChatEvent>,
    pub messages: VecDeque<ChatMessage>,
    status: Vec<(Platform, String)>,
    /// Messages that arrived this frame (automation looks at them).
    pub fresh: Vec<ChatMessage>,
    /// Typing box, and the message being replied to (id, name).
    pub input: String,
    pub reply: Option<(String, String, Platform)>,
    /// Emote images.
    pub emotes: super::emotes::EmoteCache,
    /// Where the typing box sends (signed in to both Twitch and Kick).
    pub send_to: Platform,
    /// The Twitch channel's id (from joining its chat).
    pub(super) room_id: Option<String>,
    /// A chatter's card, open.
    pub(super) card: Option<super::chat_card::Card>,
    /// BTTV / FFZ / 7TV: everyone's emotes and the channel's.
    pub(crate) third_global: EmoteMap,
    pub(crate) third_channel: EmoteMap,
    global_asked: bool,
    /// Twitch badge images.
    badges: Badges,
    /// Twitch's own emotes for the picker (name, image, the channel's):
    /// loaded when signed in.
    twitch_emotes: Vec<(String, String, bool)>,
    twitch_emotes_for: Option<String>,
    extras_tx: std::sync::mpsc::Sender<Loaded>,
    extras_rx: std::sync::mpsc::Receiver<Loaded>,
    /// "Clear the chat for everyone?" showing.
    confirm_clear: bool,
    preview_badges_asked: bool,
    completion: Option<Completion>,
    picker_search: String,
}

/// Loaded in the background for the chat.
enum Loaded {
    Global(EmoteMap),
    Channel(String, EmoteMap),
    Badges(String, Badges),
    TwitchEmotes(String, Vec<(String, String, bool)>),
}

impl Default for ChatState {
    fn default() -> Self {
        let (tx, rx) = chat::events();
        let (extras_tx, extras_rx) = std::sync::mpsc::channel();
        Self {
            settings: Default::default(),
            clients: Vec::new(),
            connected_with: None,
            typed: None,
            tx,
            rx,
            messages: VecDeque::new(),
            status: Vec::new(),
            fresh: Vec::new(),
            input: String::new(),
            reply: None,
            emotes: Default::default(),
            send_to: Platform::Twitch,
            room_id: None,
            card: None,
            third_global: EmoteMap::new(),
            third_channel: EmoteMap::new(),
            global_asked: false,
            badges: Badges::new(),
            twitch_emotes: Vec::new(),
            twitch_emotes_for: None,
            extras_tx,
            extras_rx,
            confirm_clear: false,
            preview_badges_asked: false,
            completion: None,
            picker_search: String::new(),
        }
    }
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

fn rgba(c: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])
}

/// Names too dark to read on a dark background get lightened.
fn readable(c: Color32) -> Color32 {
    let l = 0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32;
    if l < 90.0 {
        widgets::mix(c, Color32::WHITE, 0.45)
    } else {
        c
    }
}

/// A badge as a small label (when its image isn't there).
fn badge(b: &str) -> Option<(&'static str, Color32)> {
    Some(match b.split('/').next().unwrap_or(b) {
        "broadcaster" => ("HOST", Color32::from_rgb(220, 38, 38)),
        "moderator" => ("MOD", Color32::from_rgb(22, 163, 74)),
        "vip" => ("VIP", Color32::from_rgb(219, 39, 119)),
        "subscriber" | "founder" | "sub_gifter" => ("SUB", Color32::from_rgb(124, 58, 237)),
        "og" => ("OG", Color32::from_rgb(234, 88, 12)),
        "member" => ("MEMBER", Color32::from_rgb(15, 157, 88)),
        _ => return None,
    })
}

/// Where an image goes in a laid-out message: its character index (a space
/// sized like the image), the texture and its size; `overlay`: drawn over
/// the image at the same index (zero-width emotes).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    index: usize,
    tex: egui::TextureId,
    size: [f32; 2],
    overlay: bool,
    /// From the space's left edge to the image's (the room is the space's
    /// leading space: egui only adds letter spacing between letters).
    dx: f32,
}

/// What a message is laid out with besides its style.
struct LayoutCtx<'a> {
    /// Badge "set/version" → (image URL, title).
    badges: &'a chat_extras::Badges,
    /// More than one platform connected: mark each message's.
    show_platform: bool,
}

/// Twitch's colours for names that never picked one.
const DEFAULT_NAME_COLORS: [[u8; 3]; 15] = [
    [255, 0, 0],
    [0, 0, 255],
    [0, 128, 0],
    [178, 34, 34],
    [255, 127, 80],
    [154, 205, 50],
    [255, 69, 0],
    [46, 139, 87],
    [218, 165, 32],
    [210, 105, 30],
    [95, 158, 160],
    [30, 144, 255],
    [255, 105, 180],
    [138, 43, 226],
    [0, 255, 127],
];

/// The colour a name is drawn in.
fn name_color(m: &ChatMessage, style: &ChatStyle) -> Color32 {
    match style.names {
        NameColors::Viewer => readable(rgb(m.color.unwrap_or_else(|| {
            let h = m
                .user
                .to_lowercase()
                .bytes()
                .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
            DEFAULT_NAME_COLORS[h as usize % DEFAULT_NAME_COLORS.len()]
        }))),
        NameColors::Single => rgb(style.name_color),
    }
}

/// Sizes in a message, from the text size: emotes (as on Twitch, about
/// twice the text), emoji and badges.
fn image_heights(style: &ChatStyle) -> (f32, f32, f32) {
    let size = style.size.clamp(8.0, 48.0);
    (
        (size * 2.0).round(),
        (size * 1.35).round(),
        (size * 1.3).round(),
    )
}

/// One message laid out with `style` (wrapping at `width`). `img` gives a
/// loaded image's (width, height, texture) at a height; images that aren't
/// loaded (yet) leave their text. `space_w` is a space's width at a size.
fn layout(
    m: &ChatMessage,
    style: &ChatStyle,
    width: f32,
    img: &mut dyn FnMut(&str, f32) -> Option<(f32, f32, egui::TextureId)>,
    space_w: &dyn Fn(f32) -> f32,
    ctx: &LayoutCtx,
) -> (LayoutJob, Vec<Place>) {
    let family = match style.font {
        ChatFont::Regular => FontFamily::Proportional,
        ChatFont::Monospace => FontFamily::Monospace,
    };
    let size = style.size.clamp(8.0, 48.0);
    let (emote_h, emoji_h, badge_h) = image_heights(style);
    let base = TextFormat {
        font_id: FontId::new(size, family.clone()),
        color: rgb(style.text),
        valign: egui::Align::Center,
        ..Default::default()
    };
    // Small text (time, badges) centred on the line, not on its baseline.
    let small = TextFormat {
        font_id: FontId::new(size * 0.72, family.clone()),
        valign: egui::Align::Center,
        ..base.clone()
    };
    // Space between badges, and before the name.
    let gap = (size * 0.3).max(3.0);
    let mut job = LayoutJob::default();
    job.wrap.max_width = width.max(40.0);
    let mut places: Vec<Place> = Vec::new();
    // Room for an image: a space as wide as the image, as tall.
    let spacer = |job: &mut LayoutJob,
                  places: &mut Vec<Place>,
                  lead: f32,
                  w: f32,
                  h: f32,
                  tex: egui::TextureId| {
        let room = (w - space_w(h)).max(0.0);
        places.push(Place {
            index: job.text.chars().count(),
            tex,
            size: [w, h],
            overlay: false,
            dx: -room,
        });
        job.append(
            " ",
            lead + room,
            TextFormat {
                font_id: FontId::new(h, family.clone()),
                color: Color32::TRANSPARENT,
                valign: egui::Align::Center,
                ..Default::default()
            },
        );
    };
    if style.time {
        let secs =
            m.at.duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
        let (h, min) = local_hm(secs);
        job.append(
            &format!("{h:02}:{min:02} "),
            0.0,
            TextFormat {
                color: rgb(style.text).linear_multiply(0.5),
                ..small.clone()
            },
        );
    }
    let pill = |job: &mut LayoutJob, text: &str, color: Color32| {
        let lead = if job.sections.is_empty() { 0.0 } else { gap };
        job.append(
            &format!(" {text} "),
            lead,
            TextFormat {
                color: Color32::WHITE,
                background: color,
                ..small.clone()
            },
        );
    };
    if style.platform && ctx.show_platform {
        match m.platform {
            Platform::Twitch => pill(&mut job, "T", Color32::from_rgb(145, 70, 255)),
            Platform::Kick => pill(&mut job, "K", Color32::from_rgb(34, 160, 60)),
            Platform::YouTube => pill(&mut job, "Y", Color32::from_rgb(220, 30, 30)),
        }
    }
    if style.badges {
        for b in &m.badges {
            // The badge's image (Twitch), else a small label.
            let image = ctx
                .badges
                .get(b)
                .and_then(|(url, _)| img(url, badge_h));
            match image {
                Some((w, h, tex)) => {
                    let lead = if job.sections.is_empty() { 0.0 } else { gap * 0.7 };
                    spacer(&mut job, &mut places, lead, w, h, tex);
                }
                None => {
                    if let Some((text, color)) = badge(b) {
                        pill(&mut job, text, color);
                    }
                }
            }
        }
    }
    let name_col = name_color(m, style);
    let has_semibold = matches!(style.font, ChatFont::Regular) && style.bold_names;
    let lead = if job.sections.is_empty() {
        0.0
    } else {
        gap + 1.0
    };
    job.append(
        &m.user,
        lead,
        TextFormat {
            font_id: if has_semibold {
                // The UI's semibold family.
                FontId::new(size, FontFamily::Name("semibold".into()))
            } else {
                base.font_id.clone()
            },
            color: name_col,
            ..base.clone()
        },
    );
    let text_color = if m.event {
        rgb(style.highlight)
    } else if m.extra.action {
        // "/me": the whole message in the name's colour, as on Twitch.
        name_col
    } else {
        rgb(style.text)
    };
    let text_fmt = TextFormat {
        color: text_color,
        ..base
    };
    // The text, with room for each loaded image.
    let (lead, body, shift) = if m.event {
        let t = m.text.trim_start();
        (" ", t, m.text.len() - t.len())
    } else if m.extra.action {
        (" ", m.text.as_str(), 0)
    } else {
        (": ", m.text.as_str(), 0)
    };
    job.append(lead, 0.0, text_fmt.clone());
    let mut at = 0;
    // End of the last image drawn (for zero-width ones over it).
    let mut last_image: Option<(usize, usize)> = None;
    for e in &m.emotes {
        let (Some(start), Some(end)) = (e.start.checked_sub(shift), e.end.checked_sub(shift))
        else {
            continue;
        };
        if start < at
            || end > body.len()
            || !body.is_char_boundary(start)
            || !body.is_char_boundary(end)
        {
            continue;
        }
        let h = if e.emoji { emoji_h } else { emote_h };
        let Some((w, h, tex)) = img(&e.url, h) else {
            continue; // not loaded (yet): its name stays
        };
        // A zero-width emote right after an image: drawn over it.
        if e.zero_width {
            if let Some((index, prev_end)) = last_image {
                if body[prev_end..start].trim().is_empty() {
                    places.push(Place {
                        index,
                        tex,
                        size: [w, h],
                        overlay: true,
                        dx: 0.0,
                    });
                    at = end;
                    last_image = Some((index, end));
                    continue;
                }
            }
        }
        if start > at {
            job.append(&body[at..start], 0.0, text_fmt.clone());
        }
        let index = job.text.chars().count();
        spacer(&mut job, &mut places, 0.0, w, h, tex);
        at = end;
        last_image = Some((index, end));
    }
    if at < body.len() {
        job.append(&body[at..], 0.0, text_fmt);
    }
    (job, places)
}

/// Local hour and minute of a UNIX time.
fn local_hm(secs: u64) -> (u64, u64) {
    #[cfg(windows)]
    {
        // Offset from the Windows clock (what the Automation page uses too).
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let (lh, lm) = super::automation::local_time();
        let utc_min = (now / 60) % 1440;
        let local_min = lh as u64 * 60 + lm as u64;
        let offset = (local_min + 1440 - utc_min) % 1440;
        let m = (secs / 60 + offset) % 1440;
        (m / 60, m % 60)
    }
    #[cfg(not(windows))]
    {
        ((secs / 3600) % 24, (secs / 60) % 60)
    }
}

/// Messages for the preview (one of each kind Twitch shows).
fn samples() -> Vec<ChatMessage> {
    let at = std::time::SystemTime::now();
    let m = |platform, user: &str, color: Option<[u8; 3]>, text: &str, badges: &[&str], event| {
        ChatMessage {
            platform,
            user: user.into(),
            color,
            text: text.into(),
            badges: badges.iter().map(|b| b.to_string()).collect(),
            event,
            at,
            id: format!("sample-{user}"),
            user_id: "0".into(),
            deleted: false,
            emotes: Vec::new(),
            extra: Default::default(),
        }
    };
    let with = |mut msg: ChatMessage, f: &dyn Fn(&mut chat::Extra)| {
        f(&mut msg.extra);
        msg
    };
    vec![
        m(
            Platform::Twitch,
            "Streamer",
            Some([255, 69, 0]),
            "welcome in everyone! 🎉",
            &["broadcaster/1"],
            false,
        ),
        m(
            Platform::Twitch,
            "ModMan",
            Some([0, 200, 120]),
            "remember to be nice in chat :)",
            &["moderator/1", "subscriber/12"],
            false,
        ),
        with(
            m(
                Platform::Twitch,
                "Viewer42",
                None,
                "@ModMan always 👍",
                &["subscriber/3"],
                false,
            ),
            &|e| e.reply = Some(("ModMan".into(), "remember to be nice in chat :)".into())),
        ),
        m(
            Platform::Twitch,
            "fan_account",
            Some([30, 144, 255]),
            "@Streamer that clutch was insane",
            &[],
            false,
        ),
        with(
            m(
                Platform::Twitch,
                "dancer",
                Some([255, 105, 180]),
                "is dancing",
                &["vip/1"],
                false,
            ),
            &|e| e.action = true,
        ),
        with(
            m(
                Platform::Twitch,
                "newcomer",
                Some([154, 205, 50]),
                "hi, first time here!",
                &[],
                false,
            ),
            &|e| e.first = true,
        ),
        with(
            m(
                Platform::Twitch,
                "ModMan",
                Some([0, 200, 120]),
                "Giveaway starts in 10 minutes",
                &["moderator/1"],
                false,
            ),
            &|e| {
                e.kind = "announcement".into();
                e.accent = "PURPLE".into();
            },
        ),
        m(
            Platform::Twitch,
            "NewSub",
            None,
            "subscribed at Tier 1. They've subscribed for 3 months!",
            &["subscriber/3"],
            true,
        ),
        m(
            Platform::Kick,
            "kickviewer",
            Some([80, 140, 255]),
            "watching from Kick ❤️",
            &[],
            false,
        ),
    ]
}

/// How long channel names must stay unchanged before chat reconnects.
const CHANNEL_SETTLE: std::time::Duration = std::time::Duration::from_millis(900);

impl ChatState {
    /// The Kick channel chat is connected to (lowercase), if any.
    pub fn connected_kick(&self) -> Option<&str> {
        self.connected_with
            .as_ref()
            .map(|w| w.1.as_str())
            .filter(|c| !c.is_empty())
    }

    /// The Twitch channel chat is connected to (lowercase), if any.
    pub fn connected_twitch(&self) -> Option<&str> {
        self.connected_with
            .as_ref()
            .map(|w| w.0.as_str())
            .filter(|c| !c.is_empty())
    }
}

impl ObsNextApp {
    /// Keep connections in line with the settings; take new messages.
    pub(super) fn chat_tick(&mut self) {
        let c = &mut self.chat;
        let want = (
            c.settings.twitch.trim().to_lowercase(),
            c.settings.kick.trim().to_lowercase(),
            c.settings.kick_chatroom.trim().to_string(),
            c.settings.youtube.trim().to_string(),
        );
        // A change applies once the channel names stop changing for a
        // moment (the first connection right away).
        let settled = if c.connected_with.is_none() {
            true
        } else if c.connected_with.as_ref() == Some(&want) {
            c.typed = None;
            false
        } else {
            match &c.typed {
                Some((t, at)) if *t == want => at.elapsed() >= CHANNEL_SETTLE,
                _ => {
                    c.typed = Some((want.clone(), std::time::Instant::now()));
                    false
                }
            }
        };
        let twitch_changed = settled && c.connected_with.as_ref().is_some_and(|w| w.0 != want.0);
        if settled && c.connected_with.as_ref() != Some(&want) {
            c.typed = None;
            c.clients.clear(); // disconnects
            c.status.clear();
            if !want.0.is_empty() {
                c.clients.push(chat::twitch(&want.0, c.tx.clone()));
            }
            if !want.1.is_empty() {
                c.clients.push(chat::kick(&want.1, &want.2, c.tx.clone()));
            }
            if !want.3.is_empty() {
                c.clients
                    .push(crate::core::youtube::youtube(&want.3, c.tx.clone()));
            }
            c.connected_with = Some(want);
        }
        // Everyone's BTTV / FFZ / 7TV emotes, once there's a chat.
        if !c.clients.is_empty() && !c.global_asked {
            c.global_asked = true;
            let tx = c.extras_tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Loaded::Global(chat_extras::global_emotes()));
            });
        }
        // New messages wait for the automation check (4× a second) to take
        // them; bounded in case nothing does.
        if c.fresh.len() > 500 {
            let extra = c.fresh.len() - 500;
            c.fresh.drain(..extra);
        }
        let mut modes = Vec::new();
        let mut room = None;
        let third = c.settings.style.third_party;
        while let Ok(ev) = c.rx.try_recv() {
            match ev {
                ChatEvent::Status(p, s) => {
                    c.status.retain(|(q, _)| *q != p);
                    c.status.push((p, s));
                }
                ChatEvent::Message(mut m) => {
                    let sets: Vec<&EmoteMap> = if third {
                        vec![&c.third_channel, &c.third_global]
                    } else {
                        Vec::new()
                    };
                    chat_extras::enrich(&mut m, &sets);
                    c.fresh.push(m.clone());
                    c.messages.push_back(m);
                }
                ChatEvent::RoomBundle(id, m) => {
                    modes.extend(m);
                    room = Some(id);
                }
                ChatEvent::Deleted(id) => {
                    for m in c.messages.iter_mut().filter(|m| m.id == id) {
                        m.deleted = true;
                    }
                }
                ChatEvent::Cleared(user) => {
                    for m in c.messages.iter_mut() {
                        if user.as_ref().is_none_or(|u| *u == m.user_id) {
                            m.deleted = true;
                        }
                    }
                }
                ChatEvent::RoomState(m) => modes.extend(m),
            }
        }
        self.twitch.modes.extend(modes);
        if twitch_changed {
            self.twitch_channel_changed();
            let c = &mut self.chat;
            c.room_id = None;
            c.third_channel.clear();
            c.badges.clear();
            c.twitch_emotes.clear();
            c.twitch_emotes_for = None;
        }
        self.chat_extras_tick(room);
        let c = &mut self.chat;
        let max = c.settings.style.max_messages.clamp(20, 5000);
        while c.messages.len() > max {
            c.messages.pop_front();
        }
    }

    /// The channel's emotes and badges: asked for when its id is known
    /// (`room`, on joining), taken in when they arrive.
    fn chat_extras_tick(&mut self, room: Option<String>) {
        let helix = self.twitch_helix();
        let c = &mut self.chat;
        if let Some(id) = room.filter(|id| c.room_id.as_ref() != Some(id)) {
            c.room_id = Some(id.clone());
            c.third_channel.clear();
            c.badges.clear();
            let (tx, h) = (c.extras_tx.clone(), helix.clone());
            std::thread::spawn(move || {
                let _ = tx.send(Loaded::Channel(id.clone(), chat_extras::channel_emotes(&id)));
                let _ = tx.send(Loaded::Badges(id.clone(), chat_extras::badges(&id, h.as_ref())));
            });
        }
        // Twitch's own emotes (for the picker and Tab) need a sign-in.
        if let (Some(h), Some(id)) = (helix, c.room_id.clone()) {
            if c.twitch_emotes_for.as_ref() != Some(&id) {
                c.twitch_emotes_for = Some(id.clone());
                let tx = c.extras_tx.clone();
                std::thread::spawn(move || {
                    let mut list = Vec::new();
                    for (path, channel) in [
                        (format!("chat/emotes?broadcaster_id={id}"), true),
                        ("chat/emotes/global".to_string(), false),
                    ] {
                        let Ok(v) = h.get(&path) else { continue };
                        for e in v["data"].as_array().into_iter().flatten() {
                            let (Some(name), Some(eid)) = (e["name"].as_str(), e["id"].as_str())
                            else {
                                continue;
                            };
                            if !eid.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                                continue;
                            }
                            list.push((
                                name.to_string(),
                                format!(
                                    "https://static-cdn.jtvnw.net/emoticons/v2/{eid}/default/dark/2.0"
                                ),
                                channel,
                            ));
                        }
                    }
                    let _ = tx.send(Loaded::TwitchEmotes(id, list));
                });
            }
        }
        let mut redo = false;
        let mut third_changed = false;
        while let Ok(l) = c.extras_rx.try_recv() {
            third_changed |= matches!(l, Loaded::Global(_) | Loaded::Channel(..));
            match l {
                Loaded::Global(m) => {
                    c.third_global = m;
                    redo = true;
                }
                Loaded::Channel(id, m) if c.room_id.as_ref() == Some(&id) => {
                    c.third_channel = m;
                    redo = true;
                }
                // ("" : global ones for the preview, until a channel joins.)
                Loaded::Badges(id, b)
                    if c.room_id.as_ref() == Some(&id) || (id.is_empty() && c.room_id.is_none()) =>
                {
                    crate::core::chat_bus::set_badges(&b);
                    c.badges = b
                }
                Loaded::TwitchEmotes(id, list) if c.room_id.as_ref() == Some(&id) => {
                    c.twitch_emotes = list
                }
                _ => {}
            }
        }
        if third_changed {
            crate::core::chat_bus::set_third_party(
                &c.third_global,
                &c.third_channel,
                c.settings.style.third_party,
            );
        }
        // Messages that came before the emotes: look again.
        if redo && c.settings.style.third_party {
            let sets = [&c.third_channel, &c.third_global];
            for m in c.messages.iter_mut() {
                chat_extras::enrich(m, &sets);
            }
        }
    }

    pub(super) fn chat_panel(&mut self, ui: &mut Ui) {
        use super::chat_account::ModAction;
        let style = self.chat.settings.style.clone();
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 6.0, rgba(style.background));
        if self.chat.clients.is_empty() {
            ui.add_space(16.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("No chat channels yet").color(TEXT_DIM));
                ui.label(
                    RichText::new("Add your Twitch, Kick or YouTube channel in Settings → Chat.")
                        .color(MUTED),
                );
            });
            return;
        }
        // Signed in (and the channel known) on each platform.
        let tw = self.twitch_helix().is_some();
        let kk = self.kick_api().is_some();
        let can_mod = tw;
        let can_type = tw || kk;
        let may = |p: Platform| match p {
            Platform::Twitch => tw,
            Platform::Kick => kk,
            Platform::YouTube => false,
        };
        let mut actions: Vec<(Platform, ModAction)> = Vec::new();
        let mut open_card: Option<ChatMessage> = None;
        let mut reply: Option<Option<(String, String, Platform)>> = None;
        let mut notices: Vec<String> = Vec::new();
        self.chat.emotes.animate = style.animated;

        let status: Vec<String> = self
            .chat
            .status
            .iter()
            .map(|(p, s)| format!("{}: {s}", p.label()))
            .chain(
                [&self.twitch.note, &self.kick.note]
                    .into_iter()
                    .flatten()
                    .filter(|(_, t)| t.elapsed() < Duration::from_secs(8))
                    .map(|(n, _)| n.clone()),
            )
            .collect();
        // Your names: messages mentioning them stand out.
        let mut me: Vec<String> = Vec::new();
        if let Some(a) = &self.twitch.account {
            me.push(a.login.to_lowercase());
        }
        if let Some(a) = &self.kick.account {
            me.push(a.name.to_lowercase());
        }
        let modes = self.twitch.modes.clone();

        // ---- Bottom: reply, typing box, chat modes ----
        let bottom_h = if can_type { 78.0 } else { 0.0 }
            + if self.chat.reply.is_some() { 20.0 } else { 0.0 }
            + if self.chat.confirm_clear { 34.0 } else { 0.0 };
        let list_h = (ui.available_height() - bottom_h).max(40.0);

        // ---- Messages ----
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height(list_h)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(6.0);
                for s in &status {
                    ui.horizontal(|ui| {
                        ui.add_space(8.0);
                        ui.label(RichText::new(s).font(font(11.0)).color(MUTED));
                    });
                }
                ui.add_space(4.0);
                self.chat.emotes.poll(ui.ctx());
                let rc = RowCtx {
                    layout: LayoutCtx {
                        badges: &self.chat.badges,
                        show_platform: self.chat.clients.len() > 1,
                    },
                    mentions: &me,
                    mod_icons: can_mod && style.mod_icons,
                };
                for m in &self.chat.messages {
                    let (resp, click) =
                        message_row(ui, m, &style, Some(&mut self.chat.emotes), &rc);
                    match click {
                        Some(RowClick::Name) => open_card = Some(m.clone()),
                        Some(RowClick::Delete) if !m.id.is_empty() => {
                            actions.push((m.platform, ModAction::Delete(m.id.clone())));
                        }
                        Some(RowClick::Timeout) => actions.push((
                            m.platform,
                            ModAction::Timeout {
                                user_id: m.user_id.clone(),
                                user: m.user.clone(),
                                seconds: 600,
                            },
                        )),
                        Some(RowClick::Ban) => actions.push((
                            m.platform,
                            ModAction::Ban {
                                user_id: m.user_id.clone(),
                                user: m.user.clone(),
                            },
                        )),
                        _ => {}
                    }
                    resp.context_menu(|ui| {
                        ui.label(RichText::new(&m.user).font(font_sb(13.0)));
                        ui.separator();
                        if (!m.user_id.is_empty() || m.platform != Platform::Twitch)
                            && ui.button("User card…").clicked()
                        {
                            open_card = Some(m.clone());
                            ui.close_menu();
                        }
                        if may(m.platform) && !m.id.is_empty() && ui.button("Reply").clicked() {
                            reply = Some(Some((m.id.clone(), m.user.clone(), m.platform)));
                            ui.close_menu();
                        }
                        if ui.button("Copy message").clicked() {
                            ui.ctx().copy_text(m.text.clone());
                            ui.close_menu();
                        }
                        if ui.button("Copy name").clicked() {
                            ui.ctx().copy_text(m.user.clone());
                            ui.close_menu();
                        }
                        if may(m.platform) && !m.user_id.is_empty() {
                            let p = m.platform;
                            ui.separator();
                            if !m.id.is_empty()
                                && !m.deleted
                                && ui.button("Delete message").clicked()
                            {
                                actions.push((p, ModAction::Delete(m.id.clone())));
                                ui.close_menu();
                            }
                            for secs in [60u32, 600, 3600, 86400] {
                                let label = format!(
                                    "Time out {}",
                                    super::chat_account::duration_label(secs)
                                );
                                if ui.button(label).clicked() {
                                    actions.push((
                                        p,
                                        ModAction::Timeout {
                                            user_id: m.user_id.clone(),
                                            user: m.user.clone(),
                                            seconds: secs,
                                        },
                                    ));
                                    ui.close_menu();
                                }
                            }
                            if ui.button(RichText::new("Ban").color(REC)).clicked() {
                                actions.push((
                                    p,
                                    ModAction::Ban {
                                        user_id: m.user_id.clone(),
                                        user: m.user.clone(),
                                    },
                                ));
                                ui.close_menu();
                            }
                            if ui.button("Unban / end time-out").clicked() {
                                actions.push((
                                    p,
                                    ModAction::Unban {
                                        user_id: m.user_id.clone(),
                                        user: m.user.clone(),
                                    },
                                ));
                                ui.close_menu();
                            }
                        }
                    });
                }
                ui.add_space(6.0);
            });
        // Animated emotes on screen: come back for their next frame.
        if let Some(t) = self.chat.emotes.take_next_change() {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f32(t.clamp(0.02, 1.0)));
        }

        // ---- Clearing the chat: asked first ----
        if self.chat.confirm_clear {
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.label(RichText::new("Clear the chat for everyone?").color(TEXT));
                if ui.button(RichText::new("Clear").color(REC)).clicked() {
                    actions.push((Platform::Twitch, ModAction::ClearChat));
                    self.chat.confirm_clear = false;
                }
                if ui.button("Cancel").clicked() {
                    self.chat.confirm_clear = false;
                }
            });
        }

        // ---- Typing (signed in to Twitch and / or Kick) ----
        // Where it goes: the only signed-in one, else the picked one.
        let target = match (tw, kk) {
            (true, false) => Platform::Twitch,
            (false, true) => Platform::Kick,
            _ => self.chat.send_to,
        };
        if can_type {
            if let Some((_, user, _)) = &self.chat.reply {
                let user = user.clone();
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!("Replying to @{user}"))
                            .font(font(11.5))
                            .color(TEXT_DIM),
                    );
                    if ui.small_button("Cancel").clicked() {
                        reply = Some(None);
                    }
                });
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                // Room for the emote button and Chat beside it (Chat's
                // width as action_button sizes it), the gaps, the text
                // box's own margins, and 8 px from the panel's visible edge.
                let gap = ui.spacing().item_spacing.x;
                let chat_w = ui
                    .painter()
                    .layout_no_wrap("Chat".into(), font_sb(14.0), TEXT)
                    .size()
                    .x
                    + 36.0;
                let room = (ui.clip_rect().right() - ui.cursor().min.x).min(ui.available_width());
                let w = (room - 32.0 - chat_w - gap * 2.0 - 16.0 - 8.0).max(80.0);
                let edit_id = ui.id().with("chat_input");
                let edit = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.chat.input)
                            .id(edit_id)
                            .hint_text(format!("Send a message to {} chat", target.label()))
                            .desired_width(w)
                            .margin(egui::Margin::symmetric(8, 7)),
                    )
                    .named("Chat message");
                // Tab completes emote names and @names (Tab stays here).
                if edit.has_focus() {
                    ui.memory_mut(|m| {
                        m.set_focus_lock_filter(
                            edit_id,
                            egui::EventFilter {
                                tab: true,
                                ..Default::default()
                            },
                        )
                    });
                    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab)) {
                        self.chat_complete();
                        if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), edit_id) {
                            let end = egui::text::CCursor::new(self.chat.input.chars().count());
                            st.cursor
                                .set_char_range(Some(egui::text::CCursorRange::one(end)));
                            st.store(ui.ctx(), edit_id);
                        }
                    }
                }
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

                let picker = emote_button(ui);
                let picked = self.emote_picker(ui, &picker);
                if let Some(name) = picked {
                    if !self.chat.input.is_empty() && !self.chat.input.ends_with(' ') {
                        self.chat.input.push(' ');
                    }
                    self.chat.input.push_str(&name);
                    self.chat.input.push(' ');
                    edit.request_focus();
                }

                let text = self.chat.input.trim().to_string();
                let send = widgets::action_button(ui, None, None, "Chat", Tone::Primary, 32.0);
                if (send.clicked() || enter) && !text.is_empty() {
                    let command = if target == Platform::Twitch {
                        parse_command(&text)
                    } else {
                        Ok(None)
                    };
                    match command {
                        Ok(Some(Command::Mod(a))) => {
                            actions.push((Platform::Twitch, a));
                            self.chat.input.clear();
                        }
                        Ok(Some(Command::Help)) => {
                            notices.push(COMMANDS_HELP.into());
                            self.chat.input.clear();
                        }
                        Err(e) => notices.push(e),
                        Ok(None) => {
                            // A reply goes where its message came from.
                            let (to, p) = match self.chat.reply.take() {
                                Some((id, _, p)) if may(p) => (Some(id), p),
                                _ => (None, target),
                            };
                            actions.push((p, ModAction::Send(text.clone(), to)));
                            self.chat.input.clear();
                        }
                    }
                    self.chat.completion = None;
                    edit.request_focus();
                }
            });

            // ---- Chat modes and settings ----
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                if tw && kk {
                    for p in [Platform::Twitch, Platform::Kick] {
                        if ui
                            .selectable_label(
                                target == p,
                                RichText::new(p.label()).font(font(11.5)),
                            )
                            .clicked()
                        {
                            self.chat.send_to = p;
                        }
                    }
                    ui.add_space(6.0);
                }
                // The modes on now; a moderator turns one off by clicking it.
                for (label, off) in mode_chips(&modes) {
                    let r = widgets::pill(
                        ui,
                        &label,
                        Color32::WHITE,
                        Color32::from_rgb(83, 83, 95),
                        None,
                    );
                    if can_mod {
                        let r = ui
                            .interact(r.rect, ui.id().with(("mode_chip", &label)), egui::Sense::click())
                            .on_hover_text("Click to turn it off");
                        widgets::accessible(ui, r.rect, &r, &format!("Turn off {label}"));
                        if r.clicked() {
                            actions.push((Platform::Twitch, ModAction::Modes(off)));
                        }
                    }
                }
                if can_mod {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // 8 px in from what's visible (the panel's clip can
                        // be narrower than its layout).
                        let hidden = (ui.max_rect().right() - ui.clip_rect().right()).max(0.0);
                        ui.add_space(8.0 + hidden);
                        let gear = widgets::icon_button(ui, Icon::Gear, "Chat settings");
                        let id = ui.make_persistent_id("chat_settings_menu");
                        let typed = self.chat.input.trim().to_string();
                        widgets::popup_menu(
                            ui,
                            &gear,
                            id,
                            egui::PopupCloseBehavior::CloseOnClickOutside,
                            |ui| {
                                if let Some(a) = chat_settings_menu(ui, &modes, &typed) {
                                    match a {
                                        MenuPick::Mod(a) => actions.push((Platform::Twitch, a)),
                                        MenuPick::Announce => {
                                            actions.push((
                                                Platform::Twitch,
                                                ModAction::Announce(typed.clone()),
                                            ));
                                            self.chat.input.clear();
                                        }
                                        MenuPick::Clear => self.chat.confirm_clear = true,
                                        MenuPick::Help => notices.push(COMMANDS_HELP.into()),
                                    }
                                    widgets::close_popup(ui);
                                }
                            },
                        );
                    });
                }
            });
        }
        if let Some(r) = reply {
            self.chat.reply = r;
        }
        for n in notices {
            self.chat_notice(n);
        }
        if let Some(m) = open_card {
            self.open_chat_card(&m);
        }
        self.chat_card_window(ui.ctx(), may, &mut actions);
        for (p, a) in actions {
            match p {
                Platform::Kick => self.kick_action(a),
                _ => self.twitch_action(a),
            }
        }
    }

    /// A line from OBS Next itself in the chat (not sent anywhere).
    fn chat_notice(&mut self, text: String) {
        self.chat.messages.push_back(ChatMessage {
            platform: Platform::Twitch,
            user: "OBS Next".into(),
            color: Some([145, 70, 255]),
            text: format!(" {text}"),
            badges: Vec::new(),
            event: true,
            at: std::time::SystemTime::now(),
            id: String::new(),
            user_id: String::new(),
            deleted: false,
            emotes: Vec::new(),
            extra: Default::default(),
        });
    }

    /// Tab in the typing box: complete the word before the cursor with an
    /// emote name, or an "@name" of someone in chat; Tab again for the next.
    fn chat_complete(&mut self) {
        let c = &mut self.chat;
        if let Some(done) = &mut c.completion {
            if c.input == done.result && !done.candidates.is_empty() {
                done.index = (done.index + 1) % done.candidates.len();
                done.result = format!("{}{} ", done.before, done.candidates[done.index]);
                c.input = done.result.clone();
                return;
            }
        }
        let split = c.input.rfind(' ').map(|i| i + 1).unwrap_or(0);
        let (before, word) = c.input.split_at(split);
        if word.is_empty() {
            return;
        }
        let lower = word.to_lowercase();
        let mut candidates: Vec<String> = Vec::new();
        if let Some(name) = lower.strip_prefix('@') {
            for m in c.messages.iter().rev() {
                if m.user.to_lowercase().starts_with(name)
                    && !m.user.contains(' ')
                    && !candidates.iter().any(|x| x[1..].eq_ignore_ascii_case(&m.user))
                {
                    candidates.push(format!("@{}", m.user));
                }
            }
        } else {
            let mut names: Vec<&String> = c
                .twitch_emotes
                .iter()
                .map(|(n, _, _)| n)
                .chain(c.third_channel.keys())
                .chain(c.third_global.keys())
                .filter(|n| n.to_lowercase().starts_with(&lower))
                .collect();
            names.sort_by_key(|n| (n.len(), n.to_lowercase()));
            names.dedup();
            candidates = names.into_iter().cloned().collect();
        }
        if candidates.is_empty() {
            return;
        }
        let before = before.to_string();
        let result = format!("{before}{} ", candidates[0]);
        c.input = result.clone();
        c.completion = Some(Completion {
            before,
            candidates,
            index: 0,
            result,
        });
    }

    /// The emote picker under `button`: this channel's and everyone's
    /// emotes (Twitch, 7TV, BTTV, FFZ) and emoji. Returns the one clicked.
    fn emote_picker(&mut self, ui: &mut Ui, button: &egui::Response) -> Option<String> {
        let id = ui.make_persistent_id("emote_picker");
        let mut picked = None;
        if button.clicked() {
            ui.memory_mut(|m| m.toggle_popup(id));
        }
        let c = &mut self.chat;
        egui::popup::popup_above_or_below_widget(
            ui,
            id,
            button,
            egui::AboveOrBelow::Above,
            egui::PopupCloseBehavior::CloseOnClickOutside,
            |ui| {
                ui.set_width(320.0);
                ui.add(
                    egui::TextEdit::singleline(&mut c.picker_search)
                        .hint_text("Search emotes")
                        .desired_width(f32::INFINITY),
                )
                .named("Search emotes");
                let q = c.picker_search.to_lowercase();
                let fits = |n: &str| q.is_empty() || n.to_lowercase().contains(&q);
                let mut channel: Vec<(String, String)> = c
                    .twitch_emotes
                    .iter()
                    .filter(|e| e.2)
                    .map(|e| (e.0.clone(), e.1.clone()))
                    .chain(c.third_channel.iter().map(|(n, e)| (n.clone(), e.url.clone())))
                    .filter(|(n, _)| fits(n))
                    .collect();
                let mut global: Vec<(String, String)> = c
                    .twitch_emotes
                    .iter()
                    .filter(|e| !e.2)
                    .map(|e| (e.0.clone(), e.1.clone()))
                    .chain(c.third_global.iter().map(|(n, e)| (n.clone(), e.url.clone())))
                    .filter(|(n, _)| fits(n))
                    .collect();
                channel.sort_by_key(|e| e.0.to_lowercase());
                global.sort_by_key(|e| e.0.to_lowercase());
                let emoji: Vec<(String, String)> = PICKER_EMOJI
                    .split(' ')
                    .filter(|_| q.is_empty())
                    .filter_map(|e| {
                        chat_extras::emoji(e)
                            .into_iter()
                            .next()
                            .map(|(_, _, url)| (e.to_string(), url))
                    })
                    .collect();
                c.emotes.poll(ui.ctx());
                egui::ScrollArea::vertical()
                    .max_height(300.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (title, list) in [
                            ("This channel", &channel),
                            ("Everyone", &global),
                            ("Emoji", &emoji),
                        ] {
                            if list.is_empty() {
                                continue;
                            }
                            ui.label(RichText::new(title).font(font_sb(11.5)).color(TEXT_DIM));
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
                                for (name, url) in list.iter().take(600) {
                                    let (r, resp) = ui
                                        .allocate_exact_size(vec2(34.0, 34.0), egui::Sense::click());
                                    widgets::accessible(ui, r, &resp, name);
                                    if resp.hovered() {
                                        ui.painter().rect_filled(r, 4.0, SURFACE_HI);
                                    }
                                    match c.emotes.get(url) {
                                        Some((tex, [w, h])) => {
                                            let s = 28.0 / w.max(h).max(1.0);
                                            ui.painter().image(
                                                tex,
                                                egui::Rect::from_center_size(
                                                    r.center(),
                                                    vec2(w * s, h * s),
                                                ),
                                                egui::Rect::from_min_max(
                                                    egui::pos2(0.0, 0.0),
                                                    egui::pos2(1.0, 1.0),
                                                ),
                                                Color32::WHITE,
                                            );
                                        }
                                        None => {
                                            ui.painter().rect_filled(r.shrink(6.0), 4.0, SURFACE);
                                        }
                                    }
                                    if resp.on_hover_text(name.as_str()).clicked() {
                                        picked = Some(name.clone());
                                    }
                                }
                            });
                            ui.add_space(6.0);
                        }
                        if channel.is_empty() && global.is_empty() && emoji.is_empty() {
                            ui.label(RichText::new("No emotes match").color(MUTED));
                        }
                    });
            },
        );
        if picked.is_some() {
            ui.memory_mut(|m| m.close_popup());
        }
        picked
    }

    pub(super) fn chat_settings(&mut self, ui: &mut Ui) {
        let mut changed = false;
        let s = &mut self.chat.settings;
        settings_card(ui, "Channels", |ui| {
            ui.label(
                RichText::new(
                    "Chat in the Chat panel (Menu → Panels → Chat): reading needs no account; sign in below to type and moderate. \
                     Automation can react to chat messages too.",
                )
                .color(TEXT_DIM),
            );
            ui.add_space(8.0);
            egui::Grid::new("chat_channels")
                .num_columns(2)
                .spacing(vec2(14.0, 8.0))
                .show(ui, |ui| {
                    ui.label(RichText::new("Twitch channel").color(TEXT_DIM));
                    changed |= ui
                        .add_sized([260.0, 26.0], egui::TextEdit::singleline(&mut s.twitch).hint_text("e.g. yourname")).named("Twitch channel")
                        .lost_focus();
                    ui.end_row();
                    ui.label(RichText::new("Kick channel").color(TEXT_DIM));
                    changed |= ui
                        .add_sized([260.0, 26.0], egui::TextEdit::singleline(&mut s.kick).hint_text("e.g. yourname")).named("Kick channel")
                        .lost_focus();
                    ui.end_row();
                    ui.label(RichText::new("Kick chatroom id").color(TEXT_DIM))
                        .on_hover_text("Only if Kick chat says it can't find it: open kick.com/api/v2/channels/<name> in a browser and copy chatroom → id");
                    changed |= ui
                        .add_sized([260.0, 26.0], egui::TextEdit::singleline(&mut s.kick_chatroom).hint_text("Found automatically")).named("Kick chatroom id")
                        .lost_focus();
                    ui.end_row();
                    ui.label(RichText::new("YouTube").color(TEXT_DIM))
                        .on_hover_text("Your @handle or channel link (chat of whatever you're live with), or a video link");
                    changed |= ui
                        .add_sized([260.0, 26.0], egui::TextEdit::singleline(&mut s.youtube).hint_text("e.g. @yourname")).named("YouTube channel")
                        .lost_focus();
                    ui.end_row();
                });
            ui.label(
                RichText::new(
                    "YouTube chat is read the way youtube.com reads it (no key needed, read-only); \
                     it connects once you're live and comes back for the next stream.",
                )
                .font(font(12.0))
                .color(MUTED),
            );
        });
        ui.add_space(14.0);
        // ---- Twitch account ----
        enum Acc {
            SignIn,
            SignOut,
        }
        let mut acc = None;
        let mut acc_help = false;
        {
            use super::chat_account::Flow;
            let signed = self.twitch.account.as_ref().map(|a| a.login.clone());
            let flow = match &self.twitch.flow {
                Flow::Idle => None,
                Flow::Busy(m) => Some((m.to_string(), None)),
                Flow::Waiting(code) => Some((
                    format!("Enter this code on {}:", code.verification_uri),
                    Some((code.user_code.clone(), code.verification_uri.clone())),
                )),
            };
            let note = self
                .twitch
                .note
                .as_ref()
                .filter(|(_, t)| t.elapsed() < Duration::from_secs(15))
                .map(|(n, _)| n.clone());
            let s = &mut self.chat.settings;
            settings_card(ui, "Twitch account (optional)", |ui| {
                ui.label(
                    RichText::new(
                        "Sign in to type in chat and moderate from the panel: reply, delete messages, \
                         time out, ban / unban, slow / followers / subs / emote-only modes, clear chat \
                         and announcements (as the streamer or one of their moderators), and fill the \
                         Twitch Stats, Activity Feed and Stream Information panels. Your password \
                         never goes through OBS Next: you enter a code on twitch.tv, and the sign-in is \
                         kept in Windows Credential Manager.",
                    )
                    .color(TEXT_DIM),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    changed |= ui
                        .radio_value(&mut s.read_only, true, "Read-only")
                        .changed();
                    changed |= ui
                        .radio_value(
                            &mut s.read_only,
                            false,
                            "Use my account (chat and moderate)",
                        )
                        .changed();
                });
                ui.add_space(6.0);
                egui::Grid::new("twitch_account")
                    .num_columns(2)
                    .spacing(vec2(14.0, 8.0))
                    .show(ui, |ui| {
                        ui.label(RichText::new("Client ID").color(TEXT_DIM))
                            .on_hover_text(
                            "dev.twitch.tv/console → Register Your Application: any name, OAuth \
                             Redirect URL http://localhost, Category \"Broadcaster Suite\", Client \
                             Type \"Public\". Then copy its Client ID here.",
                        );
                        changed |= ui
                            .add_sized(
                                [300.0, 26.0],
                                egui::TextEdit::singleline(&mut s.twitch_client_id)
                                    .hint_text("From dev.twitch.tv/console (hover the label)"),
                            ).named("Twitch client ID")
                            .lost_focus();
                        ui.end_row();
                        ui.label(RichText::new("Account").color(TEXT_DIM));
                        ui.horizontal(|ui| match &signed {
                            Some(login) => {
                                ui.label(
                                    RichText::new(format!("Signed in as {login}")).color(TEXT),
                                );
                                if ui.button("Sign out").clicked() {
                                    acc = Some(Acc::SignOut);
                                }
                            }
                            None => {
                                let busy = flow.is_some();
                                if ui
                                    .add_enabled(!busy, egui::Button::new("Sign in with Twitch"))
                                    .clicked()
                                {
                                    acc = Some(Acc::SignIn);
                                }
                            }
                        });
                        ui.end_row();
                    });
                if let Some((text, code)) = &flow {
                    ui.add_space(6.0);
                    ui.label(RichText::new(text).color(TEXT_DIM));
                    if let Some((code, url)) = code {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(code).font(font_sb(22.0)).color(ACCENT));
                            if ui.button("Copy").clicked() {
                                ui.ctx().copy_text(code.clone());
                            }
                            if ui.button("Open the page again").clicked() {
                                super::chat_account::open_url(url);
                            }
                        });
                        ui.label(
                            RichText::new(
                                "Waiting for you to enter it… (this page updates by itself)",
                            )
                            .font(font(12.0))
                            .color(MUTED),
                        );
                    }
                }
                if ui.link("New to this? Step-by-step guide in Help").clicked() {
                    acc_help = true;
                }
                if let Some(n) = &note {
                    ui.label(RichText::new(n).font(font(12.0)).color(WARN));
                }
            });
        }
        if acc_help {
            self.set_view(View::Help);
        }
        match acc {
            Some(Acc::SignIn) => {
                // Save the Client ID typed just now.
                self.save_settings_quietly();
                self.twitch_sign_in();
            }
            Some(Acc::SignOut) => self.twitch_sign_out(),
            None => {}
        }
        ui.add_space(14.0);
        changed |= self.kick_settings_card(ui);
        ui.add_space(14.0);
        let s = &mut self.chat.settings;
        let st = &mut s.style;
        settings_card(ui, "Look", |ui| {
            egui::Grid::new("chat_style")
                .num_columns(2)
                .spacing(vec2(14.0, 8.0))
                .show(ui, |ui| {
                    let label = |ui: &mut Ui, t: &str| {
                        ui.label(RichText::new(t).color(TEXT_DIM));
                    };
                    label(ui, "Font");
                    ui.horizontal(|ui| {
                        changed |= ui
                            .selectable_value(&mut st.font, ChatFont::Regular, "Regular")
                            .changed();
                        changed |= ui
                            .selectable_value(&mut st.font, ChatFont::Monospace, "Monospace")
                            .changed();
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut st.size)
                                    .range(8.0..=48.0)
                                    .suffix(" px"),
                            ).named("Text size")
                            .changed();
                    });
                    ui.end_row();
                    label(ui, "Background");
                    changed |= ui
                        .color_edit_button_srgba_unmultiplied(&mut st.background)
                        .changed();
                    ui.end_row();
                    label(ui, "Text");
                    changed |= ui.color_edit_button_srgb(&mut st.text).changed();
                    ui.end_row();
                    label(ui, "Names");
                    ui.horizontal(|ui| {
                        changed |= ui
                            .selectable_value(&mut st.names, NameColors::Viewer, "Viewers' colours")
                            .changed();
                        changed |= ui
                            .selectable_value(&mut st.names, NameColors::Single, "One colour")
                            .changed();
                        changed |= ui
                            .color_edit_button_srgb(&mut st.name_color)
                            .on_hover_text("One colour (and names without a colour)")
                            .changed();
                        changed |= ui.checkbox(&mut st.bold_names, "Bold").changed();
                    });
                    ui.end_row();
                    label(ui, "Show");
                    ui.horizontal_wrapped(|ui| {
                        changed |= ui.checkbox(&mut st.badges, "Badges").changed();
                        changed |= ui
                            .checkbox(&mut st.emotes, "Emotes and emoji")
                            .changed();
                        changed |= ui
                            .checkbox(&mut st.platform, "Platform")
                            .on_hover_text("Which platform each message is from (with more than one)")
                            .changed();
                        changed |= ui.checkbox(&mut st.time, "Time").changed();
                    });
                    ui.end_row();
                    label(ui, "Emotes");
                    ui.horizontal_wrapped(|ui| {
                        changed |= ui.checkbox(&mut st.animated, "Animated").changed();
                        changed |= ui
                            .checkbox(&mut st.third_party, "BTTV, FFZ and 7TV")
                            .on_hover_text("The channel's and everyone's emotes from those sites, like the StreamElements dock shows")
                            .changed();
                    });
                    ui.end_row();
                    label(ui, "Moderating");
                    changed |= ui
                        .checkbox(&mut st.mod_icons, "Delete / time out / ban icons on messages")
                        .on_hover_text("Signed in to Twitch as the broadcaster or a moderator")
                        .changed();
                    ui.end_row();
                    label(ui, "Bubbles");
                    ui.horizontal(|ui| {
                        changed |= ui
                            .checkbox(&mut st.bubbles, "Each message on a card")
                            .changed();
                        changed |= ui
                            .color_edit_button_srgba_unmultiplied(&mut st.bubble)
                            .changed();
                    });
                    ui.end_row();
                    label(ui, "Subs, raids, gifts");
                    changed |= ui.color_edit_button_srgb(&mut st.highlight).changed();
                    ui.end_row();
                    label(ui, "Spacing");
                    changed |= ui
                        .add(egui::Slider::new(&mut st.gap, 0.0..=24.0).suffix(" px"))
                        .changed();
                    ui.end_row();
                    label(ui, "Keep");
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut st.max_messages)
                                .range(20..=5000)
                                .suffix(" messages"),
                        ).named("Keep messages")
                        .changed();
                    ui.end_row();
                });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Start from").color(TEXT_DIM));
                let keep = st.max_messages;
                if ui.button("Twitch's look").clicked() {
                    *st = ChatStyle::twitch();
                    st.max_messages = keep;
                    changed = true;
                }
                if ui.button("Simple").clicked() {
                    *st = ChatStyle::simple();
                    st.max_messages = keep;
                    changed = true;
                }
            });
        });
        ui.add_space(14.0);
        let style = s.style.clone();
        // Twitch's global badges for the preview (no channel needed).
        if self.chat.badges.is_empty() && !self.chat.preview_badges_asked {
            self.chat.preview_badges_asked = true;
            let tx = self.chat.extras_tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Loaded::Badges(String::new(), chat_extras::badges("", None)));
            });
        }
        let emotes = &mut self.chat.emotes;
        let badges = &self.chat.badges;
        settings_card(ui, "Preview", |ui| {
            let width = ui.available_width();
            emotes.poll(ui.ctx());
            emotes.animate = style.animated;
            let me = vec!["streamer".to_string()];
            let rc = RowCtx {
                layout: LayoutCtx {
                    badges,
                    show_platform: true,
                },
                mentions: &me,
                mod_icons: style.mod_icons,
            };
            egui::Frame::new()
                .fill(rgba(style.background))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(0, 8))
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for mut m in samples() {
                        chat_extras::enrich(&mut m, &[]);
                        message_row(ui, &m, &style, Some(&mut *emotes), &rc);
                    }
                });
            if let Some(t) = emotes.take_next_change() {
                ui.ctx()
                    .request_repaint_after(Duration::from_secs_f32(t.clamp(0.02, 1.0)));
            }
        });
        if changed {
            self.save_settings_quietly();
        }
    }
}

/// What a message row needs besides the message and the style.
struct RowCtx<'a> {
    layout: LayoutCtx<'a>,
    /// Names (lowercase) whose mention highlights a message: yours.
    mentions: &'a [String],
    /// Show the moderator icons (delete, time out, ban) on Twitch messages.
    mod_icons: bool,
}

/// A moderator icon clicked on a row.
#[derive(Clone, Copy, Debug, PartialEq)]
enum RowClick {
    Delete,
    Timeout,
    Ban,
    /// The chatter's name: their user card.
    Name,
}

/// Twitch's announcement colours (the first of each gradient).
fn announcement_color(accent: &str) -> Color32 {
    match accent.to_ascii_uppercase().as_str() {
        "BLUE" => Color32::from_rgb(0, 214, 214),
        "GREEN" => Color32::from_rgb(0, 219, 132),
        "ORANGE" => Color32::from_rgb(255, 179, 26),
        "PURPLE" => Color32::from_rgb(145, 70, 255),
        _ => Color32::from_rgb(169, 112, 255),
    }
}

/// Does `text` mention one of `names` (as "@name" or the bare word)?
fn mentions(text: &str, names: &[String]) -> bool {
    if names.is_empty() {
        return false;
    }
    text.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .any(|w| names.iter().any(|n| w.eq_ignore_ascii_case(n)))
}

/// A small moderator icon: trash (delete), clock (time out), no-entry (ban).
fn paint_mod_icon(p: &egui::Painter, r: egui::Rect, kind: RowClick, color: Color32) {
    let c = r.center();
    let s = r.width() * 0.5;
    let stroke = egui::Stroke::new(1.4_f32, color);
    match kind {
        RowClick::Delete => {
            crate::ui::icons::paint(p, r.shrink(1.0), crate::ui::icons::Icon::Trash, color);
        }
        RowClick::Timeout => {
            p.circle_stroke(c, s * 0.8, stroke);
            p.line_segment([c, c + vec2(0.0, -s * 0.5)], stroke);
            p.line_segment([c, c + vec2(s * 0.38, 0.0)], stroke);
        }
        RowClick::Ban => {
            p.circle_stroke(c, s * 0.8, stroke);
            let d = s * 0.8 * std::f32::consts::FRAC_1_SQRT_2;
            p.line_segment([c + vec2(-d, -d), c + vec2(d, d)], stroke);
        }
        RowClick::Name => {}
    }
}

/// One chat message, Twitch style: replies, mentions, announcements,
/// highlighted and first messages, subs and raids each look like they do
/// there. Returns the row (for its menu) and a moderator icon click.
fn message_row(
    ui: &mut Ui,
    m: &ChatMessage,
    style: &ChatStyle,
    mut emotes: Option<&mut super::emotes::EmoteCache>,
    rc: &RowCtx,
) -> (egui::Response, Option<RowClick>) {
    let family = match style.font {
        ChatFont::Regular => FontFamily::Proportional,
        ChatFont::Monospace => FontFamily::Monospace,
    };
    let size = style.size.clamp(8.0, 48.0);
    let full_w = ui.available_width();
    let mut img = |url: &str, h: f32| -> Option<(f32, f32, egui::TextureId)> {
        if !style.emotes {
            return None;
        }
        let (tex, [tw, th]) = emotes.as_deref_mut()?.get(url)?;
        Some(((h * tw / th.max(1.0)).clamp(4.0, h * 4.0), h, tex))
    };
    let space_w = |h: f32| ui.fonts(|f| f.glyph_width(&FontId::new(h, family.clone()), ' '));

    // How the row looks: a coloured bar on its left, a tint, a header.
    let twitch_purple = Color32::from_rgb(145, 70, 255);
    let muted = widgets::mix(rgb(style.text), rgba(style.background), 0.45);
    // Tints are mixed with the background here (see-through colours come
    // out much brighter: blending is in linear light).
    let under = if style.bubbles {
        rgba(style.bubble)
    } else {
        rgba(style.background)
    };
    let tint_of = |c: Color32, t: f32| widgets::mix(under, c, t);
    let (bar, tint, header): (Option<Color32>, Option<Color32>, Option<(String, Color32)>) =
        if m.extra.kind == "announcement" {
            let c = announcement_color(&m.extra.accent);
            (Some(c), Some(tint_of(c, 0.16)), Some(("Announcement".into(), c)))
        } else if m.extra.kind == "highlighted-message" {
            let c = Color32::from_rgb(117, 94, 188);
            (Some(c), Some(tint_of(c, 0.35)), Some(("Highlighted message".into(), muted)))
        } else if m.event {
            (Some(twitch_purple), Some(tint_of(Color32::WHITE, 0.05)), None)
        } else if m.extra.first {
            let c = Color32::from_rgb(191, 148, 255);
            (Some(c), Some(tint_of(c, 0.1)), Some(("First-time chat".into(), c)))
        } else if !m.event && mentions(&m.text, rc.mentions) {
            (None, Some(tint_of(Color32::from_rgb(235, 4, 0), 0.22)), None)
        } else if m.extra.bits > 0 {
            let c = Color32::from_rgb(169, 112, 255);
            (
                Some(c),
                Some(tint_of(c, 0.1)),
                Some((format!("Cheered {} bits", m.extra.bits), c)),
            )
        } else {
            (None, None, None)
        };
    let reply = m.extra.reply.as_ref().map(|(who, text)| {
        (format!("Replying to @{who}: {text}"), muted)
    });

    let can_mod = rc.mod_icons && m.platform == Platform::Twitch && !m.user_id.is_empty();
    let icon_sz = (size * 1.15).round();
    let icons_w = if can_mod { icon_sz * 3.0 + 10.0 } else { 0.0 };
    let pad_x = 8.0 + if bar.is_some() { 4.0 } else { 0.0 };
    let pad_y = (style.gap.clamp(0.0, 24.0) / 2.0).max(2.0) + if style.bubbles { 3.0 } else { 0.0 };
    let text_w = full_w - pad_x - 8.0 - icons_w - if style.bubbles { 8.0 } else { 0.0 };

    let (mut job, places) = layout(m, style, text_w, &mut img, &space_w, &rc.layout);
    if m.deleted {
        for sec in &mut job.sections {
            sec.format.strikethrough = egui::Stroke::new(1.0_f32, rgb(style.text).linear_multiply(0.6));
            sec.format.color = sec.format.color.linear_multiply(0.45);
        }
    }
    let galley = ui.fonts(|f| f.layout_job(job));
    // Small lines above the message (reply, announcement…).
    let small = FontId::new(size * 0.85, family.clone());
    let lines: Vec<std::sync::Arc<egui::Galley>> = header
        .iter()
        .chain(reply.iter())
        .map(|(t, c)| widgets::elided(ui, t, small.clone(), *c, text_w))
        .collect();
    let lines_h: f32 = lines.iter().map(|g| g.size().y + 2.0).sum();
    let h = pad_y * 2.0 + lines_h + galley.size().y;
    let (rect, resp) = ui.allocate_exact_size(vec2(full_w, h), egui::Sense::click());
    if !ui.is_rect_visible(rect) {
        return (resp, None);
    }

    // Background: the card, the tint, the hover.
    let p = ui.painter();
    let card = if style.bubbles {
        rect.shrink2(vec2(4.0, 2.0))
    } else {
        rect
    };
    if style.bubbles {
        p.rect_filled(card, 8.0, rgba(style.bubble));
    }
    let radius = if style.bubbles { 8.0 } else { 0.0 };
    let fill = match (tint, resp.hovered()) {
        (t, true) => Some(widgets::mix(t.unwrap_or(under), Color32::WHITE, 0.05)),
        (t, false) => t,
    };
    if let Some(f) = fill {
        p.rect_filled(card, radius, f);
    }
    if let Some(c) = bar {
        p.rect_filled(
            egui::Rect::from_min_size(card.min, vec2(4.0, card.height())),
            0.0,
            c,
        );
    }

    // Moderator icons (they take the click before the row does).
    let mut click = None;
    let mut x = rect.left() + pad_x;
    let mut y = rect.top() + pad_y;
    for g in &lines {
        p.galley(egui::pos2(x + icons_w, y), g.clone(), muted);
        y += g.size().y + 2.0;
    }
    if can_mod {
        let first_line_h = galley.rows.first().map(|r| r.height()).unwrap_or(size);
        for (k, kind) in [RowClick::Delete, RowClick::Timeout, RowClick::Ban]
            .into_iter()
            .enumerate()
        {
            let r = egui::Rect::from_min_size(
                egui::pos2(x, y + (first_line_h - icon_sz) / 2.0),
                vec2(icon_sz, icon_sz),
            );
            let id = resp.id.with(("mod_icon", k));
            let tip = match kind {
                RowClick::Delete => "Delete message",
                RowClick::Timeout => "Time out 10 min",
                RowClick::Ban => "Ban",
                RowClick::Name => "",
            };
            let r_resp = ui.interact(r.expand(2.0), id, egui::Sense::click());
            widgets::accessible(ui, r, &r_resp, &format!("{tip} {}", m.user));
            let col = if r_resp.hovered() {
                if kind == RowClick::Ban {
                    REC
                } else {
                    rgb(style.text)
                }
            } else {
                muted
            };
            paint_mod_icon(ui.painter(), r, kind, col);
            if r_resp.on_hover_text(tip).clicked() {
                click = Some(kind);
            }
            x += icon_sz + 4.0;
        }
        x += 6.0;
    }

    // The text, then each image over the room left for it.
    let tint_img = if m.deleted {
        Color32::from_white_alpha(90)
    } else {
        Color32::WHITE
    };
    let origin = egui::pos2(x, y);
    // The chatter's name opens their card.
    let name_sec = galley
        .job
        .sections
        .iter()
        .position(|s| galley.job.text.get(s.byte_range.clone()) == Some(m.user.as_str()));
    if let Some(sec) = name_sec.filter(|_| !m.user_id.is_empty() || m.platform != Platform::Twitch) {
        let mut name_rect = egui::Rect::NOTHING;
        for row in &galley.rows {
            for g in row.glyphs.iter().filter(|g| g.section_index as usize == sec) {
                name_rect = name_rect.union(egui::Rect::from_min_size(
                    egui::pos2(g.pos.x, row.rect.top()),
                    vec2(g.advance_width, row.rect.height()),
                ));
            }
        }
        if name_rect.is_positive() {
            let r = name_rect.translate(origin.to_vec2());
            let n_resp = ui
                .interact(r, resp.id.with("name"), egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            widgets::accessible(ui, r, &n_resp, &format!("{} user card", m.user));
            if n_resp.hovered() {
                ui.painter().line_segment(
                    [r.left_bottom(), r.right_bottom()],
                    egui::Stroke::new(1.0_f32, name_color(m, style)),
                );
            }
            if n_resp.clicked() {
                click = Some(RowClick::Name);
            }
        }
    }
    let p = ui.painter();
    p.galley(origin, galley.clone(), rgb(style.text));
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    let rect_at = |pl: &Place| {
        let at = galley.pos_from_ccursor(egui::text::CCursor::new(pl.index));
        let [w, h] = pl.size;
        egui::Rect::from_min_size(
            egui::pos2(origin.x + at.min.x + pl.dx, origin.y + at.center().y - h / 2.0),
            vec2(w, h),
        )
    };
    for pl in places.iter().filter(|p| !p.overlay) {
        p.image(pl.tex, rect_at(pl), uv, tint_img);
    }
    // Zero-width emotes: centred over the image they follow.
    for pl in places.iter().filter(|p| p.overlay) {
        let Some(base) = places.iter().find(|b| !b.overlay && b.index == pl.index) else {
            continue;
        };
        let under = rect_at(base);
        p.image(
            pl.tex,
            egui::Rect::from_center_size(under.center(), vec2(pl.size[0], pl.size[1])),
            uv,
            tint_img,
        );
    }
    (resp, click)
}

/// Tab completion in progress: the text before the word, the names that
/// fit, which one is in, and the text it gave (another Tab moves on while
/// the text is still that).
#[derive(Clone, Debug, Default)]
pub(crate) struct Completion {
    before: String,
    candidates: Vec<String>,
    index: usize,
    result: String,
}

/// Emoji offered in the picker.
const PICKER_EMOJI: &str = "😀 😂 🤣 😅 😊 😍 😘 😎 🤔 😐 🙄 😴 😭 😡 🤯 😱 🥳 🥺 😈 💀 \
     👍 👎 👏 🙏 💪 👀 👋 🤝 ✌️ 🤞 ❤️ 🧡 💛 💚 💙 💜 🖤 💔 💯 🔥 ✨ ⭐ 🎉 🎮 🏆 \
     💰 🍕 🍿 ☕ 🚀 ⚡ 💤 ✅ ❌ ❓ ❗ 🎵 🐐 🤡 🫡 🫠";

/// The emote picker's button (a smiley).
fn emote_button(ui: &mut Ui) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(32.0, 32.0), egui::Sense::click());
    widgets::accessible(ui, r, &resp, "Emotes");
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(r, 6.0, SURFACE_HI);
    }
    let c = r.center();
    let col = if resp.hovered() { TEXT } else { TEXT_DIM };
    let stroke = egui::Stroke::new(1.5_f32, col);
    p.circle_stroke(c, 8.0, stroke);
    p.circle_filled(c + vec2(-2.8, -2.2), 1.2, col);
    p.circle_filled(c + vec2(2.8, -2.2), 1.2, col);
    let smile: Vec<egui::Pos2> = (0..=8)
        .map(|i| {
            let a = std::f32::consts::PI * (0.15 + 0.7 * i as f32 / 8.0);
            c + vec2(a.cos() * 4.6, a.sin() * 4.6)
        })
        .collect();
    p.add(egui::Shape::line(smile, stroke));
    resp.on_hover_text("Emotes")
}

/// "30 s", "10 min", "1 day"… for chat mode lengths.
fn mode_length(secs: u32) -> String {
    match secs {
        0 => "any".into(),
        s if s % 2_592_000 == 0 => format!("{} mo", s / 2_592_000),
        s if s % 604_800 == 0 => format!("{} w", s / 604_800),
        s if s % 86_400 == 0 => format!("{} d", s / 86_400),
        s if s % 3600 == 0 => format!("{} h", s / 3600),
        s if s % 60 == 0 => format!("{} min", s / 60),
        s => format!("{s} s"),
    }
}

/// The chat modes on now (from ROOMSTATE / Helix), as chips: their label
/// and the change that turns each off.
fn mode_chips(
    modes: &std::collections::HashMap<String, String>,
) -> Vec<(String, serde_json::Value)> {
    use serde_json::json;
    let num = |k: &str| modes.get(k).and_then(|v| v.parse::<i64>().ok());
    let mut out = Vec::new();
    if let Some(s) = num("slow").filter(|s| *s > 0) {
        out.push((
            format!("Slow {}", mode_length(s as u32)),
            json!({ "slow_mode": false }),
        ));
    }
    if let Some(m) = num("followers-only").filter(|m| *m >= 0) {
        let label = if m == 0 {
            "Followers-only".to_string()
        } else {
            format!("Followers {}", mode_length(m as u32 * 60))
        };
        out.push((label, json!({ "follower_mode": false })));
    }
    if num("subs-only").is_some_and(|v| v > 0) {
        out.push(("Subs-only".into(), json!({ "subscriber_mode": false })));
    }
    if num("emote-only").is_some_and(|v| v > 0) {
        out.push(("Emote-only".into(), json!({ "emote_mode": false })));
    }
    if num("r9k").is_some_and(|v| v > 0) {
        out.push(("Unique chat".into(), json!({ "unique_chat_mode": false })));
    }
    out
}

/// What was picked in the chat settings menu.
enum MenuPick {
    Mod(super::chat_account::ModAction),
    Announce,
    Clear,
    Help,
}

/// Twitch's chat settings: slow mode and followers-only lengths, the
/// other modes, announcing, clearing.
fn chat_settings_menu(
    ui: &mut Ui,
    modes: &std::collections::HashMap<String, String>,
    typed: &str,
) -> Option<MenuPick> {
    use super::chat_account::ModAction;
    use serde_json::json;
    let num = |k: &str| modes.get(k).and_then(|v| v.parse::<i64>().ok());
    let mut pick = None;
    let choices = |ui: &mut Ui, current: Option<i64>, list: &[(i64, &str)]| -> Option<i64> {
        let mut out = None;
        ui.horizontal_wrapped(|ui| {
            ui.set_max_width(widgets::MENU_WIDTH);
            ui.add_space(6.0);
            for (v, label) in list {
                if ui
                    .selectable_label(current == Some(*v), RichText::new(*label).font(font(12.0)))
                    .clicked()
                {
                    out = Some(*v);
                }
            }
        });
        out
    };

    widgets::menu_label(ui, "SLOW MODE");
    let slow = num("slow").filter(|s| *s > 0).unwrap_or(0);
    if let Some(s) = choices(
        ui,
        Some(slow),
        &[
            (0, "Off"),
            (3, "3s"),
            (5, "5s"),
            (10, "10s"),
            (20, "20s"),
            (30, "30s"),
            (60, "60s"),
            (120, "120s"),
        ],
    ) {
        pick = Some(MenuPick::Mod(ModAction::Modes(if s == 0 {
            json!({ "slow_mode": false })
        } else {
            json!({ "slow_mode": true, "slow_mode_wait_time": s })
        })));
    }
    widgets::menu_label(ui, "FOLLOWERS-ONLY");
    let followers = num("followers-only").unwrap_or(-1);
    if let Some(m) = choices(
        ui,
        Some(followers),
        &[
            (-1, "Off"),
            (0, "Any"),
            (10, "10m"),
            (30, "30m"),
            (60, "1h"),
            (1440, "1d"),
            (10080, "1w"),
            (43200, "1mo"),
            (129600, "3mo"),
        ],
    ) {
        pick = Some(MenuPick::Mod(ModAction::Modes(if m < 0 {
            json!({ "follower_mode": false })
        } else {
            json!({ "follower_mode": true, "follower_mode_duration": m })
        })));
    }
    widgets::menu_separator(ui);
    for (key, field, label) in [
        ("subs-only", "subscriber_mode", "Subscribers-only chat"),
        ("emote-only", "emote_mode", "Emote-only chat"),
        ("r9k", "unique_chat_mode", "Unique chat (no repeats)"),
    ] {
        let on = num(key).is_some_and(|v| v > 0);
        if widgets::menu_check(ui, on, label).clicked() {
            let mut change = json!({});
            change[field] = json!(!on);
            pick = Some(MenuPick::Mod(ModAction::Modes(change)));
        }
    }
    widgets::menu_separator(ui);
    if !typed.is_empty()
        && !typed.starts_with('/')
        && widgets::menu_item(ui, Some(crate::ui::icons::Icon::Bell), "Announce what's typed")
            .clicked()
    {
        pick = Some(MenuPick::Announce);
    }
    if widgets::menu_item(ui, Some(crate::ui::icons::Icon::Help), "Chat commands").clicked() {
        pick = Some(MenuPick::Help);
    }
    if widgets::menu_item_colored(
        ui,
        Some(crate::ui::icons::Icon::Trash),
        "Clear chat for everyone…",
        REC,
    )
    .clicked()
    {
        pick = Some(MenuPick::Clear);
    }
    pick
}

/// A typed chat command ("/ban name", "/slow 30"…), Twitch's own set.
#[derive(Clone, Debug, PartialEq)]
enum Command {
    Mod(super::chat_account::ModAction),
    /// /help: list them.
    Help,
}

/// What /help lists.
const COMMANDS_HELP: &str = "Commands: /ban name [reason], /unban name, /timeout name \
     [10m|1h|1d|seconds] [reason], /untimeout name, /slow [seconds], /slowoff, \
     /followers [10m|1h|1d|1w|1mo], /followersoff, /subscribers, /subscribersoff, \
     /emoteonly, /emoteonlyoff, /uniquechat, /uniquechatoff, /clear, /announce text";

/// "10m", "1h", "2d", "1w", "1mo", "90" (seconds) → seconds.
fn parse_duration(s: &str) -> Option<u32> {
    let s = s.trim().to_lowercase();
    let (num, mul) = if let Some(n) = s.strip_suffix("mo") {
        (n, 30 * 86400)
    } else if let Some(n) = s.strip_suffix('w') {
        (n, 7 * 86400)
    } else if let Some(n) = s.strip_suffix('d') {
        (n, 86400)
    } else if let Some(n) = s.strip_suffix('h') {
        (n, 3600)
    } else if let Some(n) = s.strip_suffix('m') {
        (n, 60)
    } else if let Some(n) = s.strip_suffix('s') {
        (n, 1)
    } else {
        (s.as_str(), 1)
    };
    num.parse::<u32>().ok()?.checked_mul(mul)
}

/// A login name typed after a command ("@Name" → "name").
fn login_arg(s: Option<&str>) -> Result<String, String> {
    let n = s
        .unwrap_or_default()
        .trim_start_matches('@')
        .to_lowercase();
    if n.is_empty() || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        Err("Type a user name after the command".into())
    } else {
        Ok(n)
    }
}

/// `text` as a command: None for a plain message, Err for a bad command.
fn parse_command(text: &str) -> Result<Option<Command>, String> {
    use super::chat_account::ModAction;
    use serde_json::json;
    let Some(rest) = text.strip_prefix('/') else {
        return Ok(None);
    };
    let mut words = rest.split_whitespace();
    let cmd = words.next().unwrap_or_default().to_lowercase();
    let arg = words.next();
    let tail = |skip: usize| rest.split_whitespace().skip(skip).collect::<Vec<_>>().join(" ");
    let modes = |v: serde_json::Value| Ok(Some(Command::Mod(ModAction::Modes(v))));
    match cmd.as_str() {
        "help" | "commands" => Ok(Some(Command::Help)),
        "ban" => Ok(Some(Command::Mod(ModAction::BanLogin {
            login: login_arg(arg)?,
            seconds: None,
            reason: tail(2),
        }))),
        "unban" | "untimeout" => Ok(Some(Command::Mod(ModAction::UnbanLogin(login_arg(
            arg,
        )?)))),
        "timeout" => {
            let login = login_arg(arg)?;
            let third = rest.split_whitespace().nth(2);
            let (seconds, reason) = match third.and_then(parse_duration) {
                Some(s) => (s, tail(3)),
                None => (600, tail(2)),
            };
            if !(1..=1_209_600).contains(&seconds) {
                return Err("A time-out is 1 second to 2 weeks".into());
            }
            Ok(Some(Command::Mod(ModAction::BanLogin {
                login,
                seconds: Some(seconds),
                reason,
            })))
        }
        "slow" => {
            let s = match arg {
                Some(a) => parse_duration(a).ok_or("Slow mode: seconds, e.g. /slow 30")?,
                None => 30,
            };
            if !(3..=120).contains(&s) {
                return Err("Slow mode is 3 to 120 seconds".into());
            }
            modes(json!({ "slow_mode": true, "slow_mode_wait_time": s }))
        }
        "slowoff" => modes(json!({ "slow_mode": false })),
        "followers" => {
            let mins = match arg {
                Some(a) => {
                    // A bare number is minutes here (as on Twitch).
                    let secs = if a.chars().all(|c| c.is_ascii_digit()) {
                        a.parse::<u32>().ok().map(|m| m * 60)
                    } else {
                        parse_duration(a)
                    };
                    secs.ok_or("Followers-only: e.g. /followers 10m")? / 60
                }
                None => 0,
            };
            if mins > 129_600 {
                return Err("Followers-only is up to 3 months".into());
            }
            modes(json!({ "follower_mode": true, "follower_mode_duration": mins }))
        }
        "followersoff" => modes(json!({ "follower_mode": false })),
        "subscribers" => modes(json!({ "subscriber_mode": true })),
        "subscribersoff" => modes(json!({ "subscriber_mode": false })),
        "emoteonly" => modes(json!({ "emote_mode": true })),
        "emoteonlyoff" => modes(json!({ "emote_mode": false })),
        "uniquechat" | "r9kbeta" => modes(json!({ "unique_chat_mode": true })),
        "uniquechatoff" | "r9kbetaoff" => modes(json!({ "unique_chat_mode": false })),
        "clear" => Ok(Some(Command::Mod(ModAction::ClearChat))),
        "announce" => {
            let t = tail(1);
            if t.is_empty() {
                Err("Type the announcement after /announce".into())
            } else {
                Ok(Some(Command::Mod(ModAction::Announce(t))))
            }
        }
        "me" => Err("Twitch doesn't let apps send /me messages".into()),
        _ => Err(format!("Unknown command /{cmd} (/help lists them)")),
    }
}

#[cfg(test)]
mod emote_layout_tests {
    use super::*;

    /// Loaded emotes become one spacer character each, at the right place;
    /// others keep their name.
    #[test]
    fn emotes_get_room() {
        let text = "hi Kappa and LUL!".to_string();
        let emote = |s: usize, e: usize, url: &str| chat::Emote {
            zero_width: false,
            emoji: false,
            start: s,
            end: e,
            name: text[s..e].to_string(),
            url: url.into(),
        };
        let m = ChatMessage {
            extra: Default::default(),
            platform: Platform::Twitch,
            user: "a".into(),
            color: None,
            text: text.clone(),
            badges: Vec::new(),
            event: false,
            at: std::time::SystemTime::UNIX_EPOCH,
            id: String::new(),
            user_id: String::new(),
            deleted: false,
            emotes: vec![emote(3, 8, "loaded"), emote(13, 16, "missing")],
        };
        let style = ChatStyle {
            platform: false,
            badges: false,
            ..Default::default()
        };
        let mut sizes = |url: &str, h: f32| {
            (url == "loaded").then_some((28.0, h, egui::TextureId::Managed(1)))
        };
        let badges = Badges::new();
        let ctx = LayoutCtx {
            badges: &badges,
            show_platform: false,
        };
        let (job, places) = layout(&m, &style, 400.0, &mut sizes, &|_| 5.0, &ctx);
        assert_eq!(job.text, "a: hi   and LUL!");
        assert_eq!(places.len(), 1);
        let p = places[0];
        assert_eq!(job.text.chars().nth(p.index), Some(' '));
        assert_eq!(p.index, "a: hi ".chars().count());
        assert_eq!(p.size[0], 28.0);
        assert!(!p.overlay);
    }

    /// A zero-width emote after another one is drawn over it.
    #[test]
    fn zero_width_overlays() {
        let text = "x Pog Hat".to_string();
        let mk = |s: usize, e: usize, url: &str, zw: bool| chat::Emote {
            start: s,
            end: e,
            name: text[s..e].to_string(),
            url: url.into(),
            zero_width: zw,
            emoji: false,
        };
        let m = ChatMessage {
            extra: Default::default(),
            platform: Platform::Twitch,
            user: "a".into(),
            color: None,
            text: text.clone(),
            badges: Vec::new(),
            event: false,
            at: std::time::SystemTime::UNIX_EPOCH,
            id: String::new(),
            user_id: String::new(),
            deleted: false,
            emotes: vec![mk(2, 5, "pog", false), mk(6, 9, "hat", true)],
        };
        let style = ChatStyle {
            platform: false,
            badges: false,
            ..Default::default()
        };
        let mut sizes = |_: &str, h: f32| Some((20.0, h, egui::TextureId::Managed(1)));
        let badges = Badges::new();
        let ctx = LayoutCtx {
            badges: &badges,
            show_platform: false,
        };
        let (job, places) = layout(&m, &style, 400.0, &mut sizes, &|_| 5.0, &ctx);
        assert_eq!(job.text, "a: x  ");
        assert_eq!(places.len(), 2);
        assert!(places[1].overlay);
        assert_eq!(places[0].index, places[1].index);
    }

    #[test]
    fn commands() {
        use super::super::chat_account::ModAction;
        assert_eq!(parse_command("hello"), Ok(None));
        assert_eq!(
            parse_command("/timeout @Bad_Guy 1h spam"),
            Ok(Some(Command::Mod(ModAction::BanLogin {
                login: "bad_guy".into(),
                seconds: Some(3600),
                reason: "spam".into(),
            })))
        );
        assert_eq!(
            parse_command("/timeout someone being rude"),
            Ok(Some(Command::Mod(ModAction::BanLogin {
                login: "someone".into(),
                seconds: Some(600),
                reason: "being rude".into(),
            })))
        );
        assert_eq!(
            parse_command("/ban x"),
            Ok(Some(Command::Mod(ModAction::BanLogin {
                login: "x".into(),
                seconds: None,
                reason: String::new(),
            })))
        );
        assert_eq!(
            parse_command("/slow 10"),
            Ok(Some(Command::Mod(ModAction::Modes(
                serde_json::json!({ "slow_mode": true, "slow_mode_wait_time": 10 })
            ))))
        );
        assert_eq!(
            parse_command("/followers 30"),
            Ok(Some(Command::Mod(ModAction::Modes(
                serde_json::json!({ "follower_mode": true, "follower_mode_duration": 30 })
            ))))
        );
        assert!(parse_command("/slow 500").is_err());
        assert!(parse_command("/ban").is_err());
        assert!(parse_command("/nope").is_err());
        assert_eq!(parse_command("/help"), Ok(Some(Command::Help)));
    }

    #[test]
    fn mention_words() {
        let me = vec!["streamer".to_string()];
        assert!(mentions("hey @Streamer!", &me));
        assert!(mentions("streamer gg", &me));
        assert!(!mentions("streamers gg", &me));
    }
}
