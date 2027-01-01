//! Where things are. A file named `portable` next to the program keeps everything in its folder.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::OnceLock;

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHGetKnownFolderPath(id: *const [u8; 16], flags: u32, token: *mut c_void, path: *mut *mut u16) -> i32;
}
#[link(name = "ole32")]
unsafe extern "system" {
    fn CoTaskMemFree(p: *mut c_void);
}

/// FOLDERID_Videos, 18989B1D-99B5-455B-841C-AB7C74E4DDFC
const VIDEOS: [u8; 16] = [0x1D, 0x9B, 0x98, 0x18, 0xB5, 0x99, 0x5B, 0x45, 0x84, 0x1C, 0xAB, 0x7C, 0x74, 0xE4, 0xDD, 0xFC];

pub fn videos() -> PathBuf {
    unsafe {
        let mut raw = std::ptr::null_mut();
        let found = SHGetKnownFolderPath(&VIDEOS, 0, std::ptr::null_mut(), &mut raw);
        let path = (found >= 0 && !raw.is_null()).then(|| {
            let length = (0..).take_while(|n| *raw.add(*n) != 0).count();
            PathBuf::from(String::from_utf16_lossy(std::slice::from_raw_parts(raw, length)))
        });
        CoTaskMemFree(raw as _);
        path.unwrap_or_else(|| env("USERPROFILE").join("Videos"))
    }
}

fn env(name: &str) -> PathBuf {
    std::env::var_os(name).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

pub fn program_folder() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_default()
}

pub fn is_portable() -> bool {
    static PORTABLE: OnceLock<bool> = OnceLock::new();
    *PORTABLE.get_or_init(|| program_folder().join("portable").exists())
}

/// Settings. `REPLAY_HOME` moves them, for tests.
pub fn data() -> PathBuf {
    if let Some(home) = std::env::var_os("REPLAY_HOME") {
        return home.into();
    }
    if is_portable() { program_folder().join("data") } else { env("APPDATA").join("RePlay") }
}

/// Things that can be made again: thumbnails, the replay on a disk, logs.
pub fn cache() -> PathBuf {
    if std::env::var_os("REPLAY_HOME").is_some() || is_portable() {
        return data();
    }
    env("LOCALAPPDATA").join("RePlay")
}

pub fn config_file() -> PathBuf {
    data().join("config.json")
}

pub fn log_file() -> PathBuf {
    cache().join("log.txt")
}

pub fn thumbs() -> PathBuf {
    cache().join("thumbs")
}

/// The replay buffer when no other folder is chosen.
pub fn buffer() -> PathBuf {
    cache().join("buffer")
}
