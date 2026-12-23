//! Project files (plan.md QD-3): a folder's `xq.toml` declares its services and jobs, and `xq up`
//! makes them so.
//!
//! ```toml
//! [services.web]
//! command = "npm run serve"          # a line for /bin/sh, or ["npm", "run", "serve"]
//! env_file = ".env"
//! instances = 2
//! port_base = 8000
//! after = ["db"]
//! health = { http = "http://localhost:8000/" }
//!
//! [services.db]
//! command = ["postgres", "-D", "data"]
//! stop_signal = "INT"
//!
//! [jobs.migrate]
//! command = "./migrate.sh"
//! after = ["db"]
//!
//! [profile.production.services.web]  # xq up --profile production
//! instances = "cores"
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::config::duration_ms;
use crate::ledger::{self, Hooks, NewJob, Retry, Variables};
use crate::spec::{Files, Health, Limits, Needs, Restart, Service, Spec, Watch};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Project {
    pub services: BTreeMap<String, Entry>,
    pub jobs: BTreeMap<String, Entry>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Words {
    Line(String),
    Words(Vec<String>),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Count {
    N(u32),
    /// `cores`: one for each core.
    Word(String),
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HealthEntry {
    pub cmd: Option<String>,
    pub http: Option<String>,
    pub tcp: Option<toml::Value>,
    pub interval: Option<String>,
    pub timeout: Option<String>,
    pub failures: Option<u32>,
    pub start: Option<String>,
}

/// One service or job. Durations are as on the command line: `10s`, `2h`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Entry {
    pub command: Option<Words>,
    /// Relative to the file's folder.
    pub folder: Option<String>,
    pub env: BTreeMap<String, String>,
    pub env_file: Option<Words>,
    pub env_pass: Vec<String>,
    pub label: Option<String>,
    pub group: Option<String>,
    pub after: Vec<String>,
    pub after_any: bool,
    pub when: Option<String>,
    pub window: Option<String>,
    pub window_stop: bool,
    pub priority: i64,
    pub timeout: Option<String>,
    pub on: Option<String>,
    /// Files for the other machine and from it, as `--in`, `--out` and `--changes`.
    #[serde(rename = "in")]
    pub send: Vec<String>,
    #[serde(rename = "out")]
    pub bring: Vec<String>,
    pub changes: bool,
    pub notify: bool,
    pub on_success: Option<String>,
    pub on_failure: Option<String>,
    pub on_finish: Option<String>,
    pub stop_signal: Option<String>,
    pub stop_timeout: Option<String>,
    pub needs: Option<String>,
    pub gpus: Option<u32>,
    // Jobs only.
    pub retry: Option<u32>,
    pub retry_delay: Option<String>,
    pub backoff: bool,
    pub retry_on: Option<String>,
    pub retry_interrupted: bool,
    // Services only.
    pub instances: Option<Count>,
    pub port_base: Option<u16>,
    pub restart: Option<Restart>,
    pub restart_delay: Option<String>,
    pub max_restarts: Option<u32>,
    pub within: Option<String>,
    pub min_uptime: Option<String>,
    pub reload_signal: Option<String>,
    pub watch: Vec<String>,
    pub ignore: Vec<String>,
    pub health: Option<HealthEntry>,
    pub journal: bool,
    #[serde(flatten)]
    pub limits: Limits,
    #[serde(flatten)]
    pub rest: BTreeMap<String, toml::Value>,
}

/// Reads a project file, with `profile`'s changes on top.
pub fn read(path: &Path, profile: Option<&str>) -> Result<Project, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse(&text, profile).map_err(|e| format!("{}: {e}", path.display()))
}

fn parse(text: &str, profile: Option<&str>) -> Result<Project, String> {
    let mut table: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut profiles = match table.remove("profile") {
        Some(toml::Value::Table(profiles)) => profiles,
        Some(_) => return Err("profile: write [profile.NAME.services.SERVICE]".into()),
        None => toml::Table::new(),
    };
    if let Some(name) = profile {
        match profiles.remove(name) {
            Some(toml::Value::Table(changes)) => merge(&mut table, changes),
            _ => return Err(format!("it has no [profile.{name}]")),
        }
    }
    let project: Project = toml::Value::Table(table)
        .try_into()
        .map_err(|e: toml::de::Error| e.to_string())?;
    for (kind, entries) in [("services", &project.services), ("jobs", &project.jobs)] {
        for (name, entry) in entries {
            if let Some(key) = entry.rest.keys().next() {
                return Err(format!("[{kind}.{name}] {key}: not a setting"));
            }
        }
    }
    Ok(project)
}

/// Tables are merged; anything else is replaced.
fn merge(base: &mut toml::Table, changes: toml::Table) {
    for (key, change) in changes {
        match (base.get_mut(&key), change) {
            (Some(toml::Value::Table(old)), toml::Value::Table(new)) => merge(old, new),
            (_, change) => {
                base.insert(key, change);
            }
        }
    }
}

/// Where the entries come from, and what the caller's shell gives them.
pub struct Source<'a> {
    /// The file's real path: services remember it.
    pub file: &'a Path,
    /// The saved environment of `-e`-like pairs on top of the caller's.
    pub env: &'a dyn Fn(&BTreeMap<String, String>) -> Variables,
    pub cores: u32,
}

