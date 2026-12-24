//! Durable transfer intents and restart reconciliation. Published entries are recognized by
//! inode and metadata, never by destination name alone.

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Seek, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, bail, ensure};
use rustix::fs::OFlags;
use serde::{Deserialize, Serialize};

use crate::Transfer;
use crate::Trash;
use crate::control::Reservation;
use crate::coordinate::{self, Access};
use crate::locked::{self, Locked};
use crate::tree::{
    self, Bytes, Checkpoint, CopyHooks, Counts, Dir, Dropped, Inode, Kind, PinnedDir, Stamp,
    component,
};
use crate::undo::{EntryRef, LastOperation, OperationKind, StampAliases};
use xx_core::names::{self, Rules};

const VERSION: u8 = 1;
const ITEM: &str = "item";
/// Where an overwrite moves the old item when the filesystem has no atomic exchange.
const DISPLACED: &str = "replaced";

#[derive(Debug)]
struct JournalWrite(io::Error);

impl std::fmt::Display for JournalWrite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Writing transfer journal failed ({})", self.0)
    }
}

impl std::error::Error for JournalWrite {}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Plan {
    version: u8,
    operation: Transfer,
    target: PinnedDir,
    items: Vec<Item>,
    #[serde(default)]
    internal: bool,
    /// The destination can't make data durable: `fsync` there returns without reaching the
    /// server's disk (a GVfs share). Recorded so the outcome can say so.
    #[serde(default)]
    cached_writes: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Item {
    source: PinnedDir,
    name: Bytes,
    #[serde(default)]
    requested_name: Option<Bytes>,
    original: Stamp,
    counts: Counts,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "record", rename_all = "snake_case")]
enum Record {
    Plan {
        plan: Plan,
    },
    Name {
        index: usize,
        name: Bytes,
    },
    Stage {
        index: usize,
        inode: Inode,
    },
    Checkpoint {
        index: usize,
        entry: Checkpoint,
    },
    Ready {
        index: usize,
        stamp: Stamp,
    },
    Overwrite {
        index: usize,
        expected: Stamp,
    },
    /// The user agreed to unlock these. Written before anything is unlocked, so that an
    /// interrupted job still knows what to lock again.
    Unlock {
        index: usize,
        #[serde(default)]
        source: Option<Lock>,
        #[serde(default)]
        target: Option<Lock>,
    },
    /// A publish on a filesystem without `RENAME_NOREPLACE` claimed `name` with this empty
    /// entry and is about to rename over it (`Dir::rename_claiming`).
    Claim {
        index: usize,
        name: Bytes,
        stamp: Stamp,
    },
    Quarantine {
        index: usize,
        inode: Inode,
    },
    Purge {
        index: usize,
    },
    Done {
        index: usize,
        #[serde(default)]
        published: Option<Stamp>,
        /// What finishing the published item had to leave out.
        #[serde(default, skip_serializing_if = "Dropped::is_empty")]
        dropped: Dropped,
    },
    Skipped {
        index: usize,
    },
    Finished {
        #[serde(default)]
        completed_at: Option<SystemTime>,
    },
    UndoStarted {
        index: usize,
    },
    UndoMove {
        index: usize,
        journal: Bytes,
    },
    Undone {
        index: usize,
        #[serde(default)]
        restored: Option<Stamp>,
    },
}

/// A lock the user agreed to lift for the length of the job.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Lock {
    /// The item while it was locked. Unlocking changes nothing but the ctime.
    stamp: Stamp,
    flags: u32,
}

impl Lock {
    fn of(dir: &Dir, name: &OsStr) -> anyhow::Result<Option<Self>> {
        let Some(stamp) = dir.stamp(name)? else {
            return Ok(None);
        };
        let flags = locked::flags(dir, name)?;
        Ok((flags != 0).then_some(Self { stamp, flags }))
    }

    fn covers(self, now: Stamp) -> bool {
        self.stamp.matches_after_rename(now)
    }

    /// Lock the item again if it is at `name`.
    fn put_back(self, dir: &Dir, name: &OsStr) -> anyhow::Result<()> {
        if dir.stamp(name)?.is_some_and(|now| self.covers(now)) {
            locked::relock(dir, name, self.flags)?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct ItemState {
    renamed_to: Option<Bytes>,
    unlock_source: Option<Lock>,
    unlock_target: Option<Lock>,
    stage: Option<Inode>,
    ready: Option<Stamp>,
    overwrite: Option<Stamp>,
    claim: Option<(Bytes, Stamp)>,
    checkpoints: BTreeMap<PathBuf, Checkpoint>,
    quarantine: Option<Inode>,
    purging: bool,
    done: bool,
    published: Option<Stamp>,
    dropped: Dropped,
    skipped: bool,
    undo_started: bool,
    undo_move: Option<Bytes>,
    undone: bool,
    restored: Option<Stamp>,
}

impl ItemState {
    fn can_undo(&self) -> bool {
        self.done && !self.undone && self.published.is_some() && self.overwrite.is_none()
    }
}

#[derive(Clone, Debug)]
pub enum JobProgress {
    Queued,
    /// Another app has the item open, or its cloud provider is busy with it.
    WaitingForApps,
    Planning {
        entries: u64,
        bytes: u64,
    },
    Started {
        items: usize,
        bytes: u64,
        resolved: usize,
    },
    Copying {
        index: usize,
        bytes: u64,
    },
    /// The copy reaches an entry (V22), named from the item's own name down: `Photos/a.jpg`
    /// inside item `Photos`. Once for every entry `Planning` counted, folders included, so
    /// what is left can be counted; `file` says a regular file's data comes next. For showing
    /// only.
    Entering {
        index: usize,
        path: PathBuf,
        file: bool,
    },
    Ready {
        index: usize,
    },
    Published {
        index: usize,
    },
    SourceQuarantined {
        index: usize,
    },
    SourcePurgeStarted {
        index: usize,
    },
    FinishedItem {
        index: usize,
        bytes: u64,
        resolved: usize,
    },
}

#[derive(Debug)]
pub struct JobError {
    pub index: usize,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub conflict: bool,
    pub conflict_details: Option<Conflict>,
    /// Something is locked, and nothing was changed. [`Job::unlock`] with this, then run the
    /// job again.
    pub unlock: Option<UnlockPermit>,
    pub error: anyhow::Error,
}

/// The locked items the user was asked about.
#[derive(Clone, Copy, Debug)]
pub struct UnlockPermit {
    index: usize,
    source: Option<Lock>,
    target: Option<Lock>,
}

impl UnlockPermit {
    /// The item being moved or renamed is locked. It will be locked again afterwards.
    pub fn source(&self) -> bool {
        self.source.is_some()
    }

    /// The item being replaced is locked.
    pub fn replaced(&self) -> bool {
        self.target.is_some()
    }
}

/// Why [`Job::run`] left an item alone: the [`Locked`] error for people, and the permit.
#[derive(Debug)]
struct NeedsUnlock(Locked, UnlockPermit);

impl std::fmt::Display for NeedsUnlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for NeedsUnlock {}

/// Identifies the exact entry displayed when an overwrite was offered.
#[derive(Clone, Copy, Debug)]
pub struct OverwritePermit {
    index: usize,
    expected: Stamp,
}

#[derive(Clone, Copy, Debug)]
pub struct Conflict {
    pub source: EntryDetails,
    pub destination: EntryDetails,
    pub overwrite: Option<OverwritePermit>,
}

#[derive(Clone, Copy, Debug)]
pub struct EntryDetails {
    pub size: Option<u64>,
    pub modified: Option<std::time::SystemTime>,
}

impl From<Stamp> for EntryDetails {
    fn from(stamp: Stamp) -> Self {
        Self {
            size: (stamp.kind != Kind::Directory).then_some(stamp.len),
            modified: stamp.modified_time(),
        }
    }
}

#[derive(Debug, Default)]
pub struct JobOutcome {
    pub completed: usize,
    pub skipped: usize,
    pub errors: Vec<JobError>,
    /// The destination keeps no permission bits (a GVfs SMB share): the data copied, the
    /// modes didn't.
    pub permissions_dropped: bool,
    /// macOS: other things the destination can't store, named for a message such as
    /// "creation dates not kept".
    pub metadata_dropped: Vec<&'static str>,
    /// The destination can't confirm the data reached its disk (a GVfs share, where `fsync`
    /// does nothing).
    pub cached_writes: bool,
}

/// A folder conflict resolved by merging: the incoming folder's contents become a new job into
/// the existing folder, so every merged item gets the same staging, conflict and undo handling.
#[derive(Clone, Debug)]
pub struct MergeRequest {
    pub operation: Transfer,
    /// The incoming folder's direct children.
    pub sources: Vec<PathBuf>,
    /// The existing folder they go into.
    pub destination: PathBuf,
    /// For a move: the incoming folder, removed once empty after the child job finishes.
    pub emptied_source: Option<PathBuf>,
}

/// Planning found less free space than the copy needs (§6.5 planning phase).
#[derive(Debug)]
pub struct NoSpace {
    pub destination: PathBuf,
    pub needed: u64,
    pub available: u64,
}

impl std::fmt::Display for NoSpace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Not enough free space in {}: needs {}, {} available",
            self.destination.display(),
            human(self.needed),
            human(self.available)
        )
    }
}

