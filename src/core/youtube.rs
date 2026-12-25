//! YouTube live chat, read the way the website reads it (no API key): find
//! the channel's live video, take the starting point from its chat page,
//! then ask YouTube's own chat endpoint for new messages every few seconds
//! (it says how long to wait). Read-only. Unofficial: a YouTube change can
//! break it until this is updated.

use super::chat::{keep_connected, ChatClient, ChatEvent, ChatMessage, Emote, Platform};
use super::http;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
/// Skips the cookie consent page some regions get first.
const COOKIE: &str = "SOCS=CAI; CONSENT=YES+1";

/// YouTube chat of `channel`: an @handle, a channel id or link, or a video
/// link.
pub fn youtube(channel: &str, tx: Sender<ChatEvent>) -> ChatClient {
    let input = channel.trim().to_string();
    let stop = Arc::new(AtomicBool::new(false));
    let what = input.clone();
    keep_connected(Platform::YouTube, stop.clone(), tx, move |stop, tx| {
        session(&what, stop, tx)
    });
    ChatClient::new(Platform::YouTube, input, stop)
}

/// What was typed in Settings → Chat.
#[derive(Debug, PartialEq)]
enum Target {
    /// A video (live stream) id.
    Video(String),
    /// A channel page whose "/live" is the current stream.
    Live(String),
}

fn is_id_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn video_id(s: &str) -> Option<String> {
    let id: String = s.chars().take_while(|&c| is_id_char(c)).collect();
    (id.len() == 11).then_some(id)
}

fn parse_target(input: &str) -> Result<Target, String> {
    let s = input.trim();
    let after = |key: &str| s.find(key).map(|i| &s[i + key.len()..]);
    // Video links: watch?v=, youtu.be/, /live/<id>.
    for key in ["v=", "youtu.be/", "/live/"] {
        if let Some(id) = after(key).and_then(video_id) {
            return Ok(Target::Video(id));
        }
    }
    let channel = |rest: &str| -> Option<String> {
        let id: String = rest.chars().take_while(|&c| is_id_char(c)).collect();
        (id.starts_with("UC") && id.len() == 24).then_some(id)
    };
    if let Some(id) = after("/channel/").and_then(channel) {
        return Ok(Target::Live(format!(
            "https://www.youtube.com/channel/{id}/live"
        )));
    }
    if let Some(id) = channel(s).filter(|id| id.len() == s.len()) {
        return Ok(Target::Live(format!(
            "https://www.youtube.com/channel/{id}/live"
        )));
    }
    // @handles (with or without the @, or in a link).
    let handle = after("/@").unwrap_or(s).trim_start_matches('@');
    let handle: String = handle
        .chars()
        .take_while(|&c| is_id_char(c) || c == '.')
        .collect();
    if handle.is_empty() {
        return Err("enter an @handle, a channel link or a video link".into());
    }
    Ok(Target::Live(format!(
        "https://www.youtube.com/@{handle}/live"
    )))
}

/// GET a youtube.com page as a browser would (following redirects).
fn page(url: &str) -> Result<String, String> {
    let mut url = url.to_string();
    for _ in 0..4 {
        let r = http::request(
            "GET",
            &url,
            &[
                ("User-Agent", UA),
                ("Accept", "text/html"),
                ("Accept-Language", "en-US,en;q=0.9"),
                ("Cookie", COOKIE),
            ],
            None,
        )?;
        match (r.status, r.location) {
            (301 | 302 | 303 | 307 | 308, Some(next)) if next.starts_with("https://") => {
                url = next;
            }
            (301 | 302 | 303 | 307 | 308, Some(next)) if next.starts_with('/') => {
                url = format!("https://www.youtube.com{next}");
            }
            (200..=299, _) => return Ok(r.body),
            (s, _) => return Err(format!("YouTube answered HTTP {s}")),
        }
    }
    Err("YouTube redirected too often".into())
}

/// The text after `key` up to the next quote (a JSON string value).
fn string_after(html: &str, key: &str) -> Option<String> {
    let i = html.find(key)? + key.len();
    let end = html[i..].find('"')?;
    Some(html[i..i + end].to_string())
}

/// The live video on a channel's "/live" page (None: not live).
fn live_video(html: &str) -> Option<String> {
    let id = string_after(
        html,
        "<link rel=\"canonical\" href=\"https://www.youtube.com/watch?v=",
    )?;
    video_id(&id)
}

/// The JSON object assigned to `ytInitialData` in a page.
fn initial_data(html: &str) -> Option<Value> {
    let i = html.find("ytInitialData")?;
    let start = i + html[i..].find('{')?;
    serde_json::Deserializer::from_str(&html[start..])
        .into_iter::<Value>()
        .next()?
        .ok()
}

