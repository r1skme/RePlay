//! The main window: its tabs, and everything that the pages share.

use crate::canvas::*;
use crate::clips::{self, Clips};
use crate::editor::Editor;
use crate::home;
use crate::library::{Clip, Library, Thumbs};
mod activity;
pub(crate) mod find;
mod help;
mod screens;
mod source;
use crate::link::{Jobs, Link};
use crate::settings::{self, Settings};
use crate::ui::*;
use crate::window::{self, App, BAR, Look, Waker};
use replay_core::config::{self, Config};
use replay_core::i18n;
use replay_core::ipc::{Command, Status};
use replay_core::{log, tr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

pub const CLASS: &str = "RePlayWindow";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Home,
    Clips,
    Editor,
    Settings,
}

pub enum Go {
    Page(Page),
    Settings(settings::Section),
    Edit(Vec<PathBuf>),
    /// Cut around the markers and joined.
    Montage(Vec<PathBuf>),
}

type Act = Box<dyn FnOnce(&mut Shared)>;
type Later = Arc<Mutex<Vec<Box<dyn FnOnce(&mut Shared) + Send>>>>;

pub enum Dialog {
    Ask { title: String, text: String, button: String, danger: bool, act: Option<Act> },
    Rename { clip: Box<Clip>, name: String },
    Notes { clip: Box<Clip>, tags: String, note: String, focus: bool, error: String },
    Welcome,
    CloseJobs,
    Relink(Box<crate::editor::Relink>),
    Loading(Box<crate::editor::Loading>),
    Images(Box<crate::images::Pictures>),
    Find(Box<find::Find>),
    Displays { selected: Vec<String>, live: bool },
    ShotTools,
    Reference(usize),
    Source { next: config::Target, saving: Option<i64>, error: Option<String> },
    Queue { note: Option<(String, bool)> },
    Project { next: Option<(Vec<PathBuf>, bool)>, why: String },
    DiscardSettings(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Finish {
    InBackground,
    Cancel,
}

/// What every page can use.
pub struct Shared {
    pub c: Config,
    pub waker: Waker,
    pub link: Link,
    pub(crate) scanning_devices: bool,
    pub jobs: Jobs,
    pub library: Library,
    pub thumbs: Thumbs,
    /// How the recorder was doing when this frame began.
    pub status: Option<Status>,
    pub go: Option<Go>,
    pub dialog: Option<Dialog>,
    said: Option<(String, bool, Instant)>,
    later: Later,
    /// The clip whose menu is open.
    pub menu: Option<Clip>,
    /// Other recorders that run as well.
    pub rivals: Vec<&'static str>,
    /// The search for them is done.
    pub looked: bool,
    /// It may record in the background, which only its own settings tell.
    pub nvidia: bool,
    pub launch: fn(&[String]),
    /// A newer version.
    pub news: Option<crate::updates::News>,
}

impl Shared {
    pub fn say(&mut self, text: impl Into<String>) {
        self.said = Some((text.into(), false, Instant::now()));
    }

    pub fn complain(&mut self, text: impl Into<String>) {
        self.said = Some((text.into(), true, Instant::now()));
    }

    /// Does something slow on another thread, and the rest here when it is done.
    pub fn aside<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut Shared, T) + Send + 'static) {
        let _ = self.try_aside(work, then);
    }

