//! `xq hosts` (plan.md QG-4): the machines that jobs may run on, and which get no new ones.

use std::time::{Duration, Instant};

use clap::Subcommand;
use x_term::{Role, exit};

use crate::proto::{HostLoad, Request, Response};
use crate::queue::Queue;
use crate::{Out, Outcome, ask, unexpected};

/// How long to wait for machines that do not answer.
const PATIENCE: Duration = Duration::from_secs(12);

#[derive(Subcommand, Debug)]
pub(crate) enum HostCommand {
    /// Start no new jobs there; those it runs go on
    Drain { name: String },
    /// Start jobs there again
    Resume { name: String },
}

pub(crate) fn run(paths: &Queue, out: &Out, json: bool, action: Option<HostCommand>) -> Outcome {
    if let Some(action) = action {
        let (name, drain) = match action {
            HostCommand::Drain { name } => (name, true),
            HostCommand::Resume { name } => (name, false),
        };
        return crate::done(out, ask(paths, &Request::DrainHost { name, drain })?);
    }
    let began = Instant::now();
    let hosts = loop {
        let hosts = match ask(paths, &Request::Hosts)? {
            Response::Hosts { hosts } => hosts,
            other => return Err(unexpected(other)),
        };
        if !hosts.iter().any(|h| h.asking) || began.elapsed() > PATIENCE {
            break hosts;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    if json {
        println!("{}", serde_json::json!(hosts));
        return Ok(exit::OK);
    }
    if hosts.is_empty() {
        out.say("no hosts: ~/.config/xcalibur/hosts.toml names them (xdis hosts init writes one)");
        return Ok(exit::OK);
    }
    let rows = hosts.iter().map(row).collect();
    let header = ["HOST", "STATE", "JOBS", "RESERVED", "LOAD", "TEMP"];
    print!("{}", crate::table(out, &header, rows));
    Ok(exit::OK)
}

fn row(host: &HostLoad) -> Vec<(Role, String)> {
    let state = match (host.drained, host.up) {
        (true, _) => (Role::Warning, "drained"),
        _ if host.here => (Role::Done, "this machine"),
        (_, Some(true)) => (Role::Done, "up"),
        (_, Some(false)) => (Role::Error, "no answer"),
        (_, None) => (Role::Muted, "-"),
    };
    let or = |text: Option<String>| text.unwrap_or_else(|| "-".into());
    let taken = (!host.taken.is_empty()).then(|| host.taken.describe());
    vec![
        (Role::Strong, host.name.clone()),
        (state.0, state.1.into()),
        (Role::Time, format!("{}/{}", host.running, host.slots)),
        (Role::Muted, or(taken)),
        (
            Role::Muted,
            or(host.load.map(|n| format!("{:.0}%", n * 100.0))),
        ),
        (Role::Muted, or(host.temp.map(|n| format!("{n:.0}°C")))),
    ]
}
