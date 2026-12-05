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

## Getting Started

```bash
cargo run
```

This launches the UI prototype built with egui + egui_dock. You can already dock, undock, and rearrange panels.

## Status

UI shell + migration + multi-output foundation stage.

### Done
- Mockup-matched redesign: navy/cyan design system, painted icon set, Segoe UI on Windows (see docs/DESIGN.md)
- Studio view: scene cards with thumbnails, source rows (visibility/lock/reorder), vertical audio faders, control bar, studio mode (Preview | Program + Cut)
- Settings → Output page: multi-stream outputs table with enable switches, encoder presets, inline editor, Save/Cancel
- Preview-focused main window with dockable panels (Scenes, Sources, Audio Mixer, Controls, Multi-Output)
- Native file picker for scene import
- Named layouts (save/load under `layouts/`)
- Multi-monitor layout persistence via full DockState serialization
- Scene import with real source mapping, nested scene/group reporting, and unknown-type highlighting
- Multi-output configuration (service selector, bitrate, independent encoder, Custom RTMP server/key, local recording path)

### Next
- Core modules (capture, compositing, encoding)
- Real output status and pipeline
- Profile import

## Goals

- [x] Project structure and design docs
- [x] Basic UI shell with docking system
- [x] Scene / profile import foundation
- [x] Multi-output foundation
- [ ] Core modules

## Documentation

- [Architecture](docs/ARCHITECTURE.md)
- [UI Design](docs/UI.md)
- [Multi-Output](docs/MULTI_OUTPUT.md)
- [Scene Import](docs/SCENE_IMPORT.md)
- [Roadmap](docs/ROADMAP.md)
- [Core Modules](docs/CORE.md)

## License

GPL-2.0-or-later (to stay compatible with the OBS ecosystem).

---

This project is independent and not affiliated with the official OBS Project.