    pub(crate) fn try_aside<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        then: impl FnOnce(&mut Shared, T) + Send + 'static,
    ) -> std::io::Result<()> {
        let (later, waker) = (self.later.clone(), self.waker);
        std::thread::Builder::new().name("aside".into()).spawn(move || {
            let _com = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) };
            let result = work();
            later.lock().unwrap().push(Box::new(move |s| then(s, result)));
            waker.wake();
        })?;
        Ok(())
    }

    /// Discovery runs in the UI process, separately from the recorder,
    /// hotkey loop, and the status/command connection.
    pub(crate) fn devices(&mut self, test: bool) {
        if self.scanning_devices || self.waker.handle().is_invalid() {
            return;
        }
        let monitor = self.c.video.target.screen().map(str::to_owned);
        self.scanning_devices = true;
        let chosen = monitor.clone();
        let task = self.try_aside(
            move || replay_engine::diag::devices(chosen.as_deref(), test),
            move |s, devices| {
                s.scanning_devices = false;
                if s.c.video.target.screen() != monitor.as_deref() {
                    s.devices(false);
                    return;
                }
                if test && devices.encoders.is_empty() {
                    s.complain(tr("Проверка не нашла доступных кодировщиков", "The check found no available encoders"));
                }
                s.link.seen.lock().unwrap().devices = Some(devices);
            },
        );
        if let Err(e) = task {
            self.scanning_devices = false;
            self.complain(e.to_string());
        }
    }

    pub fn key_of(&self, a: config::Action) -> String {
        self.c.keys.get(&a).copied().flatten().map(config::key_name).unwrap_or_default()
    }

    pub(super) fn mini(&self) {
        (self.launch)(&["--mini".into()]);
        self.waker.minimize();
    }

    pub fn refresh(&self) {
        self.library.look(&self.c.output.folder);
    }
}

pub struct Main {
    pub s: Shared,
    pub page: Page,
    saved: Config,
    clips: Clips,
    home: home::Home,
    pub editor: Editor,
    pub settings: Settings,
    seen_clips: u32,
    changed: Option<Instant>,
    retry_at: Option<Instant>,
    finish: Option<Finish>,
    discard_settings: bool,
}

impl Main {
    pub fn new(waker: Waker, link: Link, library: Library, c: Config, launch: fn(&[String])) -> Self {
        let first = !c.first_run_done;
        let s = Shared {
            waker,
            link,
            scanning_devices: false,
            jobs: Jobs::start(waker),
            library,
            thumbs: Thumbs::start(waker),
            status: None,
            go: None,
            dialog: first.then_some(Dialog::Welcome),
            said: None,
            later: Default::default(),
            menu: None,
            rivals: Vec::new(),
            looked: false,
            nvidia: false,
            launch,
            news: None,
            c: c.clone(),
        };
        s.refresh();
        s.aside(|| (replay_engine::game::recorders(), replay_engine::game::has_nvidia_overlay()), |s, (r, n)| (s.rivals, s.nvidia, s.looked) = (r, n, true));
        if c.updates && crate::updates::is_possible() {
            s.aside(crate::updates::check, |s, n| s.news = n);
        }
        Main {
            editor: Editor::new(waker),
            s,
            page: Page::Home,
            saved: c,
            home: home::Home::default(),
            clips: Clips::default(),
            settings: Settings::default(),
            seen_clips: 0,
            changed: None,
            retry_at: None,
            finish: None,
            discard_settings: false,
        }
    }

    pub fn wants_a_key(&self) -> bool {
        self.settings.is_waiting_for_key()
    }

    fn take_news(&mut self) {
        let told = std::mem::take(&mut self.s.link.seen.lock().unwrap().told);
        if let Some(t) = told.into_iter().last() {
            self.s.complain(t);
        }
        self.s.status = self.s.link.status();
        let clips = self.s.status.as_ref().map_or(self.seen_clips, |s| s.clips);
        if clips != self.seen_clips {
            self.seen_clips = clips;
            self.s.refresh();
        }
        let list = std::mem::take(&mut *self.s.later.lock().unwrap());
        for f in list {
            f(&mut self.s);
        }
    }

