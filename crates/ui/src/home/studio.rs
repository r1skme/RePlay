//! The recorder at a glance. Source, timer and actions stay in place when a
//! recording starts. Changing the target and controlling one display share
//! the same picker. No capture work is performed by this page.
use super::*;

impl Home {
    pub(super) fn studio(&mut self, ui: &mut Ui, s: &mut Shared, status: Option<&Status>, mut r: Rect) {
        let idle = Status::default();
        let st = status.unwrap_or(&idle);
        let online = status.is_some();
        let multi = matches!(&s.c.video.target,Target::Screens(ids) if ids.len()>1);
        let max_secs = s.c.replay.seconds.max(1);
        source(ui, s, st, r.take_top(40.), multi);
        r.take_top(9.);
        timer(ui, st, r.take_top(134.), max_secs, online);
        let info = r.take_top(34.);
        let hint = quality(st, online, multi, self.details);
        let key = id("video link", 0);
        let area = info.centred((ui.c.measure(&hint, Style::Body) + 22.).min(info.w), info.h);
        let t = ui.control(key, area);
        if t.hot || t.focused {
            ui.c.fill(area, 6., ui.t.panel);
        }
        ui.c.text(area.pad(6., 0.), &hint, Style::Body, if t.hot || t.focused { ui.t.text } else { ui.t.muted }, Align::Centre);
        ui.tip(key, t, area, tr("Настроить видео", "Video settings"));
        if t.clicked {
            s.go = Some(Go::Settings(Section::Video));
        }
        r.take_top(31.);
        let mut row = r.take_top(52.).centred(600., 52.);
        let save = row.take_left(222.);
        row.take_left(12.);
        let record = row.take_left(202.);
        row.take_left(12.);
        save_button(ui, s, st, save);
        record_button(ui, s, st, record, online);
        self.shot_button(ui, s, st, row, online);
        r.take_top(23.);
        self.options(ui, s, st, r.take_top(36.), online, multi);
        if self.details {
            r.take_top(21.);
            metrics(ui, st, r.take_top(62.));
        }
    }

    fn shot_button(&self, ui: &mut Ui, s: &mut Shared, st: &Status, mut r: Rect, online: bool) {
        if st.capture_in_ms > 0 {
            let title = format!("{}  ·  {}", tr("Отмена", "Cancel"), i18n::duration(st.capture_in_ms.div_ceil(1000) as u64));
            if ui.button(id("cancel shot", 0), r, &title, Some('\u{e711}'), Kind::Plain) {
                s.link.tell(Command::CancelCapture);
            }
            return;
        }
        let (head, tail) = split(ui, &mut r, false, true);
        let title = if self.delay == 0 {
            tr("Снимок", "Capture").to_string()
        } else {
            format!("{} {}", tr("Через", "In"), i18n::duration([0, 3, 5, 10][self.delay]))
        };
        if action(ui, s, Action::ShotRegion, head, &title, '\u{e7a8}', online, false) {
            self.capture(s, ShotMode::Area);
        }
        if arrow(ui, 2, tail, tr("Снимки и инструменты", "Screenshots & tools"), false, true) {
            s.dialog = Some(Dialog::ShotTools);
        }
    }

