//! Films: one thread takes pictures, one feeds the encoder, one listens.

mod rate;
use crate::capture::{Got, Options, Signal, Source, Wanted};
use crate::gpu::{Converter, Gpu, now};
use crate::sound::{self, Live};
use crate::store::{Msg, Owned};
use replay_av::{Frame, Pictures, SoundEncoder, VideoEncoder, Wish};
use replay_core::config::{Config, Fit, Hdr, Size};
use replay_core::pacer::{Pacer, Take};
use replay_core::ring::Format;
use replay_core::{SECOND, files, log};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

#[derive(Default, Debug)]
pub struct Stats {
    /// Single snapshot, even if a mode change coincides with a status request.
    display: AtomicU64,
    force_keyframe: AtomicBool,
    pub sampling: AtomicU32,
    pub saturated: AtomicBool,
    pub fresh: AtomicU64,
    pub repeated: AtomicU64,
    pub lost: AtomicU64,
    pub total: AtomicU64,
    pub bytes: AtomicU64,
    /// New pictures in the last second, times ten.
    pub rate: AtomicU32,
    /// Megabits in the last second, times ten.
    pub mbits: AtomicU32,
}

impl Stats {
    fn refresh(&self,source:&Source){
        let (w,h)=source.size();
        let code=u64::from(source.name()=="DXGI")<<63 | (w as u64)<<32 | h as u64;
        if self.display.load(Ordering::Relaxed)!=code{
            self.display.store(code,Ordering::Relaxed);
        }
    }
    pub fn source(&self)->(&'static str,(u32,u32)){
        let code=self.display.load(Ordering::Relaxed);
        let api=if code>>63!=0{"DXGI"}else{"WGC"};
        (api,((code>>32)as u32&0x7fff_ffff,code as u32))
    }
}

