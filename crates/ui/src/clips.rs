//! The library: every clip and screenshot, and what can be done with them.

use crate::app::{Dialog, Go, Shared};
use crate::canvas::*;
use crate::library::{Clip, Inside, Kind as File};
use crate::link::Outcome;
use crate::ui::*;
use replay_core::config::{Action, CodecWish, Container, Quality};
use replay_core::files::{self, Moment};
use replay_core::{i18n, paths, tr};
use std::path::{Path, PathBuf};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

#[derive(Default)]
pub struct Clips {
    search: String,
    game: Option<String>,
    kind: usize,
    order: usize,
    chosen: Vec<PathBuf>,
    last: usize,
}

const TEXT: f32 = 48.0;

impl Clips {
    pub fn page(&mut self, ui: &mut Ui, s: &mut Shared, r: Rect) {
        let t = ui.t;
        let all = s.library.list();
        self.chosen.retain(|p| all.iter().any(|c| c.path == *p));
        let mut area = r.pad(32.0, 0.0);
        let mut head = area.take_top(64.0).pad(0.0, 15.0);
        ui.field(id("search", 0), head.take_left(220.0), &mut self.search, tr("Найти", "Search"));
        head.take_left(10.0);
        let mut games: Vec<&str> = all.iter().map(|c| c.game.as_str()).filter(|g| !g.is_empty()).collect();
        games.sort_unstable();
        games.dedup();
        let names: Vec<String> = std::iter::once(tr("Все игры", "All games").to_string()).chain(games.iter().map(|g| g.to_string())).collect();
        let current = self.game.as_ref().and_then(|g| names.iter().position(|n| n == g)).unwrap_or(0);
        if let Some(n) = ui.dropdown(id("game", 0), head.take_left(190.0), &names, current) {
            self.game = (n > 0).then(|| names[n].clone());
        }
        head.take_left(10.0);
        let kinds = [tr("Всё", "All"), tr("Видео", "Videos"), tr("Скриншоты", "Screenshots")];
        let w = ui.segments_width(&kinds);
        if let Some(n) = ui.segments(id("kind", 0), head.take_left(w), &kinds, self.kind) {
            self.kind = n;
        }
        if ui.icon_button(id("open folder", 0), head.take_right(34.0), '\u{E838}', tr("Открыть папку", "Open the folder")) {
            let folder = s.c.output.folder.clone();
            let _ = std::fs::create_dir_all(&folder);
            launch(&folder);
        }
        head.take_right(6.0);
        let orders = [tr("Сначала новые", "Newest first").to_string(), tr("Сначала старые", "Oldest first").to_string(), tr("Сначала большие", "Largest first").to_string()];
        if let Some(n) = ui.dropdown(id("order", 0), head.take_right(170.0), &orders, self.order) {
            self.order = n;
        }

        let words: Vec<String> = self.search.to_lowercase().split_whitespace().map(String::from).collect();
        let mut list: Vec<&Clip> = all
            .iter()
            .filter(|c| self.game.as_ref().is_none_or(|g| *g == c.game))
            .filter(|c| self.kind == 0 || (self.kind == 1) == (c.kind == File::Video))
            .filter(|c| words.is_empty() || { let n = format!("{} {}", c.title, c.game).to_lowercase(); words.iter().all(|w| n.contains(w.as_str())) })
            .collect();
        match self.order {
            1 => list.reverse(),
            2 => list.sort_by_key(|c| std::cmp::Reverse(c.bytes)),
            _ => {}
        }
        if list.is_empty() {
            empty(ui, s, area, all.is_empty());
            return;
        }
        let bar = if self.chosen.is_empty() { None } else { Some(area.take_bottom(64.0)) };
        self.grid(ui, s, area, &list);
        if let Some(b) = bar {
            self.selection(ui, s, b, &all);
        } else if ui.enabled && !ui.is_editing() && ui.i.ctrl_key('A') {
            self.chosen = list.iter().map(|c| c.path.clone()).collect();
        }
        let _ = t;
    }

