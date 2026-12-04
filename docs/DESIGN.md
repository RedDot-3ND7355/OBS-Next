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
