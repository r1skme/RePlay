//! Names for clips and the clock of this PC.

use std::path::{Path, PathBuf};

#[repr(C)]
#[derive(Default)]
struct SystemTime {
    year: u16,
    month: u16,
    weekday: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milli: u16,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLocalTime(t: *mut SystemTime);
    fn MoveFileW(from: *const u16, to: *const u16) -> i32;
    fn FileTimeToSystemTime(file: *const [u32; 2], t: *mut SystemTime) -> i32;
    fn SystemTimeToTzSpecificLocalTime(zone: *const core::ffi::c_void, utc: *const SystemTime, local: *mut SystemTime) -> i32;
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Moment {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub milli: u16,
}

impl From<SystemTime> for Moment {
    fn from(t: SystemTime) -> Self {
        Moment { year: t.year, month: t.month, day: t.day, hour: t.hour, minute: t.minute, second: t.second, milli: t.milli }
    }
}

pub fn now() -> Moment {
    let mut t = SystemTime::default();
    unsafe { GetLocalTime(&mut t) };
    t.into()
}

/// Milliseconds since 1970 as the clock on the wall showed them, with the summer time of that day.
pub fn local(unix_ms: i64) -> Moment {
    let ticks = (unix_ms + 11_644_473_600_000).max(0) as u64 * 10_000;
    let (mut utc, mut here) = (SystemTime::default(), SystemTime::default());
    unsafe {
        FileTimeToSystemTime(&[ticks as u32, (ticks >> 32) as u32], &mut utc);
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut here);
    }
    here.into()
}

/// Milliseconds since 1970.
pub fn unix_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// A name that Windows accepts for a file or a folder.
pub fn clean(name: &str) -> String {
    let text: String = name.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text: String = text.trim_matches(['.', ' ']).chars().take(80).collect();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&text.to_uppercase().as_str())
        || (text.len() == 4 && ["COM", "LPT"].contains(&text.get(..3).unwrap_or("").to_uppercase().as_str()) && text.ends_with(|c: char| c.is_ascii_digit()));
    if text.is_empty() || reserved { format!("_{text}") } else { text }
}

/// `<folder>\<title> 2026-12-31 18-30-05.<extension>`, with a number if that is taken.
pub fn new_path(folder: &Path, title: &str, extension: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    Ok(free(folder, &dated(title), extension))
}

fn dated(title: &str) -> String {
    let t = now();
    format!("{} {:04}-{:02}-{:02} {:02}-{:02}-{:02}", clean(title), t.year, t.month, t.day, t.hour, t.minute, t.second)
}

/// Reserve a name for a live muxer. It writes directly into a crash
/// recoverable file. A separate saver may be publishing at the same time.
pub fn claim_recording(folder: &Path, title: &str, extension: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    choose(folder, &dated(title), extension, |p| std::fs::File::create_new(p).map(drop))
}