    fn grid(&mut self, ui: &mut Ui, s: &mut Shared, area: Rect, list: &[&Clip]) {
        let t = ui.t;
        const GAP: f32 = 16.0;
        let inner = area.w - 8.0;
        let columns = ((inner + GAP) / (238.0 + GAP)).floor().max(2.0) as usize;
        let w = (inner - GAP * (columns - 1) as f32) / columns as f32;
        let h = w * 9.0 / 16.0 + TEXT;
        // By size there are no days.
        let by_day = self.order != 2;
        let today = files::now();
        let mut places = Vec::with_capacity(list.len());
        let mut heads = Vec::new();
        let (mut y, mut column) = (0.0, 0);
        let mut day = None;
        for (n, c) in list.iter().enumerate() {
            let d = (c.when.year, c.when.month, c.when.day);
            if by_day && day != Some(d) {
                if column > 0 {
                    y += h + GAP;
                    column = 0;
                }
                day = Some(d);
                heads.push((y, n));
                y += 36.0;
            }
            places.push((column as f32 * (w + GAP), y));
            column += 1;
            if column == columns {
                column = 0;
                y += h + GAP;
            }
        }
        if column > 0 {
            y += h + GAP;
        }
        let wide = rect(area.x - 8.0, area.y, area.w + 32.0, area.h);
        let moved = ui.begin_scroll(id("clips", 0), wide, y + 8.0);
        for (at, n) in heads {
            let hy = area.y + at - moved;
            if hy > area.y - 40.0 && hy < area.bottom() {
                ui.text(rect(area.x, hy, area.w, 28.0), &day_name(&list[n].when, &today), Style::Strong, t.muted);
            }
        }
        for (n, (c, p)) in list.iter().zip(&places).enumerate() {
            let b = rect(area.x + p.0, area.y + p.1 - moved, w, h);
            if b.bottom() < area.y || b.y > area.bottom() {
                continue;
            }
            let mut on = self.chosen.contains(&c.path);
            let was = on;
            card(ui, s, c, b, Some((&mut on, !self.chosen.is_empty())));
            if on != was {
                if ui.i.shift && !self.chosen.is_empty() {
                    let (a, b) = (self.last.min(n), self.last.max(n).min(list.len() - 1));
                    for c in &list[a..=b] {
                        if !self.chosen.contains(&c.path) {
                            self.chosen.push(c.path.clone());
                        }
                    }
                } else if on {
                    self.chosen.push(c.path.clone());
                } else {
                    self.chosen.retain(|p| *p != c.path);
                }
                self.last = n;
                ui.s.again = true;
            }
        }
        ui.end_scroll();
    }

