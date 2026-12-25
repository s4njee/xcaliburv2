//! The repositories that somebody looks at (GUI-5). To open one takes about a
//! second, because of its password, so they stay open for a while.

use crate::config::{Result, access, failure};
use crate::manage;
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use xb_core::browse::{self, Catalog, Difference, Node, Query};
use xb_core::dump;
use xb_core::job::{Request, Silent};
use xb_core::restore::restore;
use xb_core::snapshots::{self, GroupBy, Summary};
use xb_format::snapshot::EntryType;
use xb_proto::{
    About, Change, Changes, EntryKind, FailureKind, FileEntry, Folder, Match, Matches, Name,
    Repository, RestorePreview, Snapshot, Version, Versions,
};

/// After this long without a question a repository is closed.
const IDLE: Duration = Duration::from_secs(10 * 60);
/// How long one question about versions may read snapshots.
const READING: Duration = Duration::from_secs(2);
/// While somebody types, new snapshots are looked for this often.
const LISTED: Duration = Duration::from_secs(10);
/// Files that a search shows.
const MATCHES: usize = 200;
/// Entries in one answer.
const PAGE: usize = 1000;
/// Their names, in bytes. A name that is not UTF-8 takes four times as much.
const NAMES: usize = 128 << 10;

struct Opened {
    settings: Repository,
    repository: xb_core::repository::Repository,
    catalog: Catalog,
    /// The oldest first.
    snapshots: Vec<Summary>,
    listed: Option<Instant>,
    used: Instant,
}

/// Each one answers one question after the other.
#[derive(Default)]
pub struct Browser(Mutex<HashMap<String, Arc<Mutex<Option<Opened>>>>>);

fn failed(error: xb_core::job::Error) -> xb_proto::Failure {
    failure(FailureKind::Other, error.message())
}

fn path(name: &Name) -> &Path {
    Path::new(OsStr::from_bytes(&name.0))
}

fn entry(node: &Node, name: &[u8], change: Option<Change>) -> FileEntry {
    let text = |name: &Option<xb_core::job::JobPath>, id: u32| match name {
        Some(name) => name.0.to_string_lossy().into_owned(),
        None => id.to_string(),
    };
    FileEntry {
        name: Name(name.to_vec()),
        kind: match node.kind {
            EntryType::File | EntryType::Hardlink => EntryKind::File,
            EntryType::Dir => EntryKind::Dir,
            EntryType::Symlink => EntryKind::Symlink,
            _ => EntryKind::Other,
        },
        size: node.size,
        mtime_ns: node.mtime_ns,
        mode: node.mode,
        user: text(&node.user, node.uid),
        group: text(&node.group, node.gid),
        b3: node.b3.map(hex::encode),
        target: node
            .target
            .as_ref()
            .map(|target| Name(target.0.as_os_str().as_bytes().to_vec())),
        change,
    }
}

fn told(summary: &Summary, previous: Option<String>) -> Snapshot {
    let paths = summary.paths.iter();
    Snapshot {
        id: summary.id.clone(),
        time: summary.time.clone(),
        host: summary.host.clone(),
        paths: paths
            .map(|path| Name(path.0.as_os_str().as_bytes().to_vec()))
            .collect(),
        tags: summary.tags.clone(),
        description: summary.description.clone(),
        files: summary.files,
        bytes: summary.bytes,
        previous,
    }
}

fn last(node: &Node) -> &[u8] {
    let name = node.path.0.file_name();
    name.map(OsStr::as_bytes).unwrap_or_default()
}

fn different(difference: &Difference) -> Change {
    match difference.change {
        browse::Change::Added => Change::Added,
        browse::Change::Removed => Change::Removed,
        browse::Change::Content | browse::Change::Type => Change::Modified,
        browse::Change::Metadata => Change::Metadata,
    }
}

