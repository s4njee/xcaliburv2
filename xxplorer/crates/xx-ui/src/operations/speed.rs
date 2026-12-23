//! A job's speed over its whole life (V22), for the graph in a card's details.
//!
//! The graph has a fixed number of bars however long the job runs: bytes are counted into
//! buckets of equal length, and when the buckets run out, neighbours are merged and each then
//! covers twice the time. A stretch with nothing moved (a pause, a stall) stays in as empty
//! buckets, so the graph shows it.

use std::time::{Duration, Instant};

/// Bars in the graph.
pub(super) const BARS: usize = 120;
/// What a bar covers at first: a minute of half-second bars, then it doubles.
const FIRST_BUCKET: Duration = Duration::from_millis(500);

/// The longest stretch before a sample that its bytes are spread over, when a bar is shorter
/// than this. Progress comes many times a second, so a longer silence is a stall.
const SPREAD: f64 = 1.;

#[derive(Default)]
pub(super) struct History {
    started: Option<Instant>,
    /// The time each bucket covers.
    bucket: Duration,
    /// Bytes moved in each bucket; the last one is still filling.
    moved: Vec<f64>,
    /// The job's byte count at the last sample.
    done: u64,
    /// When the last sample came.
    latest: Option<Instant>,
}

impl History {
    /// The job has moved `done` bytes in all by `now`. The bytes since the last sample are
    /// spread over the time since then, so a sample that lands at the start of a bar doesn't
    /// put them all there. A count that falls back (a new phase counting from zero) starts
    /// counting from there, and keeps the graph so far.
    pub(super) fn record(&mut self, now: Instant, done: u64) {
        let started = *self.started.get_or_insert(now);
        if self.bucket.is_zero() {
            self.bucket = FIRST_BUCKET;
        }
        let since = |time: Instant| time.saturating_duration_since(started).as_secs_f64();
        let moved = done.saturating_sub(self.done) as f64;
        let end = since(now);
        let previous = self.latest.map_or(end, since);
        self.done = done;
        self.latest = Some(now);
        while (end / self.bucket.as_secs_f64()) as usize >= BARS {
            self.moved = self.moved.chunks(2).map(|pair| pair.iter().sum()).collect();
            self.bucket *= 2;
        }
        let bucket = self.bucket.as_secs_f64();
        let last = (end / bucket) as usize;
        if self.moved.len() <= last {
            self.moved.resize(last + 1, 0.);
        }
        let begin = previous.max(end - bucket.max(SPREAD)).min(end);
        if end - begin <= f64::EPSILON {
            self.moved[last] += moved;
            return;
        }
        let rate = moved / (end - begin);
        let first = (begin / bucket) as usize;
        for (at, moved) in self.moved[first..=last].iter_mut().enumerate() {
            let from = (first + at) as f64 * bucket;
            *moved += rate * (end.min(from + bucket) - begin.max(from)).max(0.);
        }
    }

    /// Bytes per second in each bar, oldest first. The bar still filling is measured over the
    /// part of it that has passed, and left out until a tenth of it has, when it would only
    /// flicker.
    pub(super) fn speeds(&self) -> Vec<f64> {
        let Some((started, latest)) = self.started.zip(self.latest) else {
            return Vec::new();
        };
        let bucket = self.bucket.as_secs_f64();
        let last = self.moved.len().saturating_sub(1);
        let partial =
            latest.saturating_duration_since(started).as_secs_f64() - last as f64 * bucket;
        let full = self.moved[..last].iter().map(|moved| moved / bucket);
        if partial < bucket / 10. && last > 0 {
            return full.collect();
        }
        let filling = self.moved[last] / partial.clamp(bucket / 10., bucket);
        full.chain([filling]).collect()
    }

    /// The fastest bar, in bytes per second.
    pub(super) fn peak(&self) -> Option<u64> {
        let peak = self.speeds().into_iter().fold(0., f64::max);
        (peak > 0.).then_some(peak as u64)
    }

    /// Bytes per second over the whole time, stalls included.
    pub(super) fn average(&self) -> Option<u64> {
        let elapsed = self
            .latest?
            .saturating_duration_since(self.started?)
            .as_secs_f64();
        let moved: f64 = self.moved.iter().sum();
        (elapsed >= 1. && moved > 0.).then(|| (moved / elapsed) as u64)
    }

