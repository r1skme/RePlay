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
    force_keyframe: AtomicU64,
    idle: AtomicBool,
    wake: Option<Signal>,
    waiting: AtomicU32,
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
    pub(crate) fn idle(&self) -> bool {
        self.idle.load(Ordering::Acquire)
    }
    pub(crate) fn rest(&self, on: bool) {
        if let Some(event) = &self.wake
            && self.idle.swap(on, Ordering::AcqRel)
            && !on
        {
            event.set();
        }
    }
    fn refresh(&self, source: &Source) {
        let (w, h) = source.size();
        let code = u64::from(source.name() == "DXGI") << 63 | (w as u64) << 32 | h as u64;
        if self.display.load(Ordering::Relaxed) != code {
            self.display.store(code, Ordering::Relaxed);
        }
    }
    pub fn source(&self) -> (&'static str, (u32, u32)) {
        let code = self.display.load(Ordering::Relaxed);
        let api = if code >> 63 != 0 { "DXGI" } else { "WGC" };
        (api, ((code >> 32) as u32 & 0x7fff_ffff, code as u32))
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

/// A display has its own device, converter, encoder and file sink. The
/// group only shares the clock, audio mixer, and lifetime of the capture.
pub(crate) struct DisplayStream {
    pub wanted: Wanted,
    pub about: About,
    pub stats: Arc<Stats>,
}

struct Prepared {
    wanted: Wanted,
    options: Options,
    gpu: Gpu,
    source: Source,
    converter: Converter,
    encoder: VideoEncoder,
    output: Sender<Msg>,
    about: About,
    stats: Arc<Stats>,
    hz: u32,
}

// A manually selected display can join a session later, without opening
// its capture, shader chain, GPU device or encoder while it is idle.
struct Deferred {
    other_pixels: u64,
    output: Sender<Msg>,
    format: Format,
}
pub struct Session {
    deferred: Vec<Option<Deferred>>,
    pub(crate) other: Vec<DisplayStream>,
    origin: i64,
    stop: Arc<Signal>,
    threads: Vec<JoinHandle<()>>,
    pub about: About,
    pub stats: Arc<Stats>,
    pub wanted: Wanted,
    end: Arc<Mutex<Option<End>>>,
}

/// Allow a late texture to arrive, while limiting the burst of duplicates
/// required when motion resumes. Tutorial mouse samples use a tighter clock.
fn patience(constant: bool, guide: bool, fps: f64, depth: u32) -> i64 {
    if !constant {
        // Leave enough pictures in the pipe to bound the encoder's
        // look-behind and keep a short static take close to wall time.
        let period = (SECOND as f64 / fps.max(1.)) as i64;
        return (SECOND / 4 / i64::from(depth.max(3)) - period).max((period / 3).min(SECOND / 100));
    }
    let maximum = if guide { SECOND / 300 } else { SECOND / 50 };
    ((SECOND as f64 * 2.0 / fps.max(1.)) as i64).min(maximum)
}

/// On a still desktop the deadline decides when to wake, not the
/// timestamp of the frame. Claim every elapsed slot and send just the
/// newest one. Leaving the whole grace interval behind would submit
/// stale duplicates at full rate and cut the tail of a short video.
fn due(clock: &mut Pacer, now: i64, grace: i64, constant: bool) -> std::ops::Range<i64> {
    if constant {
        return clock.fill(now, grace);
    }
    if now < clock.deadline(grace) {
        return 0..0;
    }
    let slots = clock.fill(now, 0);
    if slots.is_empty() { slots } else { slots.end - 1..slots.end }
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

/// Estimate neighbouring video work once at startup. Use the actual
/// encoder sizes, including a requested scale and portrait displays.
fn neighbours(outputs: &[Wanted], size: Size) -> Vec<u64> {
    if outputs.len() < 2 {
        return vec![0; outputs.len()];
    }
    let monitors: Vec<_> = outputs.iter().map(Wanted::monitor).collect();
    let adapters = crate::gpu::screen_adapters(&monitors);
    load_by_adapter(&adapters, size)
}

fn load_by_adapter(displays: &[Option<((u32, i32), (u32, u32))>], size: Size) -> Vec<u64> {
    displays
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let Some((card, _)) = item else { return 0 };
            displays
                .iter()
                .enumerate()
                .filter_map(|(j, d)| {
                    let (other, source) = d.as_ref()?;
                    if i == j || card != other {
                        return None;
                    }
                    let (w, h) = video_size(*source, size);
                    Some(u64::from(w) * u64::from(h))
                })
                .sum()
        })
        .collect()
}

