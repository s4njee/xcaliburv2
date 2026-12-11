//! The undo log for all-or-nothing extraction. Each record is flushed before
//! its rename. A job either publishes the commit marker or replays the log
//! backwards, including when a prior process stopped mid-extraction.

use crate::error::Context;
use crate::{Error, ErrorKind, Result};
use cap_std::ambient_authority;
use cap_std::fs::{
    Dir, DirBuilder, DirBuilderExt, Metadata, MetadataExt, OpenOptions, OpenOptionsExt,
};
use filetime::FileTime;
use rustix::fs::{FlockOperation, RenameFlags, flock, renameat_with};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

const PREFIX: &str = ".xc-extract-";
const LOG: &str = "undo.jsonl";
const RETIRED_PREFIX: &str = ".xc-extract-done-";
const MAX_RECORD: usize = 128 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
struct Name(Vec<u8>);

impl Name {
    fn new(path: &Path) -> Self {
        Self(path.as_os_str().as_bytes().to_vec())
    }

    fn path(&self) -> &Path {
        Path::new(OsStr::from_bytes(&self.0))
    }

    fn relative(&self) -> io::Result<&Path> {
        let path = self.path();
        if path.as_os_str().is_empty()
            || !path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid recovery path",
            ));
        }
        Ok(path)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
struct Identity {
    dev: u64,
    ino: u64,
}

