//! Plays a montage before it is a file. Decoding and sound have threads of their own, the window only shows pictures.

use crate::window::Waker;
use replay_av::{Part, PartSound, Preview, Shown};
use replay_core::log;
use replay_engine::gpu::Gpu;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::core::Interface;

const RATE: u32 = replay_av::RATE;

#[derive(Default, Clone, Debug, PartialEq)]
pub struct Mix {
    pub cues: Vec<replay_av::dub::Cue>,
    pub levels: std::collections::HashMap<std::path::PathBuf, Vec<f32>>,
    pub fade: f64,
    pub joins: replay_av::effects::Joins,
}

impl Mix {
    pub fn at(&self, part: &Part) -> &[f32] {
        self.levels.get(&part.path).map_or(&[], Vec::as_slice)
    }
}

pub enum Cmd {
    Shutdown,
    /// Leave the page without keeping a decoder, source file or GPU surface pool open.
    Release,
    /// New parts, and where to be in them, in seconds of the montage.
    Parts(Vec<Part>, f64, u64),
    Gains(Arc<Mix>),
    /// Position, exact (false during a drag), view revision.
    Seek(f64, bool, u64),
    Play(bool),
    /// The largest size that pictures are shown in.
    Size(u32, u32),
}

#[derive(Default)]
pub struct View {
    revision: u64,
    duration: f64,
    pub picture: Option<(u32, u32, Vec<u8>)>,
    /// Seconds of the montage.
    pub time: f64,
    pub playing: bool,
    pub problem: String,
}

/// Commands pass the decoder queue, audio cancellation does not. In particular
/// this also covers a device which is still opening when the user closes the UI.
#[derive(Default)]
struct Playback {
    allowed: bool,
    active: std::sync::Weak<AtomicBool>,
}

impl Playback {
    fn command(&mut self, c: &Cmd) {
        match c {
            Cmd::Play(true) => {
                self.allowed = true;
                return;
            }
            Cmd::Gains(_) | Cmd::Size(..) => return,
            Cmd::Seek(..) => {} // resume from a new position
            Cmd::Release | Cmd::Parts(..) | Cmd::Shutdown | Cmd::Play(false) => self.allowed = false,
        }
        if let Some(stop) = std::mem::take(&mut self.active).upgrade() {
            stop.store(true, Ordering::Release);
        }
    }
    fn attach(&mut self) -> Option<Arc<AtomicBool>> {
        if !self.allowed {
            return None;
        }
        let stop = Arc::new(AtomicBool::new(false));
        if let Some(old) = std::mem::replace(&mut self.active, Arc::downgrade(&stop)).upgrade() {
            old.store(true, Ordering::Release);
        }
        Some(stop)
    }
}

pub struct Player {
    playback: Arc<Mutex<Playback>>,
    worker: Option<JoinHandle<()>>,
    send: Sender<Cmd>,
    pub view: Arc<Mutex<View>>,
}

impl Player {
    pub fn start(waker: Waker) -> Self {
        let (send, receive) = channel();
        let view: Arc<Mutex<View>> = Default::default();
        let shared = view.clone();
        let playback = Arc::new(Mutex::new(Playback::default()));
        let activity = playback.clone();
        let worker = std::thread::Builder::new()
            .name("player".into())
            .spawn(move || {
                Work {
                    playback: activity,
                    waker,
                    revision: 0,
                    view: shared,
                    parts: Vec::new(),
                    gains: Arc::new(Mutex::new(Arc::new(Mix::default()))),
                    open: None,
                    gpu: None,
                    most: (1280, 720),
                    time: 0.0,
                    step: 1.0 / 60.0,
                }
                .run(receive);
            })
            .ok();
        Player { playback, worker, send, view }
    }

    /// Publish the new playhead synchronously. A frame decoded for a
    /// previous edit list must never reset the position of a reopened project.
    pub fn set_parts(&self, parts: Vec<Part>, time: f64) {
        let mut view = self.view.lock().unwrap();
        view.revision = view.revision.wrapping_add(1);
        view.duration = length(&parts);
        view.time = time.clamp(0., view.duration);
        view.playing = false;
        view.picture = None;
        view.problem.clear();
        self.tell(Cmd::Parts(parts, view.time, view.revision));
    }

    pub fn seek(&self, time: f64) {
        self.position(time, true);
    }
    pub fn drag(&self, time: f64) {
        self.position(time, false);
    }