/// Where the chat starts: the "Live chat" view (every message), else the
/// default "Top chat".
fn first_continuation(data: &Value) -> Option<String> {
    let chat = &data["contents"]["liveChatRenderer"];
    let items = &chat["header"]["liveChatHeaderRenderer"]["viewSelector"]
        ["sortFilterSubMenuRenderer"]["subMenuItems"];
    let all = items
        .as_array()
        .and_then(|v| v.get(1))
        .and_then(|it| it["continuation"]["reloadContinuationData"]["continuation"].as_str());
    all.or_else(|| {
        chat["continuations"].as_array()?.iter().find_map(|c| {
            c.as_object()?
                .values()
                .find_map(|v| v["continuation"].as_str())
        })
    })
    .map(String::from)
}

/// The next continuation and how long YouTube wants us to wait.
fn next_continuation(chat: &Value) -> Option<(String, u64)> {
    chat["continuations"].as_array()?.iter().find_map(|c| {
        c.as_object()?.values().find_map(|v| {
            let token = v["continuation"].as_str()?;
            let wait = v["timeoutMs"].as_u64().unwrap_or(3000);
            Some((token.to_string(), wait))
        })
    })
}

fn session(input: &str, stop: &AtomicBool, tx: &Sender<ChatEvent>) -> Result<(), String> {
    let video = match parse_target(input)? {
        Target::Video(id) => id,
        Target::Live(url) => {
            let html = page(&url)?;
            live_video(&html).ok_or("not live right now")?
        }
    };
    let html = page(&format!(
        "https://www.youtube.com/live_chat?is_popout=1&v={video}"
    ))?;
    let key = string_after(&html, "\"INNERTUBE_API_KEY\":\"");
    let version = string_after(&html, "\"INNERTUBE_CONTEXT_CLIENT_VERSION\":\"")
        .unwrap_or_else(|| "2.20241201.00.00".into());
    let mut token = initial_data(&html)
        .as_ref()
        .and_then(first_continuation)
        .ok_or("no live chat for this stream (chat off, or not started yet)")?;
    let _ = tx.send(ChatEvent::Status(
        Platform::YouTube,
        format!("connected to youtube.com/watch?v={video}"),
    ));
    let url = match &key {
        Some(k) if k.chars().all(is_id_char) => format!(
            "https://www.youtube.com/youtubei/v1/live_chat/get_live_chat?prettyPrint=false&key={k}"
        ),
        _ => "https://www.youtube.com/youtubei/v1/live_chat/get_live_chat?prettyPrint=false"
            .to_string(),
    };
    while !stop.load(Ordering::SeqCst) {
        let body = serde_json::json!({
            "context": { "client": { "clientName": "WEB", "clientVersion": version, "hl": "en" } },
            "continuation": token,
        })
        .to_string();
        let r = http::request(
            "POST",
            &url,
            &[
                ("User-Agent", UA),
                ("Content-Type", "application/json"),
                ("Origin", "https://www.youtube.com"),
                ("Cookie", COOKIE),
            ],
            Some(&body),
        )?;
        if !r.ok() {
            return Err(format!("YouTube chat: HTTP {}", r.status));
        }
        let v = r.json();
        let chat = &v["continuationContents"]["liveChatContinuation"];
        for ev in parse_actions(&chat["actions"]) {
            let _ = tx.send(ev);
        }
        // No way on: the stream ended (reconnecting finds the next one).
        let Some((next, wait)) = next_continuation(chat) else {
            return Err("the stream's chat ended".into());
        };
        token = next;
        let until = Instant::now() + Duration::from_millis(wait.clamp(1000, 10_000));
        while Instant::now() < until && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(150));
        }
    }
    Ok(())
}

/// "simpleText" or the "runs" of a text object, emoji as emotes.
fn text_of(t: &Value) -> (String, Vec<Emote>) {
    if let Some(s) = t["simpleText"].as_str() {
        return (s.to_string(), Vec::new());
    }
    let mut out = String::new();
    let mut emotes = Vec::new();
    for run in t["runs"].as_array().into_iter().flatten() {
        if let Some(s) = run["text"].as_str() {
            out.push_str(s);
            continue;
        }
        let emoji = &run["emoji"];
        let name = emoji["shortcuts"][0]
            .as_str()
            .or_else(|| emoji["emojiId"].as_str())
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let start = out.len();
        out.push_str(name);
        let url = emoji["image"]["thumbnails"]
            .as_array()
            .and_then(|t| t.last())
            .and_then(|t| t["url"].as_str())
            .filter(|u| u.starts_with("https://"));
        if let Some(url) = url {
            emotes.push(Emote {
                zero_width: false,
                emoji: false,
                start,
                end: out.len(),
                name: name.to_string(),
                url: url.to_string(),
            });
        }
    }
    (out, emotes)
}

