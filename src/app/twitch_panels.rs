//! Twitch dashboard panels, for the signed-in user's own channel (like
//! StreamElements' docks, without leaving OBS Next):
//! - Twitch Stats: live or not, uptime, viewers (and the peak), followers
//!   (and new ones this session), subscribers and sub points, chatters,
//!   category, newest follower.
//! - Activity Feed: follows, subs, gifted subs, cheers, raids (with a
//!   shoutout button), channel point redemptions and stream changes as
//!   they happen (EventSub), filterable, kept between runs.
//! - Stream Information: title, category, tags, language, content
//!   classification and branded content, saved to Twitch with one button.
//!
//! The account is the one signed in under Settings → Chat; a sign-in from
//! before these panels lacks their scopes, and they say what signing in
//! again adds. Helix calls run on worker threads (refreshing an expired
//! token once, shared with the chat's workers); results come back through
//! a channel. Nothing is polled while none of the panels is open.

use super::*;
use crate::core::eventsub::{self, EventSub, EventSubMsg, FeedEvent, FeedKind};
use crate::core::twitch::{self, Helix, Tokens};
use crate::ui::theme::*;
use crate::ui::widgets::Named;
use egui::{vec2, RichText};
use std::collections::HashSet;
use std::sync::mpsc::{channel, Receiver, Sender};

/// Feed entries kept (and saved).
const FEED_MAX: usize = 300;
/// How often the stats are fetched while the panel is open.
const POLL_EVERY: Duration = Duration::from_secs(30);
/// Twitch's limits for stream information.
const TITLE_MAX: usize = 140;
const TAGS_MAX: usize = 10;
const TAG_LEN_MAX: usize = 25;

/// Languages Twitch offers for a stream (ISO 639-1, plus ASL and Other).
const LANGUAGES: [(&str, &str); 33] = [
    ("en", "English"),
    ("fr", "French"),
    ("es", "Spanish"),
    ("de", "German"),
    ("pt", "Portuguese"),
    ("it", "Italian"),
    ("nl", "Dutch"),
    ("pl", "Polish"),
    ("ru", "Russian"),
    ("uk", "Ukrainian"),
    ("tr", "Turkish"),
    ("ar", "Arabic"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("zh", "Chinese"),
    ("th", "Thai"),
    ("vi", "Vietnamese"),
    ("id", "Indonesian"),
    ("ms", "Malay"),
    ("tl", "Tagalog"),
    ("hi", "Hindi"),
    ("sv", "Swedish"),
    ("no", "Norwegian"),
    ("da", "Danish"),
    ("fi", "Finnish"),
    ("cs", "Czech"),
    ("sk", "Slovak"),
    ("hu", "Hungarian"),
    ("ro", "Romanian"),
    ("bg", "Bulgarian"),
    ("el", "Greek"),
    ("asl", "American Sign Language"),
    ("other", "Other"),
];

/// Stream information as Twitch has it (or as edited).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ChannelInfo {
    pub title: String,
    pub game_id: String,
    pub game_name: String,
    pub language: String,
    pub tags: Vec<String>,
    /// Content classification label ids (MatureGame comes with the
    /// category; Twitch sets it).
    pub labels: Vec<String>,
    pub branded: bool,
}

impl ChannelInfo {
    fn from_json(v: &serde_json::Value) -> Self {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        let list = |k: &str| -> Vec<String> {
            v[k].as_array()
                .map(|a| a.iter().filter_map(|t| t.as_str().map(String::from)).collect())
                .unwrap_or_default()
        };
        Self {
            title: s("title"),
            game_id: s("game_id"),
            game_name: s("game_name"),
            language: s("broadcaster_language"),
            tags: list("tags"),
            labels: list("content_classification_labels"),
            branded: v["is_branded_content"].as_bool().unwrap_or(false),
        }
    }

    /// The Helix PATCH body for what differs from `old` (only those fields).
    fn changes(&self, old: &ChannelInfo) -> serde_json::Value {
        let mut c = serde_json::Map::new();
        if self.title != old.title {
            c.insert("title".into(), self.title.trim().into());
        }
        if self.game_id != old.game_id {
            // "0" unsets the category.
            let id = if self.game_id.is_empty() { "0" } else { &self.game_id };
            c.insert("game_id".into(), id.into());
        }
        if self.language != old.language && !self.language.is_empty() {
            c.insert("broadcaster_language".into(), self.language.clone().into());
        }
        if self.tags != old.tags {
            c.insert("tags".into(), self.tags.clone().into());
        }
        let mut labels = Vec::new();
        for l in self.labels.iter().filter(|l| !old.labels.contains(l)) {
            labels.push(serde_json::json!({ "id": l, "is_enabled": true }));
        }
        for l in old.labels.iter().filter(|l| !self.labels.contains(l)) {
            labels.push(serde_json::json!({ "id": l, "is_enabled": false }));
        }
        labels.retain(|l| l["id"] != "MatureGame");
        if !labels.is_empty() {
            c.insert("content_classification_labels".into(), labels.into());
        }
        if self.branded != old.branded {
            c.insert("is_branded_content".into(), self.branded.into());
        }
        serde_json::Value::Object(c)
    }
}

/// Why a tag can't be added (Twitch: up to 25 letters or digits, no
/// spaces or symbols, at most 10, no repeats).
fn tag_problem(tag: &str, tags: &[String]) -> Option<&'static str> {
    if tag.is_empty() {
        return Some("Type a tag first");
    }
    if tag.chars().count() > TAG_LEN_MAX {
        return Some("Tags are at most 25 characters");
    }
    if !tag.chars().all(char::is_alphanumeric) {
        return Some("Tags are letters and digits only (no spaces or symbols)");
    }
    if tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
        return Some("That tag is already there");
    }
    if tags.len() >= TAGS_MAX {
        return Some("Twitch allows 10 tags");
    }
    None
}

/// The live stream, while live.
#[derive(Clone, Debug, Default)]
struct Live {
    viewers: u64,
    /// When it went live (Unix seconds).
    started: Option<u64>,
    game: String,
    title: String,
}

/// "2026-12-24T03:04:05Z" → Unix seconds.
pub(super) fn unix_of(s: &str) -> Option<u64> {
    parse_time(s)
}

