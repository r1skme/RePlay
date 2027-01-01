//! Native command search. Reuse the settings index and the library's
//! precomputed names. No filesystem access, searches or timers while closed.
use super::*;
use crate::library::Kind as File;
use crate::settings::navigation::{self, Hit};
use replay_core::config::Action;
use replay_core::ipc::ShotMode;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Clone)]
enum Task {
    Open(bool),
    Review,
    Displays,
    Help,
    Mini,
    Project,
    SaveProject,
    Choose(bool),
    Export,
    Frame,
    Capture(ShotMode),
    Qr,
    Folder,
    Queue,
    Page(Page),
    Setting(Hit),
    Clip(Box<Clip>),
    SaveReplay(u32),
    Marker,
    Record(bool),
    Pause(bool),
}
struct Row {
    icon: char,
    title: String,
    context: String,
    task: Task,
    rank: usize,
}
#[derive(Default)]
pub struct Find {
    query: String,
    rows: Vec<Row>,
    cursor: usize,
    loaded: bool,
    offset: f32,
}

fn choices(m: &Main, query: &str) -> Vec<Row> {
    let norm = |s: &str| s.to_lowercase().replace('ё', "е");
    let q = norm(query.trim());
    let terms: Vec<_> = q.split_whitespace().collect();
    let matches = |text: &str| terms.iter().all(|w| text.contains(w));
    let mut out = vec![];
    let mut add = |task, icon, ru: &str, en: &str, tags: &str, context: &str| {
        if q.is_empty() || matches(&norm(&format!("{ru} {en} {tags} {context}"))) {
            let title = tr(ru, en);
            let rank = if !q.is_empty() && norm(title).starts_with(&q) { 0 } else { 1 };
            out.push(Row { icon, title: title.into(), context: context.into(), task, rank });
        }
    };
    let shot = tr("Снимки", "Screenshots");
    let edit = tr("Монтаж", "Editor");
    let tool = tr("Инструменты", "Tools");
    let lib = tr("Библиотека", "Library");
    if !m.editor.parts().is_empty() && m.page == Page::Editor {
        add(Task::Export, '\u{e74e}', "Экспортировать видео", "Export video", "экспорт рендер сохранить ролик export render", "Ctrl+E");
        add(Task::SaveProject, '\u{e792}', "Сохранить проект", "Save project", "решения монтаж сохранить черновик проект clip", "Ctrl+S");
        add(Task::Choose(false), '\u{e838}', "Экспортировать как…", "Export as…", "имя папка экспорт видео gif save file", "Ctrl+Shift+E");
        add(Task::Choose(true), '\u{e838}', "Сохранить проект как…", "Save project as…", "имя папка проект копия монтаж project copy", "Ctrl+Shift+S");
        add(Task::Frame, '\u{e722}', "Сохранить кадр в PNG", "Save frame as PNG", "фотография текущий кадр снимок snapshot still screenshot", "Ctrl+P");
    }
    add(
        Task::Open(false),
        '\u{e8b7}',
        "Открыть видео для монтажа",
        "Open videos for editing",
        "импорт добавить clip видео несколько склеить join movie open mp4 mkv mov webm",
        edit,
    );
    add(
        Task::Review,
        '\u{e70f}',
        "Разметить изображение",
        "Annotate image",
        "стрелки текст размытие скрыть мозаика картинки фото обрезать blur crop draw arrows redact picture screenshot",
        shot,
    );
    add(
        Task::Open(true),
        '\u{e91b}',
        "Коллаж, сравнение и размер снимков",
        "Combine, compare or resize images",
        "склеить объединить снимки изображения картинки формат размер сжать пакетно оформить превратить jpg jpeg png rotate convert resize collage batch",
        shot,
    );
    add(Task::Project, '\u{e8e5}', "Открыть проект", "Open a project", "replay json load монтаж", edit);
    let status = m.s.status.as_ref();
    let key = |a, fallback: &str| {
        let key = m.s.key_of(a);
        if key.is_empty() { fallback.to_owned() } else { key }
    };
    if let Some(st) = status {
        if st.replay && st.held_secs > 0. {
            let replay = &m.s.c.replay;
            for (action, seconds) in [(Action::Save, replay.seconds), (Action::SaveShort, replay.quick_seconds())] {
                if action == Action::SaveShort && seconds == replay.seconds {
                    continue;
                }
                let title = replay_core::i18n::save_last(seconds);
                add(
                    Task::SaveReplay(seconds),
                    '\u{e74e}',
                    &title,
                    &title,
                    "сохранить повтор буфер клип минута последний момент save replay rewind clip",
                    &key(action, tr("Повторы", "Replay")),
                );
            }
        }
        if st.recording || st.replay {
            add(Task::Marker, '\u{e7c1}', "Поставить метку", "Add marker", "маркер закладка bookmark highlight", &key(Action::Marker, edit));
        }
        if st.recording {
            let (ru, en) = if st.paused {
                ("Продолжить запись", "Resume recording")
            } else {
                ("Приостановить запись", "Pause recording")
            };
            add(Task::Pause(st.paused), '\u{e769}', ru, en, "пауза видео", &key(Action::Pause, tr("Запись", "Recording")));
            add(
                Task::Record(true),
                '\u{e71a}',
                "Завершить запись",
                "Stop recording",
                "остановить сохранить видео finish video",
                &key(Action::Record, tr("Запись", "Recording")),
            );
        } else {
            add(
                Task::Record(false),
                '\u{e7c8}',
                "Начать запись",
                "Start recording",
                "записать видео record rec",
                &key(Action::Record, tr("Запись", "Recording")),
            );
        }
    }
    add(Task::Folder, '\u{e838}', "Открыть папку библиотеки", "Open library folder", "где файлы записи видео проводник explorer", lib);
    add(Task::Queue, '\u{e81c}', "Сообщения и задачи", "Messages and jobs", "очередь прогресс экспорт загрузка ошибки jobs queue", "Ctrl+J");
    for (mode, a, g, ru, en, tags) in [
        (ShotMode::Area, Action::ShotRegion, '\u{e7a8}', "Выделить область", "Capture area", "регион фрагмент экрана capture region"),
        (ShotMode::Markup, Action::ShotMarkup, '\u{e70f}', "Снять и разметить", "Capture and annotate", "скриншот редактор снимок edit annotate arrows"),
        (
            ShotMode::Text,
            Action::ShotText,
            '\u{e8d3}',
            "Распознать текст или QR",
            "Read text or QR",
            "ocr распознавание с экрана извлечь текст код qr-code reader",
        ),
        (
            ShotMode::Ruler,
            Action::ShotRuler,
            '\u{e8f0}',
            "Экранная линейка",
            "Screen ruler",
            "размер измерить пиксель линейка замер расстояние ширина высота ruler measure pixels",
        ),
        (ShotMode::Colour, Action::ShotColour, '\u{ef3c}', "Палитра с экрана", "Screen colour picker", "пипетка цвет контраст hex rgb hsl color palette"),
        (ShotMode::Gif, Action::ShotGif, '\u{e714}', "Записать GIF с экрана", "Record screen GIF", "гиф анимация запись области gif animated capture"),
        (ShotMode::Scroll, Action::ShotScroll, '\u{e74b}', "Снимок с прокруткой", "Scrolling capture", "длинный скриншот страница прокрутка scroll"),
        (ShotMode::Pin, Action::ShotPin, '\u{e718}', "Закрепить область поверх окон", "Pin a region on top", "поверх окон картинка pin always top"),
        (ShotMode::Window, Action::ShotWindow, '\u{e737}', "Снимок активного окна", "Capture active window", "скриншот окно приложение"),
        (ShotMode::All, Action::ShotAll, '\u{e7f4}', "Снимок всех мониторов", "Capture all monitors", "экраны рабочий стол скриншот displays desktop"),
        (ShotMode::Screen, Action::Shot, '\u{e7f4}', "Снимок экрана", "Capture screen", "скриншот screenshot"),
        (ShotMode::Again, Action::ShotRepeat, '\u{e777}', "Повторить последнюю область", "Repeat last region", "снова фрагмент область скриншот"),
    ] {
        let group = if matches!(mode, ShotMode::Colour | ShotMode::Ruler | ShotMode::Gif) { tool } else { shot };
        add(Task::Capture(mode), g, ru, en, tags, &key(a, group));
    }
    add(
        Task::Mini,
        '\u{e8a7}',
        "Мини-панель поверх окон",
        "Floating mini controls",
        "мини компактное окно мини режим всегда сверху панель виджет compact mini controls widget always on top",
        "Ctrl+M",
    );
    add(
        Task::Help,
        '\u{e897}',
        "Быстрая справка",
        "Quick reference",
        "справка помощь обучение сочетания горячие клавиши hotkey shortcuts keyboard help F1",
        "F1",
    );
    add(
        Task::Displays,
        '\u{e7f4}',
        "Выбрать экраны для записи",
        "Select recording displays",
        "источник экраны мониторы сразу несколько по отдельности screen display monitors multiple",
        tr("Запись", "Recording"),
    );
    add(Task::Qr, '\u{ed14}', "Создать QR-код", "Create QR code", "код генератор ссылка qr barcode", tool);
    add(Task::Page(Page::Home), '\u{e80f}', "Главная", "Home", "запись", "Ctrl+1");
    add(Task::Page(Page::Clips), '\u{e8b9}', "Библиотека", "Library", "мои избранное файлы клипы поиск tags favorites", "Ctrl+2");
    add(Task::Page(Page::Editor), '\u{e8c6}', "Монтаж", "Editor", "timeline", "Ctrl+3");
    add(Task::Page(Page::Settings), '\u{e713}', "Настройки", "Settings", "параметры", "Ctrl+4");
    if !q.is_empty() {
        for hit in navigation::matches(&q) {
            let (_, icon, name) = navigation::sections()[hit.section as usize];
            out.push(Row {
                icon,
                title: hit.label.into(),
                context: format!("{}  /  {name}", tr("Настройки", "Settings")),
                task: Task::Setting(hit),
                rank: if norm(hit.label).starts_with(&q) { 0 } else { 2 },
            });
        }
        let list = m.s.library.list();
        let catalog = &m.s.library.catalog;
        for clip in list
            .iter()
            .filter(|clip| {
                if matches(&clip.search) {
                    return true;
                }
                if !catalog.has_labels() {
                    return false;
                }
                let Some(label) = catalog.get(clip) else {
                    return false;
                };
                matches(&norm(&format!("{} {} {}", clip.search, label.text(), label.note)))
            })
            .take(8)
        {
            let icon = if clip.kind == File::Video { '\u{e714}' } else { '\u{e91b}' };
            let d = clip.when;
            out.push(Row {
                icon,
                title: clip.title.clone(),
                context: format!("{lib}  /  {:02}.{:02}.{:04}", d.day, d.month, d.year),
                task: Task::Clip(Box::new(clip.clone())),
                rank: if norm(&clip.title) == q { 0 } else { 3 },
            });
        }
        out.sort_by_key(|r| r.rank);
    }
    out
}

