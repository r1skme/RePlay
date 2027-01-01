//! One native palette for both editors. Temporary colour choices stay in
//! the popup and become a single undoable change on confirmation.
use super::*;
use replay_core::tr;

fn parse_hex(text: &str) -> Option<u32> {
    let s = text.trim();
    let s = s.strip_prefix('#').unwrap_or(s);
    if !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    match s.len() {
        3 => Some(((v >> 8) << 16 | (v >> 4 & 15) << 8 | v & 15) * 17),
        6 => Some(v),
        _ => None,
    }
}

fn hsv(rgb: u32) -> [f32; 3] {
    let Colour { r, g, b, .. } = hex(rgb);
    let max = r.max(g).max(b);
    let range = max - r.min(g).min(b);
    let hue = if range == 0. {
        0.
    } else if max == r {
        ((g - b) / range).rem_euclid(6.)
    } else if max == g {
        2. + (b - r) / range
    } else {
        4. + (r - g) / range
    };
    [hue / 6., if max == 0. { 0. } else { range / max }, max]
}
fn rgb([h, s, v]: [f32; 3]) -> u32 {
    let t = h * 6.;
    let x = 1. - (t.rem_euclid(2.) - 1.).abs();
    let channels = match t as i32 {
        0 => [1., x, 0.],
        1 => [x, 1., 0.],
        2 => [0., 1., x],
        3 => [0., x, 1.],
        4 => [x, 0., 1.],
        _ => [1., 0., x],
    };
    let [r, g, b] = channels.map(|k| ((1. - s + k * s) * v * 255.).round() as u32);
    (r << 16) | (g << 8) | b
}

pub(super) struct Palette {
    id: Id,
    from: Rect,
    original: u32,
    tone: [f32; 3],
    value: String,
    fresh: bool,
    field: Option<(u32, f32, Image)>,
    hue: Option<(u32, Image)>,
}
impl Palette {
    fn new(id: Id, from: Rect, original: u32) -> Self {
        Self { id, from, original, tone: hsv(original), value: format!("#{original:06X}"), fresh: true, field: None, hue: None }
    }
    fn set(&mut self, value: u32) {
        self.tone = hsv(value);
        self.value = format!("#{value:06X}");
    }
    fn area(&self, screen: Rect) -> Rect {
        let w = 302.;
        let h = 324.;
        let x = (self.from.middle().0 - w / 2.).clamp(screen.x + 8., (screen.right() - 8. - w).max(screen.x + 8.));
        let edge = screen.y + if screen.h >= h + 60. { 44. } else { 8. };
        let y = if self.from.bottom() + h + 16. <= screen.bottom() {
            self.from.bottom() + 7.
        } else {
            (self.from.y - h - 7.).clamp(edge, (screen.bottom() - 8. - h).max(edge))
        };
        rect(x, y, w, h)
    }
    fn ramp(&mut self, c: &Canvas, field: Rect, bar: Rect) {
        let [h, s, v] = self.tone;
        if self.field.as_ref().is_none_or(|(serial, hue, _)| *serial != c.serial || *hue != h) {
            let mut pixels = Vec::with_capacity(64 * 64 * 4);
            for y in 0..64 {
                for x in 0..64 {
                    pixels.extend_from_slice(&(rgb([h, x as f32 / 63., 1. - y as f32 / 63.]) | 0xff000000).to_le_bytes());
                }
            }
            self.field = c.load(64, 64, &pixels).ok().map(|image| (c.serial, h, image));
        }
        if self.hue.as_ref().is_none_or(|(serial, _)| *serial != c.serial) {
            let pixels: Vec<_> = (0..181).flat_map(|i| (rgb([i as f32 / 180., 1., 1.]) | 0xff000000).to_le_bytes()).collect();
            self.hue = c.load(1, 181, &pixels).ok().map(|image| (c.serial, image));
        }
        if let Some((_, _, img)) = &self.field {
            c.image_part(img, rect(0., 0., 64., 64.), field, 5., 1.);
        }
        if let Some((_, img)) = &self.hue {
            c.image_part(img, rect(0., 0., 1., 181.), bar, 4., 1.);
        }
        let point = (field.x + field.w * s, field.y + field.h * (1. - v));
        c.ring(point, 6., 4., hex(0).fade(0.6));
        c.ring(point, 6., 2., hex(0xffffff));
        let marker = rect(bar.x - 3., bar.y + h * bar.h - 4., bar.w + 6., 8.);
        c.stroke(marker.inset(-1.), 3., 2., hex(0).fade(0.60));
        c.stroke(marker, 2., 2., hex(0xffffff));
    }
}

