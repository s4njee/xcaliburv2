use std::collections::HashSet;
use std::io::{self, IsTerminal, Write};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use x_hosts::{Hosts, ssh};
use x_link::EndpointId;

use crate::identity::{self, PublicIdentity};
use crate::settings::{self, Paths, Role};

struct Member {
    name: String,
    remote: Option<ssh::Ssh>,
    key: Result<EndpointId>,
}

pub(crate) fn fleet(paths: &Paths, selector: &str) -> Result<()> {
    let hosts = Hosts::load()?.context("no hosts.toml found")?;
    let selector = if selector == "@all" { "all" } else { selector };
    let selected = hosts.select(selector)?;
    ensure!(
        selected.len() >= 2,
        "pairing needs at least two selected hosts"
    );
    ssh::write_host_options(&hosts)?;
    let scratch = tempfile::tempdir()?;
    let mut fleet = Vec::new();
    let mut keys = HashSet::new();
    for host in selected {
        let remote = (!host.is_local())
            .then(|| ssh::Ssh::for_host(scratch.path(), host))
            .transpose()?;
        let key = match &remote {
            Some(remote) => remote_identity(remote),
            None => identity::load(paths).map(|(_, public)| public.key),
        };
        if let Ok(key) = &key {
            ensure!(
                keys.insert(*key),
                "more than one selected host uses the same key ({:?})",
                host.name
            );
        }
        fleet.push(Member {
            name: host.name.clone(),
            remote,
            key,
        });
    }
    let mut failed = false;
    let mut added = Vec::new();
    for (i, left) in fleet.iter().enumerate() {
        for right in &fleet[i + 1..] {
            let result = match (&left.key, &right.key) {
                (Ok(left_key), Ok(right_key)) => {
                    let a = pin(paths, left, right, *right_key);
                    let b = pin(paths, right, left, *left_key);
                    match (a, b) {
                        (Ok(a), Ok(b)) => Ok(a || b),
                        (a, b) => Err(format!(
                            "{}: {}; {}: {}",
                            left.name,
                            pin_status(a),
                            right.name,
                            pin_status(b),
                        )),
                    }
                }
                (a, b) => Err(format!(
                    "{}: {}; {}: {}",
                    left.name,
                    identity_status(a),
                    right.name,
                    identity_status(b),
                )),
            };
            match result {
                Ok(new) => {
                    println!(
                        "{} <-> {}: {}",
                        left.name,
                        right.name,
                        if new { "added" } else { "already paired" },
                    );
                    if new {
                        added.extend([(left, right), (right, left)]);
                    }
                }
                Err(error) => {
                    failed = true;
                    eprintln!("{} <-> {}: failed ({error})", left.name, right.name);
                }
            }
        }
    }
    if !added.is_empty() && may_log_in()? {
        for (target, peer) in added {
            if let Err(error) = grant_login(paths, target, peer) {
                failed = true;
                eprintln!("{}: no login for {} ({error:#})", target.name, peer.name);
            }
        }
    }
    ensure!(!failed, "one or more pairs failed");
    Ok(())
}

fn remote_identity(remote: &ssh::Ssh) -> Result<EndpointId> {
    let response = run(remote, "xshd identity --json")?;
    let public: PublicIdentity =
        serde_json::from_slice(&response).context("invalid xshd identity response")?;
    Ok(public.key)
}

fn run(remote: &ssh::Ssh, script: &str) -> Result<Vec<u8>> {
    let base = remote.command(script);
    let output = Command::new(base.get_program())
        .args(["-o", "StrictHostKeyChecking=yes", "-o", "BatchMode=yes"])
        .args(base.get_args())
        .stdin(Stdio::null())
        .output()
        .context("start SSH pairing")?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

fn pin(paths: &Paths, target: &Member, peer: &Member, key: EndpointId) -> Result<bool> {
    let Some(remote) = &target.remote else {
        return settings::add_peer(&paths.config, &peer.name, key, Role::Owner, &[]);
    };
    let script = format!(
        "xshd peers add --role owner -- {} {}",
        ssh::sh_quote(&peer.name),
        ssh::sh_quote(&key.to_string()),
    );
    match run(remote, &script)?.trim_ascii() {
        b"added" => Ok(true),
        b"already paired" => Ok(false),
        _ => bail!("invalid xshd pairing response"),
    }
}

/// Copying files never needs this, so the answer to nothing at all is no.
fn may_log_in() -> Result<bool> {
    if !io::stdin().is_terminal() {
        println!("No host may log in to another yet. Allow it with: xshd peers grant NAME login");
        return Ok(false);
    }
    print!("May the newly paired hosts log in to each other and run commands? [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

fn grant_login(paths: &Paths, target: &Member, peer: &Member) -> Result<()> {
    match &target.remote {
        Some(remote) => {
            let script = format!("xshd peers grant -- {} login", ssh::sh_quote(&peer.name));
            run(remote, &script)?;
        }
        None => {
            settings::set_grant(&paths.config, &peer.name, "login", true)?;
        }
    }
    println!("{} may log in to {}", peer.name, target.name);
    Ok(())
}

fn pin_status(status: Result<bool>) -> String {
    match status {
        Ok(true) => "added".into(),
        Ok(false) => "already paired".into(),
        Err(error) => format!("{error:#}"),
    }
}

fn identity_status(status: &Result<EndpointId>) -> String {
    match status {
        Ok(_) => "identity read".into(),
        Err(error) => format!("{error:#}"),
    }
}