    fn options(&mut self, ui: &mut Ui, s: &mut Shared, st: &Status, r: Rect, online: bool, multi: bool) {
        let mic = s.c.audio.tracks.iter().any(|a| a.source == Source::Mic && a.on);
        let active = st.recording || st.replay;
        let label = tr("Повтор", "Replay");
        let w = ui.c.measure(label, Style::Body) + 2.;
        let tools = 1 + mic as u8 + active as u8 + multi as u8;
        let mut row = r.centred(42. + 10. + w + 10. + 112. + 27. + tools as f32 * 39., r.h);
        let toggle = row.take_left(42.);
        let mut enabled = st.replay;
        let old = ui.enabled;
        ui.enabled &= online;
        if ui.toggle(id("run buffer", 0), toggle, &mut enabled) {
            s.link.tell(Command::Replay);
        }
        ui.enabled = old;
        row.take_left(10.);
        let text = row.take_left(w);
        ui.text(text, label, Style::Body, ui.t.text);
        row.take_left(10.);
        let time = row.take_left(112.).pad(0., 1.);
        let current = s.c.replay.seconds;
        let times = settings::lengths_up_to(replay_core::config::LONGEST_REPLAY, current);
        let idx = times.iter().position(|p| p.0 == current).unwrap_or(0);
        let options = times.iter().map(|p| p.1.clone()).collect::<Vec<_>>();
        if let Some(n) = ui.dropdown(id("buffer duration", 0), time, &options, idx) {
            s.c.replay.seconds = times[n].0;
            ui.s.again = true;
        }
        let gap = row.take_left(27.);
        ui.c.hair(gap.middle().0, gap.y + 8., 0., gap.h - 16., ui.t.line);
        if multi {
            let area = row.take_left(39.);
            let key = id("manage group", 0);
            let t = hover(ui, key, area, true);
            displays_icon(ui.c, area, if t.hot { ui.t.text } else { ui.t.muted });
            ui.tip(key, t, area, tr("Управлять по отдельности", "Manage separately"));
            if t.clicked {
                s.choose_displays(true);
            }
        }
        if mic {
            let (glyph, tip) = if st.mic_on {
                ('\u{e720}', tr("Выключить микрофон", "Mute microphone"))
            } else {
                ('\u{ec54}', tr("Включить микрофон", "Unmute microphone"))
            };
            if ui.icon_toggle(id("rec action", 0), row.take_left(39.), glyph, &with_key(s, Action::Mic, tip), st.mic_on) && online {
                s.link.tell(Command::Mic);
            }
        }
        if active && ui.icon_button(id("rec action", 1), row.take_left(39.), '\u{e7c1}', &with_key(s, Action::Marker, tr("Поставить метку", "Add marker")))
        {
            s.link.tell(Command::Marker { text: None });
        }
        let tip = if self.details {
            tr("Скрыть статистику", "Hide statistics")
        } else {
            tr("Показать статистику", "Show statistics")
        };
        if ui.icon_toggle(id("show numbers", 0), row, '\u{e9d9}', tip, self.details) {
            self.details = !self.details;
            ui.s.again = true;
        }
    }
}

fn source(ui: &mut Ui, s: &mut Shared, st: &Status, r: Rect, multi: bool) {
    let target = &s.c.video.target;
    let label = match target {
        Target::Auto if !st.game.is_empty() => format!("{}  ·  {}", tr("Экран", "Display"), st.game),
        Target::Game if !st.game.is_empty() => format!("{}  ·  {}", tr("Игра", "Game"), st.game),
        Target::Screens(ids) => i18n::count(ids.len() as u64, ["экран", "экрана", "экранов"], ["display", "displays"]),
        _ => s.source_name(target),
    };
    let icon = match target {
        Target::Window(_) => '\u{e737}',
        Target::Region { .. } => '\u{e7a8}',
        _ => '\u{e7f4}',
    };
    let w = (ui.c.measure(&label, Style::Strong) + 4.).min(r.w - 100.);
    let outer = r.centred(w + 86., 38.);
    let key = id("choose source", 0);
    let locked = st.recording && !multi;
    let t = ui.control(key, outer);
    let ink = if !st.unavailable.is_empty() { ui.t.red } else { ui.t.text };
    if (t.hot || t.focused) && !locked {
        ui.c.fill(outer, 7., ui.t.raised);
    }
    let mut row = outer.centred(w + 58., 38.);
    let mark = row.take_left(21.);
    if multi {
        displays_icon(ui.c, mark, ui.t.muted);
    } else {
        ui.c.icon(mark, icon, Style::Icon, ui.t.muted);
    }
    row.take_left(10.);
    ui.text(row.take_left(w), &label, Style::Strong, ink);
    row.take_left(9.);
    ui.c.icon(row, if locked { '\u{e72e}' } else { '\u{e70d}' }, Style::IconSmall, ui.t.muted);
    let hint = if locked {
        tr("Завершите запись, чтобы сменить источник", "Finish recording to change the source")
    } else if st.recording {
        tr("Управлять по отдельности", "Manage separately")
    } else {
        tr("Выбрать экраны, область или окно", "Choose displays, region or window")
    };
    ui.tip(key, t, outer, hint);
    if !locked && t.clicked {
        s.choose_displays(false);
    }
}

