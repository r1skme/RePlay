//! Makes new files out of clips: cuts without any loss, and montages that are encoded again.

#[path = "soundtrack.rs"]
mod soundtrack;
use soundtrack::{AudioBus, AudioPlan, Segment};

#[path = "splice.rs"]
mod splice;

#[path = "remix.rs"]
mod remix;
use crate::encode::RATE;
use crate::sys::*;
use crate::*;
pub use remix::can_copy;
use remix::{audio_only, remix};
use replay_core::config::{CodecWish, Container, Quality, SoundCodec};
use replay_core::files::Pending;
use replay_core::ring::{Format, Packet};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

/// Called with the part that is done, from 0 to 1. False stops the work.
pub type Progress<'a> = &'a mut dyn FnMut(f64) -> bool;

fn stopped() -> Error {
    Error { code: END, text: replay_core::tr("Отменено", "Cancelled").into() }
}

/// Copies one sound track of a clip into a file of its own. `track` counts only the sound.
pub fn extract_sound(clip: &Path, track: usize, title: &str) -> Result<PathBuf> {
    let mut r = Reader::open(clip)?;
    let stream = *r.sound.get(track).ok_or(Error::new("no such sound track"))?;
    r.select(&[stream]);
    let aac = unsafe { (*r.stream(stream).codecpar).codec_id } == AV_CODEC_ID_AAC;
    let name = format!("{} - {title}", clip.file_stem().unwrap_or_default().to_string_lossy());
    let to = replay_core::files::free(clip.parent().unwrap_or(Path::new("")), &name, if aac { "m4a" } else { "mka" });
    let output = Pending::new(&to)?;
    let mut m = Muxer::begin(output.path(), if aac { "ipod" } else { "matroska" }, 0)?;
    m.copy_stream(&r, stream)?;
    m.start(if aac { &[("movflags", "+faststart")] } else { &[] })?;
    while let Some(p) = r.read()? {
        m.copy(&p, 0, 0.0)?;
    }
    m.finish()?;
    output.publish()?;
    Ok(to)
}

/// A piece of a clip, in seconds.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Part {
    pub path: PathBuf,
    pub from: f64,
    pub to: f64,
    /// 1 as recorded, 0.5 for slow motion.
    pub speed: f64,
}

impl Part {
    /// How long it plays.
    pub fn seconds(&self) -> f64 {
        ((self.to - self.from) / self.speed).max(0.0)
    }
}

/// Cuts and joins without encoding: takes seconds and loses nothing. Works for parts of clips that were recorded with
/// the same settings. The first part begins exactly where it should, later ones at the keyframe before.
pub fn cut(parts: &[Part], to: &Path, container: Container, progress: Progress) -> Result<()> {
    cut_tracks(parts, to, container, None, progress)
}

/// Restrict stream copy to explicitly requested audio indices. An empty
/// list creates a video without audio. None retains the original layout.
pub fn cut_tracks(parts: &[Part], to: &Path, container: Container, audio: Option<&[usize]>, progress: Progress) -> Result<()> {
    let first = parts.first().ok_or(Error::new("nothing to save"))?;
    if parts.iter().any(|p| p.speed != 1.0) {
        return Err(Error::new("speed needs encoding"));
    }
    if parts.iter().any(|p| p.path == to) {
        return Err(Error::new("source and destination are the same"));
    }
    let r = Reader::open(&first.path)?;
    for p in &parts[1..] {
        if p.path != first.path && !same_streams(&r, &Reader::open(&p.path)?) {
            return Err(Error::new(replay_core::tr(
                "Клипы записаны с разными настройками, их нужно кодировать заново",
                "These clips were recorded with different settings and have to be encoded again",
            )));
        }
    }
    let name = match container {
        Container::Mp4 => "mp4",
        Container::Mkv => "matroska",
        Container::Mov => "mov",
    };
    let output = Pending::new(to)?;
    let work = || -> Result<()> {
        let mut m = Muxer::begin(output.path(), name, 0)?;
        let video = r.video.ok_or_else(|| Error::new("missing video"))?;
        let mut streams = vec![video];
        if let Some(audio) = audio {
            for i in audio {
                let source = *r.sound.get(*i).ok_or_else(|| Error::new("missing sound track"))?;
                if !streams.contains(&source) {
                    streams.push(source);
                }
            }
        } else {
            streams.extend_from_slice(&r.sound);
        }
        for s in &streams {
            m.copy_stream(&r, *s)?;
        }
        let title = r.info().title.clone();
        m.about("title", &title);
        m.about("comment", "RePlay");
        m.start(if container == Container::Mkv { &[] } else { &[("movflags", "+faststart+use_metadata_tags")] })?;
        drop(r);
        let total: f64 = parts.iter().map(Part::seconds).sum();
        let mut offset = 0.0;
        for (n, part) in parts.iter().enumerate() {
            let mut r = Reader::open(&part.path)?;
            r.select(&streams);
            r.seek(part.from)?;
            // Players skip what lies before 0, so the keyframe before the cut can stay in the file.
            let exact = n == 0 && container != Container::Mkv;
            let mut begin = if exact { Some(part.from) } else { None };
            let (mut open, mut end) = (streams.len(), 0f64);
            let mut over = vec![false; streams.len()];
            let chapters = r.info().chapters.clone();
            while open > 0
                && let Some(p) = r.read()?
            {
                let Some(place) = streams.iter().position(|s| *s == p.stream) else { continue };
                let video = place == 0;
                if p.time >= part.to - 0.0005 {
                    // B-frames after this one may still belong to the part.
                    if !over[place] && (!video || p.time >= part.to + 0.1) {
                        over[place] = true;
                        open -= 1;
                    }
                    continue;
                }
                if begin.is_none() && video && p.key {
                    begin = Some(p.time);
                }
                let Some(begin) = begin else { continue };
                if !video && p.time < begin - 0.002 {
                    continue;
                }
                end = end.max(p.time - begin);
                m.copy(&p, place, offset - begin)?;
                if video && !progress(((offset + p.time - begin) / total).clamp(0.0, 1.0)) {
                    return Err(stopped());
                }
            }
            let begin = begin.unwrap_or(part.from);
            for (t, name) in chapters {
                if t >= begin && t < part.to {
                    m.chapter(((t - begin + offset) * 1e6) as i64, &name);
                }
            }
            offset += (part.to - begin).max(end);
        }
        m.finish()
    };
    work()?;
    output.publish()?;
    Ok(())
}