impl Prepared {
    fn open(c: &Config, wanted: Wanted, faster: u32, other_pixels: u64, output: Sender<Msg>, stats: Arc<Stats>) -> Result<Self, String> {
        let _coordinates = crate::gpu::physical_pixels();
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
        wish.share_adapter(other_pixels);
        let mut note = None;
        let encoder = loop {
            // Nobody knows for sure what a chip can do, so the full size is simply tried first.
            use windows::core::Interface;
            let opened = if gpu.software {
                VideoEncoder::open_named("h264_mf", replay_core::ring::Codec::H264, &wish, None)
            } else {
                VideoEncoder::open(&wish, gpu.device.as_raw())
            };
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
        stats.refresh(&source);
        stats.sampling.store(v.fps, Ordering::Relaxed);
        let hz = crate::gpu::info(wanted.monitor()).map_or(0, |(_, name, _)| crate::gpu::refresh_of(&name));
        Ok(Self { wanted, options, gpu, source, converter, encoder, output, about, stats, hz })
    }
}

pub(crate) fn display_title(n: usize, title: &str) -> String {
    let name = replay_core::tr("Экран", "Screen");
    let tag = format!("{name} {}", n + 1);
    if title.is_empty() { tag } else { format!("{tag} - {title}") }
}

impl Session {
    /// `faster` makes the encoder work less per picture, after it was too slow.
    pub fn start(c: &Config, wanted: Wanted, game: &str, faster: u32, store: Sender<Msg>, live: Arc<Live>) -> Result<Self, String> {
        Self::start_many(c, vec![(wanted, store, true)], game, faster, live)
    }

    pub(crate) fn start_many(c: &Config, outputs: Vec<(Wanted, Sender<Msg>, bool)>, game: &str, faster: u32, live: Arc<Live>) -> Result<Self, String> {
        let _coordinates = crate::gpu::physical_pixels();
        let count = outputs.len();
        if !outputs.iter().any(|x| x.2) {
            return Err(replay_core::tr("Экран не выбран", "Select a display").to_owned());
        }
        let display_list = outputs.iter().map(|(w, _, _)| *w).collect::<Vec<_>>();
        let neighbours = neighbours(&display_list, c.video.size);
        let solo = outputs.iter().filter(|x| x.2).count() == 1;
        let mut prepared = Vec::with_capacity(count);
        let mut displays = Vec::with_capacity(count);
        let mut writers = Vec::with_capacity(count);
        // Open every requested device before committing any frames.
        // A manually stopped output has only a place on the shared clock.
        for (n, (wanted, output, active)) in outputs.into_iter().enumerate() {
            let stats = Arc::new(Stats {
                wake: (count > 1).then(|| Signal::new(false)).transpose().map_err(|e| e.message())?,
                idle: AtomicBool::new(!active),
                sampling: AtomicU32::new(c.video.fps),
                ..Default::default()
            });
            writers.push((output.clone(), stats.clone()));
            let item = if active {
                Some(
                    Prepared::open(c, wanted, faster, if solo { 0 } else { neighbours[n] }, output, stats.clone())
                        .map_err(|e| if count > 1 { display_title(n, &e) } else { e })?,
                )
            } else {
                None
            };
            let about = item.as_ref().map(|p| p.about.clone()).unwrap_or_else(|| About {
                source: String::new(),
                encoder: String::new(),
                hardware: true,
                width: 0,
                height: 0,
                fps: c.video.fps,
                card: String::new(),
                bits: 0,
                note: None,
            });
            displays.push(DisplayStream { wanted, stats, about });
            prepared.push(item);
        }
        let titles = sound::titles(&c.audio);
        let sounds: Vec<SoundEncoder> =
            titles.iter().map(|_| SoundEncoder::open(c.audio.codec, c.audio.kbps, 0)).collect::<Result<_, _>>().map_err(|e| e.to_string())?;
        let streams = sounds.iter().zip(&titles).map(|(s, t)| s.stream(t)).collect::<Vec<_>>();
        let first = displays.remove(0);
        let mut session = Session {
            wanted: first.wanted,
            stats: first.stats,
            about: first.about,
            other: displays,
            stop: Arc::new(Signal::new(true).map_err(|e| e.message())?),
            end: Arc::new(Mutex::new(None)),
            threads: vec![],
            origin: 0,
            deferred: Vec::with_capacity(count),
        };
        for (writer, _) in &writers {
            let _ = writer.send(Msg::Start);
        }
        let start = now();
        session.origin = start;
        let began = files::unix_ms();
        for (n, item) in prepared.into_iter().enumerate() {
            let game = if count > 1 { display_title(n, game) } else { game.to_owned() };
            let format = Format { streams: streams.clone(), began, game };
            if let Some(p) = item {
                session.launch_video(c, p, format, live.clone(), false)?;
                session.deferred.push(None);
            } else {
                session.deferred.push(Some(Deferred { other_pixels: neighbours[n], output: writers[n].0.clone(), format }));
            }
        }
        if !sounds.is_empty() {
            let (s, audio) = (session.stop.clone(), c.audio.clone());
            let selected = match c.video.target {
                replay_core::config::Target::Window(id) => Some(id),
                _ => None,
            };
            session.threads.push(spawn("sound", move || {
                // Capture and encode audio once. While out of the group a
                // display receives neither pictures nor early audio packets.
                sound::run(&audio, selected, sounds, start, &s, &live, |n, p| {
                    for (store, stats) in &writers {
                        if !stats.idle() {
                            let _ =
                                store.send(Msg::Packet(Owned { pointer: None, stream: n as u8 + 1, key: true, pts: p.pts, dts: p.dts, data: p.data.to_vec() }));
                        }
                    }
                });
            })?);
        }
        Ok(session)
    }

