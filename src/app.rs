// Fraction in split_left/split_right is the share the *new* node gets.
// split_left(0.22) = left column ~22%
// split_right(0.22) = right column ~22% of remaining
// Result: left ~22% | preview ~56% | right ~22%

// In new() and Reset to Default:
let mut dock_state = DockState::new(vec![Panel::Preview]);
let [preview_node, left_node] = dock_state.main_surface_mut().split_left(
    NodeIndex::root(),
    0.22,
    vec![Panel::Scenes],
);
dock_state.main_surface_mut().split_below(
    left_node,
    0.55,
    vec![Panel::Sources],
);
dock_state.main_surface_mut().split_right(
    preview_node,
    0.22,
    vec![Panel::AudioMixer, Panel::Controls],
);
