//! GIF export with bounded batches. A single palettegen/paletteuse graph
//! buffers every scaled picture until the final colour table is known.
//! Build a palette per short stretch, compress only changing rectangles,
//! and let the next pictures decode while the last batch is compressed.
use super::*;
use ::gif::{DisposalMethod, Encoder, Frame as Cell, Repeat};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};

const PIXELS: usize = 7_500_000;
type Cells = Vec<Cell<'static>>;
/// Each raw sample carries its final duration in centiseconds.
type Samples = Vec<(Frame, u16)>;

fn fail(e: impl std::fmt::Display) -> Error {
    Error::new(format!("GIF · {e}"))
}
fn delay(n: u64, fps: u32) -> u16 {
    let tick = |index: u64| (index * 100 + u64::from(fps) / 2) / u64::from(fps);
    (tick(n + 1) - tick(n)).max(1) as u16
}

struct Session {
    filters: &'static Filters,
    graph: *mut AVFilterGraph,
    from: *mut AVFilterContext,
    to: *mut AVFilterContext,
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { (self.filters.avfilter_graph_free)(&mut self.graph) }
    }
}
impl Session {
    fn open(w: u32, h: u32, fps: u32, packed: bool) -> Result<Self> {
        let filters = filters()?;
        let format = if packed { "bgra" } else { "nv12" };
        let range = if packed { "pc" } else { "tv" };
        let about = format!("video_size={w}x{h}:pix_fmt={format}:time_base=1/{fps}:pixel_aspect=1/1:colorspace=bt709:range={range}");
        let chain = "format=rgb24,split[a][b];[a]palettegen=stats_mode=full[p];[b][p]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle";
        let (graph, from, to) = unsafe { graph(filters, (c"buffer", &about), c"buffersink", chain) }?;
        Ok(Self { filters, graph, from, to })
    }

    fn feed(&mut self, frame: Option<&Frame>) -> Result<()> {
        let source = frame.map_or(std::ptr::null_mut(), Frame::raw);
        check(unsafe { (self.filters.av_buffersrc_add_frame_flags)(self.from, source, 0) }, "preparing GIF palette")?;
        Ok(())
    }

    fn read(&mut self, size: (u32, u32)) -> Result<Option<Indexed>> {
        let frame = Frame::empty()?;
        let code = unsafe { (self.filters.av_buffersink_get_frame)(self.to, frame.raw()) };
        if code == END {
            return Ok(None);
        }
        check(code, "applying GIF palette")?;
        let f = frame.get();
        let (w, h) = (size.0 as usize, size.1 as usize);
        if f.format != AV_PIX_FMT_PAL8 || (f.width, f.height) != (w as i32, h as i32) || f.linesize[0] < w as i32 || f.data[0].is_null() || f.data[1].is_null()
        {
            return Err(Error::new("invalid indexed GIF frame"));
        }
        let mut colors = Vec::with_capacity(768);
        let mut transparent = None;
        let mut indices = Vec::with_capacity(w * h);
        // PAL8 supplies one plane of indices and 256 BGRA entries on Windows.
        unsafe {
            for (i, entry) in std::slice::from_raw_parts(f.data[1], 1024).chunks_exact(4).enumerate() {
                if entry[3] < 128 {
                    transparent = Some(i as u8);
                }
                colors.extend_from_slice(&[entry[2], entry[1], entry[0]]);
            }
            for row in 0..h {
                indices.extend_from_slice(std::slice::from_raw_parts(f.data[0].add(row * f.linesize[0] as usize), w));
            }
        }
        Ok(Some(Indexed { colors, indices, transparent }))
    }
}

struct Indexed {
    colors: Vec<u8>,
    indices: Vec<u8>,
    transparent: Option<u8>,
}

