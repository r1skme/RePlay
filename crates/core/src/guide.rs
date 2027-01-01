//! Optional mouse track for tutorials. Coordinates are relative to the captured
//! picture. No key strokes, window names, screen offsets or wall-clock times.
use crate::files::Pending;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"RPmouse\x01";
const SAMPLE_BYTES: u64 = 9;
const MAX_SAMPLES: u64 = 12_000_000;
pub const LEFT: u8 = 2;
pub const RIGHT: u8 = 4;
const VISIBLE: u8 = 1;

/// Five bytes in a replay chunk. None means capture is off. A hidden
/// pointer uses zeroes, including while another window covers the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Point {
    x: u16,
    y: u16,
    state: u8,
}

impl Point {
    pub const HIDDEN: Self = Self { x: 0, y: 0, state: 0 };

    pub fn at(x: f32, y: f32, down: u8) -> Self {
        if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
            return Self::HIDDEN;
        }
        let unit = |v: f32| (v * u16::MAX as f32).round() as u16;
        Self { x: unit(x), y: unit(y), state: VISIBLE | (down & (LEFT | RIGHT)) }
    }

    pub fn same_state(self, other: Self) -> bool {
        self.state == other.state
    }

    pub fn position(self) -> Option<[f32; 2]> {
        (self.state & VISIBLE != 0).then_some([self.x as f32 / 65535., self.y as f32 / 65535.])
    }

    pub(crate) fn bytes(self) -> [u8; 5] {
        let [a, b] = self.x.to_le_bytes();
        let [c, d] = self.y.to_le_bytes();
        [a, b, c, d, self.state]
    }

    pub(crate) fn decode([a, b, c, d, state]: [u8; 5]) -> Option<Self> {
        if state == 0 {
            return Some(Self::HIDDEN);
        }
        if state & VISIBLE == 0 || state > 7 {
            return None;
        }
        Some(Self { x: u16::from_le_bytes([a, b]), y: u16::from_le_bytes([c, d]), state })
    }
}

/// Mouse motion and short clicks between video frames. Intermediates stay
/// in the local ring until the corresponding video packet is actually
/// saved. Relative times survive encoder latency and replay trimming.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trace {
    current: Point,
    before: [(u16, Point); 4],
    count: u8,
}

impl From<Point> for Trace {
    fn from(current: Point) -> Self {
        Self { current, ..Self::default() }
    }
}

impl Trace {
    pub const MAX: usize = 4;
    pub fn current(self) -> Point {
        self.current
    }
    /// Add the oldest sample first. The current point is always last.
    pub fn add(&mut self, age_ms: u16, p: Point) -> bool {
        let n = self.count as usize;
        if n >= Self::MAX || !(1..=1000).contains(&age_ms) || n > 0 && self.before[n - 1].0 <= age_ms {
            return false;
        }
        self.before[n] = (age_ms, p);
        self.count += 1;
        true
    }
    pub fn earlier(&self) -> &[(u16, Point)] {
        &self.before[..self.count as usize]
    }
    pub(crate) fn packed_size(n: u8) -> usize {
        5 + n as usize * 7
    }
    pub(crate) fn pack(&self, buffer: &mut Vec<u8>) {
        for &(age, point) in self.earlier() {
            buffer.extend_from_slice(&age.to_le_bytes());
            buffer.extend_from_slice(&point.bytes());
        }
        buffer.extend_from_slice(&self.current.bytes());
    }
    pub(crate) fn unpack(n: u8, bytes: &[u8]) -> Option<Self> {
        if n as usize > Self::MAX || bytes.len() != Self::packed_size(n) {
            return None;
        }
        let (early, current) = bytes.split_at(n as usize * 7);
        let mut trace = Self::from(Point::decode(current.try_into().ok()?)?);
        for item in early.chunks_exact(7) {
            if !trace.add(u16::from_le_bytes([item[0], item[1]]), Point::decode(item[2..].try_into().ok()?)?) {
                return None;
            }
        }
        Some(trace)
    }
}

pub fn sidecar(clip: &Path) -> PathBuf {
    let mut name = clip.as_os_str().to_owned();
    name.push(".replay-cursor");
    name.into()
}

