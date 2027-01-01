//! Editable source-pixel geometry shared by the preview and the saved bitmap.
//! History contains vector marks. A 4K screenshot is stored only once.
use super::filters;
use crate::canvas::*;
use replay_engine::shot::Shot;
use std::sync::Arc;

pub(super) type Point = (f32, f32);
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Tool {
    Select,
    Bubble,
    Photo,
    Stamp,
    Emoji,
    Cursor,
    Erase,
    Arrow,
    Frame,
    Oval,
    Line,
    Measure,
    Focus,
    Pen,
    Highlight,
    Step,
    Text,
    Cover,
    Pixel,
    Blur,
    Lens,
    Crop,
    Dropper,
}

impl Tool {
    pub fn filter(self) -> bool {
        matches!(self, Self::Cover | Self::Pixel | Self::Blur | Self::Erase)
    }
    pub fn tinted(self) -> bool {
        !matches!(self, Self::Select | Self::Crop | Self::Dropper | Self::Focus | Self::Stamp | Self::Photo | Self::Emoji | Self::Cursor) && !self.filter()
    }
    pub fn movable_layer(self) -> bool {
        !self.filter() && !matches!(self, Self::Focus | Self::Crop | Self::Dropper | Self::Select)
    }
    pub fn caption(self) -> bool {
        matches!(self, Self::Text | Self::Bubble)
    }
    pub fn single(self) -> bool {
        matches!(self, Self::Step | Self::Text | Self::Emoji | Self::Cursor)
    }
    pub fn resize(self) -> bool {
        !self.single() && self != Self::Pen
    }
}

pub(super) fn between(a: Point, b: Point) -> Rect {
    rect(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs())
}
pub(super) fn contrast(c: Colour) -> Colour {
    if c.r * 0.299 + c.g * 0.587 + c.b * 0.114 > 0.56 { hex(0x17181a) } else { hex(0xffffff) }
}

#[derive(Clone, PartialEq, Debug)]
pub(super) struct Mark {
    pub tool: Tool,
    pub a: Point,
    pub b: Point,
    pub colour: u32,
    pub weight: f32,
    pub points: Arc<Vec<Point>>,
    pub label: String,
    pub filled: bool,
    pub photo: Option<super::extras::Photo>,
    /// The origin is immutable across moves, resizes and duplication.
    pub sample: Option<Rect>,
}

impl Mark {
    pub fn new(tool: Tool, a: Point, colour: u32, weight: f32) -> Self {
        Self { tool, a, b: a, weight, colour, points: Arc::new(vec![(0., 0.)]), label: String::new(), filled: false, photo: None, sample: None }
    }
    pub fn area(&self) -> Rect {
        between(self.a, self.b)
    }
    pub fn move_by(&mut self, d: Point) {
        self.a = (self.a.0 + d.0, self.a.1 + d.1);
        self.b = (self.b.0 + d.0, self.b.1 + d.1);
    }

    pub fn stretch(&mut self, mut to: Point, lock: bool) {
        let (x, y) = (to.0 - self.a.0, to.1 - self.a.1);
        if self.tool == Tool::Pen {
            let points = Arc::make_mut(&mut self.points);
            let prev = points.last().copied().unwrap_or_default();
            if (prev.0 - x).hypot(prev.1 - y) >= 0.75 && points.len() < 100_000 {
                points.push((x, y));
            }
        } else if let Some(pic) = &self.photo
            && !lock
        {
            let aspect = pic.width as f32 / pic.height as f32;
            let w = x.abs().max(y.abs() * aspect);
            to = (self.a.0 + w * x.signum(), self.a.1 + (w / aspect) * y.signum());
        } else if lock && self.tool != Tool::Bubble {
            if matches!(self.tool, Tool::Line | Tool::Arrow | Tool::Measure) {
                let snap = std::f32::consts::FRAC_PI_4;
                let angle = (y.atan2(x) / snap).round() * snap;
                let radius = x.hypot(y);
                to = (self.a.0 + radius * angle.cos(), self.a.1 + radius * angle.sin());
            } else {
                let side = x.abs().min(y.abs());
                to = (self.a.0 + x.signum() * side, self.a.1 + y.signum() * side);
            }
        }
        self.b = to;
    }