fn badges_of(r: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for b in r["authorBadges"].as_array().into_iter().flatten() {
        let b = &b["liveChatAuthorBadgeRenderer"];
        match b["icon"]["iconType"].as_str() {
            Some("OWNER") => out.push("broadcaster".to_string()),
            Some("MODERATOR") => out.push("moderator".to_string()),
            Some("VERIFIED") => out.push("verified".to_string()),
            _ if !b["customThumbnail"].is_null() => out.push("member".to_string()),
            _ => {}
        }
    }
    out
}

fn message(r: &Value, event: bool, head: Option<String>, body: &Value) -> ChatMessage {
    let (text, mut emotes) = text_of(body);
    let text = match head.filter(|h| !h.is_empty()) {
        Some(h) if text.is_empty() => h,
        Some(h) => {
            let head = format!("{h} — ");
            for e in &mut emotes {
                e.start += head.len();
                e.end += head.len();
            }
            format!("{head}{text}")
        }
        None => text,
    };
    let at = r["timestampUsec"]
        .as_str()
        .and_then(|t| t.parse::<u64>().ok())
        .map(|us| std::time::UNIX_EPOCH + Duration::from_micros(us))
        .unwrap_or_else(std::time::SystemTime::now);
    // The picture's last (largest) size.
    let avatar = r["authorPhoto"]["thumbnails"]
        .as_array()
        .and_then(|t| t.iter().rev().find_map(|t| t["url"].as_str()))
        .map(|u| if u.starts_with("//") { format!("https:{u}") } else { u.to_string() })
        .unwrap_or_default();
    ChatMessage {
        extra: crate::core::chat::Extra { avatar, ..Default::default() },
        platform: Platform::YouTube,
        user: r["authorName"]["simpleText"]
            .as_str()
            .unwrap_or("?")
            .to_string(),
        color: None,
        text,
        badges: badges_of(r),
        event,
        at,
        id: r["id"].as_str().unwrap_or_default().to_string(),
        user_id: r["authorExternalChannelId"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        deleted: false,
        emotes,
    }
}

/// Chat events in a batch of YouTube chat actions.
fn parse_actions(actions: &Value) -> Vec<ChatEvent> {
    let mut out = Vec::new();
    for a in actions.as_array().into_iter().flatten() {
        if let Some(id) = a["markChatItemAsDeletedAction"]["targetItemId"].as_str() {
            out.push(ChatEvent::Deleted(id.to_string()));
            continue;
        }
        if let Some(id) = a["markChatItemsByAuthorAsDeletedAction"]["externalChannelId"].as_str() {
            out.push(ChatEvent::Cleared(Some(id.to_string())));
            continue;
        }
        let item = &a["addChatItemAction"]["item"];
        // (the overlay's event kind, amount, the chatter's words)
        let tagged = |mut m: ChatMessage, kind: &str, amount: String, said: &Value| {
            m.extra.kind = kind.into();
            m.extra.tier = amount;
            m.extra.said = text_of(said).0;
            m
        };
        let m = if let Some(r) = item.get("liveChatTextMessageRenderer") {
            message(r, false, None, &r["message"])
        } else if let Some(r) = item.get("liveChatPaidMessageRenderer") {
            let amount = text_of(&r["purchaseAmountText"]).0;
            let m = message(r, true, Some(format!("Super Chat {amount}")), &r["message"]);
            tagged(m, "superchat", amount, &r["message"])
        } else if let Some(r) = item.get("liveChatPaidStickerRenderer") {
            let amount = text_of(&r["purchaseAmountText"]).0;
            let m = message(
                r,
                true,
                Some(format!("Super Sticker {amount}")),
                &Value::Null,
            );
            tagged(m, "supersticker", amount, &Value::Null)
        } else if let Some(r) = item.get("liveChatMembershipItemRenderer") {
            let head = text_of(&r["headerPrimaryText"]).0;
            let sub = text_of(&r["headerSubtext"]).0;
            let head = [head, sub]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            let m = message(r, true, Some(head.clone()), &r["message"]);
            tagged(m, "member", head, &r["message"])
        } else if let Some(r) = item.get("liveChatSponsorshipsGiftPurchaseAnnouncementRenderer") {
            let h = &r["header"]["liveChatSponsorshipsHeaderRenderer"];
            let mut m = message(h, true, Some(text_of(&h["primaryText"]).0), &Value::Null);
            m.id = r["id"].as_str().unwrap_or_default().to_string();
            m.user_id = r["authorExternalChannelId"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            m.extra.kind = "giftmember".into();
            m.extra.tier = text_of(&h["primaryText"]).0;
            m
        } else {
            continue;
        };
        out.push(ChatEvent::Message(m));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets() {
        let v = |s: &str| Target::Video(s.into());
        let live = |s: &str| Target::Live(s.into());
        assert_eq!(
            parse_target("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=1").unwrap(),
            v("dQw4w9WgXcQ")
        );
        assert_eq!(
            parse_target("https://youtu.be/dQw4w9WgXcQ").unwrap(),
            v("dQw4w9WgXcQ")
        );
        assert_eq!(
            parse_target("https://www.youtube.com/live/dQw4w9WgXcQ?si=x").unwrap(),
            v("dQw4w9WgXcQ")
        );
        assert_eq!(
            parse_target("@RedDot3ND").unwrap(),
            live("https://www.youtube.com/@RedDot3ND/live")
        );
        assert_eq!(
            parse_target("https://www.youtube.com/@some.one/streams").unwrap(),
            live("https://www.youtube.com/@some.one/live")
        );
        assert_eq!(
            parse_target("UCuAXFkgsw1L7xaCfnd5JJOw").unwrap(),
            live("https://www.youtube.com/channel/UCuAXFkgsw1L7xaCfnd5JJOw/live")
        );
        assert!(parse_target("  ").is_err());
    }

    #[test]
    fn finds_live_video_and_start() {
        let html = r#"<link rel="canonical" href="https://www.youtube.com/watch?v=abcdefghijk"> x"#;
        assert_eq!(live_video(html).as_deref(), Some("abcdefghijk"));
        assert_eq!(
            live_video(r#"<link rel="canonical" href="https://www.youtube.com/@x">"#),
            None
        );
        let page = r#"<script>window["ytInitialData"] = {"contents":{"liveChatRenderer":{"continuations":[{"invalidationContinuationData":{"continuation":"TOP"}}],"header":{"liveChatHeaderRenderer":{"viewSelector":{"sortFilterSubMenuRenderer":{"subMenuItems":[{"continuation":{"reloadContinuationData":{"continuation":"TOP"}}},{"continuation":{"reloadContinuationData":{"continuation":"ALL"}}}]}}}}}}};</script>"#;
        let data = initial_data(page).expect("json");
        assert_eq!(first_continuation(&data).as_deref(), Some("ALL"));
    }

    #[test]
    fn parses_messages() {
        let actions: Value = serde_json::from_str(
            r#"[
              {"addChatItemAction":{"item":{"liveChatTextMessageRenderer":{
                "id":"m1","authorName":{"simpleText":"Ann"},"authorExternalChannelId":"UC1",
                "timestampUsec":"1700000000000000",
                "authorBadges":[{"liveChatAuthorBadgeRenderer":{"icon":{"iconType":"MODERATOR"}}}],
                "message":{"runs":[{"text":"hi "},{"emoji":{"emojiId":"x","shortcuts":[":wave:"],
                  "image":{"thumbnails":[{"url":"https://yt3.ggpht.com/a=w24"},{"url":"https://yt3.ggpht.com/a=w48"}]}}},
                  {"text":" there"}]}}}}},
              {"addChatItemAction":{"item":{"liveChatPaidMessageRenderer":{
                "id":"m2","authorName":{"simpleText":"Bo"},"purchaseAmountText":{"simpleText":"$5.00"},
                "message":{"runs":[{"text":"gg"}]}}}}},
              {"markChatItemAsDeletedAction":{"targetItemId":"m1"}}
            ]"#,
        )
        .unwrap();
        let evs = parse_actions(&actions);
        assert_eq!(evs.len(), 3);
        let ChatEvent::Message(m) = &evs[0] else {
            panic!("message")
        };
        assert_eq!(m.user, "Ann");
        assert_eq!(m.text, "hi :wave: there");
        assert_eq!(m.badges, vec!["moderator"]);
        assert_eq!(&m.text[m.emotes[0].start..m.emotes[0].end], ":wave:");
        assert_eq!(m.emotes[0].url, "https://yt3.ggpht.com/a=w48");
        let ChatEvent::Message(p) = &evs[1] else {
            panic!("super chat")
        };
        assert!(p.event);
        assert_eq!(p.text, "Super Chat $5.00 — gg");
        assert!(matches!(&evs[2], ChatEvent::Deleted(id) if id == "m1"));
    }
}
