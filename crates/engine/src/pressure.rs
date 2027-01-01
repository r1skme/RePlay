//! The recorder and the editor live in different processes. A single
//! auto-reset event carries one bit across them: a real-time encoder
//! is falling behind. There are no pixels or per-frame pipe messages.
//! A failed event open is harmless, and only an exporter ever waits.
use crate::capture::{Signal, Timer};
use crate::gpu::now;
use replay_core::{SECOND, ipc};
use windows::{Win32::System::Threading::CreateEventW, core::HSTRING};

fn event() -> Option<Signal> {
    let id = ipc::pipe_name();
    let name = format!(r"Local\{}-EncodePressure", id.rsplit('\\').next()?);
    unsafe { CreateEventW(None, false, false, &HSTRING::from(name)).ok().map(Signal) }
}

pub(crate) struct Pressure {
    busy: Option<Signal>,
    threshold: u32,
}
impl Pressure {
    pub fn new(fps: u32) -> Self {
        // Allow the ordinary pair of repeats on a static desktop.
        Self { busy: event(), threshold: (fps / 40).clamp(3, 7) }
    }
    pub fn sample(&self, waiting: u32) {
        if waiting >= self.threshold
            && let Some(e) = &self.busy
        {
            e.set();
        }
    }
}

#[derive(Default)]
struct Budget {
    next: i64,
    gap: i64,
    last: i64,
}
impl Budget {
    // Let the capture queue drain, then recover over a fraction of a
    // second. A stale or permanently signalled event cannot pause a job.
    fn before_frame(&mut self, t: i64, pressure: bool) -> i64 {
        if pressure {
            self.last = t;
            self.gap = (self.gap + SECOND / 500).min(SECOND / 100);
            self.next = t + SECOND / 60;
        } else if self.gap != 0 && t - self.last > SECOND / 5 {
            self.gap = (self.gap - SECOND / 10_000).max(0);
        }
        let target = self.next.max(t);
        self.next = target + self.gap;
        target
    }
}

pub(crate) struct YieldToCapture {
    event: Option<Signal>,
    wait: Option<(Timer, Signal)>,
    budget: Budget,
}
impl YieldToCapture {
    pub fn new() -> Self {
        let event = event();
        if let Some(signal) = &event {
            let _ = signal.is_set();
        }
        Self { event, wait: Timer::new().ok().zip(Signal::new(false).ok()), budget: Budget::default() }
    }
    pub fn before_frame(&mut self) {
        let (Some(signal), Some((timer, stop))) = (&self.event, &self.wait) else { return };
        let t = now();
        let target = self.budget.before_frame(t, signal.is_set());
        if target > t {
            timer.until(target, stop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_contention_limits_the_export_and_it_recovers() {
        let mut b = Budget::default();
        let mut t = 0;
        for _ in 0..120 {
            t += SECOND / 1000;
            assert_eq!(t, b.before_frame(t, false));
        }
        for _ in 0..100 {
            let next = b.before_frame(t, true);
            assert!((SECOND / 100..=SECOND / 50).contains(&(next - t)));
            t = next;
        }
        for _ in 0..180 {
            t = b.before_frame(t + SECOND / 1000, false);
        }
        assert_eq!(b.gap, 0);
        assert_eq!(b.before_frame(t + SECOND, false), t + SECOND);
    }
}
