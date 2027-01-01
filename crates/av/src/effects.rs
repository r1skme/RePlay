//! A single normalized scene for preview, GPU export, memory export and GIF.
//! Pixel assets are shared. Moving an overlay changes four numbers only.
mod regions;
use crate::{Frame, Shape};
pub use regions::{Mosaic, Treatment};
use replay_core::guide::{self, WHOLE};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

#[derive(Debug, Clone)]
pub struct Guide {
    pub track: Arc<guide::Track>,
    pub style: guide::Style,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Grade {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub level: f32,
}

impl Default for Grade {
    fn default() -> Self {
        Self { brightness: 0., contrast: 1., saturation: 1., level: 1. }
    }
}

impl Grade {
    /// (Y multiplier, Y bias, chroma multiplier, chroma bias) for limited range.
    pub fn factors(self) -> [f32; 4] {
        let level = self.level.clamp(0., 1.);
        let y = self.contrast.clamp(0., 3.) * level;
        let uv = self.saturation.clamp(0., 3.) * level;
        let bias = 16.0 * (1. - y) + 219.0 * ((level - y) * 0.5 + self.brightness.clamp(-1., 1.) * level);
        [y, bias / 255., uv, 128. * (1. - uv) / 255.]
    }
}

/// Premultiplied BGRA. Width and stride are validated before any GPU upload.
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl std::fmt::Debug for Bitmap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Bitmap").field(&self.width).field(&self.height).finish()
    }
}

impl Bitmap {
    pub fn valid(&self) -> bool {
        (1..=16384).contains(&self.width) && (1..=16384).contains(&self.height) && self.pixels.len() == self.width as usize * self.height as usize * 4
    }

    pub fn solid(bgra: [u8; 4]) -> Arc<Self> {
        Arc::new(Self { width: 1, height: 1, pixels: bgra.to_vec() })
    }
}

#[derive(Debug, Clone)]
pub struct Stamp {
    pub bitmap: Arc<Bitmap>,
    pub rect: [f32; 4],
    pub opacity: f32,
    pub clip: [f32; 4],
}

impl Stamp {
    pub fn new(bitmap: Arc<Bitmap>, rect: [f32; 4]) -> Self {
        Self { bitmap, rect, opacity: 1., clip: WHOLE }
    }

    pub fn bounds(&self) -> Option<[f32; 4]> {
        if !self.bitmap.valid() || self.opacity <= 0. || !self.opacity.is_finite() || !self.rect.iter().chain(self.clip.iter()).all(|v| v.is_finite()) {
            return None;
        }
        let [x, y, w, h] = self.rect;
        let [a, b, c, d] = self.clip;
        let (l, t) = (x.max(a).max(0.), y.max(b).max(0.));
        let (r, b) = ((x + w).min(a + c).min(1.), (y + h).min(b + d).min(1.));
        (r > l && b > t).then_some([l, t, r - l, b - t])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Animation {
    #[default]
    Still,
    Fade,
    Rise,
    Pop,
}

#[derive(Debug, Clone)]
pub struct Layer {
    pub treatment: Treatment,
    pub video: Option<crate::inset::Video>,
    pub from: f64,
    pub to: f64,
    pub stamp: Stamp,
    pub path: crate::motion::MotionPath,
    pub fade: f64,
    pub animation: Animation,
}

impl Layer {
    pub fn placement(&self, time: f64) -> [f32; 4] {
        let Some(k) = self.path.at((time - self.from) / (self.to - self.from).max(0.000001)) else { return self.stamp.rect };
        let [w, h] = k.size;
        [k.centre[0] - w * 0.5, k.centre[1] - h * 0.5, w, h]
    }
    /// Evaluate once in output time for the preview, GPU and CPU renderers.
    /// Short captions always reach full opacity at their midpoint.
    fn sample(&self, time: f64) -> Option<Stamp> {
        if !(self.from..self.to).contains(&time) {
            return None;
        }
        let mut stamp = self.stamp.clone();
        stamp.rect = self.placement(time);
        let duration = self.fade.min((self.to - self.from) / 2.);
        if self.animation != Animation::Still && duration > 0. {
            let f = ((time - self.from).min(self.to - time) / duration).clamp(0., 1.) as f32;
            let amount = f * f * (3. - 2. * f);
            stamp.opacity *= amount;
            match self.animation {
                Animation::Rise => stamp.rect[1] += stamp.rect[3].min(0.25) * 0.40 * (1. - amount),
                Animation::Pop => {
                    let scale = 0.76 + 0.24 * amount;
                    for axis in 0..2 {
                        stamp.rect[axis] += stamp.rect[axis + 2] * (1. - scale) / 2.;
                        stamp.rect[axis + 2] *= scale;
                    }
                }
                _ => {}
            }
        }
        Some(stamp)
    }
}

/// The first stream is always the monitored stereo mix. When requested,
/// additional tracks contain only the enabled sources. A silent movie
/// contains no audio stream, even when the original clip had one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum AudioMode {
    #[default]
    Mix,
    Separate,
    Silent,
}

/// Non-overlapping dip-to-black envelopes. Durations scale down for
/// very short parts and never shift the source, markers or captions.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Joins(Arc<[(f64, f64)]>);

impl Joins {
    pub fn between(parts: &[crate::Part], seconds: f64) -> Self {
        if parts.len() < 2 || seconds <= 0. {
            return Self::default();
        }
        let mut time = 0.;
        let mut list = Vec::new();
        for pair in parts.windows(2) {
            time += pair[0].seconds();
            let half = 0.5 * seconds.min(pair[0].seconds()).min(pair[1].seconds());
            if half > 0. {
                list.push((time, half));
            }
        }
        Self(list.into())
    }

