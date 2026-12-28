//! The settings view of xv's public, comment-preserving config commands.

use std::{collections::BTreeMap, io, path::PathBuf};

use serde::Deserialize;
pub use serde_json::Value;
pub use xv_ctl::shortcuts::SHORTCUTS;

use crate::machines::checked;

#[derive(Debug, Deserialize, PartialEq)]
pub struct Field {
    pub value: Value,
    pub source: String,
    pub overridden: bool,
    pub editable: bool,
}

pub type Snapshot = BTreeMap<String, Field>;

pub fn path() -> io::Result<PathBuf> {
    serde_json::from_slice(&checked(&["config", "path"])?).map_err(io::Error::other)
}

pub fn show(host: Option<&str>) -> io::Result<Snapshot> {
    let mut args = scope(host);
    args.push("show");
    serde_json::from_slice(&checked(&args)?).map_err(io::Error::other)
}

pub fn change(host: Option<&str>, key: &str, value: Option<&str>) -> io::Result<()> {
    let mut args = scope(host);
    match value {
        Some(value) => args.extend(["set", "--", key, value]),
        None => args.extend(["reset", "--", key]),
    }
    checked(&args).map(drop)
}

fn scope(host: Option<&str>) -> Vec<&str> {
    let mut args = vec!["config"];
    if let Some(host) = host {
        args.extend(["--host", host]);
    }
    args
}
