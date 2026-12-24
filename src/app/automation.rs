//! Automation rules (native; OBS Studio needs the Advanced Scene Switcher
//! plugin for this): when a window comes to the front, at a time of day,
//! when a scene goes live, while streaming / recording, or every N minutes
//! → run actions (the same ones hotkeys run), and optionally others when
//! the condition ends.

use crate::ui::widgets::Named;
use super::hotkeys::HotkeyAction;
use super::settings::settings_card;
use super::*;
use crate::ui::theme::*;
use egui::{vec2, RichText, Ui};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Trigger {
    /// The window in front: its title or program name contains this
    /// (any case).
    WindowFocused {
        matches: String,
    },
    /// Local time, once a day.
    TimeOfDay {
        hour: u8,
        minute: u8,
    },
    /// This scene is on Program.
    SceneActive {
        scene: String,
    },
    Streaming,
    Recording,
    /// Every N minutes (no "otherwise").
    Every {
        minutes: u32,
    },
    /// A chat message (Chat panel's channels) contains this (any case);
    /// fires for each one (no "otherwise").
    ChatMessage {
        contains: String,
    },
}

impl Trigger {
    fn label(&self) -> &'static str {
        match self {
            Trigger::WindowFocused { .. } => "A window is in front",
            Trigger::TimeOfDay { .. } => "Time of day",
            Trigger::SceneActive { .. } => "A scene is live",
            Trigger::Streaming => "While streaming",
            Trigger::Recording => "While recording",
            Trigger::Every { .. } => "Every N minutes",
            Trigger::ChatMessage { .. } => "A chat message contains",
        }
    }

    fn has_end(&self) -> bool {
        !matches!(
            self,
            Trigger::Every { .. } | Trigger::TimeOfDay { .. } | Trigger::ChatMessage { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Rule {
    pub enabled: bool,
    pub name: String,
    pub when: Trigger,
    pub then: Vec<HotkeyAction>,
    /// When the condition stops being true.
    #[serde(default)]
    pub otherwise: Vec<HotkeyAction>,
}

#[derive(Default)]
pub(crate) struct Automation {
    pub rules: Vec<Rule>,
    /// Each rule's condition at the last look (None: not looked yet, so a
    /// condition already true at startup doesn't fire).
    last: Vec<Option<bool>>,
    /// `Every` rules: when they fire next.
    due: Vec<Option<Instant>>,
    checked: Option<Instant>,
    /// Settings page: the rule being edited.
    editing: Option<usize>,
}

/// How often conditions are looked at.
const CHECK_EVERY: Duration = Duration::from_millis(250);

// ---- The window in front and the local time (Windows) --------------------

#[cfg(windows)]
mod sys {
    #[repr(C)]
    #[derive(Default)]
    pub struct SystemTime {
        pub year: u16,
        pub month: u16,
        pub day_of_week: u16,
        pub day: u16,
        pub hour: u16,
        pub minute: u16,
        pub second: u16,
        pub millis: u16,
    }
    #[link(name = "user32")]
    extern "system" {
        pub fn GetForegroundWindow() -> isize;
        pub fn GetWindowTextW(hwnd: isize, text: *mut u16, max: i32) -> i32;
        pub fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        pub fn QueryFullProcessImageNameW(
            process: isize,
            flags: u32,
            name: *mut u16,
            size: *mut u32,
        ) -> i32;
        pub fn CloseHandle(handle: isize) -> i32;
        pub fn GetLocalTime(time: *mut SystemTime);
    }
    pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
}

/// Title, program file name and process id of the window in front.
#[cfg(windows)]
fn foreground_window() -> Option<(String, String, u32)> {
    use sys::*;
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd == 0 {
            return None;
        }
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
        let title = String::from_utf16_lossy(&buf[..n]);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let mut exe = String::new();
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process != 0 {
            let mut name = [0u16; 1024];
            let mut size = name.len() as u32;
            if QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut size) != 0 {
                let path = String::from_utf16_lossy(&name[..size as usize]);
                exe = path
                    .rsplit(['\\', '/'])
                    .next()
                    .unwrap_or_default()
                    .to_string();
            }
            CloseHandle(process);
        }
        Some((title, exe, pid))
    }
}

#[cfg(not(windows))]
fn foreground_window() -> Option<(String, String, u32)> {
    None
}

/// Local (hour, minute).
#[cfg(windows)]
pub(super) fn local_time() -> (u8, u8) {
    let mut t = sys::SystemTime::default();
    unsafe { sys::GetLocalTime(&mut t) };
    (t.hour as u8, t.minute as u8)
}

#[cfg(not(windows))]
pub(super) fn local_time() -> (u8, u8) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    (((secs / 3600) % 24) as u8, ((secs / 60) % 60) as u8)
}

