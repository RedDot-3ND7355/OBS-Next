# app.rs reassembly

The full `src/app.rs` with real texture upload is split due to tool limits.

## Files
- `src/app_chunk1.rs` — header + struct + start of `new()`
- `src/app_chunk2.rs` — Preview panel with BGRA→RGBA texture upload

## To reassemble locally
```bash
# From the good 832-line version (commit 6679c77) plus the Preview change:
# 1. Restore app.rs from commit 6679c77
# 2. Replace the Panel::Preview arm with the content of app_chunk2.rs
# 3. Add `preview_texture: Option<egui::TextureHandle>` to the struct (optional)
```

The capture → buffer → texture path is complete once the Preview arm is updated.