impl Project {
    /// Its services and jobs as the daemon takes them, in an order where each comes after what it
    /// starts after.
    pub fn entries(&self, source: &Source<'_>) -> Result<Vec<Vec<NewJob>>, String> {
        let mut out = Vec::new();
        for name in self.order()? {
            let entry = &self.services.get(&name).or_else(|| self.jobs.get(&name));
            let Some(entry) = entry else { continue };
            let service = self.services.contains_key(&name);
            out.push(
                entry
                    .jobs(&name, service, source)
                    .map_err(|e| format!("{name}: {e}"))?,
            );
        }
        Ok(out)
    }

    /// Names, each after those it depends on.
    fn order(&self) -> Result<Vec<String>, String> {
        for name in self.jobs.keys() {
            if self.services.contains_key(name) {
                return Err(format!("{name} is both a service and a job"));
            }
        }
        fn visit(
            project: &Project,
            name: &str,
            path: &mut Vec<String>,
            out: &mut Vec<String>,
        ) -> Result<(), String> {
            if out.iter().any(|n| n == name) {
                return Ok(());
            }
            if path.iter().any(|n| n == name) {
                path.push(name.into());
                return Err(format!("they wait for one another: {}", path.join(" → ")));
            }
            let entries = project
                .services
                .get(name)
                .or_else(|| project.jobs.get(name));
            // Another project's service, or a job in the queue: the daemon knows.
            let Some(entry) = entries else { return Ok(()) };
            path.push(name.into());
            for after in &entry.after {
                visit(project, after, path, out)?;
            }
            path.pop();
            out.push(name.into());
            Ok(())
        }
        let mut out = Vec::new();
        for name in self.services.keys().chain(self.jobs.keys()) {
            visit(self, name, &mut Vec::new(), &mut out)?;
        }
        Ok(out)
    }
}

fn duration(what: &str, text: Option<&String>) -> Result<Option<i64>, String> {
    text.map(|text| {
        duration_ms(text).ok_or_else(|| format!("{what} {text}: give a duration, as 10s"))
    })
    .transpose()
}

