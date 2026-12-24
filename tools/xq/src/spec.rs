//! What a job may use and what it needs (plan.md QC, QB-11): options of `xq add`, a group's
//! defaults in xq.toml, and the text forms they are written in.

use serde::{Deserialize, Serialize};

/// Everything about a job beyond what the first ledger had columns for, kept as JSON in one
/// column: an option added later needs no migration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spec {
    #[serde(skip_serializing_if = "Limits::is_empty")]
    pub limits: Limits,
    #[serde(skip_serializing_if = "Needs::is_empty")]
    pub needs: Needs,
}

/// How a job runs: where, and how much of the machine it may take. In xq.toml's groups too.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// Logical CPUs it is kept to, as `0-7,16`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpus: Option<String>,
    /// Whole physical cores of its own, which xq picks.
    #[serde(skip_serializing_if = "Option::is_none", alias = "cores_per_job")]
    pub cores: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nice: Option<i32>,
    /// `idle` or `best-effort[:0-7]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ionice: Option<String>,
    /// `batch` or `idle`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sched: Option<String>,
    /// Most memory, as `8G`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mem: Option<String>,
    /// Most CPU time, as `400%` (of one CPU).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu: Option<String>,
    /// 1 to 10000; others have 100.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub io_weight: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pids_max: Option<u32>,
}

impl Limits {
    pub fn is_empty(&self) -> bool {
        *self == Limits::default()
    }

    /// These, with what they leave open taken from `defaults`.
    pub fn or(&self, defaults: &Limits) -> Limits {
        // `--cpus` and `--cores` are two ways to say one thing.
        let placed = self.cpus.is_some() || self.cores.is_some();
        let place = if placed { self } else { defaults };
        Limits {
            cpus: place.cpus.clone(),
            cores: place.cores,
            nice: self.nice.or(defaults.nice),
            ionice: self.ionice.clone().or_else(|| defaults.ionice.clone()),
            sched: self.sched.clone().or_else(|| defaults.sched.clone()),
            mem: self.mem.clone().or_else(|| defaults.mem.clone()),
            cpu: self.cpu.clone().or_else(|| defaults.cpu.clone()),
            io_weight: self.io_weight.or(defaults.io_weight),
            pids_max: self.pids_max.or(defaults.pids_max),
        }
    }

    pub fn mem_bytes(&self) -> Option<u64> {
        self.mem.as_deref().and_then(size)
    }

    pub fn cpu_percent(&self) -> Option<u32> {
        self.cpu.as_deref().and_then(percent)
    }

    /// The I/O scheduler's class and level (`ionice(1)`'s numbers).
    pub fn io_class(&self) -> Option<(u32, u32)> {
        match self.ionice.as_deref()? {
            "idle" => Some((3, 0)),
            "best-effort" => Some((2, 4)),
            other => {
                let level = other.strip_prefix("best-effort:")?.parse().ok()?;
                (level <= 7).then_some((2, level))
            }
        }
    }

    /// What is wrong with them, naming the option (without its `--`).
    pub fn check(&self) -> Result<(), String> {
        if let Some(cpus) = &self.cpus {
            x_hosts::cpus::parse_list(cpus)
                .filter(|c| !c.is_empty())
                .ok_or_else(|| format!("cpus {cpus}: give CPU numbers, as 0-7,16"))?;
            if self.cores.is_some() {
                return Err("give cpus or cores, not both".into());
            }
        }
        if self.cores == Some(0) {
            return Err("cores 0: give at least 1".into());
        }
        if let Some(n) = self.nice.filter(|n| !(-20..=19).contains(n)) {
            return Err(format!("nice {n}: give -20 to 19"));
        }
        if let Some(text) = &self.ionice
            && self.io_class().is_none()
        {
            return Err(format!(
                "ionice {text}: give idle, best-effort or best-effort:0 to :7"
            ));
        }
        if let Some(text) = &self.sched
            && !matches!(text.as_str(), "batch" | "idle")
        {
            return Err(format!("sched {text}: give batch or idle"));
        }
        if let Some(text) = &self.mem
            && self.mem_bytes().is_none_or(|n| n == 0)
        {
            return Err(format!("mem {text}: give a size, as 8G"));
        }
        if let Some(text) = &self.cpu
            && self.cpu_percent().is_none_or(|n| n == 0)
        {
            return Err(format!("cpu {text}: give percent of one CPU, as 400%"));
        }
        if let Some(n) = self.io_weight.filter(|n| !(1..=10_000).contains(n)) {
            return Err(format!("io-weight {n}: give 1 to 10000"));
        }
        if self.pids_max == Some(0) {
            return Err("pids-max 0: give at least 1".into());
        }
        Ok(())
    }

