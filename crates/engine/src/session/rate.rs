//! Handle sustained encoder saturation without closing an open recording.
//! The encoded stream keeps its original time base. Only the spacing of the
//! next input samples changes, so sound, chapters and guide points stay aligned.
use replay_core::{SECOND, pacer::Pacer};

pub(super) struct Rate {
    start: i64,
    nominal: u32,
    display: u32,
    current: u32,
    total: u64,
    lost: u64,
    streak: u32,
}

impl Rate {
    pub fn new(start: i64, nominal: u32, display: u32) -> Self {
        Self { start, nominal, display, current: nominal, total: 0, lost: 0, streak: 0 }
    }

    /// Translate actual sample times into the original time base. Use absolute
    /// timestamps to prevent fractional-rate rounding error accumulating.
    pub fn pts(&self, clock: &Pacer, slot: i64) -> i64 {
        if self.current == self.nominal {
            return slot;
        }
        ((clock.time_of(slot) - self.start) * i64::from(self.nominal) + SECOND / 2) / SECOND
    }

    /// Called once a second. Ignore an isolated hitch. Under severe pressure
    /// switch early and leave some room for higher-motion scenes.
    pub fn observe(&mut self, clock: &mut Pacer, total: u64, lost: u64, elapsed: f64) -> Option<u32> {
        let count = total.saturating_sub(std::mem::replace(&mut self.total, total));
        let drops = lost.saturating_sub(std::mem::replace(&mut self.lost, lost));
        if count < 5 || drops < 2 || drops * 100 < count * 3 {
            self.streak = 0;
            return None;
        }
        self.streak += 1;
        if self.streak < 2 && drops * 100 < count * 8 {
            return None;
        }
        self.streak = 0;
        let delivered = count.saturating_sub(drops) as f64 / elapsed.max(0.5);
        let mut budget = (delivered * 0.9).floor() as u32;
        if self.display != 0 {
            budget = budget.min(self.display);
        }
        budget = budget.min(self.current - 1);
        let rate = [5, 10, 12, 15, 20, 24, 25, 30, 40, 48, 50, 60, 72, 75, 90, 100, 120, 144, 165, 180, 200, 240, 300, 320, 360, 400, 480]
            .into_iter()
            .rev()
            .find(|&f| f <= budget)
            .unwrap_or(5);
        if rate == self.current {
            return Some(0);
        }
        let anchor = clock.deadline(0);
        self.current = rate;
        *clock = Pacer::new(rate, 1, anchor);
        Some(rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use replay_core::pacer::Take;

    #[test]
    fn rate_change_preserves_time_over_a_full_day() {
        let start = 11_111;
        let mut speed = Rate::new(start, 500, 320);
        let mut clock = Pacer::new(500, 1, start);
        for i in 0..500 {
            assert_eq!(clock.offer(clock.time_of(i)), Take::Slot { slot: i, missing: 0 });
            assert_eq!(speed.pts(&clock, i), i);
        }
        assert_eq!(speed.observe(&mut clock, 500, 48, 1.), Some(320));
        assert_eq!(speed.pts(&clock, 0), 500);
        assert_eq!(speed.pts(&clock, 320 * 86399), 500 * 86400);
        for i in 0..650 {
            let a = speed.pts(&clock, i);
            let b = speed.pts(&clock, i + 1);
            assert!((1..=2).contains(&(b - a)));
            assert_eq!(clock.offer(clock.time_of(i)), Take::Slot { slot: i, missing: 0 });
        }
        // A second overload after an odd number of samples.
        let next = speed.pts(&clock, 650);
        assert_eq!(speed.observe(&mut clock, 1150, 192, 2.), Some(200));
        assert_eq!(speed.pts(&clock, 0), next);
        assert_eq!(speed.pts(&clock, 200), next + 500);
    }

    #[test]
    fn a_short_hitch_does_not_reconfigure_a_recording() {
        let mut speed = Rate::new(0, 60, 165);
        let mut clock = Pacer::new(60, 1, 0);
        assert_eq!(speed.observe(&mut clock, 60, 2, 1.), None);
        assert_eq!(speed.observe(&mut clock, 120, 2, 1.), None);
        assert_eq!(speed.observe(&mut clock, 180, 4, 1.), None);
        assert_eq!(speed.observe(&mut clock, 240, 6, 1.), Some(50));
        assert_eq!(speed.observe(&mut clock, 290, 6, 1.), None);
    }
}
