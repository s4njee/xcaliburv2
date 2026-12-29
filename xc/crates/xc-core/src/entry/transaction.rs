//! The undo log for all-or-nothing extraction. Each record is flushed before
//! its rename. A job either publishes the commit marker or replays the log
//! backwards, including when a prior process stopped mid-extraction.

use crate::error::Context;
use crate::manifest::ExtractionDigest;
#[cfg(windows)]
use crate::platform::{self, MetadataExt};
use crate::{Error, ErrorKind, Result};
use cap_std::ambient_authority;
use cap_std::fs::{Dir, Metadata, OpenOptions};
#[cfg(unix)]
use cap_std::fs::{DirBuilder, DirBuilderExt, MetadataExt, OpenOptionsExt};
use filetime::FileTime;
#[cfg(unix)]
use rustix::fs::{FlockOperation, RenameFlags, flock, renameat_with};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
#[cfg(unix)]
use std::fs;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
#[cfg(windows)]
use std::io::{Seek, SeekFrom};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

const PREFIX: &str = ".xc-extract-";
const LOG: &str = "undo.jsonl";
#[cfg(windows)]
const LOCK: &str = "undo.lock";
const RETIRED_PREFIX: &str = ".xc-extract-done-";
const MAX_RECORD: usize = 128 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
struct Name(#[serde(with = "path_bytes")] PathBuf);

mod path_bytes {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::path::{Path, PathBuf};

    pub(super) fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        #[cfg(unix)]
        {
            path.as_os_str().as_encoded_bytes().serialize(serializer)
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            path.as_os_str()
                .encode_wide()
                .collect::<Vec<_>>()
                .serialize(serializer)
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<PathBuf, D::Error> {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            Vec::deserialize(deserializer).map(|bytes| std::ffi::OsString::from_vec(bytes).into())
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            Vec::deserialize(deserializer).map(|wide| std::ffi::OsString::from_wide(&wide).into())
        }
    }
}

impl Name {
    fn new(path: &Path) -> Self {
        Self(path.to_owned())
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn relative(&self) -> io::Result<&Path> {
        let path = self.path();
        if path.as_os_str().is_empty()
            || !path
                .components()
                .all(|part| matches!(part, Component::Normal(name) if super::safe_component(name)))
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
    /// The new file and the one it replaces trade places.
    Swapped {
        path: Name,
        slot: Name,
        old: Identity,
        new: Identity,
    },
    Checkpoint,
    #[cfg(windows)]
    Retired,
    /// The tree in the stage is complete, and is being moved to the destination. From here on a
    /// killed extraction is finished and not undone.
    Publish {
        replace: bool,
    },
    DirectoryMetadata {
        path: Name,
        id: Identity,
        mode: u32,
        times: DirectoryTimes,
    },
}

/// What to do about another extraction's journal for the same destination.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Found {
    Refuse,
    /// Undo it, or fail if that extraction is still running.
    Recover,
    /// Undo it, unless that extraction is still running.
    RecoverIdle,
}

/// The folder in the stage that stands in for an empty destination.
const TREE: &str = "tree";

/// What was moved from the tree: the folder that it came from, the one that it went to, its name,
/// and whether it traded places with something.
type Moved = (Dir, Dir, PathBuf, bool);

#[cfg(unix)]
struct PendingStage(tempfile::TempDir);

#[cfg(unix)]
impl PendingStage {
    fn name(&self) -> &OsStr {
        self.0.path().file_name().expect("staging directory name")
    }

    fn keep(self) {
        let _ = self.0.keep();
    }
}

#[cfg(unix)]
fn create_stage(path: &Path, _: &Dir) -> io::Result<PendingStage> {
    tempfile::Builder::new()
        .prefix(PREFIX)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(path)
        .map(PendingStage)
}

#[cfg(windows)]
struct PendingStage<'a> {
    anchor: &'a Dir,
    name: OsString,
    keep: bool,
}

#[cfg(windows)]
impl PendingStage<'_> {
    fn name(&self) -> &OsStr {
        &self.name
    }

    fn keep(mut self) {
        self.keep = true;
    }
}

#[cfg(windows)]
impl Drop for PendingStage<'_> {
    fn drop(&mut self) {
        if !self.keep {
            let _ = clear_retired(self.anchor, &self.name);
        }
    }
}

#[cfg(windows)]
fn create_stage<'a>(_: &Path, anchor: &'a Dir) -> io::Result<PendingStage<'a>> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        crate::check_interrupt()?;
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = OsString::from(format!(
            "{PREFIX}{}-{time:x}-{sequence:x}",
            std::process::id()
        ));
        match platform::create_private_directory(anchor, &name) {
            Ok(()) => {
                return Ok(PendingStage {
                    anchor,
                    name,
                    keep: false,
                });
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}

#[cfg(unix)]
fn private_stage(file: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    Ok(metadata.mode() & 0o077 == 0 && metadata.uid() == current_user())
}

#[cfg(windows)]
fn private_stage(file: &File) -> io::Result<bool> {
    platform::is_private_directory(file)
}

#[cfg(unix)]
fn lock_gate(anchor: &Dir) -> io::Result<File> {
    let gate = open_directory(anchor, Path::new("."))?;
    flock(&gate, FlockOperation::LockExclusive).map_err(io::Error::from)?;
    Ok(gate)
}

#[cfg(windows)]
struct Gate(std::os::windows::io::OwnedHandle);

#[cfg(windows)]
impl Drop for Gate {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: the mutex was acquired on this thread and its owned handle remains live.
        unsafe { windows_sys::Win32::System::Threading::ReleaseMutex(self.0.as_raw_handle()) };
    }
}

#[cfg(windows)]
fn lock_gate(anchor: &Dir) -> io::Result<Gate> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{CreateMutexW, WaitForSingleObject},
    };
    let id = Identity::read(&anchor.dir_metadata()?);
    let mut name: Vec<_> = format!("Local\\xcalibur.xc.extract.{:x}.{:x}", id.dev, id.ino)
        .encode_utf16()
        .collect();
    name.push(0);
    // SAFETY: the name is NUL terminated, and a null attributes pointer selects default security.
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful CreateMutexW returns an owned handle.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    loop {
        crate::check_interrupt()?;
        // SAFETY: handle belongs to this thread while waiting.
        match unsafe { WaitForSingleObject(handle.as_raw_handle(), 100) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => return Ok(Gate(handle)),
            WAIT_TIMEOUT => continue,
            _ => return Err(io::Error::last_os_error()),
        }
    }
}

