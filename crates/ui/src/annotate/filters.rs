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
    for m in marks.iter().filter(|m| m.tool == Tool::Cover).chain(marks.iter().filter(|m| matches!(m.tool, Tool::Pixel | Tool::Blur))) {
        let r = solid_bounds(m.area()).common(frame);
        let (x, y, w, h) = (r.x as usize, r.y as usize, r.w as usize, r.h as usize);
        if w == 0 || h == 0 {
            continue;
        }
        let pixels = out.to_mut();
        let stride = s.width as usize;
        let tile = 3 + m.weight.round() as usize * 3;
        match m.tool {
            Tool::Cover => {
                for v in y..y + h {
                    let pos = (v * stride + x) * 4;
                    for c in pixels[pos..pos + w * 4].chunks_exact_mut(4) {
                        c.copy_from_slice(&[14, 14, 14, 255]);
                    }
                }
            }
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
                let mut scratch = vec![[0u8; 4]; w.max(h)];
                for radius in [tile / 2 + 1, tile / 2] {
                    for j in 0..h {
                        blur_line(&mut pixels[base + j * stride * 4..], 4, &mut scratch[..w], radius);
                    }
                    for i in 0..w {
                        blur_line(&mut pixels[base + i * 4..], stride * 4, &mut scratch[..h], radius);
                    }
                }
            }
            _ => unreachable!(),
        }
    }
    out
}

fn blur_line(pixels: &mut [u8], step: usize, scratch: &mut [[u8; 4]], radius: usize) {
    for (i, s) in scratch.iter_mut().enumerate() {
        s.copy_from_slice(&pixels[i * step..i * step + 4]);
    }
    let mut sum = [0i32; 4];
    let (mut left, mut right) = (0, 0);
    for i in 0..scratch.len() {
        while right < (i + radius + 1).min(scratch.len()) {
            for (s, p) in sum.iter_mut().zip(scratch[right]) {
                *s += p as i32;
            }
            right += 1;
        }
        while left + radius < i {
            for (s, p) in sum.iter_mut().zip(scratch[left]) {
                *s -= p as i32;
            }
            left += 1;
        }
        let n = (right - left) as i32;
        pixels[i * step..i * step + 4].copy_from_slice(&sum.map(|s| ((s + n / 2) / n) as u8));
    }
}
