//! Lightweight screenshot editor. The captured image and all marks stay local.
//! One scene renders the preview, file, pin and explicit clipboard copies.
mod callouts;
mod design;
mod dock;
mod extract;
mod extras;
pub(crate) use dock::Inline;
mod filters;
mod pin;
mod preview;
mod read;
mod sheet;
mod tools;
mod view;

use crate::canvas::*;
use crate::ui::*;
use crate::window::{self, App, Look, Waker};
pub use pin::pin;
use replay_core::{
    config::{self, Config, ShotFormat},
    i18n,
    ipc::{self, Command},
    log, tr,
};
use replay_engine::{
    picture,
    shot::{self, Shot},
};
use sheet::*;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    mpsc::{self, Receiver},
};
use std::time::Instant;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Save,
    SaveAs,
    Copy,
    Pin,
}

enum Drag {
    Draw(Mark),
    Move { start: Point, original: Mark, end: Option<bool> },
    Pan(Point),
}
struct Finished {
    action: Action,
    path: Option<PathBuf>,
    doc: Sheet,
}
type Job = Receiver<Result<Finished, String>>;
struct Editor {
    panel: Option<extract::Panel>,
    design: Option<design::Studio>,
    source: Arc<Shot>,
    has_alpha: bool,
    title: String,
    config: Config,
    waker: Waker,
    sheet: Sheet,
    saved: Sheet,
    before: Vec<Sheet>,
    after: Vec<Sheet>,
    preview: preview::Preview,
    extra: extras::Extras,
    dock: dock::Dock,
    tool: Tool,
    selected: Option<usize>,
    drag: Option<Drag>,
    colour: u32,
    weight: f32,
    filled: bool,
    text: String,
    editing: bool,
    adjusting: bool,
    zoom: f32,
    pan: Point,
    percent: u32,
    busy: Option<Job>,
    alert: Option<(String, bool, Instant)>,
    last: Option<PathBuf>,
    ask_close: bool,
    after_save: bool,
    discard: bool,
}

