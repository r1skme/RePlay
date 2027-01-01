//! The first page: how the recorder is doing, and its most used buttons.

use crate::app::{Go, Page, Shared};
use crate::canvas::*;
use crate::clips;
use crate::settings::{self, Section};
use crate::ui::*;
use replay_core::config::{Action, Run, Source, Target};
use replay_core::ipc::{Command, ShotMode, Status};
use replay_core::{i18n, tr};

fn banners(ui: &mut Ui, s: &mut Shared, area: &mut Rect, status: Option<&Status>) {
    let asked = s.link.seen.lock().unwrap().asked;
    if asked && status.is_none() {
        let text = tr("Рекордер не запущен, повтор и клавиши не работают.", "The recorder is not running. Replay and hotkeys don't work.");
        if banner(ui, 0, area, text, true, &[tr("Запустить", "Start")]) == Some(0) {
            (s.launch)(&["--engine".into()]);
        }
    }
    if let Some(n) = s.news.clone() {
        let text = format!("{} {}", tr("Доступно обновление RePlay", "RePlay update available"), n.version);
        match banner(ui, 5, area, &text, false, &[tr("Скачать", "Download"), tr("Позже", "Later")]) {
            Some(0) => clips::launch(std::path::Path::new(&n.page)),
            Some(_) => s.news = None,
            None => {}
        }
    }
    let Some(st) = status else { return };
    if !st.problem.is_empty() {
        let text = format!("{}: {}", tr("Запись не работает", "Recording does not work"), st.problem);
        if banner(ui, 1, area, &text, true, &[tr("Диагностика", "Diagnostics")]) == Some(0) {
            s.go = Some(Go::Settings(Section::Help));
        }
    }
    if st.recoverable > 1.0 {
        let length = i18n::duration(st.recoverable as u64);
        let text = if i18n::is_russian() {
            format!("После неожиданного закрытия доступно для восстановления {length} повтора.")
        } else {
            format!("RePlay stopped unexpectedly. You can recover {length} of replay.")
        };
        match banner(ui, 2, area, &text, false, &[tr("Сохранить", "Save"), tr("Удалить", "Delete")]) {
            Some(0) => s.link.tell(Command::Recover { keep: true }),
            Some(1) => {
                s.dialog = Some(crate::app::Dialog::Ask {
                    title: tr("Удалить несохранённый повтор?", "Discard the recovered replay?").into(),
                    text: tr("После удаления восстановить его будет нельзя.", "You won't be able to recover it again.").into(),
                    button: tr("Удалить", "Discard").into(),
                    danger: true,
                    act: Some(Box::new(|s| s.link.tell(Command::Recover { keep: false }))),
                })
            }
            _ => {}
        }
    }
    if st.replay && !st.waiting && st.disk_free > 0 && st.disk_free < 3 << 30 {
        let text =
            format!("{}: {}", tr("На диске с клипами почти нет места, осталось", "The disk with the clips is almost full, left"), i18n::bytes(st.disk_free));
        banner(ui, 3, area, &text, true, &[]);
    }
    if !s.rivals.is_empty() {
        let names = s.rivals.join(", ");
        let text = if i18n::is_russian() {
            format!("Обнаружено другое ПО для записи ({names}). Одновременный захват может влиять на FPS.")
        } else {
            format!("Also detected {names}. Recording with multiple apps can affect frame rate.")
        };
        if banner(ui, 4, area, &text, false, &[tr("Понятно", "Dismiss")]).is_some() {
            s.rivals.clear();
        }
    }
}

/// A line above the page. Returns which button was pressed.
fn banner(ui: &mut Ui, n: usize, area: &mut Rect, text: &str, bad: bool, buttons: &[&str]) -> Option<usize> {
    let r = area.take_top(44.0);
    area.take_top(12.0);
    let t = ui.t;
    let ink = if bad { t.red } else { t.accent };
    ui.c.fill(r, 8.0, ink.fade(0.12));
    ui.c.fill(rect(r.x, r.y + 12.0, 3.0, r.h - 24.0), 1.5, ink);
    let mut x = r.right() - 6.0;
    let mut pressed = None;
    for (k, b) in buttons.iter().enumerate().rev() {
        let w = ui.button_width(b, None);
        x -= w + if k + 1 < buttons.len() { 6.0 } else { 0.0 };
        if ui.button(id("banner", n * 10 + k), rect(x, r.y + 6.0, w, 32.0), b, None, if k == 0 { Kind::Plain } else { Kind::Ghost }) {
            pressed = Some(k);
        }
    }
    ui.text(rect(r.x + 16.0, r.y, x - r.x - 28.0, r.h), text, Style::Body, t.text);
    pressed
}