impl Identity {
    fn read(meta: &Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Header {
    destination: Name,
    stage: Identity,
    root_times: Option<DirectoryTimes>,
    root: Option<Identity>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct DirectoryTimes {
    accessed: (i64, u32),
    modified: (i64, u32),
}

impl DirectoryTimes {
    fn read(metadata: &Metadata) -> Self {
        Self {
            accessed: (metadata.atime(), metadata.atime_nsec() as u32),
            modified: (metadata.mtime(), metadata.mtime_nsec() as u32),
        }
    }

    fn restore(self, file: &File) -> io::Result<()> {
        crate::times::set_file_handle_times(
            file,
            Some(FileTime::from_unix_time(self.accessed.0, self.accessed.1)),
            Some(FileTime::from_unix_time(self.modified.0, self.modified.1)),
        )
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "undo", rename_all = "snake_case")]
enum Undo {
    Installed {
        path: Name,
        slot: Name,
        id: Identity,
        directory: bool,
    },
    Saved {
        path: Name,
        backup: Name,
        id: Identity,
    },
    Checkpoint,
    DirectoryMetadata {
        path: Name,
        id: Identity,
        mode: u32,
        times: DirectoryTimes,
    },
}

pub(super) struct Transaction {
    anchor: Dir,
    stage: Dir,
    /// Hold the directory lock until cleanup has finished.
    _lock: File,
    stage_name: OsString,
    destination: PathBuf,
    log: File,
    undo: Vec<Undo>,
    recorded_metadata: HashSet<(PathBuf, Identity)>,
    slot: u64,
    closed: bool,
    root_times: Option<DirectoryTimes>,
    root_id: Option<Identity>,
    saved_bytes: u64,
}

impl Transaction {
    pub(super) fn begin(destination: &Path) -> Result<Self> {
        let anchor_path = destination
            .ancestors()
            .skip(1)
            .find(|path| path.is_dir())
            .ok_or_else(|| {
                Error::invalid_request(
                    "transactional extraction requires a directory below the filesystem root",
                )
            })?;
        let mut anchor = Dir::open_ambient_dir(anchor_path, ambient_authority())?;
        let parent_dev = anchor.dir_metadata()?.dev();
        let mut anchor_path = anchor_path;
        let mut root_times = None;
        let mut root_id = None;
        // A mount point can be its own destination. Stage inside it rather
        // than trying to publish a rename across its mount boundary.
        if let Ok(root) = Dir::open_ambient_dir(destination, ambient_authority()) {
            let metadata = root.dir_metadata()?;
            root_id = Some(Identity::read(&metadata));
            if metadata.dev() != parent_dev {
                root_times = Some(DirectoryTimes::read(&metadata));
                anchor = root;
                anchor_path = destination;
            }
        }
        let gate = open_directory(&anchor, Path::new("."))?;
        // Serialize the check and creation of new journals under this anchor.
        flock(&gate, FlockOperation::LockExclusive).map_err(io::Error::from)?;
        Self::scan(destination, false)?;
        let directory = tempfile::Builder::new()
            .prefix(PREFIX)
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(anchor_path)?;
        let stage_name = directory
            .path()
            .file_name()
            .expect("staging directory name")
            .to_owned();
        let lock = open_directory(&anchor, Path::new(&stage_name))?;
        flock(&lock, FlockOperation::NonBlockingLockExclusive).map_err(io::Error::from)?;
        let stage = Dir::from_std_file(lock.try_clone()?);
        let mut log = create_new(&stage, LOG)?.into_std();
        write_record(
            &mut log,
            &Header {
                destination: Name::new(destination),
                stage: Identity::read(&stage.dir_metadata()?),
                root_times,
                root: root_id,
            },
        )?;
        let _ = directory.keep();

        let relative = destination
            .strip_prefix(anchor_path)
            .expect("transaction anchor contains destination")
            .to_owned();
        Ok(Self {
            anchor,
            stage,
            _lock: lock,
            stage_name,
            destination: relative,
            log,
            undo: Vec::new(),
            recorded_metadata: HashSet::new(),
            slot: 0,
            closed: false,
            root_times,
            root_id,
            saved_bytes: 0,
        })
    }

    /// Clean up journals for this destination before accepting a reviewed plan.
    pub(super) fn recover(destination: &Path) -> Result<()> {
        Self::scan(destination, true)
    }

    fn scan(destination: &Path, recover: bool) -> Result<()> {
        for path in destination.ancestors() {
            let Ok(anchor) = Dir::open_ambient_dir(path, ambient_authority()) else {
                continue;
            };
            let Ok(entries) = anchor.entries() else {
                continue;
            };
            for entry in entries {
                crate::check_interrupt()?;
                let entry = entry?;
                let name = entry.file_name();
                if !name.as_bytes().starts_with(PREFIX.as_bytes()) || !entry.file_type()?.is_dir() {
                    continue;
                }
                let Ok(stage_fd) = open_directory(&anchor, Path::new(&name)) else {
                    continue;
                };
                let metadata = entry.metadata()?;
                // Ignore other users' private state, and unrelated directories
                // that happen to begin with the staging prefix.
                if metadata.mode() & 0o077 != 0 || metadata.uid() != current_user() {
                    continue;
                }
                let stage = Dir::from_std_file(stage_fd.try_clone()?);
                let mut options = OpenOptions::new();
                options
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
                let Ok(log) = stage.open_with(LOG, &options) else {
                    continue;
                };
                if !log.metadata()?.is_file() {
                    continue;
                }
                let mut header = Vec::new();
                if !read_record(&mut BufReader::new(log), &mut header).unwrap_or(false) {
                    continue;
                }
                let Ok(recorded) = serde_json::from_slice::<Header>(&header) else {
                    continue;
                };
                if recorded.destination.path() != destination
                    || recorded.stage != Identity::read(&stage.dir_metadata()?)
                {
                    continue;
                }
                let retired = name.as_bytes().starts_with(RETIRED_PREFIX.as_bytes());
                if !recover && !retired {
                    return Err(Error::new(
                        ErrorKind::Conflict,
                        "an extraction journal already exists for this destination",
                    ));
                }
                if !recover {
                    continue;
                }
                flock(&stage_fd, FlockOperation::NonBlockingLockExclusive).map_err(|error| {
                    if error == rustix::io::Errno::WOULDBLOCK {
                        Error::new(
                            ErrorKind::Conflict,
                            "another extraction is using this destination",
                        )
                    } else {
                        io::Error::from(error).into()
                    }
                })?;
                if !retired {
                    // Re-read from the beginning with the lock held. A writer
                    // may have added records while its header was inspected.
                    let mut log = stage.open_with(LOG, &options)?;
                    let mut undo = Vec::new();
                    let mut line = Vec::new();
                    let mut reader = BufReader::new(&mut log);
                    let scope = destination.strip_prefix(path).expect("ancestor");
                    let mut root_id = recorded.root;
                    read_record(&mut reader, &mut line)?;
                    while read_record(&mut reader, &mut line)? {
                        let record = serde_json::from_slice::<Undo>(&line)
                            .map_err(io::Error::other)
                            .context("reading extraction recovery journal")?;
                        if matches!(record, Undo::Checkpoint) {
                            undo.clear();
                        } else {
                            if let Undo::Installed {
                                path,
                                id,
                                directory: true,
                                ..
                            } = &record
                                && path.path() == scope
                                && root_id.is_none()
                            {
                                root_id = Some(*id);
                            }
                            undo.push(record);
                        }
                    }
                    verify_destination(&anchor, scope, root_id, recorded.root.is_none())?;
                    for operation in undo.iter().rev() {
                        undo_one(&anchor, scope, &name, operation)
                            .context("recovering interrupted extraction")?;
                    }
                    clear_retired(&anchor, &retire(&anchor, &name)?)?;
                    if let Some(times) = recorded.root_times {
                        times.restore(&open_directory(&anchor, Path::new("."))?)?;
                    }
                    continue;
                }
                match clear_retired(&anchor, &name) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(())
    }

    pub(super) fn create_destination(&mut self) -> Result<()> {
        self.parents(&self.destination.clone())?;
        let actual = directory_id(&self.anchor, &self.destination)?;
        if self.root_id.is_some() && actual != self.root_id {
            return Err(destination_changed());
        }
        self.root_id = actual;
        Ok(())
    }

    pub(super) fn create_parents(&mut self, path: &Path) -> Result<()> {
        self.check_destination()?;
        self.parents(&self.path(path)?)
    }

    fn parents(&mut self, path: &Path) -> Result<()> {
        let mut prefix = PathBuf::new();
        for part in path.components() {
            crate::check_interrupt()?;
            prefix.push(part);
            self.ensure_directory(&prefix)?;
        }
        Ok(())
    }

    pub(super) fn create_directory(&mut self, path: &Path) -> Result<bool> {
        self.check_destination()?;
        let path = self.path(path)?;
        if path.as_os_str().is_empty() {
            Ok(true)
        } else {
            self.ensure_directory(&path)
        }
    }

    fn ensure_directory(&mut self, path: &Path) -> Result<bool> {
        let (parent, leaf) = parent(&self.anchor, path)?;
        match stat(&parent, leaf)? {
            Some(meta) if meta.is_dir() => Ok(true),
            Some(_) => Err(io::Error::from(io::ErrorKind::AlreadyExists).into()),
            None => {
                let slot = self.next_slot();
                let mut builder = DirBuilder::new();
                builder.mode(0o777);
                self.stage.create_dir_with(&slot, &builder)?;
                self.publish(&slot, path)?;
                Ok(false)
            }
        }
    }

    pub(super) fn stage_file(&mut self, mode: u32, size: u64) -> Result<(OsString, File)> {
        self.temporary_space(size)?;
        let slot = self.next_slot();
        let mut options = OpenOptions::new();
        options.write(true).create_new(true).mode(mode);
        let file = self.stage.open_with(&slot, &options)?.into_std();
        Ok((slot, file))
    }

    pub(super) fn publish_file(&mut self, slot: &OsStr, path: &Path) -> Result<()> {
        self.check_destination()?;
        self.publish(slot, &self.path(path)?)
    }

    pub(super) fn publish_symlink(&mut self, target: &Path, path: &Path) -> Result<()> {
        let slot = self.next_slot();
        self.stage.symlink_contents(target, &slot)?;
        self.publish_file(&slot, path)
    }

    pub(super) fn publish_hardlink(&mut self, target: &Path, path: &Path) -> Result<()> {
        let target = self.path(target)?;
        let (parent, leaf) = parent(&self.anchor, &target)?;
        let slot = self.next_slot();
        parent.hard_link(leaf, &self.stage, &slot)?;
        self.publish_file(&slot, path)
    }

    fn publish(&mut self, slot: &OsStr, path: &Path) -> Result<()> {
        self.record_parent_metadata(path)?;
        let (parent, leaf) = parent(&self.anchor, path)?;
        let meta = self.stage.symlink_metadata(slot)?;
        self.record(Undo::Installed {
            path: Name::new(path),
            slot: Name::new(&PathBuf::from(&self.stage_name).join(slot)),
            id: Identity::read(&meta),
            directory: meta.is_dir(),
        })?;
        rename_exclusive(&self.stage, Path::new(slot), &parent, leaf)?;
        Ok(())
    }

    pub(super) fn save(&mut self, path: &Path, directory: bool) -> Result<()> {
        let path = self.path(path)?;
        let (parent, leaf) = parent(&self.anchor, &path)?;
        self.check_destination()?;
        let Some(meta) = stat(&parent, leaf)? else {
            return Ok(());
        };
        let bytes = if meta.is_file() { meta.len() } else { 0 };
        self.temporary_space(bytes)?;
        if directory && parent.read_dir(leaf)?.next().transpose()?.is_some() {
            return Err(io::Error::from(io::ErrorKind::DirectoryNotEmpty).into());
        }
        self.record_parent_metadata(&path)?;
        let slot = self.next_slot();
        let backup = PathBuf::from(&self.stage_name).join(&slot);
        self.record(Undo::Saved {
            path: Name::new(&path),
            backup: Name::new(&backup),
            id: Identity::read(&meta),
        })?;
        rename_exclusive(&parent, leaf, &self.stage, Path::new(&slot))?;
        self.saved_bytes = self.saved_bytes.saturating_add(bytes);
        if directory && self.stage.read_dir(&slot)?.next().transpose()?.is_some() {
            return Err(io::Error::from(io::ErrorKind::DirectoryNotEmpty).into());
        }
        Ok(())
    }

    pub(super) fn record_backup(&mut self, path: &Path, backup: &Path) -> Result<()> {
        self.check_destination()?;
        let path = self.path(path)?;
        let backup = self.path(backup)?;
        self.record_parent_metadata(&path)?;
        let (parent, leaf) = parent(&self.anchor, &path)?;
        let meta = parent.symlink_metadata(leaf)?;
        self.record(Undo::Saved {
            path: Name::new(&path),
            backup: Name::new(&backup),
            id: Identity::read(&meta),
        })
    }

    pub(super) fn record_directory(&mut self, path: &Path) -> Result<()> {
        self.check_destination()?;
        let path = self.path(path)?;
        if path.as_os_str().is_empty() {
            Ok(())
        } else {
            self.record_directory_at(&path, true)
        }
    }

    fn record_parent_metadata(&mut self, path: &Path) -> Result<()> {
        let parent = crate::parent_of(path);
        if parent == Path::new(".") {
            return Ok(());
        }
        self.record_directory_at(parent, false)
    }

    fn record_directory_at(&mut self, path: &Path, before_mode_change: bool) -> Result<()> {
        let (parent, leaf) = parent(&self.anchor, path)?;
        let metadata = parent.symlink_metadata(leaf)?;
        let id = Identity::read(&metadata);
        if !before_mode_change && !self.recorded_metadata.insert((path.to_owned(), id)) {
            return Ok(());
        }
        self.record(Undo::DirectoryMetadata {
            path: Name::new(path),
            id,
            mode: metadata.mode() & 0o7777,
            times: DirectoryTimes::read(&metadata),
        })
    }

    fn path(&self, path: &Path) -> Result<PathBuf> {
        let relative = super::stripped(path, 0)?.unwrap_or_default();
        if relative.as_os_str().is_empty() {
            Ok(self.destination.clone())
        } else {
            Ok(self.destination.join(relative))
        }
    }

    fn next_slot(&mut self) -> OsString {
        self.slot += 1;
        format!("entry-{}", self.slot).into()
    }

    fn record(&mut self, undo: Undo) -> Result<()> {
        write_record(&mut self.log, &undo)?;
        self.undo.push(undo);
        Ok(())
    }

    pub(super) fn commit(&mut self) -> Result<()> {
        crate::check_interrupt()?;
        self.check_destination()?;
        let retired = retire(&self.anchor, &self.stage_name)?;
        self.closed = true;
        // Renaming the stage committed the job. Recovery can finish cleanup.
        let _ = clear_retired(&self.anchor, &retired);
        Ok(())
    }

    pub(super) fn abort(mut self) -> Result<()> {
        self.rollback()
    }

    fn rollback(&mut self) -> Result<()> {
        self.closed = true;
        if self.root_id.is_some() {
            self.check_destination()?;
        }
        for operation in self.undo.iter().rev() {
            undo_one(&self.anchor, &self.destination, &self.stage_name, operation)?;
        }
        clear_retired(&self.anchor, &retire(&self.anchor, &self.stage_name)?)?;
        if let Some(times) = self.root_times {
            times.restore(&open_directory(&self.anchor, Path::new("."))?)?;
        }
        Ok(())
    }

    pub(super) fn checkpoint(&mut self) -> Result<()> {
        crate::check_interrupt()?;
        self.check_destination()?;
        write_record(&mut self.log, &Undo::Checkpoint)?;
        self.undo.clear();
        self.recorded_metadata.clear();
        self.saved_bytes = 0;
        for entry in self.stage.entries()? {
            let entry = entry?;
            if entry.file_name() == LOG {
                continue;
            }
            if entry.file_type()?.is_dir() {
                self.stage.remove_dir_all(entry.file_name())?;
            } else {
                self.stage.remove_file(entry.file_name())?;
            }
        }
        Ok(())
    }

    pub(super) fn rollback_member(&mut self) -> Result<()> {
        self.check_destination()?;
        for operation in self.undo.iter().rev() {
            undo_one(&self.anchor, &self.destination, &self.stage_name, operation)?;
        }
        self.checkpoint()
    }

    fn check_destination(&self) -> Result<()> {
        verify_destination(&self.anchor, &self.destination, self.root_id, false)
    }

    fn temporary_space(&self, additional: u64) -> Result<()> {
        if let Some(limits) = crate::limits::active() {
            crate::limits::check(
                self.saved_bytes.saturating_add(additional),
                limits.temporary_bytes,
                "temporary bytes",
            )?;
        }
        Ok(())
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        if !self.closed {
            // Leave the journal if rollback encounters another writer or
            // an I/O failure. The next run can retry the same records.
            let _ = self.rollback();
        }
    }
}

fn write_record(log: &mut File, record: &impl Serialize) -> Result<()> {
    let mut data = serde_json::to_vec(record)
        .map_err(io::Error::other)
        .context("encoding extraction recovery journal")?;
    data.push(b'\n');
    if data.len() > MAX_RECORD {
        return Err(Error::invalid_request(
            "extraction journal record is too large",
        ));
    }
    log.write_all(&data)
        .context("writing extraction recovery journal")
}

fn read_record(reader: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<bool> {
    line.clear();
    reader.take(MAX_RECORD as u64).read_until(b'\n', line)?;
    if line.ends_with(b"\n") {
        return Ok(true);
    }
    if line.len() == MAX_RECORD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "extraction journal record is too large",
        ));
    }
    // A process may have stopped while appending the last record. It could
    // not have started that record's rename.
    Ok(false)
}

fn undo_one(anchor: &Dir, scope: &Path, staging: &OsStr, undo: &Undo) -> io::Result<()> {
    fn approved<'a>(scope: &Path, name: &'a Name) -> io::Result<&'a Path> {
        let path = name.relative()?;
        if path.starts_with(scope) || scope.starts_with(path) {
            Ok(path)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "journal entry is outside its extraction directory",
            ))
        }
    }

    match undo {
        Undo::Checkpoint => {}
        Undo::Installed {
            path,
            slot,
            id,
            directory,
        } => {
            let path = approved(scope, path)?;
            let slot = slot.relative()?;
            if slot.parent() != Some(Path::new(staging)) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid staging slot",
                ));
            }
            let (stage, name) = parent(anchor, slot)?;
            if stat(&stage, name)?.is_some() {
                // The exclusive rename failed or never started.
                return Ok(());
            }
            let Some((parent, leaf)) = existing_parent(anchor, path)? else {
                return Ok(());
            };
            if stat(&parent, leaf)?.is_some_and(|meta| Identity::read(&meta) == *id) {
                if *directory {
                    parent.remove_dir(leaf)?;
                } else {
                    parent.remove_file(leaf)?;
                }
            }
        }
        Undo::Saved { path, backup, id } => {
            let path = approved(scope, path)?;
            let backup = backup.relative()?;
            if backup.parent() != Some(Path::new(staging))
                && (backup.parent() != path.parent() || !backup.starts_with(scope))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid recovery backup path",
                ));
            }
            let Some((saved, from)) = existing_parent(anchor, backup)? else {
                return Ok(());
            };
            if stat(&saved, from)?.is_some_and(|meta| Identity::read(&meta) == *id) {
                let (parent, to) = parent(anchor, path)?;
                rename_exclusive(&saved, from, &parent, to)?;
            }
        }
        Undo::DirectoryMetadata {
            path,
            id,
            mode,
            times,
        } => {
            let Some((parent, leaf)) = existing_parent(anchor, approved(scope, path)?)? else {
                return Ok(());
            };
            if stat(&parent, leaf)?.is_some_and(|meta| Identity::read(&meta) == *id) {
                let dir = open_directory(&parent, leaf)?;
                dir.set_permissions(fs::Permissions::from_mode(*mode))?;
                times.restore(&dir)?;
            }
        }
    }
    Ok(())
}

