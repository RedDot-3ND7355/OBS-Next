//! Chat panel (Twitch and Kick, read-only) and Settings → Chat: channels
//! and the look (font size, colours, names, badges, time, bubbles…), with
//! a preview. The default is clean, dark and simple.

use crate::ui::widgets::Named;
use super::settings::settings_card;
use super::*;
use crate::core::chat::{self, ChatClient, ChatEvent, ChatMessage, Platform};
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
}

impl Default for ChatStyle {
    /// Clean, dark and simple.
    fn default() -> Self {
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
}

impl Default for ChatState {
    fn default() -> Self {
        let (tx, rx) = chat::events();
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

fn badge(b: &str) -> Option<(&'static str, Color32)> {
    Some(match b {
        "broadcaster" => ("HOST", Color32::from_rgb(220, 38, 38)),
        "moderator" => ("MOD", Color32::from_rgb(22, 163, 74)),
        "vip" => ("VIP", Color32::from_rgb(219, 39, 119)),
        "subscriber" | "founder" | "sub_gifter" => ("SUB", Color32::from_rgb(124, 58, 237)),
        "og" => ("OG", Color32::from_rgb(234, 88, 12)),
        "member" => ("MEMBER", Color32::from_rgb(15, 157, 88)),
        _ => return None,
    })
}

/// Where an emote image goes in a laid-out message: its character index
/// (a space sized like the image), the texture and the image size.
type EmotePlace = (usize, egui::TextureId, [f32; 2]);

/// One message laid out with `style` (wrapping at `width`). Emotes that
/// `emote` sizes (width, height, texture: loaded ones) become room for
/// their image; `space_w` is a space's width at that height.
fn layout(
    m: &ChatMessage,
    style: &ChatStyle,
    width: f32,
    emote: &mut dyn FnMut(&chat::Emote) -> Option<(f32, f32, egui::TextureId)>,
    space_w: f32,
) -> (LayoutJob, Vec<EmotePlace>) {
    let family = match style.font {
        ChatFont::Regular => FontFamily::Proportional,
        ChatFont::Monospace => FontFamily::Monospace,
    };
    let size = style.size.clamp(8.0, 48.0);
    let base = TextFormat {
        font_id: FontId::new(size, family.clone()),
        color: rgb(style.text),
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
    if style.platform {
        match m.platform {
            Platform::Twitch => pill(&mut job, "T", Color32::from_rgb(145, 70, 255)),
            Platform::Kick => pill(&mut job, "K", Color32::from_rgb(34, 160, 60)),
            Platform::YouTube => pill(&mut job, "Y", Color32::from_rgb(220, 30, 30)),
        }
    }
    if style.badges {
        for b in &m.badges {
            if let Some((text, color)) = badge(b) {
                pill(&mut job, text, color);
            }
        }
    }
    let name_color = match style.names {
        NameColors::Viewer => m
            .color
            .map(|c| readable(rgb(c)))
            .unwrap_or(rgb(style.name_color)),
        NameColors::Single => rgb(style.name_color),
    };
    let name_font = if style.bold_names {
        // The UI's semibold family, when the font setup has one.
        FontId::new(size, FontFamily::Name("semibold".into()))
    } else {
        base.font_id.clone()
    };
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
                name_font
            } else {
                base.font_id.clone()
            },
            color: name_color,
            ..base.clone()
        },
    );
    let text_color = if m.event {
        rgb(style.highlight)
    } else {
        rgb(style.text)
    };
    let text_fmt = TextFormat {
        color: text_color,
        ..base
    };
    // The text, with room for each loaded emote's image.
    let (lead, body, shift) = if m.event {
        let t = m.text.trim_start();
        (" ", t, m.text.len() - t.len())
    } else {
        (": ", m.text.as_str(), 0)
    };
    job.append(lead, 0.0, text_fmt.clone());
    let mut places = Vec::new();
    let mut at = 0;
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
        let Some((w, h, tex)) = emote(e) else {
            continue; // not loaded (yet): its name stays
        };
        if start > at {
            job.append(&body[at..start], 0.0, text_fmt.clone());
        }
        places.push((job.text.chars().count(), tex, [w, h]));
        job.append(
            " ",
            0.0,
            TextFormat {
                font_id: FontId::new(h, family.clone()),
                color: Color32::TRANSPARENT,
                extra_letter_spacing: (w - space_w).max(0.0),
                ..text_fmt.clone()
            },
        );
        at = end;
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

/// Messages for the preview.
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
            id: String::new(),
            user_id: String::new(),
            deleted: false,
            emotes: Vec::new(),
        }
    };
    vec![
        m(
            Platform::Twitch,
            "Streamer",
            Some([255, 69, 0]),
            "welcome in everyone!",
            &["broadcaster"],
            false,
        ),
        m(
            Platform::Twitch,
            "ModMan",
            Some([0, 200, 120]),
            "remember to be nice in chat :)",
            &["moderator", "subscriber"],
            false,
        ),
        m(
            Platform::Kick,
            "kickviewer",
            Some([80, 140, 255]),
            "that clutch was insane",
            &[],
            false,
        ),
        m(
            Platform::Twitch,
            "darkname",
            Some([40, 20, 90]),
            "dark names get lightened to stay readable",
            &["vip"],
            false,
        ),
        m(
            Platform::Twitch,
            "NewSub",
            None,
            "subscribed at Tier 1. They've subscribed for 3 months!",
            &["subscriber"],
            true,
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
        c.fresh.clear();
        let mut modes = Vec::new();
        while let Ok(ev) = c.rx.try_recv() {
            match ev {
                ChatEvent::Status(p, s) => {
                    c.status.retain(|(q, _)| *q != p);
                    c.status.push((p, s));
                }
                ChatEvent::Message(m) => {
                    c.fresh.push(m.clone());
                    c.messages.push_back(m);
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
        }
        let c = &mut self.chat;
        let max = c.settings.style.max_messages.clamp(20, 5000);
        while c.messages.len() > max {
            c.messages.pop_front();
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
        let mut reply: Option<Option<(String, String, Platform)>> = None;

        // ---- Moderation bar (signed in to Twitch) ----
        if can_mod {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.add_space(8.0);
                let on = |k: &str, off: &str| {
                    self.twitch
                        .modes
                        .get(k)
                        .is_some_and(|v| v != off && !v.is_empty())
                };
                let toggles = [
                    ("Slow", on("slow", "0"), "slow_mode", serde_json::json!({ "slow_mode": !on("slow", "0"), "slow_mode_wait_time": 30 }), "Slow mode (30 s between messages)"),
                    ("Followers", on("followers-only", "-1"), "follower_mode", serde_json::json!({ "follower_mode": !on("followers-only", "-1"), "follower_mode_duration": 10 }), "Followers-only (followed for 10 min)"),
                    ("Subs", on("subs-only", "0"), "subscriber_mode", serde_json::json!({ "subscriber_mode": !on("subs-only", "0") }), "Subscribers-only"),
                    ("Emotes", on("emote-only", "0"), "emote_mode", serde_json::json!({ "emote_mode": !on("emote-only", "0") }), "Emote-only"),
                ];
                for (label, active, _, change, tip) in toggles {
                    if ui
                        .selectable_label(active, RichText::new(label).font(font(12.0)))
                        .on_hover_text(tip)
                        .clicked()
                    {
                        actions.push((Platform::Twitch, ModAction::Modes(change)));
                    }
                }
                if ui
                    .button(RichText::new("Clear").font(font(12.0)))
                    .on_hover_text("Clear the chat for everyone (double-click)")
                    .double_clicked()
                {
                    actions.push((Platform::Twitch, ModAction::ClearChat));
                }
            });
        }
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

        // ---- Messages ----
        let input_h = if can_type { 64.0 } else { 0.0 };
        let list_h = (ui.available_height() - input_h).max(40.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height(list_h)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.add_space(6.0);
                for s in &status {
                    ui.horizontal(|ui| {
                        ui.add_space(8.0);
                        ui.label(RichText::new(s).font(font(11.0)).color(MUTED));
                    });
                }
                let width = ui.available_width() - 20.0;
                self.chat.emotes.poll(ui.ctx());
                for m in &self.chat.messages {
                    let resp = message_row(ui, m, &style, width, Some(&mut self.chat.emotes));
                    resp.context_menu(|ui| {
                        ui.label(RichText::new(&m.user).font(font_sb(13.0)));
                        ui.separator();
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

        // ---- Typing (signed in to Twitch and / or Kick) ----
        // Where it goes: the only signed-in one, else the picked one.
        let target = match (tw, kk) {
            (true, false) => Platform::Twitch,
            (false, true) => Platform::Kick,
            _ => self.chat.send_to,
        };
        if can_type {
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
                if let Some((_, user, _)) = &self.chat.reply {
                    ui.label(
                        RichText::new(format!("Replying to {user}"))
                            .font(font(11.5))
                            .color(TEXT_DIM),
                    );
                    if ui.small_button("Cancel").clicked() {
                        reply = Some(None);
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                // Room for Send and Announce beside it.
                let w = (ui.available_width() - 190.0).max(80.0);
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.chat.input)
                        .hint_text(format!("Send a message to {} chat", target.label()))
                        .desired_width(w),
                ).named("Chat message");
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let text = self.chat.input.trim().to_string();
                if (ui.button("Send").clicked() || enter) && !text.is_empty() {
                    // A reply goes where its message came from.
                    let (to, p) = match self.chat.reply.take() {
                        Some((id, _, p)) if may(p) => (Some(id), p),
                        _ => (None, target),
                    };
                    actions.push((p, ModAction::Send(text.clone(), to)));
                    self.chat.input.clear();
                    edit.request_focus();
                }
                if target == Platform::Twitch
                    && ui
                        .button("Announce")
                        .on_hover_text("Send it as a highlighted announcement")
                        .clicked()
                    && !text.is_empty()
                {
                    actions.push((Platform::Twitch, ModAction::Announce(text)));
                    self.chat.input.clear();
                }
            });
        }
        if let Some(r) = reply {
            self.chat.reply = r;
        }
        for (p, a) in actions {
            match p {
                Platform::Kick => self.kick_action(a),
                _ => self.twitch_action(a),
            }
        }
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
                         and announcements (as the streamer or one of their moderators). Your password \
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
                        changed |= ui.checkbox(&mut st.emotes, "Emotes").changed();
                        changed |= ui.checkbox(&mut st.platform, "Platform").changed();
                        changed |= ui.checkbox(&mut st.time, "Time").changed();
                    });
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
            if ui.button("Back to the default look").clicked() {
                *st = ChatStyle::default();
                changed = true;
            }
        });
        ui.add_space(14.0);
        let style = s.style.clone();
        settings_card(ui, "Preview", |ui| {
            let width = ui.available_width();
            egui::Frame::new()
                .fill(rgba(style.background))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(width - 16.0);
                    for m in samples() {
                        message_row(ui, &m, &style, width - 36.0, None);
                    }
                });
        });
        if changed {
            self.save_settings_quietly();
        }
    }
}

