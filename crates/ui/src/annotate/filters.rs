//! Filters only visit the affected pixels. Redaction happens before *any*
//! neighbourhood operation and again on top of the annotations.
use super::{Mark, Tool};
use crate::canvas::{Rect, rect};
use replay_engine::shot::Shot;
use std::borrow::Cow;

pub(super) fn solid_bounds(r: Rect) -> Rect {
    let (x, y) = (r.x.floor(), r.y.floor());
    rect(x, y, r.right().ceil() - x, r.bottom().ceil() - y)
}

pub(super) fn apply<'a>(s: &'a Shot, marks: &[Mark]) -> Cow<'a, [u8]> {
    let frame = rect(0., 0., s.width as f32, s.height as f32);
    let mut out = Cow::Borrowed(s.pixels.as_slice());
    for m in marks.iter().filter(|m| m.tool == Tool::Cover).chain(marks.iter().filter(|m| matches!(m.tool, Tool::Pixel | Tool::Blur | Tool::Erase))) {
        let r = solid_bounds(m.area()).common(frame);
        let (x, y, w, h) = (r.x as usize, r.y as usize, r.w as usize, r.h as usize);
        if w == 0 || h == 0 {
            continue;
        }
        let pixels = out.to_mut();
        let stride = s.width as usize;
        let tile = 3 + m.weight.round().clamp(1., 12.) as usize * 3;
        match m.tool {
            Tool::Cover => {
                for v in y..y + h {
                    let pos = (v * stride + x) * 4;
                    for c in pixels[pos..pos + w * 4].chunks_exact_mut(4) {
                        c.copy_from_slice(&[14, 14, 14, 255]);
                    }
                }
            }
            Tool::Erase => mend(pixels, stride, x, y, w, h),
            Tool::Pixel => {
                for v in (y..y + h).step_by(tile) {
                    for u in (x..x + w).step_by(tile) {
                        let (x1, y1) = ((u + tile).min(x + w), (v + tile).min(y + h));
                        let mut sum = [0u32; 4];
                        for j in v..y1 {
                            for px in pixels[(j * stride + u) * 4..(j * stride + x1) * 4].chunks_exact(4) {
                                for (total, ch) in sum.iter_mut().zip(px) {
                                    *total += *ch as u32;
                                }
                            }
                        }
                        let fill = sum.map(|t| (t / ((x1 - u) * (y1 - v)) as u32) as u8);
                        for j in v..y1 {
                            for px in pixels[(j * stride + u) * 4..(j * stride + x1) * 4].chunks_exact_mut(4) {
                                px.copy_from_slice(&fill);
                            }
                        }
                    }
                }
            }
            Tool::Blur => {
                // Two separable box passes approximate a Gaussian. No read beyond the selected area.
                let base = (y * stride + x) * 4;
                blur(&mut pixels[base..], stride * 4, w, h, tile);
            }
            _ => unreachable!(),
        }
    }
    out
}

// Infer background along the axis whose opposite borders are most alike.
// Only exterior samples can contribute. A smooth ramp is preserved on UI
// gradients even when no two border pixels are exactly equal.
fn mend(data: &mut [u8], stride: usize, x: usize, y: usize, w: usize, h: usize) {
    let height = data.len() / 4 / stride;
    let get = |a: usize, b: usize| -> [u8; 4] {
        let p = 4 * (a + b * stride);
        data[p..p + 4].try_into().unwrap()
    };
    let borders = |start: usize, len: usize, max: usize| {
        let lo = start.checked_sub(1);
        let hi = (start + len < max).then_some(start + len);
        lo.or(hi).zip(hi.or(lo))
    };
    let cols = borders(x, w, stride);
    let rows = borders(y, h, height);
    let cost = |pairs: &[([u8; 4], [u8; 4])], one: bool| {
        if pairs.is_empty() {
            return f32::INFINITY;
        }
        let delta: u64 = pairs.iter().map(|(a, b)| a.iter().zip(b).map(|(v, u)| v.abs_diff(*u) as u64).sum::<u64>()).sum();
        delta as f32 / pairs.len() as f32 + if one { 54. } else { 0. }
    };
    let across = cols.map(|(a, b)| (y..y + h).map(|j| (get(a, j), get(b, j))).collect::<Vec<_>>()).unwrap_or_default();
    let down = rows.map(|(a, b)| (x..x + w).map(|i| (get(i, a), get(i, b))).collect::<Vec<_>>()).unwrap_or_default();
    let horizontal = cost(&across, cols.is_some_and(|(a, b)| a == b)) <= cost(&down, rows.is_some_and(|(a, b)| a == b));
    let mix = |(a, b): ([u8; 4], [u8; 4]), n: usize, total: usize| -> [u8; 4] {
        std::array::from_fn(|k| ((a[k] as usize * (total - n) + b[k] as usize * n + total / 2) / total) as u8)
    };
    for j in 0..h {
        let at = 4 * ((j + y) * stride + x);
        for (i, p) in data[at..at + 4 * w].chunks_exact_mut(4).enumerate() {
            let fill = if horizontal { across.get(j).map_or([24, 24, 24, 255], |pair| mix(*pair, i + 1, w + 1)) } else { mix(down[i], j + 1, h + 1) };
            p.copy_from_slice(&fill);
        }
    }
}

