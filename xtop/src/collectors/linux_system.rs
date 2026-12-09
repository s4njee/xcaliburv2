use super::resources::PlatformStats;
use crate::model::MemoryStats;
use std::{collections::HashMap, fs, path::Path};

pub(super) fn sample() -> PlatformStats {
    let memory = fs::read_to_string("/proc/meminfo")
        .ok()
        .map(|s| memory(&s))
        .unwrap_or_default();
    let mut stats = PlatformStats {
        ticks: fs::read_to_string("/proc/stat").ok().map(|s| cpu_ticks(&s)),
        has_iowait: true,
        memory,
        frequency: frequency(),
        temperature: temperature(),
        battery: battery(),
        disks: fs::read_to_string("/proc/diskstats")
            .ok()
            .map(|s| disks(&s))
            .unwrap_or_default(),
        ..Default::default()
    };
    stats.memory.pressure = fs::read_to_string("/proc/pressure/memory")
        .ok()
        .and_then(|s| {
            let value = s
                .lines()
                .find(|l| l.starts_with("some "))?
                .split_whitespace()
                .find_map(|v| v.strip_prefix("avg10="))?
                .parse::<f64>()
                .ok()?;
            Some(format!("PSI {value:.2}%"))
        });
    stats.sensor_status = if stats.temperature.is_some() {
        "hwmon"
    } else {
        "CPU temperature unavailable via hwmon"
    }
    .into();
    stats
}

pub(super) fn cpu_ticks(text: &str) -> Vec<[u64; 5]> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let name = fields.next()?;
            if name != "cpu"
                && !name
                    .strip_prefix("cpu")
                    .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            {
                return None;
            }
            let v = fields
                .take(8)
                .map(str::parse::<u64>)
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            if v.len() < 4 {
                return None;
            }
            let at = |i| v.get(i).copied().unwrap_or(0);
            Some([
                at(0).saturating_add(at(1)),
                at(2).saturating_add(at(5)).saturating_add(at(6)),
                at(3),
                at(4),
                at(7),
            ])
        })
        .collect()
}

pub(super) fn memory(text: &str) -> MemoryStats {
    let values: HashMap<_, _> = text
        .lines()
        .filter_map(|line| {
            let (k, v) = line.split_once(':')?;
            Some((
                k,
                v.split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()?
                    .checked_mul(1024)?,
            ))
        })
        .collect();
    let at = |k| values.get(k).copied();
    MemoryStats {
        available: at("MemAvailable"),
        free: at("MemFree"),
        buffers: at("Buffers"),
        cached: at("Cached")
            .zip(at("SReclaimable"))
            .map(|(a, b)| a.saturating_add(b).saturating_sub(at("Shmem").unwrap_or(0))),
        ..Default::default()
    }
}
fn number(path: impl AsRef<Path>) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}
fn frequency() -> Option<u64> {
    let values: Vec<_> = fs::read_dir("/sys/devices/system/cpu/cpufreq")
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            number(e.path().join("scaling_cur_freq"))
                .or_else(|| number(e.path().join("cpuinfo_cur_freq")))
        })
        .collect();
    if !values.is_empty() {
        return Some(values.iter().sum::<u64>() / values.len() as u64 / 1000);
    }
    let text = fs::read_to_string("/proc/cpuinfo").ok()?;
    let values: Vec<f64> = text
        .lines()
        .filter_map(|l| {
            l.strip_prefix("cpu MHz")?
                .split_once(':')?
                .1
                .trim()
                .parse()
                .ok()
        })
        .collect();
    (!values.is_empty()).then(|| (values.iter().sum::<f64>() / values.len() as f64).round() as u64)
}
fn temperature() -> Option<f64> {
    let mut temperatures = Vec::new();
    for dir in fs::read_dir("/sys/class/hwmon").ok()?.flatten() {
        let name = fs::read_to_string(dir.path().join("name")).unwrap_or_default();
        if !matches!(
            name.trim(),
            "k10temp" | "coretemp" | "zenpower" | "cpu_thermal"
        ) {
            continue;
        }
        if let Ok(entries) = fs::read_dir(dir.path()) {
            for e in entries.flatten() {
                if e.file_name().to_string_lossy().starts_with("temp")
                    && e.file_name().to_string_lossy().ends_with("_input")
                    && let Some(v) = number(e.path()).filter(|v| *v < 150000)
                {
                    temperatures.push(v);
                }
            }
        }
    }
    temperatures.into_iter().max().map(|v| v as f64 / 1000.0)
}
fn battery() -> Option<(u64, String)> {
    let mut percentages = Vec::new();
    let mut status = String::new();
    for e in fs::read_dir("/sys/class/power_supply").ok()?.flatten() {
        let p = e.path();
        if fs::read_to_string(p.join("type"))
            .ok()
            .as_deref()
            .map(str::trim)
            != Some("Battery")
        {
            continue;
        }
        let pair = number(p.join("energy_now"))
            .zip(number(p.join("energy_full")))
            .or_else(|| number(p.join("charge_now")).zip(number(p.join("charge_full"))))
            .or_else(|| number(p.join("capacity")).map(|v| (v, 100)));
        if let Some((n, f)) = pair
            && f > 0
        {
            percentages.push(n.saturating_mul(100).checked_div(f).unwrap_or(0).min(100));
        }
        let s = fs::read_to_string(p.join("status")).unwrap_or_default();
        if status.is_empty() || s.trim() == "Discharging" {
            status = s.trim().into();
        }
    }
    (!percentages.is_empty()).then(|| {
        (
            percentages.iter().sum::<u64>() / percentages.len() as u64,
            status,
        )
    })
}
fn disks(text: &str) -> Vec<(String, String, u64, u64)> {
    text.lines()
        .filter_map(|l| {
            let v: Vec<_> = l.split_whitespace().collect();
            if v.len() < 14 {
                return None;
            }
            let name = v[2];
            // Count only physical whole devices, never partitions or stacked dm/md
            // devices; otherwise one I/O can be counted at several layers.
            if !Path::new("/sys/block").join(name).join("device").exists() {
                return None;
            }
            let key = format!("{}:{}:{name}", v[0], v[1]);
            Some((
                key,
                name.to_owned(),
                v[5].parse::<u64>().ok()?.checked_mul(512)?,
                v[9].parse::<u64>().ok()?.checked_mul(512)?,
            ))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn proc_cpu_excludes_guest_and_separates_wait() {
        assert_eq!(
            cpu_ticks("cpu 10 2 3 40 5 6 7 8 99 99\ncpu0 1 2 3 4 5 6 7 8\nintr 200"),
            vec![[12, 16, 40, 5, 8], [3, 16, 4, 5, 8]]
        );
    }
    #[test]
    fn meminfo_converts_kib_and_deducts_shared_cache() {
        let m = memory(
            "MemAvailable: 100 kB\nMemFree: 4 kB\nCached: 20 kB\nSReclaimable: 10 kB\nShmem: 5 kB\nBuffers: 3 kB",
        );
        assert_eq!(m.cached, Some(25 * 1024));
        assert_eq!(m.available, Some(100 * 1024));
    }
}