impl std::error::Error for NoSpace {}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Space to have before copying these, given what each holds and whether its copy shares it.
fn space_needed(copies: impl Iterator<Item = (Counts, bool)>) -> u64 {
    copies
        .filter(|(_, shared)| !shared)
        .map(|(counts, _)| match counts.allocated {
            0 => counts.bytes,
            allocated => allocated,
        })
        .fold(0, u64::saturating_add)
}

/// Copies from `source` into `target` share their data, so they need no space up front. The
/// caller has checked that the two have the same device number.
fn shares_data(source: &Path, target: &Path) -> bool {
    #[cfg(target_os = "macos")]
    return crate::native::can_clone(source, target);
    #[cfg(target_os = "linux")]
    {
        const BTRFS: i64 = 0x9123_683e;
        const XFS: i64 = 0x5846_5342;
        let _ = source;
        // `f_type`'s integer type differs between architectures.
        #[allow(clippy::unnecessary_cast)]
        let kind = rustix::fs::statfs(target)
            .map(|st| st.f_type as i64)
            .unwrap_or(0);
        kind == BTRFS || kind == XFS
    }
}

#[derive(Clone, Debug)]
pub struct PendingJob {
    pub journal: PathBuf,
    pub operation: Transfer,
    pub destination: PathBuf,
    pub completed: usize,
    pub items: usize,
}

pub struct Job {
    /// Before `journal`, so it is unregistered before the descriptor closes.
    _lock: crate::lock::JournalLock,
    journal: File,
    path: PathBuf,
    plan: Plan,
    states: Vec<ItemState>,
    completion: Option<SystemTime>,
    no_companions: bool,
    /// Copied items that have only been handed to the disk, and when that was last settled.
    #[cfg(target_os = "macos")]
    unsettled: (Vec<Record>, std::time::Instant),
}

/// How much copying a power cut may cost on a Mac, where settling each file takes far longer
/// than copying a small one.
#[cfg(target_os = "macos")]
const SETTLE_AFTER: std::time::Duration = std::time::Duration::from_millis(250);

