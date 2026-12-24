//! Chat user cards: a chatter's name → their account's age, when they
//! followed the channel (Twitch), their messages this session, and the
//! moderation buttons, in one small window.

use super::chat_account::ModAction;
use super::*;
use crate::core::chat::Platform;
use crate::ui::theme::{font, font_sb, MUTED, REC, TEXT, TEXT_DIM};
use egui::{Color32, RichText};

/// What Twitch says about a chatter (loaded when their card opens).
#[derive(Clone, Debug)]
pub(crate) struct CardInfo {
    pub login: String,
    /// "2019-03-14T18:02:11Z".
    pub created: String,
    pub bio: String,
    /// "partner", "affiliate" or empty.
    pub kind: String,
    /// When they followed the channel (None: not following); Err: couldn't
    /// tell (the scope, or not a moderator there).
    pub follow: Result<Option<String>, String>,
}

pub(crate) struct Card {
    pub platform: Platform,
    pub user_id: String,
    pub user: String,
    pub color: Option<[u8; 3]>,
    pub badges: Vec<String>,
    /// Twitch only (None while loading).
    pub info: Option<Result<CardInfo, String>>,
}

/// "3 years", "5 months", "12 days", "today".
pub(super) fn age_text(secs: u64) -> String {
    let days = secs / 86400;
    let plural = |n: u64, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
    if days >= 365 {
        plural(days / 365, "year")
    } else if days >= 30 {
        plural(days / 30, "month")
    } else if days >= 1 {
        plural(days, "day")
    } else {
        "today".into()
    }
}

/// "2019-03-14T18:02:11Z" → "2019-03-14 (5 years ago)".
fn date_and_age(at: &str) -> String {
    let date = at.get(..10).unwrap_or(at);
    match super::twitch_panels::unix_of(at) {
        Some(t) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let age = age_text(now.saturating_sub(t));
            if age == "today" {
                format!("{date} (today)")
            } else {
                format!("{date} ({age} ago)")
            }
        }
        None => date.to_string(),
    }
}

/// "subscriber/12" → "Subscriber (12 months)", "moderator/1" → "Moderator".
pub(super) fn badge_text(b: &str) -> String {
    let (name, n) = b.split_once('/').unwrap_or((b, ""));
    let mut name = name.replace(['-', '_'], " ");
    if let Some(f) = name.get_mut(..1) {
        f.make_ascii_uppercase();
    }
    if name == "Vip" {
        name = "VIP".into();
    }
    match (name.as_str(), n.parse::<u32>()) {
        ("Subscriber" | "Founder", Ok(m)) if m > 1 => format!("{name} ({m} months)"),
        ("Bits", Ok(m)) => format!("Bits ({m})"),
        _ => name,
    }
}

/// A message's local "HH:MM".
fn clock(at: std::time::SystemTime) -> String {
    let ago = at.elapsed().map(|d| d.as_secs()).unwrap_or(0);
    let (h, m) = super::automation::local_time();
    let now_min = h as i64 * 60 + m as i64;
    let then = (now_min - (ago / 60) as i64).rem_euclid(24 * 60);
    format!("{:02}:{:02}", then / 60, then % 60)
}

impl ObsNextApp {
    /// Open a chatter's card (from their message).
    pub(super) fn open_chat_card(&mut self, m: &crate::core::chat::ChatMessage) {
        if m.user_id.is_empty() && m.platform == Platform::Twitch {
            return;
        }
        self.chat.card = Some(Card {
            platform: m.platform,
            user_id: m.user_id.clone(),
            user: m.user.clone(),
            color: m.color,
            badges: m.badges.clone(),
            info: None,
        });
        if m.platform == Platform::Twitch {
            let room = self.chat.room_id.clone();
            if !self.dash_card_fetch(m.user_id.clone(), room) {
                if let Some(c) = &mut self.chat.card {
                    c.info = Some(Err("Sign in to Twitch to see more".into()));
                }
            }
        }
    }

