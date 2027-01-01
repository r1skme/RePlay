//! Pictures and sound for the editor and the library.

use crate::encode::RATE;
use crate::export::Tempo;
use crate::sys::*;
use crate::*;
use std::path::Path;

/// Presses HDR pictures into what an ordinary screen shows, the same way the recorder does.
pub(crate) struct Tone {
    linear: [f32; 256],
    curve: Vec<u8>,
}

impl Tone {
    pub(crate) fn new() -> Self {
        let linear = std::array::from_fn(|n| {
            let p = (n as f32 / 255.0).powf(1.0 / 78.84375);
            let nits = 10_000.0 * ((p - 0.8359375).max(0.0) / (18.8515625 - 18.6875 * p)).powf(1.0 / 0.1593017578125);
            // Paper is this bright in most videos.
            nits / 203.0
        });
        let curve = (0..1024)
            .map(|n| {
                let x = (n as f32 / 1023.0).powi(2);
                let y = if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
                (y * 255.0 + 0.5) as u8
            })
            .collect();
        Tone { linear, curve }
    }

    /// BGRA in BT.2020 with the PQ curve becomes sRGB.
    pub(crate) fn run(&self, pixels: &mut [u8]) {
        for p in pixels.chunks_exact_mut(4) {
            let (b, g, r) = (self.linear[p[0] as usize], self.linear[p[1] as usize], self.linear[p[2] as usize]);
            let c = [-0.018151 * r - 0.100579 * g + 1.118730 * b, -0.124550 * r + 1.132900 * g - 0.008349 * b, 1.660491 * r - 0.587641 * g - 0.072850 * b];
            let most = c[0].max(c[1]).max(c[2]);
            const KNEE: f32 = 0.8;
            let scale = if most > KNEE { (KNEE + (1.0 - KNEE) * (1.0 - (-(most - KNEE) / 0.6).exp())) / most } else { 1.0 };
            for (to, x) in p.iter_mut().zip(c) {
                *to = self.curve[((x * scale).clamp(0.0, 1.0).sqrt() * 1023.0) as usize];
            }
        }
    }
}

/// Turns pictures of a video into BGRA of another size.
pub struct ToScreen {
    f: &'static Filters,
    ctx: *mut SwsContext,
    made_for: (i32, i32, i32),
    pub size: (u32, u32),
    tone: Option<Tone>,
}

unsafe impl Send for ToScreen {}

impl ToScreen {
    pub fn new(size: (u32, u32)) -> Result<Self> {
        Ok(ToScreen { f: filters()?, ctx: std::ptr::null_mut(), made_for: (0, 0, 0), size, tone: None })
    }

    pub fn convert(&mut self, frame: &Frame) -> Result<Vec<u8>> {
        let frame = download(frame)?;
        let s = frame.get();
        let (w, h) = (self.size.0 as i32, self.size.1 as i32);
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        unsafe {
            if self.made_for != (s.width, s.height, s.format) {
                (self.f.sws_freeContext)(self.ctx);
                let flags = if w * 2 < s.width { SWS_AREA } else { SWS_BILINEAR };
                self.ctx = (self.f.sws_getContext)(
                    s.width,
                    s.height,
                    s.format,
                    w,
                    h,
                    AV_PIX_FMT_BGRA,
                    flags as i32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                );
                if self.ctx.is_null() {
                    return Err(Error::new("this kind of picture can't be scaled"));
                }
                let wide = s.colorspace == AVCOL_SPC_BT2020_NCL;
                let from = (self.f.sws_getCoefficients)(if wide { SWS_CS_BT2020 } else { SWS_CS_ITU709 } as i32);
                let to = (self.f.sws_getCoefficients)(SWS_CS_ITU709 as i32);
                (self.f.sws_setColorspaceDetails)(self.ctx, from, (s.color_range == AVCOL_RANGE_JPEG) as i32, to, 1, 0, 1 << 16, 1 << 16);
                self.made_for = (s.width, s.height, s.format);
                self.tone = (s.color_trc == AVCOL_TRC_SMPTE2084).then(Tone::new);
            }
            let to = [pixels.as_mut_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()];
            (self.f.sws_scale)(self.ctx, s.data.as_ptr() as *const *const u8, s.linesize.as_ptr(), 0, s.height, to.as_ptr(), [w * 4, 0, 0, 0].as_ptr());
        }
        if let Some(t) = &self.tone {
            t.run(&mut pixels);
        }
        Ok(pixels)
    }
}