    /// The user's next edit can arrive before decoding completes. Move the
    /// playhead now and reject frames from older seeks or project revisions.
    fn position(&self, time: f64, exact: bool) {
        let mut view = self.view.lock().unwrap();
        view.revision = view.revision.wrapping_add(1);
        view.time = time.clamp(0., view.duration);
        view.picture = None;
        let cmd = Cmd::Seek(view.time, exact, view.revision);
        drop(view);
        self.tell(cmd);
    }

    pub fn tell(&self, c: Cmd) {
        self.playback.lock().unwrap_or_else(|e| e.into_inner()).command(&c);
        let _ = self.send.send(c);
    }
}

/// A stopped preview must not leave a WASAPI stream running after the window goes away.
/// A faulty audio driver cannot keep the window open indefinitely.
fn finish_worker(worker: &mut Option<JoinHandle<()>>, timeout_ms: u64) {
    let Some(thread) = worker.take() else { return };
    let limit = Instant::now() + Duration::from_millis(timeout_ms);
    while !thread.is_finished() {
        if Instant::now() >= limit {
            log!("Timed out stopping {}", thread.thread().name().unwrap_or("preview"));
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let _ = thread.join();
}

impl Drop for Player {
    fn drop(&mut self) {
        self.tell(Cmd::Shutdown);
        finish_worker(&mut self.worker, 550);
    }
}

/// Which part is on at a moment of the montage, and where in its clip.
pub fn locate(parts: &[Part], t: f64) -> Option<(usize, f64)> {
    let mut begin = 0.0;
    for (n, p) in parts.iter().enumerate() {
        let length = p.seconds();
        if t < begin + length || n + 1 == parts.len() {
            return Some((n, (p.from + (t - begin).max(0.0) * p.speed).min(p.to)));
        }
        begin += length;
    }
    None
}

pub fn length(parts: &[Part]) -> f64 {
    parts.iter().map(Part::seconds).sum()
}

struct Open {
    path: PathBuf,
    preview: Preview,
}

struct Work {
    playback: Arc<Mutex<Playback>>,
    revision: u64,
    waker: Waker,
    view: Arc<Mutex<View>>,
    parts: Vec<Part>,
    gains: Arc<Mutex<Arc<Mix>>>,
    open: Option<Open>,
    /// None until the first clip, then the card that decodes, if there is one.
    gpu: Option<Option<Gpu>>,
    most: (u32, u32),
    time: f64,
    /// How long one picture of the current clip is shown.
    step: f64,
}

impl Work {
    fn run(mut self, commands: Receiver<Cmd>) {
        let _com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let mut early: Vec<Cmd> = Vec::new();
        loop {
            let first = if early.is_empty() {
                match commands.recv() {
                    Ok(c) => c,
                    Err(_) => return,
                }
            } else {
                early.remove(0)
            };
            let mut list = vec![first];
            list.append(&mut early);
            list.extend(commands.try_iter());
            if list.iter().any(|c| matches!(c, Cmd::Shutdown)) {
                return;
            }
            let mut go = None;
            let mut play = false;
            for c in list {
                match c {
                    Cmd::Shutdown => return,
                    Cmd::Release => {
                        play = false;
                        if let Some((t, _)) = go.take() {
                            self.time = t;
                        }
                        self.open = None;
                        self.gpu = None;
                    }
                    Cmd::Parts(p, t, revision) => {
                        self.revision = revision;
                        self.parts = p;
                        go = Some((t, true));
                    }
                    Cmd::Gains(g) => *self.gains.lock().unwrap() = g,
                    Cmd::Seek(t, exact, revision) => {
                        self.revision = revision;
                        go = Some((t, exact));
                    }
                    Cmd::Play(on) => play = on,
                    Cmd::Size(w, h) => {
                        if (w, h) != self.most {
                            self.most = (w.max(64), h.max(64));
                            if let Some(o) = &mut self.open {
                                let _ = o.preview.resize(self.most);
                            }
                            go = go.or(Some((self.time, true)));
                        }
                    }
                }
            }
            if let Some((t, exact)) = go {
                self.time = t.clamp(0.0, (length(&self.parts) - self.step / 2.0).max(0.0));
                let result = self.find(exact, &commands, &mut early);
                self.report(result);
            }
            if play {
                if self.time >= length(&self.parts) - self.step * 1.5 {
                    self.time = 0.0;
                }
                let result = self.play(&commands, &mut early);
                self.view.lock().unwrap().playing = false;
                self.report(result);
            }
        }
    }

    fn report(&self, r: replay_av::Result<()>) {
        let mut v = self.view.lock().unwrap();
        if v.revision != self.revision {
            return;
        }
        v.time = self.time;
        v.problem = match r {
            Ok(()) => String::new(),
            Err(e) => {
                log!("Player: {e}");
                e.to_string()
            }
        };
        drop(v);
        self.waker.wake();
    }

    fn show(&mut self, s: Shown, t: f64) {
        self.time = t;
        let mut v = self.view.lock().unwrap();
        if v.revision != self.revision {
            return;
        }
        v.picture = Some((s.width, s.height, s.pixels));
        v.time = t;
        drop(v);
        self.waker.wake();
    }

    fn device(&mut self) -> Option<Gpu> {
        self.gpu.get_or_insert_with(|| Gpu::on(None).ok().filter(|g| !g.software)).clone()
    }

    fn preview(&mut self, path: &std::path::Path) -> replay_av::Result<&mut Preview> {
        if self.open.as_ref().is_none_or(|o| o.path != path) {
            let gpu = self.device();
            self.open = None;
            let preview = Preview::open(path, gpu.as_ref().map(|g| g.device.as_raw()), self.most)?;
            self.open = Some(Open { path: path.into(), preview });
        }
        let p = &mut self.open.as_mut().unwrap().preview;
        self.step = 1.0 / p.info().rate().clamp(1.0, 1000.0);
        Ok(p)
    }

    /// Shows the picture at `time`. Stops as soon as the user wants another one.
    fn find(&mut self, exact: bool, commands: &Receiver<Cmd>, early: &mut Vec<Cmd>) -> replay_av::Result<()> {
        let Some((n, at)) = locate(&self.parts, self.time) else {
            self.view.lock().unwrap().picture = None;
            return Ok(());
        };
        let path = self.parts[n].path.clone();
        let at = self.parts[n].picture_time(at);
        let exact = exact || self.parts[n].hold.is_some();
        let p = self.preview(&path)?;
        let shown = if exact {
            let mut alive = || {
                early.extend(commands.try_iter());
                !early.iter().any(|c| matches!(c, Cmd::Shutdown | Cmd::Release | Cmd::Seek(..) | Cmd::Parts(..)))
            };
            p.at(at, &mut alive)?
        } else {
            p.near(at)?
        };
        if let Some(s) = shown {
            self.show(s, self.time);
        }
        Ok(())
    }

    fn play(&mut self, commands: &Receiver<Cmd>, early: &mut Vec<Cmd>) -> replay_av::Result<()> {
        let total = length(&self.parts);
        let Some((mut n, _)) = locate(&self.parts, self.time) else { return Ok(()) };
        let Some(stop) = self.playback.lock().unwrap_or_else(|e| e.into_inner()).attach() else { return Ok(()) };
        {
            let mut v = self.view.lock().unwrap();
            if v.revision != self.revision {
                return Ok(());
            }
            v.playing = true;
        }
        self.waker.wake();
        let speaker = Speaker::start(self.parts.clone(), self.time, self.gains.clone(), stop);
        let mut clock = Clock { from: self.time, begun: Instant::now(), shift: 0.0 };
        let mut next = self.time;
        let mut held = None;
        let mut coming = self.prepare(n + 1);
        loop {
            while let Ok(c) = commands.try_recv() {
                match c {
                    Cmd::Gains(g) => *self.gains.lock().unwrap() = g,
                    Cmd::Play(true) => {}
                    Cmd::Play(false) => return Ok(()),
                    Cmd::Size(w, h) if (w, h) != self.most => {
                        self.most = (w.max(64), h.max(64));
                        if let Some(o) = &mut self.open {
                            o.preview.resize(self.most)?;
                        }
                    }
                    Cmd::Size(..) => {}
                    c @ Cmd::Seek(..) => {
                        // Goes on from there.
                        early.push(c);
                        early.push(Cmd::Play(true));
                        return Ok(());
                    }
                    c => {
                        early.push(c);
                        return Ok(());
                    }
                }
            }
            if next >= total - 0.001 {
                self.time = total;
                return Ok(());
            }
            let (now, at) = locate(&self.parts, next).unwrap();
            if now != n {
                n = now;
                if let Some(Ok(Ok(o))) = coming.take().map(JoinHandle::join) {
                    self.open = Some(o);
                }
                coming = self.prepare(n + 1);
            }
            let path = self.parts[n].path.clone();
            let speed = self.parts[n].speed;
            let at = self.parts[n].picture_time(at);
            // Update overlays and the playhead without decoding and
            // transferring the same still to the UI 60 times per second.
            let repeat = held == Some(n);
            let shown = if repeat { None } else { self.preview(&path)?.at(at, &mut || true)? };
            held = self.parts[n].hold.filter(|_| repeat || shown.is_some()).map(|_| n);
            let wait = next - clock.now(speaker.as_ref());
            if wait > 0.0 {
                std::thread::sleep(Duration::from_secs_f64(wait.min(0.5)));
            }
            if let Some(s) = shown {
                self.show(s, next);
            } else if repeat {
                self.time = next;
                let mut v = self.view.lock().unwrap();
                if v.revision == self.revision {
                    v.time = next;
                }
                drop(v);
                self.waker.wake();
            }
            // More than 60 pictures a second are not worth the work here.
            next += (self.step / speed).max(1.0 / 60.0);
            let late = clock.now(speaker.as_ref());
            if late > next + 0.05 {
                next = late;
            }
        }
    }

    /// Opens the part after this one, so the cut is as quick in the preview as it is in the file.
    fn prepare(&mut self, n: usize) -> Option<JoinHandle<replay_av::Result<Open>>> {
        let part = self.parts.get(n)?.clone();
        let before = &self.parts[n - 1];
        if before.path == part.path && (part.picture_time(part.from) - before.picture_time(before.to)).abs() < 0.001 {
            return None;
        }
        let (gpu, most) = (self.device(), self.most);
        std::thread::Builder::new()
            .name("next part".into())
            .spawn(move || {
                let mut preview = Preview::open(&part.path, gpu.as_ref().map(|g| g.device.as_raw()), most)?;
                preview.at(part.picture_time(part.from), &mut || true)?;
                Ok(Open { path: part.path, preview })
            })
            .ok()
    }
}

/// The time of the sound, without its steps of 10 ms.
struct Clock {
    from: f64,
    begun: Instant,
    shift: f64,
}

impl Clock {
    fn now(&mut self, s: Option<&Speaker>) -> f64 {
        let smooth = self.from + self.begun.elapsed().as_secs_f64() + self.shift;
        if let Some(heard) = s.and_then(Speaker::heard) {
            let wrong = self.from + heard - smooth;
            self.shift += if wrong.abs() > 0.15 { wrong } else { wrong * 0.05 };
        }
        smooth
    }
}

/// Plays the sound of the montage until it is dropped.
struct Speaker {
    worker: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    /// Samples that were heard, or -1 while there is no sound.
    heard: Arc<AtomicI64>,
}

impl Speaker {
    /// Comes back when the sound begins. None without a device.
    fn start(parts: Vec<Part>, from: f64, gains: Arc<Mutex<Arc<Mix>>>, stop: Arc<AtomicBool>) -> Option<Self> {
        if std::env::var_os("REPLAY_TEST_SILENT").is_some() {
            return None;
        }
        let heard = Arc::new(AtomicI64::new(-1));
        let (s, h) = (stop.clone(), heard.clone());
        let (begun, wait) = channel();
        let worker = std::thread::Builder::new()
            .name("speaker".into())
            .spawn(move || {
                let _com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                if let Err(e) = speak(&parts, from, &gains, &s, &h, &begun) {
                    log!("No sound in the preview: {e}");
                }
                h.store(-1, Ordering::Relaxed);
            })
            .ok()?;
        // Everything takes its time on the first use, but a broken device must not block the picture.
        // Own the stop signal before waiting. A slow endpoint can otherwise start playing
        // after this function has given up and lost its last way to stop the worker.
        let speaker = Speaker { worker: Some(worker), stop, heard };
        let by = Instant::now() + Duration::from_millis(800);
        while !speaker.stop.load(Ordering::Acquire) && Instant::now() < by {
            match wait.recv_timeout(Duration::from_millis(12)) {
                Ok(()) => return Some(speaker),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
            }
        }
        None
    }

    fn heard(&self) -> Option<f64> {
        let n = self.heard.load(Ordering::Relaxed);
        (n >= 0).then_some(n as f64 / RATE as f64)
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        finish_worker(&mut self.worker, 140);
    }
}

// Guard the device boundary even for invalid float samples in imported files.
fn preview_level(value: f32, sample: i64, remaining: i64) -> f32 {
    if !value.is_finite() {
        return 0.0;
    }
    let ramp = (sample.min(remaining) as f32 / (RATE as f32 * 0.008)).clamp(0.0, 1.0);
    value.clamp(-0.97, 0.97) * ramp
}

/// Fades only this stream, never the session or the user's system volume. Drop also
/// covers early returns (device change, decoder error, invalidated audio clock).
struct OutputStream(IAudioClient, bool);
impl Drop for OutputStream {
    fn drop(&mut self) {
        unsafe {
            if self.1 {
                if let Ok(volume) = self.0.GetService::<IAudioStreamVolume>() {
                    // Never raise a quiet or already muted channel on exit.
                    let mut before = [0., 0.];
                    let _ = volume.GetAllVolumes(&mut before);
                    for gain in [0.60, 0.25, 0.06, 0.0] {
                        if volume.SetAllVolumes(&attenuate(before, gain)).is_err() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(4));
                    }
                }
                let _ = self.0.Stop();
            }
            let _ = self.0.Reset();
        }
    }
}

fn attenuate(channels: [f32; 2], factor: f32) -> [f32; 2] {
    channels.map(|v| if v.is_finite() { v.clamp(0., 1.) * factor.clamp(0., 1.) } else { 0. })
}

fn speak(parts: &[Part], from: f64, gains: &Mutex<Arc<Mix>>, stop: &AtomicBool, heard: &AtomicI64, begun: &Sender<()>) -> Result<(), String> {
    let text = |e: windows::core::Error| e.message();
    let words = |e: replay_av::Error| e.to_string();
    unsafe {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(text)?;
        let client: IAudioClient = all.GetDefaultAudioEndpoint(eRender, eConsole).map_err(text)?.Activate(CLSCTX_ALL, None).map_err(text)?;
        let format =
            WAVEFORMATEX { wFormatTag: 3, nChannels: 2, nSamplesPerSec: RATE, nAvgBytesPerSec: RATE * 8, nBlockAlign: 8, wBitsPerSample: 32, cbSize: 0 };
        // 150 ms, so that a busy PC does not make it stutter.
        client
            .Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, 1_500_000, 0, &format, None)
            .map_err(text)?;
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        let room = client.GetBufferSize().map_err(text)?;
        let render: IAudioRenderClient = client.GetService().map_err(text)?;
        let (mut n, at) = locate(parts, from).ok_or("nothing to play")?;
        let mut done: f64 = parts[..n].iter().map(Part::seconds).sum();
        let mut volumes = gains.lock().unwrap().clone();
        let mut source = PartSound::part(&parts[n], at, volumes.at(&parts[n])).map_err(words)?;
        let mut dub = replay_av::dub::Mixer::default();
        let mut written = 0i64;
        let mut stream = OutputStream(client.clone(), false);
        let total = ((length(parts) - from).max(0.0) * RATE as f64).round() as i64;
        let mut sound = Vec::new();
        while !stop.load(Ordering::Acquire) {
            let waiting = client.GetCurrentPadding().map_err(text)?;
            heard.store(written - waiting as i64, Ordering::Relaxed);
            let free = room - waiting;
            if free < RATE / 100 {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            let now = gains.lock().unwrap().clone();
            if !Arc::ptr_eq(&now, &volumes) {
                volumes = now;
                source.set_gains(volumes.at(&parts[n]));
            }
            // Up to the end of this part, and then the next one.
            let position = from + written as f64 / RATE as f64;
            let left = ((done + parts[n].seconds() - position) * RATE as f64) as i64;
            sound.clear();
            if left > 0 {
                let count = (free as i64).min(left) as usize;
                source.next(count, &mut sound).map_err(words)?;
            } else if n + 1 < parts.len() {
                done += parts[n].seconds();
                n += 1;
                source = PartSound::part(&parts[n], parts[n].from, volumes.at(&parts[n])).map_err(words)?;
                continue;
            } else {
                sound.resize(free as usize * 2, 0.0);
            }
            let count = sound.len() as u32 / 2;
            if stop.load(Ordering::Acquire) {
                break;
            }
            if count == 0 || count > free || sound.len() % 2 != 0 {
                return Err("invalid preview block".into());
            }
            let origin = (from * RATE as f64).round() as i64;
            if !volumes.joins.empty() {
                for (n, frame) in sound.chunks_exact_mut(2).enumerate() {
                    let dip = volumes.joins.level(from + (written + n as i64) as f64 / RATE as f64);
                    frame[0] *= dip;
                    frame[1] *= dip;
                }
            }
            dub.mix(&volumes.cues, origin + written, origin + total, &mut sound).map_err(words)?;
            let to = render.GetBuffer(count).map_err(text)? as *mut f32;
            for (i, s) in sound.iter().enumerate() {
                let index = written + (i / 2) as i64;
                let fade = if volumes.fade > 0. {
                    let a = from + index as f64 / RATE as f64;
                    let b = (total - index - 1) as f64 / RATE as f64;
                    (a.min(b) / volumes.fade).clamp(0., 1.) as f32
                } else {
                    1.
                };
                *to.add(i) = preview_level(*s * fade, index, total - index - 1);
            }
            let discard = stop.load(Ordering::Acquire);
            render.ReleaseBuffer(count, if discard { AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 } else { 0 }).map_err(text)?;
            if discard {
                break;
            }
            written += count as i64;
            if !stream.1 {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                client.Start().map_err(text)?;
                stream.1 = true;
                let _ = begun.send(());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_has_safe_edges_and_never_emits_invalid_samples() {
        assert_eq!(preview_level(1.0, 0, 4000), 0.0);
        assert_eq!(preview_level(1.0, 4000, 0), 0.0);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(preview_level(bad, 800, 800), 0.0);
        }
        assert_eq!(preview_level(-0.5, 800, 800), -0.5);
        assert!(preview_level(8.0, 800, 800) < 1.0);
    }

    #[test]
    fn cancellation_also_covers_a_busy_decoder_and_a_late_audio_device() {
        let mut playback = Playback::default();
        assert!(playback.attach().is_none());
        for _ in 0..500 {
            playback.command(&Cmd::Play(true));
            let first = playback.attach().unwrap();
            playback.command(&Cmd::Seek(0.5, true, 1));
            assert!(first.load(Ordering::Acquire));
            let moved = playback.attach().unwrap();
            playback.command(&Cmd::Size(320, 180));
            assert!(!moved.load(Ordering::Acquire));
            playback.command(&Cmd::Play(false));
            assert!(moved.load(Ordering::Acquire));
            assert!(playback.attach().is_none());
            playback.command(&Cmd::Play(true));
            let late = playback.attach().unwrap();
            playback.command(&Cmd::Shutdown);
            assert!(late.load(Ordering::Acquire));
            assert!(playback.attach().is_none());
        }
    }

    #[test]
    fn closing_does_not_increase_stream_volume() {
        for channels in [[0., 0.], [0.03, 0.05], [1., 0.2], [0., 1.]] {
            let mut previous = channels;
            for fraction in [0.60, 0.25, 0.06, 0.] {
                let current = attenuate(channels, fraction);
                assert!(current[0] <= previous[0] && current[1] <= previous[1]);
                previous = current;
            }
            assert_eq!(previous, [0., 0.]);
        }
        assert_eq!(attenuate([f32::NAN, f32::INFINITY], 0.6), [0., 0.]);
    }

    #[test]
    fn closing_reaps_the_preview_worker() {
        let mut player = Player::start(Waker::NONE);
        player.tell(Cmd::Shutdown);
        finish_worker(&mut player.worker, 500);
        assert!(player.send.send(Cmd::Play(true)).is_err());
    }

    #[test]
    fn moments_are_found_in_their_parts() {
        let part = |from, to, speed| Part { hold: None, path: "a".into(), from, to, speed };
        let parts = [part(10.0, 12.0, 1.0), part(20.0, 21.0, 0.5), part(5.0, 6.0, 1.0)];
        assert_eq!(length(&parts), 5.0);
        assert_eq!(locate(&parts, 1.5), Some((0, 11.5)));
        assert_eq!(locate(&parts, 3.0), Some((1, 20.5)));
        assert_eq!(locate(&parts, 4.5), Some((2, 5.5)));
        assert_eq!(locate(&parts, 99.0), Some((2, 6.0)));
        assert_eq!(locate(&[], 0.0), None);
    }
}