    /// Changes count as soon as the mouse lets go. There is no button for saving.
    fn save_settings(&mut self, ui: &mut Ui) {
        // A Stage has no native window. Synthetic interactions must never
        // replace the signed-in user's settings, even without REPLAY_HOME.
        if self.s.waker.handle().is_invalid() {
            i18n::set(self.s.c.lang);
            self.saved = self.s.c.clone();
            return;
        }
        if self.s.c == self.saved {
            self.changed = None;
            return;
        }
        if self.retry_at.is_some_and(|at| Instant::now() < at) {
            ui.s.later = Some(ui.s.later.unwrap_or(1000).min(1000));
            return;
        }
        let since = *self.changed.get_or_insert_with(Instant::now);
        if self.s.c.video.target == self.saved.video.target && (ui.i.down || ui.is_editing() || since.elapsed().as_millis() < 250) {
            ui.s.later = Some(ui.s.later.unwrap_or(260).min(260));
            return;
        }
        self.s.c.repair();
        i18n::set(self.s.c.lang);
        match self.s.c.save() {
            Ok(()) => {
                if self.saved.output.folder != self.s.c.output.folder {
                    self.s.refresh();
                }
                if self.saved.video.target.screen() != self.s.c.video.target.screen() {
                    self.s.link.seen.lock().unwrap().devices = None;
                    if self.page == Page::Settings {
                        self.s.devices(false);
                    }
                }
                self.saved = self.s.c.clone();
                self.retry_at = None;
                self.s.link.tell(Command::Reload);
            }
            Err(e) => {
                log!("Settings can't be saved: {e}");
                self.s.complain(format!("{}: {e}", tr("Настройки не сохранились", "Settings were not saved")));
                // Keep dirty data until it has actually been written.
                self.retry_at = Some(Instant::now() + std::time::Duration::from_secs(5));
                ui.s.later = Some(1000);
            }
        }
        self.changed = None;
    }

    fn bar(&mut self, ui: &mut Ui) {
        let t = ui.t;
        ui.c.logo((26., BAR / 2.), 10., t.accent, t.text);
        ui.text(rect(45., 0., 75., BAR), "RePlay", Style::Heading, t.text);
        ui.c.hair(114., 13., 0., 18., t.line);
        let mut x = 126.;
        let tabs = [
            (Page::Home, tr("Главная", "Home")),
            (Page::Clips, tr("Библиотека", "Library")),
            (Page::Editor, tr("Монтаж", "Editor")),
            (Page::Settings, tr("Настройки", "Settings")),
        ];
        for (n, (page, name)) in tabs.into_iter().enumerate() {
            let w = ui.c.measure(name, Style::Strong) + 28.0;
            let r = rect(x, 0.0, w, BAR);
            ui.s.solid.push(r);
            let touch = ui.control(id("tab", n), r);
            if touch.focused {
                ui.c.stroke(r.pad(3., 5.), 5., 1., t.accent);
            }
            let on = page == self.page;
            let p = ui.ease(
                id("tab ink", n),
                if on {
                    1.0
                } else if touch.hot {
                    0.6
                } else {
                    0.0
                },
            );
            ui.c.text(r, name, Style::Strong, t.muted.mix(t.text, p), Align::Centre);
            let line = ui.ease(id("tab line", n), if on { 1.0 } else { 0.0 });
            if line > 0.0 {
                let width = (w - 28.0) * line;
                ui.c.fill(rect(x + (w - width) / 2.0, BAR - 2.0, width, 2.0), 1.0, t.accent);
            }
            if touch.hot {
                ui.s.pointer = Pointer::Hand;
            }
            let shortcut = char::from(b'1' + n as u8);
            if touch.clicked || (ui.enabled && !ui.is_editing() && !self.settings.is_waiting_for_key() && ui.i.ctrl_key(shortcut)) {
                self.s.go = Some(Go::Page(page));
            }
            ui.tip(id("tab key", n), touch, r, &format!("{name}  ·  Ctrl+{shortcut}"));
            x += w;
        }
        ui.c.hair(0.0, BAR, ui.c.area().w, 0.0, t.line);

        let x = find::launcher(ui, self, x);
        activity::bar(ui, &mut self.s, x);
        // How the recorder is doing, on every page but the first, which says it larger.
        let compact_key = ui.enabled && !self.settings.is_waiting_for_key() && !ui.is_editing() && ui.i.ctrl_key('M');
        if compact_key {
            if self.page == Page::Editor {
                self.editor.pause();
            }
            self.s.mini();
        }
        if self.page == Page::Home {
            let mini = rect(ui.c.area().w - 185., 4., 39., 33.);
            ui.s.solid.push(mini);
            let key = id("mini controls", 0);
            let touch = ui.control(key, mini);
            if touch.hot || touch.focused {
                ui.c.fill(mini, 6., ui.t.raised);
            }
            let ink = if touch.hot { ui.t.text } else { ui.t.muted };
            ui.c.stroke(mini.centred(17., 12.), 2., 1.25, ink);
            ui.c.fill(mini.centred(8., 5.).moved(3., 2.), 0.8, ink);
            ui.tip(key, touch, mini, tr("Мини-панель поверх окон  ·  Ctrl+M", "Floating mini controls  ·  Ctrl+M"));
            if touch.clicked && !compact_key {
                self.s.mini();
            }
            return;
        }
        let Some(s) = self.s.status.clone() else { return };
        let (text, recording) = if s.recording {
            (i18n::clock(s.recorded_secs), true)
        } else if s.replay && !s.waiting {
            (i18n::clock(s.held_secs), false)
        } else {
            return;
        };
        let w = ui.c.measure(&text, Style::Strong);
        let right = ui.c.area().w - 138.0 - 20.0;
        let c = (right - w - 16.0, BAR / 2.0);
        if recording {
            ui.c.disc(c, 4.5, t.red);
        } else {
            ui.c.ring(c, 5.5, 2.0, t.hover);
            let part = (s.held_secs / self.s.c.replay.seconds as f64).min(1.0) as f32;
            ui.c.arc(c, 5.5, 0.0, 360.0 * part, 2.0, t.accent, false);
        }
        ui.c.text(rect(right - w, 0.0, w + 2.0, BAR), &text, Style::Strong, t.muted, Align::Left);
    }

