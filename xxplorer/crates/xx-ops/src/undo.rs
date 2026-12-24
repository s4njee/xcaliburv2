//! Durable inverse operations. Old names and inode identities come from the forward operation.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, ensure};
use rustix::fs::OFlags;
use serde::{Deserialize, Serialize};

use crate::archive::{ArchiveJob, is_archive_journal};
use crate::tree::{Bytes, Dir, Kind, PinnedDir, Stamp, component};
use crate::{Job, Trash, mutations};

mod access;
mod edit;

use access::AccessInverse;
pub use access::AclReport;
pub use edit::EditBatch;
use edit::EditInverse;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct EntryRef {
    pub parent: PinnedDir,
    pub name: Bytes,
    pub stamp: Stamp,
}

impl EntryRef {
    pub fn new(parent: PinnedDir, name: &OsStr, stamp: Stamp) -> Self {
        Self {
            parent,
            name: Bytes(name.into()),
            stamp,
        }
    }

    pub fn path(&self) -> PathBuf {
        self.parent.path.0.join(&self.name.0)
    }

    fn current(&self) -> anyhow::Result<Option<Stamp>> {
        Ok(self.parent.open()?.stamp(component(&self.name.0)?)?)
    }

    pub fn require_current(&self) -> anyhow::Result<()> {
        ensure!(
            self.current()? == Some(self.stamp),
            "Item changed or moved: {}",
            self.path().display()
        );
        Ok(())
    }

    /// What it put in the Trash, for Redo; `None` if it was already gone.
    pub fn trash_if_present(
        &self,
        trash: &Trash,
        expected_child: impl Fn(&Path) -> Option<Stamp>,
        aliases: &StampAliases,
    ) -> anyhow::Result<Option<crate::trash::Trashed>> {
        if self.current()?.is_none() {
            return Ok(None);
        }
        let stamp = self.released(&expected_child, aliases)?;
        let name = component(&self.name.0)?;
        let trashed = trash
            .put_checked(&self.parent, name, stamp, |parent, name, stamp| {
                verify_children(parent, name, stamp, Path::new(""), &expected_child, aliases)
            })
            .inspect_err(|_| {
                // It stays, so it is read-only again.
                if stamp != self.stamp
                    && let Ok(parent) = self.parent.open()
                {
                    let _ = parent.tighten(name, self.stamp);
                }
            })?;
        Ok(Some(trashed))
    }

    /// A copied lock or access list would keep the copy out of the Trash, and so would being a
    /// folder that its owner can't write to. Check everything, then remove them from the copy;
    /// the original keeps its own.
    ///
    /// Unlocking changes only the ctime, so an Undo interrupted right after it finds an item
    /// that differs in nothing else. A folder's permission is allowed for as well.
    fn released(
        &self,
        expected_child: &impl Fn(&Path) -> Option<Stamp>,
        aliases: &StampAliases,
    ) -> anyhow::Result<Stamp> {
        #[cfg(target_os = "linux")]
        if !self.stamp.is_read_only_folder() {
            return Ok(self.stamp);
        }
        let parent = self.parent.open()?;
        let name = component(&self.name.0)?;
        let current = || -> anyhow::Result<Stamp> {
            parent
                .stamp(name)?
                .filter(|stamp| self.stamp.matches_loosened(*stamp))
                .with_context(|| format!("Item changed or moved: {}", self.path().display()))
        };
        let stamp = current()?;
        #[cfg(target_os = "macos")]
        let file = parent.open_metadata(name)?;
        #[cfg(target_os = "macos")]
        if !stamp.is_read_only_folder() && !crate::native::is_sealed(&file)? {
            return Ok(stamp);
        }
        verify_children(&parent, name, stamp, Path::new(""), expected_child, aliases)?;
        #[cfg(target_os = "macos")]
        crate::native::unseal(&file)?;
        parent.loosen(name, self.stamp)?;
        if crate::quirks::take(crate::quirks::CRASH_AFTER_UNSEAL) {
            return Err(crate::quirks::crashed().into());
        }
        current()
    }
}

fn verify_children(
    parent: &Dir,
    name: &OsStr,
    stamp: Stamp,
    relative: &Path,
    expected_child: &impl Fn(&Path) -> Option<Stamp>,
    aliases: &StampAliases,
) -> anyhow::Result<()> {
    if stamp.kind == Kind::Directory {
        let children = parent.open(name)?;
        ensure!(
            children.inode()? == stamp.inode,
            "Folder changed since the operation"
        );
        for name in children.items()? {
            let relative = relative.join(&name);
            let expected = expected_child(&relative)
                .map(|stamp| aliases.resolve(stamp))
                .with_context(|| {
                    format!("Unexpected item in copied folder: {}", relative.display())
                })?;
            ensure!(
                children.stamp(&name)? == Some(expected),
                "Item changed since it was copied: {}",
                relative.display()
            );
            verify_children(
                &children,
                &name,
                expected,
                &relative,
                expected_child,
                aliases,
            )?;
        }
    }
    ensure!(
        parent.stamp(name)? == Some(stamp),
        "Item changed during Undo"
    );
    Ok(())
}

/// Captured before a conversion starts so Trash never consumes a file subsequently
/// replaced or edited under the same name.
pub struct TrashSnapshot(EntryRef);

impl TrashSnapshot {
    pub fn file(path: &Path) -> anyhow::Result<Self> {
        Self::capture(path, None)?.context("Source no longer exists")
    }

    /// Snapshot the destination on the same pinned directory handle the encoder will
    /// publish into. A missing target is distinct from an unsafe non-regular target.
    pub fn overwrite(path: &Path, parent: &File) -> anyhow::Result<Option<Self>> {
        xx_core::shares::refuse_writes(path)?;
        Self::capture(path, Some(parent))
    }

    fn capture(path: &Path, parent: Option<&File>) -> anyhow::Result<Option<Self>> {
        let source = PinnedDir::resolve(path.parent().context("Missing parent folder")?)?;
        if let Some(parent) = parent {
            ensure!(
                source.inode == Stamp::of(&parent.metadata()?)?.inode,
                "Destination folder changed"
            );
        }
        let name = path.file_name().context("Missing source filename")?;
        let Some(expected) = source.open()?.stamp(name)? else {
            return Ok(None);
        };
        ensure!(
            expected.kind == Kind::Regular,
            "Only regular files can be overwritten or moved to Trash after conversion"
        );
        Ok(Some(Self(EntryRef::new(source, name, expected))))
    }

    pub fn device_inode(&self) -> (u64, u64) {
        self.0.stamp.inode.pair()
    }
}

#[derive(Default)]
pub(crate) struct StampAliases(HashMap<Stamp, Stamp>);

