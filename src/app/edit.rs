//! Undo / redo, copy / paste (sources, transforms, filters) and the editing
//! keyboard shortcuts.
//!
//! Undo works on snapshots of the scenes and groups (`undo_snapshot`):
//! a few times a second, once nothing is being dragged or typed, the
//! current layout is compared with the last one and the old one is kept
//! if it changed. Undoing restores a snapshot in place (`restore_snapshot`),
//! keeping sources that still match running.

use super::*;
use crate::core::capture::{CaptureKind, ObsFilter};
use crate::core::transform::Transform;
use egui::{Key, Modifiers};

/// Snapshots kept for undo.
const UNDO_DEPTH: usize = 60;
/// How often to look for a finished edit.
const UNDO_CHECK: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(crate) struct UndoState {
    undo: Vec<String>,
    redo: Vec<String>,
    /// The layout as of the last check.
    last: Option<String>,
    checked: Option<Instant>,
    /// Collection the stacks belong to (switching collections clears them).
    collection: String,
}

/// What Copy put aside.
#[derive(Default)]
pub(crate) struct Clipboard {
    /// An inactive copy of the source (pasted as a new copy each time).
    source: Option<ClipSource>,
    /// A transform (`None` inside: "fit to canvas").
    transform: Option<Option<Transform>>,
    filters: Vec<ObsFilter>,
    /// Text for the system clipboard, put there on the next frame.
    pending_text: Option<String>,
}

pub(crate) struct ClipSource {
    source: CaptureSource,
    visible: bool,
    transform: Option<Transform>,
    blend: crate::core::gpu::BlendMode,
    scale_filter: crate::core::video::ScaleFilter,
}

/// Text put on the system clipboard when a source is copied: pasting it
/// back (Ctrl+V) pastes the source.
fn clip_marker(name: &str) -> String {
    format!("OBS Next source: {name}")
}

impl Clipboard {
    pub fn has_source(&self) -> bool {
        self.source.is_some()
    }
    pub fn has_transform(&self) -> bool {
        self.transform.is_some()
    }
    pub fn has_filters(&self) -> bool {
        !self.filters.is_empty()
    }
}

impl ObsNextApp {
    /// Keep the undo history up to date (call once per frame).
    pub(super) fn undo_tick(&mut self, ctx: &Context) {
        if let Some(text) = self.clip.pending_text.take() {
            ctx.copy_text(text);
        }
        if self.undo.collection != self.collection_name {
            self.undo = UndoState {
                collection: self.collection_name.clone(),
                ..Default::default()
            };
        }
        let busy = ctx.input(|i| i.pointer.any_down()) || ctx.wants_keyboard_input();
        if busy || self.undo.checked.is_some_and(|t| t.elapsed() < UNDO_CHECK) {
            return;
        }
        self.capture_undo();
    }

    /// Note the current layout; an edit since the last one goes on the
    /// undo stack.
    fn capture_undo(&mut self) {
        self.undo.checked = Some(Instant::now());
        let Some(now) = self.undo_snapshot() else {
            return;
        };
        match self.undo.last.take() {
            Some(prev) if prev != now => {
                self.undo.undo.push(prev);
                if self.undo.undo.len() > UNDO_DEPTH {
                    self.undo.undo.remove(0);
                }
                self.undo.redo.clear();
            }
            _ => {}
        }
        self.undo.last = Some(now);
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.undo.undo.is_empty()
    }

    pub(super) fn can_redo(&self) -> bool {
        !self.undo.redo.is_empty()
    }

    pub(super) fn undo(&mut self) {
        self.capture_undo();
        let Some(prev) = self.undo.undo.pop() else {
            self.notify("Nothing to undo");
            return;
        };
        if let Some(cur) = self.undo.last.take() {
            self.undo.redo.push(cur);
        }
        if self.restore_snapshot(&prev) {
            self.notify("Undone");
        }
        self.undo.last = self.undo_snapshot();
    }

    pub(super) fn redo(&mut self) {
        self.capture_undo();
        let Some(next) = self.undo.redo.pop() else {
            self.notify("Nothing to redo");
            return;
        };
        if let Some(cur) = self.undo.last.take() {
            self.undo.undo.push(cur);
        }
        if self.restore_snapshot(&next) {
            self.notify("Redone");
        }
        self.undo.last = self.undo_snapshot();
    }

    /// The selected item of the scene being edited.
    fn selected_item(&self) -> Option<(usize, usize)> {
        let scene = self.edit_scene_index()?;
        let j = self.selected_source?;
        (j < self.compositor.scenes.get(scene)?.items.len()).then_some((scene, j))
    }

    pub(super) fn copy_source(&mut self) {
        let Some((scene, j)) = self.selected_item() else {
            self.notify("Select a source to copy");
            return;
        };
        let it = &self.compositor.scenes[scene].items[j];
        let name = it.source.name.clone();
        self.clip.source = Some(ClipSource {
            source: it.source.duplicate(name.clone()),
            visible: it.visible,
            transform: it.transform,
            blend: it.blend,
            scale_filter: it.scale_filter,
        });
        self.clip.pending_text = Some(clip_marker(&name));
        self.notify(format!("Copied \"{name}\""));
    }

