//! Durable archive requests and recovery of their privately staged output.

#[cfg(unix)]
use std::collections::BTreeMap;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};

use super::tree::{Bytes, Dir, Inode, Kind, PinnedDir, Stamp, component};
use super::{
    Action, Format, PendingArchive, Placement, Progress, Source, Stage, archive_location,
    compress_impl, extract_impl,
};
use crate::control::{JobControl, Reservation};
use crate::report::OperationKind;
#[cfg(unix)]
use crate::undo::{EntryRef, LastOperation, StampAliases};

const VERSION: u8 = 1;
const PREFIX: &str = "archive-";

pub(crate) fn is_archive_journal(path: &Path) -> bool {
    path.extension() == Some(OsStr::new("jsonl"))
        && path
            .file_name()
            .is_some_and(|name| name.as_encoded_bytes().starts_with(PREFIX.as_bytes()))
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(windows, allow(clippy::large_enum_variant))] // There is one, or very few.
enum Recipe {
    Compress {
        sources: Vec<Source>,
        format: Format,
        /// Older journals leave their files as they are.
        #[serde(default)]
        mac: super::MacMetadata,
    },
    Extract {
        source: Source,
        /// The suffix's format when it has one; reading goes by content (libarchive). Older
        /// journals always have it.
        #[serde(default)]
        format: Option<Format>,
        /// Where the output lands; older journals are `Exact`.
        #[serde(default)]
        placement: Placement,
        /// Extract Selected's members; empty (and absent in older journals) for all.
        #[serde(default)]
        only: Vec<Bytes>,
    },
}

impl Recipe {
    fn completed(&self) -> &'static str {
        match self {
            Self::Compress { .. } => "Created archive",
            Self::Extract { .. } => "Extracted archive",
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Plan {
    version: u8,
    destination: PinnedDir,
    name: Bytes,
    recipe: Recipe,
}

#[derive(Serialize, Deserialize)]
struct Staging {
    name: Bytes,
    inode: Inode,
}

#[derive(Serialize, Deserialize)]
struct Ready {
    root: Stamp,
    children: Vec<(Bytes, Stamp)>,
    /// The name the output is published under, when placement chose it (Unique, Smart);
    /// otherwise the plan's name. Older journals don't have it.
    #[serde(default)]
    name: Option<Bytes>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "record", rename_all = "snake_case")]
#[cfg_attr(windows, allow(clippy::large_enum_variant))] // They live for one write.
enum Record {
    Plan { plan: Plan },
    Staging { stage: Staging },
    Ready { output: Ready },
    Finished { stamp: Stamp, at: SystemTime },
    Discarded,
    UndoStarted,
    Undone,
}

#[derive(Default)]
struct Status {
    stage: Option<Staging>,
    ready: Option<Ready>,
    finished: Option<(Stamp, SystemTime)>,
    discarded: bool,
    undo_started: bool,
    undone: bool,
}

impl Status {
    fn apply(&mut self, record: Record) -> anyhow::Result<()> {
        match record {
            Record::Plan { .. } => anyhow::bail!("Duplicate archive plan"),
            Record::Staging { stage } => {
                self.stage = Some(stage);
                self.ready = None;
            }
            Record::Ready { output } => self.ready = Some(output),
            Record::Finished { stamp, at } => self.finished = Some((stamp, at)),
            Record::Discarded => self.discarded = true,
            Record::UndoStarted => self.undo_started = true,
            Record::Undone => self.undone = true,
        }
        Ok(())
    }

