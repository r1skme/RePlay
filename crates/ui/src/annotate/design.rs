//! Optional presentation frame for screenshots. Layout uses original
//! pixels. Adding the frame never scales down the source or alters marks.
use super::*;
use replay_core::{files, paths};
use serde::{Deserialize, Serialize};

const COLORS: [[u32; 3]; 8] = [
    [0x132044, 0x375dc5, 0x7fb5ff],
    [0x24384d, 0x187f81, 0x91d3ad],
    [0x30234d, 0x8559c1, 0xe6abdf],
    [0x742b53, 0xe56957, 0xffbf6b],
    [0x9abaca, 0xe8f4fa, 0xc5cadf],
    [0x20222a, 0x393d4e, 0x181922],
    [0xfffdf8; 3],
    [0x12141a; 3],
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Frame {
    colors: [u32; 3],
    angle: u16,
    clear: bool,
    ratio: usize,
    pad: u32,
    round: u32,
    border: bool,
    shadow: u32,
    #[serde(skip)]
    caption: String,
}
impl Default for Frame {
    fn default() -> Self {
        Self { colors: COLORS[0], angle: 35, clear: false, ratio: 0, pad: 12, round: 3, border: true, shadow: 62, caption: String::new() }
    }
}

impl Frame {
    fn good(&self) -> bool {
        self.colors.iter().all(|v| *v <= 0xffffff) && self.angle <= 360 && self.ratio <= 4 && self.pad <= 35 && self.round <= 16 && self.shadow <= 100
    }
    fn read(path: &Path) -> Option<Self> {
        if path.metadata().ok()?.len() > 2048 {
            return None;
        }
        serde_json::from_slice::<Self>(&std::fs::read(path).ok()?).ok().filter(Self::good)
    }
    fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        files::replace_document(path, &serde_json::to_vec_pretty(self)?)
    }
    fn bounds(&self, inner: Rect) -> Rect {
        let mut p = (inner.w.min(inner.h) * self.pad as f32 / 100.).round();
        if !self.caption.trim().is_empty() {
            p = p.max((inner.w * 0.065).clamp(34., 144.).round());
        }
        let (mut width, mut height) = (inner.w + 2. * p, inner.h + 2. * p);
        if let Some(&(w, h)) = [(16., 9.), (1., 1.), (4., 5.), (9., 16.)].get(self.ratio.wrapping_sub(1)) {
            let k = (width / w).max(height / h).ceil();
            (width, height) = (w * k, h * k);
        }
        rect(inner.x - ((width - inner.w) / 2.).floor(), inner.y - ((height - inner.h) / 2.).floor(), width, height)
    }

    fn backdrop(&self, c: &Canvas, outer: Rect, inner: Rect, radius: f32) {
        if !self.clear {
            c.gradient(outer, 0., self.colors, self.angle as f32);
        }
        let side = inner.w.min(inner.h);
        let depth = side * 0.066;
        if self.shadow > 0 {
            // Integrate a falloff with nested rounded rectangles. Clip the
            // result to the canvas so the preview matches the saved pixels.
            let strength = self.shadow as f32 / 100.;
            for n in (0..28).rev() {
                let u = n as f32 / 28.;
                let offset = u * depth;
                let r = inner.inset(-offset).moved(0., depth * 0.42);
                c.fill(r, radius + offset, hex(0x040617).fade((1. - u).powf(1.4) * 0.065 * strength));
            }
        }
    }

    fn front(&self, c: &Canvas, outer: Rect, inner: Rect, radius: f32) {
        if self.border {
            let w = (inner.w.min(inner.h) / 600.).clamp(1., 6.);
            c.stroke(inner.inset(-w / 2.), radius + w / 2., w, hex(0xffffff).fade(0.56));
        }
        let label = self.caption.trim();
        if !label.is_empty() {
            let h = (outer.bottom() - inner.bottom()).min((inner.w * 0.084).clamp(42., 172.));
            let center_y = inner.bottom() + h * 0.56;
            let k = (h / 52.).clamp(0.75, 4.);
            c.placed(outer.middle().0, center_y, k, || {
                let w = (c.measure(label, Style::Strong) + 32.).min(outer.w / k - 8.);
                if w < 12. {
                    return;
                }
                let area = rect(-w / 2., -13., w, 26.);
                c.fill(area, 13., hex(0x06080f).fade(0.68));
                c.text(area.pad(11., 0.), label, Style::Strong, hex(0xffffff), Align::Centre);
            });
        }
    }
}