fn same_streams(a: &Reader, b: &Reader) -> bool {
    let list = |r: &Reader| r.video.iter().chain(r.sound.iter()).copied().collect::<Vec<_>>();
    let (x, y) = (list(a), list(b));
    x == y
        && x.iter().zip(&y).all(|(m, n)| unsafe {
            let (p, q) = (&*a.stream(*m).codecpar, &*b.stream(*n).codecpar);
            let extra = |p: &AVCodecParameters| if p.extradata_size > 0 { std::slice::from_raw_parts(p.extradata, p.extradata_size as usize) } else { &[] };
            let (at, bt) = (a.stream(*m).time_base, b.stream(*n).time_base);
            at.num == bt.num
                && at.den == bt.den
                && p.codec_id == q.codec_id
                && p.width == q.width
                && p.height == q.height
                && p.sample_rate == q.sample_rate
                && extra(p) == extra(q)
        })
}

/// The sound of a clip from any moment on: its tracks mixed with their volumes, 48 kHz stereo.
pub struct SoundSource {
    reader: Reader,
    tracks: Vec<Mixed>,
    /// Samples since the start of the clip that were handed out.
    at: i64,
    ended: bool,
}

struct Mixed {
    decoder: SoundDecoder,
    /// Which track of the clip it is.
    number: usize,
    gain: f32,
    /// The sample number of the first one in the queue.
    first: i64,
    queue: VecDeque<f32>,
}

impl SoundSource {
    /// `gains` has one number for every sound track, 0 leaves it out.
    pub fn open(path: &Path, gains: &[f32]) -> Result<Self> {
        let mut reader = Reader::open(path)?;
        let mut tracks = Vec::new();
        for (n, stream) in reader.sound.clone().into_iter().enumerate() {
            let gain = gains.get(n).copied().unwrap_or(if n == 0 && gains.is_empty() { 1.0 } else { 0.0 });
            if gain > 0.0 {
                tracks.push(Mixed { decoder: SoundDecoder::open(&reader, stream)?, number: n, gain, first: 0, queue: VecDeque::new() });
            }
        }
        reader.select(&tracks.iter().map(|t| t.decoder.stream).collect::<Vec<_>>());
        let ended = tracks.is_empty();
        Ok(SoundSource { reader, tracks, at: 0, ended })
    }

    /// Changes volumes while it plays. A track that was left out at the start stays out.
    pub fn set_gains(&mut self, gains: &[f32]) {
        for t in &mut self.tracks {
            t.gain = gains.get(t.number).copied().unwrap_or(if t.number == 0 && gains.is_empty() { 1.0 } else { 0.0 });
        }
    }

    pub fn seek(&mut self, seconds: f64) -> Result<()> {
        self.at = (seconds * RATE as f64).round() as i64;
        self.ended = self.tracks.is_empty();
        for t in &mut self.tracks {
            t.decoder.flush();
            t.queue.clear();
            t.first = self.at;
        }
        if !self.ended {
            // A moment earlier, so the decoder has warmed up.
            self.reader.seek((seconds - 0.1).max(0.0))?;
        }
        Ok(())
    }

    /// Adds `count` samples to `out`. After the end there is silence.
    pub fn next(&mut self, count: usize, out: &mut Vec<f32>) -> Result<()> {
        self.split(count, out, &mut [], &[])
    }

    /// Decode each source once. Independently scaled stems and the mix
    /// share timestamps and receive exactly the same number of samples.
    fn split(&mut self, count: usize, out: &mut Vec<f32>, stems: &mut [Vec<f32>], routes: &[Option<(usize, f32)>]) -> Result<()> {
        for channel in stems.iter_mut() {
            channel.clear();
            channel.resize(count * 2, 0.);
        }
        let until = self.at + count as i64;
        while !self.ended && self.tracks.iter().any(|t| t.first + (t.queue.len() as i64) / 2 < until) {
            let Some(p) = self.reader.read()? else {
                self.ended = true;
                break;
            };
            let at = self.at;
            // A track that stopped for a while must not hold up the others.
            let far = (p.time * RATE as f64) as i64 > until + 2 * RATE as i64;
            if let Some(t) = self.tracks.iter_mut().find(|t| t.decoder.stream == p.stream) {
                let (first, queue) = (&mut t.first, &mut t.queue);
                t.decoder.decode(&p, |time, samples| {
                    let place = (time * RATE as f64).round() as i64;
                    let end = *first + queue.len() as i64 / 2;
                    // Rounded times are no reason for a click.
                    let gap = place - end;
                    let mut samples = samples;
                    if gap > 96 {
                        // Sparse streams and corrupt time stamps must never reserve hours of silence.
                        if gap > 2 * RATE as i64 {
                            if queue.is_empty() {
                                *first = place;
                            } else {
                                return;
                            }
                        } else {
                            queue.resize(queue.len() + gap as usize * 2, 0.0);
                        }
                    } else if gap < -96 || (queue.is_empty() && place < at) {
                        samples = &samples[samples.len().min((-gap * 2) as usize)..];
                    }
                    queue.extend(samples);
                })?;
            }
            if far {
                break;
            }
        }
        let from = out.len();
        out.resize(from + count * 2, 0.0);
        for t in &mut self.tracks {
            let skip = ((self.at - t.first).max(0) as usize * 2).min(t.queue.len());
            t.queue.drain(..skip);
            t.first = t.first.max(self.at);
            let late = (t.first - self.at) as usize * 2;
            let n = t.queue.len().min((count * 2).saturating_sub(late));
            let base = late.min(count * 2);
            if let Some((index, level)) = routes.get(t.number).copied().flatten() {
                let stem = &mut stems[index][base..];
                for ((o, track), s) in out[from + base..].iter_mut().zip(stem).zip(t.queue.drain(..n)) {
                    *o += s * t.gain;
                    *track += s * level;
                }
            } else {
                for (o, s) in out[from + base..].iter_mut().zip(t.queue.drain(..n)) {
                    *o += s * t.gain;
                }
            }
            t.first += n as i64 / 2;
        }
        self.at = until;
        Ok(())
    }
}

