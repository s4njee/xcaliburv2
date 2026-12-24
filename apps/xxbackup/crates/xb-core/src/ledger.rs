//! Records of what `prune` may delete (format specification §8). They are
//! written once. A ledger that names the commit of a snapshot makes other
//! commands treat the snapshot as gone, and `prune` deletes it later.

use crate::job::{Error, Result};
use crate::repository::Repository;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io;
use std::time::Duration;
use xb_format::snapshot::{SnapshotId, random_id};

pub const PREFIX: &str = "pending-deletes/";
/// How long objects stay after they were found to be of no use.
pub const GRACE: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub path: String,
    /// BLAKE3 of the stored bytes.
    pub b3: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ledger {
    format: u8,
    repo_id: String,
    prune_id: String,
    time: String,
    delete_after: String,
    pub objects: Vec<Candidate>,
}

impl Ledger {
    /// Record candidates for a time after `grace`.
    /// `now` is the time in the storage.
    pub fn write(
        repo: &Repository,
        objects: Vec<Candidate>,
        now: Timestamp,
        grace: Duration,
    ) -> Result<Self> {
        let delete_after = now
            .checked_add(grace)
            .map_err(|_| Error::invalid_request("the grace period is too long"))?;
        let ledger = Self {
            format: 1,
            repo_id: repo.config().repo_id.clone(),
            prune_id: random_id()?,
            time: utc(now),
            delete_after: utc(delete_after),
            objects,
        };
        ledger.check(&ledger.prune_id, repo)?;
        let name = Self::name(&ledger.prune_id);
        repo.put_record(&name, &ledger)?;
        Ok(ledger)
    }

    fn name(id: &str) -> String {
        format!("{PREFIX}{id}.json")
    }

    /// Where the ledger of this name is.
    pub fn key(repo: &Repository, name: &str) -> String {
        format!("{}{}", Self::name(name), repo.config().age_suffix())
    }

    pub fn id(&self) -> &str {
        &self.prune_id
    }

    /// The names of all ledgers.
    pub fn names(repo: &Repository) -> io::Result<Vec<String>> {
        let suffix = format!(".json{}", repo.config().age_suffix());
        let keys = repo.store().list(PREFIX)?;
        Ok(keys
            .iter()
            .filter_map(|key| key.strip_prefix(PREFIX)?.strip_suffix(&suffix))
            .map(str::to_owned)
            .collect())
    }

    pub fn read(repo: &Repository, name: &str) -> Result<Self> {
        let damaged = |error: io::Error| {
            Error::corrupt(format!("the record {PREFIX}{name} is damaged: {error}"))
        };
        let ledger: Self = match repo.read_record(&Self::name(name)) {
            Err(error) if error.kind() == io::ErrorKind::InvalidData => return Err(damaged(error)),
            other => other?,
        };
        ledger.check(name, repo).map_err(damaged)?;
        Ok(ledger)
    }

    fn check(&self, name: &str, repo: &Repository) -> io::Result<()> {
        let paths: HashSet<_> = self.objects.iter().map(|object| &object.path).collect();
        // Nothing else is ever deleted.
        let safe = |path: &str| {
            ["parts/", "snapshots/", "locks/", PREFIX]
                .iter()
                .any(|start| path.starts_with(start))
        };
        if self.format == 1
            && self.repo_id == repo.config().repo_id
            && self.prune_id == name
            && self.delete_after.parse::<Timestamp>().is_ok()
            && !self.objects.is_empty()
            && paths.len() == self.objects.len()
            && paths.iter().all(|path| safe(path))
        {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid content",
            ))
        }
    }

    /// When the objects may go.
    pub fn due(&self) -> Timestamp {
        self.delete_after
            .parse()
            .expect("the time was checked when this was read")
    }

    /// The snapshots whose commits it names.
    pub fn snapshots(&self, repo: &Repository) -> Vec<SnapshotId> {
        self.objects
            .iter()
            .filter_map(|object| {
                let id = object
                    .path
                    .strip_prefix("snapshots/")?
                    .split_once('/')?
                    .0
                    .parse()
                    .ok()?;
                (repo.commit_key(&id) == object.path).then_some(id)
            })
            .collect()
    }
}

fn utc(time: Timestamp) -> String {
    time.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// The stored digest of an object.
pub fn digest(repo: &Repository, path: &str) -> io::Result<String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(repo.store().get(path)?)?;
    Ok(hasher.finalize().to_hex().to_string())
}

/// Make commands treat these snapshots as gone.
pub fn forget(repo: &Repository, ids: &[SnapshotId], now: Timestamp) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let objects = ids
        .iter()
        .map(|id| {
            let path = repo.commit_key(id);
            Ok(Candidate {
                b3: digest(repo, &path)?,
                path,
            })
        })
        .collect::<io::Result<_>>()?;
    Ledger::write(repo, objects, now, GRACE).map(drop)
}
