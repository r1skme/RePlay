//! The UI thread requests only the latest frame. No queue of stale seeks,
//! no full clip in RAM. An idle editor releases the secondary decoders.
use super::*;
use replay_av::effects::Scene;
use replay_av::inset::{self, Request, Video};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};

#[derive(Default)]
pub(super) struct Monitor {
    worker: Option<Worker>,
    textures: [Option<(Arc<Bitmap>, Image)>; inset::MAX_ACTIVE],
}

struct Worker {
    pending: Arc<Mutex<Option<Vec<Request>>>>,
    last: Vec<Request>,
    signal: SyncSender<()>,
    result: Arc<Mutex<Option<Decoded>>>,
    alive: Arc<AtomicBool>,
}

struct Decoded {
    request: Vec<Request>,
    frames: Result<Vec<Arc<Bitmap>>, String>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
    }
}

impl Worker {
    fn start(waker: Waker) -> Result<Self, String> {
        let (signal, rx) = sync_channel(1);
        let mut decoder = inset::Frames::default();
        let worker = Self { signal, last: vec![], pending: Default::default(), result: Default::default(), alive: Arc::new(true.into()) };
        let (pending, result, alive) = (worker.pending.clone(), worker.result.clone(), worker.alive.clone());
        std::thread::Builder::new()
            .name("video overlay".into())
            .spawn(move || {
                crate::gently();
                while rx.recv().is_ok() {
                    if !alive.load(Ordering::Acquire) {
                        break;
                    }
                    let Some(request) = pending.lock().unwrap().take() else { continue };
                    let frames = decoder.decode(&request, &mut || {
                        if !alive.load(Ordering::Acquire) {
                            return false;
                        }
                        // Let a sequential playback request complete. Abort only
                        // large seeks, layer changes and abandoned projects.
                        pending.lock().unwrap().as_ref().is_none_or(|new| {
                            request.len() == new.len() && request.iter().zip(new).all(|(a, b)| a.same_clip(b) && (a.time - b.time).abs() < 0.5)
                        })
                    });
                    let frames = match frames {
                        Ok(None) => continue,
                        Ok(Some(list)) => Ok(list),
                        Err(e) => Err(e.to_string()),
                    };
                    if !alive.load(Ordering::Acquire) {
                        break;
                    }
                    *result.lock().unwrap() = Some(Decoded { request, frames });
                    waker.wake();
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(worker)
    }

    fn send(&mut self, request: &[Request]) {
        if self.last != request {
            self.last = request.to_vec();
            *self.pending.lock().unwrap() = Some(self.last.clone());
            let _ = self.signal.try_send(());
        }
    }
}

impl Monitor {
    pub fn prepare(&mut self, scene: &mut Scene, waker: Waker, playing: bool, preview: (u32, u32)) -> Result<(), String> {
        if scene.inserts.is_empty() {
            if let Some(w) = &mut self.worker {
                w.send(&[]);
            }
            self.textures = Default::default();
            return Ok(());
        }
        if self.worker.is_none() {
            self.worker = Some(Worker::start(waker)?);
        }
        let worker = self.worker.as_mut().unwrap();
        for r in &mut scene.inserts {
            let (w, h) = r.bounds;
            r.bounds = (w.min(preview.0.clamp(256, 960)), h.min(preview.1.clamp(144, 720)));
        }
        worker.send(&scene.inserts);
        let latest = worker.result.lock().unwrap();
        if let Some(done) = latest.as_ref()
            && done.request.len() == scene.inserts.len()
            && scene.inserts.iter().zip(&done.request).all(|(a, b)| a.same_clip(b) && (a.time == b.time || playing && (a.time - b.time).abs() < 0.3))
        {
            let frames = done.frames.as_ref().map_err(Clone::clone)?;
            for (request, picture) in scene.inserts.iter().zip(frames) {
                scene.stamps[request.stamp].bitmap = picture.clone();
            }
        }
        Ok(())
    }

    pub fn texture(&mut self, ui: &Ui, n: usize, pic: &Arc<Bitmap>) -> Option<&Image> {
        let state = self.textures.get_mut(n)?;
        if let Some((old, texture)) = state
            && old.width == pic.width
            && old.height == pic.height
        {
            if !Arc::ptr_eq(old, pic) {
                ui.c.refill(texture, &pic.pixels).ok()?;
                *old = pic.clone();
            }
        } else {
            *state = Some((pic.clone(), ui.c.load(pic.width, pic.height, &pic.pixels).ok()?));
        }
        state.as_ref().map(|(_, t)| t)
    }
}

pub(super) fn active(graphics: &[Graphic], index: usize, trial: &Graphic) -> bool {
    inset::fits(
        graphics
            .iter()
            .enumerate()
            .filter_map(|(i, g)| (i != index && g.video.is_some()).then_some((g.from, g.to)))
            .chain(trial.video.as_ref().map(|_| (trial.from, trial.to))),
    )
}

pub(super) fn filter() -> (&'static str, &'static str) {
    (tr("Видео или GIF", "Video or GIF"), "*.mp4;*.mkv;*.mov;*.webm;*.avi;*.m4v;*.gif")
}

impl Editor {
    pub(super) fn pick_inset(&self, s: &Shared, at: f64, path: Option<PathBuf>) {
        let owner = s.waker;
        let folder = self.first().path.parent().map(Path::to_owned).unwrap_or_else(|| s.c.output.folder.clone());
        let inbox = self.import.clone();
        self.pause();
        s.aside(
            move || {
                crate::gently();
                let path = path.or_else(|| crate::settings::pick_path(owner.handle(), &folder, false, &[filter()]))?;
                Some(Video::open(path))
            },
            move |s, result| match result {
                Some(Ok(input)) => inbox.lock().unwrap().push(assets::Asset::Movie(input, at)),
                Some(Err(e)) => s.complain(e.to_string()),
                None => {}
            },
        );
    }
}

impl Graphic {
    fn section(&self, start: f64, end: f64) -> Self {
        let path = self.path.section(self.fraction(start), self.fraction(end));
        let mut result = Graphic { from: start, to: end, path, ..self.clone() };
        if let Some(video) = &mut result.video {
            video.start = video.source_time(start - self.from);
        }
        result
    }
}

impl Editor {
    /// The toolbar always operates on the same selection as the keyboard.
    pub(super) fn edit_selected(&mut self, action: CueEdit, t: f64) -> bool {
        if self.edit_cue(action, t) {
            return true;
        }
        let i = self.selected_layer;
        if self.panel != Panel::Layers || i >= self.graphics.len() {
            return false;
        }
        let old = self.graphics[i].clone();
        if action == CueEdit::Remove {
            self.remember();
            self.graphics.remove(i);
            self.selected_layer = i.min(self.graphics.len().saturating_sub(1));
        } else {
            if t - old.from < 0.001 || old.to - t < 0.001 {
                self.warning = Some(tr("Поместите курсор внутрь выбранного слоя.", "Place the playhead inside the selected layer.").into());
                return true;
            }
            if action == CueEdit::Split && self.graphics.len() >= assets::MAX_LAYERS {
                self.warning = Some(assets::limit());
                return true;
            }
            self.remember();
            match action {
                CueEdit::Start => self.graphics[i] = old.section(t, old.to),
                CueEdit::End => self.graphics[i] = old.section(old.from, t),
                CueEdit::Split => {
                    self.graphics[i] = old.section(old.from, t);
                    self.graphics.insert(i + 1, old.section(t, old.to));
                    self.selected_layer = i + 1;
                }
                _ => unreachable!(),
            }
        }
        self.rebuild_layers();
        self.pause_at(t);
        true
    }

    pub(super) fn take_audio(&self, s: &Shared, g: &Graphic) {
        let Some(video) = &g.video else { return };
        let inbox = self.import.clone();
        let path = video.path.clone();
        let (start, at, span) = (video.start, g.from, g.to - g.from);
        self.pause();
        s.aside(
            move || {
                dub::inspect(&path).map(|duration| Cue { from: start, to: (start + span).min(duration), duck: 0., ..Cue::new(path, Role::Voice, at, duration) })
            },
            move |s, clip| match clip {
                Ok(input) => inbox.lock().unwrap().push(assets::Asset::Audio(input)),
                Err(_) => s.complain(tr("В этом файле нет доступной звуковой дорожки.", "This file has no readable audio track.")),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::ripple::ripple;
    use super::*;
    fn inset(repeat: bool) -> Graphic {
        let mut g = Graphic::new(GraphicKind::Picture, 0., 6.);
        g.video = Some(Video {
            path: "camera.mp4".into(),
            start: 1.,
            speed: 1.,
            duration: if repeat { 2. } else { 7. },
            size: (80, 60),
            frame: Default::default(),
            mirror: false,
            repeat,
        });
        g
    }
    #[test]
    fn trimming_a_looping_layer_keeps_the_same_phase() {
        let g = inset(true);
        let tail = g.section(3.5, 5.);
        let v = tail.video.unwrap();
        assert_eq!(v.start, 0.5);
        assert!((v.source_time(0.4) - g.video.unwrap().source_time(3.9)).abs() < 1e-9);
    }
    #[test]
    fn retiming_the_main_video_keeps_inset_frames_in_sync() {
        let g = inset(false);
        let part = Part { hold: None, path: "screen.mp4".into(), from: 0., to: 6., speed: 1. };
        let fast = Part { from: 1., to: 5., speed: 2., ..part.clone() };
        let clips = ripple(&[part], &[fast], &[g], Edit::Same).unwrap();
        assert_eq!(clips.len(), 1);
        let v = clips[0].video.as_ref().unwrap();
        assert_eq!((clips[0].from, clips[0].to, v.start, v.speed), (0., 2., 2., 2.));
        assert_eq!(v.source_time(1.5), 5.);
    }
}