/// How a picture of another shape gets into the video.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// All of it, with black bars.
    Bars,
    /// Filled up, with the edges cut off. 0.5 keeps the middle.
    Fill(f64),
    /// All of it, in front of a blurred copy that fills the rest.
    Blur,
}

#[derive(Clone, Debug)]
pub struct Render {
    pub parts: Vec<Part>,
    pub to: PathBuf,
    pub container: Container,
    pub size: (u32, u32),
    pub fps: (u32, u32),
    pub shape: Shape,
    pub codec: CodecWish,
    pub quality: Quality,
    /// The file must not get larger than this. 0 for no limit.
    pub most_bytes: u64,
    /// For every sound track of the clips. Empty for the first one only.
    pub gains: Vec<f32>,
    pub kbps: u32,
    pub fade: f64,
    pub vendor: u32,
    pub effects: effects::Effects,
}

impl Render {
    pub fn volumes(&self, path: &Path) -> &[f32] {
        self.effects.mixes.get(path).map_or(&self.gains, |g| g)
    }

    pub fn seconds(&self) -> f64 {
        self.parts.iter().map(Part::seconds).sum()
    }
}

/// Decodes, cuts, scales and encodes again. Tries again with fewer bits when a limited file got too large.
pub fn render(r: &Render, progress: Progress) -> Result<u64> {
    render_accelerated(r, progress, || None)
}

/// A video processor on the same adapter as the decoder and encoder.
///
/// # Safety
/// The device must be a non-null ID3D11Device valid for this object's lifetime.
pub unsafe trait VideoProcessor {
    fn device(&self) -> *mut std::ffi::c_void;
    fn vendor(&self) -> u32;
    fn draw(&mut self, source: &Frame, target: &mut Frame, shape: Shape, scene: &effects::Scene) -> Result<()>;
}

const PROCESSOR_FAILURE: i32 = -1456765087;

fn device_error(mut e: Error) -> Error {
    e.code = PROCESSOR_FAILURE;
    e
}

/// Lazily created so volume-only edits never spin up a GPU. Unsupported
/// formats and driver failures retry once in memory. Cancelling never retries.
pub fn render_accelerated(r: &Render, progress: Progress, create: impl FnOnce() -> Option<Box<dyn VideoProcessor>>) -> Result<u64> {
    let seconds = r.seconds();
    if r.size.0 < 2
        || r.size.1 < 2
        || r.size.0 % 2 != 0
        || r.size.1 % 2 != 0
        || r.fps.1 == 0
        || r.fps.0 == 0
        || r.parts.iter().any(|p| !p.speed.is_finite() || p.speed <= 0.0 || p.from < 0.0 || p.to <= p.from || !p.from.is_finite() || !p.to.is_finite())
    {
        return Err(Error::new("invalid export settings"));
    }
    if !seconds.is_finite() || seconds <= 0.0 {
        return Err(Error::new("nothing to save"));
    }
    if r.parts.iter().any(|p| p.path == r.to) {
        return Err(Error::new("source and destination are the same"));
    }
    let output = Pending::new(&r.to)?;
    let staged = Render { to: output.path().to_owned(), ..r.clone() };
    let r = &staged;
    let plan = AudioPlan::new(r)?;
    if audio_only(r)? {
        let size = remix(r, &plan, progress)?;
        output.publish()?;
        return Ok(size);
    }
    let mut bits = if r.most_bytes > 0 {
        let total = r.most_bytes as f64 * 8.0 * 0.96 / seconds;
        (total - plan.count() as f64 * r.kbps as f64 * 1000.0 - 6000.0) as i64
    } else {
        0
    };
    if r.most_bytes > 0 && bits < 80_000 {
        return Err(Error::new(replay_core::tr("Клип слишком длинный для такого размера файла", "The clip is too long for a file of this size")));
    }
    let mut processor = create();
    if let Some(gpu) = processor.as_deref_mut() {
        match splice::prepare(r, gpu, progress) {
            Ok(Some(prefix)) => {
                let size = remix::with_prefix(r, &plan, &mut |fraction|progress(0.15+0.85*fraction), Some(&prefix))?;
                replay_core::log!("Encoded {} leading frames, copied the rest",prefix.iter().map(|h| h.samples.len()).sum::<usize>());
                output.publish()?;
                return Ok(size);
            }
            Ok(None) => {}
            Err(e) if e.code == END => return Err(e),
            Err(e) => replay_core::log!("Partial encoding unavailable: {e}. Rendering the full edit."),
        }
    }
    for attempt in 0..4 {
        if let Err(e) = render_once(r, &plan, bits, progress, processor.as_deref_mut()) {
            if e.code != PROCESSOR_FAILURE || processor.is_none() {
                return Err(e);
            }
            replay_core::log!("D3D11 export: {e}. Retrying with system memory.");
            processor = None;
            if !progress(0.0) {
                return Err(stopped());
            }
            render_once(r, &plan, bits, progress, None)?;
        }
        let size = std::fs::metadata(&r.to)?.len();
        if r.most_bytes == 0 || size <= r.most_bytes {
            output.publish()?;
            return Ok(size);
        }
        replay_core::log!("Attempt {attempt}: {size} bytes instead of {}", r.most_bytes);
        bits = (bits as f64 * r.most_bytes as f64 / size as f64 * 0.94) as i64;
    }
    Err(Error::new(replay_core::tr("Не получилось уложиться в размер", "The file could not be made small enough")))
}

