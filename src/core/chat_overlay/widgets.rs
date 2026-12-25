//! Alerts box, goal bar and events ticker: sources OBS Next draws itself,
//! in the Multistream Chat's styles and fed by the same events
//! (`chat_bus`), so they blend with a chat source.
//!
//! - Alerts box: one event at a time, big, with a sound on the source's own
//!   mixer channel; the rest wait in a queue.
//! - Goal bar: subs, follows or bits toward a target. The count is saved
//!   with the scene (the app picks it up with `take_goal_progress`).
//! - Events ticker: the latest events in a row (the chat's own loop, run
//!   with settings made from the ticker's).
//!
//! Test buttons reach them as "w:test_…" (the chat ignores those, and they
//! ignore the chat's); tests never count toward a goal.

use super::*;
use std::collections::VecDeque;
use std::sync::mpsc;

// ---- Settings ------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WidgetKind {
    #[default]
    Alerts,
    Goal,
    Ticker,
    Timer,
    NowPlaying,
}

impl WidgetKind {
    pub fn label(self) -> &'static str {
        match self {
            WidgetKind::Alerts => "Alerts Box",
            WidgetKind::Goal => "Goal Bar",
            WidgetKind::Ticker => "Events Ticker",
            WidgetKind::Timer => "Stream Timer",
            WidgetKind::NowPlaying => "Now Playing",
        }
    }
}

/// How an alert comes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Entrance {
    #[default]
    Drop,
    Rise,
    Slide,
    Fade,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum GoalKind {
    #[default]
    Subs,
    Follows,
    Bits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TimerMode {
    /// Down to zero (Start / Pause / Reset buttons).
    #[default]
    Countdown,
    /// Time since the stream started.
    Uptime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WidgetAccent {
    #[default]
    PerEvent,
    OneColor,
}

/// An alert's sound: built in (made here, no files), none, or a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Sound {
    None,
    #[default]
    Chime,
    Sparkle,
    Coins,
    Horn,
    Pop,
    File,
}

/// An alerts box's, goal bar's or ticker's settings (saved with the scene).
/// Colours are OBS colours (0xAABBGGRR).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WidgetConfig {
    pub kind: WidgetKind,
    pub twitch: bool,
    pub youtube: bool,
    pub kick: bool,

    pub style: CardStyle,
    pub width: u32,
    pub height: u32,
    pub zoom: u32,
    pub glow: u32,
    pub radius: u32,
    pub opacity: u32,
    pub transparency: u32,
    pub icons: bool,
    pub platform: bool,
    pub outline: bool,

    pub accent_mode: WidgetAccent,
    pub accent: u32,
    pub c_follow: u32,
    pub c_subev: u32,
    pub c_cheer: u32,
    pub c_raid: u32,
    pub c_redeem: u32,
    pub c_money: u32,
    pub card_color: u32,
    pub text_color: u32,

    pub font: String,
    pub font_file: String,
    pub name_size: u32,
    pub text_size: u32,

    pub ev_follow: bool,
    pub ev_sub: bool,
    pub ev_gift: bool,
    pub ev_cheer: bool,
    pub min_bits: u32,
    pub ev_raid: bool,
    pub min_raid: u32,
    pub ev_redeem: bool,
    pub ev_money: bool,
    pub ev_member: bool,
    pub t_follow: String,
    pub t_sub: String,
    pub t_resub: String,
    pub t_gift: String,
    pub t_cheer: String,
    pub t_raid: String,
    pub t_redeem: String,
    pub t_money: String,

    // Alerts box.
    /// Seconds each alert stays.
    pub duration: u32,
    /// Seconds between alerts.
    pub pause: u32,
    pub entrance: Entrance,
    pub sheen: bool,
    pub timer_bar: bool,
    /// The chatter's message (resubs, cheers, Super Chats).
    pub said: bool,
    pub sound: bool,
    pub volume: u32,
    pub s_follow: Sound,
    pub s_sub: Sound,
    pub s_gift: Sound,
    pub s_cheer: Sound,
    pub s_raid: Sound,
    pub s_redeem: Sound,
    pub s_money: Sound,
    pub s_member: Sound,
    pub f_follow: String,
    pub f_sub: String,
    pub f_gift: String,
    pub f_cheer: String,
    pub f_raid: String,
    pub f_redeem: String,
    pub f_money: String,
    pub f_member: String,

    // Goal bar.
    pub goal_kind: GoalKind,
    pub goal_title: String,
    pub goal_target: u64,
    pub goal_current: u64,

    // Ticker.
    pub ticker_count: u32,
    pub fade: bool,

    // Timer.
    pub timer_mode: TimerMode,
    pub countdown_title: String,
    pub uptime_title: String,
    /// Shown when the countdown reaches zero.
    pub end_text: String,
    /// The countdown's length.
    pub countdown_secs: u32,
    pub clock_size: u32,
    /// Uptime: hide while not streaming.
    pub hide_offline: bool,
    /// Countdown state (from its buttons; not in the sheet): what's left
    /// (None: the whole length), and since when it runs (Unix ms, 0:
    /// paused).
    pub timer_left_ms: Option<u64>,
    pub timer_run_at: u64,

    // Now Playing.
    pub np_art: bool,
    pub np_progress: bool,
    pub np_hide_paused: bool,
}

impl Default for WidgetConfig {
    fn default() -> Self {
        let chat = ChatOverlayConfig::default();
        Self {
            kind: WidgetKind::Alerts,
            twitch: true,
            youtube: true,
            kick: true,
            style: CardStyle::Halo,
            width: 900,
            height: 300,
            zoom: 170,
            glow: 70,
            radius: 16,
            opacity: 92,
            transparency: 0,
            icons: true,
            platform: true,
            outline: true,
            accent_mode: WidgetAccent::PerEvent,
            accent: chat.accent,
            c_follow: chat.c_follow,
            c_subev: chat.c_subev,
            c_cheer: chat.c_cheer,
            c_raid: chat.c_raid,
            c_redeem: chat.c_redeem,
            c_money: chat.c_money,
            card_color: chat.card_color,
            text_color: chat.text_color,
            font: chat.font.clone(),
            font_file: String::new(),
            name_size: 17,
            text_size: 14,
            ev_follow: true,
            ev_sub: true,
            ev_gift: true,
            ev_cheer: true,
            min_bits: 1,
            ev_raid: true,
            min_raid: 1,
            ev_redeem: true,
            ev_money: true,
            ev_member: true,
            t_follow: chat.t_follow.clone(),
            t_sub: chat.t_sub.clone(),
            t_resub: chat.t_resub.clone(),
            t_gift: chat.t_gift.clone(),
            t_cheer: chat.t_cheer.clone(),
            t_raid: chat.t_raid.clone(),
            t_redeem: chat.t_redeem.clone(),
            t_money: chat.t_money.clone(),
            duration: 5,
            pause: 1,
            entrance: Entrance::Drop,
            sheen: true,
            timer_bar: true,
            said: true,
            sound: true,
            volume: 60,
            s_follow: Sound::Chime,
            s_sub: Sound::Sparkle,
            s_gift: Sound::Sparkle,
            s_cheer: Sound::Coins,
            s_raid: Sound::Horn,
            s_redeem: Sound::Pop,
            s_money: Sound::Coins,
            s_member: Sound::Chime,
            f_follow: String::new(),
            f_sub: String::new(),
            f_gift: String::new(),
            f_cheer: String::new(),
            f_raid: String::new(),
            f_redeem: String::new(),
            f_money: String::new(),
            f_member: String::new(),
            goal_kind: GoalKind::Subs,
            goal_title: "Sub goal".into(),
            goal_target: 50,
            goal_current: 0,
            ticker_count: 8,
            fade: true,
            timer_mode: TimerMode::Countdown,
            countdown_title: "Starting soon".into(),
            uptime_title: "Live for".into(),
            end_text: "Starting now!".into(),
            countdown_secs: 300,
            clock_size: 56,
            hide_offline: false,
            timer_left_ms: None,
            timer_run_at: 0,
            np_art: true,
            np_progress: true,
            np_hide_paused: false,
        }
    }
}

impl WidgetConfig {
    /// A new source's settings.
    pub fn new(kind: WidgetKind) -> Self {
        let mut c = Self {
            kind,
            ..Default::default()
        };
        match kind {
            WidgetKind::Alerts => {}
            WidgetKind::Goal => {
                (c.width, c.height, c.zoom) = (640, 150, 100);
            }
            WidgetKind::Ticker => {
                (c.width, c.height, c.zoom) = (1600, 120, 100);
                (c.name_size, c.text_size) = (15, 14);
            }
            WidgetKind::Timer => {
                (c.width, c.height, c.zoom) = (560, 230, 100);
            }
            WidgetKind::NowPlaying => {
                (c.width, c.height, c.zoom) = (640, 160, 100);
                c.accent = obs(0xa78bfa);
            }
        }
        c
    }

    /// Countdown: what's left now (ms), and whether it runs.
    pub fn countdown_left(&self, now_ms: u64) -> (u64, bool) {
        let full = self.countdown_secs as u64 * 1000;
        let left = self.timer_left_ms.unwrap_or(full);
        if self.timer_run_at == 0 {
            (left, false)
        } else {
            (left.saturating_sub(now_ms.saturating_sub(self.timer_run_at)), true)
        }
    }

    /// The countdown's buttons: "timer_start" (start / pause), "timer_reset",
    /// "timer_add" / "timer_take" (a minute).
    pub fn timer_button(&mut self, name: &str, now_ms: u64) {
        let (left, running) = self.countdown_left(now_ms);
        match name {
            "timer_start" if running => {
                self.timer_left_ms = Some(left);
                self.timer_run_at = 0;
            }
            "timer_start" => {
                let left = if left == 0 { self.countdown_secs as u64 * 1000 } else { left };
                self.timer_left_ms = Some(left);
                self.timer_run_at = now_ms;
            }
            "timer_reset" => {
                self.timer_left_ms = None;
                self.timer_run_at = 0;
            }
            "timer_add" | "timer_take" => {
                let next = if name == "timer_add" { left + 60_000 } else { left.saturating_sub(60_000) };
                self.timer_left_ms = Some(next);
                if running {
                    self.timer_run_at = now_ms;
                }
            }
            _ => {}
        }
    }

