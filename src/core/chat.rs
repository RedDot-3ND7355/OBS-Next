//! Read-only chat for the Chat panel: Twitch (anonymous IRC over WebSocket)
//! and Kick (its public Pusher channel). Each runs on its own thread,
//! reconnects by itself and sends events to the UI.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Twitch,
    Kick,
    YouTube,
}

impl Platform {
    pub fn label(self) -> &'static str {
        match self {
            Platform::Twitch => "Twitch",
            Platform::Kick => "Kick",
            Platform::YouTube => "YouTube",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ChatMessage {
    pub platform: Platform,
    pub user: String,
    /// The name colour the user picked, if any.
    pub color: Option<[u8; 3]>,
    pub text: String,
    /// "broadcaster", "moderator", "vip", "subscriber"… (lowercase).
    pub badges: Vec<String>,
    /// Subs, raids, gifts… (shown highlighted).
    pub event: bool,
    pub at: std::time::SystemTime,
    /// The platform's ids (moderation).
    pub id: String,
    pub user_id: String,
    /// Removed by a moderator (shown struck through).
    pub deleted: bool,
    /// Emotes in `text` (shown as images), in order.
    pub emotes: Vec<Emote>,
    /// Twitch's extras (replies, /me, announcements…).
    pub extra: Extra,
}

/// What Twitch tells about a message beyond its text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extra {
    /// "/me": the text is shown in the name's colour.
    pub action: bool,
    /// Twitch's `msg-id`: "highlighted-message" (channel points),
    /// "announcement", "sub", "resub", "subgift", "raid"… ("" for plain).
    pub kind: String,
    /// An announcement's colour (PRIMARY, BLUE, GREEN, ORANGE, PURPLE).
    pub accent: String,
    /// The message replied to: (its author, its text).
    pub reply: Option<(String, String)>,
    /// The sender's first message in this channel.
    pub first: bool,
    /// Bits cheered with it.
    pub bits: u32,
    /// Events: months subscribed, subs gifted, raiders (whichever applies).
    pub months: u32,
    pub amount: u32,
    /// Events: "Tier 1/2/3", "Prime"; a Super Chat's amount ("$20.00").
    pub tier: String,
    /// Events: the chatter's own words (without the platform's text).
    pub said: String,
    /// One of the subs of a gift bundle (the bundle has its own event).
    pub in_bundle: bool,
    /// The chatter's picture, when the platform sends it (YouTube); else
    /// looked up (`chat_images::avatar`).
    pub avatar: String,
}

/// An emote inside a message's text: its byte range there, its name and
/// where its image is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Emote {
    pub start: usize,
    pub end: usize,
    pub name: String,
    pub url: String,
    /// Drawn over the emote before it (7TV / BTTV / FFZ overlays).
    pub zero_width: bool,
    /// A Unicode emoji (drawn at the text's size, not an emote's).
    pub emoji: bool,
}

/// Twitch's `emotes` tag ("25:0-4,12-16/1902:6-10", in characters) as
/// emotes over `text`, each moved `offset` bytes on.
fn twitch_emotes(tag: &str, text: &str, offset: usize) -> Vec<Emote> {
    // Byte offset of every character (and of the end).
    let bounds: Vec<usize> = text
        .char_indices()
        .map(|(i, _)| i)
        .chain(Some(text.len()))
        .collect();
    let mut out = Vec::new();
    for entry in tag.split('/').filter(|e| !e.is_empty()) {
        let Some((id, spots)) = entry.split_once(':') else {
            continue;
        };
        // Ids are digits or "emotesv2_…": nothing that could leave the URL.
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        for spot in spots.split(',') {
            let Some((a, b)) = spot.split_once('-') else {
                continue;
            };
            let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) else {
                continue;
            };
            let (Some(&start), Some(&end)) = (bounds.get(a), bounds.get(b + 1)) else {
                continue;
            };
            if start >= end {
                continue;
            }
            out.push(Emote {
                start: start + offset,
                end: end + offset,
                name: text[start..end].to_string(),
                // "default": animated when the emote is.
                url: format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0"),
                ..Default::default()
            });
        }
    }
    out.sort_by_key(|e| e.start);
    // Overlaps (malformed tags) are dropped.
    let mut last = 0;
    out.retain(|e| {
        let ok = e.start >= last;
        if ok {
            last = e.end;
        }
        ok
    });
    out
}

