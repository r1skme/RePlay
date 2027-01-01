//! A bounded picture-in-picture decoder. It follows output timestamps, not
//! frame numbers: slow playback, discontinuities and VFR sources use the
//! same picture in the preview, a still, the CPU/GPU renderers and GIFs.
mod animation;
use crate::effects::{Bitmap, Scene};
use crate::{Error, Preview, Result, Shown};
use replay_core::tr;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const MAX_ACTIVE: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, Default)]
pub enum Frame {
    #[default]
    Original,
    Rounded,
    Circle,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Video {
    pub path: PathBuf,
    pub start: f64,
    pub speed: f64,
    pub duration: f64,
    pub size: (u32, u32),
    pub frame: Frame,
    pub mirror: bool,
    #[serde(default)]
    pub repeat: bool,
}

pub fn limit() -> &'static str {
    tr("В одном кадре можно показать до двух дополнительных видео.", "Up to two video overlays can appear at once.")
}

fn problem(path: &Path) -> Error {
    Error::new(format!("{} · {}", tr("Не удалось прочитать видеослой", "Could not read video overlay"), path.file_name().unwrap_or_default().to_string_lossy()))
}

pub fn supported(path: &Path) -> bool {
    matches!(path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase().as_str(), "mp4" | "mkv" | "mov" | "webm" | "m4v" | "avi" | "gif")
}

pub fn animated(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gif"))
}

impl Video {
    pub fn open(path: PathBuf) -> Result<Self> {
        if !supported(&path) || !path.is_file() {
            return Err(problem(&path));
        }
        if animated(&path) {
            return animation::open(path);
        }
        let mut preview = Preview::open_threads(&path, None, (128, 128), 1).map_err(|_| problem(&path))?;
        let info = preview.info();
        let duration = info.seconds;
        let size = (info.width, info.height);
        let result = Self { path, start: 0., speed: 1., duration, size, frame: Frame::Original, mirror: false, repeat: false };
        if !result.valid(duration) || preview.next()?.is_none() {
            return Err(problem(&result.path));
        }
        Ok(result)
    }
    pub fn valid(&self, span: f64) -> bool {
        supported(&self.path)
            && self.size.0 >= 2
            && self.size.1 >= 2
            && self.size.0 <= 16384
            && self.size.1 <= 16384
            && (0.001..=7. * 86400.).contains(&self.duration)
            && (self.speed == 0. || (0.001..=1000.).contains(&self.speed))
            && (0.0..self.duration).contains(&self.start)
            && span > 0.
            && (self.repeat || self.start + span * self.speed <= self.duration + 0.0001)
    }
    pub fn aspect(&self) -> f32 {
        if self.frame == Frame::Circle { 1. } else { self.size.0 as f32 / self.size.1.max(1) as f32 }
    }
    pub fn seconds(&self) -> f64 {
        if self.speed == 0. { 7. * 86400. } else { (self.duration - self.start) / self.speed }
    }
    pub fn source_time(&self, time: f64) -> f64 {
        let t = self.start + time * self.speed;
        if self.repeat { t.rem_euclid(self.duration) } else { t.clamp(0., (self.duration - 0.00001).max(0.)) }
    }
}

