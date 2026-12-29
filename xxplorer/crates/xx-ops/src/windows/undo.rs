//! Undo on Windows: what was made, recycled, copied and moved, newest first. Each step is a file
//! in the jobs folder, so Undo still works after a restart (WIN-T04).

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, FileTimes, OpenOptions};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use xx_core::windows_path::validate_new_name;
use xx_winapi::directory::trash::Recycled;
use xx_winapi::errors::FileFailure;

use super::blame::Blame;
use super::delete::ReadOnlyPolicy;
use super::edit::{Edited, Past};
use super::redo::{self, Again};
use super::relink::Relinked;
use super::rename::{Proof, decode, encode};
use super::shell::refusal;
use super::templates::NewTemplate;
use super::transfer::{Job, look};
use super::trash::{PreparedTrash, Receipt, Trash};
use super::{Dir, PinnedDir};
use crate::report::{LastOperation, OperationKind};

const VERSION: u8 = 1;
pub(super) const EXTENSION: &str = "windows-undo";

/// The operations Undo can take back, kept in one folder with the transfer journals.
#[derive(Clone, Debug)]
pub struct UndoHistory {
    directory: PathBuf,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Batch {
    version: u8,
    kind: OperationKind,
    pub(super) completed_at: SystemTime,
    /// A folder made for items that were moved in next. Undoing that move takes it away too.
    for_items: bool,
    items: Vec<Item>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Item {
    inverse: Inverse,
    done: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)] // There are few, and they are short-lived.
pub(super) enum Inverse {
    /// It goes to the Recycle Bin.
    Created {
        parent: PinnedDir,
        name: String,
        proof: Proof,
    },
    /// It comes back from there.
    Trashed {
        parent: PinnedDir,
        folder: String,
        name: String,
        original: Proof,
        stored: String,
        recycled: Proof,
        /// Taken out of the Recycle Bin, but not yet back under its name.
        waiting: Option<PinnedDir>,
    },
    /// The bytes it had are put back.
    Edited(Edited),
    /// The link leads where it did.
    Relinked(Relinked),
}

impl Inverse {
    pub(super) fn created(parent: &Dir, name: &OsStr) -> anyhow::Result<Self> {
        Ok(Self::Created {
            parent: parent.pin()?,
            name: encode(name)?,
            proof: Proof::capture(parent.0.inspect_rename(name)?)?,
        })
    }

    pub(super) fn trashed(entry: &Receipt) -> io::Result<Self> {
        let original = &entry.original;
        Ok(Self::Trashed {
            parent: original.parent.clone(),
            folder: encode(original.display_folder.as_os_str())?,
            name: encode(&original.name)?,
            original: Proof::capture(original.stamp)?,
            stored: encode(entry.recycled.path().as_os_str())?,
            recycled: Proof::capture(entry.recycled.stamp())?,
            waiting: entry.restored_stage.clone(),
        })
    }

    pub(super) fn name(&self) -> io::Result<OsString> {
        match self {
            Self::Created { name, .. } | Self::Trashed { name, .. } => decode(name),
            Self::Edited(edited) => decode(&edited.name),
            Self::Relinked(link) => decode(&link.name),
        }
    }

    fn parent(&self) -> &PinnedDir {
        match self {
            Self::Created { parent, .. } | Self::Trashed { parent, .. } => parent,
            Self::Edited(edited) => &edited.parent,
            Self::Relinked(link) => &link.parent,
        }
    }

