//! `xtop --diagnose`: what xtop can read on this machine, where it reads it, and what each part
//! costs. Meant to be pasted into a bug report, so it names no process, user, host or address.

use std::{collections::BTreeMap, fmt::Write, thread, time::Duration};

use crate::{
    collectors::{LiveSource, Source},
    config::Config,
    model::{IoStats, Snapshot},
};

/// Enough for a median and a worst case, in about six seconds.
const SAMPLES: usize = 12;

pub fn run(mut config: Config) -> Result<String, String> {
    config.interval = Duration::from_millis(500);
    let interval = config.interval;
    let mut source = LiveSource::new(config);
    let mut costs: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut order = Vec::new();
    let mut last = Snapshot::default();
    for round in 0..SAMPLES {
        if round > 0 {
            thread::sleep(interval);
        }
        last = source.sample()?;
        // The first one also looks for devices and reads what later ones remember.
        if round == 0 {
            continue;
        }
        for (stage, micros) in &last.stages {
            if !costs.contains_key(stage) {
                order.push(stage.clone());
            }
            costs.entry(stage.clone()).or_default().push(*micros);
        }
    }
    let rows = order.into_iter().map(|stage| {
        let times = costs.remove(&stage).unwrap_or_default();
        (stage, times)
    });
    Ok(report(&last, rows.collect()))
}

fn report(snapshot: &Snapshot, costs: Vec<(String, Vec<u64>)>) -> String {
    let mut out = format!(
        "xtop {} on {} {}, {} logical CPUs\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        snapshot.cores.len()
    );
    out.push_str("\nCost of a sample       median      worst\n");
    for (stage, mut times) in costs {
        times.sort_unstable();
        let ms = |micros: Option<&u64>| *micros.unwrap_or(&0) as f64 / 1000.0;
        let median = ms(times.get(times.len() / 2));
        let _ = writeln!(
            out,
            "  {stage:<18} {median:>7.2} ms {:>7.2} ms",
            ms(times.last())
        );
    }
    out.push_str("\nReadings\n");
    let mut row = |name: &str, value: Option<String>, otherwise: &str| {
        let value = value.unwrap_or_else(|| format!("unavailable: {otherwise}"));
        let _ = writeln!(out, "  {name:<18} {value}");
    };
    let system = &snapshot.system;
    let memory = &snapshot.memory_stats;
    row(
        "CPU use",
        snapshot.cpu_total.map(|_| "yes".into()),
        "still warming up",
    );
    row(
        "CPU split",
        snapshot.cpu_user.map(|_| match snapshot.cpu_iowait {
            Some(_) => "user, system, idle, iowait".into(),
            None => "user, system, idle".into(),
        }),
        "the system does not say",
    );
    let nominal = if system.frequency_nominal {
        "nominal only"
    } else {
        "current"
    };
    row(
        "CPU clock",
        system.frequency_mhz.map(|_| nominal.into()),
        "not exposed",
    );
    row(
        "CPU temperature",
        system.temperature_c.map(|_| "yes".into()),
        &system.sensor_status,
    );
    row(
        "Battery",
        system.battery.as_ref().map(|_| "yes".into()),
        "none found",
    );
    row(
        "Memory",
        memory.used.map(|_| "yes".into()),
        "the system does not say",
    );
    row(
        "Memory pressure",
        memory.pressure.as_ref().map(|_| "yes".into()),
        "not exposed",
    );
    let processes = &snapshot.processes;
    let readable = processes.iter().filter(|p| p.rss_mib.is_some()).count();
    let io = processes.iter().filter(|p| p.disk_mib.is_some()).count();
    row(
        "Processes",
        Some(format!(
            "{}, {readable} with CPU and memory, {io} with I/O",
            processes.len()
        )),
        "",
    );
    let measured = |all: &[IoStats]| {
        let count = all.iter().filter(|io| io.read.is_some()).count();
        (!all.is_empty()).then(|| format!("{}, {count} measured", all.len()))
    };
    row("Drives", measured(&snapshot.disks), "no readable counters");
    row("Interfaces", measured(&snapshot.interfaces), "none found");
    let mounts = snapshot.mounts.len();
    row(
        "File systems",
        snapshot.mount_status.is_none().then(|| mounts.to_string()),
        snapshot.mount_status.as_deref().unwrap_or_default(),
    );
    row(
        "Wall power",
        snapshot.wall.map(|_| "yes".into()),
        "no powermon here",
    );
    if snapshot.gpus.is_empty() {
        row("GPU", None, &snapshot.gpu.status);
    }
    for gpu in &snapshot.gpus {
        let parts = [
            ("use", gpu.utilization.is_some()),
            ("memory", gpu.memory_used.is_some()),
            ("temperature", gpu.temperature_c.is_some()),
            ("power", gpu.power_w.is_some()),
            ("clock", gpu.clock_mhz.is_some()),
        ];
        let (has, lacks): (Vec<_>, Vec<_>) = parts.into_iter().partition(|(_, has)| *has);
        let names = |parts: Vec<(&'static str, bool)>| {
            let names: Vec<_> = parts.into_iter().map(|(name, _)| name).collect();
            if names.is_empty() {
                "nothing".into()
            } else {
                names.join(", ")
            }
        };
        let value = format!(
            "{} ({}): reads {}; lacks {}",
            gpu.name,
            gpu.status,
            names(has),
            names(lacks)
        );
        row("GPU", Some(value), "");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_says_what_is_missing_and_names_nobody() {
        let mut snapshot = Snapshot::fixture();
        snapshot.system.hostname = "secret-host".into();
        snapshot.mount_status = Some("a file system has not answered for 9s".into());
        let text = report(
            &snapshot,
            vec![("processes".into(), vec![9000, 1000, 2000])],
        );
        assert!(
            text.contains("processes             2.00 ms    9.00 ms"),
            "{text}"
        );
        assert!(text.contains("28, 26 with CPU and memory"), "{text}");
        assert!(
            text.contains("unavailable: a file system has not answered for 9s"),
            "{text}"
        );
        for private in ["secret-host", "cargo", "sanjee", "192.0.2.10", "en0"] {
            assert!(!text.contains(private), "{private}: {text}");
        }
    }
}
