//! A frozen screen ruler and colour sampler. No hooks, no permanent
//! history. Only an explicit Edit command forwards a picture to markup.
mod measure;
use self::measure::*;
use crate::canvas::*;
use crate::ui::*;
use crate::window::{self, App, Look, Waker};
use replay_core::{config::Config, i18n, tr};
use replay_engine::shot::Shot;
use std::{cell::RefCell, rc::Rc};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

const PALETTE: usize = 8;
const MAX_SPANS: usize = 64;

struct Inspector {
    shot: Shot,
    image: Option<(u32, Image)>,
    picker: bool,
    axis: Axis,
    tolerance: u8,
    start: Option<Point>,
    spans: Vec<Span>,
    colours: Vec<u32>,
    upper: bool,
    was: Option<Point>,
    at: Point,
    waker: Waker,
    result: Rc<RefCell<Option<Shot>>>,
    message: String,
}

impl Inspector {
    fn new(shot: Shot, picker: bool, waker: Waker, result: Rc<RefCell<Option<Shot>>>) -> Self {
        Self {
            shot,
            picker,
            waker,
            result,
            image: None,
            axis: Axis::Both,
            tolerance: 5,
            start: None,
            spans: vec![],
            colours: vec![],
            upper: false,
            was: None,
            at: (0, 0),
            message: String::new(),
        }
    }
    fn step(&mut self, ui: &mut Ui) -> Point {
        let (w, h) = (self.shot.width - 1, self.shot.height - 1);
        let mouse = (((ui.i.mouse.0 * ui.c.scale).floor() as u32).min(w), ((ui.i.mouse.1 * ui.c.scale).floor() as u32).min(h));
        if Some(mouse) != self.was {
            self.was = Some(mouse);
            self.at = mouse;
        }
        let step = if ui.i.shift { 10 } else { 1 };
        let dx = (ui.i.key(VK_RIGHT) as i32 - ui.i.key(VK_LEFT) as i32) * step;
        let dy = (ui.i.key(VK_DOWN) as i32 - ui.i.key(VK_UP) as i32) * step;
        if dx != 0 || dy != 0 {
            if !self.picker
                && !ui.i.ctrl
                && let Some(last) = self.spans.last_mut()
            {
                last.nudge(dx, dy, &self.shot);
            } else {
                self.at.0 = self.at.0.saturating_add_signed(dx).min(w);
                self.at.1 = self.at.1.saturating_add_signed(dy).min(h);
            }
        }
        self.at
    }
    fn pin(&mut self, at: Point, measurement: Span) {
        if self.picker {
            let colour = sample(&self.shot, at);
            self.colours.retain(|c| *c != colour);
            self.colours.push(colour);
            if self.colours.len() > PALETTE {
                self.colours.remove(0);
            }
        } else {
            if self.spans.len() >= MAX_SPANS {
                self.spans.remove(0);
            }
            self.spans.push(measurement);
        }
        self.start = None;
        self.message.clear();
    }
    fn undo(&mut self) {
        if self.picker {
            self.colours.pop();
        } else {
            self.spans.pop();
        }
        self.message.clear();
    }
    fn empty(&self) -> bool {
        if self.picker { self.colours.is_empty() } else { self.spans.is_empty() }
    }
    fn make_picture(&self) -> windows::core::Result<Shot> {
        let (w, h) = if self.picker { (672, 40 + self.colours.len() as u32 * 76) } else { (self.shot.width, self.shot.height) };
        let c = Canvas::new(None, (w, h), 1.)?;
        c.begin(hex(0x18191c));
        if self.picker {
            for (n, &colour) in self.colours.iter().enumerate() {
                let mut row = rect(24., 22. + n as f32 * 76., 624., 68.);
                let box_ = row.take_left(68.);
                c.fill(box_, 8., hex(colour));
                c.stroke(box_.inset(0.5), 8., 1., hex(0xffffff).fade(0.2));
                row.take_left(24.);
                c.text(row.take_left(138.), &format!("#{colour:06X}"), Style::Heading, DARK.text, Align::Left);
                c.text(row.take_left(168.), &rgb(colour), Style::Strong, DARK.text, Align::Left);
                c.text(row, &hsl(colour), Style::Strong, DARK.muted, Align::Left);
            }
        } else {
            let src = c.load(w, h, &self.shot.pixels)?;
            c.nearest(&src, c.area(), c.area());
            for &span in &self.spans {
                draw_span(&c, span, false);
            }
        }
        c.end()?;
        Ok(Shot { width: w, height: h, pixels: c.read()? })
    }
    fn bar(&mut self, ui: &mut Ui, r: Rect) {
        let t = ui.t;
        let c = ui.c;
        c.shadow(r, 12., 0.9);
        c.fill(r, 12., t.panel);
        c.stroke(r.inset(0.5), 12., 1., t.line);
        let mut body = r.pad(14., 12.);
        let mut row = body.take_top(34.);
        if ui.icon_button(id("inspect close", 0), row.take_right(32.), '\u{e711}', tr("Закрыть  Esc", "Close  Esc")) {
            self.waker.close();
        }
        row.take_right(6.);
        if ui.icon_button(id("inspect position", 0), row.take_right(32.), if self.upper { '\u{e74b}' } else { '\u{e74a}' }, tr("Переместить  Tab", "Move  Tab"))
            || ui.i.key(VK_TAB)
        {
            self.upper = !self.upper;
            ui.s.again = true;
        }
        row.take_right(12.);
        if let Some(which) = ui.segments(id("inspect mode", 0), row.take_left(196.), &[tr("Линейка", "Ruler"), tr("Цвет", "Colour")], self.picker as usize)
        {
            self.picker = which == 1;
            self.start = None;
            self.message.clear();
        }
        row.take_left(14.);
        if self.picker {
            let count = self.colours.len();
            if count >= 2 && row.w >= 250. {
                let ratio = contrast(self.colours[count - 2], self.colours[count - 1]);
                let good = ratio >= 4.5;
                ui.text(
                    row,
                    &format!(
                        "{}  {:.2} ∶ 1  ·  {}",
                        tr("Контраст", "Contrast"),
                        ratio,
                        if good { tr("AA текст", "AA text") } else { tr("Ниже AA", "Below AA") }
                    ),
                    Style::Body,
                    if good { t.green } else { t.text },
                );
            } else {
                ui.text(row, tr("Щелчок добавит цвет", "Click to add a colour"), Style::Body, t.muted);
            }
        } else {
            if row.w > 304. {
                let label = tr("Допуск", "Tolerance");
                let mut tol = self.tolerance as f32;
                let mut tolerance = row.take_right((row.w - 154.).min(180.));
                ui.text(tolerance.take_left(70.), label, Style::Small, t.muted);
                let val = tolerance.take_right(32.);
                if ui.slider(id("inspect tolerance", 0), tolerance, &mut tol, 0., 96.) {
                    self.tolerance = tol.round() as u8;
                }
                c.text(val, &self.tolerance.to_string(), Style::SmallStrong, t.text, Align::Right);
            }
            if row.w >= 146.
                && let Some(n) = ui.segments(id("inspect axes", 0), row.take_left(144.), &["↔", "↕", "+"], self.axis as usize)
            {
                self.axis = [Axis::Horizontal, Axis::Vertical, Axis::Both][n];
            }
        }
        body.take_top(10.);
        let mut last = body.take_top(32.);
        let has = !self.empty();
        let enabled = ui.enabled;
        ui.enabled = enabled && has;
        let edit = ui.button_on(id("inspect markup", 0), last.take_right(116.), tr("Разметить", "Annotate"), None, Kind::Plain, has);
        last.take_right(6.);
        if ui.icon_button(id("inspect clear", 0), last.take_right(32.), '\u{e74d}', tr("Очистить  Delete", "Clear  Delete")) || ui.i.key(VK_DELETE) {
            if self.picker {
                self.colours.clear();
            } else {
                self.spans.clear();
            }
            self.message.clear();
        }
        if ui.icon_button(id("inspect undo", 0), last.take_right(32.), '\u{e7a7}', tr("Отменить  Ctrl+Z", "Undo  Ctrl+Z")) {
            self.undo();
        }
        ui.enabled = enabled;
        if self.picker && !self.colours.is_empty() {
            for (n, colour) in self.colours.clone().into_iter().enumerate() {
                if last.w < 32. {
                    break;
                }
                let slot = last.take_left(32.);
                let key = id("inspect chip", n);
                let hit = ui.control(key, slot);
                c.fill(slot.inset(3.), 6., hex(colour));
                c.stroke(slot.inset(3.), 6., 1., if hit.hot || hit.focused { t.accent } else { hex(0xffffff).fade(0.19) });
                ui.tip(key, hit, slot, &format!("#{colour:06X} · {} · {}", rgb(colour), hsl(colour)));
                if hit.clicked {
                    self.colours.remove(n);
                    self.colours.push(colour);
                    ui.s.again = true;
                }
            }
            if let Some(colour) = self.colours.last() {
                last.take_left(6.);
                ui.text(last, &format!("#{colour:06X}"), Style::Strong, t.text);
            }
        } else {
            let hint = if self.picker {
                tr("Стрелки — сдвиг на пиксель  ·  Esc — выход", "Arrows move one pixel  ·  Esc to exit")
            } else if let Some(span) = self.spans.last() {
                let tag = span.label();
                ui.text(last.take_left(c.measure(&tag, Style::Strong) + 12.), &tag, Style::Strong, t.text);
                tr("Стрелки — сдвиг  ·  Колесо — допуск  ·  Esc — выход", "Arrows to nudge  ·  Wheel adjusts tolerance  ·  Esc to exit")
            } else {
                tr("Щелчок — зафиксировать  ·  Потяните для замера области", "Click to keep a measurement  ·  Drag to measure an area")
            };
            ui.text(last, hint, Style::Small, t.muted);
        }
        if has && (edit || ui.i.key(VK_E)) && !self.empty() {
            match self.make_picture() {
                Ok(out) => {
                    *self.result.borrow_mut() = Some(out);
                    self.waker.close();
                }
                Err(e) => self.message = e.message(),
            }
        }
        if !self.message.is_empty() {
            let area = rect(r.x, r.y + if self.upper { r.h + 6. } else { -34. }, r.w, 30.);
            c.fill(area, 6., t.panel);
            c.text(area, &self.message, Style::Small, t.red, Align::Centre);
        }
    }
}