    /// Nothing it needs has changed. For Redo, which looks at everything before it starts.
    /// `before` are the steps that are done first: one of them may free the name.
    pub(super) fn check(&self, before: &[Self]) -> anyhow::Result<()> {
        let name = self.name()?;
        let parent = self.parent();
        let live = look(&open(parent)?, &name)?;
        match self {
            // Undo of an edit can't be redone, on any system.
            Self::Edited(_) => anyhow::bail!("This can't be done again"),
            Self::Relinked(link) => link.check()?,
            Self::Created { proof, .. } => ensure!(
                live.is_some_and(|live| Proof::capture(live).is_ok_and(|live| live == *proof)),
                "“{}” was changed or moved since the Undo",
                name.display()
            ),
            Self::Trashed {
                parent,
                name: encoded,
                stored,
                recycled,
                waiting,
                ..
            } => {
                let freed = |step: &Self| {
                    matches!(step, Self::Created { parent: folder, name, .. }
                        if folder == parent && name == encoded)
                };
                let free = live.is_none() || before.iter().any(freed);
                redo::require_free(free, &name, &parent.path)?;
                if waiting.is_none() {
                    Recycled::saved(decode(stored)?.into(), recycled.stamp())
                        .check()
                        .with_context(|| {
                            format!("“{}” is no longer in the Recycle Bin", name.display())
                        })?;
                }
            }
        }
        Ok(())
    }

    /// Returns what takes this back in turn, or `None` if that can't be told. With `exact`, an
    /// item that changed since is left alone.
    pub(super) fn undo(
        &mut self,
        trash: &Trash,
        exact: bool,
        past: &Past,
    ) -> anyhow::Result<Option<Self>> {
        xx_core::shares::refuse_writes(&self.parent().path)?;
        match self {
            Self::Edited(edited) => edited.undo(past, |_| Ok(())).map(|()| None),
            Self::Relinked(link) => link
                .undo(past, |_| Ok(()))
                .map(|back| Some(Self::Relinked(back))),
            Self::Created {
                parent,
                name,
                proof,
            } => {
                let name = decode(name)?;
                let parent = parent.open()?;
                let stamp =
                    look(&parent, &name)?.with_context(|| format!("{} is gone", name.display()))?;
                let live = Proof::capture(stamp)?;
                let proof = if exact {
                    past.resolve(*proof)
                } else {
                    past.resolve_item(*proof)
                };
                ensure!(
                    live.same_item(proof),
                    "Something else is called {} now",
                    name.display()
                );
                ensure!(!exact || live == proof, "{} changed since", name.display());
                // The Recycle Bin takes no links, and a link has nothing in it to keep. This checks
                // once more that it is the same one.
                const SYMLINK: u32 = 0xA000_000C;
                if stamp.reparse_tag == Some(SYMLINK) {
                    (parent.0)
                        .delete_confirmed(&name, stamp.stamp, ReadOnlyPolicy::Keep, |_, _| Ok(()))
                        .map_err(|error| anyhow::anyhow!("{error}"))?;
                    return Ok(None);
                }
                // Whatever was put in it since goes along, and can be taken out again.
                let entry = trash.recycle(parent.prepare_trash(&name)?)?;
                Ok(Self::trashed(&entry).ok())
            }
            Self::Trashed {
                parent,
                folder,
                name,
                original,
                stored,
                recycled,
                waiting,
            } => {
                let mut entry = Receipt {
                    original: PreparedTrash {
                        parent: parent.clone(),
                        display_folder: decode(folder)?.into(),
                        name: decode(name)?,
                        stamp: original.stamp(),
                        disk_usage: false,
                    },
                    recycled: Recycled::saved(decode(stored)?.into(), recycled.stamp()),
                    restored_stage: waiting.clone(),
                    restored: false,
                };
                let result = trash.undo_recycle(&mut entry);
                *waiting = entry.restored_stage;
                result.with_context(|| format!("Restoring {}", entry.original.name.display()))?;
                let made = |parent: &PinnedDir| Self::created(&parent.open()?, &decode(name)?);
                Ok(made(parent).ok())
            }
        }
    }
}

impl Item {
    /// A file that a conversion replaces is one item to the user: the one that was there.
    fn counts(&self, kind: OperationKind) -> bool {
        kind != OperationKind::Convert || matches!(self.inverse, Inverse::Trashed { .. })
    }
}

impl Batch {
    pub(super) fn new(kind: OperationKind, for_items: bool, items: Vec<Inverse>) -> Self {
        let mut batch = Self {
            version: VERSION,
            kind,
            completed_at: SystemTime::now(),
            for_items,
            items: Vec::new(),
        };
        items.into_iter().for_each(|item| batch.push(item));
        batch
    }