impl Sheet {
    pub(super) fn bounds(&self) -> Rect {
        self.frame.as_ref().map_or(self.crop, |f| f.bounds(self.crop))
    }
    pub(super) fn transparent(&self, source: bool) -> bool {
        self.frame.as_ref().map_or(source, |f| f.clear)
    }
    pub(super) fn composed(&self, c: &Canvas, image: &Image, temporary: Option<&Mark>, stale: Option<(&[Mark], f32)>) {
        if let Some(frame) = &self.frame {
            let bounds = self.bounds();
            let radius = (self.crop.w.min(self.crop.h) * frame.round as f32 / 100.).round();
            c.clip(bounds);
            frame.backdrop(c, bounds, self.crop, radius);
            c.masked(self.crop, radius, || self.draw(c, image, temporary, stale));
            frame.front(c, bounds, self.crop, radius);
            c.unclip();
        } else {
            self.draw(c, image, temporary, stale);
        }
    }
}

pub(super) struct Studio {
    original: Option<Frame>,
    path: PathBuf,
    saved: Option<Frame>,
    message: String,
}

impl Editor {
    pub(super) fn decorate(&mut self) {
        if self.drag.is_some() || self.busy.is_some() {
            return;
        }
        let path = paths::data().join("screenshot-style.json");
        let saved = Frame::read(&path);
        let original = self.sheet.frame.clone();
        self.sheet.frame.get_or_insert_with(|| saved.clone().unwrap_or_default());
        self.design = Some(Studio { original, saved, path, message: String::new() });
        self.choose(Tool::Select);
        self.reset_view();
        self.waker.wake();
    }
    pub(super) fn apply_style(&mut self, accept: bool) {
        if let Some(studio) = self.design.take() {
            let draft = std::mem::replace(&mut self.sheet.frame, studio.original);
            if accept && draft != self.sheet.frame {
                self.remember();
                self.sheet.frame = draft;
            }
            self.waker.wake();
        }
    }
}

fn slider(ui: &mut Ui, label: &str, r: &mut Rect, n: usize, v: &mut u32, max: f32) {
    let mut line = r.take_top(23.);
    ui.c.text(line.take_right(82.), &format!("{} %", *v), Style::SmallStrong, ui.t.muted, Align::Right);
    ui.text(line, label, Style::Body, ui.t.text);
    let mut current = *v as f32;
    if ui.slider(id("backdrop value", n), r.take_top(26.).pad(-6., 0.), &mut current, 0., max) {
        *v = current.round() as u32;
    }
    r.take_top(5.);
}

impl Studio {
    fn controls(&mut self, ui: &mut Ui, space: Rect, frame: &mut Frame) {
        let dy = ui.begin_scroll(id("style scroll", 0), space, 609.);
        let mut r = rect(space.x + 20., space.y + 9. - dy, space.w - 40., 610.);
        let mut row = r.take_top(31.);
        if ui.button_on(id("load my style", 0), row.take_right(136.), tr("Мой стиль", "My style"), Some('\u{e8b7}'), Kind::Ghost, self.saved.is_some())
            && let Some(saved) = &self.saved
        {
            let caption = std::mem::take(&mut frame.caption);
            *frame = saved.clone();
            frame.caption = caption;
        }
        ui.text(row, tr("Фон", "Background"), Style::Strong, ui.t.text);
        r.take_top(6.);
        for y in 0..2 {
            let mut row = r.take_top(43.);
            let w = (row.w - 24.) * 0.25;
            for x in 0..4 {
                let n = y * 4 + x;
                let cell = row.take_left(w);
                row.take_left(8.);
                let hit = ui.control(id("backdrop color", n), cell);
                if hit.clicked {
                    frame.colors = COLORS[n];
                    frame.clear = false;
                }
                let selected = frame.colors == COLORS[n] && !frame.clear;
                ui.c.gradient(cell.inset(2.), 5., COLORS[n], frame.angle as f32);
                if selected || hit.hot || hit.focused {
                    ui.c.stroke(cell.inset(-0.5), 7., 1.5, if selected { ui.t.accent } else { ui.t.text });
                }
                if selected {
                    let badge = rect(cell.right() - 22., cell.bottom() - 22., 17., 17.);
                    ui.c.fill(badge, 9., ui.t.accent);
                    ui.c.icon(badge, '\u{e73e}', Style::IconSmall, ui.t.on_accent);
                }
            }
            r.take_top(7.);
        }
        let mut row = r.take_top(34.);
        for (n, color) in frame.colors.iter_mut().enumerate() {
            if let Some(picked) = ui.colour_button(id("design picked", n), row.take_left(36.), *color, true) {
                *color = picked;
                frame.clear = false;
            }
        }
        if ui.icon_button(id("flip ramp", 0), row.take_left(35.), '\u{e8ab}', tr("Повернуть градиент", "Turn gradient")) {
            frame.angle = (frame.angle + 45) % 360;
            frame.clear = false;
        }
        if ui.button(id("plain ramp", 0), row.take_right(128.), tr("Один цвет", "Solid colour"), None, Kind::Plain) {
            frame.colors = [frame.colors[0]; 3];
            frame.clear = false;
        }
        let mut row = r.take_top(42.);
        ui.toggle(id("alpha ramp", 0), row.take_right(48.), &mut frame.clear);
        ui.text(row, tr("Прозрачный фон в PNG", "Transparent PNG background"), Style::Body, ui.t.text);
        r.take_top(6.);
        ui.c.hair(r.x, r.y, r.w, 0., ui.t.line);
        r.take_top(7.);
        ui.text(r.take_top(27.), tr("Формат", "Aspect ratio"), Style::Strong, ui.t.text);
        let ratios = [tr("По снимку", "Fit"), "16:9", "1:1", "4:5", "9:16"];
        if let Some(n) = ui.segments(id("image aspect", 0), r.take_top(33.), &ratios, frame.ratio) {
            frame.ratio = n;
        }
        r.take_top(13.);
        slider(ui, tr("Отступ", "Padding"), &mut r, 0, &mut frame.pad, 35.);
        slider(ui, tr("Скругление", "Corner radius"), &mut r, 1, &mut frame.round, 16.);
        slider(ui, tr("Тень", "Shadow"), &mut r, 2, &mut frame.shadow, 100.);
        let mut row = r.take_top(34.);
        ui.toggle(id("decoration line", 0), row.take_right(48.), &mut frame.border);
        ui.text(row, tr("Тонкая рамка", "Thin outline"), Style::Body, ui.t.text);
        r.take_top(6.);
        ui.text(r.take_top(26.), tr("Подпись под снимком", "Caption below the image"), Style::Strong, ui.t.text);
        if ui.field(id("image caption", 0), r.take_top(34.), &mut frame.caption, tr("Необязательно", "Optional")) && frame.caption.chars().count() > 120
        {
            frame.caption = frame.caption.chars().take(120).collect();
        }
        ui.end_scroll();
    }
}

