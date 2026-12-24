//! What the machines spend on each job, for `xdis2 report` (backlog.md G24).

use xdis_store::{Usage, Used};
use xdis_wire::AgentStats;

use super::*;

const EVERY: Duration = Duration::from_secs(if cfg!(debug_assertions) { 1 } else { 10 });

#[derive(Default)]
pub(super) struct Meter {
    last: Option<Instant>,
    /// What each host was last seen to work with.
    uses: BTreeMap<(String, &'static str), String>,
}

/// What the machine draws now. A sensor of your own in watts is taken as the whole machine;
/// without one it is the processor and the graphics cards.
pub(super) fn watts(stats: &AgentStats) -> Option<f64> {
    let sensors = stats.sensors.iter();
    let whole = sensors
        .filter(|sensor| sensor.unit == "W" && sensor.value.is_finite() && sensor.value > 0.0)
        .map(|sensor| sensor.value)
        .reduce(f64::max);
    whole.or_else(|| {
        // The cards alone would say little of an encode.
        let processor = f64::from(stats.host.as_ref()?.cpu_watts?);
        let cards: f64 = stats
            .gpus
            .iter()
            .filter_map(|gpu| gpu.watts)
            .map(f64::from)
            .sum();
        Some(processor + cards)
    })
}

/// `total` in `parts` that add up to it.
fn split(total: u64, parts: u64) -> impl Iterator<Item = u64> {
    (0..parts).map(move |part| total / parts + u64::from(part < total % parts))
}

impl Coordinator {
    pub(super) fn tick_usage(&mut self) -> Result<()> {
        let now = Instant::now();
        let Some(last) = self.meter.last else {
            self.meter.last = Some(now);
            return Ok(());
        };
        let passed = now.duration_since(last);
        if passed < EVERY {
            return Ok(());
        }
        self.meter.last = Some(now);
        let millis = passed.as_millis() as u64;
        let rows = self.store.hosts()?;
        let running: Vec<(i64, Option<Vec<String>>)> = self
            .active_jobs()?
            .iter()
            .filter(|job| self.is_running(job))
            .map(|job| {
                let policy = self.store.queue(&job.queue)?.unwrap_or_default();
                Ok((job.id, policy.hosts))
            })
            .collect::<Result<_>>()?;
        let mut usage = Vec::new();
        for index in self.order.clone() {
            let name = self.name(index).to_owned();
            let Some(row) = rows.iter().find(|row| row.name == name) else {
                continue;
            };
            self.note_uses(index, row)?;
            let host = &self.hosts[index];
            if host.facts.is_none() {
                continue;
            }
            let encodes: Vec<i64> = self
                .store
                .active_on(&name)?
                .iter()
                .filter(|task| task.kind == TaskKind::Encode && task.state == TaskState::Running)
                .map(|task| task.job)
                .collect();
            let mut add = |job, what, ms, amount| {
                usage.push(Usage {
                    job,
                    host: name.clone(),
                    what,
                    ms,
                    amount,
                });
            };
            let energy = watts(&host.stats).map(|watts| (watts * millis as f64) as u64);
            let shares = split(energy.unwrap_or(0), encodes.len() as u64);
            for (&job, share) in encodes.iter().zip(shares) {
                add(job, Used::Work, millis, 0);
                if energy.is_some() {
                    add(job, Used::Power, millis, share);
                }
            }
            let takes_work = !row.draining
                && !host.paused
                && host.leaving().is_none()
                && self.compatible(index).is_none();
            let empty = u64::from(row.slots).saturating_sub(encodes.len() as u64);
            if takes_work && empty > 0 {
                // Only the jobs that may use the host could have filled it.
                let jobs: Vec<i64> = running
                    .iter()
                    .filter(|(_, hosts)| hosts.as_ref().is_none_or(|hosts| hosts.contains(&name)))
                    .map(|(job, _)| *job)
                    .collect();
                let shares = split(empty * millis, jobs.len() as u64);
                for (job, share) in jobs.into_iter().zip(shares) {
                    add(job, Used::Idle, share, 0);
                }
            }
        }
        self.store.add_usage(&usage)?;
        Ok(())
    }

    fn note_uses(&mut self, index: usize, row: &xdis_store::HostRow) -> Result<()> {
        let target = &self.hosts[index].target;
        let mut uses = vec![
            ("slots", row.slots.to_string()),
            (
                "cores",
                row.cores.clone().unwrap_or_else(|| target.file_cores()),
            ),
            ("cpu", format!("{}%", row.cpu.or(target.cpu).unwrap_or(100))),
        ];
        // What a rule changes every day is no news.
        uses.retain(|(what, _)| !target.rules.contains_key(what));
        if let Some(facts) = &self.hosts[index].facts {
            uses.push(("program", facts.build.clone()));
            uses.extend(facts.ffmpeg_version.clone().map(|value| ("FFmpeg", value)));
            let runtime = facts.runtime_fingerprint.as_ref();
            uses.extend(runtime.map(|value| ("runtime", value.chars().take(12).collect())));
        }
        for (what, value) in uses {
            let known = self.meter.uses.entry((row.name.clone(), what)).or_default();
            if *known != value {
                self.store.host_uses(&row.name, what, &value)?;
                *known = value;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xdis_wire::SensorReading;

    #[test]
    fn a_wall_meter_counts_before_the_processor() {
        let mut stats = AgentStats::default();
        assert_eq!(watts(&stats), None);
        stats.host = Some(Box::new(x_hosts::stats::HostStats {
            cpu_watts: Some(65.0),
            ..Default::default()
        }));
        assert_eq!(watts(&stats), Some(65.0));
        stats.sensors = vec![
            SensorReading {
                label: "room".into(),
                value: 300.0,
                unit: "C".into(),
            },
            SensorReading {
                label: "wall".into(),
                value: 140.0,
                unit: "W".into(),
            },
        ];
        assert_eq!(watts(&stats), Some(140.0));
    }

    #[test]
    fn nothing_is_lost_when_time_is_split() {
        assert_eq!(split(10, 3).collect::<Vec<_>>(), [4, 3, 3]);
        assert_eq!(split(10, 0).count(), 0);
    }
}
