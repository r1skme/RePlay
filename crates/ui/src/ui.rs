//! Buttons, switches, lists and text fields. A page is a function that draws them every time something changes, and asks
//! each one on the spot whether it was used. Between changes nothing runs.

use crate::canvas::*;
use std::collections::HashMap;
use std::time::Instant;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Theme {
    pub dark: bool,
    pub back: Colour,
    pub panel: Colour,
    /// Things that can be pressed.
    pub raised: Colour,
    pub hover: Colour,
    pub line: Colour,
    pub text: Colour,
    pub muted: Colour,
    pub accent: Colour,
    /// Accent that is readable as text.
    pub accent_text: Colour,
    pub on_accent: Colour,
    pub red: Colour,
    pub green: Colour,
}

pub const DARK: Theme = Theme {
    dark: true,
    back: hex(0x121314),
    panel: hex(0x1A1B1D),
    raised: hex(0x242629),
    hover: hex(0x2D2F33),
    line: hex(0x2A2C2F),
    text: hex(0xECEBE8),
    muted: hex(0x94938E),
    accent: hex(0xF5A524),
    accent_text: hex(0xF5A524),
    on_accent: hex(0x1B1405),
    red: hex(0xE5484D),
    green: hex(0x46A758),
};

pub const LIGHT: Theme = Theme {
    dark: false,
    back: hex(0xF5F4F1),
    panel: hex(0xFFFFFF),
    raised: hex(0xEAE8E3),
    hover: hex(0xDFDCD5),
    line: hex(0xDFDDD7),
    text: hex(0x1C1C1A),
    muted: hex(0x6B6963),
    accent: hex(0xF0A020),
    accent_text: hex(0x9A5B00),
    on_accent: hex(0x241A04),
    red: hex(0xCE2C31),
    green: hex(0x2B7A3E),
};

#[derive(Default, Clone, Debug)]
pub struct Input {
    pub mouse: (f32, f32),
    pub inside: bool,
    pub down: bool,
    pub pressed: bool,
    pub released: bool,
    pub right: bool,
    pub double: bool,
    pub wheel: f32,
    /// Virtual key codes that went down, with Shift and Ctrl as they were.
    pub keys: Vec<(u16, bool, bool)>,
    pub text: String,
    pub ctrl: bool,
    pub shift: bool,
}

impl Input {
    /// What only counts for one frame.
    pub fn clear(&mut self) {
        (self.pressed, self.released, self.right, self.double, self.wheel) = (false, false, false, false, 0.0);
        self.keys.clear();
        self.text.clear();
    }

    pub fn key(&self, k: VIRTUAL_KEY) -> bool {
        self.keys.iter().any(|x| x.0 == k.0)
    }

    pub fn ctrl_key(&self, letter: char) -> bool {
        self.keys.iter().any(|x| x.0 == letter as u16 && x.2)
    }
}

pub type Id = u64;

/// A number for a widget, from its name and its place in a list.
pub fn id(name: &str, n: usize) -> Id {
    // FNV-1a
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in name.bytes().chain(n.to_le_bytes()) {
        h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
    }
    h
}

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub enum Pointer {
    #[default]
    Arrow,
    Hand,
    Text,
    Across,
    Move,
    Diagonal,
    Opposite,
    Cross,
}

#[derive(Default)]
struct Edit {
    id: Id,
    caret: usize,
    anchor: usize,
    /// How far long text is pushed to the left.
    shift: f32,
}

struct Popup {
    id: Id,
    from: Rect,
    items: Vec<String>,
    current: usize,
    scroll: f32,
    fresh: bool,
    width: f32,
}

/// What stays from one frame to the next.
#[derive(Default)]
pub struct State {
    active: Id,
    pub focus: Id,
    by_keyboard: bool,
    order: Vec<Id>,
    eases: HashMap<Id, f32>,
    scrolls: HashMap<Id, (f32, f32)>,
    popup: Option<Popup>,
    chosen: Option<(Id, usize)>,
    edit: Edit,
    tip: Option<(Id, Instant)>,
    pub pointer: Pointer,
    /// Another frame is needed right away.
    pub again: bool,
    /// Another frame is needed in this many milliseconds.
    pub later: Option<u32>,
    last: Option<Instant>,
    step: f32,
    drag: (f32, f32),
    /// The part of the title bar where the window can't be taken, because something else is there.
    pub solid: Vec<Rect>,
    pub still: bool,
    pub text_wanted: bool,
}

