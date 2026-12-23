//! Verify source identity before handing items to desktop Trash.

use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata, OpenOptions},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use rustix::fs::OFlags;
use serde::{Deserialize, Serialize};
use xc_core::cancel;
use xc_core::job::{JobResult, Outcome, Status};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrashPolicy {
    #[default]
    Never,
    Ask,
    Always,
}

#[derive(Clone)]
pub struct TrashSource {
    path: PathBuf,
    stamp: Stamp,
}

impl TrashSource {
    pub(crate) fn new(path: PathBuf, metadata: &Metadata) -> Self {
        Self {
            path,
            stamp: Stamp::of(metadata),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn check_identity(&self) -> io::Result<()> {
        let metadata = fs::metadata(&self.path)?;
        if !metadata.is_file() || Stamp::of(&metadata) != self.stamp {
            return Err(io::Error::other(
                "The source archive changed since it was opened.",
            ));
        }
        Ok(())
    }

    /// The portal takes an open, read/write descriptor and does the move.
    /// The descriptor pins the verified file. No direct unlink fallback.
    pub fn checked_file(&self) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
            .open(&self.path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || Stamp::of(&metadata) != self.stamp {
            return Err(io::Error::other(
                "The source archive changed since it was opened.",
            ));
        }
        Ok(file)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    dev: u64,
    ino: u64,
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

/// Identity at the start of verification. Do not remove originals if the
/// output was replaced or modified during Test or while the offer was open.
pub struct CreatedArchive {
    path: PathBuf,
    stamp: Stamp,
}

impl CreatedArchive {
    pub fn capture(path: &Path) -> io::Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() {
            return Err(io::Error::other("The archive is not a regular file."));
        }
        Ok(Self {
            path: path.to_owned(),
            stamp: Stamp::of(&meta),
        })
    }

    pub fn check(&self) -> io::Result<()> {
        if Self::capture(&self.path).is_ok_and(|current| current.stamp == self.stamp) {
            Ok(())
        } else {
            Err(io::Error::other(
                "The created archive changed after verification began.",
            ))
        }
    }
}

/// Top-level choices and the full tree as it was before Create started.
/// Directory mtime alone does not catch a rewrite of an existing child.
pub struct TrashBatch {
    roots: Vec<SourceTree>,
}

struct SourceTree {
    path: PathBuf,
    entries: BTreeMap<PathBuf, Stamp>,
}

impl SourceTree {
    fn snapshot(path: &Path) -> io::Result<BTreeMap<PathBuf, Stamp>> {
        let mut pending = vec![PathBuf::new()];
        let mut entries = BTreeMap::new();
        while let Some(relative) = pending.pop() {
            cancel::check()?;
            let item = path.join(&relative);
            // Preserve links as links, including in directories.
            let meta = fs::symlink_metadata(if relative.as_os_str().is_empty() {
                path
            } else {
                &item
            })?;
            if meta.is_dir() {
                for child in fs::read_dir(&item)? {
                    cancel::check()?;
                    pending.push(relative.join(child?.file_name()));
                }
            } else if !meta.is_file() && !meta.is_symlink() {
                return Err(io::Error::other(format!(
                    "Unsupported source type at {}.",
                    item.display()
                )));
            }
            entries.insert(relative, Stamp::of(&meta));
        }
        Ok(entries)
    }

    fn check(&self) -> io::Result<()> {
        if Self::snapshot(&self.path).is_ok_and(|current| current == self.entries) {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "{} changed since creation started.",
                self.path.display()
            )))
        }
    }
}

impl TrashBatch {
    pub fn capture(sources: &[PathBuf], archive: &Path) -> io::Result<Self> {
        // Canonicalize the parent but not the leaf, so Trash moves a symlink
        // itself rather than whatever it currently refers to.
        fn normalized(path: &Path) -> io::Result<PathBuf> {
            cancel::check()?;
            let name = path
                .file_name()
                .ok_or_else(|| io::Error::other("Cannot move a filesystem root to Trash."))?;
            let parent = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            Ok(fs::canonicalize(parent)?.join(name))
        }
        let archive = normalized(archive)?;
        let mut candidates = sources
            .iter()
            .map(|path| normalized(path))
            .collect::<io::Result<Vec<_>>>()?;
        candidates.sort();
        candidates.dedup();
        let mut roots: Vec<SourceTree> = Vec::new();
        let mut directories: Vec<PathBuf> = Vec::new();
        for path in candidates {
            if directories
                .iter()
                .any(|directory| path.starts_with(directory))
            {
                continue;
            }
            let directory = fs::symlink_metadata(&path)?.is_dir();
            if path == archive || (directory && archive.starts_with(&path)) {
                return Err(io::Error::other(
                    "Choose an archive outside the sources before moving them to Trash.",
                ));
            }
            let entries = SourceTree::snapshot(&path)?;
            if directory {
                directories.push(path.clone());
            }
            roots.push(SourceTree { path, entries });
        }
        Ok(Self { roots })
    }

