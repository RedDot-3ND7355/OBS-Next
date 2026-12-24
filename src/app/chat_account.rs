//! Twitch account for the Chat panel: sign in (device code on
//! twitch.tv/activate), stay signed in (tokens in Windows Credential
//! Manager, refreshed when they expire), send messages and moderate
//! (delete, time out, ban, chat modes, announcements). The HTTP calls run
//! on worker threads; results come back through a channel.

use super::*;
use crate::core::twitch::{self, DeviceCode, Helix, Poll, Tokens};
use std::sync::mpsc::{channel, Receiver, Sender};

/// Credential Manager entry holding the tokens.
const TOKEN_SECRET: &str = "twitch-token";

pub(crate) enum Flow {
    Idle,
    /// Asking Twitch for a code / checking a stored sign-in.
    Busy(&'static str),
    /// Waiting for the user to enter `code` at twitch.tv/activate.
    Waiting(DeviceCode),
}

pub(crate) struct Account {
    pub login: String,
    pub user_id: String,
    tokens: Tokens,
    /// What the sign-in allows (older sign-ins lack the dashboard's).
    pub scopes: Vec<String>,
    /// The chat's channel id (Helix needs it), once looked up.
    pub broadcaster: Option<String>,
}

enum Done {
    Device(Result<DeviceCode, String>),
    SignedIn(Result<Checked, String>),
    /// Tokens were refreshed during a call.
    Tokens(Tokens),
    Broadcaster(String, Result<String, String>),
    Modes(serde_json::Value),
    Action(Result<String, String>),
}

pub(crate) struct TwitchAccount {
    pub flow: Flow,
    pub account: Option<Account>,
    /// Last result of an action ("Timed out x", or an error).
    pub note: Option<(String, Instant)>,
    /// Chat modes (from Helix and ROOMSTATE): slow (s), followers-only
    /// (min, -1 off), subs-only, emote-only.
    pub modes: std::collections::HashMap<String, String>,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    loaded: bool,
}

impl Default for TwitchAccount {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            flow: Flow::Idle,
            account: None,
            note: None,
            modes: Default::default(),
            tx,
            rx,
            loaded: false,
        }
    }
}

fn save_tokens(t: &Tokens) {
    let v = serde_json::json!({ "access": t.access, "refresh": t.refresh });
    let _ = crate::core::secrets::store_named(TOKEN_SECRET, &v.to_string());
}

fn load_tokens() -> Option<Tokens> {
    let v: serde_json::Value =
        serde_json::from_str(&crate::core::secrets::load_named(TOKEN_SECRET)?).ok()?;
    Some(Tokens {
        access: v["access"].as_str()?.to_string(),
        refresh: v["refresh"].as_str().unwrap_or_default().to_string(),
    })
}

/// A checked sign-in: (tokens, login, user id, scopes).
type Checked = (Tokens, String, String, Vec<String>);

/// Validate (refreshing if expired).
fn check(client_id: &str, t: Tokens) -> Result<Checked, String> {
    match twitch::validate_scopes(&t.access) {
        Ok((login, id, scopes)) => Ok((t, login, id, scopes)),
        Err(e) if e == "expired" => {
            let fresh = twitch::refresh(client_id, &t.refresh)?;
            let (login, id, scopes) = twitch::validate_scopes(&fresh.access)?;
            Ok((fresh, login, id, scopes))
        }
        Err(e) => Err(e),
    }
}