    /// `cores 4, nice 10, mem 8G`, for `xq show`.
    pub fn describe(&self) -> String {
        let mut out = Vec::new();
        let mut add = |name: &str, value: Option<String>| {
            out.extend(value.map(|v| format!("{name} {v}")));
        };
        add("cpus", self.cpus.clone());
        add("cores", self.cores.map(|n| n.to_string()));
        add("nice", self.nice.map(|n| n.to_string()));
        add("ionice", self.ionice.clone());
        add("sched", self.sched.clone());
        add("mem", self.mem.clone());
        add("cpu", self.cpu.clone());
        add("io-weight", self.io_weight.map(|n| n.to_string()));
        add("pids-max", self.pids_max.map(|n| n.to_string()));
        out.join(", ")
    }
}

/// What must be free on the machine before the job starts, and is its own while it runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Needs {
    pub cores: u32,
    pub mem: u64,
    pub gpus: u32,
}

impl Needs {
    pub fn is_empty(&self) -> bool {
        *self == Needs::default()
    }

    /// `cores=4,mem=8G,gpu=1`.
    pub fn parse(text: &str) -> Result<Needs, String> {
        let mut needs = Needs::default();
        for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let bad = || format!("{part}: give cores=N, mem=SIZE or gpu=N");
            let (name, value) = part.split_once('=').ok_or_else(bad)?;
            match name.trim() {
                "cores" => needs.cores = value.trim().parse().map_err(|_| bad())?,
                "mem" => needs.mem = size(value).ok_or_else(bad)?,
                "gpu" | "gpus" => needs.gpus = value.trim().parse().map_err(|_| bad())?,
                _ => return Err(bad()),
            }
        }
        Ok(needs)
    }

    pub fn add(&mut self, other: &Needs) {
        self.cores = self.cores.saturating_add(other.cores);
        self.mem = self.mem.saturating_add(other.mem);
        self.gpus = self.gpus.saturating_add(other.gpus);
    }

    /// What of these is more than `room` has, in words; `None` when they fit.
    pub fn over(&self, room: &Needs) -> Option<String> {
        let mut out = Vec::new();
        if self.cores > room.cores {
            out.push(format!("{} cores ({} free)", self.cores, room.cores));
        }
        if self.mem > room.mem {
            out.push(format!(
                "{} of memory ({} free)",
                x_term::fmt::size(self.mem),
                x_term::fmt::size(room.mem)
            ));
        }
        if self.gpus > room.gpus {
            out.push(format!("{} GPUs ({} free)", self.gpus, room.gpus));
        }
        (!out.is_empty()).then(|| out.join(", "))
    }

    pub fn minus(&self, used: &Needs) -> Needs {
        Needs {
            cores: self.cores.saturating_sub(used.cores),
            mem: self.mem.saturating_sub(used.mem),
            gpus: self.gpus.saturating_sub(used.gpus),
        }
    }

    pub fn describe(&self) -> String {
        let mut out = Vec::new();
        if self.cores > 0 {
            out.push(format!("cores {}", self.cores));
        }
        if self.mem > 0 {
            out.push(format!("mem {}", x_term::fmt::size(self.mem)));
        }
        if self.gpus > 0 {
            out.push(format!("gpus {}", self.gpus));
        }
        out.join(", ")
    }
}