#[cfg(unix)]
fn open_stage_lock(_: &Dir, directory: &File, _: bool) -> io::Result<File> {
    directory.try_clone()
}

#[cfg(windows)]
fn open_stage_lock(stage: &Dir, _: &File, create: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(create);
    platform::no_follow(&mut options, false);
    let file = stage.open_with(LOCK, &options)?.into_std();
    platform::plain_file(&file, false)?;
    Ok(file)
}

#[cfg(unix)]
fn try_lock_stage(lock: &File) -> io::Result<()> {
    flock(lock, FlockOperation::NonBlockingLockExclusive).map_err(io::Error::from)
}

#[cfg(windows)]
fn try_lock_stage(lock: &File) -> io::Result<()> {
    lock.try_lock().map_err(|error| match error {
        std::fs::TryLockError::WouldBlock => io::ErrorKind::WouldBlock.into(),
        std::fs::TryLockError::Error(error) => error,
    })
}

pub(super) struct Transaction {
    anchor: Dir,
    anchor_path: PathBuf,
    stage: Dir,
    /// Hold the directory lock until cleanup has finished.
    lock: Option<File>,
    stage_name: OsString,
    destination: PathBuf,
    log: Option<File>,
    undo: Vec<Undo>,
    recorded_metadata: HashSet<(PathBuf, Identity)>,
    slot: u64,
    closed: bool,
    root_times: Option<DirectoryTimes>,
    root_id: Option<Identity>,
    #[cfg(windows)]
    archive: Option<(u64, u64)>,
    /// The folder of the last entry, reached through the checked destination, and its path from
    /// the anchor. Opening every folder on the way again took most of the time with small files.
    parent: Option<(PathBuf, Arc<Dir>)>,
    /// The folder whose times were recorded last.
    last_recorded: Option<Identity>,
}

impl Transaction {
    /// Begin where other extractions may be at work in the same place, as when a script unpacks
    /// several archives at once. First undo what a killed one left. `None` when this destination
    /// cannot hold a journal that a later run could trust.
    pub(super) fn begin_shared(destination: &Path) -> Result<Option<Self>> {
        // Stage inside the destination. Its parent can belong to someone else, or be another mount.
        let Some(anchor_path) = destination.ancestors().find(|path| path.is_dir()) else {
            return Ok(None);
        };
        let anchor = Dir::open_ambient_dir(anchor_path, ambient_authority())?;
        let (mut root_times, mut root_id) = (None, None);
        if anchor_path == destination {
            let metadata = anchor.dir_metadata()?;
            root_times = Some(DirectoryTimes::read(&metadata));
            root_id = Some(Identity::read(&metadata));
        }
        let _gate = match lock_gate(&anchor) {
            Ok(gate) => gate,
            Err(error) if no_journal(&error) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        Self::scan(destination, Found::RecoverIdle)?;
        // Undoing a killed run also restored the times.
        if let Some(times) = &mut root_times {
            *times = DirectoryTimes::read(&anchor.dir_metadata()?);
        }
        match Self::open(destination, anchor_path, anchor, root_times, root_id) {
            Ok(transaction) => Ok(Some(transaction)),
            Err(error) if error.downcast_ref::<io::Error>().is_some_and(no_journal) => Ok(None),
            Err(error) => Err(error),
        }
    }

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
        // Serialize the check and creation of new journals under this anchor.
        let _gate = lock_gate(&anchor)?;
        Self::scan(destination, Found::Refuse)?;
        Self::open(destination, anchor_path, anchor, root_times, root_id)
    }

    /// Create the staging folder and its journal. The caller holds the gate.
    fn open(
        destination: &Path,
        anchor_path: &Path,
        anchor: Dir,
        root_times: Option<DirectoryTimes>,
        root_id: Option<Identity>,
    ) -> Result<Self> {
        let pending = create_stage(anchor_path, &anchor)?;
        let stage_name = pending.name().to_owned();
        let stage_fd = open_directory(&anchor, Path::new(&stage_name))?;
        if !lasting_identities(&stage_fd)? || !private_stage(&stage_fd)? {
            return Err(io::Error::from(io::ErrorKind::Unsupported).into());
        }
        let stage = Dir::from_std_file(stage_fd.try_clone()?);
        let lock = open_stage_lock(&stage, &stage_fd, true)?;
        try_lock_stage(&lock)?;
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
        pending.keep();

        let relative = destination
            .strip_prefix(anchor_path)
            .expect("transaction anchor contains destination")
            .to_owned();
        Ok(Self {
            anchor,
            anchor_path: anchor_path.to_owned(),
            stage,
            lock: Some(lock),
            stage_name,
            destination: relative,
            log: Some(log),
            undo: Vec::new(),
            recorded_metadata: HashSet::new(),
            slot: 0,
            closed: false,
            root_times,
            root_id,
            #[cfg(windows)]
            archive: None,
            parent: None,
            last_recorded: None,
        })
    }

    /// Undo what killed extractions left, and nothing of one that is at work.
    pub(super) fn recover_idle(destination: &Path) -> Result<()> {
        // One that is beginning holds the gate until its journal can be told from a dead one.
        let anchor = destination
            .ancestors()
            .find(|path| path.is_dir())
            .and_then(|path| Dir::open_ambient_dir(path, ambient_authority()).ok());
        let _gate = match anchor.as_ref().map(lock_gate).transpose() {
            Ok(gate) => gate,
            Err(error) if no_journal(&error) => None,
            Err(error) => return Err(error.into()),
        };
        Self::scan(destination, Found::RecoverIdle)
    }

    /// Clean up journals for this destination before accepting a reviewed plan.
    pub(super) fn recover(destination: &Path) -> Result<()> {
        Self::scan(destination, Found::Recover)
    }

