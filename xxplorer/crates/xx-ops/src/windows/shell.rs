//! What the shell calls, under the same names as on Linux and the Mac: the Recycle Bin as a
//! folder, deleting for good, and the parts that have no Windows version yet and say so.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, bail, ensure};
use xx_winapi::directory::delete::HeldRemoteDelete;
use xx_winapi::directory::trash::RecycleRefused;

use super::Dir;
use super::blame::Blame;
use super::delete::{PreparedDelete, ReadOnlyPolicy};
use super::trash::bin::{BinItem, EmptyPlan};
use super::trash::{Trash, TrashFailure};
use super::undo::{ConversionUndo, UndoHistory};
use crate::report::NoTrash;
use crate::{Job, JobControl, JobProgress, Transfer};

/// An item in the Recycle Bin.
#[derive(Clone, Debug)]
pub struct TrashEntry {
    /// Where Windows keeps it.
    pub path: PathBuf,
    /// Where it was, if that is known.
    pub original: Option<PathBuf>,
    /// `YYYY-MM-DDThh:mm:ss` in local time, or nothing.
    pub deletion_date: String,
    item: BinItem,
}

impl TrashEntry {
    /// Windows limits the Recycle Bin itself.
    pub fn trash_folder(&self) -> Option<&Path> {
        None
    }
}

/// A Windows time (100 ns since 1601) as the Trash writes its dates.
fn date(ticks: u64) -> Option<String> {
    let seconds = i64::try_from(ticks / 10_000_000).ok()? - 11_644_473_600;
    let at = jiff::Timestamp::from_second(seconds).ok()?;
    let at = at.to_zoned(jiff::tz::TimeZone::system()).datetime();
    Some(at.strftime("%Y-%m-%dT%H:%M:%S").to_string())
}

impl Trash {
    /// There is only the system's: `data_home` is what the other systems keep one in.
    pub fn new(_data_home: &Path) -> Self {
        Self
    }

    pub fn system(_data_home: &Path) -> Self {
        Self
    }

    /// The Recycle Bin takes read-only items without asking.
    pub fn unlocking(self) -> Self {
        self
    }

    pub fn locked(&self, _entries: &[TrashEntry]) -> usize {
        0
    }

    /// Move one item there, without an Undo step.
    pub fn put(&self, path: &Path) -> anyhow::Result<PathBuf> {
        let parent = path.parent().context("A whole drive can't be recycled")?;
        let name = path.file_name().context("Missing source filename")?;
        let original = Dir::open_shown(parent)?
            .prepare_trash(name)
            .map_err(|error| {
                let refused = is_refusal(&error);
                let error = anyhow::Error::new(error);
                if refused {
                    error.context(NoTrash(path.to_owned()))
                } else {
                    error
                }
            })?;
        let entry = self
            .recycle(original)
            .map_err(|failure| refusal(failure, path))?;
        Ok(entry.recycled.path().to_owned())
    }

    /// What is in it, newest first. An item that Windows gives no file for is left out.
    pub fn entries(&self) -> anyhow::Result<Vec<TrashEntry>> {
        let mut entries: Vec<_> = (self.list_bin(&[])?.into_iter())
            .filter_map(|item| {
                Some(TrashEntry {
                    path: item.stored()?.to_owned(),
                    original: (item.original_folder.as_ref()).map(|at| at.join(&item.name)),
                    deletion_date: item.deleted.and_then(date).unwrap_or_default(),
                    item,
                })
            })
            .collect();
        entries.sort_by(|a, b| {
            (b.item.deleted.cmp(&a.item.deleted)).then_with(|| a.path.cmp(&b.path))
        });
        Ok(entries)
    }

    /// The Mac app once had a Trash of its own.
    pub fn old_items(&self) -> anyhow::Result<Vec<TrashEntry>> {
        Ok(Vec::new())
    }

    pub fn adopt_old_items(&self) -> (usize, Vec<anyhow::Error>) {
        (0, Vec::new())
    }

    /// Put `entry` back where it was, never over something else. Returns where that is.
    pub fn restore(&self, entry: &TrashEntry) -> anyhow::Result<PathBuf> {
        let mut item = entry.item.prepare_restore()?;
        self.undo_recycle(&mut item)?;
        entry.original.clone().context("Its old place isn't known")
    }

