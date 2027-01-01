//! Turns pictures that arrive whenever the game finishes them into a steady frame rate.
//!
//! Sampling the screen with a timer makes a 60 FPS recording of a 60 Hz screen stutter: both clocks drift, and around
//! the crossing point a picture is taken twice and the next one lost. Here the time stamp of every picture decides which
//! slot of the video it gets, and a tolerance band makes sure that one drift costs one picture and not a whole second
//! of stutter.

use crate::SECOND;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Take {
    /// Too early for the next slot. Keep it in case nothing newer comes.
    Early,
    /// Goes into the video at `slot`. `missing` slots before it have to be filled with the previous picture.
    Slot { slot: i64, missing: i64 },
    /// The PC slept or stopped for seconds. Start a new video instead of filling it up.
    Gap,
}

pub struct Pacer {
    num: i64,
    den: i64,
    start: i64,
    next: i64,
    /// How many slots pass between two pictures of the source, smoothed.
    spacing: f64,
    last: Option<i64>,
}

/// Longer holes are not filled.
const LONGEST: i64 = 5 * SECOND;

impl Pacer {
    /// `start` is the time of slot 0.
    pub fn new(num: u32, den: u32, start: i64) -> Self {
        Pacer { num: num as i64, den: den as i64, start, next: 0, spacing: 1.0, last: None }
    }

    /// How far from the middle of its slot a picture may be.
    fn tolerance(&self) -> f64 {
        (0.5 * self.spacing + 0.2).clamp(0.3, 0.7)
    }

    pub fn time_of(&self, slot: i64) -> i64 {
        self.start + (slot as i128 * self.den as i128 * SECOND as i128 / self.num as i128) as i64
    }

    fn place(&self, t: i64) -> f64 {
        (t - self.start) as f64 * self.num as f64 / (self.den as f64 * SECOND as f64)
    }

    /// Detect sleep/resume even when the source is still and only timeouts arrive.
    pub fn gap(&self, t: i64) -> bool {
        t - self.time_of(self.next) > LONGEST
    }

    /// Resume a previously unused output on the original clock without
    /// synthesizing the intervening frames or treating them as lost.
    pub fn resume_at(&mut self, t: i64) {
        self.next = self.next.max(self.place(t).ceil() as i64);
        self.spacing = 1.;
        self.last = None;
    }

    pub fn offer(&mut self, t: i64) -> Take {
        if let Some(last) = self.last {
            let step = self.place(t) - self.place(last);
            if step > 0.0 && step < 3.0 {
                self.spacing += (step - self.spacing) * 0.05;
            }
        }
        self.last = Some(t);
        if self.gap(t) {
            return Take::Gap;
        }
        let ahead = self.place(t) - self.next as f64;
        let tolerance = self.tolerance();
        if ahead < -tolerance {
            return Take::Early;
        }
        let missing = (ahead - tolerance).ceil().max(0.0) as i64;
        let slot = self.next + missing;
        self.next = slot + 1;
        Take::Slot { slot, missing }
    }

    /// When nothing came for the next slots, they are filled from here on. Waiting a little and filling several at once
    /// wakes the CPU less often, and nobody watches the recording live.
    pub fn deadline(&self, patience: i64) -> i64 {
        self.time_of(self.next) + patience
    }

    /// Claims every slot that is over at `now` with `patience` to spare, for the previous picture.
    pub fn fill(&mut self, now: i64, patience: i64) -> std::ops::Range<i64> {
        let from = self.next;
        while self.time_of(self.next) + patience <= now && self.next - from < 1000 {
            self.next += 1;
        }
        from..self.next
    }

    /// The earliest time at which a picture would be taken. Sources that can wait do not have to copy before this.
    pub fn earliest(&self) -> i64 {
        self.time_of(self.next) - (self.tolerance() * self.den as f64 * SECOND as f64 / self.num as f64) as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds pictures at `hz` with some jitter, returns (taken, filled, early).
    fn play(fps: u32, hz: f64, seconds: f64, jitter: f64) -> (i64, i64, i64) {
        let mut p = Pacer::new(fps, 1, 0);
        let (mut taken, mut filled, mut early) = (0, 0, 0);
        let mut seed = 7u64;
        for n in 0..(hz * seconds) as i64 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let noise = ((seed >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * jitter;
            let t = ((n as f64 / hz + noise) * SECOND as f64) as i64;
            match p.offer(t.max(0)) {
                Take::Slot { missing, .. } => {
                    taken += 1;
                    filled += missing;
                }
                Take::Early => early += 1,
                Take::Gap => panic!("gap"),
            }
        }
        (taken, filled, early)
    }

    #[test]
    fn same_rate_with_drift_does_not_stutter() {
        // 59.94 Hz into 60 FPS for 10 minutes: 36 pictures are really missing, and no more may be repeated.
        let (_, filled, early) = play(60, 59.94, 600.0, 0.002);
        assert!((34..=40).contains(&filled), "{filled} repeats");
        assert!(early <= 2, "{early} pictures lost");
        // The other way round some have to go.
        let (_, filled, early) = play(60, 60.06, 600.0, 0.002);
        assert!((34..=40).contains(&early), "{early} lost");
        assert!(filled <= 2, "{filled} repeats");
    }

    #[test]
    fn fast_screens_give_an_even_cadence() {
        for hz in [120.0, 144.0, 165.0, 240.0, 360.0] {
            let (taken, filled, _) = play(60, hz, 60.0, 0.0005);
            assert!((3590..=3602).contains(&taken), "{hz} Hz: {taken}");
            assert!(filled <= 1, "{hz} Hz: {filled} repeats");
        }
    }

    #[test]
    fn slow_games_are_filled_up() {
        let (taken, filled, early) = play(60, 30.0, 10.0, 0.001);
        assert_eq!(taken, 300);
        assert!((296..=300).contains(&filled), "{filled}");
        assert_eq!(early, 0);
    }

    #[test]
    fn five_hundred() {
        let (taken, filled, early) = play(500, 500.0, 20.0, 0.0008);
        assert!(taken >= 9_900, "{taken} {filled} {early}");
    }

    #[test]
    fn still_screens_are_filled_in_bursts() {
        let mut p = Pacer::new(60, 1, 0);
        assert_eq!(p.offer(0), Take::Slot { slot: 0, missing: 0 });
        let patience = SECOND / 20;
        assert!(p.fill(p.deadline(patience) - 1, patience).is_empty());
        assert_eq!(p.fill(SECOND / 10, patience), 1..4);
        // A new picture goes on without a hole.
        assert_eq!(p.offer(SECOND / 10), Take::Slot { slot: 6, missing: 2 });
        assert!(!p.gap(SECOND));
        assert!(p.gap(20 * SECOND));
        assert_eq!(p.offer(20 * SECOND), Take::Gap);
    }

    #[test]
    fn fractional_rates_stay_exact_for_a_day() {
        let p = Pacer::new(60000, 1001, 5);
        assert_eq!(p.time_of(60000 * 24), 5 + 1001 * 24 * SECOND);
    }

    #[test]
    fn waking_up_an_idle_display_keeps_the_shared_clock() {
        let mut p = Pacer::new(120, 1, 1000);
        assert_eq!(p.offer(1000), Take::Slot { slot: 0, missing: 0 });
        p.resume_at(1000 + SECOND * 23 + SECOND / 4);
        assert_eq!(p.offer(1000 + SECOND * 23 + SECOND / 4), Take::Slot { slot: 2790, missing: 0 });
        p.resume_at(1000);
        assert_eq!(p.offer(p.time_of(2791)), Take::Slot { slot: 2791, missing: 0 });
    }
}
