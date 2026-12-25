//! `xdis2 fleet add` and `xdis2 fleet upgrade` (backlog.md G13.3 and G13.6): what a machine needs
//! before the coordinator can use it. Both work without a coordinator, too.

use std::cell::Cell;
use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use toml_edit::Value;
use x_hosts::{Host, Hosts, Transport};
use x_term::exit;
use xdis_fleet::{
    deploy::{self, Machine, Resources},
    hosts_file,
};
use xdis_monitor::gib;

use crate::cli::Env;
use crate::doctor::{self, How};

/// Where `add` puts the program.
const PROGRAM: &str = "~/.local/bin/xdis2";
/// A home folder with less free space than this is passed over for a larger disk.
const ROOMY_MIB: u64 = 100 << 10;
/// Memory for an encode of an interlaced source, the most that the scheduler counts for a chunk.
const CHUNK_MIB: u64 = 3500;
/// What docs/install.md advises for each slot.
const CHUNK_THREADS: u32 = 6;

#[derive(Debug, clap::Args)]
pub(crate) struct AddArgs {
    /// Its name in the fleet, and in hosts.toml [default: list the machines there that could be
    /// added]
    name: Option<String>,
    /// The ssh destination [default: the one in hosts.toml, else the name]
    #[arg(long, value_name = "DEST")]
    ssh: Option<String>,
    /// Chunks at a time [default: from its processor and memory]
    #[arg(long, value_parser = clap::value_parser!(u16).range(1..=32))]
    slots: Option<u16>,
    /// Memory to keep free, such as 6G [default: an eighth of it, 2 to 8 GiB]
    #[arg(long, value_name = "SIZE")]
    min_free: Option<String>,
    /// The folder for sources and chunks [default: ~/.cache, or its largest disk if that is small]
    #[arg(long, value_name = "DIR")]
    scratch: Option<String>,
    /// The xdis2 that is installed there, for a machine of another platform [default: this one is
    /// copied to ~/.local/bin/xdis2]
    #[arg(long, value_name = "PATH")]
    agent: Option<String>,
}

impl AddArgs {
    pub fn is_question(&self) -> bool {
        self.name.is_none()
    }

    /// A machine as `xdis2 fleet add NAME` adds it.
    pub fn named(name: &str) -> Self {
        Self {
            name: Some(name.to_owned()),
            ssh: None,
            slots: None,
            min_free: None,
            scratch: None,
            agent: None,
        }
    }
}

pub(crate) fn check_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && !name.contains(|c: char| c == '/' || c == '=' || c.is_whitespace())
            && name != "all",
        "{name:?} cannot be the name of a machine"
    );
    Ok(())
}

#[derive(Debug, clap::Args)]
pub(crate) struct UpgradeArgs {
    /// The machines [default: all whose program hosts.toml names]
    hosts: Vec<String>,
    /// Go back to the program of before the last upgrade
    #[arg(long, conflicts_with = "from")]
    rollback: bool,
    /// The program to install, for machines of another platform [default: this xdis2]
    #[arg(long, value_name = "PROGRAM")]
    from: Option<PathBuf>,
}

impl UpgradeArgs {
    /// Whether it installs this very program.
    pub fn is_own(&self) -> bool {
        self.from.is_none() && !self.rollback
    }
}

pub(crate) struct Proposal {
    pub slots: u16,
    pub min_free_mib: u64,
    scratch: String,
    pub why: String,
}

pub(crate) fn propose(found: &Resources) -> Proposal {
    let min_free_mib = (found.memory_mib / 8).clamp(2048, 8192) / 256 * 256;
    let by_threads = found.threads / CHUNK_THREADS;
    let by_memory = found.memory_mib.saturating_sub(min_free_mib) / CHUNK_MIB;
    let slots = u64::from(by_threads).min(by_memory).clamp(1, 32) as u16;
    let known = |(free, path): &(Option<u64>, String)| free.map(|free| (free, path.clone()));
    let home = found.disks.first().and_then(known);
    let largest = found
        .disks
        .iter()
        .filter_map(known)
        .max_by_key(|(free, _)| *free);
    let (scratch, disk) = match (home, largest) {
        (Some((free, _)), Some((most, path))) if free < ROOMY_MIB && most > free => {
            let disk = format!("{path} has the most space, {}", gib(most));
            (path, disk)
        }
        (Some((free, _)), _) => (
            "~/.cache".to_owned(),
            format!("{} is free in the home folder", gib(free)),
        ),
        _ => (
            "~/.cache".to_owned(),
            "the space in its home folder is not known".to_owned(),
        ),
    };
    Proposal {
        slots,
        min_free_mib,
        scratch,
        why: format!(
            "{} threads are enough for {by_threads} chunks, {} of memory for {by_memory}; {disk}",
            found.threads,
            gib(found.memory_mib),
        ),
    }
}

