use crate::model::{Process, ProcessId};
use std::{
    collections::{HashMap, VecDeque},
    time::Duration,
};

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

/// The last minute of every process: its CPU and resident memory.
///
/// Thousands of processes are kept and one or a screenful is shown, so readings are stored small
/// and only turned into a graph's 60 values when it is drawn.
#[derive(Clone, Default)]
pub struct Histories {
    processes: HashMap<ProcessId, Recent>,
    /// When the last sample was taken, by the sampler's clock.
    now: Duration,
    round: u32,
}

#[derive(Clone, Default)]
struct Recent {
    readings: VecDeque<Reading>,
    /// The last sample it was in.
    round: u32,
}

#[derive(Clone, Copy)]
struct Reading {
    /// Milliseconds, wrapping. Only differences of a minute matter.
    at: u32,
    cpu: u32,
    rss: u32,
}

const NOTHING: u32 = u32::MAX;

impl Histories {
    pub fn push(&mut self, now: Duration, processes: &[Process]) {
        if now < self.now {
            // Another sampler, as after a lost connection. Its clock is not this one's.
            self.processes.clear();
        }
        self.now = now;
        self.round = self.round.wrapping_add(1);
        let at = now.as_millis() as u32;
        let small =
            |value: Option<u64>| value.map_or(NOTHING, |v| v.min(u64::from(NOTHING - 1)) as u32);
        for process in processes {
            let recent = self.processes.entry(process.id).or_default();
            recent.round = self.round;
            while recent.readings.front().is_some_and(|reading| {
                u128::from(at.wrapping_sub(reading.at)) >= WINDOW.as_millis()
            }) {
                recent.readings.pop_front();
            }
            recent.readings.push_back(Reading {
                at,
                cpu: small(process.cpu.map(|v| v.round() as u64)),
                rss: small(process.rss_mib),
            });
        }
        let round = self.round;
        self.processes.retain(|_, recent| recent.round == round);
    }

    /// Percent of a core, a value for each of the last 60 seconds.
    pub fn cpu(&self, id: ProcessId) -> Vec<Option<u64>> {
        self.bins(id, |reading| reading.cpu)
    }

    /// The mean over the last ten seconds, in percent of a core.
    pub fn average_cpu(&self, id: ProcessId) -> Option<f64> {
        let now = self.now.as_millis() as u32;
        let recent = self.processes.get(&id)?.readings.iter().rev();
        let (sum, count) = recent
            .take_while(|reading| now.wrapping_sub(reading.at) < 10_000)
            .filter(|reading| reading.cpu != NOTHING)
            .fold((0.0, 0), |(sum, count), reading| {
                (sum + f64::from(reading.cpu), count + 1)
            });
        (count > 0).then(|| sum / f64::from(count))
    }

    /// Resident MiB.
    pub fn rss(&self, id: ProcessId) -> Vec<Option<u64>> {
        self.bins(id, |reading| reading.rss)
    }

    fn bins(&self, id: ProcessId, value: impl Fn(&Reading) -> u32) -> Vec<Option<u64>> {
        let mut bins = vec![None; 60];
        let now = self.now.as_millis() as u32;
        for reading in self
            .processes
            .get(&id)
            .into_iter()
            .flat_map(|r| &r.readings)
        {
            let age = (now.wrapping_sub(reading.at) / 1000) as usize;
            let value = value(reading);
            if age < bins.len() && value != NOTHING {
                let bin = &mut bins[59 - age];
                *bin = (*bin).max(Some(u64::from(value)));
            }
        }
        bins
    }

    /// A made-up minute for the fixture's processes, the same every time.
    pub(crate) fn fixture(processes: &[Process]) -> Self {
        let mut histories = Self {
            now: WINDOW - Duration::from_secs(1),
            ..Self::default()
        };
        for (i, process) in processes.iter().enumerate() {
            let peak = (process.cpu.unwrap_or(0.0) * 1.5).ceil() as u64;
            let readings = crate::model::series(60, i as u64, peak);
            let readings = readings
                .into_iter()
                .enumerate()
                .map(|(second, cpu)| Reading {
                    at: second as u32 * 1000,
                    cpu: cpu as u32,
                    rss: process.rss_mib.map_or(NOTHING, |v| v as u32),
                });
            let recent = Recent {
                readings: readings.collect(),
                round: 0,
            };
            histories.processes.insert(process.id, recent);
        }
        histories
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, cpu: Option<f64>, rss_mib: Option<u64>) -> Process {
        Process {
            id: ProcessId { pid, started: 1 },
            cpu,
            rss_mib,
            ..Process::default()
        }
    }

    #[test]
    fn process_histories_keep_a_minute_peaks_and_gaps() {
        let mut histories = Histories::default();
        // Close to where the milliseconds wrap.
        let start = Duration::from_millis(u64::from(u32::MAX) - 1000);
        let at = |ms| start + Duration::from_millis(ms);
        histories.push(
            at(0),
            &[process(1, None, Some(5)), process(2, Some(9.0), None)],
        );
        histories.push(at(2000), &[process(1, Some(80.4), Some(6))]);
        histories.push(at(2500), &[process(1, Some(20.0), Some(7))]);
        let one = ProcessId { pid: 1, started: 1 };
        assert_eq!(histories.cpu(one)[56..], [None, None, None, Some(80)]);
        assert_eq!(histories.rss(one)[56..], [None, Some(5), None, Some(7)]);
        // One that ended is forgotten.
        assert_eq!(histories.processes.len(), 1);
        histories.push(at(62_000), &[process(1, Some(1.0), Some(1))]);
        assert_eq!(histories.processes[&one].readings.len(), 2);
        // A sampler that started over has a clock of its own.
        histories.push(Duration::from_secs(1), &[process(1, Some(2.0), Some(1))]);
        assert_eq!(histories.processes[&one].readings.len(), 1);
    }
}
