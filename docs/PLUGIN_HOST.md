# Plugin host & OBS import

## Plugin host (OBS plugin compatibility)

OBS plugins expect a full libobs (C API, `gs_*` graphics, effects, settings
model). Instead of re-implementing that, OBS Next runs **libobs from the
user's own OBS Studio install** in a separate process:

- `src/bin/obs-next-plugin-host.rs`: the helper. Loads `obs.dll`, adds the
  user plugin folders (`%ProgramData%\obs-studio\plugins`,
  `%APPDATA%\obs-studio\plugins`), loads every module and reports modules +
  source / filter / transition types as JSON (`src/plugin_protocol.rs`).
- `src/core/plugin_host.rs`: finds OBS Studio, runs the helper in the
  background, caches the last report (`%APPDATA%\OBS-Next\plugins-cache.json`).
- Settings → Plugins shows the result.

Why a separate process: a crashing plugin can't take down OBS Next (or your
stream), and libobs is never loaded into the app when plugins aren't used.
Plugins built for any libobs work because the user's own OBS supplies it.

Build note: `cargo build` builds both binaries; `cargo run` starts the app.

### Roadmap
1. ✅ Host: load libobs + plugins, list them.
2. ✅ Plugin sources rendered live (video). `--serve` mode keeps libobs
   running (`obs_reset_video` on OBS Next's GPU, matched by adapter LUID);
   each source renders through `gs_texrender` into a ring of D3D11 NT-handle
   textures on libobs's own device. OBS Next duplicates the handles into its
   process (`src/core/plugin_runtime.rs`) and the compositor samples them
   exactly like display capture: zero CPU copies, nothing through the pipe
   but tiny "slot N is ready" lines. Only sources on screen (Program, or
   Preview in Studio Mode, and visible) render; hidden ones are deactivated
   like in OBS. The helper restarts on its own after a crash (3 tries).
   Next: plugin audio into the mixer.
3. Settings UI generated from `obs_properties`.
4. Plugin filters on any source; transitions.
5. ✅ Frontend: native remote control + light shim.
   - `src/core/websocket.rs`: obs-websocket **v5** compatible server in Rust
     (RFC 6455 + v5 auth, no extra crates). Requests are answered on the UI
     thread (`src/app/remote.rs`); events come from diffing app state each
     frame, so changes made anywhere (UI, remote, hotkeys) are reported.
     Settings → Advanced → Remote control (default port 4455, password).
   - Shim: on OBS 32+, UI-only modules (obs-websocket, frontend-tools,
     DeckLink/AJA output UI, DeckLink captions) are skipped with
     `obs_add_disabled_module`. Plugins that only call `obs_frontend_*` keep
     loading: OBS's frontend-api DLL answers with safe defaults when no
     frontend is attached. Qt dock plugins aren't supported (by design).
3. ✅ Properties UI. The helper walks `obs_source_properties` (running the
   plugin's "modified" callbacks via `obs_properties_apply_settings`) and
   sends a flattened description + current values (defaults included);
   `src/app/properties.rs` draws it: checkboxes, int/float sliders and
   fields, text (applied on leaving the field), file/folder pickers, lists,
   colors, fonts, buttons and groups. Double-click a plugin source, or
   "Properties & filters…" in its menu.
4. ✅ (part 1) OBS filters on plugin sources: imported from the collection
   (enabled state + settings kept) or added in the Properties window, each
   with its own generated settings; rendered by libobs in the helper, so
   still zero-copy.
   - Plugin audio: the helper registers `obs_source_add_audio_capture_callback`
     on every source and streams packets (`u64 id, u32 frames, f32 L/R…`) over
     a local TCP socket (`--audio-port`); sources that send audio get a mixer
     channel (`AudioDevice::Plugin`) with meters, fader, mute and encoder mix.
   - Compositor: per-draw uniforms (dynamic offsets), OBS-style transforms
     (`src/core/transform.rs`: position/alignment, scale/flip, rotation, crop,
     bounding boxes), real alpha for plugin sources, imported layouts rescaled
     from the OBS canvas, and Fade/Cut scene transitions (Settings → Video).
   Next: filters on native sources, moving/resizing items in the preview.

## OBS import ("Move from OBS Studio")

`src/core/obs_config.rs` reads `%APPDATA%\obs-studio`:
scene collections (`basic/scenes/*.json`) and profiles
(`basic/profiles/<name>/basic.ini`, `service.json`, `streamEncoder.json`).
The current collection/profile come from `user.ini` (OBS 31+) or `global.ini`.

- Native types are mapped (display/window/game capture, video devices, browser,
  image); groups are flattened; visibility and lock are kept.
- Everything else becomes an **OBS source** with its full settings preserved
  (`ObsOrigin`), ready for the plugin host.
- Global and in-scene audio sources become mixer channels (volume + mute).
- Profile → outputs: service, server, stream key, bitrate, encoder,
  recording folder.
