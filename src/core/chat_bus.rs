//! Chat for the Multistream Chat sources: every chat event, as it arrives
//! from Twitch, Kick and YouTube (the same connections as the Chat panel),
//! plus follows and channel point redemptions from EventSub and the test
//! buttons. Handed over on the connections' own threads, so sources keep
//! moving while OBS Next's window is minimized.

use super::chat::{ChatEvent, ChatMessage};
use super::chat_extras::{self, EmoteMap};
use super::eventsub::FeedEvent;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub enum BusItem {
    Message(ChatMessage),
    /// A message was deleted (its id).
    Deleted(String),
    /// A user's messages were removed (their id); None: chat cleared.
    Cleared(Option<String>),
    /// EventSub (follows, redemptions).
    Feed(FeedEvent),
    /// A test button ("test_mod", "test_follow"…).
    Test(String),
}

static SUBSCRIBERS: Mutex<Vec<Sender<BusItem>>> = Mutex::new(Vec::new());

/// BTTV / FFZ / 7TV emotes for the sources' messages: (everyone's, the
/// channel's, on). Set by the Chat panel as it loads them.
#[allow(clippy::type_complexity)]
static THIRD: Mutex<Option<(Arc<EmoteMap>, Arc<EmoteMap>, bool)>> = Mutex::new(None);

/// Receive everything from now on (until the receiver is dropped).
pub fn subscribe() -> Receiver<BusItem> {
    let (tx, rx) = channel();
    if let Ok(mut s) = SUBSCRIBERS.lock() {
        s.push(tx);
    }
    rx
}

fn has_subscribers() -> bool {
    SUBSCRIBERS.lock().is_ok_and(|s| !s.is_empty())
}

pub fn publish(item: BusItem) {
    if let Ok(mut s) = SUBSCRIBERS.lock() {
        s.retain(|tx| tx.send(item.clone()).is_ok());
    }
}

pub fn set_third_party(global: &EmoteMap, channel: &EmoteMap, on: bool) {
    if let Ok(mut t) = THIRD.lock() {
        *t = Some((Arc::new(global.clone()), Arc::new(channel.clone()), on));
    }
}

/// A chat connection's event (before the Chat panel gets it).
pub(crate) fn observe(ev: &ChatEvent) {
    if !has_subscribers() {
        return;
    }
    let item = match ev {
        ChatEvent::Message(m) => {
            let mut m = m.clone();
            let third = THIRD.lock().ok().and_then(|t| t.clone());
            match &third {
                Some((g, c, true)) => chat_extras::enrich(&mut m, &[c, g]),
                _ => chat_extras::enrich(&mut m, &[]),
            }
            BusItem::Message(m)
        }
        ChatEvent::Deleted(id) => BusItem::Deleted(id.clone()),
        ChatEvent::Cleared(u) => BusItem::Cleared(u.clone()),
        _ => return,
    };
    publish(item);
}

/// An EventSub event (only the kinds chat itself doesn't carry).
pub(crate) fn observe_feed(ev: &FeedEvent) {
    use super::eventsub::FeedKind;
    if matches!(ev.kind, FeedKind::Follow | FeedKind::Redemption) && has_subscribers() {
        publish(BusItem::Feed(ev.clone()));
    }
}

/// Chat events from the connections: seen here first, then passed on.
pub(crate) fn tee(rx_raw: Receiver<ChatEvent>, tx: Sender<ChatEvent>) {
    let _ = std::thread::Builder::new()
        .name("chat bus".into())
        .spawn(move || {
            while let Ok(ev) = rx_raw.recv() {
                observe(&ev);
                if tx.send(ev).is_err() {
                    break;
                }
            }
        });
}