impl Ui<'_> {
    pub(crate) fn colour_button(&mut self, key: Id, area: Rect, current: u32, custom: bool) -> Option<u32> {
        let hit = self.control(key, area);
        let pos = area.middle();
        if custom {
            self.c.disc(pos, 9., hex(current));
            self.c.ring(pos, 11.5, 1.6, self.t.text);
        } else {
            for n in 0..12 {
                let f = n as f32 / 12.;
                let a = f * std::f32::consts::TAU;
                self.c.disc((pos.0 + a.cos() * 8., pos.1 + a.sin() * 8.), 2.7, hex(rgb([f, 0.78, 0.95])));
            }
            self.c.line((pos.0 - 3., pos.1), (pos.0 + 3., pos.1), 1.2, self.t.text);
            self.c.line((pos.0, pos.1 - 3.), (pos.0, pos.1 + 3.), 1.2, self.t.text);
        }
        if hit.hot || hit.focused {
            self.c.ring(pos, 14., 1.5, self.t.accent);
        }
        self.tip(key, hit, area, tr("Свой цвет · HEX", "Custom colour · HEX"));
        if hit.clicked {
            self.s.palette = Some(Palette::new(key, area, current));
            self.s.again = true;
        }
        self.chosen(key).map(|v| v as u32)
    }

    pub(super) fn draw_palette(&mut self) {
        let Some(mut p) = self.s.palette.take() else { return };
        let b = p.area(self.floating);
        self.enabled = true;
        self.s.pointer = Pointer::Arrow;
        let value_id = id("custom hex", 0);
        let exit = |ui: &mut Ui| {
            ui.s.edit = Edit::default();
            ui.s.active = 0;
            ui.s.focus = 0;
            ui.s.again = true;
        };
        if self.i.key(VK_ESCAPE) || (self.i.pressed && !b.has(self.i.mouse) && !p.fresh) {
            exit(self);
            return;
        }
        self.c.shadow(b, 12., 0.6);
        self.c.fill(b, 12., self.t.panel);
        self.c.stroke(b, 12., 1., self.t.line);
        let mut content = b.inset(16.);
        let mut top = content.take_top(34.);
        let hex_box = top.take_right(117.);
        let original = top.take_right(32.);
        let selected = top.take_right(32.);
        self.text(top, tr("Цвет", "Colour"), Style::Heading, self.t.text);
        self.c.disc(original.middle(), 11., hex(p.original));
        self.c.ring(original.middle(), 11., 1., self.t.text.fade(0.28));
        let hit = self.control(id("original ink", 0), original);
        if hit.clicked {
            p.set(p.original);
        }
        self.tip(id("original ink", 0), hit, original, tr("Исходный цвет", "Original colour"));
        content.take_top(14.);
        let mut field = content.take_top(148.);
        let hue = field.take_right(18.);
        field.take_right(15.);
        let mut move_to = |r: Rect, n: usize| {
            let t = self.touch(id("colour position", n), r.inset(-4.));
            if t.hot || t.held {
                self.s.pointer = Pointer::Cross;
            }
            if !t.held && !t.pressed && !t.clicked {
                return None;
            }
            Some((((self.i.mouse.0 - r.x) / r.w).clamp(0., 1.), ((self.i.mouse.1 - r.y) / r.h).clamp(0., 1.)))
        };
        if let Some((x, y)) = move_to(field, 0) {
            p.tone[1] = x;
            p.tone[2] = 1. - y;
            p.value = format!("#{:06X}", rgb(p.tone));
        }
        if let Some((_, y)) = move_to(hue, 1) {
            p.tone[0] = y;
            p.value = format!("#{:06X}", rgb(p.tone));
        }
        content.take_top(11.);
        let swatches = content.take_top(28.);
        let mut colours = self.s.recent.clone();
        for v in [0xff5d50, 0xffa620, 0xffd038, 0x44d48a, 0x4580ff, 0xab80ff, 0xffffff, 0x18191c] {
            if !colours.contains(&v) {
                colours.push(v);
            }
        }
        for (i, value) in colours.into_iter().take(8).enumerate() {
            let x = swatches.x + 12. + i as f32 * (swatches.w - 24.) / 7.;
            let pos = (x, swatches.middle().1);
            let t = self.control(id("recent colour", i), rect(x - 14., swatches.y, 28., 28.));
            self.c.disc(pos, 9., hex(value));
            self.c.ring(pos, 9., 1., self.t.text.fade(0.25));
            if t.hot || t.focused {
                self.c.ring(pos, 12., 1.5, self.t.accent);
            }
            if t.clicked {
                p.set(value);
            }
        }
        if self.field(value_id, hex_box, &mut p.value, "#RRGGBB") {
            p.value = p.value.chars().take(20).collect();
            if let Some(value) = parse_hex(&p.value) {
                p.tone = hsv(value);
            }
        }
        let parsed = parse_hex(&p.value);
        if parsed.is_none() {
            self.c.stroke(hex_box, 6., 1.5, self.t.red);
        }
        self.c.disc(selected.middle(), 11., hex(rgb(p.tone)));
        self.c.ring(selected.middle(), 11., 1., self.t.text.fade(0.28));
        p.ramp(self.c, field, hue);
        let mut actions = content.take_bottom(34.);
        let ok = self.button_on(id("apply ink", 0), actions.take_right(132.), tr("Применить", "Apply"), None, Kind::Primary, parsed.is_some());
        actions.take_right(8.);
        if self.button(id("cancel ink", 0), actions, tr("Отмена", "Cancel"), None, Kind::Ghost) {
            exit(self);
            return;
        }
        if (ok || (!p.fresh && self.i.key(VK_RETURN) && !self.has_key_focus()))
            && let Some(v) = parsed
        {
            self.s.recent.retain(|n| *n != v);
            self.s.recent.insert(0, v);
            self.s.recent.truncate(8);
            self.s.chosen = Some((p.id, v as usize));
            exit(self);
            return;
        }
        p.fresh = false;
        self.s.palette = Some(p);
    }
}

#[test]
fn hex_and_hue_roundtrip() {
    for (text, rgb_code) in [("#f90", 0xff9900), ("090B4a", 0x090b4a), (" #ffeE00 ", 0xffee00)] {
        assert_eq!(parse_hex(text), Some(rgb_code));
    }
    for text in ["", "#", "0x8", "🟧", "#fff1", "ff+fff", "#00000000"] {
        assert_eq!(parse_hex(text), None);
    }
    for value in (0..=0xffffff).step_by(337).chain([0xffffff, 0xff0000, 0xff, 0x888888, 0x010101]) {
        assert_eq!(rgb(hsv(value)), value);
    }
}