fn draw_span(c: &Canvas, s: Span, live: bool) {
    let d = c.scale;
    let b = rect(s.at.0 as f32 / d, s.at.1 as f32 / d, s.size.0 as f32 / d, s.size.1 as f32 / d);
    let ink = if live { hex(0xffbc4d) } else { hex(0x52e3cd) };
    let line = |p, q| {
        c.line(p, q, 3., hex(0x16181c).fade(0.85));
        c.line(p, q, 1.4, ink);
    };
    match s.axis {
        Axis::Both => {
            c.fill(b, 0., ink.fade(if live { 0.08 } else { 0.04 }));
            c.stroke(b, 0., 3., hex(0).fade(0.65));
            c.stroke(b, 0., 1.4, ink);
        }
        Axis::Horizontal => {
            line((b.x, b.y), (b.right(), b.y));
            for x in [b.x, b.right()] {
                line((x, b.y - 6.), (x, b.y + 6.));
            }
        }
        Axis::Vertical => {
            line((b.x, b.y), (b.x, b.bottom()));
            for y in [b.y, b.bottom()] {
                line((b.x - 6., y), (b.x + 6., y));
            }
        }
    }
    let label = s.label();
    let w = c.measure(&label, Style::SmallStrong) + 18.;
    let x = (b.middle().0 - w * 0.5).clamp(4., (c.area().w - w - 4.).max(4.));
    let y = if b.y > 37. { b.y - 34. } else { (b.bottom() + 8.).min(c.area().h - 30.) };
    let tag = rect(x, y, w, 26.);
    c.fill(tag, 5., hex(0x131416).fade(0.94));
    c.text(tag, &label, Style::SmallStrong, ink, Align::Centre);
}
fn magnifier(c: &Canvas, src: &Image, at: Point, colour: u32, bar: Rect) {
    let all = c.area();
    if all.w < 390. || all.h < 340. {
        return;
    }
    let (px, py) = (at.0 as f32, at.1 as f32);
    let (x, y) = (px / c.scale, py / c.scale);
    let mut card = rect(if x + 206. > all.w { x - 198. } else { x + 26. }, if y + 288. > all.h { y - 280. } else { y + 24. }, 168., 252.);
    if card.common(bar).h > 0. && card.common(bar).w > 0. {
        card.x = if x > all.w * 0.5 { 12. } else { all.w - 180. };
        card.y = (all.h * 0.5 - 126.).max(6.);
    }
    c.shadow(card, 10., 0.8);
    c.fill(card, 10., DARK.panel);
    c.stroke(card.inset(0.5), 10., 1., DARK.line);
    let mut body = card.inset(12.);
    let lens = body.take_top(143.);
    c.clip(lens);
    c.nearest(src, rect(px - 5., py - 5., 11., 11.), lens);
    c.unclip();
    c.stroke(lens.inset(65.), 0., 3., hex(0));
    c.stroke(lens.inset(65.), 0., 1., hex(0xffffff));
    body.take_top(10.);
    let mut tag = body.take_top(28.);
    c.fill(tag.take_left(28.), 5., hex(colour));
    tag.take_left(10.);
    c.text(tag, &format!("#{colour:06X}"), Style::Heading, DARK.text, Align::Left);
    body.take_top(4.);
    c.text(body.take_top(20.), &rgb(colour), Style::Small, DARK.muted, Align::Left);
    c.text(body, &hsl(colour), Style::Small, DARK.muted, Align::Left);
    c.ring(((px + 0.5) / c.scale, (py + 0.5) / c.scale), 7., 3., hex(0));
    c.ring(((px + 0.5) / c.scale, (py + 0.5) / c.scale), 7., 1.5, hex(0xffffff));
}

