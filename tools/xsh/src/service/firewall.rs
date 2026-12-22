use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{confirm, read_optional, write_file};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Protocol {
    Tcp,
    Udp,
}

impl Protocol {
    fn port(self, port: u16) -> String {
        let name = match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        };
        format!("{port}/{name}")
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "backend", rename_all = "lowercase", deny_unknown_fields)]
enum Rule {
    Firewalld {
        zone: String,
        permanent: bool,
        port: u16,
        protocol: Protocol,
    },
    Ufw {
        port: u16,
        protocol: Protocol,
    },
}

impl Rule {
    fn port(&self) -> u16 {
        match self {
            Self::Firewalld { port, .. } | Self::Ufw { port, .. } => *port,
        }
    }

    fn add(&self, uid: &str) -> Result<bool> {
        match self {
            Self::Firewalld { .. } => {
                if self.has_firewalld_port()? {
                    return Ok(false);
                }
                let result = self.firewalld("add")?;
                // firewalld can treat an already enabled rule as a successful operation.
                if result.status.code() == Some(11)
                    || String::from_utf8_lossy(&result.stderr).contains("ALREADY_ENABLED")
                {
                    return Ok(false);
                }
                success(result, "open firewalld port")?;
            }
            Self::Ufw { port, protocol } => {
                let spec = protocol.port(*port);
                let (ours, other) = ufw_rules(&spec, uid)?;
                if ours || other {
                    return Ok(false);
                }
                ufw(&["allow", &spec, "comment", &format!("xsh-{uid}")])?;
            }
        }
        Ok(true)
    }

    fn remove(&self, uid: &str) -> Result<()> {
        match self {
            Self::Firewalld { .. } => {
                if self.has_firewalld_port()? {
                    let result = self.firewalld("remove")?;
                    if result.status.code() != Some(12) {
                        success(result, "close firewalld port")?;
                    }
                }
            }
            Self::Ufw { port, protocol } => {
                let spec = protocol.port(*port);
                let (ours, other) = ufw_rules(&spec, uid)?;
                if ours {
                    ensure!(
                        !other,
                        "ufw also has an externally managed rule for {spec}; remove only the rule labeled xsh-{uid}"
                    );
                    ufw(&["--force", "delete", "allow", &spec])?;
                }
            }
        }
        Ok(())
    }

    fn has_firewalld_port(&self) -> Result<bool> {
        let result = self.firewalld("query")?;
        match result.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => success(result, "query firewalld port").map(|_| true),
        }
    }

    fn firewalld(&self, action: &str) -> Result<Output> {
        let Self::Firewalld {
            zone,
            permanent,
            port,
            protocol,
        } = self
        else {
            unreachable!("firewalld operation on a UFW rule");
        };
        let mut command = Command::new("firewall-cmd");
        if *permanent {
            command.arg("--permanent");
        }
        command
            .arg(format!("--zone={zone}"))
            .arg(format!("--{action}-port={}", protocol.port(*port)))
            .env("LC_ALL", "C")
            .output()
            .context("run firewall-cmd")
    }
}

pub(super) fn install(record: &Path, port: u16, uid: &str) -> Result<()> {
    let mut rules = load(record)?;
    let mut added = Vec::new();
    let result = (|| -> Result<()> {
        for rule in requested_rules(port)? {
            if rule.add(uid)? && !rules.contains(&rule) {
                added.push(rule.clone());
                rules.push(rule);
                save(record, &rules)?;
            }
        }
        Ok(())
    })();
    if result.is_err() {
        for rule in added.into_iter().rev() {
            if let Err(error) = rule.remove(uid) {
                eprintln!("xsh: could not roll back firewall rule: {error:#}");
            } else {
                rules.retain(|candidate| *candidate != rule);
            }
        }
        if let Err(error) = save(record, &rules) {
            eprintln!("xsh: could not save the firewall records: {error:#}");
        }
        return result;
    }
    // An install after a port change retires the previous installer-owned rules.
    remove_matching(record, rules, uid, |rule| rule.port() != port)
}

pub(super) fn uninstall(record: &Path, uid: &str) -> Result<()> {
    remove_matching(record, load(record)?, uid, |_| true)
}

