//! Find, filter and group snapshots (RES-1), and choose the parent of the
//! next one (BAK-12).

use crate::job::{Error, ErrorKind, JobPath, Result};
use crate::ledger::Ledger;
use crate::parallel;
use crate::repository::{Caches, Repository};
use crate::sqlite;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::Path;
use xb_format::snapshot::{Snapshot, SnapshotId, Store};

const SCHEMA_VERSION: i64 = 2;
/// How much of the random part of an ID people see.
const SHORT: usize = 8;

/// A snapshot without its list of parts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Summary {
    pub id: String,
    /// RFC 3339 in UTC.
    pub time: String,
    pub host: String,
    pub user: String,
    pub paths: Vec<JobPath>,
    pub tags: Vec<String>,
    pub description: String,
    pub parent: Option<String>,
    pub program: String,
    pub standalone: bool,
    pub entries: u64,
    pub files: u64,
    pub bytes: u64,
}

impl From<&Snapshot> for Summary {
    fn from(snapshot: &Snapshot) -> Self {
        let mut tags = snapshot.tags.clone();
        tags.sort();
        Self {
            id: snapshot.snapshot_id.as_str().to_owned(),
            time: snapshot.time.clone(),
            host: snapshot.host.clone(),
            user: snapshot.user.clone(),
            paths: snapshot
                .paths
                .iter()
                .map(|path| path.0.clone().into())
                .collect(),
            tags,
            description: snapshot.description.clone(),
            parent: snapshot
                .parent
                .as_ref()
                .map(|parent| parent.as_str().to_owned()),
            program: snapshot.program.clone(),
            standalone: snapshot.standalone,
            entries: snapshot.stats.entries,
            files: snapshot.stats.files,
            bytes: snapshot.stats.bytes,
        }
    }
}

impl Summary {
    /// The first digits of the random part, enough to tell snapshots apart.
    pub fn short_id(&self) -> &str {
        let random = self.id.split_once('-').map_or("", |(_, random)| random);
        random.get(..SHORT).unwrap_or(random)
    }

    pub fn instant(&self) -> jiff::Timestamp {
        self.time.parse().unwrap_or(jiff::Timestamp::UNIX_EPOCH)
    }

    /// Whether `id` is the start of the ID or of its random part.
    fn is_named(&self, id: &str) -> bool {
        self.id.starts_with(id)
            || self
                .id
                .split_once('-')
                .is_some_and(|(_, random)| random.starts_with(id))
    }
}

/// Which snapshots to take. Empty fields allow all.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Filter {
    /// Any of these hosts.
    pub hosts: Vec<String>,
    /// Any of these sets of tags, each in full. An empty set is a snapshot
    /// without tags.
    pub tags: Vec<Vec<String>>,
    /// All of these paths, as they were given to the backup.
    pub paths: Vec<JobPath>,
    /// Not before this time, in seconds since 1970.
    pub after: Option<i64>,
    /// Not after this time.
    pub before: Option<i64>,
}

impl Filter {
    pub fn matches(&self, snapshot: &Summary) -> bool {
        let time = snapshot.instant().as_second();
        (self.hosts.is_empty() || self.hosts.contains(&snapshot.host))
            && (self.tags.is_empty()
                || self.tags.iter().any(|set| {
                    if set.iter().all(String::is_empty) {
                        snapshot.tags.is_empty()
                    } else {
                        set.iter().all(|tag| snapshot.tags.contains(tag))
                    }
                }))
            && self.paths.iter().all(|path| snapshot.paths.contains(path))
            && self.after.is_none_or(|after| time >= after)
            && self.before.is_none_or(|before| time <= before)
    }
}

/// What snapshots have in common to belong together.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupBy {
    pub host: bool,
    pub paths: bool,
    pub tags: bool,
}

impl Default for GroupBy {
    fn default() -> Self {
        Self {
            host: true,
            paths: true,
            tags: false,
        }
    }
}

