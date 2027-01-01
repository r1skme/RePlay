//! The first page: how the recorder is doing, and its most used buttons.

use crate::app::{Go, Page, Shared};
use crate::canvas::*;
use crate::clips;
use crate::settings::{self, Section};
use crate::ui::*;
use replay_core::config::{Action, Run, Source};
use replay_core::ipc::{Command, Status};
use replay_core::{i18n, tr};

/// Degrees where the ring of the logo begins and ends.
const FROM: f32 = 62.0;
const TO: f32 = 388.0;

pub fn page(ui: &mut Ui, s: &mut Shared, r: Rect) {
    let width = (r.w - 64.0).min(1120.0);
    let mut area = rect(r.x + (r.w - width) / 2.0, r.y + 20.0, width, r.h - 20.0);
    let status = s.status.clone();
    banners(ui, s, &mut area, status.as_ref());
    let cards = (area.w - 3.0 * 16.0) / 4.0;
    let strip = cards * 9.0 / 16.0 + 92.0;
    let hero = (area.h - strip - 16.0).clamp(268.0, 340.0);
    let top = area.take_top(hero);
    let ring = (top.h / 2.0 - 22.0).min(132.0);
    let centre = (top.x + ring + 10.0, top.y + top.h / 2.0);
    circle(ui, s, status.as_ref(), centre, ring);
    let x = centre.0 + ring + 56.0;
    actions(ui, s, status.as_ref(), rect(x, top.y, top.right() - x, top.h));

    let list = s.library.list();
    let head = area.take_top(36.0);
    ui.text(head, tr("Последние клипы", "Latest clips"), Style::Heading, ui.t.text);
    let all = tr("Все клипы", "All clips");
    if !list.is_empty() && ui.link(id("all clips", 0), head.right() - ui.c.measure(all, Style::Body), head.y + 7.0, all) {
        s.go = Some(Go::Page(Page::Clips));
    }
    let row = area.take_top(strip);
    if list.is_empty() {
        let b = rect(row.x, row.y, row.w, (row.h - 20.0).clamp(80.0, 170.0));
        ui.c.stroke(b, 8.0, 1.0, ui.t.line);
        let key = s.key_of(Action::Save);
        let text = match (i18n::is_russian(), key.is_empty()) {
            (true, false) => format!("Сыграйте и нажмите {key} после хорошего момента. Клип появится здесь."),
            (false, false) => format!("Play, and press {key} after something good. The clip shows up here."),
            _ => tr("Здесь появятся сохранённые клипы.", "Saved clips show up here.").into(),
        };
        ui.c.text(b, &text, Style::Body, ui.t.muted, Align::Centre);
        return;
    }
    for (n, clip) in list.iter().take(4).enumerate() {
        clips::card(ui, s, clip, rect(row.x + n as f32 * (cards + 16.0), row.y, cards, cards * 9.0 / 16.0 + 48.0), None);
    }
}