    /// Delete `entry` for good.
    pub fn delete(&self, entry: &TrashEntry) -> anyhow::Result<()> {
        let done = EmptyPlan::from_displayed(std::slice::from_ref(&entry.item)).confirm()?;
        if done.removed() == 1 {
            return Ok(());
        }
        let name = entry.item.name.display();
        match done.first_error {
            Some(error) => Err(error).with_context(|| format!("Deleting {name}")),
            None if done.missing > 0 => bail!("{name} is no longer in the Recycle Bin"),
            None => bail!("Windows didn't delete {name}"),
        }
    }
}

/// A failure to recycle `path`. When Windows has no Recycle Bin for it, and it is still where it
/// was, that is a [`NoTrash`], after which the shell offers to delete it.
pub(super) fn refusal(failure: TrashFailure, path: &Path) -> anyhow::Error {
    if is_refusal(&failure.source) && failure.staged.is_none() && !failure.check_recycle_bin {
        anyhow::Error::new(failure).context(NoTrash(path.to_owned()))
    } else {
        failure.into()
    }
}

/// Which of `paths` can't go to the Recycle Bin. Their drive has none, as network drives and those
/// that aren't NTFS, or the path is too long for it.
pub fn without_trash(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut folders = HashMap::new();
    let mut lacks = |path: &Path| {
        let (folder, name) = (path.parent()?, path.file_name()?);
        let dir = (folders.entry(folder.to_owned())).or_insert_with(|| {
            let dir = Dir::open_shown(folder).ok()?;
            let without = dir.lacks_recycle_bin(name);
            Some((dir, without))
        });
        let (dir, without) = dir.as_ref()?;
        Some(
            *without
                || dir
                    .0
                    .recycle_stage_fits(name)
                    .is_err_and(|error| is_refusal(&error)),
        )
    };
    (paths.iter())
        .filter(|path| lacks(path) == Some(true))
        .cloned()
        .collect()
}

impl Dir {
    fn lacks_recycle_bin(&self, name: &OsStr) -> bool {
        self.is_remote_delete_location().unwrap_or(false)
            || (self.0.check_recycle_support(name)).is_err_and(|error| {
                // That is about one item, not about the drive.
                error.kind() == io::ErrorKind::Unsupported && !is_refusal(&error)
            })
    }
}

fn is_refusal(error: &io::Error) -> bool {
    (error.get_ref()).is_some_and(|error| error.is::<RecycleRefused>())
}

/// Read-only files are asked about before they are deleted for good, not before recycling.
pub fn locked_items(_paths: &[PathBuf]) -> Vec<PathBuf> {
    Vec::new()
}

/// Files that travel with another are a Mac's.
pub fn without_companions(paths: &[PathBuf]) -> Vec<PathBuf> {
    paths.to_vec()
}

/// One item to delete for good, as it was when the user was asked.
#[derive(Clone, Debug)]
pub struct ErasePlan {
    path: PathBuf,
    target: Target,
    read_only: usize,
    unlock: bool,
}

#[derive(Clone, Debug)]
enum Target {
    Local(PreparedDelete),
    /// On a share an item can't be recognised later, so it is held until the answer.
    Remote(Arc<Mutex<Option<HeldRemoteDelete>>>),
}

impl ErasePlan {
    pub fn prepare(path: &Path) -> anyhow::Result<Self> {
        Self::prepare_with(path, &JobControl::default())
    }