impl State {
    /// `still` leaves out every animation.
    pub fn new(still: bool) -> Self {
        State { still, ..Default::default() }
    }

    pub fn has_popup(&self) -> bool {
        self.popup.is_some()
    }

    pub fn has_choice(&self) -> bool {
        self.chosen.is_some()
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Primary,
    Plain,
    Ghost,
    Danger,
}

/// What the mouse did with a box.
#[derive(Clone, Copy, Default, Debug)]
pub struct Touch {
    pub hot: bool,
    pub held: bool,
    pub pressed: bool,
    pub clicked: bool,
    pub double: bool,
    pub right: bool,
    pub focused: bool,
}

pub struct Ui<'a> {
    pub c: &'a Canvas,
    pub i: &'a Input,
    pub s: &'a mut State,
    pub t: Theme,
    clips: Vec<Rect>,
    /// False while something lies above: then widgets are only drawn.
    pub enabled: bool,
}

impl<'a> Ui<'a> {
    pub fn new(c: &'a Canvas, i: &'a Input, s: &'a mut State, t: Theme) -> Self {
        let now = Instant::now();
        s.step = s.last.map_or(0.016, |l| (now - l).as_secs_f32().min(0.05));
        s.last = Some(now);
        (s.again, s.later, s.pointer, s.text_wanted) = (false, None, Pointer::Arrow, false);
        s.order.clear();
        s.solid.clear();
        if i.pressed {
            s.by_keyboard = false;
            if s.edit.id != 0 {
                s.edit.id = 0;
                s.focus = 0;
            }
        }
        if !i.down && !i.released {
            s.active = 0;
        }
        let free = s.popup.is_none();
        Ui { c, i, s, t, clips: Vec::new(), enabled: free }
    }

    /// Draws what lies above everything and handles the keyboard. Has to come last.
    pub fn finish(mut self) {
        self.draw_popup();
        self.draw_tip();
        if self.i.key(VK_TAB) && !self.s.order.is_empty() {
            let back = self.i.shift;
            let n = self.s.order.len();
            let at = self.s.order.iter().position(|o| *o == self.s.focus);
            let next = match at {
                Some(a) => (a + if back { n - 1 } else { 1 }) % n,
                None if back => n - 1,
                None => 0,
            };
            self.s.focus = self.s.order[next];
            self.s.edit = Edit { id: 0, ..Default::default() };
            self.s.by_keyboard = true;
            self.s.again = true;
        }
    }

    /// Moves smoothly to a value and remembers where it is.
    pub fn ease(&mut self, id: Id, to: f32) -> f32 {
        let step = if self.s.still { 1.0 } else { 1.0 - (-self.s.step * 18.0).exp() };
        let v = self.s.eases.entry(id).or_insert(to);
        *v += (to - *v) * step;
        if (to - *v).abs() < 0.004 * to.abs().max(1.0) {
            *v = to;
        } else {
            self.s.again = true;
        }
        *v
    }

    pub fn touch(&mut self, id: Id, r: Rect) -> Touch {
        let inside = self.i.inside && r.has(self.i.mouse) && self.clips.iter().all(|c| c.has(self.i.mouse));
        let free = self.enabled && (self.s.active == 0 || self.s.active == id);
        let hot = inside && free;
        let mut t = Touch { hot, ..Default::default() };
        if hot && self.i.pressed {
            self.s.active = id;
            self.s.drag = self.i.mouse;
            t.pressed = true;
            t.double = self.i.double;
        }
        t.held = self.s.active == id && self.i.down;
        t.clicked = self.s.active == id && self.i.released && hot;
        t.right = hot && self.i.right;
        t
    }

    /// The same for things that the keyboard can reach as well.
    pub(crate) fn control(&mut self, id: Id, r: Rect) -> Touch {
        let mut t = self.touch(id, r);
        if self.enabled {
            self.s.order.push(id);
            if self.s.focus == id && self.s.by_keyboard {
                t.focused = true;
                if self.i.key(VK_SPACE) || self.i.key(VK_RETURN) {
                    t.clicked = true;
                }
            }
        }
        if t.pressed {
            self.s.focus = id;
        }
        if t.hot {
            self.s.pointer = Pointer::Hand;
        }
        t
    }