impl Indexed {
    fn difference(&self, previous: Option<&Self>, size: (u32, u32), ticks: u16) -> Option<Cell<'static>> {
        let (w, h) = (size.0 as usize, size.1 as usize);
        let mut frame =
            Cell { width: w as u16, height: h as u16, delay: ticks, palette: Some(self.colors.clone()), dispose: DisposalMethod::Keep, ..Default::default() };
        if let Some(old) = previous
            && old.colors == self.colors
            && let Some(clear) = self.transparent
        {
            let mut left = w;
            let mut right = 0;
            let mut bottom = 0;
            let mut top = h;
            for (y, (line, before)) in self.indices.chunks_exact(w).zip(old.indices.chunks_exact(w)).enumerate() {
                if line == before {
                    continue;
                }
                top = top.min(y);
                bottom = y + 1;
                let mut start = 0;
                while start < left && line[start] == before[start] {
                    start += 1;
                }
                let mut end = w;
                while end > right && line[end - 1] == before[end - 1] {
                    end -= 1;
                }
                left = left.min(start);
                right = right.max(end);
            }
            if top >= bottom {
                return None;
            }
            let mut data = Vec::with_capacity((right - left) * (bottom - top));
            for y in top..bottom {
                let r = y * w + left..y * w + right;
                data.extend(self.indices[r.clone()].iter().zip(&old.indices[r]).map(|(a, b)| if a == b { clear } else { *a }));
            }
            frame.left = left as u16;
            frame.top = top as u16;
            frame.width = (right - left) as u16;
            frame.height = (bottom - top) as u16;
            frame.transparent = Some(clear);
            frame.buffer = data.into();
        } else {
            frame.buffer = self.indices.clone().into();
        }
        frame.make_lzw_pre_encoded();
        Some(frame)
    }
}

/// Across palettes an unchanged background may quantize to a different
/// colour. Compare composed pixels at the boundary and carry exact
/// old colours using GIF transparency. Moving content must always refresh.
fn unchanged(before: &Frame, after: &Frame, size: (u32, u32)) -> Vec<u8> {
    let (w, h) = (size.0 as usize, size.1 as usize);
    let mut keep = vec![0; w * h];
    let (a, b) = (before.get(), after.get());
    // Both formats come from Frame::picture allocations of the same size.
    if a.format == AV_PIX_FMT_BGRA {
        for y in 0..h {
            let row = |pic: &AVFrame| unsafe { std::slice::from_raw_parts(pic.data[0].add(y * pic.linesize[0] as usize), w * 4) };
            for (x, (old, new)) in row(a).chunks_exact(4).zip(row(b).chunks_exact(4)).enumerate() {
                keep[y * w + x] = u8::from(old[..3] == new[..3]);
            }
        }
        return keep;
    }
    // Both frames are now our own NV12 allocations with even visible dimensions.
    for y in 0..h {
        let (a_y, b_y, a_uv, b_uv) = unsafe {
            (
                std::slice::from_raw_parts(a.data[0].add(y * a.linesize[0] as usize), w),
                std::slice::from_raw_parts(b.data[0].add(y * b.linesize[0] as usize), w),
                std::slice::from_raw_parts(a.data[1].add((y / 2) * a.linesize[1] as usize), w),
                std::slice::from_raw_parts(b.data[1].add((y / 2) * b.linesize[1] as usize), w),
            )
        };
        let row = &mut keep[y * w..(y + 1) * w];
        for x in (0..w).step_by(2) {
            if a_uv[x] == b_uv[x] && a_uv[x + 1] == b_uv[x + 1] {
                row[x] = u8::from(a_y[x] == b_y[x]);
                row[x + 1] = u8::from(a_y[x + 1] == b_y[x + 1]);
            }
        }
    }
    keep
}

fn compress(frames: Samples, before: Option<Frame>, size: (u32, u32), fps: u32, stop: &AtomicBool) -> Result<Cells> {
    let first = &frames[0].0;
    let mut session = Session::open(size.0, size.1, fps, first.get().format == AV_PIX_FMT_BGRA)?;
    let expected = frames.len();
    let keep = before.map(|a| unchanged(&a, first, size));
    let mut times = Vec::with_capacity(expected);
    for (n, (mut frame, ticks)) in frames.into_iter().enumerate() {
        times.push(ticks);
        if stop.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        frame.get_mut().pts = n as i64;
        session.feed(Some(&frame))?;
    }
    session.feed(None)?;
    let mut previous = None;
    let mut list: Cells = vec![];
    let mut count = 0;
    while let Some(picture) = session.read(size)? {
        if stop.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        let ticks = *times.get(count).ok_or_else(|| Error::new("extra GIF frame"))?;
        if count == 0
            && let Some(mask) = &keep
        {
            let indices = picture.indices.iter().zip(mask).map(|(&index, &preserve)| if preserve == 0 { index ^ 1 } else { index }).collect();
            previous = Some(Indexed { colors: picture.colors.clone(), indices, transparent: picture.transparent });
        }
        if let Some(frame) = picture.difference(previous.as_ref(), size, ticks) {
            list.push(frame);
        } else if let Some(frame) = list.last_mut() {
            frame.delay += ticks;
        } else {
            let mut hold =
                Cell { width: 1, height: 1, delay: ticks, transparent: Some(0), buffer: vec![0].into(), dispose: DisposalMethod::Keep, ..Default::default() };
            hold.make_lzw_pre_encoded();
            list.push(hold);
        }
        previous = Some(picture);
        count += 1;
    }
    if count != expected {
        return Err(Error::new("GIF frame count mismatch"));
    }
    Ok(list)
}