    pub(crate) fn prepare_with(path: &Path, control: &JobControl) -> anyhow::Result<Self> {
        let parent = path.parent().context("A whole drive can't be deleted")?;
        let name = path.file_name().context("A whole drive can't be deleted")?;
        let dir = Dir::open_shown(parent)?;
        let read_only = read_only_files(path, control)?;
        let target = if dir.is_remote_delete_location()? {
            let held = dir.0.hold_remote_delete(name)?;
            Target::Remote(Arc::new(Mutex::new(Some(held))))
        } else {
            Target::Local(dir.prepare_permanent_delete(name)?)
        };
        Ok(Self {
            path: path.to_owned(),
            target,
            read_only,
            unlock: false,
        })
    }

    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }

    /// How many files this would delete are read-only: ask before
    /// [`unlocking`](Self::unlocking).
    pub fn locked(&self) -> usize {
        self.read_only
    }

    /// The user agreed to delete read-only files too.
    pub fn unlocking(mut self) -> Self {
        self.unlock = true;
        self
    }

    pub fn run(&self) -> anyhow::Result<()> {
        self.run_with(&JobControl::default(), &mut || {})
    }

    pub(crate) fn run_with(
        &self,
        control: &JobControl,
        step: &mut dyn FnMut(),
    ) -> anyhow::Result<()> {
        let mut seen = 0;
        let report = |_: &Path, progress: super::delete::DeleteProgress| {
            control.check()?;
            while seen < progress.removed {
                seen += 1;
                step();
            }
            Ok(())
        };
        match &self.target {
            Target::Local(item) => {
                let read_only = if self.unlock {
                    ReadOnlyPolicy::DeleteConfirmed
                } else {
                    ReadOnlyPolicy::Keep
                };
                (item.clone().confirm(read_only, report))
                    .map_err(|error| Blame::default().name(error.into(), &[&self.path]))?;
            }
            Target::Remote(held) => {
                let held = held
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take();
                (held.context("Already tried. Delete it again")?).confirm(report)?;
            }
        }
        Ok(())
    }
}

/// The read-only files at and under `path`. A folder's own attribute means something else.
fn read_only_files(path: &Path, control: &JobControl) -> io::Result<usize> {
    let mut count = 0;
    let mut waiting = vec![path.to_owned()];
    while let Some(path) = waiting.pop() {
        control.check()?;
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            for entry in fs::read_dir(&path)? {
                waiting.push(entry?.path());
            }
        } else if meta.permissions().readonly() {
            count += 1;
        }
    }
    Ok(count)
}

/// Gives `from` the name `to`, on the same drive, unless that is taken.
pub(crate) fn name_new(from: &Path, to: &Path) -> io::Result<()> {
    let mut from = tempfile::TempPath::try_from_path(from)?;
    from.disable_cleanup(true);
    from.persist_noclobber(to).map_err(|error| error.error)
}

impl Job {
    /// Move items of one folder to other names in `parent`.
    pub fn rename(
        job_dir: &Path,
        parent: &Path,
        mappings: &[(PathBuf, OsString)],
        report: impl FnMut(JobProgress) -> io::Result<()>,
    ) -> anyhow::Result<Self> {
        let items = (mappings.iter())
            .map(|(path, name)| (path.clone(), Some(name.clone())))
            .collect();
        Self::create_named(job_dir, items, parent, Transfer::Move, false, report)
    }
}

/// Editing pictures in place isn't available on Windows yet, so there is none of these.
pub enum EditBatch {}

impl EditBatch {
    pub fn journal(&self) -> Option<&Path> {
        match *self {}
    }

    pub fn edit(
        &mut self,
        _path: &Path,
        _keep_date: bool,
        _change: impl FnOnce(&mut File) -> anyhow::Result<()>,
    ) -> anyhow::Result<bool> {
        match *self {}
    }
}

/// A file as it was before a conversion.
pub struct TrashSnapshot(());

impl TrashSnapshot {
    pub fn file(_path: &Path) -> anyhow::Result<Self> {
        bail!("Converting isn't available on Windows yet")
    }
}

impl ConversionUndo {
    pub fn journal(&self) -> Option<&Path> {
        match *self {}
    }

    pub fn trash_originals(&mut self, _snapshots: &[TrashSnapshot]) -> anyhow::Result<()> {
        match *self {}
    }
}

impl UndoHistory {
    pub fn begin_edit(&self) -> anyhow::Result<EditBatch> {
        bail!("Changing files in place isn't available on Windows yet")
    }

    pub fn repoint_link(&self, _trash: &Trash, _link: &Path, target: &Path) -> anyhow::Result<()> {
        ensure!(!target.as_os_str().is_empty(), "The link needs a target");
        bail!("Changing where a link leads isn't available on Windows yet")
    }
}
