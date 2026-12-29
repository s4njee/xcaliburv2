//! The owner's machines, described once for every xcalibur tool (plan.md §5.4, XC-HOSTS).
//!
//! `~/.config/xcalibur/hosts.toml` (or `$XCAL_HOSTS`) is a list of hosts:
//!
//! ```toml
//! [[host]]
//! name = "local"          # no `ssh`: this machine
//! slots = 30
//!
//! [[host]]
//! name = "mac"
//! ssh = "192.168.2.1"     # an address, `user@address`, or an ~/.ssh/config alias
//! groups = ["lan", "arm"]
//! roles = ["xdis"]        # which tools may give it work
//! slots = 10
//! ssh_options = { Port = 2222 }
//!
//! [host.xdis]             # a tool's own settings for the host above
//! scratch = "~/.cache/xdis"
//! ```
//!
//! Parsing is strict: unknown keys are errors, every error names its field, and all problems are
//! reported together. Tools pick hosts with selectors ([`Hosts::select`]): a name, a group
//! (`@lan`), `all`, and exclusions (`all,-apollo`). [`ssh`] reaches them with one shared
//! connection per host.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

pub mod cpus;
#[cfg(feature = "leases")]
pub mod leases;
pub mod ssh;
pub mod stats;
pub mod telemetry;
#[cfg(windows)]
mod windows;
pub mod xsh;

/// Overrides where hosts.toml is read from.
pub const ENV: &str = "XCAL_HOSTS";

/// `$XCAL_HOSTS`, else `$XDG_CONFIG_HOME/xcalibur/hosts.toml` (`~/.config/xcalibur/hosts.toml`).
pub fn default_path() -> Option<PathBuf> {
    if let Some(path) = x_config::var("", "hosts", &[]) {
        return Some(PathBuf::from(path));
    }
    Some(x_config::Dirs::new()?.config().join("hosts.toml"))
}

/// One machine.
#[derive(Debug, Clone, PartialEq)]
pub struct Host {
    pub name: String,
    /// The ssh destination; `None` for this machine.
    pub ssh: Option<String>,
    /// Transport policy for xs transfers addressed by the host's name.
    pub transport: Transport,
    /// Preferred address for the paired xsh daemon, independent of the SSH destination.
    pub address: Option<String>,
    /// External port for the paired xsh daemon. The client defaults to 47820.
    pub port: Option<u16>,
    pub groups: Vec<String>,
    pub roles: Vec<String>,
    /// How many jobs it takes at once; `None` lets each tool decide.
    pub slots: Option<u32>,
    /// Extra ssh settings, written as `Key value` lines.
    pub ssh_options: Vec<(String, String)>,
    /// Each tool's own settings for this host (`[host.xdis]`), checked by that tool.
    pub tools: BTreeMap<String, toml::Table>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Transport {
    #[default]
    Auto,
    Xsh,
    Ssh,
}

impl Host {
    /// A host called `name`, reached at `ssh` (`None` for this machine), with nothing else set.
    pub fn new(name: impl Into<String>, ssh: Option<String>) -> Host {
        Host {
            name: name.into(),
            ssh,
            transport: Transport::Auto,
            address: None,
            port: None,
            groups: Vec::new(),
            roles: Vec::new(),
            slots: None,
            ssh_options: Vec::new(),
            tools: BTreeMap::new(),
        }
    }

    /// Whether this is the machine reading the file.
    pub fn is_local(&self) -> bool {
        self.ssh.is_none()
    }

    pub fn has_role(&self, role: &str) -> bool {
        self.roles.iter().any(|r| r == role)
    }

    pub fn in_group(&self, group: &str) -> bool {
        self.groups.iter().any(|g| g == group)
    }