impl ObsNextApp {
    /// Look at the rules' conditions and run what changed (once per frame).
    pub(super) fn automation_tick(&mut self) {
        if self
            .automation
            .checked
            .is_some_and(|t| t.elapsed() < CHECK_EVERY)
        {
            return;
        }
        self.automation.checked = Some(Instant::now());
        let n = self.automation.rules.len();
        self.automation.last.resize(n, None);
        self.automation.due.resize(n, None);

        let needs_window = self
            .automation
            .rules
            .iter()
            .any(|r| r.enabled && matches!(r.when, Trigger::WindowFocused { .. }));
        let window = if needs_window {
            foreground_window()
        } else {
            None
        };
        // OBS Next itself in front (e.g. clicking around in it while a game
        // runs): window rules keep their state instead of flipping.
        let own_window = window
            .as_ref()
            .is_some_and(|(_, _, pid)| *pid == std::process::id());
        let now = local_time();
        let program = self
            .compositor
            .program_scene
            .and_then(|i| self.compositor.scenes.get(i))
            .map(|s| s.name.clone());
        let streaming = self.is_streaming();
        let recording = self.record_started.is_some();

        let mut run: Vec<HotkeyAction> = Vec::new();
        for i in 0..n {
            let rule = &self.automation.rules[i];
            if !rule.enabled {
                self.automation.last[i] = None;
                self.automation.due[i] = None;
                continue;
            }
            if own_window && matches!(rule.when, Trigger::WindowFocused { .. }) {
                continue;
            }
            let on = match &rule.when {
                Trigger::WindowFocused { matches } => {
                    let m = matches.trim().to_lowercase();
                    !m.is_empty()
                        && window.as_ref().is_some_and(|(title, exe, _)| {
                            title.to_lowercase().contains(&m) || exe.to_lowercase().contains(&m)
                        })
                }
                Trigger::TimeOfDay { hour, minute } => now == (*hour, *minute),
                Trigger::SceneActive { scene } => program.as_deref() == Some(scene.as_str()),
                Trigger::ChatMessage { .. } => false,
                Trigger::Streaming => streaming,
                Trigger::Recording => recording,
                Trigger::Every { minutes } => {
                    let period = Duration::from_secs(u64::from((*minutes).max(1)) * 60);
                    match self.automation.due[i] {
                        None => {
                            self.automation.due[i] = Some(Instant::now() + period);
                            false
                        }
                        Some(t) if Instant::now() >= t => {
                            self.automation.due[i] = Some(Instant::now() + period);
                            run.extend(rule.then.iter().cloned());
                            false
                        }
                        Some(_) => false,
                    }
                }
            };
            if matches!(rule.when, Trigger::Every { .. }) {
                continue;
            }
            if let Trigger::ChatMessage { contains } = &rule.when {
                let want = contains.trim().to_lowercase();
                if !want.is_empty() {
                    for m in &self.chat.fresh {
                        if m.text.to_lowercase().contains(&want) {
                            run.extend(rule.then.iter().cloned());
                        }
                    }
                }
                continue;
            }
            match self.automation.last[i] {
                Some(false) if on => run.extend(rule.then.iter().cloned()),
                Some(true) if !on && rule.when.has_end() => {
                    run.extend(rule.otherwise.iter().cloned())
                }
                _ => {}
            }
            self.automation.last[i] = Some(on);
        }
        for action in run {
            match &action {
                // Rules switch Program, also in Studio Mode (a scene hotkey
                // there stages Preview, like OBS).
                HotkeyAction::SwitchScene(name) => {
                    if let Some(i) = self.compositor.scenes.iter().position(|s| &s.name == name) {
                        if self.compositor.program_scene != Some(i) {
                            self.compositor.set_program(i);
                            if !self.studio_mode {
                                self.preview_scene = Some(i);
                            }
                            self.selected_source = None;
                        }
                    }
                }
                _ => self.run_hotkey(&action, true),
            }
        }
    }