/// Sweep end points before starts at a join. A cut may replace every
/// playing source without increasing the number of simultaneous decoders.
pub fn fits(spans: impl Iterator<Item = (f64, f64)>) -> bool {
    let mut events: Vec<_> = spans.flat_map(|(from, to)| [(from, 1i32), (to, -1)]).collect();
    events.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut count = 0;
    events.into_iter().all(|(_, delta)| {
        count += delta;
        count <= MAX_ACTIVE as i32
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub layer: usize,
    pub stamp: usize,
    pub video: Video,
    pub time: f64,
    /// Stable maximum over the whole keyframed animation. Do not restart
    /// swscale for every tween when a video slowly grows towards the camera.
    pub bounds: (u32, u32),
}

impl Request {
    pub fn same_clip(&self, other: &Self) -> bool {
        self.layer == other.layer && self.video == other.video && self.bounds == other.bounds
    }
    fn size(&self) -> (u32, u32) {
        let (w, h) = self.video.size;
        let mut bounds = self.bounds;
        if self.video.frame == Frame::Circle {
            let target = bounds.0.max(bounds.1) as f64;
            let s = target / w.min(h).max(1) as f64;
            bounds = ((s * w as f64).ceil() as u32, (s * h as f64).ceil() as u32);
        }
        crate::fit_into((w, h), (bounds.0.clamp(2, 1920), bounds.1.clamp(2, 1920)))
    }
}

enum Decoder {
    Movie(Box<Preview>),
    Animation(Box<animation::Animation>),
}
impl Decoder {
    fn open(asset: &Video, size: (u32, u32)) -> Result<Self> {
        if animated(&asset.path) {
            let decoder = animation::Animation::new(&asset.path)?;
            if decoder.size() != asset.size {
                return Err(problem(&asset.path));
            }
            Ok(Self::Animation(Box::new(decoder)))
        } else {
            let decoder = Preview::open_threads(&asset.path, None, size, 2).map_err(|_| problem(&asset.path))?;
            if decoder.info().seconds + 0.0001 < asset.duration || decoder.info().width != asset.size.0 || decoder.info().height != asset.size.1 {
                return Err(problem(&asset.path));
            }
            Ok(Self::Movie(Box::new(decoder)))
        }
    }
    fn prepare_at(&mut self, t: f64, alive: &mut dyn FnMut() -> bool) -> Result<Option<f64>> {
        match self {
            Self::Movie(m) => m.prepare_at(t, alive),
            Self::Animation(a) => a.prepare(t, alive),
        }
    }
    fn picture(&mut self, size: (u32, u32)) -> Result<Option<Shown>> {
        match self {
            Self::Movie(m) => {
                m.resize(size)?;
                m.show()
            }
            Self::Animation(a) => Ok(Some(a.show(size))),
        }
    }
}

struct Active {
    layer: usize,
    path: PathBuf,
    decoder: Decoder,
    cached: Option<(f64, Frame, bool, (u32, u32), Arc<Bitmap>)>,
}

#[derive(Default)]
pub struct Frames {
    slots: Vec<Active>,
}

impl Frames {
    pub fn decode(&mut self, requests: &[Request], alive: &mut dyn FnMut() -> bool) -> Result<Option<Vec<Arc<Bitmap>>>> {
        if requests.len() > MAX_ACTIVE {
            return Err(Error::new(limit()));
        }
        self.slots.retain(|slot| requests.iter().any(|req| slot.layer == req.layer && slot.path == req.video.path));
        let mut frames = Vec::with_capacity(requests.len());
        for req in requests {
            if !alive() {
                return Ok(None);
            }
            let asset = &req.video;
            let size = req.size();
            if !self.slots.iter().any(|slot| slot.layer == req.layer) {
                let decoder = Decoder::open(asset, size)?;
                self.slots.push(Active { layer: req.layer, path: asset.path.clone(), decoder, cached: None });
            }
            let slot = self.slots.iter_mut().find(|slot| slot.layer == req.layer).unwrap();
            let Some(time) = slot.decoder.prepare_at(req.time, alive)? else {
                if !alive() {
                    return Ok(None);
                }
                return Err(problem(&asset.path));
            };
            if let Some((t, f, m, s, bitmap)) = &slot.cached
                && (*t, *f, *m, *s) == (time, asset.frame, asset.mirror, size)
            {
                frames.push(bitmap.clone());
                continue;
            }
            let shown = slot.decoder.picture(size)?.ok_or_else(|| problem(&asset.path))?;
            let bitmap = Arc::new(mask(shown, asset.frame, asset.mirror));
            slot.cached = Some((time, asset.frame, asset.mirror, size, bitmap.clone()));
            frames.push(bitmap);
        }
        Ok(Some(frames))
    }

    pub(crate) fn apply(&mut self, scene: &mut Scene) -> Result<()> {
        if scene.inserts.is_empty() {
            self.slots.clear();
            return Ok(());
        }
        let frames = self.decode(&scene.inserts, &mut || true)?.ok_or_else(|| Error::new("interrupted"))?;
        for (req, image) in scene.inserts.iter().zip(frames) {
            scene.stamps[req.stamp].bitmap = image;
        }
        Ok(())
    }
}

/// Crop once per row. Only the two pixels on the edge of the circle
/// need partial alpha. All four BGRA channels use premultiplied alpha.
fn mask(shown: Shown, frame: Frame, mirror: bool) -> Bitmap {
    let Shown { width, height, mut pixels, .. } = shown;
    let (mut w, mut h) = (width as usize, height as usize);
    if frame == Frame::Circle {
        let side = w.min(h);
        let (left, top) = ((w - side) / 2, (h - side) / 2);
        for y in 0..side {
            let from = ((y + top) * w + left) * 4;
            pixels.copy_within(from..from + side * 4, y * side * 4);
        }
        pixels.truncate(side * side * 4);
        (w, h) = (side, side);
    }
    let radius = match frame {
        Frame::Circle => w as f32 * 0.5,
        Frame::Rounded => w.min(h) as f32 * 0.095,
        Frame::Original => 0.,
    };
    if mirror || radius > 0. {
        for (y, row) in pixels.chunks_exact_mut(w * 4).enumerate() {
            if mirror {
                let (pixels, _) = row.as_chunks_mut::<4>();
                pixels.reverse();
            }
            let dy = radius - y.min(h - 1 - y) as f32 - 0.5;
            if dy <= 0. {
                continue;
            }
            let cut = radius - (radius * radius - dy * dy).max(0.).sqrt();
            let n = cut.floor() as usize;
            row[..n * 4].fill(0);
            row[(w - n) * 4..].fill(0);
            let alpha = 1. - cut.fract();
            for x in [n, w - 1 - n] {
                for ch in &mut row[x * 4..x * 4 + 4] {
                    *ch = (*ch as f32 * alpha).round() as u8;
                }
            }
        }
    }
    Bitmap { width: w as u32, height: h as u32, pixels }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn touching_intervals_need_no_extra_decoder() {
        assert!(fits([(0., 2.), (0., 1.), (1., 2.), (2., 3.)].into_iter()));
        assert!(!fits([(0., 2.), (0., 1.1), (1., 2.)].into_iter()));
    }
    #[test]
    fn circular_crop_is_centred_mirrored_and_premultiplied() {
        let shown = || Shown { time: 0., width: 80, height: 48, pixels: (0..80 * 48).flat_map(|n| [(n % 80) as u8, 255, 190, 255]).collect() };
        let p = mask(shown(), Frame::Circle, true);
        assert_eq!((p.width, p.height), (48, 48));
        assert_eq!(&p.pixels[..4], &[0; 4]);
        assert_eq!(&p.pixels[24 * 48 * 4 + 4..24 * 48 * 4 + 8], &[62, 255, 190, 255]);
        assert!(p.pixels.chunks_exact(4).any(|c| c[3] > 0 && c[3] < 255));
        assert!(p.pixels.chunks_exact(4).all(|c| c[1] == c[3] && c[0] <= c[3] && c[2] <= c[3]));
        let p = mask(shown(), Frame::Original, true);
        assert_eq!(p.pixels[0], 79);
        assert_eq!(p.pixels[79 * 4], 0);
    }
}