impl Entry {
    fn jobs(&self, name: &str, service: bool, source: &Source<'_>) -> Result<Vec<NewJob>, String> {
        ledger::valid_name(name)?;
        let (shell, argv) = match &self.command {
            Some(Words::Line(line)) => (true, vec![line.clone().into_bytes()]),
            Some(Words::Words(words)) if !words.is_empty() => (
                false,
                words.iter().map(|w| w.clone().into_bytes()).collect(),
            ),
            _ => return Err("it has no command".into()),
        };
        let base = source.file.parent().unwrap_or(Path::new("/"));
        let folder: PathBuf = match &self.folder {
            Some(folder) => base
                .join(folder)
                .canonicalize()
                .map_err(|e| format!("folder {folder}: {e}"))?,
            None => base.into(),
        };
        let mut needs = match &self.needs {
            Some(text) => Needs::parse(text).map_err(|e| format!("needs {e}"))?,
            None => Needs::default(),
        };
        needs.gpus = needs.gpus.max(self.gpus.unwrap_or(0));
        let misplaced = if service {
            [
                ("retry", self.retry.is_some()),
                ("retry_delay", self.retry_delay.is_some()),
                ("backoff", self.backoff),
                ("retry_on", self.retry_on.is_some()),
                ("retry_interrupted", self.retry_interrupted),
            ]
            .to_vec()
        } else {
            [
                ("instances", self.instances.is_some()),
                ("port_base", self.port_base.is_some()),
                ("restart", self.restart.is_some()),
                ("restart_delay", self.restart_delay.is_some()),
                ("max_restarts", self.max_restarts.is_some()),
                ("within", self.within.is_some()),
                ("min_uptime", self.min_uptime.is_some()),
                ("reload_signal", self.reload_signal.is_some()),
                ("watch", !self.watch.is_empty()),
                ("health", self.health.is_some()),
                ("journal", self.journal),
            ]
            .to_vec()
        };
        if let Some((key, _)) = misplaced.iter().find(|(_, given)| *given) {
            let (is, other) = if service {
                ("service", "jobs")
            } else {
                ("job", "services")
            };
            return Err(format!("{key} is for {other}, and it is a {is}"));
        }
        let spec = Spec {
            limits: self.limits.clone(),
            needs,
            stop_signal: self.stop_signal.clone(),
            stop_timeout_ms: duration("stop_timeout", self.stop_timeout.as_ref())?,
            env_files: match &self.env_file {
                None => Vec::new(),
                Some(Words::Line(file)) => vec![file.clone()],
                Some(Words::Words(files)) => files.clone(),
            },
            env_pass: self.env_pass.clone(),
            service: service
                .then(|| self.service(name, source.cores))
                .transpose()?,
            project: Some(source.file.display().to_string()),
            after: self.after.clone(),
            when: match &self.when {
                Some(text) => crate::when::conditions(text, &folder)?,
                None => Vec::new(),
            },
            window: self.window.clone(),
            window_stop: self.window_stop,
            files: Files {
                send: self.send.clone(),
                bring: self.bring.clone(),
                changes: self.changes,
            },
            ..Spec::default()
        };
        spec.check()?;
        let job = NewJob {
            group: self.group.clone().unwrap_or_else(|| {
                let run = crate::xdis::is_run(&argv, shell);
                match (service, run) {
                    (true, _) => SERVICES,
                    (_, true) => crate::xdis::GROUP,
                    _ => "default",
                }
                .into()
            }),
            name: Some(name.into()),
            label: self.label.clone(),
            shell,
            argv,
            cwd: folder.into_os_string().into_encoded_bytes(),
            env: (source.env)(&self.env),
            after_any: self.after_any,
            retry_interrupted: self.retry_interrupted,
            on: self.on.clone(),
            priority: self.priority,
            immediate: service && self.group.is_none(),
            timeout_ms: duration("timeout", self.timeout.as_ref())?,
            retry: Retry {
                retries: self.retry.unwrap_or(0),
                delay_ms: duration("retry_delay", self.retry_delay.as_ref())?.unwrap_or(0),
                backoff: self.backoff,
                on: self.retry_on.clone(),
            },
            hooks: Hooks {
                on_success: self.on_success.clone(),
                on_failure: self.on_failure.clone(),
                on_finish: self.on_finish.clone(),
            },
            notify: self.notify,
            spec,
            ..NewJob::default()
        };
        Ok(if service { instances(job) } else { vec![job] })
    }

    fn service(&self, name: &str, cores: u32) -> Result<Service, String> {
        let defaults = Service::default();
        let health = match &self.health {
            None => None,
            Some(h) => {
                let defaults = Health::default();
                let ms = |what, text: &Option<String>, default| {
                    Ok::<i64, String>(duration(what, text.as_ref())?.unwrap_or(default))
                };
                Some(Health {
                    cmd: h.cmd.clone(),
                    http: h.http.clone(),
                    tcp: h.tcp.as_ref().map(|v| match v {
                        toml::Value::String(text) => text.clone(),
                        other => other.to_string(),
                    }),
                    interval_ms: ms("health interval", &h.interval, defaults.interval_ms)?,
                    timeout_ms: ms("health timeout", &h.timeout, defaults.timeout_ms)?,
                    failures: h.failures.unwrap_or(defaults.failures),
                    start_ms: ms("health start", &h.start, defaults.start_ms)?,
                })
            }
        };
        Ok(Service {
            app: name.into(),
            instance: 0,
            instances: match &self.instances {
                None => 1,
                Some(Count::N(n)) => *n,
                Some(Count::Word(word)) => count(word, cores, self.limits.cores)?,
            },
            restart: self.restart.unwrap_or_default(),
            restart_delay_ms: duration("restart_delay", self.restart_delay.as_ref())?
                .unwrap_or(defaults.restart_delay_ms),
            max_restarts: self.max_restarts.unwrap_or(defaults.max_restarts),
            within_ms: duration("within", self.within.as_ref())?.unwrap_or(defaults.within_ms),
            min_uptime_ms: duration("min_uptime", self.min_uptime.as_ref())?
                .unwrap_or(defaults.min_uptime_ms),
            reload_signal: self.reload_signal.clone(),
            port_base: self.port_base,
            watch: (!self.watch.is_empty()).then(|| Watch {
                paths: self.watch.clone(),
                ignore: self.ignore.clone(),
            }),
            health,
            journal: self.journal,
        })
    }
}