impl App for Inspector {
    fn theme(&self) -> Theme {
        DARK
    }
    fn frame(&mut self, ui: &mut Ui) {
        let c = ui.c;
        let all = c.area();
        if self.image.as_ref().is_none_or(|(id, _)| *id != c.serial) {
            self.image = c.load(self.shot.width, self.shot.height, &self.shot.pixels).ok().map(|v| (c.serial, v));
        }
        let Some((_, image)) = &self.image else {
            self.waker.close();
            return;
        };
        c.nearest(image, rect(0., 0., self.shot.width as f32, self.shot.height as f32), all);
        let width = (all.w - 24.).clamp(300., 730.);
        let bar = rect((all.w - width) / 2., if self.upper { 16. } else { all.h - 116. }, width, 100.);
        if ui.i.key(VK_ESCAPE) || ui.i.right {
            if self.start.take().is_some() {
                return;
            }
            if ui.i.right && !self.empty() {
                self.undo();
                ui.s.again = true;
                return;
            }
            self.waker.close();
            return;
        }
        if ui.i.ctrl_key('Z') || ui.i.key(VK_BACK) {
            self.undo();
        }
        if !self.picker {
            if ui.i.key(VK_H) {
                self.axis = Axis::Horizontal;
            }
            if ui.i.key(VK_V) {
                self.axis = Axis::Vertical;
            }
            if ui.i.key(VK_SPACE) && !ui.has_key_focus() {
                self.axis = match self.axis {
                    Axis::Both => Axis::Horizontal,
                    Axis::Horizontal => Axis::Vertical,
                    Axis::Vertical => Axis::Both,
                };
            }
            if ui.i.wheel != 0. {
                self.tolerance = (self.tolerance as f32 + ui.i.wheel * 3.).round().clamp(0., 96.) as u8;
            }
        }
        let at = self.step(ui);
        let active = self.start.is_some() || (!bar.has(ui.i.mouse) && ui.touch(id("inspection board", 0), all).hot);
        if active {
            ui.s.pointer = Pointer::Cross;
        }
        let mut current = None;
        if active {
            if ui.i.pressed {
                self.start = Some(at);
            }
            let measurement = if let Some(start) = self.start
                && start != at
            {
                Span::manual(start, at)
            } else if !self.picker {
                run(&self.shot, at, self.axis, self.tolerance)
            } else {
                Span::manual(at, at)
            };
            if (ui.i.released && self.start.is_some()) || (ui.i.key(VK_RETURN) && !ui.has_key_focus()) {
                self.pin(at, measurement);
            } else if !self.picker {
                current = Some(measurement);
            }
        }
        if self.picker {
            if active && let Some((_, src)) = &self.image {
                magnifier(c, src, at, sample(&self.shot, at), bar);
            }
        } else {
            for &s in &self.spans {
                draw_span(c, s, false);
            }
            if let Some(s) = current
                && !self.spans.contains(&s)
            {
                draw_span(c, s, true);
            }
        }
        if self.start.is_none() {
            self.bar(ui, bar);
        }
    }
}