    fn selection(&mut self, ui: &mut Ui, s: &mut Shared, r: Rect, all: &[Clip]) {
        let t = ui.t;
        ui.c.hair(r.x - 32.0, r.y, r.w + 64.0, 0.0, t.line);
        let picked: Vec<&Clip> = self.chosen.iter().filter_map(|p| all.iter().find(|c| c.path == *p)).collect();
        let bytes: u64 = picked.iter().map(|c| c.bytes).sum();
        let text = format!("{} · {}", i18n::count(picked.len() as u64, ["файл", "файла", "файлов"], ["file", "files"]), i18n::bytes(bytes));
        let mut line = r.pad(0.0, 15.0);
        ui.text(line, &text, Style::Strong, t.text);
        let mut done = false;
        if ui.icon_button(id("choose none", 0), line.take_right(34.0), '\u{E711}', tr("Снять выделение", "Clear the selection")) || (ui.enabled && ui.i.key(VK_ESCAPE)) {
            done = true;
        }
        line.take_right(8.0);
        let label = tr("Удалить", "Delete");
        let w = ui.button_width(label, Some(' '));
        if ui.button(id("choose delete", 0), line.take_right(w), label, Some('\u{E74D}'), Kind::Danger) || (ui.enabled && ui.i.key(VK_DELETE)) {
            delete(s, self.chosen.clone());
        }
        line.take_right(8.0);
        let label = tr("Скопировать", "Copy");
        let w = ui.button_width(label, Some(' '));
        if ui.button(id("choose copy", 0), line.take_right(w), label, Some('\u{E8C8}'), Kind::Plain) {
            copy_files(s, self.chosen.clone());
            done = true;
        }
        // In the order in which they happened.
        let mut videos: Vec<&&Clip> = picked.iter().filter(|c| c.kind == File::Video).collect();
        videos.sort_by_key(|c| c.changed);
        let videos: Vec<PathBuf> = videos.iter().map(|c| c.path.clone()).collect();
        if !videos.is_empty() {
            line.take_right(8.0);
            let label = tr("Смонтировать", "Edit together");
            let w = ui.button_width(label, Some(' '));
            if ui.button(id("choose edit", 0), line.take_right(w), label, Some('\u{E8C6}'), Kind::Primary) {
                s.go = Some(Go::Edit(videos.clone()));
                done = true;
            }
            line.take_right(8.0);
            let label = tr("Нарезать лучшее", "Cut the best");
            let w = ui.button_width(label, Some(' '));
            let b = line.take_right(w);
            if ui.button(id("choose best", 0), b, label, Some('\u{E7C1}'), Kind::Plain) {
                s.go = Some(Go::Montage(videos));
                done = true;
            }
            let touch = Touch { hot: b.has(ui.i.mouse) && ui.i.inside && ui.enabled, ..Default::default() };
            ui.tip(id("best tip", 0), touch, b, tr("Оставить моменты вокруг меток и склеить их", "Keep what is around the markers, and join it"));
        }
        if done {
            self.chosen.clear();
        }
    }
}

fn empty(ui: &mut Ui, s: &Shared, r: Rect, none: bool) {
    if !s.library.is_ready() {
        return;
    }
    let t = ui.t;
    let c = (r.x + r.w / 2.0, r.y + r.h / 2.0 - 60.0);
    ui.c.logo(c, 34.0, t.raised.mix(t.muted, 0.3), t.raised.mix(t.muted, 0.3));
    let (title, text) = if none {
        let key = s.key_of(Action::Save);
        let text = if i18n::is_russian() { format!("{key} сохраняет последние минуты игры, {} делает скриншот.", s.key_of(Action::Shot)) } else { format!("{key} saves the last minutes of a game, {} takes a screenshot.", s.key_of(Action::Shot)) };
        (tr("Клипов пока нет", "No clips yet"), text)
    } else {
        (tr("Ничего не нашлось", "Nothing was found"), tr("Попробуйте другое слово или игру.", "Try another word or another game.").to_string())
    };
    ui.c.text(rect(r.x, c.1 + 52.0, r.w, 24.0), title, Style::Heading, t.text, Align::Centre);
    ui.c.text(rect(r.x, c.1 + 78.0, r.w, 20.0), &text, Style::Body, t.muted, Align::Centre);
}

pub fn day_name(d: &Moment, today: &Moment) -> String {
    let months_ru = ["января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря"];
    let months = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let number = |m: &Moment| days(m.year as i64, m.month as i64, m.day as i64);
    match number(today) - number(d) {
        0 => return tr("Сегодня", "Today").into(),
        1 => return tr("Вчера", "Yesterday").into(),
        _ => {}
    }
    let m = (d.month.clamp(1, 12) - 1) as usize;
    let year = if d.year == today.year { String::new() } else { format!(" {}", d.year) };
    if i18n::is_russian() { format!("{} {}{year}", d.day, months_ru[m]) } else { format!("{} {}{year}", months[m], d.day) }
}

/// Days since some day long ago.
fn days(y: i64, m: i64, d: i64) -> i64 {
    let (y, m) = if m < 3 { (y - 1, m + 9) } else { (y, m - 3) };
    365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d
}

