//! Verify source identity before handing items to desktop Trash.

use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

use crate::filesystem::{self, Stamp};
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
    pub(crate) fn new(path: PathBuf, stamp: Stamp) -> Self {
        Self { path, stamp }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn check_identity(&self) -> io::Result<()> {
        let (metadata, stamp) = filesystem::path_stamp(&self.path, true)?;
        if !metadata.is_file() || stamp != self.stamp {
            return Err(io::Error::other(
                "The source archive changed since it was opened.",
            ));
        }
        Ok(())
    }

    /// Verify the file again through the open handle before handing it to Trash.
    pub fn checked_file(&self) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.read(true);
        // The Trash portal requests a read/write descriptor.
        #[cfg(unix)]
        options.write(true);
        let file = filesystem::nofollow(&mut options).open(&self.path)?;
        let (metadata, stamp) = filesystem::file_stamp(&file)?;
        if !metadata.is_file() || filesystem::is_reparse_point(&metadata) || stamp != self.stamp {
            return Err(io::Error::other(
                "The source archive changed since it was opened.",
            ));
        }
        Ok(file)
    }
}

/// Identity at the start of verification. Do not remove originals if the
/// output was replaced or modified during Test or while the offer was open.
pub struct CreatedArchive {
    path: PathBuf,
    stamp: Stamp,
}

impl CreatedArchive {
    pub fn capture(path: &Path) -> io::Result<Self> {
        let (meta, stamp) = filesystem::path_stamp(path, false)?;
        if !meta.is_file() || filesystem::is_reparse_point(&meta) {
            return Err(io::Error::other("The archive is not a regular file."));
        }
        Ok(Self {
            path: path.to_owned(),
            stamp,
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
            let (meta, stamp) = filesystem::path_stamp(
                if relative.as_os_str().is_empty() {
                    path
                } else {
                    &item
                },
                false,
            )?;
            if meta.is_dir() && !filesystem::is_reparse_point(&meta) {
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
            entries.insert(relative, stamp);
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
        #[cfg(windows)]
        let archive_ancestors = archive
            .ancestors()
            .map(|path| match filesystem::path_stamp(path, false) {
                Ok((_, stamp)) => Ok(Some(stamp.identity)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error),
            })
            .collect::<io::Result<Vec<_>>>()?;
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
            let metadata = fs::symlink_metadata(&path)?;
            let directory = metadata.is_dir() && !filesystem::is_reparse_point(&metadata);
            let inside_source = path == archive || (directory && archive.starts_with(&path));
            #[cfg(windows)]
            let inside_source = {
                let (_, stamp) = filesystem::path_stamp(&path, false)?;
                inside_source
                    || archive_ancestors
                        .iter()
                        .take(if directory { usize::MAX } else { 1 })
                        .flatten()
                        .any(|id| *id == stamp.identity)
            };
            if inside_source {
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

    /// Bind the desktop handoff to the captured root, even if the path is
    /// replaced after the full-tree check in move_checked.
    #[cfg(windows)]
    pub fn checked_root(&self, path: &Path) -> io::Result<File> {
        let original = self
            .roots
            .iter()
            .find(|root| root.path == path)
            .and_then(|root| root.entries.get(Path::new("")))
            .ok_or_else(|| io::Error::other("Path was not included in the Trash batch."))?;
        let file = filesystem::open_for_stamp(path, false)?;
        if filesystem::file_stamp(&file)?.1 != *original {
            return Err(io::Error::other(format!(
                "{} changed since creation started.",
                path.display()
            )));
        }
        Ok(file)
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

/// A conflict answered with Skip can still have a successful engine status.
/// Preserve the archive in that case so it still holds the skipped contents.
pub fn extracted_everything_requested(result: &JobResult) -> bool {
    result.status == Status::Succeeded && result.skipped.is_empty() && result.failed.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn hands_over_the_unchanged_regular_file_only() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("source.tar");
        fs::write(&path, b"archive").unwrap();
        let source = TrashSource::new(path.clone(), filesystem::path_stamp(&path, true).unwrap().1);
        assert!(source.checked_file().is_ok());

        let other = root.path().join("other.tar");
        fs::rename(&path, &other).unwrap();
        fs::write(&path, b"archive").unwrap();
        assert!(source.checked_file().is_err());
        assert_eq!(fs::read(&path).unwrap(), b"archive");
        #[cfg(unix)]
        {
            fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(&other, &path).unwrap();
            assert!(source.checked_file().is_err());
        }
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