    fn go(&mut self, ui: &mut Ui) {
        let Some(go) = self.s.go.take() else { return };
        ui.s.again = true;
        let old = self.page;
        match go {
            Go::Page(p) => {
                if old != Page::Editor && p == Page::Editor {
                    self.editor.enter();
                }
                self.page = p;
            }
            Go::Settings(s) => {
                self.settings.select(s);
                self.page = Page::Settings;
            }
            Go::Edit(files) => {
                self.editor.load(&mut self.s, files, false);
                self.page = Page::Editor;
            }
            Go::Montage(files) => {
                self.editor.load(&mut self.s, files, true);
                self.page = Page::Editor;
            }
        }
        if old != self.page {
            self.s.thumbs.drop_waiting();
            if old == Page::Editor {
                self.editor.leave();
            }
            if old == Page::Settings {
                self.settings.stop_waiting(&self.s);
            }
        }
        if self.page == Page::Settings && self.s.link.seen.lock().unwrap().devices.is_none() {
            self.s.devices(false);
        }
    }

    fn dialog(&mut self, ui: &mut Ui, free: bool) {
        let Some(mut d) = self.s.dialog.take() else { return };
        ui.enabled = free;
        let area = ui.c.area();
        if let Dialog::Loading(task) = &mut d
            && task.early()
        {
            if task.panel(ui, &mut self.s, &mut self.editor, area, area) {
                self.s.dialog = Some(d);
            }
            return;
        }
        ui.c.fill(rect(0.0, 0.0, area.w, area.h), 0.0, hex(0x000000).fade(if ui.t.dark { 0.55 } else { 0.35 }));
        let t = ui.t;
        let (w, h) = match &d {
            Dialog::Ask { text, .. } => (420.0, 130.0 + ui.c.height(text, Style::Body, 372.0)),
            Dialog::Rename { .. } => (440.0, 172.0),
            Dialog::Notes { .. } => (540., 310.),
            Dialog::Welcome => (540.0, 372.0),
            Dialog::Loading(_) => (454., 164.),
            Dialog::Find(_) => (650., (area.h - 92.).clamp(350., 484.)),
            Dialog::Images(_) => ((area.w - 56.).clamp(780., 1040.), (area.h - 64.).clamp(520., 656.)),
            Dialog::Relink(_) => (558., 252.),
            Dialog::CloseJobs => (584., 201.),
            Dialog::ShotTools => (716., 456.),
            Dialog::Reference(_) => (788., 512.),
            Dialog::Displays { live, .. } => (572., screens::height(&self.s, *live)),
            Dialog::Source { .. } => (592., 218.),
            Dialog::Queue { note } => (552., activity::height(ui, &self.s, note)),
            Dialog::Project { .. } => (576., 225.),
            Dialog::DiscardSettings(_) => (500., 197.),
        };
        let r = area.centred(w, h);
        ui.c.shadow(r, 10.0, 2.0);
        ui.c.fill(r, 10.0, t.panel);
        let inner = r.inset(24.0);
        let mut keep = !(ui.i.key(VK_ESCAPE) && free);
        let line = rect(inner.x, r.bottom() - 58.0, inner.w, 34.0);
        match &mut d {
            Dialog::Find(find) => keep = find.panel(ui, self, r, inner),
            Dialog::Images(panel) => keep = keep && panel.panel(ui, &mut self.s, inner, line),
            Dialog::Loading(task) => keep = task.panel(ui, &mut self.s, &mut self.editor, inner, line),
            Dialog::Relink(relink) => keep = relink.panel(ui, &mut self.s, &mut self.editor, inner, line),
            Dialog::Ask { title, text, button, danger, act } => {
                ui.c.text(rect(inner.x, inner.y, inner.w, 24.0), title, Style::Heading, t.text, Align::Left);
                ui.c.paragraph(inner.x, inner.y + 32.0, inner.w, text, Style::Body, t.muted);
                let w = ui.button_width(button, None);
                let yes = rect(line.right() - w, line.y, w, line.h);
                if ui.button(id("dialog yes", 0), yes, button, None, if *danger { Kind::Danger } else { Kind::Primary })
                    || (free && !ui.has_key_focus() && ui.i.key(VK_RETURN))
                {
                    if let Some(a) = act.take() {
                        a(&mut self.s);
                    }
                    keep = false;
                }
                let no = tr("Отмена", "Cancel");
                let wn = ui.button_width(no, None);
                if ui.button(id("dialog no", 0), rect(yes.x - wn - 8.0, line.y, wn, line.h), no, None, Kind::Plain) {
                    keep = false;
                }
            }
            Dialog::Notes { clip, tags, note, focus, error } => {
                ui.text(rect(inner.x, inner.y, inner.w, 26.), tr("Теги и заметка", "Tags and note"), Style::Heading, t.text);
                ui.text(rect(inner.x, inner.y + 28., inner.w, 20.), &clip.title, Style::Body, t.muted);
                let field = id("library tags", 0);
                if std::mem::take(focus) {
                    ui.focus_text(field, tags);
                }
                ui.text(rect(inner.x, inner.y + 62., inner.w, 18.), tr("Теги через запятую", "Tags separated by commas"), Style::SmallStrong, t.muted);
                ui.field(field, rect(inner.x, inner.y + 86., inner.w, 34.), tags, tr("Гайд, лучшие моменты", "Tutorial, highlights"));
                ui.text(rect(inner.x, inner.y + 130., inner.w, 18.), tr("Заметка", "Note"), Style::SmallStrong, t.muted);
                ui.field(
                    id("library note", 0),
                    rect(inner.x, inner.y + 154., inner.w, 34.),
                    note,
                    tr("Что запомнить об этом файле", "What to remember about this file"),
                );
                let row = rect(inner.x, inner.y + 196., inner.w, 18.);
                if error.is_empty() {
                    ui.text(row, tr("Видно только в вашей библиотеке RePlay.", "Only visible in your RePlay library."), Style::Small, t.muted);
                } else {
                    ui.text(row, error, Style::Small, t.red);
                }
                let mut actions = line;
                if ui.button(id("save label", 0), actions.take_right(115.), tr("Сохранить", "Save"), None, Kind::Primary)
                    || (free && ui.i.key(VK_RETURN) && !ui.has_key_focus())
                {
                    match self.s.library.catalog.label(clip, tags, note) {
                        Ok(()) => {
                            keep = false;
                            ui.s.again = true;
                        }
                        Err(e) => *error = e,
                    }
                }
                actions.take_right(8.);
                if ui.button(id("discard label", 0), actions.take_right(100.), tr("Отмена", "Cancel"), None, Kind::Plain) {
                    keep = false;
                }
            }
            Dialog::Rename { clip, name } => {
                ui.c.text(rect(inner.x, inner.y, inner.w, 24.0), tr("Новое имя", "New name"), Style::Heading, t.text, Align::Left);
                ui.field(id("rename", 0), rect(inner.x, inner.y + 38.0, inner.w, 36.0), name, "");
                let ok = tr("Переименовать", "Rename");
                let w = ui.button_width(ok, None);
                if ui.button(id("dialog yes", 1), rect(line.right() - w, line.y, w, line.h), ok, None, Kind::Primary)
                    || (free && !ui.has_key_focus() && ui.i.key(VK_RETURN))
                {
                    match clips::rename(&mut self.s, clip, name) {
                        Ok(to) => {
                            self.editor.renamed(&clip.path, &to);
                            keep = false;
                        }
                        Err(e) => self.s.complain(e),
                    }
                }
                let no = tr("Отмена", "Cancel");
                let wn = ui.button_width(no, None);
                if ui.button(id("dialog no", 1), rect(line.right() - w - wn - 8.0, line.y, wn, line.h), no, None, Kind::Plain) {
                    keep = false;
                }
            }
            Dialog::Project { next, why } => {
                ui.text(rect(inner.x, inner.y, inner.w, 28.), tr("Сохранить изменения в монтаже?", "Save edits to a project?"), Style::Heading, t.text);
                let message = if why.is_empty() {
                    tr(
                        "Черновики выключены. Сохраните проект, чтобы вернуться к монтажу. Исходные файлы останутся без изменений.",
                        "Drafts are off. Save a project to continue editing later. Your source files will stay intact.",
                    )
                    .into()
                } else {
                    format!("{} · {}", tr("Не удалось сохранить черновик", "Draft could not be saved"), why.chars().take(160).collect::<String>())
                };
                ui.c.paragraph(inner.x, inner.y + 36., inner.w, &message, Style::Body, t.muted);
                let mut actions = line;
                let save_label = tr("Сохранить проект", "Save project");
                let save = ui.button(id("save before leaving", 0), actions.take_right(ui.button_width(save_label, None)), save_label, None, Kind::Primary);
                actions.take_right(8.);
                let stay = tr("Отмена", "Cancel");
                if ui.button(id("stay editing", 0), actions.take_right(ui.button_width(stay, None)), stay, None, Kind::Plain) {
                    keep = false;
                }
                let drop_label = tr("Не сохранять", "Discard changes");
                let discard = ui.button(id("discard edits", 0), actions.take_left(ui.button_width(drop_label, None)), drop_label, None, Kind::Danger);
                if discard || (save && self.editor.save_project(&mut self.s)) {
                    if discard {
                        self.editor.discard_edits();
                    }
                    if let Some((files, best)) = next.take() {
                        self.editor.replace_media(&mut self.s, files, best);
                    } else {
                        self.s.waker.close();
                    }
                    keep = false;
                }
            }
            Dialog::Reference(tab) => keep = keep && !(ui.i.pressed && !r.has(ui.i.mouse)) && help::panel(ui, self, inner, tab),
            Dialog::ShotTools => keep = keep && !(ui.i.pressed && !r.has(ui.i.mouse)) && self.home.shot_menu(ui, &mut self.s, inner),
            Dialog::Displays { selected, live } => {
                keep = keep && !(ui.i.pressed && !r.has(ui.i.mouse)) && screens::panel(ui, &mut self.s, inner, selected, live);
            }
            Dialog::Source { next, saving, error } => {
                keep = keep && self.s.source_dialog(ui, inner, line, next, saving, error);
            }
            Dialog::CloseJobs => {
                ui.text(rect(inner.x, inner.y, inner.w, 28.), tr("Завершить работу в фоне?", "Finish in the background?"), Style::Heading, t.text);
                let msg = tr(
                    "RePlay свернётся и закроет окно, когда все файлы будут готовы. Если вернуть окно, оно останется открытым.",
                    "RePlay will minimize and close this window when the queue finishes. Restore the window to keep it open.",
                );
                ui.c.paragraph(inner.x, inner.y + 36., inner.w, msg, Style::Body, t.muted);
                let mut actions = line;
                let background = tr("Завершить в фоне", "Finish in background");
                let finish = ui.button(id("finish background", 0), actions.take_right(ui.button_width(background, None)), background, None, Kind::Primary);
                actions.take_right(10.);
                let stay = tr("Остаться", "Stay");
                if ui.button(id("stay open", 0), actions.take_right(ui.button_width(stay, None)), stay, None, Kind::Plain) {
                    keep = false;
                }
                let stop = tr("Отменить задачи", "Cancel tasks");
                let cancel = ui.button(id("cancel queue", 0), actions.take_left(ui.button_width(stop, None)), stop, None, Kind::Danger);
                if finish || cancel {
                    self.finish = Some(if cancel { Finish::Cancel } else { Finish::InBackground });
                    let waker = self.s.waker;
                    if finish {
                        waker.minimize();
                    } else {
                        self.s.say(tr("Останавливаю задачи…", "Cancelling tasks…"));
                    }
                    self.s.jobs.end_after_queue(cancel, move || waker.work_done());
                    keep = false;
                } else if !self.s.jobs.busy() {
                    keep = false;
                }
            }
            Dialog::DiscardSettings(message) => {
                ui.text(rect(inner.x, inner.y, inner.w, 28.), tr("Настройки не сохранены", "Settings could not be saved"), Style::Heading, t.text);
                ui.c.paragraph(inner.x, inner.y + 36., inner.w, message, Style::Body, t.muted);
                let mut actions = line;
                let retry = tr("Остаться", "Stay");
                if ui.button(id("retry settings", 0), actions.take_right(ui.button_width(retry, None)), retry, None, Kind::Primary) {
                    keep = false;
                }
                let discard = tr("Закрыть без сохранения", "Close without saving");
                if ui.button(id("discard settings", 0), actions.take_left(ui.button_width(discard, None)), discard, None, Kind::Danger) {
                    self.discard_settings = true;
                    self.s.waker.close();
                    keep = false;
                }
            }
            Dialog::Queue { note } => keep = activity::panel(ui, &mut self.s, inner, note) && keep && !(ui.i.pressed && !r.has(ui.i.mouse)),
            Dialog::Welcome => keep = home::welcome(ui, &mut self.s, inner, line) && keep,
        }
        if keep {
            // An action may have asked something new.
            if self.s.dialog.is_none() {
                self.s.dialog = Some(d);
            }
        } else {
            if matches!(d, Dialog::Welcome) {
                self.s.c.first_run_done = true;
            }
            ui.s.again = true;
        }
    }
}