/// `h264_nvenc` for people.
pub fn codec_name(encoder: &str) -> &'static str {
    match encoder {
        e if e.starts_with("hevc") => "HEVC",
        e if e.starts_with("av1") => "AV1",
        _ => "H.264",
    }
}

/// Three questions on the first start. False when they are answered.
pub fn welcome(ui: &mut Ui, s: &mut Shared, r: Rect, line: Rect) -> bool {
    let t = ui.t;
    ui.c.logo((r.x + 20.0, r.y + 22.0), 20.0, t.text, t.accent);
    ui.text(rect(r.x + 56.0, r.y, r.w - 56.0, 28.0), tr("RePlay уже работает", "RePlay is already running"), Style::Title, t.text);
    let key = s.key_of(Action::Save);
    let text = if i18n::is_russian() {
        format!("{key} в любой игре сохранит её последние минуты.")
    } else {
        format!("{key} keeps the last minutes of any game.")
    };
    ui.text(rect(r.x + 56.0, r.y + 28.0, r.w - 56.0, 20.0), &text, Style::Body, t.muted);
    let mut form = settings::Form::new(ui, r.x, r.y + 68.0, r.w);
    form.pick(id("welcome", 0), tr("Сколько хранить", "How much to keep"), "", &settings::lengths(), &mut s.c.replay.seconds);
    let runs = [(Run::Always, tr("Всегда", "Always").into()), (Run::InGame, tr("Только в играх", "Only in games").into())];
    form.pick(id("welcome", 1), tr("Когда работает повтор", "When replay runs"), "", &runs, &mut s.c.replay.run);
    if let Some(m) = s.c.audio.tracks.iter_mut().find(|t| t.source == Source::Mic) {
        form.toggle(
            id("welcome", 2),
            tr("Записывать мой голос", "Record my voice"),
            tr("Отдельной дорожкой, её можно убрать потом", "On a track of its own, so it can be left out later"),
            &mut m.on,
        );
    }
    form.toggle(id("welcome", 3), tr("Запускать вместе с Windows", "Start with Windows"), "", &mut s.c.autostart);
    let done = tr("Готово", "Done");
    let w = ui.button_width(done, None) + 20.0;
    !ui.button(id("welcome", 4), rect(line.right() - w, line.y, w, line.h), done, None, Kind::Primary)
}

#[derive(Default)]
pub struct Home {
    delay: usize,
    height: f32,
}

