//! Small, per-recorder caches. The hotkey/control loop must stay responsive
//! even when a removable drive is missing or a display has gone to sleep.
use crate::{capture::Wanted, gpu};
use replay_core::SECOND;
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

#[derive(Default)]
pub(super) struct Display {
    resolved: Option<(String, Option<Wanted>, i64)>,
}

impl Display {
    pub fn invalidate(&mut self) {
        self.resolved = None;
    }

    pub fn get(&mut self, id: &str) -> Option<Wanted> {
        self.resolve(id, gpu::now(), |id| gpu::find_screen(id).map(Wanted::Screen), |w| gpu::info(w.monitor()).is_some())
    }

    fn resolve(&mut self, id: &str, t: i64, lookup: impl FnOnce(&str) -> Option<Wanted>, connected: impl FnOnce(Wanted) -> bool) -> Option<Wanted> {
        if let Some((chosen, cached, retry)) = &self.resolved
            && chosen == id
        {
            match *cached {
                Some(screen) if connected(screen) => return Some(screen),
                None if t < *retry => return None,
                _ => {}
            }
        }
        // A pinned screen must never silently switch to a different desktop.
        // WM_DISPLAYCHANGE and resume invalidate this cache immediately.
        let screen = lookup(id);
        self.resolved = Some((id.to_owned(), screen, t + 5 * SECOND));
        screen
    }
}

#[derive(Default)]
pub(super) struct FreeSpace {
    folder: PathBuf,
    refresh_at: i64,
    last: u64,
    pending: Option<Receiver<(PathBuf, u64)>>,
}

impl FreeSpace {
    pub fn latest(&mut self, folder: &Path) -> u64 {
        let t = gpu::now();
        if self.folder != folder {
            self.last = 0;
            self.refresh_at = 0;
            self.folder = folder.to_owned();
        }
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok((queried, bytes)) if queried == folder => self.last = bytes,
                Err(TryRecvError::Empty) => return self.last,
                _ => {}
            }
            self.pending = None;
        }
        if t >= self.refresh_at {
            // A network path can take tens of seconds to time out. There is
            // at most one outstanding request, even if the destination changes.
            self.refresh_at = t + 10 * SECOND;
            let (tx, rx) = mpsc::channel();
            let path = folder.to_owned();
            if std::thread::Builder::new()
                .name("space".into())
                .stack_size(256 * 1024)
                .spawn(move || {
                    let bytes = crate::free_space(&path).unwrap_or(0);
                    let _ = tx.send((path, bytes));
                })
                .is_ok()
            {
                self.pending = Some(rx);
            }
        }
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::HMONITOR;

    #[test]
    fn an_hour_of_status_checks_does_not_enumerate_an_unchanged_display() {
        let mut cache = Display::default();
        // Opaque handle for the fake topology. Never passed to Win32.
        let one = Wanted::Screen(HMONITOR(std::ptr::dangling_mut()));
        let two = Wanted::Screen(HMONITOR(2usize as _));
        let mut calls = 0;
        for i in 0..7200 {
            assert_eq!(
                cache.resolve(
                    "a",
                    i * SECOND / 2,
                    |_| {
                        calls += 1;
                        Some(one)
                    },
                    |_| true
                ),
                Some(one)
            );
        }
        assert_eq!(calls, 1);
        assert_eq!(cache.resolve("b", 3600 * SECOND, |_| Some(two), |_| true), Some(two));
        assert_eq!(cache.resolve("b", 3601 * SECOND, |_| None, |_| false), None);
        assert_eq!(cache.resolve("b", 3602 * SECOND, |_| panic!("no busy retry"), |_| true), None);
        assert_eq!(cache.resolve("b", 3606 * SECOND, |_| Some(two), |_| true), Some(two));
        cache.invalidate();
        assert_eq!(cache.resolve("b", 3607 * SECOND, |_| None, |_| true), None);
        cache.invalidate();
        assert_eq!(cache.resolve("b", 3607 * SECOND, |_| Some(one), |_| true), Some(one));
    }

    #[test]
    fn drive_status_does_not_wait_for_an_offline_path_or_reuse_old_values() {
        let (tx, rx) = mpsc::channel();
        let mut free = FreeSpace { pending: Some(rx), last: 73, folder: "a".into(), refresh_at: i64::MAX };
        assert_eq!(free.latest(Path::new("a")), 73);
        assert_eq!(free.latest(Path::new("b")), 0);
        tx.send(("a".into(), 765)).unwrap();
        free.refresh_at = i64::MAX;
        assert_eq!(free.latest(Path::new("b")), 0);
        let (tx, rx) = mpsc::channel();
        free.pending = Some(rx);
        tx.send(("b".into(), 155)).unwrap();
        assert_eq!(free.latest(Path::new("b")), 155);
    }
}