    pub fn empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn level(&self, t: f64) -> f32 {
        let mut level = 1_f32;
        let i = self.0.partition_point(|p| p.0 < t);
        for &(cut, half) in &self.0[i.saturating_sub(1)..(i + 1).min(self.0.len())] {
            let k = ((cut - t).abs() / half).min(1.) as f32;
            level = level.min(k * k * (3. - 2. * k));
        }
        level
    }
}

#[derive(Debug, Clone, Default)]
pub struct Effects {
    pub joins: Joins,
    pub audio: AudioMode,
    pub cues: Vec<crate::dub::Cue>,
    /// Source gains for extra tracks. The recorded mix is never a stem.
    pub stems: HashMap<PathBuf, Vec<f32>>,
    pub guides: HashMap<PathBuf, Guide>,
    /// Per-source audio overrides. A video can use the original encoded
    /// pictures even when these are present.
    pub mixes: HashMap<PathBuf, Vec<f32>>,
    pub layers: Vec<Layer>,
    pub grade: Grade,
    pub fade: f64,
}

#[derive(Debug, Clone)]
pub struct Scene {
    pub mosaics: Vec<Mosaic>,
    pub inserts: Vec<crate::inset::Request>,
    /// Crop within the source and destination inside the output, normalized.
    pub crop: [f32; 4],
    pub area: [f32; 4],
    pub grade: Grade,
    pub stamps: Vec<Stamp>,
}

impl Default for Scene {
    fn default() -> Self {
        Self { mosaics: vec![], inserts: vec![], crop: WHOLE, area: WHOLE, grade: Grade::default(), stamps: Vec::new() }
    }
}

pub fn fill((w, h): (u32, u32), (ow, oh): (u32, u32), place: f32) -> [f32; 4] {
    let ratio = ow as f32 * h as f32 / (oh.max(1) as f32 * w.max(1) as f32);
    let (x, y) = (ratio.min(1.), (1. / ratio).min(1.));
    [(1. - x) * place.clamp(0., 1.), (1. - y) * place.clamp(0., 1.), x, y]
}

/// Fit edges on even pixels to keep the 4:2:0 planes aligned.
fn fit((sw, sh): (u32, u32), (w, h): (u32, u32)) -> [f32; 4] {
    let even = |v: u64, bound: u32| {
        let v = (v.min(bound as u64) as u32 & !1).max(2);
        if bound.saturating_sub(v) <= 4 { bound } else { v }
    };
    let fw = even(h as u64 * sw as u64 / sh.max(1) as u64, w);
    let fh = even(w as u64 * sh as u64 / sw.max(1) as u64, h);
    [((w - fw) / 2 & !1) as f32 / w as f32, ((h - fh) / 2 & !1) as f32 / h as f32, fw as f32 / w as f32, fh as f32 / h as f32]
}

impl Effects {
    pub fn is_empty(&self) -> bool {
        self.grade == Grade::default()
            && self.fade == 0.
            && self.joins.empty()
            && self.layers.is_empty()
            && self.guides.values().all(|g| g.style.zooms.iter().all(|z| z.disabled) && (g.track.is_empty() || (!g.style.show && !g.style.rings)))
    }