impl Browser {
    fn with<T>(
        &self,
        settings: &Repository,
        work: impl FnOnce(&mut Opened) -> Result<T>,
    ) -> Result<T> {
        self.close_idle();
        let place = {
            let mut all = self.0.lock().unwrap();
            Arc::clone(all.entry(settings.name.clone()).or_default())
        };
        let mut place = place.lock().unwrap();
        if place.as_ref().is_some_and(|it| it.settings != *settings) {
            *place = None;
        }
        if place.is_none() {
            let access = access(settings);
            let repository = access
                .open(Path::new(&settings.url), &mut |_| Ok(None))
                .map_err(failed)?;
            let caches = access.caches(&repository).ok();
            let catalog = Catalog::open(caches.as_ref()).map_err(failed)?;
            *place = Some(Opened {
                settings: settings.clone(),
                repository,
                catalog,
                snapshots: Vec::new(),
                listed: None,
                used: Instant::now(),
            });
        }
        let opened = place.as_mut().expect("it was opened");
        let result = work(opened);
        opened.used = Instant::now();
        result
    }

    pub fn about(&self, settings: &Repository) -> Result<About> {
        self.with(settings, |opened| manage::about(&opened.repository))
    }

    /// What a restore or an archive would do.
    pub fn preview(&self, settings: &Repository, request: Request) -> Result<RestorePreview> {
        let (snapshot, target, mut options) = match request {
            Request::Restore {
                snapshot,
                target,
                options,
                ..
            } => (snapshot, target.0, options),
            Request::Dump {
                snapshot,
                target,
                archive,
                options,
                ..
            } => {
                dump::supported(archive).map_err(failed)?;
                // So there is nothing in the way of any file.
                dump::free(&target.0).map_err(failed)?;
                (snapshot, target.0, options)
            }
            _ => return Err(failure(FailureKind::Invalid, "this is no restore")),
        };
        options.dry_run = true;
        options.measure = true;
        options.repository = Path::new(&settings.url).canonicalize().ok();
        self.with(settings, |opened| {
            opened.known(&snapshot)?;
            let id = snapshot
                .parse()
                .map_err(|error| failure(FailureKind::Invalid, error))?;
            let found = opened.repository.snapshot(&id);
            let found = found.map_err(|error| failure(FailureKind::Other, error))?;
            let gone = || failure(FailureKind::NotFound, "the snapshot is gone");
            let snapshot = found.ok_or_else(gone)?;
            let counted = restore(
                &opened.repository,
                &snapshot,
                &target,
                &options,
                &mut Silent,
            );
            let counted = counted.map_err(failed)?;
            Ok(RestorePreview {
                // A folder in the place of a file counts as both.
                create: (counted.entries - counted.folders).saturating_sub(counted.replaced),
                replace: counted.replaced,
                keep: counted.kept,
                delete: counted.deleted,
                bytes: counted.bytes,
                parts: counted.parts,
                fetch: counted.fetch,
                free: target
                    .ancestors()
                    .find_map(|there| nix::sys::statvfs::statvfs(there).ok())
                    .map(|disk| {
                        #[allow(clippy::unnecessary_cast)] // They are smaller on macOS.
                        let (blocks, size) =
                            (disk.blocks_available() as u64, disk.fragment_size() as u64);
                        blocks.saturating_mul(size)
                    }),
            })
        })
    }

    /// Those that nobody has asked about for a while.
    pub fn close_idle(&self) {
        self.0.lock().unwrap().retain(|_, place| {
            // One that is locked is at work.
            place.try_lock().map_or(true, |place| {
                place.as_ref().is_some_and(|it| it.used.elapsed() < IDLE)
            })
        });
    }

    pub fn snapshots(&self, settings: &Repository) -> Result<Vec<Snapshot>> {
        self.with(settings, |opened| {
            opened.list()?;
            let all = &opened.snapshots;
            // The last of each group so far.
            let mut newest = BTreeMap::new();
            let mut found: Vec<_> = all
                .iter()
                .map(|summary| {
                    let group = GroupBy::default().key(summary);
                    let group = serde_json::to_string(&group).unwrap_or_default();
                    told(summary, newest.insert(group, summary.id.clone()))
                })
                .collect();
            found.reverse();
            Ok(found)
        })
    }