impl Drop for ToScreen {
    fn drop(&mut self) {
        unsafe { (self.f.sws_freeContext)(self.ctx) };
    }
}

/// The largest even size of this shape that fits into a box.
pub fn fit_into(shape: (u32, u32), most: (u32, u32)) -> (u32, u32) {
    let scale = (most.0 as f64 / shape.0.max(1) as f64).min(most.1 as f64 / shape.1.max(1) as f64).min(1.0);
    let even = |x: u32| ((x as f64 * scale / 2.0).round() as u32 * 2).max(2);
    (even(shape.0), even(shape.1))
}

/// A picture for the screen.
pub struct Shown {
    pub time: f64,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Plays and searches one clip.
pub struct Preview {
    reader: Reader,
    decoder: VideoDecoder,
    to: ToScreen,
    held: Option<(Frame, f64)>,
    pending: Option<(Frame, f64)>,
    ended: bool,
}

unsafe impl Send for Preview {}

impl Preview {
    /// `device` is an `ID3D11Device` whose card decodes, if it can.
    pub fn open(path: &Path, device: Option<*mut c_void>, most: (u32, u32)) -> Result<Self> {
        Self::open_threads(path, device, most, 0)
    }

    pub(crate) fn open_threads(path: &Path, device: Option<*mut c_void>, most: (u32, u32), threads: u32) -> Result<Self> {
        let mut reader = Reader::open(path)?;
        let video = reader.video.ok_or(Error::new(replay_core::tr("В этом файле нет видео", "There is no video in this file")))?;
        reader.select(&[video]);
        let decoder = match device.map(|d| VideoDecoder::open(&reader, Some(d), 0)) {
            Some(Ok(d)) => d,
            _ => VideoDecoder::open(&reader, None, threads)?,
        };
        let size = fit_into((reader.info().width, reader.info().height), most);
        Ok(Preview { reader, decoder, to: ToScreen::new(size)?, held: None, pending: None, ended: false })
    }

    pub fn info(&self) -> &Info {
        self.reader.info()
    }

    /// Another size for the pictures from now on.
    pub fn resize(&mut self, most: (u32, u32)) -> Result<()> {
        let size = fit_into((self.info().width, self.info().height), most);
        if size != self.to.size {
            self.to = ToScreen::new(size)?;
        }
        Ok(())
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
                // A damaged picture is skipped.
                Some(p) => drop(self.decoder.send(&p)),
                None => {
                    self.ended = true;
                    self.decoder.finish();
                }
            }
        }
    }

    fn seek(&mut self, t: f64) -> Result<()> {
        self.reader.seek(t)?;
        self.decoder.flush();
        (self.held, self.pending, self.ended) = (None, None, false);
        Ok(())
    }

    pub(crate) fn show(&mut self) -> Result<Option<Shown>> {
        let Some((f, time)) = &self.held else { return Ok(None) };
        let pixels = self.to.convert(f)?;
        Ok(Some(Shown { time: *time, width: self.to.size.0, height: self.to.size.1, pixels }))
    }

    /// The keyframe before `t`. Quick enough for dragging.
    pub fn near(&mut self, t: f64) -> Result<Option<Shown>> {
        self.seek(t)?;
        self.held = self.decode()?;
        self.show()
    }

    /// Exactly the picture that is on the screen at `t`. Gives up with None when `alive` says so.
    pub fn at(&mut self, t: f64, alive: &mut dyn FnMut() -> bool) -> Result<Option<Shown>> {
        if self.prepare_at(t, alive)?.is_none() {
            return Ok(None);
        }
        self.show()
    }

    pub(crate) fn prepare_at(&mut self, t: f64, alive: &mut dyn FnMut() -> bool) -> Result<Option<f64>> {
        // The times in files are rounded.
        let t = t + 0.0008;
        if self.held.as_ref().is_none_or(|h| h.1 > t || t - h.1 > 1.0) {
            self.seek(t)?;
        }
        loop {
            if self.pending.is_none() {
                self.pending = self.decode()?;
            }
            match &self.pending {
                Some((_, time)) if *time <= t || self.held.is_none() => self.held = self.pending.take(),
                _ => break,
            }
            if !alive() {
                return Ok(None);
            }
        }
        Ok(self.held.as_ref().map(|(_, when)| *when))
    }

    /// The picture after the last one, or None at the end.
    pub fn next(&mut self) -> Result<Option<Shown>> {
        match self.pending.take().map_or_else(|| self.decode(), |p| Ok(Some(p)))? {
            Some(f) => {
                self.held = Some(f);
                self.show()
            }
            None => Ok(None),
        }
    }
}