    /// Something was reached with Tab, so the space bar belongs to it.
    pub fn has_key_focus(&self) -> bool {
        self.s.focus != 0 && self.s.by_keyboard
    }

    fn focus_ring(&self, r: Rect, radius: f32, t: Touch) {
        if t.focused {
            self.c.stroke(r.inset(-3.0), radius + 3.0, 1.5, self.t.accent);
        }
    }

    /// How far the mouse has moved since it was pressed.
    pub fn dragged(&self) -> (f32, f32) {
        (self.i.mouse.0 - self.s.drag.0, self.i.mouse.1 - self.s.drag.1)
    }

    pub fn push_clip(&mut self, r: Rect) {
        self.c.clip(r);
        self.clips.push(r);
    }

    pub fn pop_clip(&mut self) {
        self.c.unclip();
        self.clips.pop();
    }

    pub fn text(&self, r: Rect, text: &str, style: Style, c: Colour) {
        self.c.text(r, text, style, c, Align::Left);
    }

    pub fn tip(&mut self, id: Id, t: Touch, r: Rect, text: &str) {
        if !t.hot || self.i.down {
            if self.s.tip.is_some_and(|x| x.0 == id) {
                self.s.tip = None;
            }
            return;
        }
        match self.s.tip {
            Some((i, since)) if i == id => {
                if since.elapsed().as_millis() > 450 {
                    self.s.tips(text, r);
                } else {
                    self.s.later = Some(460);
                }
            }
            _ => {
                self.s.tip = Some((id, Instant::now()));
                self.s.later = Some(460);
            }
        }
    }

    fn draw_tip(&mut self) {
        let Some((text, r)) = TIP.take() else { return };
        let w = self.c.measure(&text, Style::Small) + 18.0;
        let area = self.c.area();
        let x = (r.x + r.w / 2.0 - w / 2.0).clamp(6.0, (area.w - w - 6.0).max(6.0));
        let y = if r.bottom() + 34.0 < area.h { r.bottom() + 6.0 } else { r.y - 32.0 };
        let b = rect(x, y, w, 26.0);
        self.c.shadow(b, 5.0, 1.0);
        self.c.fill(b, 5.0, self.t.raised);
        self.c.stroke(b, 5.0, 1.0, self.t.line);
        self.c.text(b, &text, Style::Small, self.t.text, Align::Centre);
    }

    pub fn button_width(&self, label: &str, icon: Option<char>) -> f32 {
        self.c.measure(label, Style::Strong) + 28.0 + if icon.is_some() { 24.0 } else { 0.0 }
    }

    pub fn button(&mut self, id: Id, r: Rect, label: &str, icon: Option<char>, kind: Kind) -> bool {
        self.button_on(id, r, label, icon, kind, true)
    }

    pub fn button_on(&mut self, id: Id, r: Rect, label: &str, icon: Option<char>, kind: Kind, on: bool) -> bool {
        let was = self.enabled;
        self.enabled &= on;
        let t = self.control(id, r);
        self.enabled = was;
        let h = self.ease(id, if t.hot { 1.0 } else { 0.0 });
        let (fill, ink) = match kind {
            Kind::Primary => (self.t.accent.mix(hex(0xFFFFFF), h * 0.14), self.t.on_accent),
            Kind::Plain => (self.t.raised.mix(self.t.hover, h), self.t.text),
            Kind::Ghost => (self.t.raised.fade(h), self.t.text),
            Kind::Danger => (self.t.raised.mix(self.t.red, h), self.t.red.mix(hex(0xFFFFFF), h)),
        };
        let (fill, ink) = if on { (fill, ink) } else { (fill.fade(0.45), ink.fade(0.45)) };
        let fill = if t.held { fill.mix(hex(0), 0.12) } else { fill };
        self.c.fill(r, 6.0, fill);
        let text = self.c.measure(label, Style::Strong);
        let total = text + if icon.is_some() && !label.is_empty() { 24.0 } else { 0.0 };
        let mut x = r.x + (r.w - total.min(r.w - 16.0)) / 2.0;
        if let Some(g) = icon {
            if label.is_empty() {
                self.c.icon(r, g, Style::Icon, ink);
            } else {
                self.c.icon(rect(x, r.y, 16.0, r.h), g, Style::Icon, ink);
                x += 24.0;
            }
        }
        if !label.is_empty() {
            self.c.text(rect(x, r.y, (r.right() - x - 4.0).max(0.0), r.h), label, Style::Strong, ink, Align::Left);
        }
        self.focus_ring(r, 6.0, t);
        t.clicked && on
    }

