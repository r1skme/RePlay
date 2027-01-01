//! Effects on the primary footage. Evaluate positions once in display
//! coordinates. Keep caption, pointer and privacy layers above the effects.
use super::{Bitmap, Layer, Scene, Stamp};
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Treatment {
    #[default]
    Artwork,
    Focus,
    /// Nominal tile size in thousandths of the shorter output dimension.
    Mosaic(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mosaic {
    // All edges and step sizes are chroma aligned. Width & height are
    // extents (not the bottom right). Only the final tile may be short.
    rect: [u32; 4],
    step: u32,
}

type BoxPx = [u32; 4];

fn bounds([x, y, w, h]: [f32; 4], (ow, oh): (u32, u32)) -> Option<BoxPx> {
    let edge = |v: f32, n: u32| ((v.clamp(0., 1.) * n as f32 * 0.5).round() as u32 * 2).min(n & !1);
    let [l, t, r, b] = [edge(x, ow), edge(y, oh), edge(x + w, ow), edge(y + h, oh)];
    (r > l && b > t).then_some([l, t, r, b])
}

impl Mosaic {
    pub fn rect(self) -> BoxPx {
        self.rect
    }
    pub fn step(self) -> u32 {
        self.step
    }
    pub fn grid(self) -> (u32, u32) {
        (self.rect[2].div_ceil(self.step), self.rect[3].div_ceil(self.step))
    }
    pub fn valid_for(self, w: u32, h: u32) -> bool {
        self.rect[0] + self.rect[2] <= w && self.rect[1] + self.rect[3] <= h
    }
    fn tile(self, ix: u32, iy: u32) -> BoxPx {
        let [l, t, w, h] = self.rect;
        let (x, y) = (ix * self.step, iy * self.step);
        [l + x, t + y, (w - x).min(self.step), (h - y).min(self.step)]
    }
    // The shader uses the same stratified 4x4 sample pattern.
    pub fn average(self, mut pixel: impl FnMut(u32, u32) -> [u8; 3]) -> Vec<[u8; 3]> {
        let (cols, rows) = self.grid();
        let mut values = Vec::with_capacity((cols * rows) as usize);
        for iy in 0..rows {
            for ix in 0..cols {
                let [x, y, w, h] = self.tile(ix, iy);
                let mut sum = [8u32; 3];
                for j in [1, 3, 5, 7] {
                    for i in [1, 3, 5, 7] {
                        let p = pixel(x + w * i / 8, y + h * j / 8);
                        for k in 0..3 {
                            sum[k] += p[k] as u32;
                        }
                    }
                }
                values.push(sum.map(|v| (v / 16) as u8));
            }
        }
        values
    }

    /// CPU fallback for GIF and encoder-owned NV12 pictures.
    pub(super) fn paint(self, f: &mut crate::sys::AVFrame) {
        let (width, height) = (f.width as u32, f.height as u32);
        if !self.valid_for(width, height) || f.linesize[0] < f.width || f.linesize[1] < f.width {
            return;
        }
        // SAFETY: paint is internal to the encoder. Both NV12 planes are
        // writable, dimensions checked above. A tile always covers whole
        // chroma pairs. Finish sampling before changing the first pixel.
        let (ys, uvs) = (f.linesize[0] as usize, f.linesize[1] as usize);
        let values = self.average(|x, y| unsafe {
            let (x, y) = (x as usize, y as usize);
            let uv = f.data[1].add(y / 2 * uvs + (x & !1));
            [*f.data[0].add(y * ys + x), *uv, *uv.add(1)]
        });
        let (cols, _) = self.grid();
        for (n, [luma, u, v]) in values.into_iter().enumerate() {
            let [x, y, w, h] = self.tile(n as u32 % cols, n as u32 / cols).map(|v| v as usize);
            for row in y..y + h {
                unsafe { std::ptr::write_bytes(f.data[0].add(row * ys + x), luma, w) }
            }
            for row in y / 2..(y + h) / 2 {
                let dest = unsafe { std::slice::from_raw_parts_mut(f.data[1].add(row * uvs + x), w) };
                for pair in dest.chunks_exact_mut(2) {
                    pair.copy_from_slice(&[u, v]);
                }
            }
        }
    }
}

impl Scene {
    pub(super) fn regions(&mut self, layers: &[Layer], time: f64, size: (u32, u32)) {
        let mut holes = Vec::new();
        let mut opacity = 0f32;
        let Some([a, b, c, d]) = bounds(self.area, size) else { return };
        for layer in layers {
            if layer.treatment == Treatment::Artwork {
                continue;
            }
            let Some(stamp) = layer.sample(time) else { continue };
            let Some([l, t, r, bot]) = stamp.bounds().and_then(|r| bounds(r, size)) else { continue };
            match layer.treatment {
                Treatment::Mosaic(strength) => {
                    let [x, y, right, bottom] = [l.max(a), t.max(b), r.min(c), bot.min(d)];
                    if x < right && y < bottom {
                        let smaller = size.0.min(size.1);
                        let step = (smaller * strength.clamp(8, 100) as u32 / 1000 + 1).max(4) & !1;
                        self.mosaics.push(Mosaic { rect: [x, y, right - x, bottom - y], step });
                    }
                }
                Treatment::Focus => {
                    holes.push([l, t, r, bot]);
                    opacity = opacity.max(stamp.opacity);
                }
                _ => {}
            }
        }
        if !holes.is_empty() {
            self.dim_except(&holes, opacity, size);
        }
    }

    /// Draw the complement of the union, once. Overlapping spotlights
    /// must not cancel one another out or accumulate dark bands.
    fn dim_except(&mut self, holes: &[BoxPx], opacity: f32, (w, h): (u32, u32)) {
        static SHADE: OnceLock<Arc<Bitmap>> = OnceLock::new();
        let black = SHADE.get_or_init(|| Bitmap::solid([0, 0, 0, 255]));
        let mut xs = vec![0, w];
        for &[l, _, r, _] in holes {
            xs.extend([l, r]);
        }
        xs.sort_unstable();
        xs.dedup();
        let mut spans = Vec::with_capacity(holes.len() + 1);
        for strip in xs.windows(2) {
            let (x, right) = (strip[0], strip[1]);
            spans.clear();
            for &[l, t, r, b] in holes {
                if x < r && l < right {
                    spans.push((t, b));
                }
            }
            spans.sort_unstable();
            spans.push((h, h));
            let mut y = 0;
            for &(top, bottom) in &spans {
                if y < top {
                    let rect = [x as f32 / w as f32, y as f32 / h as f32, (right - x) as f32 / w as f32, (top - y) as f32 / h as f32];
                    let mut piece = Stamp::new(black.clone(), rect);
                    piece.opacity = opacity;
                    self.stamps.push(piece);
                }
                y = y.max(bottom);
            }
        }
    }
}
