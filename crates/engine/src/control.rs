//! Decides what is filmed and when. Everything that happens comes here as an `Act`, one after the other.

mod resources;
mod screens;
use crate::capture::Wanted;
use crate::game::{self, Game};
use crate::gpu::{self, now};
use crate::notice::{self, Mark, Notice, Tone};
use crate::session::{End, Note, Session};
use crate::sound::{self, Live};
use crate::store::{self, Event, Msg, Record, Save, Store};
use crate::{diag, picture, shot};
use replay_core::config::{Action, Audio, Config, Method, Run, Size, Source, Target, Video};
use replay_core::ipc::{Answer, Command, Selection, ShotMode, Status};
use replay_core::moment::Moment;
use replay_core::ring::{Place, Settings};
use replay_core::{SECOND, files, i18n, log, paths, tr};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

pub enum Act {
    Ask(Command, Sender<Answer>),
    Key(Action),
    /// Native menu commands are checked again when they reach the controller.
    Tray(Box<Tray>, Command),
    Store(Event),
    Recoverable(PathBuf, f64),
    Moment(Moment),
    /// Another window came to the front.
    Front,
    /// Screens were connected, turned or changed.
    Screens,
    Sleep(bool),
    BusyKeys(Vec<Action>),
    Integrations(Vec<(String, String)>),
    Quit,
}

#[derive(Clone)]
pub struct Handle(Sender<Act>);

impl Handle {
    pub fn tell(&self, a: Act) {
        let _ = self.0.send(a);
    }

    pub fn ask(&self, c: Command) -> Answer {
        if c == Command::Devices {
            return Answer::Devices(diag::devices(None, false));
        }
        let (send, receive) = channel();
        self.tell(Act::Ask(c, send));
        receive
            .recv_timeout(Duration::from_secs(20))
            .unwrap_or(Answer::Failed { why: tr("Рекордер не отвечает", "The recorder does not answer").into() })
    }
}

/// What the tray icon shows.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Light {
    Off,
    Waiting,
    Replay,
    Recording,
    Trouble,
}

/// Small snapshot for the native tray. Never open the settings file or
/// block the Windows message loop while the menu is open.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Tray {
    pub text: String,
    pub recording: bool,
    pub paused: bool,
    pub replay: bool,
    pub ready: bool,
    pub target: Target,
    pub seconds: u32,
    pub blocked: bool,
    pub displays: Vec<TrayDisplay>,
}
#[derive(Clone, Default, PartialEq, Debug)]
pub struct TrayDisplay {
    pub recording: bool,
    pub paused: bool,
    pub ready: bool,
    pub size: (u32, u32),
}
impl Tray {
    pub fn accepts(&self, previous: &Self, command: &Command) -> bool {
        if matches!(command, Command::Shot { .. } | Command::Capture { .. }) {
            return !self.blocked;
        }
        if self.target != previous.target {
            return false;
        }
        match command {
            Command::Replay => self.replay == previous.replay,
            Command::Record => {
                self.recording == previous.recording && self.displays.iter().map(|d| d.recording).eq(previous.displays.iter().map(|d| d.recording))
            }
            Command::Pause => self.recording && self.paused == previous.paused,
            Command::Save { .. } => self.ready,
            Command::Display { id, .. } => matches!(&self.target,Target::Screens(ids) if ids.contains(id)),
            _ => false,
        }
    }
}

pub type ShotWindow = fn(&str, &str, &shot::Shot, (i32, i32)) -> std::io::Result<()>;

/// What the program around the engine does for it.
pub struct Outside {
    /// When a DXGI session owns a monitor, use a separate one-shot process on that same display.
    pub capture_exe: Option<PathBuf>,
    /// Opens the window, or another part of the program.
    pub open: fn(&[String]),
    pub frame: ShotWindow,
    pub light: Box<dyn Fn(Light, &Tray) + Send>,
    /// Hotkeys should be registered again, or let go.
    pub keys: Box<dyn Fn(Option<&Config>) + Send>,
    /// New settings for everything that is not in this crate.
    pub settings: Box<dyn Fn(&Config) + Send>,
    pub quit: Box<dyn Fn() + Send>,
}

pub fn handle() -> (Handle, Receiver<Act>) {
    let (send, receive) = channel();
    (Handle(send), receive)
}

struct Highlight {
    from: i64,
    until: i64,
    text: String,
}

pub struct Control {
    c: Config,
    pending: Option<(Video, Audio)>,
    outside: Outside,
    handle: Handle,
    store: Store,
    group: screens::Group,
    live: Arc<Live>,
    session: Option<Session>,
    replay: bool,
    recording: bool,
    paused: bool,
    asleep: bool,
    unavailable: &'static str,
    display: resources::Display,
    free: resources::FreeSpace,
    game: Option<Game>,
    /// The name of the last game and when it ended, because people save a clip after they left.
    left: Option<(String, i64)>,
    ring: Option<Settings>,
    forget_at: i64,
    failures: u32,
    next_try: i64,
    problem: String,
    easier: u32,
    slow_told: bool,
    /// Games whose picture stands still with the usual way of filming.
    shy: HashSet<String>,
    still: (u64, i64),
    highlight: Option<Highlight>,
    shown: Option<(Light, Tray)>,
    busy_keys: Vec<Action>,
    integrations: Vec<(String, String)>,
    clips: u32,
    checkpoint: Option<(i64, Option<String>)>,
    recoverable: f64,
    alert_until: i64,
    usage: (i64, i64, f32),
    reactions: u32,
    last_region: Option<Selection>,
    shot_timer: Option<(i64, ShotMode)>,
    shot_workers: Arc<()>,
}