    pub(super) fn push(&mut self, inverse: Inverse) {
        self.items.push(Item {
            inverse,
            done: false,
        });
    }

    pub(super) fn is_empty(&self) -> bool {
        self.items.iter().all(|item| item.done)
    }

    pub(super) fn len(&self) -> usize {
        self.items.len()
    }

    pub(super) fn drop_last(&mut self) {
        self.items.pop();
    }

    #[cfg(test)]
    pub(super) fn edits(&self) -> impl Iterator<Item = &Edited> {
        self.items.iter().filter_map(|item| match &item.inverse {
            Inverse::Edited(edited) => Some(edited),
            _ => None,
        })
    }

    pub(super) fn identity_recoveries(&self) -> impl Iterator<Item = (Proof, Proof)> {
        self.items.iter().filter_map(|item| match &item.inverse {
            Inverse::Edited(edited) => edited.put_back(),
            Inverse::Relinked(link) => link.put_back(),
            _ => None,
        })
    }

    /// Undo what was added last.
    pub(super) fn take_back_last(&mut self, trash: &Trash) -> anyhow::Result<()> {
        let last = self.items.last_mut().context("There is nothing to undo")?;
        last.inverse.undo(trash, false, &Past::default())?;
        last.done = true;
        Ok(())
    }

    pub(super) fn load(path: &Path) -> anyhow::Result<Self> {
        let bytes = fs::read(path)?;
        let mut values = serde_json::Deserializer::from_slice(&bytes).into_iter::<Self>();
        let mut batch = values
            .next()
            .context("Empty Undo journal")?
            .with_context(|| format!("Reading Undo from {}", path.display()))?;
        ensure!(batch.version == VERSION, "Unsupported Undo version");
        for index in done_lines(&bytes[values.byte_offset()..]) {
            let item = batch.items.get_mut(index).context("Damaged Undo journal")?;
            item.done = true;
        }
        Ok(batch)
    }

    pub(super) fn save(&self, path: &Path) -> anyhow::Result<()> {
        save(self, path)
    }

    fn candidate(&self) -> Option<SystemTime> {
        (self.items.iter().any(|item| !item.done)).then_some(self.completed_at)
    }

    fn last_operation(&self) -> Option<LastOperation> {
        let mut left = (self.items.iter()).filter(|item| !item.done && item.counts(self.kind));
        let first = left.next()?;
        Some(LastOperation {
            kind: self.kind,
            count: 1 + left.count(),
            name: first.inverse.name().ok()?,
        })
    }