    /// As the properties sheet's settings.
    pub fn to_settings(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or_default()
    }

    /// With the sheet's values applied (never its kind).
    pub fn with_settings(&self, v: &serde_json::Value) -> Self {
        let mut base = self.to_settings();
        if let (Some(b), Some(v)) = (base.as_object_mut(), v.as_object()) {
            for (k, x) in v {
                // (The countdown's state comes from its buttons.)
                if b.contains_key(k) && !matches!(k.as_str(), "kind" | "timer_left_ms" | "timer_run_at") {
                    b.insert(k.clone(), x.clone());
                }
            }
        }
        serde_json::from_value(base).unwrap_or_else(|_| self.clone())
    }

    /// The look of a chat source ("Copy look from a chat source").
    pub fn copy_look(&mut self, c: &ChatOverlayConfig) {
        self.style = c.style;
        self.glow = c.glow;
        self.radius = c.radius;
        self.opacity = c.opacity;
        self.icons = c.icons;
        self.platform = c.platform;
        self.outline = c.outline;
        self.accent_mode = if c.accent_mode == AccentMode::OneColor {
            WidgetAccent::OneColor
        } else {
            WidgetAccent::PerEvent
        };
        self.accent = c.accent;
        self.c_follow = c.c_follow;
        self.c_subev = c.c_subev;
        self.c_cheer = c.c_cheer;
        self.c_raid = c.c_raid;
        self.c_redeem = c.c_redeem;
        self.c_money = c.c_money;
        self.card_color = c.card_color;
        self.text_color = c.text_color;
        self.font = c.font.clone();
        self.font_file = c.font_file.clone();
        if self.kind == WidgetKind::Ticker {
            (self.name_size, self.text_size) = (c.name_size, c.text_size);
        }
    }

    /// Chat settings that draw these cards (and sort the events).
    fn chat_cfg(&self) -> ChatOverlayConfig {
        let ticker = self.kind == WidgetKind::Ticker;
        ChatOverlayConfig {
            twitch: self.twitch,
            youtube: self.youtube,
            kick: self.kick,
            style: self.style,
            flow: Flow::Horizontal,
            width: self.width,
            height: self.height,
            card_width: CardWidth::Fit,
            align: Align::Center,
            max_card_width: 420,
            zoom: self.zoom,
            glow: self.glow,
            radius: self.radius,
            opacity: self.opacity,
            transparency: self.transparency,
            tilt_x: 0,
            tilt_y: 0,
            icons: self.icons,
            platform: self.platform,
            timestamps: false,
            fade: self.fade,
            animate: true,
            smooth: true,
            frame_rate: FrameRate::Canvas,
            accent_mode: match self.accent_mode {
                WidgetAccent::OneColor => AccentMode::OneColor,
                WidgetAccent::PerEvent => AccentMode::PerRole,
            },
            accent: self.accent,
            c_follow: self.c_follow,
            c_subev: self.c_subev,
            c_cheer: self.c_cheer,
            c_raid: self.c_raid,
            c_redeem: self.c_redeem,
            c_money: self.c_money,
            card_color: self.card_color,
            text_color: self.text_color,
            outline: self.outline,
            tags: false,
            tier_tags: false,
            pronouns: false,
            max_messages: self.ticker_count.clamp(1, 30),
            hide_after: 0,
            max_lines: 3,
            font: self.font.clone(),
            font_file: self.font_file.clone(),
            name_size: self.name_size,
            text_size: self.text_size,
            uppercase: false,
            events: true,
            events_only: true,
            ev_follow: self.ev_follow,
            ev_sub: self.ev_sub,
            ev_gift: self.ev_gift,
            ev_cheer: self.ev_cheer,
            min_bits: self.min_bits,
            ev_raid: self.ev_raid,
            min_raid: self.min_raid,
            ev_redeem: self.ev_redeem,
            ev_money: self.ev_money,
            ev_member: self.ev_member,
            t_follow: self.t_follow.clone(),
            t_sub: self.t_sub.clone(),
            t_resub: self.t_resub.clone(),
            t_gift: self.t_gift.clone(),
            t_cheer: self.t_cheer.clone(),
            t_raid: self.t_raid.clone(),
            t_redeem: self.t_redeem.clone(),
            t_money: self.t_money.clone(),
            compact: ticker || !self.said,
            widget: true,
            ..ChatOverlayConfig::default()
        }
    }

    /// An event's sound and its file (for `Sound::File`).
    fn sound_for(&self, ev: Ev) -> (Sound, &str) {
        match ev {
            Ev::Follow => (self.s_follow, &self.f_follow),
            Ev::Sub => (self.s_sub, &self.f_sub),
            Ev::Gift => (self.s_gift, &self.f_gift),
            Ev::Cheer => (self.s_cheer, &self.f_cheer),
            Ev::Raid => (self.s_raid, &self.f_raid),
            Ev::Redeem => (self.s_redeem, &self.f_redeem),
            Ev::Money => (self.s_money, &self.f_money),
            Ev::Member => (self.s_member, &self.f_member),
        }
    }

    fn goal_color(&self) -> u32 {
        match (self.accent_mode, self.goal_kind) {
            (WidgetAccent::OneColor, _) => self.accent,
            (_, GoalKind::Subs) => self.c_subev,
            (_, GoalKind::Follows) => self.c_follow,
            (_, GoalKind::Bits) => self.c_cheer,
        }
    }
}

// ---- Shared bits ------------------------------------------------------------------

fn look(chat: &ChatOverlayConfig) -> Look<'_> {
    Look {
        cfg: chat,
        z: chat.zoom.clamp(40, 300) as f32 / 100.0,
        glow: chat.glow.min(100) as f32 / 100.0,
        text: obs_rgba(chat.text_color),
        card: obs_rgba(chat.card_color),
    }
}

/// Load the font the settings name, if it changed.
fn load_fonts(chat: &ChatOverlayConfig, fonts: &mut Option<Fonts>, key: &mut String) {
    let k = if chat.font == "Custom file" { chat.font_file.clone() } else { chat.font.clone() };
    if fonts.is_none() || k != *key {
        *fonts = Fonts::load(&k).or_else(Fonts::default_fonts);
        *key = k;
    }
}

/// The whole source's transparency (premultiplied: scale every channel).
fn faded(img: &Img, transparency: u32) -> std::borrow::Cow<'_, Img> {
    let k = 1.0 - transparency.min(100) as f32 / 100.0;
    if k >= 1.0 {
        return std::borrow::Cow::Borrowed(img);
    }
    let mut out = img.clone();
    for p in out.px.iter_mut() {
        for c in p.iter_mut() {
            *c *= k;
        }
    }
    std::borrow::Cow::Owned(out)
}

/// A rounded rectangle's coverage (for the light sweep).
fn rr_mask(iw: usize, ih: usize, x0: f32, y0: f32, cw: f32, ch: f32, r: f32) -> Mask {
    let mut shape = Mask::new(iw, ih);
    let rr = r.min(cw / 2.0).min(ch / 2.0);
    for y in 0..ih {
        for x in 0..iw {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let qx = (px - (x0 + cw / 2.0)).abs() - (cw / 2.0 - rr);
            let qy = (py - (y0 + ch / 2.0)).abs() - (ch / 2.0 - rr);
            let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - rr;
            shape.a[y * iw + x] = (0.5 - d).clamp(0.0, 1.0);
        }
    }
    shape
}

/// A widget test button's event (tests from the chat's sheet are the chat's).
fn test_entry(kind: &str, chat: &ChatOverlayConfig) -> Option<Entry> {
    if let Some(m) = test_message(kind) {
        return entry(&m, chat, true);
    }
    let f = test_feed(kind)?;
    let mut cfg = chat.clone();
    cfg.twitch = true;
    feed_entry(&f, &cfg)
}

/// A test button the alerts box and ticker know (for the sheet's tests).
#[cfg(test)]
pub fn is_widget_test(name: &str) -> bool {
    let chat = WidgetConfig::new(WidgetKind::Alerts).chat_cfg();
    test_entry(name, &chat).is_some_and(|e| matches!(e.kind, Kind::Event(_)))
}

/// Run a widget source until `stop`. `name` is its name (its mixer
/// channel's), `shared` its settings.
pub fn run(
    id: u64,
    name: Arc<Mutex<String>>,
    shared: Arc<Mutex<WidgetConfig>>,
    frame: Arc<Mutex<CapturedFrame>>,
    stop: Arc<AtomicBool>,
) {
    let kind = shared.lock().map(|c| c.kind).unwrap_or_default();
    match kind {
        WidgetKind::Ticker => run_with(move || shared.lock().ok().map(|c| c.chat_cfg()), frame, stop),
        WidgetKind::Alerts => run_alerts(name, shared, frame, stop),
        WidgetKind::Goal => run_goal(id, shared, frame, stop),
        WidgetKind::Timer => run_timer(shared, frame, stop),
        WidgetKind::NowPlaying => run_now_playing(shared, frame, stop),
    }
}

// ---- Alerts box --------------------------------------------------------------------

/// How long an alert takes to come in.
const ARRIVE: f32 = 0.55;
/// Alerts waiting at most (older ones are dropped in a flood).
const MAX_QUEUE: usize = 40;

struct Shown {
    e: Entry,
    card: Card,
    at: Instant,
}

fn alert_take(item: BusItem, chat: &ChatOverlayConfig, queue: &mut VecDeque<Entry>, shown: &mut Option<Shown>) {
    let e = match item {
        BusItem::Message(m) => entry(&m, chat, false),
        BusItem::Feed(f) => feed_entry(&f, chat),
        BusItem::Test(k) => match k.strip_prefix("w:") {
            Some("test_clear") => {
                queue.clear();
                *shown = None;
                None
            }
            Some(k) => test_entry(k, chat),
            None => None,
        },
        _ => None,
    };
    if let Some(e) = e.filter(|e| matches!(e.kind, Kind::Event(_))) {
        queue.push_back(e);
        if queue.len() > MAX_QUEUE {
            queue.pop_front();
        }
    }
}