/// Open a web page in the default browser (web links only).
pub(crate) fn open_url(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    #[cfg(windows)]
    shell_open(url);
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

/// ShellExecuteW "open": the default browser, like a link clicked
/// anywhere in Windows. (`explorer <url>` opens a folder instead for some
/// links, e.g. ones with a query string.)
#[cfg(windows)]
fn shell_open(url: &str) {
    use std::ffi::c_void;
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            op: *const u16,
            file: *const u16,
            params: *const u16,
            dir: *const u16,
            show: i32,
        ) -> *mut c_void;
    }
    const SW_SHOWNORMAL: i32 = 1;
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (op, file) = (wide("open"), wide(url));
    unsafe {
        ShellExecuteW(
            0,
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// What a moderator can do from the panel.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ModAction {
    Send(String, Option<String>),
    Delete(String),
    Timeout {
        user_id: String,
        user: String,
        seconds: u32,
    },
    Ban {
        user_id: String,
        user: String,
    },
    Unban {
        user_id: String,
        user: String,
    },
    Modes(serde_json::Value),
    ClearChat,
    Announce(String),
    /// From a typed command (/ban, /timeout): by login name. `seconds`
    /// None bans.
    BanLogin {
        login: String,
        seconds: Option<u32>,
        reason: String,
    },
    /// /unban, /untimeout.
    UnbanLogin(String),
}

impl ObsNextApp {
    fn twitch_client_id(&self) -> String {
        self.chat.settings.twitch_client_id.trim().to_string()
    }

    /// Start signing in (a code to enter on twitch.tv/activate).
    pub(super) fn twitch_sign_in(&mut self) {
        let cid = self.twitch_client_id();
        if cid.is_empty() {
            self.twitch.note = Some(("Enter your app's Client ID first".into(), Instant::now()));
            return;
        }
        self.twitch.flow = Flow::Busy("Asking Twitch for a code…");
        let tx = self.twitch.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Done::Device(twitch::start_device(&cid)));
        });
    }

    pub(super) fn twitch_sign_out(&mut self) {
        if let Some(a) = self.twitch.account.take() {
            let cid = self.twitch_client_id();
            std::thread::spawn(move || twitch::revoke(&cid, &a.tokens.access));
        }
        crate::core::secrets::delete_named(TOKEN_SECRET);
        self.twitch.flow = Flow::Idle;
        self.twitch.modes.clear();
    }

    /// Signed in, not read-only, and the channel's id known.
    pub(super) fn twitch_helix(&self) -> Option<Helix> {
        if self.chat.settings.read_only {
            return None;
        }
        let a = self.twitch.account.as_ref()?;
        Some(Helix {
            client_id: self.twitch_client_id(),
            access: a.tokens.access.clone(),
            me: a.user_id.clone(),
            broadcaster: a.broadcaster.clone()?,
        })
    }

    /// Helix as the signed-in user on their own channel (the dashboard
    /// panels: stats, activity, stream information), read-only chat or not.
    pub(super) fn twitch_own_helix(&self) -> Option<Helix> {
        let a = self.twitch.account.as_ref()?;
        Some(Helix {
            client_id: self.twitch_client_id(),
            access: a.tokens.access.clone(),
            me: a.user_id.clone(),
            broadcaster: a.user_id.clone(),
        })
    }

    /// The refresh token (for workers that refresh on their own).
    pub(super) fn twitch_tokens(&self) -> Option<Tokens> {
        self.twitch.account.as_ref().map(|a| a.tokens.clone())
    }

    /// Tokens refreshed by a worker: keep and store them.
    pub(super) fn twitch_set_tokens(&mut self, t: Tokens) {
        if let Some(a) = self.twitch.account.as_mut() {
            if a.tokens.access != t.access {
                save_tokens(&t);
                a.tokens = t;
            }
        }
    }

    /// What the dashboard panels can't do with this sign-in (it's from
    /// before they asked for more): the scopes' descriptions.
    pub(super) fn twitch_missing(&self) -> Vec<&'static str> {
        let Some(a) = &self.twitch.account else {
            return Vec::new();
        };
        twitch::DASH_SCOPES
            .iter()
            .filter(|(scope, _)| !a.scopes.iter().any(|s| s == scope))
            .map(|(_, what)| *what)
            .collect()
    }

    /// Whether this sign-in has `scope`.
    pub(super) fn twitch_has(&self, scope: &str) -> bool {
        self.twitch
            .account
            .as_ref()
            .is_some_and(|a| a.scopes.iter().any(|s| s == scope))
    }

    /// Run a chat / moderation action on a worker (refreshing the tokens
    /// once if Twitch says they expired).
    pub(super) fn twitch_action(&mut self, action: ModAction) {
        let Some(helix) = self.twitch_helix() else {
            self.twitch.note = Some((
                "Sign in to Twitch in Settings → Chat first".into(),
                Instant::now(),
            ));
            return;
        };
        let refresh = self
            .twitch
            .account
            .as_ref()
            .map(|a| a.tokens.refresh.clone())
            .unwrap_or_default();
        let tx = self.twitch.tx.clone();
        std::thread::spawn(move || {
            let run = |h: &Helix| -> Result<String, String> {
                match &action {
                    ModAction::Send(text, reply) => {
                        h.send(text, reply.as_deref()).map(|_| String::new())
                    }
                    ModAction::Delete(id) => h.delete_message(id).map(|_| "Message deleted".into()),
                    ModAction::Timeout {
                        user_id,
                        user,
                        seconds,
                    } => h
                        .ban(user_id, Some(*seconds), "")
                        .map(|_| format!("{user} timed out for {}", duration_label(*seconds))),
                    ModAction::Ban { user_id, user } => {
                        h.ban(user_id, None, "").map(|_| format!("{user} banned"))
                    }
                    ModAction::Unban { user_id, user } => {
                        h.unban(user_id).map(|_| format!("{user} unbanned"))
                    }
                    ModAction::Modes(changes) => h
                        .set_chat_settings(changes.clone())
                        .map(|_| "Chat mode changed".into()),
                    ModAction::ClearChat => h.clear_chat().map(|_| "Chat cleared".into()),
                    ModAction::Announce(t) => h.announce(t).map(|_| "Announcement sent".into()),
                    ModAction::BanLogin {
                        login,
                        seconds,
                        reason,
                    } => {
                        let id = h.user_id(login)?;
                        h.ban(&id, *seconds, reason).map(|_| match seconds {
                            Some(s) => format!("{login} timed out for {}", duration_label(*s)),
                            None => format!("{login} banned"),
                        })
                    }
                    ModAction::UnbanLogin(login) => {
                        let id = h.user_id(login)?;
                        h.unban(&id).map(|_| format!("{login} unbanned"))
                    }
                }
            };
            let result = match run(&helix) {
                Err(e) if e.to_lowercase().contains("oauth") || e.contains("401") => {
                    let failed = Tokens {
                        access: helix.access.clone(),
                        refresh: refresh.clone(),
                    };
                    match twitch::refresh_once(&helix.client_id, &failed) {
                        Ok(t) => {
                            let h = Helix {
                                access: t.access.clone(),
                                ..helix.clone()
                            };
                            let _ = tx.send(Done::Tokens(t));
                            run(&h)
                        }
                        Err(_) => Err(e),
                    }
                }
                other => other,
            };
            if matches!(action, ModAction::Modes(_)) {
                if let Ok(v) = helix.chat_settings() {
                    let _ = tx.send(Done::Modes(v));
                }
            }
            let _ = tx.send(Done::Action(result));
        });
    }

    /// Results from the workers, polling the sign-in, and loading the
    /// stored sign-in at startup (once per frame).
    pub(super) fn twitch_tick(&mut self) {
        let cid = self.twitch_client_id();
        if !self.twitch.loaded {
            self.twitch.loaded = true;
            if let (false, Some(t)) = (cid.is_empty(), load_tokens()) {
                self.twitch.flow = Flow::Busy("Checking your Twitch sign-in…");
                let tx = self.twitch.tx.clone();
                let c = cid.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(Done::SignedIn(check(&c, t)));
                });
            }
        }
        while let Ok(done) = self.twitch.rx.try_recv() {
            match done {
                Done::Device(Ok(code)) => {
                    open_url(&code.verification_uri);
                    // Poll until entered, expired or refused.
                    let (tx, c, dc) = (self.twitch.tx.clone(), cid.clone(), code.clone());
                    std::thread::spawn(move || {
                        let end = Instant::now() + Duration::from_secs(dc.expires_in);
                        let result = loop {
                            std::thread::sleep(Duration::from_secs(dc.interval));
                            if Instant::now() > end {
                                break Err("the code expired; sign in again".to_string());
                            }
                            match twitch::poll_device(&c, &dc.device_code) {
                                Poll::Pending => continue,
                                Poll::Done(t) => break check(&c, t),
                                Poll::Failed(e) => break Err(e),
                            }
                        };
                        let _ = tx.send(Done::SignedIn(result));
                    });
                    self.twitch.flow = Flow::Waiting(code);
                }
                Done::Device(Err(e)) | Done::SignedIn(Err(e)) => {
                    self.twitch.flow = Flow::Idle;
                    self.twitch.note = Some((format!("Twitch sign-in: {e}"), Instant::now()));
                }
                Done::SignedIn(Ok((tokens, login, user_id, scopes))) => {
                    save_tokens(&tokens);
                    self.twitch.flow = Flow::Idle;
                    self.twitch.account = Some(Account {
                        login: login.clone(),
                        user_id,
                        tokens,
                        scopes,
                        broadcaster: None,
                    });
                    self.twitch.note =
                        Some((format!("Signed in to Twitch as {login}"), Instant::now()));
                }
                Done::Tokens(t) => self.twitch_set_tokens(t),
                // A lookup for a channel that has changed since: dropped
                // (the current one is looked up instead).
                Done::Broadcaster(channel, _)
                    if self.chat.connected_twitch() != Some(channel.as_str()) =>
                {
                    self.twitch_lookup_pending = false;
                }
                Done::Broadcaster(channel, r) => match r {
                    Ok(id) => {
                        if let Some(a) = self.twitch.account.as_mut() {
                            a.broadcaster = Some(id);
                        }
                        // Current chat modes.
                        if let Some(h) = self.twitch_helix() {
                            let tx = self.twitch.tx.clone();
                            std::thread::spawn(move || {
                                if let Ok(v) = h.chat_settings() {
                                    let _ = tx.send(Done::Modes(v));
                                }
                            });
                        }
                    }
                    Err(e) => {
                        self.twitch.note =
                            Some((format!("Twitch channel \"{channel}\": {e}"), Instant::now()));
                    }
                },
                Done::Modes(v) => {
                    let get = |k: &str| match &v[k] {
                        serde_json::Value::Bool(b) => (if *b { "1" } else { "0" }).to_string(),
                        serde_json::Value::Number(n) => n.to_string(),
                        _ => "0".to_string(),
                    };
                    let m = &mut self.twitch.modes;
                    m.insert("emote-only".into(), get("emote_mode"));
                    m.insert("r9k".into(), get("unique_chat_mode"));
                    m.insert("subs-only".into(), get("subscriber_mode"));
                    m.insert(
                        "slow".into(),
                        if v["slow_mode"].as_bool() == Some(true) {
                            get("slow_mode_wait_time")
                        } else {
                            "0".into()
                        },
                    );
                    m.insert(
                        "followers-only".into(),
                        if v["follower_mode"].as_bool() == Some(true) {
                            get("follower_mode_duration")
                        } else {
                            "-1".into()
                        },
                    );
                }
                Done::Action(Ok(msg)) => {
                    if !msg.is_empty() {
                        self.twitch.note = Some((msg, Instant::now()));
                    }
                }
                Done::Action(Err(e)) => {
                    self.twitch.note = Some((format!("Twitch: {e}"), Instant::now()));
                }
            }
        }
        // Look up the chat's channel id once signed in (and when the
        // channel changes): the connected one, not a name still being typed.
        let channel = self.chat.connected_twitch().unwrap_or_default().to_string();
        let need = self
            .twitch
            .account
            .as_ref()
            .is_some_and(|a| a.broadcaster.is_none())
            && !channel.is_empty()
            && !self.twitch_lookup_pending;
        if need {
            if let Some(a) = &self.twitch.account {
                self.twitch_lookup_pending = true;
                let h = Helix {
                    client_id: cid,
                    access: a.tokens.access.clone(),
                    me: a.user_id.clone(),
                    broadcaster: String::new(),
                };
                let tx = self.twitch.tx.clone();
                std::thread::spawn(move || {
                    let r = h.user_id(&channel);
                    let _ = tx.send(Done::Broadcaster(channel, r));
                });
            }
        }
    }

    /// The Twitch channel changed: its id has to be looked up again.
    pub(super) fn twitch_channel_changed(&mut self) {
        if let Some(a) = self.twitch.account.as_mut() {
            a.broadcaster = None;
        }
        self.twitch_lookup_pending = false;
        self.twitch.modes.clear();
        // A note about the previous channel no longer applies.
        if self
            .twitch
            .note
            .as_ref()
            .is_some_and(|(n, _)| n.starts_with("Twitch channel"))
        {
            self.twitch.note = None;
        }
    }
}

pub(crate) fn duration_label(s: u32) -> String {
    match s {
        s if s % 3600 == 0 => format!("{} h", s / 3600),
        s if s % 60 == 0 => format!("{} min", s / 60),
        s => format!("{s} s"),
    }
}