pub(crate) fn choose_files(s: &Shared, pictures: bool) {
    let owner = s.waker;
    let folder = s.c.output.folder.clone();
    s.aside(
        move || {
            let filter = if pictures {
                (tr("Изображения", "Images"), "*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.tif;*.tiff;*.webp")
            } else {
                (tr("Видео", "Videos"), "*.mp4;*.mkv;*.mov;*.webm")
            };
            settings::pick_many(owner.handle(), &folder, &[filter])
        },
        move |s, choice| {
            if let Some(files) = choice
                && !files.is_empty()
            {
                if pictures {
                    crate::images::show(s, files);
                } else {
                    s.go = Some(Go::Edit(files));
                }
            }
        },
    );
}

impl Task {
    fn run(self, m: &mut Main) {
        let s = &mut m.s;
        match self {
            Task::Open(pictures) => choose_files(s, pictures),
            Task::Displays => s.choose_displays(false),
            Task::Mini => s.mini(),
            Task::Help => s.dialog = Some(Dialog::Reference(help::topic(m.page, m.settings.section))),
            Task::Review => crate::home::open_image(s),
            Task::Project => {
                s.go = Some(Go::Page(Page::Editor));
                m.editor.pick_project(s);
            }
            Task::SaveProject => {
                m.editor.save_project(s);
            }
            Task::Frame => m.editor.snapshot_frame(s, m.editor.time()),
            Task::Choose(project) => m.editor.choose_destination(s, project),
            Task::Export => m.editor.export(s),
            Task::Capture(mode) => m.home.capture(s, mode),
            Task::Qr => (s.launch)(&["--qr".into()]),
            Task::Folder => clips::launch(&s.c.output.folder),
            Task::Queue => s.dialog = Some(Dialog::Queue { note: s.said.as_ref().map(|(a, b, _)| (a.clone(), *b)) }),
            Task::Page(page) => s.go = Some(Go::Page(page)),
            Task::Setting(hit) => {
                m.settings.reveal(hit);
                s.go = Some(Go::Page(Page::Settings));
            }
            Task::Clip(c) => clips::open(s, &c),
            Task::SaveReplay(seconds) => s.link.tell(Command::Save { seconds: Some(seconds), title: None }),
            Task::Marker => s.link.tell(Command::Marker { text: None }),
            Task::Record(was) if s.status.as_ref().is_some_and(|st| st.recording == was) => s.link.tell(Command::Record),
            Task::Pause(was) if s.status.as_ref().is_some_and(|st| st.recording && st.paused == was) => s.link.tell(Command::Pause),
            Task::Record(_) | Task::Pause(_) => s.say(tr("Состояние записи уже изменилось", "Recording status has changed")),
        }
    }
}