    fn scan(destination: &Path, found: Found) -> Result<()> {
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
                if !name.as_encoded_bytes().starts_with(PREFIX.as_bytes()) {
                    continue;
                }
                // Another extraction can remove its own at any time.
                let Some(_) = present(entry.metadata())?.filter(|entry| entry.is_dir()) else {
                    continue;
                };
                let Ok(stage_fd) = open_directory(&anchor, Path::new(&name)) else {
                    continue;
                };
                // Ignore other users' private state, and unrelated directories
                // that happen to begin with the staging prefix.
                if !private_stage(&stage_fd).unwrap_or(false) {
                    continue;
                }
                let stage = Dir::from_std_file(stage_fd.try_clone()?);
                let mut options = OpenOptions::new();
                options.read(true);
                #[cfg(unix)]
                options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
                #[cfg(windows)]
                platform::no_follow(&mut options, false);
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
                let retired = name
                    .as_encoded_bytes()
                    .starts_with(RETIRED_PREFIX.as_bytes());
                #[cfg(unix)]
                if found == Found::Refuse && !retired {
                    return Err(Error::new(
                        ErrorKind::Conflict,
                        "an extraction journal already exists for this destination",
                    ));
                }
                #[cfg(unix)]
                if found == Found::Refuse {
                    continue;
                }
                let lock = match open_stage_lock(&stage, &stage_fd, false) {
                    Ok(lock) => lock,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error).context("opening the extraction journal lock"),
                };
                if let Err(error) = try_lock_stage(&lock) {
                    if error.kind() != io::ErrorKind::WouldBlock {
                        return Err(error.into());
                    }
                    if found == Found::RecoverIdle {
                        continue;
                    }
                    return Err(Error::new(
                        ErrorKind::Conflict,
                        "another extraction is using this destination",
                    ));
                }
                // It can have finished since this found its journal, and is gone then.
                if directory_id(&anchor, Path::new(&name))? != Some(recorded.stage) {
                    continue;
                }
                if !retired {
                    // Re-read from the beginning with the lock held. A writer
                    // may have added records while its header was inspected.
                    #[cfg(unix)]
                    let mut log = stage.open_with(LOG, &options)?.into_std();
                    #[cfg(windows)]
                    let mut log = {
                        options.write(true);
                        stage
                            .open_with(LOG, &options)
                            .context("opening the extraction recovery log")?
                            .into_std()
                    };
                    let mut undo = Vec::new();
                    let mut line = Vec::new();
                    let mut reader = BufReader::new(&mut log);
                    let scope = destination.strip_prefix(path).expect("ancestor");
                    let mut root_id = recorded.root;
                    let mut publish = None;
                    #[cfg(windows)]
                    let mut marked_retired = false;
                    read_record(&mut reader, &mut line)?;
                    #[cfg(windows)]
                    let mut journal_end = line.len() as u64;
                    while read_record(&mut reader, &mut line)? {
                        let record = serde_json::from_slice::<Undo>(&line)
                            .map_err(io::Error::other)
                            .context("reading extraction recovery journal")?;
                        #[cfg(windows)]
                        {
                            journal_end += line.len() as u64;
                            if matches!(record, Undo::Retired) {
                                marked_retired = true;
                                break;
                            }
                        }
                        if let Undo::Publish { replace } = record {
                            publish = Some(replace);
                        } else if matches!(record, Undo::Checkpoint) {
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
                    #[cfg(windows)]
                    {
                        if marked_retired {
                            drop(log);
                            drop(lock);
                            clear_retired(&anchor, &name)?;
                            continue;
                        }
                        if found == Found::Refuse {
                            return Err(Error::new(
                                ErrorKind::Conflict,
                                "an extraction journal already exists for this destination",
                            ));
                        }
                        // A stopped writer may have left a partial final record. It did not
                        // start the corresponding rename. Leave only the usable records before
                        // writing the retirement marker.
                        log.set_len(journal_end)
                            .context("trimming the extraction journal")?;
                        log.seek(SeekFrom::Start(journal_end))
                            .context("seeking to the end of the extraction journal")?;
                    }
                    verify_destination(&anchor, scope, root_id, recorded.root.is_none())?;
                    if let Some(replace) = publish {
                        publish_tree(&anchor, scope, &stage, replace, &mut Vec::new())
                            .context("finishing an interrupted extraction")?;
                        let retired = retire(&anchor, &name, &mut log)
                            .context("retiring the extraction journal")?;
                        drop(log);
                        #[cfg(windows)]
                        drop(lock);
                        clear_retired(&anchor, &retired)?;
                        continue;
                    }
                    for operation in undo.iter().rev() {
                        undo_one(&anchor, scope, &name, operation)
                            .context("recovering interrupted extraction")?;
                    }
                    let retired = retire(&anchor, &name, &mut log)
                        .context("retiring the extraction journal")?;
                    drop(log);
                    #[cfg(windows)]
                    drop(lock);
                    clear_retired(&anchor, &retired)
                        .context("cleaning the extraction staging directory")?;
                    if let Some(times) = recorded.root_times {
                        times
                            .restore(&open_directory(&anchor, Path::new("."))?)
                            .context("restoring extraction folder times during recovery")?;
                    }
                    continue;
                }
                #[cfg(windows)]
                drop(lock);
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

    /// A folder in the stage to extract to, when there is nothing yet in the destination. It costs
    /// one move at the end for each entry at the top, and none for each file.
    pub(super) fn stage_tree(&self) -> Result<Option<Dir>> {
        let destination = if self.destination.as_os_str().is_empty() {
            self.anchor.try_clone()?
        } else {
            let (parent, leaf) = parent(&self.anchor, &self.destination)?;
            Dir::from_std_file(open_directory(&parent, leaf)?)
        };
        for entry in destination.entries()? {
            // Another extraction to the same place has its own.
            if !entry?
                .file_name()
                .as_encoded_bytes()
                .starts_with(b".xc-extract-")
            {
                return Ok(None);
            }
        }
        #[cfg(unix)]
        self.stage.create_dir(TREE)?;
        #[cfg(windows)]
        platform::create_relative_directory(&self.stage, Path::new(TREE))?;
        let tree = open_directory(&self.stage, Path::new(TREE))?;
        // What is made in it gets the group that it would have got in the destination.
        #[cfg(unix)]
        let meta = destination.dir_metadata()?;
        self.inherit_group(
            OsStr::new(TREE),
            &self.stage.symlink_metadata(TREE)?,
            &destination,
        )?;
        #[cfg(unix)]
        tree.set_permissions(fs::Permissions::from_mode(0o700 | meta.mode() & 0o2000))?;
        Ok(Some(Dir::from_std_file(tree)))
    }

    /// Move the tree to the destination. With `replace`, take the place of files that appeared
    /// there in the meantime.
    pub(super) fn publish_tree(&mut self, replace: bool) -> Result<()> {
        crate::check_interrupt()?;
        self.check_destination()?;
        self.record(Undo::Publish { replace })?;
        self.undo.pop();
        let mut moved = Vec::new();
        let result = publish_tree(
            &self.anchor,
            &self.destination,
            &self.stage,
            replace,
            &mut moved,
        );
        if let Err(error) = result {
            // Nothing of it was there for long. Take it back.
            for (from, to, name, swapped) in moved.iter().rev() {
                move_entry(to, from, name, *swapped)
                    .with_context(|| format!("rolling back extraction after {error}"))?;
            }
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn create_parents(&mut self, path: &Path) -> Result<()> {
        let path = self.path(path)?;
        if self.parent.as_ref().is_some_and(|(last, _)| *last == path) {
            return Ok(());
        }
        self.check_destination()?;
        self.parents(&path)
    }

    /// The folder that holds `path`, which starts at the anchor, and the last part of `path`.
    fn parent<'a>(&mut self, path: &'a Path) -> Result<(Arc<Dir>, &'a Path)> {
        let leaf = path
            .file_name()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let folder = crate::parent_of(path);
        if let Some((last, dir)) = &self.parent
            && last == folder
        {
            return Ok((dir.clone(), Path::new(leaf)));
        }
        // The destination itself is still being made when it has no identity yet.
        if self.root_id.is_some() {
            self.check_destination()?;
        }
        let dir = Arc::new(parent(&self.anchor, path)?.0);
        self.parent = Some((folder.to_owned(), dir.clone()));
        Ok((dir, Path::new(leaf)))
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
        let (parent, leaf) = self.parent(path)?;
        match stat(&parent, leaf)? {
            Some(meta) if meta.is_dir() => Ok(true),
            Some(_) => Err(io::Error::from(io::ErrorKind::AlreadyExists).into()),
            None => {
                let slot = self.next_slot();
                #[cfg(unix)]
                {
                    let mut builder = DirBuilder::new();
                    builder.mode(0o777);
                    self.stage.create_dir_with(&slot, &builder)?;
                }
                #[cfg(windows)]
                platform::create_relative_directory(&self.stage, Path::new(&slot))?;
                match self.publish(&slot, path) {
                    Ok(()) => Ok(false),
                    // Another extraction made it in the meantime.
                    Err(error)
                        if *error.kind() == ErrorKind::Conflict
                            || error.downcast_ref::<io::Error>().is_some_and(|error| {
                                error.kind() == io::ErrorKind::AlreadyExists
                            }) =>
                    {
                        if stat(&parent, leaf)?.is_some_and(|meta| meta.is_dir()) {
                            Ok(true)
                        } else {
                            Err(error)
                        }
                    }
                    Err(error) => Err(error),
                }
            }
        }
    }

    pub(super) fn stage_file(&mut self, mode: u32) -> Result<(OsString, File)> {
        let slot = self.next_slot();
        let file = super::extract::open_file(&self.stage, Path::new(&slot), false, mode)?;
        Ok((slot, file))
    }

    pub(super) fn publish_file(&mut self, slot: &OsStr, path: &Path) -> Result<()> {
        self.publish(slot, &self.path(path)?)
    }

    pub(super) fn publish_symlink(
        &mut self,
        target: &Path,
        path: &Path,
        #[cfg(windows)] directory: bool,
    ) -> Result<()> {
        let slot = self.next_slot();
        super::extract::symlink_at(
            &self.stage,
            target,
            Path::new(&slot),
            #[cfg(windows)]
            directory,
        )?;
        self.publish_file(&slot, path)
    }

    pub(super) fn publish_hardlink(
        &mut self,
        target: &Path,
        path: &Path,
        digest: Option<&ExtractionDigest>,
    ) -> Result<()> {
        let target = self.path(target)?;
        let (parent, leaf) = self.parent(&target)?;
        let slot = self.next_slot();
        super::extract::hard_link_at(&parent, leaf, &self.stage, Path::new(&slot))?;
        if let Some(digest) = digest {
            digest.verify_reader(super::extract::open_comparison_file(
                &self.stage,
                Path::new(&slot),
            )?)?;
        }
        self.publish_file(&slot, path)
    }

    fn publish(&mut self, slot: &OsStr, path: &Path) -> Result<()> {
        self.record_parent_metadata(path)?;
        let (parent, leaf) = self.parent(path)?;
        let meta = self.stage.symlink_metadata(slot)?;
        self.inherit_group(slot, &meta, &parent)?;
        self.record(Undo::Installed {
            path: Name::new(path),
            slot: Name::new(&PathBuf::from(&self.stage_name).join(slot)),
            id: Identity::read(&meta),
            directory: meta.is_dir(),
        })?;
        rename_exclusive(&self.stage, Path::new(slot), &parent, leaf)
            .map_err(|error| Error::io(error, "publishing", &self.anchor_path.join(path)))?;
        Ok(())
    }

    /// Put a staged file in the place of a regular file, which moves to the stage. There is always
    /// one or the other at `path`, also if the process is killed.
    pub(super) fn replace_file(
        &mut self,
        slot: &OsStr,
        path: &Path,
        original: &Metadata,
    ) -> Result<()> {
        #[cfg(windows)]
        {
            self.save_checked(path, false, Some(Identity::read(original)))?;
            self.publish_file(slot, path)
        }
        #[cfg(unix)]
        {
            let _ = original;
            let destination = self.path(path)?;
            let (parent, leaf) = self.parent(&destination)?;
            let Some(old) = stat(&parent, leaf)? else {
                return self.publish(slot, &destination);
            };
            let new = self.stage.symlink_metadata(slot)?;
            self.inherit_group(slot, &new, &parent)?;
            self.record_parent_metadata(&destination)?;
            let (old, new) = (Identity::read(&old), Identity::read(&new));
            self.record(Undo::Swapped {
                path: Name::new(&destination),
                slot: Name::new(&PathBuf::from(&self.stage_name).join(slot)),
                old,
                new,
            })?;
            let slot_path = Path::new(slot);
            match renameat_with(&self.stage, slot_path, &parent, leaf, RenameFlags::EXCHANGE) {
                Ok(()) => {}
                Err(error) if no_rename_flags(error) => {
                    self.save(path, false)?;
                    return self.publish(slot, &destination);
                }
                Err(error) => return Err(io::Error::from(error).into()),
            }
            if stat(&self.stage, slot_path)?.is_none_or(|meta| Identity::read(&meta) != old) {
                // Someone replaced the file after it was looked at. Give theirs back.
                renameat_with(&self.stage, slot_path, &parent, leaf, RenameFlags::EXCHANGE)
                    .map_err(io::Error::from)?;
                return Err(Error::new(
                    ErrorKind::Conflict,
                    format!("{} changed during extraction", path.display()),
                ));
            }
            Ok(())
        }
    }

    /// Give a staged entry the group that it would have got in `parent`.
    fn inherit_group(&self, slot: &OsStr, meta: &Metadata, parent: &Dir) -> Result<()> {
        #[cfg(windows)]
        let _ = (slot, meta, parent);
        #[cfg(unix)]
        {
            let parent = parent.dir_metadata()?;
            let inherits = cfg!(target_os = "macos") || parent.mode() & 0o2000 != 0;
            if inherits && parent.gid() != meta.gid() {
                let group = rustix::fs::Gid::from_raw(parent.gid());
                // As with a file made there, it is not an error to be outside the group.
                let _ = rustix::fs::chownat(
                    &self.stage,
                    Path::new(slot),
                    None,
                    Some(group),
                    rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
                );
            }
        }
        Ok(())
    }

    pub(super) fn save(&mut self, path: &Path, directory: bool) -> Result<()> {
        self.save_checked(path, directory, None)
    }

    #[cfg(windows)]
    pub(super) fn protect_archive(&mut self, archive: Option<(u64, u64)>) {
        self.archive = archive;
    }

    fn save_checked(
        &mut self,
        path: &Path,
        directory: bool,
        expected: Option<Identity>,
    ) -> Result<()> {
        let path = self.path(path)?;
        let (parent, leaf) = self.parent(&path)?;
        self.check_destination()?;
        let Some(meta) = stat(&parent, leaf)? else {
            if expected.is_some() {
                return Err(destination_changed());
            }
            return Ok(());
        };
        let identity = Identity::read(&meta);
        if expected.is_some_and(|expected| expected != identity) {
            return Err(destination_changed());
        }
        #[cfg(windows)]
        if self.archive == Some((identity.dev, identity.ino)) {
            return Err(Error::new(
                ErrorKind::UnsafePath {
                    entry: path.clone(),
                },
                "extraction would replace the input archive",
            ));
        }
        if directory && parent.read_dir(leaf)?.next().transpose()?.is_some() {
            return Err(io::Error::from(io::ErrorKind::DirectoryNotEmpty).into());
        }
        self.record_parent_metadata(&path)?;
        if meta.is_dir() {
            self.parent = None;
        }
        let slot = self.next_slot();
        let backup = PathBuf::from(&self.stage_name).join(&slot);
        self.record(Undo::Saved {
            path: Name::new(&path),
            backup: Name::new(&backup),
            id: identity,
        })?;
        #[cfg(unix)]
        let saved = rename_exclusive(&parent, leaf, &self.stage, Path::new(&slot));
        #[cfg(windows)]
        let saved = platform::rename_checked(
            &parent,
            leaf,
            &self.stage,
            Path::new(&slot),
            Some((identity.dev, identity.ino)),
        );
        saved.map_err(|error| {
            Error::io(
                error,
                "saving the existing file",
                &self.anchor_path.join(&path),
            )
        })?;
        if directory && self.stage.read_dir(&slot)?.next().transpose()?.is_some() {
            return Err(io::Error::from(io::ErrorKind::DirectoryNotEmpty).into());
        }
        Ok(())
    }

    pub(super) fn record_backup(
        &mut self,
        path: &Path,
        backup: &Path,
        metadata: &Metadata,
    ) -> Result<()> {
        self.check_destination()?;
        let path = self.path(path)?;
        let backup = self.path(backup)?;
        // The caller moves it away, and it can be a folder.
        self.parent = None;
        self.record_parent_metadata(&path)?;
        let (parent, leaf) = self.parent(&path)?;
        let identity = Identity::read(metadata);
        if stat(&parent, leaf)?.is_none_or(|current| Identity::read(&current) != identity) {
            return Err(destination_changed());
        }
        #[cfg(windows)]
        if self.archive == Some((identity.dev, identity.ino)) {
            return Err(Error::new(
                ErrorKind::UnsafePath {
                    entry: path.clone(),
                },
                "extraction would replace the input archive",
            ));
        }
        self.record(Undo::Saved {
            path: Name::new(&path),
            backup: Name::new(&backup),
            id: identity,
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
        let folder = crate::parent_of(path);
        if folder == Path::new(".") {
            return Ok(());
        }
        let metadata = self.parent(path)?.0.dir_metadata()?;
        let id = Identity::read(&metadata);
        if self.last_recorded.as_ref() == Some(&id) {
            return Ok(());
        }
        self.last_recorded = Some(id);
        self.record_directory_at(folder, false)
    }

    fn record_directory_at(&mut self, path: &Path, before_mode_change: bool) -> Result<()> {
        let (parent, leaf) = self.parent(path)?;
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
        write_record(self.log.as_mut().expect("active extraction log"), &undo)?;
        self.undo.push(undo);
        Ok(())
    }

    fn close_stage_files(&mut self) {
        self.log = None;
        self.lock = None;
    }

    pub(super) fn commit(&mut self) -> Result<()> {
        crate::check_interrupt()?;
        self.check_destination()?;
        // A stage inside the destination must not change the times that the archive gave it.
        let times = self
            .root_times
            .map(|_| self.anchor.dir_metadata())
            .transpose()?
            .map(|metadata| DirectoryTimes::read(&metadata));
        let retired = retire(
            &self.anchor,
            &self.stage_name,
            self.log.as_mut().expect("active extraction log"),
        )?;
        self.closed = true;
        // Renaming the stage committed the job. Recovery can finish cleanup.
        self.close_stage_files();
        let _ = clear_retired(&self.anchor, &retired);
        if let Some(times) = times {
            let _ = open_directory(&self.anchor, Path::new("."))
                .and_then(|directory| times.restore(&directory));
        }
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
        let retired = retire(
            &self.anchor,
            &self.stage_name,
            self.log.as_mut().expect("active extraction log"),
        )?;
        self.close_stage_files();
        clear_retired(&self.anchor, &retired)?;
        if let Some(times) = self.root_times {
            times
                .restore(&open_directory(&self.anchor, Path::new("."))?)
                .context("restoring extraction folder times during rollback")?;
        }
        Ok(())
    }

    pub(super) fn checkpoint(&mut self) -> Result<()> {
        crate::check_interrupt()?;
        self.check_destination()?;
        write_record(
            self.log.as_mut().expect("active extraction log"),
            &Undo::Checkpoint,
        )?;
        self.undo.clear();
        self.recorded_metadata.clear();
        self.last_recorded = None;
        self.parent = None;
        for entry in self.stage.entries()? {
            let entry = entry?;
            if is_journal_file(&entry.file_name()) {
                continue;
            }
            remove_staged(&self.stage, &entry)?;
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
        .context("writing extraction recovery journal")?;
    #[cfg(windows)]
    log.sync_data()
        .context("flushing extraction recovery journal")?;
    Ok(())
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

/// `None` for what isn't there, or not any more.
fn present<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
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
        Undo::Checkpoint | Undo::Publish { .. } => {}
        #[cfg(windows)]
        Undo::Retired => {}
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
                    #[cfg(unix)]
                    let removed = parent.remove_dir(leaf);
                    #[cfg(windows)]
                    let removed = platform::remove_checked(&parent, leaf, Some((id.dev, id.ino)));
                    match removed {
                        // It holds something that this extraction did not put there.
                        Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
                        result => result?,
                    }
                } else {
                    #[cfg(unix)]
                    parent.remove_file(leaf)?;
                    #[cfg(windows)]
                    platform::remove_checked(&parent, leaf, Some((id.dev, id.ino)))?;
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
            match stat(&saved, from)?.map(|meta| Identity::read(&meta)) {
                Some(found) if found == *id => {
                    let (parent, to) = parent(anchor, path)?;
                    #[cfg(unix)]
                    rename_exclusive(&saved, from, &parent, to)?;
                    #[cfg(windows)]
                    platform::rename_checked(&saved, from, &parent, to, Some((id.dev, id.ino)))?;
                }
                Some(_) if backup.parent() == Some(Path::new(staging)) => {
                    return Err(unknown_saved_file(backup));
                }
                _ => {}
            }
        }
        Undo::Swapped {
            path,
            slot,
            old,
            new,
        } => {
            let path = approved(scope, path)?;
            let slot = slot.relative()?;
            if slot.parent() != Some(Path::new(staging)) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid staging slot",
                ));
            }
            let (stage, from) = parent(anchor, slot)?;
            match stat(&stage, from)?.map(|meta| Identity::read(&meta)) {
                Some(id) if id == *old => {}
                // The swap failed or never started.
                Some(id) if id == *new => return Ok(()),
                None => return Ok(()),
                Some(_) => return Err(unknown_saved_file(slot)),
            }
            let (parent, to) = parent(anchor, path)?;
            match stat(&parent, to)?.map(|meta| Identity::read(&meta)) {
                Some(id) if id == *new => {
                    exchange(&stage, from, &parent, to)?;
                }
                // Gone, or someone else's: then this fails and the old file stays in the stage.
                _ => rename_exclusive(&stage, from, &parent, to)?,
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
                #[cfg(unix)]
                dir.set_permissions(fs::Permissions::from_mode(*mode))?;
                #[cfg(windows)]
                let _ = mode;
                times.restore(&dir)?;
            }
        }
    }
    Ok(())
}

fn publish_tree(
    anchor: &Dir,
    destination: &Path,
    stage: &Dir,
    replace: bool,
    moved: &mut Vec<Moved>,
) -> Result<()> {
    let to = if destination.as_os_str().is_empty() {
        anchor.try_clone()?
    } else {
        let (parent, leaf) = parent(anchor, destination)?;
        Dir::from_std_file(open_directory(&parent, leaf)?)
    };
    let from = Dir::from_std_file(open_directory(stage, Path::new(TREE))?);
    move_all(&from, &to, Path::new(""), replace, moved)
}

/// Move everything in `from` to `to`. A folder that is already there is added to.
fn move_all(
    from: &Dir,
    to: &Dir,
    visible: &Path,
    replace: bool,
    moved: &mut Vec<Moved>,
) -> Result<()> {
    let mut entries = from.entries()?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(cap_std::fs::DirEntry::file_name);
    for entry in entries {
        let name = PathBuf::from(entry.file_name());
        let visible = visible.join(&name);
        let mut swapped = false;
        match move_entry(from, to, &name, false) {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::AlreadyExists | io::ErrorKind::DirectoryNotEmpty
                ) =>
            {
                let directory = entry.file_type()?.is_dir();
                let existing = stat(to, &name)?;
                if directory && existing.as_ref().is_some_and(Metadata::is_dir) {
                    let from = Dir::from_std_file(open_directory(from, &name)?);
                    let to = Dir::from_std_file(open_directory(to, &name)?);
                    move_all(&from, &to, &visible, replace, moved)?;
                    continue;
                }
                if !replace || directory || !existing.is_some_and(|meta| meta.is_file()) {
                    return Err(Error::new(
                        ErrorKind::Conflict,
                        format!("{} appeared during extraction", visible.display()),
                    )
                    .at_member(&visible));
                }
                move_entry(from, to, &name, true)?;
                swapped = true;
            }
            Err(error) => {
                return Err(Error::from(error)
                    .context(format!("moving {} into place", visible.display()))
                    .at_member(&visible));
            }
        }
        moved.push((from.try_clone()?, to.try_clone()?, name, swapped));
    }
    Ok(())
}

fn move_entry(from: &Dir, to: &Dir, name: &Path, swap: bool) -> io::Result<()> {
    let rename = || {
        if swap {
            exchange(from, name, to, name)
        } else {
            rename_exclusive(from, name, to, name)
        }
    };
    #[cfg(windows)]
    return rename();
    #[cfg(unix)]
    match rename() {
        // A folder can only move while its owner may write to it.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            let Ok(folder) = open_directory(from, name) else {
                return Err(error);
            };
            let permissions = folder.metadata()?.permissions();
            if permissions.mode() & 0o300 == 0o300 {
                return Err(error);
            }
            let mode = permissions.mode() & 0o7777;
            folder.set_permissions(fs::Permissions::from_mode(mode | 0o300))?;
            let result = rename();
            folder.set_permissions(permissions)?;
            result
        }
        result => result,
    }
}

