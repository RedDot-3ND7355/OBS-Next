# Reassemble app.rs

All pieces for the full UI (with real texture upload) are under `src/sections/`.

## Files (concatenate in this order)
1. `app_section_00.rs` — imports, enums, structs, start of `new()`
2. `app_section_01.rs` — rest of `new()` + layout helpers
3. Then the original theme + update loop start (from commit 6679c77)
4. `app_section_preview.rs` — Preview panel with real texture upload
5. `app_section_scenes_sources.rs` — Scenes + Sources panels
6. `app_section_controls_multi.rs` — Audio Mixer, Controls, Multi-Output
7. Close the match and the TabViewer impl

## Quick cat (after restoring the middle from the old commit)
```bash
cat app_section_00.rs app_section_01.rs > app.rs
# append theme + update skeleton from old app.rs
# then append the panel sections above
```

The live capture → buffer → egui texture path is complete.