impl Editor {
    fn new(source: Shot, title: String, config: Config, waker: Waker) -> Self {
        let alpha = source.pixels.chunks_exact(4).any(|p| p[3] != 255);
        Self::shared(Arc::new(source), title, config, waker, alpha)
    }
    fn shared(source: Arc<Shot>, title: String, config: Config, waker: Waker, has_alpha: bool) -> Self {
        let sheet = Sheet::new(&source);
        let weight = (source.width.max(source.height) as f32 / 480.).round().clamp(3., 8.);
        Self {
            panel: None,
            design: None,
            has_alpha,
            source,
            title,
            config,
            waker,
            saved: sheet.clone(),
            sheet,
            before: vec![],
            after: vec![],
            preview: Default::default(),
            extra: Default::default(),
            dock: Default::default(),
            tool: Tool::Arrow,
            selected: None,
            drag: None,
            colour: 0xff5d50,
            weight,
            filled: false,
            text: String::new(),
            editing: false,
            adjusting: false,
            zoom: 1.,
            pan: (0., 0.),
            percent: 100,
            busy: None,
            alert: None,
            last: None,
            ask_close: false,
            after_save: false,
            discard: false,
        }
    }
    fn say(&mut self, message: impl Into<String>, bad: bool) {
        self.alert = Some((message.into(), bad, Instant::now()));
        self.waker.wake();
    }
    fn remember(&mut self) {
        if self.before.last() != Some(&self.sheet) {
            self.before.push(self.sheet.clone());
        }
        if self.before.len() > 64 {
            self.before.remove(0);
        }
        self.after.clear();
    }
    fn reset_view(&mut self) {
        self.zoom = 1.;
        self.pan = (0., 0.);
    }
    fn choose(&mut self, tool: Tool) {
        self.tool = tool;
        self.filled = false;
        self.drag = None;
        self.selected = None;
        self.editing = false;
        self.adjusting = false;
        if tool == Tool::Highlight {
            self.colour = 0xffd038;
        }
    }
    fn select(&mut self, n: usize) {
        let mark = &self.sheet.marks[n];
        self.selected = Some(n);
        self.weight = mark.weight;
        self.filled = mark.filled;
        self.colour = mark.colour;
        if mark.tool.caption() {
            self.text.clone_from(&mark.label);
        }
        if mark.tool == Tool::Emoji {
            self.extra.emoji.clone_from(&mark.label);
        }
        if mark.tool == Tool::Cursor {
            self.extra.cursor.clone_from(&mark.label);
        }
        self.editing = false;
    }
    fn current(&self) -> Tool {
        self.selected.and_then(|n| self.sheet.marks.get(n)).map_or(self.tool, |m| m.tool)
    }
    fn remove(&mut self) {
        if let Some(n) = self.selected.take() {
            self.remember();
            self.sheet.marks.remove(n);
            self.editing = false;
        }
    }
    fn history(&mut self, redo: bool) {
        let (from, to) = if redo { (&mut self.after, &mut self.before) } else { (&mut self.before, &mut self.after) };
        if let Some(doc) = from.pop() {
            let changed = doc.crop != self.sheet.crop;
            to.push(std::mem::replace(&mut self.sheet, doc));
            self.choose(self.tool);
            if changed {
                self.reset_view();
            }
        }
    }
    fn finish(&mut self, action: Action) {
        self.finish_to(action, None);
    }
    fn finish_to(&mut self, action: Action, chosen: Option<PathBuf>) {
        if self.busy.is_some() {
            return;
        }
        if self.sheet.marks.iter().any(|m| m.tool.caption() && m.label.trim().is_empty()) {
            self.say(tr("Введите подпись или удалите пустое поле", "Enter a label or remove the empty field"), true);
            return;
        }
        let (source, doc, title, mut c, waker, percent) =
            (self.source.clone(), self.sheet.clone(), self.title.clone(), self.config.clone(), self.waker, self.percent);
        let (tx, rx) = mpsc::channel();
        let preserve = doc.transparent(self.has_alpha);
        let cached = self.preview.cached(&doc);
        let worker = move || -> Result<Finished, String> {
            crate::gently();
            let selected = if action == Action::SaveAs {
                let folder = shot::folder(&c, &title);
                let suggested = format!("{} - {}", title, tr("копия", "copy"));
                let path = match chosen {
                    Some(path) => path,
                    None => {
                        crate::destination::choose(waker, &folder, &suggested, crate::destination::Format::Image(c.shots.format))?.ok_or_else(String::new)?
                    }
                };
                c.shots.format = crate::destination::image_type(&path).ok_or_else(|| tr("Выберите PNG или JPEG", "Choose PNG or JPEG").to_owned())?;
                Some(path)
            } else {
                None
            };
            replay_engine::keep_com();
            let alpha = preserve && c.shots.format == ShotFormat::Png && matches!(action, Action::Save | Action::SaveAs);
            let mut out = doc.render_image(&source, percent, alpha, cached.as_deref().map(Vec::as_slice)).map_err(|e| e.message())?;
            let path = match action {
                Action::Save | Action::SaveAs => {
                    c.shots.save = true;
                    c.shots.clipboard = false;
                    let path = if let Some(path) = selected {
                        let pending = replay_core::files::Pending::new(&path).map_err(|e| e.to_string())?;
                        picture::save_image(pending.path(), out.width, out.height, &mut out.pixels, alpha, 94).map_err(|e| e.message())?;
                        pending.publish().map_err(|e| e.to_string())?;
                        Some(path)
                    } else {
                        let save = if alpha { shot::keep_art } else { shot::keep };
                        save(&mut out, &c, &title).map_err(|e| e.to_string())?
                    };
                    if !waker.handle().is_invalid() {
                        let _ = ipc::ask(&Command::Taken { path: path.clone(), copied: false });
                    }
                    path
                }
                Action::Copy => {
                    picture::copy_picture(out.width, out.height, &mut out.pixels).map_err(|e| e.message())?;
                    None
                }
                Action::Pin => {
                    shot::forward("--pin", "", &out, (0, 0)).map_err(|e| e.to_string())?;
                    None
                }
            };
            Ok(Finished { action, path, doc })
        };
        match std::thread::Builder::new().name("image output".into()).spawn(move || {
            let _ = tx.send(worker());
            waker.wake();
        }) {
            Ok(_) => self.busy = Some(rx),
            Err(e) => self.say(e.to_string(), true),
        }
    }
    fn poll(&mut self) {
        let Some(rx) = &self.busy else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(tr("Не удалось обработать снимок", "Could not process screenshot").into()),
        };
        self.busy = None;
        let close = std::mem::take(&mut self.after_save);
        match result {
            Ok(f) => {
                if let Some(path) = f.path {
                    self.saved = f.doc;
                    self.last = Some(path);
                    self.say(tr("Сохранено в новой копии", "Saved a new copy"), false);
                    if close && self.saved == self.sheet {
                        self.waker.close();
                    }
                } else if f.action == Action::Pin {
                    self.say(tr("Снимок закреплён поверх окон", "Pinned above other windows"), false);
                } else {
                    self.say(tr("Снимок скопирован", "Screenshot copied"), false);
                }
            }
            Err(e) if !e.is_empty() => self.say(e, true),
            _ => {}
        }
    }
}