    /// Paste the copied source into the scene being edited, above the
    /// selected one (a new copy each time, with its own settings).
    pub(super) fn paste_source(&mut self) {
        let Some(scene) = self.edit_scene_index() else {
            return;
        };
        let Some(clip) = &self.clip.source else {
            self.notify("Nothing to paste: copy a source first");
            return;
        };
        let Some(target) = self.compositor.scenes.get(scene) else {
            return;
        };
        // A scene can't contain itself.
        if let CaptureKind::Scene { name } = &clip.source.kind {
            if *name == target.name {
                self.notify("A scene can't be pasted into itself");
                return;
            }
        }
        let name = unique_name(
            &clip.source.name,
            target.items.iter().map(|it| it.source.name.as_str()),
        );
        let mut source = clip.source.duplicate(name.clone());
        if source.kind.is_local() {
            let _ = source.start();
        }
        let item = crate::core::composite::SceneItem {
            source,
            visible: clip.visible,
            locked: false,
            transform: clip.transform,
            blend: clip.blend,
            scale_filter: clip.scale_filter,
            keep_loaded: false,
        };
        let s = &mut self.compositor.scenes[scene];
        let at = self
            .selected_source
            .map(|j| (j + 1).min(s.items.len()))
            .unwrap_or(s.items.len());
        s.items.insert(at, item);
        self.selected_source = Some(at);
        self.notify(format!("Pasted \"{name}\""));
    }

    pub(super) fn copy_transform(&mut self) {
        let Some((scene, j)) = self.selected_item() else {
            return;
        };
        self.clip.transform = Some(self.compositor.scenes[scene].items[j].transform);
        self.notify("Transform copied");
    }

    pub(super) fn paste_transform(&mut self) {
        let (Some((scene, j)), Some(t)) = (self.selected_item(), self.clip.transform) else {
            return;
        };
        let it = &mut self.compositor.scenes[scene].items[j];
        if it.locked {
            self.notify("Source is locked — unlock it first");
            return;
        }
        it.transform = t;
        self.notify("Transform pasted");
    }

    pub(super) fn copy_filters(&mut self) {
        let Some((scene, j)) = self.selected_item() else {
            return;
        };
        let filters = self.compositor.scenes[scene].items[j]
            .source
            .obs_origin
            .as_ref()
            .map(|o| o.filters.clone())
            .unwrap_or_default();
        if filters.is_empty() {
            self.notify("This source has no filters");
            return;
        }
        let n = filters.len();
        self.clip.filters = filters;
        self.notify(format!(
            "Copied {n} filter{}",
            if n == 1 { "" } else { "s" }
        ));
    }

    /// Add the copied filters to the selected source (after its own).
    pub(super) fn paste_filters(&mut self) {
        let Some((scene, j)) = self.selected_item() else {
            return;
        };
        if self.clip.filters.is_empty() {
            return;
        }
        let copies: Vec<ObsFilter> = self
            .clip
            .filters
            .iter()
            .map(|f| {
                ObsFilter::new(
                    f.type_id.clone(),
                    f.name.clone(),
                    f.settings.clone(),
                    f.enabled,
                )
            })
            .collect();
        let n = copies.len();
        let src = &mut self.compositor.scenes[scene].items[j].source;
        for f in copies {
            src.add_filter(f);
        }
        self.notify(format!(
            "Pasted {n} filter{}",
            if n == 1 { "" } else { "s" }
        ));
    }

    /// Remove the selected source (Delete key).
    fn delete_selected(&mut self) {
        let Some((scene, j)) = self.selected_item() else {
            return;
        };
        let s = &mut self.compositor.scenes[scene];
        if s.items[j].locked {
            self.notify("Source is locked — unlock it to remove");
            return;
        }
        let name = s.items[j].source.name.clone();
        s.remove_item(j);
        self.selected_source = None;
        self.notify(format!("Removed \"{name}\" (Ctrl+Z brings it back)"));
    }

    /// Editing shortcuts in the Studio view (not while typing):
    /// Ctrl+Z / Ctrl+Y (or Ctrl+Shift+Z) undo / redo, Ctrl+C / Ctrl+V copy
    /// and paste the selected source, Delete removes it. (Transforms and
    /// filters are copied from the source menus: Ctrl+Shift+C reaches egui
    /// as a plain copy.)
    pub(super) fn edit_shortcuts(&mut self, ctx: &Context) {
        if self.view != View::Studio || ctx.wants_keyboard_input() {
            return;
        }
        let shift_cmd = Modifiers::COMMAND | Modifiers::SHIFT;
        let (undo, redo, delete, copy, paste) = ctx.input_mut(|i| {
            let redo =
                i.consume_key(shift_cmd, Key::Z) || i.consume_key(Modifiers::COMMAND, Key::Y);
            let undo = i.consume_key(Modifiers::COMMAND, Key::Z);
            let delete = i.consume_key(Modifiers::NONE, Key::Delete);
            // Ctrl+C / Ctrl+V arrive as copy / paste events.
            let copy = i.events.iter().any(|e| matches!(e, egui::Event::Copy));
            let paste = i.events.iter().find_map(|e| match e {
                egui::Event::Paste(text) => Some(text.clone()),
                _ => None,
            });
            (undo, redo, delete, copy, paste)
        });
        if undo {
            self.undo();
        } else if redo {
            self.redo();
        }
        if copy {
            self.copy_source();
        }
        if let Some(text) = paste {
            let ours = self
                .clip
                .source
                .as_ref()
                .is_some_and(|c| text == clip_marker(&c.source.name));
            if ours {
                self.paste_source();
            }
        }
        if delete {
            self.delete_selected();
        }
    }
}