    pub fn at(&self, path: &Path, input: (u32, u32), at: f64, t: f64, total: f64, output: (u32, u32), shape: Shape) -> Scene {
        let output = (output.0.max(2), output.1.max(2));
        let mut scene = Scene { grade: self.grade, ..Default::default() };
        scene.grade.level *= self.joins.level(t);
        if self.fade > 0. {
            scene.grade.level *= (t.min(total - t) / self.fade).clamp(0., 1.) as f32;
        }
        match shape {
            Shape::Fill(place) => scene.crop = fill(input, output, place as f32),
            Shape::Bars | Shape::Blur => scene.area = fit(input, output),
        }
        scene.regions(&self.layers, t, output);
        if let Some(g) = self.guides.get(path) {
            let view = g.style.view(&g.track, at);
            scene.crop = view.crop(scene.crop);
            let [x, y, w, h] = scene.area;
            let point = |p| {
                let [a, b] = guide::transform(scene.crop, p);
                [x + a * w, y + b * h]
            };
            let aspect = output.1 as f32 / output.0 as f32;
            let size = (h * 0.043).max(0.021) * view.size;
            if g.style.halo
                && view.opacity > 0.
                && let Some(p) = view.pointer
            {
                let [a, b] = point(p);
                let radius = size * 0.88;
                scene.stamps.push(Stamp {
                    bitmap: halo(),
                    rect: [a - radius * aspect, b - radius, 2. * radius * aspect, 2. * radius],
                    opacity: view.opacity,
                    clip: scene.area,
                });
            }
            if let Some(c) = view.pulse {
                let [a, b] = point(c.at);
                let radius = size * (0.48 + 0.84 * (1. - (1. - c.age).powi(3)));
                let rect = [a - radius * aspect, b - radius, 2. * radius * aspect, 2. * radius];
                scene.stamps.push(Stamp { bitmap: ring(c.right), rect, opacity: 1. - c.age * c.age, clip: scene.area });
            }
            if let Some(p) = view.pointer
                && view.opacity > 0.
            {
                let [a, b] = point(p);
                let rect = [a - size * aspect * 0.106, b - size * 0.085, size * aspect, size];
                scene.stamps.push(Stamp { bitmap: arrow(), rect, opacity: view.opacity, clip: scene.area });
            }
        }
        for (index, layer) in self.layers.iter().enumerate() {
            if layer.treatment != Treatment::Artwork {
                continue;
            }
            let Some(stamp) = layer.sample(t) else { continue };
            if let Some(video) = &layer.video {
                let [w, h] = layer.path.keys().iter().fold([layer.stamp.rect[2], layer.stamp.rect[3]], |[w, h], key| [w.max(key.size[0]), h.max(key.size[1])]);
                let bounds = ((output.0 as f32 * w).ceil() as u32, (output.1 as f32 * h).ceil() as u32);
                scene.inserts.push(crate::inset::Request {
                    layer: index,
                    stamp: scene.stamps.len(),
                    video: video.clone(),
                    time: video.source_time(t - layer.from),
                    bounds,
                });
            }
            scene.stamps.push(stamp);
        }
        scene
    }
}

fn icon(draw: impl Fn(f32, f32) -> [u8; 4]) -> Arc<Bitmap> {
    const SIZE: u32 = 128;
    let mut pixels = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let mut sum = [0u32; 4];
            for (a, b) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                let c = draw((x as f32 + a) / SIZE as f32, (y as f32 + b) / SIZE as f32);
                for n in 0..3 {
                    sum[n] += c[n] as u32 * c[3] as u32;
                }
                sum[3] += c[3] as u32 * 255;
            }
            for s in sum {
                pixels.push(((s + 510) / 1020) as u8);
            }
        }
    }
    Arc::new(Bitmap { width: SIZE, height: SIZE, pixels })
}