fn remove_matching(
    record: &Path,
    mut rules: Vec<Rule>,
    uid: &str,
    remove: impl Fn(&Rule) -> bool,
) -> Result<()> {
    for index in (0..rules.len()).rev() {
        if remove(&rules[index]) {
            rules[index].remove(uid)?;
            rules.remove(index);
            save(record, &rules)?;
        }
    }
    Ok(())
}

fn requested_rules(port: u16) -> Result<Vec<Rule>> {
    if !io::stdin().is_terminal() {
        return Ok(Vec::new());
    }
    let protocols = [Protocol::Tcp, Protocol::Udp];
    let running = Command::new("firewall-cmd")
        .arg("--state")
        .output()
        .is_ok_and(|output| output.status.success());
    if running {
        let zone = success(
            Command::new("firewall-cmd")
                .arg("--get-default-zone")
                .output()?,
            "read firewalld zone",
        )?;
        let zone = zone.trim();
        ensure!(!zone.is_empty(), "firewalld did not report a default zone");
        if confirm(&format!(
            "Open TCP and UDP {port} in firewalld zone {zone:?} now and after reboot?"
        ))? {
            return Ok([true, false]
                .into_iter()
                .flat_map(|permanent| {
                    protocols.map(|protocol| Rule::Firewalld {
                        zone: zone.into(),
                        permanent,
                        port,
                        protocol,
                    })
                })
                .collect());
        }
    } else if ufw_binary().is_some()
        && confirm(&format!(
            "Open TCP and UDP {port} if UFW is active? This may require sudo."
        ))?
        && ufw(&["status"])?
            .lines()
            .any(|line| line == "Status: active")
    {
        return Ok(protocols
            .map(|protocol| Rule::Ufw { port, protocol })
            .into());
    }
    Ok(Vec::new())
}

fn ufw_rules(spec: &str, uid: &str) -> Result<(bool, bool)> {
    let ours = format!(" comment 'xsh-{uid}'");
    let (port, _) = spec
        .split_once('/')
        .context("invalid UFW port specification")?;
    let mut own_rule = false;
    let mut other_rule = false;
    for line in ufw(&["show", "added"])?.lines() {
        let Some((action, rule)) = line
            .strip_prefix("ufw ")
            .and_then(|line| line.split_once(' '))
        else {
            continue;
        };
        if !matches!(action, "allow" | "deny" | "limit" | "reject") {
            continue;
        }
        let endpoint = rule
            .strip_prefix("log-all ")
            .or_else(|| rule.strip_prefix("log "))
            .unwrap_or(rule);
        let (opened, annotation) = endpoint.split_at(endpoint.find(' ').unwrap_or(endpoint.len()));
        if opened == spec || opened == port {
            let owned =
                action == "allow" && rule == endpoint && opened == spec && annotation == ours;
            own_rule |= owned;
            other_rule |= !owned;
        }
    }
    Ok((own_rule, other_rule))
}

fn ufw(args: &[&str]) -> Result<String> {
    let mut command = if super::user_id() == "0" {
        Command::new(
            ufw_binary().context("find ufw on PATH or in the system administration directories")?,
        )
    } else {
        let mut command = Command::new("sudo");
        command.args(["--", "ufw"]);
        command
    };
    let output = command
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .context("run ufw")?;
    success(output, "manage UFW rule")
}

fn ufw_binary() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain([PathBuf::from("/usr/sbin"), PathBuf::from("/sbin")])
        .map(|dir| dir.join("ufw"))
        .find(|path| path.is_file())
}

fn success(output: Output, operation: &str) -> Result<String> {
    ensure!(
        output.status.success(),
        "{operation} failed with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    String::from_utf8(output.stdout).with_context(|| format!("read output from {operation}"))
}

fn load(record: &Path) -> Result<Vec<Rule>> {
    read_optional(record)?.map_or_else(
        || Ok(Vec::new()),
        |json| serde_json::from_str(&json).context("read xsh firewall rule records"),
    )
}

fn save(record: &Path, rules: &[Rule]) -> Result<()> {
    if rules.is_empty() {
        match fs::remove_file(record) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => Ok(result?),
        }
    } else {
        write_file(record, &serde_json::to_vec(rules)?, true)
    }
}
