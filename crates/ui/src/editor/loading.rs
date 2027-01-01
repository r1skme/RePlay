//! Prepare a complete replacement away from the active timeline. An invalid
//! source or a cancelled import leaves the current edit and history intact.
use super::*;
use crate::app::Dialog;
use project::Document;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc,
};
use std::time::{Instant, SystemTime};

const SOURCES: usize = 256;
const PARTS: usize = 4096;

struct Saved {
    document: Document,
    path: PathBuf,
    modified: Option<SystemTime>,
    relinked: bool,
}

struct Request {
    files: Vec<PathBuf>,
    best: bool,
    saved: Option<Saved>,
}

pub(super) struct Prepared {
    pub parts: Vec<Part>,
    pub infos: HashMap<PathBuf, Arc<Info>>,
    pub guides: HashMap<PathBuf, Guide>,
    pub images: HashMap<PathBuf, Arc<Bitmap>>,
    best: bool,
    saved: Option<Saved>,
}

fn limit() -> String {
    tr("Один монтаж вмещает до 256 исходных видео и 4096 фрагментов.", "One edit can contain up to 256 source videos and 4,096 sections.").into()
}

fn read(path: &Path) -> Result<(Arc<Info>, Option<Guide>), String> {
    let info = Arc::new(replay_av::Reader::open(path).map_err(|e| e.to_string())?.info().clone());
    if info.width < 2 || info.height < 2 || !info.seconds.is_finite() || info.seconds <= 0. {
        return Err(tr("В этом файле нет видео", "There is no video in this file").into());
    }
    let guide = if guide::sidecar(path).is_file() {
        guide::Track::read(path).ok().map(|track| Guide { track: Arc::new(track), style: Default::default() })
    } else {
        None
    };
    Ok((info, guide))
}

impl Request {
    fn prepare(self, progress: impl Fn(usize) -> bool) -> Result<Prepared, String> {
        let mut out = Prepared { parts: Vec::new(), infos: HashMap::new(), guides: HashMap::new(), images: HashMap::new(), saved: self.saved, best: self.best };
        for (index, path) in self.files.into_iter().enumerate() {
            if !progress(index) {
                return Err(tr("Открытие отменено", "Open cancelled").into());
            }
            if !out.infos.contains_key(&path) {
                if out.infos.len() >= SOURCES {
                    return Err(limit());
                }
                let (info, guide) = read(&path).map_err(|e| format!("{} · {e}", path.file_name().unwrap_or_default().to_string_lossy()))?;
                if let Some(guide) = guide {
                    out.guides.insert(path.clone(), guide);
                }
                out.infos.insert(path.clone(), info);
            }
            let info = &out.infos[&path];
            if out.best {
                out.parts.extend(around_markers(info));
            } else {
                out.parts.push(whole(info));
            }
            if out.parts.len() > PARTS {
                return Err(limit());
            }
        }
        if let Some(saved) = &mut out.saved {
            saved.document.montage.validate(&out.infos)?;
            let mut durations = HashMap::new();
            for cue in &mut saved.document.montage.cues {
                if !progress(out.infos.len()) {
                    return Err(tr("Открытие отменено", "Open cancelled").into());
                }
                let duration = match durations.get(&cue.path) {
                    Some(&d) => d,
                    None => {
                        let d = dub::inspect_while(&cue.path, || progress(out.infos.len())).map_err(|e| e.to_string())?;
                        durations.insert(cue.path.clone(), d);
                        d
                    }
                };
                cue.duration = duration;
                if !cue.valid() {
                    return Err(cues::short().into());
                }
            }
            let mut videos = HashMap::new();
            for g in &mut saved.document.montage.graphics {
                if let Some(v) = &mut g.video {
                    if !progress(out.infos.len()) {
                        return Err(tr("Открытие отменено", "Open cancelled").into());
                    }
                    let (duration, size) = match videos.get(&v.path) {
                        Some(&info) => info,
                        None => {
                            let source = inset::Video::open(v.path.clone()).map_err(|e| e.to_string())?;
                            videos.insert(v.path.clone(), (source.duration, source.size));
                            (source.duration, source.size)
                        }
                    };
                    v.duration = duration;
                    v.size = size;
                    if !v.valid(g.to - g.from) {
                        return Err(tr("Видеослой короче выбранного отрывка.", "Video overlay is too short for this edit.").into());
                    }
                }
                if let Some(path) = &g.image
                    && !out.images.contains_key(path)
                {
                    if out.images.len() >= assets::PICTURES {
                        return Err(assets::limit());
                    }
                    if !progress(out.infos.len()) {
                        return Err(tr("Открытие отменено", "Open cancelled").into());
                    }
                    out.images.insert(path.clone(), assets::picture(path)?);
                }
            }
        }
        if out.parts.is_empty() {
            return Err(tr("Нет фрагментов для монтажа", "No sections to edit").into());
        }
        Ok(out)
    }
}

#[derive(Default)]
struct State {
    active: AtomicBool,
    count: AtomicUsize,
}

pub struct Loading {
    result: mpsc::Receiver<Result<Prepared, String>>,
    state: Arc<State>,
    total: usize,
    start: Instant,
}

impl Drop for Loading {
    fn drop(&mut self) {
        self.state.active.store(false, Ordering::Release);
    }
}

