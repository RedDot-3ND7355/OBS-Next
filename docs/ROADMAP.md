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
- [x] Dragging tabs between windows: drag a tab out of any window to open
      it in its own window at the drop point; drag a tab, or a floating
      window by its header, over a window to dock it: the middle of a panel
      adds it as a tab, near a panel's edge splits it there (highlighted
      before you let go). Tested by hand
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
- [x] Profile → outputs (service, server, key, bitrate, encoder)

- [x] A game in focus doesn't freeze OBS Next (NVIDIA especially): the
      GPU scheduling priority is raised as OBS Studio does (realtime with
      hardware-accelerated GPU scheduling off, high with it on; shown in
      Stats → copy report), the render thread runs above normal, and the
      waits for the GPU (hardware encoders, plugin host, screenshots) poll
      instead of holding wgpu's lock that every submit (the interface's
      too) needs. Tested on AMD: hardware-encoder recording 312 frames in
      10.4 s, none skipped; screenshots. Not tested on an NVIDIA GPU

### 5. Plugin host (OBS plugin compatibility)
- [x] Helper process loads `obs.dll` and the plugins, lists them
      (Settings → Plugins)
- [x] Live plugin sources: rendered by libobs into shared textures used by
      OBS Next without copying; only on-screen sources run; the helper
      restarts automatically after a crash
- [x] Built-in OBS plugins loaded by the helper itself, from OBS 33's
      `core/<plugin>/` folders as well as the older `obs-plugins/64bit`; a per-plugin load report goes into
      `plugin-host.log` (Settings → Plugins → Open plugin log)
- [x] Streamlabs Desktop's libobs (its fork, "32.1.1sl33") when OBS
      Studio isn't installed (found on its own; or pick the Streamlabs OBS
      folder in Settings → Plugins, which says which one is used). Its
      layout and the structs it changed (`obs_video_info`,
      `obs_source_audio`, the module failure list) are handled; its audio
      goes only to encoders whose video comes from one of its registered
      canvases, so each output's video settings get one (kept and reused:
      removing one restarts all its video). Everything works as with OBS
      Studio's: plugin sources, filters, transitions, audio filters on
      mixer channels, its encoders and outputs. Tested without OBS Studio
      in reach: media, color, text and browser sources; a recording and an
      RTMP stream at once through its x264, both 1080p with sound at the
      same level as with OBS Studio's libobs; audio filters 10 s in, 10 s
      back. `OBSNEXT_HOST_DIAG=1` logs what libobs's outputs do every 2 s
- [x] Properties window generated from `obs_properties` (checkboxes,
      sliders, text, file/folder pickers, lists, colors, fonts, buttons, groups)
- [x] OBS filters on plugin sources: add, remove, enable, edit, reorder
- [x] Plugin audio sent to the mixer (meters, fader, mute, encoder mix);
      channels kept between runs
- [x] Media controls (play, pause, restart, stop, next, previous)
- [x] Clear error when a source's plugin didn't load
- [x] Obsolete plugin types (OBS's `OBS_SOURCE_CAP_OBSOLETE`, e.g. the first
      Noise Suppression) hidden from the lists like in OBS, so filters
      aren't listed twice
      Tested: the 7 old filter and 9 old source versions are hidden, no
      name is listed twice.
- [x] Plugin list scanned in the background at startup when there's no
      up-to-date saved list (first run, or after the plugin host was
      rebuilt), so transitions and filters can be picked right away
- [x] One shared OBS source per name across scenes, like OBS (a webcam is
      opened once, a browser page runs once, audio isn't doubled). Editing
      its settings from one scene now saves them for all its items (they
      used to keep their old copy until edited too).
      Tested: a webcam in two scenes is opened once (one source in the
      plugin host, both items get frames, Program switching between
      them).
- [x] Media (videos), browser, image, window/game capture, webcam and GDI+
      text sources showing in the preview
- [x] Dragging on the preview moves the selected source when it's under
      the pointer, even below others (as in OBS; it used to grab the
      topmost one), and from where the button went down (a press near an
      edge could slide off it before the drag began)
- [x] Webcams that came back at a new USB path: Windows renames a USB
      device's path when it re-enumerates (another port or hub, or at
      boot: `…mi_00#9&3ac30af8&0&0000…` → `…#a&3ac30af8…`), and OBS's
      Video Capture Device only accepts the exact path, so after a restart
      the camera stayed off and its list showed it twice (the saved one
      greyed out). The plugin host now looks for the saved camera / audio
      device at its renamed path when the source starts, switches to it
      and OBS Next saves it for every item using that source. Only a
      renamed path counts (never another camera of the same model).
      Tested with the matching rules (unit tests from a real renamed path)

### 6. Outputs
- [x] Multi-output model: Twitch, YouTube, Kick, custom RTMP, recording;
      shared or independent encoders
- [x] FFmpeg pipeline (NV12 readback → ffmpeg; one encode fanned out to all
      outputs that share an encoder)
- [x] Zero-copy hardware H.264 (Media Foundation: NVENC / AMF / QuickSync),
      falling back to the CPU path
- [x] Virtual camera (feeds OBS Studio's "OBS Virtual Camera" device;
      works in regular Discord and the "Discord Phoenix" client)

### 7. Audio
- [x] Mic and desktop-audio capture, meters, faders, mute
- [x] Audio monitoring ("Monitor (hear in headphones)", post-fader)
      Tested: a monitored test tone shows on Desktop Audio at the
      channel's level, silent with monitoring off.

### 8. Control
- [x] Global hotkeys (scenes, stream/record, mute, push-to-talk, transitions…)
- [x] obs-websocket v5 compatible server (Stream Deck, Touch Portal, …),
      with authentication
- [x] Remote extras: item transforms, filter list/toggle, input settings,
      media actions, blend modes, media status / seek, virtual camera.
      Tested: transforms, filter list, input settings, media actions, item
      visibility, GetStats (real numbers), SaveSourceScreenshot (replies
      once the file is written) and GetSourceScreenshot (base64 image in
      the reply): any scene, group or source, like OBS. The scene on
      Program / Preview is read from its canvas; anything else is drawn on
      a canvas of its own (a scene at its canvas size, a group or source
      at its own size with transparency kept), its sources shown (not
      heard) until they have a picture, then answered (≈0.2 s; 2.5 s at
      most). PNG or JPG (quality), scaled with imageWidth / imageHeight;
      SetInputSettings on an input in several scenes saves it for all its
      items, Get/SetSceneItemBlendMode,
      GetMediaInputStatus, Set/OffsetMediaInputCursor, real `outputBytes`,
      delayed streams report STOPPING then STOPPED once the delay has
      played out, virtual camera start / stop / toggle (frames reach the
      OBS Virtual Camera device)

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
- [x] Encoders and outputs from OBS (x264, NVENC, AMF, QSV incl. HEVC/AV1;
      RTMP, SRT, WHIP, recording) next to the built-in pipeline: Settings →
      Output → Encoder → "OBS ENCODERS". Program is copied into a feed in
      the plugin host every frame and OBS Next's audio mix streamed in
      (libobs track 2); a private libobs view scales it to the output size
      for OBS's encoder and output. Custom servers: srt:// → SRT, https:// →
      WHIP (key = bearer token, Opus audio), else RTMP. CBR at the output's
      bitrate, 2 s keyframes, AAC 160 kbps; other encoder settings are OBS's
      defaults. Built-in FFmpeg pipeline: srt:// works too (MPEG-TS)
      Confirmed: x264 and AMF (H.264, HEVC). NVENC, QSV and AV1 still to
      be confirmed by users with that hardware.