    /// `again` gets what takes each step back in turn, for Redo.
    fn undo(
        &mut self,
        path: &Path,
        trash: &Trash,
        again: &mut Vec<Option<Inverse>>,
    ) -> anyhow::Result<usize> {
        let mut undone = 0;
        // A copy that Redo brought back is taken back as the job would: unless it changed.
        let exact = self.kind == OperationKind::Copy;
        let directory = path.parent().context("Missing Undo folder")?;
        let mut past = Past::read(directory)?;
        // Checkpoint completed records and remove any partial line before appending again.
        self.save(path)?;
        for index in (0..self.items.len()).rev() {
            if self.items[index].done {
                continue;
            }
            let result = if let Inverse::Edited(edited) = &self.items[index].inverse {
                let mut edited = edited.clone();
                let result = edited.undo(&past, |checkpoint| {
                    self.items[index].inverse = Inverse::Edited(checkpoint.clone());
                    self.save(path)
                });
                self.items[index].inverse = Inverse::Edited(edited);
                result.map(|()| None)
            } else if let Inverse::Relinked(link) = &self.items[index].inverse {
                let mut link = link.clone();
                let result = link.undo(&past, |checkpoint| {
                    self.items[index].inverse = Inverse::Relinked(checkpoint.clone());
                    self.save(path)
                });
                self.items[index].inverse = Inverse::Relinked(link);
                result.map(|back| Some(Inverse::Relinked(back)))
            } else {
                self.items[index].inverse.undo(trash, exact, &past)
            };
            self.items[index].done = result.is_ok();
            match (&result, &self.items[index].inverse) {
                // A restored item can be recognized by its identity if a power cut loses this line.
                (Ok(_), Inverse::Trashed { .. }) => drop(note_done(path, index)?),
                (Ok(_), Inverse::Created { .. }) => note_done(path, index)?.sync_data()?,
                // Keep any new recovery state, including the private restore stage on a collision.
                _ => self.save(path)?,
            }
            if result.is_ok() {
                match &self.items[index].inverse {
                    Inverse::Edited(edited) => {
                        edited.forget(&past);
                        past.add(edited.put_back());
                    }
                    Inverse::Relinked(link) => past.add(link.put_back()),
                    _ => {}
                }
            }
            again.push(result?);
            undone += usize::from(self.items[index].counts(self.kind));
        }
        Ok(undone)
    }
}

/// `a.txt`, or beside something of that name `a - Shortcut.txt`, `a - Shortcut (2).txt`, …. The
/// link may turn out a `.lnk`, so that name has to be free too.
fn free_link_name(parent: &Path, target: &Path, name: &OsStr) -> OsString {
    let taken = |name: &OsStr| {
        let mut shortcut = name.to_owned();
        shortcut.push(".lnk");
        [name, &shortcut]
            .iter()
            .any(|name| parent.join(name).symlink_metadata().is_ok())
    };
    if !taken(name) {
        return name.to_owned();
    }
    let path = Path::new(name);
    let (stem, extension) = match (path.file_stem(), path.extension()) {
        (Some(stem), Some(extension)) if !target.is_dir() => (stem, Some(extension)),
        _ => (name, None),
    };
    (1..)
        .map(|number| {
            let mut candidate = stem.to_owned();
            candidate.push(" - Shortcut");
            if number > 1 {
                candidate.push(format!(" ({number})"));
            }
            if let Some(extension) = extension {
                candidate.push(".");
                candidate.push(extension);
            }
            candidate
        })
        .find(|candidate| !taken(candidate))
        .unwrap_or_default()
}

impl UndoHistory {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    pub(super) fn directory(&self) -> &Path {
        &self.directory
    }

    pub(super) fn record(
        &self,
        items: Vec<Inverse>,
        kind: OperationKind,
        for_items: bool,
    ) -> anyhow::Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        fs::create_dir_all(&self.directory)?;
        let batch = Batch::new(kind, for_items, items);
        batch.save(&self.directory.join(format!("{}.{EXTENSION}", fresh())))
    }

    pub fn make_folder(&self, parent: &Path, name: &OsStr) -> anyhow::Result<PathBuf> {
        self.new_folder(parent, name, false)
    }

    /// [`make_folder`](Self::make_folder) for items that are moved in next: undoing that move
    /// takes the folder away too, if nothing else is in it by then.
    pub fn make_folder_for_items(&self, parent: &Path, name: &OsStr) -> anyhow::Result<PathBuf> {
        self.new_folder(parent, name, true)
    }

    fn new_folder(&self, parent: &Path, name: &OsStr, for_items: bool) -> anyhow::Result<PathBuf> {
        let dir = Dir::open_to_change(parent)?;
        drop(dir.claim_folder(name)?);
        Inverse::created(&dir, name)
            .and_then(|made| self.record(vec![made], OperationKind::Create, for_items))
            .context("Folder created, but recording Undo failed")?;
        Ok(parent.join(name))
    }

