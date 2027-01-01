//! Both languages stand next to each other in the code: `tr("Клипы", "Clips")`. Nothing can be missing or outdated that way.

use crate::config::Lang;
use std::sync::atomic::{AtomicBool, Ordering};

static RUSSIAN: AtomicBool = AtomicBool::new(false);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetUserDefaultUILanguage() -> u16;
}

pub fn set(lang: Lang) {
    let russian = match lang {
        Lang::Ru => true,
        Lang::En => false,
        // Russian, Belarusian, Kazakh: people there are more likely to read Russian than English.
        Lang::Auto => matches!(unsafe { GetUserDefaultUILanguage() } & 0x3FF, 0x19 | 0x23 | 0x3F),
    };
    RUSSIAN.store(russian, Ordering::Relaxed);
}

pub fn is_russian() -> bool {
    RUSSIAN.load(Ordering::Relaxed)
}

pub fn tr<'a>(ru: &'a str, en: &'a str) -> &'a str {
    if is_russian() { ru } else { en }
}

/// `5 клипов`, `1 clip`.
pub fn count(n: u64, ru: [&str; 3], en: [&str; 2]) -> String {
    let word = if is_russian() {
        match (n % 10, n % 100) {
            (_, 11..=14) => ru[2],
            (1, _) => ru[0],
            (2..=4, _) => ru[1],
            _ => ru[2],
        }
    } else if n == 1 {
        en[0]
    } else {
        en[1]
    };
    format!("{n} {word}")
}

/// `45 с`, `2 мин 30 с`, `3 ч`.
pub fn duration(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let mut parts = Vec::new();
    for (n, ru, en) in [(h, "ч", "h"), (m, "мин", "min"), (s, "с", "s")] {
        if n > 0 && parts.len() < 2 {
            parts.push(format!("{n}\u{a0}{}", tr(ru, en)));
        }
    }
    if parts.is_empty() { format!("0\u{a0}{}", tr("с", "s")) } else { parts.join(" ") }
}

pub fn save_last(seconds: u32) -> String {
    format!("{} {}", tr("Сохранить", "Save last"), duration(seconds as u64))
}

/// `1:05`, `1:02:03`.
pub fn clock(seconds: f64) -> String {
    let t = seconds.max(0.0) as u64;
    if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60) } else { format!("{}:{:02}", t / 60, t % 60) }
}

pub fn bytes(n: u64) -> String {
    let n = n as f64;
    let units = if is_russian() { ["Б", "КБ", "МБ", "ГБ", "ТБ"] } else { ["B", "KB", "MB", "GB", "TB"] };
    let mut size = n;
    let mut unit = 0;
    while size >= 1000.0 && unit < 4 {
        size /= 1024.0;
        unit += 1;
    }
    let text = if unit < 2 || size >= 100.0 {
        format!("{size:.0}")
    } else if size >= 10.0 {
        format!("{size:.1}")
    } else {
        format!("{size:.2}")
    };
    let text = if is_russian() { text.replace('.', ",") } else { text };
    format!("{text}\u{a0}{}", units[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_follow_the_number() {
        RUSSIAN.store(true, Ordering::Relaxed);
        let clips = |n| count(n, ["клип", "клипа", "клипов"], ["clip", "clips"]);
        assert_eq!([clips(1), clips(3), clips(11), clips(25), clips(101)], ["1 клип", "3 клипа", "11 клипов", "25 клипов", "101 клип"]);
        assert_eq!(duration(150), "2\u{a0}мин 30\u{a0}с");
        assert_eq!(duration(24 * 3600), "24\u{a0}ч");
        assert_eq!(clock(3723.9), "1:02:03");
        assert_eq!(bytes(1_572_864), "1,50\u{a0}МБ");
    }
}
