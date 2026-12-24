//! Kick account for the Chat panel: sign in through the browser (your own
//! Kick app's Client ID + Secret; see `core::kick`), stay signed in (tokens
//! and the secret in Windows Credential Manager, refreshed when they
//! expire), send messages and moderate (delete, time out, ban, unban).

use crate::ui::widgets::Named;
use super::chat_account::{duration_label, open_url, ModAction};
use super::*;
use crate::core::kick::{self, Api, Tokens};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};

/// Credential Manager entries.
const TOKEN_SECRET: &str = "kick-token";
const CLIENT_SECRET: &str = "kick-client-secret";

pub(crate) enum KickFlow {
    Idle,
    Busy(&'static str),
    /// The browser is open on Kick's sign-in page.
    Browser,
}

pub(crate) struct KickUser {
    pub name: String,
    tokens: Tokens,
    /// The chat's channel (name, broadcaster id), once looked up.
    broadcaster: Option<(String, u64)>,
}

enum Done {
    SignedIn(Result<(Tokens, String), String>),
    Tokens(Tokens),
    Broadcaster(String, Result<u64, String>),
    Action(Result<String, String>),
}

pub(crate) struct KickAccount {
    pub flow: KickFlow,
    pub account: Option<KickUser>,
    pub note: Option<(String, Instant)>,
    /// Client Secret being typed in Settings (stored on sign-in).
    pub secret_draft: String,
    lookup: Option<String>,
    cancel: Arc<AtomicBool>,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    loaded: bool,
}

impl Default for KickAccount {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self {
            flow: KickFlow::Idle,
            account: None,
            note: None,
            secret_draft: String::new(),
            lookup: None,
            cancel: Arc::new(AtomicBool::new(false)),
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

/// Is a Client Secret stored?
pub(crate) fn has_client_secret() -> bool {
    crate::core::secrets::load_named(CLIENT_SECRET).is_some_and(|s| !s.is_empty())
}

/// Who the tokens belong to, refreshing them once if they expired.
fn check(cid: &str, secret: &str, t: Tokens) -> Result<(Tokens, String), String> {
    let api = Api {
        access: t.access.clone(),
        broadcaster: 0,
    };
    match api.me() {
        Ok((_, name)) => Ok((t, name)),
        Err(e) if e.contains("401") => {
            let fresh = kick::refresh(cid, secret, &t.refresh)?;
            let (_, name) = Api {
                access: fresh.access.clone(),
                broadcaster: 0,
            }
            .me()?;
            Ok((fresh, name))
        }
        Err(e) => Err(e),
    }
}

impl ObsNextApp {
    fn kick_client_id(&self) -> String {
        self.chat.settings.kick_client_id.trim().to_string()
    }

    fn kick_note(&mut self, msg: impl Into<String>) {
        self.kick.note = Some((msg.into(), Instant::now()));
    }

    /// Open Kick's sign-in page; its answer comes back to OBS Next.
    pub(super) fn kick_sign_in(&mut self) {
        let cid = self.kick_client_id();
        let draft = self.kick.secret_draft.trim().to_string();
        if !draft.is_empty() {
            if let Err(e) = crate::core::secrets::store_named(CLIENT_SECRET, &draft) {
                self.kick_note(format!("Couldn't keep the Client Secret: {e}"));
                return;
            }
            self.kick.secret_draft.clear();
        }
        let secret = crate::core::secrets::load_named(CLIENT_SECRET).unwrap_or_default();
        if cid.is_empty() || secret.is_empty() {
            self.kick_note("Enter your Kick app's Client ID and Client Secret first");
            return;
        }
        let (verifier, challenge, state) = match kick::pkce() {
            Ok(p) => p,
            Err(e) => return self.kick_note(e),
        };
        self.kick.cancel.store(true, Ordering::SeqCst);
        let cancel = Arc::new(AtomicBool::new(false));
        self.kick.cancel = cancel.clone();
        self.kick.flow = KickFlow::Browser;
        let url = kick::authorize_url(&cid, &challenge, &state);
        let tx = self.kick.tx.clone();
        std::thread::spawn(move || {
            let r = kick::wait_for_code(&state, &cancel)
                .and_then(|code| kick::exchange(&cid, &secret, &code, &verifier))
                .and_then(|t| {
                    let (_, name) = Api {
                        access: t.access.clone(),
                        broadcaster: 0,
                    }
                    .me()?;
                    Ok((t, name))
                });
            if !cancel.load(Ordering::SeqCst) {
                let _ = tx.send(Done::SignedIn(r));
            }
        });
        // After the listener is up (its thread binds right away).
        std::thread::sleep(std::time::Duration::from_millis(50));
        open_url(&url);
    }

