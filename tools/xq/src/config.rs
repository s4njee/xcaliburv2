//! `~/.config/xcalibur/xq.toml`: groups and their defaults, what the machine has for jobs, hooks
//! for every job, notification rules, and variables kept out of the ledger. The daemon looks at it
//! each time it needs it, so an edit applies to the next job that ends or starts, with no restart.
//!
//! ```toml
//! [groups.encode]
//! slots = 2
//! nice = 10
//! timeout = "6h"
//!
//! [machine]
//! reserve = 2
//!
//! [log]
//! max = "64M"
//!
//! [hooks]
//! on_failure = "echo \"$XQ_ID failed\" >> ~/xq-failures.log"
//!
//! [notify]
//! to = ["desktop", "ntfy:https://ntfy.sh/my-topic"]
//! when = ["failed", "longer:10m", "succeeded@encode"]
//!
//! [env]
//! exclude = ["*TOKEN*", "AWS_*"]
//! ```

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;

use crate::ledger::{Hooks, Job};
use crate::spec::{self, Limits};
use crate::when::{self, Window};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub hooks: Hooks,
    pub notify: Notify,
    pub env: EnvRules,
    pub groups: BTreeMap<String, GroupConfig>,
    pub machine: MachineConfig,
    pub log: LogConfig,
    pub queue: QueueConfig,
    pub history: HistoryConfig,
    pub pressure: PressureConfig,
}

/// Percent of the last ten seconds in which something waited for the CPU or for memory
/// (Linux PSI; macOS tells only of memory: 50 is its warning, 100 critical).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PressureConfig {
    /// Over this no job starts.
    pub cpu: Option<f64>,
    pub memory: Option<f64>,
    /// Over `memory`, also pause running jobs, the lowest priority first.
    pub pause: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HistoryConfig {
    /// Finished jobs leave the queue for the history after this long: `30d`. Never, unless given.
    pub keep: Option<String>,
}

impl HistoryConfig {
    pub fn keep_ms(&self) -> Option<i64> {
        duration_ms(self.keep.as_deref()?)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QueueConfig {
    /// Jobs at once in all groups together; 0 for no limit.
    pub max_total: Option<u32>,
}

/// A group's slots, and what its jobs get unless they say otherwise.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct GroupConfig {
    pub slots: Option<u32>,
    /// For jobs added without one.
    pub priority: Option<i64>,
    /// For jobs without a `--timeout`.
    pub timeout: Option<String>,
    /// Its share when groups compete for `[queue] max_total`: 1 unless given.
    pub weight: Option<f64>,
    /// The hours its jobs start in: `01:00-07:00`.
    pub window: Option<String>,
    /// Pause its running jobs outside the window.
    pub window_stop: bool,
    /// What must hold before its jobs start: `power,load<4`.
    pub when: Option<String>,
    #[serde(flatten)]
    pub limits: Limits,
    /// What nothing above took: spelling mistakes.
    #[serde(flatten)]
    pub rest: BTreeMap<String, toml::Value>,
}

impl GroupConfig {
    pub fn timeout_ms(&self) -> Option<i64> {
        duration_ms(self.timeout.as_deref()?)
    }

    pub fn conditions(&self) -> Vec<String> {
        let text = self.when.as_deref().unwrap_or_default();
        when::conditions(text, std::path::Path::new("/")).unwrap_or_default()
    }
}

/// What this machine has for jobs that ask (`--cores`, `--needs`): found by itself, but for GPUs.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MachineConfig {
    pub cores: Option<u32>,
    pub mem: Option<String>,
    pub gpus: Option<u32>,
    /// Cores that `--cores` and `--needs` leave alone, for the desktop.
    pub reserve: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LogConfig {
    /// The output kept for each job (`XCAL_XQ_LOG_MAX` goes before it).
    pub max: Option<String>,
    /// Older parts kept compressed, each half of `max`.
    pub keep: u32,
    /// Start a new part after this long, however small the one before: `1d`.
    pub rotate: Option<String>,
}

impl LogConfig {
    pub fn rotate_ms(&self) -> Option<i64> {
        duration_ms(self.rotate.as_deref()?)
    }
}

impl Config {
    /// The limits a job runs with: its own, then its group's.
    pub fn limits(&self, job: &Job) -> Limits {
        match self.groups.get(&job.group) {
            Some(group) => job.spec.limits.or(&group.limits),
            None => job.spec.limits.clone(),
        }
    }

