//! DRM counters are deduplicated by (device, client ID), including dup/fork.
//! ns, cycle/total-cycle and cycle/max-frequency drivers share one rate path.
use crate::{
    history::CounterRate,
    model::{Process, ProcessId},
};
use std::{
    collections::{HashMap, HashSet},
    fs,
    time::Duration,
};
#[derive(Default)]
pub(super) struct Probe {
    clients: HashMap<ProcessId, ProcessState>,
    device_engines: HashMap<String, DrmRate>,
}
#[derive(Default)]
struct ProcessState {
    fds: Vec<String>,
    scanned: Option<Duration>,
    rates: HashMap<String, DrmRate>,
}
#[derive(Default)]
struct DrmRate {
    rate: CounterRate,
    high: u64,
}
impl DrmRate {
    fn update(&mut self, now: Duration, counter: u64, gap: Duration) -> Option<f64> {
        // DRM permits temporary decreases; keep the previous high value until
        // the driver catches up rather than treating the rebound as new work.
        self.high = self.high.max(counter);
        self.rate.update(now, Some(self.high), gap)
    }
}
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Engine {
    counter: u64,
    capacity: u64,
    ns: bool,
    total: Option<u64>,
    frequency: Option<u64>,
}
#[derive(Default, Debug)]
struct Client {
    device: String,
    id: String,
    engines: HashMap<String, Engine>,
    memory: Option<u64>,
}
fn parse(text: &str) -> Option<Client> {
    let mut c = Client::default();
    let mut capacities: HashMap<String, u64> = HashMap::new();
    let mut cycles = HashMap::new();
    let mut totals = HashMap::new();
    let mut frequencies = HashMap::new();
    let mut memory: HashMap<String, (u8, u64)> = HashMap::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if key == "drm-pdev" {
            c.device = value.into();
            continue;
        }
        if key == "drm-client-id" {
            c.id = value.into();
            continue;
        }
        let mut fields = value.split_whitespace();
        let Some(v) = fields.next().and_then(|v| v.parse::<u64>().ok()) else {
            continue;
        };
        let unit = fields.next();
        if let Some(name) = key.strip_prefix("drm-engine-capacity-") {
            if v > 0 {
                capacities.insert(name.into(), v);
            }
            continue;
        }
        if let Some(name) = key.strip_prefix("drm-engine-") {
            if unit == Some("ns") {
                c.engines.insert(
                    name.into(),
                    Engine {
                        counter: v,
                        ns: true,
                        capacity: 1,
                        ..Default::default()
                    },
                );
            }
            continue;
        }
        if let Some(name) = key.strip_prefix("drm-cycles-") {
            cycles.insert(name.to_owned(), v);
            continue;
        }
        if let Some(name) = key.strip_prefix("drm-total-cycles-") {
            totals.insert(name.to_owned(), v);
            continue;
        }
        if let Some(name) = key.strip_prefix("drm-maxfreq-") {
            let factor = match unit {
                None | Some("Hz") => 1,
                Some("KHz") | Some("kHz") => 1000,
                Some("MHz") => 1_000_000,
                _ => continue,
            };
            if let Some(v) = v.checked_mul(factor) {
                frequencies.insert(name.to_owned(), v);
            }
            continue;
        }
        let region = key
            .strip_prefix("drm-resident-")
            .map(|r| (r, 3))
            .or_else(|| key.strip_prefix("drm-memory-").map(|r| (r, 2)))
            .or_else(|| key.strip_prefix("drm-total-").map(|r| (r, 1)));
        if let Some((region, rank)) = region {
            let factor = match unit {
                None | Some("B") => 1,
                Some("KiB") => 1024,
                Some("MiB") => 1048576,
                _ => continue,
            };
            let entry = memory.entry(region.into()).or_default();
            if rank > entry.0 {
                *entry = (rank, v.saturating_mul(factor));
            }
        }
    }
    for (name, counter) in cycles {
        if totals.contains_key(&name) || frequencies.contains_key(&name) {
            c.engines.entry(name.clone()).or_insert(Engine {
                counter,
                ns: false,
                capacity: 1,
                total: totals.get(&name).copied(),
                frequency: frequencies.get(&name).copied(),
            });
        }
    }
    for (name, engine) in &mut c.engines {
        engine.capacity = capacities.get(name).copied().unwrap_or(1);
    }
    c.memory = (!memory.is_empty()).then(|| {
        memory
            .values()
            .fold(0u64, |sum, (_, v)| sum.saturating_add(*v))
    });
    (!c.id.is_empty()).then_some(c)
}
fn observe(
    rates: &mut HashMap<String, DrmRate>,
    key: &str,
    e: Engine,
    now: Duration,
    gap: Duration,
) -> Option<f64> {
    let rate = rates
        .entry(key.into())
        .or_default()
        .update(now, e.counter, gap);
    if e.ns {
        return rate.map(|v| v / 1e9 * 100.0);
    }
    let clock = e
        .total
        .and_then(|v| {
            rates
                .entry(format!("{key}:clock"))
                .or_default()
                .update(now, v, gap)
        })
        .or(e.frequency.map(|v| v as f64));
    rate.zip(clock)
        .filter(|(_, clock)| *clock > 0.0)
        .map(|(busy, clock)| busy / clock * 100.0)
}
impl Probe {
    /// Device values cover readable clients only: a lower bound, never a claim
    /// of complete device utilization. Used only when driver/PMU data is absent.
    pub fn sample(
        &mut self,
        processes: &mut [Process],
        now: Duration,
        gap: Duration,
    ) -> HashMap<String, (f64, Option<u64>, Option<u64>)> {
        let live: HashSet<_> = processes.iter().map(|p| p.id).collect();
        self.clients.retain(|id, _| live.contains(id));
        let mut devices: HashMap<String, Vec<(String, String, Engine)>> = HashMap::new();
        let mut seen_global = HashSet::new();
        for p in processes {
            let state = self.clients.entry(p.id).or_default();
            if state
                .scanned
                .is_none_or(|at| now.saturating_sub(at) >= Duration::from_secs(5))
            {
                state.fds = fs::read_dir(format!("/proc/{}/fd", p.id.pid))
                    .ok()
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|e| {
                        let target = fs::read_link(e.path()).ok()?;
                        target
                            .to_string_lossy()
                            .starts_with("/dev/dri/")
                            .then(|| e.file_name().to_string_lossy().into_owned())
                    })
                    .collect();
                state.scanned = Some(now);
            }
            let mut seen = HashSet::new();
            let mut engines = HashMap::new();
            let mut mem = 0u64;
            let mut has_memory = false;
            for fd in &state.fds {
                let Some(mut client) =
                    fs::read_to_string(format!("/proc/{}/fdinfo/{fd}", p.id.pid))
                        .ok()
                        .and_then(|s| parse(&s))
                else {
                    continue;
                };
                if client.device.is_empty() {
                    // Non-PCI drivers (e.g. msm) have no drm-pdev. Resolve the
                    // same sysfs device key used by DRM device discovery.
                    let node = fs::read_link(format!("/proc/{}/fd/{fd}", p.id.pid)).ok();
                    client.device = node
                        .as_deref()
                        .and_then(|p| p.file_name())
                        .and_then(|name| {
                            fs::canonicalize(
                                std::path::Path::new("/sys/class/drm")
                                    .join(name)
                                    .join("device"),
                            )
                            .ok()
                        })
                        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
                        .unwrap_or_default();
                    if client.device.is_empty() {
                        continue;
                    }
                }
                let key = format!("{}:{}", client.device, client.id);
                if !seen.insert(key.clone()) {
                    continue;
                }
                if let Some(v) = client.memory {
                    mem = mem.saturating_add(v);
                    has_memory = true;
                }
                for (name, engine) in &client.engines {
                    engines.insert(format!("{key}:{name}"), *engine);
                }
                if seen_global.insert(key) {
                    let device = devices.entry(client.device).or_default();
                    for (name, engine) in client.engines {
                        device.push((client.id.clone(), name, engine));
                    }
                }
            }
            state
                .rates
                .retain(|key, _| engines.contains_key(key.strip_suffix(":clock").unwrap_or(key)));
            let mut percent = 0.0;
            let mut measured = false;
            for (key, engine) in engines {
                if let Some(value) = observe(&mut state.rates, &key, engine, now, gap) {
                    percent += value;
                    measured = true;
                }
            }
            p.gpu = measured.then_some(percent);
            p.gpu_memory = has_memory.then_some(mem);
        }
        let mut output = HashMap::new();
        let mut keys = HashSet::new();
        for (device, engines) in devices {
            let mut by_engine: HashMap<String, f64> = HashMap::new();
            for (client, name, engine) in engines {
                let key = format!("{device}:{client}:{name}");
                keys.insert(key.clone());
                keys.insert(format!("{key}:clock"));
                if let Some(value) = observe(&mut self.device_engines, &key, engine, now, gap) {
                    *by_engine.entry(name).or_default() += value / engine.capacity as f64;
                }
            }
            let (mut usage, mut enc, mut dec) = (None, None, None);
            for (name, value) in by_engine {
                let percent = value.clamp(0.0, 100.0);
                usage = Some(usage.map_or(percent, |old: f64| old.max(percent)));
                if name.starts_with("enc") {
                    enc = Some(percent.round() as u64);
                }
                if name.starts_with("dec") {
                    dec = Some(percent.round() as u64);
                }
            }
            if let Some(usage) = usage {
                output.insert(device, (usage, enc, dec));
            }
        }
        self.device_engines.retain(|key, _| keys.contains(key));
        output
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fdinfo_units_capacity_memory_aliases_and_non_pci_clients() {
        let c=parse("drm-pdev: 0000:01:00.0\ndrm-client-id: 42\ndrm-engine-render: 123 ns\ndrm-engine-capacity-render: 2\ndrm-memory-vram: 10 KiB\ndrm-resident-vram: 10 KiB\ndrm-total-vram: 20 KiB\ndrm-memory-gtt: 2 KiB").unwrap();
        assert_eq!(c.engines["render"].counter, 123);
        assert_eq!(c.engines["render"].capacity, 2);
        assert_eq!(c.memory, Some(12 * 1024));
        assert!(
            parse("drm-client-id: 9\ndrm-cycles-gr: 123\ndrm-maxfreq-gr: 100 MHz")
                .unwrap()
                .engines
                .contains_key("gr")
        );
        assert!(parse("drm-driver: i915").is_none());
    }
    #[test]
    fn cycle_ratios_and_counter_regressions_cannot_generate_rebound_spikes() {
        let mut rates = HashMap::new();
        let gap = Duration::from_secs(3);
        let e = Engine {
            counter: 100,
            total: Some(1000),
            capacity: 1,
            ..Default::default()
        };
        assert!(observe(&mut rates, "a", e, Duration::ZERO, gap).is_none());
        let e = Engine {
            counter: 150,
            total: Some(1100),
            ..e
        };
        assert_eq!(
            observe(&mut rates, "a", e, Duration::from_secs(1), gap),
            Some(50.0)
        );
        let e = Engine {
            counter: 120,
            total: Some(1200),
            ..e
        };
        assert_eq!(
            observe(&mut rates, "a", e, Duration::from_secs(2), gap),
            Some(0.0)
        );
        let e = Engine {
            counter: 160,
            total: Some(1300),
            ..e
        };
        assert_eq!(
            observe(&mut rates, "a", e, Duration::from_secs(3), gap),
            Some(10.0)
        );
    }
}
