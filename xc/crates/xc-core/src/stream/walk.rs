//! Finding files.

use super::meta::{Keep, MemberMeta};
use crate::entry::atime::Mode;
use crate::error::{Context, Error, Result};
use std::fs::{File, Metadata};
use std::io;
use std::path::PathBuf;

/// A file, folder or link on disk that can go into an archive.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct WalkItem {
    /// Where it is.
    pub disk: PathBuf,
    /// What an archive would say about it. The caller may change this, for instance the name.
    pub meta: MemberMeta,
    /// Which attributes are read, when the file changed since it was found.
    pub keep: Keep,
}

impl WalkItem {
    /// What is at `disk`, with its attributes, as a member called `path`. A symbolic link is itself.
    pub fn new(disk: impl Into<PathBuf>, path: impl Into<PathBuf>, keep: Keep) -> Result<Self> {
        let disk = disk.into();
        let meta = MemberMeta::read(&disk, path, keep)?;
        Ok(Self { disk, meta, keep })
    }

    /// Read its attributes, for an item that was made without: they take longer than the rest, and
    /// a backup needs them only for files that changed.
    pub fn read_attributes(&mut self) -> Result<()> {
        let metadata = std::fs::symlink_metadata(&self.disk)
            .with_context(|| format!("{}: Cannot stat", self.disk.display()))?;
        self.meta
            .read_attributes(&self.disk, None, &metadata, self.keep)
    }

    /// Open the file, and bring `meta` up to date with it.
    pub(crate) fn open(&self, meta: &mut MemberMeta) -> Result<(File, Metadata)> {
        let opening = || format!("opening {}", self.disk.display());
        let flags = libc::O_NONBLOCK | libc::O_NOFOLLOW;
        // Only the owner may leave the time of the last access alone.
        let file = Mode::System
            .open(&self.disk, flags)
            .or_else(|error| match error.kind() {
                io::ErrorKind::Unsupported | io::ErrorKind::PermissionDenied => {
                    Mode::Default.open(&self.disk, flags)
                }
                _ => Err(error),
            })
            .with_context(opening)?;
        let metadata = file.metadata().with_context(opening)?;
        if !metadata.is_file() {
            return Err(Error::source_changed(format!(
                "{} is no longer a file",
                self.disk.display()
            )));
        }
        let now = MemberMeta::of(&self.disk, meta.path.clone(), &metadata)?;
        let same = |was: &MemberMeta| (was.identity, was.size, was.modified, was.changed);
        if same(&self.meta) != same(&now) {
            let records = std::mem::take(&mut meta.records);
            *meta = MemberMeta { records, ..now };
            meta.read_attributes(&self.disk, Some(&file), &metadata, self.keep)?;
        }
        Ok((file, metadata))
    }
}