pub(super) fn launcher(ui: &mut Ui, m: &mut Main, left: f32) -> f32 {
    let wide = ui.c.area().w - left > 532.;
    let width = if wide { 122. } else { 34. };
    let r = rect(left + 10., 7., width, BAR - 14.);
    ui.s.solid.push(r);
    let key = id("find open", 0);
    let hit = ui.control(key, r);
    let t = ui.t;
    ui.c.fill(r, 6., if hit.hot { t.hover } else { t.raised.fade(0.48) });
    if hit.focused {
        ui.c.stroke(r, 6., 1., t.accent);
    }
    ui.c.icon(rect(r.x, r.y, 34., r.h), '\u{e721}', Style::IconSmall, t.muted);
    if wide {
        ui.text(rect(r.x + 34., r.y, 48., r.h), tr("Поиск", "Find"), Style::SmallStrong, t.muted);
        ui.c.text(r.pad(9., 0.), "Ctrl K", Style::Small, t.muted.fade(0.85), Align::Right);
    }
    ui.tip(key, hit, r, tr("Команды, настройки и клипы  ·  Ctrl+K", "Commands, settings and clips  ·  Ctrl+K"));
    if ui.enabled && !m.settings.is_waiting_for_key() && (hit.clicked || ui.i.ctrl_key('K')) {
        if m.page == Page::Editor {
            m.editor.pause();
        }
        m.s.dialog = Some(Dialog::Find(Box::default()));
        ui.enabled = false;
        ui.s.again = true;
    }
    r.right()
}

