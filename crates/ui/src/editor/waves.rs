//! Audio is indexed in small, visible tiles. Seeking and decoding never run
//! on the window thread. Dropping the last view of a tile cancels its job.

use crate::window::Waker;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, OnceLock, Weak,
    mpsc::{SyncSender, sync_channel},
};

const HZ: u32 = 20;
const SECONDS: u32 = 30;
const SAMPLES: usize = (SECONDS * HZ) as usize;
const MAX_VISIBLE: f64 = 1200.;
const KEEP: usize = 160;
type Data = OnceLock<Vec<u8>>;
type Key = (PathBuf, usize, u32);

struct Job {
    key: Key,
    data: Weak<Data>,
}

#[derive(Default)]
pub(super) struct Waves {
    tx: Option<SyncSender<Job>>,
    slots: HashMap<Key, (Arc<Data>, u32)>,
    frame: u32,
}

pub(super) struct Region {
    first: usize,
    tiles: Vec<Option<Arc<Data>>>,
}

impl Region {
    /// Take the largest peak under one bar, including a possible tile boundary.
    pub fn peak(&self, from: f64, until: f64) -> Option<u8> {
        let a = (from * HZ as f64).floor() as usize;
        let b = ((until * HZ as f64).ceil() as usize).max(a + 1);
        let mut best = None;
        let mut start = a;
        while start < b {
            let Some(i) = (start / SAMPLES).checked_sub(self.first) else { break };
            let Some(data) = self.tiles.get(i) else { break };
            let local = start % SAMPLES;
            let count = (SAMPLES - local).min(b - start);
            if let Some(list) = data.as_ref().and_then(|tile| tile.get()) {
                best = best.max(list.get(local..(local + count).min(list.len())).and_then(|s| s.iter().max().copied()));
            }
            start += count;
        }
        best
    }
}

fn worker(waker: Waker) -> SyncSender<Job> {
    let (tx, rx) = sync_channel::<Job>(64);
    let _ = std::thread::Builder::new().name("waveform".into()).spawn(move || {
        crate::gently();
        while let Ok(Job { key: (path, track, n), data }) = rx.recv() {
            let peaks = replay_av::peaks_range(&path, track, HZ, n.saturating_mul(SECONDS), SECONDS, &mut || data.strong_count() > 0);
            if let Some(out) = data.upgrade() {
                let _ = out.set(peaks.unwrap_or_default());
                waker.wake();
            }
        }
    });
    tx
}

impl Waves {
    pub fn begin(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        let full = self.slots.len() > KEEP;
        self.slots.retain(|_, (slot, f)| {
            let age = self.frame.wrapping_sub(*f);
            age <= 1 || (!full && age < 240 && slot.get().is_some())
        });
    }

    pub fn clear(&mut self) {
        self.slots.clear();
    }

    pub fn visible(&mut self, path: &Path, track: usize, from: f64, to: f64, waker: Waker) -> Option<Region> {
        if to - from > MAX_VISIBLE || to <= from || !to.is_finite() || !from.is_finite() {
            return None;
        }
        let first = (from / SECONDS as f64) as u32;
        let end = (to / SECONDS as f64).ceil() as u32;
        let tx = self.tx.get_or_insert_with(|| worker(waker));
        let mut tiles = Vec::with_capacity(end.saturating_sub(first) as usize);
        for n in first..end {
            let key = (path.to_owned(), track, n);
            let data = if let Some((data, used)) = self.slots.get_mut(&key) {
                *used = self.frame;
                Some(data.clone())
            } else {
                let data = Arc::new(Data::new());
                if tx.try_send(Job { key: key.clone(), data: Arc::downgrade(&data) }).is_ok() {
                    self.slots.insert(key, (data.clone(), self.frame));
                    Some(data)
                } else {
                    None
                }
            };
            tiles.push(data);
        }
        Some(Region { first: first as usize, tiles })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_under_bar_crosses_tile_and_handles_short_end() {
        let tiles = vec![Some(Arc::new(Data::from(vec![40; SAMPLES]))), Some(Arc::new(Data::from(vec![170, 2]))), None];
        let r = Region { first: 1, tiles };
        assert_eq!(r.peak(37., 37.001), Some(40));
        assert_eq!(r.peak(59.981, 60.05), Some(170));
        assert_eq!(r.peak(60.06, 63.), Some(2));
        assert_eq!(r.peak(60.2, 64.), None);
        assert_eq!(r.peak(90., 91.), None);
    }

    #[test]
    fn scrolling_cancels_stale_work_and_keeps_finished_tiles() {
        let mut waves = Waves::default();
        let pending = Arc::new(Data::new());
        let weak = Arc::downgrade(&pending);
        waves.slots.insert(("test".into(), 0, 0), (pending, 0));
        waves.slots.insert(("test".into(), 0, 1), (Arc::new(Data::from(vec![1])), 0));
        waves.begin();
        assert!(weak.upgrade().is_some());
        waves.begin();
        assert!(weak.upgrade().is_none());
        assert_eq!(waves.slots.len(), 1);
        waves.clear();
        assert!(waves.slots.is_empty());
    }
}