    /// An empty file, or a copy of `template`, dated now.
    pub fn make_file(
        &self,
        parent: &Path,
        name: &OsStr,
        template: Option<&Path>,
    ) -> anyhow::Result<PathBuf> {
        validate_new_name(name)?;
        let dir = Dir::open_to_change(parent)?;
        match template {
            None => {
                dir.0.create_staged_file(name)?.finish()?;
            }
            Some(template) => {
                let from = template.parent().context("Missing template folder")?;
                let leaf = template.file_name().context("Missing template name")?;
                let from = Dir::open_shown(from)?;
                let stamp = from.open_entry(leaf)?.stamp()?;
                staged(&dir, |stage, item| {
                    let copy = stage
                        .copy_regular_from(&from, leaf, stamp, item, |_| Ok(()))
                        .map_err(anyhow::Error::from)?;
                    dir.publish_regular_copy(stage, item, &copy, name)?;
                    Ok(())
                })?;
                let now = SystemTime::now();
                let dates = FileTimes::new().set_modified(now).set_accessed(now);
                // The date is a nicety. The file is there.
                let _ = OpenOptions::new()
                    .write(true)
                    .open(parent.join(name))
                    .and_then(|file| file.set_times(dates));
            }
        }
        Inverse::created(&dir, name)
            .and_then(|made| self.record(vec![made], OperationKind::Create, false))
            .context("File created, but recording Undo failed")?;
        Ok(parent.join(name))
    }

    /// A new file from one of Windows' templates. If the name is taken it gets a number.
    pub fn make_from_template(
        &self,
        parent: &Path,
        name: &OsStr,
        template: &NewTemplate,
    ) -> anyhow::Result<PathBuf> {
        let dir = Dir::open_to_change(parent)?;
        let made = dir.create_from_template_as(template, name)?;
        Inverse::created(&dir, &made.name)
            .and_then(|made| self.record(vec![made], OperationKind::Create, false))
            .context("File created, but recording Undo failed")?;
        Ok(parent.join(made.name))
    }

    /// A link to `target`: a symbolic one where Windows allows that, else a `.lnk` shortcut.
    pub fn make_link(&self, parent: &Path, name: &OsStr, target: &Path) -> anyhow::Result<PathBuf> {
        let dir = Dir::open_to_change(parent)?;
        let from = Dir::open_shown(target.parent().context("A whole drive can't be linked")?)?;
        let leaf = target.file_name().context("Missing target name")?;
        let made = dir.create_link(&from, leaf, name, &format!(".xxpart-link-{}", fresh()))?;
        Inverse::created(&dir, &made.name)
            .and_then(|link| self.record(vec![link], OperationKind::Create, false))
            .context("Link created, but recording Undo failed")?;
        Ok(parent.join(made.name))
    }

    /// A link in `parent` to each of `targets`, undoable together. Those that couldn't be made are
    /// reported.
    pub fn make_aliases(
        &self,
        parent: &Path,
        targets: &[PathBuf],
    ) -> anyhow::Result<(Vec<PathBuf>, Vec<anyhow::Error>)> {
        let dir = Dir::open_to_change(parent)?;
        let (mut paths, mut made, mut errors) = (Vec::new(), Vec::new(), Vec::new());
        for target in targets {
            let link = (|| {
                let from = target.parent().context("A whole drive can't be linked")?;
                let leaf = target.file_name().context("Missing target name")?;
                let name = free_link_name(parent, target, leaf);
                let stage = format!(".xxpart-link-{}", fresh());
                let link = dir.create_link(&Dir::open_shown(from)?, leaf, &name, &stage)?;
                paths.push(parent.join(&link.name));
                Inverse::created(&dir, &link.name).context("Link created, but it can't be undone")
            })();
            match link {
                Ok(link) => made.push(link),
                Err(error) => {
                    errors.push(error.context(format!("Linking to {}", target.display())))
                }
            }
        }
        if !made.is_empty() {
            self.record(made, OperationKind::Create, false)
                .context("Link created, but recording Undo failed")?;
        }
        Ok((paths, errors))
    }

