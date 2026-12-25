//! Publish an archive and its sidecars with rollback on a failed rename.

use super::StagedRewrite;
use crate::backup::{check_output, checksum_file, checksum_path, manifest_path, publish};
use std::fs::{self, File, Metadata};
use std::io::{self, BufReader};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;
use xc_core::entry::unchanged_file;
use xc_core::error::Context;
use xc_core::manifest::{Header, Reader};
use xc_core::{Error, ErrorKind, Result};

struct Destination {
    path: PathBuf,
    before: Option<Metadata>,
}

impl Destination {
    fn new(path: PathBuf) -> Result<Self> {
        let before = match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => Some(meta),
            Ok(_) => {
                return Err(Error::new(
                    ErrorKind::Conflict,
                    format!("{} is not a regular file", path.display()),
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(Error::from(error).context(format!("checking {}", path.display())));
            }
        };
        Ok(Self { path, before })
    }

    fn check(&self) -> Result<()> {
        let current = match fs::symlink_metadata(&self.path) {
            Ok(meta) => Some(meta),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        match (&self.before, current) {
            (None, None) => Ok(()),
            (Some(before), Some(current)) if unchanged_file(before, &current) => Ok(()),
            _ => Err(Error::source_changed(format!(
                "{} changed while preparing output",
                self.path.display()
            ))),
        }
    }

    fn preserve_permissions(&self, file: &File) -> Result<()> {
        if let Some(before) = &self.before {
            file.set_permissions(before.permissions())?;
        }
        Ok(())
    }

    fn open(&self) -> Result<Option<File>> {
        let Some(before) = &self.before else {
            return Ok(None);
        };
        let file =
            File::open(&self.path).with_context(|| format!("opening {}", self.path.display()))?;
        if !unchanged_file(before, &file.metadata()?) {
            return Err(Error::source_changed(format!(
                "{} changed while opening it",
                self.path.display()
            )));
        }
        Ok(Some(file))
    }
}

pub(super) fn open_sidecar(path: &Path) -> Result<Option<File>> {
    Destination::new(path.to_owned())?.open()
}

pub(crate) struct Targets {
    archive: Destination,
    manifest: Destination,
    checksum: Destination,
    propagate_manifest: bool,
    overwrite: bool,
}

impl Targets {
    pub(crate) fn new(path: &Path, overwrite: bool, propagate_manifest: bool) -> Result<Self> {
        check_output(path, overwrite)?;
        let targets = Self {
            archive: Destination::new(path.to_owned())?,
            manifest: Destination::new(manifest_path(path))?,
            checksum: Destination::new(checksum_path(path))?,
            propagate_manifest,
            overwrite,
        };
        if targets.wants_manifest() {
            check_output(&targets.manifest.path, overwrite)?;
        }
        if targets.checksum.before.is_some() {
            check_output(&targets.checksum.path, overwrite)?;
        }
        Ok(targets)
    }

    pub(crate) fn wants_manifest(&self) -> bool {
        self.propagate_manifest || self.manifest.before.is_some()
    }

    /// Whether something in or beside the archive describes it.
    pub(crate) fn has_sidecars(&self) -> bool {
        self.wants_manifest() || self.checksum.before.is_some()
    }

    pub(crate) fn existing_manifest_header(&self) -> Result<Option<Header>> {
        let Some(file) = self.manifest.open()? else {
            return Ok(None);
        };
        let reader = Reader::new(BufReader::new(file))?;
        Ok(Some(reader.header().clone()))
    }

    pub(crate) fn publish(self, staged: StagedRewrite) -> Result<()> {
        let mut sides = Vec::new();
        if self.wants_manifest() {
            let file = staged.manifest.expect("manifest requested during staging");
            self.manifest.preserve_permissions(file.as_file())?;
            file.as_file().sync_all()?;
            sides.push((&self.manifest, file));
        }
        if self.checksum.before.is_some() {
            let file = checksum_file(&self.archive.path, &staged.sha256, Some(&staged.source))?;
            self.checksum.preserve_permissions(file.as_file())?;
            file.as_file().sync_all()?;
            sides.push((&self.checksum, file));
        }
        staged.archive.as_file().sync_all()?;
        let lock = lock_parent(&self.archive.path);
        // Single-file publications can still use rename on filesystems that lack directory locks.
        let _directory = if sides.is_empty() {
            lock.ok()
        } else {
            Some(lock.context("locking archive directory")?)
        };
        self.archive.check()?;
        self.manifest.check()?;
        self.checksum.check()?;
        if sides.is_empty() {
            return publish(staged.archive, &self.archive.path, self.overwrite);
        }
        publish_bundle((&self.archive, staged.archive), sides, self.overwrite)
    }
}

pub(crate) fn lock_parent(path: &Path) -> io::Result<File> {
    let directory = File::open(xc_core::parent_of(path))?;
    // SAFETY: the caller keeps the open descriptor alive through publication and rollback.
    if unsafe { libc::flock(directory.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(directory)
}

/// Capture the destinations before staging a related set of output files.
pub(crate) struct Bundle {
    primary: Destination,
    sides: Vec<Destination>,
    overwrite: bool,
}

impl Bundle {
    pub(crate) fn new<'a>(
        primary: &Path,
        sides: impl IntoIterator<Item = &'a Path>,
        overwrite: bool,
    ) -> Result<Self> {
        let destination = |path: &Path| {
            check_output(path, overwrite)?;
            Destination::new(path.to_owned())
        };
        Ok(Self {
            primary: destination(primary)?,
            sides: sides.into_iter().map(destination).collect::<Result<_>>()?,
            overwrite,
        })
    }

    /// Install sidecars in their destination order, then the primary output.
    pub(crate) fn publish(
        self,
        primary: NamedTempFile,
        sides: Vec<NamedTempFile>,
        check_source: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        assert_eq!(self.sides.len(), sides.len());
        let _directory = lock_parent(&self.primary.path).context("locking output directory")?;
        for target in std::iter::once(&self.primary).chain(&self.sides) {
            target.check()?;
        }
        check_source()?;
        publish_bundle(
            (&self.primary, primary),
            self.sides.iter().zip(sides).collect(),
            self.overwrite,
        )
    }
}

/// Install a new set of related files, installing the primary file last.
pub(crate) fn publish_new_bundle(
    primary: (PathBuf, NamedTempFile),
    sides: Vec<(PathBuf, NamedTempFile)>,
    check_source: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let (path, file) = primary;
    let (targets, files): (Vec<_>, _) = sides.into_iter().unzip();
    Bundle::new(&path, targets.iter().map(PathBuf::as_path), false)?.publish(
        file,
        files,
        check_source,
    )
}

fn publish_bundle(
    archive: (&Destination, NamedTempFile),
    sides: Vec<(&Destination, NamedTempFile)>,
    overwrite: bool,
) -> Result<()> {
    let parent = xc_core::parent_of(&archive.0.path);
    let recovery = tempfile::tempdir_in(parent)?;
    let mut backups = Vec::with_capacity(sides.len());
    for (i, (side, _)) in sides.iter().enumerate() {
        let backup = recovery.path().join(i.to_string());
        backups.push(if side.before.is_some() {
            fs::hard_link(&side.path, &backup)
                .or_else(|_| fs::copy(&side.path, &backup).map(|_| ()))?;
            Some(backup)
        } else {
            None
        });
    }
    let mut installed = Vec::new();
    let result = (|| {
        for ((side, file), backup) in sides.into_iter().zip(backups) {
            let metadata = file.as_file().metadata()?;
            publish(file, &side.path, overwrite)?;
            installed.push((&side.path, backup, metadata));
        }
        archive.0.check()?;
        publish(archive.1, &archive.0.path, overwrite)
    })();
    if let Err(error) = result {
        let mut rollback_error = None;
        for (path, backup, stage) in installed.into_iter().rev() {
            let same_file = fs::symlink_metadata(path).is_ok_and(|meta| {
                meta.is_file()
                    && meta.dev() == stage.dev()
                    && meta.ino() == stage.ino()
                    && meta.len() == stage.len()
                    && meta.modified().ok() == stage.modified().ok()
            });
            if !same_file {
                rollback_error = Some(Error::source_changed(format!(
                    "{} changed before rollback",
                    path.display()
                )));
                continue;
            }
            let restored = match backup {
                Some(backup) => fs::rename(&backup, path),
                None => fs::remove_file(path),
            };
            if let Err(restore) = restored {
                rollback_error =
                    Some(Error::from(restore).context(format!("restoring {}", path.display())));
            }
        }
        if let Some(rollback_error) = rollback_error {
            let kept = recovery.keep();
            return Err(error.context(format!(
                "{rollback_error}; sidecar recovery is in {}",
                kept.display()
            )));
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn an_unmanaged_rewrite_rechecks_for_a_manifest_before_publishing() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("archive.tar");
        let manifest = dir.path().join("archive.tar.manifest");
        fs::write(&archive, b"old archive").unwrap();
        let targets = Targets::new(&archive, true, false).unwrap();
        assert!(!targets.wants_manifest());
        let mut pending_archive = NamedTempFile::new_in(dir.path()).unwrap();
        pending_archive.write_all(b"new archive").unwrap();
        fs::write(&manifest, b"manifest for old archive").unwrap();
        let stage = StagedRewrite {
            archive: pending_archive,
            manifest: None,
            sha256: String::new(),
            count: 0,
            source: fs::metadata(&archive).unwrap(),
        };
        assert!(targets.publish(stage).is_err());
        assert_eq!(fs::read(&archive).unwrap(), b"old archive");
        assert_eq!(fs::read(&manifest).unwrap(), b"manifest for old archive");
    }

    #[test]
    fn an_overwriting_bundle_rejects_a_sidecar_changed_during_staging() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("archive.tar");
        let sums = dir.path().join("SHA256SUMS");
        fs::write(&archive, b"old archive").unwrap();
        let targets = Bundle::new(&archive, [sums.as_path()], true).unwrap();
        let pending_archive = NamedTempFile::new_in(dir.path()).unwrap();
        let pending_sums = NamedTempFile::new_in(dir.path()).unwrap();
        fs::write(&sums, b"sums from a concurrent release").unwrap();

        assert!(
            targets
                .publish(pending_archive, vec![pending_sums], || Ok(()))
                .is_err()
        );
        assert_eq!(fs::read(&archive).unwrap(), b"old archive");
        assert_eq!(fs::read(&sums).unwrap(), b"sums from a concurrent release");
    }

    #[test]
    fn a_failed_archive_rename_rolls_back_installed_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path();
        let archive = parent.join("archive.tar");
        let manifest = parent.join("archive.tar.manifest");
        let checksum = parent.join("archive.tar.sha256");
        fs::write(&archive, b"old archive").unwrap();
        fs::write(&manifest, b"old manifest").unwrap();
        let pending_archive = NamedTempFile::new_in(parent).unwrap();
        fs::remove_file(pending_archive.path()).unwrap();
        let side_targets =
            [&manifest, &checksum].map(|path| Destination::new(path.clone()).unwrap());
        let sidecars = side_targets.iter().map(|target| {
            let mut pending = NamedTempFile::new_in(parent).unwrap();
            pending.write_all(b"new sidecar").unwrap();
            (target, pending)
        });
        assert!(
            publish_bundle(
                (&Destination::new(archive.clone()).unwrap(), pending_archive),
                sidecars.collect(),
                true,
            )
            .is_err()
        );
        assert_eq!(fs::read(&archive).unwrap(), b"old archive");
        assert_eq!(fs::read(&manifest).unwrap(), b"old manifest");
        assert!(!checksum.exists());
    }
}
