//! Takes finished packets and keeps them: in the replay, in a recording, in clips. Everything that touches a drive
//! happens here and never in the threads that film.

use crate::gpu::now;
use replay_av::{FileOptions, Muxer, extension};
use replay_core::config::{Audio, Config, Output};
use replay_core::ring::{Format, Packet, Place, Ring, Settings, Snapshot};
use replay_core::{files, log, tr};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub struct Owned {
    pub pointer: Option<replay_core::guide::Trace>,
    pub stream: u8,
    pub key: bool,
    pub pts: i64,
    pub dts: i64,
    pub data: Vec<u8>,
}

impl Owned {
    fn packet(&self) -> Packet<'_> {
        Packet { pointer: self.pointer, stream: self.stream, key: self.key, pts: self.pts, dts: self.dts, data: &self.data }
    }
}

pub enum Msg {
    /// A session starts. What comes from now on belongs to the next `Begin`.
    Start,
    /// A new session with new streams. Time 0 of the streams on the clock of the PC.
    Begin(Format, i64),
    Packet(Owned),
    /// None when there is no replay. What was kept goes away.
    Ring(Option<Settings>),
    /// Explicit source changes form a privacy boundary for future saves.
    SourceChanged,
    Save(Save),
    Record(Record),
    StopRecord,
    Pause(bool),
    Marker(String),
    Recover(PathBuf, Output, Audio),
    Quit,
}

#[derive(Clone)]
pub struct Save {
    pub ticket: Option<i64>,
    pub seconds: Option<f64>,
    /// The moment of the key press. Waits until the video is there.
    pub at: i64,
    pub title: String,
    pub output: Output,
    pub audio: Audio,
}

#[derive(Clone)]
pub struct Record {
    pub ticket: u64,
    pub title: String,
    pub output: Output,
    pub audio: Audio,
    /// Seconds of the replay that come first.
    pub lead_in: f64,
}

/// What the rest of the program hears from here.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Recoverable(f64),
    Checkpoint(i64, Option<String>),
    Saved {
        path: PathBuf,
        seconds: f64,
        bytes: u64,
    },
    Recorded {
        path: PathBuf,
        seconds: f64,
        bytes: u64,
    },
    Shot {
        path: Option<PathBuf>,
        copied: bool,
    },
    Failed {
        what: &'static str,
        why: String,
    },
    WriteFailed {
        ticket: u64,
        why: String,
    },
    /// The drive of the replay does not work, and the last minutes are kept in memory instead.
    Memory(String),
}

#[derive(Default, Debug)]
pub struct Stats {
    pub held_ms: AtomicU64,
    pub held_bytes: AtomicU64,
    pub on_disk: AtomicBool,
    pub recorded_ms: AtomicU64,
    pub recorded_bytes: AtomicU64,
    pub markers: AtomicU64,
}

pub struct Store {
    last_take: AtomicU64,
    pub send: Sender<Msg>,
    pub stats: Arc<Stats>,
    thread: Option<JoinHandle<()>>,
}

impl Store {
    pub fn start(events: impl Fn(Event) + Send + Clone + 'static) -> Self {
        let (send, receive) = channel();
        let stats = Arc::new(Stats::default());
        let inner = stats.clone();
        let thread = std::thread::Builder::new().name("store".into()).spawn(move || Keeper::new(inner, events).run(receive)).unwrap();
        Store { last_take: AtomicU64::new(0), send, stats, thread: Some(thread) }
    }

    /// A late write failure belongs to one display and one take. A
    /// previous recording finishing cannot stop a newer recording.
    pub(crate) fn begin(&self, mut record: Record) -> bool {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let ticket = NEXT.fetch_add(1, Ordering::Relaxed);
        record.ticket = ticket;
        if self.send.send(Msg::Record(record)).is_err() {
            return false;
        }
        self.last_take.store(ticket, Ordering::Release);
        true
    }

