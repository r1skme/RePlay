//! Shared pixel geometry for the live preview and the final file.
use crate::canvas::*;

pub(super) type Size = (u32, u32);

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Mode {
    Arrange,
    Compare,
    Convert,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum View {
    Split,
    Blend,
    Difference,
}

#[derive(Clone, Copy)]
pub(super) struct Options {
    pub mode: Mode,
    pub view: View,
    pub split: f32,
    pub columns: usize, // zero = a single row
    pub space: f32,
    pub frame: f32,
    pub round: f32,
    pub paper: usize,
    pub shadow: bool,
    pub edge: u32,
    pub jpeg: bool,
    pub quality: f32,
    pub quarter: usize,
}

impl Options {
    pub fn new(count: usize) -> Self {
        Self {
            mode: if count == 1 { Mode::Convert } else { Mode::Arrange },
            view: View::Split,
            split: 0.5,
            columns: if count > 2 { (count as f64).sqrt().ceil().min(4.) as usize } else { 0 },
            space: 20.,
            frame: 40.,
            round: 16.,
            paper: 0,
            shadow: true,
            edge: 16384,
            jpeg: false,
            quality: 92.,
            quarter: 0,
        }
    }
    pub fn background(&self) -> Colour {
        if self.mode == Mode::Convert {
            return hex(0xffffff).fade(if self.jpeg { 1. } else { 0. });
        }
        if self.mode == Mode::Compare {
            return hex(0x171921);
        }
        match self.paper {
            0 => hex(0xe6eafa),
            1 => hex(0x222632),
            2 => hex(0xfff1de),
            3 => hex(0xffffff),
            _ => hex(0).fade(0.),
        }
    }
    pub fn resized(&self, (w, h): Size) -> Size {
        let factor = (self.edge as f64 / w.max(h) as f64).min(1.);
        let scale = |v: u32| ((v as f64 * factor).round() as u32).max(1);
        if self.quarter % 2 == 1 { (scale(h), scale(w)) } else { (scale(w), scale(h)) }
    }
}

#[derive(Debug)]
pub(super) struct Plan {
    pub size: Size,
    pub slots: Vec<Rect>,
    pub scale: f32,
}
impl Plan {
    pub fn new(input: &[Size], o: Options) -> Self {
        debug_assert!(!input.is_empty());
        if o.mode == Mode::Convert {
            let (w, h) = o.resized(input[0]);
            return Self { size: (w, h), slots: vec![rect(0., 0., w as f32, h as f32)], scale: 1. };
        }
        let compare = o.mode == Mode::Compare;
        let columns = if compare {
            1
        } else if o.columns == 0 {
            input.len()
        } else {
            o.columns.min(input.len())
        };
        let rows = if compare { 1 } else { input.len().div_ceil(columns) };
        let mut widths = vec![0; columns];
        let mut heights = vec![0; rows];
        let cell = |i: usize| if compare { (0, 0) } else { (i % columns, i / columns) };
        for (i, &(w, h)) in input.iter().enumerate() {
            let (x, y) = cell(i);
            widths[x] = widths[x].max(w);
            heights[y] = heights[y].max(h);
        }
        let margin = if compare { 0 } else { o.frame.round() as u32 };
        let space = o.space.round() as u32;
        let origins = |sizes: &[u32]| {
            let mut last = margin;
            let mut positions = Vec::with_capacity(sizes.len());
            for &v in sizes {
                positions.push(last);
                last += v + space;
            }
            (positions, last - space + margin)
        };
        let (left, w) = origins(&widths);
        let (top, h) = origins(&heights);
        // Two wide/tall originals can exceed the total pixel budget even
        // when both sides fit. Round down so the limit stays strict.
        let scale = (o.edge.clamp(1, 16384) as f64 / w.max(h) as f64).min((135_000_000. / (w as f64 * h as f64)).sqrt()).min(1.);
        let shrink = |v: u32| ((v as f64 * scale).floor() as u32).max(1);
        let size = (shrink(w), shrink(h));
        let slot = |v: u32, total: u32, offset: u32, span: u32| {
            let pixels = shrink(v).min(total);
            let place = (((offset + (span - v) / 2) as f64 * scale).round() as u32).min(total - pixels);
            (place as f32, pixels as f32)
        };
        let slots = input
            .iter()
            .enumerate()
            .map(|(i, &(w, h))| {
                let (col, row) = cell(i);
                let (x, width) = slot(w, size.0, left[col], widths[col]);
                let (y, height) = slot(h, size.1, top[row], heights[row]);
                rect(x, y, width, height)
            })
            .collect();
        Self { size, slots, scale: scale as f32 }
    }
    pub fn fit(&self, place: Rect) -> Rect {
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let factor = (place.w / w).min(place.h / h);
        place.centred(w * factor, h * factor)
    }
    pub fn at(&self, scene: Rect, n: usize) -> Rect {
        let (sx, sy) = (scene.w / self.size.0 as f32, scene.h / self.size.1 as f32);
        let b = self.slots[n];
        rect(scene.x + b.x * sx, scene.y + b.y * sy, b.w * sx, b.h * sy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn center_natural_images_and_fit_entire_collection_in_a_single_valid_texture() {
        let mut o = Options::new(3);
        let p = Plan::new(&[(40, 20), (60, 80), (30, 10)], o);
        assert_eq!(p.size, (200, 190));
        assert_eq!(p.slots[0], rect(40., 70., 40., 20.));
        assert_eq!(p.slots[2], rect(45., 140., 30., 10.));
        o.frame = 0.;
        o.space = 0.;
        for count in [2, 5, 30, 256] {
            for columns in 0..=4 {
                o.columns = columns;
                let p = Plan::new(&vec![(15360, 8640); count], o);
                assert!(replay_engine::picture::valid_size(p.size.0, p.size.1));
                for (i, a) in p.slots.iter().enumerate() {
                    assert!(a.x >= 0. && a.y >= 0. && a.right() <= p.size.0 as f32 && a.bottom() <= p.size.1 as f32);
                    for b in &p.slots[..i] {
                        assert!(a.right() <= b.x || b.right() <= a.x || a.bottom() <= b.y || b.bottom() <= a.y);
                    }
                }
            }
        }
        o.mode = Mode::Compare;
        let p = Plan::new(&[(16000, 50), (100, 16000)], o);
        assert_eq!(p.size, (11618, 11618));
        assert!(p.slots[0].w > 300. * p.slots[0].h);
        o.mode = Mode::Convert;
        o.edge = 1280;
        o.quarter = 1;
        assert_eq!(o.resized((7680, 4320)), (720, 1280));
        assert_eq!(o.resized((84, 400)), (400, 84));
    }
}