impl App for Main {
    fn desktop_lost(&mut self) {
        self.s.link.seen.lock().unwrap().devices = None;
        if self.page == Page::Settings || matches!(self.s.dialog, Some(Dialog::Displays { .. })) {
            self.s.devices(false);
        }
    }

    fn frame(&mut self, ui: &mut Ui) {
        self.take_news();
        self.s.thumbs.collect(ui.c);
        let free = ui.enabled;
        if free && ui.i.key(VK_F1) && !self.settings.is_waiting_for_key() {
            if matches!(self.s.dialog, Some(Dialog::Reference(_))) {
                self.s.dialog = None;
            } else if self.s.dialog.is_none() {
                if self.page == Page::Editor {
                    self.editor.pause();
                }
                self.s.dialog = Some(Dialog::Reference(help::topic(self.page, self.settings.section)));
            }
            ui.s.again = true;
        }
        ui.enabled = free && self.s.dialog.is_none();
        let area = ui.c.area();
        self.bar(ui);
        let r = rect(0.0, BAR + 1.0, area.w, area.h - BAR - 1.0);
        match self.page {
            Page::Home => self.home.page(ui, &mut self.s, r),
            Page::Clips => self.clips.page(ui, &mut self.s, r),
            Page::Editor => self.editor.page(ui, &mut self.s, r),
            Page::Settings => self.settings.page(ui, &mut self.s, r),
        }
        clips::menu(ui, &mut self.s);
        self.dialog(ui, free);
        self.go(ui);
        self.editor.autosave(&mut self.s, ui);
        self.save_settings(ui);
    }

