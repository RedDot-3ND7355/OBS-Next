//! Twitch EventSub over WebSocket: what happens on the signed-in user's
//! channel as it happens (follows, subs, gifted subs, cheers, raids,
//! channel point redemptions, going live / offline, title or category
//! changes), for the Activity Feed and the Twitch Stats panels.
//!
//! One connection to `wss://eventsub.wss.twitch.tv/ws`; once Twitch says
//! welcome, each event type is subscribed to through Helix with that
//! session's id (types whose scope the sign-in lacks are refused and
//! reported). Keepalives are watched (a silent connection is replaced),
//! `session_reconnect` moves to the new address keeping the
//! subscriptions, and a dropped connection reconnects after 2, 4… 30 s.
//!
//! `OBSNEXT_EVENTSUB_URL` points it at a local test server instead (such
//! as `twitch event websocket start-server`); nothing is subscribed then.

use super::twitch::{is_expired, Helix};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::Message;

const URL: &str = "wss://eventsub.wss.twitch.tv/ws?keepalive_timeout_seconds=30";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FeedKind {
    Follow,
    Sub,
    GiftSub,
    Cheer,
    Raid,
    Redemption,
    Online,
    Offline,
    /// Title / category changed.
    Update,
}

impl FeedKind {
    /// The kinds the feed can filter, in the order of its filter chips.
    pub const FILTERS: [FeedKind; 7] = [
        FeedKind::Follow,
        FeedKind::Sub,
        FeedKind::GiftSub,
        FeedKind::Cheer,
        FeedKind::Raid,
        FeedKind::Redemption,
        FeedKind::Online,
    ];

    pub fn label(self) -> &'static str {
        match self {
            FeedKind::Follow => "Follows",
            FeedKind::Sub => "Subs",
            FeedKind::GiftSub => "Gifts",
            FeedKind::Cheer => "Cheers",
            FeedKind::Raid => "Raids",
            FeedKind::Redemption => "Rewards",
            FeedKind::Online | FeedKind::Offline | FeedKind::Update => "Stream",
        }
    }

    /// The filter a kind falls under (online / offline / updates share one).
    pub fn filter(self) -> FeedKind {
        match self {
            FeedKind::Offline | FeedKind::Update => FeedKind::Online,
            k => k,
        }
    }
}

/// One thing that happened, as the feed shows it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeedEvent {
    pub kind: FeedKind,
    /// Who (display name; "Anonymous" for anonymous gifts / cheers).
    #[serde(default)]
    pub user: String,
    /// Their user id (raids: the raiding channel, for a shoutout).
    #[serde(default)]
    pub user_id: String,
    /// Bits, raiders, subs gifted, months subscribed, reward cost.
    #[serde(default)]
    pub amount: u64,
    /// "Tier 1" / "Tier 2" / "Tier 3".
    #[serde(default)]
    pub tier: String,
    /// The message (resub / cheer), the redemption's input, a category.
    #[serde(default)]
    pub text: String,
    /// The reward's name, or the stream's new title.
    #[serde(default)]
    pub title: String,
    /// When (Unix seconds).
    pub at: u64,
    /// Twitch's message id (an event can arrive twice).
    #[serde(default)]
    pub id: String,
}

pub enum EventSubMsg {
    Status(String),
    /// What was subscribed: (event type, why it was refused).
    Subscribed(Vec<(String, Option<String>)>),
    Event(FeedEvent),
    /// Twitch refused the token: refresh it and start again.
    Expired,
}

/// The connection; dropping it disconnects.
pub struct EventSub {
    stop: Arc<AtomicBool>,
}