    fn pending(&self) -> bool {
        self.finished.is_none() && !self.discarded
    }
}

pub struct ArchiveJob {
    path: PathBuf,
    /// Before `journal`, so it is unregistered before the descriptor closes.
    _lock: JournalLock,
    journal: File,
    plan: Plan,
    status: Status,
}

impl ArchiveJob {
    pub fn create(directory: &Path, action: &Action, output: &Path) -> anyhow::Result<Self> {
        xx_core::shares::refuse_writes(output)?;
        let exact = !matches!(
            action,
            Action::Extract {
                placement: Placement::Unique | Placement::Smart,
                ..
            }
        );
        let (destination, name) = archive_location(output, exact)?;
        let recipe = match action {
            Action::Compress {
                sources,
                format,
                mac,
            } => {
                ensure!(!sources.is_empty(), "No items selected");
                ensure!(
                    Format::WRITABLE.contains(format),
                    "Archive format is read-only"
                );
                Recipe::Compress {
                    sources: sources
                        .iter()
                        .map(|path| Source::resolve(path))
                        .collect::<anyhow::Result<_>>()?,
                    format: *format,
                    mac: *mac,
                }
            }
            Action::Extract {
                source,
                placement,
                only,
            } => {
                let resolved = Source::resolve(source)?;
                // A missing volume can't have staged anything. Leave no job to recover.
                resolved.volumes()?;
                Recipe::Extract {
                    source: resolved,
                    // Content decides how it's read (libarchive); kept for older journals.
                    format: Format::from_path(source),
                    placement: *placement,
                    only: only.iter().map(|p| Bytes(p.clone())).collect(),
                }
            }
        };
        let plan = Plan {
            version: VERSION,
            destination,
            name: Bytes(name.into()),
            recipe,
        };
        let (path, lock, journal) = new_journal(directory, &Record::Plan { plan })?;
        Self::read(path, lock, journal)
    }

    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let (lock, journal) = open_journal(path)?;
        Self::read(path.to_path_buf(), lock, journal)
    }