fn message_row(
    ui: &mut Ui,
    m: &ChatMessage,
    style: &ChatStyle,
    width: f32,
    mut emotes: Option<&mut super::emotes::EmoteCache>,
) -> egui::Response {
    let family = match style.font {
        ChatFont::Regular => FontFamily::Proportional,
        ChatFont::Monospace => FontFamily::Monospace,
    };
    // Emotes a bit taller than the text, as on Twitch.
    let eh = (style.size.clamp(8.0, 48.0) * 1.6).round();
    let space_w = ui.fonts(|f| f.glyph_width(&FontId::new(eh, family), ' '));
    let mut emote = |e: &chat::Emote| -> Option<(f32, f32, egui::TextureId)> {
        if !style.emotes {
            return None;
        }
        let (tex, [tw, th]) = emotes.as_deref_mut()?.get(&e.url)?;
        Some(((eh * tw / th.max(1.0)).clamp(4.0, eh * 4.0), eh, tex))
    };
    let (mut job, places) = layout(
        m,
        style,
        width - if style.bubbles { 16.0 } else { 0.0 },
        &mut emote,
        space_w,
    );
    if m.deleted {
        for sec in &mut job.sections {
            sec.format.strikethrough = egui::Stroke::new(1.0, rgb(style.text).linear_multiply(0.6));
            sec.format.color = sec.format.color.linear_multiply(0.45);
        }
    }
    let galley = ui.fonts(|f| f.layout_job(job));
    let tint = if m.deleted {
        Color32::from_white_alpha(90)
    } else {
        Color32::WHITE
    };
    // The text, then each emote over the room left for it.
    let paint = |ui: &mut Ui| -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(galley.size(), egui::Sense::click());
        let p = ui.painter();
        p.galley(rect.min, galley.clone(), rgb(style.text));
        for &(index, tex, [w, h]) in &places {
            let at = galley.pos_from_ccursor(egui::text::CCursor::new(index));
            let r = egui::Rect::from_min_size(
                egui::pos2(rect.min.x + at.min.x, rect.min.y + at.center().y - h / 2.0),
                vec2(w, h),
            );
            p.image(
                tex,
                r,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                tint,
            );
        }
        resp
    };
    let resp = ui
        .horizontal(|ui| {
            ui.add_space(8.0);
            if style.bubbles {
                egui::Frame::new()
                    .fill(rgba(style.bubble))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::symmetric(8, 5))
                    .show(ui, paint)
                    .inner
            } else {
                paint(ui)
            }
        })
        .inner;
    ui.add_space(style.gap.clamp(0.0, 24.0));
    resp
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
            start: s,
            end: e,
            name: text[s..e].to_string(),
            url: url.into(),
        };
        let m = ChatMessage {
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
        let mut sizes = |e: &chat::Emote| {
            (e.url == "loaded").then_some((28.0, 22.0, egui::TextureId::Managed(1)))
        };
        let (job, places) = layout(&m, &style, 400.0, &mut sizes, 5.0);
        assert_eq!(job.text, "a: hi   and LUL!");
        assert_eq!(places.len(), 1);
        let (index, _, size) = places[0];
        assert_eq!(job.text.chars().nth(index), Some(' '));
        assert_eq!(index, "a: hi ".chars().count());
        assert_eq!(size, [28.0, 22.0]);
    }
}
