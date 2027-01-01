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
    let t = now();
    let name = format!("{} {:04}-{:02}-{:02} {:02}-{:02}-{:02}", clean(title), t.year, t.month, t.day, t.hour, t.minute, t.second);
    Ok(free(folder, &name, extension))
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

#[cfg(test)]
mod tests {
    use super::*;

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