impl StampAliases {
    pub fn insert(&mut self, original: Stamp, restored: Stamp) {
        if original != restored {
            self.0.insert(original, restored);
        }
    }

    pub fn resolve(&self, mut stamp: Stamp) -> Stamp {
        for _ in 0..self.0.len() {
            let Some(next) = self.0.get(&stamp) else {
                break;
            };
            stamp = *next;
        }
        stamp
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Inverse {
    Created(EntryRef),
    Trashed {
        original: EntryRef,
        stored: Bytes,
        identity: Stamp,
    },
    Conversion(Box<ConversionInverse>),
    /// A file changed in place (V10).
    Edited(Box<EditInverse>),
    /// Access lists that were changed (V20).
    Access(Box<AccessInverse>),
    /// Redo brought this back from the Trash (V15): what was in it then, below it, so Undo can
    /// tell it is still as it was.
    Restored {
        entry: EntryRef,
        kind: OperationKind,
        children: Vec<(Bytes, Stamp)>,
    },
}

/// Both stamps are recorded before publication. Commit adds the exact post-rename
/// stamps. If the process dies before commit, matching tolerates rename-only ctime changes.
#[derive(Serialize, Deserialize)]
pub(crate) struct ConversionInverse {
    original: EntryRef,
    stored: Bytes,
    trashed: Option<Stamp>,
    output: Option<ConversionOutput>,
}

#[derive(Serialize, Deserialize)]
struct ConversionOutput {
    staged: Stamp,
    published: Option<Stamp>,
}

impl ConversionInverse {
    fn undo(
        &self,
        trash: &Trash,
        aliases: &StampAliases,
        was_started: bool,
    ) -> anyhow::Result<Option<Stamp>> {
        let path = self.original.path();
        xx_core::shares::refuse_writes(&path)?;
        let parent = self.original.parent.open()?;
        let name = component(&self.original.name.0)?;
        // The new file's name may only be claimed, if the program died at that moment.
        if self.output.is_some() {
            crate::finish_publications(parent.as_file())?;
        }
        let current = parent.stamp(name)?;
        // An intent can have reached disk before the original ever moved.
        if self.trashed.is_none() && current == Some(self.original.stamp) {
            return Ok(current);
        }
        let saved = trash.prepared_entry(
            &self.stored.0,
            &path,
            self.trashed.unwrap_or(self.original.stamp),
            self.trashed.is_none(),
        )?;
        let Some(saved) = saved else {
            // We may have restored it, then crashed before recording completion.
            // A prepare-only intent may also mean the forward publish rolled back.
            let restored = current
                .filter(|stamp| {
                    (was_started || self.trashed.is_none())
                        && self.original.stamp.matches_after_rename(*stamp)
                })
                .context("The previous file is missing from Trash. Nothing was changed")?;
            parent.sync()?;
            return Ok(Some(restored));
        };
        if let Some(current) = current {
            let output = self
                .output
                .as_ref()
                .context("A new file already uses the original name")?;
            let matches = if let Some(stamp) = output.published {
                aliases.resolve(stamp) == current
            } else {
                output.staged.matches_after_rename(current)
            };
            ensure!(
                matches,
                "Converted output changed. The previous file is still in Trash"
            );
            // Keep the new file too. Do not unlink it as part of Undo.
            trash.put_with_intent(&self.original.parent, name, current, &mut |_| Ok(()))?;
        }
        trash
            .restore_prepared(&saved, &self.original.parent)
            .map(Some)
    }
}

#[derive(Serialize, Deserialize)]
struct UndoItem {
    inverse: Inverse,
    started: bool,
    done: bool,
    restored: Option<Stamp>,
}

#[derive(Serialize, Deserialize)]
struct Batch {
    completed_at: SystemTime,
    /// A folder made to hold the items of the move that follows it: both are one step.
    #[serde(default)]
    for_items: bool,
    /// What Undo calls it, when that isn't what its last item says (a repointed link is a
    /// link put in the Trash and a new one).
    #[serde(default)]
    kind: Option<OperationKind>,
    items: Vec<UndoItem>,
}

impl Batch {
    fn load(path: &Path) -> anyhow::Result<Self> {
        let input = OpenOptions::new()
            .read(true)
            .custom_flags(OFlags::NOFOLLOW.bits() as i32 | OFlags::NONBLOCK.bits() as i32)
            .open(path)?;
        ensure!(
            input.metadata()?.is_file(),
            "Undo journal is not a regular file"
        );
        Ok(serde_json::from_reader(BufReader::new(input))?)
    }

    fn persist(&self, path: &Path) -> anyhow::Result<()> {
        let parent = path.parent().context("Missing Undo journal directory")?;
        let mut pending = tempfile::Builder::new()
            .prefix(".undo-")
            .tempfile_in(parent)?;
        serde_json::to_writer(&mut pending, self)?;
        pending.flush()?;
        pending.as_file().sync_all()?;
        pending.persist(path)?;
        File::open(parent)?.sync_all()?;
        Ok(())
    }

    fn last_operation(&self) -> Option<LastOperation> {
        let mut left = self.items.iter().filter(|item| !item.done);
        let (kind, name) = match &left.next()?.inverse {
            Inverse::Created(entry) => (OperationKind::Create, &entry.name),
            Inverse::Trashed { original, .. } => (OperationKind::Trash, &original.name),
            Inverse::Conversion(inverse) => (OperationKind::Convert, &inverse.original.name),
            Inverse::Edited(inverse) => (OperationKind::Edit, &inverse.original.name),
            Inverse::Restored { entry, kind, .. } => (*kind, &entry.name),
            Inverse::Access(inverse) => (OperationKind::Permissions, &inverse.root),
        };
        Some(LastOperation {
            kind: self.kind.unwrap_or(kind),
            count: 1 + left.count(),
            name: name.0.file_name().unwrap_or(name.0.as_os_str()).to_owned(),
        })
    }

    fn restored_stamps(&self, aliases: &mut StampAliases) {
        for item in &self.items {
            let original = match &item.inverse {
                Inverse::Trashed { original, .. } => Some(original),
                Inverse::Conversion(inverse) => Some(&inverse.original),
                Inverse::Edited(inverse) => Some(&inverse.original),
                Inverse::Created(_) | Inverse::Restored { .. } | Inverse::Access(_) => None,
            };
            if let (Some(original), Some(restored)) = (original, item.restored) {
                aliases.insert(original.stamp, restored);
            }
        }
    }

    fn undo(
        &mut self,
        path: &Path,
        trash: &Trash,
        aliases: &mut StampAliases,
        redo: &mut crate::redo::Collector,
    ) -> anyhow::Result<usize> {
        if self.items.iter().any(|item| item.started || item.done) {
            redo.resumed();
        }
        let mut completed = 0;
        for index in (0..self.items.len()).rev() {
            if self.items[index].done {
                continue;
            }
            let was_started = self.items[index].started;
            if !was_started {
                if let Inverse::Created(entry) | Inverse::Restored { entry, .. } =
                    &self.items[index].inverse
                {
                    let mut entry = entry.clone();
                    entry.stamp = aliases.resolve(entry.stamp);
                    entry.require_current()?;
                }
                self.items[index].started = true;
                self.persist(path)?;
            }
            let restored = match &self.items[index].inverse {
                Inverse::Created(entry) => {
                    let mut entry = entry.clone();
                    entry.stamp = aliases.resolve(entry.stamp);
                    let trashed = entry.trash_if_present(trash, |_| None, aliases)?;
                    redo.trashed(trashed, &entry.parent, component(&entry.name.0)?);
                    None
                }
                Inverse::Restored {
                    entry, children, ..
                } => {
                    let mut entry = entry.clone();
                    entry.stamp = aliases.resolve(entry.stamp);
                    let children: HashMap<&Path, Stamp> = children
                        .iter()
                        .map(|(path, stamp)| (path.0.as_path(), *stamp))
                        .collect();
                    let trashed = entry.trash_if_present(
                        trash,
                        |path| children.get(path).copied(),
                        aliases,
                    )?;
                    redo.trashed(trashed, &entry.parent, component(&entry.name.0)?);
                    None
                }
                Inverse::Trashed {
                    original,
                    stored,
                    identity,
                } => {
                    let stamp = trash.restore_recorded(
                        &stored.0,
                        *identity,
                        &original.parent,
                        component(&original.name.0)?,
                    )?;
                    aliases.insert(original.stamp, stamp);
                    redo.restored(EntryRef::new(
                        original.parent.clone(),
                        component(&original.name.0)?,
                        stamp,
                    ));
                    Some(stamp)
                }
                Inverse::Conversion(inverse) => {
                    redo.refuse("a conversion is not redone; convert it again instead");
                    let restored = inverse.undo(trash, aliases, was_started)?;
                    if let Some(stamp) = restored {
                        aliases.insert(inverse.original.stamp, stamp);
                    }
                    restored
                }
                Inverse::Edited(inverse) => {
                    redo.refuse("changed details are not redone; change them again instead");
                    let restored = inverse.undo(path, index, aliases)?;
                    if let Some(stamp) = restored {
                        aliases.insert(inverse.original.stamp, stamp);
                    }
                    restored
                }
                Inverse::Access(inverse) => {
                    redo.refuse("changed permissions are not redone; change them again instead");
                    inverse.undo()?;
                    None
                }
            };
            self.items[index].restored = restored;
            self.items[index].done = true;
            self.persist(path)?;
            if matches!(self.items[index].inverse, Inverse::Edited(_)) {
                EditInverse::forget(path, index);
            }
            completed += 1;
        }
        Ok(completed)
    }
}

/// What kind of operation Undo would take back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperationKind {
    Copy,
    Move,
    Link,
    Rename,
    /// A new folder, file, link or alias.
    Create,
    Trash,
    Convert,
    /// Details changed inside files, such as a song's tags.
    Edit,
    /// Who may use something.
    Permissions,
    Compress,
    Extract,
}

/// The operation Undo would take back now, for naming it ("Undo Move of “Notes”").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastOperation {
    pub kind: OperationKind,
    pub count: usize,
    /// One of its items, by the name it had before.
    pub name: OsString,
}