/// "2026-12-24T03:04:05Z" → Unix seconds.
fn parse_time(s: &str) -> Option<u64> {
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let time = time.trim_end_matches('Z');
    let time = time.split(['.', '+']).next()?;
    let mut t = time.split(':').map(|p| p.parse::<i64>().ok());
    let (h, min, sec) = (t.next()??, t.next()??, t.next().flatten().unwrap_or(0));
    // Days from 1970-01-01 (Howard Hinnant's civil-from-days, inverted).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    u64::try_from(days * 86400 + h * 3600 + min * 60 + sec).ok()
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// "now", "5m", "2h", "3d".
fn ago(at: u64) -> String {
    let s = now_unix().saturating_sub(at);
    match s {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m", s / 60),
        3600..=86399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

/// 12345 → "12,345".
fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", thousands(n), if n == 1 { one } else { many })
}

enum Msg {
    Tokens(Tokens),
    Stream(Result<Option<Live>, String>),
    Followers(Result<(u64, Option<String>), String>),
    Subs(Result<(u64, u64), String>),
    Chatters(Result<u64, String>),
    PollDone,
    Channel(Result<ChannelInfo, String>),
    Labels(Vec<(String, String, String)>),
    Categories(String, Result<Vec<(String, String)>, String>),
    Saved(Result<ChannelInfo, String>),
    Note(Result<String, String>),
    /// EventSub's token refresh failed: sign in again.
    RefreshFailed(String),
    /// A chat user card's details (their id).
    Card(String, Result<super::chat_card::CardInfo, String>),
}

/// A worker's Helix: refreshes an expired token once and goes on with the
/// new one (handing it to the app too).
struct Worker {
    h: Helix,
    refresh: String,
    tx: Sender<Msg>,
}

impl Worker {
    fn run<T>(&mut self, f: impl Fn(&Helix) -> Result<T, String>) -> Result<T, String> {
        match f(&self.h) {
            Err(e) if twitch::is_expired(&e) => {
                let failed = Tokens {
                    access: self.h.access.clone(),
                    refresh: self.refresh.clone(),
                };
                match twitch::refresh_once(&self.h.client_id, &failed) {
                    Ok(t) => {
                        self.h.access = t.access.clone();
                        self.refresh = t.refresh.clone();
                        let _ = self.tx.send(Msg::Tokens(t));
                        f(&self.h)
                    }
                    Err(_) => Err(e),
                }
            }
            r => r,
        }
    }
}

pub(crate) struct Dash {
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    /// Whose numbers these are (the signed-in user's id).
    user: String,

    // ---- Stats ----
    live: Option<Live>,
    peak: u64,
    followers: Option<u64>,
    /// Followers when OBS Next started (for "+N this session").
    followers_start: Option<u64>,
    newest_follower: Option<String>,
    subs: Option<(u64, u64)>,
    chatters: Option<u64>,
    /// Last error of a stats call.
    stats_error: Option<String>,
    polled: Option<Instant>,
    next_poll: Option<Instant>,
    polls: u64,
    poll_busy: bool,

    // ---- Stream information ----
    info: Option<ChannelInfo>,
    edit: ChannelInfo,
    info_busy: bool,
    info_error: Option<(String, Instant)>,
    labels: Vec<(String, String, String)>,
    category: String,
    /// When the category box was last typed in (search after a pause).
    category_typed: Option<Instant>,
    category_searched: String,
    categories: Vec<(String, String)>,
    category_busy: bool,
    tag: String,
    saving: bool,
    note: Option<(String, bool, Instant)>,

    // ---- Activity feed ----
    feed: Vec<FeedEvent>,
    feed_loaded: bool,
    hidden: HashSet<FeedKind>,
    es: Option<EventSub>,
    /// What the connection was started for (user and scopes).
    es_key: String,
    es_tx: Sender<EventSubMsg>,
    es_rx: Receiver<EventSubMsg>,
    es_status: String,
    es_refused: Vec<(String, String)>,
    es_retry: Option<Instant>,
    /// Events not yet seen by automation.
    fresh: Vec<FeedEvent>,
}

impl Default for Dash {
    fn default() -> Self {
        let (tx, rx) = channel();
        let (es_tx, es_rx) = channel();
        Self {
            tx,
            rx,
            user: String::new(),
            live: None,
            peak: 0,
            followers: None,
            followers_start: None,
            newest_follower: None,
            subs: None,
            chatters: None,
            stats_error: None,
            polled: None,
            next_poll: None,
            polls: 0,
            poll_busy: false,
            info: None,
            edit: ChannelInfo::default(),
            info_busy: false,
            info_error: None,
            labels: Vec::new(),
            category: String::new(),
            category_typed: None,
            category_searched: String::new(),
            categories: Vec::new(),
            category_busy: false,
            tag: String::new(),
            saving: false,
            note: None,
            feed: Vec::new(),
            feed_loaded: false,
            hidden: HashSet::new(),
            es: None,
            es_key: String::new(),
            es_tx,
            es_rx,
            es_status: String::new(),
            es_refused: Vec::new(),
            es_retry: None,
            fresh: Vec::new(),
        }
    }
}

fn feed_path() -> PathBuf {
    crate::app_config_dir().join("activity-feed.json")
}

impl ObsNextApp {
    fn dash_worker(&self) -> Option<Worker> {
        Some(Worker {
            h: self.twitch_own_helix()?,
            refresh: self.twitch_tokens()?.refresh,
            tx: self.dash.tx.clone(),
        })
    }

    /// Results from the workers and EventSub, and starting what the open
    /// panels need (once per frame; cheap when they're closed).
    pub(super) fn dash_tick(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.dash.rx.try_recv() {
            self.dash_message(m);
        }
        while let Ok(m) = self.dash.es_rx.try_recv() {
            self.dash_eventsub(m);
        }
        let stats_open = self.panel_open(&Panel::TwitchStats);
        let feed_open = self.panel_open(&Panel::ActivityFeed);
        let info_open = self.panel_open(&Panel::StreamInfo);
        if feed_open && !self.dash.feed_loaded {
            self.dash.feed_loaded = true;
            if let Ok(text) = fs::read_to_string(feed_path()) {
                let mut feed: Vec<FeedEvent> = serde_json::from_str(&text).unwrap_or_default();
                feed.retain(|e| e.id != "test");
                // Anything that came in before the file was read stays.
                feed.append(&mut self.dash.feed);
                self.dash.feed = feed;
            }
        }
        let Some(helix) = self.twitch_own_helix() else {
            self.dash.es = None;
            return;
        };
        if helix.me != self.dash.user {
            // Signed in as someone else: start over.
            let keep_feed = std::mem::take(&mut self.dash.feed);
            let loaded = self.dash.feed_loaded;
            self.dash = Dash::default();
            self.dash.user = helix.me.clone();
            if self.dash.user.is_empty() {
                return;
            }
            self.dash.feed = keep_feed;
            self.dash.feed_loaded = loaded;
        }
        let now = Instant::now();

        // EventSub while the feed or the stats are open, or a rule wants it.
        if feed_open || stats_open || self.automation_wants_twitch() {
            let scopes = self
                .twitch
                .account
                .as_ref()
                .map(|a| a.scopes.join(" "))
                .unwrap_or_default();
            let key = format!("{}|{scopes}", helix.me);
            if self.dash.es_key != key {
                self.dash.es = None;
            }
            if self.dash.es.is_none() && self.dash.es_retry.is_none_or(|t| now >= t) {
                self.dash.es_key = key;
                self.dash.es_retry = None;
                self.dash.es_status = "connecting…".into();
                self.dash.es_refused.clear();
                self.dash.es = Some(eventsub::start(helix.clone(), self.dash.es_tx.clone()));
            }
        } else if self.dash.es.is_some() {
            self.dash.es = None;
            self.dash.es_status.clear();
        }

        // Stats every 30 s while the panel is open.
        if stats_open && !self.dash.poll_busy && self.dash.next_poll.is_none_or(|t| now >= t) {
            self.dash_poll();
        }
        // Stream information once (and again with Reload).
        let info_failed_recently = self
            .dash
            .info_error
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() < Duration::from_secs(20));
        if info_open && self.dash.info.is_none() && !self.dash.info_busy && !info_failed_recently {
            self.dash_load_info();
        }
        // Category search, after a pause in typing.
        if let Some(t) = self.dash.category_typed {
            let q = self.dash.category.trim().to_string();
            if t.elapsed() > Duration::from_millis(350) && !self.dash.category_busy {
                self.dash.category_typed = None;
                if q.is_empty() {
                    self.dash.categories.clear();
                } else if q != self.dash.category_searched {
                    self.dash.category_busy = true;
                    self.dash.category_searched = q.clone();
                    if let Some(mut w) = self.dash_worker() {
                        std::thread::spawn(move || {
                            let r = w.run(|h| h.search_categories(&q));
                            let _ = w.tx.send(Msg::Categories(q, r));
                        });
                    }
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(120));
            }
        }
        if self.dash.poll_busy || self.dash.info_busy || self.dash.saving || self.dash.category_busy {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn dash_poll(&mut self) {
        let Some(mut w) = self.dash_worker() else { return };
        self.dash.poll_busy = true;
        self.dash.next_poll = Some(Instant::now() + POLL_EVERY);
        self.dash.polls += 1;
        // Subs and chatters every other time (they change slowly).
        let slow = self.dash.polls % 2 == 1;
        let subs = slow && self.twitch_has("channel:read:subscriptions");
        let chatters = slow && self.twitch_has("moderator:read:chatters");
        std::thread::spawn(move || {
            let live = w.run(|h| h.stream()).map(|s| {
                s.map(|v| Live {
                    viewers: v["viewer_count"].as_u64().unwrap_or(0),
                    started: v["started_at"].as_str().and_then(parse_time),
                    game: v["game_name"].as_str().unwrap_or_default().into(),
                    title: v["title"].as_str().unwrap_or_default().into(),
                })
            });
            let _ = w.tx.send(Msg::Stream(live));
            let r = w.run(|h| h.followers());
            let _ = w.tx.send(Msg::Followers(r));
            if subs {
                let r = w.run(|h| h.subscribers());
                let _ = w.tx.send(Msg::Subs(r));
            }
            if chatters {
                let r = w.run(|h| h.chatters());
                let _ = w.tx.send(Msg::Chatters(r));
            }
            let _ = w.tx.send(Msg::PollDone);
        });
    }

    fn dash_load_info(&mut self) {
        let Some(mut w) = self.dash_worker() else { return };
        self.dash.info_busy = true;
        let labels = self.dash.labels.is_empty();
        std::thread::spawn(move || {
            if labels {
                if let Ok(l) = w.run(|h| h.classification_labels()) {
                    let _ = w.tx.send(Msg::Labels(l));
                }
            }
            let r = w.run(|h| h.channel()).map(|v| ChannelInfo::from_json(&v));
            let _ = w.tx.send(Msg::Channel(r));
        });
    }

    fn dash_save_info(&mut self) {
        let Some(old) = self.dash.info.clone() else { return };
        let changes = self.dash.edit.changes(&old);
        if changes.as_object().is_none_or(|c| c.is_empty()) {
            return;
        }
        let Some(mut w) = self.dash_worker() else { return };
        self.dash.saving = true;
        std::thread::spawn(move || {
            let r = w
                .run(|h| h.set_channel(changes.clone()))
                .and_then(|_| w.run(|h| h.channel()))
                .map(|v| ChannelInfo::from_json(&v));
            let _ = w.tx.send(Msg::Saved(r));
        });
    }

    /// Load a chat user card's details; false when not signed in.
    pub(super) fn dash_card_fetch(&mut self, user_id: String, room: Option<String>) -> bool {
        let Some(mut w) = self.dash_worker() else { return false };
        std::thread::spawn(move || {
            let r = w.run(|h| h.get(&format!("users?id={user_id}"))).and_then(|v| {
                let u = &v["data"][0];
                if u.is_null() {
                    return Err("This account is gone (deleted or banned by Twitch)".into());
                }
                let s = |k: &str| u[k].as_str().unwrap_or("").to_string();
                let follow = match &room {
                    Some(room) => w
                        .run(|h| {
                            h.get(&format!(
                                "channels/followers?broadcaster_id={room}&user_id={user_id}"
                            ))
                        })
                        .map(|f| f["data"][0]["followed_at"].as_str().map(String::from)),
                    None => Err("no channel".into()),
                };
                Ok(super::chat_card::CardInfo {
                    login: s("login"),
                    created: s("created_at"),
                    bio: s("description").trim().to_string(),
                    kind: s("broadcaster_type"),
                    follow,
                })
            });
            let _ = w.tx.send(Msg::Card(user_id, r));
        });
        true
    }

    pub(super) fn dash_shoutout(&mut self, user_id: String, user: String) {
        let Some(mut w) = self.dash_worker() else { return };
        std::thread::spawn(move || {
            let r = w
                .run(|h| h.shoutout(&user_id))
                .map(|_| format!("Shoutout sent for {user}"));
            let _ = w.tx.send(Msg::Note(r));
        });
    }

    fn dash_message(&mut self, m: Msg) {
        let d = &mut self.dash;
        match m {
            Msg::Tokens(t) => self.twitch_set_tokens(t),
            Msg::Card(id, r) => {
                if let Some(c) = self.chat.card.as_mut().filter(|c| c.user_id == id) {
                    c.info = Some(r);
                }
            }
            Msg::Stream(Ok(live)) => {
                match &live {
                    Some(l) => d.peak = d.peak.max(l.viewers),
                    None => d.peak = 0,
                }
                d.live = live;
                d.stats_error = None;
                d.polled = Some(Instant::now());
            }
            Msg::Followers(Ok((total, newest))) => {
                d.followers = Some(total);
                d.followers_start.get_or_insert(total);
                if newest.is_some() {
                    d.newest_follower = newest;
                }
            }
            Msg::Subs(Ok(s)) => d.subs = Some(s),
            Msg::Chatters(Ok(c)) => d.chatters = Some(c),
            Msg::Stream(Err(e))
            | Msg::Followers(Err(e))
            | Msg::Subs(Err(e))
            | Msg::Chatters(Err(e)) => d.stats_error = Some(e),
            Msg::PollDone => d.poll_busy = false,
            Msg::Channel(r) => {
                d.info_busy = false;
                match r {
                    Ok(info) => {
                        // Edits in progress stay; otherwise show Twitch's.
                        if d.info.as_ref().is_none_or(|old| *old == d.edit) {
                            d.edit = info.clone();
                            d.category = info.game_name.clone();
                        }
                        d.info = Some(info);
                        d.info_error = None;
                    }
                    Err(e) => d.info_error = Some((e, Instant::now())),
                }
            }
            Msg::Labels(l) => d.labels = l,
            Msg::Categories(q, r) => {
                d.category_busy = false;
                if q == d.category.trim() {
                    match r {
                        Ok(c) => d.categories = c,
                        Err(e) => d.note = Some((format!("Category search: {e}"), false, Instant::now())),
                    }
                }
            }
            Msg::Saved(r) => {
                d.saving = false;
                match r {
                    Ok(info) => {
                        d.edit = info.clone();
                        d.category = info.game_name.clone();
                        d.info = Some(info);
                        d.note = Some(("Saved to Twitch".into(), true, Instant::now()));
                    }
                    Err(e) => d.note = Some((format!("Twitch didn't save it: {e}"), false, Instant::now())),
                }
            }
            Msg::Note(r) => {
                d.note = Some(match r {
                    Ok(n) => (n, true, Instant::now()),
                    Err(e) => (format!("Twitch: {e}"), false, Instant::now()),
                })
            }
            Msg::RefreshFailed(e) => {
                d.es_status = format!("your Twitch sign-in expired ({e}): sign in again");
            }
        }
    }

    fn dash_eventsub(&mut self, m: EventSubMsg) {
        match m {
            EventSubMsg::Status(s) => self.dash.es_status = s,
            EventSubMsg::Subscribed(r) => {
                self.dash.es_refused = r
                    .into_iter()
                    .filter_map(|(kind, e)| e.map(|e| (kind, e)))
                    .collect();
            }
            EventSubMsg::Expired => {
                // Refresh, then connect again (a few seconds later).
                self.dash.es = None;
                self.dash.es_retry = Some(Instant::now() + Duration::from_secs(3));
                self.dash.es_status = "refreshing the Twitch sign-in…".into();
                if let Some(w) = self.dash_worker() {
                    std::thread::spawn(move || {
                        let failed = Tokens {
                            access: w.h.access.clone(),
                            refresh: w.refresh.clone(),
                        };
                        match twitch::refresh_once(&w.h.client_id, &failed) {
                            Ok(t) => {
                                let _ = w.tx.send(Msg::Tokens(t));
                            }
                            Err(e) => {
                                let _ = w.tx.send(Msg::RefreshFailed(e));
                            }
                        }
                    });
                }
            }
            EventSubMsg::Event(ev) => self.dash_event(ev),
        }
    }

    /// A new feed entry: keep it, and keep the stats in step.
    fn dash_event(&mut self, ev: FeedEvent) {
        let d = &mut self.dash;
        match ev.kind {
            FeedKind::Follow => {
                if let Some(f) = d.followers.as_mut() {
                    *f += 1;
                }
                d.newest_follower = Some(ev.user.clone());
            }
            FeedKind::Online => d.next_poll = Some(Instant::now()),
            FeedKind::Offline => {
                d.live = None;
                d.peak = 0;
            }
            FeedKind::Update => {
                if let Some(l) = d.live.as_mut() {
                    l.title = ev.title.clone();
                    l.game = ev.text.clone();
                }
                // Stream information: fetch it again unless being edited.
                if d.info.as_ref().is_some_and(|old| *old == d.edit) {
                    d.info = None;
                }
            }
            _ => {}
        }
        let test = ev.id == "test";
        if d.fresh.len() < 200 {
            d.fresh.push(ev.clone());
        }
        d.feed.push(ev);
        if d.feed.len() > FEED_MAX {
            let extra = d.feed.len() - FEED_MAX;
            d.feed.drain(..extra);
        }
        if !test && d.feed_loaded {
            self.dash_save_feed();
        }
    }

    /// Events since the last call (automation's Twitch triggers).
    pub(super) fn dash_take_fresh(&mut self) -> Vec<FeedEvent> {
        std::mem::take(&mut self.dash.fresh)
    }

    fn dash_save_feed(&self) {
        let feed: Vec<&FeedEvent> = self.dash.feed.iter().filter(|e| e.id != "test").collect();
        let Ok(text) = serde_json::to_string(&feed) else { return };
        // Off the UI thread (a full feed is a few dozen KB).
        std::thread::spawn(move || {
            let path = feed_path();
            let tmp = path.with_extension("json.tmp");
            if fs::write(&tmp, text).is_ok() {
                let _ = fs::rename(&tmp, &path);
            }
        });
    }

    // ---- Shared UI ------------------------------------------------------

    /// Not signed in / missing scopes / the sign-in code: what a panel shows
    /// above its content. Returns false when there's no account at all.
    fn dash_account_ui(&mut self, ui: &mut egui::Ui, needs: &[&str]) -> bool {
        use super::chat_account::Flow;
        let waiting = match &self.twitch.flow {
            Flow::Waiting(code) => Some((code.user_code.clone(), code.verification_uri.clone())),
            _ => None,
        };
        let busy = match &self.twitch.flow {
            Flow::Busy(m) => Some(m.to_string()),
            _ => None,
        };
        let signed_in = self.twitch.account.is_some();
        let missing: Vec<&str> = self
            .twitch_missing()
            .into_iter()
            .filter(|m| needs.contains(m))
            .collect();
        if signed_in && missing.is_empty() && waiting.is_none() {
            return true;
        }
        let mut sign_in = false;
        let mut open_settings = false;
        egui::Frame::new()
            .fill(SURFACE)
            .stroke(egui::Stroke::new(1.0_f32, BORDER))
            .corner_radius(8.0)
            .inner_margin(12.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if let Some((code, url)) = &waiting {
                    ui.label(RichText::new(format!("Enter this code on {url}:")).color(TEXT_DIM));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(code).font(font_sb(20.0)).color(ACCENT));
                        if ui.button("Copy").clicked() {
                            ui.ctx().copy_text(code.clone());
                        }
                        if ui.button("Open the page again").clicked() {
                            super::chat_account::open_url(url);
                        }
                    });
                    ui.label(
                        RichText::new("Waiting for you to enter it… (this updates by itself)")
                            .font(font(12.0))
                            .color(MUTED),
                    );
                } else if let Some(m) = &busy {
                    ui.label(RichText::new(m).color(TEXT_DIM));
                } else if !signed_in {
                    ui.label(
                        RichText::new("Sign in to Twitch to see your channel here.").color(TEXT),
                    );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if self.chat.settings.twitch_client_id.trim().is_empty() {
                            if ui.button("Set up in Settings → Chat").clicked() {
                                open_settings = true;
                            }
                        } else if ui.button("Sign in with Twitch").clicked() {
                            sign_in = true;
                        }
                    });
                } else {
                    ui.label(
                        RichText::new(format!(
                            "Sign in again to allow {} (your sign-in is from before this panel).",
                            missing.join(", ")
                        ))
                        .color(TEXT),
                    );
                    ui.add_space(4.0);
                    if ui.button("Sign in again").clicked() {
                        sign_in = true;
                    }
                }
            });
        ui.add_space(8.0);
        if sign_in {
            self.twitch_sign_in();
        }
        if open_settings {
            self.set_view(View::Settings);
            self.settings_page = SettingsPage::Chat;
        }
        signed_in
    }

    fn dash_note_ui(&mut self, ui: &mut egui::Ui) {
        if let Some((text, ok, at)) = &self.dash.note {
            if at.elapsed() < Duration::from_secs(8) {
                ui.label(
                    RichText::new(text)
                        .font(font(12.0))
                        .color(if *ok { LIVE } else { WARN }),
                );
                ui.ctx().request_repaint_after(Duration::from_millis(500));
            } else {
                self.dash.note = None;
            }
        }
    }

    // ---- Twitch Stats ---------------------------------------------------

    pub(super) fn twitch_stats_panel(&mut self, ui: &mut egui::Ui) {
        let mut refresh = false;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new().inner_margin(12.0).show(ui, |ui| {
                    if !self.dash_account_ui(ui, &["followers", "subscribers", "chatter count"]) {
                        return;
                    }
                    let d = &self.dash;
                    let mut tiles: Vec<(String, String, egui::Color32)> = Vec::new();
                    match &d.live {
                        Some(l) => {
                            tiles.push(("Status".into(), "● LIVE".into(), LIVE));
                            tiles.push((
                                "Uptime".into(),
                                l.started
                                    .map(|s| {
                                        widgets::format_hms(Duration::from_secs(
                                            now_unix().saturating_sub(s),
                                        ))
                                    })
                                    .unwrap_or_else(|| "—".into()),
                                TEXT,
                            ));
                            tiles.push((
                                "Viewers".into(),
                                format!("{} · peak {}", thousands(l.viewers), thousands(d.peak)),
                                TEXT,
                            ));
                        }
                        None if d.polled.is_some() => {
                            tiles.push(("Status".into(), "Offline".into(), MUTED));
                        }
                        None => tiles.push(("Status".into(), "…".into(), MUTED)),
                    }
                    tiles.push((
                        "Followers".into(),
                        match (d.followers, d.followers_start) {
                            (Some(f), Some(s)) if f > s => {
                                format!("{} · +{} this session", thousands(f), f - s)
                            }
                            (Some(f), _) => thousands(f),
                            (None, _) => "…".into(),
                        },
                        TEXT,
                    ));
                    if let Some((subs, points)) = d.subs {
                        tiles.push((
                            "Subscribers".into(),
                            format!("{} · {} sub points", thousands(subs), thousands(points)),
                            TEXT,
                        ));
                    }
                    if let Some(c) = d.chatters {
                        tiles.push(("In chat".into(), thousands(c), TEXT));
                    }
                    if let Some(n) = &d.newest_follower {
                        tiles.push(("Newest follower".into(), n.clone(), TEXT));
                    }
                    if let Some(l) = &d.live {
                        if !l.game.is_empty() {
                            tiles.push(("Category".into(), l.game.clone(), TEXT));
                        }
                    }
                    super::stats::stat_tiles(ui, &tiles);
                    if let Some(l) = &d.live {
                        if !l.title.is_empty() {
                            ui.add(
                                egui::Label::new(RichText::new(&l.title).color(TEXT_DIM)).wrap(),
                            );
                            ui.add_space(6.0);
                        }
                    }
                    if let Some(e) = &d.stats_error {
                        ui.label(RichText::new(format!("Twitch: {e}")).font(font(12.0)).color(WARN));
                    }
                    ui.horizontal(|ui| {
                        let when = match d.polled {
                            Some(t) => format!("Updated {} s ago", t.elapsed().as_secs()),
                            None => "Loading…".into(),
                        };
                        ui.label(RichText::new(when).font(font(12.0)).color(MUTED));
                        if ui
                            .add_enabled(!d.poll_busy, egui::Button::new("Refresh").small())
                            .clicked()
                        {
                            refresh = true;
                        }
                    });
                });
            });
        if refresh {
            self.dash.next_poll = None;
        }
        // Uptime and "updated … ago" tick.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }

    // ---- Activity Feed --------------------------------------------------

    pub(super) fn activity_feed_panel(&mut self, ui: &mut egui::Ui) {
        let mut toggle = None;
        let mut clear = false;
        let mut test = None;
        let mut shoutout = None;
        let signed = egui::Frame::new()
            .inner_margin(egui::Margin { left: 12, right: 12, top: 10, bottom: 4 })
            .show(ui, |ui| {
                if !self.dash_account_ui(
                    ui,
                    &["followers", "subscribers", "cheers", "channel point redemptions"],
                ) {
                    return false;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    for k in FeedKind::FILTERS {
                        let on = !self.dash.hidden.contains(&k);
                        let color = kind_color(k);
                        let text = RichText::new(k.label()).font(font_sb(11.5)).color(if on {
                            TEXT
                        } else {
                            MUTED
                        });
                        let b = egui::Button::new(text)
                            .fill(if on { color.linear_multiply(0.22) } else { SURFACE })
                            .stroke(egui::Stroke::new(1.0_f32, if on { color } else { BORDER }))
                            .corner_radius(12.0);
                        if ui
                            .add(b)
                            .on_hover_text(if on { "Showing: click to hide" } else { "Hidden: click to show" })
                            .clicked()
                        {
                            toggle = Some(k);
                        }
                    }
                    ui.menu_button(RichText::new("Test").font(font(12.0)), |ui| {
                        for (k, label) in [
                            (FeedKind::Follow, "A follow"),
                            (FeedKind::Sub, "A resub"),
                            (FeedKind::GiftSub, "Gifted subs"),
                            (FeedKind::Cheer, "A cheer"),
                            (FeedKind::Raid, "A raid"),
                            (FeedKind::Redemption, "A redemption"),
                        ] {
                            if ui.button(label).clicked() {
                                test = Some(k);
                                ui.close_menu();
                            }
                        }
                    })
                    .response
                    .on_hover_text("Add a sample entry to see how it looks (not saved)");
                    if ui
                        .add(egui::Button::new(RichText::new("Clear").font(font(12.0))))
                        .on_hover_text("Empty the feed")
                        .clicked()
                    {
                        clear = true;
                    }
                });
                let status = &self.dash.es_status;
                if status == "connected" {
                    let all = eventsub::event_types();
                    let ok = all.saturating_sub(self.dash.es_refused.len());
                    ui.label(
                        RichText::new(format!("● Live updates on ({ok} of {all} event types)"))
                            .font(font(12.0))
                            .color(if ok == all { LIVE } else { MUTED }),
                    )
                    .on_hover_text(if self.dash.es_refused.is_empty() {
                        "Follows, subs, gifts, cheers, raids, rewards and stream changes arrive as they happen".to_string()
                    } else {
                        format!(
                            "Not allowed by this sign-in: {}",
                            self.dash
                                .es_refused
                                .iter()
                                .map(|(k, _)| k.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    });
                } else if !status.is_empty() {
                    ui.label(RichText::new(format!("Twitch: {status}")).font(font(12.0)).color(MUTED));
                }
                if !self.dash.es_refused.is_empty() && self.twitch_missing().is_empty() {
                    let kinds: Vec<&str> =
                        self.dash.es_refused.iter().map(|(k, _)| k.as_str()).collect();
                    ui.label(
                        RichText::new(format!("Twitch refused: {}", kinds.join(", ")))
                            .font(font(12.0))
                            .color(WARN),
                    )
                    .on_hover_text(
                        self.dash
                            .es_refused
                            .iter()
                            .map(|(k, e)| format!("{k}: {e}"))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    );
                }
                self.dash_note_ui(ui);
                true
            })
            .inner;
        if signed {
            let can_shout = self.twitch_has("moderator:manage:shoutouts");
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin { left: 12, right: 12, top: 4, bottom: 12 })
                        .show(ui, |ui| {
                            let shown: Vec<&FeedEvent> = self
                                .dash
                                .feed
                                .iter()
                                .rev()
                                .filter(|e| !self.dash.hidden.contains(&e.kind.filter()))
                                .collect();
                            if shown.is_empty() {
                                ui.add_space(20.0);
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        RichText::new(if self.dash.feed.is_empty() {
                                            "Nothing yet. New followers, subs, cheers, raids and \
                                             rewards show up here as they happen."
                                        } else {
                                            "Nothing to show with these filters."
                                        })
                                        .color(MUTED),
                                    );
                                });
                            }
                            for e in shown {
                                if let Some(s) = feed_row(ui, e, can_shout) {
                                    shoutout = Some(s);
                                }
                            }
                        });
                });
            // "5m ago" moves on.
            ui.ctx().request_repaint_after(Duration::from_secs(20));
        }
        if let Some(k) = toggle {
            if !self.dash.hidden.remove(&k) {
                self.dash.hidden.insert(k);
            }
        }
        if clear {
            self.dash.feed.clear();
            self.dash_save_feed();
        }
        if let Some(k) = test {
            self.dash_event(sample_event(k));
        }
        if let Some((id, user)) = shoutout {
            self.dash_shoutout(id, user);
        }
    }

    // ---- Stream Information ---------------------------------------------

    pub(super) fn stream_info_panel(&mut self, ui: &mut egui::Ui) {
        let mut save = false;
        let mut revert = false;
        let mut reload = false;
        let mut pick: Option<(String, String)> = None;
        let mut add_tag = false;
        let mut remove_tag = None;
        let login = self.twitch.account.as_ref().map(|a| a.login.clone()).unwrap_or_default();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Frame::new().inner_margin(12.0).show(ui, |ui| {
                    if !self.dash_account_ui(ui, &["editing your stream information"]) {
                        return;
                    }
                    let can_edit = self.twitch_has("channel:manage:broadcast");
                    let d = &mut self.dash;
                    let Some(info) = d.info.clone() else {
                        match &d.info_error {
                            Some((e, _)) => {
                                ui.label(RichText::new(format!("Twitch: {e}")).color(WARN));
                                if ui.button("Try again").clicked() {
                                    reload = true;
                                }
                            }
                            None => {
                                ui.label(RichText::new("Loading your stream information…").color(MUTED));
                            }
                        }
                        return;
                    };
                    let label = |ui: &mut egui::Ui, t: &str| {
                        ui.label(RichText::new(t).font(font_sb(12.5)).color(TEXT_DIM));
                    };
                    let width = ui.available_width();

                    // Title.
                    ui.horizontal(|ui| {
                        label(ui, "Title");
                        let n = d.edit.title.chars().count();
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{n}/{TITLE_MAX}"))
                                    .font(font(11.5))
                                    .color(if n > TITLE_MAX { WARN } else { MUTED }),
                            );
                        });
                    });
                    ui.add(
                        egui::TextEdit::multiline(&mut d.edit.title)
                            .desired_rows(2)
                            .desired_width(width)
                            .char_limit(TITLE_MAX)
                            .hint_text("What's your stream about?"),
                    )
                    .named("Stream title");
                    ui.add_space(10.0);

                    // Go-live notification: not something apps may change.
                    label(ui, "Go Live notification");
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(
                                "Twitch doesn't let apps change it; it's set in the Stream Manager.",
                            )
                            .font(font(12.0))
                            .color(MUTED),
                        );
                        if !login.is_empty() && ui.link("Open Stream Manager").clicked() {
                            super::chat_account::open_url(&format!(
                                "https://dashboard.twitch.tv/u/{login}/stream-manager"
                            ));
                        }
                    });
                    ui.add_space(10.0);

                    // Category: type to search, pick a result.
                    label(ui, "Category");
                    ui.horizontal(|ui| {
                        let r = ui
                            .add(
                                egui::TextEdit::singleline(&mut d.category)
                                    .desired_width((width - 40.0).max(80.0))
                                    .hint_text("Search for a game or category"),
                            )
                            .named("Category");
                        if r.changed() {
                            d.category_typed = Some(Instant::now());
                        }
                        if !d.edit.game_id.is_empty()
                            && ui
                                .add(egui::Button::new("×").small())
                                .on_hover_text("No category")
                                .clicked()
                        {
                            pick = Some((String::new(), String::new()));
                        }
                    });
                    if d.category_busy {
                        ui.label(RichText::new("Searching…").font(font(12.0)).color(MUTED));
                    }
                    let typed = d.category.trim();
                    if !typed.is_empty() && typed != d.edit.game_name && !d.categories.is_empty() {
                        egui::Frame::new()
                            .fill(SUNKEN)
                            .corner_radius(6.0)
                            .inner_margin(4.0)
                            .show(ui, |ui| {
                                ui.set_width(width - 8.0);
                                for (id, name) in &d.categories {
                                    if ui
                                        .add(
                                            egui::Button::new(RichText::new(name).color(TEXT))
                                                .frame(false)
                                                .min_size(vec2(width - 16.0, 22.0)),
                                        )
                                        .clicked()
                                    {
                                        pick = Some((id.clone(), name.clone()));
                                    }
                                }
                            });
                    }
                    ui.add_space(10.0);

                    // Tags.
                    ui.horizontal(|ui| {
                        label(ui, "Tags");
                        ui.label(
                            RichText::new(format!("{}/{TAGS_MAX}", d.edit.tags.len()))
                                .font(font(11.5))
                                .color(MUTED),
                        );
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        for (i, t) in d.edit.tags.iter().enumerate() {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(format!("{t}  ×")).font(font(12.0)).color(TEXT),
                                    )
                                    .fill(SURFACE_HI)
                                    .corner_radius(12.0),
                                )
                                .on_hover_text("Remove this tag")
                                .clicked()
                            {
                                remove_tag = Some(i);
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        let r = ui
                            .add(
                                egui::TextEdit::singleline(&mut d.tag)
                                    .desired_width((width - 60.0).max(80.0))
                                    .hint_text("Add a tag (Enter)"),
                            )
                            .named("New tag");
                        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            add_tag = true;
                            r.request_focus();
                        }
                        if ui.button("Add").clicked() {
                            add_tag = true;
                        }
                    });
                    ui.add_space(10.0);

                    // Language.
                    label(ui, "Stream language");
                    let current = LANGUAGES
                        .iter()
                        .find(|(c, _)| *c == d.edit.language)
                        .map(|(_, n)| n.to_string())
                        .unwrap_or_else(|| d.edit.language.clone());
                    egui::ComboBox::from_id_salt("stream_language")
                        .selected_text(current)
                        .width(220.0)
                        .show_ui(ui, |ui| {
                            for (code, name) in LANGUAGES {
                                ui.selectable_value(&mut d.edit.language, code.to_string(), name);
                            }
                        });
                    ui.add_space(10.0);

                    // Content classification.
                    label(ui, "Content classification");
                    if info.labels.iter().any(|l| l == "MatureGame") {
                        ui.label(
                            RichText::new("Mature-rated game: set by Twitch from the category.")
                                .font(font(12.0))
                                .color(MUTED),
                        );
                    }
                    for (id, name, desc) in d.labels.iter().filter(|(id, _, _)| id != "MatureGame") {
                        let mut on = d.edit.labels.contains(id);
                        if ui.checkbox(&mut on, name).on_hover_text(desc).changed() {
                            if on {
                                d.edit.labels.push(id.clone());
                            } else {
                                d.edit.labels.retain(|l| l != id);
                            }
                        }
                    }
                    ui.add_space(6.0);
                    ui.checkbox(&mut d.edit.branded, "Branded content")
                        .on_hover_text("This stream has paid product placement, endorsement or sponsorship");
                    ui.add_space(14.0);

                    // Save / revert.
                    let dirty = d.edit != info;
                    ui.horizontal(|ui| {
                        let save_btn = egui::Button::new(
                            RichText::new(if d.saving { "Saving…" } else { "Save" })
                                .font(font_sb(13.0))
                                .color(ON_ACCENT),
                        )
                        .fill(if dirty && can_edit { ACCENT } else { SURFACE_HI })
                        .min_size(vec2(90.0, 30.0));
                        let r = ui.add_enabled(dirty && can_edit && !d.saving, save_btn);
                        let r = if can_edit {
                            r
                        } else {
                            r.on_disabled_hover_text("Sign in again (above) to allow editing")
                        };
                        if r.clicked() {
                            save = true;
                        }
                        if ui.add_enabled(dirty, egui::Button::new("Revert")).clicked() {
                            revert = true;
                        }
                        if ui
                            .add_enabled(!d.info_busy, egui::Button::new("Reload"))
                            .on_hover_text("Get it from Twitch again")
                            .clicked()
                        {
                            reload = true;
                        }
                    });
                    self.dash_note_ui(ui);
                });
            });
        let d = &mut self.dash;
        if let Some((id, name)) = pick {
            d.edit.game_id = id;
            d.edit.game_name = name.clone();
            d.category = name;
            d.categories.clear();
            d.category_typed = None;
        }
        if add_tag {
            let tag = d.tag.trim().to_string();
            match tag_problem(&tag, &d.edit.tags) {
                None => {
                    d.edit.tags.push(tag);
                    d.tag.clear();
                }
                Some(p) => d.note = Some((p.into(), false, Instant::now())),
            }
        }
        if let Some(i) = remove_tag {
            d.edit.tags.remove(i);
        }
        if revert {
            if let Some(info) = d.info.clone() {
                d.category = info.game_name.clone();
                d.edit = info;
            }
        }
        if reload {
            d.info = None;
            d.info_error = None;
            d.edit = ChannelInfo::default();
        }
        if save {
            self.dash_save_info();
        }
    }
}

