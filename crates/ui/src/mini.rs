//! Tiny optional controller. No library index, editor, device discovery,
//! audio endpoints, hooks or frame timer. The regular recorder link wakes
//! this surface only when the status changes.
use crate::canvas::*;
use crate::link::Link;
use crate::ui::*;
use crate::window::{self, App, Look, Waker};
use replay_core::ipc::{Command, DisplayAction, ShotMode, Status};
use replay_core::{config, i18n, tr};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const CLASS: &str = "RePlayMini";
const WIDTH: f32 = 458.;
const HEIGHT: f32 = 64.;

struct Mini {
    link: Link,
    waker: Waker,
    launch: fn(&[String]),
    theme: Theme,
    selected: Option<String>,
    excluded: bool,
    warning: Option<(String, Instant)>,
    last_action: Option<Instant>,
}

fn position() -> (i32, i32, i32, i32) {
    let _pixels = replay_engine::gpu::physical_pixels();
    let mut p = POINT::default();
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let monitor = unsafe {
        let _ = GetCursorPos(&mut p);
        let h = MonitorFromPoint(p, MONITOR_DEFAULTTOPRIMARY);
        let _ = GetMonitorInfoW(h, &mut info);
        h
    };
    let k = replay_engine::gpu::scale_of(monitor);
    let work = info.rcWork;
    let (w, h) = ((WIDTH * k).round() as i32, (HEIGHT * k).round() as i32);
    let x = (work.left + (work.right - work.left - w) / 2).max(work.left);
    let y = (work.bottom - h - (26. * k).round() as i32).max(work.top);
    (x, y, w, h)
}

pub fn run(launch: fn(&[String])) -> Result<(), String> {
    let hidden = std::env::var_os("REPLAY_HOME").is_some() && std::env::var_os("REPLAY_TEST_HIDDEN").is_some();
    if !hidden && window::pass_on(CLASS, &["--mini".into()]) {
        return Ok(());
    }
    let c = config::Config::load();
    i18n::set(c.lang);
    let theme = match c.theme {
        config::Theme::Dark => DARK,
        config::Theme::Light => LIGHT,
        config::Theme::System if window::system_is_dark() => DARK,
        _ => LIGHT,
    };
    let look = Look { class: CLASS, title: "RePlay Mini".into(), size: (WIDTH, HEIGHT), smallest: (WIDTH, HEIGHT), resizable: false, cover: Some(position()) };
    window::run(look, move |waker| {
        let excluded = unsafe { SetWindowDisplayAffinity(waker.handle(), WDA_EXCLUDEFROMCAPTURE) }.is_ok();
        Box::new(Mini { link: Link::start(waker), waker, theme, launch, selected: None, excluded, warning: None, last_action: None })
    })
    .map_err(|e| e.message())
}

struct View<'a> {
    id: Option<&'a str>,
    recording: bool,
    paused: bool,
    save: bool,
    seconds: f64,
    display: String,
}
#[derive(Clone, Copy, PartialEq)]
enum Tap {
    Save,
    Record,
    Pause,
    Mark,
    Area,
    Open,
    Close,
}
impl<'a> View<'a> {
    fn new(st: &'a Status, selected: Option<&str>) -> Self {
        if let Some((n, d)) = st.displays.iter().enumerate().find(|(_, d)| Some(d.id.as_str()) == selected) {
            Self {
                id: Some(d.id.as_str()),
                recording: d.recording,
                paused: d.paused,
                save: st.replay && d.held_secs > 0.3,
                seconds: if d.recording {
                    d.recorded_secs
                } else if st.replay {
                    d.held_secs
                } else {
                    0.
                },
                display: format!("{} {}", tr("Экран", "Display"), n + 1),
            }
        } else {
            let display = if st.displays.len() > 1 {
                tr("Все экраны", "All displays")
            } else if st.paused {
                tr("Пауза", "Paused")
            } else if st.recording {
                tr("Запись", "Recording")
            } else if st.waiting {
                tr("Ожидание", "Waiting")
            } else if st.replay {
                tr("Повтор", "Replay")
            } else {
                tr("Готово", "Ready")
            };
            Self {
                id: None,
                recording: st.recording,
                paused: st.paused,
                save: st.replay && st.held_secs > 0.3,
                seconds: if st.recording {
                    st.recorded_secs
                } else if st.replay {
                    st.held_secs
                } else {
                    0.
                },
                display: display.into(),
            }
        }
    }
    fn command(&self, tap: Tap) -> Option<Command> {
        use DisplayAction::*;
        let scoped = |action, all| self.id.map_or(all, |id| Command::Display { id: id.to_owned(), action });
        match tap {
            Tap::Save if self.save => Some(scoped(Save, Command::Save { seconds: None, title: None })),
            Tap::Record => Some(scoped(if self.recording { Finish } else { Start }, Command::Record)),
            Tap::Pause if self.recording => Some(scoped(if self.paused { Resume } else { Pause }, Command::Pause)),
            Tap::Mark => Some(Command::Marker { text: None }),
            Tap::Area => Some(Command::Capture { mode: ShotMode::Area, delay_ms: 0 }),
            _ => None,
        }
    }
}

