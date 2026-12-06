# Roadmap

OBS Next's goals: be faster and easier to use than OBS Studio, run OBS
plugins (through a separate plugin host process that loads libobs from the
user's OBS install), and import everything from OBS Studio.

Legend: `[x]` done and confirmed working · `[~]` built, still needs testing
on real hardware · `[ ]` planned

---

## Done so far

### 1. App shell and UI
- [x] egui/eframe app on wgpu (DirectX 12), custom title bar, rounded
      Windows 11 corners, navy/cyan design system, painted icon set
- [x] Dockable panels (Scenes, Sources, Audio Mixer, Controls, Multi-Output)
- [x] Pop-out panels: each in its own OS window, with tabs, snapping to
      screen edges and other windows, tab right-click "Pop out" / "Dock to main"
- [~] Dragging tabs between windows (works most of the time; see Known issues)
- [x] Workspace saved and restored (main dock and floating windows)
- [x] Settings: General, Stream, Output, Audio, Video, Hotkeys, Advanced, Plugins
- [x] Settings sidebar fits short windows (status card hides, menu scrolls)

### 2. Scenes and compositing
- [x] GPU compositor: OBS-style transforms (position, alignment, scale, flip,
      rotation, crop, bounding boxes), per-draw uniforms, real alpha
- [x] Moving, resizing (corner handles), snapping and nudging in the preview;
      right-click menu; Edit Transform window
- [x] Nested scenes and groups (loops prevented), with their transforms combined
- [x] Studio Mode (Preview | Program), Cut and Fade transitions
- [x] Native GPU filters: color correction, chroma key, color key, sharpen,
      scroll, crop
- [x] Native display capture (with or without the cursor)

### 3. Saving, profiles and collections
- [x] Scenes, groups and mixer autosave (every 2 s and on close); temp files
      plus rename, so a crash can't corrupt them
- [x] Profiles (outputs) and scene collections: create, switch, rename, delete

### 4. Import from OBS Studio
- [x] Scene collection parser and import window (scrollable, lists what
      isn't supported)
- [x] Nested scenes, groups, filters and per-item transforms, rescaled from the
      OBS canvas
- [x] Mixer channels (volume, mute)
- [~] Profile → outputs (service, server, key, bitrate, encoder)

### 5. Plugin host (OBS plugin compatibility)
- [x] Helper process loads `obs.dll` and the plugins, lists them
      (Settings → Plugins)
- [x] Live plugin sources: rendered by libobs into shared textures used by
      OBS Next without copying; only on-screen sources run; the helper
      restarts automatically after a crash
- [x] Built-in OBS plugins loaded by the helper itself, from OBS 33's
      `core/<plugin>/` folders as well as the older `obs-plugins/64bit`; a per-plugin load report goes into
      `plugin-host.log` (Settings → Plugins → Open plugin log)
- [x] Properties window generated from `obs_properties` (checkboxes,
      sliders, text, file/folder pickers, lists, colors, fonts, buttons, groups)
- [x] OBS filters on plugin sources: add, remove, enable, edit, reorder
- [x] Plugin audio sent to the mixer (meters, fader, mute, encoder mix);
      channels kept between runs
- [x] Media controls (play, pause, restart, stop, next, previous)
- [x] Clear error when a source's plugin didn't load
- [~] One shared OBS source per name across scenes, like OBS (a webcam is
      opened once, a browser page runs once, audio isn't doubled)
- [x] Media (videos), browser, image, window/game capture, webcam and GDI+
      text sources showing in the preview

### 6. Outputs
- [x] Multi-output model: Twitch, YouTube, Kick, custom RTMP, recording;
      shared or independent encoders
- [x] FFmpeg pipeline (NV12 readback → ffmpeg; one encode fanned out to all
      outputs that share an encoder)
- [x] Zero-copy hardware H.264 (Media Foundation: NVENC / AMF / QuickSync),
      falling back to the CPU path
- [~] Virtual camera (feeds OBS Studio's "OBS Virtual Camera" device)

### 7. Audio
- [x] Mic and desktop-audio capture, meters, faders, mute
- [~] Audio monitoring ("Monitor (hear in headphones)", post-fader)

### 8. Control
- [x] Global hotkeys (scenes, stream/record, mute, push-to-talk, transitions…)
- [x] obs-websocket v5 compatible server (Stream Deck, Touch Portal, …),
      with authentication
- [~] Remote extras: item transforms, filter list/toggle, input settings,
      media actions, virtual camera

---

## Next up

### A. Finish OBS compatibility (highest priority)
- [ ] Fix the remaining sources that still don't show (`plugin-host.log`)
- [~] OBS transitions run in the plugin host (stinger, swipe, slide, luma
      wipe, fade to color, plugin transitions like Move): OBS Next feeds both
      scenes to the transition and shows its output on Program
- [ ] Edit an OBS transition's settings in OBS Next (stinger file,
      transition point, swipe direction…), and pick from all transitions
      the plugin host offers, not only the imported one
- [ ] Stinger audio in the mixer
- [ ] Filters on scenes and groups, not just sources
- [ ] Audio filters (noise suppression, gate, compressor, limiter, gain, VST)
      on mics and desktop audio, run in the plugin host
- [ ] Encoders and outputs from plugins (x264, AV1/HEVC, WHIP, SRT) as an
      option next to the built-in pipeline. Note: obs-ffmpeg and obs-nvenc
      look for their GPU test programs (`obs-amf-test.exe`,
      `obs-nvenc-test.exe`) next to the running program, so in the helper
      they report no hardware encoders; fix before using OBS encoders
- [ ] Look into "RTWQ setup failed (0xC00D3E85)" from audio capture sources
      in the helper (they fall back to a slower audio thread)
- [ ] Interacting with browser sources (click and type into them)
- [ ] Check alpha on browser sources (premultiplied alpha may look dark
      at the edges)

### B. Complete the OBS importer
- [~] Profile import: video settings (base/output resolution, frame rate)
- [~] Audio devices by device (OBS's Windows endpoint ids → device names),
      not just the defaults; application audio capture kept as an OBS source
- [~] Audio monitoring; volume/mute/monitoring of media & browser sources
- [~] Transition (Fade/Cut + duration), Program/Preview scenes, Studio Mode
- [~] Hotkeys: switch scene, show/hide item, mute/unmute, push-to-talk/-mute,
      start/stop streaming & recording, Studio Mode, transition
- [~] Import report: what came over and what didn't (and why)
- [ ] Profile import: recording format, audio sample rate, stream delay,
      reconnect settings (listed in the report until those features exist)
- [ ] Sync offset, balance, tracks per source (needs area E); scene/group
      filters (need A)

### C. Video and canvas
- [~] Choosable base (canvas) and output (scaled) resolution and frame rate,
      including 29.97/59.94; saved per profile; imported from OBS profiles;
      scenes rescale with the canvas; locked while live
- [ ] Better downscaling for software encoding (bicubic/Lanczos; hardware
      encoding already scales on the GPU's video engine)
- [ ] Downscale filter choice; color format, color space and range
- [~] Blend modes per item (Normal, Additive, Subtract, Screen, Multiply,
      Lighten, Darken), imported from OBS, set in Edit Transform
- [ ] Scale filtering per item
- [ ] Second canvas for vertical video (9:16), streamed and recorded separately

### D. Recording and streaming
- [ ] Replay buffer (with a hotkey to save)
- [ ] Pause recording, split files by time or size, remux to MP4
- [ ] More formats and codecs: MKV/MP4/fragmented MP4, HEVC, AV1
- [ ] Multiple audio tracks per output and per-source track routing
- [ ] Auto-reconnect, bitrate adapting to the network, dropped-frame warnings
- [ ] Stream keys stored in Windows Credential Manager instead of plain JSON

### E. Audio
- [ ] Mic sync offset, balance, mono downmix, per-channel tracks
- [ ] Advanced audio properties window
- [ ] Choice of monitoring device; "monitor only (mute output)" mode

### F. Everyday usability
- [ ] Undo/redo for scene and source edits
- [ ] Copy/paste of sources, transforms and filters; duplicate scenes
- [ ] Projectors: fullscreen or windowed Preview, Program, a single source,
      Multiview
- [ ] Stats panel: render time, encoder load, dropped frames, CPU/GPU
- [ ] Quick transitions and a T-bar in Studio Mode
- [ ] Screenshots (of the canvas and of single sources; also over remote control)
- [ ] Setup wizard on first run (pick the GPU encoder, bitrate test)
- [ ] Translations; keyboard navigation and screen reader labels

### G. Native features (OBS Studio needs plugins for these)
- [ ] Per-source recording (ISO): record any source or scene on its own
- [ ] Source animations / Move-style transitions between scenes
- [ ] Simple automation rules (if this window is focused / it's 9 pm / a
      donation arrives → switch scene, toggle source, …)
- [ ] Chat and activity docks for Twitch, YouTube and Kick

### H. Performance (beat OBS)
- [ ] Frame-time and GPU-time measurement in the stats panel
- [ ] Do no work for hidden panels and a minimized window
- [ ] Zero-copy everywhere: display capture → compositor → encoder (no
      CPU readback unless an output needs it)
- [ ] Startup time: load plugins in the background, show the UI immediately
- [ ] Benchmarks against OBS Studio on the same scene collection

### I. Shipping
- [ ] Installer, code signing, auto-update
- [ ] Crash reports (with the user's consent) and a log viewer
- [ ] CI: build, `cargo test`, clippy on every change
- [ ] Linux, then macOS (compositor and plugin host are mostly portable;
      capture and encoders aren't)

---

## Known issues
- Dragging a tab from one floating window into another only works some of
  the time (works reliably into the main window).
- The virtual camera's shared-memory format was written to match OBS's
  source but hasn't been tried with Zoom/Discord yet.
- Plugins that build Qt docks or windows (they need OBS Studio's main
  window) aren't supported, by design.
- A source used in several scenes is shared; editing its settings from one
  scene item applies to all of them right away, but the other items' saved
  copies only catch up after they're edited too.
- Remote-control screenshots aren't available yet (needs an image-encoding
  crate).