/// One clip: its picture, name and date. With `select` it can be chosen: whether it is, and whether others are.
pub fn card(ui: &mut Ui, s: &mut Shared, c: &Clip, r: Rect, select: Option<(&mut bool, bool)>) {
    let t = ui.t;
    let key = c.key;
    let picture = rect(r.x, r.y, r.w, r.w * 9.0 / 16.0);
    let on = select.as_ref().is_some_and(|x| *x.0);
    // Small buttons lie on top, so they are asked first.
    let more = rect(picture.right() - 36.0, picture.y + 6.0, 30.0, 30.0);
    let tick = rect(picture.x + 8.0, picture.y + 8.0, 24.0, 24.0);
    let over = ui.enabled && ui.i.inside && r.has(ui.i.mouse);
    let menu_open = s.menu.as_ref().is_some_and(|m| m.key == key) && ui.s.has_popup();
    let (more_touch, tick_touch) = (ui.touch(key ^ 1, more), if select.is_some() { ui.touch(key ^ 2, tick) } else { Touch::default() });
    let touch = if more_touch.hot || tick_touch.hot { Touch::default() } else { ui.touch(key, r) };
    let h = ui.ease(key, if over || menu_open { 1.0 } else { 0.0 });

    ui.c.fill(picture, 8.0, t.panel);
    let found = s.thumbs.of(c);
    let inside = found.as_ref().map_or(Inside::default(), |f| f.1);
    match found {
        Some((Some(i), _)) => ui.c.image(i, picture, 8.0, 1.0),
        Some((None, _)) => ui.c.icon(picture, '\u{E8B2}', Style::IconLarge, t.muted.fade(0.5)),
        None => {}
    }
    let shade = hex(0x0B0C0D);
    if h > 0.0 {
        ui.c.fill(picture, 8.0, shade.fade(0.28 * h));
        let m = picture.middle();
        if c.kind == File::Video && !more_touch.hot && !tick_touch.hot {
            ui.c.disc(m, 20.0, shade.fade(0.62 * h));
            ui.c.shape(&[(m.0 - 5.5, m.1 - 8.5), (m.0 + 9.0, m.1), (m.0 - 5.5, m.1 + 8.5)], hex(0xFFFFFF).fade(h));
        }
        ui.c.fill(more, 6.0, shade.fade(if more_touch.hot { 0.85 } else { 0.6 } * h));
        ui.c.icon(more, '\u{E712}', Style::Icon, hex(0xFFFFFF).fade(h));
    }
    if let Some((_, any)) = &select
        && (over || on || *any)
    {
        ui.c.fill(tick, 6.0, if on { t.accent } else { shade.fade(0.6) });
        if on {
            ui.c.icon(tick, '\u{E73E}', Style::IconSmall, t.on_accent);
        } else {
            ui.c.stroke(tick.inset(4.0), 3.0, 1.5, hex(0xFFFFFF).fade(0.9));
        }
    }
    let badge = match c.kind {
        File::Video if inside.seconds > 0.0 => i18n::clock(inside.seconds.round()),
        File::Picture if inside.width > 0 => format!("{}×{}", inside.width, inside.height),
        _ => String::new(),
    };
    if !badge.is_empty() {
        let w = ui.c.measure(&badge, Style::SmallStrong) + 12.0;
        let b = rect(picture.right() - w - 6.0, picture.bottom() - 26.0, w, 20.0);
        ui.c.fill(b, 4.0, shade.fade(0.74));
        ui.c.text(b, &badge, Style::SmallStrong, hex(0xFFFFFF), Align::Centre);
    }
    if inside.markers > 0 {
        let b = rect(picture.x + 6.0, picture.bottom() - 26.0, 36.0, 20.0);
        ui.c.fill(b, 4.0, shade.fade(0.74));
        ui.c.icon(rect(b.x + 4.0, b.y, 14.0, b.h), '\u{E7C1}', Style::IconSmall, t.accent);
        ui.c.text(rect(b.x + 18.0, b.y, 16.0, b.h), &inside.markers.to_string(), Style::SmallStrong, hex(0xFFFFFF), Align::Centre);
    }
    if on {
        ui.c.stroke(picture, 8.0, 2.0, t.accent);
    }
    ui.text(rect(r.x + 1.0, picture.bottom() + 7.0, r.w - 2.0, 20.0), &c.title, Style::Strong, t.text);
    let today = files::now();
    let day = day_name(&c.when, &today);
    let about = format!("{day}, {}:{:02} · {}", c.when.hour, c.when.minute, i18n::bytes(c.bytes));
    ui.text(rect(r.x + 1.0, picture.bottom() + 26.0, r.w - 2.0, 18.0), &about, Style::Small, t.muted);

    if touch.hot || more_touch.hot || tick_touch.hot {
        ui.s.pointer = Pointer::Hand;
    }
    if more_touch.clicked || touch.right {
        let from = if touch.right { rect(ui.i.mouse.0, ui.i.mouse.1, 230.0, 0.0) } else { rect(more.right() - 230.0, more.y, 230.0, more.h) };
        let items = items(s, c);
        s.menu = Some(c.clone());
        ui.open_menu(id("clip menu", 0), from, items.iter().map(|i| i.1.to_string()).collect(), usize::MAX);
    }
    if let Some((on, any)) = select
        && (tick_touch.clicked || (touch.clicked && (any || ui.i.ctrl)))
    {
        *on = !*on;
    } else if touch.clicked {
        open(s, c);
    }
}