    /// Whether there is anything to draw yet.
    pub(super) fn is_empty(&self) -> bool {
        self.moved.iter().all(|&moved| moved == 0.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= b.abs() * 1e-9 + 1e-6
    }

    #[test]
    fn a_steady_copy_draws_level_bars() {
        let start = Instant::now();
        let mut history = History::default();
        assert!(history.is_empty() && history.speeds().is_empty());
        // 1 MB every 100 ms for 3 s: 10 MB/s.
        for step in 0..=30 {
            history.record(at(start, step * 100), step * 1_000_000);
        }
        let speeds = history.speeds();
        assert_eq!(
            speeds.len(),
            6,
            "six half-second bars; the seventh has only begun"
        );
        assert!(speeds.iter().all(|&speed| close(speed, 10e6)), "{speeds:?}");
        // One sample later the seventh bar is a fifth full, and level with the rest.
        history.record(at(start, 3_100), 31_000_000);
        let speeds = history.speeds();
        assert!(speeds.len() == 7 && close(speeds[6], 10e6), "{speeds:?}");
        assert_eq!(history.peak(), Some(10_000_000));
        assert_eq!(history.average(), Some(10_000_000));
        assert!(!history.is_empty());
    }

    #[test]
    fn a_sample_at_the_start_of_a_bar_is_no_spike() {
        let start = Instant::now();
        let mut history = History::default();
        history.record(start, 0);
        // Samples only at each bar's very start: the bytes belong to the bar before.
        for step in 1..=4 {
            history.record(at(start, step * 500), step * 5_000_000);
        }
        let speeds = history.speeds();
        assert!(speeds.iter().all(|&speed| close(speed, 10e6)), "{speeds:?}");
    }

    #[test]
    fn a_pause_stays_in_the_graph_as_empty_bars() {
        let start = Instant::now();
        let mut history = History::default();
        history.record(start, 0);
        history.record(at(start, 400), 4_000_000);
        // Nothing for five seconds, then it goes on.
        history.record(at(start, 5_400), 4_000_000);
        history.record(at(start, 5_900), 9_000_000);
        let speeds = history.speeds();
        assert_eq!(speeds.len(), 12);
        assert!(
            close(speeds[0], 8e6),
            "4 MB in the first half second: {speeds:?}"
        );
        assert!(speeds[1..10].iter().all(|&speed| speed == 0.), "{speeds:?}");
        // 5 MB over the 0.5 s since the sample before: a fifth in bar 10, the rest in bar 11.
        assert!(
            close(speeds[10], 2e6) && close(speeds[11], 10e6),
            "{speeds:?}"
        );
        // The average counts the stall; the peak doesn't.
        assert_eq!(history.average(), Some(9_000_000 * 1000 / 5_900));
        assert_eq!(history.peak(), Some(10_000_000));
    }

    #[test]
    fn a_long_job_keeps_its_whole_life_in_the_same_bars() {
        let start = Instant::now();
        let mut history = History::default();
        // An hour at 2 MB/s, sampled every second, then a faster last minute.
        let mut done = 0;
        for second in 0..=3600_u64 {
            done = second * 2_000_000;
            history.record(at(start, second * 1000), done);
        }
        for second in 1..=60_u64 {
            history.record(at(start, (3600 + second) * 1000), done + second * 8_000_000);
        }
        let speeds = history.speeds();
        assert!(
            speeds.len() <= BARS && speeds.len() > BARS / 2,
            "{}",
            speeds.len()
        );
        assert_eq!(
            history.bucket.as_secs_f64(),
            32.,
            "0.5 s doubled until an hour fits in 120 bars"
        );
        // Nothing was lost in the merging.
        let total: f64 = history.moved.iter().sum();
        assert!(close(total, 3600. * 2e6 + 60. * 8e6), "{total}");
        assert!(close(speeds[10], 2e6), "{speeds:?}");
        assert!(speeds.last().unwrap() > &2e6, "the faster end shows");
    }

    #[test]
    fn a_count_that_starts_over_keeps_the_graph() {
        let start = Instant::now();
        let mut history = History::default();
        history.record(start, 0);
        history.record(at(start, 250), 5_000_000);
        // A second phase counts from zero again.
        history.record(at(start, 600), 0);
        history.record(at(start, 900), 3_000_000);
        assert!(close(history.moved[0], 5e6) && close(history.moved[1], 3e6));
    }
}
