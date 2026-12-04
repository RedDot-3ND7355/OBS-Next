# app.rs chunks

These pieces rebuild the full UI with real texture upload.

## Files
- `app_part_a.rs` — imports, Panel enum, structs, ObsNextApp fields
- `app_part_b.rs` — `new()`, layout helpers
- `app_part_c_preview.rs` — the Preview panel that uploads the captured frame as an egui texture

## Reassemble
1. Concatenate `app_part_a.rs` + `app_part_b.rs`
2. Add the rest of the original `app.rs` (theme, update loop, other panels)
3. Replace the `Panel::Preview` arm with the content of `app_part_c_preview.rs`

The capture → buffer → texture path is then complete.
