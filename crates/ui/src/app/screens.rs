//! One source chooser for Home, settings and command search. Only Apply
//! changes a group, so checking a second screen cannot clear the first buffer.
use super::*;
use config::Target;
use replay_core::ipc::{DisplayAction, DisplayStatus, Screen};

impl Shared {
    pub(crate) fn choose_displays(&mut self, live: bool) {
        let recording = self.status.as_ref().is_some_and(|st| st.recording);
        let selected = match &self.c.video.target {
            Target::Screens(ids) => ids.clone(),
            Target::Screen(id) => vec![id.clone()],
            _ => Vec::new(),
        };
        if recording && selected.len() < 2 {
            self.complain(tr("Завершите запись, чтобы сменить источник", "Finish recording before switching sources"));
            return;
        }
        self.devices(false);
        self.dialog = Some(Dialog::Displays { selected, live: recording || live });
    }
}

fn caption(ui: &mut Ui, s: &mut Shared, area: Rect, live: bool) -> bool {
    let mut title = rect(area.x, area.y, area.w, 32.);
    let close = ui.icon_button(id("exit displays", 0), title.take_right(32.), '\u{e8bb}', tr("Закрыть", "Close"));
    if ui.icon_button(id("reload displays", 0), title.take_right(36.), '\u{e72c}', tr("Обновить экраны", "Refresh displays")) {
        s.devices(false);
    }
    ui.text(title, if live { tr("Управление записью", "Manage recording") } else { tr("Что записывать", "Capture source") }, Style::Title, ui.t.text);
    !close
}
fn monitor(ui: &Ui, r: Rect, vertical: bool, index: Option<usize>, on: bool) {
    let (w, h) = if vertical { (20., 31.) } else { (36., 23.) };
    let shape = r.centred(w, h).moved(0., -2.);
    let ink = if on { ui.t.accent_text } else { ui.t.muted };
    ui.c.stroke(shape, 2.5, 1.5, ink);
    if let Some(n) = index {
        ui.c.text(shape, &(n + 1).to_string(), Style::SmallStrong, ink, Align::Centre);
    }
    let y = shape.bottom() + 4.;
    ui.c.line((shape.middle().0 - 5., y), (shape.middle().0 + 5., y), 1.5, ink);
}

// Keep the spatial layout users know from Windows. Two identical panels
// are easy to confuse by their product name alone. No identifying overlay
// needs to cover the real desktop or appear in a saved recording.
fn layout(screens: &[Screen], area: Rect) -> Option<Vec<Rect>> {
    if screens.len() < 2 || screens.len() > 12 {
        return None;
    }
    let x0 = screens.iter().map(|s| s.origin.0).min()? as f32;
    let y0 = screens.iter().map(|s| s.origin.1).min()? as f32;
    let x1 = screens.iter().map(|s| s.origin.0 as i64 + s.width as i64).max()? as f32;
    let y1 = screens.iter().map(|s| s.origin.1 as i64 + s.height as i64).max()? as f32;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let k = (area.w / (x1 - x0)).min(area.h / (y1 - y0));
    let group = area.centred((x1 - x0) * k, (y1 - y0) * k);
    let mut tiles: Vec<Rect> = Vec::new();
    for s in screens {
        let tile = rect(group.x + (s.origin.0 as f32 - x0) * k, group.y + (s.origin.1 as f32 - y0) * k, s.width as f32 * k, s.height as f32 * k).inset(1.5);
        if tile.w < 8.
            || tile.h < 8.
            || tiles.iter().any(|q| {
                let b = q.common(tile);
                b.w > 0. && b.h > 0.
            })
        {
            return None;
        }
        tiles.push(tile);
    }
    Some(tiles)
}
fn location(ui: &Ui, r: Rect, screens: &[Screen], n: usize, slot: Option<usize>) {
    let Some(tiles) = layout(screens, r.pad(3., 2.)) else {
        monitor(ui, r, screens[n].height > screens[n].width, slot, slot.is_some());
        return;
    };
    for (k, tile) in tiles.into_iter().enumerate() {
        let ink = if slot.is_some() { ui.t.accent_text } else { ui.t.muted };
        if k == n {
            ui.c.fill(tile, 2., ink.fade(0.16));
            ui.c.stroke(tile, 2., 1.25, ink);
            if let Some(number) = slot
                && tile.w >= 14.
                && tile.h >= 13.
            {
                ui.c.text(tile, &(number + 1).to_string(), Style::SmallStrong, ink, Align::Centre);
            }
        } else {
            ui.c.stroke(tile, 1.5, 1., ui.t.muted.fade(0.4));
        }
    }
}