impl std::str::FromStr for GroupBy {
    type Err = String;
    fn from_str(text: &str) -> std::result::Result<Self, String> {
        let mut by = Self {
            host: false,
            paths: false,
            tags: false,
        };
        for field in text.split(',').filter(|field| !field.is_empty()) {
            match field {
                "host" | "hosts" => by.host = true,
                "path" | "paths" => by.paths = true,
                "tag" | "tags" => by.tags = true,
                _ => return Err(format!("{field:?} is not host, paths or tags")),
            }
        }
        Ok(by)
    }
}

/// The values that the members of a group share. `None` was not looked at.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Group {
    pub host: Option<String>,
    #[serde(serialize_with = "paths")]
    pub paths: Option<Vec<std::path::PathBuf>>,
    pub tags: Option<Vec<String>>,
}

fn paths<S: serde::Serializer>(
    paths: &Option<Vec<std::path::PathBuf>>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    let paths = paths
        .as_ref()
        .map(|paths| paths.iter().cloned().map(JobPath).collect::<Vec<_>>());
    paths.serialize(serializer)
}

impl GroupBy {
    pub fn key(self, snapshot: &Summary) -> Group {
        let sorted = || {
            let mut paths: Vec<_> = snapshot.paths.iter().map(|path| path.0.clone()).collect();
            paths.sort();
            paths
        };
        Group {
            host: self.host.then(|| snapshot.host.clone()),
            paths: self.paths.then(sorted),
            tags: self.tags.then(|| {
                let mut tags = snapshot.tags.clone();
                tags.sort();
                tags
            }),
        }
    }

    /// Groups in the order of their keys, each with its snapshots by age.
    pub fn split(self, snapshots: Vec<Summary>) -> Vec<(Group, Vec<Summary>)> {
        let mut groups: BTreeMap<Group, Vec<Summary>> = BTreeMap::new();
        for snapshot in snapshots {
            groups
                .entry(self.key(&snapshot))
                .or_default()
                .push(snapshot);
        }
        groups.into_iter().collect()
    }
}

/// Keep the `count` newest of each group, in the order they came.
pub fn latest(snapshots: Vec<Summary>, by: GroupBy, count: usize) -> Vec<Summary> {
    let mut seen: BTreeMap<Group, usize> = BTreeMap::new();
    let mut kept: Vec<_> = snapshots
        .into_iter()
        .rev()
        .filter(|snapshot| {
            let n = seen.entry(by.key(snapshot)).or_default();
            *n += 1;
            *n <= count
        })
        .collect();
    kept.reverse();
    kept
}

/// The snapshot that a new one follows: the newest of the same group that is
/// not newer than it, as in restic.
pub fn parent<'a>(snapshots: &'a [Summary], next: &Summary, by: GroupBy) -> Option<&'a Summary> {
    let key = by.key(next);
    snapshots
        .iter()
        .filter(|snapshot| by.key(snapshot) == key && snapshot.instant() <= next.instant())
        // The last of those from the same second.
        .max_by_key(|snapshot| snapshot.instant())
}

/// Find the snapshot that `name` means: `latest`, or the start of an ID or
/// of its random part.
pub fn resolve<'a>(snapshots: &'a [Summary], name: &str) -> Result<&'a Summary> {
    if name == "latest" {
        return snapshots
            .last()
            .ok_or_else(|| Error::no_such_member("there is no snapshot that fits"));
    }
    let mut found = snapshots.iter().filter(|snapshot| snapshot.is_named(name));
    match (found.next(), found.next()) {
        _ if name.len() < 4 => Err(Error::invalid_request(format!(
            "{name:?} is too short for a snapshot ID"
        ))),
        (Some(only), None) => Ok(only),
        (None, _) => Err(Error::no_such_member(format!(
            "there is no snapshot {name:?}"
        ))),
        _ => Err(Error::invalid_request(format!(
            "{name:?} could be more than one snapshot"
        ))),
    }
}

/// Read a point in time: RFC 3339, or a local date with or without a time.
pub fn parse_time(text: &str) -> Result<jiff::Timestamp> {
    if let Ok(time) = text.parse::<jiff::Timestamp>() {
        return Ok(time);
    }
    text.parse::<jiff::civil::DateTime>()
        .and_then(|time| time.to_zoned(jiff::tz::TimeZone::system()))
        .map(|time| time.timestamp())
        .map_err(|_| Error::invalid_request(format!("{text:?} is not a date or time")))
}