fn banners(ui: &mut Ui, s: &mut Shared, area: &mut Rect, status: Option<&Status>) {
    let asked = s.link.seen.lock().unwrap().asked;
    if asked && status.is_none() {
        let text = tr("Рекордер не запущен, повтор и клавиши не работают.", "The recorder is not running. Replay and hotkeys don't work.");
        if banner(ui, 0, area, text, true, &[tr("Запустить", "Start")]) == Some(0) {
            (s.launch)(&["--engine".into()]);
        }
    }
    if let Some(n) = s.news.clone() {
        let text = format!("{} {}", tr("Вышла новая версия RePlay:", "There is a new version of RePlay:"), n.version);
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
        let text = if i18n::is_russian() { format!("В прошлый раз RePlay закрылся внезапно. Уцелело {length} повтора.") } else { format!("RePlay was closed suddenly last time. {length} of the replay are still there.") };
        match banner(ui, 2, area, &text, false, &[tr("Сохранить", "Save"), tr("Удалить", "Delete")]) {
            Some(0) => s.link.tell(Command::Recover { keep: true }),
            Some(1) => s.link.tell(Command::Recover { keep: false }),
            _ => {}
        }
    }
    if st.replay && !st.waiting && st.disk_free > 0 && st.disk_free < 3 << 30 {
        let text = format!("{}: {}", tr("На диске с клипами почти нет места, осталось", "The disk with the clips is almost full, left"), i18n::bytes(st.disk_free));
        banner(ui, 3, area, &text, true, &[]);
    }
    if !s.rivals.is_empty() {
        let names = s.rivals.join(", ");
        let text = if i18n::is_russian() { format!("Вместе с RePlay работает {names}. Два рекордера отнимают кадры дважды.") } else { format!("{names} runs as well. Two recorders cost frames twice.") };
        match banner(ui, 4, area, &text, false, &[tr("Закрыть их", "Close them"), tr("Оставить", "Keep")]) {
            Some(0) => {
                let names = std::mem::take(&mut s.rivals);
                s.aside(move || replay_engine::game::close_recorders(&names), |_, _| {});
            }
            Some(_) => s.rivals.clear(),
            None => {}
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

fn circle(ui: &mut Ui, s: &mut Shared, status: Option<&Status>, c: (f32, f32), radius: f32) {
    let t = ui.t;
    let width = radius * 0.12;
    let wanted = s.c.replay.seconds as f64;
    let empty = Status::default();
    let st = status.unwrap_or(&empty);
    let on = st.replay && status.is_some();
    ui.c.arc(c, radius, FROM, TO, width, if on { t.raised } else { t.panel.mix(t.raised, 0.6) }, false);
    let part = if on { (st.held_secs / wanted).clamp(0.0, 1.0) as f32 } else { 0.0 };
    let part = ui.ease(id("ring", 0), part);
    if part > 0.002 {
        ui.c.arc(c, radius, FROM, FROM + (TO - FROM) * part, width, t.accent, false);
        // The newest moment.
        let a = (FROM + (TO - FROM) * part - 90.0).to_radians();
        ui.c.disc((c.0 + radius * a.cos(), c.1 + radius * a.sin()), width * 0.5, t.accent);
    }
    let middle = rect(c.0 - radius, c.1 - radius, radius * 2.0, radius * 2.0);
    let line = |dy: f32, h: f32| rect(middle.x + 14.0, c.1 + dy, middle.w - 28.0, h);
    if st.recording {
        let blink = if st.paused { t.muted } else { t.red };
        let label = if st.paused { tr("пауза", "paused") } else { tr("запись", "recording") };
        let w = ui.c.measure(label, Style::SmallStrong);
        ui.c.disc((c.0 - w / 2.0 - 4.0, c.1 - 45.0), 4.0, blink);
        ui.c.text(line(-54.0, 18.0).moved(6.0, 0.0), label, Style::SmallStrong, blink, Align::Centre);
        ui.c.text(line(-34.0, 58.0), &i18n::clock(st.recorded_secs), Style::Huge, t.text, Align::Centre);
        ui.c.text(line(28.0, 20.0), &i18n::bytes(st.recorded_bytes), Style::Small, t.muted, Align::Centre);
        return;
    }
    if on && !st.waiting {
        ui.c.text(line(-40.0, 58.0), &i18n::clock(st.held_secs), Style::Huge, t.text, Align::Centre);
        let of = if i18n::is_russian() { format!("из {} повтора", i18n::duration(wanted as u64)) } else { format!("of {} replay", i18n::duration(wanted as u64)) };
        ui.c.text(line(22.0, 20.0), &of, Style::Small, t.muted, Align::Centre);
        return;
    }
    if on {
        ui.c.text(line(-22.0, 24.0), tr("Жду игру", "Waiting for a game"), Style::Heading, t.text, Align::Centre);
        ui.c.text(line(4.0, 20.0), tr("Повтор начнётся сам", "Replay starts by itself"), Style::Small, t.muted, Align::Centre);
        return;
    }
    let r = rect(c.0 - 62.0, c.1 - 62.0, 124.0, 124.0);
    let touch = ui.touch(id("switch on", 0), r);
    let hot = ui.ease(id("switch on", 0), if touch.hot { 1.0 } else { 0.0 });
    let core = t.muted.mix(t.accent, hot);
    ui.c.shape(&[(c.0 - 15.0, c.1 - 44.0), (c.0 + 24.0, c.1 - 20.0), (c.0 - 15.0, c.1 + 4.0)], core);
    ui.c.text(line(18.0, 20.0), tr("Повтор выключен", "Replay is off"), Style::Strong, t.text, Align::Centre);
    ui.c.text(line(38.0, 18.0), tr("нажмите, чтобы включить", "click to turn it on"), Style::Small, t.muted, Align::Centre);
    if touch.hot {
        ui.s.pointer = Pointer::Hand;
    }
    if touch.clicked {
        s.link.tell(Command::Replay);
    }
}

fn actions(ui: &mut Ui, s: &mut Shared, status: Option<&Status>, r: Rect) {
    let t = ui.t;
    let empty = Status::default();
    let st = status.unwrap_or(&empty);
    let active = status.is_some() && st.width > 0;
    let mut y = r.y + (r.h - 234.0) / 2.0;
    let title = if !st.game.is_empty() { st.game.clone() } else { tr("Рабочий стол", "Desktop").into() };
    ui.text(rect(r.x, y, r.w, 32.0), &title, Style::Title, t.text);
    y += 34.0;
    let about = if active {
        let how = if st.hardware { tr("видеокарта", "graphics card") } else { tr("процессор", "CPU") };
        format!("{}×{} · {} FPS · {}, {how} · {:.0} {}", st.width, st.height, st.fps, codec_name(&st.encoder), st.mbps, tr("Мбит/с", "Mbit/s"))
    } else {
        tr("Сейчас ничего не снимается", "Nothing is being filmed").into()
    };
    ui.text(rect(r.x, y, r.w, 20.0), &about, Style::Body, t.muted);
    y += 38.0;

    // Save
    let can = st.replay && st.held_secs > 0.5;
    let label = tr("Сохранить повтор", "Save replay");
    let w = ui.button_width(label, Some(' ')) + 8.0;
    let b = rect(r.x, y, w, 40.0);
    if ui.button_on(id("save", 0), b, label, Some('\u{E74E}'), Kind::Primary, can) {
        s.link.tell(Command::Save { seconds: None, title: None });
    }
    let mut x = b.right() + 12.0;
    x += hint(ui, s, Action::Save, x, b);
    for (n, seconds) in [15u32, 30, 60, 300, 1800].into_iter().filter(|x| *x < s.c.replay.seconds).take(3).enumerate() {
        let text = i18n::duration(seconds as u64);
        let w = ui.c.measure(&text, Style::Strong) + 22.0;
        if x + w > r.right() {
            break;
        }
        let c = rect(x, y + 4.0, w, 32.0);
        if ui.button_on(id("save some", n), c, &text, None, Kind::Plain, can) {
            s.link.tell(Command::Save { seconds: Some(seconds), title: None });
        }
        let touch = Touch { hot: c.has(ui.i.mouse) && ui.i.inside && ui.enabled, ..Default::default() };
        ui.tip(id("save some tip", n), touch, c, tr("Сохранить только последнее", "Save only the last part"));
        x += w + 6.0;
    }
    y += 52.0;

    // Record and the small things
    let label = if st.recording { tr("Остановить", "Stop") } else { tr("Начать запись", "Start recording") };
    let w = ui.button_width(tr("Начать запись", "Start recording"), Some(' ')) + 8.0;
    let b = rect(r.x, y, w, 40.0);
    if ui.button_on(id("record", 0), b, label, Some(if st.recording { '\u{E73B}' } else { '\u{E7C8}' }), Kind::Plain, status.is_some()) {
        s.link.tell(Command::Record);
    }
    let mut x = b.right() + 12.0;
    x += hint(ui, s, Action::Record, x, b);
    let mut small = |ui: &mut Ui, s: &mut Shared, n: usize, glyph: char, tip: &str, a: Action, lit: bool, c: Command| {
        let key = s.key_of(a);
        let tip = if key.is_empty() { tip.to_string() } else { format!("{tip}  ·  {key}") };
        if ui.icon_toggle(id("small", n), rect(x, y + 2.0, 36.0, 36.0), glyph, &tip, lit) {
            s.link.tell(c);
        }
        x += 40.0;
    };
    if st.recording {
        small(ui, s, 0, if st.paused { '\u{E768}' } else { '\u{E769}' }, if st.paused { tr("Продолжить", "Go on") } else { tr("Пауза", "Pause") }, Action::Pause, st.paused, Command::Pause);
    }
    small(ui, s, 1, '\u{E722}', tr("Скриншот", "Screenshot"), Action::Shot, false, Command::Shot { region: false });
    small(ui, s, 2, '\u{E7A8}', tr("Скриншот области", "Screenshot of a part"), Action::ShotRegion, false, Command::Shot { region: true });
    small(ui, s, 3, '\u{E7C1}', tr("Поставить метку", "Set a marker"), Action::Marker, false, Command::Marker { text: None });
    if s.c.audio.tracks.iter().any(|t| t.source == Source::Mic && t.on) {
        small(ui, s, 4, if st.mic_on { '\u{E720}' } else { '\u{F781}' }, if st.mic_on { tr("Выключить микрофон", "Mute the microphone") } else { tr("Включить микрофон", "Turn the microphone on") }, Action::Mic, st.mic_on, Command::Mic);
    }
    y += 58.0;

    // What it costs
    if status.is_none() {
        return;
    }
    let number = |v: f32| if i18n::is_russian() { format!("{v:.1}").replace('.', ",") } else { format!("{v:.1}") };
    let mut items = vec![(tr("Процессор", "CPU"), format!("{} %", number(st.cpu))), (tr("Память", "Memory"), i18n::bytes(st.memory))];
    if active {
        items.push((if st.on_disk { tr("Повтор на диске", "Replay on disk") } else { tr("Повтор в памяти", "Replay in memory") }, i18n::bytes(st.held_bytes)));
        items.push((tr("Потеряно кадров", "Frames lost"), if st.total > 0 && st.lost > 0 { format!("{} ({} %)", st.lost, number(st.lost as f32 * 100.0 / st.total as f32)) } else { "0".into() }));
    }
    let mut x = r.x;
    for (name, value) in items {
        let w = ui.c.measure(name, Style::Small).max(ui.c.measure(&value, Style::Strong)) + 1.0;
        if x + w > r.right() {
            break;
        }
        ui.text(rect(x, y, w, 16.0), name, Style::Small, t.muted);
        ui.text(rect(x, y + 17.0, w, 20.0), &value, Style::Strong, t.text);
        x += w + 28.0;
    }
}

/// The hotkey next to a button. Returns how much room it took.
fn hint(ui: &mut Ui, s: &Shared, a: Action, x: f32, b: Rect) -> f32 {
    let key = s.key_of(a);
    if key.is_empty() {
        return 0.0;
    }
    let w = ui.c.measure(&key, Style::Small) + 1.0;
    ui.text(rect(x, b.y, w, b.h), &key, Style::Small, ui.t.muted);
    w + 18.0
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
    let text = if i18n::is_russian() { format!("{key} в любой игре сохранит её последние минуты.") } else { format!("{key} keeps the last minutes of any game.") };
    ui.text(rect(r.x + 56.0, r.y + 28.0, r.w - 56.0, 20.0), &text, Style::Body, t.muted);
    let mut form = settings::Form::new(ui, r.x, r.y + 68.0, r.w);
    form.pick(id("welcome", 0), tr("Сколько хранить", "How much to keep"), "", &settings::lengths(), &mut s.c.replay.seconds);
    let runs = [(Run::Always, tr("Всегда", "Always").into()), (Run::InGame, tr("Только в играх", "Only in games").into())];
    form.pick(id("welcome", 1), tr("Когда работает повтор", "When replay runs"), "", &runs, &mut s.c.replay.run);
    if let Some(m) = s.c.audio.tracks.iter_mut().find(|t| t.source == Source::Mic) {
        form.toggle(id("welcome", 2), tr("Записывать мой голос", "Record my voice"), tr("Отдельной дорожкой, её можно убрать потом", "On a track of its own, so it can be left out later"), &mut m.on);
    }
    form.toggle(id("welcome", 3), tr("Запускать вместе с Windows", "Start with Windows"), "", &mut s.c.autostart);
    let done = tr("Готово", "Done");
    let w = ui.button_width(done, None) + 20.0;
    !ui.button(id("welcome", 4), rect(line.right() - w, line.y, w, line.h), done, None, Kind::Primary)
}
