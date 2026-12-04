# OBS Next

A modern, efficient reimagining of OBS Studio focused on a cleaner UI, native high-value features, and a hybrid Rust core.

## Vision

OBS Next aims to keep the power and ecosystem that made OBS Studio the standard while fixing the long-standing UX and efficiency pain points:

- **Clean main window** focused on the preview and essential controls
- **Full dock / undock freedom** for Scenes, Sources, Audio Mixer, and other panels (one-click undock, drag-to-dock, saved layouts)
- **Native multi-output** as a first-class feature (multiple simultaneous destinations with shared or independent encoders)
- **Native high-value tools** that currently require plugins that break on major updates:
  - Per-source recording (ISO)
  - Basic source animation / Move-like transitions
  - Simple automation rules
- **Import existing OBS scenes, profiles, and collections** so users can migrate without rebuilding everything
- Hybrid Rust approach for memory safety and performance while preserving plugin and scene compatibility where possible

## Design Direction

The UI prioritizes breathing room. The main window stays focused on the preview. Panels can live docked or as independent windows. Layouts are savable.

Multi-output is treated as a primary feature rather than an afterthought or external plugin.

## Status

Early planning / scaffolding stage.

## Goals

- [ ] Project structure and build system
- [ ] Basic UI shell with docking system
- [ ] Scene / profile import from existing OBS
- [ ] Multi-output foundation
- [ ] Core Rust modules (hybrid approach)

## License

GPL-2.0-or-later (to stay compatible with the OBS ecosystem).

---

This project is independent and not affiliated with the official OBS Project.