fn run_alerts(
    name: Arc<Mutex<String>>,
    shared: Arc<Mutex<WidgetConfig>>,
    frame: Arc<Mutex<CapturedFrame>>,
    stop: Arc<AtomicBool>,
) {
    let rx = chat_bus::subscribe();
    let Some(mut cfg) = shared.lock().ok().map(|c| c.clone()) else {
        return;
    };
    let mut chat = cfg.chat_cfg();
    let (mut fonts, mut font_key) = (None, String::new());
    load_fonts(&chat, &mut fonts, &mut font_key);
    let (snd_tx, snd_rx) = mpsc::channel::<Vec<f32>>();
    {
        let stop = stop.clone();
        let _ = std::thread::Builder::new()
            .name("alert-sound".into())
            .spawn(move || sound_thread(name, snd_rx, stop));
    }
    let size = |c: &WidgetConfig| (c.width.clamp(64, 3840) as usize, c.height.clamp(64, 3840) as usize);
    let (w, h) = size(&cfg);
    let mut img = Img::new(w, h);
    publish(&frame, &img);
    let mut queue: VecDeque<Entry> = VecDeque::new();
    let mut shown: Option<Shown> = None;
    let mut next_at = Instant::now();
    let mut pacer = crate::core::input_overlay::Pacer::new();
    let mut blank = true;
    let mut generation = chat_images::generation();
    while !stop.load(Ordering::Relaxed) {
        let tick = if shown.is_some() {
            pacer.wait().0
        } else {
            let wait = if queue.is_empty() { 100 } else { 20 };
            match rx.recv_timeout(Duration::from_millis(wait)) {
                Ok(item) => alert_take(item, &chat, &mut queue, &mut shown),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return,
            }
            Instant::now()
        };
        while let Ok(item) = rx.try_recv() {
            alert_take(item, &chat, &mut queue, &mut shown);
        }
        let mut redraw = false;
        if let Some(c) = shared.lock().ok().map(|c| c.clone()) {
            if c != cfg {
                cfg = c;
                chat = cfg.chat_cfg();
                load_fonts(&chat, &mut fonts, &mut font_key);
                let (w, h) = size(&cfg);
                if img.w != w || img.h != h {
                    img = Img::new(w, h);
                }
                redraw = true;
            }
        }
        let Some(f) = fonts.as_ref() else {
            return;
        };
        let lk = look(&chat);
        let z = lk.z;
        let margin = if chat.style == CardStyle::Halo { (28.0 * z).ceil() } else { (10.0 * z).ceil() };
        let avail = img.w as f32 - 2.0 * margin;
        // An image the card waits for arrived: draw it again.
        let g = chat_images::generation();
        if g != generation {
            generation = g;
            redraw |= shown.as_ref().is_some_and(|s| s.card.waiting);
        }
        if redraw {
            if let Some(s) = &mut shown {
                s.card = build_card(&s.e, &lk, f, avail);
            }
        }
        // The next alert, after the pause.
        if shown.is_none() && tick >= next_at {
            if let Some(e) = queue.pop_front() {
                if cfg.sound {
                    if let Kind::Event(ev) = e.kind {
                        let (s, file) = cfg.sound_for(ev);
                        if let Some(mut pcm) = sound_pcm(s, file) {
                            let v = (cfg.volume.min(100) as f32 / 100.0).powi(2);
                            pcm.iter_mut().for_each(|x| *x *= v);
                            let _ = snd_tx.send(pcm);
                        }
                    }
                }
                let card = build_card(&e, &lk, f, avail);
                shown = Some(Shown { e, card, at: tick });
                pacer = crate::core::input_overlay::Pacer::new();
            }
        }
        let Some(s) = &shown else {
            if !blank {
                img.clear();
                publish(&frame, &img);
                blank = true;
            }
            continue;
        };
        let started = Instant::now();
        let age = tick.saturating_duration_since(s.at).as_secs_f32();
        let dur = cfg.duration.clamp(1, 60) as f32;
        if age >= dur + LEAVE {
            shown = None;
            next_at = tick + Duration::from_secs(cfg.pause.min(30) as u64);
            continue;
        }
        let card = &s.card;
        let (fw, fh) = (img.w as f32, img.h as f32);
        let (bx, by) = (((fw - card.w) / 2.0).round(), ((fh - card.h) / 2.0).round());
        let (mut dx, mut dy, mut opacity) = (0.0, 0.0, 1.0);
        let reach = 60.0 * z;
        if age < ARRIVE {
            let t = (age / ARRIVE).clamp(0.0, 1.0);
            opacity = (t * 1.8).min(1.0);
            let off = 1.0 - ease_out_back(t);
            match cfg.entrance {
                Entrance::Drop => dy = -off * reach,
                Entrance::Rise => dy = off * reach,
                Entrance::Slide => dx = -off * reach * 1.5,
                Entrance::Fade => {}
            }
        }
        if age > dur {
            let k = ((age - dur) / LEAVE).clamp(0.0, 1.0);
            opacity *= 1.0 - k;
            match cfg.entrance {
                Entrance::Drop => dy -= k * 0.3 * reach,
                Entrance::Rise => dy += k * 0.3 * reach,
                Entrance::Slide => dx += k * 0.5 * reach,
                Entrance::Fade => {}
            }
        }
        img.clear();
        let (x, y) = (bx - card.m + dx, by - card.m + dy);
        img.blit(&card.img, x, y, opacity);
        if !card.anims.is_empty() {
            let t_now = SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            for an in &card.anims {
                if let Ok(Some(a)) = chat_images::get(&an.url) {
                    img.image(a.at(t_now), x + an.x, y + an.y, an.w, an.h, opacity);
                }
            }
        }
        let accent = lk.accent(&s.e);
        if cfg.sheen && chat.style != CardStyle::Minimal {
            let t = (age - 0.35) / 1.3;
            if (0.0..1.0).contains(&t) {
                sheen(&mut img, card, x, y, t, accent, opacity);
            }
        }
        if cfg.timer_bar {
            let left = (1.0 - age / dur).clamp(0.0, 1.0);
            timer_bar(&mut img, card, (bx + dx, by + dy), &chat, left, accent, opacity);
        }
        publish(&frame, &faded(&img, cfg.transparency));
        blank = false;
        pacer.rendered(started.elapsed());
    }
}

/// The time-left bar along an alert's bottom (under the text in Minimal,
/// which has no card to sit in).
fn timer_bar(img: &mut Img, card: &Card, body: (f32, f32), chat: &ChatOverlayConfig, left: f32, accent: Rgba, opacity: f32) {
    let z = chat.zoom.clamp(40, 300) as f32 / 100.0;
    let th = (3.0 * z).max(2.0);
    let (inset, ty) = match chat.style {
        CardStyle::Halo => ((chat.radius as f32 * z * 0.6).max(14.0 * z), card.h - 7.0 * z),
        CardStyle::Bubbles => ((chat.radius as f32 * z * 0.6).max(14.0 * z), card.h - 5.0 * z),
        CardStyle::Minimal => (4.0 * z, card.h + 4.0 * z),
    };
    let (tx, tw) = (body.0 + inset, (card.w - 2.0 * inset).max(10.0));
    let ty = body.1 + ty;
    let track = if chat.style == CardStyle::Minimal { 0.25 } else { 0.10 };
    img.rrect(tx, ty, tw, th, th / 2.0, [1.0, 1.0, 1.0, track * opacity]);
    if left > 0.0 {
        img.rrect(tx, ty, (tw * left).max(th), th, th / 2.0, alpha(accent, opacity));
    }
}

// ---- Sounds -------------------------------------------------------------------------

/// 48 kHz stereo, like the mixer.
const RATE: f32 = 48_000.0;

/// An alert's sound as interleaved 48 kHz stereo.
fn sound_pcm(s: Sound, file: &str) -> Option<Vec<f32>> {
    match s {
        Sound::None => None,
        Sound::File => load_sound(file),
        s => Some(synth(s)),
    }
}

