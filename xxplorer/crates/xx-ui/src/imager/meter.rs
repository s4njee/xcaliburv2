//! Speed and time left (plan-imager.md §5.2). A stick's cache makes its first couple of hundred
//! megabytes several times faster than the rest, so both look at the last seconds only: 5 for
//! the speed, 20 for the time left, which is said once there are 10 to go by.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

const SPEED: Duration = Duration::from_secs(5);
const LEFT: Duration = Duration::from_secs(20);
const ENOUGH: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(super) struct Meter {
    start: Option<Instant>,
    samples: VecDeque<(Instant, u64)>,
}

impl Meter {
    pub fn record(&mut self, now: Instant, done: u64) {
        self.start.get_or_insert(now);
        self.samples.push_back((now, done));
        // One sample older than the window stays, to measure from.
        while self
            .samples
            .get(1)
            .is_some_and(|(at, _)| now.duration_since(*at) >= LEFT)
        {
            self.samples.pop_front();
        }
    }

    fn rate(&self, window: Duration, now: Instant) -> Option<f64> {
        let (last_at, last) = *self.samples.back()?;
        let (at, done) = *self
            .samples
            .iter()
            .rev()
            .find(|(at, _)| now.duration_since(*at) >= window)
            .or(self.samples.front())?;
        let took = last_at.duration_since(at).as_secs_f64();
        (took >= 0.3 && last > done).then(|| (last - done) as f64 / took)
    }

    /// Bytes per second.
    pub fn speed(&self, now: Instant) -> Option<u64> {
        self.rate(SPEED, now).map(|rate| rate as u64)
    }

    pub fn left(&self, total: u64, now: Instant) -> Option<Duration> {
        if now.duration_since(self.start?) < ENOUGH {
            return None;
        }
        let done = self.samples.back()?.1;
        let rate = self.rate(LEFT, now)?;
        Some(Duration::from_secs_f64(
            total.saturating_sub(done) as f64 / rate,
        ))
    }

    /// Since the first sample.
    pub fn elapsed(&self) -> Duration {
        match (self.start, self.samples.back()) {
            (Some(start), Some((last, _))) => last.duration_since(start),
            _ => Duration::ZERO,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fast_start_does_not_promise_too_little_time() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut meter = Meter::default();
        // 100 MB/s for 5 s, then 10 MB/s.
        let mut done = 0;
        for s in 0..=60 {
            meter.record(at(s), done);
            if s == 4 {
                assert_eq!(meter.left(2_000_000_000, at(s)), None);
                assert_eq!(meter.speed(at(s)), Some(100_000_000));
            }
            done += if s < 5 { 100_000_000 } else { 10_000_000 };
        }
        assert_eq!(meter.speed(at(60)), Some(10_000_000));
        // 500 MB in the first 5 s and 550 MB since.
        let left = meter.left(2_050_000_000, at(60)).unwrap();
        assert_eq!(left.as_secs(), 100);
        assert!(meter.samples.len() < 25);
        assert_eq!(meter.elapsed().as_secs(), 60);
    }
}