impl Find {
    pub(super) fn panel(&mut self, ui: &mut Ui, m: &mut Main, r: Rect, mut inner: Rect) -> bool {
        let key = id("find command", 0);
        let t = ui.t;
        let mut field = inner.take_top(40.);
        let close = field.take_right(40.);
        field.take_right(10.);
        if ui.icon_button(id("find close", 0), close, '\u{e711}', tr("Закрыть  Esc", "Close  Esc"))
            || ui.enabled && (ui.i.key(VK_ESCAPE) || ui.i.pressed && !r.has(ui.i.mouse))
        {
            ui.leave_text(key);
            return false;
        }
        if !self.loaded {
            ui.focus_text(key, "");
        }
        let changed = ui.field(key, field, &mut self.query, tr("Команда, настройка, клип или тег", "Search for commands, settings, clips or tags"));
        let list = id("find results", 0);
        if changed || !self.loaded {
            self.query = self.query.chars().take(160).collect();
            self.rows = choices(m, &self.query);
            self.loaded = true;
            self.cursor = 0;
            self.offset = 0.;
            ui.scroll_to(list, 0.);
        }
        let mut bottom = inner.take_bottom(28.);
        bottom.y += 6.;
        ui.text(bottom, tr("↑ ↓  Выбор     Enter  Открыть     Esc  Закрыть", "↑ ↓  Select     Enter  Open     Esc  Close"), Style::Small, t.muted);
        ui.c.text(bottom, &format!("{} · {}", tr("Найдено", "Matches"), self.rows.len()), Style::Small, t.muted, Align::Right);
        inner.take_top(12.);
        if self.rows.is_empty() {
            ui.c.text(inner, tr("Совпадений нет. Попробуйте другое слово.", "No matches. Try another word."), Style::Body, t.muted, Align::Centre);
            if ui.i.key(VK_RETURN) {
                ui.focus_text(key, &self.query);
            }
            return true;
        }
        const H: f32 = 44.;
        let count = self.rows.len();
        let delta = (ui.i.key(VK_DOWN) as isize - ui.i.key(VK_UP) as isize)
            + (ui.i.key(VK_NEXT) as isize - ui.i.key(VK_PRIOR) as isize) * (inner.h / H).floor() as isize;
        if delta != 0 {
            self.cursor = (self.cursor as isize + delta).rem_euclid(count as isize) as usize;
            let y = self.cursor as f32 * H;
            self.offset = self.offset.min(y).max(y + H - inner.h);
            ui.scroll_to(list, self.offset);
            ui.s.again = true;
        }
        let offset = ui.begin_scroll(list, inner, count as f32 * H);
        if ui.i.wheel != 0. || ui.i.down {
            self.offset = offset;
        }
        let mut action = None;
        for (n, entry) in self.rows.iter().enumerate() {
            let area = rect(inner.x, inner.y + n as f32 * H - offset, inner.w - 12., H - 2.);
            if area.bottom() <= inner.y || area.y >= inner.bottom() {
                continue;
            }
            let touch = ui.touch(id("find row", n), area);
            if touch.hot {
                ui.s.pointer = Pointer::Hand;
            }
            let chosen = self.cursor == n;
            if chosen || touch.hot {
                ui.c.fill(area, 6., if touch.hot { t.hover } else { t.accent.fade(0.1) });
            }
            let mut line = area.pad(10., 0.);
            ui.c.icon(line.take_left(24.), entry.icon, Style::Icon, if chosen { t.accent_text } else { t.muted });
            line.take_left(12.);
            let info = line.take_right(ui.c.measure(&entry.context, Style::Small).min(197.) + 4.);
            ui.c.text(info, &entry.context, Style::Small, t.muted, Align::Right);
            line.take_right(12.);
            ui.text(line, &entry.title, Style::Strong, t.text);
            if touch.clicked {
                action = Some(n);
            }
        }
        ui.end_scroll();
        if ui.enabled && ui.i.key(VK_RETURN) && !ui.has_key_focus() {
            action = Some(self.cursor);
        }
        if let Some(i) = action {
            ui.leave_text(key);
            self.rows[i].task.clone().run(m);
            return false;
        }
        true
    }
}
