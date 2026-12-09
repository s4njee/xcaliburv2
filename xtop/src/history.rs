use std::{collections::VecDeque, time::Duration};

pub const WINDOW: Duration = Duration::from_secs(60);

/// Timestamped samples; a missing observation is a gap, never an invented zero.
#[derive(Default)]
pub struct Series(VecDeque<(Duration, Option<u64>)>);

impl Series {
    pub fn push(&mut self, now: Duration, value: Option<u64>) {
        self.0.push_back((now, value));
        while self
            .0
            .front()
            .is_some_and(|(at, _)| now.saturating_sub(*at) >= WINDOW)
        {
            self.0.pop_front();
        }
        // Safety bound even if a caller produces duplicate timestamps.
        while self.0.len() > 240 {
            self.0.pop_front();
        }
    }

    pub fn bins(&self, now: Duration) -> Vec<Option<u64>> {
        let mut bins = vec![None; 60];
        for (at, value) in &self.0 {
            let age = now.saturating_sub(*at).as_secs() as usize;
            if age < bins.len() {
                let bin = &mut bins[59 - age];
                if let Some(value) = value {
                    *bin = Some(bin.map_or(*value, |old: u64| old.max(*value)));
                }
            }
        }
        bins
    }
}

#[derive(Default)]
pub struct CounterRate(Option<(Duration, u64)>);

impl CounterRate {
    /// Rates use monotonic elapsed time. Long gaps, missing data and reset counters
    /// establish a fresh baseline and produce an unavailable rate for this sample.
    pub fn update(
        &mut self,
        now: Duration,
        counter: Option<u64>,
        max_gap: Duration,
    ) -> Option<f64> {
        let previous = self.0.take();
        self.0 = counter.map(|value| (now, value));
        let (at, old) = previous?;
        let elapsed = now.checked_sub(at)?;
        if elapsed.is_zero() || elapsed > max_gap {
            return None;
        }
        Some(counter?.checked_sub(old)? as f64 / elapsed.as_secs_f64())
    }
}

pub fn autoscale(previous: u64, values: &[Option<u64>]) -> u64 {
    let peak = values
        .iter()
        .flatten()
        .copied()
        .max()
        .unwrap_or(0)
        .max(1024);
    let target = peak.saturating_add(peak / 5);
    if target >= previous {
        target
    } else {
        (previous - previous / 20).max(target)
    }
}