    fn read(path: PathBuf, lock: JournalLock, mut journal: File) -> anyhow::Result<Self> {
        let mut reader = BufReader::new(&journal);
        let mut buffer = Vec::new();
        ensure!(
            reader.read_until(b'\n', &mut buffer)? != 0 && buffer.ends_with(b"\n"),
            "Missing archive plan"
        );
        let Record::Plan { plan } = serde_json::from_slice(&buffer)? else {
            anyhow::bail!("Invalid archive plan");
        };
        ensure!(
            plan.version == VERSION,
            "Unsupported archive journal version"
        );
        let mut status = Status::default();
        let mut valid = buffer.len() as u64;
        loop {
            buffer.clear();
            if reader.read_until(b'\n', &mut buffer)? == 0 || !buffer.ends_with(b"\n") {
                break;
            }
            status.apply(serde_json::from_slice(&buffer)?)?;
            valid += buffer.len() as u64;
        }
        if journal.metadata()?.len() != valid {
            journal.set_len(valid)?;
            journal.sync_data()?;
        }
        journal.seek(io::SeekFrom::End(0))?;
        Ok(Self {
            path,
            _lock: lock,
            journal,
            plan,
            status,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn record(&mut self, record: Record) -> anyhow::Result<()> {
        append(&mut self.journal, &record)?;
        self.status.apply(record)
    }

    pub(super) fn staging(&mut self, stage: &Stage) -> anyhow::Result<()> {
        let name = stage
            .temp
            .path()
            .file_name()
            .context("Missing archive stage name")?;
        self.record(Record::Staging {
            stage: Staging {
                name: Bytes(name.into()),
                inode: stage.directory.inode()?,
            },
        })
    }

    /// The name the output was (or will be) published under.
    fn output_name(&self) -> &Path {
        self.status
            .ready
            .as_ref()
            .and_then(|r| r.name.as_ref())
            .map_or(self.plan.name.0.as_path(), |n| n.0.as_path())
    }

    /// The path the output was (or will be) published at.
    pub fn output_path(&self) -> PathBuf {
        self.plan.destination.path.0.join(self.output_name())
    }

    pub(super) fn ready(
        &mut self,
        stage: &Dir,
        control: &JobControl,
        name: &OsStr,
    ) -> anyhow::Result<()> {
        let item = OsStr::new("item");
        let root = stage
            .stamp(item)?
            .context("Missing staged archive output")?;
        let mut children = Vec::new();
        if root.kind == Kind::Directory {
            snapshot(&stage.open(item)?, Path::new(""), &mut children, control)?;
        }
        self.record(Record::Ready {
            output: Ready {
                root,
                children,
                name: Some(Bytes(name.into())),
            },
        })
    }

    fn stage(&self, target: &Dir) -> anyhow::Result<Option<Dir>> {
        let Some(stage) = &self.status.stage else {
            return Ok(None);
        };
        let name = component(&stage.name.0)?;
        match target.stamp(name)? {
            None => Ok(None),
            Some(stamp) if stamp.inode == stage.inode => {
                let opened = target.open(name)?;
                ensure!(opened.inode()? == stage.inode, "Archive stage changed");
                Ok(Some(opened))
            }
            Some(_) => anyhow::bail!("Archive stage changed"),
        }
    }

    fn clean_stage(&self, target: &Dir) -> anyhow::Result<()> {
        if self.stage(target)?.is_some() {
            let stage = self.status.stage.as_ref().unwrap();
            target.remove_private(component(&stage.name.0)?)?;
            target.sync()?;
        }
        Ok(())
    }

    pub(super) fn reconcile(
        &mut self,
        target: &Dir,
        publish: bool,
        control: &JobControl,
    ) -> anyhow::Result<bool> {
        let Some(ready) = &self.status.ready else {
            return Ok(false);
        };
        let name = component(
            ready
                .name
                .as_ref()
                .map_or(self.plan.name.0.as_path(), |n| n.0.as_path()),
        )?;
        let stage = self.stage(target)?;
        let item = OsStr::new("item");
        let staged = stage
            .as_ref()
            .map(|dir| dir.stamp(item))
            .transpose()?
            .flatten();
        if let Some(found) = staged {
            if !publish {
                return Ok(false);
            }
            ensure!(found == ready.root, "Staged archive output changed");
            let stage = stage.as_ref().unwrap();
            if ready.root.kind == Kind::Directory {
                let mut current = Vec::new();
                snapshot(&stage.open(item)?, Path::new(""), &mut current, control)?;
                ensure!(ready.children == current, "Staged archive contents changed");
            }
            control.check()?;
            stage.rename(item, target, name)?;
            stage.sync()?;
        }
        let Some(stamp) = target
            .stamp(name)?
            .filter(|stamp| ready.root.matches_after_rename(*stamp))
        else {
            return Ok(false);
        };
        target.sync()?;
        drop(stage);
        self.clean_stage(target)?;
        #[cfg(windows)]
        self.note_for_undo(target)?;
        self.record(Record::Finished {
            stamp,
            at: SystemTime::now(),
        })?;
        Ok(true)
    }

    pub fn run(
        &mut self,
        control: &JobControl,
        report: impl FnMut(Progress) -> io::Result<()>,
    ) -> anyhow::Result<()> {
        self.run_with(&super::ReadOptions::default(), control, report)
    }

    /// [`ArchiveJob::run`] with a password or zip charset for an extraction (never journaled).
    pub fn run_with(
        &mut self,
        options: &super::ReadOptions,
        control: &JobControl,
        mut report: impl FnMut(Progress) -> io::Result<()>,
    ) -> anyhow::Result<()> {
        ensure!(self.status.pending(), "Archive job already finished");
        {
            let _queue =
                Reservation::acquire(HashSet::from([self.plan.destination.inode.dev]), || {
                    control.check()?;
                    report(Progress::Waiting)
                })?;
            let target = self.plan.destination.open()?;
            control.check()?;
            if self.reconcile(&target, true, control)? {
                return Ok(());
            }
            self.clean_stage(&target)?;
            let exact = !matches!(
                self.plan.recipe,
                Recipe::Extract {
                    placement: Placement::Unique | Placement::Smart,
                    ..
                }
            );
            if exact {
                super::require_free_name(&target, component(&self.plan.name.0)?)?;
            }
        }
        let destination = self.plan.destination.clone();
        let name = component(&self.plan.name.0)?.to_owned();
        match self.plan.recipe.clone() {
            Recipe::Compress {
                sources,
                format,
                mac,
            } => compress_impl(
                sources,
                destination,
                name,
                format,
                mac,
                control,
                report,
                Some(self),
            ),
            Recipe::Extract {
                source,
                format: _,
                placement,
                only,
            } => extract_impl(
                source,
                destination,
                name,
                placement,
                // The journal's selection, not the caller's: a resume extracts what was asked.
                &super::ReadOptions {
                    only: only.into_iter().map(|b| b.0).collect(),
                    ..options.clone()
                },
                control,
                report,
                Some(self),
            )
            .map(|_| ()),
        }
    }

    /// Discards private staging. If the output was published before interruption, finish
    /// accounting for it and leave it in place.
    pub fn discard(&mut self) -> anyhow::Result<bool> {
        ensure!(self.status.pending(), "Archive job already finished");
        let _queue =
            Reservation::acquire(HashSet::from([self.plan.destination.inode.dev]), || Ok(()))?;
        let target = self.plan.destination.open()?;
        if self.reconcile(&target, false, &JobControl::default())? {
            return Ok(true);
        }
        self.clean_stage(&target)?;
        self.record(Record::Discarded)?;
        Ok(false)
    }

    /// The output's contents go on to another job, which has its own Undo, and its folder goes
    /// away: Undo no longer looks for it.
    pub fn hand_over(&mut self) -> anyhow::Result<()> {
        ensure!(self.status.finished.is_some(), "Archive job isn't finished");
        #[cfg(windows)]
        crate::windows::undo::forget_archive(&self.path)?;
        self.record(Record::Undone)
    }

    /// Undo has its own record on Windows, beside the journal. It is written before the job is
    /// finished, and again if the job was cut off in between.
    #[cfg(windows)]
    fn note_for_undo(&self, target: &Dir) -> anyhow::Result<()> {
        let name = component(self.output_name())?;
        crate::windows::undo::note_archive(&self.path, target.held(), name, self.kind())
    }

    fn kind(&self) -> OperationKind {
        match self.plan.recipe {
            Recipe::Compress { .. } => OperationKind::Compress,
            Recipe::Extract { .. } => OperationKind::Extract,
        }
    }

    /// What undoing this job would take back: its one output.
    #[cfg(unix)]
    pub(crate) fn last_operation(&self) -> LastOperation {
        LastOperation {
            kind: self.kind(),
            count: 1,
            name: self.output_name().as_os_str().to_owned(),
        }
    }

    #[cfg(any(unix, test))]
    pub(crate) fn undo_candidate(&self) -> Option<SystemTime> {
        if self.status.undone {
            None
        } else {
            self.status.finished.map(|(_, time)| time)
        }
    }

    #[cfg(unix)]
    pub(crate) fn undo(
        &mut self,
        trash: &crate::Trash,
        aliases: &StampAliases,
        redo: &mut crate::redo::Collector,
    ) -> anyhow::Result<usize> {
        let (stamp, _) = self
            .status
            .finished
            .context("Archive job has no finished output")?;
        if self.status.undone {
            return Ok(0);
        }
        let entry = EntryRef::new(
            self.plan.destination.clone(),
            component(self.output_name())?,
            aliases.resolve(stamp),
        );
        if self.status.undo_started {
            redo.resumed();
        } else {
            entry.require_current()?;
            self.record(Record::UndoStarted)?;
        }
        let children: BTreeMap<_, _> = self
            .status
            .ready
            .as_ref()
            .context("Archive journal is missing output")?
            .children
            .iter()
            .map(|(path, stamp)| (path.0.as_path(), *stamp))
            .collect();
        let trashed = entry.trash_if_present(trash, |path| children.get(path).copied(), aliases)?;
        redo.trashed(trashed, &entry.parent, component(&entry.name.0)?);
        self.record(Record::Undone)?;
        Ok(1)
    }
}

#[cfg(unix)]
use crate::lock::JournalLock;

#[cfg(unix)]
fn new_journal(directory: &Path, plan: &Record) -> anyhow::Result<(PathBuf, JournalLock, File)> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(directory)?;
    let pending = tempfile::Builder::new()
        .prefix(PREFIX)
        .tempfile_in(directory)?;
    let (mut journal, path) = pending.into_parts();
    let lock = JournalLock::acquire(&journal)?;
    append(&mut journal, plan)?;
    journal.rewind()?;
    let final_path = path.with_extension("jsonl");
    path.persist_noclobber(&final_path)?;
    File::open(directory)?.sync_all()?;
    Ok((final_path, lock, journal))
}

#[cfg(unix)]
fn open_journal(path: &Path) -> anyhow::Result<(JournalLock, File)> {
    use rustix::fs::OFlags;
    use std::os::unix::fs::OpenOptionsExt;
    let journal = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(OFlags::NOFOLLOW.bits() as i32 | OFlags::NONBLOCK.bits() as i32)
        .open(path)?;
    ensure!(
        journal.metadata()?.is_file(),
        "Archive journal is not a file"
    );
    let lock = JournalLock::acquire(&journal)?;
    Ok((lock, journal))
}

/// An open journal is locked by itself on Windows.
#[cfg(windows)]
struct JournalLock;

#[cfg(windows)]
fn new_journal(directory: &Path, plan: &Record) -> anyhow::Result<(PathBuf, JournalLock, File)> {
    fs::create_dir_all(directory)?;
    let jobs = crate::windows::Dir::open_shown(directory)?;
    let name = format!("{PREFIX}{}.jsonl", crate::windows::undo::fresh());
    let mut journal = jobs.new_journal(OsStr::new(&name))?;
    append(&mut journal, plan)?;
    journal.rewind()?;
    jobs.flush_namespace()?;
    Ok((directory.join(name), JournalLock, journal))
}

#[cfg(windows)]
fn open_journal(path: &Path) -> anyhow::Result<(JournalLock, File)> {
    let (directory, name) = (path.parent().zip(path.file_name())).context("Not a job")?;
    let journal = crate::windows::Dir::open_shown(directory)?.old_journal(name)?;
    Ok((JournalLock, journal))
}

fn append(journal: &mut File, record: &Record) -> anyhow::Result<()> {
    let mut data = serde_json::to_vec(record)?;
    data.push(b'\n');
    let offset = journal.stream_position()?;
    if let Err(error) = journal.write_all(&data).and_then(|()| journal.sync_data()) {
        let _ = journal.set_len(offset);
        let _ = journal.sync_data();
        let _ = journal.seek(io::SeekFrom::Start(offset));
        return Err(error).context("Writing archive journal");
    }
    Ok(())
}

fn snapshot(
    folder: &Dir,
    parent: &Path,
    output: &mut Vec<(Bytes, Stamp)>,
    control: &JobControl,
) -> anyhow::Result<()> {
    for name in folder.names()? {
        control.check()?;
        let relative = parent.join(&name);
        let stamp = folder
            .stamp(&name)?
            .context("Staged archive entry disappeared")?;
        if stamp.kind == Kind::Directory {
            let child = folder.open(&name)?;
            ensure!(child.inode()? == stamp.inode, "Staged folder changed");
            snapshot(&child, &relative, output, control)?;
        }
        output.push((Bytes(relative), stamp));
    }
    Ok(())
}

pub fn pending_archives(directory: &Path) -> Vec<PendingArchive> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut pending: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let journal = entry.path();
            if !is_archive_journal(&journal) {
                return None;
            }
            let job = ArchiveJob::open(&journal).ok()?;
            job.status.pending().then(|| PendingArchive {
                journal,
                output: job.output_path(),
                completed: job.plan.recipe.completed(),
            })
        })
        .collect();
    pending.sort_by(|left, right| left.journal.cmp(&right.journal));
    pending
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf, ArchiveJob) {
        let fixture = crate::test_tempdir();
        let source = fixture.path().join(OsStr::new("payload.txt"));
        let output = fixture.path().join("bundle.tar");
        let jobs = fixture.path().join("jobs");
        fs::write(&source, b"archive recovery fixture").unwrap();
        let action = Action::Compress {
            sources: vec![source],
            format: Format::Tar,
            mac: crate::archive::MacMetadata::Leave,
        };
        let job = ArchiveJob::create(&jobs, &action, &output).unwrap();
        (fixture, output, jobs, job)
    }

    #[test]
    fn incomplete_stage_is_restarted_and_torn_journal_is_repaired() {
        let (_fixture, output, jobs, mut job) = fixture();
        let stage = Stage::new(job.plan.destination.clone()).unwrap();
        job.staging(&stage).unwrap();
        let mut truncated = stage.directory.create_file(OsStr::new("item")).unwrap();
        truncated.write_all(b"unfinished archive").unwrap();
        // A program that ended holds nothing open.
        drop((truncated, stage.directory));
        let abandoned = stage.temp.keep();
        let journal = job.path().to_path_buf();
        drop(job);
        fs::OpenOptions::new()
            .append(true)
            .open(&journal)
            .unwrap()
            .write_all(b"{ torn")
            .unwrap();

        assert_eq!(pending_archives(&jobs).len(), 1);
        let mut job = ArchiveJob::open(&journal).unwrap();
        let control = JobControl::default();
        job.run(&control, |_| Ok(())).unwrap();
        assert!(!abandoned.exists());
        assert_eq!(
            super::super::list(&output, &control).unwrap()[0].path,
            Path::new("payload.txt")
        );
        assert!(pending_archives(&jobs).is_empty());
    }

    #[test]
    fn resumed_job_recognizes_an_already_published_inode() {
        let (fixture, output, jobs, mut job) = fixture();
        let stage = Stage::new(job.plan.destination.clone()).unwrap();
        job.staging(&stage).unwrap();
        let payload = stage.directory.create_file(OsStr::new("item")).unwrap();
        payload.sync_all().unwrap();
        drop(payload);
        stage.directory.sync().unwrap();
        job.ready(
            &stage.directory,
            &JobControl::default(),
            output.file_name().unwrap(),
        )
        .unwrap();

        let staged = stage.temp.keep();
        let dir = stage.parent.open().unwrap();
        let name = output.file_name().unwrap();
        stage
            .directory
            .rename(OsStr::new("item"), &dir, name)
            .unwrap();
        drop(stage.directory);
        let journal = job.path().to_path_buf();
        drop(job);
        let mut job = ArchiveJob::open(&journal).unwrap();
        assert!(job.discard().unwrap(), "published output must be retained");
        drop(job);
        assert!(!staged.exists());
        assert!(output.exists());

        let trash = crate::Trash::new(&fixture.path().join("data"));
        let history = crate::UndoHistory::new(jobs);
        assert_eq!(history.undo(&trash).unwrap(), Some(1));
        assert!(!output.exists());
        assert_eq!(history.undo(&trash).unwrap(), None);
    }

    #[test]
    fn output_handed_over_is_not_undone_here() {
        let (temp, output, _jobs, mut job) = fixture();
        let path = job.path().to_owned();
        assert!(job.hand_over().is_err(), "nothing is published yet");
        job.run(&JobControl::default(), |_| Ok(())).unwrap();
        assert!(job.undo_candidate().is_some());
        job.hand_over().unwrap();
        drop(job);
        assert!(ArchiveJob::open(&path).unwrap().undo_candidate().is_none());
        let history = crate::UndoHistory::new(path.parent().unwrap());
        let trash = crate::Trash::new(&temp.path().join("data"));
        assert_eq!(history.undo(&trash).unwrap(), None);
        assert!(output.exists());
    }

    /// On Windows Undo recycles the folder with what was put in it since.
    #[cfg(unix)]
    #[test]
    fn undo_refuses_to_trash_an_extracted_tree_after_a_child_changes() {
        let (_fixture, archive, jobs, mut job) = fixture();
        let control = JobControl::default();
        job.run(&control, |_| Ok(())).unwrap();
        drop(job);
        let output = archive.with_extension("");
        let action = Action::Extract {
            source: archive.clone(),
            placement: Placement::Exact,
            only: Vec::new(),
        };
        let mut extract = ArchiveJob::create(&jobs, &action, &output).unwrap();
        extract.run(&control, |_| Ok(())).unwrap();
        drop(extract);
        let file = output.join("payload.txt");
        fs::write(&file, b"updated by the user").unwrap();
        let history = crate::UndoHistory::new(jobs);
        let trash = crate::Trash::new(&archive.parent().unwrap().join("data"));
        assert!(history.undo(&trash).is_err());
        assert_eq!(fs::read(file).unwrap(), b"updated by the user");
    }

    #[test]
    fn smart_placement_is_journaled_and_undone_under_its_final_name() {
        let (fixture, archive, jobs, mut job) = fixture();
        let control = JobControl::default();
        job.run(&control, |_| Ok(())).unwrap();
        drop(job);
        // The tar holds one file, payload.txt: Extract Here publishes the file itself. The
        // fixture's source payload.txt sits in the same folder, so it's "payload (2).txt", then
        // "payload (3).txt".
        let folder = fixture.path().join("bundle");
        let action = Action::Extract {
            source: archive.clone(),
            placement: Placement::Smart,
            only: Vec::new(),
        };
        for expected in ["payload (2).txt", "payload (3).txt"] {
            let mut extract = ArchiveJob::create(&jobs, &action, &folder).unwrap();
            extract.run(&control, |_| Ok(())).unwrap();
            assert_eq!(extract.output_path(), fixture.path().join(expected));
            assert_eq!(
                fs::read(fixture.path().join(expected)).unwrap(),
                b"archive recovery fixture"
            );
        }
        assert!(!folder.exists(), "no folder for a single item");
        let trash = crate::Trash::new(&fixture.path().join("data"));
        let history = crate::UndoHistory::new(jobs);
        assert_eq!(history.undo(&trash).unwrap(), Some(1));
        assert!(!fixture.path().join("payload (3).txt").exists());
        assert!(fixture.path().join("payload (2).txt").exists());
    }
}
