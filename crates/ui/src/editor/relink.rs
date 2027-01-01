//! Match a moved source explicitly. The previous timeline stays usable
//! until all choices can be validated and the project is ready to open.
use super::*;
use crate::app::Dialog;
use crate::library::{Kind as File, kind_of};
use std::sync::mpsc::{self, Receiver};

#[derive(Clone)]
struct Missing {
    path: PathBuf,
    video: bool,
}

pub struct Relink {
    file: PathBuf,
    stamp: Option<SystemTime>,
    document: Arc<Document>,
    checking: Option<Receiver<Result<PathBuf, String>>>,
    missing: Vec<Missing>,
    choices: HashMap<PathBuf, PathBuf>,
    error: String,
    selection: Option<PathBuf>,
    picker: Option<Receiver<Option<PathBuf>>>,
}

impl Relink {
    pub(super) fn ask(s: &mut Shared, file: &Path, doc: &Document) -> Result<bool, String> {
        let invalid = || tr("Неверные параметры проекта", "Invalid project settings").to_owned();
        let state = &doc.montage;
        if state.parts.is_empty() || state.parts.len() > 4096 || state.graphics.len() > assets::MAX_LAYERS || !dub::valid(&state.cues) {
            return Err(invalid());
        }
        let mut seen = std::collections::HashSet::new();
        let mut missing = Vec::new();
        for (path, video) in state
            .parts
            .iter()
            .map(|p| (&p.path, true))
            .chain(state.graphics.iter().filter_map(|g| g.image.as_ref().map(|path| (path, false))))
            .chain(state.cues.iter().map(|c| (&c.path, false)))
            .chain(state.graphics.iter().filter_map(|g| g.video.as_ref().map(|v| (&v.path, false))))
        {
            if !seen.insert(path) {
                continue;
            }
            if (video && kind_of(path) != Some(File::Video)) || seen.len() > 256 + assets::PICTURES + dub::MAX_CUES + assets::MAX_LAYERS {
                return Err(invalid());
            }
            if !path.is_file() {
                missing.push(Missing { path: path.clone(), video });
            }
        }
        if missing.is_empty() {
            return Ok(false);
        }
        s.dialog = Some(Dialog::Relink(Box::new(Self {
            file: file.into(),
            stamp: modified(file),
            document: Arc::new(doc.clone()),
            checking: None,
            missing,
            choices: HashMap::new(),
            error: String::new(),
            selection: None,
            picker: None,
        })));
        Ok(true)
    }

    pub(crate) fn dropped(&mut self, file: PathBuf) {
        if !self.busy() {
            self.selection = Some(file);
        }
    }

    pub fn busy(&self) -> bool {
        self.checking.is_some() || self.picker.is_some()
    }

    fn validate(state: &Snapshot, missing: &Missing, replacement: &Path, already_used: bool) -> Result<(), String> {
        let audio = state.cues.iter().any(|c| c.path == missing.path);
        let overlay = state.graphics.iter().any(|g| g.video.as_ref().is_some_and(|v| v.path == missing.path));
        if audio {
            let duration = dub::inspect(replacement).map_err(|e| e.to_string())?;
            if state.cues.iter().any(|cue| cue.path == missing.path && cue.to > duration + 1e-6) {
                return Err(cues::short().into());
            }
        }
        if overlay {
            let candidate = inset::Video::open(replacement.to_owned()).map_err(|e| e.to_string())?;
            for g in &state.graphics {
                if let Some(v) = &g.video
                    && v.path == missing.path
                    && !(inset::Video { duration: candidate.duration, ..v.clone() }).valid(g.to - g.from)
                {
                    return Err(tr("Видеослой короче выбранного отрывка.", "Video overlay is too short for this edit.").into());
                }
            }
        }
        if !missing.video {
            return if audio || overlay { Ok(()) } else { assets::picture(replacement).map(drop) };
        }
        if kind_of(replacement) != Some(File::Video) {
            return Err(tr("Выберите видео", "Choose a video file").into());
        }
        if state.parts.iter().any(|part| part.path == replacement && part.path != missing.path) || already_used {
            return Err(tr("Этот файл уже используется для другого клипа.", "This file is already used by another clip.").into());
        }
        let reader = replay_av::Reader::open(replacement).map_err(|_| tr("Не удалось прочитать видео", "Could not read video").to_owned())?;
        let info = reader.info();
        let end = state.parts.iter().filter(|p| p.path == missing.path).map(|p| p.hold.unwrap_or(p.to)).fold(0., f64::max);
        if info.width < 2 || info.height < 2 || info.seconds + 0.0001 < end {
            return Err(
                tr("Видео короче фрагмента в проекте. Выберите исходную запись.", "The file is shorter than the edit. Choose the original recording.").into()
            );
        }
        if let Some(levels) = state.volumes.get(&missing.path)
            && default_levels(info).len() != levels.len()
        {
            return Err(tr("Не совпадает число аудиодорожек.", "The audio track count differs.").into());
        }
        Ok(())
    }