    // ---- Settings → Automation -------------------------------------------

    pub(super) fn automation_settings(&mut self, ui: &mut Ui) {
        let mut changed = false;
        let scenes: Vec<String> = self
            .compositor
            .scenes
            .iter()
            .map(|s| s.name.clone())
            .collect();
        let mut channels: Vec<String> = Vec::new();
        for s in &self.mixer.sources {
            if !channels.contains(&s.name) {
                channels.push(s.name.clone());
            }
        }
        settings_card(ui, "Rules", |ui| {
            ui.label(
                RichText::new(
                    "When something happens, OBS Next does something: switch scenes, show or hide \
                     sources, start or stop outputs, mute channels, take a screenshot… Rules are \
                     checked four times a second.",
                )
                .color(TEXT_DIM),
            );
            ui.add_space(8.0);
            let mut remove = None;
            let mut toggle_edit = None;
            for (i, rule) in self.automation.rules.iter_mut().enumerate() {
                let open = self.automation.editing == Some(i);
                egui::Frame::new()
                    .fill(SURFACE)
                    .stroke(egui::Stroke::new(1.0, BORDER))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            changed |= ui.checkbox(&mut rule.enabled, "").changed();
                            ui.label(RichText::new(&rule.name).font(font_sb(14.0)).color(TEXT));
                            ui.label(RichText::new(summary(rule)).color(TEXT_DIM));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button("Remove").clicked() {
                                        remove = Some(i);
                                    }
                                    if ui.button(if open { "Done" } else { "Edit" }).clicked() {
                                        toggle_edit = Some(i);
                                    }
                                },
                            );
                        });
                        if open {
                            ui.add_space(6.0);
                            changed |= rule_editor(ui, i, rule, &scenes, &channels);
                        }
                    });
                ui.add_space(6.0);
            }
            if let Some(i) = toggle_edit {
                self.automation.editing = if self.automation.editing == Some(i) {
                    None
                } else {
                    Some(i)
                };
            }
            if let Some(i) = remove {
                self.automation.rules.remove(i);
                self.automation.last.clear();
                self.automation.due.clear();
                self.automation.editing = None;
                changed = true;
            }
            if ui.button("+ Add rule").clicked() {
                self.automation.rules.push(Rule {
                    enabled: true,
                    name: format!("Rule {}", self.automation.rules.len() + 1),
                    when: Trigger::WindowFocused {
                        matches: String::new(),
                    },
                    then: Vec::new(),
                    otherwise: Vec::new(),
                });
                self.automation.editing = Some(self.automation.rules.len() - 1);
                changed = true;
            }
        });
        ui.add_space(14.0);
        settings_card(ui, "Ideas", |ui| {
            for line in [
                "Game in front → switch to the Gameplay scene; otherwise → back to Just Chatting.",
                "While recording → show a \"REC\" overlay source; otherwise → hide it.",
                "Every 15 minutes → save the replay buffer.",
                "At 21:00 → switch to the Ending scene.",
            ] {
                ui.label(RichText::new(format!("•  {line}")).color(TEXT_DIM));
            }
        });
        if changed {
            self.save_settings_quietly();
        }
    }
}

fn summary(rule: &Rule) -> String {
    let when = match &rule.when {
        Trigger::WindowFocused { matches } => format!("when \"{matches}\" is in front"),
        Trigger::TimeOfDay { hour, minute } => format!("at {hour:02}:{minute:02}"),
        Trigger::SceneActive { scene } => format!("when {scene} is live"),
        Trigger::Streaming => "while streaming".into(),
        Trigger::Recording => "while recording".into(),
        Trigger::Every { minutes } => format!("every {minutes} min"),
        Trigger::ChatMessage { contains } => format!("when chat says \"{contains}\""),
    };
    format!(
        "{when} → {} action{}",
        rule.then.len(),
        if rule.then.len() == 1 { "" } else { "s" }
    )
}