#[derive(Clone, Debug)]
pub struct UndoHistory {
    directory: PathBuf,
}

/// Keeps one conversion's destructive actions in a single crash-recoverable Undo
/// batch. A separate unchanged lock inode protects the journal while it is rewritten.
pub struct ConversionUndo {
    held: Held,
    trash: Trash,
}

/// A batch still being added to. Undo passes it over while its lock is held.
struct Held {
    _lock: crate::lock::JournalLock,
    _lock_file: File,
    path: PathBuf,
    batch: Batch,
}

impl Held {
    fn commit(&mut self) -> anyhow::Result<()> {
        self.batch.completed_at = SystemTime::now();
        self.batch.persist(&self.path)
    }
}

impl ConversionUndo {
    /// The batch is undoable after the worker drops its lock.
    pub fn journal(&self) -> Option<&Path> {
        self.held
            .batch
            .items
            .iter()
            .any(|item| !item.done)
            .then_some(self.held.path.as_path())
    }

    pub fn replace(
        &mut self,
        stage: &File,
        encoded: &OsStr,
        destination: &File,
        target: &TrashSnapshot,
    ) -> anyhow::Result<()> {
        let original = &target.0;
        xx_core::shares::refuse_writes(&original.path())?;
        let destination = Dir::from_file(destination.try_clone()?)?;
        ensure!(
            original.parent.inode == destination.inode()?,
            "Destination folder changed"
        );
        let stage = Dir::from_file(stage.try_clone()?)?;
        component(Path::new(encoded))?;
        let staged = stage
            .stamp(encoded)?
            .context("Converted output is missing")?;
        ensure!(
            staged.kind == Kind::Regular && staged.len > 0,
            "Converted output is not a complete file"
        );
        ensure!(
            staged.inode.dev == original.stamp.inode.dev,
            "The stage and destination are on different filesystems"
        );
        let file = stage.open_file(encoded)?;
        ensure!(
            Stamp::of(&file.metadata()?)? == staged,
            "Converted output changed"
        );
        file.sync_all()?;
        stage.sync()?;
        original.require_current()?;
        let name = component(&original.name.0)?;
        let index = self.move_to_trash(original, Some(staged))?;
        #[cfg(test)]
        conversion_checkpoint("trashed");
        let result = (|| {
            // Any racer taking the final name after the old file moved wins. Never
            // replace it, even though the job was authorised to replace the old inode.
            ensure!(
                stage.stamp(encoded)? == Some(staged),
                "Converted output changed"
            );
            crate::publish_complete(stage.as_file(), encoded, destination.as_file(), name)?;
            destination.sync()?;
            stage.sync()?;
            #[cfg(test)]
            conversion_checkpoint("published");
            let stamped = destination
                .stamp(name)?
                .filter(|found| staged.matches_after_rename(*found))
                .context("Published item changed")?;
            self.inverse_mut(index)
                .output
                .as_mut()
                .expect("replacement output")
                .published = Some(stamped);
            self.commit()
        })();
        if let Err(error) = result {
            // If nothing took the destination and the replacement could not publish,
            // return the old item immediately when safe. Otherwise Undo can still
            // recover it without touching a new arrival.
            let Inverse::Conversion(inverse) = &self.held.batch.items[index].inverse else {
                unreachable!()
            };
            if destination.stamp(name).is_ok_and(|stamp| stamp.is_none())
                && let Ok(Some(entry)) = self.trash.prepared_entry(
                    &inverse.stored.0,
                    &original.path(),
                    inverse.trashed.unwrap_or(original.stamp),
                    inverse.trashed.is_none(),
                )
                && let Ok(restored) = self.trash.restore_prepared(&entry, &original.parent)
            {
                self.held.batch.items[index].done = true;
                self.held.batch.items[index].restored = Some(restored);
                self.commit()?;
                return Err(error).context("Publication failed; the previous file was restored");
            }
            return Err(error)
                .context("Publication stopped; the previous file is recoverable from Trash");
        }
        Ok(())
    }