    fn theme(&self) -> Theme {
        match self.s.c.theme {
            config::Theme::Dark => DARK,
            config::Theme::Light => LIGHT,
            config::Theme::System if window::system_is_dark() => DARK,
            config::Theme::System => LIGHT,
        }
    }

    fn closing(&mut self) -> bool {
        self.editor.pause();
        if self.settings.is_waiting_for_key() {
            self.settings.stop_waiting(&self.s);
            if !self.s.waker.handle().is_invalid() {
                let _ = replay_core::ipc::ask(&Command::Keys { on: true });
            }
        }
        if self.s.jobs.busy() {
            // Repeated WM_CLOSE and unrelated modals must never bypass the
            // active writer. No timeout may discard an unfinished file.
            if self.finish != Some(Finish::Cancel) {
                self.s.dialog = Some(Dialog::CloseJobs);
            }
            self.s.waker.wake();
            return false;
        }
        if !self.editor.protect(&mut self.s, None) {
            return false;
        }
        if self.s.c != self.saved && !self.discard_settings && !self.s.waker.handle().is_invalid() {
            self.s.c.repair();
            if let Err(e) = self.s.c.save() {
                self.s.dialog = Some(Dialog::DiscardSettings(e.to_string().chars().take(140).collect()));
                self.s.waker.wake();
                return false;
            }
            self.saved = self.s.c.clone();
            if !self.s.waker.handle().is_invalid() {
                let _ = replay_core::ipc::ask(&Command::Reload);
            }
        }
        true
    }