/// Every committed snapshot that was not forgotten, oldest first. Summaries
/// come from a local catalog, so only what it does not know is read.
pub fn list(repo: &Repository, caches: Option<&Caches>) -> Result<Vec<Summary>> {
    let mut snapshots = match caches.map(|caches| catalog(repo, &caches.catalog())) {
        Some(Ok(snapshots)) => snapshots,
        // A catalog that does not work is no reason to fail.
        Some(Err(error)) if matches!(error.kind(), ErrorKind::Corrupt { .. }) => return Err(error),
        _ => {
            let mut forgotten = HashSet::new();
            for name in Ledger::names(repo)? {
                forgotten.extend(Ledger::read(repo, &name)?.snapshots(repo));
            }
            let snapshots = repo.snapshots()?;
            let left = snapshots
                .iter()
                .filter(|snapshot| !forgotten.contains(&snapshot.snapshot_id));
            left.map(Summary::from).collect()
        }
    };
    sort(&mut snapshots);
    Ok(snapshots)
}

/// Which snapshots have another version with the same content, as `prune` makes
/// when it packs parts again: the ID of the old one, and that of the new one.
/// The next prune retires the old one.
pub(crate) fn replaced(snapshots: &[Summary]) -> HashMap<String, String> {
    let mut starts: HashMap<&str, Vec<&Summary>> = HashMap::new();
    for snapshot in snapshots {
        let end = snapshot.id.len().checked_sub(8);
        if let Some(start) = end.and_then(|end| snapshot.id.get(..end)) {
            starts.entry(start).or_default().push(snapshot);
        }
    }
    let content = |it: &Summary| (it.entries, it.files, it.bytes);
    let mut replaced = HashMap::new();
    for old in snapshots {
        let Ok(id) = old.id.parse::<SnapshotId>() else {
            continue;
        };
        let new = starts.get(id.successor_prefix().as_str());
        let new = new.into_iter().flatten().find(|new| {
            new.id != old.id
                && (&new.time, &new.host, &new.paths) == (&old.time, &old.host, &old.paths)
                && content(new) == content(old)
        });
        if let Some(new) = new {
            replaced.insert(old.id.clone(), new.id.clone());
        }
    }
    replaced
}

/// Oldest first, the one order of snapshots for `latest`, for parents and for the rules of `forget`.
///
/// Backups take care that no two have the same second. Where two have it all the same, such as from
/// before they did, a snapshot comes after its parent. One that replaces another has its time and
/// comes after it, so that `latest` is the repaired one.
pub fn sort(snapshots: &mut [Summary]) {
    let marks: HashSet<String> = snapshots
        .iter()
        .filter_map(|snapshot| Some(snapshot.id.parse::<SnapshotId>().ok()?.successor_prefix()))
        .collect();
    // Only the parents of the same second matter.
    let parents: HashMap<&str, &str> = snapshots
        .iter()
        .filter_map(|snapshot| Some((&*snapshot.id, snapshot.parent.as_deref()?)))
        .collect();
    let second = |id: &str| id.split_once('-').map(|(time, _)| time.to_owned());
    let mut keys: HashMap<String, _> = HashMap::with_capacity(snapshots.len());
    for snapshot in snapshots.iter() {
        let id = &snapshot.id;
        let mark = id.len().checked_sub(8).and_then(|end| id.get(..end));
        let replaces = mark.is_some_and(|mark| marks.contains(mark));
        // What a repository says about parents may be made up, so the way back has an end.
        let ancestors = std::iter::successors(Some(&**id), |id| {
            let parent = *parents.get(id)?;
            (second(parent) == second(id)).then_some(parent)
        });
        let depth = ancestors.take(1000).count();
        keys.insert(id.clone(), (snapshot.instant(), depth, replaces));
    }
    snapshots.sort_by_cached_key(|snapshot| (keys.get(&snapshot.id).copied(), snapshot.id.clone()));
}

