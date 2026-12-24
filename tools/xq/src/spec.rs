//! What a job may use and what it needs (plan.md QC, QB-11): options of `xq add`, a group's
//! defaults in xq.toml, and the text forms they are written in.

use serde::{Deserialize, Serialize};

use crate::when::{Condition, Window};

/// Everything about a job beyond what the first ledger had columns for, kept as JSON in one
/// column: an option added later needs no migration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spec {
    #[serde(skip_serializing_if = "Limits::is_empty")]
    pub limits: Limits,
    #[serde(skip_serializing_if = "Needs::is_empty")]
    pub needs: Needs,
    /// What asks it to end (SIGTERM), and how long it has after that (10 s).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_signal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_timeout_ms: Option<i64>,
    /// Files of `NAME=VALUE` lines, read at each start.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub env_files: Vec<String>,
    /// Variables taken from the daemon's environment at each start, never kept.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub env_pass: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service: Option<Service>,
    /// The project file it came from (`xq up`), and the names there that it starts after.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
    /// The exit code each of these jobs in `after` must end with (`--after 3:exit=2`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub after_exit: Vec<(i64, i32)>,
    /// What must hold before it starts (QB-6): `power`, `load<4`, …
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub when: Vec<String>,
    /// The hours it starts in (QB-5), and whether it is paused outside them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub window_stop: bool,
    /// The timer that queued it (QB-4).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timer: Option<i64>,
    /// The batch it belongs to, and what it is called there: a workflow's job, or a file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// The file it reads as its stdin (QA-7).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stdin: Option<String>,
    /// Its input was saved with it. When it is added, the name the client saved it under.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    /// Where its output says how far it is, in percent (QE-2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress_regex: Option<String>,
    /// The files that go with it to another machine (QG-2).
    #[serde(skip_serializing_if = "Files::is_empty")]
    pub files: Files,
}

/// What a job on another machine reads and writes, in its folder. With any of it, the job has a
/// folder of its own there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Files {
    /// Files and folders it reads; none: those its command names.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub send: Vec<String>,
    /// Files and folders it writes, which come back.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bring: Vec<String>,
    /// All that is new or changed there comes back.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub changes: bool,
}

impl Files {
    pub fn is_empty(&self) -> bool {
        *self == Files::default()
    }

    /// `text`, relative to the job's folder: files outside it have no place on the other machine.
    pub fn relative(folder: &std::path::Path, text: &str) -> Result<String, String> {
        use std::path::{Component, Path, PathBuf};
        let path = Path::new(text);
        let mut out = PathBuf::new();
        let outside = || format!("{text}: not in the job's folder, {}", folder.display());
        for part in path.strip_prefix(folder).unwrap_or(path).components() {
            match part {
                Component::Normal(name) => out.push(name),
                Component::CurDir => {}
                Component::ParentDir if out.pop() => {}
                _ => return Err(outside()),
            }
        }
        if out.as_os_str().is_empty() {
            return Ok(".".into());
        }
        out.into_os_string().into_string().map_err(|_| outside())
    }

    fn check(&self) -> Result<(), String> {
        for (option, paths) in [("in", &self.send), ("out", &self.bring)] {
            for path in paths {
                if Files::relative(std::path::Path::new(""), path).as_ref() != Ok(path) {
                    return Err(format!("{option} {path}: give a path in the job's folder"));
                }
            }
        }
        Ok(())
    }
}

impl Spec {
    /// The signals and names in it, checked; the message names the option (without its `--`).
    pub fn check(&self) -> Result<(), String> {
        self.limits.check()?;
        let reload = self.service.as_ref().and_then(|s| s.reload_signal.as_ref());
        for (option, name) in [
            ("stop-signal", self.stop_signal.as_ref()),
            ("reload-signal", reload),
        ] {
            if let Some(name) = name
                && signal(name).is_none()
            {
                return Err(format!("{option} {name}: not a signal's name"));
            }
        }
        for name in &self.env_pass {
            if name.is_empty() || name.contains('=') {
                return Err(format!("env-pass {name}: give a variable's name"));
            }
        }
        for condition in &self.when {
            Condition::parse(condition)?;
        }
        if let Some(window) = &self.window {
            Window::parse(window)?;
        }
        if let Some(pattern) = &self.progress_regex {
            crate::progress::pattern(pattern)?;
        }
        self.files.check()?;
        match &self.service {
            Some(service) => service.check(),
            None => Ok(()),
        }
    }
}