/// The built-in sounds: a few soft tones each, made here.
fn synth(s: Sound) -> Vec<f32> {
    // (start s, Hz, length s, gain, decay / s, harmonics)
    type Note = (f32, f32, f32, f32, f32, &'static [(f32, f32)]);
    const BELL: &[(f32, f32)] = &[(1.0, 1.0), (2.76, 0.18), (5.4, 0.06)];
    const PURE: &[(f32, f32)] = &[(1.0, 1.0), (2.0, 0.12)];
    const BRASS: &[(f32, f32)] = &[(1.0, 1.0), (2.0, 0.5), (3.0, 0.3), (4.0, 0.15)];
    let notes: Vec<Note> = match s {
        Sound::Chime => vec![(0.0, 1318.5, 1.3, 0.30, 3.5, BELL), (0.13, 1975.5, 1.2, 0.22, 4.0, BELL)],
        Sound::Sparkle => vec![
            (0.0, 1046.5, 0.7, 0.20, 7.0, PURE),
            (0.07, 1318.5, 0.7, 0.20, 7.0, PURE),
            (0.14, 1568.0, 0.7, 0.20, 7.0, PURE),
            (0.21, 2093.0, 1.0, 0.24, 4.5, BELL),
        ],
        Sound::Coins => vec![(0.0, 987.8, 0.12, 0.26, 12.0, PURE), (0.09, 1318.5, 0.8, 0.28, 5.0, BELL)],
        Sound::Horn => vec![
            (0.0, 220.0, 1.0, 0.16, 1.4, BRASS),
            (0.0, 277.2, 1.0, 0.13, 1.4, BRASS),
            (0.0, 329.6, 1.0, 0.13, 1.4, BRASS),
        ],
        Sound::Pop => vec![(0.0, 620.0, 0.16, 0.40, 20.0, PURE)],
        Sound::None | Sound::File => Vec::new(),
    };
    let end = notes.iter().map(|n| n.0 + n.2).fold(0.0, f32::max);
    let len = (end * RATE) as usize + 1;
    let mut mono = vec![0.0f32; len];
    let sweep = s == Sound::Pop;
    let attack = if s == Sound::Horn { 0.04 } else { 0.004 };
    for (start, hz, dur, gain, decay, harm) in notes {
        let s0 = (start * RATE) as usize;
        let n = (dur * RATE) as usize;
        let mut phase = 0.0f32;
        for i in 0..n {
            let t = i as f32 / RATE;
            let f = if sweep { hz * (1.0 - 0.6 * t / dur) } else { hz };
            phase += f / RATE;
            let env = (t / attack).min(1.0) * (-decay * t).exp() * (1.0 - (t / dur).powi(8));
            let v: f32 = harm
                .iter()
                .map(|(k, a)| (std::f32::consts::TAU * phase * k).sin() * a)
                .sum();
            if let Some(o) = mono.get_mut(s0 + i) {
                *o += v * env * gain;
            }
        }
    }
    let peak = mono.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let k = if peak > 0.8 { 0.8 / peak } else { 1.0 };
    mono.iter().flat_map(|v| [v * k, v * k]).collect()
}

/// A sound file: WAV here, anything else through FFmpeg (as for
/// recording). At most 15 s.
fn load_sound(path: &str) -> Option<Vec<f32>> {
    if path.is_empty() {
        return None;
    }
    let pcm = if path.to_lowercase().ends_with(".wav") {
        std::fs::read(path).ok().and_then(|b| wav(&b))
    } else {
        None
    };
    let mut pcm = pcm.or_else(|| decode_ffmpeg(path))?;
    pcm.truncate((RATE * 15.0) as usize * 2);
    Some(pcm)
}

fn decode_ffmpeg(path: &str) -> Option<Vec<f32>> {
    let mut cmd = std::process::Command::new(crate::core::ffmpeg::ffmpeg_path());
    cmd.args(["-v", "quiet", "-i", path, "-t", "15", "-f", "f32le", "-ac", "2", "-ar", "48000", "-"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // no console window
    }
    let out = cmd.stdin(std::process::Stdio::null()).output().ok()?;
    if !out.status.success() || out.stdout.len() < 8 {
        return None;
    }
    Some(
        out.stdout
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect(),
    )
}

/// A WAV file (PCM 8/16/24/32-bit or float) as 48 kHz stereo.
fn wav(b: &[u8]) -> Option<Vec<f32>> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return None;
    }
    let u16_at = |s: &[u8], i: usize| u16::from_le_bytes([s[i], s[i + 1]]);
    let u32_at = |s: &[u8], i: usize| u32::from_le_bytes([s[i], s[i + 1], s[i + 2], s[i + 3]]);
    let (mut format, mut channels, mut rate, mut bits) = (0u16, 0usize, 0u32, 0u16);
    let mut data: Option<&[u8]> = None;
    let mut i = 12;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let len = u32_at(b, i + 4) as usize;
        let body = &b[i + 8..(i + 8 + len).min(b.len())];
        if id == b"fmt " && body.len() >= 16 {
            format = u16_at(body, 0);
            channels = u16_at(body, 2) as usize;
            rate = u32_at(body, 4);
            bits = u16_at(body, 14);
            if format == 0xFFFE && body.len() >= 26 {
                format = u16_at(body, 24);
            }
        } else if id == b"data" {
            data = Some(body);
        }
        i += 8 + len + (len & 1);
    }
    let data = data?;
    if channels == 0 || rate == 0 {
        return None;
    }
    let bytes = (bits as usize).div_ceil(8);
    let sample = |s: &[u8]| -> f32 {
        match (format, bits) {
            (3, 32) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
            (1, 8) => (s[0] as f32 - 128.0) / 128.0,
            (1, 16) => i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0,
            (1, 24) => (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8_388_608.0,
            (1, 32) => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0,
            _ => 0.0,
        }
    };
    if !matches!((format, bits), (3, 32) | (1, 8) | (1, 16) | (1, 24) | (1, 32)) {
        return None;
    }
    let frames: Vec<(f32, f32)> = data
        .chunks_exact(bytes * channels)
        .map(|f| {
            let l = sample(&f[..bytes]);
            let r = if channels > 1 { sample(&f[bytes..bytes * 2]) } else { l };
            (l, r)
        })
        .collect();
    if frames.is_empty() {
        return None;
    }
    // To 48 kHz (linear).
    let step = rate as f64 / RATE as f64;
    let n = ((frames.len() as f64) / step) as usize;
    let mut out = Vec::with_capacity(n * 2);
    for k in 0..n {
        let p = k as f64 * step;
        let i = p as usize;
        let t = (p - i as f64) as f32;
        let a = frames[i.min(frames.len() - 1)];
        let b = frames[(i + 1).min(frames.len() - 1)];
        out.push(a.0 + (b.0 - a.0) * t);
        out.push(a.1 + (b.1 - a.1) * t);
    }
    Some(out)
}

/// Plays sounds into the source's mixer channel, 10 ms at a time in real
/// time (the channel's volume, monitoring and tracks apply as for any).
fn sound_thread(name: Arc<Mutex<String>>, rx: mpsc::Receiver<Vec<f32>>, stop: Arc<AtomicBool>) {
    const BLOCK: usize = 960;
    let mut buf: VecDeque<f32> = VecDeque::new();
    let mut next = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if buf.is_empty() {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(s) => {
                    buf.extend(s);
                    next = Instant::now();
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return,
            }
        }
        while let Ok(s) = rx.try_recv() {
            buf.extend(s);
        }
        let n = BLOCK.min(buf.len());
        let block: Vec<f32> = buf.drain(..n).collect();
        let who = name.lock().map(|n| n.clone()).unwrap_or_default();
        crate::core::audio::push_plugin_audio(&who, &block);
        next += Duration::from_millis(10);
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else if now - next > Duration::from_millis(200) {
            next = now;
        }
    }
}

// ---- Goal bar ----------------------------------------------------------------------

static GOAL_PROGRESS: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());

/// Goal bars whose count went up since the last call: (source id, count),
/// for the app to save with the scene.
pub fn take_goal_progress() -> Vec<(u64, u64)> {
    GOAL_PROGRESS.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default()
}

/// How much an event adds to the goal (tests never count).
fn goal_amount(item: &BusItem, cfg: &WidgetConfig) -> u64 {
    match item {
        BusItem::Message(m) => {
            let on = match m.platform {
                Platform::Twitch => cfg.twitch,
                Platform::YouTube => cfg.youtube,
                Platform::Kick => cfg.kick,
            };
            let x = &m.extra;
            if !on {
                return 0;
            }
            match cfg.goal_kind {
                GoalKind::Bits => x.bits as u64,
                GoalKind::Subs if m.event && !x.in_bundle => match x.kind.as_str() {
                    "sub" | "resub" | "giftpaidupgrade" | "primepaidupgrade" | "anongiftpaidupgrade"
                    | "kicksub" | "member" | "subgift" | "anonsubgift" => 1,
                    "submysterygift" | "anonsubmysterygift" | "kickgift" | "giftmember" => x.amount.max(1) as u64,
                    _ => 0,
                },
                _ => 0,
            }
        }
        BusItem::Feed(f) => {
            let follow = matches!(f.kind, crate::core::eventsub::FeedKind::Follow);
            u64::from(cfg.goal_kind == GoalKind::Follows && cfg.twitch && follow)
        }
        _ => 0,
    }
}

/// The goal card at `frac` (0..1) of the bar, `w` wide (the source's
/// width).
fn goal_card(cfg: &WidgetConfig, chat: &ChatOverlayConfig, fonts: &Fonts, frac: f32, w: f32) -> Card {
    let lk = look(chat);
    let z = lk.z;
    let style = chat.style;
    let halo = style == CardStyle::Halo;
    let minimal = style == CardStyle::Minimal;
    let a = obs_rgba(cfg.goal_color());
    let g = if halo { lk.glow } else { 0.0 };
    let m = if halo { (28.0 * z).ceil() } else { (10.0 * z).ceil() };
    let cw = (w - 2.0 * m).max(80.0 * z).floor();
    let pad = if minimal { 4.0 * z } else { 16.0 * z };
    let tile = halo && cfg.icons;
    let tile_s = 34.0 * z;
    let name_size = cfg.name_size as f32 * z;
    let header_h = (name_size * 1.35).max(if tile { tile_s } else { 0.0 });
    let bar_h = (14.0 * z).round().max(4.0);
    let ch = (pad + header_h + 10.0 * z + bar_h + pad + 2.0 * z).ceil();
    let (iw, ih) = ((cw + 2.0 * m) as usize, (ch + 2.0 * m) as usize);
    let mut img = Img::new(iw, ih);
    let (x0, y0) = (m, m);
    let r = (cfg.radius as f32 * z).min(ch / 2.0);
    let op = cfg.opacity.min(100) as f32 / 100.0;
    let shadow = |c: Rgba| -> Option<(Rgba, f32)> {
        if minimal {
            Some(([0.0, 0.0, 0.0, 0.85 * c[3]], 2.5 * z))
        } else {
            None
        }
    };

    if !minimal {
        if g > 0.0 {
            img.rrect_glow(x0, y0, cw, ch, r, 24.0 * z * (0.5 + g * 0.5), alpha(a, 0.55 * g));
        }
        let bg = if style == CardStyle::Bubbles { mix(a, lk.card, 0.22) } else { lk.card };
        img.rrect(x0, y0, cw, ch, r, alpha(bg, lk.card[3] * op));
        if cfg.outline && halo {
            img.rrect_stroke(x0, y0, cw, ch, r, z.max(1.0), alpha(a, 0.5));
        }
    }

    let kind = Kind::Event(match cfg.goal_kind {
        GoalKind::Subs => Ev::Sub,
        GoalKind::Follows => Ev::Follow,
        GoalKind::Bits => Ev::Cheer,
    });
    let mut cx = x0 + pad;
    let hy = y0 + pad;
    if tile {
        let tr = 10.0 * z;
        let ty = hy + (header_h - tile_s) / 2.0;
        if g > 0.0 {
            img.rrect_glow(cx, ty, tile_s, tile_s, tr, 12.0 * z, alpha(a, 0.5 * g));
        }
        img.rrect(cx, ty, tile_s, tile_s, tr, mix(a, lk.card, 0.16));
        img.rrect_stroke(cx, ty, tile_s, tile_s, tr, z.max(1.0), alpha(a, 0.62));
        let is = 19.0 * z;
        let ig = if g > 0.0 { Some((alpha(a, 0.85 * g), 3.0 * z)) } else { None };
        icon_into(&mut img, kind, cx + (tile_s - is) / 2.0, ty + (tile_s - is) / 2.0, is, a, ig);
        cx += tile_s + 12.0 * z;
    } else if cfg.icons {
        let s = name_size * 1.1;
        icon_into(&mut img, kind, cx, hy + (header_h - s) / 2.0, s, a, shadow(a));
        cx += s + 8.0 * z;
    }
    let count = format!("{} / {}", cfg.goal_current, cfg.goal_target.max(1));
    let count_size = name_size * 0.95;
    let count_w = fonts.width(&count, count_size, true);
    let (na, nd) = fonts.metrics(name_size, true);
    let base = hy + (header_h + na - nd) / 2.0;
    let right = x0 + cw - pad;
    let room = (right - count_w - 12.0 * z - cx).max(30.0 * z);
    let title = fonts.fit(&cfg.goal_title, name_size, true, room);
    let name_glow = if g > 0.0 { Some((alpha(a, 0.75 * g), 4.0 * z)) } else { shadow(a) };
    text(&mut img, fonts, &title, cx, base, name_size, true, a, name_glow);
    let (ca, cd) = fonts.metrics(count_size, true);
    let tc = lk.text;
    text(&mut img, fonts, &count, right - count_w, hy + (header_h + ca - cd) / 2.0, count_size, true, tc, shadow(tc));

    // The bar.
    let (bx, by, bw) = (x0 + pad, hy + header_h + 10.0 * z, cw - 2.0 * pad);
    img.rrect(bx, by, bw, bar_h, bar_h / 2.0, [1.0, 1.0, 1.0, if minimal { 0.18 } else { 0.08 }]);
    if frac > 0.0 {
        let fw = (bw * frac.min(1.0)).max(bar_h);
        if g > 0.0 {
            img.rrect_glow(bx, by, fw, bar_h, bar_h / 2.0, 10.0 * z, alpha(a, 0.6 * g));
        }
        let fill = if frac >= 1.0 { mix(a, [1.0; 4], 0.15) } else { a };
        img.rrect(bx, by, fw, bar_h, bar_h / 2.0, fill);
    }

    let shape = rr_mask(iw, ih, x0, y0, cw, ch, r);
    Card {
        img,
        shape,
        w: cw,
        h: ch,
        m,
        anims: Vec::new(),
        waiting: false,
        generation: 0,
    }
}