// Messages are the big, common case: boxing them would only add work.
#[allow(clippy::large_enum_variant)]
pub enum ChatEvent {
    Status(Platform, String),
    Message(ChatMessage),
    /// A message was deleted (its id).
    Deleted(String),
    /// A user was timed out or banned (their id); None: chat cleared.
    Cleared(Option<String>),
    /// Twitch chat modes as tags ("slow", "followers-only", "subs-only",
    /// "emote-only", "r9k" → value; only the ones that changed).
    RoomState(Vec<(String, String)>),
    /// The state sent on joining: the Twitch channel's user id (for its
    /// BTTV / FFZ / 7TV emotes and badges) and its chat modes.
    RoomBundle(String, Vec<(String, String)>),
}

/// A running chat connection; dropping it disconnects.
pub struct ChatClient {
    pub platform: Platform,
    pub channel: String,
    stop: Arc<AtomicBool>,
}

impl ChatClient {
    pub(crate) fn new(platform: Platform, channel: String, stop: Arc<AtomicBool>) -> Self {
        Self {
            platform,
            channel,
            stop,
        }
    }
}

impl Drop for ChatClient {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Where chat events arrive (one receiver for every connection). The
/// Multistream Chat sources see each one first (`chat_bus`).
pub fn events() -> (Sender<ChatEvent>, Receiver<ChatEvent>) {
    let (tx_raw, rx_raw) = channel();
    let (tx, rx) = channel();
    super::chat_bus::tee(rx_raw, tx);
    (tx_raw, rx)
}

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

fn set_timeout(ws: &mut Socket) {
    let t = Some(Duration::from_millis(500));
    match ws.get_mut() {
        MaybeTlsStream::Plain(s) => {
            let _ = s.set_read_timeout(t);
        }
        MaybeTlsStream::NativeTls(s) => {
            let _ = s.get_mut().set_read_timeout(t);
        }
        _ => {}
    }
}

fn is_timeout(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io)
        if matches!(io.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))
}

/// Run `session` until stopped, reconnecting after 2, 4… 30 s.
pub(crate) fn keep_connected(
    platform: Platform,
    stop: Arc<AtomicBool>,
    tx: Sender<ChatEvent>,
    mut session: impl FnMut(&AtomicBool, &Sender<ChatEvent>) -> Result<(), String> + Send + 'static,
) {
    std::thread::Builder::new()
        .name(format!("{} chat", platform.label()))
        .spawn(move || {
            let mut wait = 2u64;
            while !stop.load(Ordering::SeqCst) {
                let started = Instant::now();
                let why = match session(&stop, &tx) {
                    Ok(()) => "disconnected".to_string(),
                    Err(e) => e,
                };
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                if started.elapsed() > Duration::from_secs(60) {
                    wait = 2;
                }
                let _ = tx.send(ChatEvent::Status(
                    platform,
                    format!("{why} — reconnecting in {wait} s"),
                ));
                let until = Instant::now() + Duration::from_secs(wait);
                while Instant::now() < until && !stop.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(200));
                }
                wait = (wait * 2).min(30);
            }
        })
        .ok();
}

// ---- Twitch -----------------------------------------------------------------

/// Twitch chat of `channel`, read anonymously (no account needed).
pub fn twitch(channel: &str, tx: Sender<ChatEvent>) -> ChatClient {
    let channel = channel.trim().trim_start_matches('#').to_lowercase();
    let stop = Arc::new(AtomicBool::new(false));
    let ch = channel.clone();
    keep_connected(Platform::Twitch, stop.clone(), tx, move |stop, tx| {
        twitch_session(&ch, stop, tx)
    });
    ChatClient {
        platform: Platform::Twitch,
        channel,
        stop,
    }
}

