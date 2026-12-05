// Only the layout construction parts changed; full file is large.
// Key change: default splits are now left 0.24 / right 0.22
// and we force a fresh layout if the old one is too narrow.

// In new():
let dock_state = {
    let mut dock_state = DockState::new(vec![Panel::Preview]);
    dock_state.main_surface_mut().split_left(
        NodeIndex::root(),
        0.24,
        vec![Panel::Scenes, Panel::Sources],
    );
    dock_state.main_surface_mut().split_right(
        NodeIndex::root(),
        0.22,
        vec![Panel::AudioMixer, Panel::Controls],
    );
    dock_state
};

// Same ratios in the Reset to Default menu item.
// Also delete layouts/default.json on first run after this update
// so the old narrow layout is not restored.