fn kind_color(k: FeedKind) -> egui::Color32 {
    match k {
        FeedKind::Follow => egui::Color32::from_rgb(244, 114, 182),
        FeedKind::Sub => VIOLET,
        FeedKind::GiftSub => BLUE,
        FeedKind::Cheer => WARN,
        FeedKind::Raid => TEAL,
        FeedKind::Redemption => ACCENT,
        FeedKind::Online => LIVE,
        FeedKind::Offline | FeedKind::Update => SLATE,
    }
}

/// What a feed entry says: (headline after the name, detail line).
fn describe(e: &FeedEvent) -> (String, String) {
    match e.kind {
        FeedKind::Follow => ("followed".into(), String::new()),
        FeedKind::Sub if e.amount > 1 => (
            format!("resubscribed for {} ({})", plural(e.amount, "month", "months"), e.tier),
            e.text.clone(),
        ),
        FeedKind::Sub => (format!("subscribed ({})", e.tier), e.text.clone()),
        FeedKind::GiftSub => (
            format!("gifted {} {}", thousands(e.amount), if e.amount == 1 {
                format!("{} sub", e.tier)
            } else {
                format!("{} subs", e.tier)
            }),
            String::new(),
        ),
        FeedKind::Cheer => (format!("cheered {}", plural(e.amount, "bit", "bits")), e.text.clone()),
        FeedKind::Raid => (
            format!("raided with {}", plural(e.amount, "viewer", "viewers")),
            String::new(),
        ),
        FeedKind::Redemption => (
            format!("redeemed {} ({})", e.title, thousands(e.amount)),
            e.text.clone(),
        ),
        FeedKind::Online => ("Stream went live".into(), String::new()),
        FeedKind::Offline => ("Stream ended".into(), String::new()),
        FeedKind::Update => ("Stream updated".into(), {
            match (e.title.is_empty(), e.text.is_empty()) {
                (false, false) => format!("{} · {}", e.title, e.text),
                (false, true) => e.title.clone(),
                _ => e.text.clone(),
            }
        }),
    }
}