/// The sound of a part as it will be in the montage: mixed, and faster or slower.
pub struct PartSound {
    source: Option<SoundSource>,
    tempo: Option<Tempo>,
    speed: f64,
    ready: Vec<f32>,
    remaining: usize,
    finished: bool,
}

impl PartSound {
    pub fn part(p: &crate::Part, time: f64, gains: &[f32]) -> Result<Self> {
        if p.hold.is_none() {
            return Self::section(&p.path, time, p.to, p.speed, gains);
        }
        // Leave all original soundtracks silent through a still. The
        // timeline mixer may still add narration and background audio.
        Ok(Self { source: None, tempo: None, speed: 1., ready: Vec::new(), remaining: 0, finished: true })
    }

    /// Begins at `from`, in seconds of the clip.
    pub fn open(path: &Path, from: f64, speed: f64, gains: &[f32]) -> Result<Self> {
        Self::section(path, from, f64::INFINITY, speed, gains)
    }

    /// Preview only the selected source samples, including at non-unit speeds.
    pub fn section(path: &Path, from: f64, to: f64, speed: f64, gains: &[f32]) -> Result<Self> {
        let remaining = ((to - from).max(0.) * RATE as f64).round() as usize;
        // Silent tracks are opened as well, because somebody may turn them up.
        // A default mix may have only one non-zero gain. Keep its isolated
        // sources available so a slider can unmute them during playback.
        let tracks = Reader::open(path)?.sound.len();
        let audible = vec![1.0; tracks];
        let mut source = SoundSource::open(path, &audible)?;
        source.set_gains(gains);
        source.seek(from)?;
        let tempo = if speed == 1.0 { None } else { Some(Tempo::new(filters()?, speed)?) };
        Ok(PartSound { source: Some(source), tempo, speed, ready: Vec::new(), remaining, finished: false })
    }

    pub fn set_gains(&mut self, gains: &[f32]) {
        if let Some(source) = &mut self.source {
            source.set_gains(gains);
        }
    }

    /// Adds `count` samples to `out`.
    pub fn next(&mut self, count: usize, out: &mut Vec<f32>) -> Result<()> {
        let Some(source) = &mut self.source else {
            out.resize(out.len() + count * 2, 0.);
            return Ok(());
        };
        let Some(tempo) = &mut self.tempo else {
            let n = count.min(self.remaining);
            self.remaining -= n;
            if n > 0 {
                source.next(n, out)?;
            }
            out.resize(out.len() + (count - n) * 2, 0.);
            return Ok(());
        };
        // The filter keeps some of it for itself at first.
        for _ in 0..64 {
            if self.ready.len() >= count * 2 || self.finished {
                break;
            }
            let mut raw = Vec::new();
            let n = ((count as f64 * self.speed) as usize).max(512).min(self.remaining);
            if n > 0 {
                source.next(n, &mut raw)?;
                tempo.run(&raw, &mut self.ready)?;
                self.remaining -= n;
            }
            if self.remaining == 0 {
                tempo.finish(&mut self.ready)?;
                self.finished = true;
            }
        }
        self.ready.resize(self.ready.len().max(count * 2), 0.0);
        out.extend(self.ready.drain(..count * 2));
        Ok(())
    }
}

/// How loud a sound track is over time, for drawing: 0 to 255, `per_second` values each second.
pub fn peaks(path: &Path, track: usize, per_second: u32, alive: &mut dyn FnMut() -> bool) -> Result<Vec<u8>> {
    waveform(path, track, per_second, None, alive)
}

/// A bounded, seekable section of an audio timeline. The first value
/// corresponds to the requested second, even if decoding needs preroll.
pub fn peaks_range(path: &Path, track: usize, per_second: u32, from: u32, seconds: u32, alive: &mut dyn FnMut() -> bool) -> Result<Vec<u8>> {
    waveform(path, track, per_second, Some((from, seconds)), alive)
}