struct Task {
    stop: Arc<AtomicBool>,
    job: Option<JoinHandle<Result<Cells>>>,
}
impl Drop for Task {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            self.stop.store(true, Ordering::Relaxed);
            let _ = job.join();
        }
    }
}

impl Task {
    fn start(frames: Samples, before: Option<Frame>, size: (u32, u32), fps: u32) -> Result<Self> {
        let stop: Arc<AtomicBool> = Default::default();
        let flag = stop.clone();
        let job = thread::Builder::new().name("GIF encoder".into()).spawn(move || {
            soundtrack::gently();
            compress(frames, before, size, fps, &flag)
        })?;
        Ok(Self { stop, job: Some(job) })
    }
    fn finish(mut self) -> Result<Cells> {
        self.job.take().unwrap().join().map_err(|_| Error::new("GIF worker stopped"))?
    }
}

struct Output {
    writer: Option<Encoder<BufWriter<File>>>,
    colors: Vec<u8>,
}

impl Output {
    fn write(&mut self, to: &Path, size: (u32, u32), task: Task) -> Result<()> {
        for mut frame in task.finish()? {
            if self.writer.is_none() {
                self.colors = frame.palette.clone().unwrap_or_default();
                let file = std::fs::OpenOptions::new().write(true).open(to)?;
                let mut writer = Encoder::new(BufWriter::new(file), size.0 as u16, size.1 as u16, &self.colors).map_err(fail)?;
                writer.set_repeat(Repeat::Infinite).map_err(fail)?;
                self.writer = Some(writer);
            }
            if frame.palette.as_ref() == Some(&self.colors) {
                frame.palette = None;
            }
            self.writer.as_mut().unwrap().write_lzw_pre_encoded_frame(&frame).map_err(fail)?;
        }
        Ok(())
    }
    fn finish(self) -> Result<u64> {
        let Some(writer) = self.writer else { return Err(Error::new("empty GIF")) };
        let mut out = writer.into_inner().map_err(fail)?;
        out.flush()?;
        Ok(out.get_ref().metadata()?.len())
    }
}

/// A short, silent screen capture. Only the scaled rectangle is passed
/// here. Gaps in the clock hold the previous image, so a slow readback
/// never speeds up the result. Dropping the writer cancels the file.
pub struct GifWriter {
    size: (u32, u32),
    fps: u32,
    last: Option<(u32, Frame)>,
    batch: Samples,
    edge: Option<Frame>,
    task: Option<Task>,
    output: Output,
    // Close the encoder first, even when a worker is cancelled.
    pending: Pending,
}

