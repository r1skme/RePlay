//! All screenshot modes are reachable from one menu. The main button
//! still starts a region in one click. Delays apply to captures only.
use super::*;

impl Home {
    pub(crate) fn shot_menu(&mut self, ui: &mut Ui, s: &mut Shared, mut area: Rect) -> bool {
        let mut header = area.take_top(38.);
        if ui.icon_button(id("shot menu close", 0), header.take_right(34.), '\u{e8bb}', tr("Закрыть", "Close")) {
            return false;
        }
        header.take_right(22.);
        let picker = header.take_right(94.).pad(0., 2.);
        let times = [tr("Сразу", "Now").into(), i18n::duration(3), i18n::duration(5), i18n::duration(10)];
        if let Some(n) = ui.dropdown(id("capture delay", 0), picker, &times, self.delay) {
            self.delay = n;
        }
        ui.c.icon(header.take_right(36.), '\u{e916}', Style::Icon, ui.t.muted);
        ui.text(header, tr("Снимки и инструменты", "Screenshots & tools"), Style::Title, ui.t.text);
        area.take_top(18.);
        let mut left = area.take_left((area.w - 28.) / 2.);
        area.take_left(28.);
        let mut right = area;
        ui.c.hair(left.right() + 14., left.y, 0., left.h, ui.t.line);
        let list = [
            (ShotMode::Area, Action::ShotRegion, '\u{e7a8}', tr("Выделить область", "Select area")),
            (ShotMode::Screen, Action::Shot, '\u{e7f4}', tr("Весь экран", "Full screen")),
            (ShotMode::Window, Action::ShotWindow, '\u{e737}', tr("Активное окно", "Active window")),
            (ShotMode::All, Action::ShotAll, '\u{e8b9}', tr("Все экраны", "All displays")),
            (ShotMode::Again, Action::ShotRepeat, '\u{e777}', tr("Повторить область", "Repeat region")),
            (ShotMode::Markup, Action::ShotMarkup, '\u{e70f}', tr("Открыть в редакторе", "Capture and edit")),
            (ShotMode::Scroll, Action::ShotScroll, '\u{e74b}', tr("С прокруткой", "Scrolling capture")),
            (ShotMode::Gif, Action::ShotGif, '\u{e714}', tr("Записать GIF", "Record a GIF")),
            (ShotMode::Pin, Action::ShotPin, '\u{e718}', tr("Закрепить поверх окон", "Pin on top")),
            (ShotMode::Text, Action::ShotText, '\u{e8d3}', tr("Текст с экрана", "Extract text")),
            (ShotMode::Ruler, Action::ShotRuler, '\u{e8d9}', tr("Линейка", "Ruler")),
            (ShotMode::Colour, Action::ShotColour, '\u{ef3c}', tr("Пипетка и палитра", "Colour picker")),
        ];
        let step = left.h / 8.;
        for (n, (mode, action, glyph, title)) in list.into_iter().enumerate() {
            let b = if n < 8 { left.take_top(step) } else { right.take_top(step) };
            if choice(ui, n, b, glyph, title, &s.key_of(action)) {
                self.capture(s, mode);
                return false;
            }
        }
        ui.c.hair(right.x + 6., right.y, right.w - 12., 0., ui.t.line);
        for (i, (glyph, label)) in [
            ('\u{eb9f}', tr("Открыть картинку…", "Open image…")),
            ('\u{e8b9}', tr("Коллаж, сравнение и размер…", "Combine, compare, resize…")),
            ('\u{ed14}', tr("Создать QR-код", "Create a QR code")),
            ('\u{e713}', tr("Настройки снимков", "Screenshot settings")),
        ]
        .into_iter()
        .enumerate()
        {
            if choice(ui, 12 + i, right.take_top(step), glyph, label, "") {
                match i {
                    0 => open_image(s),
                    1 => crate::app::find::choose_files(s, true),
                    2 => (s.launch)(&["--qr".into()]),
                    _ => s.go = Some(Go::Settings(Section::Shots)),
                }
                return false;
            }
        }
        true
    }
}

fn choice(ui: &mut Ui, n: usize, r: Rect, g: char, label: &str, shortcut: &str) -> bool {
    let key = id("shot option", n);
    let t = ui.control(key, r);
    if t.hot || t.focused {
        ui.c.fill(r.pad(0., 2.), 7., ui.t.raised);
    }
    let mut row = r.pad(10., 0.);
    let ink = if t.hot || t.focused { ui.t.accent_text } else { ui.t.muted };
    let tile = row.take_left(22.);
    match n {
        3 => displays_icon(ui.c, tile, ink),
        10 => {
            let (x, y) = tile.middle();
            ui.c.stroke(tile.centred(18., 9.), 1., 1.25, ink);
            for i in -2i32..=2 {
                let a = x + i as f32 * 3.;
                ui.c.line((a, y - 4.), (a, if i % 2 == 0 { y } else { y - 1.75 }), 1., ink);
            }
        }
        _ => ui.c.icon(tile, g, Style::Icon, ink),
    }
    row.take_left(10.);
    let w = ui.c.measure(shortcut, Style::Small) + 8.;
    if !shortcut.is_empty() {
        if w + ui.c.measure(label, Style::Body) + 8. < row.w {
            ui.c.text(row.take_right(w), shortcut, Style::Small, ui.t.muted, Align::Right);
        } else {
            ui.tip(key, t, r, shortcut);
        }
    }
    ui.text(row, label, Style::Body, ui.t.text);
    t.clicked
}