/// When a service that ended runs again (QD-2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Restart {
    #[default]
    Always,
    OnFailure,
    Never,
    /// Only after a watched file changes: `xq --watch . CMD`.
    OnChange,
}

impl Restart {
    pub fn parse(text: &str) -> Option<Restart> {
        match text {
            "always" => Some(Restart::Always),
            "on-failure" => Some(Restart::OnFailure),
            "never" => Some(Restart::Never),
            _ => None,
        }
    }
}

/// What makes a job a service (QD): it has no end of its own. One job is one instance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Service {
    /// The service's name, which all its instances share. Empty for an unnamed `--watch` job.
    pub app: String,
    pub instance: u32,
    pub instances: u32,
    pub restart: Restart,
    /// Before the first restart; doubled after each failure, up to a minute.
    pub restart_delay_ms: i64,
    /// More ends than this within `within_ms` are a crash loop.
    pub max_restarts: u32,
    pub within_ms: i64,
    /// A start that lasts this long is a good one: the delay starts over.
    pub min_uptime_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reload_signal: Option<String>,
    /// `PORT` is this plus the instance's number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_base: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watch: Option<Watch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health: Option<Health>,
    /// Its output goes to journald, not to xq's log.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub journal: bool,
}

impl Default for Service {
    fn default() -> Service {
        Service {
            app: String::new(),
            instance: 0,
            instances: 1,
            restart: Restart::Always,
            restart_delay_ms: 100,
            max_restarts: 10,
            within_ms: 60_000,
            min_uptime_ms: 5_000,
            reload_signal: None,
            port_base: None,
            watch: None,
            health: None,
            journal: false,
        }
    }
}

impl Service {
    /// The job's name: the service's, or `web-0` and so on when it has several instances.
    pub fn job_name(&self) -> String {
        if self.instances > 1 {
            format!("{}-{}", self.app, self.instance)
        } else {
            self.app.clone()
        }
    }

    /// In a line, for `xq show`.
    pub fn describe(&self) -> String {
        let ms = |ms: i64| {
            if ms % 1000 == 0 {
                x_time::format_short(std::time::Duration::from_millis(ms.max(0) as u64))
            } else {
                format!("{ms}ms")
            }
        };
        let mut out = vec![match self.restart {
            Restart::Always => format!(
                "restarted when it ends, after {}",
                ms(self.restart_delay_ms)
            ),
            Restart::OnFailure => format!(
                "restarted when it fails, after {}",
                ms(self.restart_delay_ms)
            ),
            Restart::Never => "not restarted".into(),
            Restart::OnChange => "run again after each change".into(),
        }];
        if self.instances > 1 {
            out.push(format!("instance {} of {}", self.instance, self.instances));
        }
        if let Some(base) = self.port_base {
            out.push(format!("port {}", base as u32 + self.instance));
        }
        if let Some(watch) = &self.watch {
            out.push(format!("watching {}", watch.paths.join(", ")));
        }
        if let Some(health) = &self.health {
            let what = health
                .cmd
                .as_ref()
                .or(health.http.as_ref())
                .or(health.tcp.as_ref());
            out.push(format!(
                "checked every {}: {}",
                ms(health.interval_ms),
                what.map_or("", String::as_str)
            ));
        }
        out.join("; ")
    }

