//! Keeps the machines below their limits of heat and power (backlog.md G17.3).

use super::usage::watts;
use super::*;
use crate::heat::{Consumer, Limits, share};

/// The hottest of the processor, or of a sensor of your own in °C.
fn temperature(stats: &xdis_wire::AgentStats) -> Option<f64> {
    let own = stats.sensors.iter();
    own.filter(|sensor| matches!(sensor.unit.as_str(), "°C" | "C") && sensor.value > 0.0)
        .map(|sensor| sensor.value)
        .chain(
            stats
                .host
                .as_ref()
                .and_then(|host| host.temp_c)
                .map(f64::from),
        )
        .reduce(f64::max)
}

impl Coordinator {
    pub(super) fn follow_heat(&mut self) -> Result<()> {
        let now = Instant::now();
        let fleet = self.config.fleet.max_watts.map(f64::from);
        if fleet.is_none()
            && self.order.iter().all(|&index| {
                let target = &self.hosts[index].target;
                target.most == Limits::default() && target.heat.percent().is_none()
            })
        {
            return Ok(());
        }
        for index in self.order.clone() {
            let host = &mut self.hosts[index];
            let known = host.facts.is_some();
            let temp = temperature(&host.stats).filter(|_| known);
            let watts = watts(&host.stats).filter(|_| known);
            host.target.heat.read(temp, watts, now);
        }
        let shares = match fleet {
            Some(most) => self.power_shares(most)?,
            None => BTreeMap::new(),
        };
        for index in self.order.clone() {
            let target = &self.hosts[index].target;
            let mut limits = target.most;
            limits.max_watts = [limits.max_watts, shares.get(&index).copied()]
                .into_iter()
                .flatten()
                .reduce(f64::min);
            let mut next = target.heat.clone();
            next.look(limits, now);
            if next.percent() == target.heat.percent() {
                self.hosts[index].target.heat = next;
                continue;
            }
            self.changing(&BTreeSet::from([index]), "heat and power", |this| {
                this.hosts[index].target.heat = next;
                Ok(())
            })?;
        }
        Ok(())
    }

    /// What each machine with a known draw may draw.
    fn power_shares(&self, most: f64) -> Result<BTreeMap<usize, f64>> {
        let mut machines = Vec::new();
        for &index in &self.order {
            let heat = &self.hosts[index].target.heat;
            let Some(watts) = heat.watts() else {
                continue;
            };
            let mut fps = 0.0;
            for task in self.store.active_on(self.name(index))? {
                if task.kind == TaskKind::Encode && task.state == TaskState::Running {
                    let progress = self.progress.get(&lease_of(&task));
                    fps += progress.map_or(0.0, |progress| progress.fps);
                }
            }
            let consumer = Consumer {
                watts,
                peak: heat.peak(),
                frames: (fps > 0.0).then(|| fps / watts),
            };
            machines.push((index, consumer));
        }
        let consumers: Vec<_> = machines.iter().map(|(_, consumer)| *consumer).collect();
        let shares = share(most, &consumers);
        Ok(machines
            .into_iter()
            .zip(shares)
            .filter(|((_, consumer), _)| consumer.frames.is_some())
            .map(|((index, _), share)| (index, share))
            .collect())
    }

    /// The limits that do nothing, because there is nothing to compare them with.
    pub(super) fn missing_readings(&self) -> Vec<String> {
        let mut notes = Vec::new();
        for host in self.order.iter().map(|&index| &self.hosts[index]) {
            let (target, name) = (&host.target, &host.target.defaults.name);
            let Some(facts) = &host.facts else { continue };
            // Its first reading comes a moment after it has.
            if host.stats.mem_available_mib.is_none() {
                continue;
            }
            let fleet = self.config.fleet.max_watts.is_some();
            let limits = target.most.max_temp.is_some() || target.most.max_watts.is_some();
            if (fleet || limits) && !facts.cpu_share {
                notes.push(format!(
                    "{name} cannot hold its tasks to a share of the processor, so its limits of \
                     heat and power have no effect"
                ));
                continue;
            }
            if target.most.max_temp.is_some() && !target.heat.knows_temp() {
                notes.push(format!(
                    "{name} reports no temperature, so max_temp has no effect"
                ));
            }
            if (fleet || target.most.max_watts.is_some()) && target.heat.watts().is_none() {
                notes.push(format!(
                    "{name} does not say what it draws, so max_watts has no effect there"
                ));
            }
        }
        notes
    }
}