impl GifWriter {
    pub fn new(to: &Path, size: (u32, u32), fps: u32) -> Result<Self> {
        if !(2..=1280).contains(&size.0) || !(2..=1280).contains(&size.1) || !(1..=30).contains(&fps) {
            return Err(Error::new("invalid GIF capture settings"));
        }
        filters()?;
        Ok(Self { size, fps, last: None, batch: vec![], edge: None, task: None, output: Output { writer: None, colors: vec![] }, pending: Pending::new(to)? })
    }
    fn flush(&mut self) -> Result<()> {
        if let Some(job) = self.task.take() {
            self.output.write(self.pending.path(), self.size, job)?;
        }
        if let Some((pic, _)) = self.batch.last() {
            let boundary = self.edge.replace(pic.clone());
            self.task = Some(Task::start(std::mem::take(&mut self.batch), boundary, self.size, self.fps)?);
        }
        Ok(())
    }
    fn hold(&mut self, until: u32) -> Result<()> {
        if until > 60 * self.fps || self.last.as_ref().is_some_and(|(from, _)| *from >= until) {
            return Err(Error::new("invalid GIF capture time"));
        }
        if let Some((start, frame)) = self.last.take() {
            let time = |n: u32| (100 * n + self.fps / 2) / self.fps;
            self.batch.push((frame, (time(until) - time(start)) as u16));
            if self.batch.len() >= (PIXELS / (self.size.0 * self.size.1) as usize).clamp(1, self.fps as usize * 2) {
                self.flush()?;
            }
        }
        Ok(())
    }
    /// A top-down, tightly packed BGRA frame, numbered from the first
    /// visible frame. Alpha is ignored for all screen captures.
    pub fn push(&mut self, slot: u32, bgra: &[u8]) -> Result<()> {
        let (w, h) = self.size;
        let row = w as usize * 4;
        if bgra.len() != row * h as usize || slot >= 60 * self.fps || (self.last.is_none() && slot != 0) {
            return Err(Error::new("invalid GIF capture sample"));
        }
        self.hold(slot)?;
        let mut picture = Frame::picture(w as i32, h as i32, AV_PIX_FMT_BGRA)?;
        let f = picture.get_mut();
        (f.colorspace, f.color_range) = (AVCOL_SPC_BT709, AVCOL_RANGE_JPEG);
        for (y, line) in bgra.chunks_exact(row).enumerate() {
            unsafe {
                std::ptr::copy_nonoverlapping(line.as_ptr(), f.data[0].add(y * f.linesize[0] as usize), row);
            }
        }
        self.last = Some((slot, picture));
        Ok(())
    }
    pub fn finish(mut self, slots: u32) -> Result<u64> {
        self.hold(slots)?;
        self.flush()?;
        if let Some(job) = self.task.take() {
            self.output.write(self.pending.path(), self.size, job)?;
        }
        let bytes = self.output.finish()?;
        self.pending.publish()?;
        Ok(bytes)
    }
}