    fn shutdown_on_error(&self) -> impl FnOnce(End) + Send + 'static {
        let (end, stop) = (self.end.clone(), self.stop.clone());
        move |why| {
            end.lock().unwrap().get_or_insert(why);
            stop.set();
        }
    }

    fn launch_video(&mut self, c: &Config, p: Prepared, format: Format, live: Arc<Live>, late: bool) -> Result<(), String> {
        let v = &c.video;
        let start = self.origin;
        let Prepared { wanted, options, gpu, source, converter, encoder, output, stats, hz, about } = p;
        let size = (about.width, about.height);
        log!(
            "Recording {}x{} at {} FPS with {} on {} ({}), {} sound tracks",
            about.width,
            about.height,
            v.fps,
            about.encoder,
            about.card,
            about.source,
            format.streams.len()
        );
        // Every picture waiting here takes memory on the card.
        let (send, receive) = sync_channel((v.fps as usize / 20).clamp(8, 24));
        let guide = v.guide.then(|| crate::cursor::Guide::new(wanted, size, v.fit == Fit::Stretch));
        let mut pacer = Pacer::new(v.fps, 1, start);
        if late {
            // Skip the time when this display was off. Backfilling it with
            // the first image would fabricate frames and skew the sound.
            pacer.resume_at(now());
            stats.force_keyframe.store(1, Ordering::Release);
        }
        let film = Film {
            rate: rate::Rate::new(start, v.fps, hz),
            live,
            guide,
            source,
            wanted,
            options,
            converter,
            pacer,
            gpu,
            constant: v.constant || v.guide,
            depth: encoder.delay,
            last: None,
            rendered: false,
            pending: false,
            send,
            pressure: crate::pressure::Pressure::new(v.fps),
            stats: stats.clone(),
            pictures: encoder.pictures(),
        };
        let done = self.shutdown_on_error();
        // Start the consumer first. A failed film thread can then simply
        // drop its sender without affecting a running display.
        self.threads.push(spawn("encode", move || {
            let _com = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
            let _class = crate::task_class("Capture");
            if let Err(e) = encode(encoder, receive, format, start, &output, &stats) {
                done(End::Failed(e.to_string()));
            }
        })?);
        let (stop, done) = (self.stop.clone(), self.shutdown_on_error());
        self.threads.push(spawn("film", move || {
            let _coordinates = crate::gpu::physical_pixels();
            let _com = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
            let _class = crate::task_class("Capture");
            if let Some(why) = film.run(&stop) {
                done(why);
            }
        })?);
        Ok(())
    }