/// Streaming output keeps long recordings bounded in memory. The movie is
/// always usable on its own, including if the extra file cannot be written.
#[derive(Default)]
pub struct Writer {
    stream: Option<(BufWriter<File>, Pending)>,
    last: Option<(u32, Point)>,
    failed: bool,
    count: u64,
}

impl Writer {
    /// Exactly the same on-disk format as a frame-only track. Ignore
    /// anything before the first frame or from the paused interval.
    pub fn push_trace(&mut self, clip: &Path, micros: i64, trace: Option<Trace>, resume: bool) {
        let Some(trace) = trace else { return };
        if resume {
            self.push(clip, micros - 1000, Some(Point::HIDDEN));
        } else {
            for &(age, point) in trace.earlier() {
                self.push(clip, micros - 1000 * age as i64, Some(point));
            }
        }
        self.push(clip, micros, Some(trace.current));
    }
    pub fn push(&mut self, clip: &Path, micros: i64, point: Option<Point>) {
        let Some(point) = point else { return };
        if self.failed || micros < 0 {
            return;
        }
        let ms = ((micros + 500) / 1000).min(u32::MAX as i64) as u32;
        if let Some((t, old)) = self.last
            && (ms <= t || old == point || (old.state == point.state && ms - t < 8))
        {
            return;
        }
        if let Err(e) = self.append(clip, ms, point) {
            self.failed = true;
            self.stream = None;
            crate::log!("Cursor track disabled for this clip: {e}");
        }
    }

    fn append(&mut self, clip: &Path, ms: u32, point: Point) -> io::Result<()> {
        if self.count >= MAX_SAMPLES {
            return Err(io::Error::other("cursor track limit"));
        }
        if self.stream.is_none() {
            // A different recording may be finishing under the same
            // suggested name. Reserve only a private staging file here.
            let file = Pending::stage(&sidecar(clip))?;
            let mut output = BufWriter::with_capacity(32768, File::create(file.path())?);
            output.write_all(MAGIC)?;
            self.stream = Some((output, file));
        }
        let (out, _) = self.stream.as_mut().unwrap();
        out.write_all(&ms.to_le_bytes())?;
        out.write_all(&point.bytes())?;
        self.last = Some((ms, point));
        self.count += 1;
        Ok(())
    }

    pub fn finish(self, movie_bytes: u64) -> io::Result<()> {
        self.finish_at(movie_bytes, None)
    }

    pub fn finish_for(self, clip: &Path, movie_bytes: u64) -> io::Result<()> {
        self.finish_at(movie_bytes, Some(clip))
    }