impl Home {
    pub fn page(&mut self, ui: &mut Ui, s: &mut Shared, r: Rect) {
        let width = (r.w - 64.).min(1200.);
        let gap = if width < 940. { 24. } else { 34. };
        let dy = ui.begin_scroll(id("home scroll", 0), r, self.height);
        let mut area = rect(r.x + (r.w - width) / 2., r.y + 24. - dy, width, r.h - 24.);
        let status = s.status.clone();
        banners(ui, s, &mut area, status.as_ref());
        let cards = (width - 3. * 16.) / 4.;
        let strip = cards * 9. / 16. + 52.;
        let board = (area.h - strip - 108.).clamp(302., 370.);
        let mut row = area.take_top(board);
        let shots = row.take_right((width * 0.335).clamp(302., 366.));
        row.take_right(gap);
        studio(ui, s, status.as_ref(), row);
        self.shots(ui, s, status.as_ref(), shots);
        area.take_top(20.);
        let list = s.library.list();
        let mut head = area.take_top(42.);
        let all = tr("Библиотека", "Library");
        if !list.is_empty() {
            let open = head.take_right(ui.c.measure(all, Style::Strong) + 52.).pad(0., 3.);
            if ui.button(id("all clips", 0), open, all, Some('\u{e8f1}'), Kind::Ghost) {
                s.go = Some(Go::Page(Page::Clips));
            }
        }
        if ui.icon_button(id("open output", 0), head.take_right(38.).pad(0., 3.), '\u{e838}', tr("Открыть папку", "Open folder")) {
            (s.launch)(&["--folder".into()]);
        }
        ui.text(head, tr("Недавние", "Recent"), Style::Heading, ui.t.text);
        area.take_top(6.);
        let grid = area.take_top(strip);
        if list.is_empty() {
            let b = rect(grid.x, grid.y, grid.w, strip.clamp(124., 175.));
            ui.c.stroke(b, 10., 1., ui.t.line);
            let mid = b.middle();
            ui.c.icon(rect(mid.0 - 22., mid.1 - 49., 44., 30.), '\u{e8b9}', Style::IconLarge, ui.t.muted);
            ui.c.text(
                rect(b.x, mid.1 - 12., b.w, 25.),
                tr("Здесь появятся записи и снимки", "Recordings and screenshots will appear here"),
                Style::Strong,
                ui.t.text,
                Align::Centre,
            );
            let btn = rect(mid.0 - 100., mid.1 + 22., 200., 34.);
            if ui.button(id("new montage", 0), btn, tr("Открыть монтаж", "Open editor"), Some('\u{e70f}'), Kind::Plain) {
                s.go = Some(Go::Page(Page::Editor));
            }
        } else {
            for (n, clip) in list.iter().take(4).enumerate() {
                clips::card(ui, s, clip, rect(grid.x + n as f32 * (cards + 16.), grid.y, cards, strip), None);
            }
        }
        self.height = grid.bottom() - r.y + dy + 24.;
        ui.end_scroll();
    }

    pub(crate) fn capture(&self, s: &mut Shared, mode: ShotMode) {
        if s.status.is_none() {
            s.complain(tr("Запустите рекордер", "Start the recorder"));
            return;
        }
        if mode == ShotMode::Again && !s.status.as_ref().is_some_and(|st| st.can_repeat) {
            s.say(tr("Сначала выберите область экрана", "Select a screen area first"));
            return;
        }
        // Only the foreground UI hides itself. Global keys capture immediately.
        if !s.waker.handle().is_invalid() {
            use windows::Win32::UI::WindowsAndMessaging::*;
            let _ = unsafe { ShowWindowAsync(s.waker.handle(), SW_MINIMIZE) };
        }
        let delay_ms = [350, 3000, 5000, 10000][self.delay];
        s.link.tell(Command::Capture { mode, delay_ms });
    }