impl Drop for EventSub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Connect for `helix.broadcaster`'s channel (the signed-in user's own).
pub fn start(helix: Helix, tx: Sender<EventSubMsg>) -> EventSub {
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    let test_url = std::env::var("OBSNEXT_EVENTSUB_URL")
        .ok()
        .filter(|u| !u.is_empty());
    let _ = std::thread::Builder::new()
        .name("Twitch EventSub".into())
        .spawn(move || {
            let mut wait = 2u64;
            let mut seen = VecDeque::new();
            while !s.load(Ordering::SeqCst) {
                let started = Instant::now();
                match session(&helix, test_url.as_deref(), &s, &tx, &mut seen) {
                    Ok(()) => break,
                    Err(End::Expired) => {
                        let _ = tx.send(EventSubMsg::Expired);
                        break;
                    }
                    Err(End::Error(e)) => {
                        if started.elapsed() > Duration::from_secs(60) {
                            wait = 2;
                        }
                        let _ = tx.send(EventSubMsg::Status(format!(
                            "{e} (trying again in {wait} s)"
                        )));
                    }
                }
                let until = Instant::now() + Duration::from_secs(wait);
                while Instant::now() < until && !s.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(200));
                }
                wait = (wait * 2).min(30);
            }
        });
    EventSub { stop }
}

enum End {
    Expired,
    Error(String),
}

type Socket = tungstenite::WebSocket<MaybeTlsStream<std::net::TcpStream>>;

fn connect(url: &str) -> Result<Socket, End> {
    let (mut ws, _) = tungstenite::connect(url)
        .map_err(|e| End::Error(format!("can't reach Twitch EventSub: {e}")))?;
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
    Ok(ws)
}

fn session(
    helix: &Helix,
    test_url: Option<&str>,
    stop: &AtomicBool,
    tx: &Sender<EventSubMsg>,
    seen: &mut VecDeque<String>,
) -> Result<(), End> {
    let mut ws = connect(test_url.unwrap_or(URL))?;
    let mut subscribed = test_url.is_some();
    let mut last = Instant::now();
    let mut keepalive = Duration::from_secs(40);
    while !stop.load(Ordering::SeqCst) {
        let text = match ws.read() {
            Ok(Message::Text(t)) => t,
            Ok(Message::Close(_)) => return Err(End::Error("Twitch closed the connection".into())),
            Ok(_) => {
                last = Instant::now();
                continue;
            }
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                if last.elapsed() > keepalive {
                    return Err(End::Error("Twitch EventSub went quiet".into()));
                }
                continue;
            }
            Err(e) => return Err(End::Error(format!("Twitch EventSub: {e}"))),
        };
        last = Instant::now();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let meta = &v["metadata"];
        let payload = &v["payload"];
        match meta["message_type"].as_str().unwrap_or_default() {
            "session_welcome" => {
                let secs = payload["session"]["keepalive_timeout_seconds"]
                    .as_u64()
                    .unwrap_or(30);
                keepalive = Duration::from_secs(secs + 10);
                if !subscribed {
                    let id = payload["session"]["id"].as_str().unwrap_or_default();
                    let results = subscribe_all(helix, id)?;
                    let _ = tx.send(EventSubMsg::Subscribed(results));
                    subscribed = true;
                }
                let _ = tx.send(EventSubMsg::Status("connected".into()));
            }
            "notification" => {
                let id = meta["message_id"].as_str().unwrap_or_default().to_string();
                if !id.is_empty() {
                    if seen.contains(&id) {
                        continue;
                    }
                    seen.push_back(id.clone());
                    if seen.len() > 200 {
                        seen.pop_front();
                    }
                }
                let kind = meta["subscription_type"].as_str().unwrap_or_default();
                if let Some(mut ev) = parse_event(kind, &payload["event"], now_unix()) {
                    ev.id = id;
                    super::chat_bus::observe_feed(&ev);
                    let _ = tx.send(EventSubMsg::Event(ev));
                }
            }
            "session_reconnect" => {
                // Connect to the new address first, then let this one go:
                // the subscriptions move with the session.
                if let Some(url) = payload["session"]["reconnect_url"].as_str() {
                    let new = connect(url)?;
                    let _ = ws.close(None);
                    ws = new;
                    last = Instant::now();
                }
            }
            "revocation" => {
                let _ = tx.send(EventSubMsg::Status(format!(
                    "Twitch stopped sending {} ({})",
                    payload["subscription"]["type"].as_str().unwrap_or("events"),
                    payload["subscription"]["status"].as_str().unwrap_or("revoked")
                )));
            }
            _ => {}
        }
    }
    let _ = ws.close(None);
    Ok(())
}

