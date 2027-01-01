//! A quick reference inside the application. Global hotkeys come from the
//! current configuration, including unavailable and unassigned bindings.
use super::*;
use config::Action;

pub(super) fn topic(page: Page, section: settings::Section) -> usize {
    match page {
        Page::Editor => 2,
        Page::Settings if section == settings::Section::Shots => 1,
        _ => 0,
    }
}

fn line(ui: &mut Ui, r: Rect, name: &str, key: &str, busy: bool) {
    let mut row = r;
    let label = if key.is_empty() { tr("Назначить", "Assign") } else { key };
    let w = (ui.c.measure(label, Style::SmallStrong) + 17.).min(r.w * 0.51);
    let cap = row.take_right(w).centred(w, 25.);
    let ink = if busy {
        ui.t.red
    } else if key.is_empty() {
        ui.t.accent_text
    } else {
        ui.t.text
    };
    if !key.is_empty() {
        ui.c.fill(cap, 5., if busy { ui.t.red.fade(0.12) } else { ui.t.raised });
    }
    row.take_right(7.);
    ui.text(row, name, Style::Body, ui.t.text);
    ui.c.text(cap, label, Style::SmallStrong, ink, Align::Centre);
}

fn section(ui: &Ui, r: &mut Rect, name: &str) {
    ui.text(r.take_top(32.), name, Style::SmallStrong, ui.t.muted);
}
fn fixed(ui: &mut Ui, mut r: Rect, title: &str, pairs: &[(&str, &str)]) {
    section(ui, &mut r, title);
    for (name, key) in pairs {
        line(ui, r.take_top(35.), name, key, false);
    }
}

fn recording(ui: &mut Ui, m: &mut Main, mut r: Rect, right: Rect) -> bool {
    section(ui, &mut r, tr("В любой программе", "System-wide"));
    for action in
        [Action::Save, Action::SaveShort, Action::Record, Action::Pause, Action::Marker, Action::Replay, Action::Mic, Action::ShotRegion, Action::Shot]
    {
        let row = r.take_top(35.);
        let key = id("help action", action as usize);
        let t = ui.control(key, row);
        if t.hot || t.focused {
            ui.c.fill(row.inset(-2.), 6., ui.t.raised.fade(0.7));
        }
        let save = settings::action_label(action, &m.s.c.replay);
        let name = match action {
            Action::Record => tr("Начать или остановить запись", "Start or stop recording"),
            Action::Replay => tr("Переключить повтор", "Toggle replay"),
            Action::Mic => tr("Переключить микрофон", "Toggle microphone"),
            _ => &save,
        };
        let busy = m.s.status.as_ref().is_some_and(|s| s.busy_keys.contains(&action));
        let tip = if busy {
            tr("Занято другой программой. Выбрать другие клавиши", "Already in use. Choose a new shortcut")
        } else {
            tr("Изменить сочетание", "Change shortcut")
        };
        ui.tip(key, t, row, tip);
        line(ui, row, name, &m.s.key_of(action), busy);
        if t.clicked {
            m.settings.reveal_key(action);
            m.s.go = Some(Go::Page(Page::Settings));
            return false;
        }
    }
    fixed(
        ui,
        right,
        tr("В окне RePlay", "In RePlay"),
        &[
            (tr("Поиск команд и файлов", "Find commands and files"), "Ctrl+K"),
            (tr("Очередь экспорта", "Export queue"), "Ctrl+J"),
            (tr("Перейти к разделу", "Switch page"), "Ctrl+1 … 4"),
            (tr("Поиск внутри раздела", "Search library or settings"), "Ctrl+F"),
            (tr("Обновить библиотеку", "Refresh library"), "F5"),
            (tr("Выбрать все файлы", "Select all files"), "Ctrl+A"),
            (tr("Переименовать", "Rename selected file"), "F2"),
            (tr("Закрыть меню", "Close menu"), "Esc"),
            (tr("Мини-панель поверх окон", "Floating mini controls"), "Ctrl+M"),
        ],
    );
    true
}
fn shots(ui: &mut Ui, left: Rect, right: Rect) {
    fixed(
        ui,
        left,
        tr("Во время выбора области", "While selecting a region"),
        &[
            (tr("Сохранить снимок", "Save screenshot"), "S"),
            (tr("Открыть в редакторе", "Open in editor"), "E"),
            (tr("Закрепить на экране", "Pin on top"), "P"),
            (tr("Распознать текст и QR", "Read text and QR"), "T"),
            (tr("Снимок с прокруткой", "Scroll capture"), "W"),
            (tr("Записать GIF", "Record GIF"), "G"),
            (tr("Вернуться к выделению", "Return to selection"), "Tab"),
            (tr("Переместить панель", "Move toolbar up or down"), "Shift+Tab"),
            (tr("Отменить выбор", "Cancel selection"), "Esc"),
        ],
    );
    fixed(
        ui,
        right,
        tr("В редакторе снимков", "In the image editor"),
        &[
            (tr("Переместить элемент", "Move an element"), "V"),
            (tr("Стрелка и текст", "Arrow and text"), "A / T"),
            (tr("Скрыть данные", "Redact"), "X"),
            (tr("Размыть и мозаика", "Blur and pixelate"), "B / M"),
            (tr("Выноска и номер", "Bubble and step"), "Y / N"),
            (tr("Оформление снимка", "Style screenshot"), "Ctrl+B"),
            (tr("Сохранить копию", "Save copy"), "Ctrl+S"),
            (tr("Сохранить как…", "Save as…"), "Ctrl+Shift+S"),
            (tr("Закрепить на экране", "Pin on top"), "Ctrl+P"),
        ],
    );
}
fn editing(ui: &mut Ui, left: Rect, right: Rect) {
    fixed(
        ui,
        left,
        tr("На таймлайне", "On the timeline"),
        &[
            (tr("Воспроизведение и пауза", "Play or pause"), tr("Пробел / K", "Space / K")),
            (tr("Один кадр", "One frame"), "← / →"),
            (tr("Десять кадров", "Ten frames"), "Shift + ← / →"),
            (tr("Одна секунда", "One second"), "Ctrl + ← / →"),
            (tr("Метки и склейки", "Markers and cuts"), "PgUp / PgDn"),
            (tr("Разрезать", "Split"), "S"),
            (tr("Обрезать начало или конец", "Trim start or end"), "I / O"),
            (tr("Вставить стоп-кадр", "Insert freeze frame"), "F"),
            (tr("Ключевой кадр слоя", "Toggle layer keyframe"), "V"),
        ],
    );
    fixed(
        ui,
        right,
        tr("Правки и файлы", "Edits and files"),
        &[
            (tr("Сделать дубликат", "Duplicate"), "Ctrl+D"),
            (tr("Удалить выбранное", "Remove selection"), "Del"),
            (tr("Отменить и повторить", "Undo and redo"), "Ctrl+Z / Ctrl+Y"),
            (tr("Открыть проект", "Open project"), "Ctrl+O"),
            (tr("Сохранить проект", "Save project"), "Ctrl+S"),
            (tr("Сохранить проект как…", "Save project as…"), "Ctrl+Shift+S"),
            (tr("Кадр в PNG", "Save frame as PNG"), "Ctrl+P"),
            (tr("Экспортировать", "Export"), "Ctrl+E"),
            (tr("Выбрать путь экспорта", "Choose export path"), "Ctrl+Shift+E"),
        ],
    );
}