    fn shots(&mut self, ui: &mut Ui, s: &mut Shared, status: Option<&Status>, area: Rect) {
        ui.c.fill(area, 12., ui.t.panel);
        ui.c.stroke(area.inset(0.5), 12., 1., ui.t.line);
        let mut panel = area.pad(14., 15.);
        let mut head = panel.take_top(36.).pad(6., 0.);
        let times = [tr("Сразу", "Now").into(), i18n::duration(3), i18n::duration(5), i18n::duration(10)];
        let picker = head.take_right(92.).pad(0., 2.);
        if let Some(n) = ui.dropdown(id("capture delay", 0), picker, &times, self.delay) {
            self.delay = n;
        }
        ui.c.icon(head.take_right(34.), '\u{e916}', Style::Icon, ui.t.muted);
        ui.text(head, tr("Скриншоты", "Screenshots"), Style::Heading, ui.t.text);
        panel.take_top(11.);
        ui.c.hair(panel.x + 6., panel.y, panel.w - 12., 0., ui.t.line);
        panel.take_top(6.);
        let more = panel.take_bottom(42.).pad(0., 2.);
        let choices = [
            (ShotMode::Area, Action::ShotRegion, '\u{e7a8}', tr("Выделить область", "Select area")),
            (ShotMode::Screen, Action::Shot, '\u{e7f4}', tr("Весь экран", "Full screen")),
            (ShotMode::Window, Action::ShotWindow, '\u{e737}', tr("Активное окно", "Active window")),
            (ShotMode::Markup, Action::ShotMarkup, '\u{e70f}', tr("Снимок с разметкой", "Capture and annotate")),
            (ShotMode::Text, Action::ShotText, '\u{e8d3}', tr("Текст с экрана", "Extract text")),
        ];
        let row = panel.h / choices.len() as f32;
        for (n, (mode, key, icon, title)) in choices.into_iter().enumerate() {
            let area = panel.take_top(row).pad(0., 1.);
            let t = ui.control(id("shot action", n), area);
            if t.hot || t.focused {
                ui.c.fill(area, 6., ui.t.raised);
            }
            let mut line = area.pad(7., 0.);
            let ink = if t.hot || t.focused { ui.t.accent_text } else { ui.t.muted };
            ui.c.icon(line.take_left(22.), icon, Style::Icon, ink);
            line.take_left(10.);
            let shortcut = s.key_of(key);
            if !shortcut.is_empty() && line.w >= ui.c.measure(title, Style::Body) + ui.c.measure(&shortcut, Style::Small) + 12. {
                let w = ui.c.measure(&shortcut, Style::Small) + 4.;
                ui.c.text(line.take_right(w), &shortcut, Style::Small, ui.t.muted, Align::Right);
            }
            ui.text(line, title, Style::Body, ui.t.text);
            if t.clicked {
                self.capture(s, mode);
            }
        }
        if let Some(st) = status
            && st.capture_in_ms > 0
        {
            let msg = format!("{} · {} {}", tr("Отменить", "Cancel"), st.capture_in_ms.div_ceil(1000), tr("с", "s"));
            if ui.button(id("cancel shot", 0), more, &msg, Some('\u{e8bb}'), Kind::Plain) {
                s.link.tell(Command::CancelCapture);
            }
            return;
        }
        let menu = id("more shots", 0);
        if ui.button(id("advanced shots", 0), more, tr("Другие инструменты", "More tools"), Some('\u{e712}'), Kind::Plain) {
            let labels = [
                tr("Повторить последнюю область", "Repeat last region"),
                tr("Все мониторы", "All monitors"),
                tr("Закрепить поверх окон", "Pin on top"),
                tr("Снимок с прокруткой", "Scrolling capture"),
                tr("Экранная линейка","Screen ruler"),
                tr("Палитра с экрана","Screen colour picker"),
                tr("Записать GIF с экрана","Record screen GIF"),
                "-",
                tr("Открыть изображение…", "Open image…"),
                tr("Коллаж, сравнение и размер…","Combine, compare, resize…"),
                tr("Создать QR-код", "Create QR code"),
                tr("Настройки снимков", "Screenshot settings"),
            ];
            ui.open_menu(menu, more, labels.iter().map(|t| t.to_string()).collect(), usize::MAX);
        }
        match ui.chosen(menu) {
            Some(n @ 0..=6) => self.capture(s, [ShotMode::Again, ShotMode::All, ShotMode::Pin, ShotMode::Scroll,ShotMode::Ruler,ShotMode::Colour,ShotMode::Gif][n]),
            Some(8) => open_image(s),
            Some(9) => crate::app::find::choose_files(s,true),
            Some(10) => (s.launch)(&["--qr".into()]),
            Some(11) => s.go = Some(Go::Settings(Section::Shots)),
            _ => {}
        }
    }
}

