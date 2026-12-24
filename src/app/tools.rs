//! Screenshots, quick transitions and the T-bar (Studio Mode).

use super::*;

/// A screenshot of one scene, group or source (drawn on its own canvas
/// first; plugin sources need a few frames to show something).
pub(crate) struct UiShot {
    key: String,
    what: Solo,
    name: String,
    since: Instant,
    /// When the picture was asked of the render thread.
    taken: Option<Instant>,
}

/// How long a source may take to show its first picture.
const SHOT_WAIT: Duration = Duration::from_millis(2500);

/// A file name part from a scene / source name (no characters Windows
/// refuses).
fn file_safe(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { '_' } else { c })
        .collect();
    let s = s.trim().trim_end_matches('.').to_string();
    if s.is_empty() {
        "Source".into()
    } else {
        s
    }
}

impl ObsNextApp {
    fn screenshot_folder(&self) -> String {
        self.outputs
            .iter()
            .find_map(|o| match &o.sink {
                OutputSink::File { path } => Some(path.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// Save a PNG of one scene, group or source (its own size, transparent
    /// around groups and sources) next to the recordings.
    pub(super) fn screenshot_solo(&mut self, what: Solo, name: String) {
        if self.engine.is_none() {
            self.notify("Screenshots need the GPU renderer");
            return;
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let key = format!(
            "uishot:{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        self.solo.push((key.clone(), what.clone()));
        self.ui_shots.push(UiShot {
            key,
            what,
            name,
            since: Instant::now(),
            taken: None,
        });
    }

    /// Take UI screenshots once what they show is ready; let their canvases
    /// go once the render thread has the picture.
    fn ui_shots_tick(&mut self) {
        if self.ui_shots.is_empty() {
            return;
        }
        let folder = self.screenshot_folder();
        let mut i = 0;
        while i < self.ui_shots.len() {
            let s = &self.ui_shots[i];
            match s.taken {
                Some(t) if t.elapsed() > Duration::from_secs(2) => {
                    let key = s.key.clone();
                    self.solo.retain(|(k, _)| *k != key);
                    self.ui_shots.remove(i);
                    continue;
                }
                Some(_) => {}
                None => {
                    let ready = self.solo_ready(&s.what);
                    let late = s.since.elapsed() > SHOT_WAIT;
                    if ready || late {
                        if !ready && matches!(s.what, Solo::Source(_)) {
                            let name = s.name.clone();
                            let key = s.key.clone();
                            self.notify(format!("\"{name}\" has no picture yet: no screenshot"));
                            self.solo.retain(|(k, _)| *k != key);
                            self.ui_shots.remove(i);
                            continue;
                        }
                        let path = crate::core::ffmpeg::screenshot_file(&folder);
                        let stamp = path
                            .file_name()
                            .and_then(|f| f.to_str())
                            .and_then(|f| f.strip_prefix("Screenshot "))
                            .unwrap_or("screenshot.png")
                            .to_string();
                        let path = path.with_file_name(format!(
                            "Screenshot {} {stamp}",
                            file_safe(&s.name)
                        ));
                        if let Some(e) = &self.engine {
                            e.screenshot_of(
                                crate::core::engine::ShotTarget::Extra(s.key.clone()),
                                path,
                            );
                        }
                        self.ui_shots[i].taken = Some(Instant::now());
                    }
                }
            }
            i += 1;
        }
    }

    /// Save a PNG of Program next to the recordings.
    pub(super) fn take_screenshot(&mut self) {
        let Some(engine) = &self.engine else {
            self.notify("Screenshots need the GPU renderer");
            return;
        };
        let folder = self
            .outputs
            .iter()
            .find_map(|o| match &o.sink {
                OutputSink::File { path } => Some(path.clone()),
                _ => None,
            })
            .unwrap_or_default();
        engine.screenshot(
            Canvas::Program,
            crate::core::ffmpeg::screenshot_file(&folder),
        );
    }

    /// Report finished screenshots (call once per frame).
    pub(super) fn poll_screenshots(&mut self) {
        self.ui_shots_tick();
        let Some(engine) = &self.engine else {
            return;
        };
        for r in engine.take_screenshots() {
            match r {
                Ok(path) => self.notify(format!("Screenshot saved: {}", path.display())),
                Err(e) => self.notify(format!("Couldn't save the screenshot: {e}")),
            }
        }
    }

    /// Studio Mode: send Preview to Program with a cut or a short fade,
    /// whatever the chosen transition.
    pub(super) fn quick_transition(&mut self, fade: bool) {
        let Some(p) = self.preview_scene else {
            return;
        };
        if self.compositor.program_scene == Some(p) || self.tbar.is_some() {
            return;
        }
        let prev = self
            .compositor
            .program_scene
            .and_then(|i| self.compositor.scenes.get(i))
            .map(|s| s.name.clone());
        self.compositor.set_program(p);
        self.selected_source = None;
        // Handled here, not by `track_transition`.
        self.last_program = self.compositor.scenes.get(p).map(|s| s.name.clone());
        if self.obs_tr_run.take().is_some() {
            if let Some(t) = &self.obs_tr {
                crate::core::plugin_runtime::set_showing(t.id, false);
            }
        }
        self.transition_from = if fade {
            prev.map(|n| (n, Instant::now()))
        } else {
            None
        };
        self.quick_fade = fade.then_some(QUICK_FADE);
    }

    /// The running transition's length (a quick fade, or the chosen one).
    pub(super) fn transition_duration(&self) -> Duration {
        self.quick_fade
            .unwrap_or_else(|| self.transition.duration())
    }

    /// T-bar moved to `t` (0: Program as it is, 1: Preview). Starting to
    /// pull switches Program to the Preview scene with the old one faded
    /// over it by hand; letting go past the middle keeps it, before the
    /// middle goes back.
    pub(super) fn tbar_move(&mut self, t: f32) {
        let t = t.clamp(0.0, 1.0);
        if self.tbar.is_none() {
            if t <= 0.0 {
                return;
            }
            let Some(p) = self.preview_scene else {
                return;
            };
            if self.compositor.program_scene == Some(p) {
                return;
            }
            let prev = self
                .compositor
                .program_scene
                .and_then(|i| self.compositor.scenes.get(i))
                .map(|s| s.name.clone());
            let Some(prev) = prev else {
                return;
            };
            self.tbar_from = self.compositor.program_scene;
            self.compositor.set_program(p);
            self.last_program = self.compositor.scenes.get(p).map(|s| s.name.clone());
            self.obs_tr_run = None;
            self.transition_from = Some((prev, Instant::now()));
            self.quick_fade = None;
        }
        self.tbar = Some(t);
    }

    pub(super) fn tbar_release(&mut self) {
        let Some(t) = self.tbar.take() else {
            return;
        };
        self.transition_from = None;
        if t < 0.5 {
            // Back to the old Program, no transition.
            if let Some(old) = self.tbar_from.take() {
                if old < self.compositor.scenes.len() {
                    self.compositor.set_program(old);
                    self.last_program = Some(self.compositor.scenes[old].name.clone());
                }
            }
        } else {
            self.tbar_from = None;
            self.selected_source = None;
        }
    }
}

impl ObsNextApp {
    /// ISO recordings follow Start / Stop Recording and each scene's
    /// "Record separately" switch (also turned on mid-recording).
    pub(super) fn sync_iso(&mut self) {
        let Some(engine) = &self.engine else {
            return;
        };
        let want: Vec<String> = if self.record_started.is_some() {
            self.compositor
                .scenes
                .iter()
                .filter(|s| s.iso)
                .map(|s| s.name.clone())
                .collect()
        } else {
            Vec::new()
        };
        if want == self.iso_running {
            return;
        }
        let stop: Vec<String> = self
            .iso_running
            .iter()
            .filter(|k| !want.contains(k))
            .cloned()
            .collect();
        let files = engine.iso_stop(&stop);
        if !files.is_empty() {
            self.toast = Some((
                format!(
                    "ISO recording{} saved: {}",
                    if files.len() == 1 { "" } else { "s" },
                    files.join(", ")
                ),
                Instant::now(),
            ));
        }
        self.iso_running.retain(|k| !stop.contains(k));

        // Same encoder and bitrate as the recording (OBS encoders: the
        // GPU's own through FFmpeg), into the recording's folder.
        let rec = self
            .outputs
            .iter()
            .find(|o| o.enabled && o.service == Service::Recording);
        let folder = rec
            .and_then(|o| match &o.sink {
                OutputSink::File { path } => Some(path.clone()),
                _ => None,
            })
            .unwrap_or_default();
        let bitrate = rec.map(|o| o.encoder.bitrate).unwrap_or(12000);
        let codec = rec
            .filter(|o| o.encoder.obs_encoder().is_none())
            .map(|o| o.encoder.codec.clone())
            .filter(|c| !crate::core::encode::is_av1(c))
            .or_else(|| super::wizard::gpu_codec(self.gpu_vendor).map(String::from))
            .unwrap_or_else(|| "x264".into());
        let size = crate::core::video::output();
        // The recording's first audio track.
        let track = rec.and_then(|o| o.tracks().first().copied()).unwrap_or(0);
        let mut started = Vec::new();
        let mut failed = Vec::new();
        for name in want.iter().filter(|k| !self.iso_running.contains(k)) {
            let audio = Some(crate::core::iso::IsoAudio {
                bus: engine.audio_bus(),
                track,
            });
            match crate::core::iso::IsoRecorder::start(name, &folder, &codec, bitrate, size, audio)
            {
                Ok(r) => {
                    // Switched on while the recording is paused: paused too.
                    r.set_paused(self.record_paused_at.is_some());
                    engine.iso_start(name.clone(), r);
                    started.push(name.clone());
                }
                Err(e) => failed.push(format!("{name}: {e}")),
            }
        }
        self.iso_running.extend(started);
        // Don't retry a failing one every frame: drop its switch.
        if !failed.is_empty() {
            for s in self.compositor.scenes.iter_mut() {
                if failed
                    .iter()
                    .any(|f| f.starts_with(&format!("{}:", s.name)))
                {
                    s.iso = false;
                }
            }
            self.toast = Some((
                format!("Couldn't start ISO recording — {}", failed.join("; ")),
                Instant::now(),
            ));
        }
    }
}

/// Length of the quick Fade button's transition.
pub(super) const QUICK_FADE: Duration = Duration::from_millis(300);