    fn work_completed(&mut self, minimized: bool) -> bool {
        let choice = self.finish.take();
        if self.s.jobs.busy() {
            return false;
        }
        match choice {
            Some(Finish::Cancel) => true,
            Some(Finish::InBackground) if minimized => {
                let mut list = self.s.jobs.list.lock().unwrap();
                let mut ok = true;
                for j in list.iter_mut() {
                    if matches!(j.result, Some(Err(_))) {
                        j.ended = Some(Instant::now());
                        ok = false;
                    }
                }
                ok
            }
            _ => false,
        }
    }

    fn open(&mut self, words: Vec<String>) {
        self.finish = None;
        match words.first().map(String::as_str) {
            Some("--clip") => {
                let files: Vec<PathBuf> = words[1..].iter().map(PathBuf::from).filter(|f| f.exists()).collect();
                if let Some(Dialog::Relink(relink)) = &mut self.s.dialog {
                    if let [file] = files.as_slice() {
                        relink.dropped(file.clone());
                        self.s.waker.wake();
                    }
                    return;
                }
                if files.len() > 1 && files.iter().all(|f| crate::library::kind_of(f) == Some(crate::library::Kind::Picture)) {
                    if self.s.dialog.is_none() || matches!(self.s.dialog, Some(Dialog::Images(_))) {
                        crate::images::show(&mut self.s, files);
                    }
                    return;
                }
                let videos: Vec<PathBuf> = files.iter().filter(|f| crate::library::kind_of(f) == Some(crate::library::Kind::Video)).cloned().collect();
                if let [file] = files.as_slice()
                    && self.page == Page::Editor
                    && self.editor.offer_layer(&self.s, file)
                {
                    return;
                }
                if let [file] = files.as_slice()
                    && Editor::is_document(file)
                {
                    self.s.go = Some(Go::Edit(vec![file.clone()]));
                } else if !videos.is_empty() {
                    self.s.go = Some(Go::Edit(videos));
                } else if let Some(f) = files.iter().find(|f| crate::library::kind_of(f) == Some(crate::library::Kind::Picture)) {
                    crate::annotate::launch(f);
                }
            }
            Some("--clips") => self.s.go = Some(Go::Page(Page::Clips)),
            Some("--settings") => self.s.go = Some(Go::Page(Page::Settings)),
            Some("--help") if self.s.dialog.is_none() => self.s.dialog = Some(Dialog::Reference(0)),
            Some("--tools") if self.s.dialog.is_none() => self.s.dialog = Some(Dialog::ShotTools),
            Some("--displays") if self.s.dialog.is_none() => self.s.choose_displays(false),
            _ => {}
        }
    }

    fn wants_keys(&self) -> bool {
        self.settings.is_waiting_for_key()
    }
}

/// Shows the main window until it is closed. `launch` starts another part of the program.
pub fn run(words: Vec<String>, launch: fn(&[String])) -> windows::core::Result<()> {
    let c = Config::load();
    i18n::set(c.lang);
    let look = Look { class: CLASS, title: "RePlay".into(), size: (1080.0, 720.0), smallest: (900.0, 600.0), resizable: true, cover: None };
    window::run(look, move |waker| {
        let mut m = Main::new(waker, Link::start(waker), Library::start(waker), c, launch);
        m.open(words);
        Box::new(m)
    })
}
