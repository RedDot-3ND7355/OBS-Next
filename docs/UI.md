# UI Design

## Core Principles

1. **Preview is the hero** — the main window is dominated by the program preview. Everything else can be docked, undocked, or hidden.
2. **Full docking freedom** — Scenes, Sources, Audio Mixer, Controls, and Multi-Output panels can be docked to any edge, tabbed, or torn out into independent windows with one click.
3. **One-click undock** — every panel header has an undock button. Drag-to-dock works for re-docking.
4. **Saved layouts** — users can save and switch between named layouts (e.g. “Single Monitor”, “Dual Monitor”, “Studio Mode”).
5. **Breathing room** — generous spacing, clear hierarchy, dark theme by default.

## Panel Types

| Panel              | Default Location     | Can Undock | Notes                                      |
|--------------------|----------------------|------------|--------------------------------------------|
 Preview            | Center               | No         | Primary focus                              |
 Scenes             | Left                 | Yes        | Card-style list with thumbnails            |
 Sources            | Left (below Scenes)  | Yes        | Clean list + context actions               |
 Audio Mixer        | Right or Bottom      | Yes        | Per-source meters + volume                 |
 Controls           | Bottom or Right      | Yes        | Start/Stop + multi-output cards            |
 Multi-Output       | Dock or Settings     | Yes        | List of destinations with status           |
 Settings           | Modal or Dock        | Yes        | Sidebar navigation                         |

## Interaction Model

- **Undock**: Click the undock icon on a panel header → panel becomes a floating window.
- **Dock**: Drag a floating panel (or its title bar) onto a drop zone on any edge or tab bar.
- **Tab**: Drop onto an existing tab bar to group panels.
- **Layouts**: Menu → Layouts → Save Current / Load / Manage.

## Multi-Output UI

- In the Controls panel: each destination appears as a card with status, bitrate, and individual Start/Stop.
- Dedicated Multi-Output panel or Settings section for adding/configuring destinations (service, encoder shared vs independent, bitrate, key, etc.).
- Global “Start All” / “Stop All” plus per-output control.

## Visual Style

- Dark charcoal background (`#1a1a1a` / `#2d2d2d`)
- Cyan accent (`#00d4ff` or similar)
- Rounded cards for scenes and outputs
- Clear status indicators (Live, Ready, Recording, Idle)
- Modern typography, high contrast for meters and buttons