fn stat(dir: &Dir, path: &Path) -> io::Result<Option<Metadata>> {
    #[cfg(unix)]
    let metadata = dir.symlink_metadata(path);
    #[cfg(windows)]
    let metadata = platform::relative_metadata(dir, path);
    match metadata {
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
    super::extract::open_directory(root, path)
}

fn rename_exclusive(from: &Dir, leaf: &Path, to: &Dir, destination: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return platform::rename_checked(from, leaf, to, destination, None);
    #[cfg(unix)]
    match renameat_with(from, leaf, to, destination, RenameFlags::NOREPLACE) {
        Err(error) if no_rename_flags(error) => {
            // NFS and others cannot do it in one step.
            if stat(to, destination)?.is_some() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            from.rename(leaf, to, destination)
        }
        result => result.map_err(io::Error::from),
    }
}

#[cfg(unix)]
fn exchange(from: &Dir, leaf: &Path, to: &Dir, destination: &Path) -> io::Result<()> {
    renameat_with(from, leaf, to, destination, RenameFlags::EXCHANGE).map_err(io::Error::from)
}

#[cfg(windows)]
fn exchange(_: &Dir, _: &Path, _: &Dir, _: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Windows cannot exchange two extraction entries atomically",
    ))
}

/// Whether the filesystem or an old kernel does not know the flags of a rename.
#[cfg(unix)]
fn no_rename_flags(error: rustix::io::Errno) -> bool {
    use rustix::io::Errno;
    [Errno::INVAL, Errno::NOSYS, Errno::NOTSUP, Errno::OPNOTSUPP].contains(&error)
}