    /// An Internet shortcut `name.url`.
    pub fn make_url_link(&self, parent: &Path, name: &OsStr, url: &str) -> anyhow::Result<PathBuf> {
        ensure!(
            !url.is_empty() && !url.chars().any(char::is_control),
            "The address can't be saved"
        );
        let mut name = name.to_owned();
        name.push(".url");
        validate_new_name(&name)?;
        let dir = Dir::open_to_change(parent)?;
        staged(&dir, |stage, item| {
            let mut file = stage.create_staged_file(item)?;
            write!(file, "[InternetShortcut]\r\nURL={url}\r\n")?;
            let stamp = file.finish()?.stamp();
            Ok(dir.publish_from(stage, item, stamp, &name)?)
        })?;
        Inverse::created(&dir, &name)
            .and_then(|link| self.record(vec![link], OperationKind::Create, false))
            .context("Link created, but recording Undo failed")?;
        Ok(parent.join(name))
    }

    /// Move items to the Recycle Bin as one step. Nothing is ever deleted instead.
    pub fn trash(&self, trash: &Trash, paths: &[PathBuf]) -> (usize, Vec<anyhow::Error>) {
        self.trash_until(trash, paths, &mut |_| true)
    }

    /// [`trash`](Self::trash), asking `go_on` before each item, with how many are done with.
    pub(crate) fn trash_until(
        &self,
        trash: &Trash,
        paths: &[PathBuf],
        go_on: &mut dyn FnMut(usize) -> bool,
    ) -> (usize, Vec<anyhow::Error>) {
        self.trash_checking_until(trash, paths, go_on, |_, path| {
            let parent = path.parent().context("A whole drive can't be recycled")?;
            let name = path.file_name().context("Missing source filename")?;
            Ok(Dir::open_to_change(parent)?.prepare_trash(name)?)
        })
    }

    pub(crate) fn trash_checking_until(
        &self,
        trash: &Trash,
        paths: &[PathBuf],
        go_on: &mut dyn FnMut(usize) -> bool,
        mut prepare: impl FnMut(usize, &Path) -> anyhow::Result<super::trash::PreparedTrash>,
    ) -> (usize, Vec<anyhow::Error>) {
        let mut inverses = Vec::new();
        let mut errors = Vec::new();
        let mut blame = Blame::default();
        for (done, path) in paths.iter().enumerate() {
            if !go_on(done) {
                break;
            }
            let result = (|| {
                let item = prepare(done, path)?;
                let entry = (trash.recycle(item)).map_err(|failure| refusal(failure, path))?;
                Inverse::trashed(&entry)
                    .context("Moved to the Recycle Bin, but recording Undo failed")
            })();
            match result {
                Ok(inverse) => inverses.push(inverse),
                Err(error) => errors.push(blame.name(error, &[path])),
            }
        }
        let count = inverses.len();
        if let Err(error) = self
            .record(inverses, OperationKind::Trash, false)
            .context("Moved to the Recycle Bin, but recording Undo failed")
        {
            errors.push(error);
        }
        (count, errors)
    }

    /// Take the newest operation back. `None` if there is none.
    pub fn undo(&self, trash: &Trash) -> anyhow::Result<Option<usize>> {
        self.undo_latest(trash, None)
    }

    /// Undo the job whose journal is `journal`, only if it is still the newest operation.
    pub fn undo_if_latest(&self, trash: &Trash, journal: &Path) -> anyhow::Result<Option<usize>> {
        self.undo_latest(trash, Some(journal))
    }

    /// What [`Self::undo`] would take back, without changing anything.
    pub fn last_operation(&self) -> anyhow::Result<Option<LastOperation>> {
        let _lock = self.lock()?;
        let Some(path) = self.latest()? else {
            return Ok(None);
        };
        if is_batch(&path) {
            Ok(Batch::load(&path)?.last_operation())
        } else {
            Ok(Job::open(&path)?.last_operation())
        }
    }