// Keep a rolling sum over packed 8-bit channels. The largest supported
// radius is 20, so every channel is bounded by 41 * 255.
type Sum = [u32; 4];
#[inline]
fn add(s: &mut Sum, p: &[u8]) {
    for k in 0..4 {
        s[k] += p[k] as u32;
    }
}
#[inline]
fn subtract(s: &mut Sum, p: &[u8]) {
    for k in 0..4 {
        s[k] -= p[k] as u32;
    }
}

#[derive(Clone, Copy)]
struct Mean {
    half: u32,
    factor: u32,
}
impl Mean {
    fn new(count: usize) -> Self {
        let count = count as u32;
        debug_assert!((1..=41).contains(&count));
        Self { half: count / 2, factor: (1u32 << 23).div_ceil(count) }
    }
    #[inline]
    fn write(self, p: &mut [u8], sum: Sum) {
        // For this range the reciprocal adds <1/41 to the quotient and
        // the intermediate always fits in u32. Equal to rounded division.
        for k in 0..4 {
            p[k] = (((sum[k] + self.half) * self.factor) >> 23) as u8;
        }
    }
}

fn blur(pixels: &mut [u8], stride: usize, w: usize, h: usize, tile: usize) {
    let len = w * 4;
    let mut row = vec![0; len];
    let mut previous = vec![0; len * (tile / 2 + 2)];
    let mut sums = vec![[0u32; 4]; w];
    for r in [tile / 2 + 1, tile / 2] {
        let full = Mean::new(r * 2 + 1);
        for p in pixels.chunks_mut(stride).take(h) {
            row.copy_from_slice(&p[..len]);
            let mut sum = [0u32; 4];
            for px in row.chunks_exact(4).take(r) {
                add(&mut sum, px);
            }
            for (x, result) in p[..len].chunks_exact_mut(4).enumerate() {
                if x > r {
                    subtract(&mut sum, &row[(x - r - 1) * 4..]);
                }
                if x + r < w {
                    add(&mut sum, &row[(x + r) * 4..]);
                }
                let norm = if x >= r && x + r < w { full } else { Mean::new((x + r + 1).min(w) - x.saturating_sub(r)) };
                norm.write(result, sum);
            }
        }

        // Vertical pass visits contiguous rows. A small ring holds pixels
        // overwritten by this pass until they have left the kernel.
        sums.fill([0; 4]);
        for p in pixels.chunks(stride).take(r.min(h)) {
            for (s, t) in sums.iter_mut().zip(p.chunks_exact(4)) {
                add(s, t);
            }
        }
        for y in 0..h {
            let slot = (y % (r + 1)) * len;
            let old = &mut previous[slot..slot + len];
            if y > r {
                for (s, t) in sums.iter_mut().zip(old.chunks_exact(4)) {
                    subtract(s, t);
                }
            }
            if y + r < h {
                let next = &pixels[(y + r) * stride..][..len];
                for (s, t) in sums.iter_mut().zip(next.chunks_exact(4)) {
                    add(s, t);
                }
            }
            let p = &mut pixels[y * stride..][..len];
            old.copy_from_slice(p);
            let norm = Mean::new((y + r + 1).min(h) - y.saturating_sub(r));
            for (&s, t) in sums.iter().zip(p.chunks_exact_mut(4)) {
                norm.write(t, s);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn averages_are_integer_exact() {
        for n in 1..=41 {
            let factor = Mean::new(n);
            for v in 0..=n * 255 {
                let mut pixel = [0; 4];
                factor.write(&mut pixel, [v as u32; 4]);
                assert_eq!(pixel, [((v + n / 2) / n) as u8; 4]);
            }
        }
    }
    #[test]
    fn matches_a_reference_blur_in_tiny_and_padded_subregions() {
        for (w, h) in [(1, 2), (7, 1), (3, 7), (27, 31), (47, 44)] {
            for weight in 1..=12 {
                let tile = 3 + weight * 3;
                let stride = (w + 5) * 4;
                let mut actual: Vec<_> = (0..h * stride).map(|n| ((n * n + n * 1347) % 251) as u8).collect();
                let mut expected = actual.clone();
                blur(&mut actual[12..], stride, w, h, tile);
                for radius in [tile / 2 + 1, tile / 2] {
                    for (step, len, lines, other) in [(4, w, h, stride), (stride, h, w, 4)] {
                        let source = expected.clone();
                        for i in 0..len {
                            let (a, b) = (i.saturating_sub(radius), len.min(i + radius + 1));
                            for line in 0..lines {
                                for k in 0..4 {
                                    let off = 12 + line * other + k;
                                    let sum = (a..b).map(|p| source[off + p * step] as usize).sum::<usize>();
                                    expected[off + i * step] = ((sum + (b - a) / 2) / (b - a)) as u8;
                                }
                            }
                        }
                    }
                }
                assert_eq!(expected, actual);
            }
        }
    }
}