/// Whether a file keeps its inode number when the disk is mounted again. On FAT it does not, and a
/// journal would no longer know the files that it saved.
#[cfg(unix)]
fn lasting_identities(file: &File) -> Result<bool> {
    let stat = rustix::fs::fstatfs(file).map_err(io::Error::from)?;
    #[cfg(target_os = "macos")]
    let lasting = {
        let name = stat.f_fstypename.map(|c| c as u8);
        !name.starts_with(b"msdos\0") && !name.starts_with(b"exfat\0")
    };
    #[cfg(target_os = "linux")]
    let lasting = ![0x4d44, 0x2011_bab0].contains(&(stat.f_type as u64));
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let lasting = {
        let _ = stat;
        true
    };
    Ok(lasting)
}

#[cfg(windows)]
fn lasting_identities(file: &File) -> Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use std::ptr::null_mut;
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationByHandleW;
    let mut name = [0u16; 32];
    // SAFETY: the call receives a live file and a writable filesystem name buffer.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error().into());
    }
    // FAT can reuse IDs on remount. On ReFS the ID in BY_HANDLE_FILE_INFORMATION is only half
    // the 128-bit filesystem ID; it is not guaranteed to identify the entry after recovery.
    Ok(name.starts_with(&[b'N' as u16, b'T' as u16, b'F' as u16, b'S' as u16, 0]))
}

