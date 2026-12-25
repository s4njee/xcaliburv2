//! The local xv server through its public CLI and private control channel.

use std::collections::HashMap;
use std::io::{self, Write};
use std::process::Stdio;

use serde::Deserialize;
pub use xv_ctl::{Device, PendingPairing};

use crate::machines::{check, checked, lines, xv};
use crate::session::Pin;

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Unknown,
    Off,
    On(Box<xv_ctl::ServerStatus>),
}

impl Status {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Unknown => "Sharing status unknown",
            Self::Off => "Sharing off",
            Self::On(server) if server.paused_until.is_some() => "Sharing paused",
            Self::On(server) if server.viewer.is_some() => "Sharing on · 1 viewer",
            Self::On(_) => "Sharing on · nobody connected",
        }
    }

    pub fn pending(&self) -> Option<&PendingPairing> {
        match self {
            Self::On(server) => server.pending.as_ref(),
            _ => None,
        }
    }
}

pub fn status() -> io::Result<Status> {
    let output = xv(&["server", "status", "--json"])?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        if error.contains("no xv server is running") {
            return Ok(Status::Off);
        }
    }
    let status = serde_json::from_slice(&check(output)?).map_err(io::Error::other)?;
    Ok(Status::On(Box::new(status)))
}

pub fn devices() -> io::Result<Vec<Device>> {
    lines(&checked(&["server", "devices", "--json"])?)
}

pub fn last_used() -> io::Result<HashMap<String, u64>> {
    #[derive(Deserialize)]
    struct Entry {
        fingerprint: String,
        started: u64,
    }
    let mut used = HashMap::<String, u64>::new();
    for entry in lines::<Entry>(&checked(&["server", "log", "--json"])?)? {
        let previous = used.entry(entry.fingerprint).or_default();
        *previous = (*previous).max(entry.started);
    }
    Ok(used)
}

pub fn allow_pending(fingerprint: &str, pin: Pin) -> io::Result<()> {
    let mut child = crate::xv_command()
        .args(["server", "pair", "--stdin", "--fingerprint", fingerprint])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let result = {
        let mut stdin = child.stdin.take().expect("piped input");
        writeln!(stdin, "{}", pin.as_str())
    };
    let output = child.wait_with_output()?;
    check(output).map(drop)?;
    result
}

pub fn refuse_pending(fingerprint: &str) -> io::Result<()> {
    checked(&["server", "refuse", "--fingerprint", fingerprint]).map(drop)
}

pub fn grant(fingerprint: &str, permission: &str, enabled: bool) -> io::Result<()> {
    let action = if enabled { "allow" } else { "deny" };
    let output = checked(&["server", action, "--", fingerprint, permission])?;
    let message = String::from_utf8_lossy(&output);
    if let Some((_, reason)) = message.split_once(". This server does not offer ") {
        return Err(io::Error::other(format!(
            "This server does not offer {}",
            reason.trim()
        )));
    }
    Ok(())
}

pub fn revoke(fingerprint: &str) -> io::Result<()> {
    checked(&["server", "revoke", "--", fingerprint]).map(drop)
}

pub fn kick() -> io::Result<()> {
    checked(&["server", "kick"]).map(drop)
}

pub fn invite(minutes: u16) -> io::Result<Pin> {
    let duration = format!("{minutes}m");
    let result = checked(&["server", "invite", "--for", &duration, "--view-only"])?;
    let result = String::from_utf8_lossy(&result);
    result
        .strip_prefix("PIN ")
        .and_then(|line| line.split_once(','))
        .and_then(|(pin, _)| Pin::try_from(pin.to_owned()).ok())
        .ok_or_else(|| io::Error::other("xv returned an invalid invitation"))
}

pub fn withdraw_invite() -> io::Result<()> {
    checked(&["server", "invite", "--cancel"]).map(drop)
}

pub fn start() -> io::Result<()> {
    checked(&["server", "start"]).map(drop)
}

pub fn stop() -> io::Result<()> {
    checked(&["server", "stop"]).map(drop)
}

pub fn pause() -> io::Result<()> {
    checked(&["server", "pause", "--for", "1h"]).map(drop)
}

pub fn resume() -> io::Result<()> {
    checked(&["server", "resume"]).map(drop)
}

pub fn log_path() -> io::Result<std::path::PathBuf> {
    let path =
        String::from_utf8(checked(&["server", "log", "--path"])?).map_err(io::Error::other)?;
    Ok(std::path::PathBuf::from(
        path.trim_end_matches(['\r', '\n']),
    ))
}

pub fn sign_in() -> io::Result<bool> {
    #[derive(Deserialize)]
    struct Agent {
        installed: bool,
    }
    let data = checked(&["server", "agent", "status", "--json"])?;
    serde_json::from_slice::<Agent>(&data)
        .map(|agent| agent.installed)
        .map_err(io::Error::other)
}

pub fn set_sign_in(installed: bool) -> io::Result<()> {
    let verb = if installed { "install" } else { "uninstall" };
    checked(&["server", "agent", verb]).map(drop)
}

pub fn events() -> io::Result<crate::json_process::JsonProcess<xv_ctl::ServerStatus>> {
    crate::json_process::JsonProcess::start(&["server", "events", "--json"])
}