pub(super) fn render(parts: &[Part], to: &Path, size: (u32, u32), fps: u32, shape: Shape, effects: &effects::Effects, progress: Progress) -> Result<u64> {
    let f = filters()?;
    let total: f64 = parts.iter().map(Part::seconds).sum();
    if parts.iter().any(|p| !p.valid()) || !total.is_finite() || total <= 0. || total > 60. {
        return Err(Error::new(replay_core::tr("GIF бывает не длиннее минуты", "A GIF can be a minute long at most")));
    }
    let info = Reader::open(&parts.first().ok_or(Error::new("nothing to save"))?.path)?.info().clone();
    let width = if size.1 == 0 { size.0.min(info.width) } else { size.0 } & !1;
    let height = (if size.1 == 0 { (width as u64 * info.height as u64 / info.width.max(1) as u64) as u32 } else { size.1 }) & !1;
    let area = u64::from(width) * u64::from(height);
    if width < 2 || height < 2 || width > 16384 || height > 16384 || area > 8_847_360 || fps == 0 || fps > 60 {
        return Err(Error::new(replay_core::tr("Для GIF сократите клип или уменьшите размер", "Shorten the GIF or reduce its dimensions")));
    }
    let size = (width, height);
    let count = ((total * fps as f64).round() as u64).max(1);
    let chunk = (PIXELS / area as usize).clamp(1, 180) as u64;
    let chunk = count.div_ceil(count.div_ceil(chunk));
    let pending = Pending::new(to)?;
    let mut output = Output { writer: None, colors: vec![] };
    let mut tasks = VecDeque::new();
    let workers = if thread::available_parallelism().is_ok_and(|n| n.get() >= 8) { 2 } else { 1 };
    let mut frames = Vec::with_capacity(chunk as usize);
    let mut boundary = None;
    let mut overlays = crate::inset::Frames::default();
    let mut slot = 0u64;
    let mut done = 0.;
    let mut written = 0u64;
    let mut last = 0.;
    for (n, part) in parts.iter().enumerate() {
        let mut source = PictureSource::open_threads(&part.path, part.picture_time(part.from), None, 4)?;
        let mut scaler = Scaler::new(f, size, shape);
        let first = slot;
        let end = if n + 1 == parts.len() { count } else { ((done + part.seconds()) * fps as f64).round() as u64 };
        while slot < end {
            let t = part.picture_time(part.from + (slot - first) as f64 / fps as f64 * part.speed);
            let p = source.at(part.read_time(t))?.ok_or_else(|| Error::new("missing GIF source frame"))?;
            let mut small = Frame::picture(width as i32, height as i32, AV_PIX_FMT_NV12)?;
            let input = (p.get().width as u32, p.get().height as u32);
            let mut scene = effects.at(&part.path, input, t, slot as f64 / fps as f64, total, size, shape);
            overlays.apply(&mut scene)?;
            scaler.draw(p, &mut small, &scene)?;
            scene.paint(&mut small);
            let s = small.get_mut();
            (s.colorspace, s.color_range) = (AVCOL_SPC_BT709, AVCOL_RANGE_MPEG);
            frames.push((small, delay(slot, fps)));
            slot += 1;
            if frames.len() as u64 == chunk || slot == count {
                if tasks.len() >= workers
                    && let Some((job, until)) = tasks.pop_front()
                {
                    output.write(pending.path(), size, job)?;
                    written = until;
                }
                let next = frames.last().map(|(pic, _)| pic.clone());
                let task = Task::start(std::mem::take(&mut frames), boundary, size, fps)?;
                boundary = next;
                tasks.push_back((task, slot));
            }
            let now = (0.65 * slot as f64 + 0.35 * written as f64) / count as f64;
            if now - last >= 0.005 {
                if !progress(now) {
                    return Err(stopped());
                }
                last = now;
            }
        }
        done += part.seconds();
    }
    for (job, until) in tasks {
        output.write(pending.path(), size, job)?;
        if !progress(0.65 + 0.35 * until as f64 / count as f64) {
            return Err(stopped());
        }
    }
    let bytes = output.finish()?;
    pending.publish()?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_samples_keep_exact_time_and_only_publish_after_stop() {
        let folder = std::env::temp_dir().join(format!("gif-live-{}-{}", std::process::id(), replay_core::files::unix_ms()));
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("показ.gif");
        let (w, h) = (129, 71);
        let red = [0u8, 0, 252, 255].repeat((w * h) as usize);
        let blue = [251u8, 0, 0, 0].repeat((w * h) as usize);
        let open = || GifWriter::new(&path, (w, h), 12).unwrap();
        {
            let mut cancelled = open();
            assert!(cancelled.push(0, &red[..24]).is_err());
            assert!(cancelled.push(5, &red).is_err());
            for n in 0..54 {
                cancelled.push(n, &red).unwrap();
            }
            assert!(!path.exists());
        }
        assert_eq!(folder.read_dir().unwrap().count(), 0);
        let mut gif = open();
        gif.push(0, &red).unwrap();
        assert!(gif.push(0, &blue).is_err());
        for n in 17..73 {
            gif.push(n, if n < 64 { &blue } else { &red }).unwrap();
        }
        gif.finish(79).unwrap();
        let mut opt = ::gif::DecodeOptions::new();
        opt.set_color_output(::gif::ColorOutput::RGBA);
        let mut reader = opt.read_info(File::open(&path).unwrap()).unwrap();
        let mut t = 0u16;
        let mut seen = vec![];
        while let Some(frame) = reader.read_next_frame().unwrap() {
            if frame.buffer[3] != 0 {
                seen.push((t, frame.buffer[0] > frame.buffer[2]));
            }
            t += frame.delay;
        }
        assert_eq!(seen, vec![(0, true), (142, false), (533, true)]);
        assert_eq!(t, 658);
        drop(reader);
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(folder).unwrap();
    }
    #[test]
    fn rounding_never_accumulates_over_a_minute() {
        for rate in [5, 10, 12, 15, 20, 24, 25, 30, 60] {
            let mut time = 0;
            for n in 0..rate as u64 * 60 {
                time += u64::from(delay(n, rate));
                assert!((time as f64 - (n + 1) as f64 * 100. / rate as f64).abs() <= 0.501);
            }
            assert_eq!(time, 6000);
        }
    }
}