    fn undo_latest(&self, trash: &Trash, expected: Option<&Path>) -> anyhow::Result<Option<usize>> {
        let _lock = self.lock()?;
        let Some(path) = self.latest()? else {
            return Ok(None);
        };
        if let Some(expected) = expected {
            ensure!(
                path.file_name() == expected.file_name() || is_note_of(&path, expected),
                "A newer file operation would be undone instead; nothing was changed"
            );
        }
        // Only the last Undo can be redone, and only if it went through in one go.
        redo::forget(&self.directory);
        if is_batch(&path) {
            let mut batch = Batch::load(&path)?;
            let operation = batch.last_operation();
            let whole = batch.items.iter().all(|item| !item.done);
            let mut again = Vec::new();
            let undone = batch.undo(&path, trash, &mut again)?;
            if whole
                && let Some(operation) = operation
                && let Some(steps) = again.into_iter().collect()
            {
                redo::note(&self.directory, operation, Again::Steps(steps));
            }
            return Ok(Some(undone));
        }
        let mut job = Job::open(&path)?;
        let operation = job.last_operation();
        let mut again = job.nothing_undone().then(|| job.again());
        let undone = job.undo_noting(trash, &mut again, &Past::read(&self.directory)?)?;
        let emptied = job.moved_into().cloned();
        drop(job);
        if let Some(emptied) = emptied {
            // The items are back, which is what was asked for. A folder that can't go has its
            // own Undo still.
            let removed = self.remove_folder_for_items(&emptied).unwrap_or(false);
            if let Some(Again::Moves { made_for_it, .. }) = &mut again {
                *made_for_it = removed;
            }
        }
        if let (Some(operation), Some(again)) = (operation, again) {
            redo::note(&self.directory, operation, again);
        }
        Ok(Some(undone))
    }

    /// When the newest operation that can still be undone finished: Redo ends with it.
    pub(super) fn newest_completion(&self) -> anyhow::Result<Option<SystemTime>> {
        Ok(self.newest()?.map(|(completed_at, _)| completed_at))
    }