    pub fn usable(&self) -> bool {
        match self.tool {
            Tool::Pen | Tool::Text | Tool::Step | Tool::Bubble | Tool::Emoji | Tool::Cursor => true,
            Tool::Line | Tool::Arrow | Tool::Measure => self.area().w.hypot(self.area().h) > 2.,
            _ => self.area().w >= 2. && self.area().h >= 2.,
        }
    }
    pub(super) fn scale(&self) -> f32 {
        (self.weight + 4.) / 7.
    }
    pub fn bounds(&self, c: &Canvas) -> Rect {
        let (x, y) = self.a;
        let k = self.scale();
        match self.tool {
            Tool::Text => self.caption_box(c),
            Tool::Bubble => {
                let r = self.caption_box(c);
                between((r.x.min(self.b.0), r.y.min(self.b.1)), (r.right().max(self.b.0), r.bottom().max(self.b.1)))
            }
            Tool::Emoji => rect(x - 26. * k, y - 26. * k, 52. * k, 52. * k),
            Tool::Cursor => rect(x - 8. * k, y - 8. * k, 44. * k, 52. * k),
            Tool::Step => rect(x - 17. * k, y - 17. * k, 34. * k, 34. * k),
            Tool::Pen => {
                let mut b = rect(x, y, 0., 0.);
                for &(u, v) in self.points.iter() {
                    let (l, t, r, d) = (b.x.min(x + u), b.y.min(y + v), b.right().max(x + u), b.bottom().max(y + v));
                    b = rect(l, t, r - l, d - t);
                }
                b.inset(-self.weight / 2.)
            }
            _ => self.area(),
        }
    }
    pub fn hit(&self, c: &Canvas, p: Point, tolerance: f32) -> bool {
        let epsilon = tolerance + self.weight * 0.5;
        if !self.bounds(c).inset(-epsilon).has(p) {
            return false;
        }
        let near = |a: Point, b: Point| {
            let (x, y) = (b.0 - a.0, b.1 - a.1);
            let t = (((p.0 - a.0) * x + (p.1 - a.1) * y) / (x * x + y * y).max(0.01)).clamp(0., 1.);
            (p.0 - a.0 - x * t).hypot(p.1 - a.1 - y * t) <= epsilon
        };
        match self.tool {
            Tool::Bubble => self.caption_box(c).inset(-epsilon).has(p) || near(self.caption_box(c).middle(), self.b),
            Tool::Line | Tool::Arrow | Tool::Measure => near(self.a, self.b),
            Tool::Pen => {
                let add = |q: Point| (self.a.0 + q.0, self.a.1 + q.1);
                self.points.len() == 1 || self.points.windows(2).any(|ab| near(add(ab[0]), add(ab[1])))
            }
            _ => true,
        }
    }
    fn draw(&self, c: &Canvas, background: &Image, number: usize, crop: Rect) {
        use Tool::*;
        let (ink, w, r) = (hex(self.colour), self.weight, self.area());
        match self.tool {
            Line => c.line(self.a, self.b, w, ink),
            Measure => super::callouts::measure(c, crop, self),
            Arrow => {
                let (x, y) = (self.b.0 - self.a.0, self.b.1 - self.a.1);
                let d = x.hypot(y).max(0.1);
                let (u, v) = (x / d, y / d);
                let s = (6. + w * 3.5).min(d * 0.65);
                let mid = (self.b.0 - s * u, self.b.1 - s * v);
                c.line(self.a, (mid.0 + s * u * 0.2, mid.1 + s * v * 0.2), w, ink);
                c.shape(&[self.b, (mid.0 + s * v * 0.49, mid.1 - s * u * 0.49), (mid.0 - s * v * 0.49, mid.1 + s * u * 0.49)], ink);
            }
            Frame if self.filled => c.fill(r, 2., ink),
            Oval if self.filled => c.ellipse(r, ink),
            Frame => c.stroke(r, 2., w, ink),
            Oval => c.oval(r, w, ink),
            Pen => {
                c.disc(self.a, w / 2., ink);
                let add = |q: Point| (self.a.0 + q.0, self.a.1 + q.1);
                for seg in self.points.windows(2) {
                    c.line(add(seg[0]), add(seg[1]), w, ink);
                }
            }
            Highlight => c.fill(r, 1., ink.fade(0.38)),
            Text | Bubble if !self.label.trim().is_empty() => {
                let b = self.caption_box(c);
                if self.tool == Bubble {
                    self.tail(c, b, ink)
                }
                if !self.filled {
                    c.fill(b, 5. * self.scale(), ink);
                }
                c.placed(b.x, b.y, self.scale(), || {
                    c.text(
                        rect(9., 0., b.w / self.scale() - 18., 34.),
                        &self.label,
                        Style::Heading,
                        if self.filled { ink } else { contrast(ink) },
                        Align::Centre,
                    )
                });
            }
            Photo | Stamp | Cursor | Emoji => self.overlay(c, background),
            Step => {
                c.disc(self.a, 17. * self.scale(), ink);
                c.ring(self.a, 17. * self.scale(), 1.8 * self.scale(), hex(0xffffff));
                c.placed(self.a.0, self.a.1, self.scale(), || {
                    c.text(
                        rect(-16., -16., 32., 32.),
                        &number.to_string(),
                        if number < 100 { Style::Heading } else { Style::SmallStrong },
                        contrast(ink),
                        Align::Centre,
                    )
                });
            }
            Lens => {
                let src = r.centred(r.w * 0.5, r.h * 0.5);
                c.image_part(background, src, r, 6., 1.);
                c.stroke(r, 6., w, ink);
            }
            Cover => c.fill(filters::solid_bounds(r), 0., hex(0x0e0e0e)),
            _ => {}
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Sheet {
    pub frame: Option<super::design::Frame>,
    pub shade: f32,
    pub crop: Rect,
    pub marks: Vec<Mark>,
}
impl Sheet {
    pub fn new(s: &Shot) -> Self {
        Self { frame: None, shade: 0.58, crop: rect(0., 0., s.width as f32, s.height as f32), marks: vec![] }
    }
    pub fn draw(&self, c: &Canvas, background: &Image, preview: Option<&Mark>, stale: Option<(&[Mark], f32)>) {
        c.image_part(background, self.crop, self.crop, 0., 1.);
        // A previous blur or mosaic can include pixels now covered. Hide
        // affected pixels before drawing any adornment over the old image.
        if let Some((previous, guard)) = stale {
            for m in previous.iter().chain(&self.marks).chain(preview).filter(|m| m.tool.filter()) {
                c.fill(filters::solid_bounds(m.area()).inset(-guard), 0., hex(0x18191c));
            }
        }
        super::callouts::shade(c, self.crop, self.shade, &self.marks, preview);
        let mut number = 0;
        let marks = self.marks.iter().chain(preview);
        for m in marks.clone().filter(|m| m.tool != Tool::Cover).chain(marks.filter(|m| m.tool == Tool::Cover)) {
            if m.tool == Tool::Step {
                number += 1;
            }
            if stale.is_some() && matches!(m.tool, Tool::Lens | Tool::Stamp) {
                c.fill(m.area(), 6., hex(0x18191c));
                c.stroke(m.area(), 6., m.weight, hex(m.colour));
            } else {
                m.draw(c, background, number, self.crop);
            }
        }
    }
    pub fn render(&self, source: &Shot, percent: u32) -> windows::core::Result<Shot> {
        self.render_image(source, percent, false, None)
    }
    pub fn render_image(&self, source: &Shot, percent: u32, transparent: bool, cached: Option<&[u8]>) -> windows::core::Result<Shot> {
        let p = percent as f32 / 100.;
        let bounds = self.bounds();
        let width = (bounds.w * p).round().max(1.) as u32;
        let height = (bounds.h * p).round().max(1.) as u32;
        if !replay_engine::picture::valid_size(width, height) {
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::E_INVALIDARG,
                replay_core::tr("Уменьшите масштаб или отступ", "Reduce the size or padding"),
            ));
        }
        let c = Canvas::new(None, (width, height), 1.)?;
        let filtered = cached.map(std::borrow::Cow::Borrowed).unwrap_or_else(|| filters::apply(source, &self.marks));
        let image = c.load(source.width, source.height, &filtered)?;
        for photo in self.marks.iter().filter_map(|m| m.photo.as_ref()) {
            photo.texture(&c)?;
        }
        c.begin(if transparent { hex(0).fade(0.) } else { hex(0xffffff) });
        c.placed(-bounds.x * p, -bounds.y * p, p, || self.composed(&c, &image, None, None));
        c.end()?;
        Ok(Shot { width, height, pixels: c.read()? })
    }
}
