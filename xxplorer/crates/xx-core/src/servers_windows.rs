//! Windows history for successful connections. Parsing never opens a remote path.

use super::{LIMIT, has_password};
use crate::{dirs, windows_path, windows_state as state};
use std::{
    collections::HashSet,
    io,
    path::{Component, Path, PathBuf, Prefix},
};
use toml_edit::{ArrayOfTables, Item, Table, value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RememberedServer {
    address: String,
    unc: Option<PathBuf>,
}

impl RememberedServer {
    /// The request URI and the resulting native locator are separate values. A
    /// locator is not permission to reconnect or to resolve anything while loading.
    pub fn new(address: &str, unc: Option<PathBuf>) -> io::Result<Self> {
        let address = address.trim();
        let (scheme, tail) = address.split_once("://").ok_or_else(invalid)?;
        let authority = tail.split('/').next().unwrap_or_default();
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        if !["smb", "nfs", "sftp"]
            .iter()
            .any(|&kind| scheme.eq_ignore_ascii_case(kind))
            || host.is_empty()
            || authority.starts_with('@')
            || authority.matches('@').count() > 1
            || address.contains(['\\', '?', '#'])
            || address.chars().any(|c| c.is_control() || c.is_whitespace())
            || has_password(address)
        {
            return Err(invalid());
        }
        if let Some(path) = &unc {
            if !scheme.eq_ignore_ascii_case("smb") || !is_unc(path) {
                return Err(invalid());
            }
            windows_path::validate_persisted_path(path)?;
        }
        Ok(Self {
            address: address.to_owned(),
            unc,
        })
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn unc(&self) -> Option<&Path> {
        self.unc.as_deref()
    }
}

fn is_unc(path: &Path) -> bool {
    matches!(path.components().next(), Some(Component::Prefix(prefix))
        if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)))
}

#[derive(Clone, Debug)]
pub struct RecentServers {
    file: PathBuf,
    entries: Vec<RememberedServer>,
}

impl RecentServers {
    pub fn open_in(state_dir: &Path) -> io::Result<Self> {
        let file = state_dir.join("servers.windows-v1.toml");
        let entries = read(&file)?;
        Ok(Self { file, entries })
    }

    pub fn open_default() -> io::Result<Self> {
        Self::open_in(&dirs::windows::local_app_dir()?)
    }

    pub fn entries(&self) -> &[RememberedServer] {
        &self.entries
    }

    /// Newest first.
    pub fn addresses(&self) -> Vec<&str> {
        self.entries.iter().map(RememberedServer::address).collect()
    }

    /// As [`Self::record`], without the folder. False for an address that can't be kept.
    pub fn record_address(&mut self, address: &str) -> bool {
        RememberedServer::new(address.trim(), None)
            .map(|server| self.record(server))
            .is_ok()
    }

    /// Read `file`, which is [`super::default_file`]; one that can't be read is empty, and
    /// [`Self::save`] leaves it alone.
    pub fn load(file: PathBuf) -> Self {
        let entries = read(&file).unwrap_or_default();
        Self { file, entries }
    }

    pub fn record(&mut self, server: RememberedServer) {
        self.entries.retain(|known| known.address != server.address);
        self.entries.insert(0, server);
        self.entries.truncate(LIMIT);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn save(&self) -> io::Result<()> {
        read(&self.file)?;
        let mut rows = ArrayOfTables::new();
        for entry in &self.entries {
            let mut row = Table::new();
            row.insert("address", value(entry.address()));
            if let Some(path) = entry.unc() {
                row.insert("unc", value(state::encode_path(path)?));
            }
            rows.push(row);
        }
        let mut doc = state::new_toml();
        doc.insert("server", Item::ArrayOfTables(rows));
        state::replace(&self.file, &doc.to_string())
    }
}

fn read(file: &Path) -> io::Result<Vec<RememberedServer>> {
    let Some(doc) = state::read_toml(file)? else {
        return Ok(Vec::new());
    };
    if doc
        .iter()
        .any(|(key, _)| !matches!(key, "path_format" | "server"))
    {
        return Err(invalid());
    }
    let Some(rows) = doc.get("server") else {
        return Ok(Vec::new());
    };
    let rows = rows.as_array_of_tables().ok_or_else(invalid)?;
    if rows.len() > LIMIT {
        return Err(invalid());
    }
    let mut seen = HashSet::new();
    rows.iter()
        .map(|row| {
            if row.iter().any(|(key, _)| !matches!(key, "address" | "unc")) {
                return Err(invalid());
            }
            let address = row
                .get("address")
                .and_then(Item::as_str)
                .ok_or_else(invalid)?;
            let unc = row
                .get("unc")
                .map(|field| state::decode_path(field.as_str().ok_or_else(invalid)?))
                .transpose()?;
            let server = RememberedServer::new(address, unc).map_err(|_| invalid())?;
            if !seen.insert(server.address.clone()) {
                return Err(invalid());
            }
            Ok(server)
        })
        .collect()
}

fn invalid() -> io::Error {
    state::invalid("Invalid Windows remembered server")
}