/// One feed entry. Returns a shoutout request (raids).
fn feed_row(ui: &mut egui::Ui, e: &FeedEvent, can_shout: bool) -> Option<(String, String)> {
    let color = kind_color(e.kind);
    let (headline, detail) = describe(e);
    let stream_event = matches!(e.kind, FeedKind::Online | FeedKind::Offline | FeedKind::Update);
    let mut shout = None;
    let frame = egui::Frame::new()
        .fill(SURFACE)
        .stroke(egui::Stroke::new(1.0_f32, BORDER))
        .corner_radius(8.0)
        .inner_margin(egui::Margin { left: 14, right: 10, top: 8, bottom: 8 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(ago(e.at)).font(font(11.5)).color(MUTED));
                    if e.kind == FeedKind::Raid
                        && !e.user_id.is_empty()
                        && can_shout
                        && ui
                            .add(egui::Button::new(RichText::new("Shout out").font(font(11.5))).small())
                            .on_hover_text(format!("Shout out {} in chat", e.user))
                            .clicked()
                    {
                        shout = Some((e.user_id.clone(), e.user.clone()));
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let mut job = egui::text::LayoutJob::default();
                        if !stream_event {
                            job.append(
                                &e.user,
                                0.0,
                                egui::TextFormat::simple(font_sb(13.0), TEXT),
                            );
                            job.append(" ", 0.0, egui::TextFormat::simple(font(13.0), TEXT));
                        }
                        job.append(
                            &headline,
                            0.0,
                            egui::TextFormat::simple(
                                font(13.0),
                                if stream_event { TEXT } else { TEXT_DIM },
                            ),
                        );
                        ui.add(egui::Label::new(job).wrap());
                    });
                });
            });
            if !detail.is_empty() {
                ui.add(
                    egui::Label::new(RichText::new(&detail).font(font(12.5)).color(TEXT_DIM)).wrap(),
                );
            }
        });
    // The colour bar on the left says what kind it is.
    let r = frame.response.rect;
    ui.painter().rect_filled(
        egui::Rect::from_min_max(r.left_top() + vec2(1.0, 6.0), egui::pos2(r.left() + 4.0, r.bottom() - 6.0)),
        2.0,
        color,
    );
    ui.add_space(6.0);
    shout
}

