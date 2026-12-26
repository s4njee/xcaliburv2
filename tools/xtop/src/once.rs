//! `xtop --json`: one reading of this machine as JSON, for scripts and language models
//! (backlog-LLM.md, LLM-G7).

use std::{
    cmp::{Ordering, Reverse},
    thread,
};

use serde_json::{Value, json};

use crate::{
    collectors::{LiveSource, Source},
    config::Config,
    model::{IoStats, Process, Snapshot},
};

/// Without a filter, this many processes by CPU and as many by memory are listed.
const LISTED: usize = 20;

pub fn run(config: Config) -> Result<String, String> {
    let filter = config.filter.to_lowercase();
    let snapshot = if config.fixture {
        Snapshot::fixture()
    } else {
        let interval = config.interval;
        let lists = config.drives.clone();
        let mut source = LiveSource::new(config);
        // Rates are the difference between two readings.
        source.sample()?;
        thread::sleep(interval);
        let mut snapshot = source.sample()?;
        lists.apply(&mut snapshot);
        snapshot
    };
    Ok(format!("{}\n", report(&snapshot, &filter)))
}

fn report(snapshot: &Snapshot, filter: &str) -> Value {
    let system = &snapshot.system;
    let memory = &snapshot.memory_stats;
    let rate = |io: &IoStats, names: [&str; 2]| json!({ names[0]: io.read.map(f64::round), names[1]: io.write.map(f64::round) });
    let processes: Vec<Value> = listed(&snapshot.processes, filter)
        .into_iter()
        .map(|p| {
            json!({
                "pid": p.id.pid, "name": p.name, "user": p.owner, "cpu_percent": p.cpu.map(tenths),
                "memory_bytes": p.rss_mib.map(|mib| mib << 20),
                "disk_bytes_per_second": p.disk_mib.map(|mib| (mib * 1048576.0).round()),
            })
        })
        .collect();
    json!({
        "host": system.hostname,
        "uptime_seconds": system.uptime,
        "cpu": {
            "percent": snapshot.cpu_total.map(tenths), "cores": snapshot.cores.len(), "load": system.load,
            "temperature_c": system.temperature_c.map(tenths),
        },
        "memory": {
            "total_bytes": memory.total, "used_bytes": memory.used, "available_bytes": memory.available,
            "swap_total_bytes": memory.swap_total, "swap_used_bytes": memory.swap,
        },
        "disk": rate(&snapshot.disk_stats, ["read_bytes_per_second", "write_bytes_per_second"]),
        "network": rate(&snapshot.network_stats, ["receive_bytes_per_second", "send_bytes_per_second"]),
        "file_systems": snapshot.mounts.iter().map(|m| json!({
            "path": m.name, "device": m.device, "total_bytes": m.total, "free_bytes": m.free,
        })).collect::<Vec<_>>(),
        "gpus": snapshot.gpus.iter().map(|g| json!({
            "name": g.name, "percent": g.utilization, "memory_used_bytes": g.memory_used,
            "memory_total_bytes": g.memory_total, "temperature_c": g.temperature_c.map(tenths),
        })).collect::<Vec<_>>(),
        "process_count": snapshot.processes.len(),
        "processes": processes,
    })
}

fn tenths(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// The processes to name, the busiest first: those that `filter` fits, or without one those that
/// use the most CPU or memory.
fn listed<'a>(all: &'a [Process], filter: &str) -> Vec<&'a Process> {
    let mut picked: Vec<&Process> = all.iter().collect();
    let by_cpu = |a: &&Process, b: &&Process| b.cpu.partial_cmp(&a.cpu).unwrap_or(Ordering::Equal);
    picked.sort_by(by_cpu);
    if filter.is_empty() {
        let mut largest = picked.clone();
        largest.sort_by_key(|p| Reverse(p.rss_mib));
        picked.truncate(LISTED);
        for process in largest.into_iter().take(LISTED) {
            if !picked.iter().any(|p| p.id == process.id) {
                picked.push(process);
            }
        }
        picked.sort_by(by_cpu);
    } else {
        picked.retain(|p| {
            p.id.pid.to_string() == filter
                || [&p.name, &p.owner]
                    .iter()
                    .any(|field| field.to_lowercase().contains(filter))
        });
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_names_the_busiest_and_the_largest_processes() {
        let mut snapshot = Snapshot::fixture();
        let large = snapshot.processes.last_mut().unwrap();
        large.name = "large-but-idle".into();
        large.rss_mib = Some(9000);
        let value = report(&snapshot, "");
        let processes = value["processes"].as_array().unwrap();
        assert_eq!(processes[0]["name"], "cargo");
        assert_eq!(processes[0]["cpu_percent"], 178.3);
        assert_eq!(processes[0]["memory_bytes"], 864 << 20);
        assert!(processes.iter().any(|p| p["name"] == "large-but-idle"));
        assert!(processes.len() < snapshot.processes.len());
        assert_eq!(value["process_count"], snapshot.processes.len());
        assert!(value["memory"]["total_bytes"].is_u64(), "{value}");

        let value = report(&snapshot, "safari");
        let names: Vec<_> = value["processes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| &p["name"])
            .collect();
        assert_eq!(names, ["Safari Web Content", "Safari"]);
    }
}