fn render_once(r: &Render, plan: &AudioPlan, bits: i64, progress: Progress, mut processor: Option<&mut (dyn VideoProcessor + 'static)>) -> Result<()> {
    let filters = filters()?;
    let vendor = processor.as_ref().map_or(r.vendor, |p| p.vendor());
    let wish = Wish {
        width: r.size.0,
        height: r.size.1,
        fps: r.fps,
        codec: r.codec,
        quality: r.quality,
        vendor,
        gop: 2.0,
        exact_bits: bits,
        offline: true,
        ..Default::default()
    };
    let device = processor.as_ref().map(|p| p.device());
    let mut video = if let Some(device) = device {
        let encoder = VideoEncoder::open(&wish, device).map_err(device_error)?;
        if !encoder.hardware {
            return Err(device_error(Error::new("no hardware encoder")));
        }
        encoder
    } else {
        VideoEncoder::open_in_memory(&wish)?
    };
    let encoding = |e| if device.is_some() { device_error(e) } else { e };
    let pass = soundtrack::Passthrough::prepare(r)?;
    let silent = AudioPlan::default();
    let plan = if pass.is_some() { &silent } else { plan };
    let mut sound = AudioBus::open(plan, r.kbps)?;
    let mut pictures = video.pictures();
    let mut out = Out2 { muxer: None, format: None, early: Vec::new(), render: r, pass };
    let rate = r.fps.0 as f64 / r.fps.1 as f64;
    let total = r.seconds();
    let (mut slot, mut done) = (0i64, 0.0);
    let mut chapters = Vec::new();
    let mut overlays=crate::inset::Frames::default();
    for part in &r.parts {
        let mut source = PictureSource::open_device(&part.path, part.from, device)?;
        for (time, name) in &source.reader.info().chapters {
            if *time >= part.from && *time < part.to {
                chapters.push((((time - part.from) / part.speed + done) * 1e6, name.clone()));
            }
        }
        let mut scaler = Scaler::new(filters, r.size, r.shape);
        let mut audio = Segment::open(plan, part, done, r.fade, total, &r.effects.joins)?;
        let length = part.seconds();
        let end_slot = ((done + length) * rate).round() as i64;
        let first_slot = slot;
        while slot < end_slot {
            let t = part.from + (slot - first_slot) as f64 / rate * part.speed;
            if let Some(f) = source.at((t + 0.0005).min(part.to - 0.00001)).map_err(encoding)? {
                let mut to = pictures.next().map_err(encoding)?;
                let size = (f.get().width as u32, f.get().height as u32);
                let mut scene = r.effects.at(&part.path, size, t, slot as f64 / rate, total, r.size, r.shape);
                overlays.apply(&mut scene)?;
                if let Some(gpu) = processor.as_deref_mut() {
                    gpu.draw(f, &mut to, r.shape, &scene).map_err(device_error)?;
                } else {
                    scaler.draw(f, &mut to, &scene)?;
                    scene.paint(&mut to);
                }
                video.send(&to, slot, slot == 0).map_err(encoding)?;
                video.receive(|o| out.keep(0, o.key, o.pts, o.dts, o.data)).map_err(encoding)?;
                out.begin(&video, &sound)?;
            }
            slot += 1;
            let goal = (slot as f64 / rate * RATE as f64).round() as i64;
            audio.advance(goal, &mut sound, |track, p| {
                out.keep(track, true, p.pts, p.dts, p.data);
                Ok(())
            })?;
            out.flush()?;
            if slot % 8 == 0 && !progress((slot as f64 / rate / total).min(1.0)) {
                return Err(stopped());
            }
        }
        audio.advance(i64::MAX, &mut sound, |track, p| {
            out.keep(track, true, p.pts, p.dts, p.data);
            Ok(())
        })?;
        out.flush()?;
        done += length;
    }
    video.finish()?;
    video.receive(|o| out.keep(0, o.key, o.pts, o.dts, o.data))?;
    sound.finish(|track, o| {
        out.keep(track, true, o.pts, o.dts, o.data);
        Ok(())
    })?;
    out.begin(&video, &sound)?;
    out.flush()?;
    if let (Some(pass), Some(mux)) = (&mut out.pass, &mut out.muxer) {
        pass.advance(mux, f64::INFINITY)?;
    }
    if !progress(1.0) {
        return Err(stopped());
    }
    match out.muxer {
        Some(mut m) => {
            for (time, name) in chapters {
                m.chapter(time as i64, &name);
            }
            m.finish()
        }
        None => Err(Error::new("no picture came out")),
    }
}

/// Packets wait here until the encoder has described its stream.
struct Out2<'a> {
    pass: Option<soundtrack::Passthrough>,
    muxer: Option<Muxer>,
    format: Option<Format>,
    early: Vec<(u8, bool, i64, i64, Vec<u8>)>,
    render: &'a Render,
}

impl Out2<'_> {
    fn keep(&mut self, stream: u8, key: bool, pts: i64, dts: i64, data: &[u8]) {
        self.early.push((stream, key, pts, dts, data.to_vec()));
    }

    fn begin(&mut self, video: &VideoEncoder, sound: &AudioBus) -> Result<()> {
        if self.muxer.is_some() {
            return Ok(());
        }
        let Some(first) = self.early.iter().find(|p| p.0 == 0 && p.1) else { return Ok(()) };
        let mut picture = video.stream(Some(&first.4));
        picture.bitrate = 0;
        let format = Format { streams: std::iter::once(picture).chain(sound.streams.iter().cloned()).collect(), began: 0, game: String::new() };
        let title = Reader::open(&self.render.parts[0].path).map(|r| r.info().title.clone()).unwrap_or_default();
        let options = FileOptions { container: self.render.container, survives: false, title, streams: Vec::new() };
        self.muxer = Some(Muxer::with_audio(&self.render.to, &format, &options, 0, self.pass.as_ref().map(|p| p.input()))?);
        self.format = Some(format);
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        let Some(m) = &mut self.muxer else { return Ok(()) };
        for (stream, key, pts, dts, data) in self.early.drain(..) {
            m.write(&Packet { pointer: None, stream, key, pts, dts, data: &data })?;
            if let Some(pass) = &mut self.pass
                && stream == 0
            {
                let t = (pts + 1) as f64 * self.render.fps.1 as f64 / self.render.fps.0 as f64;
                pass.advance(m, t)?;
            }
        }
        Ok(())
    }
}