fn ring(right: bool) -> Arc<Bitmap> {
    static RINGS: [OnceLock<Arc<Bitmap>>; 2] = [const { OnceLock::new() }; 2];
    RINGS[right as usize]
        .get_or_init(|| {
            icon(|x, y| {
                let d = (x - 0.5).hypot(y - 0.5);
                let alpha = if d > 0.49 {
                    0
                } else if d >= 0.42 {
                    255
                } else {
                    60
                };
                if right { [255, 193, 78, alpha] } else { [42, 186, 255, alpha] }
            })
        })
        .clone()
}

fn halo() -> Arc<Bitmap> {
    static HALO: OnceLock<Arc<Bitmap>> = OnceLock::new();
    HALO.get_or_init(|| {
        icon(|x, y| {
            let r = (x - 0.5).hypot(y - 0.5) * 2.;
            [34, 207, 255, (96. * ((1. - r) / 0.14).clamp(0., 1.)) as u8]
        })
    })
    .clone()
}

fn arrow() -> Arc<Bitmap> {
    static ARROW: OnceLock<Arc<Bitmap>> = OnceLock::new();
    ARROW
        .get_or_init(|| {
            icon(|x, y| {
                let points: [(f32, f32); 7] = [(0.106, 0.085), (0.15, 0.81), (0.331, 0.628), (0.489, 0.926), (0.62, 0.854), (0.456, 0.566), (0.725, 0.538)];
                let mut inside = false;
                let mut dist = f32::MAX;
                for i in 0..points.len() {
                    let (a, b) = points[i];
                    let (c, d) = points[(i + 1) % points.len()];
                    if (b > y) != (d > y) && x < a + (y - b) * (c - a) / (d - b) {
                        inside = !inside;
                    }
                    let (u, v) = (c - a, d - b);
                    let t = (((x - a) * u + (y - b) * v) / (u * u + v * v)).clamp(0., 1.);
                    dist = dist.min((x - a - t * u).hypot(y - b - t * v));
                }
                if inside {
                    [255; 4]
                } else if dist < 0.037 {
                    [23, 19, 17, 255]
                } else {
                    [0, 0, 0, (92. * (1. - (dist - 0.037) / 0.052).clamp(0., 1.)) as u8]
                }
            })
        })
        .clone()
}