fn timer(ui: &mut Ui, st: &Status, mut r: Rect, limit: u32, online: bool) {
    let held = st.held_secs.min(f64::from(limit)).max(0.);
    let seconds = if st.recording {
        st.recorded_secs
    } else if st.replay {
        held
    } else {
        0.
    };
    let mut time = i18n::clock(seconds);
    if seconds < 600. {
        time.insert(0, '0');
    }
    let ink = if st.paused { ui.t.muted } else { ui.t.text };
    ui.c.text(r.take_top(104.), &time, Style::Timer, ink, Align::Centre);
    if st.recording {
        let state = if st.paused { tr("На паузе", "Paused") } else { tr("Идёт запись", "Recording") };
        let label = format!("{state}  ·  {}", i18n::bytes(st.recorded_bytes));
        let mut line = r.centred(ui.c.measure(&label, Style::Strong) + 20., r.h);
        ui.c.disc(line.take_left(10.).middle(), 4., if st.paused { ui.t.muted } else { ui.t.red });
        line.take_left(8.);
        ui.text(line, &label, Style::Strong, ink);
    } else if st.replay && !st.waiting && st.unavailable.is_empty() {
        let bar = r.centred(180., 3.);
        ui.c.fill(bar, 1.5, ui.t.hover);
        let factor = ui.ease(id("buffer progress", 0), held as f32 / limit as f32);
        if factor > 0. {
            ui.c.fill(rect(bar.x, bar.y, (bar.w * factor).max(2.), bar.h), 1.5, ui.t.accent);
        }
    } else {
        let label = if !online {
            tr("Подключение…", "Connecting…")
        } else if !st.unavailable.is_empty() {
            tr("Нет источника", "Source unavailable")
        } else if st.waiting {
            tr("Ожидание игры", "Waiting for game")
        } else {
            tr("Повтор выключен", "Replay off")
        };
        ui.c.text(r, label, Style::Strong, ui.t.muted, Align::Centre);
    }
}

fn quality(st: &Status, online: bool, multi: bool, details: bool) -> String {
    if !st.unavailable.is_empty() {
        return st.unavailable.clone();
    }
    if !online {
        return String::new();
    }
    if st.width == 0 || st.height == 0 || (!st.replay && !st.recording) || st.waiting {
        return tr("Настроить качество записи", "Recording quality settings").into();
    }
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
    let rate = if st.requested_fps > st.fps { format!("{} → {} FPS", st.requested_fps, st.fps) } else { format!("{} FPS", st.fps) };
    let size = if multi { tr("Отдельные файлы", "Separate files").to_owned() } else { format!("{} × {}", st.width, st.height) };
    let mut line = format!("{size}   ·   {rate}   ·   {codec} {device}");
    if details && st.mbps > 0. {
        line += &format!("   ·   {:.0} {}", st.mbps, tr("Мбит/с", "Mbit/s"));
    }
    line
}

fn with_key(s: &Shared, key: Action, label: &str) -> String {
    let shortcut = s.key_of(key);
    if shortcut.is_empty() { label.into() } else { format!("{label}  ·  {shortcut}") }
}

fn split(ui: &Ui, r: &mut Rect, accent: bool, enabled: bool) -> (Rect, Rect) {
    let fill = if accent { ui.t.accent } else { ui.t.raised };
    ui.c.fill(*r, 9., fill.fade(if enabled { 1. } else { 0.55 }));
    let tail = r.take_right(40.);
    ui.c.hair(tail.x, tail.y + 13., 0., tail.h - 26., if accent { ui.t.on_accent.fade(0.28) } else { ui.t.muted.fade(0.28) });
    (*r, tail)
}