    pub fn icon_button(&mut self, id: Id, r: Rect, glyph: char, tip: &str) -> bool {
        self.icon_toggle(id, r, glyph, tip, false)
    }

    pub fn icon_toggle(&mut self, id: Id, r: Rect, glyph: char, tip: &str, lit: bool) -> bool {
        let t = self.control(id, r);
        let h = self.ease(id, if t.hot { 1.0 } else { 0.0 });
        self.c.fill(r, 6.0, self.t.raised.fade(h));
        let ink = if lit { self.t.accent_text } else { self.t.muted.mix(self.t.text, h) };
        self.c.icon(r, glyph, Style::Icon, ink);
        self.focus_ring(r, 6.0, t);
        self.tip(id, t, r, tip);
        t.clicked
    }

    /// Text that leads somewhere.
    pub fn link(&mut self, id: Id, x: f32, y: f32, label: &str) -> bool {
        let r = rect(x, y, self.c.measure(label, Style::Body) + 1.0, 22.0);
        let t = self.control(id, r);
        let ink = if t.hot { self.t.text } else { self.t.accent_text };
        self.c.text(r, label, Style::Body, ink, Align::Left);
        self.focus_ring(r, 3.0, t);
        t.clicked
    }

    pub fn toggle(&mut self, id: Id, r: Rect, on: &mut bool) -> bool {
        let b = rect(r.right() - 38.0, r.y + (r.h - 20.0) / 2.0, 38.0, 20.0);
        let t = self.control(id, b.inset(-4.0));
        if t.clicked {
            *on = !*on;
        }
        let p = self.ease(id, if *on { 1.0 } else { 0.0 });
        self.c.fill(b, 10.0, self.t.hover.mix(self.t.accent, p));
        let knob = self.t.muted.mix(self.t.on_accent, p);
        let size = if t.hot { 7.0 } else { 6.5 };
        self.c.disc((b.x + 10.0 + 18.0 * p, b.y + 10.0), size, knob);
        self.focus_ring(b, 10.0, t);
        t.clicked
    }

    /// True while the value changes.
    pub fn slider(&mut self, id: Id, r: Rect, value: &mut f32, low: f32, high: f32) -> bool {
        let t = self.control(id, r);
        let track = rect(r.x + 7.0, r.y + r.h / 2.0 - 1.5, r.w - 14.0, 3.0);
        let before = *value;
        if t.held || t.pressed {
            *value = low + ((self.i.mouse.0 - track.x) / track.w).clamp(0.0, 1.0) * (high - low);
        }
        if t.focused {
            let step = (high - low) / 40.0;
            if self.i.key(VK_LEFT) {
                *value = (*value - step).max(low);
            }
            if self.i.key(VK_RIGHT) {
                *value = (*value + step).min(high);
            }
        }
        let p = ((*value - low) / (high - low)).clamp(0.0, 1.0);
        self.c.fill(track, 1.5, self.t.hover);
        self.c.fill(rect(track.x, track.y, track.w * p, 3.0), 1.5, self.t.accent);
        let grow = self.ease(id, if t.hot || t.held { 1.0 } else { 0.0 });
        let knob = (track.x + track.w * p, track.y + 1.5);
        self.c.disc(knob, 6.0 + grow, self.t.text);
        if t.focused {
            self.c.ring(knob, 10.0, 1.5, self.t.accent);
        }
        *value != before
    }

