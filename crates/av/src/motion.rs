//! Sparse layer keyframes. Position is a fraction of a layer's duration.
//! A trimmed interval keeps one control point beyond each edge if needed.
//! This preserves the original easing and velocity at the new boundaries.
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Keyframe {
    pub at: f64,
    pub centre: [f32; 2],
    pub size: [f32; 2],
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct MotionPath {
    pub smooth: bool,
    keys: Arc<Vec<Keyframe>>,
}
pub const MAX_KEYS: usize = 256;

impl MotionPath {
    pub fn keys(&self) -> &[Keyframe] {
        &self.keys
    }
    pub fn visible(&self) -> impl DoubleEndedIterator<Item = &Keyframe> {
        self.keys.iter().filter(|k| (0.0..=1.).contains(&k.at))
    }
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
    pub fn valid(&self) -> bool {
        self.keys.len() <= MAX_KEYS
            && self.keys.windows(2).all(|pair| pair[1].at > pair[0].at)
            && self.keys.iter().all(|k| k.at.abs() < 1e12 && k.centre.iter().all(|x| (0.0..=1.).contains(x)) && k.size.iter().all(|x| (0.001..=1.).contains(x)))
    }
    pub fn near(&self, at: f64, tolerance: f64) -> Option<usize> {
        let i = self.keys.partition_point(|k| k.at < at);
        let begin = i.saturating_sub(1);
        self.keys[begin..(i + 1).min(self.keys.len())]
            .iter()
            .enumerate()
            .filter(|(_, k)| (0.0..=1.).contains(&k.at) && (k.at - at).abs() <= tolerance)
            .min_by(|(_, a), (_, b)| (a.at - at).abs().total_cmp(&(b.at - at).abs()))
            .map(|(n, _)| n + begin)
    }
    pub fn put(&mut self, mut key: Keyframe, tolerance: f64) -> bool {
        if !(0.0..=1.).contains(&key.at) {
            return false;
        }
        if let Some(old) = self.near(key.at, tolerance) {
            key.at = self.keys[old].at;
            Arc::make_mut(&mut self.keys)[old] = key;
        } else {
            if self.keys.len() >= MAX_KEYS {
                return false;
            }
            let i = self.keys.partition_point(|k| k.at < key.at);
            Arc::make_mut(&mut self.keys).insert(i, key);
        }
        true
    }
    pub fn remove(&mut self, n: usize) {
        if n < self.keys.len() {
            Arc::make_mut(&mut self.keys).remove(n);
        }
    }
    pub fn at(&self, t: f64) -> Option<Keyframe> {
        let i = self.keys.partition_point(|k| k.at <= t);
        let Some(left) = i.checked_sub(1) else { return self.keys.first().map(|k| Keyframe { at: t, ..*k }) };
        let a = self.keys[left];
        let Some(b) = self.keys.get(i) else { return Some(Keyframe { at: t, ..a }) };
        let mut k = ((t - a.at) / (b.at - a.at)).clamp(0., 1.) as f32;
        if self.smooth {
            k = k * k * (3. - 2. * k);
        }
        let lerp = |a: [f32; 2], b: [f32; 2]| [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k];
        Some(Keyframe { at: t, centre: lerp(a.centre, b.centre), size: lerp(a.size, b.size) })
    }
    pub fn map(&self, f: impl FnMut(Keyframe) -> Keyframe) -> Self {
        if self.is_empty() {
            return self.clone();
        }
        Self { smooth: self.smooth, keys: Arc::new(self.keys.iter().copied().map(f).collect()) }
    }
    pub fn section(&self, from: f64, to: f64) -> Self {
        if self.is_empty() || (from == 0. && to == 1.) {
            return self.clone();
        }
        if to <= from {
            return Self::default();
        }
        let begin = self.keys.partition_point(|k| k.at <= from).saturating_sub(1);
        let end = (self.keys.partition_point(|k| k.at < to) + 1).min(self.keys.len());
        let keys = self.keys[begin..end].iter().map(|&k| Keyframe { at: (k.at - from) / (to - from), ..k }).collect();
        Self { smooth: self.smooth, keys: Arc::new(keys) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trimmed_intervals_keep_positions_sizes_and_velocity() {
        let mut path = MotionPath::default();
        for (t, x) in [(0.1, 0.2), (0.5, 0.7), (1., 0.5)] {
            assert!(path.put(Keyframe { at: t, centre: [x, 0.5], size: [0.25, x / 2.] }, 0.001));
        }
        assert_eq!(path.near(0.5003, 0.01), Some(1));
        assert!(path.valid());
        for smooth in [true, false] {
            path.smooth = smooth;
            for (a, b) in [(0.01, 0.06), (0.0, 0.4), (0.2, 0.77), (0.3, 0.42), (0.52, 0.67), (0.5, 1.)] {
                let cut = path.section(a, b);
                for n in 0..=250 {
                    let t = n as f64 / 250.;
                    let was = path.at(a + (b - a) * t).unwrap();
                    let now = cut.at(t).unwrap();
                    assert!((was.centre[0] - now.centre[0]).abs() < 0.0001);
                    assert!((was.size[1] - now.size[1]).abs() < 0.0001);
                }
            }
        }
    }
}