pub(super) fn panel(ui: &mut Ui, m: &mut Main, mut r: Rect, tab: &mut usize) -> bool {
    let mut head = r.take_top(40.);
    if ui.icon_button(id("close help", 0), head.take_right(36.), '\u{e8bb}', tr("Закрыть", "Close")) {
        return false;
    }
    head.take_right(16.);
    let mut tabs = head.take_right(326.);
    ui.text(head, tr("Быстрая справка", "Quick reference"), Style::Title, ui.t.text);
    if ui.enabled {
        if ui.i.key(VK_LEFT) {
            *tab = (*tab + 2) % 3;
        }
        if ui.i.key(VK_RIGHT) {
            *tab = (*tab + 1) % 3;
        }
    }
    for (n, label) in [tr("Запись", "Recording"), tr("Снимки", "Screenshots"), tr("Монтаж", "Editor")].into_iter().enumerate() {
        let area = tabs.take_left(108.).inset(2.);
        let touch = ui.control(id("reference topic", n), area);
        if touch.clicked {
            *tab = n;
            ui.s.again = true;
        }
        let on = n == *tab;
        if touch.hot || on || touch.focused {
            ui.c.fill(area, 7., if on { ui.t.accent.fade(0.12) } else { ui.t.raised });
        }
        ui.c.text(area, label, Style::Strong, if on { ui.t.accent_text } else { ui.t.text }, Align::Centre);
    }
    r.take_top(16.);
    let mut footer = r.take_bottom(46.);
    let left = r.take_left((r.w - 54.) / 2.);
    let gutter = r.take_left(54.);
    ui.c.hair(gutter.middle().0, gutter.y + 8., 0., gutter.h - 18., ui.t.line);
    let hint = match *tab {
        0 => {
            if !recording(ui, m, left, r) {
                return false;
            }
            tr("Нажмите на действие слева, чтобы поменять клавиши.", "Select an action on the left to change its hotkey.")
        }
        1 => {
            shots(ui, left, r);
            tr("Сначала сделайте пометки, затем выделите область.", "Draw first, then drag to select the region.")
        }
        _ => {
            editing(ui, left, r);
            tr("Удерживайте Shift при перетаскивании, чтобы убрать привязку.", "Hold Shift while dragging to turn off snapping.")
        }
    };
    ui.c.hair(footer.x, footer.y, footer.w, 0., ui.t.line);
    footer.take_top(12.);
    let label = match *tab {
        0 => tr("Настроить клавиши", "Edit hotkeys"),
        1 => tr("Снимки и инструменты", "Screenshot tools"),
        _ => tr("Перейти в монтаж", "Open editor"),
    };
    let width = ui.button_width(label, None) + 12.;
    if ui.button(id("help go", 0), footer.take_right(width), label, None, Kind::Plain) {
        match *tab {
            0 => m.s.go = Some(Go::Settings(settings::Section::Keys)),
            1 => m.s.dialog = Some(Dialog::ShotTools),
            _ => m.s.go = Some(Go::Page(Page::Editor)),
        }
        return false;
    }
    ui.text(footer, hint, Style::Small, ui.t.muted);
    true
}
