//! The clips on the disk and their small pictures.

mod catalog;
use crate::canvas::{Canvas, Image};
use crate::window::Waker;
pub use catalog::{Catalog, Label};
use replay_core::files::{self, Moment};
use replay_core::{log, paths};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex, Weak};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Video,
    Picture,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub path: PathBuf,
    /// Without the date that RePlay adds.
    pub title: String,
    pub game: String,
    pub changed: i64,
    pub when: Moment,
    pub bytes: u64,
    pub kind: Kind,
    /// Stays the same as long as the file does.
    pub key: u64,
    pub(crate) search: String,
}

impl Clip {
    /// Compute once on the directory worker, never in the input loop.
    pub fn index_search(&mut self) {
        let when = self.when;
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        self.search = format!(
            "{} {} {} {:04}-{:02}-{:02} {:02}.{:02}.{:04}",
            self.title, self.game, name, when.year, when.month, when.day, when.day, when.month, when.year
        )
        .to_lowercase();
    }
}

pub fn kind_of(path: &Path) -> Option<Kind> {
    if path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".replay-")) {
        return None;
    }
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "mp4" | "mkv" | "mov" | "webm" => Some(Kind::Video),
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "tif" | "tiff" | "webp" => Some(Kind::Picture),
        _ => None,
    }
}

/// `Counter-Strike 2 - Ace 2026-12-31 18-30-05` without its end.
pub(crate) fn without_date(name: &str) -> &str {
    let name = name.strip_suffix(')').and_then(|n| n.rsplit_once(" (")).filter(|n| n.1.chars().all(|c| c.is_ascii_digit())).map_or(name, |n| n.0);
    let end = name.len().saturating_sub(20);
    match name.get(end..) {
        Some(d) if d.len() == 20 && d.bytes().zip(b" 0000-00-00 00-00-00".iter()).all(|(c, p)| if *p == b'0' { c.is_ascii_digit() } else { c == *p }) => {
            &name[..end]
        }
        _ => name,
    }
}

pub fn read_clip(path: &Path, game: &str) -> Option<Clip> {
    describe(path, game, std::fs::metadata(path).ok()?)
}

fn describe(path: &Path, game: &str, about: std::fs::Metadata) -> Option<Clip> {
    let kind = kind_of(path)?;
    if !about.is_file() {
        return None;
    }
    let changed = about.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64;
    let name = path.file_stem()?.to_string_lossy().into_owned();
    let title = without_date(&name).to_string();
    let key = crate::ui::id(&path.to_string_lossy(), (changed as usize).wrapping_mul(31).wrapping_add(about.len() as usize));
    let mut c =
        Clip { path: path.into(), title, game: game.into(), changed, when: files::local(changed), bytes: about.len(), kind, key, search: String::new() };
    c.index_search();
    Some(c)
}

pub fn scan(folder: &Path) -> Vec<Clip> {
    let mut list = Vec::new();
    for e in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            let game = e.file_name().to_string_lossy().into_owned();
            for e in std::fs::read_dir(&path).into_iter().flatten().flatten() {
                // Windows already returned the file attributes with this
                // directory entry. Avoid opening every clip a second time.
                if let Ok(meta) = e.metadata() {
                    list.extend(describe(&e.path(), &game, meta));
                }
            }
        } else if let Ok(meta) = e.metadata() {
            list.extend(describe(&path, "", meta));
        }
    }
    list.sort_by(|a, b| b.changed.cmp(&a.changed).then_with(|| a.path.cmp(&b.path)));
    list
}

pub struct Library {
    pub catalog: Catalog,
    send: Option<Sender<PathBuf>>,
    pub clips: Arc<Mutex<Arc<Vec<Clip>>>>,
    pub ready: Arc<std::sync::atomic::AtomicBool>,
}

impl Library {
    pub fn start(waker: Waker) -> Self {
        let (send, receive) = channel::<PathBuf>();
        let clips: Arc<Mutex<Arc<Vec<Clip>>>> = Default::default();
        let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (shared, done) = (clips.clone(), ready.clone());
        let _ = std::thread::Builder::new().name("library".into()).spawn(move || {
            crate::gently();
            let mut cleaned = false;
            while let Ok(mut folder) = receive.recv() {
                while let Ok(f) = receive.try_recv() {
                    folder = f;
                }
                let list = scan(&folder);
                if !std::mem::replace(&mut cleaned, true) {
                    clean_cache(&list);
                }
                *shared.lock().unwrap() = Arc::new(list);
                done.store(true, std::sync::atomic::Ordering::Relaxed);
                waker.wake();
            }
        });
        Library { catalog: Catalog::open(paths::data().join("library.json")), send: Some(send), clips, ready }
    }