fn stat(dir: &Dir, path: &Path) -> io::Result<Option<Metadata>> {
    match dir.symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn directory_id(anchor: &Dir, path: &Path) -> io::Result<Option<Identity>> {
    if path.as_os_str().is_empty() {
        return anchor
            .dir_metadata()
            .map(|metadata| Some(Identity::read(&metadata)));
    }
    let Some((parent, leaf)) = existing_parent(anchor, path)? else {
        return Ok(None);
    };
    stat(&parent, leaf).map(|metadata| {
        metadata
            .filter(Metadata::is_dir)
            .map(|meta| Identity::read(&meta))
    })
}

fn verify_destination(
    anchor: &Dir,
    path: &Path,
    expected: Option<Identity>,
    allow_missing: bool,
) -> Result<()> {
    let actual = directory_id(anchor, path)?;
    if actual != expected && !(actual.is_none() && allow_missing) {
        return Err(destination_changed());
    }
    Ok(())
}

fn destination_changed() -> Error {
    Error::new(
        ErrorKind::Conflict,
        "destination directory changed during extraction",
    )
}

fn parent<'a>(anchor: &Dir, path: &'a Path) -> io::Result<(Dir, &'a Path)> {
    let leaf = path
        .file_name()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut dir = anchor.try_clone()?;
    for part in crate::parent_of(path).components() {
        if let Component::Normal(name) = part {
            dir = Dir::from_std_file(open_directory(&dir, Path::new(name))?);
        }
    }
    Ok((dir, Path::new(leaf)))
}