fn step(name: &str, detail: &str) {
    println!("  {name}: {detail}");
}

/// The machines in hosts.toml that `add` could add.
pub(crate) fn addable() -> Result<Vec<String>> {
    let hosts = Hosts::load()?.unwrap_or_default();
    let can = |host: &&Host| {
        !host.has_role("xdis") && host.ssh.is_some() && host.transport != Transport::Xsh
    };
    Ok(hosts.iter().filter(can).map(|h| h.name.clone()).collect())
}

/// Everything that has to work before the machine gets a chunk, one step after another. hosts.toml
/// is written last. Copies that are there already are not made again.
pub(crate) fn add(env: &Env, args: AddArgs) -> Result<Vec<String>> {
    let path = x_hosts::default_path().context("no home for hosts.toml")?;
    let hosts = Hosts::load()?.unwrap_or_default();
    let name = args.name.as_ref().context("name a machine")?;
    check_name(name)?;
    let mut host = match hosts.get(name) {
        Some(host) => {
            ensure!(
                !host.has_role("xdis"),
                "{name} is in the fleet already; `xdis2 doctor {name}` checks it"
            );
            ensure!(
                host.transport != Transport::Xsh,
                "{name} uses xsh, whose service is set up on the machine itself (see plan.md 4.7)"
            );
            let known = host.ssh.as_ref();
            ensure!(
                args.ssh.is_none() || args.ssh.as_ref() == known,
                "hosts.toml has another ssh destination for {name}: {}",
                known.map_or("none, it is this machine", String::as_str)
            );
            host.clone()
        }
        None => Host::new(name, Some(args.ssh.clone().unwrap_or_else(|| name.clone()))),
    };
    ensure!(host.ssh.is_some(), "{name} is this machine in hosts.toml");
    let agent = args.agent.as_deref().unwrap_or(PROGRAM);
    host.roles.push("xdis".into());
    host.tools
        .entry("xdis".into())
        .or_default()
        .insert("agent".into(), agent.into());
    let with = |host: &Host| {
        let others = hosts.iter().filter(|other| other.name != *name).cloned();
        Hosts::from_hosts(others.chain([host.clone()]).collect())
    };

    println!("{name}");
    let machine = Machine::new(&host, &with(&host)?)?;
    let platform = machine.platform().with_context(|| {
        format!(
            "ssh does not work yet; `ssh {}` must log in without a password, with a key",
            host.ssh.as_deref().unwrap_or_default()
        )
    })?;
    step("ssh", &platform);
    ensure!(
        args.agent.is_some() || platform == deploy::platform(),
        "{name} runs {platform}, and this xdis2 is for {}; install an xdis2 there and name it with \
         --agent PATH",
        deploy::platform()
    );

    let proposal = propose(&machine.resources()?);
    let slots = args.slots.unwrap_or(proposal.slots);
    let min_free_mib = match &args.min_free {
        Some(text) => crate::fleet::parse_mib(text)?,
        None => proposal.min_free_mib,
    };
    let scratch = args.scratch.unwrap_or(proposal.scratch);
    step(
        "settings",
        &format!(
            "slots {slots}, {} of memory kept free, scratch folder {scratch} ({})",
            gib(min_free_mib),
            proposal.why
        ),
    );
    let settings: [(&str, Value); 5] = [
        ("scratch", scratch.as_str().into()),
        ("slots", i64::from(slots).into()),
        ("min_free_mib", (min_free_mib as i64).into()),
        ("agent", agent.into()),
        ("xs", agent.into()),
    ];
    let options = host.tools.get_mut("xdis").expect("set above");
    options.insert("scratch".into(), scratch.as_str().into());
    options.insert("slots".into(), i64::from(slots).into());
    options.insert("min_free_mib".into(), (min_free_mib as i64).into());
    options.insert("xs".into(), agent.into());

    if args.agent.is_none() {
        let installed = machine.install(&std::env::current_exe()?)?;
        let how = if installed.changed {
            "installed"
        } else {
            "there already"
        };
        step("program", &format!("{} ({how})", installed.path));
    }
    let checks = |quiet_runtime: bool| -> Result<Option<&'static str>> {
        let failed = Cell::new(None);
        let how = How {
            fleet: Some(with(&host)?),
            strict: true,
            ..How::default()
        };
        doctor::check(env, std::slice::from_ref(name), how, &|_, check| {
            if !check.ok {
                failed.set(Some(check.name));
            }
            if check.ok || !quiet_runtime || !matches!(check.name, "runtime" | "FFmpeg") {
                let status = if check.ok { "" } else { "FAILED: " };
                step(check.name, &format!("{status}{}", check.detail));
            }
        })?;
        Ok(failed.get())
    };
    let mut failed = checks(true)?;
    if matches!(failed, Some("runtime" | "FFmpeg")) {
        step(
            "runtime",
            "it has another one or none; copying this machine's",
        );
        let (fingerprint, to) = crate::runtime::push_to(&env.config.tools, &machine, None, None)?;
        step("runtime", &format!("{fingerprint} in {to}"));
        failed = checks(false)?;
    }
    if let Some(check) = failed {
        bail!(
            "{name} is not in the fleet yet: the {check} check failed. Run the command again when \
             that is fixed"
        );
    }
    let ssh = host.ssh.as_deref().unwrap_or_default();
    hosts_file::add(&path, name, Some(ssh), &settings)?;
    Ok(vec![format!("{name} is in {}", path.display())])
}

