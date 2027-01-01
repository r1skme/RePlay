//! All measurements use physical pixels from the frozen capture.
//! Coordinates are local to that monitor, even with a negative desktop origin.
use replay_engine::shot::Shot;
pub(super) type Point = (u32, u32);
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Axis {
    Horizontal,
    Vertical,
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Span {
    pub at: Point,
    pub size: Point,
    pub axis: Axis,
}
impl Span {
    pub fn manual(a: Point, b: Point) -> Self {
        Self { at: (a.0.min(b.0), a.1.min(b.1)), size: (a.0.abs_diff(b.0) + 1, a.1.abs_diff(b.1) + 1), axis: Axis::Both }
    }
    pub fn label(self) -> String {
        let (w, h) = self.size;
        match self.axis {
            Axis::Horizontal => format!("{w} px"),
            Axis::Vertical => format!("{h} px"),
            Axis::Both => format!("{w} × {h} px"),
        }
    }
    pub fn nudge(&mut self, dx: i32, dy: i32, s: &Shot) {
        self.at.0 = self.at.0.saturating_add_signed(dx).min(s.width - self.size.0);
        self.at.1 = self.at.1.saturating_add_signed(dy).min(s.height - self.size.1);
    }
}
#[inline]
fn pixel(s: &Shot, (x, y): Point) -> &[u8] {
    let i = ((y * s.width + x) * 4) as usize;
    &s.pixels[i..i + 3]
}
pub(super) fn sample(s: &Shot, point: Point) -> u32 {
    let p = pixel(s, point);
    u32::from_be_bytes([0, p[2], p[1], p[0]])
}

/// Compare to the original pixel, not the preceding pixel. Otherwise a
/// smooth gradient could be treated as a single solid block.
pub(super) fn run(s: &Shot, (x, y): Point, axis: Axis, tolerance: u8) -> Span {
    let origin = pixel(s, (x, y));
    let matches = |p: Point| {
        let c = pixel(s, p);
        c[0].abs_diff(origin[0]) <= tolerance && c[1].abs_diff(origin[1]) <= tolerance && c[2].abs_diff(origin[2]) <= tolerance
    };
    let (mut x0, mut x1, mut y0, mut y1) = (x, x, y, y);
    if axis != Axis::Vertical {
        while x0 > 0 && matches((x0 - 1, y)) {
            x0 -= 1;
        }
        while x1 + 1 < s.width && matches((x1 + 1, y)) {
            x1 += 1;
        }
    }
    if axis != Axis::Horizontal {
        while y0 > 0 && matches((x, y0 - 1)) {
            y0 -= 1;
        }
        while y1 + 1 < s.height && matches((x, y1 + 1)) {
            y1 += 1;
        }
    }
    Span { at: (x0, y0), size: (x1 - x0 + 1, y1 - y0 + 1), axis }
}
pub(super) fn rgb(c: u32) -> String {
    let [_, r, g, b] = c.to_be_bytes();
    format!("RGB  {r}  {g}  {b}")
}
pub(super) fn hsl(c: u32) -> String {
    let [_, r, g, b] = c.to_be_bytes().map(|c| c as f32 / 255.);
    let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
    let d = hi - lo;
    let l = (hi + lo) * 0.5;
    let (h, s) = if d == 0. {
        (0., 0.)
    } else {
        let a = if hi == r {
            (g - b) / d
        } else if hi == g {
            (b - r) / d + 2.
        } else {
            (r - g) / d + 4.
        };
        ((a * 60.).rem_euclid(360.), d / (1. - (2. * l - 1.).abs()))
    };
    format!("HSL  {}°  {:.0}%  {:.0}%", h.round() as u32 % 360, s * 100., l * 100.)
}
fn luminance(c: u32) -> f64 {
    let [_, r, g, b] = c.to_be_bytes().map(|c| {
        let v = c as f64 / 255.;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    });
    r * 0.2126 + g * 0.7152 + b * 0.0722
}
pub(super) fn contrast(a: u32, b: u32) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn runs_are_inclusive_clipped_and_tolerance_does_not_creep() {
        let s = Shot { width: 128, height: 3, pixels: (0..384).flat_map(|n| [n as u8 % 128, 40, 20, 255]).collect() };
        assert_eq!(sample(&s, (2, 0)), 0x142802);
        assert_eq!(run(&s, (3, 0), Axis::Both, 5), Span { at: (0, 0), size: (9, 3), axis: Axis::Both });
        assert_eq!(run(&s, (127, 2), Axis::Horizontal, 0).size, (1, 1));
        assert_eq!(run(&s, (0, 2), Axis::Vertical, 255).size, (1, 3));
        let mut a = Span::manual((127, 2), (105, 1));
        assert_eq!(a.label(), "23 × 2 px");
        a.nudge(40, -20, &s);
        assert_eq!(a.at, (105, 0));
        a.nudge(-300, 10, &s);
        assert_eq!(a.at, (0, 1));
    }
    #[test]
    fn contrast_and_hsl_boundaries() {
        assert_eq!(contrast(0, 0xffffff), 21.);
        assert_eq!(contrast(0x777777, 0x777777), 1.);
        assert!((contrast(0xffffff, 0x777777) - 4.47809).abs() < 0.0001);
        assert_eq!(hsl(0xffffff), "HSL  0°  0%  100%");
        assert_eq!(hsl(0x0000ff), "HSL  240°  100%  50%");
        assert_eq!(hsl(0xff00ff), "HSL  300°  100%  50%");
    }
}