    fn accept(&mut self, editor: &mut Editor, s: &mut Shared, path: PathBuf) -> Result<bool, String> {
        if self.stamp.is_none() || self.stamp != modified(&self.file) {
            return Err(tr("Проект изменился на диске. Откройте его заново.", "The project changed on disk. Reopen it.").into());
        }
        let need = &self.missing[self.choices.len()];
        let key = need.path.clone();
        self.choices.insert(key.clone(), path);
        self.error.clear();
        if self.choices.len() != self.missing.len() {
            return Ok(false);
        }
        let mut doc = (*self.document).clone();
        doc.montage.map_sources(|p| self.choices.get(p).cloned().unwrap_or_else(|| p.into()));
        if let Err(e) = editor.open_document(s, &self.file, doc, true) {
            self.choices.remove(&key);
            return Err(e);
        }
        Ok(true)
    }

    pub(crate) fn panel(&mut self, ui: &mut Ui, s: &mut Shared, editor: &mut Editor, inner: Rect, mut actions: Rect) -> bool {
        if ui.i.key(VK_ESCAPE) {
            return false;
        }
        if let Some(rx) = &self.picker {
            match rx.try_recv() {
                Ok(file) => {
                    self.selection = file;
                    self.picker = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.picker = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(path) = self.selection.take() {
            let need = self.missing[self.choices.len()].clone();
            let doc = self.document.clone();
            self.error.clear();
            let used = self.choices.values().any(|v| v == &path);
            let (send, rx) = mpsc::channel();
            match s.try_aside(
                move || {
                    crate::gently();
                    Self::validate(&doc.montage, &need, &path, used).map(|_| path)
                },
                move |_, answer| {
                    let _ = send.send(answer);
                },
            ) {
                Ok(()) => self.checking = Some(rx),
                Err(e) => self.error = e.to_string(),
            }
        }
        if let Some(rx) = &self.checking
            && let Some(answer) = match rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(Err(tr("Не удалось проверить файл", "Could not verify file").to_owned())),
            }
        {
            self.checking = None;
            match answer.and_then(|path| self.accept(editor, s, path)) {
                Ok(true) => {
                    ui.s.again = true;
                    return false;
                }
                Ok(false) => {}
                Err(e) => self.error = e,
            }
        }
        let index = self.choices.len();
        let need = &self.missing[index];
        let line = |y: f32, h: f32| rect(inner.x, inner.y + y, inner.w, h);
        let t = ui.t;
        let heading = if need.video {
            tr("Не найден исходный клип", "Missing video clip")
        } else if self.document.montage.cues.iter().any(|c| c.path == need.path) {
            tr("Не найден аудиофайл", "Missing audio clip")
        } else if inset::supported(&need.path) {
            tr("Не найден видеослой", "Missing video overlay")
        } else {
            tr("Не найдено изображение", "Missing image")
        };
        ui.text(line(0., 26.), heading, Style::Heading, t.text);
        ui.c.text(line(0., 26.), &format!("{} / {}", index + 1, self.missing.len()), Style::Strong, t.muted, Align::Right);
        ui.text(line(39., 24.), &need.path.file_name().unwrap_or_default().to_string_lossy(), Style::Strong, t.text);
        ui.text(line(63., 22.), &need.path.parent().unwrap_or(Path::new("")).to_string_lossy(), Style::Small, t.muted);
        let hint = tr(
            "Перетащите сюда исходный файл или выберите его в Проводнике. Путь в проекте изменится после сохранения.",
            "Drop the original file here or locate it in Explorer. The path in the project changes when you save.",
        );
        let (message, ink) = if self.checking.is_some() {
            (tr("Проверяем длительность и дорожки…", "Checking duration and tracks…"), t.muted)
        } else if self.error.is_empty() {
            (hint, t.muted)
        } else {
            (self.error.as_str(), t.red)
        };
        ui.c.paragraph(inner.x, inner.y + 100., inner.w, message, Style::Body, ink);
        let pick = tr("Найти файл", "Locate file");
        let clicked = ui.button_on(id("relink", 0), actions.take_right(ui.button_width(pick, Some(' '))), pick, Some('\u{E838}'), Kind::Primary, !self.busy());
        if (clicked || (!ui.has_key_focus() && ui.i.key(VK_RETURN))) && !self.busy() {
            let owner = s.waker;
            let folder = self.file.parent().unwrap_or(&s.c.output.folder).to_path_buf();
            let video = need.video;
            let audio = self.document.montage.cues.iter().any(|c| c.path == need.path);
            let overlay = self.document.montage.graphics.iter().any(|g| g.video.as_ref().is_some_and(|v| v.path == need.path));
            let (send, rx) = mpsc::channel();
            let result = s.try_aside(
                move || {
                    let spec = if video {
                        (tr("Видео", "Video"), "*.mp4;*.mkv;*.mov;*.webm")
                    } else if overlay {
                        movies::filter()
                    } else if audio {
                        cues::spec()
                    } else {
                        (tr("Изображения", "Images"), "*.png;*.jpg;*.jpeg;*.bmp;*.tif;*.tiff;*.webp")
                    };
                    crate::settings::pick_path(owner.handle(), &folder, false, &[spec])
                },
                move |_, p| {
                    let _ = send.send(p);
                },
            );
            match result {
                Ok(()) => self.picker = Some(rx),
                Err(e) => self.error = e.to_string(),
            }
        }
        actions.take_right(8.);
        if index > 0 && !self.busy() && ui.button(id("relink back", 0), actions.take_left(90.), tr("Назад", "Back"), None, Kind::Plain) {
            self.choices.remove(&self.missing[index - 1].path);
            self.error.clear();
            ui.s.again = true;
        }
        !ui.button(id("relink cancel", 0), actions.take_right(100.), tr("Отмена", "Cancel"), None, Kind::Plain)
    }
}