fn hover(ui: &mut Ui, key: Id, r: Rect, enabled: bool) -> Touch {
    let was = ui.enabled;
    ui.enabled &= enabled;
    let touch = ui.control(key, r);
    ui.enabled = was;
    if touch.hot {
        ui.c.fill(r.inset(1.), 8., ui.t.text.fade(if touch.held { 0.14 } else { 0.075 }));
    }
    if touch.focused {
        ui.c.stroke(r.inset(-2.), 9., 1.5, ui.t.accent);
    }
    touch
}
fn action(ui: &mut Ui, s: &Shared, act: Action, r: Rect, label: &str, glyph: char, enabled: bool, primary: bool) -> bool {
    let key = id("recording action", act as usize);
    let touch = hover(ui, key, r, enabled);
    let opacity = if enabled { 1. } else { 0.53 };
    let ink = if primary { ui.t.on_accent } else { ui.t.text }.fade(opacity);
    let mut row = r.centred((ui.c.measure(label, Style::Strong) + 30.).min(r.w - 8.), r.h);
    let icon = row.take_left(19.);
    if act == Action::Record && glyph == '\u{e7c8}' {
        ui.c.disc(icon.middle(), 6.4, ui.t.red.fade(opacity));
    } else {
        ui.c.icon(icon, glyph, Style::Icon, ink);
    }
    row.take_left(9.);
    ui.text(row, label, Style::Strong, ink);
    let tip = if act == Action::ShotRegion { tr("Выделить область", "Capture region") } else { label };
    ui.tip(key, touch, r, &with_key(s, act, tip));
    touch.clicked && enabled
}
fn arrow(ui: &mut Ui, k: usize, r: Rect, tip: &str, accent: bool, enabled: bool) -> bool {
    let key = id("action menu", k);
    let touch = hover(ui, key, r, enabled);
    let ink = if accent { ui.t.on_accent } else { ui.t.text };
    ui.c.icon(r, '\u{e70d}', Style::IconSmall, ink.fade(if enabled { 1. } else { 0.45 }));
    ui.tip(key, touch, r, tip);
    touch.clicked && enabled
}
fn save_button(ui: &mut Ui, s: &mut Shared, st: &Status, mut r: Rect) {
    let active = st.replay && st.held_secs > 0.3;
    let (head, tail) = split(ui, &mut r, active, active);
    let seconds = s.c.replay.seconds;
    let label =
        if active && st.held_secs >= f64::from(seconds) { i18n::save_last(seconds) } else { tr("Сохранить повтор", "Save replay").to_string() };
    if action(ui, s, Action::Save, head, &label, '\u{e74e}', active, active) {
        s.link.tell(Command::Save { seconds: None, title: None });
    }
    let shorter = id("save last menu", 0);
    let quick = s.c.replay.quick_seconds();
    let spans = || {
        let mut items = vec![quick];
        if seconds != quick {
            items.push(seconds);
        }
        let rest = settings::lengths_up_to(seconds, quick);
        if rest.len() > items.len() {
            items.push(0); // menu separator
            items.extend(rest.into_iter().map(|(n, _)| n).filter(|&n| n != quick && n != seconds));
        }
        items
    };
    if arrow(ui, 0, tail, tr("Сохранить за период", "Save last…"), active, active) {
        let labels = spans()
            .into_iter()
            .map(|n| {
                if n == 0 {
                    "-".into()
                } else if n == seconds {
                    with_key(s, Action::Save, &i18n::save_last(n))
                } else if n == quick {
                    with_key(s, Action::SaveShort, &i18n::save_last(n))
                } else {
                    i18n::duration(n as u64)
                }
            })
            .collect();
        ui.open_menu(shorter, rect(tail.right() - 226., tail.y, 226., tail.h), labels, usize::MAX);
    }
    if let Some(n) = ui.chosen(shorter)
        && let Some(&seconds) = spans().get(n)
        && seconds > 0
        && active
    {
        s.link.tell(Command::Save { seconds: Some(seconds), title: None });
    }
}
fn record_button(ui: &mut Ui, s: &Shared, st: &Status, mut r: Rect, online: bool) {
    let (head, label, glyph) = if st.recording {
        let (head, tail) = split(ui, &mut r, false, online);
        let (glyph, hint) = if st.paused { ('\u{e768}', tr("Продолжить", "Resume")) } else { ('\u{e769}', tr("Пауза", "Pause")) };
        let key = id("action menu", 1);
        let t = hover(ui, key, tail, online);
        ui.c.icon(tail, glyph, Style::Icon, ui.t.text);
        ui.tip(key, t, tail, &with_key(s, Action::Pause, hint));
        if t.clicked {
            s.link.tell(Command::Pause);
        }
        (head, tr("Остановить", "Stop"), '\u{e71a}')
    } else {
        ui.c.fill(r, 9., ui.t.raised);
        (r, tr("Начать запись", "Start recording"), '\u{e7c8}')
    };
    if action(ui, s, Action::Record, head, label, glyph, online, false) {
        s.link.tell(Command::Record);
    }
}