/// Why a session ended without being asked to.
#[derive(Debug, Clone, PartialEq)]
pub enum End {
    /// The screen changed. Just start again.
    Changed,
    /// The encoder can't keep up with these settings.
    Slow,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct About {
    pub source: String,

    pub encoder: String,
    pub hardware: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub card: String,
    pub bits: i64,
    /// What people should know, such as a smaller picture than they wanted.
    pub note: Option<Note>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Note {
    Software,
    Smaller,
    OtherCodec,
}

pub struct Session {
    stop: Arc<Signal>,
    threads: Vec<JoinHandle<()>>,
    pub about: About,
    pub stats: Arc<Stats>,
    pub wanted: Wanted,
    end: Arc<Mutex<Option<End>>>,
}

/// Allow a late texture to arrive, while limiting the burst of duplicates
/// required when motion resumes. Tutorial mouse samples use a tighter clock.
fn patience(constant: bool, guide: bool, fps: f64) -> i64 {
    if !constant { return SECOND; }
    let maximum = if guide { SECOND / 300 } else { SECOND / 50 };
    ((SECOND as f64 * 2.0 / fps.max(1.)) as i64).min(maximum)
}

/// The size of the video for a source.
pub fn video_size(source: (u32, u32), wish: Size) -> (u32, u32) {
    let (w, h) = (source.0.max(2) as u64, source.1.max(2) as u64);
    let even = |x: u64| (x as u32).max(2) & !1;
    match wish {
        Size::Native => (even(w), even(h)),
        // Standing pictures are measured by their width.
        Size::Height(s) if w >= h => (even((s as u64 * w + h / 2) / h), even(s as u64)),
        Size::Height(s) => (even(s as u64), even((s as u64 * h + w / 2) / w)),
        Size::Exact(w, h) => (even(w as u64), even(h as u64)),
    }
}

fn shrink((w, h): (u32, u32), longest: u32) -> (u32, u32) {
    let most = w.max(h);
    if most <= longest { (w, h) } else { (((w as u64 * longest as u64 / most as u64) as u32) & !1, ((h as u64 * longest as u64 / most as u64) as u32) & !1) }
}

struct Job {
    picture: Frame,
    pointer: Option<replay_core::guide::Trace>,
    slot: i64,
}

impl Session {
    /// `faster` makes the encoder work less per picture, after it was too slow.
    pub fn start(c: &Config, wanted: Wanted, game: &str, faster: u32, store: Sender<Msg>, live: Arc<Live>) -> Result<Self, String> {
        let _coordinates=crate::gpu::physical_pixels();
        let text = |step: &'static str| move |e: windows::core::Error| format!("{step}: {} ({:#010x})", e.message(), e.code().0);
        let gpu = Gpu::open(wanted.monitor()).map_err(text("Direct3D"))?;
        if c.video.priority {
            gpu.hurry();
        }
        let v = &c.video;
        let options = Options { method: v.method, cursor: v.cursor && !v.guide, fps: v.fps as f64, hdr: true };
        let source = Source::open(&gpu, wanted, &options).map_err(text("screen"))?;
        let hdr = v.hdr == Hdr::Hdr10 && source.look().linear;
        let native = video_size(source.size(), v.size);
        let mut wish = Wish {
            width: native.0,
            height: native.1,
            fps: (v.fps, 1),
            codec: v.codec,
            quality: v.quality,
            mbps: v.mbps,
            ten_bit: v.ten_bit,
            hdr,
            vendor: gpu.vendor,
            only: v.encoder.clone(),
            faster,
            ..Default::default()
        };
        let mut note = None;
        let encoder = loop {
            // Nobody knows for sure what a chip can do, so the full size is simply tried first.
            use windows::core::Interface;
            let opened = if gpu.software { VideoEncoder::open_named("h264_mf", replay_core::ring::Codec::H264, &wish, None) } else { VideoEncoder::open(&wish, gpu.device.as_raw()) };
            let longest = wish.width.max(wish.height);
            match opened {
                // A processor can't encode 4K, but a chip may take it in a smaller size.
                Ok(e) if e.hardware || longest <= 4096 || gpu.software => break e,
                Ok(_) | Err(_) if longest > 4096 => {
                    let size = shrink((wish.width, wish.height), if longest > 8192 { 8192 } else { 4096 });
                    (wish.width, wish.height) = size;
                    note = Some(Note::Smaller);
                    log!("Trying {}x{} instead.", size.0, size.1);
                }
                Ok(e) => break e,
                // Many cards only take ordinary colours in some formats.
                Err(e) if wish.hdr || wish.ten_bit => {
                    log!("{e}. Trying 8 bit.");
                    (wish.hdr, wish.ten_bit) = (false, false);
                    note = Some(Note::OtherCodec);
                }
                Err(e) => return Err(e.to_string()),
            }
        };
        let hdr = wish.hdr;
        if !encoder.hardware {
            note = Some(Note::Software);
        }
        let size = (wish.width, wish.height);
        let converter = Converter::new(&gpu, size, v.fit == Fit::Stretch, encoder.ten_bit(), hdr, !encoder.hardware).map_err(text("shaders"))?;

        let titles = sound::titles(&c.audio);
        let sounds: Vec<SoundEncoder> = titles.iter().map(|_| SoundEncoder::open(c.audio.codec, c.audio.kbps, 0)).collect::<Result<_, _>>().map_err(|e| e.to_string())?;
        let streams = sounds.iter().zip(&titles).map(|(s, t)| s.stream(t)).collect::<Vec<_>>();

        let about = About {
            source: source.name().into(),

            encoder: encoder.name.clone(),
            hardware: encoder.hardware,
            width: size.0,
            height: size.1,
            fps: v.fps,
            card: gpu.name.clone(),
            bits: wish.limit(encoder.codec),
            note,
        };
        log!("Recording {}x{} at {} FPS with {} on {} ({}), {} sound tracks", size.0, size.1, v.fps, about.encoder, about.card, about.source, titles.len());

        let _ = store.send(Msg::Start);
        let stop = Arc::new(Signal::new(true).map_err(text("event"))?);
        let stats = Arc::new(Stats::default());
        stats.refresh(&source);
        stats.sampling.store(v.fps,Ordering::Relaxed);
        let hz=crate::gpu::info(wanted.monitor()).map_or(0,|(_,name,_)|crate::gpu::refresh_of(&name));
        let end = Arc::new(Mutex::new(None));
        let start = now();
        let began = files::unix_ms();
        // A short hiccup of the encoder may not cost pictures, but every one waiting here takes memory of the card.
        let (send, receive) = sync_channel((v.fps as usize / 20).clamp(8, 24));
        let mut threads = Vec::new();

        let finish = |end: &Arc<Mutex<Option<End>>>, stop: &Arc<Signal>| {
            let (end, stop) = (end.clone(), stop.clone());
            move |why: End| {
                end.lock().unwrap().get_or_insert(why);
                stop.set();
            }
        };
        let guide = v.guide.then(|| crate::cursor::Guide::new(wanted,size,v.fit == Fit::Stretch));
        let film = Film { rate:rate::Rate::new(start,v.fps,hz), live:live.clone(),guide, source, wanted, options, converter, pacer: Pacer::new(v.fps, 1, start), gpu, constant: v.constant || v.guide, last: None, pending: false, send, stats: stats.clone(), pictures: encoder.pictures() };
        let (s, done) = (stop.clone(), finish(&end, &stop));
        threads.push(spawn("film", move || {
            let _coordinates=crate::gpu::physical_pixels();
            let _com = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
            let _class = crate::task_class("Capture");
            if let Some(why) = film.run(&s) {
                done(why);
            }
        })?);
        let (s, done, st, game) = (store.clone(), finish(&end, &stop), stats.clone(), game.to_string());
        threads.push(spawn("encode", move || {
            let _com = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
            let _class = crate::task_class("Capture");
            let format = Format { streams, began, game };
            if let Err(e) = encode(encoder, receive, format, start, &s, &st) {
                done(End::Failed(e.to_string()));
            }
        })?);
        if !sounds.is_empty() {
            let (s, audio) = (stop.clone(), c.audio.clone());
            let selected=match c.video.target {replay_core::config::Target::Window(id)=>Some(id),_=>None};
            threads.push(spawn("sound", move || {
                sound::run(&audio, selected,sounds, start, &s, &live, |n, p| {
                    let _ = store.send(Msg::Packet(Owned { pointer: None, stream: n as u8 + 1, key: true, pts: p.pts, dts: p.dts, data: p.data.to_vec() }));
                });
            })?);
        }
        Ok(Session { stop, threads, about, stats, wanted, end })
    }

    /// Give the next recording a decodable start without waiting for the
    /// regular GOP boundary. Also used immediately after unpausing.
    pub fn keyframe(&self) {
        self.stats.force_keyframe.store(true, Ordering::Release);
    }

    pub fn ended(&self) -> Option<End> {
        self.end.lock().unwrap().clone()
    }

    pub fn stop(&mut self) {
        self.stop.set();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> Result<JoinHandle<()>, String> {
    std::thread::Builder::new().name(name.into()).spawn(work).map_err(|e| e.to_string())
}

struct Film {
    rate:rate::Rate,
    live: Arc<Live>,
    guide: Option<crate::cursor::Guide>,
    source: Source,
    wanted: Wanted,
    options: Options,
    converter: Converter,
    pacer: Pacer,
    gpu: Gpu,
    constant: bool,
    last: Option<Frame>,
    /// The source has a picture that came too early for its slot and may be the last for a while.
    pending: bool,
    send: SyncSender<Job>,
    stats: Arc<Stats>,
    pictures: Pictures,
}

impl Film {
    fn run(mut self, stop: &Signal) -> Option<End> {
        // A tutorial needs samples even while the desktop is still.
        let mut grace = patience(self.constant,self.guide.is_some(),self.options.fps);
        let (mut second, mut fresh, mut bytes) = (now() + SECOND, 0u64, 0u64);
        loop {
            if stop.is_set() {
                return None;
            }
            let mut until = self.pacer.deadline(grace);
            if let Some(guide)=self.guide.as_mut(){
                let enabled=!self.live.guide_off.load(Ordering::Relaxed);
                until=guide.deadline(&self.source.look(),now(),enabled,until);
            }
            let result = match self.source.wait(self.pacer.earliest(), until, stop) {
                Ok(Got::New(t)) => match self.pacer.offer(t) {
                    Take::Early if self.source.keeps() => {
                        self.pending = true;
                        Ok(())
                    }
                    // Windows takes this picture away again, and it may be the last one for a long time.
                    Take::Early => self.render(),
                    Take::Slot { slot, missing } => {
                        if self.constant {
                            self.repeat(slot - missing..slot);
                        }
                        self.take(slot)
                    }
                    Take::Gap => return Some(End::Changed),
                },
                Ok(Got::Nothing) => {
                    let t = now();
                    if self.pacer.gap(t) { return Some(End::Changed); }
                    let mut slots = self.pacer.fill(t, grace);
                    if !self.constant && !slots.is_empty() {
                        slots = slots.end - 1..slots.end;
                    }
                    let mut done = Ok(());
                    if self.pending
                        && let Some(first) = slots.next()
                    {
                        done = self.take(first);
                    }
                    self.repeat(slots);
                    done
                }
                Ok(Got::Changed) => {
                    if !self.reopen(stop) {
                        return Some(End::Changed);
                    }
                    Ok(())
                }
                Err(e) => Err(e),
            };
            if let Err(e) = result {
                let gone = unsafe { self.gpu.device.GetDeviceRemovedReason() };
                let why = gone.err().map_or(String::new(), |r| format!(", the graphics card was reset: {}", r.message()));
                return Some(End::Failed(format!("{} ({:#010x}){why}", e.message(), e.code().0)));
            }
            self.stats.refresh(&self.source);
            let t = now();
            if t >= second {
                let (f, b) = (self.stats.fresh.load(Ordering::Relaxed), self.stats.bytes.load(Ordering::Relaxed));
                let passed = (t - second + SECOND) as f64 / SECOND as f64;
                self.stats.rate.store(((f - fresh) as f64 * 10.0 / passed) as u32, Ordering::Relaxed);
                self.stats.mbits.store(((b - bytes) as f64 * 8e-5 / passed) as u32, Ordering::Relaxed);
                (second, fresh, bytes) = (t + SECOND, f, b);
                let (l, n) = (self.stats.lost.load(Ordering::Relaxed), self.stats.total.load(Ordering::Relaxed));
                if let Some(rate)=self.rate.observe(&mut self.pacer,n,l,passed){
                    if rate==0 {
                        self.stats.saturated.store(true,Ordering::Relaxed);
                    }else{
                        log!("Encoder saturation ({l} of {n} dropped), adjusting capture to {rate} FPS in the existing time base.");
                        grace=patience(self.constant,self.guide.is_some(),rate as f64);
                        self.stats.sampling.store(rate,Ordering::Relaxed);
                    }
                }
            }
        }
    }

    /// The screen has another size now, for example because a game started. The video keeps its own size, so neither the
    /// replay nor a recording is torn apart.
    fn reopen(&mut self, stop: &Signal) -> bool {
        let begin = now();
        self.source.release_duplication();
        self.pending = false;
        while !stop.is_set() && now() - begin < 3 * SECOND {
            match Source::open(&self.gpu, self.wanted, &self.options) {
                Ok(s) => {
                    log!("The picture is {:?} now.", s.size());
                    self.source = s;
                    return true;
                }
                Err(_) if matches!(self.wanted, Wanted::Window(_)|Wanted::Region(..)) => return false,
                // Windows needs a moment to change the mode.
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(150)),
            }
        }
        false
    }

    /// Converts the picture of the source and sends it on.
    fn take(&mut self, slot: i64) -> windows::core::Result<()> {
        self.pending = false;
        self.render()?;
        if let Some(f) = self.last.clone() {
            self.send(f, slot);
        }
        Ok(())
    }

    /// Makes the picture of the source the newest one.
    fn render(&mut self) -> windows::core::Result<()> {
        let Some(picture) = self.source.picture().cloned() else { return Ok(()) };
        let mut frame = self.pictures.next().map_err(|e| windows::core::Error::new(windows::Win32::Foundation::E_OUTOFMEMORY, e.text))?;
        let look = self.source.look();
        self.converter.convert(&picture, &look, self.source.pointer(), &mut frame)?;
        self.stats.fresh.fetch_add(1, Ordering::Relaxed);
        self.last = Some(frame);
        Ok(())
    }
    fn repeat(&mut self, slots: std::ops::Range<i64>) {
        for slot in slots {
            if let Some(f) = self.last.clone() {
                self.stats.repeated.fetch_add(1, Ordering::Relaxed);
                self.send(f, slot);
            }
        }
    }

    fn send(&mut self, picture: Frame, slot: i64) {
        let at=self.pacer.time_of(slot);
        let slot=self.rate.pts(&self.pacer,slot);
        self.stats.total.fetch_add(1, Ordering::Relaxed);
        // Waiting here would only make the next pictures late too.
        let pointer = self.guide.as_ref().map(|g| {
            if self.live.guide_off.load(Ordering::Relaxed) {
                replay_core::guide::Trace::default()
            } else {
                g.trace(at)
            }
        });
        if let Err(TrySendError::Full(_)) = self.send.try_send(Job { picture, pointer, slot }) {
            self.stats.lost.fetch_add(1, Ordering::Relaxed);
        }else if let Some(guide)=self.guide.as_mut(){guide.sent(at);}
    }
}

fn encode(mut encoder: VideoEncoder, receive: Receiver<Job>, format: Format, start: i64, store: &Sender<Msg>, stats: &Stats) -> replay_av::Result<()> {
    let mut format = Some(format);
    let mut first = true;
    let mut previous_key=0;
    let max_distance=(encoder.wish.fps.0 as f64/encoder.wish.fps.1.max(1) as f64*encoder.wish.gop as f64).round().max(1.) as i64;
    type Points = std::collections::VecDeque<(i64,replay_core::guide::Trace)>;
    let mut pointers = Points::new();
    let mut packets = Vec::with_capacity(4);
    let mut collect = |encoder: &mut VideoEncoder, format: &mut Option<Format>, pointers: &mut Points| {
        encoder.receive(|o| {
            // Match presentation time, including dropped frames and encoder latency.
            let pointer = pointers.iter().position(|(t,_)| *t == o.pts).and_then(|n| pointers.remove(n)).map(|(_,p)|p);
            packets.push(Owned { pointer, stream: 0, key: o.key, pts: o.pts, dts: o.dts, data: o.data.to_vec() });
        })?;
        for p in packets.drain(..) {
            if let Some(mut f) = format.take_if(|_| p.key) {
                f.streams.insert(0, encoder.stream(Some(&p.data)));
                let _ = store.send(Msg::Begin(f, start));
            }
            stats.bytes.fetch_add(p.data.len() as u64, Ordering::Relaxed);
            let _ = store.send(Msg::Packet(p));
        }
        Ok::<(), replay_av::Error>(())
    };
    for job in receive {
        // Sparse or rate-limited frames keep seeking intervals short as well.
        let key = stats.force_keyframe.swap(false, Ordering::AcqRel) || first || job.slot-previous_key>=max_distance;
        if key {previous_key=job.slot;}
        match encoder.send(&job.picture, job.slot, key) {
            Ok(()) => {}
            Err(e) if e.is_again() => {
                collect(&mut encoder, &mut format, &mut pointers)?;
                encoder.send(&job.picture, job.slot, key)?;
            }
            Err(e) => return Err(e),
        }
        if let Some(point) = job.pointer {
            if pointers.len() >= 256 { pointers.pop_front(); }
            pointers.push_back((job.slot,point));
        }
        first = false;
        drop(job);
        collect(&mut encoder, &mut format, &mut pointers)?;
    }
    encoder.finish()?;
    collect(&mut encoder, &mut format, &mut pointers)
}

/// The size a screen would be recorded in, for the settings window.
pub fn preview(c: &Config, screen: (u32, u32)) -> ((u32, u32), i64) {
    let size = video_size(screen, c.video.size);
    let w = Wish { width: size.0, height: size.1, fps: (c.video.fps, 1), codec: c.video.codec, quality: c.video.quality, mbps: c.video.mbps, ten_bit: c.video.ten_bit, ..Default::default() };
    use replay_core::config::CodecWish;
    use replay_core::ring::Codec;
    let codec = match c.video.codec {
        CodecWish::Hevc => Codec::Hevc,
        CodecWish::Av1 => Codec::Av1,
        _ if w.needs_hevc() => Codec::Hevc,
        _ => Codec::H264,
    };
    (size, w.limit(codec))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(video_size((2560, 1440), Size::Native), (2560, 1440));
        assert_eq!(video_size((3440, 1440), Size::Height(1080)), (2580, 1080));
        assert_eq!(video_size((1080, 1920), Size::Height(720)), (720, 1280));
        assert_eq!(video_size((1367, 769), Size::Native), (1366, 768));
        assert_eq!(shrink((15360, 8640), 8192), (8192, 4608));
        assert_eq!(shrink((5120, 1440), 4096), (4096, 1152));
    }
}