fn studio(ui: &mut Ui, s: &mut Shared, status: Option<&Status>, mut area: Rect) {
    let t = ui.t;
    let empty = Status::default();
    let st = status.unwrap_or(&empty);
    let active = status.is_some() && st.width > 0;
    let mut top = area.take_top(68.);
    let wide=top.w>600.;
    let video=top.take_right(if wide {146.}else{38.});
    let prefs=rect(video.x,video.y+9.,video.w,36.);
    let label=tr("Видео и FPS","Video & FPS");
    let video_open=if wide {ui.button(id("video prefs", 0),prefs,label,Some('\u{e713}'),Kind::Plain)}
        else{ui.icon_button(id("video prefs", 0),prefs,'\u{e713}',label)};
    if video_open {s.go=Some(Go::Settings(Section::Video));}
    top.take_right(8.);
    let full=top.w>403.;
    let source=top.take_right(if full{125.}else{38.});
    let pick=rect(source.x,source.y+9.,source.w,36.);
    let button=if full{
        ui.button(id("source",0),pick,tr("Источник","Source"),Some('\u{e7c9}'),Kind::Plain)
    }else{
        ui.icon_button(id("source",0),pick,'\u{e7c9}',tr("Выбрать область или окно","Choose area or window"))
    };
    if button{s.pick_source();}
    let title = if !st.unavailable.is_empty(){
        tr("Нет источника","Source unavailable")
    } else if matches!(s.c.video.target,Target::Region{..}) {
        tr("Область экрана","Screen area")
    } else if matches!(s.c.video.target,Target::Window(_)) {
        tr("Выбранное окно","Selected window")
    } else if !st.game.is_empty() {
        st.game.as_str()
    } else if st.waiting {
        tr("Ожидание игры", "Waiting for game")
    } else {
        tr("Рабочий стол", "Desktop")
    };
    ui.text(top.take_top(32.), title, Style::Title, t.text);
    let about = if active {
        let codec = codec_name(&st.encoder);
        let device = if !st.hardware {
            "CPU"
        } else if st.encoder.contains("nvenc") {
            "NVENC"
        } else if st.encoder.contains("qsv") {
            "QSV"
        } else if st.encoder.contains("amf") {
            "AMF"
        } else {
            "GPU"
        };
        let bitrate = if st.mbps > 0. { format!("  ·  {:.0} {}", st.mbps, tr("Мбит/с", "Mbit/s")) } else { String::new() };
        let rate=if st.requested_fps>st.fps {
            format!("{} → {} FPS",st.requested_fps,st.fps)
        }else{format!("{} FPS",st.fps)};
        format!("{} × {}  ·  {rate}  ·  {codec} {device}{bitrate}", st.width, st.height)
    } else if !st.unavailable.is_empty() {
        st.unavailable.clone()
    } else if st.waiting {
        tr("Буфер начнёт заполняться при запуске игры", "The buffer starts filling when a game opens").to_owned()
    } else if status.is_none() {
        tr("Подключение к рекордеру…", "Connecting to recorder…").into()
    } else {
        tr("Начните запись или включите фоновый повтор", "Start recording or enable instant replay").into()
    };
    ui.text(top.take_top(25.), &about, Style::Body, t.muted);
    let stats = area.take_bottom(62.);
    let dial = area.take_left((area.w * 0.34).min(216.));
    area.take_left(if area.w < 380. { 14. } else { 28. });
    let radius = (dial.w.min(dial.h) / 2. - 13.).min(96.);
    let centre = dial.middle();
    ring(ui, st, s.c.replay.seconds, centre, radius);
    let mut controls = area.pad(0., (area.h - 160.).max(0.) * 0.5);
    let mut control = controls.take_top(30.);
    let toggle = control.take_right(42.);
    let mut enabled = st.replay;
    let prior = ui.enabled;
    ui.enabled &= status.is_some();
    if ui.toggle(id("run buffer", 0), toggle, &mut enabled) {
        s.link.tell(Command::Replay);
    }
    ui.enabled = prior;
    let name = if enabled { tr("Повтор включён", "Replay enabled") } else { tr("Повтор выключен", "Replay disabled") };
    ui.text(control, name, Style::Strong, t.text);
    let n = ui.c.measure(name, Style::Strong) + 10.;
    let adjust = rect(control.x + n, control.y, (control.w - n - 8.).clamp(0., 112.), control.h);
    if adjust.w >= 84. {
        let mut times = settings::lengths();
        let current = s.c.replay.seconds;
        if !times.iter().any(|(v, _)| *v == current) {
            times.push((current, i18n::duration(current as u64)));
            times.sort_by_key(|v| v.0);
        }
        let idx = times.iter().position(|p| p.0 == current).unwrap_or(0);
        let options = times.iter().map(|p| p.1.clone()).collect::<Vec<_>>();
        if let Some(n) = ui.dropdown(id("buffer duration", 0), adjust, &options, idx) {
            s.c.replay.seconds = times[n].0;
            ui.s.again = true;
        }
    }
    controls.take_top(9.);
    let mut save = controls.take_top(44.);
    let active = st.replay && st.held_secs > 0.3;
    let split = save.take_right(45.);
    save.take_right(3.);
    if action(ui, s, Action::Save, save, tr("Сохранить повтор", "Save replay"), '\u{e74e}', true, active) {
        s.link.tell(Command::Save { seconds: None, title: None });
    }
    let shorter = id("save last menu", 0);
    let spans: Vec<_> = [5u32, 10, 15, 30, 45, 60, 120, 180, 300, 600, 900, 1800, 3600].into_iter().filter(|n| *n < s.c.replay.seconds).collect();
    if ui.button_on(id("save last", 0), split, "", Some('\u{e70d}'), Kind::Plain, active && !spans.is_empty()) {
        let labels = spans.iter().map(|secs| format!("{} {}", tr("Последние", "Last"), i18n::duration(*secs as u64))).collect();
        ui.open_menu(shorter, rect(split.right() - 188., split.y, 188., split.h), labels, usize::MAX);
    }
    if let Some(n) = ui.chosen(shorter)
        && let Some(seconds) = spans.get(n)
    {
        s.link.tell(Command::Save { seconds: Some(*seconds), title: None });
    }
    controls.take_top(12.);
    let mut rec = controls.take_top(44.);
    let has_mic = s.c.audio.tracks.iter().any(|a| a.source == Source::Mic && a.on);
    let mut small = |ui: &mut Ui, code: usize, glyph: char, name: &str, cmd: Command, on: bool| {
        if ui.icon_toggle(id("rec action", code), rec.take_right(39.).pad(0., 3.), glyph, name, on) {
            s.link.tell(cmd);
        }
        rec.take_right(3.);
    };
    if has_mic {
        small(
            ui,
            0,
            if st.mic_on { '\u{e720}' } else { '\u{ec54}' },
            if st.mic_on { tr("Выключить микрофон", "Mute microphone") } else { tr("Включить микрофон", "Unmute microphone") },
            Command::Mic,
            st.mic_on,
        );
    }
    if st.replay || st.recording {
        small(ui, 1, '\u{e7c1}', tr("Поставить метку", "Add marker"), Command::Marker { text: None }, false);
    }
    if st.recording {
        small(
            ui,
            2,
            if st.paused { '\u{e768}' } else { '\u{e769}' },
            if st.paused { tr("Продолжить", "Resume") } else { tr("Пауза", "Pause") },
            Command::Pause,
            st.paused,
        );
    }
    let name = if st.recording { tr("Остановить", "Stop") } else { tr("Начать запись", "Start recording") };
    if action(ui, s, Action::Record, rec, name, if st.recording { '\u{e73b}' } else { '\u{e7c8}' }, false, status.is_some()) {
        s.link.tell(Command::Record);
    }
    metrics(ui, st, stats);
}