    /// The open card's window. `may_mod`: signed in where the chatter is.
    pub(super) fn chat_card_window(
        &mut self,
        ctx: &egui::Context,
        may_mod: impl Fn(Platform) -> bool,
        actions: &mut Vec<(Platform, ModAction)>,
    ) {
        let Some(card) = &self.chat.card else { return };
        let mut open = true;
        let mut close = false;
        let mut shout = None;
        let can_shout = card.platform == Platform::Twitch
            && self.twitch_has("moderator:manage:shoutouts")
            && !card.user_id.is_empty();
        let follow_scope = self.twitch_has("moderator:read:followers");
        let theirs: Vec<&crate::core::chat::ChatMessage> = self
            .chat
            .messages
            .iter()
            .filter(|m| {
                m.platform == card.platform
                    && if card.user_id.is_empty() {
                        m.user == card.user
                    } else {
                        m.user_id == card.user_id
                    }
            })
            .collect();
        let name_color = card
            .color
            .map(|[r, g, b]| Color32::from_rgb(r, g, b))
            .unwrap_or(TEXT);
        egui::Window::new(format!("{} - User card", card.user))
            .id(egui::Id::new("chat-user-card"))
            .collapsible(false)
            .resizable(false)
            .default_width(320.0)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_width(320.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&card.user).font(font_sb(16.0)).color(name_color));
                    let platform = match card.platform {
                        Platform::Twitch => "Twitch",
                        Platform::Kick => "Kick",
                        Platform::YouTube => "YouTube",
                    };
                    ui.label(RichText::new(platform).color(MUTED));
                });
                if !card.badges.is_empty() {
                    let b: Vec<String> = card.badges.iter().map(|b| badge_text(b)).collect();
                    ui.label(RichText::new(b.join(" · ")).color(TEXT_DIM));
                }
                ui.add_space(4.0);
                match &card.info {
                    None if card.platform == Platform::Twitch => {
                        ui.label(RichText::new("Loading…").color(MUTED));
                    }
                    None => {}
                    Some(Err(e)) => {
                        ui.label(RichText::new(e).color(MUTED));
                    }
                    Some(Ok(i)) => {
                        egui::Grid::new("card-grid")
                            .num_columns(2)
                            .spacing([12.0, 4.0])
                            .show(ui, |ui| {
                                ui.label(RichText::new("Account created").color(MUTED));
                                ui.label(date_and_age(&i.created));
                                ui.end_row();
                                ui.label(RichText::new("Following").color(MUTED));
                                match &i.follow {
                                    Ok(Some(at)) => ui.label(format!("since {}", date_and_age(at))),
                                    Ok(None) => ui.label("Not following"),
                                    Err(_) if !follow_scope => ui.label(
                                        RichText::new("Sign in again to see this").color(MUTED),
                                    ),
                                    Err(_) => ui.label(
                                        RichText::new("Only shown on your own channel")
                                            .color(MUTED),
                                    ),
                                };
                                ui.end_row();
                                if !i.kind.is_empty() {
                                    ui.label(RichText::new("Channel").color(MUTED));
                                    let mut k = i.kind.clone();
                                    if let Some(f) = k.get_mut(..1) {
                                        f.make_ascii_uppercase();
                                    }
                                    ui.label(k);
                                    ui.end_row();
                                }
                            });
                        if !i.bio.is_empty() {
                            ui.add_space(4.0);
                            ui.label(RichText::new(&i.bio).color(TEXT_DIM).italics());
                        }
                    }
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!(
                        "{} message{} this session",
                        theirs.len(),
                        if theirs.len() == 1 { "" } else { "s" }
                    ))
                    .font(font_sb(12.0))
                    .color(TEXT),
                );
                if !theirs.is_empty() {
                    egui::ScrollArea::vertical()
                        .max_height(160.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for m in theirs.iter().rev().take(50).rev() {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(clock(m.at)).color(MUTED).font(font(11.0)));
                                    let t = RichText::new(m.text.trim());
                                    ui.label(if m.deleted { t.strikethrough().color(MUTED) } else { t });
                                });
                            }
                        });
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Copy name").clicked() {
                        ui.ctx().copy_text(card.user.clone());
                    }
                    let page = match (card.platform, &card.info) {
                        (Platform::Twitch, Some(Ok(i))) if !i.login.is_empty() => {
                            Some(format!("https://www.twitch.tv/{}", i.login))
                        }
                        (Platform::Kick, _) => Some(format!("https://kick.com/{}", card.user)),
                        _ => None,
                    };
                    if let Some(url) = page {
                        if ui.button("Open channel").clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        }
                    }
                    if can_shout && ui.button("Shout out").clicked() {
                        shout = Some((card.user_id.clone(), card.user.clone()));
                    }
                });
                if may_mod(card.platform) && !card.user_id.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        let (id, user) = (card.user_id.clone(), card.user.clone());
                        if ui.button("Time out 10 min").clicked() {
                            actions.push((
                                card.platform,
                                ModAction::Timeout { user_id: id.clone(), user: user.clone(), seconds: 600 },
                            ));
                        }
                        if ui.button(RichText::new("Ban").color(REC)).clicked() {
                            actions.push((
                                card.platform,
                                ModAction::Ban { user_id: id.clone(), user: user.clone() },
                            ));
                            close = true;
                        }
                        if ui.button("Unban / end time-out").clicked() {
                            actions.push((card.platform, ModAction::Unban { user_id: id, user }));
                        }
                    });
                }
            });
        if let Some((id, user)) = shout {
            self.dash_shoutout(id, user);
        }
        if !open || close {
            self.chat.card = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages() {
        assert_eq!(age_text(5), "today");
        assert_eq!(age_text(86400), "1 day");
        assert_eq!(age_text(86400 * 45), "1 month");
        assert_eq!(age_text(86400 * 800), "2 years");
        assert_eq!(badge_text("subscriber/12"), "Subscriber (12 months)");
        assert_eq!(badge_text("moderator/1"), "Moderator");
        assert_eq!(badge_text("sub-gifter/5"), "Sub gifter");
        assert_eq!(badge_text("vip/1"), "VIP");
    }
}