/// Returns the machines whose program changed, and the exit code.
pub(crate) fn upgrade(env: &Env, args: &UpgradeArgs, json: bool) -> Result<(Vec<String>, i32)> {
    let hosts = Hosts::load()?.unwrap_or_default();
    let own = std::env::current_exe()?;
    let from = args.from.as_ref().unwrap_or(&own);
    for name in &args.hosts {
        ensure!(
            hosts.get(name).is_some_and(|host| host.has_role("xdis")),
            "unknown fleet host {name}"
        );
    }
    let bundle = crate::runtime::default_path(&env.config.tools);
    let bundle = match bundle.join("SHA256SUMS").is_file() && !args.rollback {
        true => Some(crate::runtime::fingerprint(&bundle.canonicalize()?)?),
        false => None,
    };
    let (mut changed, mut code) = (Vec::new(), exit::OK);
    let say = |line: &str| {
        if !json {
            println!("{line}");
        }
    };
    for host in hosts.iter().filter(|host| host.has_role("xdis")) {
        let name = &host.name;
        let named = args.hosts.contains(name);
        if host.ssh.is_none() || !(named || args.hosts.is_empty()) {
            if named {
                say(&format!("{name}: this machine; restart the coordinator"));
            }
            continue;
        }
        let mut one = || -> Result<Vec<String>> {
            let machine = Machine::new(host, &hosts)?;
            let mut done = Vec::new();
            if !machine.has_program() {
                done.push(
                    "gets its program from the coordinator; restart that to update it".to_owned(),
                );
            } else if args.rollback {
                let installed = machine.roll_back()?;
                done.push(format!("{} is the one of before again", installed.path));
                changed.push(name.clone());
            } else {
                let platform = machine.platform()?;
                ensure!(
                    args.from.is_some() || platform == deploy::platform(),
                    "it runs {platform}, and this xdis2 is for {}; name a program for it with \
                     --from",
                    deploy::platform()
                );
                let installed = machine.install(from)?;
                if installed.changed {
                    done.push(format!("{} is replaced", installed.path));
                    changed.push(name.clone());
                } else {
                    done.push("up to date".to_owned());
                }
            }
            // Only a runtime that `runtime push` or `fleet add` put there.
            if let Some(ours) = &bundle
                && let Some(theirs) = machine.runtime()?
                && theirs != *ours
            {
                crate::runtime::push_to(&env.config.tools, &machine, None, None)?;
                done.push(format!("the runtime is {ours} now"));
                if changed.last() != Some(name) {
                    changed.push(name.clone());
                }
            }
            Ok(done)
        };
        match one() {
            Ok(done) => say(&format!("{name}: {}", done.join("; "))),
            Err(error) => {
                eprintln!("xdis2: {name}: {error:#}");
                code = exit::PARTIAL;
            }
        }
    }
    Ok((changed, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_follow_what_the_machine_has() {
        let found = |threads, memory_mib, disks: &[(u64, &str)]| Resources {
            threads,
            memory_mib,
            disks: disks
                .iter()
                .map(|(free, path)| (Some(*free), (*path).to_owned()))
                .collect(),
        };
        let big = propose(&found(32, 65536, &[(500 << 10, "/home/me")]));
        assert_eq!((big.slots, big.min_free_mib), (5, 8192));
        assert_eq!(big.scratch, "~/.cache");
        // Memory is the limit, and the home folder is nearly full.
        let small = propose(&found(
            16,
            12000,
            &[(9 << 10, "/home/me"), (20 << 10, "/"), (900 << 10, "/fast")],
        ));
        assert_eq!((small.slots, small.min_free_mib), (2, 2048));
        assert_eq!(small.scratch, "/fast");
        assert_eq!(propose(&found(2, 2000, &[])).slots, 1);
        // Another disk does not take the place of a home folder whose space is not known.
        let mut unknown = found(8, 16000, &[(0, "/home/me"), (38, "/stick")]);
        unknown.disks[0].0 = None;
        assert_eq!(propose(&unknown).scratch, "~/.cache");
    }
}