    pub(super) fn kick_cancel(&mut self) {
        self.kick.cancel.store(true, Ordering::SeqCst);
        self.kick.flow = KickFlow::Idle;
    }

    pub(super) fn kick_sign_out(&mut self) {
        self.kick_cancel();
        if let Some(a) = self.kick.account.take() {
            std::thread::spawn(move || kick::revoke(&a.tokens.access));
        }
        crate::core::secrets::delete_named(TOKEN_SECRET);
    }

    /// Forget the stored Client Secret (and sign out).
    pub(super) fn kick_forget_secret(&mut self) {
        self.kick_sign_out();
        crate::core::secrets::delete_named(CLIENT_SECRET);
    }

    /// Signed in, not read-only, and the chat's channel id known.
    pub(super) fn kick_api(&self) -> Option<Api> {
        if self.chat.settings.read_only {
            return None;
        }
        let a = self.kick.account.as_ref()?;
        let (slug, id) = a.broadcaster.as_ref()?;
        (Some(slug.as_str()) == self.chat.connected_kick()).then(|| Api {
            access: a.tokens.access.clone(),
            broadcaster: *id,
        })
    }

    /// Run a chat / moderation action on Kick (refreshing the tokens once
    /// if they expired).
    pub(super) fn kick_action(&mut self, action: ModAction) {
        let Some(api) = self.kick_api() else {
            return self.kick_note("Sign in to Kick in Settings → Chat first");
        };
        let cid = self.kick_client_id();
        let secret = crate::core::secrets::load_named(CLIENT_SECRET).unwrap_or_default();
        let refresh = self
            .kick
            .account
            .as_ref()
            .map(|a| a.tokens.refresh.clone())
            .unwrap_or_default();
        let tx = self.kick.tx.clone();
        std::thread::spawn(move || {
            let id = |s: &str| {
                s.trim()
                    .parse::<u64>()
                    .map_err(|_| "unknown user".to_string())
            };
            let run = |k: &Api| -> Result<String, String> {
                match &action {
                    ModAction::Send(text, reply) => {
                        k.send(text, reply.as_deref()).map(|_| String::new())
                    }
                    ModAction::Delete(m) => k.delete_message(m).map(|_| "Message deleted".into()),
                    ModAction::Timeout {
                        user_id,
                        user,
                        seconds,
                    } => {
                        let minutes = seconds.div_ceil(60).clamp(1, 10080);
                        k.ban(id(user_id)?, Some(minutes)).map(|_| {
                            format!("{user} timed out for {}", duration_label(minutes * 60))
                        })
                    }
                    ModAction::Ban { user_id, user } => {
                        k.ban(id(user_id)?, None).map(|_| format!("{user} banned"))
                    }
                    ModAction::Unban { user_id, user } => {
                        k.unban(id(user_id)?).map(|_| format!("{user} unbanned"))
                    }
                    _ => Err("not available on Kick".into()),
                }
            };
            let result = match run(&api) {
                Err(e) if e.contains("401") => match kick::refresh(&cid, &secret, &refresh) {
                    Ok(t) => {
                        let k = Api {
                            access: t.access.clone(),
                            ..api.clone()
                        };
                        let _ = tx.send(Done::Tokens(t));
                        run(&k)
                    }
                    Err(_) => Err("Kick sign-in expired: sign in again".into()),
                },
                other => other,
            };
            let _ = tx.send(Done::Action(result));
        });
    }