impl Control {
    pub fn new(c: Config, handle: Handle, outside: Outside) -> Self {
        let inner = handle.clone();
        let store = Store::start(move |e| inner.tell(Act::Store(e)));
        let replay = c.replay.run != Run::Manual;
        let live = Arc::new(Live::default());
        let buffer = buffer_folder(&c);
        // Legacy chunks can be very large. Recovery must not block startup,
        // the first hotkey, or capture of the next game.
        let recovery = handle.clone();
        let _ = std::thread::Builder::new().name("recovery scan".into()).spawn(move || {
            let seconds = replay_core::ring::leftovers_seconds(&buffer);
            if seconds > 0. {
                recovery.tell(Act::Recoverable(buffer, seconds));
            }
        });
        Control {
            c,
            pending: None,
            outside,
            handle,
            store,
            group: Default::default(),
            live,
            session: None,
            replay,
            recording: false,
            paused: false,
            asleep: false,
            unavailable: "",
            display: resources::Display::default(),
            free: resources::FreeSpace::default(),
            game: None,
            left: None,
            ring: None,
            forget_at: i64::MAX,
            failures: 0,
            next_try: 0,
            problem: String::new(),
            easier: 0,
            slow_told: false,
            shy: HashSet::new(),
            still: (0, 0),
            highlight: None,
            shown: None,
            busy_keys: Vec::new(),
            integrations: Vec::new(),
            clips: 0,
            checkpoint: None,
            recoverable: 0.,
            alert_until: 0,
            usage: (0, 0, 0.0),
            reactions: 0,
            last_region: None,
            shot_timer: None,
            shot_workers: Arc::new(()),
        }
    }

    pub fn suspended(mut self, blocked: bool) -> Self {
        self.asleep = blocked;
        self
    }