/// Automatic names may take a numeric suffix. Decide ownership with the
/// filesystem operation itself, so a racing writer keeps its own output.
fn choose(folder: &Path, name: &str, extension: &str, mut claim: impl FnMut(&Path) -> std::io::Result<()>) -> std::io::Result<PathBuf> {
    use std::io::ErrorKind;
    for n in 1..=10000 {
        let file = if n == 1 { format!("{name}.{extension}") } else { format!("{name} ({n}).{extension}") };
        let path = folder.join(file);
        if matches!(extension, "mp4" | "mov" | "mkv") && crate::guide::sidecar(&path).try_exists()? {
            continue;
        }
        match claim(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

pub fn free(folder: &Path, name: &str, extension: &str) -> PathBuf {
    let mut path = folder.join(format!("{name}.{extension}"));
    let mut n = 2;
    while path.exists() {
        path = folder.join(format!("{name} ({n}).{extension}"));
        n += 1;
    }
    path
}

/// Rename a file without overwriting a concurrently created destination.
pub fn move_new(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide = |path: &Path| path.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let from = wide(from);
    let to = wide(to);
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Replace a small application document with a fully written sibling.
/// A failed write leaves the original document and other writers alone.
pub fn replace_document(to: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut temp = Pending::stage(to)?;
    {
        let mut file = std::fs::OpenOptions::new().truncate(true).write(true).open(temp.path())?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(temp.path(), to)?;
    temp.published = true;
    Ok(())
}

/// Stage a new file next to its destination. A cancelled or failed job can
/// remove only its own temporary file, never a clip owned by another job.
pub struct Pending {
    path: PathBuf,
    to: PathBuf,
    published: bool,
}

impl Pending {
    pub fn new(to: &Path) -> std::io::Result<Self> {
        use std::io::{Error, ErrorKind};
        if to.try_exists()? {
            return Err(Error::from(ErrorKind::AlreadyExists));
        }
        Self::stage(to)
    }

    pub(crate) fn stage(to: &Path) -> std::io::Result<Self> {
        use std::io::{Error, ErrorKind};
        use std::sync::atomic::{AtomicU64, Ordering};
        static ID: AtomicU64 = AtomicU64::new(0);
        for _ in 0..128 {
            let id = ID.fetch_add(1, Ordering::Relaxed);
            let ext = to.extension().and_then(|s| s.to_str()).filter(|s| s.len() <= 8 && s.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or("tmp");
            let path = to.with_file_name(format!(".replay-{}-{}-{id}.partial.{ext}", std::process::id(), unix_ms()));
            match std::fs::File::create_new(&path) {
                Ok(_) => return Ok(Self { path, to: to.to_owned(), published: false }),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(Error::from(ErrorKind::AlreadyExists))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The final path is decided on successful publication. Never use
    /// this for an explicit Save As path chosen by the user.
    pub fn automatic(folder: &Path, title: &str, extension: &str) -> std::io::Result<Self> {
        std::fs::create_dir_all(folder)?;
        Self::stage(&folder.join(format!("{}.{extension}", dated(title))))
    }

    pub fn suggested(&self) -> &Path {
        &self.to
    }

    pub fn publish_numbered(mut self) -> std::io::Result<PathBuf> {
        let parent = self.to.parent().unwrap_or(Path::new(""));
        let name = self.to.file_stem().unwrap_or_default().to_string_lossy();
        let ext = self.to.extension().unwrap_or_default().to_string_lossy();
        let actual = choose(parent, &name, &ext, |p| move_new(&self.path, p))?;
        self.published = true;
        Ok(actual)
    }

    pub(crate) fn publish_as(mut self, to: &Path) -> std::io::Result<()> {
        move_new(&self.path, to)?;
        self.published = true;
        Ok(())
    }

    pub fn publish(mut self) -> std::io::Result<()> {
        move_new(&self.path, &self.to)?;
        self.published = true;
        Ok(())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.published {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[test]
fn concurrent_exports_never_replace_a_finished_file() {
    let to = std::env::temp_dir().join(format!("replay-экспорт-{}-{}.mp4", std::process::id(), unix_ms()));
    let first = Pending::new(&to).unwrap();
    let second = Pending::new(&to).unwrap();
    let staging = second.path().to_owned();
    std::fs::write(first.path(), b"first").unwrap();
    std::fs::write(second.path(), b"second").unwrap();
    first.publish().unwrap();
    assert!(second.publish().is_err());
    assert!(!staging.exists());
    assert!(Pending::new(&to).is_err());
    assert_eq!(std::fs::read(&to).unwrap(), b"first");
    std::fs::remove_file(to).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_saves_that_finish_together_get_separate_names() {
        let root = std::env::temp_dir().join(format!("replay-racing-files-{}-{}", std::process::id(), unix_ms()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("test.mp4");
        let orphan = crate::guide::sidecar(&path);
        std::fs::write(&orphan, b"existing").unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let tasks = (0u8..8)
            .map(|n| {
                let pending = Pending::stage(&path).unwrap();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    std::fs::write(pending.path(), [n]).unwrap();
                    barrier.wait();
                    pending.publish_numbered().unwrap()
                })
            })
            .collect::<Vec<_>>();
        let files = tasks.into_iter().map(|t| t.join().unwrap()).collect::<Vec<_>>();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 9);
        assert!(!path.exists());
        assert_eq!(std::fs::read(&orphan).unwrap(), b"existing");
        for (n, p) in files.into_iter().enumerate() {
            assert_eq!(std::fs::read(&p).unwrap(), [n as u8]);
            std::fs::remove_file(p).unwrap();
        }
        std::fs::remove_file(orphan).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn both_clocks_agree() {
        let (a, b) = (now(), local(unix_ms()));
        assert_eq!((a.year, a.month, a.day, a.hour), (b.year, b.month, b.day, b.hour));
        assert!(local(0).year.abs_diff(1970) < 2);
    }

    #[test]
    fn names_are_safe() {
        assert_eq!(clean("Counter-Strike 2"), "Counter-Strike 2");
        assert_eq!(clean("NieR:Automata™ / test?"), "NieR Automata™ test");
        assert_eq!(clean("com1"), "_com1");
        assert_eq!(clean(" ... "), "_");
        assert_eq!(clean("Ведьмак 3: Дикая Охота"), "Ведьмак 3 Дикая Охота");
    }
}
