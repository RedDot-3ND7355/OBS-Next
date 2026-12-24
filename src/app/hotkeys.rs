//! Hotkey actions and the Settings → Hotkeys page.

use super::settings::settings_card;
use super::*;
use crate::core::hotkeys::{vk_from_egui, Combo, HotkeyEngine};
use crate::ui::theme::*;
use egui::{vec2, RichText, Ui};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum HotkeyAction {
    StartStream,
    StopStream,
    StartRecord,
    StopRecord,
    PauseRecord,
    UnpauseRecord,
    /// Continue the recording in a new file.
    SplitRecord,
    StartReplay,
    StopReplay,
    SaveReplay,
    ToggleStudioMode,
    Transition,
    /// PNG of Program.
    Screenshot,
    SwitchScene(String),
    Mute(String),
    Unmute(String),
    /// Unmuted only while held.
    PushToTalk(String),
    /// Muted only while held.
    PushToMute(String),
    ShowSource {
        scene: String,
        source: String,
    },
    HideSource {
        scene: String,
        source: String,
    },
}

impl HotkeyAction {
    fn label(&self) -> String {
        match self {
            HotkeyAction::StartStream => "Start streaming".into(),
            HotkeyAction::StopStream => "Stop streaming".into(),
            HotkeyAction::StartRecord => "Start recording".into(),
            HotkeyAction::StopRecord => "Stop recording".into(),
            HotkeyAction::PauseRecord => "Pause recording".into(),
            HotkeyAction::UnpauseRecord => "Resume recording".into(),
            HotkeyAction::SplitRecord => "Split recording file".into(),
            HotkeyAction::StartReplay => "Start replay buffer".into(),
            HotkeyAction::StopReplay => "Stop replay buffer".into(),
            HotkeyAction::SaveReplay => "Save replay".into(),
            HotkeyAction::ToggleStudioMode => "Toggle Studio Mode".into(),
            HotkeyAction::Transition => "Transition (Studio Mode)".into(),
            HotkeyAction::Screenshot => "Screenshot of Program".into(),
            HotkeyAction::SwitchScene(s) => format!("Switch to {s}"),
            HotkeyAction::Mute(c) => format!("Mute {c}"),
            HotkeyAction::Unmute(c) => format!("Unmute {c}"),
            HotkeyAction::PushToTalk(c) => format!("Push-to-talk {c}"),
            HotkeyAction::PushToMute(c) => format!("Push-to-mute {c}"),
            HotkeyAction::ShowSource { source, .. } => format!("Show {source}"),
            HotkeyAction::HideSource { source, .. } => format!("Hide {source}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Binding {
    pub action: HotkeyAction,
    pub combo: Combo,
}

/// Hotkey state owned by the app.
#[derive(Default)]
pub(crate) struct Hotkeys {
    pub bindings: Vec<Binding>,
    engine: Option<HotkeyEngine>,
    /// Row waiting for a key press in Settings.
    capturing: Option<HotkeyAction>,
}

impl ObsNextApp {
    /// Start the poller once, keep its combo list in sync, run actions.
    pub(super) fn hotkeys_tick(&mut self, ctx: &Context) {
        if self.hotkeys.engine.is_none() {
            let ctx = ctx.clone();
            self.hotkeys.engine = Some(HotkeyEngine::start(move || ctx.request_repaint()));
        }
        let Some(engine) = &self.hotkeys.engine else {
            return;
        };
        engine.set(self.hotkeys.bindings.iter().map(|b| b.combo).collect());
        // Also while typing into a source (Interact): keys are for it.
        engine.paused.store(
            self.hotkeys.capturing.is_some() || self.interact.is_some(),
            std::sync::atomic::Ordering::Relaxed,
        );
        for (i, pressed) in engine.events() {
            let Some(action) = self.hotkeys.bindings.get(i).map(|b| b.action.clone()) else {
                continue;
            };
            self.run_hotkey(&action, pressed);
        }
    }

    /// Mute / unmute every channel with this name (two can share one, e.g.
    /// an audio device and a capture source both called "game"; hotkeys
    /// address channels by name).
    fn set_muted(&mut self, channel: &str, muted: bool) {
        for src in self.mixer.sources.iter_mut().filter(|s| s.name == channel) {
            if src.muted != muted {
                src.muted = muted;
                src.sync_gain();
                self.mixer_dirty = true;
            }
        }
    }

    pub(super) fn run_hotkey(&mut self, action: &HotkeyAction, pressed: bool) {
        // Hold-type actions react to both edges; the rest to presses.
        match action {
            HotkeyAction::PushToTalk(c) => return self.set_muted(c, !pressed),
            HotkeyAction::PushToMute(c) => return self.set_muted(c, pressed),
            _ if !pressed => return,
            _ => {}
        }
        let busy_stream = self.is_streaming();
        let busy_record = self.record_started.is_some();
        match action {
            HotkeyAction::StartStream if !busy_stream => self.toggle_streaming(),
            HotkeyAction::StopStream if busy_stream => self.toggle_streaming(),
            HotkeyAction::StartRecord if !busy_record => self.toggle_recording(),
            HotkeyAction::StopRecord if busy_record => self.toggle_recording(),
            HotkeyAction::PauseRecord if busy_record && !self.is_record_paused() => {
                self.toggle_record_pause()
            }
            HotkeyAction::UnpauseRecord if self.is_record_paused() => self.toggle_record_pause(),
            HotkeyAction::SplitRecord if busy_record => self.split_recording(),
            HotkeyAction::StartReplay if self.replay_started.is_none() => {
                self.toggle_replay_buffer()
            }
            HotkeyAction::StopReplay if self.replay_started.is_some() => {
                self.toggle_replay_buffer()
            }
            HotkeyAction::SaveReplay => self.save_replay(),
            HotkeyAction::ToggleStudioMode => {
                let on = !self.studio_mode;
                self.set_studio_mode(on);
            }
            HotkeyAction::Transition if self.studio_mode => self.transition(),
            HotkeyAction::Screenshot => self.take_screenshot(),
            HotkeyAction::SwitchScene(name) => {
                if let Some(i) = self.compositor.scenes.iter().position(|s| &s.name == name) {
                    // Like OBS: in Studio Mode it picks the Preview scene.
                    if self.studio_mode {
                        self.preview_scene = Some(i);
                    } else {
                        self.compositor.set_program(i);
                        self.preview_scene = Some(i);
                    }
                    self.selected_source = None;
                }
            }
            HotkeyAction::Mute(c) => self.set_muted(c, true),
            HotkeyAction::Unmute(c) => self.set_muted(c, false),
            HotkeyAction::ShowSource { scene, source }
            | HotkeyAction::HideSource { scene, source } => {
                let show = matches!(action, HotkeyAction::ShowSource { .. });
                if let Some(s) = self.compositor.scenes.iter_mut().find(|s| &s.name == scene) {
                    for it in s.items.iter_mut().filter(|it| &it.source.name == source) {
                        it.visible = show;
                    }
                }
            }
            _ => {}
        }
    }

    fn binding_for(&self, action: &HotkeyAction) -> Option<Combo> {
        self.hotkeys
            .bindings
            .iter()
            .find(|b| &b.action == action)
            .map(|b| b.combo)
    }

    fn bind(&mut self, action: HotkeyAction, combo: Option<Combo>) {
        self.hotkeys.bindings.retain(|b| b.action != action);
        if let Some(combo) = combo {
            // Push-to-talk starts muted (it only opens while held).
            if let HotkeyAction::PushToTalk(c) = &action {
                let c = c.clone();
                self.set_muted(&c, true);
            }
            self.hotkeys.bindings.push(Binding { action, combo });
        }
        self.save_settings_quietly();
    }

    /// One row: action name, current keys (click to rebind), clear.
    fn hotkey_row(&mut self, ui: &mut Ui, action: HotkeyAction) {
        let capturing = self.hotkeys.capturing.as_ref() == Some(&action);
        let current = self.binding_for(&action);
        ui.label(RichText::new(action.label()).color(TEXT_DIM));
        ui.horizontal(|ui| {
            let text = if capturing {
                RichText::new("Press keys…  (Esc to cancel)").color(ACCENT)
            } else {
                match current {
                    Some(c) => RichText::new(c.label()).color(TEXT),
                    None => RichText::new("Not set").color(MUTED),
                }
            };
            if ui
                .add_sized(
                    vec2(240.0, 28.0),
                    egui::Button::new(text).selected(capturing),
                )
                .on_hover_text("Click, then press a key combination or a mouse side button")
                .clicked()
            {
                self.hotkeys.capturing = if capturing {
                    None
                } else {
                    Some(action.clone())
                };
            }
            if current.is_some() && ui.small_button("×").on_hover_text("Clear").clicked() {
                self.bind(action.clone(), None);
            }
        });
        ui.end_row();

        if capturing {
            // Read the next key / side button pressed in the UI.
            let picked = ui.input(|i| {
                for e in &i.events {
                    match e {
                        egui::Event::Key {
                            key: egui::Key::Escape,
                            pressed: true,
                            ..
                        } => return Some(None),
                        egui::Event::Key {
                            key,
                            pressed: true,
                            modifiers,
                            ..
                        } => {
                            if let Some(vk) = vk_from_egui(*key) {
                                return Some(Some(Combo {
                                    vk,
                                    ctrl: modifiers.ctrl,
                                    shift: modifiers.shift,
                                    alt: modifiers.alt,
                                    win: false,
                                }));
                            }
                        }
                        egui::Event::PointerButton {
                            button,
                            pressed: true,
                            modifiers,
                            ..
                        } => {
                            let vk = match button {
                                egui::PointerButton::Extra1 => 0x05,
                                egui::PointerButton::Extra2 => 0x06,
                                egui::PointerButton::Middle => 0x04,
                                _ => continue,
                            };
                            return Some(Some(Combo {
                                vk,
                                ctrl: modifiers.ctrl,
                                shift: modifiers.shift,
                                alt: modifiers.alt,
                                win: false,
                            }));
                        }
                        _ => {}
                    }
                }
                None
            });
            match picked {
                Some(Some(combo)) => {
                    self.hotkeys.capturing = None;
                    self.bind(action, Some(combo));
                }
                Some(None) => self.hotkeys.capturing = None,
                None => {}
            }
        }
    }

    pub(super) fn hotkeys_settings(&mut self, ui: &mut Ui) {
        let grid = |app: &mut Self, ui: &mut Ui, id: &str, actions: Vec<HotkeyAction>| {
            egui::Grid::new(id)
                .num_columns(2)
                .spacing(vec2(18.0, 8.0))
                .min_col_width(220.0)
                .show(ui, |ui| {
                    for a in actions {
                        app.hotkey_row(ui, a);
                    }
                });
        };

        settings_card(ui, "Hotkeys", |ui| {
            ui.label(
                RichText::new(
                    "Work everywhere, even while a game has focus, and never block the key from the game. \
                     Click a box, then press keys (or a mouse side button).",
                )
                .color(TEXT_DIM),
            );
        });
        ui.add_space(14.0);

        settings_card(ui, "General", |ui| {
            grid(
                self,
                ui,
                "hk_general",
                vec![
                    HotkeyAction::StartStream,
                    HotkeyAction::StopStream,
                    HotkeyAction::StartRecord,
                    HotkeyAction::StopRecord,
                    HotkeyAction::PauseRecord,
                    HotkeyAction::UnpauseRecord,
                    HotkeyAction::SplitRecord,
                    HotkeyAction::StartReplay,
                    HotkeyAction::StopReplay,
                    HotkeyAction::SaveReplay,
                    HotkeyAction::ToggleStudioMode,
                    HotkeyAction::Transition,
                    HotkeyAction::Screenshot,
                ],
            );
        });
        ui.add_space(14.0);

        let scenes: Vec<String> = self
            .compositor
            .scenes
            .iter()
            .map(|s| s.name.clone())
            .collect();
        settings_card(ui, "Scenes", |ui| {
            grid(
                self,
                ui,
                "hk_scenes",
                scenes
                    .iter()
                    .cloned()
                    .map(HotkeyAction::SwitchScene)
                    .collect(),
            );
        });
        ui.add_space(14.0);

        // Each name once: hotkeys address channels by name, so channels that
        // share one share its hotkeys (and two headers with one name would
        // clash).
        let mut channels: Vec<(String, usize)> = Vec::new();
        for s in &self.mixer.sources {
            match channels.iter_mut().find(|(n, _)| *n == s.name) {
                Some((_, count)) => *count += 1,
                None => channels.push((s.name.clone(), 1)),
            }
        }
        settings_card(ui, "Audio", |ui| {
            for (c, count) in &channels {
                let label = if *count > 1 {
                    format!("{c}  ({count} channels)")
                } else {
                    c.clone()
                };
                egui::CollapsingHeader::new(RichText::new(label).color(TEXT))
                    .id_salt(("hk_audio", c))
                    .show(ui, |ui| {
                        grid(
                            self,
                            ui,
                            &format!("hk_audio_{c}"),
                            vec![
                                HotkeyAction::PushToTalk(c.clone()),
                                HotkeyAction::PushToMute(c.clone()),
                                HotkeyAction::Mute(c.clone()),
                                HotkeyAction::Unmute(c.clone()),
                            ],
                        );
                    });
            }
        });
        ui.add_space(14.0);

        let sources: Vec<(String, Vec<String>)> = self
            .compositor
            .scenes
            .iter()
            .map(|s| {
                let mut names: Vec<String> = Vec::new();
                for it in &s.items {
                    if !names.contains(&it.source.name) {
                        names.push(it.source.name.clone());
                    }
                }
                (s.name.clone(), names)
            })
            .collect();
        settings_card(ui, "Sources", |ui| {
            for (scene, names) in &sources {
                egui::CollapsingHeader::new(RichText::new(scene).color(TEXT))
                    .id_salt(("hk_sources", scene))
                    .show(ui, |ui| {
                        let mut actions = Vec::new();
                        for n in names {
                            actions.push(HotkeyAction::ShowSource {
                                scene: scene.clone(),
                                source: n.clone(),
                            });
                            actions.push(HotkeyAction::HideSource {
                                scene: scene.clone(),
                                source: n.clone(),
                            });
                        }
                        grid(self, ui, &format!("hk_src_{scene}"), actions);
                    });
            }
        });
    }
}
