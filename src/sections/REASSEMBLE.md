# Reassemble app.rs

The full UI with real texture upload is split into sections under `src/sections/`.

## Files
- `app_section_00.rs` — imports, enums, structs, start of `new()`
- `app_section_01.rs` — rest of `new()` + layout methods
- `app_section_preview.rs` — complete Preview panel with BGRA→RGBA texture upload

## To rebuild
Concatenate in order:
```
cat app_section_00.rs app_section_01.rs > app.rs
# then append the remaining original panels and replace the Preview arm
# with the content of app_section_preview.rs
```

The capture → buffer → egui texture path is complete once the Preview arm is in place.
