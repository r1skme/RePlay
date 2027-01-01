//! Measurement labels always refer to physical source pixels. Spotlights are
//! combined before drawing so two overlapping selections stay bright.
use super::*;

pub(super) fn shade(c: &Canvas, crop: Rect, opacity: f32, marks: &[Mark], extra: Option<&Mark>) {
    let mut lit: Vec<_> = marks.iter().chain(extra).filter(|m| m.tool == Tool::Focus).map(|m| m.area().common(crop)).filter(|b| b.w > 0. && b.h > 0.).collect();
    if lit.is_empty() {
        return;
    }
    lit.sort_unstable_by(|a, b| a.x.total_cmp(&b.x));
    let mut stops = vec![crop.y, crop.bottom()];
    for b in &lit {
        stops.extend([b.y, b.bottom()]);
    }
    stops.sort_unstable_by(f32::total_cmp);
    stops.dedup();
    let dim = hex(0).fade(opacity);
    for band in stops.windows(2) {
        let (y, end) = (band[0], band[1]);
        let paint = |x: f32, to: f32| {
            if to > x {
                // Pixel-aligned clips share a hard edge even at fractional DPI.
                c.clip(rect(x, y, to - x, end - y));
                c.fill(crop, 0., dim);
                c.unclip();
            }
        };
        let mut x = crop.x;
        for b in &lit {
            if b.y >= end || b.bottom() <= y {
                continue;
            }
            paint(x, b.x);
            x = x.max(b.right());
        }
        paint(x, crop.right());
    }
}

pub(super) fn measure(c: &Canvas, crop: Rect, mark: &Mark) {
    let (a, b) = (mark.a, mark.b);
    let (x, y) = (b.0 - a.0, b.1 - a.1);
    let len = x.hypot(y);
    if len < 1. {
        return;
    }
    let (ink, w, k) = (hex(mark.colour), mark.weight, (mark.weight + 5.) / 8.);
    let cap = 8. * k;
    let (u, v) = (-y * cap / len, x * cap / len);
    for (stroke, col) in [(w + 2., contrast(ink).fade(0.55)), (w, ink)] {
        c.line(a, b, stroke, col);
        for p in [a, b] {
            c.line((p.0 - u, p.1 - v), (p.0 + u, p.1 + v), stroke, col);
        }
    }
    let angle = y.abs().atan2(x.abs()).to_degrees();
    let label = if angle.round() == 0. || angle.round() == 90. { format!("{len:.0} px") } else { format!("{len:.1} px  ·  {angle:.1}°") };
    let (width, height) = (c.measure(&label, Style::Strong) + 18., 26.);
    let k = k.min(crop.w / width).min(crop.h / height);
    let (cx, cy) = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
    let bx = if x.abs() >= y.abs() {
        cx - width * k * 0.5
    } else if cx + 12. * k + width * k > crop.right() {
        cx - (12. + width) * k
    } else {
        cx + 12. * k
    };
    let by = if y.abs() > x.abs() {
        cy - height * k * 0.5
    } else if cy - (12. + height) * k < crop.y {
        cy + 12. * k
    } else {
        cy - (12. + height) * k
    };
    let bx = bx.clamp(crop.x, (crop.right() - width * k).max(crop.x));
    let by = by.clamp(crop.y, (crop.bottom() - height * k).max(crop.y));
    c.placed(bx, by, k, || {
        let bar = rect(0., 0., width, height);
        c.fill(bar, 5., ink);
        c.text(bar, &label, Style::Strong, contrast(ink), Align::Centre);
    });
}