fn run_goal(id: u64, shared: Arc<Mutex<WidgetConfig>>, frame: Arc<Mutex<CapturedFrame>>, stop: Arc<AtomicBool>) {
    let rx = chat_bus::subscribe();
    let Some(mut cfg) = shared.lock().ok().map(|c| c.clone()) else {
        return;
    };
    let mut chat = cfg.chat_cfg();
    let (mut fonts, mut font_key) = (None, String::new());
    load_fonts(&chat, &mut fonts, &mut font_key);
    let size = |c: &WidgetConfig| (c.width.clamp(64, 3840) as usize, c.height.clamp(64, 3840) as usize);
    let (w, h) = size(&cfg);
    let mut img = Img::new(w, h);
    let target = |c: &WidgetConfig| (c.goal_current as f64 / c.goal_target.max(1) as f64).min(1.0) as f32;
    let mut shown = target(&cfg);
    let mut pulse: Option<Instant> = None;
    let mut last: Option<Instant> = None;
    let mut dirty = true;
    let mut pacer = crate::core::input_overlay::Pacer::new();
    while !stop.load(Ordering::Relaxed) {
        let goal = target(&cfg);
        let moving = (shown - goal).abs() > 0.0005 || pulse.is_some_and(|p| p.elapsed().as_secs_f32() < 1.7);
        let mut items = Vec::new();
        let tick = if moving {
            pacer.wait().0
        } else {
            last = None;
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(item) => items.push(item),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return,
            }
            Instant::now()
        };
        items.extend(rx.try_iter());
        let added: u64 = items.iter().map(|i| goal_amount(i, &cfg)).sum();
        if added > 0 {
            if let Ok(mut c) = shared.lock() {
                c.goal_current = c.goal_current.saturating_add(added);
                if let Ok(mut p) = GOAL_PROGRESS.lock() {
                    p.retain(|(i, _)| *i != id);
                    p.push((id, c.goal_current));
                }
            }
            pulse = Some(tick);
        }
        if let Some(c) = shared.lock().ok().map(|c| c.clone()) {
            if c != cfg {
                cfg = c;
                chat = cfg.chat_cfg();
                load_fonts(&chat, &mut fonts, &mut font_key);
                let (w, h) = size(&cfg);
                if img.w != w || img.h != h {
                    img = Img::new(w, h);
                }
                dirty = true;
            }
        }
        let goal = target(&cfg);
        let dt = last.map_or(0.0, |l| tick.saturating_duration_since(l).as_secs_f32().min(0.1));
        last = Some(tick);
        if (shown - goal).abs() > 0.0005 {
            shown += (goal - shown) * (1.0 - (-dt * 5.0).exp());
            if (shown - goal).abs() <= 0.0005 {
                shown = goal;
            }
            dirty = true;
        }
        let sweep = pulse.map(|p| (tick.saturating_duration_since(p).as_secs_f32() - 0.1) / 1.4);
        let sweeping = sweep.is_some_and(|t| (0.0..1.0).contains(&t));
        if !(dirty || sweeping || pulse.is_some()) {
            continue;
        }
        if pulse.is_some() && !sweeping && sweep.is_some_and(|t| t >= 1.0) {
            pulse = None;
        }
        let Some(f) = fonts.as_ref() else {
            return;
        };
        let started = Instant::now();
        let card = goal_card(&cfg, &chat, f, shown, img.w as f32);
        img.clear();
        let y = ((img.h as f32 - card.h) / 2.0).round() - card.m;
        img.blit(&card.img, 0.0, y, 1.0);
        if let (Some(t), true) = (sweep, chat.style != CardStyle::Minimal) {
            if (0.0..1.0).contains(&t) {
                sheen(&mut img, &card, 0.0, y, t, obs_rgba(cfg.goal_color()), 1.0);
            }
        }
        publish(&frame, &faded(&img, cfg.transparency));
        dirty = false;
        pacer.rendered(started.elapsed());
    }
}

// ---- Card pieces (timer, now playing) ------------------------------------------------

/// A card's body as the chat draws it: glow, background, outline (none in
/// Minimal).
#[allow(clippy::too_many_arguments)]
fn card_body(img: &mut Img, lk: &Look, a: Rgba, x0: f32, y0: f32, cw: f32, ch: f32, r: f32) {
    let style = lk.cfg.style;
    if style == CardStyle::Minimal {
        return;
    }
    let halo = style == CardStyle::Halo;
    let g = if halo { lk.glow } else { 0.0 };
    let z = lk.z;
    if g > 0.0 {
        img.rrect_glow(x0, y0, cw, ch, r, 24.0 * z * (0.5 + g * 0.5), alpha(a, 0.55 * g));
    }
    let bg = if style == CardStyle::Bubbles { mix(a, lk.card, 0.22) } else { lk.card };
    let op = lk.cfg.opacity.min(100) as f32 / 100.0;
    img.rrect(x0, y0, cw, ch, r, alpha(bg, lk.card[3] * op));
    if lk.cfg.outline && halo {
        img.rrect_stroke(x0, y0, cw, ch, r, z.max(1.0), alpha(a, 0.5));
    }
}

/// An icon in its tile (Halo) or on its own; returns the room it took.
#[allow(clippy::too_many_arguments)]
fn icon_tile(img: &mut Img, lk: &Look, a: Rgba, d: &str, x: f32, y: f32, s: f32, icons: bool) -> f32 {
    if !icons {
        return 0.0;
    }
    let z = lk.z;
    let minimal = lk.cfg.style == CardStyle::Minimal;
    if lk.cfg.style == CardStyle::Halo {
        let g = lk.glow;
        let tr = s * 0.3;
        if g > 0.0 {
            img.rrect_glow(x, y, s, s, tr, 12.0 * z, alpha(a, 0.5 * g));
        }
        img.rrect(x, y, s, s, tr, mix(a, lk.card, 0.16));
        img.rrect_stroke(x, y, s, s, tr, z.max(1.0), alpha(a, 0.62));
        let is = s * 0.56;
        let ig = if g > 0.0 { Some((alpha(a, 0.85 * g), 3.0 * z)) } else { None };
        path_into(img, d, x + (s - is) / 2.0, y + (s - is) / 2.0, is, a, ig);
        s + 12.0 * z
    } else {
        let is = s * 0.7;
        let sh = minimal.then_some(([0.0, 0.0, 0.0, 0.85], 2.5 * z));
        path_into(img, d, x, y + (s - is) / 2.0, is, a, sh);
        is + 8.0 * z
    }
}

/// Glow under a title, or the Minimal style's shadow.
fn title_glow(lk: &Look, a: Rgba) -> Option<(Rgba, f32)> {
    match lk.cfg.style {
        CardStyle::Halo if lk.glow > 0.0 => Some((alpha(a, 0.75 * lk.glow), 4.0 * lk.z)),
        CardStyle::Minimal => Some(([0.0, 0.0, 0.0, 0.85], 2.5 * lk.z)),
        _ => None,
    }
}

fn shadow_of(lk: &Look) -> Option<(Rgba, f32)> {
    (lk.cfg.style == CardStyle::Minimal).then_some(([0.0, 0.0, 0.0, 0.85], 2.5 * lk.z))
}

fn card_of(img: Img, x0: f32, y0: f32, cw: f32, ch: f32, r: f32, m: f32) -> Card {
    let shape = rr_mask(img.w, img.h, x0, y0, cw, ch, r);
    Card {
        img,
        shape,
        w: cw,
        h: ch,
        m,
        anims: Vec::new(),
        waiting: false,
        generation: 0,
    }
}