impl Loading {
    pub(crate) fn panel(&mut self, ui: &mut Ui, s: &mut Shared, editor: &mut Editor, inner: Rect, mut actions: Rect) -> bool {
        if ui.i.key(VK_ESCAPE) {
            return false;
        }
        match self.result.try_recv() {
            Ok(result) => {
                if let Err(e) = result.and_then(|out| editor.commit_import(s, out)) {
                    s.complain(e);
                }
                ui.s.again = true;
                return false;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                s.complain(tr("Не удалось открыть клипы", "Could not open clips"));
                return false;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if self.early() {
            ui.s.later = Some(ui.s.later.unwrap_or(60).min(60));
            return true;
        }
        let count = self.state.count.load(Ordering::Relaxed);
        ui.text(rect(inner.x, inner.y, inner.w, 24.), tr("Открываем клипы", "Opening clips"), Style::Heading, ui.t.text);
        ui.c.text(rect(inner.x, inner.y, inner.w, 24.), &format!("{} / {}", count.min(self.total), self.total), Style::Strong, ui.t.muted, Align::Right);
        ui.progress(rect(inner.x, inner.y + 48., inner.w, 5.), count as f32 / self.total as f32);
        ui.s.later = Some(ui.s.later.unwrap_or(80).min(80));
        !ui.button(id("cancel import", 0), actions.take_right(100.), tr("Отмена", "Cancel"), None, Kind::Plain)
    }
    pub(crate) fn early(&self) -> bool {
        self.start.elapsed().as_millis() < 140
    }
}

impl Editor {
    pub(super) fn open_media(&mut self, s: &mut Shared, files: Vec<PathBuf>, best: bool) -> Result<(), String> {
        self.import(s, Request { files, best, saved: None })
    }

    pub(super) fn open_document(&mut self, s: &mut Shared, path: &Path, doc: Document, relinked: bool) -> Result<(), String> {
        let mut seen = std::collections::HashSet::new();
        let files = doc.montage.parts.iter().filter_map(|p| seen.insert(&p.path).then_some(p.path.clone())).collect();
        self.import(s, Request { files, best: false, saved: Some(Saved { document: doc, path: path.to_owned(), modified: project::modified(path), relinked }) })
    }

    fn import(&mut self, s: &mut Shared, request: Request) -> Result<(), String> {
        let total = request.files.len();
        if total > PARTS {
            return Err(limit());
        }
        if total > SOURCES && request.files.iter().collect::<std::collections::HashSet<_>>().len() > SOURCES {
            return Err(limit());
        }
        let slow = total > 3
            || request.files.iter().any(|f| guide::sidecar(f).metadata().is_ok_and(|m| m.len() > 256 * 1024))
            || request.saved.as_ref().is_some_and(|d| {
                !d.document.montage.cues.is_empty()
                    || d.document.montage.graphics.iter().any(|g| g.video.is_some())
                    || d.document.montage.graphics.iter().filter(|g| g.image.is_some()).count() > 2
            });
        self.pause();
        if !slow {
            return self.commit_import(s, request.prepare(|_| true)?);
        }
        let state = Arc::new(State { active: true.into(), count: 0.into() });
        let active = state.clone();
        let (send, result) = mpsc::channel();
        s.try_aside(
            move || {
                crate::gently();
                request.prepare(|index| {
                    active.count.store(index, Ordering::Relaxed);
                    active.active.load(Ordering::Acquire)
                })
            },
            move |_, out| {
                let _ = send.send(out);
            },
        )
        .map_err(|e| e.to_string())?;
        s.dialog = Some(Dialog::Loading(Box::new(Loading { state, result, total, start: Instant::now() })));
        Ok(())
    }

    fn commit_import(&mut self, s: &mut Shared, mut out: Prepared) -> Result<(), String> {
        if let Some(saved) = &out.saved
            && (saved.modified.is_none() || project::modified(&saved.path) != saved.modified)
        {
            return Err(tr("Проект изменился на диске. Откройте его заново.", "The project changed on disk. Reopen it.").into());
        }
        let saved = out.saved.take();
        let assembly = out.best || out.parts.len() > 1;
        self.open_sources(s, out);
        if let Some(saved) = saved {
            let doc = saved.document;
            let position = doc.position.clamp(0., length(&doc.montage.parts));
            self.restore(doc.montage, position);
            self.loaded_project = saved.modified;
            self.project = Some(saved.path.clone());
            self.begin_draft(Some(&saved.path));
            if saved.relinked {
                self.draft.new_assembly();
                s.say(tr("Файлы найдены. Ctrl+S сохранит новые пути.", "Files linked. Press Ctrl+S to save the new paths."));
            }
        } else {
            self.send(0.);
            self.begin_draft(None);
            if assembly {
                self.draft.new_assembly();
            }
        }
        Ok(())
    }

    pub(super) fn look(&mut self, path: &Path) -> Result<Arc<Info>, String> {
        if self.parts.len() >= PARTS {
            return Err(limit());
        }
        if let Some(info) = self.infos.get(path) {
            return Ok(info.clone());
        }
        if self.infos.len() >= SOURCES {
            return Err(limit());
        }
        let (info, guide) = read(path)?;
        let (volumes, routing) = default_mixer(&info);
        self.volumes.insert(path.into(), volumes);
        self.included.insert(path.into(), routing);
        if let Some(guide) = guide {
            self.effects.guides.insert(path.into(), guide);
        }
        self.infos.insert(path.into(), info.clone());
        Ok(info)
    }
}
