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
use crate::tree::{
    self, Bytes, Checkpoint, CopyHooks, Counts, Dir, Dropped, Inode, Kind, PinnedDir, Stamp,
    component,
};
use crate::undo::{EntryRef, StampAliases};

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

#[derive(Default)]
struct ItemState {
    renamed_to: Option<Bytes>,
    stage: Option<Inode>,
    ready: Option<Stamp>,
    overwrite: Option<Stamp>,
    claim: Option<(Bytes, Stamp)>,
    checkpoints: BTreeMap<PathBuf, Checkpoint>,
    quarantine: Option<Inode>,
    purging: bool,
    done: bool,
    published: Option<Stamp>,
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
    pub error: anyhow::Error,
}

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

/// Whether `needed` bytes fit in `available`. Same-filesystem copies on a reflink filesystem
/// (btrfs, XFS) share extents and need no space up front, so they always pass.
pub(crate) fn space_shortfall(needed: u64, available: u64, all_reflinkable: bool) -> bool {
    !all_reflinkable && needed > available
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
    /// What this run's copies left out (not journaled: a resumed run reports its own).
    dropped: Dropped,
}

impl Job {
    /// Plan all roots and make the intent durable before touching data on either filesystem.
    pub fn create(
        job_dir: &Path,
        sources: &[PathBuf],
        target: &Path,
        operation: Transfer,
        report: impl FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<Self> {
        Self::create_named(job_dir, sources, target, operation, None, report)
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
        let mut items = Vec::with_capacity(sources.len());
        let mut paths = HashSet::new();
        let mut names = HashSet::new();
        let mut totals = Counts::default();
        for (index, path) in sources.iter().enumerate() {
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
                names.insert(output.to_os_string()),
                "More than one item has the same destination name"
            );
            ensure!(
                operation != Transfer::Move || source.inode != target.inode || name != output,
                "Choose a different destination folder"
            );
            let dir = source.open()?;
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
                tree::scan(&dir, name, original, &mut |count| {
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
                let Some(index) = waiting.iter().position(|item| {
                    item.requested_name.as_ref().is_some_and(|name| {
                        !waiting
                            .iter()
                            .any(|other| other.source.inode == target.inode && other.name == *name)
                    })
                }) else {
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
            dropped: Dropped::default(),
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
            if reader.read_until(b'\n', &mut buffer)? == 0 || !buffer.ends_with(b"\n") {
                break;
            }
            let record: Record = serde_json::from_slice(&buffer)?;
            apply(&mut states, &mut completion, record)?;
            valid += buffer.len() as u64;
        }
        if valid != journal.metadata()?.len() {
            journal.set_len(valid)?;
            journal.sync_data()?;
        }
        journal.seek(io::SeekFrom::End(0))?;
        Ok(Self {
            _lock: lock,
            journal,
            path: path.to_path_buf(),
            plan,
            states,
            completion,
            dropped: Dropped::default(),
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
    ) -> anyhow::Result<usize> {
        let mut completed = 0;
        for index in (0..self.states.len()).rev() {
            let state = &self.states[index];
            if !state.can_undo() {
                continue;
            }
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
                    let reverse = Job::start_plan(
                        history,
                        Plan {
                            version: VERSION,
                            operation: Transfer::Move,
                            target: item.source.clone(),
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
                let result = inverse.run(|_| Ok(()))?;
                if let Some(error) = result.errors.into_iter().next() {
                    return Err(error.error)
                        .with_context(|| format!("Restoring {}", error.destination.display()));
                }
                ensure!(result.completed == 1, "Reverse move did not finish");
                inverse.states[0].published
            } else {
                if !state.undo_started {
                    entry.require_current()?;
                    self.record(Record::UndoStarted { index })?;
                }
                let checkpoints = &self.states[index].checkpoints;
                entry.trash_if_present(
                    trash,
                    |path| checkpoints.get(path).map(|checkpoint| checkpoint.staged),
                    aliases,
                )?;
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
                        error: err,
                    });
                }
            }
        }
        if outcome.errors.is_empty() {
            self.finish()?;
        }
        outcome.permissions_dropped = self.dropped.modes;
        Ok(outcome)
    }

    /// Refuse before the first write when the remaining copies can't fit. Items that already
    /// have a stage are left out: their partial data is on disk already.
    fn check_space(&self) -> anyhow::Result<()> {
        let mut needed = 0_u64;
        let mut all_reflinkable = true;
        for (index, item) in self.plan.items.iter().enumerate() {
            let state = &self.states[index];
            if state.done || state.skipped || state.stage.is_some() {
                continue;
            }
            if !self.requires_copy(index, item) || self.plan.operation == Transfer::Link {
                continue;
            }
            let size = if item.counts.allocated > 0 {
                item.counts.allocated
            } else {
                item.counts.bytes
            };
            needed = needed.saturating_add(size);
            if item.original.inode.dev != self.plan.target.inode.dev {
                all_reflinkable = false;
            }
        }
        if needed == 0 {
            return Ok(());
        }
        let target = &self.plan.target.path.0;
        if all_reflinkable {
            const BTRFS: i64 = 0x9123_683e;
            const XFS: i64 = 0x5846_5342;
            // `f_type`'s integer type differs between architectures.
            #[allow(clippy::unnecessary_cast)]
            let kind = rustix::fs::statfs(target)
                .map(|st| st.f_type as i64)
                .unwrap_or(0);
            all_reflinkable = kind == BTRFS || kind == XFS;
        }
        let st = rustix::fs::statvfs(target)?;
        let available = st.f_bavail.saturating_mul(st.f_frsize);
        if space_shortfall(needed, available, all_reflinkable) {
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
        let item = &self.plan.items[index];
        let original = component(&item.requested_name.as_ref().unwrap_or(&item.name).0)?;
        let (stem, extension) = split_extension(original);
        for count in 2.. {
            let mut name = stem.as_bytes().to_vec();
            name.extend_from_slice(format!(" ({count})").as_bytes());
            if let Some(extension) = extension {
                name.push(b'.');
                name.extend_from_slice(extension.as_bytes());
            }
            let name = OsString::from_vec(name);
            let reserved = (0..self.states.len()).any(|other| {
                other != index && self.target_name(other).is_ok_and(|chosen| chosen == name)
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

    pub fn skip(&mut self, index: usize) -> anyhow::Result<()> {
        self.can_rename_or_skip(index)?;
        let target = self.plan.target.open()?;
        self.release_claim(index, &target);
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
                    .is_some_and(|present| ready.matches_after_rename(present)),
                "Item is already published",
            );
            if let Some(stage) = self.reopen_stage(index, &target, false)? {
                ensure!(
                    stage.stamp(OsStr::new(ITEM))? == Some(ready),
                    "Files retained for recovery after an interrupted publish"
                );
            }
        } else if self.plan.operation == Transfer::Move {
            let item = &self.plan.items[index];
            let source = item.source.open()?;
            ensure!(
                source.stamp(component(&item.name.0)?)? == Some(item.original),
                "Source changed"
            );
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
        report(JobProgress::Copying { index, bytes: 0 })?;
        let source = item.source.open()?;
        let name = component(&item.name.0)?;
        if !self.requires_copy(index, item) {
            if source.stamp(name)?.is_none()
                && target
                    .stamp(to)?
                    .is_some_and(|present| item.original.matches_after_rename(present))
            {
                source.sync()?;
                target.sync()?;
            } else {
                ensure!(
                    source.stamp(name)? == Some(item.original),
                    "Source changed since planning"
                );
                source.rename(name, target, to)?;
                if !target
                    .stamp(to)?
                    .is_some_and(|stamp| item.original.matches_after_rename(stamp))
                {
                    target
                        .rename(to, &source, name)
                        .context("Could not return a changed source after rename")?;
                    source.sync()?;
                    target.sync()?;
                    bail!("Source changed during rename");
                }
                source.sync()?;
                target.sync()?;
                report(JobProgress::Published { index })?;
            }
        } else {
            self.copy_publish(index, item, &source, name, target, to, report)?;
            if self.plan.operation == Transfer::Move {
                self.remove_moved_source(index, item, &source, name, target, to, report)?;
            }
            self.cleanup_stage(index, target, false)?;
        }
        let expected = self.states[index].ready.unwrap_or(item.original);
        let published = target
            .stamp(to)
            .ok()
            .flatten()
            .filter(|actual| expected.matches_after_rename(*actual));
        self.record(Record::Done { index, published })?;
        Ok(())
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
                .is_some_and(|present| ready.matches_after_rename(present))
            {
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
                stage.stamp(temp_name)? == Some(ready),
                "Staged copy changed"
            );
            self.publish_ready(index, &stage, target, to)?;
            report(JobProgress::Published { index })?;
            return Ok(());
        }
        if self.states[index].overwrite.is_none() && target.stamp(to)?.is_some() {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
        }
        ensure!(
            source.stamp(name)? == Some(item.original),
            "Source changed since planning"
        );
        let stage = self.open_stage(index, target, false)?;
        if self.plan.operation == Transfer::Link {
            stage.remove_private(temp_name)?;
            stage.symlink(temp_name, &item.source.path.0.join(name))?;
        } else {
            let before = self.states[index].checkpoints.clone();
            let mut bytes = 0_u64;
            let mut dropped = Dropped::default();
            tree::copy_resume(
                source,
                name,
                &stage,
                temp_name,
                item.original,
                &mut CopyHooks {
                    before: &before,
                    progress: &mut |count| {
                        bytes = bytes.saturating_add(count);
                        report(JobProgress::Copying { index, bytes })
                    },
                    save: &mut |entry| {
                        self.record(Record::Checkpoint { index, entry })
                            .map_err(|err| io::Error::other(err.into_boxed_dyn_error()))
                    },
                    dropped: &mut dropped,
                },
            )
            .context("Writing staged copy")?;
            self.dropped.modes |= dropped.modes;
        }
        stage.sync()?;
        let stamp = stage.stamp(temp_name)?.context("Staged item is missing")?;
        self.record(Record::Ready { index, stamp })?;
        report(JobProgress::Ready { index })?;
        self.publish_ready(index, &stage, target, to)?;
        report(JobProgress::Published { index })?;
        Ok(())
    }

    fn publish_ready(
        &mut self,
        index: usize,
        stage: &Dir,
        target: &Dir,
        to: &OsStr,
    ) -> anyhow::Result<()> {
        if let Some(expected) = self.states[index].overwrite {
            self.publish_over(index, expected, stage, target, to)?;
        } else {
            self.publish_new(index, stage, target, to)?;
        }
        stage.sync()?;
        target.sync()?;
        Ok(())
    }

    /// Move the staged item to `to` without replacing anything. Where the filesystem refuses
    /// `RENAME_NOREPLACE` the name is claimed first; the claim is journaled so a resumed job
    /// renames over its own claim instead of reporting a conflict with it.
    fn publish_new(
        &mut self,
        index: usize,
        stage: &Dir,
        target: &Dir,
        to: &OsStr,
    ) -> anyhow::Result<()> {
        let temp = OsStr::new(ITEM);
        if let Some((name, claim)) = self.states[index].claim.clone()
            && name.0.as_os_str() == to
            && target.is_claim(to, claim)?
        {
            stage.replace_claim(temp, target, to, claim)?;
            return Ok(());
        }
        let name = Bytes(to.into());
        stage.rename_claiming(temp, target, to, &mut |stamp| {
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
    /// step. Shares have no exchange (EINVAL), so there the old item first moves into the
    /// stage as [`DISPLACED`], then the new one publishes as if `to` were free. A resumed job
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
            return self.publish_new(index, stage, target, to);
        }
        if target.stamp(to)? != Some(expected) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Destination changed before overwrite",
            )
            .into());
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
            Err(err) if err.raw_os_error() == Some(rustix::io::Errno::INVAL.raw_os_error()) => {}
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
        if let Err(err) = self.publish_new(index, stage, target, to) {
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
        let stage = if self.states[index].purging {
            let Some(stage) = self.reopen_stage(index, source, true)? else {
                return Ok(());
            };
            stage
        } else {
            let stage = self.open_stage(index, source, true)?;
            if stage.stamp(held)?.is_none() {
                ensure!(
                    source.stamp(name)? == Some(item.original),
                    "Source changed since planning"
                );
                tree::verify(source, name, target, to, &mut check)
                    .context("Destination differs from source. Source was kept")?;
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
                let meta = fs::symlink_metadata(parent.path(&name))?;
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

    fn finish(&mut self) -> anyhow::Result<()> {
        self.record(Record::Finished {
            completed_at: Some(SystemTime::now()),
        })
    }

    fn save(&mut self, record: &Record) -> anyhow::Result<()> {
        let mut bytes = serde_json::to_vec(record)?;
        bytes.push(b'\n');
        let start = self.journal.stream_position().map_err(JournalWrite)?;
        if let Err(err) = self
            .journal
            .write_all(&bytes)
            .and_then(|()| self.journal.sync_data())
        {
            let _ = self.journal.set_len(start);
            let _ = self.journal.sync_data();
            let _ = self.journal.seek(io::SeekFrom::Start(start));
            return Err(JournalWrite(err).into());
        }
        Ok(())
    }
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
        Record::Claim { index, name, stamp } => state(states, index)?.claim = Some((name, stamp)),
        Record::Quarantine { index, inode } => state(states, index)?.quarantine = Some(inode),
        Record::Purge { index } => state(states, index)?.purging = true,
        Record::Done { index, published } => {
            let state = state(states, index)?;
            state.done = true;
            state.published = published;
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
fn split_extension(name: &OsStr) -> (&OsStr, Option<&OsStr>) {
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
        assert!(space_shortfall(10, 5, false));
        assert!(
            !space_shortfall(10, 5, true),
            "reflink copies take no space up front"
        );
        assert!(!space_shortfall(5, 5, false));
    }
}
