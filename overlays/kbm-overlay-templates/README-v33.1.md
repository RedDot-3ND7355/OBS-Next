# v33.1 — KBM overlay follow-up (NOT deployed)

Base: live v33 (aim-trainer.html sha e91bb92b7f). Build: `bash v33_1/build331.sh` -> /workspace/deploy-v33.1
Test: `NODE_PATH=$(npm root -g) node v33_1/test-v33_1.js` (server 8806, companion 17833 simulated); regressions: `bash v33_1/run-regressions.sh`.

## Changes
- Overlays: the "Waiting for the trainer…" / "Connected. Start a drill…" line is gone (status line only with ?debug=1).
- Trainer feed: publishes whenever the trainer tab is visible and focused and the Stream overlay switch is On (menus included), not only in drills.
  Held keys are released when the tab loses focus / is hidden. Keys typed into password / one-time-code fields are not published.
  OBS probe every 2 s while focused (was 4 s, drill only); keep-alive every 1 s while streaming; publishing no longer depends on animation frames alone.
- Overlay ?user= path: SSE plus a parallel polling safety net (150 ms until SSE has delivered, 1 s afterwards / when SSE is quiet).
- Companion client in the overlays: ?source=auto (default) / local / trainer; companion wins while connected; falls back to the trainer relay.
- Companion: companion/ (Go). Windows exe AimTrainerKbmOverlay.exe, served at /download/AimTrainerKbmOverlay.exe (server route, public/AimTrainerKbmOverlay.exe).
- Settings → Mouse & Keyboard: new "Companion app" block with download and 3 setup steps.

## Deploy file list (needs app restart: server.js changed)
aim-trainer.html, public/sw.js, overlaykbm.html, overlaykbm3d.html, server.js, public/AimTrainerKbmOverlay.exe (new)
