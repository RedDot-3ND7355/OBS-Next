# Architecture

## Goals

- Clean, modern UI with full docking/undocking freedom
- Native multi-output as a first-class feature
- Ability to import existing OBS Studio scenes, profiles, and collections
- Hybrid Rust core for safety and performance while maximizing compatibility
- Fast iteration on the UI without waiting for a full core rewrite

## High-Level Layers

```
┌────────────────────────────────────┐
│              UI Layer (egui + egui_dock)            │
│  Main preview • Dockable panels • Multi-output UI  │
└────────────────────────────────────┘
                      │
                      ▼
┌───────────────────────────────────┐
│           Application / Frontend Layer             │
│  Scene management • Output control • Layouts       │
│  Automation rules • Source animation               │
└────────────────────────────────────┘
                      │
                      ▼
┌────────────────────────────────────┐
│              Core (Hybrid)                         │
│  Rust modules + optional libobs C ABI bridge       │
│  Capture • Compositing • Encoding • Audio          │
└────────────────────────────────────┘
```

## Approach

**Phase 1 — UI Shell (current)**  
Pure Rust UI using `eframe` + `egui` + `egui_dock`. Focus on the interaction model we designed: clean preview-focused main window, freely dockable/undockable panels, saved layouts, and multi-output controls. The core is stubbed so the UI can be developed and tested independently.

**Phase 2 — Scene & Profile Import**  
Parser for OBS scene collections and profiles so users can migrate existing setups. This is critical for adoption.

**Phase 3 — Multi-Output Foundation**  
Native support for multiple simultaneous outputs (stream destinations + recordings) with shared or independent encoders.

**Phase 4 — Hybrid Core**  
Gradually replace or wrap capture/compositing/encoding with Rust while keeping a compatibility layer for existing plugins where practical.

## Key Design Decisions

- **egui + egui_dock** for the UI: immediate mode, excellent docking support (including tearing out to new windows), fast iteration, and cross-platform.
- **Layouts are first-class**: users can save and restore named workspace layouts.
- **Multi-output is not a plugin**: it lives in the core output system and has dedicated UI.
- **Compatibility over purity**: scene import and (later) plugin ABI matter more than a 100% pure Rust rewrite on day one.