- [x] OBS encoder list without duplicates: deprecated and internal encoders
      (`OBS_ENCODER_CAP_DEPRECATED` / `_INTERNAL`, e.g. the old AMF plugin and
      AMF's non-texture fallbacks) are hidden like in OBS
      Tested: the 4 old / fallback AMF encoders are hidden, no name is
      listed twice.
- [x] OBS's NVENC / AMF / QSV GPU test programs (`obs-nvenc-test.exe`…) and
      its recording / SRT muxer (`obs-ffmpeg-mux.exe`) are copied next to the
      helper (they're looked for next to the running program; without them
      those encoders report no hardware, and recordings fail with "Unable to
      start the recording helper process")
      Confirmed with AMF; NVENC / QSV by users with that hardware.
- [x] OBS-encoder recording (HEVC AMF, .mkv)
- [x] OBS-encoder streams show "Live" only after 3 s connected without a drop
      (libobs reports a reconnecting output as active); 3 drops in a row
      each within 10 s of connecting (counted from the output's "start" /
      "reconnect_success" / "reconnect" signals) stop the output with an
      error instead of retrying forever
- [x] Twitch + HEVC/AV1 refused at start with a clear message. Found: Twitch's
      RTMP ingest accepts the connection, then closes it as soon as HEVC
      video arrives (log: "RTMP send error 10053", reconnect loop). HEVC/AV1
      on Twitch need Enhanced Broadcasting (multitrack), not done yet
      Confirmed for HEVC; AV1 untested (no AV1 GPU here).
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
- [x] "RTWQ setup failed (0xC00D3E85)" from audio capture sources: the
      helper now starts Windows' real-time work queues (`RtwqStartup`) like
      OBS Studio's own `main`, so win-wasapi sources use them instead of
      falling back to their own capture thread
      Tested: win-wasapi desktop and application audio sources start
      with no RTWQ error.
- [x] Smoother display capture: zero-copy took at most one frame per
      15 ms, so a 144 Hz screen gave ~48 uneven fps. Now (nearly) every
      monitor frame is copied (5-slot ring) and the newest is used
- [x] Keys stalling system-wide while OBS Next runs (held keys stop, then
      resume): the plugin host's thread, where plugins live, now handles
      window messages between commands like OBS Studio's UI thread, so a
      keyboard hook a plugin installs there answers Windows right away
- [x] Smoother window/game capture: the render loop phase-locks to plugin
      frame arrivals (renders half a frame after libobs's frames, nudging
      ≤0.5 ms per frame) so the two 60 Hz clocks stop beating
- [x] Game capture: the helper enables SeDebugPrivilege and the GPU
      priority privilege at startup like OBS Studio (`load_debug_privilege`;
      only granted as administrator, logged either way). Works on CS2
- [x] frame-timing.log (next to plugin-host.log): every 5 s, rendered fps,
      late ticks, and per source how many captured frames it moved per
      render (one bucket only = even pacing), longest render, and where our
      ticks land after libobs's frames
- [x] Display capture picks frames by screen time, not arrival: each
      frame's SystemRelativeTime is kept with its slot and the compositor
      uses the one shown 10 ms before the render was due, so a 240 Hz
      screen moves exactly 4 screen frames per 60 fps frame regardless of
      delivery jitter. frame-timing.log: "screen time moved per render"
      (one value = even motion)
- [x] Native window capture with the same timing: OBS window capture
      sources (Windows 10 1903+ method, no enabled filters) are captured by
      OBS Next itself from the source's own settings (window, cursor, client
      area); the OBS source keeps its properties, audio and import. Falls
      back to OBS's frames while the window isn't found (e.g. an elevated
      app when OBS Next isn't admin). Cursor shows whenever it's over the
      window (OBS hides it unless the window is in front)
- [x] Smooth window captures with OBS filters too: OBS Next captures the
      window itself and the image goes through a copy of the source's
      filters in the plugin host (a feed, like filtered scenes); filter
      edits go to both. OBS's own frames show until it's running
      Tested: a filtered window capture gets a new filtered frame every
      render, as smooth as without filters.
- [x] Recordings/streams with OBS encoders: renders now land a quarter
      frame (not half) after libobs's frames, so the copy into the Program
      feed finishes well before libobs's next tick reads it (stutter in
      recordings that the preview didn't fully show)
- [x] 240 Hz screens: display capture keeps every monitor frame (8-slot
      ring), and libobs runs at the exact output rate (60000/1001 for 59.94,
      was rounded up to 60). A 239.76 Hz screen needs 59.94 fps output to
      avoid a skipped frame every ~17 s
- [x] Window capture cursor: OBS's window capture only draws the cursor
      while the captured app is the foreground window (same as OBS Studio)
- [x] No yellow capture border on native display capture (Windows 11;
      falls back to the border if Windows refuses)
- [x] Interact with browser sources (and any source OBS marks interactive):
      source menu → "Interact"; mouse (move, clicks, double clicks, wheel)
      and keyboard (typing, paste, Backspace/arrows/Enter…, Ctrl
      shortcuts) go to the source on the canvas, mapped through the item's
      transform; Esc or Done ends it; global hotkeys pause meanwhile.
      Groups / nested scenes: not yet (top-level items of the edited scene).
      Its bar no longer pushes the preview's controls onto the canvas
- [x] Alpha on plugin sources: the helper now draws every source like OBS
      onto a transparent canvas (premultiplied; browser sources already
      are), and OBS Next un-premultiplies plugin frames, so semi-transparent
      browser edges aren't darkened twice. Scenes/groups with filters keep
      their (premultiplied) image as is in the helper
      Tested: half-transparent pixels of an image source come out exact
      (source screenshots).

- [x] Browser sources keep a real browser profile: the plugin host's plugin
      data lives in %APPDATA%\OBS-Next\plugin_config (was the temp folder),
      and obs-browser's profile is copied once from OBS Studio's (cookies,
      local storage, site permissions; no caches), so overlays have the logins
      and saved settings they had in OBS. Pages' console.log lines now go to
      plugin-host.log (up to 2000 per run) to diagnose overlays
- [x] Input overlays work (aim.bnsbuddy.com controller overlay via the
      Gamepad API; keyboard/mouse overlay via its companion app on
      127.0.0.1:17833): fixed by the real browser profile above
- [x] Input Overlay source (Add Source → Input Overlay), drawn by OBS Next
      itself so it keeps working while a game has focus. Layouts: keyboard +
      mouse, compact WASD + mouse, mouse, Xbox controller, PlayStation
      controller; size and colours in Properties. Shows the mouse wheel
      scrolling and a dot following mouse movement
- [x] Input Overlay "Style": OBS Next (above) or Aim Trainer, the trainer's
      own overlay design (overlay.html / overlaykbm.html) drawn natively
      (`trainer_overlay`: the pages' canvas code ported onto a small path
      rasterizer). Controller (PlayStation / Xbox), keyboard & mouse (full /
      compact / mouse only) with the movement pad (trail, velocity arrow,
      speed bar), accent colour. The 3D versions stay web pages
- [x] Input Overlay frames drawn on the compositor's frame clock (the
      render thread publishes its next frame time; the overlay draws for that
      moment, just before it)
- [x] Aim Trainer style: static layer (keys, mouse body, pad) and text
      glyphs cached, so a moving frame costs ~1 ms at size 1.5 (was ~3 ms);
      the frame clock wakes earlier right after a slow frame
- [x] One shared input reader (`global_input`): keyboard and mouse through
      Raw Input (like the AimTrainerKbmOverlay companion: works while any
      game is focused, raw mouse deltas, wheel), controllers through XInput
      and HID (PlayStation pads over USB/Bluetooth without Steam, generic
      pads), mapped to the browser's standard gamepad layout
- [x] The trainer's overlays served by OBS Next (`overlay_server`, from
      overlays/ in this repo) on 127.0.0.1:17833 (17834/17835 if taken),
      replacing the companion app: /overlaykbm, /overlaykbm3d (same `kbm`
      WebSocket messages), /overlay, /overlay3d (controllers fed by OBS Next
      through a small getGamepads script, so they work unfocused).
      /api/overlay/* forwarded to aim.bnsbuddy.com for PB alerts (polling;
      the live stream endpoint isn't forwarded). Starts when a scene has a
      browser source pointing at one of these pages
- [x] Input Overlay presets: 12 controller models (Xbox Series / One / 360 /
      Elite Series 2, DualSense / DualShock 4 / DualSense Edge, SCUF Instinct
      Pro / Reflex, GameSir G7 SE / T4 Kaleid / Cyclone 2; look-alikes from
      measurements, no logos) flat and in 3D; keyboards: gaming keys, WASD,
      60%, 65%, 75%, TKL, full size, with Keyboard / Mouse toggles. Full
      keyboards light letters, digits and punctuation only while a game is in
      front (fullscreen / borderless or a listed program; never browsers,
      chat apps or OBS Next). Back paddles: each lights with the button it's
      mapped to, or its own report (DualSense Edge back and Fn buttons, read
      over HID). Earlier saved layouts load as the new settings
- [x] Native 3D style (`pad3d`): each model built from distance functions
      (surface nets, baked AO, two-tone shells, rubber grips, clear shell),
      every stick, trigger, button, d-pad and paddle a moving part; drawn on
      an offscreen wgpu device of its own (4× MSAA, studio lighting) and read
      back, ~1.6 ms a frame. Cameras: front, top, angled left / right, back;
      tilts with the left stick, soft shadow, own body colour. Own models:
      .glb / .gltf whose parts move by name (a, stick_l, trigger_r, paddle_1…)

### B. Complete the OBS importer
- [x] Profile import: video settings (base/output resolution, frame rate)
- [x] Audio devices by device (OBS's Windows endpoint ids → device names),
      not just the defaults; application audio capture kept as an OBS source
- [x] Audio monitoring; volume/mute/monitoring of media & browser sources
- [x] Transition (Fade/Cut + duration), Program/Preview scenes, Studio Mode
- [x] Hotkeys: switch scene, show/hide item, mute/unmute, push-to-talk/-mute,
      start/stop streaming & recording, Studio Mode, transition
- [x] Import report: what came over and what didn't (and why)
- [x] Profile import: recording format (MKV/MP4/MOV; OBS's hybrid and
      fragmented MP4 → fragmented MP4; FLV/TS/HLS → MKV, noted), file
      splitting by time or size, "Automatically remux to MP4", replay buffer
      (on + length, saving next to the recordings) and reconnect settings
      (on/off, retry delay, max tries; only keys the profile has). Shown in
      the import preview and the report
- [x] Profile import: audio sample rate (44.1 / 48 kHz), stream delay
      (on with its seconds, or off), manual file splitting and its
      "Split Recording" hotkey
- [x] Audio sync offsets come over with the mixer channels (delays only)
- [x] Tracks per source (OBS `mixers` bit mask → the channel's tracks)
- [x] Balance (`balance`, see E)
- [x] Filters on scenes and groups come over with them

### C. Video and canvas
- [x] Choosable base (canvas) and output (scaled) resolution and frame rate,
      including 29.97/59.94; saved per profile; imported from OBS profiles;
      scenes rescale with the canvas; locked while live. Tested: 1920×1080
      canvas → 1280×720 at 60000/1001 on x264 and AMF recordings
- [x] Downscale filter choice (Settings → Video → Downscale filter:
      Bilinear, Area, Bicubic (default, like OBS), Lanczos), imported from
      OBS profiles (`ScaleType`). Used where the canvas is scaled to the
      output in the NV12 converter (built-in FFmpeg encoding, virtual
      camera, ISO / vertical outputs) and by libobs for OBS encoders. The
      Media Foundation GPU encoders keep scaling on the video engine
      Tested on the virtual camera: Bilinear, Bicubic, Lanczos and Area
      each give their own result at 1.5x.
- [x] Color format, color space and range: Settings → Video picks Rec. 709
      / Rec. 601 / sRGB and Limited / Full range, used by the GPU NV12
      conversion, the hardware encoder, FFmpeg's colour tags, ISO recordings
      and OBS encoders; imported from an OBS profile. Format stays NV12 (HDR
      and 10-bit formats are reported on import, not converted). Tested:
      Rec. 601 / 709 / sRGB × Limited / Full tags in x264 and AMF H.264
      files (fixed: x264 files had "unknown" primaries / transfer, GPU
      H.264 files always said BT.709). GPU HEVC keeps the encoder's tags
- [x] Blend modes per item (Normal, Additive, Subtract, Screen, Multiply,
      Lighten, Darken), imported from OBS, set in Edit Transform. Tested:
      each mode's pixels match linear-light blending (like OBS) within ±2
- [x] Scale filtering per item (Edit Transform → Scale filtering: Bilinear,
      Point, Bicubic, Lanczos, Area), saved with the scene and imported from
      OBS (`scale_filter`). Shaders checked in WebGPU on a test image, and
      in the app: Point keeps hard edges, the others ramp differently
- [x] Vertical canvas (9:16), native: Settings → Video → "Vertical canvas"
      (on, 1080×1920 / 720×1280 / 1440×2560). Vertical scenes (Scenes panel
      "Add vertical scene" button, or a scene's menu → "Vertical canvas
      (9:16)", which converts its layout) are laid out on the portrait
      canvas and shown in the Vertical panel (menu → Panels → Vertical),
      edited there like the main canvas (click it: the Sources panel follows
      it; click the main canvas to come back). Clicking a vertical scene
      puts it on the vertical canvas (Program never takes one; hotkeys,
      automation and remote control are rerouted). Outputs: Settings →
      Output → an output's Canvas → "Vertical (9:16)": streamed / recorded
      with the main ones (Start Streaming / Recording), each its own FFmpeg
      (the output's codec and bitrate; OBS encoders: the GPU's H.264),
      recordings "OBS-Next Vertical <date>", audio: the output's first
      track. Drawn every frame as an extra GPU canvas (shared with ISO),
      read back only while a vertical output runs. [x] Replay buffer on the
      vertical canvas: a Replay Buffer output's Canvas → "Vertical (9:16)"
      (one replay buffer per canvas; "Save Replay" saves both, the vertical
      one as "Vertical Replay <date>.mkv"; same segments-in-a-circle as the
      main one). [x] Fitted items (no transform yet) inside groups and
      nested scenes fit that group's / scene's own canvas (a vertical scene
      nested in another is portrait), on screen and when editing.
      Fixed after first tests: picking a
      vertical scene switches the main preview to the vertical canvas
      (edited there; "← Main canvas" or picking a main scene comes back;
      the Vertical panel is a monitor, click it to edit), highlights the
      scene and turns the canvas on; badge "9:16 ACTIVE" on the canvas,
      "9:16 LIVE" only while a vertical output runs; its card shows the
      vertical canvas
      Scene changes on the vertical canvas use the main transition (Fade;
      Move: matching sources glide; Cut: cut; OBS transitions — stinger,
      swipe, slide, luma wipe, plugins — run as their own copy in the
      plugin host at the vertical size, between two scene feeds of their
      own; a fade if it isn't ready). Stingers fit the height: they run at
      the main canvas's shape at the vertical height (e.g. 3414×1920) with
      the scenes in the middle, and the vertical canvas shows the middle
      1080 columns (the video keeps its proportions, sides cropped).
      Selection lines stay inside the canvas (handles may sit just
      outside); "← Main canvas" no longer pushes the control bar up.
      Two canvases: transitions run within each (horizontal ↔ vertical is
      a change of view, not of Program). While a vertical scene is edited
      and nothing uses the main canvas (no stream, recording, replay,
      virtual camera, ISO, projector or transition), the main scene
      unloads like any scene left (unless "Keep in memory") and its card
      stops updating; it comes back when you return to it.

- [x] Real scene thumbnails: each scene card shows the last frame the scene
      had on Program/Preview (384 px wide; every 3 s while on screen, see
      D); scenes not shown yet say so instead of placeholder art
- [x] Keep thumbnails between runs: saved as small PNGs per collection on
      exit, shown until each scene draws a fresh one. Tested: the saved picture
      shows on the scene card from the first frame of the next start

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
- [x] Audio tracks 1–6, like OBS: each mixer channel's gear menu →
      "TRACKS" picks the tracks it's mixed into (all six by default, like
      OBS; imported from OBS's per-source `mixers`; obs-websocket
      Get/SetInputAudioTracks). Settings → Output → an output's "Audio
      tracks": recordings and replay buffers carry any (each its own audio
      stream in the file), streams one. Built-in pipeline: the mixer makes
      one mix per track; the session's tracks go to FFmpeg interleaved on
      the one audio socket (2 channels per track) and are split there
      (`asplit` + `pan`); shared encoders with different tracks per output
      give each destination its own (`tee` `select`). OBS encoders: one
      program audio feed per track in the plugin host, OBS Next track t on
      libobs mix t, one audio encoder per track; tracks 1–5 only (mix 0
      stays the transitions')
- [x] Recording formats: MKV, MP4, fragmented MP4, MOV (Settings → Output
      → Recording → Format; plain MP4/MOV warn that a crash loses the
      file). Both pipelines (OBS encoders: `ffmpeg_muxer` by extension,
      fragmented MP4 through its muxer settings). Pausing joins parts in
      the same format; "MP4 copy" is offered for MKV only. Replay saves
      stay MKV. Tried in FFmpeg here: MP4 / fMP4 / MOV with two AAC
      tracks from raw H.264 + split audio; joining MPEG-TS parts into MP4
      needs `aac_adtstoasc` (added)
- [x] HEVC on the built-in GPU path: "Independent (NVENC/AMF/QSV HEVC)";
      Media Foundation's hardware HEVC encoder (`MFVideoFormat_HEVC`,
      Main profile), FFmpeg `-f hevc` + copy; falls back to FFmpeg's
      hevc_nvenc / hevc_amf / hevc_qsv. Refused on Twitch (H.264 only).
      HEVC to YouTube / custom RTMP needs an FFmpeg with Enhanced FLV
      (6.1+). Imported OBS HEVC encoders map to these
- [~] AV1 on the built-in encoders: "Independent (NVENC / AMF / QSV AV1)"
      through FFmpeg's av1_nvenc / av1_amf / av1_qsv (frames read back from
      the GPU; no Media Foundation path). Needs an RTX 40 / RX 7000 / Arc GPU;
      refused for Twitch; RTMP to YouTube needs FFmpeg 6.1+ (enhanced FLV)
- [x] Auto-reconnect for built-in streams: a stream whose FFmpeg ends while
      live is restarted after 2, 4, 8… s (max 30 s, 10 tries), output shown
      as Connecting; tries start over once it's been up 60 s. Failing within
      5 s three times stops it (bad key / refused) unless it had already
      been live a minute (then it's the network: keep trying). OBS-encoder
      streams reconnect inside libobs (see the A section)
- [x] Dropped-frame warning (built-in streams): over 2% of frames dropped in
      10 s → a notice, at most once a minute
- [x] Adaptive bitrate (per stream output: "Lower the bitrate while the
      connection can't keep up"). OBS encoders: rtmp_output's `dyn_bitrate`.
      Built-in GPU encoders (H.264/HEVC via Media Foundation): over 2% of
      frames dropped in 2 s → bitrate −25% (floor 40%), 10 s calm → +10% up
      to the set bitrate, changed live through CODECAPI_AVEncCommonMeanBitRate
      (if the vendor's encoder takes it); messages say when it changes.
      x264 / AV1 (FFmpeg encodes) can't change bitrate mid-stream
- [x] Stream keys in Windows Credential Manager (Generic credentials,
      "OBS-Next/stream-key/<id>"): saving a profile stores each key there,
      reads it back, and only then leaves it out of the profile file (which
      keeps the id); a key that can't be stored stays in the file. Opening a
      profile fills the keys back in. A copied profile gets its own ids;
      deleting a profile or clearing a key removes its stored key

- [x] Controls panel lists only outputs that are on
- [x] Scene thumbnails: a snapshot every 3 s of the Program / Preview scene
      (was every 0.5 s, and the cards showed the live canvas), one more as a
      scene leaves the screen, and the new scene's first one 0.5 s after

- [x] Stream delay (Settings → Stream → Stream delay, 1–1800 s; OBS's
      Advanced → Stream Delay). Built-in encoders: each delayed stream
      goes to a local relay that holds it and sends it on N s later with
      an FFmpeg that only copies (first seconds pre-rolled so FFmpeg's
      probing doesn't add to the delay); a relay that can't send ends the
      stream (reconnect takes over). OBS encoders: libobs's own delay
      (keeps the cutoff point across reconnects). Stop: the stream goes on
      until the delay has played out; pressing the button again ends it
      at once. Vertical streams delayed too. Tested (built-in x264, 5 s, to
      a local RTMP server): every frame arrived, the stream ran on 5.2 s
      after Stop. OBS encoder (x264, 5 s): libobs's delay active, first bytes 8 s after
      Start, ran on 6.7 s after Stop, every frame arrived
- [x] Manual file splitting: Split next to Pause, "Split recording file"
      hotkey, obs-websocket SplitRecordFile (now with the RecordFileChanged
      event). Built-in encoders start the new file before closing the old
      one; OBS encoders use libobs's split (recordings are always started
      ready for it). Tested: x264, AMF and OBS x264, no frame lost at the
      split and no preview hitch (the encoders' lock is no longer held
      while FFmpeg and the GPU encoder start)
- [x] Audio sample rate for streams and recordings (Settings → Audio →
      Format: 48 or 44.1 kHz). The mixer stays at 48 kHz; built-in
      encoders convert when encoding, the plugin host runs libobs at the
      chosen rate and converts what it sends back to 48 kHz. Tested: 44.1 kHz
      in x264, AMF and OBS x264 recordings

### E. Audio
- [x] Mixer with many channels: strips keep a minimum width (96 px) and
      the mixer scrolls sideways instead of squeezing them
- [x] Sync offset per mixer channel (0–2000 ms, in "Filters & sync offset…"):
      delays the channel so it lines up with slower video, e.g. a webcam
      coming through the plugin host
- [x] Mono downmix; [x] balance — per channel (gear menu → Mono; balance in
      Advanced Audio Properties): applied in the encoder mix and in
      monitoring (`ChannelFeed::shape`; OBS's "Linear" balance, center keeps
      both sides full). Saved with the collection, imported from OBS
      (`balance`, flag `OBS_SOURCE_FLAG_FORCE_MONO`)
- [x] Per-channel tracks (see D)
- [x] Less webcam latency: the plugin host now announces each frame in
      the same libobs tick once its GPU copy is done (waits up to 2.5 ms,
      else next tick as before): one frame (~17 ms) less for webcams and
      every other OBS source. Turning off "Use buffering" in a Video Capture
      Device's properties removes libobs's own buffering too (OBS's option)
- [x] Advanced Audio Properties window (mixer header's sliders button, or a
      channel's gear menu): every channel's volume (dB), mono, balance, sync
      offset, monitoring mode and tracks in one table. obs-websocket:
      Get/SetInputAudioBalance, …SyncOffset, …MonitorType
- [x] Monitoring (monitor-only confirmed); [x] device choice (Advanced Audio Properties → "Monitoring device",
      saved in settings.json; falls back to the default if it's gone) and
      "Monitor Only (mute output)" (heard, left out of streams/recordings;
      imported from OBS's monitoring_type 1)
- [x] Mixer strips: a headphones button next to mute toggles monitoring
      (accent = monitor and output, amber = monitor only); not on desktop
      audio (it would echo)
- [x] Settings → Audio: format (48 kHz stereo), mixer channels and their
      devices (add / change / remove), monitoring device, a shortcut to
      Advanced Audio Properties
- [x] Settings → Stream: stream destinations' on/off, server and key (the
      Output page's draft, same Save) and reconnecting: on/off, tries, first
      wait, saved in settings.json; OBS encoders get them through
      `obs_output_set_reconnect_settings`

### F. Everyday usability
- [x] Hidden plugin audio sources (app audio capture, media…) are silent and
      leave the mixer while hidden, like OBS (their volume, filters and sync
      offset are kept); also when their scene isn't on screen
- [x] Groups expand in the Sources panel (arrow on the group row): their
      sources listed under it with show/hide, lock, Properties & filters,
      move up/down and remove. Click one (or double-click it on the
      canvas) to select it: move, resize by the corners (Shift: free
      aspect), arrow-key nudge and snapping to the group's edges, all in
      the group's own space; click elsewhere to go back to the scene
- [x] Canvas editing: rotated items resize by their corners too (in their
      own frame, opposite corner stays put); handles just outside the
      canvas edge can be grabbed (items sticking out of the narrow vertical
      canvas); a duplicated scene starts its own native sources (they had
      no size, so couldn't be picked or resized)
- [x] Undo/redo for scene and source edits: Ctrl+Z / Ctrl+Y (or
      Ctrl+Shift+Z), menu → Edit. Snapshots of the scenes and groups (not
      the mixer, not which scene is live) are taken once an edit settles
      (mouse up, not typing; checked every 0.3 s), 60 deep, per collection.
      Undoing restores in place: sources that still match (scene, name,
      kind, type) keep running, with settings and filters put back; the
      rest are stopped or created. Program / Preview stay where they are
- [x] Copy/paste: Ctrl+C / Ctrl+V on the selected source (pasted above the
      selected one in the scene being edited, as a new copy each time;
      works across scenes), Delete removes it. Source menu (row and canvas
      right-click): Copy / Paste, Copy / Paste transform, Copy / Paste
      filters (added after the target's own). [x] Duplicate scenes (was
      already there)
- [x] Projectors: Program, Preview and Multiview windows (menu → View, or
      the canvas "Preview" chip). Double-click or F11: fullscreen on the
      display the window is on; Esc leaves fullscreen, then closes; right-
      click menu. Multiview: Preview + Program live on top, the first 8
      scenes below (live when on screen, else their latest snapshot); click
      = Preview in Studio Mode (Program otherwise), double-click = Program.
      [x] Single-source projectors: a scene's right-click menu or a
      source's ⋯ menu → Open projector (that scene, group or source alone,
      at its own size, live; its plugin sources keep rendering while it's
      open). Tested: a plugin image source's projector shows it live
      [x] No title bar (it showed when a projector was captured or shared,
      e.g. a Discord screen share at 60 fps instead of the 30 fps camera):
      minimize / maximize / close as a translucent pill in the top right,
      faded in only while the pointer is over the projector; drag the
      picture to move it, its edges to resize. The window keeps its title
      for window pickers. Tested: no frame, the pill hidden until hovered,
      close from the pill
- [x] Stats panel (dockable, menu → Panels → Stats): canvas, rendering fps,
      render time avg / max against the frame budget, late frames, OBS
      Next's CPU and memory, and per output (stream, recording, replay)
      time and dropped frames (built-in encoders; OBS encoders count in
      libobs). Shown as tiles that flow into as many columns as fit and
      wrap their text (a narrow panel squeezed the grid and hid values).
      Its numbers checked through obs-websocket GetStats and the panel
      itself
- [x] Quick transitions and a T-bar in Studio Mode: "Cut" and "Fade"
      (300 ms) buttons above the transition button (which now shows the
      chosen transition's name), and a T-bar below it: pull down to blend
      Preview in by hand (it goes live as you pull, like OBS), let go past
      the middle to keep it, before the middle to go back
- [x] Screenshots of Program as PNG (menu → View → Screenshot of Program,
      a "Screenshot of Program" hotkey, imported OBS `OBSBasic.Screenshot`,
      obs-websocket Save/GetSourceScreenshot for any scene or source): saved as
      "Screenshot <date>.png" in the recording folder. [x] Single sources:
      a scene's right-click menu or a source's ⋯ menu → Screenshot
      ("Screenshot <name> <date>.png", its own size; transparent around a
      group or source). Tested: a half-transparent image source's PNG is
      exact
- [x] Setup wizard on first run (no settings.json yet; menu → Setup
      wizard… any time): import from OBS Studio, or streaming/recording,
      video size and fps, service, server and key; the encoder follows the
      GPU (NVENC / AMF / QSV, else x264) and the stream bitrate the size,
      fps and service. [ ] Bandwidth test
- [x] Keyboard navigation and screen reader labels: every button, tab,
      scene / source row, mixer fader, mute / monitor toggle, switch, menu,
      combo box, text box and number field has a name for screen readers
      (with its on/off or selected state); Tab visits them in reading
      order with a ring on whatever has focus, Enter / Space press, arrows
      / PageUp / PageDown / Home set a fader's volume; Help lists the
      shortcuts. Tested through UI Automation (what Narrator / NVDA read)
      and with the keyboard on the Studio and Settings pages. Left: egui_dock's
      panel splitters have no name, and the toolbar's right-hand buttons
      are visited right to left. [ ] Translations

- [~] Export / back up settings, profiles and collections in one file:
      Settings → General → Backup exports settings, every profile and
      collection and the panel layout as one `.obsnext-backup` file (stream
      keys only if ticked). Restore adds/replaces same-named profiles and
      collections, reloads everything live, puts keys back in Credential
      Manager, and saves the current setup to `backups\` first

### G. Native features (OBS Studio needs plugins for these)
- [x] Multistream Chat source (Add Source → Multistream Chat): Twitch,
      YouTube and Kick chat in one feed, drawn by OBS Next (no browser
      source, no StreamElements / third-party hub), from the Chat panel's
      connections (`chat_bus`: handed over on the connections' threads, so
      it keeps moving while minimized). Styles: Halo (glowing cards with a
      role tile), Bubbles, Minimal; vertical (newest at the bottom / top)
      or horizontal; full-width or fitted cards, aligned left / right /
      centre; zoom, glow, corner roundness, card opacity, transparency of
      the whole chat, perspective tilt
      both ways; role icons, platform name, timestamps, fading old
      messages, entry animation, smooth scrolling. Colours per role
      (streamer, mod, VIP, subscriber, artist, bot, viewer), one colour, or
      each chatter's own; role tags (editable), Tier 2 / 3 tags, custom
      tags per user, pronouns (pronouns.alejo.io). Messages: how many,
      hide after N s, lines per message, hide !commands, ignored users,
      bot names, emote size, bigger emotes in emote-only messages
      (Twitch's larger image), animated GIF / WebP emotes, BTTV / FFZ / 7TV
      emotes and Twemoji, any Windows font or a font file, symbol / CJK
      fallback fonts. Events with their own cards (colour, a sweep of
      light): subs, resubs, gifted subs (one card per bundle), cheers (and
      the smallest shown), raids (and the smallest), follows and channel
      point redemptions (EventSub, signed in), Super Chats / Stickers,
      YouTube members and gifted memberships, Kick subs / gifts; texts with
      {name} {amount} {months} {tier} {reward}; events only. Deleted and
      timed-out messages leave. Properties: folding sections, a live
      preview and 21 test buttons (every role, emote-only, YouTube, Kick,
      every event, clear). Cards are drawn once (CPU) and only moved after:
      a message a second costs ~8% of one core, an idle chat nothing.
      [x] Frame rate (Look): same as the canvas (default), 30 or 60 fps,
      never above the canvas; measured at 60 fps: a new chat frame on
      every canvas frame (30 fps: every other one, evenly), ~5 ms a frame
      tilted. OBSNEXT_CHAT_DIAG=1 writes chat-diag.log (chat frames per
      second and gaps, UI frames showing a new canvas frame). Debug builds
      optimized (opt-level 1, dependencies 3): an unoptimized build drew
      the tilted chat in 44 ms (~22 fps), now ~10 ms.
      Tested with a scripted Twitch chat (mock IRC: roles, emotes, resub,
      raid, cheer, gift bundle, bot, command) in all three styles,
      horizontal and tilted, and the test buttons. Fixed on the way: Input
      Overlay frames reached the compositor straight-alpha though it takes
      them premultiplied (soft edges came out too bright)
- [x] Alerts Box, Goal Bar and Events Ticker (Add Source): drawn by OBS
      Next in the Multistream Chat's styles (Halo / Bubbles / Minimal, its
      card drawing, colours and fonts; "Copy chat look" copies a chat
      source's), fed by the same events (`chat_overlay::widgets`).
      Alerts: one at a time, the rest queued (pause between, shown for N
      s), drop / rise / slide / fade in, sweep of light, time-left bar,
      the chatter's message; sounds per event (five built in, made in
      code, or any file: WAV read directly, others through FFmpeg) on the
      source's own mixer channel (volume, monitoring, tracks like any
      channel). Goal: subs (gifts and memberships count), follows or bits
      toward a target, the count saved with the scene; Add / Take away /
      Start over buttons; test alerts never count. Ticker: the latest
      events in a row, newest on the right, fading the oldest. Widget test
      buttons reach only the widgets (the chat's only the chat). Tested
      with the scripted Twitch chat at 60 fps: alerts queued and shown in
      turn, their sounds in a recording with the other channels muted
      (~1 s every 6.5 s, silence between), the goal counting 1 + 5 + 1 + 5
      and saving, the ticker scrolling; frames of all three in every style
      checked (`widget_shots`)
- [x] Stream Timer and Now Playing (Add Source), in the same styles.
      Timer: a countdown (Start / pause, Reset, a minute more or less; it
      keeps running across restarts, since it's saved as "running since"
      and shows its own words at zero) or the time since going live
      (optionally hidden while offline). Now Playing: the song Windows'
      media controls show (Spotify, browsers, other players; no sign-in):
      title, artist, cover, progress, sliding in when the song changes,
      optionally hidden while paused; read once a second only while a
      source asks (`core::now_playing`). Tested: the countdown, uptime and
      end text in a running instance; the media session read with its
      cover and length; frames in every style
- [x] Chat profile pictures and badge images (Multistream Chat options):
      the chatter's picture in place of the role icon (YouTube sends it;
      Twitch's from api.ivr.fi, Kick's from kick.com, looked up once per
      chatter), Twitch's own badge images before the name (the Chat
      panel's set, else the global one). Tested: real lookups, frames in
      every style
- [ ] Kick: Kicks gifts and pinned messages (their chat events aren't
      documented: log unknown ones to capture real examples first);
      pinned messages on Twitch / YouTube
- [x] ISO recordings: a scene's right-click menu → "Record separately
      (ISO)" (scene card shows an ISO badge). While recording, each such
      scene is also drawn into its own canvas (whatever is on Program),
      converted to NV12 on the GPU, read back and piped to its own FFmpeg:
      "<scene> ISO <date>.mkv" in the recording folder, video only (the main
      recording has the audio; they start together), the recording output's
      encoder and bitrate (OBS / AV1 encoders: the GPU's H.264 through
      FFmpeg). Also switched on / off mid-recording. Stats panel: one tile
      per ISO. A single source: put it in a scene of its own. [x] Audio:
      the recording's first track from the mixer (AAC 160k, loopback TCP
      like the main recordings). [x] Following pause: pausing the
      recording pauses ISO and vertical recordings too (frames and audio
      left out, the file goes on where it stopped). Tested: 4 s recorded,
      4 s paused, 4 s recorded → ISO file 8.4 s like the main one, audio
      and video ending together
- [x] Move transition (Settings → Video → Transition → Move): sources with
      the same name in both scenes glide to their new place, size, rotation
      and crop (eased); the others fade out / in. Works with the T-bar.
      Only items placed straight on the scene move (not inside groups)
- [x] Automation (Settings → Automation): rules "when → then (otherwise)".
      When: a window is in front (title or program name contains…), a
      scene is live, while streaming, while recording, a time of day, every
      N minutes. Then / otherwise: switch scene (Program, also in Studio
      Mode), show / hide a source, start / stop / pause streaming,
      recording, replay buffer, save replay, mute / unmute, screenshot,
      Studio Mode. Checked 4× a second, fire on the change (not at
      startup), saved in settings.json. [x] "A chat message contains…"
      (Twitch / Kick, from the Chat panel's channels; fires per message,
      e.g. !brb → switch scene). Window rules ignore OBS Next's own
      window (clicking around in it doesn't count as "the game left the
      front"). [x] Twitch event triggers ("A Twitch event happens": new
      follower, sub / resub (at least N months), gifted subs (at least N),
      cheer (at least N bits), raid (at least N viewers), a channel point
      reward by name, stream live / ended; from the Activity Feed's live
      updates, which stay on for such rules; its Test entries fire them).
      Tested with a local EventSub server: a 1,500-bit cheer switched to the
      1,000+ rule's scene and not the 5,000+ one, a reward matched by name.
      Fixed on the way: chat messages that arrived between two automation
      checks (4× a second) were missed by "A chat message contains".
      [ ] Tips from StreamElements / Streamlabs
- [x] Chat panel (dockable, menu → Panels → Chat; Settings → Chat):
      Twitch (anonymous IRC over WebSocket, no account) and Kick (its
      public Pusher channel; chatroom id looked up from kick.com, or typed
      in if kick.com refuses), read-only, reconnecting by itself. Badges
      (host, mod, VIP, sub), subs / raids / gifts highlighted, /me, Kick
      emotes shown by name. Look, with a live preview and "back to the
      default" (clean and dark): font (regular / monospace) and size,
      background, text, names (viewers' colours, too-dark ones lightened,
      or one colour; bold), badges / platform / time on or off, message
      cards and their colour, highlight colour, spacing, how many kept.
      New dependencies: tungstenite, native-tls (SChannel on Windows).
      [x] Twitch sign-in (Settings → Chat → Twitch account; "Read-only"
      or "Use my account"): device-code sign-in on twitch.tv/activate (no
      password through OBS Next; needs a Twitch app's Client ID, public
      client, from dev.twitch.tv/console), tokens in Credential Manager,
      refreshed when they expire. Then the panel has a typing box (Chat,
      Reply from a message's menu) and, as streamer / moderator: delete
      message, time out (1 min, 10 min, 1 h, 1 day), ban, unban (message
      menu); chat modes, announcing and clearing are in the native Twitch
      chat's gear menu (below). Deleted and timed-out
      messages show struck through. Helix API through a small built-in
      HTTPS client. Links open in the default browser (ShellExecute; was
      `explorer <url>`, which opened Documents). Channel names apply once
      typing pauses (~1 s): chat used to reconnect and look the channel up
      on every key, so a lookup for a half-typed name ("no Twitch user")
      could land last; stale lookups are now dropped. [~] Emote images:
      Twitch (from the message's emote tags, Twitch's CDN) and Kick
      ("[emote:id:name]", PNG / GIF / WebP), fetched once each in the
      background (6 at a time, ≤4 MB, scaled to ≤112 px), animated ones
      playing (see "Native Twitch chat" below for BTTV / FFZ / 7TV and
      emoji); their name shows until loaded or if it fails; Settings →
      Chat → Show → "Emotes and emoji". Twitch's confirmed; Kick's not
      yet. [~] YouTube chat (Settings → Chat → YouTube: @handle, channel
      link / id or video link), read like youtube.com does (no key,
      read-only, unofficial): the channel's /live page → video → its chat
      page (starts on "Live chat", not "Top chat") → YouTube's own
      get_live_chat every 1–10 s as it asks. Messages with YouTube emoji as
      images, MOD / HOST / MEMBER badges, Super Chats / Stickers,
      memberships and gifted memberships highlighted, deleted messages
      struck through. Not live: checks again (2 → 30 s); stream ends: finds
      the next. [~] Kick sign-in (Settings → Chat → Kick account: your
      Kick app's Client ID + Secret, redirect http://localhost:47423/callback;
      OAuth 2.1 + PKCE in the browser, answer caught on that port; tokens
      and secret in Credential Manager, refreshed when expired): send and
      reply in Kick chat (Twitch / Kick picker by the typing box when signed
      in to both), right-click a Kick message: delete, time out (minutes,
      1–10080), ban, unban. Help → "Kick chat" guide.
      [x] Native Twitch chat (like Twitch's own chat and the StreamElements
      dock): Twitch's look by default (Settings → Chat → Look → "Start
      from": Twitch's look / Simple). Badge images (Helix when signed in,
      else api.ivr.fi; label fallback), Twitch's default name colours for
      viewers without one. Emotes: Twitch's (animated when they are), and
      the channel's and everyone's BTTV, FFZ and 7TV emotes (zero-width
      ones drawn over the one before); animated GIF / WebP (≤60 frames,
      only repainting when a frame changes; "Animated" off = first
      frame); emoji as Twemoji images (skin tones, ZWJ sequences, flags,
      keycaps). Replies ("Replying to @x: …"), /me in the name colour,
      announcements (their colour), highlighted messages, first-time
      chatters, cheers, mentions of you (red tint). Signed in: delete /
      time out (10 min) / ban icons on each message (Settings → "Mod
      icons"); chat mode chips (Slow 30 s, Followers 10 min, Subs-only,
      Emote-only, Unique chat; click to turn off); gear menu with slow
      (3–120 s), followers-only (any … 3 months), subs / emote-only /
      unique chat, "Announce what's typed", chat commands, "Clear chat for
      everyone…" (asks first). Commands typed in the box: /ban, /unban,
      /timeout (10m, 1h, 2d…), /untimeout, /slow, /slowoff, /followers,
      /followersoff, /subscribers, /emoteonly, /uniquechat (and …off),
      /clear, /announce, /help. Emote picker (this channel / everyone /
      emoji, with search) and Tab completion of emote names and @names.
      [x] User cards: click a chatter's name (or right-click → User
      card…): their badges, when the account was made, when they followed
      the channel (your own channel; needs the new sign-in), their bio,
      their messages this session, Copy name / Open channel / Shout out,
      and time out / ban / unban when signed in. Tested with a local chat
      server: the card loaded the account's date and bio from Twitch and
      listed only that chatter's 3 messages. [ ] Pinned messages (Twitch
      has no public API for them yet), polls, predictions
- [~] Help → "Twitch chat: sign in to type and moderate": the steps to
      register a Twitch app (public client, redirect http://localhost) and
      sign in, with buttons to the developer console and Settings → Chat
      (which links back to it), plus what common errors mean
- [~] Twitch dashboard panels (menu → Panels), for the signed-in account's
      own channel, like StreamElements' docks: **Twitch Stats** (live or
      offline, uptime, viewers and the peak, followers and new ones this
      session, subscribers and sub points, people in chat, category,
      newest follower; every 30 s while open), **Activity Feed** (follows,
      subs and resubs with their message, gifted subs, cheers, raids with a
      Shout out button, channel point redemptions, going live / offline,
      title or category changes, as they happen through EventSub over
      WebSocket; filter chips, sample entries to try it, kept between runs
      in `activity-feed.json`) and **Stream Information** (title with its
      140-character count, category search, tags with Twitch's rules,
      language, content classification, branded content; Save sends only
      what changed). Twitch doesn't let apps change the go-live
      notification: the panel links to the Stream Manager. Sign-ins from
      before these panels lack their scopes: each panel says what signing
      in again adds. Expired tokens are refreshed once for everyone (the
      chat and the panels share it: Twitch's refresh tokens work once).
      Tested on a real channel (stats, stream information, EventSub with
      the old sign-in's 4 event types) and with a local EventSub server
      (every event kind, a repeated message dropped, `session_reconnect`).
      Saving stream information, subs, chatters and the other 6 event
      types still to be checked after signing in again
- [x] Hotkeys page with two mixer channels of the same name (an audio
      device and a capture source both called "game"): one entry for the
      name ("2 channels"), and its mute / push-to-talk hotkeys act on both
      (they only reached the first); the clashing-ID warning is gone

### H. Performance (beat OBS)
- [~] No stutter with floating panels / in Settings: windows are presented
      without waiting for vsync (each floating panel used to cost one more
      refresh per frame), the OBS install lookup is cached instead of
      checking folders on disk several times per frame, and the plugin
      list is shared instead of copied every frame
      A short hitch of the whole UI (preview too) when the mouse swept
      over the window: mouse movement counted as an edit, so the scene
      collection was saved on the UI thread every 2 s; now only real
      input counts and saving runs on a background thread (UI frames
      stay under 1 ms while sweeping).
- [x] UI frames paced to the monitor: the UI draws at most once per
      refresh of the monitor it's on (no vsync wait, so floating panels
      don't add a refresh each), and the render thread asks for a repaint
      per canvas frame only while a live canvas is shown. It used to wait
      for each rendered canvas frame, which made the UI feel sluggish
      (input waited on the canvas, and egui's repaints doubled up)
- [x] Keep in memory: a scene's menu → "Keep in memory", a plugin
      source's menu → "Keep loaded off screen", or Settings → Advanced →
      "Keep every scene loaded": their sources keep rendering (not heard)
      while off screen, so switching is instant and videos / browser
      animations don't restart. Off by default (like OBS: off-screen
      sources pause)
- [x] Scenes autosave: checked every 2 s only after mouse / keyboard
      input; otherwise every 20 s (remote control, automation, hotkeys from
      another app). Closing always saves. Tested: a remote-control change was
      saved after 16 s. A collection that can't be read is now copied aside
      (`.json.unreadable-…`) before autosave writes over it
      Mouse movement alone no longer counts as input (checking a big
      collection while hovering showed as a hitch every 2 s), and the
      text is made and written on a background thread (a newer save
      always wins).
- [x] Frame-time and GPU-time measurement in the stats panel: GPU time
      per frame from timestamp queries (when the GPU has them), frame time
      (time between frames, average and longest), CPU render time
      Tested: shown in the Stats panel (render, GPU and frame time
      against the budget).
- [x] Do no work for hidden panels and a minimized window: minimized (and
      no projector or floating panel open), the UI ticks 10 times a second
      and draws nothing, the render thread stops waking it each frame, and
      the Studio Mode preview isn't composited. Hidden dock tabs were
      already skipped (egui_dock draws only the visible ones)
- [x] The window redraws at the canvas rate only while a live canvas is on
      screen (preview, projector, vertical canvas). Otherwise (Settings,
      Help, the preview tab behind another) it redraws for input and its
      own timer: ~30 fps in Studio for meters, ~20 fps elsewhere. Scene
      cards showing Program / Preview refresh with that timer
      Tested: ~30 fps with the preview tab behind another, the canvas
      rate with it shown.
- [x] Zero-copy everywhere: display capture → compositor → encoder (no
      CPU readback unless an output needs it). Display capture, plugin
      sources and the main GPU H.264 / HEVC outputs already were; now ISO
      recordings and the vertical canvas's streams / recordings with GPU
      H.264 / HEVC presets are too (each gets its own Media Foundation
      encoder fed from a shared texture ring), and an extra canvas is only
      converted to NV12 and read back when x264 / AV1 needs it. Still on
      the CPU by nature: x264, FFmpeg's AV1 encoders, the virtual camera
      Confirmed on AMD.
- [x] Startup time: load plugins in the background, show the UI immediately.
      The plugin host already starts as its own process and the plugin
      scan runs on a thread; commands to it are now written by their own
      thread too, so the UI no longer waits while libobs starts (with many
      plugin sources the pipe filled and the UI froze until it was up)
      Measured: window after 1.1 s, Studio ready after 2.0 s, plugins
      loading behind it.
- [~] Benchmarks against OBS Studio on the same scene collection: Stats
      panel → "Run benchmark (60 s)" saves per-second CSV + a summary to
      `benchmarks\`; docs/BENCHMARKS.md has the procedure for both apps.
      [ ] Results

### I. Shipping
- [x] Installer and auto-update (code signing postponed): Inno Setup installer
      (installer/obs-next.iss: per-user by default, Start menu / desktop
      shortcuts, uninstaller, FFmpeg included), exe icon and version info
      (build.rs). Tagging vX.Y.Z builds and publishes it on GitHub Releases
      (.github/workflows/release.yml); the app checks once a day (or ⋮ →
      Check for updates…) and installs on request. Signing is wired into
      the release workflow, off until a certificate is added
      (docs/RELEASING.md)
- [x] Crash reports (with the user's consent) and a log viewer: panics write
      crashes/crash-<time>.txt (message, place, backtrace, version, Windows
      build); an unclean exit is noticed too. The next start offers to open
      a prefilled GitHub issue (the user submits it) or the logs. ⋮ → View
      logs… shows the plugin host, encoder, frame-timing logs and crash
      reports, with search and copy
      Tested: a panic's report (no personal paths), the next start's
      offer, the log viewer; a hard crash is offered without an old
      report.
- [x] CI: build, `cargo test`, clippy on every change
      (.github/workflows/ci.yml; clippy reports but doesn't block yet)
- [ ] Linux, then macOS (compositor and plugin host are mostly portable;
      capture and encoders aren't)

---

## Known issues
None right now.