    /// Remove the folder `emptied` if it was made for what has just been moved out of it again.
    fn remove_folder_for_items(&self, emptied: &PinnedDir) -> anyhow::Result<bool> {
        let Some(path) = self.latest()?.filter(|path| is_batch(path)) else {
            return Ok(false);
        };
        let mut batch = Batch::load(&path)?;
        if let (true, [item]) = (batch.for_items, batch.items.as_mut_slice())
            && let Inverse::Created { parent, name, .. } = &item.inverse
            && let name = decode(name)?
            && parent.open()?.open_dir(&name)?.pin()? == *emptied
        {
            // This refuses a folder with anything in it.
            fs::remove_dir(&emptied.path)?;
            item.done = true;
            batch.save(&path)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// One Undo runs at a time.
    pub(super) fn lock(&self) -> anyhow::Result<File> {
        fs::create_dir_all(&self.directory)?;
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(self.directory.join("undo.lock"))
            .context("Undo is already running")
    }

    /// The newest operation with something left to undo.
    fn latest(&self) -> anyhow::Result<Option<PathBuf>> {
        Ok(self.newest()?.map(|(_, path)| path))
    }

    fn newest(&self) -> anyhow::Result<Option<(SystemTime, PathBuf)>> {
        let mut latest: Option<(SystemTime, PathBuf)> = None;
        for entry in fs::read_dir(&self.directory)? {
            let path = entry?.path();
            let completed_at = if is_batch(&path) {
                if super::conversion::is_running(&path) {
                    continue;
                }
                Batch::load(&path)?.candidate()
            } else if path.extension() == Some(OsStr::new("jsonl"))
                && path.file_name().is_some_and(Job::is_journal)
            {
                match Job::open(&path) {
                    Ok(job) => job.undo_candidate(),
                    // A job that is running.
                    Err(error) if in_use(&error) => None,
                    Err(error) => {
                        return Err(error)
                            .with_context(|| format!("Reading Undo from {}", path.display()));
                    }
                }
            } else {
                None
            };
            if let Some(completed_at) = completed_at {
                let candidate = (completed_at, path);
                if latest.as_ref().is_none_or(|previous| &candidate > previous) {
                    latest = Some(candidate);
                }
            }
        }
        Ok(latest)
    }
}

/// Record an Undo step without rewriting the entire batch.
fn note_done(journal: &Path, index: usize) -> io::Result<File> {
    let mut file = OpenOptions::new().append(true).open(journal)?;
    file.write_all(format!("\ndone {index};").as_bytes())?;
    Ok(file)
}

/// Read completed steps up to a line interrupted by a stop.
fn done_lines(bytes: &[u8]) -> impl Iterator<Item = usize> {
    bytes
        .split_inclusive(|&byte| byte == b';')
        .map_while(|line| {
            std::str::from_utf8(line)
                .ok()?
                .strip_prefix("\ndone ")?
                .strip_suffix(';')?
                .parse()
                .ok()
        })
}

/// Replace the file at `path` in one step.
pub(super) fn save(value: &impl Serialize, path: &Path) -> anyhow::Result<()> {
    let mut pending = path.as_os_str().to_owned();
    pending.push("-new");
    let mut file = File::create(&pending)?;
    file.write_all(&serde_json::to_vec(value)?)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&pending, path)?;
    Ok(())
}

/// The folder a step is in, for a message.
pub(super) fn open(folder: &PinnedDir) -> anyhow::Result<Dir> {
    folder
        .open()
        .with_context(|| format!("“{}” was moved or removed", redo::shown(&folder.path)))
}

/// What an archive job made can be undone, by a record beside its journal. Writing it twice
/// leaves one.
#[cfg(feature = "archives")]
pub(crate) fn note_archive(
    journal: &Path,
    parent: &Dir,
    name: &OsStr,
    kind: OperationKind,
) -> anyhow::Result<()> {
    let batch = Batch::new(kind, false, vec![Inverse::created(parent, name)?]);
    batch.save(&journal.with_extension(EXTENSION))
}

#[cfg(feature = "archives")]
pub(crate) fn forget_archive(journal: &Path) -> io::Result<()> {
    match fs::remove_file(journal.with_extension(EXTENSION)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// `record` was written by [`note_archive`] for this journal.
fn is_note_of(record: &Path, journal: &Path) -> bool {
    journal.with_extension(EXTENSION).file_name() == record.file_name()
}

pub(super) fn is_batch(path: &Path) -> bool {
    path.extension() == Some(OsStr::new(EXTENSION))
}

fn in_use(error: &anyhow::Error) -> bool {
    (error.downcast_ref::<io::Error>())
        .and_then(io::Error::raw_os_error)
        .is_some_and(|code| FileFailure::from_win32(code).is_lock())
}

pub(crate) fn fresh() -> String {
    format!("{:016x}", RandomState::new().build_hasher().finish())
}

/// Make something in a hidden folder in `dir`, and have `make` publish it.
pub(super) fn staged<T>(
    dir: &Dir,
    make: impl FnOnce(&Dir, &OsStr) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let name = format!(".xxpart-new-{}", fresh());
    let item = OsStr::new("item");
    let stage = dir.create_stage(&name)?;
    let result = make(&stage, item);
    if let Ok(left) = stage.prepare_permanent_delete(item) {
        use super::delete::ReadOnlyPolicy::DeleteConfirmed;
        // Our own unfinished copy.
        let _ = left.confirm(DeleteConfirmed, |_, _| Ok(()));
    }
    let stamp = stage.stamp()?;
    drop(stage);
    let _ = dir.0.remove_empty_stage(&name, stamp);
    result
}