/// A sample entry for "Test" (marked so it's never saved).
fn sample_event(k: FeedKind) -> FeedEvent {
    let mut e = FeedEvent {
        kind: k,
        user: "SampleViewer".into(),
        user_id: String::new(),
        amount: 0,
        tier: "Tier 1".into(),
        text: String::new(),
        title: String::new(),
        at: now_unix(),
        id: "test".into(),
    };
    match k {
        FeedKind::Sub => {
            e.amount = 6;
            e.text = "Six months already, love the streams!".into();
        }
        FeedKind::GiftSub => e.amount = 5,
        FeedKind::Cheer => {
            e.amount = 500;
            e.text = "Cheer500 great play".into();
        }
        FeedKind::Raid => e.amount = 42,
        FeedKind::Redemption => {
            e.title = "Hydrate!".into();
            e.amount = 100;
        }
        _ => {}
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_numbers() {
        assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_time("2026-12-24T03:04:05Z"), Some(1_798_081_445));
        assert_eq!(parse_time("2024-02-29T12:00:00.123Z"), Some(1_709_208_000));
        assert_eq!(parse_time("nope"), None);
        assert_eq!(thousands(9001), "9,001");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(thousands(12), "12");
    }

    #[test]
    fn channel_changes_only_what_changed() {
        let old = ChannelInfo {
            title: "Old".into(),
            game_id: "1".into(),
            game_name: "A".into(),
            language: "en".into(),
            tags: vec!["English".into()],
            labels: vec!["MatureGame".into(), "ProfanityVulgarity".into()],
            branded: false,
        };
        assert_eq!(old.changes(&old), serde_json::json!({}));
        let mut new = old.clone();
        new.title = "New ".into();
        new.labels = vec!["MatureGame".into(), "Gambling".into()];
        new.game_id.clear();
        let c = new.changes(&old);
        assert_eq!(c["title"], "New");
        assert_eq!(c["game_id"], "0");
        assert!(c.get("tags").is_none() && c.get("broadcaster_language").is_none());
        let labels = c["content_classification_labels"].as_array().unwrap();
        assert!(labels.contains(&serde_json::json!({"id": "Gambling", "is_enabled": true})));
        assert!(labels.contains(&serde_json::json!({"id": "ProfanityVulgarity", "is_enabled": false})));
        assert_eq!(labels.len(), 2);
    }

    #[test]
    fn tags_follow_twitch_rules() {
        let tags = vec!["English".to_string()];
        assert!(tag_problem("Québec", &tags).is_none());
        assert!(tag_problem("two words", &tags).is_some());
        assert!(tag_problem("english", &tags).is_some());
        assert!(tag_problem(&"a".repeat(26), &tags).is_some());
        let full: Vec<String> = (0..10).map(|i| format!("t{i}")).collect();
        assert!(tag_problem("more", &full).is_some());
    }

    #[test]
    fn feed_text() {
        let mut e = sample_event(FeedKind::GiftSub);
        assert_eq!(describe(&e).0, "gifted 5 Tier 1 subs");
        e.amount = 1;
        assert_eq!(describe(&e).0, "gifted 1 Tier 1 sub");
        let r = sample_event(FeedKind::Raid);
        assert_eq!(describe(&r).0, "raided with 42 viewers");
        let s = sample_event(FeedKind::Sub);
        assert_eq!(describe(&s).0, "resubscribed for 6 months (Tier 1)");
    }
}