    pub fn folder(
        &self,
        settings: &Repository,
        snapshot: &str,
        folder: &Name,
        after: Option<&Name>,
    ) -> Result<Folder> {
        self.with(settings, |opened| {
            opened.read(&[snapshot])?;
            let after = after.map(|name| OsStr::from_bytes(&name.0));
            let nodes = opened
                .catalog
                .folder(snapshot, path(folder), after, PAGE + 1)
                .map_err(failed)?;
            let mut names = 0;
            let entries: Vec<_> = nodes
                .iter()
                .take(PAGE)
                .take_while(|node| {
                    names += last(node).len();
                    names <= NAMES
                })
                .map(|node| entry(node, last(node), None))
                .collect();
            let more = entries.len() < nodes.len();
            Ok(Folder { entries, more })
        })
    }

    pub fn changes(
        &self,
        settings: &Repository,
        snapshot: &str,
        folder: &Name,
        deep: bool,
    ) -> Result<Changes> {
        self.with(settings, |opened| {
            opened.known(snapshot)?;
            let Some(previous) = opened.previous(snapshot) else {
                return Ok(Changes::default());
            };
            opened.read(&[&previous, snapshot])?;
            let folder = path(folder);
            let mut changes = Changes::default();
            let mut names = 0;
            let mut add = |entry: FileEntry| {
                names += entry.name.0.len();
                if changes.entries.len() < PAGE && names <= NAMES {
                    changes.entries.push(entry);
                } else {
                    changes.more = true;
                }
            };
            let catalog = &opened.catalog;
            if deep {
                let mut each = |difference: Difference| {
                    let change = different(&difference);
                    let node = difference.new.as_ref().or(difference.old.as_ref());
                    if let Some(node) = node {
                        let path = node.path.0.as_os_str().as_bytes();
                        add(entry(node, path, Some(change)));
                    }
                    Ok(())
                };
                match catalog.diff(&previous, snapshot, folder, &mut each) {
                    // Neither has the directory.
                    Err(error) if *error.kind() == xb_core::job::ErrorKind::InvalidRequest => {}
                    result => result.map_err(failed)?,
                }
                return Ok(changes);
            }
            let changed = catalog.changed(&previous, snapshot, folder);
            for name in changed.map_err(failed)? {
                let path = folder.join(&name);
                let at = |id: &str| -> Result<Option<Node>> {
                    let nodes = catalog.entry(id, &path).map_err(failed)?;
                    Ok(nodes)
                };
                let difference = Difference::new(at(&previous)?, at(snapshot)?);
                let (node, change) = match &difference {
                    Some(it) => (it.new.as_ref().or(it.old.as_ref()), different(it)),
                    // Something in the directory.
                    None => (None, Change::Modified),
                };
                let change = match change {
                    // Its time changes with the names in it.
                    Change::Metadata if node.is_some_and(|it| it.kind == EntryType::Dir) => {
                        Change::Modified
                    }
                    change => change,
                };
                add(match node {
                    Some(node) => entry(node, name.as_bytes(), Some(change)),
                    None => FileEntry {
                        name: Name(name.as_bytes().to_vec()),
                        kind: EntryKind::Dir,
                        change: Some(change),
                        ..FileEntry::default()
                    },
                });
            }
            Ok(changes)
        })
    }

    pub fn versions(&self, settings: &Repository, id: &str, file: &Name) -> Result<Versions> {
        self.with(settings, |opened| {
            opened.known(id)?;
            let group = |summary: &Summary| GroupBy::default().key(summary);
            let wanted = opened.snapshots.iter().find(|it| it.id == id).map(group);
            let all: Vec<Summary> = opened
                .snapshots
                .iter()
                .filter(|summary| Some(group(summary)) == wanted)
                .cloned()
                .collect();
            opened.read(&[id])?;
            let known = opened.read_some(&all)?;
            let history = opened.catalog.history(&known, path(file));
            let mut at: BTreeMap<usize, Node> = BTreeMap::new();
            for (node, places) in history.map_err(failed)? {
                at.extend(places.into_iter().map(|place| (place, node.clone())));
            }
            let mut versions: Vec<Version> = Vec::new();
            for (place, node) in &at {
                let (snapshot, time) = (&known[*place].id, &known[*place].time);
                let entry = entry(node, last(node), None);
                if let Some(version) = versions.last_mut()
                    && (&version.entry.b3, &version.entry.target) == (&entry.b3, &entry.target)
                    && version.entry.kind == entry.kind
                {
                    version.snapshot.clone_from(snapshot);
                    version.until.clone_from(time);
                    version.count += 1;
                    version.entry = entry;
                    continue;
                }
                versions.push(Version {
                    snapshot: snapshot.clone(),
                    since: time.clone(),
                    until: time.clone(),
                    count: 1,
                    entry,
                });
            }
            versions.reverse();
            versions.truncate(PAGE);
            Ok(Versions {
                versions,
                snapshots: known.len() as u64,
                unread: (all.len() - known.len()) as u64,
            })
        })
    }