    pub fn run(mut self, acts: Receiver<Act>) {
        let _com = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        self.look();
        self.update();
        let mut ticked = now();
        loop {
            // While nothing is filmed there is hardly a reason to wake up.
            let rest = if self.highlight.is_some() || now() < self.alert_until {
                500
            } else if self.session.is_some() {
                1000
            } else {
                4000
            };
            let deadline = self.shot_timer.map(|(at, _)| at).into_iter().chain(self.highlight.as_ref().map(|h| h.until)).min();
            let rest = deadline.map_or(rest, |at| rest.min(((at - now()).max(0) as u64).div_ceil(10_000)));
            match acts.recv_timeout(Duration::from_millis(rest)) {
                Ok(Act::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(a) => self.act(a),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if let Some((at, mode)) = self.shot_timer
                && now() >= at
            {
                self.shot_timer = None;
                // Never fire a stale timer after a suspended or locked session.
                if !self.asleep
                    && now() - at < SECOND * 2
                    && let Err(why) = self.shot(mode)
                {
                    self.trouble(&why, "");
                }
            }
            if self.highlight.as_ref().is_some_and(|h| now() >= h.until) {
                self.finish_highlight();
            }
            if now() - ticked >= SECOND * 4 / 10 {
                ticked = now();
                self.look();
                self.update();
            }
        }
        self.stop();
    }

    fn stop(&mut self) {
        self.session = None;
        self.finish_highlight();
        if self.recording {
            self.group.set_recording(false);
            self.store(Msg::StopRecord);
        }
        self.group.stop();
        self.store.stop();
        (self.outside.quit)();
    }

    fn store(&self, m: Msg) {
        self.group.send(&self.store, m);
    }

    fn act(&mut self, a: Act) {
        match a {
            Act::Ask(c, reply) => {
                let quit = c == Command::Quit;
                let _ = reply.send(self.command(c));
                if quit {
                    self.handle.tell(Act::Quit);
                }
            }
            Act::Tray(previous, c) => {
                if !self.tray(String::new()).accepts(&previous, &c) {
                    self.notice(Mark::Info, tr("Состояние изменилось", "State has changed"), tr("Откройте меню ещё раз", "Open the menu again"), None);
                } else if let Answer::Failed { why } = self.command(c) {
                    self.trouble(&why, "");
                }
            }
            Act::Key(k) => {
                let c = match k {
                    Action::Save => Command::Save { seconds: None, title: None },
                    Action::SaveShort => Command::Save { seconds: Some(self.c.replay.quick_seconds()), title: None },
                    Action::Record => Command::Record,
                    Action::Pause => Command::Pause,
                    Action::Replay => Command::Replay,
                    Action::Marker => Command::Marker { text: None },
                    Action::Shot => Command::Shot { region: false },
                    Action::ShotRegion => Command::Shot { region: true },
                    Action::ShotWindow => Command::Capture { mode: ShotMode::Window, delay_ms: 0 },
                    Action::ShotAll => Command::Capture { mode: ShotMode::All, delay_ms: 0 },
                    Action::ShotRepeat => Command::Capture { mode: ShotMode::Again, delay_ms: 0 },
                    Action::ShotMarkup => Command::Capture { mode: ShotMode::Markup, delay_ms: 0 },
                    Action::ShotPin => Command::Capture { mode: ShotMode::Pin, delay_ms: 0 },
                    Action::ShotText => Command::Capture { mode: ShotMode::Text, delay_ms: 0 },
                    Action::ShotRuler => Command::Capture { mode: ShotMode::Ruler, delay_ms: 0 },
                    Action::ShotColour => Command::Capture { mode: ShotMode::Colour, delay_ms: 0 },
                    Action::ShotGif => Command::Capture { mode: ShotMode::Gif, delay_ms: 0 },
                    Action::ShotScroll => Command::Capture { mode: ShotMode::Scroll, delay_ms: 0 },
                    Action::ShotTimer => {
                        if self.shot_timer.is_some() {
                            Command::CancelCapture
                        } else {
                            Command::Capture { mode: ShotMode::Default, delay_ms: 3000 }
                        }
                    }
                    Action::Mic => Command::Mic,
                    Action::Share => Command::Share { path: None },
                    Action::Mini => {
                        (self.outside.open)(&["--mini".into()]);
                        return;
                    }
                    Action::Open => {
                        (self.outside.open)(&[]);
                        return;
                    }
                };
                if let Answer::Failed { why } = self.command(c) {
                    self.trouble(&why, "");
                }
            }
            Act::Store(e) => self.event(e),
            Act::Recoverable(folder, seconds) => {
                if folder == buffer_folder(&self.c) {
                    self.recoverable = seconds;
                }
            }
            Act::Moment(m) => self.moment(m),
            Act::Front => {
                // A game often shows a small window first and covers the screen later.
                self.alert_until = now() + 6 * SECOND;
                self.look();
                self.update();
            }
            Act::Screens => {
                self.display.invalidate();
                self.group.invalidate();
                self.last_region = None;
                self.shot_timer = None;
                self.alert_until = now() + 6 * SECOND;
                self.update();
            }
            Act::Sleep(on) => {
                self.display.invalidate();
                self.group.invalidate();
                self.shot_timer = None;
                if on {
                    self.last_region = None;
                }
                self.asleep = on;
                self.next_try = if on { 0 } else { now() + SECOND / 5 };
                self.alert_until = now() + 3 * SECOND;
                self.update();
            }
            Act::BusyKeys(k) => self.busy_keys = k,
            Act::Integrations(i) => self.integrations = i,
            Act::Quit => {}
        }
    }

    /// Looks for a game that began or ended.
    fn look(&mut self) {
        if self.asleep {
            return;
        }
        if let Some(g) = &self.game
            && !g.is_running()
        {
            log!("{} ended.", g.name);
            self.left = Some((g.name.clone(), now()));
            self.game = None;
            self.live.game.store(0, Relaxed);
        }
        if self.game.as_ref().is_some_and(|g| g.is_in_front()) {
            return;
        }
        if let Some(g) = game::in_front()
            && self.game.as_ref().is_none_or(|old| old.window != g.window)
        {
            if self.game.as_ref().is_none_or(|old| old.process != g.process) {
                log!("Game: {} ({}.exe)", g.name, g.program);
            }
            self.live.game.store(g.process, Relaxed);
            self.still = (0, now());
            self.game = Some(g);
            self.left = None;
        }
    }

    /// Explicit windows and areas are fail-closed. Neither device changes
    /// nor a stale HWND may silently select the whole desktop.
    fn fixed_source(&mut self, allow_minimized: bool) -> Result<Option<Wanted>, &'static str> {
        let _pixels = gpu::physical_pixels();
        match &self.c.video.target {
            Target::Auto => Ok(None),
            Target::Game => self
                .game
                .as_ref()
                .map(|g| Some(Wanted::Window(g.window)))
                .ok_or_else(|| tr("Игра не найдена. Выбран режим «Только игра».", "No game found in Game only mode.")),
            Target::Screens(ids) => self.group.resolve(ids, &self.handle),
            Target::Screen(id) => self.display.get(id).map(Some).ok_or_else(disconnected),
            Target::Region { screen, crop } => {
                let m = self.display.get(screen).ok_or_else(disconnected)?.monitor();
                let (r, _, _) = gpu::info(m).ok_or_else(disconnected)?;
                if !crop.valid_for(((r.right - r.left) as u32, (r.bottom - r.top) as u32)) {
                    return Err(tr("Размер экрана изменился. Выберите область заново.", "Display size changed. Select the area again."));
                }
                Ok(Some(Wanted::Region(m, *crop)))
            }
            Target::Window(id) => {
                let window = crate::capture::window::resolve(*id).ok_or_else(|| tr("Выбранное окно закрыто", "Selected window closed"))?;
                if !allow_minimized && !crate::capture::window::selectable(window) {
                    return Err(tr("Разверните выбранное окно", "Restore the selected window"));
                }
                Ok(Some(Wanted::Window(window)))
            }
        }
    }

    /// What should be filmed right now, if anything.
    fn wanted(&mut self) -> Option<Wanted> {
        self.unavailable = "";
        let on = self.recording || (self.replay && (self.c.replay.run != Run::InGame || self.game.is_some()));
        if self.asleep || !on {
            return None;
        }
        match self.fixed_source(self.session.is_some()) {
            Ok(Some(t)) => Some(t),
            Err(why) => {
                if self.c.video.target != Target::Game {
                    self.unavailable = why;
                }
                None
            }
            Ok(None) => {
                let current = self.session.as_ref().map(|s| s.wanted.monitor()).filter(|m| gpu::info(*m).is_some());
                let game = self.game.as_ref().filter(|g| g.is_in_front()).map(|g| Wanted::Window(g.window).monitor());
                Some(Wanted::Screen(game.or(current).unwrap_or_else(gpu::main_monitor)))
            }
        }
    }

    /// Brings everything into the state it should have.
    fn update(&mut self) {
        let t = now();
        self.check_session(t);
        let wanted = self.wanted();
        self.plan_ring();
        if let Some(s) = &self.session
            && (Some(s.wanted) != wanted || self.group.changed(s))
        {
            self.end_session();
        }
        // A closed window will never refer to a new instance. Finalize
        // the existing file instead of continuing to report a running take.
        if self.recording
            && !self.asleep
            && wanted.is_none()
            && matches!(self.c.video.target, Target::Window(_) | Target::Region { .. } | Target::Screens(_) | Target::Screen(_))
        {
            self.recording = false;
            self.paused = false;
            self.group.set_recording(false);
            self.store(Msg::StopRecord);
            self.notice(Mark::Stopped, tr("Источник недоступен", "Source unavailable"), self.unavailable, None);
            self.apply_pending();
        }
        if let Some(w) = wanted
            && self.session.is_none()
            && t >= self.next_try
        {
            self.begin(w);
        }
        self.group.sync(self.session.as_ref(), self.replay);
        if self.session.is_none() && self.forget_at == i64::MAX && self.ring.is_some() {
            // Ten minutes are enough to remember that something was worth keeping.
            self.forget_at = t + 600 * SECOND;
        }
        if t > self.forget_at {
            self.forget_at = i64::MAX - 1;
            self.ring = None;
            self.plan_ring();
        }
        if self.highlight.as_ref().is_some_and(|h| t >= h.until) {
            self.finish_highlight();
        }
        let reactions = self.live.reactions.load(Relaxed);
        if reactions != std::mem::replace(&mut self.reactions, reactions) && self.c.integrations.reactions {
            self.moment(Moment { text: tr("Реакция", "Reaction").into(), began: 0.0, before: 0, after: 0, save: false });
        }
        self.show_light();
    }

    fn plan_ring(&mut self) {
        if !self.replay {
            self.finish_highlight();
        }
        let wanted = self.replay.then(|| {
            let mut settings = store::plan(&self.c, self.bits());
            let count = self.group.count() as u64;
            // The quota is for all displays combined.
            if settings.max_bytes > 0 {
                settings.max_bytes = (settings.max_bytes / count).max(1);
            }
            settings
        });
        let key = |s: &Option<Settings>| s.as_ref().map(|s| (s.keep_secs, s.place.clone(), s.max_bytes));
        // With Auto the place depends on the bit rate, which is only known once something is filmed.
        if std::mem::take(&mut self.group.refresh) || key(&self.ring) != key(&wanted) {
            self.ring = wanted.as_ref().map(|s| Settings { keep_secs: s.keep_secs, place: s.place.clone(), max_bytes: s.max_bytes });
            self.store(Msg::Ring(wanted));
        }
    }

    fn bits(&self) -> i64 {
        let video = match &self.session {
            Some(s) => s.displays().map(|(_, about, _)| about.bits).sum(),
            None => match &self.c.video.target {
                Target::Region { crop, .. } if crop.valid_for(crop.display) => crate::session::preview(&self.c, (crop.area.2, crop.area.3)).1,
                Target::Window(id) => crate::capture::window::size(*id).map_or(30_000_000, |size| crate::session::preview(&self.c, size).1),
                _ => match gpu::info(gpu::main_monitor()) {
                    Some((r, _, _)) => crate::session::preview(&self.c, ((r.right - r.left) as u32, (r.bottom - r.top) as u32)).1,
                    None => 30_000_000,
                },
            },
        };
        let count = self.group.count() as i64;
        let video = if self.session.is_some() { video } else { video * count };
        video + count * sound::titles(&self.c.audio).len() as i64 * self.c.audio.kbps as i64 * 1000
    }

    fn check_session(&mut self, t: i64) {
        let Some(s) = &self.session else { return };
        // A manual take must stay in one file. Its sampler has already
        // slowed down in-place. A more invasive size change may wait.
        let saturated = s.displays().any(|(_, _, st)| st.saturated.load(Relaxed));
        match s.ended().or_else(|| (saturated && !self.recording && self.easier < 5).then_some(End::Slow)) {
            None => {
                let actual = s.displays().map(|(_, _, st)| st.sampling.load(Relaxed)).min().unwrap_or(s.about.fps);
                if actual < s.about.fps && !self.slow_told {
                    self.slow_told = true;
                    let text = if i18n::is_russian() {
                        format!("Захват снижен до {actual} кадр/с. Настройки сохранены без изменений.")
                    } else {
                        format!("Capturing at {actual} FPS. Your saved settings are unchanged.")
                    };
                    self.notice(Mark::Info, tr("Кодировщик перегружен", "Encoder overloaded"), &text, None);
                }
                if s.stats.fresh.load(Relaxed) > 300 && self.failures > 0 {
                    self.failures = 0;
                }
                // Some full screen games are invisible to one way of filming. Then the picture stands still.
                let fresh = s.stats.fresh.load(Relaxed);
                if fresh != self.still.0 {
                    self.still = (fresh, t);
                }
                if t - self.still.1 > 3 * SECOND
                    && s.other.is_empty()
                    && s.stats.source().0 == "WGC"
                    && self.c.video.method == Method::Auto
                    && let Some(g) = self.game.as_ref().filter(|g| g.is_in_front())
                    && matches!(s.wanted, Wanted::Screen(_))
                    && self.shy.insert(g.program.clone())
                {
                    log!("The picture of {} stands still. Trying duplication.", g.name);
                    self.end_session();
                }
            }
            Some(End::Changed) => {
                self.end_session();
                self.next_try = t + SECOND / 5;
            }
            Some(End::Slow) => {
                self.end_session();
                self.easier += 1;
                if !self.slow_told {
                    self.slow_told = true;
                    let text = tr("Запись облегчена, чтобы не мешать игре", "Recording was made lighter for the sake of the game");
                    self.notice(Mark::Info, tr("Кодировщик не успевает", "The encoder can't keep up"), text, None);
                }
            }
            Some(End::Failed(why)) => {
                self.end_session();
                self.failed(why);
            }
        }
    }

    fn failed(&mut self, why: String) {
        log!("Recording failed: {why}");
        self.failures += 1;
        self.next_try = now() + SECOND * (1 << self.failures.min(6)) as i64;
        if self.failures == 3 {
            self.trouble(tr("Запись не работает", "Recording does not work"), &why);
        }
        self.problem = why;
    }

    fn begin(&mut self, w: Wanted) {
        let mut c = self.c.clone();
        ease(&mut c, self.easier);
        let program = self.game.as_ref().map(|g| g.program.clone()).unwrap_or_default();
        if c.video.method == Method::Auto && self.shy.contains(&program) {
            c.video.method = Method::Duplication;
        }
        let game = self.game.as_ref().map(|g| g.name.clone()).unwrap_or_default();
        match Session::start_many(&c, self.group.outputs(w, &self.store, self.replay), &game, self.easier, self.live.clone()) {
            Ok(s) => {
                self.problem.clear();
                if s.displays().any(|(_, a, _)| a.note == Some(Note::Software)) && self.failures == 0 && !self.slow_told {
                    self.slow_told = true;
                    let text = tr("Видеокарта не кодирует видео, работает процессор", "The graphics card can't encode, so the CPU does");
                    self.notice(Mark::Info, tr("Запись без видеокарты", "Recording without the graphics card"), text, None);
                }
                self.session = Some(s);
                self.forget_at = i64::MAX;
                self.still = (0, now());
                crate::full_speed(true);
                self.plan_ring();
            }
            Err(e) => self.failed(e),
        }
    }

    fn end_session(&mut self) {
        if let Some(mut s) = self.session.take() {
            s.stop();
            self.finish_highlight();
            self.live.clear_meters();
            if self.easier == 0 {
                self.slow_told = false;
            }
            crate::full_speed(false);
        }
    }

    fn title(&self) -> String {
        match self.c.video.target {
            Target::Region { .. } => return tr("Область", "Region").into(),
            Target::Window(_) => return tr("Окно", "Window").into(),
            _ => {}
        }
        if let Some(g) = &self.game {
            return g.name.clone();
        }
        match &self.left {
            Some((name, t)) if now() - t < 300 * SECOND => name.clone(),
            _ => tr("Рабочий стол", "Desktop").into(),
        }
    }

    fn save_request(&self, seconds: Option<f64>, title: String, ticket: Option<i64>) -> Save {
        let mut output = self.c.output.clone();
        // The folder is that of the game, whatever this one clip is called.
        if std::mem::take(&mut output.by_game) {
            output.folder = output.folder.join(files::clean(&self.title()));
        }
        Save { ticket, seconds: Some(seconds.unwrap_or(self.c.replay.seconds as f64)), at: now(), title, output, audio: self.c.audio.clone() }
    }
    fn save(&mut self, seconds: Option<f64>, title: String, ticket: Option<i64>) {
        if let Some(t) = ticket {
            self.group.checkpoint(t);
        }
        self.store(Msg::Save(self.save_request(seconds, title, ticket)));
    }
    fn record_request(&self) -> Record {
        Record {
            ticket: 0,
            title: self.title(),
            output: self.c.output.clone(),
            audio: self.c.audio.clone(),
            lead_in: if self.replay { self.c.replay.lead_in as f64 } else { 0. },
        }
    }

    fn command(&mut self, c: Command) -> Answer {
        let failed = |why: &str| Answer::Failed { why: why.into() };
        match c {
            Command::Status => return Answer::Status(Box::new(self.status())),
            // The pipe server calls Handle::ask, which resolves this query
            // without entering the stream controller.
            Command::Devices => return Answer::Devices(diag::devices(self.c.video.target.screen(), false)),
            Command::Save { seconds, title } => {
                if self.ring.is_none() {
                    return failed(tr("Повтор выключен", "Replay is off"));
                }
                if self.session.is_none() && self.store.stats.held_ms.load(Relaxed) == 0 {
                    return failed(tr("Сохранять пока нечего", "There is nothing to save yet"));
                }
                self.tone(Tone::Save);
                let title = title.map_or_else(|| self.title(), |t| format!("{} - {t}", self.title()));
                self.save(seconds.map(f64::from), title, None);
            }
            Command::KeepBeforeSwitch { ticket } => {
                self.checkpoint = None;
                if self.ring.is_none() || self.store.stats.held_ms.load(Relaxed) == 0 {
                    self.checkpoint = Some((ticket, Some(tr("Сохранять пока нечего", "There is nothing to save yet").into())));
                } else {
                    self.save(Some(self.c.buffer_seconds() as f64), self.title(), Some(ticket));
                }
            }
            Command::Display { id, action } => return self.display_action(id, action),
            Command::Record => {
                if self.recording {
                    self.recording = false;
                    self.paused = false;
                    if !self.replay || self.pending.is_some() {
                        // Lets the encoder finish its last pictures.
                        self.end_session();
                    }
                    self.group.set_recording(false);
                    self.store(Msg::StopRecord);
                    self.apply_pending();
                    self.tone(Tone::Stop);
                } else {
                    if self.asleep {
                        return failed(tr("Экран недоступен", "Screen is unavailable"));
                    }
                    if let Err(why) = self.fixed_source(false) {
                        return failed(why);
                    }
                    self.recording = true;
                    self.next_try = 0;
                    self.group.set_recording(true);
                    let request = self.record_request();
                    let lead_in = request.lead_in;
                    self.store(Msg::Record(request));
                    if lead_in <= 0.
                        && let Some(session) = &self.session
                    {
                        session.keyframe();
                    }
                    self.update();
                    if self.session.is_none() {
                        self.recording = false;
                        self.group.set_recording(false);
                        self.store(Msg::StopRecord);
                        return Answer::Failed {
                            why: if self.problem.is_empty() {
                                tr("Запись не началась", "Recording did not start").into()
                            } else {
                                self.problem.clone()
                            },
                        };
                    }
                    self.tone(Tone::Start);
                    self.notice(Mark::Recording, tr("Запись идёт", "Recording"), &self.key_hint(Action::Record, tr("остановить", "stop")), None);
                }
            }
            Command::Pause => {
                if !self.recording {
                    return failed(tr("Запись не идёт", "Nothing is being recorded"));
                }
                self.paused = !self.paused;
                self.group.pause(self.paused);
                self.store(Msg::Pause(self.paused));
                self.group.sync(self.session.as_ref(), self.replay);
                if !self.paused
                    && let Some(session) = &self.session
                {
                    session.keyframe();
                }
                self.tone(if self.paused { Tone::Stop } else { Tone::Start });
                let (mark, text) = if self.paused {
                    (Mark::Stopped, tr("Запись на паузе", "Recording paused"))
                } else {
                    (Mark::Recording, tr("Запись продолжается", "Recording goes on"))
                };
                self.notice(mark, text, "", None);
            }
            Command::Replay => {
                if !self.replay
                    && let Err(why) = self.attach_group()
                {
                    return Answer::Failed { why };
                }
                self.replay = !self.replay;
                self.next_try = 0;
                self.failures = 0;
                self.update();
                self.tone(if self.replay { Tone::Start } else { Tone::Stop });
                let text = if self.replay { self.key_hint(Action::Save, tr("сохранить", "save")) } else { String::new() };
                let (mark, title) = if self.replay {
                    (Mark::Saved, tr("Повтор включён", "Replay is on"))
                } else {
                    (Mark::Stopped, tr("Повтор выключен", "Replay is off"))
                };
                self.notice(mark, title, &text, None);
            }
            Command::Marker { text } => {
                if self.session.is_none() {
                    return failed(tr("Сейчас ничего не пишется", "Nothing is being recorded"));
                }
                self.store(Msg::Marker(text.unwrap_or_else(|| tr("Метка", "Marker").into())));
                self.tone(Tone::Mark);
                self.notice(Mark::Info, tr("Метка поставлена", "Marker set"), "", None);
            }
            Command::Shot { region } => {
                if let Err(why) = self.shot(if region { ShotMode::Area } else { ShotMode::Default }) {
                    return failed(&why);
                }
            }
            Command::Capture { mode, delay_ms } => {
                if self.asleep {
                    return failed(tr("Экран недоступен", "Screen is unavailable"));
                }
                if mode == ShotMode::Again && self.last_region.is_none() {
                    return failed(tr("Сначала выделите область", "Select a region first"));
                }
                if delay_ms == 0 {
                    if let Err(why) = self.shot(mode) {
                        return failed(&why);
                    }
                } else {
                    self.shot_timer = Some((now() + i64::from(delay_ms.min(30_000)) * 10_000, mode));
                }
            }
            Command::CancelCapture => self.shot_timer = None,
            Command::Remember { selection } => {
                if !selection.valid() {
                    return failed(tr("Неверная область", "Invalid region"));
                }
                self.last_region = Some(selection);
            }
            Command::Mic => {
                let mic = self.mic_available();
                if !mic {
                    return failed(tr(
                        "Микрофон не записывается. Его можно включить в настройках звука",
                        "The microphone is not recorded. The sound settings can turn it on",
                    ));
                }
                let muted = !self.live.mic_muted.load(Relaxed);
                self.live.mic_muted.store(muted, Relaxed);
                self.tone(if muted { Tone::Stop } else { Tone::Start });
                let text =
                    if muted { tr("Микрофон выключен", "Microphone off") } else { tr("Микрофон включён", "Microphone on") };
                self.notice(if muted { Mark::Stopped } else { Mark::Info }, text, "", None);
            }
            Command::Share { path } => {
                let Some(path) = path.or_else(|| newest_clip(&self.c)) else {
                    return failed(tr("Клипов ещё нет", "There are no clips yet"));
                };
                (self.outside.open)(&["--share".into(), path.to_string_lossy().into_owned()]);
            }
            Command::Reload => self.reload(),
            Command::Keys { on } => (self.outside.keys)(on.then_some(&self.c)),
            Command::Recover { keep } => {
                self.recoverable = 0.0;
                let folder = buffer_folder(&self.c);
                if keep {
                    self.store(Msg::Recover(folder, self.c.output.clone(), self.c.audio.clone()));
                } else {
                    replay_core::ring::discard_leftovers(&folder);
                }
            }
            Command::Taken { path, copied } => {
                self.tone(Tone::Shot);
                self.event(Event::Shot { path, copied });
            }
            Command::Tell { title, text, bad: true } => self.trouble(&title, &text),
            Command::Tell { title, text, bad: false } => {
                self.tone(Tone::Save);
                self.notice(Mark::Saved, &title, &text, None);
            }
            Command::Quit => {}
        }
        self.show_light();
        Answer::Done
    }

    fn mic_available(&self) -> bool {
        self.c.audio.tracks.iter().any(|t| {
            t.on && t.source == Source::Mic
                && self.pending.as_ref().is_none_or(|(_, a)| a.tracks.iter().any(|n| n.on && n.source == Source::Mic && n.device == t.device))
        })
    }

    fn reset_encoder(&mut self) {
        self.easier = 0;
        self.slow_told = false;
        self.shy.clear();
        self.failures = 0;
        self.next_try = 0;
        self.end_session();
    }

    fn retarget(&mut self) {
        self.highlight = None;
        self.last_region = None;
        self.shot_timer = None;
        self.unavailable = "";
        self.ring = None;
        self.display.invalidate();
        self.group.invalidate();
        self.problem.clear();
        self.store(Msg::SourceChanged);
        self.group = Default::default();
    }

    fn apply_pending(&mut self) {
        if let Some((v, a)) = self.pending.take() {
            self.reset_encoder();
            if self.c.video.target != v.target {
                self.retarget();
            }
            self.c.video = v;
            self.c.audio = a;
            (self.outside.settings)(&self.c);
            self.update();
        }
    }

    fn reload(&mut self) {
        let mut new = Config::load();
        self.live.adjust(&new.audio);
        self.live.guide_off.store(!new.video.guide, Relaxed);
        let restart = new.video != self.c.video || !sound::same_layout(&new.audio, &self.c.audio);
        self.pending = if restart && self.recording {
            // Keep the current file intact. Muting, disabling a device and
            // turning off cursor metadata still take effect immediately.
            let video = std::mem::replace(&mut new.video, self.c.video.clone());
            let audio = std::mem::replace(&mut new.audio, self.c.audio.clone());
            Some((video, audio))
        } else {
            None
        };
        let old = std::mem::replace(&mut self.c, new);
        i18n::set(self.c.lang);
        if old.replay.run != self.c.replay.run {
            let enabled = self.c.replay.run != Run::Manual;
            if enabled
                && !self.replay
                && self.recording
                && let Err(why) = self.attach_group()
            {
                self.trouble(tr("Повтор не включён", "Could not enable replay"), &why);
            } else {
                self.replay = enabled;
            }
        }
        if restart && self.pending.is_none() {
            self.reset_encoder();
            if self.c.video.target != old.video.target {
                self.retarget();
            }
        }
        if old.keys != self.c.keys {
            (self.outside.keys)(Some(&self.c));
        }
        (self.outside.settings)(&self.c);
        self.update();
    }

    fn shot(&mut self, mode: ShotMode) -> Result<(), String> {
        if self.asleep {
            return Err(tr("Экран недоступен", "Screen is unavailable").into());
        }
        if Arc::strong_count(&self.shot_workers) >= 3 {
            return Err(tr("Предыдущий снимок ещё обрабатывается", "Previous screenshot is still processing").into());
        }
        let target = if mode == ShotMode::Default { self.fixed_source(false).map_err(str::to_owned)? } else { None };
        let (c, title, frame, handle) = (self.c.clone(), self.title(), self.outside.frame, self.handle.clone());
        let previous = self.last_region;
        let active = self.session.as_ref().and_then(|session| {
            let busy: Vec<_> = session.displays().filter(|(_, _, stats)| !stats.idle() && stats.source().0 == "DXGI").map(|(w, _, _)| w).collect();
            self.outside.capture_exe.clone().map(|exe| (busy, exe))
        });
        let guard = self.shot_workers.clone();
        std::thread::Builder::new()
            .name("shot".into())
            .spawn(move || {
                let _limit = guard;
                crate::keep_com();
                let fail = |why: String| handle.tell(Act::Store(Event::Failed { what: tr("Скриншот не получился", "No screenshot"), why }));
                let (mut s, origin) = match shot::capture_on(mode, target, previous, c.shots.cursor, active.as_ref().map(|(w, p)| (w.as_slice(), p.as_path())))
                {
                    Ok(answer) => answer,
                    Err(why) => return fail(why),
                };
                let window = match mode {
                    ShotMode::Area => Some("--region"),
                    ShotMode::Markup => Some("--region-edit"),
                    ShotMode::Pin => Some("--region-pin"),
                    ShotMode::Text => Some("--region-text"),
                    ShotMode::Gif => Some("--region-gif"),
                    ShotMode::Scroll => Some("--region-scroll"),
                    ShotMode::Ruler => Some("--ruler"),
                    ShotMode::Colour => Some("--colour"),
                    _ if c.shots.annotate => Some("--markup"),
                    _ => None,
                };
                if let Some(window) = window {
                    if let Err(e) = frame(window, &title, &s, origin) {
                        fail(e.to_string());
                    }
                    return;
                }
                match shot::keep(&mut s, &c, &title) {
                    Ok(path) => {
                        notice::play(Tone::Shot, c.notices.sound);
                        handle.tell(Act::Store(Event::Shot { path, copied: c.shots.clipboard }));
                    }
                    Err(e) => fail(e.to_string()),
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Checkpoint(ticket, why) => {
                if let Some(done) = self.group.complete(ticket, why) {
                    self.checkpoint = Some(done)
                }
            }
            Event::Recoverable(seconds) => self.recoverable += seconds,
            Event::Saved { path, seconds, bytes } => {
                self.clips += 1;
                log!("Saved {} ({seconds:.1} s, {bytes} bytes)", path.display());
                let text = format!("{} · {}", i18n::duration(seconds.round() as u64), name_of(&path));
                self.notice(Mark::Saved, tr("Повтор сохранён", "Replay saved"), &text, Some(path));
            }
            Event::Recorded { path, seconds, bytes } => {
                self.clips += 1;
                log!("Recorded {} ({seconds:.1} s, {bytes} bytes)", path.display());
                let text = format!("{} · {}", i18n::duration(seconds.round() as u64), i18n::bytes(bytes));
                self.notice(Mark::Stopped, tr("Запись сохранена", "Recording saved"), &text, Some(path));
            }
            Event::Shot { path, copied } => {
                self.clips += 1;
                let text = match (copied, &path) {
                    (true, Some(_)) => tr("В буфере обмена и в папке", "In the clipboard and in the folder"),
                    (true, None) => tr("В буфере обмена", "In the clipboard"),
                    _ => tr("В папке с клипами", "In the folder with the clips"),
                };
                self.notice(Mark::Shot, tr("Скриншот", "Screenshot"), text, path);
            }
            Event::WriteFailed { ticket, mut why } => {
                if self.recording
                    && let Some((recording, paused, n)) = self.group.retire(&self.store, ticket)
                {
                    if self.group.count() > 1 {
                        why = crate::session::display_title(n, &why);
                    }
                    self.recording = recording;
                    self.paused = paused;
                    self.group.sync(self.session.as_ref(), self.replay);
                    if !recording {
                        if !self.replay {
                            self.end_session();
                        }
                        self.apply_pending();
                    }
                }
                self.trouble(tr("Не удалось записать файл", "Could not write the recording"), &why);
            }
            Event::Failed { what, why } => self.trouble(what, &why),
            Event::Memory(why) => self.trouble(tr("Повтор теперь в памяти, не дольше 2 минут", "Replay is in memory now, 2 minutes at most"), &why),
        }
        self.show_light();
    }

    fn finish_highlight(&mut self) {
        if let Some(h) = self.highlight.take() {
            let seconds = (now() - h.from) as f64 / SECOND as f64;
            self.save(Some(seconds), h.text, None);
        }
    }

    fn moment(&mut self, m: Moment) {
        if self.session.is_none() {
            return;
        }
        self.store(Msg::Marker(m.text.clone()));
        if !m.save || self.ring.is_none() {
            return;
        }
        let t = now();
        let from = t - ((m.began + m.before as f64) * SECOND as f64) as i64;
        let until = t + m.after as i64 * SECOND;
        let text = format!("{} - {}", self.title(), m.text);
        if self.highlight.as_ref().is_some_and(|h| t > h.until) {
            self.finish_highlight();
        }
        match &mut self.highlight {
            // A better moment follows at once: both go into one clip, and the last one gives the name.
            Some(h) => {
                h.from = h.from.min(from);
                h.until = h.until.max(until);
                h.text = text;
            }
            None => self.highlight = Some(Highlight { from, until, text }),
        }
    }

    fn key_hint(&self, a: Action, what: &str) -> String {
        match self.c.keys.get(&a) {
            Some(Some(k)) => format!("{} — {what}", replay_core::config::key_name(*k)),
            _ => String::new(),
        }
    }

    fn tone(&self, t: Tone) {
        notice::play(t, self.c.notices.sound);
    }

    fn notice(&self, mark: Mark, title: &str, text: &str, path: Option<PathBuf>) {
        if !self.c.notices.show {
            return;
        }
        // Everything after the program's name may be used by `open`, which has no state of its own.
        *OPEN.lock().unwrap() = Some(self.outside.open);
        notice::show(Notice { mark, title: title.into(), text: text.into(), corner: self.c.notices.corner, path }, |path| {
            if let Some(open) = *OPEN.lock().unwrap() {
                open(&["--clip".into(), path.to_string_lossy().into_owned()]);
            }
        });
    }

    fn trouble(&self, what: &str, why: &str) {
        log!("{what}: {why}");
        self.tone(Tone::Trouble);
        self.notice(Mark::Trouble, what, why, None);
    }

    fn tray(&self, text: String) -> Tray {
        let mut view = Tray {
            text,
            recording: self.recording,
            paused: self.paused,
            replay: self.replay,
            blocked: self.asleep,
            ready: self.ring.is_some() && self.store.stats.held_ms.load(Relaxed) > 300,
            target: self.c.video.target.clone(),
            seconds: self.c.replay.seconds,
            ..Default::default()
        };
        if let Target::Screens(ids) = &view.target {
            let mut st = Status::default();
            self.display_status(&mut st);
            view.displays = ids
                .iter()
                .map(|id| {
                    st.displays.iter().find(|d| &d.id == id).map_or_else(Default::default, |d| TrayDisplay {
                        recording: d.recording,
                        paused: d.paused,
                        ready: self.ring.is_some() && d.held_secs > 0.3,
                        size: (d.width, d.height),
                    })
                })
                .collect();
            view.ready &= view.displays.iter().all(|d| d.ready);
        }
        view
    }

    fn show_light(&mut self) {
        let (light, text) = if !self.unavailable.is_empty() {
            (Light::Waiting, self.unavailable)
        } else if self.asleep {
            (Light::Waiting, tr("захват приостановлен", "capture suspended"))
        } else if self.recording {
            (Light::Recording, if self.paused { tr("запись на паузе", "recording paused") } else { tr("идёт запись", "recording") })
        } else if self.failures >= 3 {
            (Light::Trouble, tr("запись не работает", "recording does not work"))
        } else if !self.replay {
            (Light::Off, tr("повтор выключен", "replay is off"))
        } else if self.session.is_none() {
            (Light::Waiting, tr("жду игру", "waiting for a game"))
        } else {
            (Light::Replay, tr("повтор включён", "replay is on"))
        };
        let new = (light, self.tray(format!("RePlay — {text}")));
        if self.shown.as_ref() != Some(&new) {
            (self.outside.light)(new.0, &new.1);
            self.shown = Some(new);
        }
    }

    fn status(&mut self) -> Status {
        let st = &self.store.stats;
        let mut s = Status {
            replay: self.replay,
            waiting: self.replay && self.session.is_none(),
            unavailable: self.unavailable.to_owned(),
            recording: self.recording,
            pending_settings: self.pending.is_some(),
            paused: self.paused,
            recorded_secs: st.recorded_ms.load(Relaxed) as f64 / 1000.0,
            recorded_bytes: st.recorded_bytes.load(Relaxed),
            held_secs: st.held_ms.load(Relaxed) as f64 / 1000.0,
            held_bytes: st.held_bytes.load(Relaxed),
            on_disk: st.on_disk.load(Relaxed),
            game: self.game.as_ref().map(|g| g.name.clone()).unwrap_or_default(),
            mic_on: self.mic_available() && !self.live.mic_muted.load(Relaxed),
            mic_level: self.live.mic_level.load(Relaxed) as f32 / 1000.0,
            sound_level: self.live.level.load(Relaxed) as f32 / 1000.0,
            inputs: if self.session.is_some() && self.pending.is_none() { self.live.readings() } else { Vec::new() },
            markers: st.markers.load(Relaxed) as u32,
            recoverable: self.recoverable,
            busy_keys: self.busy_keys.clone(),
            problem: self.problem.clone(),
            integrations: self.integrations.clone(),
            clips: self.clips,
            checkpoint: self.checkpoint.clone(),
            can_repeat: self.last_region.is_some(),
            capture_in_ms: self.shot_timer.map_or(0, |(at, _)| ((at - now()).max(0) as u64).div_ceil(10_000) as u32),
            disk_free: self.free.latest(&self.c.output.folder),
            ..Default::default()
        };
        if let Some(x) = &self.session {
            let a = &x.about;
            let (name, size) = x.stats.source();
            s.source_size = size;
            (s.source, s.encoder, s.hardware) = (name.into(), a.encoder.clone(), a.hardware);
            (s.width, s.height, s.fps) = (a.width, a.height, x.stats.sampling.load(Relaxed));
            s.requested_fps = self.c.video.fps;
            s.repeated = x.stats.repeated.load(Relaxed);
            s.fresh = x.stats.rate.load(Relaxed) as f32 / 10.0;
            s.mbps = x.stats.mbits.load(Relaxed) as f32 / 10.0;
            s.lost = x.stats.lost.load(Relaxed);
            s.total = x.stats.total.load(Relaxed);
        }
        self.display_status(&mut s);
        let (busy, memory) = crate::usage();
        let t = now();
        if t - self.usage.0 > SECOND / 2 {
            let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f32;
            if self.usage.0 > 0 {
                self.usage.2 = (busy - self.usage.1) as f32 / (t - self.usage.0) as f32 * 100.0 / cores;
            }
            (self.usage.0, self.usage.1) = (t, busy);
        }
        (s.cpu, s.memory) = (self.usage.2, memory);
        s
    }
}

fn disconnected() -> &'static str {
    tr("Выбранный монитор отключён", "Selected monitor is disconnected")
}

static OPEN: std::sync::Mutex<Option<fn(&[String])>> = std::sync::Mutex::new(None);

fn name_of(path: &std::path::Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

pub fn buffer_folder(c: &Config) -> PathBuf {
    match store::plan(&Config { replay: replay_core::config::Replay { keep: replay_core::config::Keep::Disk, ..c.replay.clone() }, ..c.clone() }, 0).place {
        Place::Disk(f) => f,
        Place::Memory => paths::buffer(),
    }
}

/// Takes work off an encoder that was too slow, a step at a time. The first steps only change how it works.
fn ease(c: &mut Config, steps: u32) {
    let v = &mut c.video;
    let limit = |v: &mut replay_core::config::Video, height| {
        v.size = match v.size {
            Size::Height(h) => Size::Height(h.min(height)),
            Size::Exact(_, h) if h <= height => v.size,
            _ => Size::Height(height),
        }
    };
    if steps >= 2 {
        v.fps = v.fps.min(60);
    }
    if steps >= 3 {
        limit(v, 1080);
    }
    if steps >= 4 {
        v.fps = v.fps.min(30);
    }
    if steps >= 5 {
        limit(v, 720);
    }
}

/// The newest video in the folder of the clips.
pub fn newest_clip(c: &Config) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut look = |folder: &std::path::Path| {
        let mut folders = Vec::new();
        for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let (path, Ok(about)) = (e.path(), e.metadata()) else { continue };
            if about.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|x| ["mp4", "mkv", "mov"].iter().any(|k| x.eq_ignore_ascii_case(k)))
                && let Ok(t) = about.modified()
                && best.as_ref().is_none_or(|b| t > b.0)
            {
                best = Some((t, path));
            }
        }
        folders
    };
    for f in look(&c.output.folder) {
        look(&f);
    }
    best.map(|b| b.1)
}

/// Copies a text, for the parts of the program that only hold a handle.
pub fn copy_text(text: &str) -> bool {
    picture::copy_text(text).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_encoders_get_less_to_do() {
        let mut c = Config::default();
        c.video.fps = 144;
        ease(&mut c, 1);
        assert_eq!((c.video.fps, c.video.size), (144, Size::Native));
        ease(&mut c, 3);
        assert_eq!((c.video.fps, c.video.size), (60, Size::Height(1080)));
        ease(&mut c, 9);
        assert_eq!((c.video.fps, c.video.size), (30, Size::Height(720)));
        c.video.size = Size::Exact(640, 480);
        ease(&mut c, 9);
        assert_eq!(c.video.size, Size::Exact(640, 480));
    }
}