fn existing_parent<'a>(anchor: &Dir, path: &'a Path) -> io::Result<Option<(Dir, &'a Path)>> {
    match parent(anchor, path) {
        Ok(parent) => Ok(Some(parent)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn open_directory(root: &Dir, path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK);
    root.open_with(path, &options)
        .map(cap_std::fs::File::into_std)
}

fn rename_exclusive(from: &Dir, leaf: &Path, to: &Dir, destination: &Path) -> io::Result<()> {
    renameat_with(from, leaf, to, destination, RenameFlags::NOREPLACE).map_err(io::Error::from)
}

fn current_user() -> u32 {
    // SAFETY: geteuid takes no arguments and reads the process credentials.
    unsafe { libc::geteuid() }
}

fn create_new(dir: &Dir, path: &str) -> io::Result<cap_std::fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    dir.open_with(path, &options)
}

fn retire(anchor: &Dir, name: &OsStr) -> io::Result<OsString> {
    let suffix = name
        .as_bytes()
        .strip_prefix(PREFIX.as_bytes())
        .expect("active stage name");
    let mut retired = OsString::from(RETIRED_PREFIX);
    retired.push(OsStr::from_bytes(suffix));
    rename_exclusive(anchor, Path::new(name), anchor, Path::new(&retired))?;
    Ok(retired)
}

fn clear_retired(anchor: &Dir, name: &OsStr) -> io::Result<()> {
    let stage = Dir::from_std_file(open_directory(anchor, Path::new(name))?);
    for entry in stage.entries()? {
        let entry = entry?;
        let leaf = entry.file_name();
        if leaf == LOG {
            continue;
        }
        if entry.file_type()?.is_dir() {
            stage.remove_dir_all(leaf)?;
        } else {
            stage.remove_file(leaf)?;
        }
    }
    if stat(&stage, Path::new(LOG))?.is_some() {
        stage.remove_file(LOG)?;
    }
    anchor.remove_dir(name)
}
