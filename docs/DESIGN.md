# Design Notes

## UI Principles

- Main window is primarily the preview + essential controls
- Scenes, Sources, and Audio Mixer are first-class dockable / undockable panels
- One-click undock from panel headers
- Drag-to-dock to any edge or tab group
- Named, savable layouts (e.g. single-monitor compact vs dual-monitor expanded)
- Dark theme by default, modern spacing and hierarchy

## Priority Features (Native)

1. **Multi-output / multi-streaming** — lead feature
2. Per-source recording (ISO)
3. Basic source animation
4. Simple automation / scene switching rules
5. Scene / profile import from existing OBS

## Compatibility Goals

- Import scenes, scene collections, and profiles from OBS Studio
- Preserve plugin compatibility where practical (via hybrid approach or ABI)
- Do not require users to rebuild their setups from scratch

## Design System (v2 — matches the mockups)

Code lives in `src/ui/`: `theme.rs` (tokens, fonts, dock style), `icons.rs`
(vector icons painted on a 16×16 grid, so nothing depends on emoji fonts) and
`widgets.rs` (buttons, switches, menus, pills, thumbnails).

### Color tokens

| Token        | Hex       | Use                                          |
|--------------|-----------|----------------------------------------------|
| `BG`         | `#080C13` | Window background, gaps between panels        |
| `PANEL`      | `#0E131C` | Dock panel bodies, tables                     |
| `SURFACE`    | `#141B26` | Cards, rows, inputs                           |
| `SURFACE_HI` | `#1C2635` | Hover / selected                              |
| `BORDER`     | `#212C3C` | 1px outlines and dividers                     |
| `TEXT`       | `#E8EEF5` | Primary text                                  |
| `TEXT_DIM`   | `#AAB6C6` | Secondary text                                |
| `MUTED`      | `#748296` | Captions, counts, disabled                    |
| `ACCENT`     | `#22D3EE` | The single primary action, active nav, focus  |
| `LIVE`       | `#22C55E` | Live / healthy / preview                      |
| `REC`        | `#EF4444` | Recording, program, destructive               |
| `WARN`       | `#EAB308` | Meter mid zone, unsaved changes, warnings     |

Rules: one cyan-filled button per screen (Start Streaming / Save Settings /
Add New Output). Status colors only ever mean state.

### Type

Segoe UI / Segoe UI Semibold on Windows (loaded from the system at startup),
egui's bundled font elsewhere. Sizes: 28 page title · 20 section · 14.5–16
row titles · 13.5 body · 11.5–12.5 captions.

### Components

- **Top bar** — logo tile, Studio / Settings / Help tabs with cyan underline,
  stream timer, REC badge, profile chip, ⋮ menu (import, panels, layouts).
- **Scene card** — 16:9 thumbnail (live frame for the program scene), name,
  "1080p60 · N sources", LIVE / PROGRAM / PREVIEW badge; right-click menu.
- **Source row** — eye toggle, tinted type badge, name + type, lock, ⋯ menu.
- **Channel strip** — segmented stereo meter (green/yellow/red at −20/−9 dB),
  dB scale, draggable fader (double-click = 0 dB), readout, mute button.
- **Control bar** — Start Streaming (primary → red Stop), Start Recording,
  Studio Mode, Virtual Camera, Tools, ⋯. Labels collapse to icons when narrow.
- **Outputs table** (Settings → Output) — badge, name, enabled switch, service,
  encoder preset, bitrate tier, gear (inline editor) and ⋯ actions. Edits
  apply to a draft until Save Settings.