    #[cfg(test)]
    pub(crate) fn current_ticket(&self) -> u64 {
        self.last_take.load(Ordering::Acquire)
    }
    pub(crate) fn owns(&self, ticket: u64) -> bool {
        ticket != 0 && self.last_take.load(Ordering::Acquire) == ticket
    }

    /// Finishes every file before it returns.
    pub fn stop(&mut self) {
        let _ = self.send.send(Msg::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Keeper<E> {
    ring: Option<Ring>,
    place: Place,
    format: Option<Format>,
    start: i64,
    /// Sound that came before the first picture.
    early: Vec<Owned>,
    /// The newest moment of the video in microseconds.
    newest: i64,
    waiting: Vec<Save>,
    markers: VecDeque<(Arc<str>, i64, i64, String)>,
    recorder: Option<Recorder>,
    savers: Option<(Sender<Job>, JoinHandle<()>)>,
    stats: Arc<Stats>,
    events: E,
    checked: Instant,
}

struct Job {
    ticket: Option<i64>,
    snapshots: Vec<Snapshot>,
    markers: Vec<(i64, i64, String)>,
    title: String,
    output: Output,
    audio: Audio,
}

/// Less free space than this makes the replay shorter.
pub const SPARE: u64 = 3 << 30;

impl<E: Fn(Event) + Send + Clone + 'static> Keeper<E> {
    fn new(stats: Arc<Stats>, events: E) -> Self {
        Keeper {
            ring: None,
            place: Place::Memory,
            format: None,
            start: 0,
            early: Vec::new(),
            newest: 0,
            waiting: Vec::new(),
            markers: VecDeque::new(),
            recorder: None,
            savers: None,
            stats,
            events,
            checked: Instant::now(),
        }
    }

    fn run(mut self, receive: Receiver<Msg>) {
        loop {
            let wait = if self.waiting.is_empty() { Duration::from_secs(5) } else { Duration::from_millis(50) };
            match receive.recv_timeout(wait) {
                Ok(Msg::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(m) => self.take(m),
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.save_what_is_ready();
            if self.checked.elapsed() > Duration::from_secs(10) {
                self.checked = Instant::now();
                self.make_room();
            }
        }
        self.finish_requests();
        self.stop_recording();
        self.ring = None;
        if let Some((send, thread)) = self.savers.take() {
            drop(send);
            let _ = thread.join();
        }
    }

    /// No future packet can help once the old ring is detached or trimmed.
    /// Acquire snapshots while its packet references are still valid.
    fn finish_requests(&mut self) {
        for save in std::mem::take(&mut self.waiting) {
            self.save(save);
        }
    }

    fn take(&mut self, m: Msg) {
        match m {
            Msg::SourceChanged => {
                // Complete earlier hotkeys before dropping references to the
                // previous target. Existing saved clips are never modified.
                self.finish_requests();
                self.markers.clear();
                self.stats.markers.store(0, Ordering::Relaxed);
                self.ring = None;
                self.format = None;
                self.early.clear();
                self.newest = 0;
                self.count();
            }
            Msg::Start => {
                self.finish_requests();
                self.format = None;
                self.early.clear();
            }
            Msg::Begin(format, start) => {
                self.start = start;
                self.newest = 0;
                if let Some(r) = &mut self.ring
                    && let Err(e) = r.set_format(format.clone())
                {
                    self.disk_failed(e);
                }
                if let Some(r) = &self.recorder {
                    r.send(Rec::Begin(format.clone()));
                }
                self.format = Some(format);
                for p in std::mem::take(&mut self.early) {
                    self.packet(p);
                }
            }
            Msg::Packet(p) => self.packet(p),
            Msg::Ring(None) => {
                self.finish_requests();
                self.ring = None;
                self.count();
            }
            Msg::Ring(Some(s)) => {
                if self.ring.is_some() {
                    self.finish_requests();
                }
                let place = s.place.clone();
                if let Some(r) = &mut self.ring {
                    if let Err(e) = r.reconfigure(s) {
                        // Keep the intact buffer and report the failed move.
                        log!("Buffer settings could not be applied: {e}");
                        (self.events)(Event::Failed {
                            what: tr("Сохранены предыдущие параметры буфера", "Kept previous buffer settings"), why: e.to_string()
                        });
                        return;
                    }
                } else {
                    match Ring::new(s) {
                        Ok(mut r) => {
                            if let Some(f) = &self.format {
                                let _ = r.set_format(f.clone());
                            }
                            self.ring = Some(r);
                        }
                        Err(e) => {
                            self.disk_failed(e);
                            return;
                        }
                    }
                }
                self.stats.on_disk.store(place != Place::Memory, Ordering::Relaxed);
                self.place = place;
                self.count();
            }
            Msg::Save(s) => self.waiting.push(s),
            Msg::Record(r) => self.record(r),
            Msg::StopRecord => self.stop_recording(),
            Msg::Pause(on) => {
                if let Some(r) = &self.recorder {
                    r.send(if on { Rec::Pause } else { Rec::Resume });
                }
            }
            Msg::Marker(name) => {
                let t = (now() - self.start) / 10;
                if let Some(r) = &self.recorder {
                    r.send(Rec::Marker(t, name.clone()));
                }
                let began = self.format.as_ref().map_or(0, |f| f.began);
                self.markers.push_back((Arc::from(""), began, t, name));
                if self.markers.len() > 5000 {
                    self.markers.pop_front();
                }
                self.stats.markers.fetch_add(1, Ordering::Relaxed);
            }
            Msg::Recover(folder, output, audio) => {
                let found = replay_core::ring::leftovers(&folder);
                for s in found {
                    let title = if s.format.game.is_empty() {
                        tr("Восстановлено", "Recovered").to_string()
                    } else {
                        format!("{} ({})", s.format.game, tr("восстановлено", "recovered"))
                    };
                    self.hand_over(Job { ticket: None, snapshots: vec![s], markers: Vec::new(), title, output: output.clone(), audio: audio.clone() });
                }
            }
            Msg::Quit => {}
        }
    }

    fn packet(&mut self, p: Owned) {
        let Some(format) = &self.format else {
            if self.early.len() < 2000 {
                self.early.push(p);
            }
            return;
        };
        let video = p.stream == 0;
        if video {
            self.newest = self.newest.max(format.streams[0].micros(p.pts));
        }
        if let Some(r) = &mut self.ring
            && let Err(e) = r.push(&p.packet())
        {
            self.disk_failed(e);
        }
        if video && p.key {
            self.count();
        }
        if let Some(r) = &self.recorder {
            if let Some(why) = r.trouble() {
                self.finish_recording(Some(why));
            } else {
                r.send(Rec::Packet(p));
            }
        }
    }

    fn count(&self) {
        let (seconds, bytes) = self.ring.as_ref().map_or((0.0, 0), |r| r.held());
        self.stats.held_ms.store((seconds * 1000.0) as u64, Ordering::Relaxed);
        self.stats.held_bytes.store(bytes, Ordering::Relaxed);
    }

    fn disk_failed(&mut self, e: std::io::Error) {
        log!("The replay can't be kept on the drive: {e}");
        (self.events)(Event::Memory(e.to_string()));
        self.place = Place::Memory;
        self.stats.on_disk.store(false, Ordering::Relaxed);
        self.ring = Ring::new(Settings { keep_secs: 120, place: Place::Memory, max_bytes: 1 << 30 }).ok();
        if let (Some(r), Some(f)) = (&mut self.ring, &self.format) {
            let _ = r.set_format(f.clone());
        }
    }

    /// A replay of hours must never fill the drive.
    fn make_room(&mut self) {
        let Place::Disk(folder) = &self.place else { return };
        let Some(ring) = &mut self.ring else { return };
        let mut dropped = 0;
        while crate::free_space(folder).is_some_and(|f| f < SPARE) && ring.drop_oldest() {
            dropped += 1;
        }
        if dropped > 0 {
            log!("The drive is nearly full. Let go of {dropped} old pieces of the replay.");
        }
    }

    fn save_what_is_ready(&mut self) {
        let newest = self.start + self.newest * 10;
        let t = now();
        let (ready, waiting): (Vec<Save>, Vec<Save>) = std::mem::take(&mut self.waiting).into_iter().partition(|s| newest >= s.at || t - s.at > 12_000_000);
        self.waiting = waiting;
        for s in ready {
            self.save(s);
        }
    }

    fn save(&mut self, s: Save) {
        let taken = self.ring.as_mut().map(|r| r.snapshot(s.seconds));
        match taken {
            Some(Ok(snapshots)) if !snapshots.is_empty() => {
                let markers = self.markers.iter().map(|m| (m.1, m.2, m.3.clone())).collect();
                self.hand_over(Job { ticket: s.ticket, snapshots, markers, title: s.title, output: s.output, audio: s.audio });
            }
            other => {
                let why = match other {
                    Some(Err(e)) => e.to_string(),
                    _ => tr("Записи ещё нет", "There is nothing recorded yet").into(),
                };
                if let Some(ticket) = s.ticket {
                    (self.events)(Event::Checkpoint(ticket, Some(why.clone())));
                }
                (self.events)(Event::Failed { what: tr("Повтор не сохранён", "Replay not saved"), why });
            }
        }
    }

    /// One clip after the other, so two do not fight for the drive.
    fn hand_over(&mut self, job: Job) {
        let events = self.events.clone();
        let (send, _) = self.savers.get_or_insert_with(|| {
            let (send, receive) = channel::<Job>();
            let work = move || {
                for job in receive {
                    save_job(job, &events);
                }
            };
            (send, std::thread::Builder::new().name("saver".into()).spawn(work).unwrap())
        });
        let _ = send.send(job);
    }

    fn record(&mut self, r: Record) {
        if self.recorder.is_some() {
            return;
        }
        let lead = if r.lead_in > 0.0 { self.ring.as_mut().and_then(|ring| ring.snapshot(Some(r.lead_in)).ok()).and_then(|mut s| s.pop()) } else { None };
        self.stats.recorded_ms.store(0, Ordering::Relaxed);
        self.stats.recorded_bytes.store(0, Ordering::Relaxed);
        self.recorder = Some(Recorder::start(r, self.format.clone(), lead, self.stats.clone(), self.events.clone()));
    }

    fn stop_recording(&mut self) {
        self.finish_recording(None);
    }

    fn finish_recording(&mut self, error: Option<String>) {
        let Some(r) = self.recorder.take() else {
            return;
        };
        let ticket = r.ticket;
        let failure = r.stop();
        if let Some(why) = error.or(failure) {
            (self.events)(Event::WriteFailed { ticket, why });
        }
    }
}

fn folder_of(output: &Output, title: &str) -> PathBuf {
    if output.by_game { output.folder.join(files::clean(title)) } else { output.folder.clone() }
}

fn save_job<E: Fn(Event)>(job: Job, events: &E) {
    let mut error = None;
    for s in &job.snapshots {
        match write_snapshot(s, &job) {
            Ok((path, seconds, bytes)) => {
                s.remove_after_use();
                events(Event::Saved { path, seconds, bytes });
            }
            Err(e) => {
                error.get_or_insert_with(|| e.to_string());
                log!("Saving failed: {e}");
                if s.is_recovery() {
                    events(Event::Recoverable(s.seconds()));
                }
                events(Event::Failed { what: tr("Повтор не сохранён", "Replay not saved"), why: e.to_string() });
            }
        }
    }
    if let Some(ticket) = job.ticket {
        events(Event::Checkpoint(ticket, error));
    }
}

fn write_snapshot(s: &Snapshot, job: &Job) -> std::io::Result<(PathBuf, f64, u64)> {
    let folder = folder_of(&job.output, &job.title);
    let container = job.output.container;
    let pending = files::Pending::automatic(&folder, &job.title, extension(container))?;
    let options = FileOptions { container, survives: false, title: job.title.clone(), streams: Vec::new() };
    let mut muxer: Option<Muxer> = None;
    let mut guide = replay_core::guide::Writer::default();
    let written = s.read(|p| {
        if muxer.is_none() {
            let base = s.format.streams[p.stream as usize].micros(p.pts);
            muxer = Some(Muxer::create(pending.path(), &s.format, &options, base)?);
        }
        let m = muxer.as_mut().unwrap();
        if p.stream == 0 {
            guide.push_trace(pending.suggested(), s.format.streams[0].micros(p.pts) - m.base, p.pointer, false);
        }
        Ok(m.write(&p)?)
    });
    let Some(mut m) = muxer else { return Err(std::io::Error::other(tr("пустой повтор", "the replay is empty"))) };
    written?;
    if job.output.chapters {
        let (start, end) = s.span();
        for (began, t, name) in &job.markers {
            if *began == s.format.began && *t >= start && *t <= end {
                m.chapter(*t, name);
            }
        }
    }
    let seconds = m.seconds();
    m.finish()?;
    let path = pending.publish_numbered()?;
    let bytes = std::fs::metadata(&path)?.len();
    if let Err(e) = guide.finish_for(&path, bytes) {
        log!("Replay mouse data: {e}");
    }
    if job.audio.files {
        for n in separate_tracks(&s.format) {
            if let Err(e) = sound_file(&path, &s.format, n, |out| s.read(out).map(|_| ())) {
                log!("Separate audio track: {e}");
            }
        }
    }
    Ok((path, seconds, bytes))
}

/// The sources behind the mix.
fn separate_tracks(f: &Format) -> std::ops::Range<usize> {
    2..f.streams.len().max(2)
}

/// One track as a file of its own next to the clip, for editors that only see the first one.
fn sound_file(
    clip: &Path,
    format: &Format,
    track: usize,
    read: impl Fn(&mut dyn FnMut(Packet) -> std::io::Result<()>) -> std::io::Result<()>,
) -> std::io::Result<()> {
    use replay_core::config::Container;
    use replay_core::ring::Codec;
    let aac = format.streams[track].codec == Codec::Aac;
    let container = if aac { Container::Mp4 } else { Container::Mkv };
    let name = format!("{} - {}", clip.file_stem().unwrap_or_default().to_string_lossy(), files::clean(&format.streams[track].title));
    let path = files::free(clip.parent().unwrap(), &name, if aac { "m4a" } else { "mka" });
    let pending = files::Pending::new(&path)?;
    let mut muxer: Option<Muxer> = None;
    read(&mut |p| {
        if muxer.is_none() {
            let base = format.streams[p.stream as usize].micros(p.pts);
            muxer = Some(Muxer::create(pending.path(), format, &FileOptions { container, survives: false, title: name.clone(), streams: vec![track] }, base)?);
        }
        Ok(muxer.as_mut().unwrap().write(&p)?)
    })?;
    if let Some(m) = muxer {
        m.finish()?;
        pending.publish()?;
    }
    Ok(())
}

enum Rec {
    Begin(Format),
    Packet(Owned),
    Pause,
    Resume,
    Marker(i64, String),
    Stop,
}

/// A recording of any length. Has its own thread, because a slow drive must not hold up the replay.
struct Recorder {
    ticket: u64,
    send: Sender<Rec>,
    queued: Arc<AtomicU64>,
    failed: Arc<Mutex<Option<String>>>,
    thread: JoinHandle<()>,
}

/// More waiting for the drive than this means that it can't keep up.
const MOST_QUEUED: u64 = 768 << 20;

impl Recorder {
    fn start<E: Fn(Event) + Send + 'static>(about: Record, format: Option<Format>, lead: Option<Snapshot>, stats: Arc<Stats>, events: E) -> Self {
        let (send, receive) = channel();
        let ticket = about.ticket;
        let queued = Arc::new(AtomicU64::new(0));
        let failed = Arc::new(Mutex::new(None));
        let (q, f) = (queued.clone(), failed.clone());
        let work = move || {
            let mut t = Tape { about, format, guide: Default::default(), file: None, cut: 0, state: State::Runs, last: 0, stats, events };
            let result = (|| -> std::io::Result<()> {
                if let Some(lead) = lead {
                    t.lead_in(&lead)?;
                }
                for r in receive {
                    match r {
                        Rec::Packet(p) => {
                            q.fetch_sub(p.data.len() as u64, Ordering::Relaxed);
                            t.write(&p.packet())?;
                        }
                        Rec::Begin(f) => {
                            t.close()?;
                            t.format = Some(f);
                        }
                        Rec::Pause => t.state = State::Paused,
                        Rec::Resume if t.state == State::Paused => t.state = State::WaitsForKey,
                        Rec::Resume => {}
                        Rec::Marker(at, name) => {
                            if t.about.output.chapters
                                && t.state == State::Runs
                                && let Some((m, _)) = &mut t.file
                            {
                                m.chapter(at - t.cut, &name);
                            }
                        }
                        Rec::Stop => break,
                    }
                }
                t.close()
            })();
            if let Err(e) = result {
                log!("Recording: {e}");
                // What is already written stays playable.
                let _ = t.finalize(false);
                *f.lock().unwrap() = Some(e.to_string());
            }
        };
        let thread = std::thread::Builder::new().name("recorder".into()).spawn(work).unwrap();
        Recorder { ticket, send, queued, failed, thread }
    }

    fn send(&self, r: Rec) {
        if let Rec::Packet(p) = &r {
            self.queued.fetch_add(p.data.len() as u64, Ordering::Relaxed);
        }
        let _ = self.send.send(r);
    }

    fn trouble(&self) -> Option<String> {
        if self.queued.load(Ordering::Relaxed) > MOST_QUEUED {
            return Some(tr("Диск не успевает записывать", "The drive is too slow").into());
        }
        self.failed.lock().unwrap().clone()
    }

    fn stop(self) -> Option<String> {
        let _ = self.send.send(Rec::Stop);
        if self.thread.join().is_err() {
            return Some(tr("Поток записи прерван", "File writer stopped unexpectedly").to_string());
        }
        self.failed.lock().unwrap().take()
    }
}

#[derive(PartialEq, Clone, Copy)]
enum State {
    Runs,
    Paused,
    /// After a pause the video can only go on with a keyframe.
    WaitsForKey,
}

struct Tape<E> {
    guide: replay_core::guide::Writer,
    about: Record,
    format: Option<Format>,
    file: Option<(Muxer, PathBuf)>,
    /// Microseconds that pauses took out.
    cut: i64,
    state: State,
    /// The end of the newest picture that was written, in microseconds of the streams.
    last: i64,
    stats: Arc<Stats>,
    events: E,
}

impl<E: Fn(Event)> Tape<E> {
    fn lead_in(&mut self, s: &Snapshot) -> std::io::Result<()> {
        self.format = Some((*s.format).clone());
        s.read(|p| self.write(&p))?;
        Ok(())
    }

    fn write(&mut self, p: &Packet) -> std::io::Result<()> {
        let Some(format) = &self.format else { return Ok(()) };
        let Some(stream) = format.streams.get(p.stream as usize) else { return Ok(()) };
        let t = stream.micros(p.pts);
        let video = stream.is_video();
        let resume = matches!(self.state, State::WaitsForKey);
        match self.state {
            State::Paused => return Ok(()),
            State::WaitsForKey if video && p.key => {
                self.cut += t - self.last;
                self.state = State::Runs;
            }
            State::WaitsForKey => return Ok(()),
            State::Runs => {}
        }
        if self.file.is_none() {
            if !(video && p.key) {
                return Ok(());
            }
            let folder = folder_of(&self.about.output, &self.about.title);
            let container = self.about.output.container;
            let path = files::claim_recording(&folder, &self.about.title, extension(container))?;
            let options = FileOptions { container, survives: true, title: self.about.title.clone(), streams: Vec::new() };
            let mux = match Muxer::create(&path, format, &options, t) {
                Ok(m) => m,
                Err(e) => {
                    if path.metadata().is_ok_and(|m| m.len() == 0) {
                        let _ = std::fs::remove_file(path);
                    }
                    return Err(e.into());
                }
            };
            self.file = Some((mux, path));
            self.cut = 0;
            self.last = t;
        }
        let (m, path) = self.file.as_mut().unwrap();
        // Every stream counts in its own units.
        let cut = (self.cut as i128 * stream.tick.1 as i128 / (stream.tick.0 as i128 * 1_000_000)) as i64;
        if !video && t - self.cut < m.base {
            return Ok(());
        }
        m.write(&Packet { pts: p.pts - cut, dts: p.dts - cut, ..*p })?;
        if video {
            self.guide.push_trace(path, t - self.cut - m.base, p.pointer, resume);
            self.last = self.last.max(t + 1_000_000 * stream.fps.1 as i64 / stream.fps.0.max(1) as i64);
            // Sampling once per GOP leaves the timer at zero for short clips.
            if p.key || p.pts % (stream.fps.0.max(1) as i64 / stream.fps.1.max(1) as i64 / 5).max(1) == 0 {
                self.stats.recorded_ms.store((m.seconds() * 1000.0) as u64, Ordering::Relaxed);
                self.stats.recorded_bytes.store(m.bytes(), Ordering::Relaxed);
            }
        }
        Ok(())
    }

    fn close(&mut self) -> std::io::Result<()> {
        self.finalize(true)
    }

    fn finalize(&mut self, success: bool) -> std::io::Result<()> {
        let Some((m, path)) = self.file.take() else { return Ok(()) };
        let seconds = m.seconds();
        m.finish()?;
        if self.about.audio.files
            && let Some(format) = &self.format
        {
            // Hours of sound do not fit into memory, so the finished file is the source.
            for n in separate_tracks(format) {
                if let Err(e) = replay_av::extract_sound(&path, n - 1, &files::clean(&format.streams[n].title)) {
                    log!("Sound file: {e}");
                }
            }
        }
        let bytes = std::fs::metadata(&path)?.len();
        if let Err(e) = std::mem::take(&mut self.guide).finish(bytes) {
            log!("Recording mouse data: {e}");
        }
        if success {
            (self.events)(Event::Recorded { path, seconds, bytes });
        }
        Ok(())
    }
}

/// Where a replay of this length is kept best.
pub fn plan(c: &Config, bits_per_second: i64) -> Settings {
    use replay_core::config::Keep;
    let seconds = c.buffer_seconds();
    let bytes = bits_per_second as u64 / 8 * seconds as u64;
    let memory = crate::total_memory();
    let fits = bytes <= (memory / 8).min(1 << 30);
    let disk = match c.replay.keep {
        Keep::Auto => !fits,
        // A PC that only swaps records nothing.
        Keep::Memory => bytes > memory / 2,
        Keep::Disk => true,
    };
    let place = if disk { Place::Disk(c.replay.folder.clone().unwrap_or_else(replay_core::paths::buffer)) } else { Place::Memory };
    let limit = if disk { c.replay.limit_gb as u64 * (1 << 30) } else { memory / 2 };
    Settings { keep_secs: seconds, place, max_bytes: limit }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_file_failure_is_reported_once_and_attached_only_to_its_take() {
        let path = std::env::temp_dir().join(format!("replay-occupied-{}-{}", std::process::id(), files::unix_ms()));
        std::fs::File::create_new(&path).unwrap();
        let (tx, rx) = channel();
        let mut store = Store::start(move |e| {
            let _ = tx.send(e);
        });
        let mut config = Config::default();
        config.output.folder = path.clone();
        let request = Record { ticket: 0, title: "Test".into(), audio: config.audio, output: config.output, lead_in: 0. };
        let format = Format {
            streams: vec![replay_core::ring::Stream { tick: (1, 30), fps: (30, 1), width: 64, height: 64, ..Default::default() }],
            ..Default::default()
        };
        store.send.send(Msg::Begin(format, 0)).unwrap();
        for _ in 0..2 {
            assert!(store.begin(request.clone()));
            store.send.send(Msg::Packet(Owned { stream: 0, pointer: None, key: true, pts: 0, dts: 0, data: vec![1] })).unwrap();
            // No later packet can discover the failure.
            store.send.send(Msg::StopRecord).unwrap();
        }
        store.stop();
        let events = rx.try_iter().collect::<Vec<_>>();
        let [Event::WriteFailed { ticket: first, .. }, Event::WriteFailed { ticket: last, .. }] = &events[..] else { panic!("unexpected results {events:?}") };
        assert!(!store.owns(*first));
        assert!(store.owns(*last));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_failed_recovery_export_can_be_retried() {
        use replay_core::ring::{Stream, leftovers, leftovers_seconds};
        let root = std::env::temp_dir().join(format!("replay-recovery-attempt-{}-{}", std::process::id(), files::unix_ms()));
        let active = root.join("active");
        let recovered = root.join("recovered");
        std::fs::create_dir_all(&recovered).unwrap();
        let mut ring = Ring::new(Settings { place: Place::Disk(active.clone()), keep_secs: 60, max_bytes: 0 }).unwrap();
        ring.set_format(Format { streams: vec![Stream { tick: (1, 1), fps: (1, 1), width: 320, height: 200, ..Default::default() }], ..Default::default() })
            .unwrap();
        for t in 0..15 {
            ring.push(&Packet { stream: 0, pts: t, dts: t, key: true, pointer: None, data: b"sample" }).unwrap();
        }
        let _ = ring.snapshot(None).unwrap();
        for entry in std::fs::read_dir(&active).unwrap().flatten() {
            std::fs::copy(entry.path(), recovered.join(entry.file_name())).unwrap();
        }
        drop(ring);
        let mut output = Config::default().output;
        output.folder = root.join("occupied");
        std::fs::write(&output.folder, "occupied").unwrap();
        assert_eq!(leftovers_seconds(&recovered), 15.);
        let job =
            Job { ticket: None, snapshots: leftovers(&recovered), markers: vec![], title: "Demo".into(), output: output.clone(), audio: Audio::default() };
        let errors = Mutex::new(Vec::new());
        save_job(job, &|e| errors.lock().unwrap().push(e));
        let observed = errors.into_inner().unwrap();
        assert!(observed.iter().any(|e| matches!(e, Event::Failed { .. })));
        assert!(observed.iter().any(|e| matches!(e,Event::Recoverable(s) if *s==15.)));
        assert_eq!(leftovers_seconds(&recovered), 15.);
        let mut packets = 0;
        for s in leftovers(&recovered) {
            s.read(|_| {
                packets += 1;
                Ok(())
            })
            .unwrap();
            s.remove_after_use();
        }
        assert_eq!(packets, 15);
        std::fs::remove_file(output.folder).unwrap();
        for folder in [&active, &recovered, &root] {
            std::fs::remove_dir(folder).unwrap();
        }
    }
}