    /// A few choices next to each other.
    pub fn segments(&mut self, id: Id, r: Rect, labels: &[&str], current: usize) -> Option<usize> {
        let total: f32 = labels.iter().map(|l| self.c.measure(l, Style::Strong) + 26.0).sum();
        let stretch = ((r.w - total) / labels.len() as f32).max(0.0);
        self.c.fill(r, 6.0, self.t.raised);
        let mut x = r.x;
        let mut chosen = None;
        let mut place = rect(0.0, 0.0, 0.0, 0.0);
        let mut boxes = Vec::new();
        for (n, l) in labels.iter().enumerate() {
            let b = rect(x, r.y, self.c.measure(l, Style::Strong) + 26.0 + stretch, r.h);
            if n == current {
                place = b;
            }
            boxes.push(b);
            x += b.w;
        }
        if place.w > 0.0 {
            let (left, width) = (self.ease(id ^ 1, place.x - r.x) + r.x, self.ease(id ^ 2, place.w));
            let b = rect(left, r.y, width, r.h).inset(2.5);
            self.c.fill(b, 4.0, if self.t.dark { self.t.hover.mix(self.t.muted, 0.18) } else { self.t.panel });
        }
        for (n, (l, b)) in labels.iter().zip(boxes).enumerate() {
            let t = self.control(id.wrapping_add(10 + n as u64), b);
            let ink = if n == current { self.t.text } else { self.t.muted.mix(self.t.text, if t.hot { 1.0 } else { 0.0 }) };
            self.c.text(b, l, Style::Strong, ink, Align::Centre);
            self.focus_ring(b.inset(2.5), 4.0, t);
            if t.clicked && n != current {
                chosen = Some(n);
            }
        }
        chosen
    }

    /// The width that `segments` needs.
    pub fn segments_width(&self, labels: &[&str]) -> f32 {
        labels.iter().map(|l| self.c.measure(l, Style::Strong) + 26.0).sum()
    }

    /// A list that opens. Gives the new choice once.
    pub fn dropdown(&mut self, id: Id, r: Rect, items: &[String], current: usize) -> Option<usize> {
        let t = self.control(id, r);
        let open = self.s.popup.as_ref().is_some_and(|p| p.id == id);
        let h = self.ease(id, if t.hot || open { 1.0 } else { 0.0 });
        self.c.fill(r, 6.0, self.t.raised.mix(self.t.hover, h));
        let none = String::new();
        self.c.text(rect(r.x + 12.0, r.y, r.w - 38.0, r.h), items.get(current).unwrap_or(&none), Style::Body, self.t.text, Align::Left);
        self.c.icon(rect(r.right() - 28.0, r.y, 20.0, r.h), '\u{E70D}', Style::IconSmall, self.t.muted);
        self.focus_ring(r, 6.0, t);
        if t.clicked {
            self.open_menu(id, r, items.to_vec(), current);
        }
        self.chosen(id)
    }

    /// Opens a list below a box. `chosen` tells later what was taken.
    pub fn open_menu(&mut self, id: Id, from: Rect, items: Vec<String>, current: usize) {
        let width = items.iter().map(|i| self.c.measure(i, Style::Body) + 44.0).fold(from.w, f32::max).min(460.0);
        self.s.popup = Some(Popup { id, from, items, current, scroll: f32::NAN, fresh: true, width });
        self.s.again = true;
    }

    pub fn chosen(&mut self, id: Id) -> Option<usize> {
        match self.s.chosen {
            Some((i, n)) if i == id => {
                self.s.chosen = None;
                Some(n)
            }
            _ => None,
        }
    }