    fn check(&self) -> Result<(), String> {
        if self.instances == 0 || self.instances > 1000 {
            return Err(format!("instances {}: give 1 to 1000", self.instances));
        }
        if let Some(base) = self.port_base
            && base as u32 + self.instances > 65_536
        {
            return Err(format!(
                "port-base {base}: too high for that many instances"
            ));
        }
        if self.restart_delay_ms < 0 || self.within_ms <= 0 || self.min_uptime_ms < 0 {
            return Err("restart-delay, within and min-uptime: give durations above zero".into());
        }
        match &self.health {
            Some(health) => health.check(),
            None => Ok(()),
        }
    }
}

/// Files whose changes restart it (QD-4).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Watch {
    pub paths: Vec<String>,
    /// Names and globs, beside what `.gitignore` has.
    pub ignore: Vec<String>,
}

/// How to tell that a service works (QD-7): one of the three checks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Health {
    /// A shell line that exits 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cmd: Option<String>,
    /// An http:// address that answers with 200 to 399.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http: Option<String>,
    /// A port here, or HOST:PORT, that takes a connection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tcp: Option<String>,
    pub interval_ms: i64,
    pub timeout_ms: i64,
    /// Failures in a row that make it unhealthy.
    pub failures: u32,
    /// It may fail this long after a start, until it first passes.
    pub start_ms: i64,
}

impl Default for Health {
    fn default() -> Health {
        Health {
            cmd: None,
            http: None,
            tcp: None,
            interval_ms: 10_000,
            timeout_ms: 5_000,
            failures: 3,
            start_ms: 30_000,
        }
    }
}

impl Health {
    fn check(&self) -> Result<(), String> {
        let given = [&self.cmd, &self.http, &self.tcp];
        if given.iter().filter(|c| c.is_some()).count() != 1 {
            return Err("health: give one of a command, an http address or a tcp port".into());
        }
        if let Some(url) = &self.http
            && !url.starts_with("http://")
        {
            return Err(format!(
                "health-http {url}: give an http:// address (for https, --health-cmd 'curl -f …')"
            ));
        }
        if self.interval_ms <= 0 || self.timeout_ms <= 0 || self.failures == 0 {
            return Err("health: the interval, timeout and failures are above zero".into());
        }
        Ok(())
    }
}

/// A signal by name (`HUP`, `SIGHUP`) or number.
pub fn signal(name: &str) -> Option<i32> {
    let upper = name.to_ascii_uppercase();
    Some(match upper.strip_prefix("SIG").unwrap_or(&upper) {
        "HUP" => libc::SIGHUP,
        "INT" => libc::SIGINT,
        "QUIT" => libc::SIGQUIT,
        "KILL" => libc::SIGKILL,
        "USR1" => libc::SIGUSR1,
        "USR2" => libc::SIGUSR2,
        "ALRM" => libc::SIGALRM,
        "TERM" => libc::SIGTERM,
        "CONT" => libc::SIGCONT,
        "STOP" => libc::SIGSTOP,
        "TSTP" => libc::SIGTSTP,
        "WINCH" => libc::SIGWINCH,
        number => return number.parse().ok().filter(|n| (1..=31).contains(n)),
    })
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

    #[test]
    fn services_are_checked_and_their_defaults_stay_out_of_the_way() {
        assert_eq!(signal("SIGHUP"), Some(libc::SIGHUP));
        assert_eq!(signal("usr1"), Some(libc::SIGUSR1));
        assert_eq!(signal("10"), Some(10));
        assert_eq!(signal("0"), None);
        let spec = |service: Service| Spec {
            service: Some(service),
            ..Spec::default()
        };
        assert!(spec(Service::default()).check().is_ok());
        let health = |health: Health| {
            spec(Service {
                health: Some(health),
                ..Service::default()
            })
        };
        assert!(health(Health::default()).check().is_err());
        assert!(
            health(Health {
                http: Some("https://x".into()),
                ..Health::default()
            })
            .check()
            .is_err()
        );
        let bad_signal = Spec {
            stop_signal: Some("NOPE".into()),
            ..Spec::default()
        };
        assert!(bad_signal.check().unwrap_err().starts_with("stop-signal"));
        assert_eq!(serde_json::to_string(&Spec::default()).unwrap(), "{}");
    }
}