/// Editor for one rule. Returns true if anything changed.
fn rule_editor(
    ui: &mut Ui,
    i: usize,
    rule: &mut Rule,
    scenes: &[String],
    channels: &[String],
) -> bool {
    let mut changed = false;
    egui::Grid::new(("rule_grid", i))
        .num_columns(2)
        .spacing(vec2(14.0, 8.0))
        .show(ui, |ui| {
            ui.label(RichText::new("Name").color(TEXT_DIM));
            changed |= ui
                .add(egui::TextEdit::singleline(&mut rule.name).desired_width(260.0)).named("Name")
                .lost_focus();
            ui.end_row();

            ui.label(RichText::new("When").color(TEXT_DIM));
            ui.vertical(|ui| {
                egui::ComboBox::from_id_salt(("rule_when", i))
                    .width(220.0)
                    .selected_text(rule.when.label())
                    .show_ui(ui, |ui| {
                        let first_scene = scenes.first().cloned().unwrap_or_default();
                        for t in [
                            Trigger::WindowFocused {
                                matches: String::new(),
                            },
                            Trigger::SceneActive { scene: first_scene },
                            Trigger::Streaming,
                            Trigger::Recording,
                            Trigger::TimeOfDay {
                                hour: 21,
                                minute: 0,
                            },
                            Trigger::Every { minutes: 15 },
                            Trigger::ChatMessage {
                                contains: "!".into(),
                            },
                        ] {
                            let same =
                                std::mem::discriminant(&t) == std::mem::discriminant(&rule.when);
                            if ui.selectable_label(same, t.label()).clicked() && !same {
                                rule.when = t;
                                changed = true;
                            }
                        }
                    }).named("When");
                match &mut rule.when {
                    Trigger::WindowFocused { matches } => {
                        changed |= ui
                            .add(
                                egui::TextEdit::singleline(matches)
                                    .hint_text("Part of the title or program, e.g. cod.exe")
                                    .desired_width(260.0),
                            ).named("Window title or program")
                            .changed();
                    }
                    Trigger::SceneActive { scene } => {
                        changed |= pick(ui, "Scene", ("rule_scene", i), scene, scenes);
                    }
                    Trigger::TimeOfDay { hour, minute } => {
                        ui.horizontal(|ui| {
                            changed |= ui
                                .add(egui::DragValue::new(hour).range(0..=23).prefix("hour ")).named("Hour")
                                .changed();
                            changed |= ui
                                .add(egui::DragValue::new(minute).range(0..=59).prefix("min ")).named("Minute")
                                .changed();
                        });
                    }
                    Trigger::Every { minutes } => {
                        changed |= ui
                            .add(egui::DragValue::new(minutes).range(1..=1440).suffix(" min")).named("Every (minutes)")
                            .changed();
                    }
                    Trigger::ChatMessage { contains } => {
                        changed |= ui
                            .add(
                                egui::TextEdit::singleline(contains)
                                    .hint_text("e.g. !brb (Twitch / Kick chat, Settings → Chat)")
                                    .desired_width(260.0),
                            ).named("Message contains")
                            .changed();
                    }
                    Trigger::Streaming | Trigger::Recording => {}
                }
            });
            ui.end_row();

            ui.label(RichText::new("Then").color(TEXT_DIM));
            changed |= action_list(ui, ("then", i), &mut rule.then, scenes, channels);
            ui.end_row();

            if rule.when.has_end() {
                ui.label(RichText::new("Otherwise").color(TEXT_DIM))
                    .on_hover_text("When the condition stops being true");
                changed |= action_list(ui, ("otherwise", i), &mut rule.otherwise, scenes, channels);
                ui.end_row();
            }
        });
    changed
}

/// A combo box over `options` (keeps a value that's gone, e.g. a renamed
/// scene, shown as it is).
fn pick(
    ui: &mut Ui,
    label: &str,
    id: impl std::hash::Hash,
    value: &mut String,
    options: &[String],
) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .width(220.0)
        .selected_text(value.as_str())
        .show_ui(ui, |ui| {
            for o in options {
                if ui.selectable_label(o == value, o).clicked() && o != value {
                    *value = o.clone();
                    changed = true;
                }
            }
        }).named(label);
    changed
}