/// Fallback composition for unaccelerated media and animated GIF. Blend on
/// the encoder's NV12 planes so a small pointer never needs an RGB frame.
impl Scene {
    pub(crate) fn paint(&self, frame: &mut Frame) {
        let f = frame.get_mut();
        debug_assert_eq!(f.format, crate::sys::AV_PIX_FMT_NV12);
        let (w, h) = (f.width as usize, f.height as usize);
        let adjust = self.grade.factors();
        if self.grade != Grade::default() {
            for plane in 0..2 {
                let mut lut = [0u8; 256];
                for (level, out) in lut.iter_mut().enumerate() {
                    *out = (level as f32 * adjust[plane * 2] + adjust[plane * 2 + 1] * 255.).round().clamp(16., if plane == 0 { 235. } else { 240. }) as u8;
                }
                for y in 0..h >> plane {
                    // Frames come from the NV12 encoder pool, with pitch >= width.
                    let pixels = unsafe { std::slice::from_raw_parts_mut(f.data[plane].add(y * f.linesize[plane] as usize), w) };
                    for value in pixels {
                        *value = lut[*value as usize];
                    }
                }
            }
        }
        for mosaic in &self.mosaics {
            mosaic.paint(f);
        }
        for stamp in &self.stamps {
            let Some([l, t, width, height]) = stamp.bounds() else {
                continue;
            };
            // Avoid a second application on shared band edges due to
            // normalized coordinates drifting a fraction of an ulp.
            let lo = |x: f32, w: usize| ((x * w as f32 + 0.003).floor() as usize).min(w);
            let hi = |x: f32, w: usize| ((x * w as f32 - 0.003).ceil() as usize).min(w);
            let (x1, y1) = (lo(l, w), lo(t, h));
            let (x2, y2) = (hi(l + width, w), hi(t + height, h));
            let b = &stamp.bitmap;
            let [sx, sy, sw, sh] = stamp.rect;
            let opacity = stamp.opacity.min(1.);
            for plane in 0..2 {
                let step = 1usize << plane;
                for y in (y1..y2).step_by(step) {
                    let v = ((y & !(step - 1)) as f32 + 0.5 * step as f32) / h as f32;
                    let by = (((v - sy) / sh * b.height as f32) as usize).min(b.height as usize - 1);
                    let row = unsafe { std::slice::from_raw_parts_mut(f.data[plane].add((y >> plane) * f.linesize[plane] as usize), w) };
                    for x in (x1..x2).step_by(step) {
                        let col = x & !(step - 1);
                        let u = (col as f32 + 0.5 * step as f32) / w as f32;
                        let bx = (((u - sx) / sw * b.width as f32) as usize).min(b.width as usize - 1);
                        let offset = (by * b.width as usize + bx) * 4;
                        let data = &b.pixels[offset..offset + 4];
                        if data[3] == 0 {
                            continue;
                        }
                        let alpha = data[3] as f32 / 255.;
                        let (red, green, blue) = (data[2] as f32, data[1] as f32, data[0] as f32);
                        let luma = 0.2126 * red + 0.7152 * green + 0.0722 * blue;
                        let blend = |channel: &mut u8, v: f32| {
                            *channel = (*channel as f32 * (1. - alpha * opacity) + v * opacity).round() as u8;
                        };
                        if plane == 0 {
                            blend(&mut row[col], 16. * alpha + luma * (219. / 255.));
                        } else {
                            blend(&mut row[col], 128. * alpha + (blue - luma) * (224. / (1.8556 * 255.)));
                            blend(&mut row[col + 1], 128. * alpha + (red - luma) * (224. / (1.5748 * 255.)));
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_maps_source_to_visible_picture() {
        let mut style = guide::Style::default();
        style.insert(guide::Zoom::new(1., [0.5, 0.5], 8., 2.));
        let mut effects = Effects::default();
        let path = Path::new("test.mp4");
        effects.guides.insert(path.into(), Guide { track: Default::default(), style });
        let at = |t, shape| effects.at(path, (1920, 1080), t, t, 8., (1080, 1920), shape);
        assert_eq!(at(1., Shape::Bars).crop, [0.25, 0.25, 0.5, 0.5]);
        assert_eq!(at(0., Shape::Bars).crop, WHOLE);
        assert!(at(1., Shape::Blur).area[3] < 0.33);
        assert!(at(1., Shape::Fill(0.5)).crop[2] < 0.16);
        assert_eq!(at(1., Shape::Fill(0.5)).area, WHOLE);
    }

    #[test]
    fn joins_fit_short_parts_without_dimming_their_middle() {
        let part = |seconds| crate::Part { hold: None, path: "test.mp4".into(), from: 0., to: seconds, speed: 1. };
        let joins = Joins::between(&[part(2.), part(0.2), part(1.)], 1.);
        assert_eq!(joins.level(2.), 0.);
        assert_eq!(joins.level(2.2), 0.);
        assert_eq!(joins.level(2.1), 1.);
        assert!((joins.level(1.95) - 0.5).abs() < 0.0001);
        assert_eq!(joins.level(3.), 1.);
    }

    #[test]
    fn short_overlay_reaches_its_requested_opacity_and_keeps_centre() {
        let mut stamp = Stamp::new(Bitmap::solid([10, 20, 30, 255]), [0.3, 0.4, 0.4, 0.2]);
        stamp.opacity = 0.6;
        let mut layer =
            Layer { treatment: Default::default(), video: None, from: 1., to: 1.25, stamp, path: Default::default(), fade: 0.3, animation: Animation::Pop };
        assert!(layer.sample(0.).is_none());
        assert!(layer.sample(1.25).is_none());
        assert_eq!(layer.sample(1.125).unwrap().opacity, 0.6);
        let intro = layer.sample(1.0625).unwrap();
        assert_eq!(intro.opacity, 0.3);
        assert!((intro.rect[0] + intro.rect[2] * 0.5 - 0.5).abs() < 0.00001);
        layer.animation = Animation::Still;
        assert_eq!(layer.sample(1.).unwrap().opacity, 0.6);
    }

    #[test]
    fn opacity_and_clipping_are_bounded() {
        let mut stamp = Stamp::new(Bitmap::solid([0, 0, 0, 255]), [-0.5, 0., 1., 0.5]);
        assert_eq!(stamp.bounds(), Some([0., 0., 0.5, 0.5]));
        stamp.rect[0] = f32::INFINITY;
        assert!(stamp.bounds().is_none());
        assert_eq!(Grade::default().factors(), [1., 0., 1., 0.]);
        assert!(ring(true).valid() && arrow().valid());
    }
}