    /// Worker results, the stored sign-in at startup, and the chat channel's
    /// id (once per frame).
    pub(super) fn kick_tick(&mut self) {
        if !self.kick.loaded {
            self.kick.loaded = true;
            let cid = self.kick_client_id();
            let secret = crate::core::secrets::load_named(CLIENT_SECRET).unwrap_or_default();
            if let (Some(t), false, false) = (load_tokens(), cid.is_empty(), secret.is_empty()) {
                self.kick.flow = KickFlow::Busy("Checking the Kick sign-in…");
                let tx = self.kick.tx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(Done::SignedIn(check(&cid, &secret, t)));
                });
            }
        }
        while let Ok(done) = self.kick.rx.try_recv() {
            match done {
                Done::SignedIn(Ok((tokens, name))) => {
                    save_tokens(&tokens);
                    self.kick.flow = KickFlow::Idle;
                    self.kick_note(format!("Signed in to Kick as {name}"));
                    self.kick.account = Some(KickUser {
                        name,
                        tokens,
                        broadcaster: None,
                    });
                    self.kick.lookup = None;
                }
                Done::SignedIn(Err(e)) => {
                    self.kick.flow = KickFlow::Idle;
                    if e != "cancelled" {
                        self.kick_note(format!("Kick sign-in: {e}"));
                    }
                }
                Done::Tokens(t) => {
                    save_tokens(&t);
                    if let Some(a) = self.kick.account.as_mut() {
                        a.tokens = t;
                    }
                }
                Done::Broadcaster(slug, r) => {
                    self.kick.lookup = None;
                    match r {
                        Ok(id) => {
                            if let Some(a) = self.kick.account.as_mut() {
                                a.broadcaster = Some((slug, id));
                            }
                        }
                        Err(e) => self.kick_note(format!("Kick channel \"{slug}\": {e}")),
                    }
                }
                Done::Action(Ok(msg)) if !msg.is_empty() => self.kick_note(msg),
                Done::Action(Ok(_)) => {}
                Done::Action(Err(e)) => self.kick_note(format!("Kick: {e}")),
            }
        }
        // The connected channel's id (again when the channel changes).
        let Some(slug) = self.chat.connected_kick().map(String::from) else {
            return;
        };
        let Some(a) = &self.kick.account else { return };
        let known = a.broadcaster.as_ref().is_some_and(|(s, _)| *s == slug);
        if known || self.kick.lookup.is_some() {
            return;
        }
        // A failed lookup isn't retried for the same name.
        if self
            .kick
            .note
            .as_ref()
            .is_some_and(|(n, _)| n.starts_with(&format!("Kick channel \"{slug}\"")))
        {
            return;
        }
        self.kick.lookup = Some(slug.clone());
        let api = Api {
            access: a.tokens.access.clone(),
            broadcaster: 0,
        };
        let tx = self.kick.tx.clone();
        std::thread::spawn(move || {
            let r = api.channel_id(&slug);
            let _ = tx.send(Done::Broadcaster(slug, r));
        });
    }
}

impl ObsNextApp {
    /// Settings → Chat → "Kick account". Returns whether settings changed.
    pub(super) fn kick_settings_card(&mut self, ui: &mut egui::Ui) -> bool {
        use crate::ui::theme::*;
        use egui::{vec2, RichText};
        let mut changed = false;
        enum Do {
            SignIn,
            Cancel,
            SignOut,
            Forget,
            Help,
        }
        let mut action = None;
        let signed = self.kick.account.as_ref().map(|a| a.name.clone());
        let busy = match self.kick.flow {
            KickFlow::Idle => None,
            KickFlow::Busy(m) => Some(m.to_string()),
            KickFlow::Browser => {
                Some("Finish signing in in your browser (Kick's page opened there)…".to_string())
            }
        };
        let has_secret = has_client_secret();
        let note = self
            .kick
            .note
            .as_ref()
            .filter(|(_, t)| t.elapsed() < std::time::Duration::from_secs(15))
            .map(|(n, _)| n.clone());
        let s = &mut self.chat.settings;
        let draft = &mut self.kick.secret_draft;
        super::settings::settings_card(ui, "Kick account (optional)", |ui| {
            ui.label(
                RichText::new(
                    "Sign in to type in Kick chat and moderate from the panel: reply, delete messages, \
                     time out and ban / unban (as the streamer or a moderator). Needs a free Kick app of \
                     your own; sign-in happens on kick.com in your browser, and the sign-in and secret are \
                     kept in Windows Credential Manager. \"Read-only\" above applies to Kick too.",
                )
                .color(TEXT_DIM),
            );
            ui.add_space(8.0);
            egui::Grid::new("kick_account")
                .num_columns(2)
                .spacing(vec2(14.0, 8.0))
                .show(ui, |ui| {
                    ui.label(RichText::new("Client ID").color(TEXT_DIM));
                    changed |= ui
                        .add_sized(
                            [300.0, 26.0],
                            egui::TextEdit::singleline(&mut s.kick_client_id)
                                .hint_text("From kick.com → Settings → Developer"),
                        ).named("Kick client ID")
                        .lost_focus();
                    ui.end_row();
                    ui.label(RichText::new("Client Secret").color(TEXT_DIM));
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [300.0, 26.0],
                            egui::TextEdit::singleline(draft).password(true).hint_text(
                                if has_secret {
                                    "Saved (type a new one to replace it)"
                                } else {
                                    "Kept in Credential Manager, not in settings"
                                },
                            ),
                        ).named("Kick client secret");
                        if has_secret && ui.small_button("Forget").clicked() {
                            action = Some(Do::Forget);
                        }
                    });
                    ui.end_row();
                    ui.label(RichText::new("Redirect URL").color(TEXT_DIM));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(kick::REDIRECT).font(font(12.5)).color(TEXT));
                        if ui.small_button("Copy").clicked() {
                            ui.ctx().copy_text(kick::REDIRECT.to_string());
                        }
                    });
                    ui.end_row();
                    ui.label(RichText::new("Account").color(TEXT_DIM));
                    ui.horizontal(|ui| match (&signed, &busy) {
                        (Some(name), _) => {
                            ui.label(RichText::new(format!("Signed in as {name}")).color(TEXT));
                            if ui.button("Sign out").clicked() {
                                action = Some(Do::SignOut);
                            }
                        }
                        (None, Some(_)) => {
                            if ui.button("Cancel").clicked() {
                                action = Some(Do::Cancel);
                            }
                        }
                        (None, None) => {
                            if ui.button("Sign in with Kick").clicked() {
                                action = Some(Do::SignIn);
                            }
                        }
                    });
                    ui.end_row();
                });
            if let Some(b) = &busy {
                ui.add_space(4.0);
                ui.label(RichText::new(b).color(TEXT_DIM));
            }
            if ui.link("New to this? Step-by-step guide in Help").clicked() {
                action = Some(Do::Help);
            }
            if let Some(n) = &note {
                ui.label(RichText::new(n).font(font(12.0)).color(WARN));
            }
        });
        match action {
            Some(Do::SignIn) => {
                self.save_settings_quietly();
                self.kick_sign_in();
            }
            Some(Do::Cancel) => self.kick_cancel(),
            Some(Do::SignOut) => self.kick_sign_out(),
            Some(Do::Forget) => self.kick_forget_secret(),
            Some(Do::Help) => self.set_view(View::Help),
            None => {}
        }
        changed
    }
}