    fn draw_popup(&mut self) {
        let Some(mut p) = self.s.popup.take() else { return };
        const ROW: f32 = 32.0;
        let area = self.c.area();
        let all = p.items.len() as f32 * ROW;
        let below = area.h - p.from.bottom() - 16.0;
        let above = p.from.y - 16.0;
        let height = (all + 8.0).min(below.max(above)).min(420.0);
        let y = if height <= below || below >= above { p.from.bottom() + 4.0 } else { p.from.y - 4.0 - height };
        let x = p.from.x.min(area.w - p.width - 8.0).max(8.0);
        let b = rect(x, y, p.width, height);
        let inner = b.pad(4.0, 4.0);
        let most = (all - inner.h).max(0.0);
        if p.scroll.is_nan() {
            p.scroll = if p.current < p.items.len() { (p.current as f32 * ROW - inner.h / 2.0).clamp(0.0, most) } else { 0.0 };
        }
        p.scroll = (p.scroll - self.i.wheel * ROW * 2.0).clamp(0.0, most);
        self.c.shadow(b, 8.0, 1.6);
        self.c.fill(b, 8.0, self.t.panel);
        self.c.stroke(b, 8.0, 1.0, self.t.line);
        self.c.clip(inner);
        let mut taken = None;
        for (n, text) in p.items.iter().enumerate() {
            let row = rect(inner.x, inner.y + n as f32 * ROW - p.scroll, inner.w, ROW);
            if row.bottom() < inner.y || row.y > inner.bottom() {
                continue;
            }
            let line = text == "-";
            let hot = row.has(self.i.mouse) && inner.has(self.i.mouse) && !line;
            if line {
                self.c.hair(row.x + 8.0, row.y + ROW / 2.0, row.w - 16.0, 0.0, self.t.line);
                continue;
            }
            if hot {
                self.c.fill(row, 5.0, self.t.raised);
                self.s.pointer = Pointer::Hand;
                if self.i.released && !p.fresh || self.i.pressed {
                    taken = Some(n);
                }
            }
            let ink = if n == p.current { self.t.accent_text } else { self.t.text };
            self.c.text(rect(row.x + 10.0, row.y, row.w - 36.0, ROW), text, Style::Body, ink, Align::Left);
            if n == p.current {
                self.c.icon(rect(row.right() - 26.0, row.y, 18.0, ROW), '\u{E73E}', Style::IconSmall, self.t.accent_text);
            }
        }
        self.c.unclip();
        if most > 0.0 {
            let bar = inner.h * inner.h / all;
            self.c.fill(rect(b.right() - 6.0, inner.y + (inner.h - bar) * p.scroll / most, 3.0, bar), 1.5, self.t.muted.fade(0.6));
        }
        for (k, by) in [(VK_DOWN, 1i32), (VK_UP, -1)] {
            if self.i.key(k) {
                let mut n = p.current as i32;
                loop {
                    n += by;
                    if n < 0 || n >= p.items.len() as i32 {
                        break;
                    }
                    if p.items[n as usize] != "-" {
                        p.current = n as usize;
                        p.scroll = (p.scroll).clamp(((p.current + 1) as f32 * ROW - inner.h).clamp(0.0, most), (p.current as f32 * ROW).min(most).max(0.0));
                        break;
                    }
                }
                self.s.again = true;
            }
        }
        if self.i.key(VK_RETURN) && !p.fresh && p.current < p.items.len() {
            taken = Some(p.current);
        }
        if let Some(n) = taken {
            self.s.chosen = Some((p.id, n));
            self.s.active = 0;
            self.s.again = true;
            return;
        }
        let outside = self.i.pressed && !b.has(self.i.mouse) && !p.fresh;
        if outside || self.i.key(VK_ESCAPE) {
            self.s.again = true;
            return;
        }
        p.fresh = false;
        self.s.popup = Some(p);
    }

    /// A box for text. True when the text changed.
    pub fn field(&mut self, id: Id, r: Rect, text: &mut String, hint: &str) -> bool {
        self.input(id,r,text,hint,false)
    }

    pub(crate) fn secret(&mut self,id:Id,r:Rect,text:&mut String,hint:&str)->bool{
        self.input(id,r,text,hint,true)
    }