fn spec(screen: &Screen) -> String {
    let hz = tr("Гц", "Hz");
    let main = if screen.main { tr("  ·  основной", "  ·  main") } else { "" };
    let hdr = if screen.hdr { "  ·  HDR" } else { "" };
    format!("{} × {}  ·  {} {hz}{main}{hdr}", screen.width, screen.height, screen.hz)
}
fn device(ui: &mut Ui, n: usize, r: Rect, screens: &[Screen], selected: &mut Vec<String>) {
    let item = &screens[n];
    let slot = selected.iter().position(|id| id == &item.id);
    let on = slot.is_some();
    let t = ui.control(id("include monitor", n), r);
    if on || t.hot || t.focused {
        ui.c.fill(r, 8., if on { ui.t.accent.fade(0.095) } else { ui.t.raised });
        if t.focused {
            ui.c.stroke(r, 8., 1., ui.t.accent);
        }
    }
    let mut row = r.pad(12., 5.);
    let box_ = row.take_right(26.).centred(20., 20.);
    if on {
        ui.c.fill(box_, 5., ui.t.accent);
        ui.c.icon(box_, '\u{e73e}', Style::IconSmall, ui.t.on_accent);
    } else {
        ui.c.stroke(box_, 5., 1.4, ui.t.muted.fade(0.72));
    }
    location(ui, row.take_left(78.), screens, n, slot);
    row.take_left(10.);
    ui.text(row.take_top(25.), &item.name, Style::Strong, ui.t.text);
    ui.text(row.take_top(20.), &spec(item), Style::Small, ui.t.muted);
    if t.clicked {
        if let Some(i) = slot {
            selected.remove(i);
        } else {
            selected.push(item.id.clone());
        }
        ui.s.again = true;
    }
}
fn output(ui: &mut Ui, s: &Shared, row: Rect, n: usize, feed: &DisplayStatus, device: Option<&Screen>) {
    use DisplayAction::*;
    let mut line = row.pad(4., 4.);
    monitor(ui, line.take_left(52.), feed.height > feed.width, Some(n), feed.recording);
    line.take_left(8.);
    let mut action = |line: &mut Rect, k, kind, glyph, tip, enabled| {
        let b = line.take_right(38.).centred(36., 36.);
        let prior = ui.enabled;
        ui.enabled &= enabled;
        let clicked = ui.icon_button(id("display command", 4 * n + k), b, glyph, tip);
        ui.enabled = prior;
        if clicked && enabled {
            s.link.tell(Command::Display { id: feed.id.clone(), action: kind });
        }
    };
    if feed.recording {
        action(&mut line, 0, Finish, '\u{e71a}', tr("Остановить только эту запись", "Stop only this recording"), true);
        if feed.paused {
            action(&mut line, 1, Resume, '\u{e768}', tr("Продолжить", "Resume"), true);
        } else {
            action(&mut line, 1, Pause, '\u{e769}', tr("Пауза", "Pause"), true);
        }
    } else {
        action(&mut line, 0, Start, '\u{e7c8}', tr("Записать этот экран", "Record this display"), device.is_some() || feed.width > 0);
    }
    if s.status.as_ref().is_some_and(|st| st.replay) {
        action(&mut line, 2, Save, '\u{e74e}', tr("Сохранить повтор экрана", "Save this display's replay"), feed.held_secs > 0.);
    }
    line.take_right(14.);
    let mut time = line.take_right(99.);
    let (state, ink, seconds) = if feed.paused {
        (tr("Пауза", "Paused"), ui.t.accent_text, feed.recorded_secs)
    } else if feed.recording {
        (tr("Запись", "Recording"), ui.t.red, feed.recorded_secs)
    } else if feed.held_secs > 0. {
        (tr("Повтор", "Replay"), ui.t.muted, feed.held_secs)
    } else {
        (tr("Остановлено", "Stopped"), ui.t.muted, 0.)
    };
    ui.c.text(time.take_top(26.), &i18n::clock(seconds), Style::Heading, ui.t.text, Align::Right);
    ui.c.text(time.take_top(20.), state, Style::SmallStrong, ink, Align::Right);
    let name = device.map_or(tr("Экран", "Display"), |d| d.name.as_str());
    ui.text(line.take_top(26.), name, Style::Strong, ui.t.text);
    let desc = if feed.width > 0 {
        let lost = if feed.lost == 0 { String::new() } else { format!("  ·  {} {}", tr("потери", "lost"), feed.lost) };
        format!("{} × {}  ·  {} FPS  ·  {}{lost}", feed.width, feed.height, feed.fps, feed.source)
    } else if let Some(d) = device {
        spec(d)
    } else {
        tr("Нет сигнала", "No signal").to_string()
    };
    ui.text(line.take_top(20.), &desc, Style::Small, ui.t.muted);
}