fn action(ui: &mut Ui, s: &Shared, key: Action, r: Rect, name: &str, glyph: char, primary: bool, enabled: bool) -> bool {
    let id = id("recording action", key as usize);
    let t = ui.t;
    let free = ui.enabled;
    ui.enabled &= enabled;
    let touch = ui.control(id, r);
    ui.enabled = free;
    let hot = ui.ease(id, if touch.hot { 1. } else { 0. });
    let (bg, ink) = if primary { (t.accent.mix(hex(0xffffff), 0.12 * hot), t.on_accent) } else { (t.raised.mix(t.hover, hot), t.text) };
    let alpha = if enabled { 1. } else { 0.48 };
    ui.c.fill(r, 7., bg.fade(if touch.held { 0.76 } else { alpha }));
    if touch.focused {
        ui.c.stroke(r.inset(-2.), 8., 1.5, t.accent);
    }
    let mut row = r.pad(14., 0.);
    ui.c.icon(row.take_left(20.), glyph, Style::Icon, if !primary && enabled { t.red } else { ink.fade(alpha) });
    row.take_left(9.);
    let code = s.key_of(key);
    let width = ui.c.measure(&code, Style::Small) + 4.;
    if row.w > width + ui.c.measure(name, Style::Strong) + 10. {
        ui.c.text(row.take_right(width), &code, Style::Small, ink.fade(0.73 * alpha), Align::Right);
    } else if !code.is_empty() {
        ui.tip(id, touch, r, &format!("{name}  ·  {code}"));
    }
    ui.text(row, name, Style::Strong, ink.fade(alpha));
    touch.clicked && enabled
}