    pub fn timeout_ms(&self, job: &Job) -> Option<i64> {
        job.timeout_ms
            .or_else(|| self.groups.get(&job.group)?.timeout_ms())
            .filter(|t| *t > 0)
    }

    /// What a value says that its type allows but xq does not.
    pub fn check(&self) -> Result<(), String> {
        for (name, limit) in [("cpu", self.pressure.cpu), ("memory", self.pressure.memory)] {
            if let Some(limit) = limit.filter(|l| !(*l > 0.0 && *l < 100.0)) {
                return Err(format!(
                    "[pressure] {name} = {limit}: give 1 to 99 (percent)"
                ));
            }
        }
        if self.pressure.pause && self.pressure.memory.is_none() {
            return Err("[pressure] pause: give memory, over which jobs are paused".into());
        }
        if let Some(text) = &self.history.keep
            && self.history.keep_ms().is_none_or(|ms| ms <= 0)
        {
            return Err(format!("[history] keep {text}: give a duration, as 30d"));
        }
        for (name, group) in &self.groups {
            let at = |e: String| format!("[groups.{name}] {e}");
            if name.is_empty() || name.contains(char::is_whitespace) {
                return Err(format!("[groups.{name:?}]: not a group's name"));
            }
            if let Some(key) = group.rest.keys().next() {
                return Err(at(format!("{key}: not a setting of a group")));
            }
            group.limits.check().map_err(at)?;
            if group.slots == Some(0) {
                return Err(at("slots 0: give at least 1".into()));
            }
            if group.weight.is_some_and(|w| !w.is_finite() || w <= 0.0) {
                return Err(at("weight: give a number above 0".into()));
            }
            if let Some(window) = &group.window {
                Window::parse(window).map_err(at)?;
            }
            if let Some(text) = &group.when {
                // Relative to nothing: a group has no folder.
                when::conditions(text, std::path::Path::new("")).map_err(at)?;
            }
            if let Some(text) = &group.timeout
                && group.timeout_ms().is_none_or(|t| t <= 0)
            {
                return Err(at(format!("timeout {text}: give a duration, as 2h")));
            }
        }
        for (name, text) in [
            ("[machine] mem", &self.machine.mem),
            ("[log] max", &self.log.max),
        ] {
            if let Some(text) = text
                && spec::size(text).is_none_or(|n| n == 0)
            {
                return Err(format!("{name} {text}: give a size, as 64M"));
            }
        }
        if let Some(text) = &self.log.rotate
            && self.log.rotate_ms().is_none_or(|t| t <= 0)
        {
            return Err(format!("[log] rotate {text}: give a duration, as 1d"));
        }
        Ok(())
    }
}

pub fn duration_ms(text: &str) -> Option<i64> {
    x_time::parse_duration(text)
        .ok()
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Notify {
    /// Where notifications go: `desktop`, `ntfy:URL`, `webhook:URL`, `mail:ADDRESS`,
    /// `command:SHELL LINE`.
    pub to: Vec<String>,
    /// Which endings notify on their own (`--notify` asks for one job): `failed`, `succeeded`,
    /// `killed`, `finished`, `errored` (a service), `longer:DURATION`; each may end in `@GROUP`.
    /// xdis2 also reads `host-offline[@HOST]`, `queue-finished[@GROUP]` and `attention[@HOST]`.
    pub when: Vec<String>,
}

impl Default for Notify {
    fn default() -> Notify {
        Notify {
            to: vec!["desktop".into()],
            when: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnvRules {
    /// Variables kept out of the ledger (`*` matches any text; case is ignored). A job gets them
    /// from the daemon's own environment when it starts, if the daemon has them.
    pub exclude: Vec<String>,
}

/// Names that look like secrets: `xq show --env` masks their values.
pub const SENSITIVE: &[&str] = &[
    "*TOKEN*",
    "*SECRET*",
    "*PASSWORD*",
    "*PASSWD*",
    "*_KEY",
    "*APIKEY*",
    "*API_KEY*",
    "*CREDENTIAL*",
];

pub fn path() -> Option<PathBuf> {
    if let Some(p) = x_config::var("xq", "config", &[]).filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    Some(x_config::Dirs::new()?.config_file("xq"))
}

/// The settings, or the defaults when there is no file.
pub fn load() -> Result<Config, String> {
    let Some(path) = path() else {
        return Ok(Config::default());
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn parse(text: &str) -> Result<Config, String> {
    let config: Config = toml::from_str(text).map_err(|e| e.to_string())?;
    config.check()?;
    Ok(config)
}

/// Tells one version of the file from the next: when it changed, and its size.
pub fn stamp() -> Option<(std::time::SystemTime, u64)> {
    let meta = std::fs::metadata(path()?).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// [`load`], with a broken file reported on the daemon's stderr and left out.
pub fn load_or_default() -> Config {
    load().unwrap_or_else(|e| {
        eprintln!("xq: {e}; using the defaults");
        Config::default()
    })
}

/// Whether `name` matches `pattern`, where `*` stands for any text; case is ignored.
pub fn glob(pattern: &str, name: &str) -> bool {
    let (p, n) = (pattern.to_ascii_uppercase(), name.to_ascii_uppercase());
    let parts: Vec<&str> = p.split('*').collect();
    if parts.len() == 1 {
        return p == n;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if n.len() < first.len() + last.len() || !n.starts_with(first) || !n.ends_with(last) {
        return false;
    }
    let mut rest = &n[first.len()..n.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

pub fn matches_any(patterns: &[String], name: &str) -> bool {
    patterns.iter().any(|p| glob(p, name))
}

pub fn sensitive(name: &str, config: &Config) -> bool {
    SENSITIVE.iter().any(|p| glob(p, name)) || matches_any(&config.env.exclude, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_match_names() {
        assert!(glob("*TOKEN*", "GITHUB_TOKEN"));
        assert!(glob("*token*", "MY_TOKEN_FILE"));
        assert!(glob("AWS_*", "AWS_SECRET_ACCESS_KEY"));
        assert!(!glob("AWS_*", "XAWS_X"));
        assert!(glob("*_KEY", "OPENAI_API_KEY"));
        assert!(!glob("*_KEY", "KEYBOARD"));
        assert!(glob("HOME", "home"));
        assert!(glob("A*B*C", "AxxBxxC"));
        assert!(!glob("A*B*C", "AxxCxxB"));
    }

    #[test]
    fn the_file_is_read_with_defaults_for_what_it_leaves_out() {
        let config: Config = toml::from_str(
            "[hooks]\non_failure = \"echo x\"\n[notify]\nwhen = [\"failed\"]\n[env]\nexclude = [\"*TOKEN*\"]\n",
        )
        .unwrap();
        assert_eq!(config.hooks.on_failure.as_deref(), Some("echo x"));
        assert_eq!(config.notify.to, ["desktop"]);
        assert_eq!(config.notify.when, ["failed"]);
        assert!(sensitive("GITHUB_TOKEN", &config) && !sensitive("PATH", &config));
        assert!(toml::from_str::<Config>("[hookz]\n").is_err());
    }

    #[test]
    fn a_groups_defaults_are_read_and_checked() {
        let config = parse(
            "[groups.encode]\nslots = 2\ncores_per_job = 4\nnice = 10\ntimeout = \"2h\"\n\
             [machine]\nreserve = 2\ngpus = 1\n[log]\nmax = \"64M\"\n",
        )
        .unwrap();
        let mut job = Job {
            group: "encode".into(),
            ..Job::default()
        };
        assert_eq!(config.limits(&job).cores, Some(4));
        assert_eq!(config.timeout_ms(&job), Some(7_200_000));
        job.spec.limits.nice = Some(0);
        job.timeout_ms = Some(5);
        assert_eq!(config.limits(&job).nice, Some(0));
        assert_eq!(config.timeout_ms(&job), Some(5));
        job.group = "other".into();
        assert_eq!(config.limits(&job).cores, None);
        for bad in [
            "[groups.a]\nslots = 0\n",
            "[groups.a]\nmem = \"much\"\n",
            "[groups.a]\ntimeout = \"soon\"\n",
            "[groups.a]\nslotz = 1\n",
            "[log]\nmax = \"x\"\n",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