fn twitch_session(channel: &str, stop: &AtomicBool, tx: &Sender<ChatEvent>) -> Result<(), String> {
    // OBSNEXT_IRC_URL: a local test server instead (tests only).
    let url = std::env::var("OBSNEXT_IRC_URL")
        .ok()
        .filter(|u| u.starts_with("ws://127.0.0.1:"))
        .unwrap_or_else(|| "wss://irc-ws.chat.twitch.tv:443".into());
    let (mut ws, _) = tungstenite::connect(url.as_str())
        .map_err(|e| format!("can't reach Twitch chat: {e}"))?;
    set_timeout(&mut ws);
    let nick = format!("justinfan{}", 10000 + std::process::id() % 80000);
    for line in [
        "CAP REQ :twitch.tv/tags twitch.tv/commands".to_string(),
        "PASS SCHMOOPIIE".into(),
        format!("NICK {nick}"),
        format!("JOIN #{channel}"),
    ] {
        ws.send(Message::Text(line))
            .map_err(|e| format!("Twitch chat: {e}"))?;
    }
    let _ = tx.send(ChatEvent::Status(
        Platform::Twitch,
        format!("connected to #{channel}"),
    ));
    while !stop.load(Ordering::SeqCst) {
        let msg = match ws.read() {
            Ok(m) => m,
            Err(e) if is_timeout(&e) => continue,
            Err(e) => return Err(format!("Twitch chat: {e}")),
        };
        let Message::Text(text) = msg else { continue };
        for line in text.lines() {
            if line.starts_with("PING") {
                let _ = ws.send(Message::Text(line.replacen("PING", "PONG", 1)));
                continue;
            }
            if let Some(ev) = parse_irc(line) {
                let _ = tx.send(ev);
            }
        }
    }
    let _ = ws.close(None);
    Ok(())
}

/// One Twitch IRC line → a message (PRIVMSG), an event (USERNOTICE), a
/// deletion / timeout (CLEARMSG / CLEARCHAT) or chat modes (ROOMSTATE).
fn parse_irc(line: &str) -> Option<ChatEvent> {
    let (tags, rest) = match line.strip_prefix('@') {
        Some(l) => l.split_once(' ')?,
        None => ("", line),
    };
    let tag = |name: &str| {
        tags.split(';')
            .find_map(|kv| kv.strip_prefix(name)?.strip_prefix('='))
            .map(unescape_tag)
    };
    // ":nick!nick@nick.tmi.twitch.tv PRIVMSG #chan :text"
    let rest = rest.strip_prefix(':')?;
    let (prefix, rest) = rest.split_once(' ')?;
    let (command, rest) = rest.split_once(' ').unwrap_or((rest, ""));
    let text = rest.split_once(" :").map(|(_, t)| t).unwrap_or("");
    let login = prefix.split('!').next().unwrap_or_default();
    let user = tag("display-name")
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| login.to_string());
    let color = tag("color").and_then(|c| parse_hex(&c));
    // "set/version" ("subscriber/12": which badge image).
    let badges: Vec<String> = tag("badges")
        .unwrap_or_default()
        .split(',')
        .filter(|b| !b.is_empty() && !b.starts_with('/'))
        .map(|b| b.to_lowercase())
        .collect();
    match command {
        "CLEARMSG" => return tag("target-msg-id").map(ChatEvent::Deleted),
        "CLEARCHAT" => return Some(ChatEvent::Cleared(tag("target-user-id"))),
        "ROOMSTATE" => {
            let modes: Vec<(String, String)> =
                ["slow", "followers-only", "subs-only", "emote-only", "r9k"]
                    .iter()
                    .filter_map(|k| tag(k).map(|v| (k.to_string(), v)))
                    .collect();
            // The full state (on joining) carries the channel's id.
            if let Some(id) = tag("room-id").filter(|i| i.chars().all(|c| c.is_ascii_digit())) {
                if modes.len() >= 4 {
                    return Some(ChatEvent::RoomBundle(id, modes));
                }
            }
            return Some(ChatEvent::RoomState(modes));
        }
        _ => {}
    }
    let emote_tag = tag("emotes").unwrap_or_default();
    let mut extra = Extra {
        kind: tag("msg-id").unwrap_or_default(),
        accent: tag("msg-param-color").unwrap_or_default(),
        first: tag("first-msg").as_deref() == Some("1"),
        bits: tag("bits").and_then(|b| b.parse().ok()).unwrap_or(0),
        reply: tag("reply-parent-display-name")
            .filter(|n| !n.is_empty())
            .map(|n| (n, tag("reply-parent-msg-body").unwrap_or_default())),
        months: tag("msg-param-cumulative-months")
            .or_else(|| tag("msg-param-months"))
            .and_then(|m| m.parse().ok())
            .unwrap_or(0),
        amount: tag("msg-param-mass-gift-count")
            .or_else(|| tag("msg-param-viewerCount"))
            .and_then(|m| m.parse().ok())
            .unwrap_or(0),
        tier: match tag("msg-param-sub-plan").as_deref() {
            Some("Prime") => "Prime".into(),
            Some("2000") => "Tier 2".into(),
            Some("3000") => "Tier 3".into(),
            Some(_) => "Tier 1".into(),
            None => String::new(),
        },
        in_bundle: tag("msg-param-community-gift-id").is_some_and(|g| !g.is_empty())
            && tag("msg-id").as_deref() == Some("subgift"),
        ..Default::default()
    };
    let (text, event, emotes) = match command {
        "PRIVMSG" => {
            // "/me" actions arrive wrapped in \x01ACTION … \x01.
            let action = text
                .strip_prefix("\u{1}ACTION ")
                .and_then(|t| t.strip_suffix('\u{1}'));
            extra.action = action.is_some();
            let t = action.unwrap_or(text);
            (t.to_string(), false, twitch_emotes(&emote_tag, t, 0))
        }
        "USERNOTICE" => {
            // Announcements are the moderator's own words, not an event.
            if extra.kind == "announcement" {
                (text.to_string(), false, twitch_emotes(&emote_tag, text, 0))
            } else {
                let system = tag("system-msg").unwrap_or_default();
                extra.said = text.to_string();
                if text.is_empty() {
                    (system, true, Vec::new())
                } else {
                    let head = format!("{system} — ");
                    let emotes = twitch_emotes(&emote_tag, text, head.len());
                    (format!("{head}{text}"), true, emotes)
                }
            }
        }
        _ => return None,
    };
    Some(ChatEvent::Message(ChatMessage {
        platform: Platform::Twitch,
        user,
        color,
        text,
        badges,
        event,
        at: std::time::SystemTime::now(),
        id: tag("id").unwrap_or_default(),
        user_id: tag("user-id").unwrap_or_default(),
        deleted: false,
        emotes,
        extra,
    }))
}