fn ring(ui: &mut Ui, st: &Status, wanted: u32, centre: (f32, f32), radius: f32) {
    let t = ui.t;
    let recording = st.recording;
    let p = if recording {
        1.
    } else if st.replay {
        (st.held_secs / wanted.max(1) as f64).clamp(0., 1.) as f32
    } else {
        0.
    };
    let fraction = ui.ease(id("buffer progress", 0), p);
    let ink = if recording && !st.paused {
        t.red
    } else if st.paused {
        t.muted
    } else {
        t.accent
    };
    let weight = (radius * 0.095).max(6.);
    let (start, end) = (46., 386.);
    ui.c.arc(centre, radius, start, end, weight, t.raised, true);
    if fraction > 0.001 {
        ui.c.arc(centre, radius, start, start + (end - start) * fraction, weight, ink, true);
    }
    let area = rect(centre.0 - radius + 5., centre.1 - radius, 2. * radius - 10., 2. * radius);
    let line = |y, h| rect(area.x, centre.1 + y, area.w, h);
    let clock = i18n::clock(if recording { st.recorded_secs } else { st.held_secs.min(wanted as f64) });
    let style = if ui.c.measure(&clock, Style::Huge) + 14. < area.w { Style::Huge } else { Style::Title };
    let top = if recording && st.paused {
        tr("На паузе", "Paused")
    } else if recording {
        tr("Запись", "Recording")
    } else {
        tr("Буфер", "Buffer")
    };
    ui.c.text(line(-46., 20.), top, Style::SmallStrong, if recording { ink } else { t.muted }, Align::Centre);
    ui.c.text(line(-33., 59.), if st.replay || recording { &clock } else { "—" }, style, t.text, Align::Centre);
    let detail = if recording {
        i18n::bytes(st.recorded_bytes)
    } else if st.waiting {
        tr("Ожидание", "Waiting").into()
    } else if st.replay {
        format!("{} {}", tr("из", "of"), i18n::duration(wanted as u64))
    } else {
        tr("Выключен", "Off").into()
    };
    ui.c.text(line(22., 20.), &detail, Style::Small, t.muted, Align::Centre);
}

fn metrics(ui: &mut Ui, s: &Status, r: Rect) {
    let mut cpu = format!("{:.1} %", s.cpu);
    if i18n::is_russian() {
        cpu = cpu.replace('.', ",");
    }
    let lost = if s.lost > 0 && s.total > 0 { format!("{} · {:.1}%", s.lost, s.lost as f64 * 100. / s.total as f64) } else { s.lost.to_string() };
    let data = [
        (tr("Процессор", "CPU"), cpu),
        (tr("Память", "Memory"), i18n::bytes(s.memory)),
        (if s.on_disk { tr("Буфер на диске", "Disk buffer") } else { tr("Буфер в памяти", "RAM buffer") }, i18n::bytes(s.held_bytes)),
        (tr("Потеряно кадров", "Dropped frames"), lost),
    ];
    ui.c.hair(r.x, r.y, r.w, 0., ui.t.line);
    let w = r.w / 4.;
    for (k, (title, n)) in data.iter().enumerate() {
        let mut b = rect(r.x + k as f32 * w, r.y + 11., w - 6., 46.);
        ui.text(b.take_top(20.), title, Style::Small, ui.t.muted);
        ui.text(b, n, Style::Strong, if k == 3 && s.lost > 0 { ui.t.accent_text } else { ui.t.text });
    }
}

pub(crate) fn open_image(s:&Shared){
    let (waker, path) = (s.waker, s.c.output.folder.clone());
    s.aside(
        move || settings::pick_path(waker.handle(), &path, false, &[(tr("Изображения", "Images"), "*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.tif;*.tiff;*.webp")]),
        |_, choice| {
            if let Some(path) = choice {
                crate::annotate::launch(&path);
            }
        },
    );
}
