//! The first page: how the recorder is doing, and its most used buttons.

mod shots;
mod studio;
use crate::app::{Dialog, Go, Page, Shared};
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
    details: bool,
}

impl Home {
    pub fn page(&mut self, ui: &mut Ui, s: &mut Shared, r: Rect) {
        let dy = ui.begin_scroll(id("home scroll", 0), r, self.height);
        let status = s.status.clone();
        let width = (r.w - 74.).min(936.);
        // Always lay out the whole page, even if banners push it below
        // the fold. Limit drawing and hit testing with the viewport above.
        let mut area = rect(r.x + (r.w - width) / 2., r.y + 16. - dy, width, r.h + 720.);
        banners(ui, s, &mut area, status.as_ref());
        let list = s.library.list();
        let tail = if list.is_empty() { 0. } else { 80. };
        let h = if self.details { 454. } else { 384. };
        let headroom = (r.bottom() - 16. - dy - area.y - tail - h).max(0.);
        let above = (headroom * 0.48).round();
        area.take_top(above);
        let main = area.take_top(h).centred(652., h);
        self.studio(ui, s, status.as_ref(), main);
        area.take_top(headroom - above);
        if let Some(last) = list.first() {
            let block = area.take_top(80.).centred(main.w, 80.);
            recent(ui, s, last, block);
        }
        self.height = area.y + dy - r.y + 16.;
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
}

fn recent(ui: &mut Ui, s: &mut Shared, clip: &crate::library::Clip, mut r: Rect) {
    ui.c.hair(r.x, r.y, r.w, 0., ui.t.line);
    r.take_top(12.);
    let folder = r.take_right(40.).centred(36., 36.);
    if ui.icon_button(id("show recent", 0), folder, '\u{e838}', tr("Показать в папке", "Show in folder")) {
        clips::show_in_folder(&clip.path);
    }
    let all = r.take_right(139.).centred(132., 36.);
    if ui.button(id("all clips", 0), all, tr("Библиотека", "Library"), Some('\u{e8f1}'), Kind::Ghost) {
        s.go = Some(Go::Page(Page::Clips));
    }
    r.take_right(12.);
    let t = ui.control(id("latest file", 0), r);
    if t.hot || t.focused {
        ui.c.fill(r.pad(0., 4.), 8., ui.t.panel);
    }
    let picture = r.take_left(84.).centred(80., 45.);
    let mut duration = String::new();
    match s.thumbs.of(clip) {
        Some((Some(i), inside)) => {
            ui.c.image(i, picture, 5., 1.);
            if inside.seconds > 0. {
                duration = format!("  ·  {}", i18n::clock(inside.seconds));
            }
        }
        _ => ui.c.icon(picture, '\u{e8b2}', Style::IconLarge, ui.t.muted),
    }
    r.take_left(12.);
    let mut copy = r.centred(r.w - 4., 44.);
    let small = format!("{}{duration}  ·  {}", tr("Последний файл", "Latest"), i18n::bytes(clip.bytes));
    ui.text(copy.take_top(22.), &small, Style::Small, ui.t.muted);
    ui.text(copy, &clip.title, Style::Strong, if t.hot { ui.t.accent_text } else { ui.t.text });
    ui.tip(id("open latest", 0), t, copy, tr("Открыть в редакторе", "Open in editor"));
    if t.clicked {
        clips::open(s, clip);
    }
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

pub(crate) fn open_image(s: &Shared) {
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

fn displays_icon(c: &Canvas, r: Rect, ink: Colour) {
    let (x, y) = r.middle();
    c.stroke(rect(x - 9., y - 6., 11., 9.), 1.25, 1.2, ink);
    c.stroke(rect(x + 5., y - 7., 5., 12.), 1., 1.2, ink);
    c.line((x - 4., y + 3.), (x - 4., y + 6.), 1.2, ink);
    c.line((x - 7., y + 6.), (x - 1., y + 6.), 1.2, ink);
}