    /// `tool`'s settings for this host (`[host.<tool>]`).
    pub fn tool(&self, tool: &str) -> Option<&toml::Table> {
        self.tools.get(tool)
    }
}

/// Why hosts.toml could not be used, or a selector not resolved.
#[derive(Debug)]
pub enum Error {
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse {
        origin: String,
        message: String,
    },
    Invalid {
        origin: String,
        problems: Vec<String>,
    },
    Selector {
        selector: String,
        message: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Read { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Error::Parse { origin, message } => write!(f, "{origin}: {message}"),
            Error::Invalid { origin, problems } => {
                write!(f, "{origin} is invalid:")?;
                for problem in problems {
                    write!(f, "\n  - {problem}")?;
                }
                Ok(())
            }
            Error::Selector { selector, message } => write!(f, "hosts {selector:?}: {message}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Read { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// The machines of one hosts.toml, in its order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Hosts {
    source: Option<PathBuf>,
    hosts: Vec<Host>,
}

const MAX_SLOTS: i64 = 1024;

/// Names of hosts, groups and roles: 1–32 of `A-Z a-z 0-9 - _ .`, not starting with `-`.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// An ssh destination ssh will not read as an option or split, and an ssh_config `Host` pattern
/// can name exactly.
fn valid_destination(dest: &str) -> bool {
    !dest.is_empty()
        && !dest.starts_with('-')
        && !dest.chars().any(|c| {
            c.is_whitespace() || c.is_control() || matches!(c, '*' | '?' | '!' | '"' | ',')
        })
}

impl Hosts {
    /// The hosts at [`default_path`]; `None` if there is no file there.
    pub fn load() -> Result<Option<Hosts>, Error> {
        match default_path() {
            Some(path) if path.exists() => Hosts::load_from(&path).map(Some),
            _ => Ok(None),
        }
    }

    /// The hosts in the file at `path`, which must exist.
    pub fn load_from(path: &Path) -> Result<Hosts, Error> {
        let text = std::fs::read_to_string(path).map_err(|source| Error::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let mut hosts = Hosts::parse(&text, &path.display().to_string())?;
        hosts.source = Some(path.to_path_buf());
        Ok(hosts)
    }

    /// Hosts from `text`; `origin` names it in errors.
    pub fn parse(text: &str, origin: &str) -> Result<Hosts, Error> {
        let table: toml::Table = text.parse().map_err(|e: toml::de::Error| Error::Parse {
            origin: origin.into(),
            message: e.to_string(),
        })?;
        let mut problems = Vec::new();
        let mut hosts = Vec::new();
        for (key, value) in table {
            match (key.as_str(), value) {
                ("host", toml::Value::Array(items)) => {
                    for (i, item) in items.into_iter().enumerate() {
                        match item {
                            toml::Value::Table(t) => {
                                if let Some(host) = parse_host(i, t, &mut problems) {
                                    hosts.push(host);
                                }
                            }
                            _ => problems.push(format!("host[{i}]: must be a table ([[host]])")),
                        }
                    }
                }
                ("host", _) => problems.push("host: must be a list of [[host]] tables".into()),
                (other, _) => {
                    problems.push(format!("{other}: unknown key (only [[host]] is read)"))
                }
            }
        }
        let hosts = Hosts {
            source: None,
            hosts,
        };
        problems.extend(hosts.problems());
        if problems.is_empty() {
            Ok(hosts)
        } else {
            Err(Error::Invalid {
                origin: origin.into(),
                problems,
            })
        }
    }

    /// Hosts built by a program (a migration, say), checked as a file would be.
    pub fn from_hosts(hosts: Vec<Host>) -> Result<Hosts, Error> {
        let hosts = Hosts {
            source: None,
            hosts,
        };
        let mut problems = Vec::new();
        for host in &hosts.hosts {
            let label = format!("host {:?}", host.name);
            check_host(&label, host, &mut problems);
        }
        problems.extend(hosts.problems());
        if problems.is_empty() {
            Ok(hosts)
        } else {
            Err(Error::Invalid {
                origin: "hosts".into(),
                problems,
            })
        }
    }

    /// Problems across hosts: duplicate names, more than one local host.
    fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for host in &self.hosts {
            if host.name == "all" {
                problems.push("host \"all\": `all` selects every host; use another name".into());
            }
            if !seen.insert(host.name.as_str()) {
                problems.push(format!(
                    "host {:?}: another host already has this name",
                    host.name
                ));
            }
        }
        if self.hosts.iter().filter(|h| h.is_local()).count() > 1 {
            problems.push("host: at most one host can leave out `ssh` (this machine)".into());
        }
        problems
    }

    /// The file these came from.
    pub fn source(&self) -> Option<&Path> {
        self.source.as_deref()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Host> {
        self.hosts.iter()
    }

    pub fn len(&self) -> usize {
        self.hosts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.hosts.is_empty()
    }

    pub fn get(&self, name: &str) -> Option<&Host> {
        self.hosts.iter().find(|h| h.name == name)
    }

    /// The hosts with `role`, in file order.
    pub fn with_role<'a>(&'a self, role: &'a str) -> impl Iterator<Item = &'a Host> {
        self.hosts.iter().filter(move |h| h.has_role(role))
    }

    /// The hosts `selector` names, in file order. A selector is a comma-separated list read left
    /// to right: `all`, a host's name, or `@group` adds hosts; the same with a leading `-` takes
    /// them away. A list that starts by taking away starts from every host, so `-apollo` is
    /// everything but apollo. Unknown names and groups are errors, so a typo never selects nothing.
    pub fn select(&self, selector: &str) -> Result<Vec<&Host>, Error> {
        let fail = |message: String| Error::Selector {
            selector: selector.into(),
            message,
        };
        let mut chosen = vec![false; self.hosts.len()];
        for (i, item) in selector.split(',').map(str::trim).enumerate() {
            let (keep, item) = match item.strip_prefix('-') {
                Some(rest) => (false, rest),
                None => (true, item),
            };
            if i == 0 && !keep {
                chosen.fill(true);
            }
            let matches: Vec<bool> = if item == "all" {
                vec![true; self.hosts.len()]
            } else if let Some(group) = item.strip_prefix('@') {
                let found: Vec<bool> = self.hosts.iter().map(|h| h.in_group(group)).collect();
                if !found.contains(&true) {
                    return Err(fail(format!("no host is in group {group:?}")));
                }
                found
            } else if item.is_empty() {
                return Err(fail(
                    "an empty item; separate names with single commas".into(),
                ));
            } else {
                let found: Vec<bool> = self.hosts.iter().map(|h| h.name == item).collect();
                if !found.contains(&true) {
                    let names: Vec<&str> = self.hosts.iter().map(|h| h.name.as_str()).collect();
                    return Err(fail(format!(
                        "no host named {item:?} (hosts: {})",
                        names.join(", ")
                    )));
                }
                found
            };
            for (slot, hit) in chosen.iter_mut().zip(matches) {
                if hit {
                    *slot = keep;
                }
            }
        }
        Ok(self
            .hosts
            .iter()
            .zip(chosen)
            .filter_map(|(h, c)| c.then_some(h))
            .collect())
    }

    /// The hosts as hosts.toml text, with a header saying what the file is.
    pub fn to_toml(&self) -> String {
        let value = |v: toml::Value| v.to_string();
        let list = |items: &[String]| {
            value(toml::Value::Array(
                items.iter().cloned().map(toml::Value::String).collect(),
            ))
        };
        let mut out = String::from(
            "# The machines the xcalibur tools reach (plan.md §5.4): xdis, xs, xq, xon, xsend, xv and xtop\n\
             # all read this file. A host without `ssh` is this machine.\n",
        );
        for host in &self.hosts {
            out.push_str("\n[[host]]\n");
            out.push_str(&format!("name = {}\n", value(host.name.clone().into())));
            if let Some(ssh) = &host.ssh {
                out.push_str(&format!("ssh = {}\n", value(ssh.clone().into())));
            }
            match host.transport {
                Transport::Auto => {}
                Transport::Xsh => out.push_str("transport = \"xsh\"\n"),
                Transport::Ssh => out.push_str("transport = \"ssh\"\n"),
            }
            if let Some(address) = &host.address {
                out.push_str(&format!("address = {}\n", value(address.clone().into())));
            }
            if let Some(port) = host.port {
                out.push_str(&format!("port = {port}\n"));
            }
            if let Some(slots) = host.slots {
                out.push_str(&format!("slots = {slots}\n"));
            }
            if !host.groups.is_empty() {
                out.push_str(&format!("groups = {}\n", list(&host.groups)));
            }
            if !host.roles.is_empty() {
                out.push_str(&format!("roles = {}\n", list(&host.roles)));
            }
            if !host.ssh_options.is_empty() {
                let options: toml::Table = host
                    .ssh_options
                    .iter()
                    .map(|(k, v)| (k.clone(), toml::Value::String(v.clone())))
                    .collect();
                out.push_str(&format!(
                    "ssh_options = {}\n",
                    value(toml::Value::Table(options))
                ));
            }
            for (tool, table) in &host.tools {
                out.push_str(&format!("\n[host.{tool}]\n"));
                for (key, v) in table {
                    out.push_str(&format!("{key} = {}\n", value(v.clone())));
                }
            }
        }
        out
    }
}

/// Writes `text` to `path` only if nothing is there yet, creating its folder; never replaces a
/// file. Returns whether it wrote.
pub fn create(path: &Path, text: &str) -> std::io::Result<bool> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => {
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

fn parse_host(i: usize, mut t: toml::Table, problems: &mut Vec<String>) -> Option<Host> {
    let name = match t.remove("name") {
        Some(toml::Value::String(name)) => name,
        Some(_) => {
            problems.push(format!("host[{i}].name: must be a string"));
            return None;
        }
        None => {
            problems.push(format!("host[{i}].name: required"));
            return None;
        }
    };
    let label = format!("host[{i}] ({name:?})");
    let mut host = Host::new(name, None);
    let strings = |field: &str, value: toml::Value, problems: &mut Vec<String>| -> Vec<String> {
        match value {
            toml::Value::Array(items) => items
                .into_iter()
                .filter_map(|v| match v {
                    toml::Value::String(s) => Some(s),
                    _ => {
                        problems.push(format!("{label}.{field}: must be a list of strings"));
                        None
                    }
                })
                .collect(),
            _ => {
                problems.push(format!("{label}.{field}: must be a list of strings"));
                Vec::new()
            }
        }
    };
    for (key, value) in t {
        match (key.as_str(), value) {
            ("ssh", toml::Value::String(dest)) => host.ssh = Some(dest),
            ("ssh", _) => problems.push(format!("{label}.ssh: must be a string")),
            ("address", toml::Value::String(address)) => host.address = Some(address),
            ("address", _) => problems.push(format!("{label}.address: must be a string")),
            ("port", toml::Value::Integer(n)) if (1..=i64::from(u16::MAX)).contains(&n) => {
                host.port = Some(n as u16);
            }
            ("port", _) => {
                problems.push(format!("{label}.port: must be an integer from 1 to 65535"))
            }
            ("transport", value) => match value.as_str() {
                Some("auto") => host.transport = Transport::Auto,
                Some("xsh") => host.transport = Transport::Xsh,
                Some("ssh") => host.transport = Transport::Ssh,
                _ => problems.push(format!(
                    "{label}.transport: must be \"auto\", \"xsh\", or \"ssh\""
                )),
            },
            ("slots", toml::Value::Integer(n)) if (1..=MAX_SLOTS).contains(&n) => {
                host.slots = Some(n as u32)
            }
            ("slots", toml::Value::Integer(n)) => problems.push(format!(
                "{label}.slots: must be between 1 and {MAX_SLOTS} (got {n})"
            )),
            ("slots", _) => problems.push(format!("{label}.slots: must be a whole number")),
            ("groups", value) => host.groups = strings("groups", value, problems),
            ("roles", value) => host.roles = strings("roles", value, problems),
            ("ssh_options", toml::Value::Table(options)) => {
                for (k, v) in options {
                    let v = match v {
                        toml::Value::String(s) => s,
                        toml::Value::Integer(n) => n.to_string(),
                        toml::Value::Boolean(b) => if b { "yes" } else { "no" }.into(),
                        _ => {
                            problems.push(format!(
                                "{label}.ssh_options.{k}: must be a string, number or boolean"
                            ));
                            continue;
                        }
                    };
                    host.ssh_options.push((k, v));
                }
            }
            ("ssh_options", _) => problems.push(format!("{label}.ssh_options: must be a table")),
            (tool, toml::Value::Table(table)) => {
                host.tools.insert(tool.to_string(), table);
            }
            (other, _) => problems.push(format!("{label}.{other}: unknown key")),
        }
    }
    check_host(&label, &host, problems);
    Some(host)
}

fn check_host(label: &str, host: &Host, problems: &mut Vec<String>) {
    if !valid_name(&host.name) {
        problems.push(format!("{label}.name: use 1-32 characters from A-Z, a-z, 0-9, '-', '_' and '.', not starting with '-'"));
    }
    if let Some(dest) = &host.ssh
        && !valid_destination(dest)
    {
        problems.push(format!(
            "{label}.ssh: must not be empty, start with '-', or contain spaces, control characters or * ? ! \" ,"
        ));
    }
    if let Some(address) = &host.address {
        let ip = address.parse::<std::net::IpAddr>();
        let hostname = !address.is_empty()
            && address
                .as_bytes()
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'));
        if !ip.map_or(hostname, |ip| !ip.is_unspecified()) {
            problems.push(format!("{label}.address: must be a hostname or a reachable IP address, with the port specified separately"));
        }
    } else if host.port.is_some() {
        problems.push(format!("{label}.port: requires address"));
    }
    if host.port == Some(0) {
        problems.push(format!("{label}.port: must be an integer from 1 to 65535"));
    }
    for (field, names) in [("groups", &host.groups), ("roles", &host.roles)] {
        for name in names {
            if !valid_name(name) {
                problems.push(format!("{label}.{field}: {name:?} is not a valid name"));
            }
        }
    }
    for (key, value) in &host.ssh_options {
        if !key.chars().all(|c| c.is_ascii_alphanumeric()) || key.is_empty() {
            problems.push(format!(
                "{label}.ssh_options.{key}: an ssh option name is letters and digits only"
            ));
        }
        if value.is_empty() || value.chars().any(|c| c.is_control()) {
            problems.push(format!(
                "{label}.ssh_options.{key}: must not be empty or contain control characters"
            ));
        }
        if key.eq_ignore_ascii_case("ControlPath") || key.eq_ignore_ascii_case("ControlMaster") {
            problems.push(format!(
                "{label}.ssh_options.{key}: set by the suite, so every tool shares one connection"
            ));
        }
    }
    if host.ssh.is_none() && !host.ssh_options.is_empty() {
        problems.push(format!(
            "{label}.ssh_options: only applies to a host with `ssh`"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"
[[host]]
name = "local"
slots = 30
groups = ["lan"]
roles = ["xdis"]

[[host]]
name = "mac"
ssh = "192.168.2.1"
groups = ["lan", "arm"]
roles = ["xdis"]
ssh_options = { Port = 2222, Compression = true }

[host.xdis]
scratch = "~/.cache/xdis"

[[host]]
name = "apollo"
ssh = "sanjee@apollo"
groups = ["lan"]
slots = 24
transport = "xsh"

[[host]]
name = "cloud"
ssh = "cloud"
transport = "ssh"
"#;

    fn names(hosts: &[&Host]) -> Vec<String> {
        hosts.iter().map(|h| h.name.clone()).collect()
    }

    #[test]
    fn the_example_parses() {
        let hosts = Hosts::parse(EXAMPLE, "hosts.toml").unwrap();
        assert_eq!(hosts.len(), 4);
        let mac = hosts.get("mac").unwrap();
        assert_eq!(mac.ssh.as_deref(), Some("192.168.2.1"));
        assert_eq!(
            mac.ssh_options,
            [
                ("Compression".into(), "yes".into()),
                ("Port".into(), "2222".into())
            ]
        );
        assert_eq!(
            mac.tool("xdis").unwrap()["scratch"].as_str(),
            Some("~/.cache/xdis")
        );
        assert!(hosts.get("local").unwrap().is_local());
        assert_eq!(hosts.get("apollo").unwrap().slots, Some(24));
        assert_eq!(mac.transport, Transport::Auto);
        assert_eq!(hosts.get("apollo").unwrap().transport, Transport::Xsh);
        assert_eq!(hosts.get("cloud").unwrap().transport, Transport::Ssh);
        let xdis: Vec<_> = hosts.with_role("xdis").map(|h| h.name.as_str()).collect();
        assert_eq!(xdis, ["local", "mac"]);
    }

    #[test]
    fn the_documented_example_parses() {
        let hosts =
            Hosts::parse(include_str!("../../../../docs/hosts.example.toml"), "docs").unwrap();
        let xdis: Vec<_> = hosts.with_role("xdis").map(|h| h.name.as_str()).collect();
        assert_eq!(xdis, ["local", "mac"]);
        assert_eq!(
            hosts.get("apollo").unwrap().ssh_options,
            [("Port".into(), "2222".into())]
        );
    }

    #[test]
    fn xsh_address_and_port_round_trip() {
        let text = r#"
[[host]]
name = "server"
ssh = "ssh-server"
address = "2001:db8::2"
port = 48000
"#;
        let parsed = Hosts::parse(text, "hosts.toml").unwrap();
        let rendered = Hosts::parse(&parsed.to_toml(), "rendered hosts.toml").unwrap();
        let server = rendered.get("server").unwrap();
        assert_eq!(server.address.as_deref(), Some("2001:db8::2"));
        assert_eq!(server.port, Some(48000));
        assert_eq!(server.ssh.as_deref(), Some("ssh-server"));
        assert!(Hosts::parse(&text.replace("48000", "0"), "invalid port").is_err());
    }

    #[test]
    fn selectors_add_and_take_away_left_to_right() {
        let hosts = Hosts::parse(EXAMPLE, "hosts.toml").unwrap();
        let select = |s: &str| names(&hosts.select(s).unwrap());
        assert_eq!(select("all"), ["local", "mac", "apollo", "cloud"]);
        assert_eq!(select("all,-apollo"), ["local", "mac", "cloud"]);
        assert_eq!(select("-apollo"), ["local", "mac", "cloud"]);
        assert_eq!(select("@lan"), ["local", "mac", "apollo"]);
        assert_eq!(select("@lan,-@arm"), ["local", "apollo"]);
        assert_eq!(select("cloud, mac"), ["mac", "cloud"]);
        assert_eq!(select("all,-@lan,apollo"), ["apollo", "cloud"]);
        assert!(
            hosts
                .select("nope")
                .unwrap_err()
                .to_string()
                .contains("no host named \"nope\"")
        );
        assert!(
            hosts
                .select("@nope")
                .unwrap_err()
                .to_string()
                .contains("no host is in group")
        );
        assert!(hosts.select("mac,,cloud").is_err());
    }

    #[test]
    fn every_problem_names_its_field() {
        let text = r#"
colour = "red"

[[host]]
name = "a"
slots = 0
port = 22

[[host]]
name = "a"
ssh = "-oProxyCommand=x"
groups = ["ok", "bad group"]

[[host]]
name = "b"
ssh_options = { ControlPath = "/tmp/x" }

[[host]]
name = "all"
ssh = "x"

[[host]]
ssh = "nameless"
"#;
        let Err(Error::Invalid { problems, .. }) = Hosts::parse(text, "t") else {
            panic!()
        };
        let expect = [
            "colour: unknown key",
            "host[0] (\"a\").slots: must be between 1 and 1024 (got 0)",
            "host[0] (\"a\").port: requires address",
            "host[1] (\"a\").ssh: must not be empty, start with '-'",
            "host[1] (\"a\").groups: \"bad group\" is not a valid name",
            "host[2] (\"b\").ssh_options.ControlPath: set by the suite",
            "host[2] (\"b\").ssh_options: only applies to a host with `ssh`",
            "host[4].name: required",
            "host \"all\": `all` selects every host",
            "host \"a\": another host already has this name",
            "host: at most one host can leave out `ssh`",
        ];
        for e in expect {
            assert!(
                problems.iter().any(|p| p.starts_with(e)),
                "missing {e:?} in {problems:#?}"
            );
        }
        assert_eq!(problems.len(), expect.len(), "{problems:#?}");
    }

    #[test]
    fn written_hosts_read_back_the_same() {
        let hosts = Hosts::parse(EXAMPLE, "hosts.toml").unwrap();
        let again = Hosts::parse(&hosts.to_toml(), "written").unwrap();
        assert_eq!(hosts, again);
        let mut built = Host::new("m", Some("m.lan".into()));
        built.roles.push("xdis".into());
        built
            .tools
            .insert("xdis".into(), toml::toml! { scratch = "~/x" });
        let built = Hosts::from_hosts(vec![built]).unwrap();
        assert_eq!(Hosts::parse(&built.to_toml(), "t").unwrap(), built);
        assert!(Hosts::from_hosts(vec![Host::new("-x", None)]).is_err());
    }

    #[test]
    fn create_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("xcalibur/hosts.toml");
        assert!(create(&path, "one").unwrap());
        assert!(!create(&path, "two").unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one");
        assert!(matches!(
            Hosts::load_from(&dir.path().join("none.toml")),
            Err(Error::Read { .. })
        ));
    }
}