fn open(s: &mut Shared, c: &Clip) {
    match c.kind {
        File::Video => s.go = Some(Go::Edit(vec![c.path.clone()])),
        File::Picture => crate::annotate::launch(&c.path),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Edit,
    Play,
    Copy,
    Small,
    Discord,
    Show,
    Rename,
    Delete,
    Line,
}

fn items(s: &Shared, c: &Clip) -> Vec<(Item, &'static str)> {
    let video = c.kind == File::Video;
    let mut list = Vec::new();
    if video {
        list.push((Item::Edit, tr("Смонтировать", "Edit")));
    } else {
        list.push((Item::Edit, tr("Разметить снимок", "Annotate screenshot")));
    }
    list.push((Item::Play, tr("Открыть в другой программе", "Open in another program")));
    list.push((Item::Copy, tr("Скопировать", "Copy")));
    if video {
        list.push((Item::Small, tr("Скопировать для Discord", "Copy for Discord")));
    }
    if replay_integrations::discord::webhook(&s.c.share.discord).is_some() {
        list.push((Item::Discord, tr("Отправить в Discord", "Send to Discord")));
    }
    list.extend([(Item::Line, "-"), (Item::Show, tr("Показать в папке", "Show in folder")), (Item::Rename, tr("Переименовать", "Rename")), (Item::Delete, tr("Удалить", "Delete"))]);
    list
}

/// Does what was taken from the menu of a clip.
pub fn menu(ui: &mut Ui, s: &mut Shared) {
    let Some(n) = ui.chosen(id("clip menu", 0)) else { return };
    let Some(c) = s.menu.take() else { return };
    let Some((item, _)) = items(s, &c).get(n).copied() else { return };
    match item {
        Item::Edit => open(s, &c),
        Item::Play => launch(&c.path),
        Item::Copy => copy_file(s, &c.path),
        Item::Small => small_copy(s, c.path, c.title),
        Item::Discord => to_discord(s, c),
        Item::Show => reveal(s, &c.path),
        Item::Rename => {
            let name = c.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            s.dialog = Some(Dialog::Rename { clip: Box::new(c), name });
        }
        Item::Delete => delete(s, vec![c.path]),
        Item::Line => {}
    }
}

/// Opens a file, a folder or a page with the program that Windows has for it.
pub fn launch(path: &Path) {
    unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
}

pub fn reveal(s: &mut Shared, path: &Path) {
    let path = path.to_path_buf();
    s.aside(
        move || unsafe {
            let list = ILCreateFromPathW(&HSTRING::from(path.as_path()));
            if !list.is_null() {
                let _ = SHOpenFolderAndSelectItems(list, None, 0);
                ILFree(Some(list));
            }
        },
        |_, _| {},
    );
}

pub fn copy_file(s: &mut Shared, path: &Path) {
    copy_files(s, vec![path.to_path_buf()]);
}

fn copy_files(s: &mut Shared, list: Vec<PathBuf>) {
    match replay_engine::picture::copy_files(&list) {
        Ok(()) => s.say(tr("Скопировано. Вставьте в чат через Ctrl+V", "Copied. Paste it into a chat with Ctrl+V")),
        Err(e) => s.complain(e.message()),
    }
}

pub fn rename(s: &mut Shared, c: &Clip, name: &str) {
    let name = files::clean(name);
    let extension = c.path.extension().unwrap_or_default().to_string_lossy().into_owned();
    let to = c.path.with_file_name(format!("{name}.{extension}"));
    if to == c.path {
        return;
    }
    // Another spelling of the same name is still the same file.
    let same = to.to_string_lossy().to_lowercase() == c.path.to_string_lossy().to_lowercase();
    if to.exists() && !same {
        return s.complain(tr("Такой файл уже есть", "There is such a file already"));
    }
    let src_mouse=replay_core::guide::sidecar(&c.path);
    let dst_mouse=replay_core::guide::sidecar(&to);
    if !same && dst_mouse.exists() { return s.complain(tr("Для этого имени уже есть данные курсора","Mouse data already exists for this name")); }
    if let Err(e)=std::fs::rename(&c.path,&to) { return s.complain(e.to_string()); }
    if src_mouse.is_file() && let Err(e)=std::fs::rename(&src_mouse,&dst_mouse) {
        let _=std::fs::rename(&to,&c.path);
        s.complain(e.to_string());
    }
    s.refresh();
}

/// Moves files into the recycle bin, after a question.
pub fn delete(s: &mut Shared, list: Vec<PathBuf>) {
    let text = if list.len() == 1 {
        list[0].file_name().unwrap_or_default().to_string_lossy().into_owned()
    } else {
        i18n::count(list.len() as u64, ["файл", "файла", "файлов"], ["file", "files"])
    };
    let mouse: Vec<_> = list.iter().map(|p|replay_core::guide::sidecar(p)).filter(|p|p.is_file()).collect();
    let mut list=list;
    let mut text=text;
    if !mouse.is_empty() {
        text.push_str(tr("\nДанные курсора этих клипов тоже попадут в корзину.", "\nThe associated mouse tracks will go to the recycle bin too."));
        list.extend(mouse);
    }
    s.dialog = Some(Dialog::Ask {
        title: tr("Удалить в корзину?", "Move to the recycle bin?").into(),
        text,
        button: tr("Удалить", "Delete").into(),
        danger: true,
        act: Some(Box::new(move |s| {
            let gone = list.clone();
            s.aside(
                move || recycle(&list),
                move |s, done| {
                    if done {
                        s.library.forget(&gone);
                    } else {
                        s.complain(tr("Не всё удалось удалить. Возможно, файл открыт", "Not everything was deleted. A file may be open"));
                    }
                    s.refresh();
                },
            );
        })),
    });
}

fn recycle(list: &[PathBuf]) -> bool {
    let mut names: Vec<u16> = Vec::new();
    for p in list {
        use std::os::windows::ffi::OsStrExt;
        names.extend(p.as_os_str().encode_wide().chain([0]));
    }
    names.push(0);
    let mut what = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(names.as_ptr()),
        // A drive without a recycle bin still asks before it deletes for good.
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING).0 as u16,
        ..Default::default()
    };
    unsafe { SHFileOperationW(&mut what) == 0 && !what.fAnyOperationsAborted.as_bool() }
}