/// A saved file is not the one in the journal. Undoing goes no further, which keeps the stage with
/// the file in it.
fn unknown_saved_file(name: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "the replaced file saved as {} is not the one in the journal; move it to where you want it, then delete its folder",
            name.display()
        ),
    )
}

/// Whether the destination cannot hold a journal, though extracting there may well work: it lacks
/// locks or modes, or only folders below it are writable.
fn no_journal(error: &io::Error) -> bool {
    #[cfg(unix)]
    if error.raw_os_error() == Some(libc::ENOLCK) {
        return true;
    }
    matches!(
        error.kind(),
        io::ErrorKind::Unsupported
            | io::ErrorKind::PermissionDenied
            | io::ErrorKind::ReadOnlyFilesystem
    )
}

#[cfg(unix)]
fn current_user() -> u32 {
    // SAFETY: geteuid takes no arguments and reads the process credentials.
    unsafe { libc::geteuid() }
}

fn create_new(dir: &Dir, path: &str) -> io::Result<cap_std::fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    dir.open_with(path, &options)
}

#[cfg(unix)]
fn retire(anchor: &Dir, name: &OsStr, _: &mut File) -> Result<OsString> {
    let suffix = name
        .as_encoded_bytes()
        .strip_prefix(PREFIX.as_bytes())
        .expect("active stage name");
    let mut retired = OsString::from(RETIRED_PREFIX);
    retired.push(crate::platform::os_str(suffix));
    rename_exclusive(anchor, Path::new(name), anchor, Path::new(&retired))?;
    Ok(retired)
}

