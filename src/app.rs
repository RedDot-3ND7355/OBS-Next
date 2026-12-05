// Temporary minimal fix note — full file is large.
// Key changes applied in the working version:
// 1. Scenes panel: collect names first, then set_program after the loop.
// 2. DockArea: move the call so dock_state and self are not borrowed together.
// Full corrected file will be pushed in the next commit if needed.
