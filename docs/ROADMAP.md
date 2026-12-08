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
- [~] Obsolete plugin types (OBS's `OBS_SOURCE_CAP_OBSOLETE`, e.g. the first
      Noise Suppression) hidden from the lists like in OBS, so filters
      aren't listed twice
- [x] Plugin list scanned in the background at startup when there's no
      up-to-date saved list (first run, or after the plugin host was
      rebuilt), so transitions and filters can be picked right away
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
- [x] Virtual camera (feeds OBS Studio's "OBS Virtual Camera" device)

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
- [x] Fix the remaining sources that still don't show (`plugin-host.log`)
- [x] OBS transitions run in the plugin host (stinger, swipe, slide, luma
      wipe, fade to color, plugin transitions like Move): OBS Next feeds both
      scenes to the transition and shows its output on Program
- [x] Transition runs are numbered, so a late "finished" from an earlier
      run (switching scenes mid-transition) can't end the current one; a
      plugin host restart mid-transition cuts to the new scene instead of
      showing the old one for up to 30 s; the transition goes back to the
      outgoing scene between runs (no flash of the next scene at the start)
- [x] Edit an OBS transition's settings in OBS Next: Settings → Video →
      "Transition properties…" (stinger file, transition point, swipe
      direction…), saved in settings.json; pick from all transitions the
      plugin host offers ("Other OBS transition…"); transitions used before
      keep their settings when switching back
- [x] Stinger audio in the mixer: while a transition runs, the helper puts
      it on libobs output channel 0 and reads the mix back
      (`audio_output_connect`), sent as the transition's own mixer channel
- [x] No flash of the next scene when a transition starts: the helper only
      renders an OBS transition between its start command and its end (the
      first fix, resetting it to the outgoing feed, wasn't enough — the
      feeds still held the previous run's scenes for ~30 ms)
- [x] Transition also drawn by libobs's main view: kept on purpose. libobs
      only mixes audio from sources on the main canvas's output channels
      (obs-audio.c: mixes with `mix_audio`; views from `obs_view_add2` have
      it off), so a private view would lose the stinger's sound. The extra
      cost is one full-screen draw per frame
- [x] Filters on scenes and groups, not just sources: right-click a scene →
      "Filters…", or Properties on a nested scene / group item. The scene
      or group is drawn offscreen, copied into a "scene feed" source in the
      plugin host that carries its OBS filters, and its filtered image is
      drawn in its place (Program, Preview, nested, transitions,
      thumbnails). Saved with the collection and imported from OBS
- [x] Scenes with filters: one frame later than the rest (~16 ms at 60 fps),
      kept: the image goes to the plugin host, libobs filters it on its own
      video clock and it comes back. Below what's noticeable for lip sync;
      scenes whose filters are all off skip the trip
- [x] Audio filters (noise suppression, gate, compressor, limiter, gain, VST)
      on mics and desktop audio, run in the plugin host: mixer channel menu
      → "Filters…". The channel's audio is streamed to an audio-only source
      in the helper; libobs runs the filters and the result comes back over
      the audio socket. Falls back to the raw audio if nothing comes back
      for 300 ms (helper restarting, a filter failing). Saved with the
      collection and imported from OBS
- [x] Audio filters' delay measured and shown in the channel's Filters
      window ("Filters add about N ms"). libobs runs filters and the capture
      callback inside `obs_source_output_audio`, so seconds in minus seconds
      out per feed is exactly what the filters hold (plugin host, reported
      every 2 s as `AudioDelay`); the socket trip is well under 1 ms
- [x] VST filters: their editor windows need Qt (obs-vst creates a QWidget,
      which aborts without a QApplication), so "Open/Close Plug-in
      Interface" and "open when active" are greyed out and forced off in the
      helper (also for imported settings). Editing a VST's own UI: not yet
- [~] Encoders and outputs from OBS (x264, NVENC, AMF, QSV incl. HEVC/AV1;
      RTMP, SRT, WHIP, recording) next to the built-in pipeline: Settings →
      Output → Encoder → "OBS ENCODERS". Program is copied into a feed in
      the plugin host every frame and OBS Next's audio mix streamed in
      (libobs track 2); a private libobs view scales it to the output size
      for OBS's encoder and output. Custom servers: srt:// → SRT, https:// →
      WHIP (key = bearer token, Opus audio), else RTMP. CBR at the output's
      bitrate, 2 s keyframes, AAC 160 kbps; other encoder settings are OBS's
      defaults. Built-in FFmpeg pipeline: srt:// works too (MPEG-TS)
- [~] OBS encoder list without duplicates: deprecated and internal encoders
      (`OBS_ENCODER_CAP_DEPRECATED` / `_INTERNAL`, e.g. the old AMF plugin and
      AMF's non-texture fallbacks) are hidden like in OBS
- [~] OBS's NVENC / AMF / QSV GPU test programs (`obs-nvenc-test.exe`…) and
      its recording / SRT muxer (`obs-ffmpeg-mux.exe`) are copied next to the
      helper (they're looked for next to the running program; without them
      those encoders report no hardware, and recordings fail with "Unable to
      start the recording helper process")
- [x] OBS-encoder recording (HEVC AMF, .mkv)
- [~] OBS-encoder streams show "Live" only after 3 s connected without a drop
      (libobs reports a reconnecting output as active); 3 drops in a row
      each within 10 s of connecting (counted from the output's "start" /
      "reconnect_success" / "reconnect" signals) stop the output with an
      error instead of retrying forever
- [~] Twitch + HEVC/AV1 refused at start with a clear message. Found: Twitch's
      RTMP ingest accepts the connection, then closes it as soon as HEVC
      video arrives (log: "RTMP send error 10053", reconnect loop). HEVC/AV1
      on Twitch need Enhanced Broadcasting (multitrack), not done yet
- [x] OBS-encoder H.264 (AMF AVC) stream to Twitch, with audio
- [x] Built-in GPU (Media Foundation) stream had no audio and a long delay.
      encoder.log showed why: FFmpeg read only 4.8 s of audio, then stopped
      ("Timestamps are unset in a packet for stream 0": raw H.264 on stdin
      has none). `+genpts` didn't help (still unset after copy); now each
      packet gets its arrival time (`-use_wallclock_as_timestamps 1`),
      probing is short (1 MB / 0.5 s video, none for audio), no `-shortest`
      on the GPU path. `%APPDATA%\OBS-Next\encoder.log` (fresh
      each run) keeps FFmpeg's warnings/errors and the audio link's state
- [x] OBS encoders: their own settings in a sheet, like sources (Settings →
      Output → expand an output → "Encoder settings…"): the plugin host
      lays out `obs_get_encoder_properties` over `obs_encoder_defaults` +
      the saved values, no encoder created. Saved per output and per
      encoder id (`EncoderSession.obs_settings`); bitrate and keyframe
      interval in the sheet are the output's own fields. "Reset to
      defaults" clears them
- [x] Per output: keyframe interval (1–20 s, both pipelines incl. the Media
      Foundation encoder's GOP), audio bitrate (64–320 kbps, both), own
      output size (OBS encoders only; libobs view scales bicubic)
- [x] Per-output size for the built-in pipeline too (Independent encoders):
      the GPU path keeps one canvas ring but a converter per encoded size
      (D3D11 video processor scales while converting to NV12); the FFmpeg
      path scales with `-vf scale` (bicubic). Shared encoders use Settings →
      Video's size
- [x] First ~4 s of built-in GPU recordings empty: FFmpeg probed the audio
      input for its default 5 s (`-analyzeduration 0` means "default") while
      the video waited, and video packets are stamped when FFmpeg reads
      them. Audio is now probed with `-probesize 32 -analyzeduration 1`
      (its format is given anyway)
- [~] "RTWQ setup failed (0xC00D3E85)" from audio capture sources: the
      helper now starts Windows' real-time work queues (`RtwqStartup`) like
      OBS Studio's own `main`, so win-wasapi sources use them instead of
      falling back to their own capture thread
- [x] Interact with browser sources (and any source OBS marks interactive):
      source menu → "Interact"; mouse (move, clicks, double clicks, wheel)
      and keyboard (typing, paste, Backspace/arrows/Enter…, Ctrl
      shortcuts) go to the source on the canvas, mapped through the item's
      transform; Esc or Done ends it; global hotkeys pause meanwhile.
      Groups / nested scenes: not yet (top-level items of the edited scene).
      Its bar no longer pushes the preview's controls onto the canvas
- [~] Alpha on plugin sources: the helper now draws every source like OBS
      onto a transparent canvas (premultiplied; browser sources already
      are), and OBS Next un-premultiplies plugin frames, so semi-transparent
      browser edges aren't darkened twice. Scenes/groups with filters keep
      their (premultiplied) image as is in the helper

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
- [~] Audio sync offsets come over with the mixer channels (delays only)
- [ ] Balance, tracks per source (needs area E)
- [~] Filters on scenes and groups come over with them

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

- [x] Real scene thumbnails: each scene card shows the last frame the scene
      had on Program/Preview (redrawn at 384 px wide twice a second while
      it's on screen); scenes not shown yet say so instead of placeholder art
- [ ] Keep thumbnails between runs (save them as small images on exit)

### D. Recording and streaming
- [x] Replay buffer: a "Replay Buffer" output (Settings → Output → Add;
      folder, "Keep last" 5–600 s, encoder like any output). Controls →
      "Replay Buffer" / "Save Replay", hotkeys (start, stop, save; imported
      from OBS incl. `ReplayBuffer.Save`), obs-websocket
      (Start/Stop/Toggle/SaveReplayBuffer, GetReplayBufferStatus,
      GetLastReplayBufferReplay, ReplayBufferStateChanged/Saved events).
      Built-in encoders: FFmpeg writes keyframe-interval MPEG-TS segments
      into a temp folder in a circle (`-f segment -segment_wrap`); saving
      joins the newest ones (`concat:` + `-c copy`) into "Replay <date>.mkv".
      OBS encoders: libobs's own `replay_buffer` output, saved through its
      "save" procedure, "saved" signal reported back
- [x] Pause recording: Controls → "Pause" / "Resume" next to Stop Recording,
      hotkeys (imported from OBS), obs-websocket Pause/Resume/ToggleRecordPause,
      "outputPaused", RecordStateChanged PAUSED/RESUMED; the REC timer leaves
      paused time out. OBS encoders pause in place (`obs_output_pause`).
      Built-in encoders finish the file so far and continue in a new part;
      on stop the parts are joined into the first file. Joining the MKVs
      directly (concat demuxer) lost the second part on playback; each part
      now goes through MPEG-TS (headers in-band) and the `concat:` protocol,
      like the replay buffer
- [x] Split recordings: every N minutes (both pipelines; built-in: FFmpeg's
      segment muxer, files named by the clock) or at N MB (OBS encoders:
      ffmpeg_muxer's `split_file`). Settings: "Every [N] min" / "At [N] MB"
      checkboxes (number fields with an "Off" text label couldn't be typed in)
- [x] MP4 copy of each recording when it stops (Settings → Output →
      Recording → "MP4 copy"; `-c copy -movflags +faststart`, the MKV stays);
      split / OBS-encoder files are found by name and time in the folder
- [x] Remux tool: Settings → Output → "Remux to MP4…" picks recordings
      (MKV, FLV, TS, MOV) and makes MP4 copies next to them in the background
- [ ] More formats and codecs: MKV/MP4/fragmented MP4, HEVC, AV1
- [ ] Multiple audio tracks per output and per-source track routing
- [ ] Auto-reconnect, bitrate adapting to the network, dropped-frame warnings
- [ ] Stream keys stored in Windows Credential Manager instead of plain JSON

- [x] Controls panel lists only outputs that are on
- [x] Scene thumbnails: a snapshot every 3 s of the Program / Preview scene
      (was every 0.5 s, and the cards showed the live canvas), one more as a
      scene leaves the screen, and the new scene's first one 0.5 s after

### E. Audio
- [~] Mixer with many channels: strips keep a minimum width (96 px) and
      the mixer scrolls sideways instead of squeezing them
- [~] Sync offset per mixer channel (0–2000 ms, in "Filters & sync offset…"):
      delays the channel so it lines up with slower video, e.g. a webcam
      coming through the plugin host
- [ ] Balance, mono downmix, per-channel tracks
- [ ] Less webcam latency: libobs's async-video buffering ("Use buffering"
      on Video Capture Devices) plus one frame in the helper's ring
- [ ] Advanced audio properties window
- [ ] Choice of monitoring device; "monitor only (mute output)" mode

### F. Everyday usability
- [x] Hidden plugin audio sources (app audio capture, media…) are silent and
      leave the mixer while hidden, like OBS (their volume, filters and sync
      offset are kept); also when their scene isn't on screen
- [~] Groups expand in the Sources panel (arrow on the group row): their
      sources listed under it with show/hide, lock, Properties & filters,
      move up/down and remove. Selecting them on the canvas isn't
      possible yet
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
- [~] No stutter with floating panels / in Settings: windows are presented
      without waiting for vsync (each floating panel used to cost one more
      refresh per frame), the OBS install lookup is cached instead of
      checking folders on disk several times per frame, and the plugin
      list is shared instead of copied every frame
- [x] UI frames paced by the compositor: each UI frame waits for the next
      rendered canvas frame (up to one frame), so fast mouse moves and window
      drags no longer redraw every window hundreds of times a second (they
      did without vsync: stutter, GPU time taken from the compositor) and
      the preview keeps an even pace (fast mouse moves can still make the
      preview judder a little: no vsync)
- [ ] Scenes autosave: the collection is serialized every 2 s to check for
      changes (cheap now; switch to change tracking if collections grow)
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
