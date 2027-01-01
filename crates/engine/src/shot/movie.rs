//! A small independent region capture for GIF. No audio device, ring,
//! hotkey registration, temporary video or full-screen pixel readback.
use super::select::selected;
use crate::{
    capture::{Got, Options, Signal, Source, Timer, Wanted},
    gpu::{self, Converter, Gpu, now},
};
use replay_av::GifWriter;
use replay_core::{
    SECOND,
    config::{Crop, Method},
    ipc::Selection,
    tr,
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::*},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Clone, Copy)]
pub struct Settings {
    pub selection: Selection,
    pub longest: u32,
    pub fps: u32,
    pub seconds: u32,
    pub cursor: bool,
}

impl Settings {
    fn crop(self) -> Result<Crop, String> {
        Crop::select(self.selection.size, self.selection.area)
            .ok_or_else(|| tr("Выделите область от 32 × 32 пикселей", "Select at least 32 × 32 pixels").to_owned())
    }
    pub fn size(self) -> Result<(u32, u32), String> {
        let (_, _, w, h) = self.crop()?.area;
        if !(64..=1280).contains(&self.longest) || !(5..=30).contains(&self.fps) || !(1..=60).contains(&self.seconds) {
            return Err(tr("Проверьте размер и длительность GIF", "Check GIF size and duration").into());
        }
        let scale = (self.longest as f64 / w.max(h) as f64).min(1.);
        let dim = |v: u32| ((v as f64 * scale * 0.5).round() as u32 * 2).max(2);
        Ok((dim(w), dim(h)))
    }
}

pub struct Saved {
    pub path: PathBuf,
    pub bytes: u64,
    pub slots: u32,
    pub frames: u32,
}

type Outcome = Result<Option<Saved>, String>;

const RUN: u32 = 0;
const PAUSE: u32 = 1;
const SAVE: u32 = 2;
const DISCARD: u32 = 3;
const STATE: u32 = 3;

struct Shared {
    mode: AtomicU32,
    slots: AtomicU32,
    stop: Signal,
}

pub struct Capture {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<Outcome>>,
}

impl Capture {
    pub fn start(settings: Settings, to: PathBuf, wake: impl FnOnce() + Send + 'static) -> Result<Self, String> {
        settings.size()?;
        let shared = Arc::new(Shared { mode: AtomicU32::new(RUN), slots: AtomicU32::new(0), stop: Signal::new(true).map_err(|e| e.message())? });
        let state = shared.clone();
        let worker = thread::Builder::new()
            .name("GIF region".into())
            .spawn(move || {
                crate::keep_com();
                let result = record(settings, to, &state);
                wake();
                result
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { shared, worker: Some(worker) })
    }
    pub fn paused(&self) -> bool {
        self.shared.mode.load(Acquire) & STATE == PAUSE
    }
    pub fn finishing(&self) -> bool {
        self.shared.mode.load(Acquire) & STATE >= SAVE
    }
    pub fn slots(&self) -> u32 {
        self.shared.slots.load(Acquire)
    }
    pub fn toggle_pause(&self) {
        // Bump a generation on every transition. A very quick pause and
        // resume must invalidate the previous frame pool too.
        let _ = self.shared.mode.try_update(AcqRel, Acquire, |v| (v & STATE < SAVE).then_some(v.wrapping_add(4) ^ 1));
    }
    pub fn stop(&self, save: bool) {
        if self.shared.mode.try_update(AcqRel, Acquire, |v| (v & STATE < SAVE).then_some(if save { SAVE } else { DISCARD })).is_ok() {
            self.shared.stop.set();
        }
    }
    pub fn poll(&mut self) -> Option<Outcome> {
        if !self.worker.as_ref()?.is_finished() {
            return None;
        }
        Some(self.worker.take()?.join().unwrap_or_else(|_| Err(tr("Запись GIF прервана", "GIF capture interrupted").to_owned())))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.stop(false);
            let _ = worker.join();
        }
    }
}

fn interrupted() -> String {
    tr("Изменились параметры экрана. Выделите область заново.", "The display changed. Select the area again.").into()
}