/// (type, version, condition) for every event the panels use.
fn subscriptions(broadcaster: &str, me: &str) -> Vec<(&'static str, &'static str, serde_json::Value)> {
    use serde_json::json;
    let b = json!({ "broadcaster_user_id": broadcaster });
    vec![
        (
            "channel.follow",
            "2",
            json!({ "broadcaster_user_id": broadcaster, "moderator_user_id": me }),
        ),
        ("channel.subscribe", "1", b.clone()),
        ("channel.subscription.message", "1", b.clone()),
        ("channel.subscription.gift", "1", b.clone()),
        ("channel.cheer", "1", b.clone()),
        (
            "channel.raid",
            "1",
            json!({ "to_broadcaster_user_id": broadcaster }),
        ),
        (
            "channel.channel_points_custom_reward_redemption.add",
            "1",
            b.clone(),
        ),
        ("stream.online", "1", b.clone()),
        ("stream.offline", "1", b.clone()),
        ("channel.update", "2", b),
    ]
}

/// How many event types are subscribed to.
pub fn event_types() -> usize {
    subscriptions("", "").len()
}

fn subscribe_all(helix: &Helix, session: &str) -> Result<Vec<(String, Option<String>)>, End> {
    let mut out = Vec::new();
    for (kind, version, condition) in subscriptions(&helix.broadcaster, &helix.me) {
        let body = serde_json::json!({
            "type": kind,
            "version": version,
            "condition": condition,
            "transport": { "method": "websocket", "session_id": session },
        });
        match helix.eventsub_subscribe(body) {
            Ok(()) => out.push((kind.to_string(), None)),
            Err(e) if is_expired(&e) => return Err(End::Expired),
            Err(e) => out.push((kind.to_string(), Some(e))),
        }
    }
    Ok(out)
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn tier(t: &serde_json::Value) -> String {
    match t.as_str().unwrap_or_default() {
        "2000" => "Tier 2".into(),
        "3000" => "Tier 3".into(),
        _ => "Tier 1".into(),
    }
}

/// An EventSub notification's event → a feed entry (None: not shown, e.g.
/// the per-recipient subs of a gift, which the gift itself covers).
pub fn parse_event(kind: &str, e: &serde_json::Value, at: u64) -> Option<FeedEvent> {
    let s = |k: &str| e[k].as_str().unwrap_or_default().to_string();
    let anonymous = e["is_anonymous"].as_bool() == Some(true);
    let user = || {
        if anonymous {
            "Anonymous".to_string()
        } else {
            s("user_name")
        }
    };
    let mut ev = FeedEvent {
        kind: FeedKind::Follow,
        user: String::new(),
        user_id: String::new(),
        amount: 0,
        tier: String::new(),
        text: String::new(),
        title: String::new(),
        at,
        id: String::new(),
    };
    match kind {
        "channel.follow" => {
            ev.user = s("user_name");
            ev.user_id = s("user_id");
        }
        "channel.subscribe" => {
            if e["is_gift"].as_bool() == Some(true) {
                return None;
            }
            ev.kind = FeedKind::Sub;
            ev.user = s("user_name");
            ev.user_id = s("user_id");
            ev.tier = tier(&e["tier"]);
            ev.amount = 1;
        }
        "channel.subscription.message" => {
            ev.kind = FeedKind::Sub;
            ev.user = s("user_name");
            ev.user_id = s("user_id");
            ev.tier = tier(&e["tier"]);
            ev.amount = e["cumulative_months"].as_u64().unwrap_or(1);
            ev.text = e["message"]["text"].as_str().unwrap_or_default().to_string();
        }
        "channel.subscription.gift" => {
            ev.kind = FeedKind::GiftSub;
            ev.user = user();
            ev.tier = tier(&e["tier"]);
            ev.amount = e["total"].as_u64().unwrap_or(1);
        }
        "channel.cheer" => {
            ev.kind = FeedKind::Cheer;
            ev.user = user();
            ev.amount = e["bits"].as_u64().unwrap_or(0);
            ev.text = s("message");
        }
        "channel.raid" => {
            ev.kind = FeedKind::Raid;
            ev.user = s("from_broadcaster_user_name");
            ev.user_id = s("from_broadcaster_user_id");
            ev.amount = e["viewers"].as_u64().unwrap_or(0);
        }
        "channel.channel_points_custom_reward_redemption.add" => {
            ev.kind = FeedKind::Redemption;
            ev.user = s("user_name");
            ev.user_id = s("user_id");
            ev.title = e["reward"]["title"].as_str().unwrap_or_default().to_string();
            ev.amount = e["reward"]["cost"].as_u64().unwrap_or(0);
            ev.text = s("user_input");
        }
        "stream.online" => ev.kind = FeedKind::Online,
        "stream.offline" => ev.kind = FeedKind::Offline,
        "channel.update" => {
            ev.kind = FeedKind::Update;
            ev.title = s("title");
            ev.text = s("category_name");
        }
        _ => return None,
    }
    Some(ev)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_events() {
        let f = parse_event(
            "channel.follow",
            &json!({"user_id": "1234", "user_name": "Cool_User", "followed_at": "2023-07-15T18:16:11Z"}),
            5,
        )
        .unwrap();
        assert_eq!((f.kind, f.user.as_str(), f.at), (FeedKind::Follow, "Cool_User", 5));

        let r = parse_event(
            "channel.subscription.message",
            &json!({"user_name": "Cool_User", "tier": "2000", "message": {"text": "Love the stream!"},
                    "cumulative_months": 15, "streak_months": 1}),
            0,
        )
        .unwrap();
        assert_eq!((r.kind, r.amount, r.tier.as_str()), (FeedKind::Sub, 15, "Tier 2"));
        assert_eq!(r.text, "Love the stream!");

        let g = parse_event(
            "channel.subscription.gift",
            &json!({"user_name": null, "total": 5, "tier": "1000", "is_anonymous": true}),
            0,
        )
        .unwrap();
        assert_eq!((g.kind, g.user.as_str(), g.amount), (FeedKind::GiftSub, "Anonymous", 5));
        // A gift's per-recipient subs aren't listed on their own.
        assert!(parse_event("channel.subscribe", &json!({"is_gift": true}), 0).is_none());

        let c = parse_event(
            "channel.cheer",
            &json!({"is_anonymous": false, "user_name": "Cool_User", "message": "pogchamp", "bits": 1000}),
            0,
        )
        .unwrap();
        assert_eq!((c.kind, c.amount, c.text.as_str()), (FeedKind::Cheer, 1000, "pogchamp"));

        let raid = parse_event(
            "channel.raid",
            &json!({"from_broadcaster_user_id": "1234", "from_broadcaster_user_name": "That_Twitch", "viewers": 9001}),
            0,
        )
        .unwrap();
        assert_eq!((raid.user_id.as_str(), raid.amount), ("1234", 9001));

        let red = parse_event(
            "channel.channel_points_custom_reward_redemption.add",
            &json!({"user_name": "Cool_User", "user_input": "pogchamp",
                    "reward": {"title": "Hydrate", "cost": 100}}),
            0,
        )
        .unwrap();
        assert_eq!((red.title.as_str(), red.amount, red.text.as_str()), ("Hydrate", 100, "pogchamp"));

        let u = parse_event(
            "channel.update",
            &json!({"title": "Best Stream Ever", "category_name": "Fortnite"}),
            0,
        )
        .unwrap();
        assert_eq!((u.kind.filter(), u.title.as_str()), (FeedKind::Online, "Best Stream Ever"));
        assert!(parse_event("channel.unknown", &json!({}), 0).is_none());
    }

    #[test]
    fn feed_event_round_trips() {
        let e = parse_event("channel.cheer", &json!({"user_name": "A", "bits": 5}), 9).unwrap();
        let back: FeedEvent = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(back, e);
    }
}