/// The picture that is on the screen at a moment.
pub struct PictureSource {
    reader: Reader,
    decoder: VideoDecoder,
    now: Option<(Frame, f64)>,
    next: Option<(Frame, f64)>,
    ended: bool,
}

impl PictureSource {
    pub fn open(path: &Path, from: f64) -> Result<Self> {
        Self::open_device(path, from, None)
    }

    fn open_device(path: &Path, from: f64, device: Option<*mut std::ffi::c_void>) -> Result<Self> {
        let mut reader = Reader::open(path)?;
        let video = reader.video.ok_or(Error::new("no video in this file"))?;
        reader.select(&[video]);
        reader.seek(from)?;
        let decoder = VideoDecoder::open(&reader, device, u32::from(device.is_some())).map_err(|e| if device.is_some() { device_error(e) } else { e })?;
        Ok(PictureSource { reader, decoder, now: None, next: None, ended: false })
    }

    fn decode(&mut self) -> Result<Option<(Frame, f64)>> {
        loop {
            if let Some(f) = self.decoder.receive()? {
                return Ok(Some(f));
            }
            if self.ended {
                return Ok(None);
            }
            match self.reader.read()? {
                Some(p) => self.decoder.send(&p)?,
                None => {
                    self.ended = true;
                    self.decoder.finish();
                }
            }
        }
    }

    /// Times may only go forward.
    pub fn at(&mut self, t: f64) -> Result<Option<&Frame>> {
        loop {
            if self.next.is_none() {
                self.next = self.decode()?;
            }
            match &self.next {
                Some((_, time)) if *time <= t || self.now.is_none() => self.now = self.next.take(),
                _ => break,
            }
        }
        Ok(self.now.as_ref().map(|f| &f.0))
    }
}

/// One still at output resolution. Text, privacy covers and tutorial
/// effects are composited before any pixels leave the renderer.
pub fn still(part: &Part, at: f64, movie_time: f64, duration: f64, size: (u32, u32), shape: Shape, effects: &effects::Effects) -> Result<Vec<u8>> {
    let (w, h) = size;
    if !(2..=16384).contains(&w) || !(2..=16384).contains(&h) || w % 2 != 0 || h % 2 != 0 || w * h > 135_000_000 || !at.is_finite() || part.to <= part.from {
        return Err(Error::new("invalid still frame"));
    }
    let time = at.max(part.from).min((part.to - 0.00001).max(part.from));
    let mut source = PictureSource::open(&part.path, time)?;
    let mut scaler = Scaler::new(filters()?, size, shape);
    let frame = source.at((time + 0.0005).min(part.to - 0.00001))?.ok_or_else(|| Error::new("missing frame"))?;
    let input = (frame.get().width as u32, frame.get().height as u32);
    let mut scene = effects.at(&part.path, input, time, movie_time, duration, size, shape);
    crate::inset::Frames::default().apply(&mut scene)?;
    let mut output = Frame::picture(w as i32, h as i32, AV_PIX_FMT_NV12)?;
    scaler.draw(frame, &mut output, &scene)?;
    scene.paint(&mut output);
    ToScreen::new(size)?.convert(&output)
}

/// Brings pictures in memory to another size and shape.
struct Scaler {
    f: &'static Filters,
    size: (u32, u32),
    shape: Shape,
    main: Option<Plan>,
    back: Option<(Plan, Plan, Frame)>,
    /// For HDR clips, which become ordinary ones here.
    tone: Option<ToScreen>,
}

struct Plan {
    ctx: *mut SwsContext,
    from: (i32, i32, i32, i32),
    to: (i32, i32, i32, i32),
    made_for: (i32, i32, i32),
}

impl Scaler {
    fn new(f: &'static Filters, size: (u32, u32), shape: Shape) -> Self {
        Scaler { f, size, shape, main: None, back: None, tone: None }
    }

