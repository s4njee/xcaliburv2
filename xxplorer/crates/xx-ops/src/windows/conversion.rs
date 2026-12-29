//! What a conversion replaces or recycles, as one step for Undo. The new files that take no
//! other's place aren't part of it, as on the other systems.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, ensure};
use xx_winapi::file_identity::{FileId, MetadataHandle, Stamp, VolumeGuid, real_path};

use super::Dir;
use super::shell::refusal;
use super::trash::{PreparedTrash, Trash};
use super::undo::{Batch, EXTENSION, Inverse, UndoHistory, fresh};
use crate::report::OperationKind;

const LOCK: &str = "converting";

/// A step that is still being done. Undo passes it over while this is open.
pub(super) struct Running {
    pub(super) path: PathBuf,
    /// Windows removes the file with us.
    _lock: File,
}

impl Running {
    pub(super) fn begin(history: &UndoHistory) -> anyhow::Result<Self> {
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        fs::create_dir_all(history.directory())?;
        let path = (history.directory()).join(format!("{}.{EXTENSION}", fresh()));
        let lock = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(path.with_extension(LOCK))?;
        Ok(Self { path, _lock: lock })
    }
}

/// Which file it is, whatever name leads to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemId(FileId, Option<VolumeGuid>);

impl ItemId {
    pub fn of(path: &Path) -> io::Result<Self> {
        let stamp = MetadataHandle::open(&real_path(path)?)?.stamp()?;
        Ok(stamp.into())
    }
}

impl From<Stamp> for ItemId {
    fn from(stamp: Stamp) -> Self {
        Self(stamp.file_id, stamp.volume_guid)
    }
}

/// A file as it was before a conversion, so that only that one is recycled.
pub struct TrashSnapshot {
    item: PreparedTrash,
    path: PathBuf,
}

impl TrashSnapshot {
    pub fn file(path: &Path) -> anyhow::Result<Self> {
        let parent = path.parent().context("Missing parent folder")?;
        Self::capture(path, &Dir::open_to_change(parent)?)?.context("Source no longer exists")
    }

    /// The file that `path` replaces in `parent`, if there is one.
    pub fn overwrite(path: &Path, parent: &Dir) -> anyhow::Result<Option<Self>> {
        xx_core::shares::refuse_writes(path)?;
        Self::capture(path, parent)
    }

    fn capture(path: &Path, parent: &Dir) -> anyhow::Result<Option<Self>> {
        let name = path.file_name().context("Missing source filename")?;
        let item = match parent.prepare_trash(name) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            item => item?,
        };
        ensure!(
            !item.stamp.stamp.directory,
            "Only regular files can be overwritten or moved to the Recycle Bin after conversion"
        );
        Ok(Some(Self {
            item,
            path: path.to_owned(),
        }))
    }

    pub fn id(&self) -> ItemId {
        ItemId::from(self.item.stamp.stamp)
    }
}

/// Keeps one conversion's destructive actions in a single Undo step. It is on disk after each
/// of them, so the step can be undone after a crash too.
pub struct ConversionUndo {
    running: Running,
    trash: Trash,
    batch: Batch,
}

/// Whether what writes `batch` still runs.
pub(super) fn is_running(batch: &Path) -> bool {
    match fs::remove_file(batch.with_extension(LOCK)) {
        // Left by a power cut, or never there.
        Ok(()) => false,
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

impl UndoHistory {
    pub fn begin_conversion(&self, trash: Trash) -> anyhow::Result<ConversionUndo> {
        Ok(ConversionUndo {
            running: Running::begin(self)?,
            trash,
            batch: Batch::new(OperationKind::Convert, false, Vec::new()),
        })
    }
}

impl ConversionUndo {
    /// The step can be undone once this is dropped.
    pub fn journal(&self) -> Option<&Path> {
        (!self.batch.is_empty()).then_some(self.running.path.as_path())
    }

    /// Put `encoded` from `stage` in the place of `target`, which goes to the Recycle Bin.
    pub fn replace(
        &mut self,
        stage: &Dir,
        encoded: &OsStr,
        destination: &Dir,
        target: &TrashSnapshot,
    ) -> anyhow::Result<()> {
        ensure!(
            target.item.parent == destination.pin()?,
            "Destination folder changed"
        );
        let name = target.item.name.clone();
        let stamp = stage.open_entry(encoded)?.stamp()?;
        self.recycle(target)?;
        // Whoever took the name meanwhile keeps it.
        if let Err(error) = destination.publish_from(stage, encoded, stamp, &name) {
            let back = self.batch.take_back_last(&self.trash);
            self.save()?;
            return Err(error).context(match back {
                Ok(()) => "Publication failed; the previous file was restored",
                Err(_) => "Publication stopped; the previous file is in the Recycle Bin",
            });
        }
        destination.flush_namespace()?;
        self.batch.push(Inverse::created(destination, &name)?);
        self.save()
            .context("The file was replaced, but recording Undo failed")
    }

    /// Recycle the sources, once all outputs are in place.
    pub fn trash_originals(&mut self, snapshots: &[TrashSnapshot]) -> anyhow::Result<()> {
        for snapshot in snapshots {
            let now = snapshot.item.parent.open()?;
            let now = now.prepare_trash(&snapshot.item.name)?;
            ensure!(
                now.stamp == snapshot.item.stamp,
                "{} changed during the conversion",
                snapshot.path.display()
            );
        }
        snapshots.iter().try_for_each(|item| self.recycle(item))
    }

    fn recycle(&mut self, snapshot: &TrashSnapshot) -> anyhow::Result<()> {
        let entry = (self.trash.recycle(snapshot.item.clone()))
            .map_err(|failure| refusal(failure, &snapshot.path))?;
        self.batch.push(Inverse::trashed(&entry)?);
        self.save()
            .context("Moved to the Recycle Bin, but recording Undo failed")
    }

    fn save(&mut self) -> anyhow::Result<()> {
        self.batch.completed_at = SystemTime::now();
        self.batch.save(&self.running.path)
    }
}
