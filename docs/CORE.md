# Core Modules

High-level sketch of the modules that will sit under the UI shell.

## Goals

- Memory-safe capture and compositing
- Efficient encoding with shared or independent encoder support
- Clear separation so the UI can stay responsive
- Hybrid path that can eventually talk to existing OBS plugins/ABI where useful

## Proposed Structure

```
src/
  core/
    mod.rs
    capture.rs      // Display, window, camera sources
    composite.rs    // Scene graph + layering
    encode.rs       // Encoder sessions (shared / independent)
    output.rs       // RTMP, file, virtual cam sinks
    audio.rs        // Mixer and monitoring
  ui/               // Current egui shell (later split)
```

## Module Responsibilities

### capture
- Enumerate and open display / window / camera sources
- Produce frames (or texture handles) for the compositor
- Platform backends (Windows first, then others)

### composite
- Scene and source graph
- Layering, transforms, nested scenes
- Preview and program outputs

### encode
- Encoder session management
- Shared encoder (one encode → multiple outputs) vs independent
- Bitrate / preset / hardware encoder selection

### output
- RTMP client
- File recording
- Status callbacks to the UI

### audio
- Source volumes, monitoring, simple filters

## Next Concrete Steps

1. Define the public types for Scene, Source, Output, EncoderSession
2. Stub the modules so the UI can call into them
3. Wire the Multi-Output panel to the real Output model
4. Add a minimal display capture path for the preview

This keeps the UI and core cleanly separated while we grow real functionality.