    fn plan(&self, source: &AVFrame, from: (i32, i32, i32, i32), to: (i32, i32, i32, i32), flags: u32) -> Result<Plan> {
        unsafe {
            let ctx = (self.f.sws_getContext)(
                from.2,
                from.3,
                source.format,
                to.2,
                to.3,
                AV_PIX_FMT_NV12,
                flags as i32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            if ctx.is_null() {
                return Err(Error::new("this kind of picture can't be scaled"));
            }
            let table = (self.f.sws_getCoefficients)(if source.colorspace == AVCOL_SPC_BT2020_NCL { SWS_CS_BT2020 as i32 } else { SWS_CS_ITU709 as i32 });
            let bt709 = (self.f.sws_getCoefficients)(SWS_CS_ITU709 as i32);
            (self.f.sws_setColorspaceDetails)(ctx, table, (source.color_range == AVCOL_RANGE_JPEG) as i32, bt709, 0, 0, 1 << 16, 1 << 16);
            Ok(Plan { ctx, from, to, made_for: (source.width, source.height, source.format) })
        }
    }

    fn run(&self, p: &Plan, source: &AVFrame, to: &mut AVFrame) {
        unsafe {
            let ten = matches!(source.format, AV_PIX_FMT_YUV420P10LE | AV_PIX_FMT_P010LE) as isize;
            let two_planes = matches!(source.format, AV_PIX_FMT_NV12 | AV_PIX_FMT_P010LE);
            let mut from: [*const u8; 4] = [std::ptr::null(); 4];
            for (n, out) in from.iter_mut().enumerate() {
                if source.data[n].is_null() {
                    continue;
                }
                let (x, y) = if n == 0 {
                    (p.from.0 as isize, p.from.1 as isize)
                } else {
                    ((p.from.0 / 2) as isize * if two_planes { 2 } else { 1 }, (p.from.1 / 2) as isize)
                };
                let wide = if source.format == AV_PIX_FMT_BGRA { 4 } else { 1 + ten };
                *out = source.data[n].offset(y * source.linesize[n] as isize + x * wide);
            }
            let at = [
                to.data[0].offset(p.to.1 as isize * to.linesize[0] as isize + p.to.0 as isize),
                to.data[1].offset((p.to.1 / 2) as isize * to.linesize[1] as isize + p.to.0 as isize),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ];
            (self.f.sws_scale)(p.ctx, from.as_ptr(), source.linesize.as_ptr(), 0, p.from.3, at.as_ptr(), to.linesize.as_ptr());
        }
    }

    fn draw(&mut self, source: &Frame, to: &mut Frame, scene: &effects::Scene) -> Result<()> {
        let known = matches!(
            source.get().format,
            AV_PIX_FMT_NV12 | AV_PIX_FMT_P010LE | AV_PIX_FMT_YUV420P | AV_PIX_FMT_YUV420P10LE | AV_PIX_FMT_BGRA | AV_PIX_FMT_YUVJ420P
        );
        if source.get().color_trc != AVCOL_TRC_SMPTE2084 && known {
            return self.place(source, to, scene);
        }
        let s = source.get();
        let (w, h) = (s.width as u32, s.height as u32);
        if self.tone.is_none() {
            // No more pixels than the video needs, because every one of them costs time.
            let scale = (self.size.0 as f64 / w as f64).max(self.size.1 as f64 / h as f64).min(1.0);
            self.tone = Some(ToScreen::new(((w as f64 * scale) as u32 & !1, (h as f64 * scale) as u32 & !1))?);
        }
        let t = self.tone.as_mut().unwrap();
        let (pixels, size) = (t.convert(source)?, t.size);
        let mut plain = Frame::picture(size.0 as i32, size.1 as i32, AV_PIX_FMT_BGRA)?;
        let p = plain.get_mut();
        for (y, row) in pixels.chunks_exact(size.0 as usize * 4).enumerate() {
            unsafe { std::ptr::copy_nonoverlapping(row.as_ptr(), p.data[0].add(y * p.linesize[0] as usize), row.len()) };
        }
        (p.color_range, p.colorspace) = (AVCOL_RANGE_JPEG, AVCOL_SPC_RGB);
        self.place(&plain, to, scene)
    }

    fn place(&mut self, source: &Frame, to: &mut Frame, scene: &effects::Scene) -> Result<()> {
        let s = source.get();
        let (sw, sh) = (s.width, s.height);
        let (w, h) = (self.size.0 as i32, self.size.1 as i32);
        let kind = (sw, sh, s.format);
        if sw < 2 || sh < 2 {
            return Err(Error::new("empty source image"));
        }
        let pixels = |r: [f32; 4], width: i32, height: i32| {
            let even = |v: f32, bound: i32| (v * bound as f32 / 2.).round() as i32 * 2;
            let (cw, ch) = (even(r[2], width).clamp(2, width & !1), even(r[3], height).clamp(2, height & !1));
            (even(r[0], width).clamp(0, (width & !1) - cw), even(r[1], height).clamp(0, (height & !1) - ch), cw, ch)
        };
        let crop = pixels(scene.crop, sw, sh);
        let area = pixels(scene.area, w, h);
        if self.main.as_ref().is_none_or(|p| p.made_for != kind || p.from != crop || p.to != area) {
            self.main = Some(self.plan(s, crop, area, SWS_BICUBIC)?);
        }
        if self.shape == Shape::Blur && area != (0, 0, w, h) && self.back.as_ref().is_none_or(|(p, _, _)| p.made_for != kind) {
            let (bw, bh) = ((w / 24 & !1).max(8), (h / 24 & !1).max(8));
            let small = Frame::picture(bw, bh, AV_PIX_FMT_NV12)?;
            let fill = effects::fill((sw as u32, sh as u32), self.size, 0.5);
            let down = self.plan(s, pixels(fill, sw, sh), (0, 0, bw, bh), SWS_AREA)?;
            let up = self.plan(small.get(), (0, 0, bw, bh), (0, 0, w, h), SWS_BICUBIC)?;
            self.back = Some((down, up, small));
        }
        let main = self.main.take().unwrap();
        let t = to.get_mut();
        if main.to != (0, 0, w, h) {
            if let Some((down, up, mut small)) = self.back.take() {
                self.run(&down, s, small.get_mut());
                unsafe {
                    // Darker, so the real picture stands out.
                    let g = small.get_mut();
                    for y in 0..g.height as usize {
                        for v in std::slice::from_raw_parts_mut(g.data[0].add(y * g.linesize[0] as usize), g.width as usize) {
                            *v = (16 + (v.saturating_sub(16)) as u16 * 5 / 10) as u8;
                        }
                    }
                }
                self.run(&up, small.get(), t);
                self.back = Some((down, up, small));
            } else {
                unsafe {
                    for y in 0..h as usize {
                        std::slice::from_raw_parts_mut(t.data[0].add(y * t.linesize[0] as usize), w as usize).fill(16);
                    }
                    for y in 0..h as usize / 2 {
                        std::slice::from_raw_parts_mut(t.data[1].add(y * t.linesize[1] as usize), w as usize).fill(128);
                    }
                }
            }
        }
        self.run(&main, s, t);
        self.main = Some(main);
        Ok(())
    }
}

impl Drop for Plan {
    fn drop(&mut self) {
        if let Ok(f) = filters() {
            unsafe { (f.sws_freeContext)(self.ctx) };
        }
    }
}

/// Makes sound faster or slower without changing its pitch.
pub(crate) struct Tempo {
    f: &'static Filters,
    graph: *mut AVFilterGraph,
    from: *mut AVFilterContext,
    to: *mut AVFilterContext,
    sent: i64,
}

impl Tempo {
    pub(crate) fn new(f: &'static Filters, speed: f64) -> Result<Self> {
        // One step of the filter covers half to double speed.
        let mut steps = Vec::new();
        let mut left = speed.clamp(0.1, 16.0);
        while left < 0.5 {
            steps.push("atempo=0.5".to_string());
            left /= 0.5;
        }
        while left > 2.0 {
            steps.push("atempo=2".to_string());
            left /= 2.0;
        }
        steps.push(format!("atempo={left:.6}"));
        let source = format!("sample_rate={RATE}:sample_fmt=flt:channel_layout=stereo:time_base=1/{RATE}");
        let (graph, from, to) = unsafe { graph(f, (c"abuffer", &source), c"abuffersink", &format!("{},aformat=sample_fmts=flt", steps.join(",")))? };
        Ok(Tempo { f, graph, from, to, sent: 0 })
    }

