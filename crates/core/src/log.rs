//! A small log file for reports from users. It holds file names and the names of devices, nothing else, and is never sent.

use crate::{files, paths};
use std::io::Write;
use std::sync::Mutex;

static FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);
const LARGEST: u64 = 1 << 20;

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { $crate::log::write(&format!($($t)*)) };
}

pub fn write(text: &str) {
    let mut file = FILE.lock().unwrap_or_else(|e| e.into_inner());
    if file.is_none() {
        let path = paths::log_file();
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > LARGEST) {
            let _ = std::fs::rename(&path, path.with_extension("old.txt"));
        }
        *file = std::fs::OpenOptions::new().create(true).append(true).open(path).ok();
    }
    let t = files::now();
    let line = format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} {text}\n", t.year, t.month, t.day, t.hour, t.minute, t.second, t.milli);
    if let Some(f) = file.as_mut() {
        let _ = f.write_all(line.as_bytes());
    }
    if cfg!(debug_assertions) || std::env::var_os("REPLAY_CONSOLE").is_some() {
        eprint!("{line}");
    }
}

/// A crash leaves its reason in the log.
pub fn catch_panics() {
    std::panic::set_hook(Box::new(|info| {
        write(&format!("CRASH in {}: {info}", std::thread::current().name().unwrap_or("a thread")));
    }));
}
