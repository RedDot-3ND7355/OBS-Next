# Multi-Output Design

## Goal

Native support for multiple simultaneous outputs without relying on external plugins that break on major OBS updates.

## Concepts

- **Output**: A destination that receives encoded video/audio. Examples: Twitch stream, YouTube stream, local recording, SRT, custom RTMP.
- **Encoder**: Can be shared across outputs (more efficient) or independent (different bitrate/resolution per destination).
- **Status**: Idle, Ready, Starting, Live, Recording, Error.

## User-Facing Features

- Add any number of outputs
- Configure each output independently or share encoder settings
- Start/stop individual outputs or all at once
- Live status, bitrate, and health indicators per output
- Support for the common services (Twitch, YouTube, Kick, custom RTMP) plus local recording and advanced protocols

## UI Placement

1. **Controls panel cards** — quick status and start/stop for active outputs
2. **Multi-Output panel / Settings** — full configuration list with add/remove/edit

## Technical Notes (Phase 1)

- Model outputs as a collection in the application layer
- UI is fully interactive with stubbed backend
- Later phases connect to real encoding pipelines (shared or independent)

## Priority

This is the lead native feature. Everything else (ISO recording, basic animation, automation) builds on or alongside it.
