//! The main window: its tabs, and everything that the pages share.

use crate::canvas::*;
use crate::clips::{self, Clips};
use crate::editor::Editor;
use crate::home;
use crate::library::{Clip, Library, Thumbs};
use crate::link::{Jobs, Link, Outcome};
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
    Welcome,
    CloseJobs,
    Project{next:Option<(Vec<PathBuf>,bool)>,why:String},
    DiscardSettings(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Finish { InBackground, Cancel }


/// What every page can use.
pub struct Shared {
    pub c: Config,
    pub waker: Waker,
    pub link: Link,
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
        let (later, waker) = (self.later.clone(), self.waker);
        let _ = std::thread::Builder::new().name("aside".into()).spawn(move || {
            let _com = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) };
            let result = work();
            later.lock().unwrap().push(Box::new(move |s| then(s, result)));
            waker.wake();
        });
    }

    pub fn key_of(&self, a: config::Action) -> String {
        self.c.keys.get(&a).copied().flatten().map(config::key_name).unwrap_or_default()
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
    home:home::Home,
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
        Main { editor: Editor::new(waker), s, page: Page::Home, saved: c, home:home::Home::default(), clips: Clips::default(), settings: Settings::default(), seen_clips: 0, changed: None, retry_at:None, finish:None, discard_settings:false }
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
        if self.s.c == self.saved {
            self.changed = None;
            return;
        }
        if self.retry_at.is_some_and(|at|Instant::now()<at) {
            ui.s.later=Some(ui.s.later.unwrap_or(1000).min(1000));
            return;
        }
        let since = *self.changed.get_or_insert_with(Instant::now);
        if ui.i.down || ui.is_editing() || since.elapsed().as_millis() < 250 {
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
                self.saved = self.s.c.clone();
                self.retry_at=None;
                self.s.link.tell(Command::Reload);
            }
            Err(e) => {
                log!("Settings can't be saved: {e}");
                self.s.complain(format!("{}: {e}", tr("Настройки не сохранились", "Settings were not saved")));
                // Keep dirty data until it has actually been written.
                self.retry_at=Some(Instant::now()+std::time::Duration::from_secs(5));
                ui.s.later=Some(1000);
            }
        }
        self.changed = None;
    }

    fn bar(&mut self, ui: &mut Ui) {
        let t = ui.t;
        ui.c.logo((26.,BAR/2.),10.,t.accent,t.text);
        ui.text(rect(45.,0.,75.,BAR),"RePlay",Style::Heading,t.text);
        ui.c.hair(114.,13.,0.,18.,t.line);
        let mut x=126.;
        let tabs = [(Page::Home, tr("Главная", "Home")), (Page::Clips, tr("Библиотека", "Library")), (Page::Editor, tr("Монтаж", "Editor")), (Page::Settings, tr("Настройки", "Settings"))];
        for (n, (page, name)) in tabs.into_iter().enumerate() {
            let w = ui.c.measure(name, Style::Strong) + 28.0;
            let r = rect(x, 0.0, w, BAR);
            ui.s.solid.push(r);
            let touch = ui.control(id("tab", n), r);
            if touch.focused {
                ui.c.stroke(r.pad(3.,5.),5.,1.,t.accent);
            }
            let on = page == self.page;
            let p = ui.ease(id("tab ink", n), if on { 1.0 } else if touch.hot { 0.6 } else { 0.0 });
            ui.c.text(r, name, Style::Strong, t.muted.mix(t.text, p), Align::Centre);
            let line = ui.ease(id("tab line", n), if on { 1.0 } else { 0.0 });
            if line > 0.0 {
                let width = (w - 28.0) * line;
                ui.c.fill(rect(x + (w - width) / 2.0, BAR - 2.0, width, 2.0), 1.0, t.accent);
            }
            if touch.hot {
                ui.s.pointer = Pointer::Hand;
            }
            let shortcut=char::from(b'1'+n as u8);
            if touch.clicked || (ui.enabled && !ui.is_editing() && !self.settings.is_waiting_for_key() && ui.i.ctrl_key(shortcut)) {
                self.s.go = Some(Go::Page(page));
            }
            ui.tip(id("tab key",n),touch,r,&format!("{name}  ·  Ctrl+{shortcut}"));
            x += w;
        }
        ui.c.hair(0.0, BAR, ui.c.area().w, 0.0, t.line);

        // How the recorder is doing, on every page but the first, which says it larger.
        if self.page == Page::Home {
            return;
        }
        let Some(s) = self.s.status.clone() else { return };
        let (text, recording) = if s.recording { (i18n::clock(s.recorded_secs), true) } else if s.replay && !s.waiting { (i18n::clock(s.held_secs), false) } else { return };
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
            Go::Page(p) => self.page = p,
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
            self.s.link.ask_devices();
        }
    }

    /// What runs in the background, in the lower right corner.
    fn news(&mut self, ui: &mut Ui) {
        let area = ui.c.area();
        let t = ui.t;
        let mut y = area.h - 16.0;
        if let Some((text, bad, since)) = &self.s.said {
            let left = 5.0 - since.elapsed().as_secs_f32();
            if left <= 0.0 {
                self.s.said = None;
            } else {
                let w = (ui.c.measure(text, Style::Body) + 52.0).min(area.w - 32.0);
                let r = rect(area.w - w - 16.0, y - 42.0, w, 42.0);
                ui.c.shadow(r, 8.0, 1.4);
                ui.c.fill(r, 8.0, t.panel);
                ui.c.stroke(r, 8.0, 1.0, t.line);
                let (glyph, ink) = if *bad { ('\u{E7BA}', t.red) } else { ('\u{E73E}', t.green) };
                ui.c.icon(rect(r.x + 12.0, r.y, 20.0, r.h), glyph, Style::Icon, ink);
                ui.c.text(rect(r.x + 42.0, r.y, r.w - 52.0, r.h), text, Style::Body, t.text, Align::Left);
                y -= 52.0;
                ui.s.later = Some((left * 1000.0) as u32 + 20);
            }
        }
        let jobs: Vec<(u32, String, f64, Option<Result<Outcome, String>>, Option<Instant>,Option<Instant>,bool)> = self.s.jobs.list.lock().unwrap().iter().map(|j| (j.id, j.title.clone(), j.part, j.result.clone(), j.ended,j.started,j.stop)).collect();
        let mut gone = Vec::new();
        for (id_, title, part, result, ended,started,stopping) in jobs {
            let r = rect(area.w - 356.0, y - 62.0, 340.0, 62.0);
            y -= 72.0;
            let hot = r.has(ui.i.mouse) && ui.i.inside;
            if ended.is_some_and(|e| e.elapsed().as_secs() >= 12) && !hot {
                gone.push(id_);
                continue;
            }
            ui.c.shadow(r, 8.0, 1.4);
            ui.c.fill(r, 8.0, t.panel);
            ui.c.stroke(r, 8.0, 1.0, t.line);
            let inner = r.pad(14.0, 0.0);
            let close = rect(r.right() - 36.0, r.y + 8.0, 28.0, 28.0);
            let line = rect(inner.x, r.y + 10.0, inner.w - 30.0, 20.0);
            if ui.icon_button(id("job close", id_ as usize), close, '\u{E711}', if result.is_none() { tr("Отменить", "Cancel") } else { tr("Убрать", "Dismiss") }) {
                if result.is_some() {
                    gone.push(id_);
                } else if let Some(j) = self.s.jobs.list.lock().unwrap().iter_mut().find(|j| j.id == id_) {
                    j.stop = true;
                }
            }
            match result {
                None => {
                    let label = if stopping {tr("Отмена…","Cancelling…").to_owned()}
                    else if let Some(started)=started{
                        let elapsed=started.elapsed().as_secs_f64();
                        let mut label=format!("{title} · {:.0}%",part*100.);
                        if elapsed>=2. && (0.03..0.99).contains(&part){
                            let left=(elapsed * (1. - part)/part).ceil().clamp(1.,86400.);
                            label+=&format!(" · ≈ {}", i18n::clock(left));
                        }
                        label
                    } else {format!("{title} · {}",tr("в очереди","queued"))};
                    ui.c.text(line,&label, Style::Strong, t.text, Align::Left);
                    ui.progress(rect(inner.x, r.y + 42.0, inner.w, 4.0), part as f32);
                }
                Some(Ok(o)) => {
                    ui.s.later = Some(1000);
                    ui.c.text(line, &o.text, Style::Strong, t.text, Align::Left);
                    if let Some(p) = o.path {
                        let mut x = inner.x;
                        if ui.link(id("job show", id_ as usize), x, r.y + 33.0, tr("Показать в папке", "Show in folder")) {
                            clips::reveal(&mut self.s, &p);
                        }
                        x += ui.c.measure(tr("Показать в папке", "Show in folder"), Style::Body) + 18.0;
                        if ui.link(id("job copy", id_ as usize), x, r.y + 33.0, tr("Скопировать", "Copy")) {
                            clips::copy_file(&mut self.s, &p);
                        }
                    }
                }
                Some(Err(e)) => {
                    ui.s.later = Some(1000);
                    ui.c.text(line, &format!("{title}: {}", tr("не получилось", "failed")), Style::Strong, t.red, Align::Left);
                    ui.c.text(rect(inner.x, r.y + 33.0, inner.w, 20.0), &e, Style::Small, t.muted, Align::Left);
                }
            }
        }
        if !gone.is_empty() {
            self.s.jobs.list.lock().unwrap().retain(|j| !gone.contains(&j.id));
        }
    }

    fn dialog(&mut self, ui: &mut Ui, free: bool) {
        let Some(mut d) = self.s.dialog.take() else { return };
        ui.enabled = free;
        let area = ui.c.area();
        ui.c.fill(rect(0.0, 0.0, area.w, area.h), 0.0, hex(0x000000).fade(if ui.t.dark { 0.55 } else { 0.35 }));
        let t = ui.t;
        let (w, h) = match &d {
            Dialog::Ask { text, .. } => (420.0, 130.0 + ui.c.height(text, Style::Body, 372.0)),
            Dialog::Rename { .. } => (440.0, 172.0),
            Dialog::Welcome => (540.0, 372.0),
            Dialog::CloseJobs=> (584.,201.),
            Dialog::Project{..}=>(576.,225.),
            Dialog::DiscardSettings(_)=> (500.,197.),
        };
        let r = area.centred(w, h);
        ui.c.shadow(r, 10.0, 2.0);
        ui.c.fill(r, 10.0, t.panel);
        let inner = r.inset(24.0);
        let mut keep = !(ui.i.key(VK_ESCAPE) && free);
        let line = rect(inner.x, r.bottom() - 58.0, inner.w, 34.0);
        match &mut d {
            Dialog::Ask { title, text, button, danger, act } => {
                ui.c.text(rect(inner.x, inner.y, inner.w, 24.0), title, Style::Heading, t.text, Align::Left);
                ui.c.paragraph(inner.x, inner.y + 32.0, inner.w, text, Style::Body, t.muted);
                let w = ui.button_width(button, None);
                let yes = rect(line.right() - w, line.y, w, line.h);
                if ui.button(id("dialog yes", 0), yes, button, None, if *danger { Kind::Danger } else { Kind::Primary }) || (free && !ui.has_key_focus() && ui.i.key(VK_RETURN)) {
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
            Dialog::Rename { clip, name } => {
                ui.c.text(rect(inner.x, inner.y, inner.w, 24.0), tr("Новое имя", "New name"), Style::Heading, t.text, Align::Left);
                ui.field(id("rename", 0), rect(inner.x, inner.y + 38.0, inner.w, 36.0), name, "");
                let ok = tr("Переименовать", "Rename");
                let w = ui.button_width(ok, None);
                if ui.button(id("dialog yes", 1), rect(line.right() - w, line.y, w, line.h), ok, None, Kind::Primary) || (free && !ui.has_key_focus() && ui.i.key(VK_RETURN)) {
                    clips::rename(&mut self.s, clip, name);
                    keep = false;
                }
                let no = tr("Отмена", "Cancel");
                let wn = ui.button_width(no, None);
                if ui.button(id("dialog no", 1), rect(line.right() - w - wn - 8.0, line.y, wn, line.h), no, None, Kind::Plain) {
                    keep = false;
                }
            }
            Dialog::Project{next,why}=>{
                ui.text(rect(inner.x,inner.y,inner.w,28.),tr("Сохранить изменения в монтаже?","Save edits to a project?"),Style::Heading,t.text);
                let message=if why.is_empty(){tr("Черновики выключены. Сохраните проект, чтобы вернуться к монтажу. Исходные файлы останутся без изменений.","Drafts are off. Save a project to continue editing later. Your source files will stay intact.").into()}
                    else {format!("{} · {}",tr("Не удалось сохранить черновик","Draft could not be saved"),why.chars().take(160).collect::<String>())};
                ui.c.paragraph(inner.x,inner.y+36.,inner.w,&message,Style::Body,t.muted);
                let mut actions=line;
                let save_label=tr("Сохранить проект","Save project");
                let save=ui.button(id("save before leaving",0),actions.take_right(ui.button_width(save_label,None)),save_label,None,Kind::Primary);
                actions.take_right(8.);
                let stay=tr("Отмена","Cancel");
                if ui.button(id("stay editing",0),actions.take_right(ui.button_width(stay,None)),stay,None,Kind::Plain){keep=false;}
                let drop_label=tr("Не сохранять","Discard changes");
                let discard=ui.button(id("discard edits",0),actions.take_left(ui.button_width(drop_label,None)),drop_label,None,Kind::Danger);
                if discard || (save && self.editor.save_project(&mut self.s)){
                    if discard{self.editor.discard_edits();}
                    if let Some((files,best))=next.take(){self.editor.replace_media(&mut self.s,files,best);}
                    else{self.s.waker.close();}
                    keep=false;
                }
            }
            Dialog::CloseJobs=>{
                ui.text(rect(inner.x,inner.y,inner.w,28.),tr("Завершить работу в фоне?","Finish in the background?"),Style::Heading,t.text);
                let msg=tr("RePlay свернётся и закроет окно, когда все файлы будут готовы. Если вернуть окно, оно останется открытым.","RePlay will minimize and close this window when the queue finishes. Restore the window to keep it open.");
                ui.c.paragraph(inner.x,inner.y+36.,inner.w,msg,Style::Body,t.muted);
                let mut actions=line;
                let background=tr("Завершить в фоне","Finish in background");
                let finish=ui.button(id("finish background",0),actions.take_right(ui.button_width(background,None)),background,None,Kind::Primary);
                actions.take_right(10.);
                let stay=tr("Остаться","Stay");
                if ui.button(id("stay open",0),actions.take_right(ui.button_width(stay,None)),stay,None,Kind::Plain){keep=false;}
                let stop=tr("Отменить задачи","Cancel tasks");
                let cancel=ui.button(id("cancel queue",0),actions.take_left(ui.button_width(stop,None)),stop,None,Kind::Danger);
                if finish || cancel{
                    self.finish=Some(if cancel {Finish::Cancel}else{Finish::InBackground});
                    let waker=self.s.waker;
                    if finish { waker.minimize(); }else{self.s.say(tr("Останавливаю задачи…","Cancelling tasks…"));}
                    self.s.jobs.end_after_queue(cancel,move||waker.work_done());
                    keep=false;
                } else if !self.s.jobs.busy(){keep=false;}
            }
            Dialog::DiscardSettings(message)=>{
                ui.text(rect(inner.x,inner.y,inner.w,28.),tr("Настройки не сохранены","Settings could not be saved"),Style::Heading,t.text);
                ui.c.paragraph(inner.x,inner.y+36.,inner.w,message,Style::Body,t.muted);
                let mut actions=line;
                let retry=tr("Остаться","Stay");
                if ui.button(id("retry settings",0),actions.take_right(ui.button_width(retry,None)),retry,None,Kind::Primary){keep=false;}
                let discard=tr("Закрыть без сохранения","Close without saving");
                if ui.button(id("discard settings",0),actions.take_left(ui.button_width(discard,None)),discard,None,Kind::Danger){
                    self.discard_settings=true;
                    self.s.waker.close();
                    keep=false;
                }
            }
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
    fn frame(&mut self, ui: &mut Ui) {
        self.take_news();
        self.s.thumbs.collect(ui.c);
        let free = ui.enabled;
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
        self.news(ui);
        self.dialog(ui, free);
        self.go(ui);
        self.editor.autosave(&mut self.s,ui);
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
            if !self.s.waker.handle().is_invalid(){let _=replay_core::ipc::ask(&Command::Keys{on:true});}
        }
        if self.s.jobs.busy() {
            // Repeated WM_CLOSE and unrelated modals must never bypass the
            // active writer. No timeout may discard an unfinished file.
            if self.finish!=Some(Finish::Cancel){self.s.dialog=Some(Dialog::CloseJobs);}
            self.s.waker.wake();
            return false;
        }
        if !self.editor.protect(&mut self.s,None){return false;}
        if self.s.c != self.saved && !self.discard_settings {
            self.s.c.repair();
            if let Err(e)=self.s.c.save(){
                self.s.dialog=Some(Dialog::DiscardSettings(e.to_string().chars().take(140).collect()));
                self.s.waker.wake();
                return false;
            }
            self.saved=self.s.c.clone();
            if !self.s.waker.handle().is_invalid(){let _=replay_core::ipc::ask(&Command::Reload);}
        }
        true
    }

    fn work_completed(&mut self,minimized:bool)->bool {
        let choice=self.finish.take();
        if self.s.jobs.busy(){return false;}
        match choice {
            Some(Finish::Cancel)=>true,
            Some(Finish::InBackground) if minimized=>{
                let mut list=self.s.jobs.list.lock().unwrap();
                let mut ok=true;
                for j in list.iter_mut(){
                    if matches!(j.result,Some(Err(_))) { j.ended=Some(Instant::now());ok=false; }
                }
                ok
            }
            _=>false
        }
    }

    fn open(&mut self, words: Vec<String>) {
        self.finish=None;
        match words.first().map(String::as_str) {
            Some("--clip") => {
                let files: Vec<PathBuf> = words[1..].iter().map(PathBuf::from).filter(|f| f.exists()).collect();
                let videos: Vec<PathBuf> = files.iter().filter(|f| crate::library::kind_of(f) == Some(crate::library::Kind::Video)).cloned().collect();
                if let [file]=files.as_slice() && Editor::is_document(file){
                    self.s.go=Some(Go::Edit(vec![file.clone()]));
                }else if !videos.is_empty() {
                    self.s.go = Some(Go::Edit(videos));
                } else if let Some(f) = files.iter().find(|f| crate::library::kind_of(f) == Some(crate::library::Kind::Picture)) {
                    crate::annotate::launch(f);
                }
            }
            Some("--clips") => self.s.go = Some(Go::Page(Page::Clips)),
            Some("--settings") => self.s.go = Some(Go::Page(Page::Settings)),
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