#[cfg(windows)]
fn retire(_: &Dir, name: &OsStr, log: &mut File) -> Result<OsString> {
    // Windows can refuse to rename a directory with open child handles. Retire the journal while
    // its lock is held by writing an explicit commit marker before closing any handle.
    write_record(log, &Undo::Retired)?;
    Ok(name.to_owned())
}

fn remove_staged(stage: &Dir, entry: &cap_std::fs::DirEntry) -> io::Result<()> {
    let name = entry.file_name();
    let removed = entry.file_type().and_then(|kind| {
        if kind.is_dir() {
            match stage.remove_dir_all(&name) {
                // Folders can have been made read-only, as the archive says.
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    open_folders(stage, Path::new(&name))?;
                    stage.remove_dir_all(&name)
                }
                result => result,
            }
        } else {
            #[cfg(unix)]
            {
                stage.remove_file(&name)
            }
            #[cfg(windows)]
            {
                platform::remove_checked(stage, Path::new(&name), None)
            }
        }
    });
    match removed {
        // On FAT, macOS keeps attributes in a file `._name`, which goes with `name`.
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Let the owner change every folder from `name` down.
fn open_folders(parent: &Dir, name: &Path) -> io::Result<()> {
    // One that can't be read can't be opened to change it either.
    #[cfg(unix)]
    rustix::fs::chmodat(
        parent,
        name,
        rustix::fs::Mode::RWXU,
        rustix::fs::AtFlags::empty(),
    )?;
    let folder = Dir::from_std_file(open_directory(parent, name)?);
    for entry in folder.entries()? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            open_folders(&folder, Path::new(&entry.file_name()))?;
        }
    }
    Ok(())
}