    /// Append the move-originals phase only once all outputs have been published.
    pub fn trash_originals(&mut self, snapshots: &[TrashSnapshot]) -> anyhow::Result<()> {
        for snapshot in snapshots {
            xx_core::shares::refuse_writes(&snapshot.0.path())?;
            snapshot.0.require_current()?;
        }
        for snapshot in snapshots {
            self.move_to_trash(&snapshot.0, None)?;
        }
        Ok(())
    }

    fn inverse_mut(&mut self, index: usize) -> &mut ConversionInverse {
        let Inverse::Conversion(inverse) = &mut self.held.batch.items[index].inverse else {
            unreachable!("conversion batch")
        };
        inverse
    }

    fn commit(&mut self) -> anyhow::Result<()> {
        self.held.commit()
    }

    fn move_to_trash(
        &mut self,
        original: &EntryRef,
        staged: Option<Stamp>,
    ) -> anyhow::Result<usize> {
        let name = component(&original.name.0)?;
        let index = self.held.batch.items.len();
        let trash = self.trash.clone();
        let result = trash.put_with_intent(&original.parent, name, original.stamp, &mut |stored| {
            let entry = UndoItem {
                inverse: Inverse::Conversion(Box::new(ConversionInverse {
                    original: original.clone(),
                    stored: Bytes(stored.to_owned()),
                    trashed: None,
                    output: staged.map(|staged| ConversionOutput {
                        staged,
                        published: None,
                    }),
                })),
                started: false,
                done: false,
                restored: None,
            };
            if self.held.batch.items.len() == index {
                self.held.batch.items.push(entry);
            } else {
                self.held.batch.items[index] = entry;
            }
            self.commit()?;
            #[cfg(test)]
            conversion_checkpoint("prepared");
            Ok(())
        });
        let stored = result?;
        #[cfg(test)]
        conversion_checkpoint("moved");
        let inverse = self.inverse_mut(index);
        // macOS may have picked another name than the one recorded before the move.
        inverse.stored = Bytes(stored.path);
        inverse.trashed = Some(stored.identity);
        self.commit()
            .context("Previous file is in Trash; its move is recorded")?;
        Ok(index)
    }
}

impl Drop for ConversionUndo {
    fn drop(&mut self) {
        if self.held.batch.items.is_empty() {
            let _ = fs::remove_file(self.held.path.with_extension("lock"));
        }
    }
}