    pub(crate) fn deferred(&self, n: usize) -> bool {
        self.deferred.get(n).is_some_and(Option::is_some)
    }
    pub(crate) fn attach(&mut self, n: usize, c: &Config, faster: u32, live: Arc<Live>) -> Result<(), String> {
        let Some(Some(later)) = self.deferred.get(n) else { return Ok(()) };
        let (wanted, stats) = if n == 0 {
            (self.wanted, self.stats.clone())
        } else {
            let lane = &self.other[n - 1];
            (lane.wanted, lane.stats.clone())
        };
        let p = Prepared::open(c, wanted, faster, later.other_pixels, later.output.clone(), stats.clone()).map_err(|e| display_title(n, &e))?;
        let about = p.about.clone();
        let format = later.format.clone();
        // Source::open can take several frames. Start the lane on the
        // established QPC timeline without resetting another display.
        stats.rest(false);
        if let Err(e) = self.launch_video(c, p, format, live, true) {
            stats.rest(true);
            return Err(e);
        }
        if n == 0 {
            self.about = about;
        } else {
            self.other[n - 1].about = about;
        }
        self.deferred[n] = None;
        Ok(())
    }

    pub(crate) fn displays(&self) -> impl Iterator<Item = (Wanted, &About, &Stats)> {
        std::iter::once((self.wanted, &self.about, self.stats.as_ref())).chain(self.other.iter().map(|p| (p.wanted, &p.about, p.stats.as_ref())))
    }