impl Editor {
    pub(super) fn design_panel(&mut self, ui: &mut Ui, mut area: Rect) {
        let Some(studio) = self.design.as_mut() else { return };
        let mut head = area.take_top(48.);
        ui.c.fill(head, 0., ui.t.panel);
        head.take_left(16.);
        let back = head.take_left(36.).pad(0., 7.);
        ui.s.solid.push(back);
        let cancel = ui.icon_button(id("cancel frame", 0), back, '\u{e72b}', tr("Назад без изменений · Esc", "Back without changes · Esc"));
        head.take_left(8.);
        ui.text(head.take_left(186.), tr("Оформление", "Presentation"), Style::Heading, ui.t.text);
        let neutral = rect(head.right() - 310., 7., 150., 34.);
        ui.s.solid.push(neutral);
        let plain = ui.button(id("clear style", 0), neutral, tr("Без оформления", "Remove style"), None, Kind::Ghost);
        let mut right = area.take_right(334.);
        ui.c.fill(right, 0., ui.t.panel);
        let mut commands = right.take_bottom(70.).pad(16., 16.);
        ui.c.hair(right.x, right.y, 0., right.h + 70., ui.t.line);
        ui.c.hair(right.x, right.bottom(), right.w, 0., ui.t.line);
        let main = commands.take_right(144.);
        commands.take_right(8.);
        let frame = self.sheet.frame.as_mut().unwrap();
        studio.controls(ui, right, frame);
        if ui.button(id("save style", 0), commands, tr("Запомнить", "Save style"), Some('\u{e74e}'), Kind::Plain) {
            match frame.save(&studio.path) {
                Ok(()) => {
                    let mut saved = frame.clone();
                    saved.caption.clear();
                    studio.saved = Some(saved);
                    studio.message = tr("Стиль сохранён без текста подписи", "Style saved without the caption text").into();
                }
                Err(e) => studio.message = e.to_string(),
            }
        }
        let settings = frame.clone();
        let crop = self.sheet.crop;
        let bounds = settings.bounds(crop);
        let k = self.percent as f32 / 100.;
        let size = ((bounds.w * k).round().max(1.) as u32, (bounds.h * k).round().max(1.) as u32);
        let valid = picture::valid_size(size.0, size.1);
        let confirm = ui.button_on(id("apply frame", 0), main, tr("Применить", "Apply"), Some('\u{e73e}'), Kind::Primary, valid);
        let footer = area.take_bottom(50.).pad(14., 0.);
        let note = if !valid {
            tr("Слишком большой файл. Уменьшите отступ или масштаб.", "Image too large. Reduce the padding or scale.").into()
        } else if studio.message.is_empty() {
            format!("{} × {} px   ·   {}", size.0, size.1, tr("Исходник останется без изменений", "The original stays intact"))
        } else {
            studio.message.clone()
        };
        ui.c.text(footer, &note, Style::SmallStrong, if valid { ui.t.muted } else { ui.t.red }, Align::Centre);
        let canvas = area.pad(30., 28.);
        let scale = (canvas.w / bounds.w).min(canvas.h / bounds.h).clamp(0.001, 1.25);
        let outer = canvas.centred(bounds.w * scale, bounds.h * scale);
        if let Some((image, stale)) = self.preview.sync(ui.c, &self.source, &self.sheet, self.waker, false) {
            ui.c.shadow(outer, 2., 0.4);
            ui.c.clip(outer);
            if settings.clear && self.config.shots.format == ShotFormat::Png {
                crate::images::checker(ui.c, outer, 10.);
            } else {
                ui.c.fill(outer, 0., hex(0xffffff));
            }
            ui.c.placed(outer.x - bounds.x * scale, outer.y - bounds.y * scale, scale, || {
                self.sheet.composed(ui.c, image, None, stale.map(|m| (m, (4. / (scale * ui.c.scale)).max(1.))));
            });
            ui.c.unclip();
            if stale.is_some() {
                ui.s.later = Some(80);
            }
        }
        let key = !ui.s.has_popup();
        let save = key && ui.i.ctrl_key('S');
        if cancel || key && ui.i.key(VK_ESCAPE) && !ui.is_editing() {
            self.apply_style(false);
            ui.s.again = true;
        } else if plain || valid && (confirm || save || key && ui.i.key(VK_RETURN) && !ui.is_editing() && !ui.has_key_focus()) {
            if plain {
                self.sheet.frame = None;
            }
            self.apply_style(true);
            ui.s.again = true;
            if save {
                self.finish(if ui.i.shift { Action::SaveAs } else { Action::Save });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cropped_style_keeps_source_coordinates_and_clips_redactions_and_transparency() {
        let shot = Shot { width: 246, height: 180, pixels: [23u8, 106, 222, 255].repeat(246 * 180) };
        let mut sheet = Sheet::new(&shot);
        sheet.crop = rect(67., 43., 125., 91.);
        let mut cover = Mark::new(Tool::Cover, (91., 76.), 0xffffff, 2.);
        cover.stretch((123., 104.), false);
        sheet.marks.push(cover);
        let mut logo = Mark::new(Tool::Frame, (-12., 2.), 0x00ff00, 4.);
        logo.stretch((76., 88.), false);
        logo.filled = true;
        sheet.marks.push(logo);
        sheet.frame = Some(Frame { ratio: 1, pad: 20, round: 16, clear: true, border: false, shadow: 0, ..Default::default() });
        let bounds = sheet.bounds();
        assert_eq!((bounds.w, bounds.h), (240., 135.));
        for percent in [100, 50, 25] {
            let image = sheet.render_image(&shot, percent, true, None).unwrap();
            let sample = |x: f32, y: f32| {
                let p = percent as f32 / 100.;
                let x = ((x - bounds.x) * p) as u32;
                let y = ((y - bounds.y) * p) as u32;
                let index = ((y * image.width + x) * 4) as usize;
                &image.pixels[index..index + 4]
            };
            assert_eq!(sample(26., 75.), [0; 4]);
            assert_eq!(sample(105., 84.), [14, 14, 14, 255]);
            assert_eq!(sample(151., 104.), [23, 106, 222, 255]);
            if percent == 100 {
                assert_eq!(sample(68., 44.), [0; 4]);
                assert_eq!(sample(71., 78.), [0, 255, 0, 255]);
            }
        }
        sheet.frame.as_mut().unwrap().clear = false;
        let plain = sheet.render_image(&shot, 100, false, None).unwrap();
        assert_ne!(&plain.pixels[0..3], &plain.pixels[plain.pixels.len() - 4..][..3]);
        assert!(plain.pixels.chunks_exact(4).all(|p| p[3] == 255));
    }

    #[test]
    fn personal_style_only_saves_appearance() {
        let path = std::env::temp_dir().join(format!("replay-style-{}.json", std::process::id()));
        assert!(!path.exists());
        let mut style = Frame { caption: "example caption".into(), pad: 18, ratio: 4, ..Default::default() };
        style.save(&path).unwrap();
        style.caption.clear();
        assert_eq!(Frame::read(&path), Some(style.clone()));
        assert!(!std::fs::read_to_string(&path).unwrap().contains("example caption"));
        style.round = 111;
        style.save(&path).unwrap();
        assert!(Frame::read(&path).is_none());
        std::fs::remove_file(path).unwrap();
    }
}
