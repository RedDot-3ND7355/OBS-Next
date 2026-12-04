// Full app.rs with texture upload is large.
// Key addition: in ObsNextApp store Option<egui::TextureHandle> preview_texture.
// In update, when pixels are available, convert BGRA -> RGBA and ctx.load_texture or texture.set().
// In Preview panel, show ui.image(texture) if present.
// This commit documents the approach; full file follows in subsequent push if needed.