    /// Force every output on the same source PTS, even if one encoder is
    /// several frames behind another one when a hotkey is pressed.
    pub fn keyframe(&self) {
        let slot = self.boundary();
        for (_, _, stats) in self.displays() {
            stats.force_keyframe.store(slot, Ordering::Release);
        }
    }
    fn boundary(&self) -> u64 {
        if self.other.is_empty() { 1 } else { ((now() - self.origin).max(0) as u64 * self.about.fps as u64).div_ceil(SECOND as u64) + 1 }
    }
    pub(crate) fn keyframe_at(&self, n: usize) {
        if let Some((_, _, stats)) = self.displays().nth(n) {
            stats.force_keyframe.store(self.boundary(), Ordering::Release);
        }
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
    rate: rate::Rate,
    live: Arc<Live>,
    guide: Option<crate::cursor::Guide>,
    source: Source,
    wanted: Wanted,
    options: Options,
    converter: Converter,
    pacer: Pacer,
    gpu: Gpu,
    constant: bool,
    depth: u32,
    last: Option<Frame>,
    /// A DXGI texture can arrive early and be converted for a later slot.
    rendered: bool,
    /// The source has a picture that came too early for its slot and may be the last for a while.
    pending: bool,
    send: SyncSender<Job>,
    pressure: crate::pressure::Pressure,
    stats: Arc<Stats>,
    pictures: Pictures,
}

impl Film {
    fn run(mut self, stop: &Signal) -> Option<End> {
        // A tutorial needs samples even while the desktop is still.
        let mut regular = patience(self.constant, self.guide.is_some(), self.options.fps, self.depth);
        let mut burst = self.depth + 1;
        let (mut second, mut fresh, mut bytes) = (now() + SECOND, 0u64, 0u64);
        loop {
            if stop.is_set() {
                return None;
            }
            if self.stats.idle()
                && let Some(wake) = &self.stats.wake
            {
                // A stopped output without a replay doesn't keep duplicating
                // the monitor. Give its surface back to Windows while idle.
                drop(self.source);
                self.last = None;
                self.rendered = false;
                self.pending = false;
                if let Some(guide) = self.guide.as_mut() {
                    guide.discard_samples();
                }
                self.stats.mbits.store(0, Ordering::Relaxed);
                self.stats.rate.store(0, Ordering::Relaxed);
                while self.stats.idle() {
                    if !wake.wait_or_stop(stop) {
                        return None;
                    }
                }
                if stop.is_set() {
                    return None;
                }
                self.source = match Source::open(&self.gpu, self.wanted, &self.options) {
                    Ok(s) => s,
                    Err(e) => return Some(End::Failed(e.message())),
                };
                self.stats.refresh(&self.source);
                self.pacer.resume_at(now());
                self.stats.force_keyframe.store(1, Ordering::Release);
                second = now() + SECOND;
            }
            // Prime the encoder at startup and after a record/resume
            // command. Ordinary still periods coalesce duplicate frames.
            if !self.constant && self.stats.force_keyframe.load(Ordering::Acquire) != 0 {
                burst = self.depth + 1;
            }
            let grace = if !self.constant && (burst > 0 || self.rendered || self.pending) { regular.min(SECOND / 200) } else { regular };
            let mut until = self.pacer.deadline(grace);
            if let Some(guide) = self.guide.as_mut() {
                let enabled = !self.live.guide_off.load(Ordering::Relaxed);
                until = guide.deadline(&self.source.look(), now(), enabled, until);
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
                        burst = burst.saturating_sub(1);
                        self.take(slot)
                    }
                    Take::Gap => return Some(End::Changed),
                },
                Ok(Got::Nothing) => {
                    let t = now();
                    if self.pacer.gap(t) {
                        return Some(End::Changed);
                    }
                    let mut slots = due(&mut self.pacer, t, grace, self.constant);
                    if !slots.is_empty() {
                        burst = burst.saturating_sub(1);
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
                let f = self
                    .stats
                    .total
                    .load(Ordering::Relaxed)
                    .saturating_sub(self.stats.repeated.load(Ordering::Relaxed))
                    .saturating_sub(self.stats.lost.load(Ordering::Relaxed));
                let b = self.stats.bytes.load(Ordering::Relaxed);
                let passed = (t - second + SECOND) as f64 / SECOND as f64;
                self.stats.rate.store(((f - fresh) as f64 * 10.0 / passed) as u32, Ordering::Relaxed);
                self.stats.mbits.store(((b - bytes) as f64 * 8e-5 / passed) as u32, Ordering::Relaxed);
                (second, fresh, bytes) = (t + SECOND, f, b);
                let (l, n) = (self.stats.lost.load(Ordering::Relaxed), self.stats.total.load(Ordering::Relaxed));
                if let Some(rate) = self.rate.observe(&mut self.pacer, n, l, passed) {
                    if rate == 0 {
                        self.stats.saturated.store(true, Ordering::Relaxed);
                    } else {
                        log!("Encoder saturation ({l} of {n} dropped), adjusting capture to {rate} FPS in the existing time base.");
                        regular = patience(self.constant, self.guide.is_some(), rate as f64, self.depth);
                        self.stats.sampling.store(rate, Ordering::Relaxed);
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
                Err(_) if matches!(self.wanted, Wanted::Window(_) | Wanted::Region(..)) => return false,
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
        self.rendered = true;
        Ok(())
    }
    fn repeat(&mut self, slots: std::ops::Range<i64>) {
        for slot in slots {
            if let Some(f) = self.last.clone() {
                self.send(f, slot);
            }
        }
    }

    fn send(&mut self, picture: Frame, slot: i64) {
        let at = self.pacer.time_of(slot);
        let slot = self.rate.pts(&self.pacer, slot);
        self.stats.total.fetch_add(1, Ordering::Relaxed);
        // Waiting here would only make the next pictures late too.
        let pointer = self.guide.as_ref().map(|g| if self.live.guide_off.load(Ordering::Relaxed) { replay_core::guide::Trace::default() } else { g.trace(at) });
        let waiting = self.stats.waiting.fetch_add(1, Ordering::Relaxed);
        self.pressure.sample(waiting);
        if let Err(error) = self.send.try_send(Job { picture, pointer, slot }) {
            self.stats.waiting.fetch_sub(1, Ordering::Relaxed);
            if matches!(error, TrySendError::Full(_)) {
                self.stats.lost.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            if !std::mem::take(&mut self.rendered) {
                self.stats.repeated.fetch_add(1, Ordering::Relaxed);
            }
            if let Some(guide) = self.guide.as_mut() {
                guide.sent(at);
            }
        }
    }
}

fn encode(mut encoder: VideoEncoder, receive: Receiver<Job>, format: Format, start: i64, store: &Sender<Msg>, stats: &Stats) -> replay_av::Result<()> {
    let mut format = Some(format);
    let mut first = true;
    let mut previous_key = 0;
    let max_distance = (encoder.wish.fps.0 as f64 / encoder.wish.fps.1.max(1) as f64 * encoder.wish.gop as f64).round().max(1.) as i64;
    type Points = std::collections::VecDeque<(i64, replay_core::guide::Trace)>;
    let mut pointers = Points::new();
    let mut packets = Vec::with_capacity(4);
    let mut collect = |encoder: &mut VideoEncoder, format: &mut Option<Format>, pointers: &mut Points| {
        encoder.receive(|o| {
            // Match presentation time, including dropped frames and encoder latency.
            let pointer = pointers.iter().position(|(t, _)| *t == o.pts).and_then(|n| pointers.remove(n)).map(|(_, p)| p);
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
        stats.waiting.fetch_sub(1, Ordering::Relaxed);
        // Sparse or rate-limited frames keep seeking intervals short as well.
        let at = stats.force_keyframe.load(Ordering::Acquire);
        let force = at != 0 && job.slot as u64 + 1 >= at && stats.force_keyframe.compare_exchange(at, 0, Ordering::AcqRel, Ordering::Relaxed).is_ok();
        let key = force || first || job.slot - previous_key >= max_distance;
        if key {
            previous_key = job.slot;
        }
        match encoder.send(&job.picture, job.slot, key) {
            Ok(()) => {}
            Err(e) if e.is_again() => {
                collect(&mut encoder, &mut format, &mut pointers)?;
                encoder.send(&job.picture, job.slot, key)?;
            }
            Err(e) => return Err(e),
        }
        if let Some(point) = job.pointer {
            if pointers.len() >= 256 {
                pointers.pop_front();
            }
            pointers.push_back((job.slot, point));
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
    let w = Wish {
        width: size.0,
        height: size.1,
        fps: (c.video.fps, 1),
        codec: c.video.codec,
        quality: c.video.quality,
        mbps: c.video.mbps,
        ten_bit: c.video.ten_bit,
        ..Default::default()
    };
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

    /// No desktop frames leave memory, no audio endpoints are opened.
    /// Only the synthetic editor source and its temporary export use disk.
    /// Run an export benchmark concurrently, or pass REPLAY_TEST_EXPORT.
    #[test]
    #[ignore = "Requires explicit desktop capture permission and at least two connected displays"]
    fn simultaneous_encoders_under_export_load() {
        use replay_av::{Part, Reader, Render, Shape};
        use replay_core::config::{CodecWish, Container, Quality};
        use std::sync::mpsc::channel;
        use std::time::{Duration, Instant};
        crate::keep_com();
        let _dpi = crate::gpu::physical_pixels();
        let mut c = Config::default();
        c.audio.tracks.clear();
        c.video.fps = std::env::var("REPLAY_TEST_RATE").ok().and_then(|n| n.parse::<u32>().ok()).unwrap_or(120).clamp(5, 500);
        let mut sinks = Vec::new();
        let outputs: Vec<_> = crate::gpu::monitors()
            .into_iter()
            .take(2)
            .map(|m| {
                let (tx, rx) = channel();
                sinks.push(std::thread::spawn(move || {
                    let (mut count, mut gaps, mut last) = (0u64, 0, None);
                    for msg in rx {
                        if let Msg::Packet(p) = msg {
                            if last.is_some_and(|t| p.pts != t + 1) {
                                gaps += 1;
                            }
                            last = Some(p.pts);
                            count += 1;
                        }
                    }
                    (count, gaps)
                }));
                (Wanted::Screen(m), tx, true)
            })
            .collect();
        assert_eq!(outputs.len(), 2);
        let mut s = Session::start_many(&c, outputs, "", 0, Default::default()).unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        if let Some(input) = std::env::var_os("REPLAY_TEST_EXPORT") {
            let path = std::path::PathBuf::from(input);
            let info = Reader::open(&path).unwrap().info().clone();
            let to = std::env::temp_dir().join(format!("replay-export-probe-{}-{}.mp4", std::process::id(), replay_core::files::unix_ms()));
            let job = Render {
                effects: Default::default(),
                parts: vec![Part { path, from: 0., to: info.seconds.min(12.), speed: 1., hold: None }],
                to: to.clone(),
                container: Container::Mp4,
                size: (1920, 1080),
                fps: (60, 1),
                shape: Shape::Bars,
                codec: CodecWish::H264,
                quality: Quality::High,
                most_bytes: 0,
                gains: vec![],
                kbps: 192,
                fade: 0.,
                vendor: 0,
            };
            let start = Instant::now();
            let bytes = crate::gpu::editing::render(&job, &mut |_| start.elapsed() < Duration::from_secs(12)).unwrap();
            let elapsed = start.elapsed();
            let check = Reader::open(&to).map(|r| r.info().seconds);
            std::fs::remove_file(&to).unwrap();
            println!("Editor {:.3}s in {:.3}s ({bytes} bytes)", check.unwrap(), elapsed.as_secs_f64());
        } else {
            std::thread::sleep(Duration::from_secs(5));
        }
        std::thread::sleep(Duration::from_millis(420));
        s.stop();
        let mut complete = true;
        for ((_, about, stats), sink) in s.displays().zip(sinks) {
            let (packets, gaps) = sink.join().unwrap();
            let f = |x: &AtomicU64| x.load(Ordering::Relaxed);
            let (total, lost, duplicates) = (f(&stats.total), f(&stats.lost), f(&stats.repeated));
            let fps = stats.sampling.load(Ordering::Relaxed);
            println!(
                "{} {} {}×{} {fps} FPS {packets}/{total} packets, {duplicates} repeats, {lost} dropped, {gaps} PTS gaps",
                stats.source().0,
                about.encoder,
                about.width,
                about.height
            );
            complete &= packets > 0 && duplicates < packets && packets == total && gaps == 0 && lost == 0 && fps == c.video.fps;
        }
        assert!(complete);
        assert_eq!(s.ended(), None);
    }

    #[test]
    fn only_outputs_on_the_same_card_share_the_estimate() {
        let displays = [Some(((1, 2), (2560, 1440))), Some(((1, 3), (3840, 2160))), None, Some(((1, 2), (1080, 1920)))];
        assert_eq!(load_by_adapter(&displays, Size::Native), [1080 * 1920, 0, 0, 2560 * 1440]);
        assert_eq!(load_by_adapter(&displays, Size::Height(720)), [1280 * 720, 0, 0, 1280 * 720]);
    }

    #[test]
    fn sparse_idle_timeouts_skip_old_slots_and_keep_the_tail() {
        for (rate, depth) in [(5, 3), (30, 3), (60, 3), (120, 6), (500, 16)] {
            let mut p = Pacer::new(rate, 1, 0);
            let wait = patience(false, false, rate as f64, depth);
            let mut slots = vec![];
            while p.deadline(wait) < 3 * SECOND {
                let at = p.deadline(wait);
                assert!(due(&mut p, at - 1, wait, false).is_empty());
                let frame = due(&mut p, at, wait, false);
                assert_eq!(frame.end - frame.start, 1);
                assert!(at - p.time_of(frame.start) <= SECOND / i64::from(rate));
                slots.push(frame.start);
            }
            if rate >= 30 {
                assert!((slots.len() as u32) < 2 * rate);
            }
            assert!(3 * SECOND - p.time_of(*slots.last().unwrap()) <= SECOND / 4);
            assert!(slots.windows(2).all(|a| a[1] > a[0]));
        }
        let mut p = Pacer::new(60, 1, 0);
        assert_eq!(due(&mut p, SECOND / 10, SECOND / 20, true), 0..4);
    }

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