/// Kinds of action a rule can run (the hotkey actions that make sense
/// without a key being held).
fn action_kinds(scene: &str, channel: &str) -> Vec<HotkeyAction> {
    vec![
        HotkeyAction::SwitchScene(scene.into()),
        HotkeyAction::ShowSource {
            scene: scene.into(),
            source: String::new(),
        },
        HotkeyAction::HideSource {
            scene: scene.into(),
            source: String::new(),
        },
        HotkeyAction::StartStream,
        HotkeyAction::StopStream,
        HotkeyAction::StartRecord,
        HotkeyAction::StopRecord,
        HotkeyAction::PauseRecord,
        HotkeyAction::UnpauseRecord,
        HotkeyAction::StartReplay,
        HotkeyAction::StopReplay,
        HotkeyAction::SaveReplay,
        HotkeyAction::Mute(channel.into()),
        HotkeyAction::Unmute(channel.into()),
        HotkeyAction::Screenshot,
        HotkeyAction::ToggleStudioMode,
    ]
}

fn kind_label(a: &HotkeyAction) -> &'static str {
    match a {
        HotkeyAction::SwitchScene(_) => "Switch scene",
        HotkeyAction::ShowSource { .. } => "Show source",
        HotkeyAction::HideSource { .. } => "Hide source",
        HotkeyAction::StartStream => "Start streaming",
        HotkeyAction::StopStream => "Stop streaming",
        HotkeyAction::StartRecord => "Start recording",
        HotkeyAction::StopRecord => "Stop recording",
        HotkeyAction::PauseRecord => "Pause recording",
        HotkeyAction::UnpauseRecord => "Resume recording",
        HotkeyAction::StartReplay => "Start replay buffer",
        HotkeyAction::StopReplay => "Stop replay buffer",
        HotkeyAction::SaveReplay => "Save replay",
        HotkeyAction::Mute(_) => "Mute",
        HotkeyAction::Unmute(_) => "Unmute",
        HotkeyAction::Screenshot => "Screenshot",
        HotkeyAction::ToggleStudioMode => "Toggle Studio Mode",
        _ => "Other",
    }
}

fn action_list(
    ui: &mut Ui,
    id: (&str, usize),
    list: &mut Vec<HotkeyAction>,
    scenes: &[String],
    channels: &[String],
) -> bool {
    let mut changed = false;
    let scene0 = scenes.first().cloned().unwrap_or_default();
    let channel0 = channels.first().cloned().unwrap_or_default();
    ui.vertical(|ui| {
        let mut remove = None;
        for (k, a) in list.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt((id, k, "kind"))
                    .width(170.0)
                    .selected_text(kind_label(a))
                    .show_ui(ui, |ui| {
                        for kind in action_kinds(&scene0, &channel0) {
                            let same = std::mem::discriminant(&kind) == std::mem::discriminant(a);
                            if ui.selectable_label(same, kind_label(&kind)).clicked() && !same {
                                *a = kind;
                                changed = true;
                            }
                        }
                    }).named("Action");
                match a {
                    HotkeyAction::SwitchScene(scene) => {
                        changed |= pick(ui, "Scene", (id, k, "scene"), scene, scenes);
                    }
                    HotkeyAction::ShowSource { scene, source }
                    | HotkeyAction::HideSource { scene, source } => {
                        changed |= pick(ui, "Scene", (id, k, "scene"), scene, scenes);
                        changed |= ui
                            .add(
                                egui::TextEdit::singleline(source)
                                    .hint_text("Source name")
                                    .desired_width(150.0),
                            ).named("Source")
                            .changed();
                    }
                    HotkeyAction::Mute(c) | HotkeyAction::Unmute(c) => {
                        changed |= pick(ui, "Audio channel", (id, k, "channel"), c, channels);
                    }
                    _ => {}
                }
                if ui
                    .small_button("Remove")
                    .on_hover_text("Remove this action")
                    .clicked()
                {
                    remove = Some(k);
                }
            });
        }
        if let Some(k) = remove {
            list.remove(k);
            changed = true;
        }
        if ui.small_button("+ Action").clicked() {
            list.push(HotkeyAction::SwitchScene(scene0.clone()));
            changed = true;
        }
    });
    changed
}