fn is_journal_file(name: &OsStr) -> bool {
    if name == LOG {
        return true;
    }
    #[cfg(windows)]
    {
        name == LOCK
    }
    #[cfg(unix)]
    {
        false
    }
}

fn clear_retired(anchor: &Dir, name: &OsStr) -> io::Result<()> {
    let directory = open_directory(anchor, Path::new(name))?;
    #[cfg(windows)]
    if !private_stage(&directory)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "extraction stage is no longer private",
        ));
    }
    let stage = Dir::from_std_file(directory);
    #[cfg(windows)]
    let id = Identity::read(&stage.dir_metadata()?);
    for entry in stage.entries()? {
        let entry = entry?;
        if is_journal_file(&entry.file_name()) {
            continue;
        }
        remove_staged(&stage, &entry)?;
    }
    if stat(&stage, Path::new(LOG))?.is_some() {
        stage.remove_file(LOG)?;
    }
    #[cfg(windows)]
    if stat(&stage, Path::new(LOCK))?.is_some() {
        stage.remove_file(LOCK)?;
    }
    drop(stage);
    #[cfg(unix)]
    {
        anchor.remove_dir(name)
    }
    #[cfg(windows)]
    {
        platform::remove_checked(anchor, Path::new(name), Some((id.dev, id.ino)))
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn an_interrupted_extraction_recovers_the_parked_original() {
        let temp = tempfile::tempdir().unwrap();
        let destination = temp.path().join("out");
        std::fs::create_dir(&destination).unwrap();
        let destination = destination.canonicalize().unwrap();
        let member = Path::new("existing");
        std::fs::write(destination.join(member), b"original").unwrap();
        let original = platform::symlink_metadata(destination.join(member)).unwrap();

        let mut transaction = Transaction::begin_shared(&destination).unwrap().unwrap();
        transaction.create_destination().unwrap();
        let (slot, mut staged) = transaction.stage_file(0o600).unwrap();
        staged.write_all(b"replacement").unwrap();
        drop(staged);
        transaction.replace_file(&slot, member, &original).unwrap();
        assert_eq!(
            std::fs::read(destination.join(member)).unwrap(),
            b"replacement"
        );
        transaction
            .log
            .as_mut()
            .unwrap()
            .write_all(b"{\"undo\":")
            .unwrap();
        // Release the native handles as if the process stopped before committing, without
        // asking Drop to roll the staged operation back in this instance.
        transaction.closed = true;
        drop(transaction);

        Transaction::recover_idle(&destination).unwrap();
        assert_eq!(
            std::fs::read(destination.join(member)).unwrap(),
            b"original"
        );
        assert_eq!(std::fs::read_dir(destination).unwrap().count(), 1);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// An extraction to an empty destination, killed when it had written `publish` or not, and
    /// had moved one of its two entries.
    fn killed_at_the_end(publish: bool) -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().canonicalize().unwrap().join("out");
        let mut transaction = Transaction::begin_shared(&destination).unwrap().unwrap();
        transaction.create_destination().unwrap();
        let tree = transaction.stage_tree().unwrap().unwrap();
        for name in ["one", "two"] {
            tree.create_dir(name).unwrap();
            tree.write(format!("{name}/file"), name).unwrap();
        }
        let mode = cap_std::fs::Permissions::from_std(fs::Permissions::from_mode(0o500));
        tree.set_permissions("two", mode).unwrap();
        if publish {
            transaction
                .record(Undo::Publish { replace: false })
                .unwrap();
            let to = Dir::open_ambient_dir(&destination, ambient_authority()).unwrap();
            move_entry(&tree, &to, Path::new("one"), false).unwrap();
        }
        transaction.closed = true;
        drop(transaction);
        (root, destination)
    }

    #[test]
    fn a_kill_while_publishing_is_finished_by_the_next_run() {
        let (root, destination) = killed_at_the_end(true);
        // Something that came later than the kill.
        fs::write(destination.join("one/later"), "later").unwrap();
        Transaction::recover(&destination).unwrap();
        for name in ["one", "two"] {
            let contents = fs::read_to_string(destination.join(name).join("file")).unwrap();
            assert_eq!(contents, name);
        }
        assert!(destination.join("one/later").exists());
        let mode = destination
            .join("two")
            .metadata()
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o500);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        fs::set_permissions(destination.join("two"), fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn a_kill_before_publishing_is_undone_by_the_next_run() {
        let (root, destination) = killed_at_the_end(false);
        Transaction::recover(&destination).unwrap();
        assert!(!destination.exists());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn finishing_never_replaces_what_came_later() {
        let (_root, destination) = killed_at_the_end(true);
        fs::write(destination.join("two"), "mine").unwrap();
        assert!(Transaction::recover(&destination).is_err());
        assert_eq!(fs::read(destination.join("two")).unwrap(), b"mine");
        // It works once that is out of the way.
        fs::remove_file(destination.join("two")).unwrap();
        Transaction::recover(&destination).unwrap();
        assert!(destination.join("two").is_dir());
        fs::set_permissions(destination.join("two"), fs::Permissions::from_mode(0o700)).unwrap();
    }
}