impl Mini {
    fn controls(&mut self, ui: &mut Ui, st: &Status, online: bool) -> Option<Tap> {
        let t = ui.t;
        let all = ui.c.area();
        ui.c.stroke(all.inset(0.5), 0., 1., t.line);
        let mut row = all.pad(5., 4.);
        let drag = row.take_left(21.);
        let grip = ui.touch(id("mini drag", 0), drag);
        if grip.hot {
            ui.s.pointer = Pointer::Hand;
        }
        if grip.pressed {
            self.waker.drag_pin();
        }
        let (x, y) = drag.middle();
        for dx in [-2., 2.] {
            for dy in [-6., -2., 2., 6.] {
                ui.c.disc((x + dx, y + dy), 1.25, t.muted);
            }
        }
        let mut clock = row.take_left(115.).pad(4., 2.);
        let cycle = st.displays.len() > 1;
        let available = self.selected.as_ref().is_none_or(|v| st.displays.iter().any(|d| &d.id == v));
        if !available && online {
            // Never let a vanished monitor turn a pending click into
            // "stop all" or "start all".
            self.selected = None;
            self.last_action = Some(Instant::now());
            self.warning = Some((tr("Выбор сброшен", "Display changed").into(), Instant::now()));
        }
        if cycle {
            let hit = ui.control(id("mini source", 0), clock);
            if hit.hot || hit.focused {
                ui.c.fill(clock.inset(-1.), 6., t.raised);
            }
            if hit.clicked {
                let next = self.selected.as_ref().and_then(|v| st.displays.iter().position(|d| &d.id == v)).map_or(0, |n| n + 1);
                self.selected = st.displays.get(next).map(|d| d.id.clone());
                ui.s.again = true;
            }
        }
        let view = View::new(st, self.selected.as_deref());
        let state = if !online || !st.problem.is_empty() || !st.unavailable.is_empty() {
            t.red
        } else if view.paused {
            t.muted
        } else if view.recording {
            t.red
        } else if st.replay {
            t.accent
        } else {
            t.muted
        };
        let mut timer = clock.take_top(30.);
        let led = timer.take_left(18.).middle();
        if view.paused {
            ui.c.icon(rect(led.0 - 8., led.1 - 8., 16., 16.), '\u{e769}', Style::IconSmall, state);
        } else {
            ui.c.disc(led, 4., state);
        }
        let mut text = i18n::clock(view.seconds);
        if view.seconds < 600. {
            text.insert(0, '0');
        }
        timer.take_left(2.);
        ui.text(timer, &text, Style::Heading, t.text);
        if cycle {
            ui.c.icon(clock.take_right(14.), '\u{e70d}', Style::IconSmall, t.muted);
        }
        let mut label = if !online {
            tr("Нет связи", "Offline")
        } else if !self.excluded {
            tr("Видна на видео", "May be captured")
        } else {
            &view.display
        };
        let mut muted = if online && self.excluded { t.muted } else { t.red };
        row.take_left(4.);
        let buttons = [
            (Tap::Save, '\u{e74e}', tr("Сохранить повтор", "Save replay"), view.save),
            (
                Tap::Record,
                if view.recording { '\u{e71a}' } else { '\u{e7c8}' },
                if view.recording { tr("Остановить", "Stop recording") } else { tr("Записать", "Record") },
                true,
            ),
            (
                Tap::Pause,
                if view.paused { '\u{e768}' } else { '\u{e769}' },
                if view.paused { tr("Продолжить", "Resume") } else { tr("Пауза", "Pause") },
                view.recording,
            ),
            (Tap::Mark, '\u{e7c1}', tr("Общая метка", "Global marker"), st.recording || st.replay),
            (Tap::Area, '\u{e7a8}', tr("Снимок", "Capture area"), true),
            (Tap::Open, '\u{e8a7}', tr("Открыть RePlay", "Open RePlay"), true),
            (Tap::Close, '\u{e8bb}', tr("Скрыть панель", "Hide controls"), true),
        ];
        let mut picked = None;
        let width = (row.w - 10.) / buttons.len() as f32;
        let guarded = self.last_action.is_some_and(|at| at.elapsed() < Duration::from_millis(380));
        if guarded {
            ui.s.later = Some(395);
        }
        for (n, (action, glyph, hint, mut on)) in buttons.into_iter().enumerate() {
            if action == Tap::Open {
                let mid = row.take_left(10.).middle();
                ui.c.hair(mid.0, mid.1 - 12., 0., 24., t.line);
            }
            let b = row.take_left(width).centred(width - 3., 40.);
            let local = matches!(action, Tap::Open | Tap::Close);
            on &= local || online && !guarded && available;
            // A press/release pair belongs to one target and one
            // operation. A hotkey can change either before button-up.
            let op = n * 4 + usize::from(view.recording) * 2 + usize::from(view.paused);
            let k = id("mini recording", op) ^ id(view.id.unwrap_or("all displays"), n);
            let hit = ui.control(k, b);
            if hit.hot || hit.focused {
                label = if cycle && view.id.is_some() && matches!(action, Tap::Record | Tap::Pause | Tap::Save) { &view.display } else { hint };
                muted = if on { t.text } else { t.muted };
            }
            let primary = on && action == Tap::Save;
            let hot = on && (hit.hot || hit.focused);
            let bg = if primary {
                if hot { t.accent_text } else { t.accent }
            } else if hot {
                t.hover
            } else if action == Tap::Record {
                t.raised
            } else {
                t.raised.fade(0.)
            };
            let ink = if primary {
                t.on_accent
            } else if action == Tap::Record {
                t.red
            } else {
                t.text
            };
            ui.c.fill(b, 7., bg.fade(if hit.held { 0.7 } else { 1. }));
            let ink = ink.fade(if on { 1. } else { 0.34 });
            if action == Tap::Record {
                if view.recording {
                    ui.c.fill(b.centred(13., 13.), 2., ink);
                } else {
                    ui.c.disc(b.middle(), 7., ink);
                }
            } else {
                ui.c.icon(b, glyph, Style::Icon, ink);
            }
            if hit.clicked && on {
                picked = Some(action);
            }
        }
        if let Some((why, since)) = &self.warning
            && since.elapsed() < Duration::from_secs(4)
        {
            label = why;
            muted = t.red;
            ui.s.later = Some(400);
        }
        ui.text(clock, label, Style::Small, muted);
        picked
    }
}
impl App for Mini {
    fn theme(&self) -> Theme {
        self.theme
    }
    fn passive(&self) -> bool {
        true
    }
    fn desktop_lost(&mut self) {
        self.waker.close();
    }
    fn open(&mut self, words: Vec<String>) {
        if words.first().is_some_and(|a| a == "--mini") && !self.waker.handle().is_invalid() {
            let (x, y, w, h) = position();
            let _ = unsafe { SetWindowPos(self.waker.handle(), Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE) };
        }
    }
    fn frame(&mut self, ui: &mut Ui) {
        let (online, st) = {
            let mut l = self.link.seen.lock().unwrap();
            if let Some(e) = l.told.pop() {
                self.warning = Some((e, Instant::now()));
            }
            (l.status.is_some(), l.status.clone().unwrap_or_default())
        };
        match self.controls(ui, &st, online) {
            Some(Tap::Close) => self.waker.close(),
            Some(Tap::Open) => {
                (self.launch)(&[]);
                self.waker.close();
            }
            Some(tap) => {
                if let Some(c) = View::new(&st, self.selected.as_deref()).command(tap) {
                    self.last_action = Some(Instant::now());
                    self.link.tell(c);
                    ui.s.again = true;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::Stage;
    use replay_core::ipc::DisplayStatus;

    fn display(id: &str, paused: bool) -> DisplayStatus {
        DisplayStatus { id: id.into(), recording: true, paused, recorded_secs: if paused { 26. } else { 127. }, held_secs: 30., ..Default::default() }
    }
    fn snap(stage: &Stage, name: &str) {
        if let Some(p) = std::env::var_os("REPLAY_LOOKS") {
            let size = stage.canvas.area();
            let k = stage.canvas.scale;
            replay_engine::picture::save(
                &std::path::PathBuf::from(p).join(format!("{name}.png")),
                (size.w * k).round() as u32,
                (size.h * k).round() as u32,
                &mut stage.canvas.read().unwrap(),
            )
            .unwrap();
        }
    }
    #[test]
    fn mini_selects_by_device_and_never_retargets_a_click_when_a_monitor_disappears() {
        use DisplayAction::*;
        let st = Status {
            displays: vec![display("b", false), display("a", true)],
            recording: true,
            recorded_secs: 127.,
            replay: true,
            held_secs: 30.,
            ..Default::default()
        };
        let link = Link::fixed(Some(st.clone()), None);
        let mut app = Mini {
            link: link.clone(),
            waker: Waker::NONE,
            launch: |_| panic!("unexpected main window"),
            theme: DARK,
            selected: None,
            excluded: true,
            warning: None,
            last_action: None,
        };
        assert!(app.passive());
        let mut stage = Stage::new((WIDTH, HEIGHT), 1.5).unwrap();
        stage.bare = true;
        if std::env::var_os("REPLAY_RENDER_RU").is_some() {
            i18n::set(config::Lang::Ru);
        }
        stage.frame(&mut app);
        assert_eq!(View::new(&st, None).command(Tap::Pause), Some(Command::Pause));
        snap(&stage, "mini-all");
        for expected in ["b", "a"] {
            stage.click(&mut app, 80., 40.);
            assert_eq!(app.selected.as_deref(), Some(expected));
        }
        let view = View::new(&st, app.selected.as_deref());
        for (tap, action) in [(Tap::Save, Save), (Tap::Pause, Resume), (Tap::Record, Finish)] {
            assert_eq!(view.command(tap), Some(Command::Display { id: "a".into(), action }));
        }
        snap(&stage, "mini-paused");
        let mut next = st;
        next.displays.swap(0, 1);
        link.seen.lock().unwrap().status = Some(next.clone());
        stage.frame(&mut app);
        assert_eq!(app.selected.as_deref(), Some("a"));
        stage.press(&mut app, 208., 30.);
        next.displays[0].recording = false;
        next.displays[0].paused = false;
        link.seen.lock().unwrap().status = Some(next.clone());
        stage.release(&mut app);
        assert!(app.last_action.is_none(), "click on Stop must not start a file when the status has changed");
        stage.press(&mut app, 208., 30.);
        next.displays.clear();
        link.seen.lock().unwrap().status = Some(next);
        stage.release(&mut app);
        assert!(app.selected.is_none() && app.warning.is_some());
        app.warning = None;
        app.last_action = None;
        app.theme = LIGHT;
        stage.frame(&mut app);
        stage.point(&mut app, 0., 0.);
        snap(&stage, "mini-single");
    }
}