    fn input(&mut self,id:Id,r:Rect,text:&mut String,hint:&str,secret:bool)->bool{
        let visible=|value:&str|if secret{"•".repeat(value.encode_utf16().count())}else{String::new()};
        let t = self.touch(id, r);
        if self.enabled {
            self.s.order.push(id);
        }
        if t.hot {
            self.s.pointer = Pointer::Text;
        }
        let inner = r.pad(11.0, 0.0);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut wide = wide;
        let editing = self.enabled && (self.s.edit.id == id || (self.s.focus == id && self.s.by_keyboard));
        if editing && self.s.edit.id != id {
            self.s.edit = Edit { id, caret: wide.len(), anchor: 0, shift: 0.0 };
        }
        if t.pressed {
            let shift = if self.s.edit.id == id { self.s.edit.shift } else { 0.0 };
            let mask=visible(text);
            let n = self.c.letter_at(if secret{&mask}else{text}, Style::Body, self.i.mouse.0 - inner.x + shift);
            self.s.focus = id;
            self.s.edit = Edit { id, caret: n, anchor: n, shift };
            if t.double {
                (self.s.edit.anchor, self.s.edit.caret) = (0, wide.len());
            }
        } else if t.held && self.s.edit.id == id && !self.i.double {
            let d = self.dragged();
            if d.0.abs() > 2.0 {
                let mask=visible(text);
                self.s.edit.caret = self.c.letter_at(if secret{&mask}else{text}, Style::Body, self.i.mouse.0 - inner.x + self.s.edit.shift);
            }
        }
        let editing = self.enabled && self.s.edit.id == id;
        let mut changed = false;
        if editing {
            self.s.text_wanted = true;
            let e = &mut self.s.edit;
            (e.caret, e.anchor) = (e.caret.min(wide.len()), e.anchor.min(wide.len()));
            let mut replace = |e: &mut Edit, wide: &mut Vec<u16>, with: &[u16]| {
                let (a, b) = (e.caret.min(e.anchor), e.caret.max(e.anchor));
                wide.splice(a..b, with.iter().copied());
                (e.caret, e.anchor) = (a + with.len(), a + with.len());
                changed = true;
            };
            for (k, shift, ctrl) in &self.i.keys {
                let word = |wide: &[u16], mut n: usize, forward: bool| {
                    let space = |u: u16| u == 32;
                    if forward {
                        while n < wide.len() && !space(wide[n]) {
                            n += 1;
                        }
                        while n < wide.len() && space(wide[n]) {
                            n += 1;
                        }
                    } else {
                        while n > 0 && space(wide[n - 1]) {
                            n -= 1;
                        }
                        while n > 0 && !space(wide[n - 1]) {
                            n -= 1;
                        }
                    }
                    n
                };
                let chosen = (e.caret.min(e.anchor), e.caret.max(e.anchor));
                match VIRTUAL_KEY(*k) {
                    VK_LEFT | VK_RIGHT | VK_HOME | VK_END => {
                        let n = match VIRTUAL_KEY(*k) {
                            VK_LEFT if *ctrl => word(&wide, e.caret, false),
                            VK_RIGHT if *ctrl => word(&wide, e.caret, true),
                            VK_LEFT if chosen.0 != chosen.1 && !shift => chosen.0,
                            VK_RIGHT if chosen.0 != chosen.1 && !shift => chosen.1,
                            VK_LEFT => e.caret.saturating_sub(1),
                            VK_RIGHT => (e.caret + 1).min(wide.len()),
                            VK_HOME => 0,
                            _ => wide.len(),
                        };
                        e.caret = n;
                        if !shift {
                            e.anchor = n;
                        }
                    }
                    VK_BACK | VK_DELETE => {
                        if chosen.0 == chosen.1 {
                            e.anchor = match (VIRTUAL_KEY(*k) == VK_BACK, *ctrl) {
                                (true, true) => word(&wide, e.caret, false),
                                (true, false) => e.caret.saturating_sub(1),
                                (false, true) => word(&wide, e.caret, true),
                                (false, false) => (e.caret + 1).min(wide.len()),
                            };
                        }
                        if e.caret != e.anchor {
                            replace(e, &mut wide, &[]);
                        }
                    }
                    VIRTUAL_KEY(0x41) if *ctrl => (e.anchor, e.caret) = (0, wide.len()),
                    VIRTUAL_KEY(c @ (0x43 | 0x58)) if *ctrl && !secret && chosen.0 != chosen.1 => {
                        let _ = replay_engine::picture::copy_text(&String::from_utf16_lossy(&wide[chosen.0..chosen.1]));
                        if c == 0x58 {
                            replace(e, &mut wide, &[]);
                        }
                    }
                    VIRTUAL_KEY(0x56) if *ctrl => {
                        if let Some(t) = crate::window::pasted() {
                            let clean: Vec<u16> = t.chars().filter(|c| !c.is_control()).take(2000).collect::<String>().encode_utf16().collect();
                            replace(e, &mut wide, &clean);
                        }
                    }
                    _ => {}
                }
            }
            if !self.i.text.is_empty() {
                let typed: Vec<u16> = self.i.text.encode_utf16().collect();
                replace(e, &mut wide, &typed);
            }
            if changed {
                *text = String::from_utf16_lossy(&wide);
            }
            if self.i.key(VK_RETURN) || self.i.key(VK_ESCAPE) {
                (self.s.edit.id, self.s.focus) = (0, 0);
            }
        }
        let mask=visible(text);
        let text=if secret{&mask}else{&*text};
        self.c.fill(r, 6.0, if self.t.dark { self.t.back } else { self.t.panel });
        self.c.stroke(r, 6.0, 1.0, if editing { self.t.accent } else { self.t.line.mix(self.t.muted, if t.hot { 0.4 } else { 0.0 }) });
        self.c.clip(inner);
        if text.is_empty() {
            self.c.text(inner, hint, Style::Body, self.t.muted.fade(0.75), Align::Left);
        }
        let mut shift = 0.0;
        if editing {
            let caret = self.c.place_of(text, Style::Body, self.s.edit.caret);
            let e = &mut self.s.edit;
            e.shift = e.shift.min(caret).max(caret - inner.w + 2.0).max(0.0);
            shift = e.shift;
            let (a, b) = (e.caret.min(e.anchor), e.caret.max(e.anchor));
            if a != b {
                let (x1, x2) = (self.c.place_of(text, Style::Body, a), self.c.place_of(text, Style::Body, b));
                self.c.fill(rect(inner.x + x1 - shift, r.y + 7.0, x2 - x1, r.h - 14.0), 2.0, self.t.accent.fade(0.35));
            }
            self.c.fill(rect(inner.x + caret - shift, r.y + 8.0, 1.3, r.h - 16.0), 0.0, self.t.text);
        }
        if !text.is_empty() {
            let w = self.c.measure(text, Style::Body) + 2.0;
            // Without the box the end is replaced by dots.
            self.c.text(rect(inner.x - shift, r.y, if editing { w } else { inner.w }, r.h), text, Style::Body, self.t.text, Align::Left);
        }
        self.c.unclip();
        changed
    }