    pub fn paths(&self) -> impl ExactSizeIterator<Item = &Path> {
        self.roots.iter().map(|tree| tree.path.as_path())
    }

    /// Check every source before the first move. Recheck the archive and the
    /// next source before each desktop handoff. Return the paths already
    /// moved so a partial desktop failure can be reported accurately.
    pub fn move_checked(
        &self,
        archive: &CreatedArchive,
        mut trash: impl FnMut(&Path) -> io::Result<()>,
    ) -> (Vec<PathBuf>, io::Result<()>) {
        let mut moved = Vec::new();
        let result = (|| {
            archive.check()?;
            for source in &self.roots {
                source.check()?;
            }
            for source in &self.roots {
                archive.check()?;
                source.check()?;
                trash(&source.path)?;
                moved.push(source.path.clone());
            }
            Ok(())
        })();
        (moved, result)
    }
}

/// Do not offer Trash if either engine stage reported missing or questionable
/// data. In particular, a readable archive is not proof of complete creation.
pub fn safe_creation(result: &JobResult) -> bool {
    extracted_everything_requested(result)
        && result.warnings.is_empty()
        && matches!(result.outcome, Some(Outcome::Created { .. }))
}

pub fn safe_verification(result: &JobResult) -> bool {
    extracted_everything_requested(result)
        && result.warnings.is_empty()
        && matches!(result.outcome, Some(Outcome::Tested { .. }))
}

impl Stamp {
    fn of(metadata: &Metadata) -> Self {
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            bytes: metadata.size(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

/// A conflict answered with Skip can still have a successful engine status.
/// Preserve the archive in that case so it still holds the skipped contents.
pub fn extracted_everything_requested(result: &JobResult) -> bool {
    result.status == Status::Succeeded && result.skipped.is_empty() && result.failed.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn hands_over_the_unchanged_regular_file_only() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("source.tar");
        fs::write(&path, b"archive").unwrap();
        let source = TrashSource::new(path.clone(), &fs::metadata(&path).unwrap());
        assert!(source.checked_file().is_ok());

        let other = root.path().join("other.tar");
        fs::rename(&path, &other).unwrap();
        fs::write(&path, b"archive").unwrap();
        assert!(source.checked_file().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"archive");
        fs::remove_file(&path).unwrap();
        symlink(&other, &path).unwrap();
        assert!(source.checked_file().is_err());
        assert_eq!(fs::read(other).unwrap(), b"archive");
    }

    #[test]
    fn changed_child_or_archive_prevents_every_trash_call() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("folder");
        let child = folder.join("entry");
        let other = root.path().join("another");
        let archive = root.path().join("out.zip");
        fs::create_dir(&folder).unwrap();
        fs::write(&child, b"original").unwrap();
        fs::write(&other, b"other").unwrap();
        fs::write(&archive, b"output").unwrap();
        let stamp = CreatedArchive::capture(&archive).unwrap();
        let plan =
            TrashBatch::capture(&[folder.clone(), child.clone(), other.clone()], &archive).unwrap();
        assert_eq!(plan.paths().count(), 2);
        assert!(
            TrashBatch::capture(std::slice::from_ref(&folder), &folder.join("inside.zip")).is_err()
        );
        fs::write(&child, b"edited").unwrap();
        let (moved, result) = plan.move_checked(&stamp, |_| panic!("must preserve every source"));
        assert!(moved.is_empty() && result.is_err());
        let plan = TrashBatch::capture(&[folder, other], &archive).unwrap();
        fs::write(&archive, b"edited output").unwrap();
        let (moved, result) = plan.move_checked(&stamp, |_| panic!("output changed"));
        assert!(moved.is_empty() && result.is_err());
    }

    #[test]
    fn capture_stops_when_create_preparation_is_cancelled() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let archive = root.path().join("out.zip");
        fs::write(&source, b"original").unwrap();
        let token = cancel::CancelToken::new();
        token.cancel();
        let result = cancel::scope(&token, || {
            TrashBatch::capture(std::slice::from_ref(&source), &archive)
        });
        let error = result.err().expect("cancelled capture must stop");
        assert!(xc_core::Error::from(error).is_cancelled());
        assert_eq!(fs::read(source).unwrap(), b"original");
        assert!(!archive.exists());
    }
}