fn record(settings: Settings, to: PathBuf, state: &Shared) -> Outcome {
    let _pixels = gpu::physical_pixels();
    let selection = settings.selection;
    let monitor = selected(&selection)?;
    let crop = settings.crop()?;
    let size = settings.size()?;
    let fps = settings.fps;
    let limit = settings.seconds * fps;
    let mut writer = GifWriter::new(&to, size, fps).map_err(|e| e.text)?;
    let err = |e: windows::core::Error| e.message();
    let gpu = Gpu::open(monitor).map_err(err)?;
    let mut converter = Converter::new(&gpu, size, true, false, false, true).map_err(err)?;
    let options = Options { method: Method::Auto, cursor: settings.cursor, fps: fps as f64, hdr: true };
    let timer = Timer::new().map_err(err)?;
    let mut slots = 0;
    let mut frames = 0;
    while slots < limit {
        let mode = state.mode.load(Acquire);
        match mode & STATE {
            PAUSE => {
                thread::park_timeout(Duration::from_millis(30));
                continue;
            }
            SAVE | DISCARD => break,
            _ => {}
        }
        if selected(&selection)? != monitor {
            return Err(interrupted());
        }
        let mut source = Source::open(&gpu, Wanted::Region(monitor, crop), &options).map_err(err)?;
        let deadline = now() + SECOND * 3;
        let (mut epoch, first) = (None, slots);
        while slots < limit && state.mode.load(Acquire) == mode {
            if let Some(start) = epoch {
                let at = start + SECOND * i64::from(slots - first) / i64::from(fps);
                if !timer.until(at, &state.stop) || state.mode.load(Acquire) != mode {
                    break;
                }
            }
            let wait = if epoch.is_none() { SECOND / 25 } else { SECOND / 300 };
            let got = source.wait(0, now() + wait, &state.stop).map_err(err)?;
            if state.mode.load(Acquire) != mode {
                break;
            }
            if matches!(got, Got::Changed) || selected(&selection)? != monitor {
                return Err(interrupted());
            }
            if epoch.is_none() && matches!(got, Got::Nothing) {
                if now() > deadline {
                    return Err(tr("Нет кадров от экрана", "No frames received from the display").into());
                }
                continue;
            }
            let time = now();
            let start = *epoch.get_or_insert(time);
            if time - start > SECOND * i64::from(settings.seconds + 3) {
                return Err(interrupted());
            }
            let actual = first + (((time - start) * i64::from(fps) + SECOND / 2) / SECOND) as u32;
            let slot = actual.max(slots).min(limit - 1);
            if matches!(got, Got::New(_)) {
                let picture = source.picture().ok_or_else(interrupted)?;
                let out = converter.plain(picture, &source.look(), source.pointer()).map_err(err)?;
                let pixels = gpu.read(&out, 4).map_err(err)?;
                if state.mode.load(Acquire) != mode {
                    break;
                }
                writer.push(slot, &pixels).map_err(|e| e.text)?;
                frames += 1;
            }
            slots = slot + 1;
            state.slots.store(slots, Release);
        }
    }
    let mode = state.mode.try_update(AcqRel, Acquire, |v| (v & STATE < SAVE).then_some(SAVE)).unwrap_or_else(|v| v);
    if mode & STATE == DISCARD || frames == 0 {
        return Ok(None);
    }
    let bytes = writer.finish(slots).map_err(|e| e.text)?;
    Ok(Some(Saved { path: to, bytes, slots, frames }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn area_only_shrinks_and_never_grows_past_the_display() {
        let mut settings = Settings {
            selection: Selection { origin: (-1920, 0), size: (1920, 1080), area: (11, 17, 641, 959) },
            cursor: true,
            seconds: 30,
            fps: 15,
            longest: 480,
        };
        assert_eq!(settings.size().unwrap(), (320, 480));
        settings.longest = 1280;
        assert_eq!(settings.size().unwrap(), (640, 958));
        settings.selection.area.2 = 31;
        assert!(settings.size().is_err());
        settings.selection.area.2 = 1912;
        assert!(settings.size().is_err());
    }

    #[test]
    #[ignore = "Captures a small real desktop region, then removes the test output"]
    fn live_pause_cancel_and_finish() {
        let _coord = gpu::physical_pixels();
        let (r, _, _) = gpu::info(gpu::main_monitor()).unwrap();
        let selection = Selection { origin: (r.left, r.top), size: ((r.right - r.left) as u32, (r.bottom - r.top) as u32), area: (7, 9, 641, 361) };
        let home = std::env::temp_dir().join(format!("replay-gif-short-{}-{}", std::process::id(), replay_core::files::unix_ms()));
        std::fs::create_dir(&home).unwrap();
        struct Clean(PathBuf);
        impl Drop for Clean {
            fn drop(&mut self) {
                std::fs::remove_dir_all(&self.0).unwrap();
            }
        }
        let _owned = Clean(home.clone());
        let path = home.join("test.gif");
        for (cursor, save) in [(true, false), (false, true), (true, true)] {
            let start = std::time::Instant::now();
            let mut movie = Capture::start(Settings { selection, longest: 480, fps: 15, seconds: 2, cursor }, path.clone(), || {}).unwrap();
            while movie.slots() < 7 && start.elapsed() < Duration::from_secs(3) && !movie.finishing() {
                thread::sleep(Duration::from_millis(10));
            }
            assert!(movie.slots() >= 7);
            movie.toggle_pause();
            assert!(movie.paused());
            thread::sleep(Duration::from_millis(120));
            let last = movie.slots();
            thread::sleep(Duration::from_millis(250));
            assert_eq!(last, movie.slots());
            movie.toggle_pause();
            if !save || !cursor {
                thread::sleep(Duration::from_millis(490));
                movie.stop(save);
            }
            let result = loop {
                if let Some(result) = movie.poll() {
                    break result.unwrap();
                }
                assert!(start.elapsed() < Duration::from_secs(7));
                thread::sleep(Duration::from_millis(5));
            };
            if save {
                let done = result.unwrap();
                println!("cursor {cursor} · {} slots · {} pictures · {} bytes in {:?}", done.slots, done.frames, done.bytes, start.elapsed());
                assert!(done.frames >= 2 && done.slots > last);
                if cursor {
                    assert_eq!(done.slots, 30);
                }
                let data = std::fs::read(&path).unwrap();
                assert_eq!(&data[..6], b"GIF89a");
                assert_eq!(&data[6..10], &[224, 1, 14, 1]); // 480x270
                assert_eq!(data.last(), Some(&0x3b));
                std::fs::remove_file(&path).unwrap();
            } else {
                assert!(result.is_none());
            }
            assert_eq!(home.read_dir().unwrap().count(), 0);
        }
    }
}
