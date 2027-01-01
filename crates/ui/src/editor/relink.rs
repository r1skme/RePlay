//! Match a moved source explicitly. The previous timeline stays usable
//! until all choices can be validated and the project is ready to open.
use super::*;
use crate::app::Dialog;
use crate::library::{Kind as File, kind_of};
use std::sync::mpsc::{self, Receiver};

struct Missing {
    path: PathBuf,
    video: bool,
}

pub struct Relink {
    file: PathBuf,
    stamp: Option<SystemTime>,
    document: Document,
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
        for (path, video) in state.parts.iter().map(|p| (&p.path, true)).chain(state.graphics.iter().filter_map(|g| g.image.as_ref().map(|path| (path, false)))).chain(state.cues.iter().map(|c|(&c.path,false)))
        {
            if !seen.insert(path) {
                continue;
            }
            if (video && kind_of(path) != Some(File::Video)) || seen.len() > 256 + assets::PICTURES + dub::MAX_CUES {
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
            document: doc.clone(),
            missing,
            choices: HashMap::new(),
            error: String::new(),
            selection: None,
            picker: None,
        })));
        Ok(true)
    }

    pub(crate) fn dropped(&mut self, file: PathBuf) {
        if self.picker.is_none() {
            self.selection = Some(file);
        }
    }

    fn validate(&self, missing: &Missing, replacement: &Path) -> Result<(), String> {
        let state = &self.document.montage;
        if dub::supported(&missing.path) {
            let duration=dub::inspect(replacement).map_err(|e|e.to_string())?;
            if state.cues.iter().any(|cue| cue.path==missing.path && cue.to>duration+1e-6){
                return Err(cues::short().into());
            }
            return Ok(())
        }
        if !missing.video {
            return assets::picture(replacement).map(drop);
        }
        if kind_of(replacement) != Some(File::Video) {
            return Err(tr("Выберите видео", "Choose a video file").into());
        }
        if state.parts.iter().any(|part| part.path == replacement && part.path != missing.path) || self.choices.values().any(|path| path == replacement) {
            return Err(tr("Этот файл уже используется для другого клипа.", "This file is already used by another clip.").into());
        }
        let reader = replay_av::Reader::open(replacement).map_err(|_| tr("Не удалось прочитать видео", "Could not read video").to_owned())?;
        let info = reader.info();
        let end = state.parts.iter().filter(|p| p.path == missing.path).map(|p| p.to).fold(0., f64::max);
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
        self.validate(need, &path)?;
        let key = need.path.clone();
        self.choices.insert(key.clone(), path);
        self.error.clear();
        if self.choices.len() != self.missing.len() {
            return Ok(false);
        }
        let mut doc = self.document.clone();
        doc.montage.map_sources(|p| self.choices.get(p).cloned().unwrap_or_else(|| p.into()));
        if let Err(e) = editor.open_document(s, &self.file, doc,true) {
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
            match self.accept(editor, s, path) {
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
        } else if dub::supported(&need.path){
            tr("Не найден аудиофайл","Missing audio clip")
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
        let (message, ink) = if self.error.is_empty() { (hint, t.muted) } else { (self.error.as_str(), t.red) };
        ui.c.paragraph(inner.x, inner.y + 100., inner.w, message, Style::Body, ink);
        let pick = tr("Найти файл", "Locate file");
        let clicked =
            ui.button_on(id("relink", 0), actions.take_right(ui.button_width(pick, Some(' '))), pick, Some('\u{E838}'), Kind::Primary, self.picker.is_none());
        if (clicked || (!ui.has_key_focus() && ui.i.key(VK_RETURN))) && self.picker.is_none() {
            let owner = s.waker;
            let folder = self.file.parent().unwrap_or(&s.c.output.folder).to_path_buf();
            let video = need.video;
            let audio=dub::supported(&need.path);
            let (send, rx) = mpsc::channel();
            let result = s.try_aside(
                move || {
                    let spec = if video {
                        (tr("Видео", "Video"), "*.mp4;*.mkv;*.mov;*.webm")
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
        if index > 0 && ui.button(id("relink back", 0), actions.take_left(90.), tr("Назад", "Back"), None, Kind::Plain) {
            self.choices.remove(&self.missing[index - 1].path);
            self.error.clear();
            ui.s.again = true;
        }
        !ui.button(id("relink cancel", 0), actions.take_right(100.), tr("Отмена", "Cancel"), None, Kind::Plain)
    }
}