    pub fn fixed(list: Vec<Clip>) -> Self {
        Library { catalog: Catalog::default(), send: None, clips: Arc::new(Mutex::new(Arc::new(list))), ready: Arc::new(true.into()) }
    }

    pub fn look(&self, folder: &Path) {
        if let Some(s) = &self.send {
            let _ = s.send(folder.into());
        }
    }

    pub fn list(&self) -> Arc<Vec<Clip>> {
        self.clips.lock().unwrap().clone()
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Takes them out at once. The next look at the disk confirms it.
    pub fn forget(&self, gone: &[PathBuf]) {
        let mut l = self.clips.lock().unwrap();
        let gone: HashSet<_> = gone.iter().collect();
        *l = Arc::new(l.iter().filter(|c| !gone.contains(&c.path)).cloned().collect());
    }
}

/// Small pictures of clips that are gone.
fn clean_cache(list: &[Clip]) {
    let keys: HashSet<String> = list.iter().map(|c| format!("{:016x}", c.key)).collect();
    for e in std::fs::read_dir(paths::thumbs()).into_iter().flatten().flatten() {
        let p = e.path();
        let ours = p.extension().is_some_and(|x| x == "jpg" || x == "json");
        let name = p.file_stem().unwrap_or_default().to_string_lossy();
        if ours && name.len() == 16 && name.bytes().all(|c| c.is_ascii_hexdigit()) && !keys.contains(name.as_ref()) && e.file_type().is_ok_and(|t| t.is_file())
        {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// What is inside of a clip.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Inside {
    pub seconds: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub markers: u32,
}

#[derive(Clone)]
struct Want {
    key: u64,
    path: PathBuf,
    kind: Kind,
    /// Seconds into the clip. None for the picture that stands for all of it, which is kept on the disk.
    at: Option<(f64, bool)>,
    width: u32,
}

struct Got {
    life: Weak<()>,
    key: u64,
    picture: Option<(u32, u32, Vec<u8>)>,
    inside: Inside,
}

enum Slot {
    Waiting(Arc<()>),
    Ready(Image, Inside),
    Failed(Inside),
}

type Line = Arc<(Mutex<(Vec<(Want, Weak<()>)>, bool)>, Condvar)>;

/// Makes small pictures when they are about to be seen, and keeps the last few hundred.
pub struct Thumbs {
    line: Line,
    got: Arc<Mutex<Vec<Got>>>,
    slots: HashMap<u64, (Slot, u32)>,
    frame: u32,
    canvas: u32,
}

impl Thumbs {
    pub fn start(waker: Waker) -> Self {
        let line: Line = Default::default();
        let got: Arc<Mutex<Vec<Got>>> = Default::default();
        // Two at a time: the disk and the CPU may have better things to do.
        for _ in 0..2 {
            let (line, got) = (line.clone(), got.clone());
            let _ = std::thread::Builder::new().name("thumbs".into()).spawn(move || {
                crate::gently();
                loop {
                    let (want, life) = {
                        let mut l = line.0.lock().unwrap();
                        loop {
                            if l.1 {
                                return;
                            }
                            // The last one was asked for by what is on the screen now.
                            match l.0.pop() {
                                Some(w) => break w,
                                None => l = line.1.wait(l).unwrap(),
                            }
                        }
                    };
                    if life.strong_count() == 0 {
                        continue;
                    }
                    let (picture, inside) = match make(&want, &mut || life.strong_count() != 0) {
                        Ok((p, i)) => (Some(p), i),
                        Err(e) => {
                            if life.strong_count() == 0 {
                                continue;
                            }
                            log!("No picture of {}: {e}", want.path.display());
                            (None, Inside::default())
                        }
                    };
                    if life.strong_count() == 0 {
                        continue;
                    }
                    got.lock().unwrap().push(Got { key: want.key, picture, inside, life });
                    waker.wake();
                }
            });
        }
        Thumbs { line, got, slots: HashMap::new(), frame: 0, canvas: 0 }
    }

    /// Once per frame, before anything is asked for.
    pub fn collect(&mut self, c: &Canvas) {
        self.frame = self.frame.wrapping_add(1);
        if self.canvas != c.serial {
            // The graphics card has forgotten everything.
            self.canvas = c.serial;
            self.slots.clear();
        }
        let now = self.frame;
        let full = self.slots.len() > 400;
        self.slots.retain(|_, (s, f)| {
            let age = now.wrapping_sub(*f);
            age <= 1 || (!matches!(s, Slot::Waiting(_)) && (!full || age <= 2))
        });
        self.line.0.lock().unwrap().0.retain(|(_, life)| life.strong_count() > 0);
        for g in std::mem::take(&mut *self.got.lock().unwrap()) {
            if !matches!(self.slots.get(&g.key),Some((Slot::Waiting(active),_)) if g.life.ptr_eq(&Arc::downgrade(active))) {
                continue;
            }
            let image = g.picture.and_then(|(w, h, p)| c.load(w, h, &p).ok());
            let slot = match image {
                Some(i) => Slot::Ready(i, g.inside),
                None => Slot::Failed(g.inside),
            };
            self.slots.insert(g.key, (slot, self.frame));
        }
    }

    fn ask(&mut self, w: Want) -> Option<(Option<&Image>, Inside)> {
        let (key, frame) = (w.key, self.frame);
        let slot = self.slots.entry(key).or_insert_with(|| {
            let mut l = self.line.0.lock().unwrap();
            let life = Arc::new(());
            l.0.push((w, Arc::downgrade(&life)));
            self.line.1.notify_one();
            (Slot::Waiting(life), frame)
        });
        slot.1 = frame;
        match &slot.0 {
            Slot::Waiting(_) => None,
            Slot::Ready(i, a) => Some((Some(i), *a)),
            Slot::Failed(a) => Some((None, *a)),
        }
    }

    pub fn of(&mut self, clip: &Clip) -> Option<(Option<&Image>, Inside)> {
        self.ask(Want { key: clip.key, path: clip.path.clone(), kind: clip.kind, at: None, width: 480 })
    }

    /// The source stamp participates in the key so replacing a file
    /// cannot display stale preview frames in the library.
    pub fn scrub(&mut self, clip: &Clip, seconds: f64) -> Option<&Image> {
        let key = crate::ui::id("silent card", (clip.key ^ seconds.to_bits()) as usize);
        self.ask(Want { key, path: clip.path.clone(), kind: Kind::Video, at: Some((seconds, false)), width: 320 })?.0
    }

    /// For the timeline of the editor.
    pub fn moment(&mut self, path: &Path, seconds: f64, precise: bool) -> Option<&Image> {
        let key = crate::ui::id(&path.to_string_lossy(), ((seconds * 1_000_000.).round() as usize).wrapping_mul(2) | usize::from(precise));
        self.ask(Want { key, path: path.into(), kind: Kind::Video, at: Some((seconds, precise)), width: 160 })?.0
    }

    /// Everything that was asked for is there.
    pub fn are_quiet(&self) -> bool {
        !self.slots.values().any(|s| matches!(s.0, Slot::Waiting(_)))
    }

    /// Forgets what was asked for and is not made yet, because something else is shown now.
    pub fn drop_waiting(&mut self) {
        self.slots.retain(|_, s| !matches!(s.0, Slot::Waiting(_)));
        self.line.0.lock().unwrap().0.clear();
    }

    #[cfg(test)]
    pub fn wait(&self) {
        for _ in 0..400 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            if self.got.lock().unwrap().len() >= self.slots.values().filter(|s| matches!(s.0, Slot::Waiting(_))).count() {
                return;
            }
        }
    }
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        self.line.0.lock().unwrap().1 = true;
        self.line.1.notify_all();
    }
}

fn make(w: &Want, alive: &mut dyn FnMut() -> bool) -> Result<((u32, u32, Vec<u8>), Inside), String> {
    let text = |e: replay_av::Error| e.to_string();
    if let Some((at, precise)) = w.at {
        if precise {
            let frame = replay_av::detail_thumbnail(&w.path, at, w.width, alive).map_err(text)?.ok_or("unavailable frame")?;
            return Ok(((frame.width, frame.height, frame.pixels), Inside::default()));
        }
        return Ok((replay_av::thumbnail(&w.path, at, w.width).map_err(text)?, Inside::default()));
    }
    let (jpg, about) = (paths::thumbs().join(format!("{:016x}.jpg", w.key)), paths::thumbs().join(format!("{:016x}.json", w.key)));
    if let (Ok(p), Ok(a)) = (replay_engine::picture::load_bounded(&jpg, (w.width, 1024)).map(|(data, _)| data), std::fs::read(&about))
        && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&a)
    {
        let n = |k: &str| v[k].as_f64().unwrap_or(0.0);
        return Ok((p, Inside { seconds: n("seconds"), width: n("width") as u32, height: n("height") as u32, fps: n("fps"), markers: n("markers") as u32 }));
    }
    let (picture, inside) = match w.kind {
        Kind::Video => {
            let info = replay_av::Reader::open(&w.path).map_err(text)?.info().clone();
            // The first seconds of a replay are often a menu or a walk.
            let marker = info.chapters.iter().map(|c| c.0).find(|t| *t > 0.5);
            let picture = replay_av::thumbnail(&w.path, marker.unwrap_or(info.seconds * 0.4), w.width).map_err(text)?;
            let markers = info.chapters.iter().filter(|c| c.0 > 0.01).count() as u32;
            (picture, Inside { seconds: info.seconds, width: info.width, height: info.height, fps: info.rate(), markers })
        }
        Kind::Picture => {
            let (picture, (width, height)) = replay_engine::picture::load_bounded(&w.path, (w.width, 720)).map_err(|e| e.message())?;
            (picture, Inside { width, height, ..Default::default() })
        }
    };
    let _ = std::fs::create_dir_all(paths::thumbs());
    let (pw, ph, mut pixels) = picture;
    let _ = replay_engine::picture::save(&jpg, pw, ph, &mut pixels);
    let _ = std::fs::write(
        &about,
        json!({ "seconds": inside.seconds, "width": inside.width, "height": inside.height, "fps": inside.fps, "markers": inside.markers }).to_string(),
    );
    Ok(((pw, ph, pixels), inside))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_lose_their_date() {
        assert_eq!(without_date("Counter-Strike 2 - Ace 2026-12-31 18-30-05"), "Counter-Strike 2 - Ace");
        assert_eq!(without_date("Counter-Strike 2 2026-12-31 18-30-05 (2)"), "Counter-Strike 2");
        assert_eq!(without_date("Ведьмак 3"), "Ведьмак 3");
        assert_eq!(without_date("Лучший момент за весь год (финал)"), "Лучший момент за весь год (финал)");
    }