/// Where small copies lie for a day.
pub fn share_folder() -> PathBuf {
    paths::cache().join("share")
}

pub fn clean_shared() {
    for e in std::fs::read_dir(share_folder()).into_iter().flatten().flatten() {
        let old = e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|a| a.as_secs() > 24 * 3600));
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// A file that fits into the limit: the clip itself, or a smaller copy of it.
pub fn make_small(path: &Path, title: &str, limit_mb: u32, progress: crate::link::Progress) -> Result<PathBuf, String> {
    let most = limit_mb as u64 * 1_000_000;
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    let info = replay_av::Reader::open(path).map_err(|e| e.to_string())?.info().clone();
    // Chats only play what every phone can.
    if size <= most && info.codec == "H.264" && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp4")) {
        return Ok(path.into());
    }
    let folder = share_folder();
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    clean_shared();
    let kbps = if info.seconds > 180.0 { 64 } else { 96 };
    let bits = most as f64 * 7.7 / info.seconds.max(1.0) - kbps as f64 * 1000.0;
    let (size, fps) = replay_av::size_for_bits((info.width, info.height), info.rate(), bits.max(1.0));
    let to = files::free(&folder, &files::clean(title), "mp4");
    let r = replay_av::Render { effects: Default::default(),
        parts: vec![replay_av::Part { path: path.into(), from: 0.0, to: info.seconds, speed: 1.0 }],
        to: to.clone(),
        container: Container::Mp4,
        size,
        fps: rate(fps),
        shape: replay_av::Shape::Bars,
        codec: CodecWish::H264,
        quality: Quality::High,
        most_bytes: most,
        gains: Vec::new(),
        kbps,
        fade: 0.0,
        vendor: vendor(),
    };
    replay_engine::gpu::editing::render(&r, progress).map_err(|e| e.to_string())?;
    Ok(to)
}