fn waveform(path: &Path, track: usize, per_second: u32, range: Option<(u32, u32)>, alive: &mut dyn FnMut() -> bool) -> Result<Vec<u8>> {
    if !alive() {
        return Ok(Vec::new());
    }
    let mut r = Reader::open(path)?;
    let Some(stream) = r.sound.get(track).copied() else { return Ok(Vec::new()) };
    r.select(&[stream]);
    let rate = per_second.clamp(1, 1000) as i64;
    let (begin, span) = range.unwrap_or((0, u32::MAX));
    let start = begin as f64;
    let available = (r.info().seconds - start).max(0.);
    let seconds = if range.is_some() && crate::dub::unindexed(path) { span as f64 } else { available.min(span as f64) };
    if seconds <= 0. || !seconds.is_finite() {
        return Ok(Vec::new());
    }
    let entries = seconds * rate as f64;
    if entries > 16_000_000. {
        return Err(Error::new("waveform exceeds the sample limit"));
    }
    let n = if range.is_some() { entries.ceil() as usize } else { entries as usize + 1 };
    let mut list = vec![0; n];
    let mut d = SoundDecoder::open(&r, stream)?;
    if begin > 0 {
        r.seek((start - 0.25).max(0.))?;
    }
    let mut count = 0;
    while let Some(p) = r.read()? {
        if p.time > start + seconds + 0.05 {
            break;
        }
        d.decode(&p, |t, samples| {
            let first = ((t - start) * RATE as f64).round() as i64;
            for (i, s) in samples.chunks_exact(2).enumerate() {
                let sample = first + i as i64;
                if sample < 0 {
                    continue;
                }
                let at = sample.saturating_mul(rate) / RATE as i64;
                let Some(bin) = list.get_mut(at as usize) else {
                    break;
                };
                *bin = (*bin).max((s[0].abs().max(s[1].abs()).min(1.) * 255.) as u8);
            }
        })?;
        count += 1;
        if count % 32 == 0 && !alive() {
            return Ok(Vec::new());
        }
    }
    Ok(list)
}

/// Frame accurate thumbnails for close-up timeline views. A single CPU
/// decoder per worker avoids oversubscribing the recorder or the GPU.
pub fn detail_thumbnail(path: &Path, seconds: f64, width: u32, alive: &mut dyn FnMut() -> bool) -> Result<Option<Shown>> {
    let mut reader = Reader::open(path)?;
    let Some(video) = reader.video else { return Err(Error::new("no video in this file")) };
    reader.select(&[video]);
    let decoder = VideoDecoder::open(&reader, None, 1)?;
    let size = fit_into((reader.info().width, reader.info().height), (width.clamp(2, 1024), 1024));
    let mut preview = Preview { reader, decoder, to: ToScreen::new(size)?, held: None, pending: None, ended: false };
    let last = (preview.info().seconds - 0.0001).max(0.);
    preview.at(seconds.clamp(0., last), alive)
}

/// One picture of a clip as BGRA, for thumbnails.
pub fn thumbnail(path: &Path, seconds: f64, width: u32) -> Result<(u32, u32, Vec<u8>)> {
    let mut reader = Reader::open(path)?;
    let video = reader.video.ok_or(Error::new("no video in this file"))?;
    let at = seconds.clamp(0., (reader.info().seconds - 1. / reader.info().rate().max(1.)).max(0.));
    reader.select(&[video]);
    reader.seek(at)?;
    let mut decoder = VideoDecoder::open(&reader, None, 1)?;
    let frame = loop {
        if let Some((f, _)) = decoder.receive()? {
            break f;
        }
        match reader.read()? {
            Some(p) => decoder.send(&p)?,
            None => {
                decoder.finish();
                break decoder.receive()?.ok_or(Error::new("no picture"))?.0;
            }
        }
    };
    let size = fit_into((frame.get().width as u32, frame.get().height as u32), (width.clamp(2, 2048), 2048));
    Ok((size.0, size.1, ToScreen::new(size)?.convert(&frame)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hdr_becomes_ordinary() {
        let t = Tone::new();
        // PQ for 203 nits is 0.58, which is paper white. Black stays black, and ten times the light is hardly brighter.
        let mut p = [0u8, 0, 0, 255, 148, 148, 148, 255, 209, 209, 209, 255, 90, 90, 90, 255];
        t.run(&mut p);
        println!("  > {p:?}");
        assert_eq!(p[0], 0);
        assert!((225..=250).contains(&p[4]), "{}", p[4]);
        assert!(p[8] > p[4] && p[8] >= 250);
        assert!(p[12] > 60 && p[12] < 150 && p[12].abs_diff(p[14]) < 2);
    }

    #[test]
    fn previews_keep_the_shape() {
        assert_eq!(fit_into((2560, 1440), (1000, 1000)), (1000, 562));
        assert_eq!(fit_into((640, 360), (1000, 1000)), (640, 360));
        assert_eq!(fit_into((1080, 1920), (320, u32::MAX)), (320, 568));
    }
}