    #[test]
    fn clips_are_found_in_the_folders_of_games() {
        let root = std::env::temp_dir().join(format!("replay-scan-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Dota 2")).unwrap();
        std::fs::write(root.join("Dota 2").join("Dota 2 2026-12-31 18-30-05.mp4"), "x").unwrap();
        std::fs::write(root.join("notes.txt"), "x").unwrap();
        std::fs::write(root.join("Shot.png"), "x").unwrap();
        let list = scan(&root);
        assert_eq!(list.len(), 2);
        let d = list.iter().find(|c| c.kind == Kind::Video).unwrap();
        assert_eq!((d.title.as_str(), d.game.as_str()), ("Dota 2", "Dota 2"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn large_pictures_are_averaged() {
        let mut pixels: Vec<u8> = (0..16 * 8).flat_map(|n| [if n % 2 == 0 { 0 } else { 200 }, 10, 20, 255]).collect();
        let file = std::env::temp_dir().join(format!("replay-scale-{}.png", std::process::id()));
        replay_engine::picture::save(&file, 16, 8, &mut pixels).unwrap();
        let ((w, h, p), original) = replay_engine::picture::load_bounded(&file, (8, 8)).unwrap();
        std::fs::remove_file(file).unwrap();
        assert_eq!(original, (16, 8));
        assert_eq!((w, h, &p[..4]), (8, 4, &[100u8, 10, 20, 255][..]));
    }
}