/// A number of pictures per second as a fraction.
pub fn rate(fps: f64) -> (u32, u32) {
    let whole = fps.round();
    if (fps - whole).abs() < 0.01 { (whole.max(1.0) as u32, 1) } else { ((fps * 1001.0).round().max(1.0) as u32, 1001) }
}

/// The card that encodes, because every vendor has an encoder of its own.
pub fn vendor() -> u32 {
    static VENDOR: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *VENDOR.get_or_init(|| replay_engine::gpu::Gpu::open(replay_engine::gpu::main_monitor()).map_or(0, |g| g.vendor))
}

fn small_copy(s: &mut Shared, path: PathBuf, title: String) {
    let limit = s.c.share.limit_mb;
    s.jobs.add(tr("Копия для Discord", "Copy for Discord"), move |progress| {
        let small = make_small(&path, &title, limit, progress)?;
        replay_engine::picture::copy_files(std::slice::from_ref(&small)).map_err(|e| e.message())?;
        let size = std::fs::metadata(&small).map_or(0, |m| m.len());
        Ok(Outcome { text: format!("{} ({})", tr("Скопировано, вставьте в чат", "Copied, paste it into a chat"), i18n::bytes(size)), path: Some(small) })
    });
}

fn to_discord(s: &mut Shared, c: Clip) {
    let (url, limit) = (s.c.share.discord.clone(), s.c.share.limit_mb);
    s.jobs.add(tr("Отправка в Discord", "Sending to Discord"), move |progress| {
        let file = match c.kind {
            File::Video => make_small(&c.path, &c.title, limit, &mut |p| progress(p * 0.7))?,
            File::Picture => c.path.clone(),
        };
        replay_integrations::discord::send(&url, &file, &c.title, |p| progress(0.7 + p * 0.3)).map_err(|e| e.to_string())?;
        Ok(Outcome { text: tr("Отправлено в Discord", "Sent to Discord").into(), path: None })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_have_names() {
        let day = |year, month, day| Moment { year, month, day, hour: 1, minute: 2, second: 3, milli: 0 };
        let today = day(2026, 3, 1);
        assert_eq!(day_name(&today, &today), "Today");
        assert_eq!(day_name(&day(2026, 2, 28), &today), "Yesterday");
        assert_eq!(day_name(&day(2026, 2, 27), &today), "February 27");
        assert_eq!(day_name(&day(2024, 2, 29), &today), "February 29 2024");
        assert_eq!(days(2024, 3, 1) - days(2024, 2, 28), 2);
        assert_eq!(days(2026, 1, 1) - days(2025, 12, 31), 1);
    }

    #[test]
    fn odd_rates_stay_exact() {
        assert_eq!(rate(60.0), (60, 1));
        assert_eq!(rate(59.94005994), (60000, 1001));
        assert_eq!(rate(23.976023976), (24000, 1001));
    }
}