pub fn open(shot: Shot, origin: (i32, i32), picker: bool) -> Result<(), String> {
    i18n::set(Config::load().lang);
    let label = if picker { tr("Палитра", "Palette") } else { tr("Линейка", "Ruler") };
    let look = Look {
        class: "RePlayInspector",
        title: format!("{label} · RePlay"),
        size: (0., 0.),
        smallest: (0., 0.),
        resizable: false,
        cover: Some((origin.0, origin.1, shot.width as i32, shot.height as i32)),
    };
    let result = Rc::new(RefCell::new(None));
    let edit = result.clone();
    window::run(look, move |waker| Box::new(Inspector::new(shot, picker, waker, edit))).map_err(|e| e.message())?;
    if let Some(picture) = result.take() {
        crate::annotate::run(picture, label.into())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::Stage;
    fn example() -> Shot {
        let c = Canvas::new(None, (1440, 900), 1.).unwrap();
        c.begin(hex(0xe0e8ee));
        c.fill(rect(120., 124., 1200., 584.), 22., hex(0xffffff));
        for (n, rgb) in [0x20324a, 0x4c8cff, 0x45b29d, 0xffb65e, 0xebe6ef].into_iter().enumerate() {
            c.fill(rect(200. + n as f32 * 218., 212., 170., 334.), 0., hex(rgb));
        }
        c.end().unwrap();
        Shot { width: 1440, height: 900, pixels: c.read().unwrap() }
    }
    fn keep(stage: &Stage, name: &str) {
        if let Some(folder) = std::env::var_os("REPLAY_LOOKS") {
            let (w, h, mut data) = stage.read().unwrap();
            replay_engine::picture::save(&std::path::Path::new(&folder).join(format!("{name}.png")), w, h, &mut data).unwrap();
        }
    }
    #[test]
    fn keep_physical_measurements_switch_to_colour_and_export_only_swatches() {
        if std::env::var_os("REPLAY_RENDER_RU").is_some() {
            i18n::set(replay_core::config::Lang::Ru);
        }
        let result = Rc::new(RefCell::new(None));
        let mut app = Inspector::new(example(), false, Waker::NONE, result.clone());
        let mut stage = Stage::new((960., 600.), 1.5).unwrap();
        stage.bare = true;
        stage.click(&mut app, 205., 230.);
        assert_eq!(app.spans[0], Span { at: (200, 212), size: (170, 334), axis: Axis::Both });
        stage.key(&mut app, VK_H, false);
        stage.click(&mut app, 265., 270.);
        assert_eq!(app.spans[1].label(), "48 px");
        stage.key(&mut app, VK_RIGHT, false);
        assert_eq!(app.spans[1].at.0, 371);
        stage.press(&mut app, 405., 120.);
        stage.point(&mut app, 562., 398.);
        stage.release(&mut app);
        assert_eq!(app.spans[2].size, (237, 418));
        stage.key(&mut app, VK_Z, true);
        assert_eq!(app.spans.len(), 2);
        stage.key(&mut app, VK_V, false);
        stage.point(&mut app, 477., 211.);
        keep(&stage, "ruler");
        stage.click(&mut app, 281., 512.);
        assert!(app.picker);
        stage.click(&mut app, 330., 243.);
        stage.click(&mut app, 202., 206.);
        stage.click(&mut app, 92., 223.);
        assert_eq!(app.colours, [0x4c8cff, 0x20324a, 0xffffff]);
        stage.point(&mut app, 481., 231.);
        keep(&stage, "picker");
        stage.key(&mut app, VK_E, false);
        let card = result.take().unwrap();
        assert_eq!((card.width, card.height), (672, 268));
        assert_eq!(sample(&card, (54, 52)), 0x4c8cff);
        assert_eq!(sample(&card, (60, 130)), 0x20324a);
        assert_eq!(sample(&card, (60, 210)), 0xffffff);
    }
}