    fn finish_at(self, movie_bytes: u64, clip: Option<&Path>) -> io::Result<()> {
        if let Some((mut out, file)) = self.stream {
            out.write_all(&movie_bytes.to_le_bytes())?;
            out.flush()?;
            drop(out);
            match clip {
                Some(actual) => file.publish_as(&sidecar(actual))?,
                None => file.publish()?,
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Sample {
    ms: u32,
    p: Point,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Click {
    pub time: f64,
    pub at: [f32; 2],
    pub right: bool,
}

#[derive(Debug, Default)]
pub struct Track {
    samples: Vec<Sample>,
    clicks: Vec<Click>,
}

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

impl Track {
    pub fn read(clip: &Path) -> io::Result<Self> {
        let file = File::open(sidecar(clip))?;
        let bytes = file.metadata()?.len().checked_sub(16).ok_or_else(invalid)?;
        if bytes == 0 || bytes % SAMPLE_BYTES != 0 || bytes / SAMPLE_BYTES > MAX_SAMPLES {
            return Err(invalid());
        }
        let mut input = BufReader::new(file);
        let mut tag = [0u8; 8];
        input.read_exact(&mut tag)?;
        if &tag != MAGIC {
            return Err(invalid());
        }
        let mut track = Self::default();
        track.samples.try_reserve((bytes / SAMPLE_BYTES) as usize).map_err(|_| invalid())?;
        for _ in 0..bytes / SAMPLE_BYTES {
            let mut row = [0u8; 9];
            input.read_exact(&mut row)?;
            let ms = u32::from_le_bytes(row[..4].try_into().unwrap());
            let point = Point::decode(row[4..].try_into().unwrap()).ok_or_else(invalid)?;
            track.add(ms, point)?;
        }
        input.read_exact(&mut tag)?;
        if u64::from_le_bytes(tag) != clip.metadata()?.len() {
            return Err(invalid());
        }
        Ok(track)
    }

    fn add(&mut self, ms: u32, p: Point) -> io::Result<()> {
        if let Some(s) = self.samples.last() {
            if ms <= s.ms {
                return Err(invalid());
            }
            let pressed = p.state & !s.p.state & (LEFT | RIGHT);
            if pressed != 0
                && s.p != Point::HIDDEN
                && let Some(at) = p.position()
            {
                if self.clicks.len() >= 500_000 {
                    return Err(invalid());
                }
                self.clicks.push(Click { time: ms as f64 / 1000., at, right: pressed & RIGHT != 0 });
            }
        }
        self.samples.push(Sample { ms, p });
        Ok(())
    }

    pub fn clicks(&self) -> &[Click] {
        &self.clicks
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Never interpolate across a hidden interval. After a long idle, motion
    /// begins at most one sampling interval before the first changed point.
    pub fn raw(&self, seconds: f64) -> Option<[f32; 2]> {
        if seconds < 0. || !seconds.is_finite() {
            return None;
        }
        let t = seconds * 1000.;
        let n = self.samples.partition_point(|s| s.ms as f64 <= t + 0.0001);
        let a = self.samples.get(n.checked_sub(1)?)?;
        let p = a.p.position()?;
        let Some(b) = self.samples.get(n) else { return Some(p) };
        let Some(q) = b.p.position() else { return Some(p) };
        let distance = (b.ms - a.ms).min(35) as f32;
        Some(mix(p, q, (1. - ((b.ms as f64 - t) as f32 / distance)).clamp(0., 1.)))
    }

    /// A symmetrical temporal filter has no trailing delay. Ease back to the
    /// exact position of a click, even when the pointer changes direction.
    pub fn pointer(&self, t: f64, smoothing: f32) -> Option<[f32; 2]> {
        let raw = self.raw(t)?;
        if smoothing < 0.001 {
            return Some(raw);
        }
        let smooth = self.filtered(t, 0.105 * smoothing.clamp(0., 1.) as f64, raw);
        let n = self.clicks.partition_point(|c| c.time <= t);
        let closest = self.clicks[n.saturating_sub(1)..(n + 1).min(self.clicks.len())].iter().min_by(|a, b| (a.time - t).abs().total_cmp(&(b.time - t).abs()));
        Some(if let Some(c) = closest { mix(raw, smooth, ease((t - c.time).abs() as f32 / 0.085)) } else { smooth })
    }

    fn filtered(&self, t: f64, radius: f64, fallback: [f32; 2]) -> [f32; 2] {
        // Smoothing must not draw a sweep across a cut or across another
        // window. A hidden interval can be shorter than a filter tap.
        let time = t * 1000.;
        let mid = self.samples.partition_point(|s| s.ms as f64 <= time + 0.0001);
        if mid == 0 || self.samples[mid - 1].p == Point::HIDDEN {
            return fallback;
        }
        let visible = |s: &Sample| s.p == Point::HIDDEN;
        let lo = self.samples[..mid].iter().rev().take_while(|s| s.ms as f64 >= time - radius * 1000.).find(|s| visible(s)).map_or(-1., |s| s.ms as f64);
        let hi = self.samples[mid..].iter().take_while(|s| s.ms as f64 <= time + radius * 1000.).find(|s| visible(s)).map_or(f64::INFINITY, |s| s.ms as f64);
        let mut centre = [0., 0.];
        let mut weight = 0.;
        for k in -4i32..=4 {
            let sample = t + k as f64 * radius / 4.;
            if sample * 1000. <= lo || sample * 1000. >= hi {
                continue;
            }
            let Some(at) = self.raw(sample) else { continue };
            let w = (5 - k.abs()) as f32;
            weight += w;
            centre[0] += at[0] * w;
            centre[1] += at[1] * w;
        }
        if weight == 0. { fallback } else { [centre[0] / weight, centre[1] / weight] }
    }
}

fn mix(a: [f32; 2], b: [f32; 2], k: f32) -> [f32; 2] {
    [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k]
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * t * (t * (6. * t - 15.) + 10.)
}

/// A suggestion can be moved, changed or removed without touching the source.
/// Times refer to the original movie, so trims, splits and speed changes work.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Zoom {
    pub from: f64,
    pub to: f64,
    pub focus: [f32; 2],
    pub power: f32,
    pub follow: bool,
    /// Hold each click location and pan to the next without tracing detours.
    #[serde(default)]
    pub clicks_only: bool,
    /// Manual motion from focus to a second point within this interval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan_to: Option<[f32; 2]>,
    #[serde(default)]
    pub disabled: bool,
    /// Edited and manually placed zooms survive a fresh round of suggestions.
    #[serde(default)]
    pub automatic: bool,
    #[serde(default = "normal_ramp")]
    pub ramp: f32,
}

fn normal_ramp() -> f32 {
    0.36
}
impl Zoom {
    pub fn new(time: f64, focus: [f32; 2], duration: f64, power: f32) -> Self {
        Self {
            from: (time - 0.42).max(0.),
            to: (time + 1.65).min(duration),
            focus,
            power: power.clamp(1., 4.),
            follow: false,
            clicks_only: false,
            pan_to: None,
            disabled: false,
            automatic: false,
            ramp: normal_ramp(),
        }
    }

    pub fn contains(self, time: f64) -> bool {
        time >= self.from && time <= self.to
    }

    /// Smooth approach and return with zero velocity at the endpoints.
    fn strength(self, t: f64) -> f32 {
        let (rise, fall) = self.ramps();
        let k = ((t - self.from) / rise).min((self.to - t) / fall);
        ease(k as f32)
    }

    fn ramps(self) -> (f64, f64) {
        let span = (self.to - self.from).max(0.001);
        let rise = (self.ramp as f64).clamp(0.08, 1.2).min(span * 0.40);
        (rise, (rise * 11. / 9.).min(span * 0.45))
    }
    fn manual(self, t: f64) -> [f32; 2] {
        let Some(to) = self.pan_to else { return self.focus };
        let (rise, fall) = self.ramps();
        let start = self.from + rise * 0.65;
        let span = (self.to - fall * 0.65 - start).max(0.0001);
        mix(self.focus, to, ease(((t - start) / span) as f32))
    }
    fn click_focus(self, track: &Track, t: f64) -> [f32; 2] {
        let clicks = track.clicks();
        let index = clicks.partition_point(|c| c.time <= t);
        let left = index.checked_sub(1).and_then(|n| clicks.get(n)).filter(|c| self.contains(c.time));
        let right = clicks.get(index).filter(|c| self.contains(c.time));
        match (left, right) {
            (Some(a), Some(b)) => {
                let span = (b.time - a.time).min(self.ramp.clamp(0.20, 0.72) as f64 * 1.28).max(0.0001);
                mix(a.at, b.at, ease((1. - (b.time - t) / span) as f32))
            }
            (Some(a), None) => a.at,
            (None, Some(b)) => b.at,
            _ => self.focus,
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Style {
    pub show: bool,
    pub rings: bool,
    pub halo: bool,
    pub hide_idle: bool,
    pub auto_frame: bool,
    pub smooth: f32,
    pub scale: f32,
    pub power: f32,
    pub zooms: Vec<Zoom>,
}

impl Default for Style {
    fn default() -> Self {
        Self { show: true, rings: true, halo: false, hide_idle: false, auto_frame: false, smooth: 0.7, scale: 1., power: 1.7, zooms: Vec::new() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pulse {
    pub at: [f32; 2],
    pub age: f32,
    pub right: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Normalized x, y, width, height in the source.
    pub rect: [f32; 4],
    pub pointer: Option<[f32; 2]>,
    pub size: f32,
    pub opacity: f32,
    pub framing: Option<[f32; 2]>,
    pub pulse: Option<Pulse>,
}

pub const WHOLE: [f32; 4] = [0., 0., 1., 1.];

impl Default for View {
    fn default() -> Self {
        Self { rect: WHOLE, pointer: None, size: 1., opacity: 1., framing: None, pulse: None }
    }
}

impl View {
    /// Keep the hot spot inside a portrait crop while leaving room for
    /// small hand movements. Zoom and output framing are independent.
    pub fn crop(&self, inner: [f32; 4]) -> [f32; 4] {
        let mut crop = compose(self.rect, inner);
        if let Some(centre) = self.framing {
            for i in 0..2 {
                if inner[i + 2] >= 1. {
                    continue;
                }
                let width = crop[i + 2];
                let mut left = centre[i] - 0.5 * width;
                if let Some(p) = self.pointer {
                    left = left.clamp(p[i] - 0.9 * width, p[i] - 0.1 * width);
                }
                crop[i] = left.clamp(0., (1. - width).max(0.));
            }
        }
        crop
    }
}

/// Map a source point to a cropped frame. Points outside the crop can still
/// overlap its edge, so callers clip the overlay instead of clamping its tip.
pub fn transform(rect: [f32; 4], at: [f32; 2]) -> [f32; 2] {
    [(at[0] - rect[0]) / rect[2], (at[1] - rect[1]) / rect[3]]
}

/// An outer crop, such as portrait framing, followed by a relative crop.
pub fn compose(outer: [f32; 4], inner: [f32; 4]) -> [f32; 4] {
    [outer[0] + outer[2] * inner[0], outer[1] + outer[3] * inner[1], outer[2] * inner[2], outer[3] * inner[3]]
}

impl Style {
    /// Merge adjacent clicks into one camera motion. Avoid an endless closeup
    /// during repeated clicks and retain a little context at each end.
    pub fn suggest(&mut self, track: &Track, seconds: f64) {
        let proposals = self.proposals(track, 0., seconds);
        self.accept(0., seconds, proposals);
    }

    /// Only propose zooms in the selected source span. A suggested motion
    /// is clipped around any hand-placed intervals instead of replacing them.
    pub fn proposals(&self, track: &Track, from: f64, to: f64) -> Vec<Zoom> {
        if !from.is_finite() || !to.is_finite() || to <= from {
            return vec![];
        }
        let locked: Vec<_> = self.zooms.iter().filter(|z| !z.automatic || z.from < from || z.to > to).collect();
        let mut list = Vec::<Zoom>::new();
        let clicks = track.clicks();
        let begin = clicks.partition_point(|c| c.time < from);
        for click in clicks[begin..].iter().take_while(|c| c.time < to) {
            let next = locked.partition_point(|z| z.to <= click.time);
            if locked.get(next).is_some_and(|z| z.from <= click.time) {
                continue;
            }
            let low = next.checked_sub(1).map_or(from, |n| locked[n].to.max(from));
            let high = locked.get(next).map_or(to, |z| z.from.min(to));
            let mut z = Zoom::new(click.time, click.at, high, self.power);
            z.from = z.from.max(low);
            z.follow = true;
            z.automatic = true;
            if let Some(prev) = list.last_mut()
                && prev.from >= low
                && z.from < prev.to + 0.18
            {
                if z.to - prev.from <= 9. {
                    prev.to = z.to;
                    continue;
                }
                z.from = prev.to + 0.25;
            }
            if z.to - z.from < 0.30 || z.from > click.time || list.len() + locked.len() >= 8192 {
                continue;
            }
            list.push(z);
        }
        list
    }
    pub fn accept(&mut self, from: f64, to: f64, selected: impl IntoIterator<Item = Zoom>) {
        self.zooms.retain(|z| !z.automatic || z.from < from || z.to > to);
        self.zooms.extend(selected);
        self.zooms.sort_by(|a, b| a.from.total_cmp(&b.from));
    }

    pub fn selected(&self, t: f64) -> Option<usize> {
        self.zooms.partition_point(|z| z.from <= t).checked_sub(1).filter(|&i| self.zooms[i].contains(t))
    }

    pub fn insert(&mut self, mut zoom: Zoom) {
        if !zoom.from.is_finite() || !zoom.to.is_finite() || zoom.to <= zoom.from {
            return;
        }
        zoom.from = zoom.from.max(0.);
        self.zooms.retain(|s| s.to <= zoom.from || s.from >= zoom.to);
        let index = self.zooms.partition_point(|s| s.from < zoom.from);
        self.zooms.insert(index, zoom);
    }

    pub fn view(&self, track: &Track, time: f64) -> View {
        let pointer = if self.show { track.pointer(time, self.smooth) } else { None };
        let mut view = View { pointer, size: self.scale.clamp(0.5, 3.), ..View::default() };
        if self.hide_idle && pointer.is_some() {
            let end = track.samples.partition_point(|s| s.ms as f64 <= time * 1000. + 0.0001);
            if let Some(last) = end.checked_sub(1).and_then(|n| track.samples.get(n)) {
                let idle = (time - last.ms as f64 / 1000.) as f32;
                view.opacity = 1. - ease((idle - 1.35) / 0.32);
            }
        }
        if self.auto_frame {
            let index = track.samples.partition_point(|s| s.ms as f64 <= time * 1000. + 0.0001);
            let fallback = track.raw(time).or_else(|| index.checked_sub(2).and_then(|i| track.samples.get(i)).and_then(|s| s.p.position()));
            if let Some(anchor) = fallback {
                view.framing = Some(track.filtered(time + 0.065, 0.52, anchor));
            }
        }
        if self.rings
            && let Some(n) = track.clicks.partition_point(|c| c.time <= time).checked_sub(1)
        {
            let click = track.clicks[n];
            let age = ((time - click.time) / 0.52) as f32;
            if age < 1. {
                view.pulse = Some(Pulse { at: click.at, age, right: click.right });
            }
        }
        if let Some(n) = self.selected(time).filter(|&n| !self.zooms[n].disabled) {
            let z = self.zooms[n];
            let k = z.strength(time);
            let extent = 1. / (1. + (z.power.clamp(1., 4.) - 1.) * k);
            let mut focus = if z.clicks_only { z.click_focus(track, time) } else { z.manual(time) };
            if (!z.follow || z.clicks_only)
                && let Some(frame) = view.framing
            {
                view.framing = Some(mix(frame, focus, k));
            }
            if z.follow && !z.clicks_only {
                // Start moving before the click. A soft dead zone keeps
                // small movements over menus and buttons from shaking text.
                let t = (time + 0.065).max(z.from + z.ramps().0).min(z.to);
                let follow = track.filtered(t, 0.36, focus);
                for axis in 0..2 {
                    let d = follow[axis] - focus[axis];
                    let amount = ease((d.abs() / extent - 0.08) / 0.23);
                    focus[axis] += d * amount;
                    // Even when the pointer changes direction just before
                    // a click, keep the actual hot spot within the frame.
                    if let Some(p) = pointer {
                        let room = extent * 0.405;
                        focus[axis] = focus[axis].clamp(p[axis] - room, p[axis] + room);
                    }
                }
            }
            let offset = |p: f32| (p - extent * 0.5).clamp(0., 1. - extent);
            view.rect = [offset(focus[0]), offset(focus[1]), extent, extent];
        }
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_hidden_interval_stops_smoothing_and_pause_drops_intermediate_clicks() {
        let a = Point::at(0.05, 0.2, 0);
        let b = Point::at(0.95, 0.3, 0);
        let mut track = Track::default();
        track.add(0, a).unwrap();
        track.add(200, Point::HIDDEN).unwrap();
        track.add(204, b).unwrap();
        assert!(track.pointer(0.19, 1.).unwrap()[0] < 0.051);
        assert!(track.pointer(0.21, 1.).unwrap()[0] > 0.949);
        let path = std::env::temp_dir().join(format!("replay-resume-cursor-{}.mp4", std::process::id()));
        assert!(!sidecar(&path).exists());
        drop(std::fs::File::create_new(&path).unwrap());
        let mut writer = Writer::default();
        writer.push_trace(&path, 0, Some(a.into()), false);
        let mut trace = Trace::from(b);
        assert!(trace.add(27, Point::at(0.73, 0.44, LEFT)));
        assert!(!trace.add(40, a));
        writer.push_trace(&path, 100_000, Some(trace), true);
        writer.finish(0).unwrap();
        let loaded = Track::read(&path).unwrap();
        assert!(loaded.clicks().is_empty());
        assert!(loaded.pointer(0.101, 1.).unwrap()[0] > 0.949);
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(sidecar(&path)).unwrap();
    }
    #[test]
    fn proposals_respect_trims_manual_zooms_and_short_intervals() {
        let track = mouse();
        let mut style = Style::default();
        let mut manual = Zoom::new(1.5, [0.5, 0.5], 7., 2.);
        manual.from = 1.3;
        manual.to = 1.9;
        style.insert(manual);
        let edits = style.proposals(&track, 0.68, 5.9);
        assert_eq!(edits.len(), 2);
        assert_eq!(edits[0].to, 1.3);
        assert_eq!(edits[0].from, 0.68);
        assert_eq!(edits[1].to, 5.9);
        style.accept(0.68, 5.9, edits);
        assert_eq!(style.zooms[1], manual);
        assert!(style.zooms[0].strength(1.) > 0.99);
        let old = style.clone();
        style.accept(0.68, 5.9, style.proposals(&track, 0.68, 5.9));
        assert_eq!(old, style);
        style.zooms[0].disabled = true;
        assert_eq!(style.view(&track, 1.).rect, WHOLE);
        let legacy: Zoom = serde_json::from_str(r#"{"from":0.8,"to":1.5,"power":1.6,"focus":[0.4,0.7],"follow":false}"#).unwrap();
        assert!(!legacy.disabled && !legacy.automatic);
        assert_eq!(legacy.ramp, 0.36);
    }

    #[test]
    fn a_camera_can_wait_for_clicks_or_track_the_pointer_at_either_edge() {
        let mut track = Track::default();
        for (ms, x, b) in
            [(0, 0.03, 0), (1100, 0.03, LEFT), (1160, 0.12, 0), (1500, 0.88, 0), (1600, 0.2, 0), (1910, 0.2, 0), (1950, 0.98, RIGHT), (2100, 0.9, 0)]
        {
            track.add(ms, Point::at(x, 0.5, b)).unwrap();
        }
        let mut style = Style { power: 4., ..Default::default() };
        style.suggest(&track, 4.);
        assert_eq!(style.zooms.len(), 1);
        for n in 0..4000 {
            let v = style.view(&track, n as f64 / 1000.);
            let [x, y] = transform(v.rect, v.pointer.unwrap());
            assert!((0.0..=1.).contains(&x) && (0.0..=1.).contains(&y));
        }
        style.zooms[0].clicks_only = true;
        assert_eq!(style.view(&track, 1.4).rect[0], 0.);
        assert_eq!(style.view(&track, 1.95).rect[0], 0.75);
        let mut prev = 0.;
        for n in 0..500 {
            let x = style.view(&track, 1.45 + n as f64 / 1000.).rect[0];
            assert!(x >= prev && x - prev < 0.01);
            prev = x;
        }
        let mut z = Zoom::new(1., [0.05, 0.3], 3., 2.);
        z.pan_to = Some([0.95, 0.7]);
        assert_eq!(z.manual(z.from), z.focus);
        assert!((z.manual((z.to + z.from) / 2.)[0] - 0.5).abs() < 0.06);
        assert!((z.manual(z.to)[0] - 0.95).abs() < 0.0001);
    }

    fn mouse() -> Track {
        let mut m = Track::default();
        for (ms, x, b) in [
            (0, 0.1, 0),
            (900, 0.1, 0),
            (960, 0.25, 0),
            (1000, 0.3, LEFT),
            (1080, 0.31, LEFT),
            (1300, 0.35, 0),
            (1500, 0.33, RIGHT),
            (1600, 0.3, 0),
            (2850, 0.9, 0),
            (5250, 0.9, LEFT),
            (5300, 0.92, 0),
        ] {
            m.add(ms, Point::at(x, 0.95, b)).unwrap();
        }
        m
    }

    #[test]
    fn long_idle_is_still_and_clicks_are_anchored() {
        let m = mouse();
        assert_eq!(m.clicks.len(), 3);
        assert_eq!(m.raw(0.5), m.raw(0.0));
        assert_eq!(m.pointer(1., 1.), m.raw(1.));
        assert_eq!(m.raw(2.6), m.raw(1.6));
        let mut s = Style::default();
        s.suggest(&m, 7.);
        assert_eq!(s.zooms.len(), 2);
        assert_eq!(s.view(&m, 0.).rect, WHOLE);
        assert!(s.view(&m, 1.).rect[2] < 0.6);
        assert!(s.view(&m, 1.5).pulse.unwrap().right);
        assert!(s.view(&m, 2.1).pulse.is_none());
        assert_eq!(s.view(&m, 4.).rect, WHOLE);
        for frame in 0..=420 {
            let v = s.view(&m, frame as f64 / 60.);
            let [x, y, w, h] = v.rect;
            assert!(x >= 0. && y >= 0. && x + w <= 1.00001 && y + h <= 1.00001);
        }
        s.zooms.remove(0);
        assert_eq!(s.view(&m, 1.).rect, WHOLE);
    }

    #[test]
    fn framing_keeps_the_pointer_inside_portrait_crops_and_fades_when_idle() {
        let m = mouse();
        let style = Style { hide_idle: true, auto_frame: true, ..Default::default() };
        let inner = [0.35, 0., 0.30, 1.];
        for n in 0..400 {
            let v = style.view(&m, n as f64 / 100.);
            let crop = v.crop(inner);
            assert!((0.0..=0.7).contains(&crop[0]));
            let [x, y] = transform(crop, v.pointer.unwrap());
            assert!((0.0..=1.).contains(&x) && (0.0..=1.).contains(&y));
        }
        assert_eq!(style.view(&m, 4.7).opacity, 0.);
        assert_eq!(style.view(&m, 5.25).opacity, 1.);
        assert_eq!(style.view(&m, 3.).crop(WHOLE), WHOLE);
    }

    #[test]
    fn no_movement_outside_the_window() {
        let mut m = Track::default();
        m.add(0, Point::at(0.2, 0.3, 0)).unwrap();
        m.add(100, Point::HIDDEN).unwrap();
        m.add(200, Point::at(0.4, 0.5, LEFT)).unwrap();
        assert!(m.pointer(0.12, 1.).is_none());
        assert!(m.clicks().is_empty());
        assert_eq!(Point::at(-0.01, 0.4, 0), Point::HIDDEN);
        assert_eq!(Point::at(0., f32::NAN, 0), Point::HIDDEN);
        assert!(m.add(100, Point::HIDDEN).is_err());
    }

    #[test]
    fn an_automatic_suffix_follows_the_clip_not_the_first_suggestion() {
        let path = std::env::temp_dir().join(format!("replay-suffix-{}-{}.mp4", std::process::id(), crate::files::unix_ms()));
        let actual = path.with_extension("2.mp4");
        File::create_new(&actual).unwrap().write_all(b"movie").unwrap();
        File::create_new(sidecar(&path)).unwrap().write_all(b"old").unwrap();
        let mut writer = Writer::default();
        for s in &mouse().samples {
            writer.push(&path, s.ms as i64 * 1000, Some(s.p));
        }
        writer.finish_for(&actual, 5).unwrap();
        assert_eq!(Track::read(&actual).unwrap().clicks, mouse().clicks);
        assert_eq!(std::fs::read(sidecar(&path)).unwrap(), b"old");
        for p in [sidecar(&path), sidecar(&actual), actual] {
            std::fs::remove_file(p).unwrap();
        }
    }

    #[test]
    fn local_track_survives_roundtrip_and_rejects_a_replaced_movie() {
        let path = std::env::temp_dir().join(format!("replay-pointer-{}-{}.mp4", std::process::id(), crate::files::unix_ms()));
        File::create_new(&path).unwrap().write_all(b"movie").unwrap();
        let mut w = Writer::default();
        w.push(&path, 0, None);
        w.finish(5).unwrap();
        assert!(!sidecar(&path).exists());
        let mut w = Writer::default();
        let m = mouse();
        for s in &m.samples {
            w.push(&path, s.ms as i64 * 1000, Some(s.p));
        }
        w.finish(5).unwrap();
        assert_eq!(Track::read(&path).unwrap().clicks, m.clicks);
        std::fs::write(&path, b"other movie").unwrap();
        assert!(Track::read(&path).is_err());
        std::fs::remove_file(sidecar(&path)).unwrap();
        std::fs::remove_file(path).unwrap();
    }
}