impl Job {
    /// Plan all roots and make the intent durable before touching data on either filesystem.
    pub fn create(
        job_dir: &Path,
        sources: &[PathBuf],
        target: &Path,
        operation: Transfer,
        report: impl FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<Self> {
        let sources = tree::without_companions(sources);
        Self::create_named(job_dir, &sources, target, operation, None, report)
    }

    /// On a disk where macOS would put them in `._name` files (exFAT, FAT, some shares), leave
    /// out what those would hold: tags, comments and where a file was downloaded from.
    pub fn leave_no_companions(&mut self, on: bool) {
        self.no_companions = on;
    }

    pub fn rename(
        job_dir: &Path,
        parent: &Path,
        mappings: &[(PathBuf, OsString)],
        report: impl FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<Self> {
        let (paths, names): (Vec<_>, Vec<_>) = mappings.iter().cloned().unzip();
        Self::create_named(
            job_dir,
            &paths,
            parent,
            Transfer::Move,
            Some(&names),
            report,
        )
    }

    fn create_named(
        job_dir: &Path,
        sources: &[PathBuf],
        target: &Path,
        operation: Transfer,
        requested: Option<&[OsString]>,
        mut report: impl FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<Self> {
        ensure!(!sources.is_empty(), "No items selected");
        // Nothing is written to a read-only share, and a move doesn't take items off one.
        xx_core::shares::refuse_writes(target)?;
        if operation == Transfer::Move {
            for source in sources {
                xx_core::shares::refuse_writes(source)?;
            }
        }
        let target = PinnedDir::resolve(target)?;
        let rules = Rules::of(&target.path.0);
        let mut items = Vec::with_capacity(sources.len());
        let mut paths = HashSet::new();
        let mut names = HashSet::new();
        let mut totals = Counts::default();
        for (index, path) in sources.iter().enumerate() {
            // Named as on disk, whatever case it was asked for in: the copy takes that name,
            // and the checks below compare it.
            let path = &names::on_disk(path);
            let source = PinnedDir::resolve(path.parent().context("Missing source folder")?)?;
            let name = path
                .file_name()
                .context("Cannot transfer a filesystem root")?;
            let requested_name = requested.map(|names| names[index].as_os_str());
            let output = requested_name.unwrap_or(name);
            component(Path::new(output))?;
            let full = source.path.0.join(name);
            ensure!(
                paths.insert(full.clone()),
                "Item selected more than once: {}",
                full.display()
            );
            ensure!(
                names.insert(if requested.is_some() {
                    rules.key(output)
                } else {
                    output.as_bytes().to_vec()
                }),
                "More than one item has the same destination name"
            );
            ensure!(
                operation != Transfer::Move || source.inode != target.inode || name != output,
                "Choose a different destination folder"
            );
            let dir = source.open()?;
            if operation == Transfer::Copy
                || operation == Transfer::Move && source.inode.dev != target.inode.dev
            {
                // Have apps save their changes before the item is looked at.
                coordinate::claim(&full, Access::Read, &mut || {
                    report(JobProgress::WaitingForApps)
                })?;
            }
            let original = dir.stamp(name)?.context("Source no longer exists")?;
            ensure!(
                operation == Transfer::Link
                    || original.kind != Kind::Directory
                    || !target.path.0.starts_with(&full),
                "Cannot transfer a folder into itself",
            );
            let counts = if operation == Transfer::Link {
                Counts {
                    entries: 1,
                    bytes: 0,
                    allocated: 0,
                }
            } else {
                tree::scan(&dir, name, original, rules, &mut |count| {
                    totals.entries = totals.entries.saturating_add(count.entries);
                    totals.bytes = totals.bytes.saturating_add(count.bytes);
                    report(JobProgress::Planning {
                        entries: totals.entries,
                        bytes: totals.bytes,
                    })
                })
                .with_context(|| format!("Planning {}", full.display()))?
            };
            items.push(Item {
                source,
                name: Bytes(name.into()),
                requested_name: requested_name.map(|name| Bytes(name.into())),
                original,
                counts,
            });
        }
        for path in &paths {
            ensure!(
                !path
                    .ancestors()
                    .skip(1)
                    .any(|parent| paths.contains(parent)),
                "A folder and one of its descendants were both selected",
            );
        }

        if requested.is_some() {
            // Release target names before any later item needs them. Reject cycles before
            // any move so a rename batch cannot strand a source under a temporary name.
            let mut sorted = Vec::with_capacity(items.len());
            let mut waiting = std::mem::take(&mut items);
            while !waiting.is_empty() {
                let free = |index: usize, item: &Item| {
                    item.requested_name.as_ref().is_some_and(|name| {
                        !waiting.iter().enumerate().any(|(at, other)| {
                            // An item doesn't wait for itself when only its spelling changes.
                            at != index
                                && other.source.inode == target.inode
                                && rules.same(other.name.0.as_os_str(), name.0.as_os_str())
                        })
                    })
                };
                let Some(index) = (0..waiting.len()).find(|&index| free(index, &waiting[index]))
                else {
                    bail!("Rename would create a cycle among selected items");
                };
                sorted.push(waiting.remove(index));
            }
            items = sorted;
        }
        let cached_writes = tree::writes_cached(&target.path.0);
        let plan = Plan {
            version: VERSION,
            operation,
            target,
            items,
            internal: false,
            cached_writes,
        };
        Self::start_plan(job_dir, plan)
    }

    fn start_plan(job_dir: &Path, plan: Plan) -> anyhow::Result<Self> {
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(job_dir)?;
        let dir = PinnedDir::resolve(job_dir)?;
        let capture = tempfile::Builder::new()
            .prefix("job-")
            .suffix(".jsonl")
            .tempfile_in(&dir.path.0)?;
        let lock = crate::lock::JournalLock::acquire(capture.as_file())?;
        let (journal, path) = capture.keep()?;
        let states = default_states(&plan);
        let mut job = Self {
            _lock: lock,
            journal,
            path,
            plan,
            states,
            completion: None,
            no_companions: false,
            #[cfg(target_os = "macos")]
            unsettled: (Vec::new(), std::time::Instant::now()),
        };
        job.save(&Record::Plan {
            plan: job.plan.clone(),
        })?;
        dir.open()?.sync()?;
        Ok(job)
    }

    /// Open a previous intent, acquiring its exclusive process lock. A torn final line can
    /// only describe a step whose prerequisites were already durable.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let mut journal = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(OFlags::NOFOLLOW.bits() as i32 | OFlags::NONBLOCK.bits() as i32)
            .open(path)?;
        ensure!(
            journal.metadata()?.is_file(),
            "Job journal is not a regular file"
        );
        let lock = crate::lock::JournalLock::acquire(&journal)?;
        let mut reader = BufReader::new(&journal);
        let mut buffer = Vec::new();
        ensure!(
            reader.read_until(b'\n', &mut buffer)? > 0 && buffer.ends_with(b"\n"),
            "Missing job plan"
        );
        let Record::Plan { plan } = serde_json::from_slice(&buffer)? else {
            bail!("Invalid job plan");
        };
        ensure!(plan.version == VERSION, "Unsupported job journal version");
        let mut states = default_states(&plan);
        let mut completion = None;
        let mut valid = buffer.len() as u64;
        loop {
            buffer.clear();
            // A power cut can leave zeros where the last write was.
            if reader.read_until(b'\n', &mut buffer)? == 0
                || !buffer.ends_with(b"\n")
                || buffer.contains(&0)
            {
                break;
            }
            let record: Record = serde_json::from_slice(&buffer)?;
            apply(&mut states, &mut completion, record)?;
            valid += buffer.len() as u64;
        }
        if valid != journal.metadata()?.len() {
            journal.set_len(valid)?;
            sync_journal(&journal)?;
        }
        journal.seek(io::SeekFrom::End(0))?;
        Ok(Self {
            _lock: lock,
            journal,
            path: path.to_path_buf(),
            plan,
            states,
            completion,
            no_companions: false,
            #[cfg(target_os = "macos")]
            unsettled: (Vec::new(), std::time::Instant::now()),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn item_count(&self) -> usize {
        self.plan.items.len()
    }

    pub fn operation(&self) -> Transfer {
        self.plan.operation
    }

    /// What undoing this job would take back.
    pub(crate) fn last_operation(&self) -> Option<LastOperation> {
        let mut left = (self.plan.items.iter().zip(&self.states))
            .filter(|(_, state)| state.can_undo())
            .map(|(item, _)| item);
        let first = left.next()?;
        let kind = match self.plan.operation {
            Transfer::Copy => OperationKind::Copy,
            Transfer::Link => OperationKind::Link,
            // A rename is a move inside one folder.
            Transfer::Move if first.source.path == self.plan.target.path => OperationKind::Rename,
            Transfer::Move => OperationKind::Move,
        };
        Some(LastOperation {
            kind,
            count: 1 + left.count(),
            name: first.name.0.clone().into_os_string(),
        })
    }

    /// Where a move put its items.
    pub(crate) fn moved_into(&self) -> Option<&Path> {
        (self.plan.operation == Transfer::Move).then_some(&self.plan.target.path.0)
    }

    pub(crate) fn undo_candidate(&self) -> Option<SystemTime> {
        self.completion
            .filter(|_| !self.plan.internal && self.states.iter().any(ItemState::can_undo))
    }

    pub(crate) fn restored_stamps(&self, aliases: &mut StampAliases) {
        for (item, state) in self.plan.items.iter().zip(&self.states) {
            if let Some(restored) = state.restored {
                aliases.insert(item.original, restored);
            }
        }
    }

    pub(crate) fn undo(
        &mut self,
        history: &Path,
        trash: &Trash,
        aliases: &mut StampAliases,
        redo: &mut crate::redo::Collector,
    ) -> anyhow::Result<usize> {
        if (self.states.iter())
            .any(|state| state.undo_started || state.undo_move.is_some() || state.undone)
        {
            redo.resumed();
        }
        let mut completed = 0;
        // Folders this Undo made again, also in an earlier run that was interrupted.
        let mut remade: Vec<PinnedDir> = Vec::new();
        for state in &self.states {
            if let Some(pending) = &state.undo_move
                && let Ok(inverse) = Job::open(&history.join(component(&pending.0)?))
            {
                remade.push(inverse.plan.target);
            }
        }
        for index in (0..self.states.len()).rev() {
            let state = &self.states[index];
            if !state.can_undo() {
                continue;
            }
            let state_unlocked = state.unlock_source.is_some();
            let item = self.plan.items[index].clone();
            let entry = EntryRef::new(
                self.plan.target.clone(),
                self.target_name(index)?,
                aliases.resolve(state.published.context("Missing published identity")?),
            );
            let restored = if self.plan.operation == Transfer::Move {
                let mut inverse = if let Some(pending) = &state.undo_move {
                    Job::open(&history.join(component(&pending.0)?))?
                } else {
                    entry.require_current()?;
                    let home = match remade.iter().find(|dir| dir.path.0 == item.source.path.0) {
                        Some(dir) => dir.clone(),
                        None => {
                            let dir = item.source.remade(history)?;
                            remade.push(dir.clone());
                            dir
                        }
                    };
                    let reverse = Job::start_plan(
                        history,
                        Plan {
                            version: VERSION,
                            operation: Transfer::Move,
                            target: home,
                            items: vec![Item {
                                source: entry.parent.clone(),
                                name: entry.name.clone(),
                                requested_name: Some(item.name.clone()),
                                original: entry.stamp,
                                counts: item.counts,
                            }],
                            internal: true,
                            cached_writes: tree::writes_cached(&item.source.path.0),
                        },
                    )?;
                    let journal = reverse
                        .path()
                        .file_name()
                        .context("Missing inverse journal name")?;
                    self.record(Record::UndoMove {
                        index,
                        journal: Bytes(journal.into()),
                    })?;
                    reverse
                };
                // Agreeing to move it locked covers moving it back.
                if state_unlocked && inverse.states[0].unlock_source.is_none() {
                    inverse.unlock_source(0)?;
                }
                let result = inverse.run(|_| Ok(()))?;
                if let Some(error) = result.errors.into_iter().next() {
                    return Err(error.error)
                        .with_context(|| format!("Restoring {}", error.destination.display()));
                }
                ensure!(result.completed == 1, "Reverse move did not finish");
                let back = inverse.states[0].published;
                if let Some(stamp) = back {
                    redo.moved_back(
                        EntryRef::new(inverse.plan.target.clone(), inverse.target_name(0)?, stamp),
                        &self.plan.target,
                        component(&entry.name.0)?,
                        item.counts,
                    );
                }
                back
            } else {
                if !state.undo_started {
                    entry.require_current()?;
                    self.record(Record::UndoStarted { index })?;
                }
                let checkpoints = &self.states[index].checkpoints;
                let trashed = entry.trash_if_present(
                    trash,
                    |path| checkpoints.get(path).map(|checkpoint| checkpoint.staged),
                    aliases,
                )?;
                redo.trashed(trashed, &entry.parent, component(&entry.name.0)?);
                None
            };
            self.record(Record::Undone { index, restored })?;
            if let Some(restored) = restored {
                aliases.insert(item.original, restored);
            }
            completed += 1;
        }
        Ok(completed)
    }

    fn summary(&self) -> PendingJob {
        PendingJob {
            journal: self.path.clone(),
            operation: self.plan.operation,
            destination: self.plan.target.path.0.clone(),
            completed: self.states.iter().filter(|state| state.done).count(),
            items: self.plan.items.len(),
        }
    }

    pub fn run(
        &mut self,
        mut report: impl FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<JobOutcome> {
        let mut outcome = JobOutcome {
            completed: self.states.iter().filter(|state| state.done).count(),
            skipped: self.states.iter().filter(|state| state.skipped).count(),
            errors: Vec::new(),
            permissions_dropped: false,
            metadata_dropped: Vec::new(),
            cached_writes: self.plan.cached_writes,
        };
        if self.completion.is_some() {
            return Ok(outcome);
        }
        let _reservation = Reservation::acquire(
            self.plan
                .items
                .iter()
                .map(|item| item.original.inode.dev)
                .chain([self.plan.target.inode.dev])
                .collect(),
            || report(JobProgress::Queued),
        )?;
        self.check_space()?;
        let target = self.plan.target.open()?;
        let size = |index, item: &Item| {
            if self.requires_copy(index, item) {
                item.counts.bytes
            } else {
                0
            }
        };
        report(JobProgress::Started {
            items: self.plan.items.len(),
            resolved: outcome.completed + outcome.skipped,
            bytes: self
                .plan
                .items
                .iter()
                .enumerate()
                .filter(|(index, _)| !self.states[*index].done && !self.states[*index].skipped)
                .fold(0_u64, |total, (index, item)| {
                    total.saturating_add(size(index, item))
                }),
        })?;
        // The end of this run makes everything safe. Until then one disk can keep the order.
        #[cfg(target_os = "macos")]
        let order = tree::order::Kept::begin(self.keeps_order());
        for index in 0..self.plan.items.len() {
            if self.states[index].done || self.states[index].skipped {
                continue;
            }
            let item = self.plan.items[index].clone();
            let bytes = if self.requires_copy(index, &item) {
                item.counts.bytes
            } else {
                0
            };
            let target_name = self.target_name(index)?.to_owned();
            match self.run_item(index, &item, &target, &target_name, &mut report) {
                Ok(()) => {
                    outcome.completed += 1;
                    report(JobProgress::FinishedItem {
                        index,
                        bytes,
                        resolved: outcome.completed + outcome.skipped,
                    })?;
                }
                Err(err) => {
                    let io_kind = err
                        .chain()
                        .find_map(|cause| cause.downcast_ref::<io::Error>())
                        .map(io::Error::kind);
                    if err.is::<JournalWrite>() || io_kind == Some(io::ErrorKind::Interrupted) {
                        return Err(err);
                    }
                    let conflict = io_kind == Some(io::ErrorKind::AlreadyExists);
                    let conflict_details = if conflict {
                        target
                            .stamp(&target_name)
                            .ok()
                            .flatten()
                            .map(|present| Conflict {
                                source: item.original.into(),
                                destination: present.into(),
                                overwrite: (item.original.kind != Kind::Directory
                                    && present.kind != Kind::Directory
                                    && present.inode != item.original.inode)
                                    .then_some(OverwritePermit {
                                        index,
                                        expected: present,
                                    }),
                            })
                    } else {
                        None
                    };
                    outcome.errors.push(JobError {
                        index,
                        source: item.source.path.0.join(&item.name.0),
                        destination: self.plan.target.path.0.join(target_name),
                        conflict,
                        conflict_details,
                        unlock: err.downcast_ref::<NeedsUnlock>().map(|needs| needs.1),
                        error: err,
                    });
                }
            }
        }
        #[cfg(target_os = "macos")]
        if order.is_some() {
            drop(order);
            target.sync()?;
            sync_journal(&self.journal)?;
        }
        if outcome.errors.is_empty() {
            self.finish()?;
        }
        self.report_dropped(&mut outcome);
        Ok(outcome)
    }

    /// What the journal says has been copied of the first item: its place in there, and the copy.
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn listed(&self) -> Vec<(PathBuf, Stamp)> {
        let copied = self.states[0].checkpoints.values();
        copied
            .map(|entry| (entry.relative.0.clone(), entry.staged))
            .collect()
    }

    /// The journal, the sources and the destination are on one APFS volume.
    #[cfg(target_os = "macos")]
    fn keeps_order(&self) -> bool {
        let target = &self.plan.target.path.0;
        crate::native::share_apfs(&self.path, target)
            && self.plan.items.iter().all(|item| {
                self.plan.operation != Transfer::Move
                    || item.source.inode.dev == self.plan.target.inode.dev
                        && crate::native::share_apfs(&item.source.path.0, target)
            })
    }

    /// From the journal, so a job resumed after a restart still says what it left out earlier.
    fn report_dropped(&self, outcome: &mut JobOutcome) {
        let mut dropped = Dropped::default();
        for state in &self.states {
            dropped.add(state.dropped);
            for checkpoint in state.checkpoints.values() {
                dropped.add(checkpoint.dropped);
            }
        }
        outcome.permissions_dropped = dropped.modes;
        outcome.metadata_dropped = [
            (dropped.created, "creation dates"),
            (dropped.acl, "access lists"),
            (dropped.flags, "locked or hidden flags"),
            (dropped.xattrs, "extended attributes"),
        ]
        .into_iter()
        .filter_map(|(missing, name)| missing.then_some(name))
        .collect();
    }

    /// Refuse before the first write when the remaining copies can't fit. Items that already
    /// have a stage are left out: their partial data is on disk already.
    fn check_space(&self) -> anyhow::Result<()> {
        let target = &self.plan.target.path.0;
        let copies = self.plan.items.iter().enumerate().filter(|(index, item)| {
            let state = &self.states[*index];
            !state.done
                && !state.skipped
                && state.stage.is_none()
                && self.requires_copy(*index, item)
                && self.plan.operation != Transfer::Link
        });
        let needed = space_needed(copies.map(|(_, item)| {
            let shared = item.original.inode.dev == self.plan.target.inode.dev
                && shares_data(&item.source.path.0, target);
            (item.counts, shared)
        }));
        if needed == 0 {
            return Ok(());
        }
        let (available, _) = xx_core::fs::free_space(target)?;
        if needed > available {
            return Err(NoSpace {
                destination: target.clone(),
                needed,
                available,
            }
            .into());
        }
        Ok(())
    }

    /// Resolve a folder conflict by merging: skip the folder itself and return its contents
    /// as a new job into the existing folder (Dolphin's "Write Into").
    pub fn merge(&mut self, index: usize) -> anyhow::Result<MergeRequest> {
        self.can_rename_or_skip(index)?;
        ensure!(
            self.plan.operation != Transfer::Link,
            "Links cannot be merged"
        );
        let item = self.plan.items[index].clone();
        ensure!(
            item.original.kind == Kind::Directory,
            "Only folders can be merged"
        );
        let target = self.plan.target.open()?;
        let to = self.target_name(index)?.to_owned();
        let present = target
            .stamp(&to)?
            .context("The existing folder is gone. Retry instead")?;
        ensure!(
            present.kind == Kind::Directory,
            "Only folders can be merged"
        );
        ensure!(
            present.inode != item.original.inode,
            "Source and destination are the same folder"
        );
        let source = item.source.open()?;
        let name = component(&item.name.0)?;
        let folder = source.open(name)?;
        ensure!(
            folder.inode()? == item.original.inode,
            "Source changed since planning"
        );
        let source_path = item.source.path.0.join(name);
        let sources = folder
            .names()?
            .into_iter()
            .map(|child| source_path.join(child))
            .collect();
        self.skip(index)?;
        Ok(MergeRequest {
            operation: self.plan.operation,
            sources,
            destination: self.plan.target.path.0.join(to),
            emptied_source: (self.plan.operation == Transfer::Move).then_some(source_path),
        })
    }

    /// Select a free "name (2)" variant, without replacing an existing entry even if
    /// another process wins the race after this choice.
    pub fn keep_both(&mut self, index: usize) -> anyhow::Result<OsString> {
        self.can_rename_or_skip(index)?;
        let target = self.plan.target.open()?;
        self.release_claim(index, &target);
        self.return_replaced(index, &target)?;
        // The item that had the name is no longer replaced, so its lock isn't lifted either.
        if let Some(lock) = self.states[index].unlock_target {
            lock.put_back(&target, self.target_name(index)?)?;
        }
        let item = &self.plan.items[index];
        let original = component(&item.requested_name.as_ref().unwrap_or(&item.name).0)?;
        let (stem, extension) = split_extension(original);
        let rules = Rules::of(&self.plan.target.path.0);
        for count in 2.. {
            let mut name = stem.as_bytes().to_vec();
            name.extend_from_slice(format!(" ({count})").as_bytes());
            if let Some(extension) = extension {
                name.push(b'.');
                name.extend_from_slice(extension.as_bytes());
            }
            let name = OsString::from_vec(name);
            let reserved = (0..self.states.len()).any(|other| {
                other != index
                    && self
                        .target_name(other)
                        .is_ok_and(|chosen| rules.same(chosen, &name))
            });
            if !reserved && target.stamp(&name)?.is_none() {
                self.record(Record::Name {
                    index,
                    name: Bytes(name.clone().into()),
                })?;
                return Ok(name);
            }
        }
        unreachable!()
    }

    pub fn overwrite(&mut self, permit: OverwritePermit) -> anyhow::Result<()> {
        self.can_rename_or_skip(permit.index)?;
        let target = self.plan.target.open()?;
        ensure!(
            target.stamp(self.target_name(permit.index)?)? == Some(permit.expected),
            "Destination changed since the conflict was displayed"
        );
        self.record(Record::Overwrite {
            index: permit.index,
            expected: permit.expected,
        })
    }

    /// Go ahead with a locked item: it is unlocked, moved or replaced, and locked again where
    /// it ends up.
    pub fn unlock(&mut self, permit: UnlockPermit) -> anyhow::Result<()> {
        let index = permit.index;
        let state = self.states.get(index).context("Invalid transfer item")?;
        ensure!(
            self.completion.is_none() && !state.done && !state.skipped,
            "Item is already finished"
        );
        let item = &self.plan.items[index];
        let source = item.source.open()?;
        let target = self.plan.target.open()?;
        for (lock, dir, name) in [
            (permit.source, &source, component(&item.name.0)?),
            (permit.target, &target, self.target_name(index)?),
        ] {
            if let Some(lock) = lock {
                ensure!(
                    dir.stamp(name)? == Some(lock.stamp),
                    "The locked item changed since you were asked"
                );
            }
        }
        self.record(Record::Unlock {
            index,
            source: permit.source,
            target: permit.target,
        })
    }

    /// [`unlock`](Self::unlock) for a move that takes an agreed move back.
    fn unlock_source(&mut self, index: usize) -> anyhow::Result<()> {
        let item = &self.plan.items[index];
        let source = Lock::of(&item.source.open()?, component(&item.name.0)?)?;
        if source.is_some() {
            self.record(Record::Unlock {
                index,
                source,
                target: None,
            })?;
        }
        Ok(())
    }

    /// Refuse, before anything is written, if an item has to be unlocked and nobody agreed.
    fn require_unlocked(
        &self,
        index: usize,
        source: &Dir,
        name: &OsStr,
        target: &Dir,
        to: &OsStr,
    ) -> anyhow::Result<()> {
        let state = &self.states[index];
        let item = &self.plan.items[index];
        let needed = |lock: Option<Lock>, agreed: Option<Lock>| {
            lock.filter(|lock| !agreed.is_some_and(|agreed| agreed.covers(lock.stamp)))
        };
        let moves = self.plan.operation == Transfer::Move && state.quarantine.is_none();
        let from = if moves {
            needed(Lock::of(source, name)?, state.unlock_source)
        } else {
            None
        };
        let over = match state.overwrite {
            // Once ours is there, its lock is the one it should have.
            Some(expected) => needed(Lock::of(target, to)?, state.unlock_target)
                .filter(|lock| expected.matches_after_rename(lock.stamp)),
            None => None,
        };
        if from.is_none() && over.is_none() {
            return Ok(());
        }
        // Ask about the name first: the answer can make this question pointless.
        if state.overwrite.is_none()
            && state.ready.is_none()
            && target
                .stamp(to)?
                .is_some_and(|present| present.inode != item.original.inode)
        {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
        }
        let path = if from.is_some() {
            item.source.path.0.join(name)
        } else {
            self.plan.target.path.0.join(to)
        };
        Err(NeedsUnlock(
            Locked::item(path),
            UnlockPermit {
                index,
                source: from,
                target: over,
            },
        )
        .into())
    }

    /// The source, if it is still the item that was planned. Unlocking it and locking it again
    /// changes its ctime.
    fn current_source(&self, index: usize, source: &Dir, name: &OsStr) -> anyhow::Result<Stamp> {
        let original = self.plan.items[index].original;
        let unlocked = self.states[index].unlock_source.is_some();
        source
            .stamp(name)?
            .filter(|now| *now == original || (unlocked && original.matches_after_rename(*now)))
            .context("Source changed since planning")
    }

    /// Take the lock off just before the source is renamed.
    fn lift_source(&self, index: usize, source: &Dir, name: &OsStr) -> anyhow::Result<()> {
        if self.states[index].unlock_source.is_some() {
            let now = self.current_source(index, source, name)?;
            locked::unlock(source, name, now)?;
        }
        Ok(())
    }

    /// Lock again what was unlocked: the item failed, or won't be done.
    fn put_locks_back(&self, index: usize, source: &Dir, target: &Dir) -> anyhow::Result<()> {
        let state = &self.states[index];
        if let Some(lock) = state.unlock_source {
            lock.put_back(source, component(&self.plan.items[index].name.0)?)?;
            // A rename interrupted after it happened leaves the item under its new name.
            lock.put_back(target, self.target_name(index)?)?;
        }
        if let Some(lock) = state.unlock_target {
            lock.put_back(target, self.target_name(index)?)?;
        }
        Ok(())
    }

    /// Where item `index` comes from.
    pub fn item_source(&self, index: usize) -> Option<PathBuf> {
        let item = self.plan.items.get(index)?;
        Some(item.source.path.0.join(&item.name.0))
    }

    pub fn skip(&mut self, index: usize) -> anyhow::Result<()> {
        self.can_rename_or_skip(index)?;
        let target = self.plan.target.open()?;
        self.release_claim(index, &target);
        self.return_replaced(index, &target)?;
        if self.states[index].unlock_source.is_some() || self.states[index].unlock_target.is_some()
        {
            let source = self.plan.items[index].source.open()?;
            self.put_locks_back(index, &source, &target)?;
        }
        self.cleanup_stage(index, &target, false)?;
        self.record(Record::Skipped { index })?;
        Ok(())
    }

    /// Abandon incomplete roots and clean private copies. A quarantined original is
    /// returned only with no-replace rename and is retained if that is impossible.
    pub fn discard(&mut self) -> anyhow::Result<()> {
        if self.completion.is_some() {
            return Ok(());
        }
        let target = self.plan.target.open()?;
        for index in 0..self.states.len() {
            if self.states[index].done || self.states[index].skipped {
                continue;
            }
            ensure!(
                !self.states[index].purging,
                "This move already started removing the source. Resume it to finish recovery."
            );
            let item = &self.plan.items[index];
            if self.states[index].quarantine.is_some() {
                let parent = item.source.open()?;
                let name = component(&item.name.0)?;
                let stage = self.reopen_stage(index, &parent, true)?;
                if let Some(stage) = stage
                    && stage.stamp(OsStr::new(ITEM))?.is_some()
                {
                    stage.rename(OsStr::new(ITEM), &parent, name).context(
                        "Original location is occupied. The quarantined source is still intact",
                    )?;
                    parent.sync()?;
                    stage.sync()?;
                }
                self.cleanup_stage(index, &parent, true)?;
            }
            self.release_claim(index, &target);
            self.return_replaced(index, &target)?;
            if self.states[index].unlock_source.is_some()
                || self.states[index].unlock_target.is_some()
            {
                let source = self.plan.items[index].source.open()?;
                self.put_locks_back(index, &source, &target)?;
            }
            self.cleanup_stage(index, &target, false)?;
            self.record(Record::Skipped { index })?;
        }
        self.finish()
    }

    fn can_rename_or_skip(&self, index: usize) -> anyhow::Result<()> {
        let state = self.states.get(index).context("Invalid transfer item")?;
        ensure!(
            self.completion.is_none()
                && !state.done
                && !state.skipped
                && state.quarantine.is_none(),
            "Item is already committed or recovering"
        );
        if let Some(ready) = state.ready {
            let target = self.plan.target.open()?;
            ensure!(
                !target
                    .stamp(self.target_name(index)?)?
                    .is_some_and(|present| ready.matches_loosened(present)),
                "Item is already published",
            );
            if let Some(stage) = self.reopen_stage(index, &target, false)? {
                ensure!(
                    stage.stamp(OsStr::new(ITEM))?.is_some_and(|staged| {
                        staged == ready
                            || ready.is_read_only_folder() && ready.matches_loosened(staged)
                    }),
                    "Files retained for recovery after an interrupted publish"
                );
            }
        } else if self.plan.operation == Transfer::Move {
            let item = &self.plan.items[index];
            self.current_source(index, &item.source.open()?, component(&item.name.0)?)?;
        }
        Ok(())
    }

    fn requires_copy(&self, index: usize, item: &Item) -> bool {
        self.plan.operation != Transfer::Move
            || item.original.inode.dev != self.plan.target.inode.dev
            || self.states[index].overwrite.is_some()
            || self.states[index].stage.is_some()
    }

    fn run_item(
        &mut self,
        index: usize,
        item: &Item,
        target: &Dir,
        to: &OsStr,
        report: &mut impl FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<()> {
        let source = item.source.open()?;
        let name = component(&item.name.0)?;
        self.run_unlocked(index, item, &source, name, target, to, report)
            .map_err(|err| {
                let crashed = err
                    .chain()
                    .find_map(|cause| cause.downcast_ref::<io::Error>())
                    .is_some_and(|err| err.kind() == io::ErrorKind::Interrupted);
                // An interrupted job is resumed or discarded, and both see to the locks.
                if crashed {
                    return err;
                }
                let err = match self.put_locks_back(index, &source, target) {
                    Ok(()) => err,
                    Err(lock) => err.context(format!("It is no longer locked ({lock:#})")),
                };
                if self.plan.operation == Transfer::Move {
                    locked::explain(&source, name, err)
                } else {
                    err
                }
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn run_unlocked(
        &mut self,
        index: usize,
        item: &Item,
        source: &Dir,
        name: &OsStr,
        target: &Dir,
        to: &OsStr,
        report: &mut impl FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<()> {
        report(JobProgress::Copying { index, bytes: 0 })?;
        #[cfg_attr(target_os = "linux", allow(unused_mut))]
        let mut dropped = Dropped::default();
        locked::refuse_folder(target, &self.plan.target.path.0)?;
        if self.plan.operation == Transfer::Move {
            locked::refuse_folder(source, &item.source.path.0)?;
        }
        self.require_unlocked(index, source, name, target, to)?;
        let full = item.source.path.0.join(name);
        if !self.requires_copy(index, item) {
            let before = source.stamp(name)?;
            let published = target
                .stamp(to)?
                .is_some_and(|present| item.original.matches_after_rename(present));
            #[cfg(target_os = "macos")]
            let spelling_committed = if published
                && before.is_some()
                && name != to
                && item.source.inode == self.plan.target.inode
            {
                // APFS can find the renamed entry through its former spelling. Look at the
                // actual directory entries before recognizing an interrupted case-only rename.
                let names = source.names()?;
                !names.iter().any(|entry| entry == name) && names.iter().any(|entry| entry == to)
            } else {
                false
            };
            #[cfg(target_os = "linux")]
            let spelling_committed = false;
            if published && (before.is_none() || spelling_committed) {
                source.sync()?;
                target.sync()?;
            } else {
                let claim = coordinate::claim(&full, Access::Move, &mut || {
                    report(JobProgress::WaitingForApps)
                })?;
                self.current_source(index, source, name)?;
                self.lift_source(index, source, name)?;
                self.publish_new(index, source, name, target, to)?;
                if !target
                    .stamp(to)?
                    .is_some_and(|stamp| item.original.matches_after_rename(stamp))
                {
                    target
                        .rename(to, source, name)
                        .context("Could not return a changed source after rename")?;
                    source.sync()?;
                    target.sync()?;
                    bail!("Source changed during rename");
                }
                if let Some(claim) = claim {
                    claim.moved(&self.plan.target.path.0.join(to));
                }
                source.sync()?;
                target.sync()?;
                report(JobProgress::Published { index })?;
            }
            if let Some(lock) = self.states[index].unlock_source {
                lock.put_back(target, to)
                    .context("Moved, but not locked again")?;
            }
        } else {
            // Refuse before copying rather than leave two copies. An access rule inside a
            // folder goes with it. A read-only folder can't leave where it is either.
            let stays = || -> io::Result<bool> {
                #[cfg(target_os = "macos")]
                if !crate::native::can_move(source, name)? {
                    return Ok(true);
                }
                Ok(item.original.is_read_only_folder() && !rustix::process::geteuid().is_root())
            };
            if self.plan.operation == Transfer::Move
                && self.states[index].ready.is_none()
                && self.current_source(index, source, name).is_ok()
                && stays()?
            {
                return Err(
                    anyhow::Error::from(io::Error::from(io::ErrorKind::PermissionDenied))
                        .context("This item can't be removed from where it is. Copy it instead"),
                );
            }
            self.copy_publish(index, item, source, name, target, to, report)?;
            #[cfg(target_os = "macos")]
            {
                dropped = self.seal_published(index, target, to)?;
            }
            if self.plan.operation == Transfer::Move {
                self.remove_moved_source(index, item, source, name, target, to, report)?;
            }
            self.cleanup_stage(index, target, false)?;
        }
        let expected = self.states[index].ready.unwrap_or(item.original);
        let published = target
            .stamp(to)
            .ok()
            .flatten()
            .filter(|actual| expected.matches_after_rename(*actual));
        self.record(Record::Done {
            index,
            published,
            dropped,
        })?;
        Ok(())
    }

    /// Lock the published copy and give it its full access list, if the source had them.
    /// Runs again when a job resumes, and before a move removes its source.
    #[cfg(target_os = "macos")]
    fn seal_published(&self, index: usize, target: &Dir, to: &OsStr) -> anyhow::Result<Dropped> {
        let mut dropped = Dropped::default();
        let state = &self.states[index];
        let seal = state
            .checkpoints
            .get(Path::new(""))
            .and_then(|entry| entry.seal.as_ref());
        let Some(seal) = seal else {
            return Ok(dropped);
        };
        let file = target.open_metadata(to)?;
        let ready = state.ready.context("Copied item is not ready")?;
        ensure!(
            ready.matches_after_rename(Stamp::of(&file.metadata()?)?),
            "Copied item changed before it was finished"
        );
        crate::native::apply(&file, seal, &mut dropped).context("Finishing the copied item")?;
        tree::full_sync(&file)?;
        if crate::quirks::take(crate::quirks::CRASH_AFTER_SEAL) {
            return Err(crate::quirks::crashed().into());
        }
        Ok(dropped)
    }

    #[allow(clippy::too_many_arguments)]
    fn copy_publish(
        &mut self,
        index: usize,
        item: &Item,
        source: &Dir,
        name: &OsStr,
        target: &Dir,
        to: &OsStr,
        report: &mut impl FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<()> {
        let temp_name = OsStr::new(ITEM);
        if let Some(ready) = self.states[index].ready {
            if target
                .stamp(to)?
                .is_some_and(|present| ready.matches_loosened(present))
            {
                target.tighten(to, ready)?;
                if let Some(stage) = self.reopen_stage(index, target, false)? {
                    self.check_replaced(index, &stage)?;
                    stage.sync()?;
                }
                target.sync()?;
                return Ok(());
            }
            let stage = self
                .reopen_stage(index, target, false)?
                .context("Copied item is missing")?;
            ensure!(
                stage.stamp(temp_name)?.is_some_and(|staged| {
                    staged == ready || ready.is_read_only_folder() && ready.matches_loosened(staged)
                }),
                "Staged copy changed"
            );
            self.publish_ready(index, &stage, target, to, report)?;
            report(JobProgress::Published { index })?;
            return Ok(());
        }
        if self.states[index].overwrite.is_none() && target.stamp(to)?.is_some() {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
        }
        let original = self.current_source(index, source, name)?;
        let stage = self.open_stage(index, target, false)?;
        if self.plan.operation == Transfer::Link {
            stage.remove_private(temp_name)?;
            stage.symlink(temp_name, &item.source.path.0.join(name))?;
        } else {
            let before = self.states[index].checkpoints.clone();
            let mut bytes = 0_u64;
            let mut dropped = Dropped::default();
            // The entry reached, told with the progress report that follows at once: both go
            // through `report`.
            let entered = std::cell::RefCell::new(None::<(PathBuf, bool)>);
            #[cfg(target_os = "macos")]
            let plain = self.no_companions && !crate::native::stores_attributes(target);
            let copied = tree::copy_resume(
                source,
                name,
                &stage,
                temp_name,
                original,
                &mut CopyHooks {
                    before: &before,
                    progress: &mut |count| {
                        if let Some((path, file)) = entered.borrow_mut().take() {
                            report(JobProgress::Entering { index, path, file })?;
                        }
                        bytes = bytes.saturating_add(count);
                        report(JobProgress::Copying { index, bytes })
                    },
                    entering: &mut |relative, file| {
                        let path = if relative.as_os_str().is_empty() {
                            PathBuf::from(name)
                        } else {
                            Path::new(name).join(relative)
                        };
                        *entered.borrow_mut() = Some((path, file));
                    },
                    save: &mut |entry| {
                        let record = entry.map(|entry| Record::Checkpoint { index, entry });
                        self.checkpoint(record, &stage)
                            .map_err(|err| io::Error::other(err.into_boxed_dyn_error()))
                    },
                    dropped: &mut dropped,
                    resumed: true,
                    #[cfg(target_os = "macos")]
                    plain,
                    #[cfg(target_os = "macos")]
                    outside: Some(crate::native::Outside::of(&source.open_metadata(name)?)?),
                },
            )
            .context("Writing staged copy");
            #[cfg(target_os = "macos")]
            {
                // An interrupted copy keeps what it has.
                let settled = self.settle(&stage);
                copied?;
                settled?;
            }
            #[cfg(target_os = "linux")]
            copied?;
        }
        stage.sync()?;
        let stamp = stage.stamp(temp_name)?.context("Staged item is missing")?;
        self.record(Record::Ready { index, stamp })?;
        report(JobProgress::Ready { index })?;
        self.publish_ready(index, &stage, target, to, report)?;
        report(JobProgress::Published { index })?;
        Ok(())
    }

    fn publish_ready(
        &mut self,
        index: usize,
        stage: &Dir,
        target: &Dir,
        to: &OsStr,
        report: &mut impl FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<()> {
        let ready = self.states[index]
            .ready
            .context("Copied item is not ready")?;
        stage.loosen(OsStr::new(ITEM), ready)?;
        if let Some(expected) = self.states[index].overwrite {
            let _claim = coordinate::claim(
                &self.plan.target.path.0.join(to),
                Access::Replace,
                &mut || report(JobProgress::WaitingForApps),
            )?;
            self.publish_over(index, expected, stage, target, to)?;
        } else {
            self.publish_new(index, stage, OsStr::new(ITEM), target, to)?;
        }
        if ready.is_read_only_folder() && crate::quirks::take(crate::quirks::CRASH_BEFORE_TIGHTEN) {
            return Err(crate::quirks::crashed().into());
        }
        target.tighten(to, ready)?;
        #[cfg(target_os = "macos")]
        if self.no_companions && !crate::native::stores_attributes(target) {
            target.drop_mark(to)?;
        }
        stage.sync()?;
        target.sync()?;
        Ok(())
    }

    /// Move `from` (a staged item, or the source of a move) to `to` without replacing anything. Where the filesystem refuses
    /// `RENAME_NOREPLACE` the name is claimed first; the claim is journaled so a resumed job
    /// renames over its own claim instead of reporting a conflict with it.
    fn publish_new(
        &mut self,
        index: usize,
        parent: &Dir,
        from: &OsStr,
        target: &Dir,
        to: &OsStr,
    ) -> anyhow::Result<()> {
        if let Some((name, claim)) = self.states[index].claim.clone()
            && name.0.as_os_str() == to
            && target.is_claim(to, claim)?
        {
            parent.replace_claim(from, target, to, claim)?;
            return Ok(());
        }
        let name = Bytes(to.into());
        parent.rename_claiming(from, target, to, &mut |stamp| {
            self.record(Record::Claim {
                index,
                name: name.clone(),
                stamp,
            })
            .map_err(|err| io::Error::other(err.into_boxed_dyn_error()))
        })?;
        Ok(())
    }

    /// Replace `to`, which must still be `expected`. With `RENAME_EXCHANGE` the two swap in one
    /// step. Shares (EINVAL) and a Mac's exFAT and HFS+ disks (ENOTSUP) have no exchange, so
    /// there the old item first moves into the stage as [`DISPLACED`], then the new one publishes as if `to` were free. A resumed job
    /// finds the old item in the stage and carries on from there.
    fn publish_over(
        &mut self,
        index: usize,
        expected: Stamp,
        stage: &Dir,
        target: &Dir,
        to: &OsStr,
    ) -> anyhow::Result<()> {
        let temp = OsStr::new(ITEM);
        let displaced = OsStr::new(DISPLACED);
        let different = || {
            anyhow::Error::from(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "A different item was found during overwrite",
            ))
        };
        if let Some(old) = stage.stamp(displaced)? {
            // Resuming: the old item is already aside.
            if !expected.matches_after_rename(old) {
                return Err(different());
            }
            // An interrupted link-and-unlink move can leave the old name too.
            if target
                .stamp(to)?
                .is_some_and(|present| present.inode == old.inode)
            {
                target.unlink(to)?;
            }
            return self.publish_new(index, stage, OsStr::new(ITEM), target, to);
        }
        let unlock = self.states[index].unlock_target;
        let Some(present) = target.stamp(to)?.filter(|now| {
            *now == expected
                || unlock.is_some_and(|lock| lock.covers(*now))
                    && expected.matches_after_rename(*now)
        }) else {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Destination changed before overwrite",
            )
            .into());
        };
        if unlock.is_some() {
            locked::unlock(target, to, present)?;
        }
        match stage.exchange(temp, target, to) {
            Ok(()) => {
                if let Err(err) = self.check_replaced(index, stage) {
                    let current = target.stamp(to)?;
                    if self.states[index]
                        .ready
                        .zip(current)
                        .is_some_and(|(ready, actual)| ready.matches_after_rename(actual))
                    {
                        stage
                            .exchange(temp, target, to)
                            .context("Both entries retained. Could not reverse overwrite")?;
                        stage.sync()?;
                        target.sync()?;
                    }
                    return Err(err);
                }
                return Ok(());
            }
            Err(err)
                if err
                    .raw_os_error()
                    .map(rustix::io::Errno::from_raw_os_error)
                    .is_some_and(tree::rename_flags_unsupported) => {}
            Err(err) => return Err(err.into()),
        }
        target.rename(to, stage, displaced)?;
        let old = stage
            .stamp(displaced)?
            .context("The replaced item is missing")?;
        if !expected.matches_after_rename(old) {
            stage
                .rename(displaced, target, to)
                .context("Both entries retained. Could not return the replaced item")?;
            return Err(different());
        }
        stage.sync()?;
        target.sync()?;
        if crate::quirks::take(crate::quirks::CRASH_AFTER_DISPLACE) {
            return Err(crate::quirks::crashed().into());
        }
        if let Err(err) = self.publish_new(index, stage, OsStr::new(ITEM), target, to) {
            let interrupted = err
                .chain()
                .find_map(|cause| cause.downcast_ref::<io::Error>())
                .is_some_and(|err| err.kind() == io::ErrorKind::Interrupted);
            // Don't leave the destination empty: put the old item back.
            if !interrupted && target.stamp(to)?.is_none() {
                stage
                    .rename(displaced, target, to)
                    .context("Could not return the replaced item. It is in the stage")?;
            }
            return Err(err);
        }
        Ok(())
    }

    /// After an overwrite, what the stage holds of the old item is the item the conflict
    /// showed: in `ITEM` after an exchange, in `DISPLACED` without one. A stage entry that is
    /// the new item (a hard link left by an interrupted publish) is fine too.
    fn check_replaced(&self, index: usize, stage: &Dir) -> anyhow::Result<()> {
        if let Some(expected) = self.states[index].overwrite {
            let ready = self.states[index].ready;
            for name in [ITEM, DISPLACED] {
                if let Some(actual) = stage.stamp(OsStr::new(name))?
                    && !expected.matches_after_rename(actual)
                    && !ready.is_some_and(|ready| ready.matches_after_rename(actual))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "A different item was found during overwrite",
                    )
                    .into());
                }
            }
        }
        Ok(())
    }

    /// An overwrite that moved the old item aside ([`DISPLACED`]) but never published the new
    /// one is being given up: the old item gets its name back. If something else has the name
    /// by now, the old item stays where it is and the error says where.
    fn return_replaced(&self, index: usize, target: &Dir) -> anyhow::Result<()> {
        let displaced = OsStr::new(DISPLACED);
        let Some(stage) = self.reopen_stage(index, target, false)? else {
            return Ok(());
        };
        let Some(old) = stage.stamp(displaced)? else {
            return Ok(());
        };
        let to = self.target_name(index)?;
        if let Some(present) = target.stamp(to)?
            && (present.inode == old.inode
                || self.states[index]
                    .ready
                    .is_some_and(|ready| ready.matches_after_rename(present)))
        {
            // It still has its name too, or the new item was published after all.
            return Ok(());
        }
        stage.rename(displaced, target, to).with_context(|| {
            let kept = self.stage_name(index, false).map(|stage| {
                let folder = &self.plan.target.path.0;
                folder.join(stage).join(displaced).display().to_string()
            });
            format!(
                "The replaced item is kept in {}",
                kept.unwrap_or_else(|_| "the job's folder".into())
            )
        })?;
        target.sync()?;
        stage.sync()?;
        Ok(())
    }

    /// Remove an empty claim an interrupted publish left at the item's old target name.
    fn release_claim(&self, index: usize, target: &Dir) {
        if let Some((name, claim)) = &self.states[index].claim
            && let Ok(name) = component(&name.0)
        {
            target.release_claim(name, *claim);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn remove_moved_source(
        &mut self,
        index: usize,
        item: &Item,
        source: &Dir,
        name: &OsStr,
        target: &Dir,
        to: &OsStr,
        report: &mut impl FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<()> {
        let held = OsStr::new(ITEM);
        let mut check = || report(JobProgress::Published { index });
        let mut claim = None;
        let stage = if self.states[index].purging {
            let Some(stage) = self.reopen_stage(index, source, true)? else {
                return Ok(());
            };
            stage
        } else {
            let stage = self.open_stage(index, source, true)?;
            // A claim a crash left here needs no note, as nothing else writes to this folder.
            // It is empty, and the source still has its name.
            if let Some(claim) = stage.stamp(held)?
                && !item.original.matches_after_rename(claim)
                && self.current_source(index, source, name).is_ok()
            {
                stage.release_claim(held, claim);
            }
            if stage.stamp(held)?.is_none() {
                self.current_source(index, source, name)?;
                tree::verify(source, name, target, to, &mut check)
                    .context("Destination differs from source. Source was kept")?;
                claim =
                    coordinate::claim(&item.source.path.0.join(name), Access::Move, &mut check)?;
                self.current_source(index, source, name)?;
                self.lift_source(index, source, name)?;
                source.rename(name, &stage, held)?;
                source.sync()?;
                stage.sync()?;
            }
            let actual = stage
                .stamp(held)?
                .context("Quarantined source is missing")?;
            ensure!(
                item.original.matches_after_rename(actual),
                "Quarantined source changed"
            );
            report(JobProgress::SourceQuarantined { index })?;
            if let Err(err) = tree::verify(&stage, held, target, to, &mut || {
                report(JobProgress::Published { index })
            }) {
                stage
                    .rename(held, source, name)
                    .context("Restoring source failed. It is still in quarantine")?;
                source.sync()?;
                stage.sync()?;
                return Err(err).context("Destination differs from source. Source was kept");
            }
            if let Some(claim) = claim {
                claim.moved(&self.plan.target.path.0.join(to));
            }
            self.record(Record::Purge { index })?;
            report(JobProgress::SourcePurgeStarted { index })?;
            stage
        };
        if stage.stamp(held)?.is_some() {
            tree::purge_verified(&stage, held, target, to, &mut || {
                report(JobProgress::Published { index })
            })?;
        }
        stage.sync()?;
        self.cleanup_stage(index, source, true)?;
        Ok(())
    }

    fn target_name(&self, index: usize) -> io::Result<&OsStr> {
        let item = &self.plan.items[index];
        let name = self.states[index]
            .renamed_to
            .as_ref()
            .or(item.requested_name.as_ref())
            .unwrap_or(&item.name);
        component(&name.0)
    }

    fn stage_name(&self, index: usize, quarantine: bool) -> anyhow::Result<OsString> {
        let stem = self.path.file_stem().context("Missing job ID")?;
        let mut name = OsString::from(".xxpart-");
        name.push(stem);
        name.push(format!(
            "-{index}{}",
            if quarantine { "-source" } else { "" }
        ));
        Ok(name)
    }

    fn open_stage(&mut self, index: usize, parent: &Dir, quarantine: bool) -> anyhow::Result<Dir> {
        if let Some(stage) = self.reopen_stage(index, parent, quarantine)? {
            return Ok(stage);
        }
        let name = self.stage_name(index, quarantine)?;
        let stage = match parent.make(&name) {
            Ok(stage) => stage,
            // mkdir may have committed just before its journal record. Adopt only an
            // empty directory with the same owner and private mode.
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                let stage = parent.open(&name)?;
                let meta = parent.entry_metadata(&name)?;
                ensure!(
                    meta.uid() == self.journal.metadata()?.uid()
                        && meta.mode() & 0o777 == 0o700
                        && stage.names()?.is_empty(),
                    "Unrecognized transfer stage",
                );
                stage
            }
            Err(err) => return Err(err.into()),
        };
        parent.sync()?;
        let inode = stage.inode()?;
        self.record(if quarantine {
            Record::Quarantine { index, inode }
        } else {
            Record::Stage { index, inode }
        })?;
        Ok(stage)
    }

    fn reopen_stage(
        &self,
        index: usize,
        parent: &Dir,
        quarantine: bool,
    ) -> anyhow::Result<Option<Dir>> {
        let item = &self.states[index];
        let Some(inode) = (if quarantine {
            item.quarantine
        } else {
            item.stage
        }) else {
            return Ok(None);
        };
        match parent.open(&self.stage_name(index, quarantine)?) {
            Ok(dir) => {
                ensure!(dir.inode()? == inode, "Transfer stage changed");
                Ok(Some(dir))
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    fn cleanup_stage(&self, index: usize, parent: &Dir, quarantine: bool) -> anyhow::Result<()> {
        if let Some(stage) = self.reopen_stage(index, parent, quarantine)? {
            if quarantine {
                ensure!(
                    stage.names()?.is_empty(),
                    "Quarantine still contains the source"
                );
            } else {
                // A hard link the fallback publish left behind is the published item under a
                // second name: same inode, only its ctime changed.
                if let Some(ready) = self.states[index].ready
                    && let Some(staged) = stage.stamp(OsStr::new(ITEM))?
                    && !ready.matches_after_rename(staged)
                {
                    ensure!(
                        self.states[index].overwrite.is_some(),
                        "Transfer stage contains a different item"
                    );
                    self.check_replaced(index, &stage)?;
                }
                if stage.stamp(OsStr::new(DISPLACED))?.is_some() {
                    self.check_replaced(index, &stage)?;
                    stage.remove_private(OsStr::new(DISPLACED))?;
                }
                stage.remove_private(OsStr::new(ITEM))?;
            }
            let stage_name = self.stage_name(index, quarantine)?;
            ensure!(
                parent.stamp(&stage_name)?.map(|stamp| stamp.inode) == Some(stage.inode()?),
                "Transfer stage changed"
            );
            parent.remove_empty(&stage_name)?;
            parent.sync()?;
        }
        Ok(())
    }

    fn record(&mut self, record: Record) -> anyhow::Result<()> {
        self.save(&record)?;
        apply(&mut self.states, &mut self.completion, record)
    }

    /// Keep a copied item. The journal mustn't list one whose data could still be lost, so on a
    /// Mac it waits for the next time that everything is settled.
    /// `None` settles now.
    fn checkpoint(&mut self, record: Option<Record>, stage: &Dir) -> anyhow::Result<()> {
        #[cfg(target_os = "linux")]
        {
            let _ = stage;
            record.map_or(Ok(()), |record| self.record(record))
        }
        #[cfg(target_os = "macos")]
        {
            let now = record.is_none();
            if let Some(record) = record {
                apply(&mut self.states, &mut self.completion, record.clone())?;
                self.unsettled.0.push(record);
            }
            if now || self.unsettled.1.elapsed() >= SETTLE_AFTER {
                self.settle(stage)?;
            }
            Ok(())
        }
    }

    /// One flush for all the items copied since the last, and one for the journal.
    #[cfg(target_os = "macos")]
    fn settle(&mut self, stage: &Dir) -> anyhow::Result<()> {
        let records = std::mem::take(&mut self.unsettled.0);
        if !records.is_empty() {
            stage.sync()?;
            self.save_all(&records)?;
        }
        self.unsettled.1 = std::time::Instant::now();
        Ok(())
    }

    fn finish(&mut self) -> anyhow::Result<()> {
        self.record(Record::Finished {
            completed_at: Some(SystemTime::now()),
        })
    }

    fn save(&mut self, record: &Record) -> anyhow::Result<()> {
        self.save_all(std::slice::from_ref(record))
    }

    fn save_all(&mut self, records: &[Record]) -> anyhow::Result<()> {
        let mut bytes = Vec::new();
        for record in records {
            serde_json::to_writer(&mut bytes, record)?;
            bytes.push(b'\n');
        }
        let start = self.journal.stream_position().map_err(JournalWrite)?;
        if let Err(err) = self
            .journal
            .write_all(&bytes)
            .and_then(|()| sync_journal(&self.journal))
        {
            let _ = self.journal.set_len(start);
            let _ = sync_journal(&self.journal);
            let _ = self.journal.seek(io::SeekFrom::Start(start));
            return Err(JournalWrite(err).into());
        }
        Ok(())
    }
}

fn sync_journal(file: &File) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    return file.sync_data();
    #[cfg(target_os = "macos")]
    tree::full_sync(file)
}

fn apply(
    states: &mut [ItemState],
    completion: &mut Option<SystemTime>,
    record: Record,
) -> anyhow::Result<()> {
    fn state(states: &mut [ItemState], index: usize) -> anyhow::Result<&mut ItemState> {
        states.get_mut(index).context("Invalid journal item")
    }
    match record {
        Record::Name { index, name } => {
            let state = state(states, index)?;
            state.renamed_to = Some(name);
            state.overwrite = None;
            state.unlock_target = None;
        }
        Record::Stage { index, inode } => {
            let state = state(states, index)?;
            if state.stage != Some(inode) {
                state.checkpoints.clear();
            }
            state.stage = Some(inode);
        }
        Record::Checkpoint { index, entry } => {
            state(states, index)?
                .checkpoints
                .insert(entry.relative.0.clone(), entry);
        }
        Record::Ready { index, stamp } => state(states, index)?.ready = Some(stamp),
        Record::Overwrite { index, expected } => state(states, index)?.overwrite = Some(expected),
        Record::Unlock {
            index,
            source,
            target,
        } => {
            let state = state(states, index)?;
            state.unlock_source = source.or(state.unlock_source);
            state.unlock_target = target.or(state.unlock_target);
        }
        Record::Claim { index, name, stamp } => state(states, index)?.claim = Some((name, stamp)),
        Record::Quarantine { index, inode } => state(states, index)?.quarantine = Some(inode),
        Record::Purge { index } => state(states, index)?.purging = true,
        Record::Done {
            index,
            published,
            dropped,
        } => {
            let state = state(states, index)?;
            state.done = true;
            state.published = published;
            state.dropped = dropped;
        }
        Record::Skipped { index } => state(states, index)?.skipped = true,
        Record::Finished { completed_at } => {
            *completion = Some(completed_at.unwrap_or(SystemTime::UNIX_EPOCH));
        }
        Record::UndoStarted { index } => state(states, index)?.undo_started = true,
        Record::UndoMove { index, journal } => state(states, index)?.undo_move = Some(journal),
        Record::Undone { index, restored } => {
            let state = state(states, index)?;
            state.undone = true;
            state.restored = restored;
        }
        Record::Plan { .. } => bail!("Unexpected plan after first journal record"),
    }
    Ok(())
}

/// "a.tar.gz" → ("a", "tar.gz"): known double extensions stay together, so a kept copy is
/// "a (2).tar.gz" rather than "a.tar (2).gz". Dotfiles keep their name as the stem.
pub(crate) fn split_extension(name: &OsStr) -> (&OsStr, Option<&OsStr>) {
    let bytes = name.as_bytes();
    let lower = bytes.to_ascii_lowercase();
    for compound in [
        &b".tar.gz"[..],
        b".tar.xz",
        b".tar.zst",
        b".tar.bz2",
        b".tar.lz",
        b".tar.lzma",
    ] {
        if lower.len() > compound.len() && lower.ends_with(compound) {
            let cut = bytes.len() - compound.len();
            return (
                OsStr::from_bytes(&bytes[..cut]),
                Some(OsStr::from_bytes(&bytes[cut + 1..])),
            );
        }
    }
    match bytes.iter().rposition(|&b| b == b'.') {
        Some(0) | None => (name, None),
        Some(i) => (
            OsStr::from_bytes(&bytes[..i]),
            Some(OsStr::from_bytes(&bytes[i + 1..])),
        ),
    }
}

fn default_states(plan: &Plan) -> Vec<ItemState> {
    (0..plan.items.len())
        .map(|_| ItemState::default())
        .collect()
}

pub fn pending_jobs(job_dir: &Path) -> Vec<PendingJob> {
    let Ok(entries) = fs::read_dir(job_dir) else {
        return Vec::new();
    };
    let mut pending = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension() == Some(OsStr::new("jsonl"))
            && !crate::archive::is_archive_journal(&path)
            && let Ok(job) = Job::open(&path)
            && job.completion.is_none()
            && !job.plan.internal
        {
            pending.push(job.summary());
        }
    }
    pending.sort_by(|a, b| a.journal.cmp(&b.journal));
    pending
}

/// Redo of a move (V15): the items moved again, to their names in `target`, as an ordinary
/// move job, which Undo takes back like any other.
pub(crate) fn redo_moves(
    history: &Path,
    target: PinnedDir,
    items: Vec<(EntryRef, Bytes, Counts)>,
) -> anyhow::Result<usize> {
    let cached_writes = tree::writes_cached(&target.path.0);
    let mut job = Job::start_plan(
        history,
        Plan {
            version: VERSION,
            operation: Transfer::Move,
            target,
            items: (items.into_iter())
                .map(|(from, name, counts)| Item {
                    source: from.parent,
                    name: from.name,
                    requested_name: Some(name),
                    original: from.stamp,
                    counts,
                })
                .collect(),
            internal: false,
            cached_writes,
        },
    )?;
    let result = job.run(|_| Ok(()))?;
    if let Some(error) = result.errors.into_iter().next() {
        return Err(error.error)
            .with_context(|| format!("Moving to {}", error.destination.display()));
    }
    Ok(result.completed)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_both_names() {
        let split = |n: &str| {
            let (a, b) = split_extension(OsStr::new(n));
            (
                a.to_string_lossy().into_owned(),
                b.map(|b| b.to_string_lossy().into_owned()),
            )
        };
        assert_eq!(split("a.tar.gz"), ("a".into(), Some("tar.gz".into())));
        assert_eq!(split("Report.PDF"), ("Report".into(), Some("PDF".into())));
        assert_eq!(split(".bashrc"), (".bashrc".into(), None));
        assert_eq!(split("Makefile"), ("Makefile".into(), None));
        assert_eq!(split(".tar.gz"), (".tar".into(), Some("gz".into())));
    }

    #[test]
    fn space_rule() {
        let counts = |bytes, allocated| Counts {
            entries: 1,
            bytes,
            allocated,
        };
        let needed = |copies: &[(Counts, bool)]| space_needed(copies.iter().copied());
        assert_eq!(needed(&[(counts(10, 4), false), (counts(5, 0), false)]), 9);
        assert_eq!(
            needed(&[(counts(10, 10), true), (counts(5, 5), false)]),
            5,
            "copies that share their data take no space up front"
        );
    }
}