    pub fn search(&self, settings: &Repository, text: &str) -> Result<Matches> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Matches::default());
        }
        let query =
            Query::words(text).map_err(|error| failure(FailureKind::Invalid, error.message()))?;
        self.with(settings, |opened| {
            if opened.listed.is_none_or(|at| at.elapsed() >= LISTED) {
                opened.list()?;
            }
            let all = opened.snapshots.clone();
            let known = opened.read_some(&all)?;
            let found = opened.catalog.search(&known, &query, MATCHES);
            let (hits, mut more) = found.map_err(failed)?;
            let mut matches = Vec::new();
            let mut within: BTreeMap<&str, Snapshot> = BTreeMap::new();
            let mut names = 0;
            for hit in &hits {
                let path = hit.node.path.0.as_os_str().as_bytes();
                names += path.len();
                if names > NAMES {
                    more = true;
                    break;
                }
                let newest = &hit.newest;
                within
                    .entry(&newest.id)
                    .or_insert_with(|| told(newest, opened.previous(&newest.id)));
                matches.push(Match {
                    entry: entry(&hit.node, path, None),
                    snapshot: newest.id.clone(),
                    versions: hit.versions as u64,
                    snapshots: hit.snapshots as u64,
                });
            }
            Ok(Matches {
                matches,
                within: within.into_values().collect(),
                more,
                snapshots: known.len() as u64,
                unread: (all.len() - known.len()) as u64,
            })
        })
    }
}

impl Opened {
    fn list(&mut self) -> Result<()> {
        let access = access(&self.settings);
        let caches = access.caches(&self.repository).ok();
        self.snapshots = snapshots::list(&self.repository, caches.as_ref()).map_err(failed)?;
        self.snapshots
            .sort_by_key(|summary| (summary.instant(), summary.id.clone()));
        self.listed = Some(Instant::now());
        Ok(())
    }

    /// Have as many of these in the catalog as there is time for, and give those
    /// that it has.
    fn read_some(&mut self, all: &[Summary]) -> Result<Vec<Summary>> {
        let started = Instant::now();
        // The newest are of the most interest.
        for summary in all.iter().rev() {
            if started.elapsed() >= READING {
                break;
            }
            if !self.catalog.knows(&summary.id) {
                self.read(&[&summary.id])?;
            }
        }
        let known = all.iter().filter(|it| self.catalog.knows(&it.id));
        Ok(known.cloned().collect())
    }

    /// Make sure that the snapshot is in the list, which can be an old one.
    fn known(&mut self, id: &str) -> Result<()> {
        let has = |all: &[Summary]| all.iter().any(|summary| summary.id == id);
        if !has(&self.snapshots) {
            self.list()?;
        }
        if has(&self.snapshots) {
            return Ok(());
        }
        Err(failure(
            FailureKind::NotFound,
            format!("the repository has no snapshot {id}"),
        ))
    }

    /// Have these snapshots in the catalog.
    fn read(&mut self, ids: &[&str]) -> Result<()> {
        for id in ids {
            self.known(id)?;
        }
        let wanted = self.snapshots.iter();
        let wanted: Vec<_> = wanted
            .filter(|summary| ids.contains(&summary.id.as_str()))
            .cloned()
            .collect();
        self.catalog
            .sync(&self.repository, &self.snapshots, &wanted, &mut |_, _| {})
            .map_err(failed)
    }

    fn previous(&self, id: &str) -> Option<String> {
        let at = self.snapshots.iter().position(|summary| summary.id == id)?;
        let group = |summary: &Summary| GroupBy::default().key(summary);
        let wanted = group(&self.snapshots[at]);
        let before = self.snapshots[..at].iter();
        let previous = before.rev().find(|summary| group(summary) == wanted);
        previous.map(|summary| summary.id.clone())
    }
}