fn unescape_tag(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some(':') => out.push(';'),
            Some('\\') => out.push('\\'),
            Some('r') => out.push('\r'),
            Some('n') => out.push('\n'),
            Some(o) => out.push(o),
            None => {}
        }
    }
    out
}

fn parse_hex(c: &str) -> Option<[u8; 3]> {
    let c = c.trim().trim_start_matches('#');
    if c.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(c, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

// ---- Kick -------------------------------------------------------------------

/// Kick's public Pusher app (what its website uses for chat).
const KICK_PUSHER: &str =
    "wss://ws-us2.pusher.com/app/32cbd69e4b950bf97679?protocol=7&client=js&version=8.4.0&flash=false";

/// Kick chat of `channel`. `chatroom` is its chatroom id; empty: looked up
/// from kick.com (which sometimes refuses non-browser requests: then the
/// id has to be entered in Settings → Chat).
pub fn kick(channel: &str, chatroom: &str, tx: Sender<ChatEvent>) -> ChatClient {
    let channel = channel.trim().to_lowercase();
    let stop = Arc::new(AtomicBool::new(false));
    let (ch, known) = (channel.clone(), chatroom.trim().to_string());
    let mut id: Option<u64> = known.parse().ok();
    keep_connected(Platform::Kick, stop.clone(), tx, move |stop, tx| {
        let room = match id {
            Some(r) => r,
            None => {
                let r = kick_chatroom_id(&ch)?;
                id = Some(r);
                r
            }
        };
        kick_session(room, &ch, stop, tx)
    });
    ChatClient {
        platform: Platform::Kick,
        channel,
        stop,
    }
}

/// A Kick user's picture (kick.com/api/v2/channels/<slug> → user.profile_pic).
pub(crate) fn kick_avatar(slug: &str) -> Option<String> {
    let text = kick_channel(slug).ok()?.1;
    let i = text.find("\"profile_pic\":\"")? + 15;
    let url = text[i..].split('"').next()?.replace("\\/", "/");
    url.starts_with("https://").then_some(url)
}

/// GET kick.com/api/v2/channels/<slug>: (status line, the whole answer).
fn kick_channel(channel: &str) -> Result<(String, String), String> {
    let host = "kick.com";
    let tcp = TcpStream::connect((host, 443)).map_err(|e| format!("can't reach kick.com: {e}"))?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(10)));
    let tls = native_tls::TlsConnector::new().map_err(|e| e.to_string())?;
    let mut s = tls
        .connect(host, tcp)
        .map_err(|e| format!("kick.com TLS: {e}"))?;
    let req = format!(
        "GET /api/v2/channels/{channel} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64) OBS-Next\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut body = Vec::new();
    let _ = s.read_to_end(&mut body);
    let text = String::from_utf8_lossy(&body).into_owned();
    let status = text.lines().next().unwrap_or_default().to_string();
    Ok((status, text))
}

/// GET kick.com/api/v2/channels/<slug> → chatroom.id.
fn kick_chatroom_id(channel: &str) -> Result<u64, String> {
    let (status, text) = kick_channel(channel)?;
    // The JSON may be chunked; find `"chatroom":{"id":N` anywhere.
    let id = text
        .find("\"chatroom\"")
        .and_then(|i| text[i..].find("\"id\":").map(|j| i + j + 5))
        .and_then(|k| {
            let digits: String = text[k..]
                .chars()
                .skip_while(|c| c.is_whitespace())
                .take_while(|c| c.is_ascii_digit())
                .collect();
            digits.parse().ok()
        });
    id.ok_or_else(|| {
        format!("kick.com didn't give the chatroom id ({status}); enter it in Settings → Chat")
    })
}

fn kick_session(
    room: u64,
    channel: &str,
    stop: &AtomicBool,
    tx: &Sender<ChatEvent>,
) -> Result<(), String> {
    let (mut ws, _) =
        tungstenite::connect(KICK_PUSHER).map_err(|e| format!("can't reach Kick chat: {e}"))?;
    set_timeout(&mut ws);
    let sub = serde_json::json!({
        "event": "pusher:subscribe",
        "data": { "auth": "", "channel": format!("chatrooms.{room}.v2") }
    });
    ws.send(Message::Text(sub.to_string()))
        .map_err(|e| format!("Kick chat: {e}"))?;
    let _ = tx.send(ChatEvent::Status(
        Platform::Kick,
        format!("connected to {channel}"),
    ));
    let mut last_ping = Instant::now();
    while !stop.load(Ordering::SeqCst) {
        if last_ping.elapsed() > Duration::from_secs(60) {
            last_ping = Instant::now();
            let _ = ws.send(Message::Text(
                r#"{"event":"pusher:ping","data":{}}"#.to_string(),
            ));
        }
        let msg = match ws.read() {
            Ok(m) => m,
            Err(e) if is_timeout(&e) => continue,
            Err(e) => return Err(format!("Kick chat: {e}")),
        };
        let Message::Text(text) = msg else { continue };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let event = v["event"].as_str().unwrap_or_default();
        if event == "pusher:ping" {
            let _ = ws.send(Message::Text(
                r#"{"event":"pusher:pong","data":{}}"#.to_string(),
            ));
            continue;
        }
        // The payload is JSON inside a string.
        let data: serde_json::Value = match &v["data"] {
            serde_json::Value::String(s) => serde_json::from_str(s).unwrap_or_default(),
            other => other.clone(),
        };
        let m = match event {
            "App\\Events\\ChatMessageEvent" => {
                let sender = &data["sender"];
                let (text, emotes) = kick_text(data["content"].as_str().unwrap_or_default());
                ChatMessage {
                    extra: Default::default(),
                    platform: Platform::Kick,
                    user: sender["username"].as_str().unwrap_or("?").to_string(),
                    color: sender["identity"]["color"].as_str().and_then(parse_hex),
                    text,
                    emotes,
                    badges: sender["identity"]["badges"]
                        .as_array()
                        .map(|b| {
                            b.iter()
                                .filter_map(|x| x["type"].as_str())
                                .map(|s| s.to_lowercase())
                                .collect()
                        })
                        .unwrap_or_default(),
                    event: false,
                    at: std::time::SystemTime::now(),
                    id: data["id"].as_str().unwrap_or_default().to_string(),
                    user_id: sender["id"].to_string(),
                    deleted: false,
                }
            }
            "App\\Events\\SubscriptionEvent" | "App\\Events\\GiftedSubscriptionsEvent" => {
                let gifted = event.contains("Gifted");
                ChatMessage {
                    extra: Extra {
                        kind: if gifted { "kickgift" } else { "kicksub" }.into(),
                        months: data["months"].as_u64().unwrap_or(0) as u32,
                        amount: data["gifted_usernames"]
                            .as_array()
                            .map_or(0, |a| a.len() as u32),
                        ..Default::default()
                    },
                    platform: Platform::Kick,
                    user: data["username"]
                        .as_str()
                        .or_else(|| data["gifter_username"].as_str())
                        .unwrap_or("Someone")
                        .to_string(),
                    color: None,
                    text: if event.contains("Gifted") {
                        "gifted subscriptions!".into()
                    } else {
                        "subscribed!".into()
                    },
                    badges: Vec::new(),
                    event: true,
                    at: std::time::SystemTime::now(),
                    id: String::new(),
                    user_id: String::new(),
                    deleted: false,
                    emotes: Vec::new(),
                }
            }
            "App\\Events\\MessageDeletedEvent" => {
                if let Some(id) = data["message"]["id"].as_str() {
                    let _ = tx.send(ChatEvent::Deleted(id.to_string()));
                }
                continue;
            }
            _ => continue,
        };
        let _ = tx.send(ChatEvent::Message(m));
    }
    let _ = ws.close(None);
    Ok(())
}

/// Kick emotes arrive as "[emote:123:name]": the name goes in the text,
/// the emote (its image) alongside.
fn kick_text(t: &str) -> (String, Vec<Emote>) {
    let mut out = String::new();
    let mut emotes = Vec::new();
    let mut rest = t;
    while let Some(i) = rest.find("[emote:") {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 7..];
        match tail.find(']') {
            Some(j) => {
                let inner = &tail[..j];
                let (id, name) = inner.split_once(':').unwrap_or(("", inner));
                let start = out.len();
                out.push_str(name);
                if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) && !name.is_empty() {
                    emotes.push(Emote {
                        zero_width: false,
                        emoji: false,
                        start,
                        end: out.len(),
                        name: name.to_string(),
                        url: format!("https://files.kick.com/emotes/{id}/fullsize"),
                    });
                }
                rest = &tail[j + 1..];
            }
            None => {
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    (out, emotes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_privmsg() {
        let l = "@badges=moderator/1,subscriber/12;color=#FF4500;display-name=Some\\sOne :someone!someone@someone.tmi.twitch.tv PRIVMSG #chan :hello there";
        let Some(ChatEvent::Message(m)) = parse_irc(l) else {
            panic!("not a message")
        };
        assert_eq!(m.user, "Some One");
        assert_eq!(m.text, "hello there");
        assert_eq!(m.color, Some([255, 69, 0]));
        assert_eq!(m.badges, vec!["moderator/1", "subscriber/12"]);
    }

    #[test]
    fn kick_emotes_become_names() {
        let (t, e) = kick_text("hi [emote:37226:KEKW] lol");
        assert_eq!(t, "hi KEKW lol");
        assert_eq!(e.len(), 1);
        assert_eq!(&t[e[0].start..e[0].end], "KEKW");
        assert_eq!(e[0].url, "https://files.kick.com/emotes/37226/fullsize");
    }

    #[test]
    fn twitch_emote_ranges() {
        // Character positions, with a multi-byte character before them.
        let text = "é Kappa hi Kappa";
        let e = twitch_emotes("25:2-6,11-15", text, 0);
        assert_eq!(e.len(), 2);
        assert_eq!(&text[e[0].start..e[0].end], "Kappa");
        assert_eq!(&text[e[1].start..e[1].end], "Kappa");
        assert!(e[0].url.contains("/25/"));
        // Out of range and odd ids are dropped.
        assert!(twitch_emotes("25:40-44", text, 0).is_empty());
        assert!(twitch_emotes("..%:2-6", text, 0).is_empty());
        let l = "@emotes=25:6-10;display-name=A :a!a@a.tmi.twitch.tv PRIVMSG #c :hello Kappa";
        let Some(ChatEvent::Message(m)) = parse_irc(l) else {
            panic!("not a message")
        };
        assert_eq!(&m.text[m.emotes[0].start..m.emotes[0].end], "Kappa");
    }
}