impl App for Editor {
    fn frame(&mut self, ui: &mut Ui) {
        self.poll();
        self.poll_photo();
        let r = ui.c.area();
        if self.design.is_some() {
            self.design_panel(ui, r);
            return;
        }
        let was = ui.enabled;
        ui.enabled &= !self.ask_close && self.panel.is_none();
        if ui.enabled {
            self.keys(ui);
        }
        self.header(ui, r);
        self.toolbar(ui, r);
        let zone = rect(0., r.h - 62., r.w, 62.);
        let area = rect(0., 100., r.w, (r.h - 208.).max(1.));
        self.workspace(ui, area);
        self.footer(ui, area);
        self.docked_tools(ui, zone);
        ui.enabled = was;
        if self.ask_close {
            self.confirm(ui, r);
        } else {
            self.panel(ui, r);
        }
        if self.busy.is_some() {
            ui.s.later = Some(250);
        }
        if let Some((msg, bad, when)) = &self.alert
            && when.elapsed().as_secs_f32() < 3.5
        {
            let w = (ui.c.measure(msg, Style::Strong) + 38.).min(r.w - 32.);
            let row = rect((r.w - w) / 2., r.h - 162., w, 40.);
            ui.c.shadow(row, 9., 0.3);
            ui.c.fill(row, 9., ui.t.raised);
            ui.c.stroke(row, 9., 1., if *bad { ui.t.red } else { ui.t.line });
            ui.c.text(row.pad(10., 0.), msg, Style::Strong, if *bad { ui.t.red } else { ui.t.text }, Align::Centre);
            ui.s.later = Some(250);
        }
    }
    fn theme(&self) -> Theme {
        match self.config.theme {
            config::Theme::Dark => DARK,
            config::Theme::Light => LIGHT,
            config::Theme::System if window::system_is_dark() => DARK,
            _ => LIGHT,
        }
    }
    fn open(&mut self, words: Vec<String>) {
        if !self.ask_close
            && self.design.is_none()
            && self.panel.is_none()
            && let Some(p) = words.first()
        {
            self.pick_photo(Some(PathBuf::from(p)));
        }
    }
    fn closing(&mut self) -> bool {
        if self.busy.is_some() {
            self.say(tr("Дождитесь окончания обработки", "Please wait for the image to finish"), false);
            return false;
        }
        self.apply_style(true);
        if self.sheet == self.saved || self.discard {
            return true;
        }
        self.panel = None;
        self.ask_close = true;
        self.waker.wake();
        false
    }
}

pub fn launch(path: &Path) {
    if let Err(e) = std::env::current_exe().and_then(|app| std::process::Command::new(app).arg("--annotate").arg(path).spawn()) {
        log!("Could not launch screenshot editor: {e}");
    }
}
pub fn from_path(path: &Path) -> Result<(), String> {
    let (width, height, pixels) = picture::load(path).map_err(|e| e.message())?;
    let title = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let mut c = Config::load();
    if let Some(parent) = path.parent().filter(|f| !f.as_os_str().is_empty()) {
        c.output.folder = parent.into();
    }
    c.output.by_game = false;
    // Existing files already have a destination, possibly Screenshots itself.
    c.shots.subfolder = false;
    start(Shot { width, height, pixels }, title, c, None)
}
pub fn run(shot: Shot, title: String) -> Result<(), String> {
    start(shot, title, Config::load(), None)
}
pub fn recognize(shot: Shot, title: String) -> Result<(), String> {
    start(shot, title, Config::load(), Some(extract::Mode::Text))
}
pub fn new_qr() -> Result<(), String> {
    start(Shot { width: 640, height: 440, pixels: vec![255; 640 * 440 * 4] }, "QR".into(), Config::load(), Some(extract::Mode::Create))
}
fn start(shot: Shot, title: String, c: Config, mode: Option<extract::Mode>) -> Result<(), String> {
    i18n::set(c.lang);
    let look = Look {
        class: "RePlayAnnotate",
        title: format!("{} · RePlay", tr("Редактор снимков", "Screenshot editor")),
        size: (1190., 780.),
        smallest: (740., 490.),
        resizable: true,
        cover: None,
    };
    window::run(look, move |waker| {
        let mut editor = Editor::new(shot, title, c, waker);
        if let Some(mode) = mode {
            editor.extract(mode);
        }
        Box::new(editor)
    })
    .map_err(|e| e.message())
}

#[cfg(test)]
mod tests;