/// What a running job was given: its share of the machine, until it ends.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Grant {
    #[serde(skip_serializing_if = "Needs::is_empty")]
    pub needs: Needs,
    /// The logical CPUs it is pinned to.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cpus: Vec<usize>,
    /// The GPUs it sees, by number.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub gpus: Vec<u32>,
}

/// What a job cost (QC-5). Missing numbers are ones the system does not give.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    pub cpu_ms: u64,
    pub mem_peak: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written: Option<u64>,
}

/// `8G`, `512M`, `1.5GiB`, `4096`: bytes, in powers of 1024.
pub fn size(text: &str) -> Option<u64> {
    let text = text.trim();
    let at = text
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(text.len());
    let (digits, unit) = text.split_at(at);
    let n: f64 = digits.parse().ok()?;
    let unit = unit.trim().to_ascii_uppercase();
    let shift = match unit.trim_end_matches("IB").trim_end_matches('B') {
        "" => 0,
        "K" => 10,
        "M" => 20,
        "G" => 30,
        "T" => 40,
        _ => return None,
    };
    let bytes = n * (1u64 << shift) as f64;
    (bytes.is_finite() && bytes < u64::MAX as f64).then_some(bytes as u64)
}

fn percent(text: &str) -> Option<u32> {
    text.trim().strip_suffix('%')?.trim().parse().ok()
}

/// What a host has for jobs, from its `[host.xq]` table in hosts.toml: `cores`, `mem`, `gpus`.
/// What the table does not name is not counted there.
pub fn room(table: Option<&toml::Table>) -> Needs {
    let count = |name: &str| {
        table
            .and_then(|t| t.get(name))
            .and_then(toml::Value::as_integer)
            .map_or(u32::MAX, |n| n.clamp(0, u32::MAX as i64) as u32)
    };
    Needs {
        cores: count("cores"),
        mem: table
            .and_then(|t| t.get("mem"))
            .and_then(toml::Value::as_str)
            .and_then(size)
            .unwrap_or(u64::MAX),
        gpus: count("gpus"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_needs_are_read() {
        assert_eq!(size("8G"), Some(8 << 30));
        assert_eq!(size("1.5 GiB"), Some(3 << 29));
        assert_eq!(size("4096"), Some(4096));
        assert_eq!(size("lots"), None);
        assert_eq!(size("5X"), None);
        let needs = Needs::parse("cores=4, mem=8G,gpu=1").unwrap();
        assert_eq!((needs.cores, needs.mem, needs.gpus), (4, 8 << 30, 1));
        assert!(Needs::parse("cores").is_err() && Needs::parse("disk=1").is_err());
        let room = Needs { cores: 2, ..needs };
        assert_eq!(needs.over(&room).unwrap(), "4 cores (2 free)");
        assert_eq!(needs.over(&needs), None);
    }

    #[test]
    fn a_job_overrides_its_groups_limits() {
        let group = Limits {
            cores: Some(4),
            nice: Some(10),
            ..Limits::default()
        };
        let job = Limits {
            cpus: Some("0-3".into()),
            nice: Some(5),
            ..Limits::default()
        };
        let both = job.or(&group);
        assert_eq!((both.cores, both.nice), (None, Some(5)));
        assert_eq!(Limits::default().or(&group), group);
        for bad in [
            Limits {
                ionice: Some("best-effort:9".into()),
                ..Limits::default()
            },
            Limits {
                cpu: Some("400".into()),
                ..Limits::default()
            },
            Limits {
                cpus: Some("7-".into()),
                ..Limits::default()
            },
            Limits {
                sched: Some("fifo".into()),
                ..Limits::default()
            },
            Limits {
                nice: Some(20),
                ..Limits::default()
            },
        ] {
            assert!(bad.check().is_err(), "{bad:?}");
        }
        assert!(both.check().is_ok());
    }
}