impl UndoHistory {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    fn directory(&self) -> anyhow::Result<&Path> {
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&self.directory)?;
        Ok(&self.directory)
    }

    pub fn begin_conversion(&self, trash: Trash) -> anyhow::Result<ConversionUndo> {
        Ok(ConversionUndo {
            held: self.hold()?,
            trash,
        })
    }

    /// Files changed in place from here on are one Undo step (V10).
    pub fn begin_edit(&self) -> anyhow::Result<EditBatch> {
        Ok(EditBatch::new(self.hold()?))
    }

    fn hold(&self) -> anyhow::Result<Held> {
        let lock = tempfile::Builder::new()
            .prefix(".convert-")
            .suffix(".lock")
            .tempfile_in(self.directory()?)?;
        let held = crate::lock::JournalLock::acquire(lock.as_file())?;
        let (lock, path) = lock.keep()?;
        Ok(Held {
            _lock: held,
            _lock_file: lock,
            path: path.with_extension("convert-undo"),
            batch: Batch {
                for_items: false,
                kind: None,
                completed_at: SystemTime::now(),
                items: Vec::new(),
            },
        })
    }

    fn record(&self, inverses: Vec<Inverse>) -> anyhow::Result<()> {
        self.record_batch(inverses, false, None)
    }

    /// What Redo did, for Undo (V15), named as the operation it redid.
    pub(crate) fn record_inverses(
        &self,
        inverses: Vec<Inverse>,
        kind: OperationKind,
    ) -> anyhow::Result<()> {
        self.record_batch(inverses, false, Some(kind))
    }

    fn record_batch(
        &self,
        inverses: Vec<Inverse>,
        for_items: bool,
        kind: Option<OperationKind>,
    ) -> anyhow::Result<()> {
        if inverses.is_empty() {
            return Ok(());
        }
        let directory = self.directory()?;
        let batch = Batch {
            for_items,
            kind,
            completed_at: SystemTime::now(),
            items: inverses
                .into_iter()
                .map(|inverse| UndoItem {
                    inverse,
                    started: false,
                    done: false,
                    restored: None,
                })
                .collect(),
        };
        let mut pending = tempfile::Builder::new()
            .prefix(".undo-")
            .tempfile_in(directory)?;
        serde_json::to_writer(&mut pending, &batch)?;
        pending.flush()?;
        pending.as_file().sync_all()?;
        let name = pending.path().with_extension("undo");
        pending.persist_noclobber(&name)?;
        File::open(directory)?.sync_all()?;
        Ok(())
    }

    pub fn make_folder(&self, parent: &Path, name: &OsStr) -> anyhow::Result<PathBuf> {
        let entry = mutations::create_folder(parent, name)?;
        let path = entry.path();
        self.record(vec![Inverse::Created(entry)])
            .context("Folder created, but recording Undo failed")?;
        Ok(path)
    }

    /// [`make_folder`](Self::make_folder) for items that are moved in next: undoing that move
    /// takes the folder away too, if nothing else is in it by then.
    pub fn make_folder_for_items(&self, parent: &Path, name: &OsStr) -> anyhow::Result<PathBuf> {
        let entry = mutations::create_folder(parent, name)?;
        let path = entry.path();
        self.record_batch(vec![Inverse::Created(entry)], true, None)
            .context("Folder created, but recording Undo failed")?;
        Ok(path)
    }

    /// The folder `emptied` was made for what has just been moved out of it again.
    /// The folder taken away, if it was: its parent and name.
    fn remove_folder_for_items(
        directory: &Path,
        emptied: &Path,
    ) -> anyhow::Result<Option<(PinnedDir, OsString)>> {
        let Some(path) = Self::latest(directory, &mut StampAliases::default())? else {
            return Ok(None);
        };
        if path.extension() != Some(OsStr::new("undo")) {
            return Ok(None);
        }
        let mut batch = Batch::load(&path)?;
        let [item] = batch.items.as_mut_slice() else {
            return Ok(None);
        };
        let Inverse::Created(entry) = &item.inverse else {
            return Ok(None);
        };
        if !batch.for_items || item.done || entry.path() != emptied {
            return Ok(None);
        }
        let removed = (entry.parent.clone(), entry.name.0.clone().into_os_string());
        let parent = entry.parent.open()?;
        let name = component(&entry.name.0)?;
        let same = parent
            .stamp(name)?
            .is_some_and(|now| now.inode == entry.stamp.inode && now.kind == Kind::Directory);
        // This refuses a folder with anything in it, which then stays, as does its own Undo.
        if same && parent.remove_empty(name).is_ok() {
            item.done = true;
            batch.persist(&path)?;
            return Ok(Some(removed));
        }
        Ok(None)
    }

    pub fn make_file(
        &self,
        parent: &Path,
        name: &OsStr,
        template: Option<&Path>,
    ) -> anyhow::Result<PathBuf> {
        let entry = mutations::create_file(parent, name, template)?;
        let path = entry.path();
        self.record(vec![Inverse::Created(entry)])
            .context("File created, but recording Undo failed")?;
        Ok(path)
    }

    /// Put an earlier version of `file` next to it, as a new file named after `when` (MAC-F12). The
    /// file itself isn't touched.
    #[cfg(target_os = "macos")]
    pub fn restore_version(
        &self,
        file: &Path,
        contents: &Path,
        when: &str,
    ) -> anyhow::Result<PathBuf> {
        let parent = file.parent().context("Missing folder")?;
        let (stem, extension) = (file.file_stem(), file.extension());
        let stem = stem.context("Missing file name")?;
        for number in 1..10_000 {
            let mut name = stem.to_owned();
            name.push(format!(" ({when}"));
            if number > 1 {
                name.push(format!(" {number}"));
            }
            name.push(")");
            if let Some(extension) = extension {
                name.push(".");
                name.push(extension);
            }
            match mutations::create_from_store(parent, &name, contents, file) {
                Err(error)
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|error| error.kind() == std::io::ErrorKind::AlreadyExists) => {
                }
                made => {
                    let entry = made?;
                    let path = entry.path();
                    self.record(vec![Inverse::Created(entry)])
                        .context("Version restored, but recording Undo failed")?;
                    return Ok(path);
                }
            }
        }
        anyhow::bail!("No free name for the version")
    }

    /// A symbolic link `name` → `target` in `parent`, undoable like a new file.
    pub fn make_link(&self, parent: &Path, name: &OsStr, target: &Path) -> anyhow::Result<PathBuf> {
        let entry = mutations::create_symlink(parent, name, target)?;
        let path = entry.path();
        self.record(vec![Inverse::Created(entry)])
            .context("Link created, but recording Undo failed")?;
        Ok(path)
    }

    /// Point the symbolic link `link` at `target` instead (V4): the link goes to the Trash and a
    /// new one takes its name, as one step, so Undo puts the old one back and Redo repoints it
    /// again. Anything but a link is refused, as is a link that changed meanwhile.
    pub fn repoint_link(&self, trash: &Trash, link: &Path, target: &Path) -> anyhow::Result<()> {
        ensure!(!target.as_os_str().is_empty(), "The link needs a target");
        let parent = link.parent().context("Missing parent folder")?;
        xx_core::shares::refuse_writes(parent)?;
        let name = link.file_name().context("Missing link name")?.to_owned();
        let source = PinnedDir::resolve(parent)?;
        let expected = source.open()?.stamp(&name)?.context("The link is gone")?;
        ensure!(
            expected.kind == Kind::Symlink,
            "Only a link can be repointed"
        );
        let trashed = trash.put_checked(&source, &name, expected, |_, _, _| Ok(()))?;
        let mut inverses = vec![Inverse::Trashed {
            original: EntryRef::new(source, &name, expected),
            stored: Bytes(trashed.path),
            identity: trashed.identity,
        }];
        // If the new link can't be made, Undo still brings the old one back.
        let made = mutations::create_symlink(parent, &name, target);
        if let Ok(entry) = &made {
            inverses.push(Inverse::Created(entry.clone()));
        }
        self.record_batch(inverses, false, Some(OperationKind::Link))
            .context("Link repointed, but recording Undo failed")?;
        made.map(|_| ())
    }

    /// Finder aliases in `parent` to each of `targets` (MAC-F10), undoable together. Those that
    /// couldn't be made are reported.
    #[cfg(target_os = "macos")]
    pub fn make_aliases(
        &self,
        parent: &Path,
        targets: &[PathBuf],
    ) -> anyhow::Result<(Vec<PathBuf>, Vec<anyhow::Error>)> {
        let (mut made, mut errors) = (Vec::new(), Vec::new());
        for target in targets {
            match mutations::create_alias(parent, target) {
                Ok(entry) => made.push(entry),
                Err(error) => errors.push(error),
            }
        }
        let paths = made.iter().map(EntryRef::path).collect();
        if !made.is_empty() {
            self.record(made.into_iter().map(Inverse::Created).collect())
                .context("Alias created, but recording Undo failed")?;
        }
        Ok((paths, errors))
    }

    /// A `Type=Link` desktop file for `url`, named `name.desktop`, undoable like a new file.
    pub fn make_url_link(&self, parent: &Path, name: &OsStr, url: &str) -> anyhow::Result<PathBuf> {
        let entry = mutations::create_url_link(parent, name, url)?;
        let path = entry.path();
        self.record(vec![Inverse::Created(entry)])
            .context("Link created, but recording Undo failed")?;
        Ok(path)
    }

    pub fn trash(&self, trash: &Trash, paths: &[PathBuf]) -> (usize, Vec<anyhow::Error>) {
        self.trash_until(trash, paths, &mut |_| true)
    }

    /// [`trash`](Self::trash), asking `go_on` before each item, with how many are done with.
    /// Those moved before it says no are still one undo step.
    pub(crate) fn trash_until(
        &self,
        trash: &Trash,
        paths: &[PathBuf],
        go_on: &mut dyn FnMut(usize) -> bool,
    ) -> (usize, Vec<anyhow::Error>) {
        let mut inverses = Vec::new();
        let mut errors = Vec::new();
        // Disk by disk: a Mac waits a few seconds each time the Trash changes.
        #[cfg(target_os = "macos")]
        let paths = {
            use std::os::unix::fs::MetadataExt;
            let mut paths = paths.to_vec();
            paths.sort_by_cached_key(|path| fs::symlink_metadata(path).map(|meta| meta.dev()).ok());
            paths
        };
        for (done, path) in paths.iter().enumerate() {
            if !go_on(done) {
                break;
            }
            let result = (|| {
                let source = PinnedDir::resolve(path.parent().context("Missing parent folder")?)?;
                let name = path
                    .file_name()
                    .context("Missing source filename")?
                    .to_owned();
                let expected = source
                    .open()?
                    .stamp(&name)?
                    .context("Source no longer exists")?;
                let entry = trash.put_checked(&source, &name, expected, |_, _, _| Ok(()))?;
                Ok(Inverse::Trashed {
                    original: EntryRef::new(source, &name, expected),
                    stored: Bytes(entry.path),
                    identity: entry.identity,
                })
            })();
            match result {
                Ok(inverse) => inverses.push(inverse),
                Err(error) => errors.push(error),
            }
        }
        let count = inverses.len();
        if let Err(error) = self
            .record(inverses)
            .context("Items moved to Trash, but recording Undo failed")
        {
            errors.push(error);
        }
        (count, errors)
    }

    /// Move unchanged originals to Trash as one undo group.
    pub fn trash_captured(
        &self,
        trash: &Trash,
        snapshots: Vec<TrashSnapshot>,
    ) -> anyhow::Result<usize> {
        for snapshot in &snapshots {
            snapshot.0.require_current()?;
        }
        let mut inverses = Vec::new();
        let mut failure = None;
        for TrashSnapshot(original) in snapshots {
            let name = component(&original.name.0)?;
            match trash.put_checked(&original.parent, name, original.stamp, |_, _, _| Ok(())) {
                Ok(entry) => inverses.push(Inverse::Trashed {
                    original,
                    stored: Bytes(entry.path),
                    identity: entry.identity,
                }),
                Err(err) => {
                    failure = Some(err);
                    break;
                }
            }
        }
        let count = inverses.len();
        self.record(inverses)
            .context("Originals moved to Trash, but recording Undo failed")?;
        if let Some(err) = failure {
            return Err(err).context(format!("{count} originals moved to Trash before an error"));
        }
        Ok(count)
    }

    pub fn undo(&self, trash: &Trash) -> anyhow::Result<Option<usize>> {
        self.undo_latest(trash, None)
    }

    /// Undo the job whose journal is `journal`, only if it is still the latest undoable
    /// operation (a finished job's own Undo button, B17). Anything newer stays put and this
    /// fails without changing anything.
    pub fn undo_if_latest(&self, trash: &Trash, journal: &Path) -> anyhow::Result<Option<usize>> {
        self.undo_latest(trash, Some(journal))
    }

    /// What [`Self::undo`] would take back, without changing anything.
    pub fn last_operation(&self) -> anyhow::Result<Option<LastOperation>> {
        let (_lock, directory) = self.locked()?;
        let Some(path) = Self::latest(directory, &mut StampAliases::default())? else {
            return Ok(None);
        };
        Ok(match path.extension().and_then(OsStr::to_str) {
            Some("jsonl") if is_archive_journal(&path) => {
                Some(ArchiveJob::open(&path)?.last_operation())
            }
            Some("jsonl") => Job::open(&path)?.last_operation(),
            _ => Batch::load(&path)?.last_operation(),
        })
    }

    /// Undo's own lock, so one Undo runs at a time and no journal is read while it does.
    pub(crate) fn locked(&self) -> anyhow::Result<(File, &Path)> {
        let directory = self.directory()?;
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(OFlags::NOFOLLOW.bits() as i32)
            .open(directory.join("undo.lock"))?;
        crate::lock::lock_settled(&lock).context("Undo is already running")?;
        Ok((lock, directory))
    }

    fn undo_latest(&self, trash: &Trash, expected: Option<&Path>) -> anyhow::Result<Option<usize>> {
        let (_lock, directory) = self.locked()?;
        let mut aliases = StampAliases::default();
        let Some(path) = Self::latest(directory, &mut aliases)? else {
            return Ok(None);
        };
        // Journals all live in this one folder: compare names, as the two paths may be spelled
        // differently (one resolved, one as the caller has it).
        if let Some(expected) = expected
            && path.file_name() != expected.file_name()
        {
            anyhow::bail!("A newer file operation would be undone instead; nothing was changed");
        }
        // What this Undo takes back, named for Redo (V15).
        let operation = match path.extension().and_then(OsStr::to_str) {
            Some("jsonl") if is_archive_journal(&path) => {
                Some(ArchiveJob::open(&path)?.last_operation())
            }
            Some("jsonl") => Job::open(&path)?.last_operation(),
            _ => Batch::load(&path)?.last_operation(),
        };
        // Until it finishes there is nothing to redo.
        crate::redo::forget(directory);
        let mut redo = crate::redo::Collector::default();
        let count = match path.extension().and_then(OsStr::to_str) {
            Some("jsonl") if is_archive_journal(&path) => {
                ArchiveJob::open(&path)?.undo(trash, &aliases, &mut redo)?
            }
            Some("jsonl") => {
                let mut job = Job::open(&path)?;
                let count = job.undo(directory, trash, &mut aliases, &mut redo)?;
                let emptied = job.moved_into().map(Path::to_path_buf);
                drop(job);
                if let Some(emptied) = emptied {
                    // The items are back, which is what was asked for; an empty folder that
                    // can't go has its own Undo still.
                    if let Ok(Some((parent, name))) =
                        Self::remove_folder_for_items(directory, &emptied)
                    {
                        redo.folder_removed(parent, &name);
                    }
                }
                count
            }
            Some("convert-undo") => {
                let (_held, _file) =
                    conversion_lock(&path)?.context("Conversion is still publishing")?;
                Batch::load(&path)?.undo(&path, trash, &mut aliases, &mut redo)?
            }
            _ => Batch::load(&path)?.undo(&path, trash, &mut aliases, &mut redo)?,
        };
        if let Some(operation) = operation {
            // Undone all the same if this fails: there is just nothing to redo.
            let _ = redo.write(directory, operation);
        }
        Ok(Some(count))
    }

    /// When the newest operation that can still be undone finished: Redo ends with it.
    pub(crate) fn newest_completion(directory: &Path) -> anyhow::Result<Option<SystemTime>> {
        Ok(Self::latest_entry(directory, &mut StampAliases::default())?.map(|(time, _)| time))
    }

    /// The journal of the newest operation that can be undone. Reading the others fills
    /// `aliases`.
    fn latest(directory: &Path, aliases: &mut StampAliases) -> anyhow::Result<Option<PathBuf>> {
        Ok(Self::latest_entry(directory, aliases)?.map(|(_, path)| path))
    }

    /// [`Self::latest`], with when it finished.
    fn latest_entry(
        directory: &Path,
        aliases: &mut StampAliases,
    ) -> anyhow::Result<Option<(SystemTime, PathBuf)>> {
        let mut latest: Option<(SystemTime, PathBuf)> = None;
        for entry in fs::read_dir(directory)? {
            let path = entry?.path();
            let completed_at = match path.extension().and_then(OsStr::to_str) {
                Some("jsonl") if is_archive_journal(&path) => match ArchiveJob::open(&path) {
                    Ok(job) => job.undo_candidate(),
                    Err(error)
                        if error.downcast_ref::<rustix::io::Errno>()
                            == Some(&rustix::io::Errno::WOULDBLOCK) =>
                    {
                        None
                    }
                    Err(error) => {
                        return Err(error)
                            .with_context(|| format!("Reading Undo from {}", path.display()));
                    }
                },
                Some("jsonl") => match Job::open(&path) {
                    Ok(job) => {
                        job.restored_stamps(aliases);
                        job.undo_candidate()
                    }
                    // Forward jobs remain exclusively locked until they are eligible.
                    Err(error)
                        if error.downcast_ref::<rustix::io::Errno>()
                            == Some(&rustix::io::Errno::WOULDBLOCK) =>
                    {
                        None
                    }
                    Err(error) => {
                        return Err(error)
                            .with_context(|| format!("Reading Undo from {}", path.display()));
                    }
                },
                Some("convert-undo") => {
                    let Some((_held, _file)) = conversion_lock(&path)? else {
                        continue;
                    };
                    let batch = Batch::load(&path)?;
                    batch.restored_stamps(aliases);
                    batch
                        .items
                        .iter()
                        .any(|item| !item.done)
                        .then_some(batch.completed_at)
                }
                Some("undo") => {
                    let batch = Batch::load(&path)?;
                    batch.restored_stamps(aliases);
                    batch
                        .items
                        .iter()
                        .any(|item| !item.done)
                        .then_some(batch.completed_at)
                }
                _ => None,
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

fn conversion_lock(path: &Path) -> anyhow::Result<Option<(crate::lock::JournalLock, File)>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(OFlags::NOFOLLOW.bits() as i32 | OFlags::NONBLOCK.bits() as i32)
        .open(path.with_extension("lock"))?;
    ensure!(
        file.metadata()?.is_file(),
        "Conversion journal lock is not a regular file"
    );
    match crate::lock::JournalLock::acquire(&file) {
        Ok(held) => Ok(Some((held, file))),
        Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
fn conversion_checkpoint(point: &str) {
    if point == "trashed"
        && let Some(path) = std::env::var_os("XX_TEST_CONVERT_RACER")
    {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .unwrap()
            .write_all(b"racing arrival")
            .unwrap();
    }
    if std::env::var("XX_TEST_CONVERT_KILL").as_deref() == Ok(point) {
        let _ =
            rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::KILL);
        unreachable!("SIGKILL must end the test subprocess");
    }
}

#[cfg(test)]
mod conversion_trash_tests {
    use super::*;

    fn publish_test_files(root: &Path) -> (File, File, TrashSnapshot) {
        let final_path = root.join("media");
        let stage_path = root.join("stage");
        fs::create_dir_all(&stage_path).unwrap();
        fs::write(&final_path, b"previous bytes").unwrap();
        fs::write(stage_path.join("encoded"), b"complete new file").unwrap();
        let destination = File::open(root).unwrap();
        let stage = File::open(stage_path).unwrap();
        let expected = TrashSnapshot::overwrite(&final_path, &destination)
            .unwrap()
            .unwrap();
        (stage, destination, expected)
    }

    #[test]
    fn a_folder_made_for_items_goes_when_they_come_back() {
        let temp = crate::test_tempdir();
        let root = temp.path();
        let trash = Trash::new(&root.join("data"));
        let jobs = root.join("jobs");
        let history = UndoHistory::new(jobs.clone());
        let sources = ["a", "b"].map(|name| root.join(name));
        let gather = |name: &str| {
            for source in &sources {
                fs::write(source, b"x").unwrap();
            }
            let folder = history.make_folder_for_items(root, name.as_ref()).unwrap();
            let mut job =
                Job::create(&jobs, &sources, &folder, crate::Transfer::Move, |_| Ok(())).unwrap();
            assert!(job.run(|_| Ok(())).unwrap().errors.is_empty());
            assert!(!sources[0].exists() && folder.join("a").exists());
            folder
        };
        let folder = gather("New");
        assert_eq!(history.undo(&trash).unwrap(), Some(2));
        assert!(sources.iter().all(|source| source.exists()));
        assert!(!folder.exists(), "one step takes back both");
        assert_eq!(history.undo(&trash).unwrap(), None);

        // Something else was put there meanwhile.
        let folder = gather("Newer");
        fs::write(folder.join("mine"), b"keep").unwrap();
        assert_eq!(history.undo(&trash).unwrap(), Some(2));
        assert_eq!(fs::read(folder.join("mine")).unwrap(), b"keep");
        assert!(sources.iter().all(|source| source.exists()));
    }

    #[test]
    fn overwrite_and_move_originals_share_one_undo_and_keep_both_versions() {
        let temp = crate::test_tempdir();
        let root = temp.path();
        let file = root.join("media");
        let extra = root.join("original");
        fs::write(&extra, b"source file").unwrap();
        let originals = [TrashSnapshot::file(&extra).unwrap()];
        let (stage, destination, expected) = publish_test_files(root);
        let trash = Trash::new(&root.join("data"));
        let history = UndoHistory::new(root.join("jobs"));
        let mut batch = history.begin_conversion(trash.clone()).unwrap();
        batch
            .replace(&stage, "encoded".as_ref(), &destination, &expected)
            .unwrap();
        batch.trash_originals(&originals).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"complete new file");
        assert!(!extra.exists());
        assert_eq!(
            history.undo(&trash).unwrap(),
            None,
            "running batch is locked"
        );
        drop(batch);

        assert_eq!(history.undo(&trash).unwrap(), Some(2));
        assert_eq!(fs::read(&file).unwrap(), b"previous bytes");
        assert_eq!(fs::read(&extra).unwrap(), b"source file");
        assert!(trash.entries().unwrap().iter().any(|entry| fs::read(&entry.path).is_ok_and(|bytes| bytes == b"complete new file")));
        assert_eq!(history.undo(&trash).unwrap(), None);
    }

    #[test]
    fn overwrite_and_undo_refuse_an_unexpected_file_at_the_final_name() {
        let temp = crate::test_tempdir();
        let root = temp.path();
        let file = root.join("media");
        let (stage, destination, expected) = publish_test_files(root);
        let trash = Trash::new(&root.join("data"));
        let history = UndoHistory::new(root.join("jobs"));
        let new_arrival = root.join("new-arrival");
        fs::write(&new_arrival, b"unrelated").unwrap();
        fs::rename(&file, root.join("original-moved")).unwrap();
        fs::rename(&new_arrival, &file).unwrap();
        let mut batch = history.begin_conversion(trash.clone()).unwrap();
        assert!(
            batch
                .replace(&stage, "encoded".as_ref(), &destination, &expected)
                .is_err()
        );
        assert_eq!(fs::read(&file).unwrap(), b"unrelated");
        assert_eq!(
            fs::read(root.join("original-moved")).unwrap(),
            b"previous bytes"
        );
        drop(batch);
        assert_eq!(history.undo(&trash).unwrap(), None);

        let expected = TrashSnapshot::overwrite(&file, &destination)
            .unwrap()
            .unwrap();
        let mut batch = history.begin_conversion(trash.clone()).unwrap();
        batch
            .replace(&stage, "encoded".as_ref(), &destination, &expected)
            .unwrap();
        drop(batch);
        fs::write(&file, b"edited after conversion").unwrap();
        assert!(history.undo(&trash).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"edited after conversion");
        assert!(
            trash
                .entries()
                .unwrap()
                .iter()
                .any(|entry| fs::read(&entry.path).is_ok_and(|bytes| bytes == b"unrelated"))
        );
    }

    #[test]
    fn undo_does_not_remove_output_if_old_file_was_removed_from_trash() {
        let temp = crate::test_tempdir();
        let root = temp.path();
        let (stage, destination, expected) = publish_test_files(root);
        let trash = Trash::new(&root.join("data"));
        let history = UndoHistory::new(root.join("jobs"));
        let mut batch = history.begin_conversion(trash.clone()).unwrap();
        batch
            .replace(&stage, "encoded".as_ref(), &destination, &expected)
            .unwrap();
        drop(batch);
        let old = trash.entries().unwrap().into_iter().next().unwrap();
        trash.delete(&old).unwrap();
        assert!(history.undo(&trash).is_err());
        assert_eq!(fs::read(root.join("media")).unwrap(), b"complete new file");
    }

    #[test]
    #[ignore = "subprocess fixture for crash-at-checkpoint test"]
    fn crash_overwrite_child() {
        let root = PathBuf::from(
            std::env::var_os("XX_TEST_CONVERT_DIR").expect("isolated fixture directory"),
        );
        let (stage, destination, expected) = publish_test_files(&root);
        let history = UndoHistory::new(root.join("jobs"));
        let mut batch = history
            .begin_conversion(Trash::new(&root.join("data")))
            .unwrap();
        let result = batch.replace(&stage, "encoded".as_ref(), &destination, &expected);
        if std::env::var_os("XX_TEST_CONVERT_RACER").is_some() {
            assert!(result.is_err());
            return;
        }
        result.unwrap();
        panic!("expected the injected SIGKILL");
    }

    #[test]
    fn racer_after_trash_wins_the_final_name_and_both_old_files_are_preserved() {
        let temp = crate::test_tempdir();
        let root = temp.path();
        let path = root.join("media");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "undo::conversion_trash_tests::crash_overwrite_child",
            ])
            .env("XX_TEST_CONVERT_DIR", root)
            .env("XX_TEST_CONVERT_RACER", &path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert_eq!(fs::read(&path).unwrap(), b"racing arrival");
        assert_eq!(
            fs::read(root.join("stage/encoded")).unwrap(),
            b"complete new file"
        );
        let history = UndoHistory::new(root.join("jobs"));
        let trash = Trash::new(&root.join("data"));
        assert!(history.undo(&trash).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"racing arrival");
        assert!(
            trash
                .entries()
                .unwrap()
                .iter()
                .any(|entry| fs::read(&entry.path).is_ok_and(|bytes| bytes == b"previous bytes"))
        );
        fs::rename(&path, root.join("racer-kept")).unwrap();
        assert_eq!(history.undo(&trash).unwrap(), Some(1));
        assert_eq!(fs::read(&path).unwrap(), b"previous bytes");
    }

    #[test]
    fn killed_overwrite_leaves_only_complete_files_and_recovers_through_undo() {
        use std::os::unix::process::ExitStatusExt;
        for (phase, expected) in [
            ("prepared", Some(b"previous bytes" as &[u8])),
            ("moved", None),
            ("trashed", None),
            ("published", Some(b"complete new file" as &[u8])),
        ] {
            let temp = crate::test_tempdir();
            let root = temp.path();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--ignored",
                    "--exact",
                    "undo::conversion_trash_tests::crash_overwrite_child",
                ])
                .env("XX_TEST_CONVERT_DIR", root)
                .env("XX_TEST_CONVERT_KILL", phase)
                .output()
                .unwrap();
            assert_eq!(
                output.status.signal(),
                Some(9),
                "{phase}: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                fs::read(root.join("media")).ok().as_deref(),
                expected,
                "{phase}"
            );
            let history = UndoHistory::new(root.join("jobs"));
            let trash = Trash::new(&root.join("data"));
            assert_eq!(history.undo(&trash).unwrap(), Some(1), "{phase}");
            assert_eq!(
                fs::read(root.join("media")).unwrap(),
                b"previous bytes",
                "{phase}"
            );
            assert_eq!(history.undo(&trash).unwrap(), None, "{phase}");
        }
    }

    #[test]
    fn conversion_trash_preserves_replacements_and_records_one_undo_group() {
        let temp = crate::test_tempdir();
        let first = temp.path().join("a");
        let second = temp.path().join("b");
        fs::write(&first, b"first").unwrap();
        fs::write(&second, b"second").unwrap();
        let trash = Trash::new(&temp.path().join("data"));
        let history = UndoHistory::new(temp.path().join("jobs"));
        let capture = || {
            [&first, &second]
                .into_iter()
                .map(|p| TrashSnapshot::file(p).unwrap())
                .collect()
        };
        let snapshots = capture();
        let replacement = temp.path().join("replacement");
        fs::write(&replacement, b"new version").unwrap();
        fs::rename(replacement, &second).unwrap();
        assert!(history.trash_captured(&trash, snapshots).is_err());
        assert_eq!(fs::read(&first).unwrap(), b"first");
        assert_eq!(fs::read(&second).unwrap(), b"new version");
        assert_eq!(history.trash_captured(&trash, capture()).unwrap(), 2);
        assert!(!first.exists());
        assert!(!second.exists());
        assert_eq!(history.undo(&trash).unwrap(), Some(2));
        assert_eq!(fs::read(first).unwrap(), b"first");
        assert_eq!(fs::read(second).unwrap(), b"new version");
    }
}