fn catalog(repo: &Repository, path: &Path) -> Result<Vec<Summary>> {
    let failed = |error| Error::from(sqlite::failed(error));
    let mut db = sqlite::open(path, |db| {
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version != SCHEMA_VERSION {
            db.execute_batch(&format!(
                "DROP TABLE IF EXISTS snapshots;
                 CREATE TABLE snapshots (id TEXT PRIMARY KEY, summary TEXT NOT NULL) WITHOUT ROWID;
                 DROP TABLE IF EXISTS ledgers;
                 CREATE TABLE ledgers (name TEXT PRIMARY KEY, forgotten TEXT NOT NULL) WITHOUT ROWID;
                 PRAGMA user_version = {SCHEMA_VERSION}"
            ))?;
        }
        Ok(db)
    })?;
    // In this order: `prune` deletes a ledger after the snapshots it names.
    let mut present: HashSet<String> = repo.store().snapshot_names()?.into_iter().collect();
    let ledgers = Ledger::names(repo)?;
    let transaction = db.transaction().map_err(failed)?;
    for id in forgotten(repo, &transaction, &ledgers)? {
        present.remove(&id);
    }
    let mut snapshots = Vec::with_capacity(present.len());
    let mut gone = Vec::new();
    {
        let mut statement = transaction
            .prepare("SELECT id, summary FROM snapshots")
            .map_err(failed)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(failed)?;
        for row in rows {
            let (id, summary) = row.map_err(failed)?;
            match serde_json::from_str::<Summary>(&summary) {
                Ok(summary) if present.contains(&id) => snapshots.push(summary),
                _ => gone.push(id),
            }
        }
    }
    for id in gone {
        transaction
            .execute("DELETE FROM snapshots WHERE id = ?1", [id])
            .map_err(failed)?;
    }
    let known: HashSet<String> = snapshots.iter().map(|known| known.id.clone()).collect();
    // What is not an ID is not a snapshot.
    let new: Vec<SnapshotId> = present
        .difference(&known)
        .filter_map(|name| name.parse().ok())
        .collect();
    let read = parallel::map(&new, |id| {
        let snapshot = repo.snapshot(id).map_err(damaged(id.as_str()))?;
        Ok::<_, Error>(snapshot.as_ref().map(Summary::from))
    });
    for summary in read {
        // Without a commit it is not finished.
        let Some(summary) = summary? else { continue };
        transaction
            .execute(
                "INSERT OR REPLACE INTO snapshots VALUES (?1, ?2)",
                params![summary.id, serde_json::to_string(&summary)?],
            )
            .map_err(failed)?;
        snapshots.push(summary);
    }
    transaction.commit().map_err(failed)?;
    Ok(snapshots)
}

/// The snapshots that the ledgers name. Those are remembered as well.
fn forgotten(
    repo: &Repository,
    db: &rusqlite::Transaction<'_>,
    ledgers: &[String],
) -> Result<HashSet<String>> {
    let failed = |error| Error::from(sqlite::failed(error));
    let mut known: BTreeMap<String, String> = db
        .prepare("SELECT name, forgotten FROM ledgers")
        .and_then(|mut statement| {
            statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect()
        })
        .map_err(failed)?;
    let mut all = HashSet::new();
    for name in ledgers {
        let ids: Vec<String> = match known.remove(name) {
            Some(ids) => serde_json::from_str(&ids)?,
            None => {
                let ids: Vec<_> = Ledger::read(repo, name)?
                    .snapshots(repo)
                    .iter()
                    .map(|id| id.as_str().to_owned())
                    .collect();
                db.execute(
                    "INSERT INTO ledgers VALUES (?1, ?2)",
                    params![name, serde_json::to_string(&ids)?],
                )
                .map_err(failed)?;
                ids
            }
        };
        all.extend(ids);
    }
    for name in known.keys() {
        db.execute("DELETE FROM ledgers WHERE name = ?1", [name])
            .map_err(failed)?;
    }
    Ok(all)
}

fn damaged(name: &str) -> impl FnOnce(io::Error) -> Error + '_ {
    move |error| Error::corrupt(format!("the snapshot {name} is damaged: {error}"))
}