    pub fn focus_text(&mut self, id: Id, text: &str) {
        self.s.focus = id;
        self.s.by_keyboard = false;
        self.s.edit = Edit { id, caret: text.encode_utf16().count(), anchor: 0, shift: 0.0 };
        self.s.again = true;
    }

    pub(crate) fn leave_text(&mut self,id:Id){
        if self.s.edit.id==id{self.s.edit=Edit::default();}
        if self.s.focus==id{self.s.focus=0;}
    }

    pub fn is_editing(&self) -> bool {
        self.s.edit.id != 0
    }

    /// Opens a part that can be moved with the wheel. Returns how far it is moved. Needs `end_scroll`.
    pub fn begin_scroll(&mut self, id: Id, r: Rect, height: f32) -> f32 {
        let most = (height - r.h).max(0.0);
        let over = self.enabled && r.has(self.i.mouse) && self.clips.iter().all(|c| c.has(self.i.mouse));
        let (_, mut to) = self.s.scrolls.get(&id).copied().unwrap_or((0.0, 0.0));
        if over && self.i.wheel != 0.0 {
            to -= self.i.wheel * 96.0;
        }
        if most > 0.0 {
            let bar = (r.h * r.h / height).max(36.0);
            let grip = rect(r.right() - 11.0, r.y, 11.0, r.h);
            let t = self.touch(id ^ 7, grip);
            if t.held {
                to = ((self.i.mouse.1 - r.y - bar / 2.0) / (r.h - bar)).clamp(0.0, 1.0) * most;
            }
        }
        to = to.clamp(0.0, most);
        let y = self.ease(id ^ 5, to).clamp(0.0, most);
        self.s.scrolls.insert(id, (y, to));
        if most > 0.0 {
            let bar = (r.h * r.h / height).max(36.0);
            let strong = self.ease(id ^ 6, if over { 1.0 } else { 0.35 });
            self.c.fill(rect(r.right() - 6.0, r.y + (r.h - bar) * y / most, 3.0, bar), 1.5, self.t.muted.fade(0.55 * strong));
        }
        self.push_clip(r);
        y
    }

    pub fn end_scroll(&mut self) {
        self.pop_clip();
    }

    pub fn scroll_to(&mut self, id: Id, y: f32) {
        self.s.scrolls.entry(id).or_default().1 = y;
    }

    /// A bar that fills up.
    pub fn progress(&self, r: Rect, part: f32) {
        self.c.fill(r, r.h / 2.0, self.t.hover);
        self.c.fill(rect(r.x, r.y, (r.w * part.clamp(0.0, 1.0)).max(r.h), r.h), r.h / 2.0, self.t.accent);
    }
}

thread_local! {
    static TIP: std::cell::RefCell<Option<(String, Rect)>> = const { std::cell::RefCell::new(None) };
}

impl State {
    fn tips(&self, text: &str, r: Rect) {
        TIP.set(Some((text.into(), r)));
    }
}
