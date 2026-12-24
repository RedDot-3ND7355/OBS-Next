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

**Install:** download `OBS-Next-Setup-<version>.exe` from
[Releases](https://github.com/RedDot-3ND7355/OBS-Next/releases) and run it.
OBS Next keeps itself up to date from there (Settings → General).

**Build from source** (Rust stable, Windows 10/11):

```bash
cargo run --release
```

OBS plugin sources and OBS encoders need OBS Studio installed (the
plugin host loads its libobs); recording and streaming need FFmpeg next to
the app or on `PATH` (the installer includes it). Releases are made by
pushing a version tag: see [docs/RELEASING.md](docs/RELEASING.md).

## Status

Working today: GPU compositor with OBS-style transforms, nested scenes and
groups, Studio Mode, multi-output streaming/recording (FFmpeg plus zero-copy
hardware H.264), OBS scene-collection import, OBS plugin sources through the
plugin host (properties, filters, audio), hotkeys, an obs-websocket v5
compatible server, pop-out panels, profiles and collections, native Twitch
chat with moderation, and Twitch Stats / Activity Feed / Stream Information
panels (no browser docks needed).

See **[docs/ROADMAP.md](docs/ROADMAP.md)** for the full list of what's done,
what still needs testing, and what's planned.

## Documentation

- [Architecture](docs/ARCHITECTURE.md)
- [UI Design](docs/UI.md)
- [Multi-Output](docs/MULTI_OUTPUT.md)
- [Scene Import](docs/SCENE_IMPORT.md)
- [Roadmap](docs/ROADMAP.md)
- [Core Modules](docs/CORE.md)

## License

GPL-2.0-or-later (to stay compatible with the OBS ecosystem).

Emoji in chat are [Twemoji](https://github.com/jdecked/twemoji) graphics,
© Twitter, Inc. and other contributors, licensed under
[CC-BY 4.0](https://creativecommons.org/licenses/by/4.0/). Chat emotes and
badges come from Twitch, BetterTTV, FrankerFaceZ and 7TV.

---

This project is independent and not affiliated with the official OBS Project.
