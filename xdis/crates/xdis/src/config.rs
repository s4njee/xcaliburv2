//! `xdis.toml`, the description of the workers (plan.md E0.4).
//!
//! The workers themselves now live in the suite's `hosts.toml` (xcalibur plan.md, XC-HOSTS): the
//! hosts with role `xdis`, each with its own `[host.xdis]` settings (`scratch`, `xs_rs_path`). On
//! the first run without a hosts.toml, the `[[worker]]` list of xdis.toml is copied there, and
//! xdis.toml is left as it was. An explicit `--config` (or `XDIS_CONFIG`) keeps using its own
//! `[[worker]]` list, and never reads or writes hosts.toml.
//!
//! Parsing is strict: unknown keys are errors, and every validation error names the field it is
//! about. All problems are reported together, not just the first one.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Where the config is looked for when `--config` is not given: the suite's
/// `~/.config/xcalibur/xdis.toml` (plan.md §5.4). Until that exists, a file where xdis kept it
/// before is read: `~/.config/xdis/xdis.toml`, or `xdo/xdo.toml` from before the project was
/// called xdis. Nothing is moved.
pub fn default_path() -> Option<PathBuf> {
    let dirs = x_config::Dirs::new()?;
    Some(x_config::prefer_existing(&[
        dirs.config_file("xdis"),
        dirs.config_home.join("xdis/xdis.toml"),
        dirs.config_home.join("xdo/xdo.toml"),
    ]))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The file this came from; `None` for the built-in default.
    pub source: Option<PathBuf>,
    pub coordinator: Coordinator,
    pub workers: Vec<Worker>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coordinator {
    /// The pinned xs-rs build on this host (plan-xdo.md XDO-01).
    pub xs_rs_path: HostPath,
    /// `fd` for `xd` (E13); `None` means `fd` from `PATH`.
    pub fd_path: Option<HostPath>,
    /// Physical cores xdis may use on this host, everything it starts included; `None` for all.
    pub cores: Option<u32>,
    /// Where runs keep their extracted pages and encoded chunks; `None` beside the inputs (in
    /// `.xdis/runs/<run>/units`). A fast local disk keeps that I/O off the library's disks.
    pub staging: Option<HostPath>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worker {
    pub name: String,
    pub slots: Slots,
    pub kind: WorkerKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerKind {
    /// Runs on the coordinator host and reads staging directly.
    Local,
    /// Reached with `ssh host`.
    Ssh {
        /// An address or an `~/.ssh/config` alias.
        host: String,
        /// Scratch root on the worker host.
        scratch: HostPath,
        /// The pinned xs-rs on the worker host, passed to xs-rs as `--rsync-path`.
        xs_rs_path: HostPath,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slots {
    Fixed(u32),
    /// Local: the CPU count minus two (at least one). Ssh: the CPU count the worker reports.
    Auto,
}

/// A path on some host: absolute, or `~/…` relative to that host's home directory. It is kept as
/// written, because a remote `~` can only be resolved on the remote host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPath(String);

impl HostPath {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Resolves `~/` against `home`.
    pub fn resolve(&self, home: &Path) -> PathBuf {
        match self.0.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(&self.0),
        }
    }

    /// Resolves `~/` against this process's `$HOME`.
    pub fn resolve_local(&self) -> PathBuf {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"));
        self.resolve(&home)
    }

    fn parse(field: &str, value: &str, errors: &mut Vec<String>) -> Option<Self> {
        if value.contains(['\0', '\n', '\r']) {
            errors.push(format!("{field}: must not contain NUL or line breaks"));
            return None;
        }
        if !(value.starts_with('/') || (value.starts_with("~/") && value.len() > 2)) {
            errors.push(format!(
                "{field}: must be an absolute path or start with \"~/\" (got {value:?})"
            ));
            return None;
        }
        Some(Self(value.to_string()))
    }
}

impl fmt::Display for HostPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

const DEFAULT_XS_RS: &str = "~/.local/bin/xs-rs";
const DEFAULT_SCRATCH: &str = "~/.cache/xdis";
const MAX_SLOTS: u32 = 256;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    coordinator: Option<RawCoordinator>,
    worker: Option<Vec<RawWorker>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCoordinator {
    xs_rs_path: Option<String>,
    fd_path: Option<String>,
    cores: Option<i64>,
    staging: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWorker {
    name: String,
    kind: RawKind,
    host: Option<String>,
    slots: Option<i64>,
    scratch: Option<String>,
    xs_rs_path: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum RawKind {
    Local,
    Ssh,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read config {}", path.display())]
    Read { path: PathBuf, source: std::io::Error },
    #[error("config {path}: {message}")]
    Parse { path: String, message: String },
    #[error("config {path} is invalid:\n{}", .problems.iter().map(|p| format!("  - {p}")).collect::<Vec<_>>().join("\n"))]
    Invalid { path: String, problems: Vec<String> },
    #[error(transparent)]
    Hosts(#[from] x_hosts::Error),
    #[error("cannot write {}", path.display())]
    Write { path: PathBuf, source: std::io::Error },
}

/// The role that makes a host in hosts.toml an xdis worker.
pub const ROLE: &str = "xdis";

impl Config {
    /// Only a local worker, with automatic slots: what xdis uses when no config file exists.
    pub fn builtin_default() -> Self {
        Self {
            source: None,
            coordinator: Coordinator {
                xs_rs_path: HostPath(DEFAULT_XS_RS.into()),
                fd_path: None,
                cores: None,
                staging: None,
            },
            workers: vec![Worker {
                name: "local".into(),
                slots: Slots::Auto,
                kind: WorkerKind::Local,
            }],
        }
    }

    /// Loads `explicit` if given (it must exist): its `[[worker]]` list is used. Otherwise loads the
    /// default path if a file is there, or falls back to [`builtin_default`](Self::builtin_default),
    /// and takes the workers from hosts.toml ([`with_hosts`](Self::with_hosts)).
    pub fn load(explicit: Option<&Path>) -> Result<Self, ConfigError> {
        if explicit.is_some() {
            return Self::load_file(explicit);
        }
        let config = Self::load_file(None)?;
        match x_hosts::default_path() {
            Some(hosts) => {
                let (config, notes) = config.with_hosts(&hosts)?;
                for note in notes {
                    eprintln!("xdis: {note}");
                }
                // Every tool's ssh config includes the hosts' ssh_options from the shared folder.
                if let Ok(hosts) = x_hosts::Hosts::load_from(&hosts) {
                    if let Err(e) = x_hosts::ssh::write_host_options(&hosts) {
                        eprintln!("xdis: cannot write the hosts' ssh options: {e}");
                    }
                }
                Ok(config)
            }
            None => Ok(config),
        }
    }

    /// The workers from the hosts.toml at `path`: its hosts with role `xdis`. Without that file,
    /// this config's own `[[worker]]` list is copied there first (the file is created, never
    /// replaced). Returns notes for the user: what was copied, and what is no longer read.
    pub fn with_hosts(mut self, path: &Path) -> Result<(Self, Vec<String>), ConfigError> {
        let mut notes = Vec::new();
        let from_file = self.source.is_some() && self.workers != Self::builtin_default().workers;
        let listed = self.workers.clone();
        if !path.exists() {
            if !from_file {
                return Ok((self, notes));
            }
            let hosts = hosts_from_workers(&self.workers)?;
            if x_hosts::create(path, &hosts.to_toml())
                .map_err(|source| ConfigError::Write { path: path.to_path_buf(), source })?
            {
                notes.push(format!(
                    "copied the {} workers of {} to {}, the suite's list of machines; {} is unchanged, and its [[worker]] list is no longer read",
                    self.workers.len(),
                    self.source.as_ref().map_or_else(String::new, |p| p.display().to_string()),
                    path.display(),
                    self.source.as_ref().and_then(|p| p.file_name()).map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
                ));
            }
        }
        let hosts = x_hosts::Hosts::load_from(path)?;
        match workers_from_hosts(&hosts, &path.display().to_string())? {
            Some(workers) => {
                // Said only when it matters: an xdis.toml edited since its workers were copied.
                if from_file && workers != listed {
                    notes.push(format!(
                        "the [[worker]] list of {} is not read: the workers are the hosts with role \"xdis\" in {}",
                        self.source.as_ref().map_or_else(String::new, |p| p.display().to_string()),
                        path.display()
                    ));
                }
                self.workers = workers;
            }
            None => {
                notes.push(format!(
                    "no host in {} has role \"xdis\"; using this machine alone",
                    path.display()
                ));
                self.workers = Self::builtin_default().workers;
            }
        }
        Ok((self, notes))
    }

    /// Loads `explicit` if given (it must exist). Otherwise loads the default path if a file is
    /// there, or falls back to [`builtin_default`](Self::builtin_default). Never reads hosts.toml.
    fn load_file(explicit: Option<&Path>) -> Result<Self, ConfigError> {
        let path = match explicit {
            Some(p) => p.to_path_buf(),
            None => match default_path() {
                Some(p) if p.exists() => p,
                _ => return Ok(Self::builtin_default()),
            },
        };
        let text = std::fs::read_to_string(&path).map_err(|source| ConfigError::Read {
            path: path.clone(),
            source,
        })?;
        let mut config = Self::parse(&text, &path.display().to_string())?;
        config.source = Some(path);
        Ok(config)
    }

    /// Parses and validates config text. `origin` is used in error messages.
    pub fn parse(text: &str, origin: &str) -> Result<Self, ConfigError> {
        let raw: RawConfig = toml::from_str(text).map_err(|e| ConfigError::Parse {
            path: origin.to_string(),
            message: e.to_string(),
        })?;
        let mut errors = Vec::new();

        let raw_coord = raw.coordinator.unwrap_or(RawCoordinator {
            xs_rs_path: None,
            fd_path: None,
            cores: None,
            staging: None,
        });
        let cores = match raw_coord.cores {
            None => None,
            Some(n) if (1..=1024).contains(&n) => Some(n as u32),
            Some(n) => {
                errors.push(format!("coordinator.cores: must be between 1 and 1024 (got {n})"));
                None
            }
        };
        let xs_rs_path = HostPath::parse(
            "coordinator.xs_rs_path",
            raw_coord.xs_rs_path.as_deref().unwrap_or(DEFAULT_XS_RS),
            &mut errors,
        );
        let fd_path = raw_coord
            .fd_path
            .as_deref()
            .and_then(|p| HostPath::parse("coordinator.fd_path", p, &mut errors));
        let staging = raw_coord
            .staging
            .as_deref()
            .and_then(|p| HostPath::parse("coordinator.staging", p, &mut errors));

        // No [[worker]] at all means the built-in local worker; an explicit empty list is a mistake.
        let workers_given = raw.worker.is_some();
        let raw_workers = raw.worker.unwrap_or_default();
        if workers_given && raw_workers.is_empty() {
            errors.push("worker: at least one [[worker]] is needed".into());
        }

        let mut workers = Vec::new();
        let mut names = std::collections::BTreeSet::new();
        let mut locals = 0;
        for (i, w) in raw_workers.into_iter().enumerate() {
            let label = format!("worker[{i}] ({:?})", w.name);
            if w.name.is_empty()
                || w.name.len() > 32
                || !w
                    .name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            {
                errors.push(format!(
                    "{label}.name: use 1-32 characters from A-Z, a-z, 0-9, '-', '_' and '.'"
                ));
            } else if !names.insert(w.name.clone()) {
                errors.push(format!("{label}.name: another worker already has this name"));
            }
            let slots = match w.slots {
                None => Slots::Auto,
                Some(n) if (1..=i64::from(MAX_SLOTS)).contains(&n) => Slots::Fixed(n as u32),
                Some(n) => {
                    errors.push(format!(
                        "{label}.slots: must be between 1 and {MAX_SLOTS} (got {n})"
                    ));
                    Slots::Auto
                }
            };
            let kind = match w.kind {
                RawKind::Local => {
                    locals += 1;
                    for (field, value) in [
                        ("host", &w.host),
                        ("scratch", &w.scratch),
                        ("xs_rs_path", &w.xs_rs_path),
                    ] {
                        if value.is_some() {
                            errors.push(format!(
                                "{label}.{field}: only applies to kind = \"ssh\" (a local worker uses [coordinator] and staging)"
                            ));
                        }
                    }
                    Some(WorkerKind::Local)
                }
                RawKind::Ssh => {
                    let host = match w.host.as_deref() {
                        None | Some("") => {
                            errors.push(format!("{label}.host: required when kind = \"ssh\""));
                            None
                        }
                        Some(h)
                            if h.starts_with('-')
                                || h.chars().any(|c| c.is_whitespace() || c.is_control()) =>
                        {
                            errors.push(format!(
                                "{label}.host: must not start with '-' or contain spaces or control characters"
                            ));
                            None
                        }
                        Some(h) => Some(h.to_string()),
                    };
                    let scratch = HostPath::parse(
                        &format!("{label}.scratch"),
                        w.scratch.as_deref().unwrap_or(DEFAULT_SCRATCH),
                        &mut errors,
                    );
                    let xs = HostPath::parse(
                        &format!("{label}.xs_rs_path"),
                        w.xs_rs_path.as_deref().unwrap_or(DEFAULT_XS_RS),
                        &mut errors,
                    );
                    match (host, scratch, xs) {
                        (Some(host), Some(scratch), Some(xs_rs_path)) => Some(WorkerKind::Ssh {
                            host,
                            scratch,
                            xs_rs_path,
                        }),
                        _ => None,
                    }
                }
            };
            if let Some(kind) = kind {
                workers.push(Worker {
                    name: w.name,
                    slots,
                    kind,
                });
            }
        }
        if locals > 1 {
            errors.push("worker: at most one worker can have kind = \"local\"".into());
        }
        if !errors.is_empty() {
            return Err(ConfigError::Invalid {
                path: origin.to_string(),
                problems: errors,
            });
        }
        if !workers_given {
            workers = Self::builtin_default().workers;
        }
        Ok(Self {
            source: None,
            coordinator: Coordinator {
                xs_rs_path: xs_rs_path.expect("no errors"),
                fd_path,
                cores,
                staging,
            },
            workers,
        })
    }
}

/// xdis's workers as hosts, each with role `xdis` and its `[host.xdis]` settings.
pub fn hosts_from_workers(workers: &[Worker]) -> Result<x_hosts::Hosts, ConfigError> {
    let hosts = workers
        .iter()
        .map(|w| {
            let mut host = match &w.kind {
                WorkerKind::Local => x_hosts::Host::new(&w.name, None),
                WorkerKind::Ssh { host, scratch, xs_rs_path } => {
                    let mut h = x_hosts::Host::new(&w.name, Some(host.clone()));
                    let mut table = toml::Table::new();
                    table.insert("scratch".into(), scratch.as_str().into());
                    table.insert("xs_rs_path".into(), xs_rs_path.as_str().into());
                    h.tools.insert(ROLE.into(), table);
                    h
                }
            };
            host.roles.push(ROLE.into());
            host.slots = match w.slots {
                Slots::Fixed(n) => Some(n),
                Slots::Auto => None,
            };
            host
        })
        .collect();
    Ok(x_hosts::Hosts::from_hosts(hosts)?)
}

/// The hosts with role `xdis` as workers, in file order; `None` if there are none. `origin` names
/// the file in errors.
pub fn workers_from_hosts(hosts: &x_hosts::Hosts, origin: &str) -> Result<Option<Vec<Worker>>, ConfigError> {
    let mut errors = Vec::new();
    let mut workers = Vec::new();
    for host in hosts.with_role(ROLE) {
        let label = format!("host {:?}", host.name);
        let slots = match host.slots {
            None => Slots::Auto,
            Some(n) if n <= MAX_SLOTS => Slots::Fixed(n),
            Some(n) => {
                errors.push(format!("{label}.slots: xdis takes at most {MAX_SLOTS} (got {n})"));
                Slots::Auto
            }
        };
        let settings = host.tool(ROLE).cloned().unwrap_or_default();
        let mut text = |key: &str, default: &str| -> Option<HostPath> {
            match settings.get(key) {
                None => HostPath::parse(&format!("{label}.xdis.{key}"), default, &mut errors),
                Some(toml::Value::String(v)) => HostPath::parse(&format!("{label}.xdis.{key}"), v, &mut errors),
                Some(_) => {
                    errors.push(format!("{label}.xdis.{key}: must be a string"));
                    None
                }
            }
        };
        let scratch = text("scratch", DEFAULT_SCRATCH);
        let xs_rs_path = text("xs_rs_path", DEFAULT_XS_RS);
        for key in settings.keys().filter(|k| !matches!(k.as_str(), "scratch" | "xs_rs_path")) {
            errors.push(format!("{label}.xdis.{key}: unknown key (xdis reads scratch and xs_rs_path)"));
        }
        let kind = match &host.ssh {
            None => {
                if host.tool(ROLE).is_some() {
                    errors.push(format!(
                        "{label}.xdis: only applies to a host with `ssh` (this machine uses [coordinator] and staging)"
                    ));
                }
                Some(WorkerKind::Local)
            }
            Some(dest) => match (scratch, xs_rs_path) {
                (Some(scratch), Some(xs_rs_path)) => Some(WorkerKind::Ssh { host: dest.clone(), scratch, xs_rs_path }),
                _ => None,
            },
        };
        if let Some(kind) = kind {
            workers.push(Worker { name: host.name.clone(), slots, kind });
        }
    }
    if !errors.is_empty() {
        return Err(ConfigError::Invalid { path: origin.to_string(), problems: errors });
    }
    Ok((!workers.is_empty()).then_some(workers))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problems(text: &str) -> Vec<String> {
        match Config::parse(text, "test.toml") {
            Err(ConfigError::Invalid { problems, .. }) => problems,
            other => panic!("expected validation problems, got {other:?}"),
        }
    }

    #[test]
    fn example_config_parses() {
        let config = Config::parse(include_str!("../../../docs/xdis.example.toml"), "example").unwrap();
        assert_eq!(
            config.coordinator.xs_rs_path.as_str(),
            "/home/sanjee/.local/bin/xs-rs"
        );
        let names: Vec<_> = config.workers.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, ["local", "mac"]);
        assert_eq!(config.workers[0].kind, WorkerKind::Local);
        match &config.workers[1].kind {
            WorkerKind::Ssh {
                host,
                scratch,
                xs_rs_path,
            } => {
                assert_eq!(host, "192.168.2.1");
                assert_eq!(scratch.as_str(), "~/.cache/xdis");
                assert_eq!(xs_rs_path.as_str(), "~/.local/bin/xs-rs");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn defaults_fill_in() {
        let config = Config::parse("[[worker]]\nname = \"m\"\nkind = \"ssh\"\nhost = \"m\"\n", "t").unwrap();
        assert_eq!(config.coordinator.xs_rs_path.as_str(), DEFAULT_XS_RS);
        assert_eq!(config.coordinator.fd_path, None);
        assert_eq!(config.workers[0].slots, Slots::Auto);
        assert_eq!(
            config.workers[0].kind,
            WorkerKind::Ssh {
                host: "m".into(),
                scratch: HostPath(DEFAULT_SCRATCH.into()),
                xs_rs_path: HostPath(DEFAULT_XS_RS.into())
            }
        );
    }

    #[test]
    fn no_workers_means_local_only() {
        let config = Config::parse("[coordinator]\nfd_path = \"/usr/bin/fd\"\n", "t").unwrap();
        assert_eq!(config.workers, Config::builtin_default().workers);
        assert_eq!(
            config.coordinator.fd_path.as_ref().map(HostPath::as_str),
            Some("/usr/bin/fd")
        );
        assert_eq!(Config::parse("", "t").unwrap(), Config::builtin_default());
    }

    #[test]
    fn unknown_keys_and_kinds_are_rejected_with_their_names() {
        let err = Config::parse("[[worker]]\nname = \"a\"\nkind = \"local\"\nslot = 3\n", "t").unwrap_err();
        assert!(err.to_string().contains("slot"), "{err}");
        let err = Config::parse("[[worker]]\nname = \"a\"\nkind = \"docker\"\n", "t").unwrap_err();
        assert!(err.to_string().contains("docker"), "{err}");
        let err = Config::parse("[coordinator]\nxs_path = \"/x\"\n", "t").unwrap_err();
        assert!(err.to_string().contains("xs_path"), "{err}");
    }

    #[test]
    fn every_problem_names_its_field() {
        let found = problems(
            r#"
            [coordinator]
            xs_rs_path = "relative/xs-rs"

            [[worker]]
            name = "local"
            kind = "local"
            host = "nope"
            slots = 0

            [[worker]]
            name = "local"
            kind = "local"

            [[worker]]
            name = "bad name"
            kind = "ssh"

            [[worker]]
            name = "m"
            kind = "ssh"
            host = "-oProxyCommand=x"
            scratch = "tmp"
            slots = 999
            "#,
        );
        let expect = [
            "coordinator.xs_rs_path: must be an absolute path",
            "worker[0] (\"local\").host: only applies to kind = \"ssh\"",
            "worker[0] (\"local\").slots: must be between 1 and 256 (got 0)",
            "worker[1] (\"local\").name: another worker already has this name",
            "worker[2] (\"bad name\").name: use 1-32 characters",
            "worker[2] (\"bad name\").host: required when kind = \"ssh\"",
            "worker[3] (\"m\").slots: must be between 1 and 256 (got 999)",
            "worker[3] (\"m\").host: must not start with '-'",
            "worker[3] (\"m\").scratch: must be an absolute path or start with \"~/\"",
            "worker: at most one worker can have kind = \"local\"",
        ];
        for e in expect {
            assert!(
                found.iter().any(|p| p.starts_with(e)),
                "missing {e:?} in {found:#?}"
            );
        }
        assert_eq!(found.len(), expect.len(), "{found:#?}");
    }

    #[test]
    fn empty_worker_list_is_an_error() {
        assert_eq!(
            problems("worker = []\n"),
            ["worker: at least one [[worker]] is needed"]
        );
    }

    #[test]
    fn host_paths_resolve_home() {
        let home = Path::new("/home/u");
        assert_eq!(
            HostPath("~/.cache/xdis".into()).resolve(home),
            PathBuf::from("/home/u/.cache/xdis")
        );
        assert_eq!(
            HostPath("/opt/xs-rs".into()).resolve(home),
            PathBuf::from("/opt/xs-rs")
        );
        let mut errors = Vec::new();
        assert!(HostPath::parse("f", "~/", &mut errors).is_none());
        assert!(HostPath::parse("f", "~user/x", &mut errors).is_none());
        assert!(HostPath::parse("f", "/a\nb", &mut errors).is_none());
        assert_eq!(errors.len(), 3);
    }

    #[test]
    fn workers_move_to_hosts_toml_once_and_read_back_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = Config::parse(include_str!("../../../docs/xdis.example.toml"), "example").unwrap();
        config.source = Some(dir.path().join("xdis.toml"));
        let hosts = dir.path().join("xcalibur/hosts.toml");
        let (moved, notes) = config.clone().with_hosts(&hosts).unwrap();
        assert_eq!(moved.workers, config.workers);
        assert!(notes[0].starts_with("copied the 2 workers of"), "{notes:?}");
        let text = std::fs::read_to_string(&hosts).unwrap();
        assert!(text.contains("name = \"mac\"\nssh = \"192.168.2.1\"\nroles = [\"xdis\"]"), "{text}");
        assert!(text.contains("[host.xdis]\nscratch = \"~/.cache/xdis\""), "{text}");
        // The second run reads it and copies nothing; the file's own list wins.
        std::fs::write(
            &hosts,
            text.replace("name = \"mac\"", "name = \"mac\"\ngroups = [\"lan\"]") + "\n[[host]]\nname = \"nas\"\nssh = \"nas\"\n",
        )
        .unwrap();
        let (again, notes) = config.clone().with_hosts(&hosts).unwrap();
        assert_eq!(again.workers, moved.workers, "nas has no xdis role");
        assert!(notes.is_empty(), "the lists agree: {notes:?}");
        // Once they differ, xdis says which one it reads.
        config.workers.pop();
        let (_, notes) = config.with_hosts(&hosts).unwrap();
        assert!(notes[0].contains("is not read"), "{notes:?}");
    }

    #[test]
    fn without_a_worker_list_nothing_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let hosts = dir.path().join("hosts.toml");
        let (config, notes) = Config::builtin_default().with_hosts(&hosts).unwrap();
        assert_eq!(config, Config::builtin_default());
        assert!(notes.is_empty() && !hosts.exists());
        std::fs::write(&hosts, "[[host]]\nname = \"nas\"\nssh = \"nas\"\n").unwrap();
        let (config, notes) = Config::builtin_default().with_hosts(&hosts).unwrap();
        assert_eq!(config.workers, Config::builtin_default().workers);
        assert!(notes[0].contains("no host"), "{notes:?}");
    }

    #[test]
    fn host_settings_are_checked_like_worker_fields() {
        let hosts = x_hosts::Hosts::parse(
            r#"
            [[host]]
            name = "here"
            roles = ["xdis"]
            [host.xdis]
            scratch = "/x"

            [[host]]
            name = "m"
            ssh = "m"
            roles = ["xdis"]
            slots = 900
            [host.xdis]
            scratch = "tmp"
            xs_rs = "/x"
            "#,
            "t",
        )
        .unwrap();
        let Err(ConfigError::Invalid { problems, .. }) = workers_from_hosts(&hosts, "t") else {
            panic!()
        };
        let expect = [
            "host \"here\".xdis: only applies to a host with `ssh`",
            "host \"m\".slots: xdis takes at most 256 (got 900)",
            "host \"m\".xdis.scratch: must be an absolute path",
            "host \"m\".xdis.xs_rs: unknown key",
        ];
        for e in expect {
            assert!(problems.iter().any(|p| p.starts_with(e)), "missing {e:?} in {problems:#?}");
        }
        assert_eq!(problems.len(), expect.len(), "{problems:#?}");
    }

    #[test]
    fn missing_explicit_file_is_an_error() {
        let err = Config::load(Some(Path::new("/nonexistent/xdis.toml"))).unwrap_err();
        assert!(matches!(err, ConfigError::Read { .. }));
    }

    #[test]
    fn cores_limit_this_host() {
        let c = Config::parse("[coordinator]\ncores = 8\n", "t").unwrap();
        assert_eq!(c.coordinator.cores, Some(8));
        assert_eq!(Config::parse("", "t").unwrap().coordinator.cores, None);
        let Err(ConfigError::Invalid { problems, .. }) = Config::parse("[coordinator]\ncores = 0\n", "t")
        else {
            panic!("cores = 0 accepted");
        };
        assert!(problems[0].starts_with("coordinator.cores:"), "{problems:?}");
    }

    #[test]
    fn staging_may_be_elsewhere() {
        let c = Config::parse("[coordinator]\nstaging = \"/mnt/nvme/xdis\"\n", "t").unwrap();
        assert_eq!(
            c.coordinator.staging.map(|s| s.resolve_local()),
            Some(PathBuf::from("/mnt/nvme/xdis"))
        );
        assert_eq!(Config::parse("", "t").unwrap().coordinator.staging, None);
    }
}