pub(super) fn height(s: &Shared, live: bool) -> f32 {
    let len =
        if live { s.status.as_ref().map_or(0, |st| st.displays.len()) } else { s.link.seen.lock().unwrap().devices.as_ref().map_or(2, |d| d.screens.len()) };
    if live { 198. + 66. * len.clamp(2, 4) as f32 } else { 290. + 62. * len.clamp(2, 4) as f32 }
}

pub(super) fn panel(ui: &mut Ui, s: &mut Shared, mut r: Rect, selected: &mut Vec<String>, live: &mut bool) -> bool {
    let screens = s.link.seen.lock().unwrap().devices.as_ref().map(|d| d.screens.clone()).unwrap_or_default();
    let st = s.status.as_ref().cloned().unwrap_or_default();
    if st.recording && st.displays.is_empty() {
        return false;
    }
    if st.recording {
        *live = true;
    }
    if !caption(ui, s, r, *live) {
        return false;
    }
    r.take_top(50.);
    let mut foot = r.take_bottom(36.);
    r.take_bottom(16.);
    if *live {
        let text = if st.replay {
            tr("Пауза останавливает запись в файл. Фоновый повтор продолжается.", "Pausing affects the recording. Instant replay stays active.")
        } else {
            tr("Каждый экран сохраняется в отдельный файл.", "Each display gets its own file.")
        };
        ui.text(r.take_top(24.), text, Style::Body, ui.t.muted);
        r.take_top(12.);
        let dy = ui.begin_scroll(id("outputs", 0), r, st.displays.len() as f32 * 66.);
        for (n, d) in st.displays.iter().enumerate() {
            let row = rect(r.x, r.y + n as f32 * 66. - dy, r.w - 10., 62.);
            if n > 0 {
                ui.c.hair(row.x, row.y - 2., row.w, 0., ui.t.line);
            }
            output(ui, s, row, n, d, screens.iter().find(|x| x.id == d.id));
        }
        if st.displays.is_empty() {
            ui.text(r, tr("Включите повтор или начните запись.", "Start a recording or turn on replay."), Style::Body, ui.t.muted);
        }
        ui.end_scroll();
        if !st.recording && ui.button(id("choose monitors", 0), foot.take_left(184.), tr("Изменить выбор", "Change selection"), None, Kind::Ghost)
        {
            *live = false;
            ui.s.again = true;
        }
        if ui.button(id("monitor done", 0), foot.take_right(105.), tr("Готово", "Done"), None, Kind::Plain) {
            return false;
        }
        return true;
    }

    let mut top = r.take_top(38.);
    for (k, (title, icon, tip)) in [
        (tr("Авто", "Auto"), '\u{e7f4}', tr("Экран игры или основной экран", "Display of the game or your main display")),
        (tr("Только игра", "Game only"), '\u{e7fc}', tr("Окно игры, без рабочего стола", "Only the game window")),
        (tr("Область или окно", "Area or window"), '\u{e7a8}', tr("Выделите область или нажмите на окно", "Drag over a region or click a window")),
    ]
    .into_iter()
    .enumerate()
    {
        let b = top.take_left([139., 167., 202.][k]);
        top.take_left(8.);
        if ui.button(id("source preset", k), b, title, Some(icon), Kind::Plain) {
            if k == 2 {
                s.pick_source();
            } else {
                s.switch_source(if k == 0 { Target::Auto } else { Target::Game });
            }
            return false;
        }
        ui.tip(id("source hint", k), Touch { hot: b.has(ui.i.mouse), ..Default::default() }, b, tip);
    }
    r.take_top(16.);
    let mut head = r.take_top(32.);
    let all = screens.iter().all(|d| selected.contains(&d.id));
    if screens.len() > 1
        && ui.button(
            id("all screens", 0),
            head.take_right(135.),
            if all { tr("Снять выбор", "Clear") } else { tr("Выбрать все", "Select all") },
            None,
            Kind::Ghost,
        )
    {
        selected.clear();
        if !all {
            selected.extend(screens.iter().map(|d| d.id.clone()));
        }
        ui.s.again = true;
    }
    ui.text(head, tr("Или выберите один или несколько экранов", "Or select one or more displays"), Style::Strong, ui.t.text);
    let note = r.take_bottom(40.);
    r.take_top(7.);
    let dy = ui.begin_scroll(id("display list", 0), r, screens.len() as f32 * 62.);
    for n in 0..screens.len() {
        device(ui, n, rect(r.x, r.y + 62. * n as f32 - dy, r.w - 10., 58.), &screens, selected);
    }
    if screens.is_empty() {
        ui.text(r, tr("Ищем подключённые экраны…", "Looking for displays…"), Style::Body, ui.t.muted);
    }
    ui.end_scroll();
    let missing = selected.iter().any(|id| !screens.iter().any(|s| s.id == *id));
    let text = if missing {
        tr("Часть экранов отключена. Обновите список или выберите заново.", "A display is offline. Refresh or select again.")
    } else if selected.len() > 1 {
        tr("На каждый экран — свой файл и повтор. Звуковые дорожки общие.", "Separate files and replays for each display, with the same audio tracks.")
    } else {
        tr("В запись попадёт всё видимое на выбранном экране.", "Everything visible on a selected display will be recorded.")
    };
    ui.text(note, text, Style::Small, if missing { ui.t.accent_text } else { ui.t.muted });
    if missing {
        if ui.button(id("remove unplugged", 0), foot.take_left(202.), tr("Убрать отключённые", "Remove offline"), None, Kind::Plain) {
            selected.retain(|v| screens.iter().any(|d| &d.id == v));
            ui.s.again = true;
        }
    } else if !st.displays.is_empty()
        && st.displays.iter().map(|d| &d.id).eq(selected.iter())
        && ui.button(id("outputs", 1), foot.take_left(188.), tr("По отдельности", "Manage separately"), None, Kind::Ghost)
    {
        *live = true;
        ui.s.again = true;
    }
    let apply = foot.take_right(148.);
    let valid = !missing && !selected.is_empty() && !s.scanning_devices;
    if ui.button_on(id("source apply", 0), apply, tr("Применить", "Apply"), None, Kind::Primary, valid)
        || valid && ui.enabled && ui.i.key(VK_RETURN) && !ui.has_key_focus()
    {
        let target = if selected.len() == 1 { Target::Screen(selected[0].clone()) } else { Target::Screens(selected.clone()) };
        s.switch_source(target);
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_layout_handles_portrait_left_of_main_and_mirrored_positions() {
        let a = Screen { width: 2560, height: 1440, ..Default::default() };
        let b = Screen { width: 1440, height: 2560, origin: (-1440, -560), ..Default::default() };
        let area = rect(10., 20., 78., 48.);
        let tiles = layout(&[a.clone(), b], area).unwrap();
        assert!(tiles[0].x > tiles[1].right() && tiles[0].y > tiles[1].y);
        assert!((tiles[0].middle().1 - tiles[1].middle().1).abs() < 0.1);
        assert!(layout(&[a.clone(), a], area).is_none());
    }
}