/// The group of services that name none. They take no slots of it.
pub const SERVICES: &str = "services";

/// `-i 4`, or `-i cores`: as many as fit the machine, by the cores each one takes.
pub fn count(text: &str, cores: u32, each: Option<u32>) -> Result<u32, String> {
    if text == "cores" {
        return Ok((cores / each.unwrap_or(1).max(1)).max(1));
    }
    text.parse()
        .map_err(|_| format!("instances {text}: give a number or cores"))
}

/// One job for each instance of `job`'s service, named by it.
pub fn instances(job: NewJob) -> Vec<NewJob> {
    let n = job.spec.service.as_ref().map_or(1, |s| s.instances);
    (0..n)
        .map(|instance| {
            let mut job = job.clone();
            if let Some(service) = &mut job.spec.service {
                service.instance = instance;
                job.name = Some(service.job_name());
            }
            job
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entries(text: &str, profile: Option<&str>) -> Result<Vec<Vec<NewJob>>, String> {
        parse(text, profile)?.entries(&Source {
            file: Path::new("/srv/xq.toml"),
            env: &|given| {
                given
                    .iter()
                    .map(|(k, v)| (k.clone().into_bytes(), v.clone().into_bytes()))
                    .collect()
            },
            cores: 8,
        })
    }

    const FILE: &str = r#"
        [services.web]
        command = "npm run serve"
        env = { MODE = "dev" }
        env_file = ".env"
        port_base = 8000
        after = ["db", "migrate"]
        health = { tcp = 8000, interval = "2s" }
        nice = 5

        [services.db]
        command = ["postgres", "-D", "data"]
        stop_signal = "INT"

        [jobs.migrate]
        command = "./migrate.sh"
        after = ["db"]
        retry = 2

        [profile.production.services.web]
        instances = "cores"
        cores_per_job = 2
        env = { MODE = "production" }
    "#;

    #[test]
    fn a_file_becomes_jobs_in_the_order_they_depend_on_one_another() {
        let all = entries(FILE, None).unwrap();
        let names: Vec<&str> = all.iter().map(|e| e[0].name.as_deref().unwrap()).collect();
        assert_eq!(names, ["db", "migrate", "web"]);
        let web = &all[2][0];
        assert!(web.shell && web.immediate && web.cwd == b"/srv");
        assert_eq!(web.spec.limits.nice, Some(5));
        assert_eq!(web.spec.after, ["db", "migrate"]);
        let service = web.spec.service.as_ref().unwrap();
        let health = service.health.as_ref().unwrap();
        assert_eq!(
            (health.tcp.as_deref(), health.interval_ms),
            (Some("8000"), 2000)
        );
        assert!(all[1][0].spec.service.is_none() && all[1][0].retry.retries == 2);

        let all = entries(FILE, Some("production")).unwrap();
        assert_eq!(all[2].len(), 4);
        assert_eq!(all[2][3].name.as_deref(), Some("web-3"));
        assert_eq!(all[2][0].env, [(b"MODE".to_vec(), b"production".to_vec())]);
        assert!(entries(FILE, Some("nope")).unwrap_err().contains("nope"));
    }

    #[test]
    fn mistakes_are_named() {
        let bad = |text: &str| entries(text, None).unwrap_err();
        assert!(bad("[services.a]\ncommand = \"x\"\ncomand = 1").contains("comand"));
        assert!(bad("[services.a]\nnice = 1").contains("no command"));
        assert!(bad("[jobs.a]\ncommand = \"x\"\nrestart = \"always\"").contains("restart"));
        assert!(bad("[groups.a]\nslots = 1").contains("groups"));
        let circle = "[jobs.a]\ncommand = \"x\"\nafter = [\"b\"]\n[jobs.b]\ncommand = \"x\"\nafter = [\"a\"]";
        assert!(bad(circle).contains("a → b → a"));
        assert!(bad("[services.a]\ncommand = \"x\"\nhealth = {}").contains("health"));
    }
}