    pub(crate) fn run(&mut self, sound: &[f32], out: &mut Vec<f32>) -> Result<()> {
        unsafe {
            let mut f = Frame::empty()?;
            let g = f.get_mut();
            (g.nb_samples, g.format, g.sample_rate, g.pts) = (sound.len() as i32 / 2, AV_SAMPLE_FMT_FLT, RATE as i32, self.sent);
            (a().av_channel_layout_default)(&mut g.ch_layout, 2);
            check((a().av_frame_get_buffer)(f.raw(), 0), "sound buffer")?;
            std::ptr::copy_nonoverlapping(sound.as_ptr(), f.get().data[0] as *mut f32, sound.len());
            self.sent += sound.len() as i64 / 2;
            check((self.f.av_buffersrc_add_frame_flags)(self.from, f.raw(), 0), "speed")?;
            self.drain(out)
        }
    }

    pub(crate) fn finish(&mut self, out: &mut Vec<f32>) -> Result<()> {
        unsafe {
            check((self.f.av_buffersrc_add_frame_flags)(self.from, std::ptr::null_mut(), 0), "finishing tempo filter")?;
        }
        self.drain(out)
    }

    fn drain(&mut self, out: &mut Vec<f32>) -> Result<()> {
        unsafe {
            let o = Frame::empty()?;
            loop {
                let rc = (self.f.av_buffersink_get_frame)(self.to, o.raw());
                if rc == AGAIN || rc == END {
                    break;
                }
                check(rc, "tempo filter")?;
                out.extend_from_slice(std::slice::from_raw_parts(o.get().data[0] as *const f32, o.get().nb_samples as usize * 2));
                (a().av_frame_unref)(o.raw());
            }
            Ok(())
        }
    }
}

impl Drop for Tempo {
    fn drop(&mut self) {
        unsafe { (self.f.avfilter_graph_free)(&mut self.graph) };
    }
}

/// A chain of filters between one source and one sink.
unsafe fn graph(f: &Filters, source: (&CStr, &str), sink: &CStr, chain: &str) -> Result<(*mut AVFilterGraph, *mut AVFilterContext, *mut AVFilterContext)> {
    unsafe {
        let mut g = (f.avfilter_graph_alloc)();
        let (mut from, mut to) = (std::ptr::null_mut(), std::ptr::null_mut());
        let mut build = || -> Result<()> {
            check(
                (f.avfilter_graph_create_filter)(
                    &mut from,
                    (f.avfilter_get_by_name)(source.0.as_ptr()),
                    c"in".as_ptr(),
                    c(source.1).as_ptr(),
                    std::ptr::null_mut(),
                    g,
                ),
                "filter source",
            )?;
            check(
                (f.avfilter_graph_create_filter)(&mut to, (f.avfilter_get_by_name)(sink.as_ptr()), c"out".as_ptr(), std::ptr::null(), std::ptr::null_mut(), g),
                "filter sink",
            )?;
            // Seen from the chain, our source is an output and our sink an input.
            let pad = |name: &CStr, filter: *mut AVFilterContext| {
                let p = (f.avfilter_inout_alloc)();
                let text = (a().av_mallocz)(name.to_bytes_with_nul().len()) as *mut c_char;
                std::ptr::copy_nonoverlapping(name.as_ptr(), text, name.to_bytes_with_nul().len());
                ((*p).name, (*p).filter_ctx, (*p).pad_idx, (*p).next) = (text, filter, 0, std::ptr::null_mut());
                p
            };
            let (mut outputs, mut inputs) = (pad(c"in", from), pad(c"out", to));
            let parsed = (f.avfilter_graph_parse_ptr)(g, c(chain).as_ptr(), &mut inputs, &mut outputs, std::ptr::null_mut());
            (f.avfilter_inout_free)(&mut inputs);
            (f.avfilter_inout_free)(&mut outputs);
            check(parsed, "filters")?;
            check((f.avfilter_graph_config)(g, std::ptr::null_mut()), "filters")?;
            Ok(())
        };
        match build() {
            Ok(()) => Ok((g, from, to)),
            Err(e) => {
                (f.avfilter_graph_free)(&mut g);
                Err(e)
            }
        }
    }
}

/// An animated picture for chats. Keeps every frame in memory, so it is only for short pieces.
pub fn gif(parts: &[Part], to: &Path, width: u32, fps: u32, progress: Progress) -> Result<u64> {
    gif_edited(parts, to, (width, 0), fps, Shape::Bars, &effects::Effects::default(), progress)
}

pub fn gif_edited(parts: &[Part], to: &Path, size: (u32, u32), fps: u32, shape: Shape, effects: &effects::Effects, progress: Progress) -> Result<u64> {
    let f = filters()?;
    let total: f64 = parts.iter().map(Part::seconds).sum();
    if total > 60.0 {
        return Err(Error::new(replay_core::tr("GIF бывает не длиннее минуты", "A GIF can be a minute long at most")));
    }
    let info = Reader::open(&parts.first().ok_or(Error::new("nothing to save"))?.path)?.info().clone();
    let width = size.0.min(info.width) & !1;
    let height = (if size.1 == 0 { (width as u64 * info.height as u64 / info.width.max(1) as u64) as u32 } else { size.1 }) & !1;
    if width < 2 || height < 2 || fps == 0 || fps > 60 || width as f64 * height as f64 * fps as f64 * total > 210_000_000. {
        return Err(Error::new(replay_core::tr("Для GIF сократите клип или уменьшите размер", "Shorten the GIF or reduce its dimensions")));
    }
    let output = Pending::new(to)?;
    let to = output.path();
    let about = format!("video_size={width}x{height}:pix_fmt=nv12:time_base=1/{fps}:pixel_aspect=1/1:colorspace=bt709:range=tv");
    unsafe {
        // Every moment shares one good palette, and only what moves is stored.
        let chain = "format=rgb24,split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle";
        let (mut g, from, sink) = graph(f, (c"buffer", &about), c"buffersink", chain)?;
        let mut work = || -> Result<u64> {
            let mut slot = 0i64;
            let mut done = 0.0;
            let mut overlays=crate::inset::Frames::default();
            for part in parts {
                let mut source = PictureSource::open(&part.path, part.from)?;
                let mut scaler = Scaler::new(f, (width, height), shape);
                let (first, end) = (slot, ((done + part.seconds()) * fps as f64).round() as i64);
                while slot < end {
                    let t = part.from + (slot - first) as f64 / fps as f64 * part.speed;
                    if let Some(p) = source.at((t + 0.0005).min(part.to - 0.00001))? {
                        let mut small = Frame::picture(width as i32, height as i32, AV_PIX_FMT_NV12)?;
                        let input = (p.get().width as u32, p.get().height as u32);
                        let mut scene = effects.at(&part.path, input, t, slot as f64 / fps as f64, total, (width, height), shape);
                        overlays.apply(&mut scene)?;
                        scaler.draw(p, &mut small, &scene)?;
                        scene.paint(&mut small);
                        let s = small.get_mut();
                        (s.pts, s.colorspace, s.color_range) = (slot, AVCOL_SPC_BT709, AVCOL_RANGE_MPEG);
                        check((f.av_buffersrc_add_frame_flags)(from, small.raw(), 0), "GIF")?;
                    }
                    slot += 1;
                    if slot % 4 == 0 && !progress(slot as f64 / fps as f64 / total * 0.7) {
                        return Err(stopped());
                    }
                }
                done += part.seconds();
            }
            check((f.av_buffersrc_add_frame_flags)(from, std::ptr::null_mut(), 0), "GIF")?;
            let codec = (a().avcodec_find_encoder_by_name)(c"gif".as_ptr());
            let mut ctx = (a().avcodec_alloc_context3)(codec);
            let mut muxer = Muxer::begin(to, "gif", 0)?;
            let result = (|| -> Result<()> {
                let x = &mut *ctx;
                (x.width, x.height, x.pix_fmt, x.time_base) = (width as i32, height as i32, AV_PIX_FMT_PAL8, q(1, fps as i32));
                check((a().avcodec_open2)(ctx, codec, std::ptr::null_mut()), "GIF")?;
                muxer.encoder_stream(ctx, q(1, fps as i32))?;
                muxer.start(&[("loop", "0")])?;
                let (frame, packet) = (Frame::empty()?, Pack::new()?);
                let mut ended = false;
                let mut count = 0;
                while !ended {
                    ended = (f.av_buffersink_get_frame)(sink, frame.raw()) < 0;
                    (a().avcodec_send_frame)(ctx, if ended { std::ptr::null() } else { frame.raw() });
                    (a().av_frame_unref)(frame.raw());
                    while (a().avcodec_receive_packet)(ctx, packet.0) >= 0 {
                        muxer.copy_raw(&packet, 0, q(1, fps as i32))?;
                    }
                    count += 1;
                    if !progress(0.7 + 0.3 * (count as f64 / slot.max(1) as f64).min(1.0)) {
                        return Err(stopped());
                    }
                }
                Ok(())
            })();
            (a().avcodec_free_context)(&mut ctx);
            result?;
            muxer.finish()?;
            Ok(std::fs::metadata(to)?.len())
        };
        let result = work();
        (f.avfilter_graph_free)(&mut g);
        let size = result?;
        output.publish()?;
        Ok(size)
    }
}

/// The size for a limited file: as large as the bits allow.
pub fn size_for_bits(source: (u32, u32), fps: f64, bits: f64) -> ((u32, u32), f64) {
    // Below this many bits per pixel H.264 falls apart in games.
    const LEAST: f64 = 0.045;
    for (height, rate) in [(1440, 60.0), (1080, 60.0), (1080, 30.0), (720, 60.0), (720, 30.0), (540, 30.0), (480, 30.0), (360, 30.0)] {
        let rate = if fps < rate * 1.2 { fps.min(rate) } else { rate };
        let short = source.0.min(source.1);
        if height > short && height != 360 {
            continue;
        }
        let scale = (height as f64 / short as f64).min(1.0);
        let even = |x: u32| ((x as f64 * scale / 2.0).round() as u32 * 2).max(2);
        let size = (even(source.0), even(source.1));
        if bits / (size.0 as f64 * size.1 as f64 * rate) >= LEAST || height == 360 {
            return (size, rate);
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_files_get_a_suitable_size() {
        // A minute in 10 MB is about 1.3 Mbit/s.
        assert_eq!(size_for_bits((2560, 1440), 60.0, 1_250_000.0), ((1280, 720), 30.0));
        assert_eq!(size_for_bits((1920, 1080), 60.0, 9_000_000.0), ((1920, 1080), 60.0));
        assert_eq!(size_for_bits((640, 480), 30.0, 9_000_000.0), ((640, 480), 30.0));
        assert_eq!(size_for_bits((2560, 1440), 60.0, 200_000.0).0, (640, 360));
    }
}