fn margin(lk: &Look) -> f32 {
    if lk.cfg.style == CardStyle::Halo {
        (28.0 * lk.z).ceil()
    } else {
        (10.0 * lk.z).ceil()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// "4:05", "1:02:09".
fn clock(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

// ---- Timer ---------------------------------------------------------------------------

const CLOCK_ICON: &str = "M12 7v5l3 2M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z";

/// When the stream went live (Unix ms; 0: not streaming). The app sets it.
static LIVE_SINCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn set_live_since(unix_ms: Option<u64>) {
    LIVE_SINCE.store(unix_ms.unwrap_or(0), Ordering::Relaxed);
}

/// What a timer shows now: (title, clock or end text, the clock is the
/// end text, bar fraction); None: hidden.
fn timer_face(cfg: &WidgetConfig, now: u64) -> Option<(String, String, bool, Option<f32>)> {
    match cfg.timer_mode {
        TimerMode::Countdown => {
            let (left, running) = cfg.countdown_left(now);
            let total = (cfg.countdown_secs as u64 * 1000).max(left).max(1);
            let frac = cfg.timer_bar.then(|| 1.0 - left as f32 / total as f32);
            if running && left == 0 && !cfg.end_text.trim().is_empty() {
                Some((cfg.countdown_title.clone(), cfg.end_text.clone(), true, frac))
            } else {
                Some((cfg.countdown_title.clone(), clock(left.div_ceil(1000)), false, frac))
            }
        }
        TimerMode::Uptime => {
            let since = LIVE_SINCE.load(Ordering::Relaxed);
            if since == 0 && cfg.hide_offline {
                return None;
            }
            let secs = if since == 0 { 0 } else { now.saturating_sub(since) / 1000 };
            Some((cfg.uptime_title.clone(), clock(secs), false, None))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn timer_card(cfg: &WidgetConfig, chat: &ChatOverlayConfig, fonts: &Fonts, w: f32, title: &str, face: &str, small: bool, frac: Option<f32>) -> Card {
    let lk = look(chat);
    let z = lk.z;
    let minimal = chat.style == CardStyle::Minimal;
    let a = obs_rgba(cfg.accent);
    let m = margin(&lk);
    let cw = (w - 2.0 * m).max(80.0 * z).floor();
    let pad = if minimal { 4.0 * z } else { 18.0 * z };
    let name_size = cfg.name_size as f32 * z;
    let tile_s = 34.0 * z;
    let header_h = (name_size * 1.35).max(if cfg.icons { tile_s } else { 0.0 });
    let big = cfg.clock_size as f32 * z * if small { 0.55 } else { 1.0 };
    let (ca, cd) = fonts.metrics(big, true);
    let bar_h = (6.0 * z).round().max(3.0);
    let bar = frac.is_some();
    let ch = (pad + header_h + 8.0 * z + ca + cd + if bar { 12.0 * z + bar_h } else { 0.0 } + pad).ceil();
    let mut img = Img::new((cw + 2.0 * m) as usize, (ch + 2.0 * m) as usize);
    let (x0, y0) = (m, m);
    let r = (cfg.radius as f32 * z).min(ch / 2.0);
    card_body(&mut img, &lk, a, x0, y0, cw, ch, r);
    let hy = y0 + pad;
    let mut x = x0 + pad;
    x += icon_tile(&mut img, &lk, a, CLOCK_ICON, x, hy + (header_h - tile_s) / 2.0, tile_s, cfg.icons);
    let (na, nd) = fonts.metrics(name_size, true);
    let t = fonts.fit(title, name_size, true, (x0 + cw - pad - x).max(30.0 * z));
    text(&mut img, fonts, &t, x, hy + (header_h + na - nd) / 2.0, name_size, true, a, title_glow(&lk, a));
    let cy = hy + header_h + 8.0 * z;
    let f = fonts.fit(face, big, true, cw - 2.0 * pad);
    let fg = match chat.style {
        CardStyle::Halo if lk.glow > 0.0 => Some((alpha(a, 0.35 * lk.glow), 6.0 * z)),
        _ => shadow_of(&lk),
    };
    text(&mut img, fonts, &f, x0 + pad, cy + ca, big, true, lk.text, fg);
    if let Some(frac) = frac {
        let (bx, by, bw) = (x0 + pad, cy + ca + cd + 12.0 * z, cw - 2.0 * pad);
        img.rrect(bx, by, bw, bar_h, bar_h / 2.0, [1.0, 1.0, 1.0, if minimal { 0.18 } else { 0.08 }]);
        if frac > 0.0 {
            let fw = (bw * frac.min(1.0)).max(bar_h);
            if chat.style == CardStyle::Halo && lk.glow > 0.0 {
                img.rrect_glow(bx, by, fw, bar_h, bar_h / 2.0, 8.0 * z, alpha(a, 0.6 * lk.glow));
            }
            img.rrect(bx, by, fw, bar_h, bar_h / 2.0, a);
        }
    }
    card_of(img, x0, y0, cw, ch, r, m)
}

fn run_timer(shared: Arc<Mutex<WidgetConfig>>, frame: Arc<Mutex<CapturedFrame>>, stop: Arc<AtomicBool>) {
    let Some(mut cfg) = shared.lock().ok().map(|c| c.clone()) else {
        return;
    };
    let mut chat = cfg.chat_cfg();
    let (mut fonts, mut font_key) = (None, String::new());
    load_fonts(&chat, &mut fonts, &mut font_key);
    let size = |c: &WidgetConfig| (c.width.clamp(64, 3840) as usize, c.height.clamp(64, 3840) as usize);
    let (w, h) = size(&cfg);
    let mut img = Img::new(w, h);
    let mut last = String::from("-");
    while !stop.load(Ordering::Relaxed) {
        if let Some(c) = shared.lock().ok().map(|c| c.clone()) {
            if c != cfg {
                cfg = c;
                chat = cfg.chat_cfg();
                load_fonts(&chat, &mut fonts, &mut font_key);
                let (w, h) = size(&cfg);
                if img.w != w || img.h != h {
                    img = Img::new(w, h);
                }
                last.clear();
            }
        }
        let Some(f) = fonts.as_ref() else {
            return;
        };
        let face = timer_face(&cfg, now_ms());
        // Redraw when what shows changes (the bar: a pixel at a time).
        let key = match &face {
            Some((t, c, _, frac)) => {
                format!("{t}|{c}|{}", frac.map_or(-1, |x| (x * img.w as f32) as i64))
            }
            None => String::new(),
        };
        if key != last {
            img.clear();
            if let Some((title, face, small, frac)) = &face {
                let card = timer_card(&cfg, &chat, f, img.w as f32, title, face, *small, *frac);
                let y = ((img.h as f32 - card.h) / 2.0).round() - card.m;
                img.blit(&card.img, 0.0, y, 1.0);
            }
            publish(&frame, &faded(&img, cfg.transparency));
            last = key;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

// ---- Now Playing -------------------------------------------------------------------

const NOTE_ICON: &str = "M9 18V5l11-2v13M9 18a3 3 0 1 1-6 0 3 3 0 0 1 6 0zM20 16a3 3 0 1 1-6 0 3 3 0 0 1 6 0z";
const SONG_IN: f32 = 0.45;
const SONG_OUT: f32 = 0.4;

fn np_card(cfg: &WidgetConfig, chat: &ChatOverlayConfig, fonts: &Fonts, w: f32, t: &crate::core::now_playing::Track) -> Card {
    let lk = look(chat);
    let z = lk.z;
    let minimal = chat.style == CardStyle::Minimal;
    let a = obs_rgba(cfg.accent);
    let m = margin(&lk);
    let cw = (w - 2.0 * m).max(120.0 * z).floor();
    let pad = if minimal { 4.0 * z } else { 14.0 * z };
    let art_s = if cfg.np_art { (76.0 * z).round() } else { 0.0 };
    let gap = if cfg.np_art { 16.0 * z } else { 0.0 };
    let title_size = cfg.name_size as f32 * z * 1.1;
    let artist_size = cfg.text_size as f32 * z;
    let small = 11.0 * z;
    let (ta, td) = fonts.metrics(title_size, true);
    let (aa, ad) = fonts.metrics(artist_size, false);
    let (sa, sd) = fonts.metrics(small, true);
    let progress = cfg.np_progress && t.duration > 0.0;
    let content_h = ta + td + 4.0 * z + aa + ad + if progress { 10.0 * z + sa + sd } else { 0.0 };
    let ch = (pad * 2.0 + art_s.max(content_h)).ceil();
    let mut img = Img::new((cw + 2.0 * m) as usize, (ch + 2.0 * m) as usize);
    let (x0, y0) = (m, m);
    let r = (cfg.radius as f32 * z).min(ch / 2.0);
    card_body(&mut img, &lk, a, x0, y0, cw, ch, r);
    if cfg.np_art {
        let (ax, ay) = (x0 + pad, y0 + (ch - art_s) / 2.0);
        let ar = 14.0 * z;
        match &t.art {
            Some(frame) => {
                let s = art_s as usize;
                let mut tile = Img::new(s, s);
                tile.image(frame, 0.0, 0.0, art_s, art_s, 1.0);
                let mask = rr_mask(s, s, 0.0, 0.0, art_s, art_s, ar);
                for (p, k) in tile.px.iter_mut().zip(&mask.a) {
                    for c in p.iter_mut() {
                        *c *= k;
                    }
                }
                if chat.style == CardStyle::Halo && lk.glow > 0.0 {
                    img.rrect_glow(ax, ay, art_s, art_s, ar, 12.0 * z, alpha(a, 0.45 * lk.glow));
                }
                img.blit(&tile, ax, ay, 1.0);
            }
            None => {
                img.rrect(ax, ay, art_s, art_s, ar, mix(a, lk.card, 0.2));
                let is = art_s * 0.42;
                path_into(&mut img, NOTE_ICON, ax + (art_s - is) / 2.0, ay + (art_s - is) / 2.0, is, [1.0, 1.0, 1.0, 0.85], None);
            }
        }
    }
    let tx = x0 + pad + art_s + gap;
    let tw = (x0 + cw - pad - tx).max(40.0 * z);
    let mut y = y0 + (ch - content_h) / 2.0;
    let title = fonts.fit(&t.title, title_size, true, tw);
    text(&mut img, fonts, &title, tx, y + ta, title_size, true, a, title_glow(&lk, a));
    y += ta + td + 4.0 * z;
    let dim = [0.79, 0.83, 0.88, 1.0];
    let artist = fonts.fit(&t.artist, artist_size, false, tw);
    text(&mut img, fonts, &artist, tx, y + aa, artist_size, false, dim, shadow_of(&lk));
    y += aa + ad;
    if progress {
        y += 10.0 * z;
        let muted = [0.67, 0.71, 0.78, 1.0];
        let at = t.position_now();
        let (l, rt) = (clock(at as u64), clock(t.duration as u64));
        let lw = fonts.width(&l, small, true);
        let rw = fonts.width(&rt, small, true);
        text(&mut img, fonts, &l, tx, y + sa, small, true, muted, shadow_of(&lk));
        text(&mut img, fonts, &rt, tx + tw - rw, y + sa, small, true, muted, shadow_of(&lk));
        let bh = (4.0 * z).max(2.0);
        let (bx, bw) = (tx + lw + 8.0 * z, (tw - lw - rw - 16.0 * z).max(10.0));
        let by = y + (sa + sd - bh) / 2.0;
        img.rrect(bx, by, bw, bh, bh / 2.0, [1.0, 1.0, 1.0, if minimal { 0.22 } else { 0.1 }]);
        let frac = (at / t.duration).clamp(0.0, 1.0) as f32;
        if frac > 0.0 {
            img.rrect(bx, by, (bw * frac).max(bh), bh, bh / 2.0, a);
        }
    }
    card_of(img, x0, y0, cw, ch, r, m)
}

fn run_now_playing(shared: Arc<Mutex<WidgetConfig>>, frame: Arc<Mutex<CapturedFrame>>, stop: Arc<AtomicBool>) {
    let Some(mut cfg) = shared.lock().ok().map(|c| c.clone()) else {
        return;
    };
    let mut chat = cfg.chat_cfg();
    let (mut fonts, mut font_key) = (None, String::new());
    load_fonts(&chat, &mut fonts, &mut font_key);
    let size = |c: &WidgetConfig| (c.width.clamp(64, 3840) as usize, c.height.clamp(64, 3840) as usize);
    let (w, h) = size(&cfg);
    let mut img = Img::new(w, h);
    publish(&frame, &img);
    let mut pacer = crate::core::input_overlay::Pacer::new();
    // (card, song, drawn for, came in at); the one going out.
    let mut shown: Option<(Card, String, String, Instant)> = None;
    let mut leaving: Option<(Card, Instant)> = None;
    let mut blank = true;
    while !stop.load(Ordering::Relaxed) {
        let animating = leaving.is_some()
            || shown.as_ref().is_some_and(|s| s.3.elapsed().as_secs_f32() < SONG_IN);
        let tick = if animating {
            pacer.wait().0
        } else {
            std::thread::sleep(Duration::from_millis(100));
            Instant::now()
        };
        let mut changed = animating;
        if let Some(c) = shared.lock().ok().map(|c| c.clone()) {
            if c != cfg {
                cfg = c;
                chat = cfg.chat_cfg();
                load_fonts(&chat, &mut fonts, &mut font_key);
                let (w, h) = size(&cfg);
                if img.w != w || img.h != h {
                    img = Img::new(w, h);
                }
                if let Some(s) = &mut shown {
                    s.2.clear();
                }
                changed = true;
            }
        }
        let Some(f) = fonts.as_ref() else {
            return;
        };
        let track = crate::core::now_playing::current().filter(|t| t.playing || !cfg.np_hide_paused);
        match track {
            Some(t) => {
                let song = format!("{}\u{1}{}", t.title, t.artist);
                let bar = if t.duration > 0.0 { (t.position_now() / t.duration * 400.0) as i64 } else { 0 };
                let key = format!("{song}|{}|{bar}|{}", t.position_now() as u64, t.art.is_some());
                let is_new = shown.as_ref().is_none_or(|s| s.1 != song);
                if is_new {
                    if let Some(old) = shown.take() {
                        leaving = Some((old.0, tick));
                    }
                }
                if shown.as_ref().is_none_or(|s| s.2 != key) {
                    let card = np_card(&cfg, &chat, f, img.w as f32, &t);
                    let at = shown.as_ref().map_or(tick, |s| s.3);
                    shown = Some((card, song, key, at));
                    changed = true;
                }
            }
            None => {
                if let Some(old) = shown.take() {
                    leaving = Some((old.0, tick));
                    changed = true;
                }
            }
        }
        if !changed {
            continue;
        }
        let started = Instant::now();
        let z = look(&chat).z;
        img.clear();
        let place = |img: &Img, card: &Card| ((img.h as f32 - card.h) / 2.0).round() - card.m;
        if let Some((card, at)) = &leaving {
            let k = tick.saturating_duration_since(*at).as_secs_f32() / SONG_OUT;
            if k >= 1.0 {
                leaving = None;
            } else {
                let y = place(&img, card) - k * 10.0 * z;
                img.blit(&card.img, 0.0, y, 1.0 - k);
            }
        }
        if let Some((card, _, _, at)) = &shown {
            let t = (tick.saturating_duration_since(*at).as_secs_f32() / SONG_IN).clamp(0.0, 1.0);
            let y = place(&img, card) + (1.0 - ease_out_back(t)) * 14.0 * z;
            img.blit(&card.img, 0.0, y, t.min(1.0));
        }
        let empty = shown.is_none() && leaving.is_none();
        if !(empty && blank) {
            publish(&frame, &faded(&img, cfg.transparency));
        }
        blank = empty;
        pacer.rendered(started.elapsed());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: &str, amount: u32) -> BusItem {
        BusItem::Message(ChatMessage {
            platform: Platform::Twitch,
            user: "Someone".into(),
            color: None,
            text: String::new(),
            badges: Vec::new(),
            event: true,
            at: SystemTime::now(),
            id: "1".into(),
            user_id: "2".into(),
            deleted: false,
            emotes: Vec::new(),
            extra: Extra {
                kind: kind.into(),
                amount,
                ..Default::default()
            },
        })
    }

    #[test]
    fn settings_round_trip() {
        let c = WidgetConfig::new(WidgetKind::Goal);
        assert_eq!(c.width, 640);
        let mut v = c.to_settings();
        v["goal_target"] = serde_json::json!(120);
        v["kind"] = serde_json::json!("Alerts");
        v["s_raid"] = serde_json::json!("Pop");
        let d = c.with_settings(&v);
        assert_eq!(d.goal_target, 120);
        assert_eq!(d.kind, WidgetKind::Goal, "the sheet never changes the kind");
        assert_eq!(d.s_raid, Sound::Pop);
        let old: WidgetConfig = serde_json::from_str(r#"{"kind":"Ticker","glow":10}"#).unwrap();
        assert_eq!((old.kind, old.glow), (WidgetKind::Ticker, 10));
    }

    #[test]
    fn goal_counts() {
        let mut cfg = WidgetConfig::new(WidgetKind::Goal);
        assert_eq!(goal_amount(&event("sub", 0), &cfg), 1);
        assert_eq!(goal_amount(&event("submysterygift", 5), &cfg), 5);
        // One sub of a bundle: the bundle counted it.
        let mut bundled = event("subgift", 0);
        if let BusItem::Message(m) = &mut bundled {
            m.extra.in_bundle = true;
        }
        assert_eq!(goal_amount(&bundled, &cfg), 0);
        assert_eq!(goal_amount(&event("raid", 50), &cfg), 0);
        assert_eq!(goal_amount(&BusItem::Test("w:test_sub_event".into()), &cfg), 0);
        cfg.twitch = false;
        assert_eq!(goal_amount(&event("sub", 0), &cfg), 0);
        cfg.twitch = true;
        cfg.goal_kind = GoalKind::Bits;
        let mut cheer = event("", 0);
        if let BusItem::Message(m) = &mut cheer {
            m.event = false;
            m.extra.bits = 300;
        }
        assert_eq!(goal_amount(&cheer, &cfg), 300);
    }

    #[test]
    fn alerts_take_their_tests_only() {
        let cfg = WidgetConfig::new(WidgetKind::Alerts).chat_cfg();
        let (mut q, mut shown) = (VecDeque::new(), None);
        alert_take(BusItem::Test("test_raid".into()), &cfg, &mut q, &mut shown);
        assert!(q.is_empty(), "the chat's own test");
        for t in ["test_follow", "test_resub", "test_gift", "test_cheer", "test_raid", "test_redeem", "test_superchat", "test_member", "test_kick_gift"] {
            alert_take(BusItem::Test(format!("w:{t}")), &cfg, &mut q, &mut shown);
        }
        assert_eq!(q.len(), 9);
        // Chat messages aren't alerts.
        alert_take(BusItem::Test("w:test_mod".into()), &cfg, &mut q, &mut shown);
        assert_eq!(q.len(), 9);
        alert_take(BusItem::Test("w:test_clear".into()), &cfg, &mut q, &mut shown);
        assert!(q.is_empty());
    }

    #[test]
    fn sounds() {
        for s in [Sound::Chime, Sound::Sparkle, Sound::Coins, Sound::Horn, Sound::Pop] {
            let pcm = synth(s);
            assert!(pcm.len() > 4000 && pcm.len().is_multiple_of(2), "{s:?}");
            assert!(pcm.iter().all(|v| v.abs() <= 0.81), "{s:?}");
        }
        assert!(sound_pcm(Sound::None, "").is_none());
        // A tiny 16-bit mono 24 kHz WAV becomes 48 kHz stereo.
        let samples: Vec<i16> = (0..2400).map(|i| ((i as f32 * 0.1).sin() * 8000.0) as i16).collect();
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + samples.len() as u32 * 2).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&24_000u32.to_le_bytes());
        b.extend_from_slice(&48_000u32.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(samples.len() as u32 * 2).to_le_bytes());
        for s in &samples {
            b.extend_from_slice(&s.to_le_bytes());
        }
        let pcm = wav(&b).unwrap();
        assert_eq!(pcm.len(), 4800 * 2);
    }

    /// Frames as PNGs over a dark scene, to look at:
    /// OBSNEXT_SHOTS=<folder> cargo test widget_shots -- --ignored
    #[test]
    #[ignore]
    fn widget_shots() {
        let Some(dir) = std::env::var_os("OBSNEXT_SHOTS") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let fonts = Fonts::default_fonts().unwrap();
        let save = |img: &Img, name: &str| {
            let mut out = image::RgbaImage::new(img.w as u32, img.h as u32);
            let bg = [0x0a as f32 / 255.0, 0x0e as f32 / 255.0, 0x17 as f32 / 255.0];
            for (i, p) in img.px.iter().enumerate() {
                let c = |k: usize| ((p[k] + bg[k] * (1.0 - p[3])).clamp(0.0, 1.0) * 255.0) as u8;
                out.put_pixel((i % img.w) as u32, (i / img.w) as u32, image::Rgba([c(0), c(1), c(2), 255]));
            }
            out.save(dir.join(format!("{name}.png"))).unwrap();
        };
        for style in [CardStyle::Halo, CardStyle::Bubbles, CardStyle::Minimal] {
            let mut cfg = WidgetConfig::new(WidgetKind::Alerts);
            cfg.style = style;
            let chat = cfg.chat_cfg();
            for t in ["test_raid", "test_resub", "test_superchat"] {
                let e = test_entry(t, &chat).unwrap();
                let lk = look(&chat);
                let m = if style == CardStyle::Halo { (28.0 * lk.z).ceil() } else { (10.0 * lk.z).ceil() };
                let card = build_card(&e, &lk, &fonts, cfg.width as f32 - 2.0 * m);
                let mut img = Img::new(cfg.width as usize, cfg.height as usize);
                let (bx, by) = (((img.w as f32 - card.w) / 2.0).round(), ((img.h as f32 - card.h) / 2.0).round());
                img.blit(&card.img, bx - card.m, by - card.m, 1.0);
                sheen(&mut img, &card, bx - card.m, by - card.m, 0.45, lk.accent(&e), 1.0);
                timer_bar(&mut img, &card, (bx, by), &chat, 0.6, lk.accent(&e), 1.0);
                save(&img, &format!("alert_{style:?}_{t}"));
            }
            let mut g = WidgetConfig::new(WidgetKind::Goal);
            g.style = style;
            g.goal_current = 37;
            let chat = g.chat_cfg();
            let card = goal_card(&g, &chat, &fonts, 0.74, g.width as f32);
            let mut img = Img::new(g.width as usize, g.height as usize);
            img.blit(&card.img, 0.0, ((img.h as f32 - card.h) / 2.0).round() - card.m, 1.0);
            save(&img, &format!("goal_{style:?}"));
            let mut tk = WidgetConfig::new(WidgetKind::Ticker);
            tk.style = style;
            let mut feed = Feed::new(tk.chat_cfg());
            for t in ["test_follow", "test_sub_event", "test_cheer", "test_raid", "test_superchat", "test_kick_gift"] {
                feed.take(BusItem::Test(format!("w:{t}")));
            }
            feed.take(BusItem::Test("test_mod".into()));
            assert_eq!(feed.entries.len(), 6);
            let later = Instant::now() + Duration::from_secs(5);
            feed.cards();
            for k in 0..200 {
                feed.step(later + Duration::from_millis(k * 16));
            }
            feed.render(later + Duration::from_secs(4));
            save(&feed.output(), &format!("ticker_{style:?}"));
            // Chat cards with a picture and a badge.
            let n = 64u32;
            let disc = |r: u8, g: u8, b: u8| chat_images::Frame {
                w: n,
                h: n,
                rgba: (0..n * n)
                    .flat_map(|i| {
                        let (x, y) = ((i % n) as f32 / n as f32, (i / n) as f32 / n as f32);
                        let k = 0.6 + 0.4 * (1.0 - y);
                        [(r as f32 * k) as u8, (g as f32 * (0.7 + 0.3 * x)) as u8, b, 255]
                    })
                    .collect(),
                delay: 0.0,
            };
            chat_images::put("test://avatar", disc(240, 120, 90), Some("t:pixelfox"));
            chat_images::put("test://badge", disc(60, 200, 120), None);
            super::super::chat_bus::badges_for_test(
                [("moderator/1".to_string(), ("test://badge".to_string(), "Moderator".to_string()))].into(),
            );
            let chat = ChatOverlayConfig { style, avatars: true, badge_images: true, ..Default::default() };
            let m = crate::core::chat::ChatMessage {
                platform: crate::core::chat::Platform::Twitch,
                user: "PixelFox".into(),
                color: None,
                text: "that clutch was unreal".into(),
                badges: vec!["moderator/1".into()],
                event: false,
                at: SystemTime::now(),
                id: "1".into(),
                user_id: "1".into(),
                deleted: false,
                emotes: Vec::new(),
                extra: Default::default(),
            };
            let e = entry(&m, &chat, true).unwrap();
            let lk = look(&chat);
            let card = build_card(&e, &lk, &fonts, 560.0);
            let mut img = Img::new(620, (card.h + 2.0 * card.m) as usize + 10);
            img.blit(&card.img, 0.0, 0.0, 1.0);
            save(&img, &format!("chat_avatar_{style:?}"));
            let mut tm = WidgetConfig::new(WidgetKind::Timer);
            tm.style = style;
            let chat = tm.chat_cfg();
            let card = timer_card(&tm, &chat, &fonts, tm.width as f32, "Starting soon", "04:37", false, Some(0.08));
            let mut img = Img::new(tm.width as usize, tm.height as usize);
            img.blit(&card.img, 0.0, ((img.h as f32 - card.h) / 2.0).round() - card.m, 1.0);
            save(&img, &format!("timer_{style:?}"));
            let mut np = WidgetConfig::new(WidgetKind::NowPlaying);
            np.style = style;
            let chat = np.chat_cfg();
            let n = 64u32;
            let rgba = (0..n * n)
                .flat_map(|i| {
                    let (x, y) = (i % n, i / n);
                    [255 - (x * 2) as u8, 95 + (y * 2) as u8, 160 + x as u8, 255]
                })
                .collect();
            let track = crate::core::now_playing::Track {
                title: "Neon Harbor".into(),
                artist: "Lumen Drift".into(),
                art: (style != CardStyle::Minimal).then(|| Arc::new(chat_images::Frame { w: n, h: n, rgba, delay: 0.0 })),
                position: 74.0,
                duration: 214.0,
                playing: false,
                read_at: Instant::now(),
            };
            let card = np_card(&np, &chat, &fonts, np.width as f32, &track);
            let mut img = Img::new(np.width as usize, np.height as usize);
            img.blit(&card.img, 0.0, ((img.h as f32 - card.h) / 2.0).round() - card.m, 1.0);
            save(&img, &format!("np_{style:?}"));
        }
    }

    #[test]
    fn countdown_buttons() {
        let mut c = WidgetConfig::new(WidgetKind::Timer);
        c.countdown_secs = 300;
        assert_eq!(c.countdown_left(1_000), (300_000, false));
        c.timer_button("timer_start", 10_000);
        assert_eq!(c.countdown_left(70_000), (240_000, true));
        c.timer_button("timer_start", 70_000); // pause
        assert_eq!(c.countdown_left(999_000), (240_000, false));
        c.timer_button("timer_add", 80_000);
        assert_eq!(c.countdown_left(80_000).0, 300_000);
        c.timer_button("timer_take", 80_000);
        c.timer_button("timer_take", 80_000);
        assert_eq!(c.countdown_left(80_000).0, 180_000);
        c.timer_button("timer_start", 100_000);
        // Past zero: stays at zero and shows the end text.
        let face = timer_face(&c, 100_000 + 200_000).unwrap();
        assert_eq!((face.1.as_str(), face.2), ("Starting now!", true));
        c.end_text.clear();
        assert_eq!(timer_face(&c, 100_000 + 200_000).unwrap().1, "00:00");
        // Starting again after zero: the whole length.
        c.timer_button("timer_start", 400_000);
        c.timer_button("timer_start", 400_000);
        assert_eq!(c.countdown_left(400_000), (300_000, true));
        c.timer_button("timer_reset", 500_000);
        assert_eq!(c.countdown_left(900_000), (300_000, false));
        assert_eq!(timer_face(&c, 0).unwrap().1, "05:00");
        // The sheet never overwrites the buttons' state.
        let mut v = c.to_settings();
        v["timer_run_at"] = serde_json::json!(5);
        assert_eq!(c.with_settings(&v).timer_run_at, 0);
        assert_eq!((clock(59), clock(3725)), ("00:59".to_string(), "1:02:05".to_string()));
    }

    #[test]
    fn uptime() {
        let mut c = WidgetConfig::new(WidgetKind::Timer);
        c.timer_mode = TimerMode::Uptime;
        set_live_since(None);
        assert_eq!(timer_face(&c, 50_000).unwrap().1, "00:00");
        c.hide_offline = true;
        assert!(timer_face(&c, 50_000).is_none());
        set_live_since(Some(10_000));
        assert_eq!(timer_face(&c, 10_000 + 3_725_400).unwrap().1, "1:02:05");
        set_live_since(None);
    }

    #[test]
    fn cards_draw() {
        let Some(fonts) = Fonts::default_fonts() else {
            return;
        };
        let mut cfg = WidgetConfig::new(WidgetKind::Goal);
        cfg.goal_current = 37;
        for style in [CardStyle::Halo, CardStyle::Bubbles, CardStyle::Minimal] {
            cfg.style = style;
            let chat = cfg.chat_cfg();
            let card = goal_card(&cfg, &chat, &fonts, 0.74, cfg.width as f32);
            assert!(card.img.w <= cfg.width as usize + 1 && card.h > 20.0);
            assert!(card.img.px.iter().any(|p| p[3] > 0.5));
        }
        let alerts = WidgetConfig::new(WidgetKind::Alerts).chat_cfg();
        let e = test_entry("test_raid", &alerts).unwrap();
        let card = build_card(&e, &look(&alerts), &fonts, 800.0);
        assert!(card.w > 200.0 && card.w <= 800.0);
    }
}
