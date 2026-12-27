//! The Trash: macOS's own on a Mac (`system`), and elsewhere freedesktop Trash directories with
//! byte-safe .trashinfo records. Until December 2026 the Mac app used the freedesktop one too,
//! so it is still read there.

#[cfg(target_os = "macos")]
mod system;

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, bail, ensure};
use rustix::process::geteuid;

use crate::control::Reservation;
use crate::locked;
use crate::report::{Locked, NoTrash};
use crate::tree::{Dir, PinnedDir, Stamp};

#[derive(Clone, Debug)]
pub struct Trash {
    home: PathBuf,
    unlock: bool,
    backend: Backend,
}

#[derive(Clone, Debug)]
enum Backend {
    Folder,
    /// Looking only at these volumes, in tests.
    #[cfg(target_os = "macos")]
    System(Option<Vec<PathBuf>>),
}

/// Which of `paths` can't go to a Trash, because their disk has none. Asked before trashing on a
/// Mac; on Linux the attempt itself says so.
pub fn without_trash(paths: &[PathBuf]) -> Vec<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let _ = paths;
        Vec::new()
    }
    #[cfg(target_os = "macos")]
    {
        let mut folders = std::collections::HashMap::new();
        let mut lacks = |path: &Path| {
            let folder = path.parent()?;
            Some(*folders.entry(folder.to_owned()).or_insert_with(|| {
                system::folder_for(folder).is_err_and(|err| err.is::<NoTrash>())
            }))
        };
        paths
            .iter()
            .filter(|path| lacks(path) == Some(true))
            .cloned()
            .collect()
    }
}

#[derive(Clone, Debug)]
struct TrashDirectory {
    base: PathBuf,
    volume: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct TrashEntry {
    pub path: PathBuf,
    /// Where it was, if that is known. macOS doesn't note it for items moved in by hand.
    pub original: Option<PathBuf>,
    pub deletion_date: String,
    identity: Stamp,
    place: Place,
}

#[derive(Clone, Debug)]
enum Place {
    Folder {
        directory: TrashDirectory,
        marker: OsString,
    },
    #[cfg(target_os = "macos")]
    System,
}

impl TrashEntry {
    /// The freedesktop Trash folder it is in, which holds `files` and `info`. None in the
    /// system's Trash on a Mac.
    pub fn trash_folder(&self) -> Option<&Path> {
        match &self.place {
            Place::Folder { directory, .. } => Some(&directory.base),
            #[cfg(target_os = "macos")]
            Place::System => None,
        }
    }

    /// The folder the item is in, and the marker to remove once it has left.
    fn open(&self) -> anyhow::Result<(Dir, Option<(Dir, &OsStr)>)> {
        match &self.place {
            Place::Folder { directory, marker } => {
                let (files, info) = directory.open(false)?;
                let (original, date) = directory.read_marker(&info, marker)?;
                ensure!(
                    Some(original) == self.original && date == self.deletion_date,
                    "Trash metadata changed"
                );
                Ok((files, Some((info, marker))))
            }
            #[cfg(target_os = "macos")]
            Place::System => {
                let folder = self.path.parent().context("Missing Trash folder")?;
                Ok((Dir::open_search(folder)?, None))
            }
        }
    }

    /// macOS adds attributes to an item after it is in its Trash, which changes the ctime.
    fn is(&self, found: Stamp) -> bool {
        match self.place {
            Place::Folder { .. } => self.identity == found,
            #[cfg(target_os = "macos")]
            Place::System => self.identity.matches_after_rename(found),
        }
    }
}

pub(crate) struct Trashed {
    pub path: PathBuf,
    pub identity: Stamp,
}

type PrepareMove<'a> = &'a mut dyn FnMut(&Path) -> anyhow::Result<()>;

impl Trash {
    /// The freedesktop Trash under `data_home`.
    pub fn new(data_home: &Path) -> Self {
        Self {
            home: data_home.join("Trash"),
            unlock: false,
            backend: Backend::Folder,
        }
    }

    /// The Trash this computer uses: the system's on a Mac, the freedesktop one elsewhere.
    pub fn system(data_home: &Path) -> Self {
        let trash = Self::new(data_home);
        #[cfg(target_os = "macos")]
        let trash = Self {
            backend: Backend::System(None),
            ..trash
        };
        trash
    }

    /// The system's Trash, but listing only what is on `volume`.
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn on_volume(data_home: &Path, volume: &Path) -> Self {
        Self {
            backend: Backend::System(Some(vec![volume.to_owned()])),
            ..Self::new(data_home)
        }
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn forget_origins(volume: &Path) {
        system::forget(volume);
    }

    fn is_system(&self) -> bool {
        match self.backend {
            Backend::Folder => false,
            #[cfg(target_os = "macos")]
            Backend::System(_) => true,
        }
    }

    /// The user agreed to trash, or delete, locked items too. A trashed item stays locked.
    pub fn unlocking(mut self) -> Self {
        self.unlock = true;
        self
    }

    /// How many locked items deleting `entries` would include.
    pub fn locked(&self, entries: &[TrashEntry]) -> usize {
        let count = |entry: &TrashEntry| {
            let (files, _) = entry.open().ok()?;
            locked::count(&files, entry.path.file_name()?).ok()
        };
        entries.iter().filter_map(count).sum()
    }

    pub fn put(&self, path: &Path) -> anyhow::Result<PathBuf> {
        xx_core::shares::refuse_writes(path)?;
        let source = PinnedDir::resolve(path.parent().context("Missing source folder")?)?;
        let name = path.file_name().context("Cannot trash a filesystem root")?;
        self.put_now(&source, name).map(|(_, entry)| entry.path)
    }

    /// Move `name` as it is now, and say what it was.
    ///
    /// Now and then macOS 15 moves the date of a new file on exFAT a moment after it was written
    /// (seen in 2 of 560). That is no reason to refuse it: look again, and move that.
    pub(crate) fn put_now(
        &self,
        source: &PinnedDir,
        name: &OsStr,
    ) -> anyhow::Result<(Stamp, Trashed)> {
        let mut tries = 3;
        loop {
            let identity = source
                .open()?
                .stamp(name)?
                .context("Source no longer exists")?;
            let error = match self.put_checked(source, name, identity, |_, _, _| Ok(())) {
                Ok(trashed) => return Ok((identity, trashed)),
                Err(error) => error,
            };
            tries -= 1;
            let now = source.open()?.stamp(name)?;
            if tries == 0 || !now.is_some_and(|now| identity.only_date_moved(now)) {
                return Err(error);
            }
        }
    }

    pub(crate) fn put_checked(
        &self,
        source: &PinnedDir,
        name: &OsStr,
        identity: Stamp,
        verify: impl FnMut(&Dir, &OsStr, Stamp) -> anyhow::Result<()>,
    ) -> anyhow::Result<Trashed> {
        self.put_recording(source, name, identity, verify, None)
    }

    /// Record the durable Trash path before moving a file. The callback runs after the
    /// .trashinfo has reached disk. If it fails, the source remains in place.
    pub(crate) fn put_with_intent(
        &self,
        source: &PinnedDir,
        name: &OsStr,
        identity: Stamp,
        prepare: &mut impl FnMut(&Path) -> anyhow::Result<()>,
    ) -> anyhow::Result<Trashed> {
        self.put_recording(source, name, identity, |_, _, _| Ok(()), Some(prepare))
    }

    fn put_recording(
        &self,
        source: &PinnedDir,
        name: &OsStr,
        identity: Stamp,
        verify: impl FnMut(&Dir, &OsStr, Stamp) -> anyhow::Result<()>,
        prepare: Option<PrepareMove<'_>>,
    ) -> anyhow::Result<Trashed> {
        let parent = source.open()?;
        locked::refuse_folder(&parent, &source.path.0)?;
        if crate::quirks::take(crate::quirks::DATE_MOVES) {
            let file = std::fs::File::options()
                .write(true)
                .open(source.path.0.join(name))?;
            file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(1))?;
        }
        ensure!(parent.stamp(name)? == Some(identity), "Source changed");
        let flags = locked::flags(&parent, name)?;
        if flags == 0 {
            return self
                .move_in(source, name, identity, 0, verify, prepare)
                .map_err(|err| locked::explain(&parent, name, err));
        }
        if !self.unlock {
            return Err(Locked::item(source.path.0.join(name)).into());
        }
        let unlocked = locked::unlock(&parent, name, identity)?;
        self.move_in(source, name, unlocked, flags, verify, prepare)
            .map_err(|err| {
                relock_if_there(&parent, name, unlocked, flags);
                locked::explain(&parent, name, err)
            })
    }

    /// `flags` is the lock to put back once the item is in the Trash.
    fn move_in(
        &self,
        source: &PinnedDir,
        name: &OsStr,
        identity: Stamp,
        flags: u32,
        mut verify: impl FnMut(&Dir, &OsStr, Stamp) -> anyhow::Result<()>,
        mut prepare: Option<PrepareMove<'_>>,
    ) -> anyhow::Result<Trashed> {
        #[cfg(target_os = "macos")]
        if self.is_system() {
            let dev = identity.inode.dev;
            let _device = Reservation::acquire(HashSet::from([dev]), || Ok(()))?;
            let (files, key, mut trashed) =
                system::move_in(source, name, identity, &mut verify, prepare)?;
            if flags != 0 {
                // It is in the Trash either way, as below.
                let _ = locked::relock(&files, &key, flags);
            }
            if let Some(now) = files.stamp(&key)?
                && trashed.identity.matches_after_rename(now)
            {
                trashed.identity = now;
            }
            return Ok(trashed);
        }
        let parent = source.open()?;
        let original = source.path.0.join(name);
        ensure!(
            !original.starts_with(&self.home),
            "Item is already in the Trash"
        );
        let directory = self.directory_for(&original, identity.inode.dev)?;
        let (files, info) = directory.open(true)?;
        let _device = Reservation::acquire(HashSet::from([identity.inode.dev]), || Ok(()))?;
        ensure!(
            files.inode()?.dev == identity.inode.dev,
            "Trash is on a different filesystem"
        );
        ensure!(parent.stamp(name)? == Some(identity), "Source changed");
        verify(&parent, name, identity)?;
        let encoded = directory.encode_original(&original)?;
        let date = jiff::Zoned::now().strftime("%Y-%m-%dT%H:%M:%S");
        let mut sequence = 0_u64;
        loop {
            let key = key_name(name, sequence);
            sequence += 1;
            let marker = marker_name(&key);
            let mut item = match info.create_file(&marker) {
                Ok(item) => item,
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err).context("Reserving a Trash entry"),
            };
            let metadata = format!("[Trash Info]\nPath={encoded}\nDeletionDate={date}\n");
            if let Err(err) = item
                .write_all(metadata.as_bytes())
                .and_then(|()| item.sync_all())
                .and_then(|()| info.sync())
            {
                let _ = info.unlink(&marker);
                return Err(err).context("Writing Trash metadata");
            }
            let stored = directory.base.join("files").join(&key);
            if let Some(prepare) = &mut prepare
                && let Err(error) = prepare(&stored)
            {
                info.unlink(&marker)?;
                info.sync()?;
                return Err(error).context("Recording the Trash move before publishing");
            }
            if parent.stamp(name)? != Some(identity) {
                info.unlink(&marker)?;
                info.sync()?;
                bail!("Source changed while moving it to the Trash");
            }
            let moved = if prepare.is_some() {
                crate::publish_noreplace(&parent, Path::new(name), &files, Path::new(&key))
            } else {
                parent.rename(name, &files, &key)
            };
            match moved {
                Ok(()) => {
                    let result = files
                        .stamp(&key)?
                        .filter(|stamp| identity.matches_after_rename(*stamp))
                        .context("Source changed while moving it to the Trash")
                        .and_then(|stamp| {
                            verify(&files, &key, stamp)?;
                            Ok(stamp)
                        });
                    if let Err(error) = result {
                        let returned = if prepare.is_some() {
                            crate::publish_noreplace(
                                &files,
                                Path::new(&key),
                                &parent,
                                Path::new(name),
                            )
                        } else {
                            files.rename(&key, &parent, name)
                        };
                        returned.context("Could not return the changed item from Trash")?;
                        info.unlink(&marker)?;
                        parent.sync()?;
                        files.sync()?;
                        info.sync()?;
                        return Err(error);
                    }
                    let mut identity = result?;
                    if flags != 0 {
                        // It is in the Trash either way, so a lock that won't go back on is
                        // no reason to report a failure.
                        let _ = locked::relock(&files, &key, flags);
                        identity = files
                            .stamp(&key)?
                            .filter(|stamp| identity.matches_after_rename(*stamp))
                            .context("Item changed while it was moved to the Trash")?;
                    }
                    files.sync()?;
                    parent.sync()?;
                    return Ok(Trashed {
                        path: stored,
                        identity,
                    });
                }
                Err(err) => {
                    info.unlink(&marker)?;
                    info.sync()?;
                    if err.kind() != io::ErrorKind::AlreadyExists {
                        return Err(err).context("Moving item to the Trash");
                    }
                }
            }
        }
    }

    fn directory_for(&self, original: &Path, dev: u64) -> anyhow::Result<TrashDirectory> {
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&self.home)?;
        let home = TrashDirectory {
            base: self.home.clone(),
            volume: None,
        };
        if home.open(true)?.0.inode()?.dev == dev {
            return Ok(home);
        }
        let root = mount_roots()?
            .into_iter()
            .filter(|path| original.starts_with(path) && path != original)
            .max_by_key(|path| path.components().count())
            .context("Could not locate the source filesystem")?;
        let uid = geteuid().as_raw();
        if let Some(shared) = shared_trash(&root, uid) {
            let shared = TrashDirectory {
                base: shared,
                volume: Some(root.clone()),
            };
            if shared.open(true).is_ok() {
                return Ok(shared);
            }
        }
        let fallback = TrashDirectory {
            base: root.join(format!(".Trash-{uid}")),
            volume: Some(root),
        };
        fallback
            .open(true)
            .map_err(|error| error.context(NoTrash(original.to_owned())))?;
        Ok(fallback)
    }

    pub fn entries(&self) -> anyhow::Result<Vec<TrashEntry>> {
        let mut entries = match &self.backend {
            Backend::Folder => self.folder_entries()?,
            #[cfg(target_os = "macos")]
            Backend::System(volumes) => {
                let mut entries = system::entries(volumes.as_deref())?;
                for entry in &mut entries {
                    // It came from xxplorer's old Trash. Nothing should go back there.
                    entry.original.take_if(|at| at.starts_with(&self.home));
                }
                entries
            }
        };
        entries.sort_by(|a, b| {
            b.deletion_date
                .cmp(&a.deletion_date)
                .then_with(|| a.path.cmp(&b.path))
        });
        Ok(entries)
    }

    /// What is still in the Trash the Mac app used before it used the system's. Always empty
    /// on Linux, where that one is the Trash.
    pub fn old_items(&self) -> anyhow::Result<Vec<TrashEntry>> {
        if self.is_system() {
            self.folder_entries()
        } else {
            Ok(Vec::new())
        }
    }

    /// Move [`old_items`](Self::old_items) to the system's Trash. An item goes back to its old
    /// place for a moment, so that Put Back knows it. If that place is gone or taken, the item
    /// is moved anyway, without a Put Back.
    pub fn adopt_old_items(&self) -> (usize, Vec<anyhow::Error>) {
        let entries = match self.old_items() {
            Ok(entries) => entries,
            Err(error) => return (0, vec![error]),
        };
        let mut errors = Vec::new();
        for entry in &entries {
            if let Err(error) = self.adopt(entry) {
                let name = entry.path.file_name().unwrap_or_default().to_string_lossy();
                errors.push(error.context(format!("“{name}” stays in the old Trash")));
            }
        }
        (entries.len() - errors.len(), errors)
    }

    fn adopt(&self, entry: &TrashEntry) -> anyhow::Result<()> {
        // They were trashed on purpose, locked or not.
        let trash = self.clone().unlocking();
        let old = Self {
            backend: Backend::Folder,
            ..trash.clone()
        };
        if let Ok(original) = old.restore(entry) {
            if let Err(error) = trash.put(&original) {
                old.put(&original)
                    .with_context(|| format!("It is back at {}", original.display()))?;
                return Err(error);
            }
            return Ok(());
        }
        let (files, marker) = entry.open()?;
        let name = entry.path.file_name().context("Missing Trash filename")?;
        ensure!(
            files.stamp(name)? == Some(entry.identity),
            "Trash entry changed"
        );
        trash.put(&entry.path)?;
        if let Some((info, marker)) = marker {
            info.unlink(marker)?;
            info.sync()?;
        }
        Ok(())
    }

    fn folder_entries(&self) -> anyhow::Result<Vec<TrashEntry>> {
        let uid = geteuid().as_raw();
        let mut directories = vec![TrashDirectory {
            base: self.home.clone(),
            volume: None,
        }];
        for root in mount_roots()? {
            if let Some(base) = shared_trash(&root, uid) {
                directories.push(TrashDirectory {
                    base,
                    volume: Some(root.clone()),
                });
            }
            directories.push(TrashDirectory {
                base: root.join(format!(".Trash-{uid}")),
                volume: Some(root),
            });
        }
        let mut paths = HashSet::new();
        let mut entries = Vec::new();
        for directory in directories {
            let Ok((files, info)) = directory.open(false) else {
                continue;
            };
            for key in files.names()? {
                let marker = marker_name(&key);
                if let Ok((original, deletion_date)) = directory.read_marker(&info, &marker)
                    && let Ok(Some(identity)) = files.stamp(&key)
                {
                    let path = directory.base.join("files").join(key);
                    if paths.insert(path.clone()) {
                        entries.push(TrashEntry {
                            path,
                            original: Some(original),
                            deletion_date,
                            identity,
                            place: Place::Folder {
                                directory: directory.clone(),
                                marker,
                            },
                        });
                    }
                }
            }
        }
        Ok(entries)
    }

    /// Match both the durable Trash marker and the original file identity. A prepare
    /// record uses the pre-rename stamp because the move may have completed just before
    /// it could persist the new ctime.
    pub(crate) fn prepared_entry(
        &self,
        stored: &Path,
        original: &Path,
        stamp: Stamp,
        renamed: bool,
    ) -> anyhow::Result<Option<TrashEntry>> {
        #[cfg(target_os = "macos")]
        if system::holds(stored) {
            return system::find(stored, original, stamp);
        }
        let metadata = match fs::symlink_metadata(stored) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let found = Stamp::of(&metadata)?;
        ensure!(
            stamp == found || (renamed && stamp.matches_after_rename(found)),
            "Recorded Trash item changed"
        );
        self.folder_entries()?
            .into_iter()
            .find(|item| {
                item.path == stored
                    && item.original.as_deref() == Some(original)
                    && item.identity == found
            })
            .context("Recorded Trash marker is missing or changed")
            .map(Some)
    }

    pub fn restore(&self, entry: &TrashEntry) -> anyhow::Result<PathBuf> {
        self.restore_checked(entry, None).map(|(path, _)| path)
    }

    pub(crate) fn restore_recorded(
        &self,
        path: &Path,
        identity: Stamp,
        original: &PinnedDir,
        name: &OsStr,
    ) -> anyhow::Result<Stamp> {
        let original_path = original.path.0.join(name);
        #[cfg(target_os = "macos")]
        let entry = if system::holds(path) {
            // Finder may have renamed it meanwhile.
            system::find(path, &original_path, identity)?
        } else {
            self.recorded_entry(path, identity, &original_path)?
        };
        #[cfg(target_os = "linux")]
        let entry = self.recorded_entry(path, identity, &original_path)?;
        if let Some(entry) = entry {
            return self
                .restore_checked(&entry, Some(original))
                .map(|(_, stamp)| stamp);
        }
        // The caller durably armed the inverse. A crash can leave the original restored
        // before its completion record. Reconcile only the exact renamed inode.
        match fs::symlink_metadata(path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let source = original.open()?;
                let restored = source
                    .stamp(name)?
                    .filter(|stamp| identity.matches_after_rename(*stamp))
                    .context("Recorded Trash item is missing or changed")?;
                source.sync()?;
                Ok(restored)
            }
            result => {
                result?;
                bail!("Recorded Trash item changed");
            }
        }
    }

    /// Whether the item recorded as `path` with `identity`, from `original`, is still in this
    /// Trash, untouched: what Redo checks before it brings anything back (V15).
    pub(crate) fn holds_recorded(
        &self,
        path: &Path,
        identity: Stamp,
        original: &Path,
    ) -> anyhow::Result<bool> {
        #[cfg(target_os = "macos")]
        if system::holds(path) {
            return Ok(system::find(path, original, identity)?.is_some());
        }
        Ok(self.recorded_entry(path, identity, original)?.is_some())
    }

    fn recorded_entry(
        &self,
        path: &Path,
        identity: Stamp,
        original: &Path,
    ) -> anyhow::Result<Option<TrashEntry>> {
        Ok(self.folder_entries()?.into_iter().find(|entry| {
            entry.path == path
                && entry.identity == identity
                && entry.original.as_deref() == Some(original)
        }))
    }

    fn restore_checked(
        &self,
        entry: &TrashEntry,
        recorded_parent: Option<&PinnedDir>,
    ) -> anyhow::Result<(PathBuf, Stamp)> {
        self.restore_inner(entry, recorded_parent, false)
    }

    pub(crate) fn restore_prepared(
        &self,
        entry: &TrashEntry,
        original: &PinnedDir,
    ) -> anyhow::Result<Stamp> {
        self.restore_inner(entry, Some(original), true)
            .map(|(_, stamp)| stamp)
    }

    fn restore_inner(
        &self,
        entry: &TrashEntry,
        recorded_parent: Option<&PinnedDir>,
        strict: bool,
    ) -> anyhow::Result<(PathBuf, Stamp)> {
        let (files, marker) = entry.open()?;
        let original = entry.original.as_deref().context(
            "macOS didn't note where this item came from. Copy it to the folder you want instead",
        )?;
        xx_core::shares::refuse_writes(original)?;
        let name = entry.path.file_name().context("Missing Trash filename")?;
        let destination =
            PinnedDir::resolve(original.parent().context("Missing original folder")?)?;
        if let Some(recorded_parent) = recorded_parent {
            ensure!(
                destination.inode == recorded_parent.inode,
                "Original folder changed"
            );
        }
        if let Place::Folder { directory, .. } = &entry.place
            && let Some(volume) = &directory.volume
        {
            ensure!(
                destination.path.0.starts_with(volume),
                "Original folder leaves the source volume"
            );
        }
        let target = destination.open()?;
        locked::refuse_folder(&target, &destination.path.0)?;
        let mut identity = files
            .stamp(name)?
            .context("Item is no longer in the Trash")?;
        let _device = Reservation::acquire(
            HashSet::from([identity.inode.dev, destination.inode.dev]),
            || Ok(()),
        )?;
        let target_name = original.file_name().context("Missing original filename")?;
        ensure!(
            entry.is(identity) && files.stamp(name)? == Some(identity),
            "Trash entry changed"
        );
        // Restoring puts things back as they were, so a lock needs no question.
        let flags = locked::flags(&files, name)?;
        if flags != 0 {
            identity = locked::unlock(&files, name, identity)?;
        }
        // exFAT has no exclusive rename, and the system's Trash takes items there too.
        let strict = strict && matches!(entry.place, Place::Folder { .. });
        let moved = if strict {
            crate::publish_noreplace(&files, Path::new(name), &target, Path::new(target_name))
        } else {
            files.rename(name, &target, target_name)
        };
        if moved.is_err() {
            relock_if_there(&files, name, identity, flags);
        }
        moved.context("Restoring item from the Trash")?;
        let restored = || -> io::Result<Option<Stamp>> {
            Ok(target
                .stamp(target_name)?
                .filter(|stamp| identity.matches_after_rename(*stamp)))
        };
        if flags != 0 && restored()?.is_some() {
            let _ = locked::relock(&target, target_name, flags);
        }
        let Some(restored) = restored()? else {
            target
                .rename(target_name, &files, name)
                .context("Could not return the changed item to the Trash")?;
            bail!("Trash entry changed during restore");
        };
        target.sync()?;
        files.sync()?;
        if let Some((info, marker)) = marker {
            info.unlink(marker)?;
            info.sync()?;
        }
        Ok((destination.path.0.join(target_name), restored))
    }

    pub fn delete(&self, entry: &TrashEntry) -> anyhow::Result<()> {
        let (files, marker) = entry.open()?;
        let _device = Reservation::acquire(HashSet::from([files.inode()?.dev]), || Ok(()))?;
        let name = entry.path.file_name().context("Missing Trash filename")?;
        ensure!(
            files.stamp(name)?.is_some_and(|found| entry.is(found)),
            "Trash entry changed"
        );
        crate::mutations::erase(
            &files,
            name,
            entry.path.clone(),
            self.unlock,
            &mut || Ok(()),
        )?;
        files.sync()?;
        if let Some((info, marker)) = marker {
            info.unlink(marker)?;
            info.sync()?;
        }
        Ok(())
    }
}

/// After a failed move: lock the item again if it is still where it was.
fn relock_if_there(dir: &Dir, name: &OsStr, unlocked: Stamp, flags: u32) {
    if flags != 0
        && dir
            .stamp(name)
            .is_ok_and(|now| now.is_some_and(|now| unlocked.matches_after_rename(now)))
    {
        let _ = locked::relock(dir, name, flags);
    }
}

impl TrashDirectory {
    fn open(&self, create: bool) -> anyhow::Result<(Dir, Dir)> {
        if create {
            let builder = || {
                let mut builder = fs::DirBuilder::new();
                builder.mode(0o700);
                builder
            };
            if let Err(err) = builder().create(&self.base)
                && err.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(err.into());
            }
        }
        let base = Dir::open_absolute(&self.base)?;
        let uid = geteuid().as_raw();
        // Ours, and nobody else can change it. A readable 0755 Trash is fine: KIO and GIO
        // leave it that way, and refusing it made Move to Trash do nothing for the owner.
        let validate = |dir: Dir| -> anyhow::Result<Dir> {
            let metadata = dir.metadata()?;
            ensure!(
                metadata.uid() == uid && metadata.mode() & 0o022 == 0,
                "The Trash folder {} can be changed by other users, so it isn't used",
                self.base.display()
            );
            Ok(dir)
        };
        let base = validate(base)?;
        let child = |name: &OsStr| {
            if create {
                match base.make(name) {
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => base.open(name),
                    result => result,
                }
            } else {
                base.open(name)
            }
        };
        let files = validate(child(OsStr::new("files"))?)?;
        let info = validate(child(OsStr::new("info"))?)?;
        if create {
            base.sync()?;
        }
        Ok((files, info))
    }

    fn encode_original(&self, path: &Path) -> anyhow::Result<String> {
        let path = if let Some(volume) = &self.volume {
            path.strip_prefix(volume)?
        } else {
            path
        };
        let mut encoded = String::new();
        for &byte in path.as_os_str().as_bytes() {
            if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
                encoded.push(char::from(byte));
            } else {
                use std::fmt::Write;
                let _ = write!(&mut encoded, "%{byte:02X}");
            }
        }
        Ok(encoded)
    }

    fn read_marker(&self, info: &Dir, marker: &OsStr) -> anyhow::Result<(PathBuf, String)> {
        let file = info.open_file(marker)?;
        ensure!(
            file.metadata()?.is_file(),
            "Trash marker is not a regular file"
        );
        let mut contents = String::new();
        file.take(64 * 1024).read_to_string(&mut contents)?;
        let mut lines = contents.lines();
        ensure!(
            lines.next() == Some("[Trash Info]"),
            "Invalid Trash metadata header"
        );
        let mut encoded = None;
        let mut date = None;
        for line in lines {
            if let Some(value) = line.strip_prefix("Path=") {
                ensure!(encoded.replace(value).is_none(), "Duplicate Trash path");
            } else if let Some(value) = line.strip_prefix("DeletionDate=") {
                date = Some(value);
            }
        }
        let path = PathBuf::from(OsString::from_vec(decode(
            encoded.context("Missing Trash path")?,
        )?));
        ensure!(
            path.file_name().is_some()
                && !path
                    .components()
                    .any(|part| matches!(part, Component::ParentDir)),
            "Invalid Trash path"
        );
        let original = match (&self.volume, path.is_absolute()) {
            (None, true) => path,
            (Some(volume), false) => volume.join(path),
            (Some(volume), true) if path.starts_with(volume) => path,
            _ => bail!("Trash path does not match its volume"),
        };
        Ok((
            original,
            date.context("Missing Trash deletion date")?.to_owned(),
        ))
    }
}

fn decode(encoded: &str) -> anyhow::Result<Vec<u8>> {
    let mut bytes = encoded.as_bytes().iter().copied();
    let mut decoded = Vec::new();
    while let Some(byte) = bytes.next() {
        let byte = if byte == b'%' {
            let mut hex = || {
                bytes
                    .next()
                    .and_then(|byte| char::from(byte).to_digit(16))
                    .map(|n| n as u8)
            };
            (hex().context("Invalid percent escape in Trash path")? << 4)
                | hex().context("Invalid percent escape in Trash path")?
        } else {
            byte
        };
        ensure!(byte != 0, "Trash path contains NUL");
        decoded.push(byte);
    }
    Ok(decoded)
}

fn key_name(name: &OsStr, attempt: u64) -> OsString {
    let name = name.as_bytes();
    let end = name.len().min(200);
    #[cfg(target_os = "macos")]
    let end = std::str::from_utf8(name).map_or(end, |utf8| utf8.floor_char_boundary(end));
    let mut key = name[..end].to_vec();
    if attempt != 0 {
        key.extend(format!(".{attempt}").bytes());
    }
    OsString::from_vec(key)
}

fn marker_name(key: &OsStr) -> OsString {
    let mut marker = key.to_os_string();
    marker.push(".trashinfo");
    marker
}

fn shared_trash(root: &Path, uid: u32) -> Option<PathBuf> {
    let shared = root.join(".Trash");
    let metadata = fs::symlink_metadata(&shared).ok()?;
    (metadata.is_dir() && metadata.mode() & 0o1000 != 0).then(|| shared.join(uid.to_string()))
}

#[cfg(target_os = "macos")]
fn mount_roots() -> anyhow::Result<Vec<PathBuf>> {
    Ok(xx_core::fs::system_mounts()?
        .into_iter()
        .filter(|mount| mount.local)
        .map(|mount| mount.path)
        .collect())
}

#[cfg(target_os = "linux")]
fn mount_roots() -> anyhow::Result<Vec<PathBuf>> {
    let data = fs::read("/proc/self/mountinfo")?;
    let mut roots = Vec::new();
    for line in data.split(|byte| *byte == b'\n') {
        let Some(encoded) = line.split(|byte| *byte == b' ').nth(4) else {
            continue;
        };
        let mut path = Vec::new();
        let mut offset = 0;
        while offset < encoded.len() {
            if encoded[offset] == b'\\' {
                let code = encoded
                    .get(offset + 1..offset + 4)
                    .context("Invalid mountinfo escape")?;
                let byte = u8::from_str_radix(std::str::from_utf8(code)?, 8)?;
                path.push(byte);
                offset += 4;
            } else {
                path.push(encoded[offset]);
                offset += 1;
            }
        }
        roots.push(PathBuf::from(OsString::from_vec(path)));
    }
    Ok(roots)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn a_date_that_moves_by_itself_does_not_keep_a_file_out_of_the_trash() {
        use crate::quirks::DATE_MOVES;
        use crate::share_tests::with;
        let temp = crate::test_tempdir();
        let file = temp.path().join("new");
        fs::write(&file, "text").unwrap();
        let trash = Trash::new(&temp.path().join("data"));
        let stored = with(DATE_MOVES, || trash.put(&file)).unwrap();
        assert_eq!(fs::read(&stored).unwrap(), b"text");
        assert!(!file.exists());

        // The same with Undo, which knows the file by its last date.
        fs::write(&file, "again").unwrap();
        let history = crate::UndoHistory::new(temp.path().join("jobs"));
        let (count, errors) = with(DATE_MOVES, || {
            history.trash(&trash, std::slice::from_ref(&file))
        });
        assert!(count == 1 && errors.is_empty(), "{errors:?}");
        assert_eq!(history.undo(&trash).unwrap(), Some(1));
        assert_eq!(fs::read(&file).unwrap(), b"again");

        // Who holds to an earlier state still gets a refusal.
        let source = PinnedDir::resolve(temp.path()).unwrap();
        let name = OsStr::new("new");
        let stamp = source.open().unwrap().stamp(name).unwrap().unwrap();
        let checked = with(DATE_MOVES, || {
            trash.put_checked(&source, name, stamp, |_, _, _| Ok(()))
        });
        assert!(checked.is_err());
        assert!(file.exists());
    }

    #[test]
    fn trash_and_restore_preserve_byte_names_and_never_replace() {
        let temp = crate::test_tempdir();
        let name = if cfg!(target_os = "macos") {
            OsStr::new("日本語\n %")
        } else {
            OsStr::from_bytes(b"a-\xff\n %")
        };
        let original = temp.path().join(name);
        fs::write(&original, b"original").unwrap();
        let trash = Trash::new(&temp.path().join("data"));
        let target = trash.put(&original).unwrap();
        assert!(!original.exists());
        assert_eq!(fs::read(&target).unwrap(), b"original");
        let entries = trash.entries().unwrap();
        let entry = entries.iter().find(|entry| entry.path == target).unwrap();
        assert_eq!(entry.original.as_ref(), Some(&original));
        fs::write(&original, b"replacement").unwrap();
        assert!(trash.restore(entry).is_err());
        assert_eq!(fs::read(&original).unwrap(), b"replacement");
        fs::remove_file(&original).unwrap();
        assert_eq!(trash.restore(entry).unwrap(), original);
        assert_eq!(fs::read(&original).unwrap(), b"original");
        assert!(!target.exists());
    }

    /// A Trash another tool made readable (0755, as KIO and GIO leave it) is used; one others
    /// can write to is refused and nothing moves.
    #[test]
    fn a_readable_trash_is_used_and_a_writable_one_refused() {
        use std::os::unix::fs::PermissionsExt;
        let temp = crate::test_tempdir();
        let data = temp.path().join("data");
        let base = data.join("Trash");
        for dir in [base.join("files"), base.join("info")] {
            fs::create_dir_all(&dir).unwrap();
        }
        let chmod = |mode: u32| {
            for dir in [&base, &base.join("files"), &base.join("info")] {
                fs::set_permissions(dir, fs::Permissions::from_mode(mode)).unwrap();
            }
        };
        chmod(0o755);
        let trash = Trash::new(&data);
        let original = temp.path().join("a.txt");
        fs::write(&original, b"a").unwrap();
        let target = trash.put(&original).unwrap();
        assert!(!original.exists() && target.exists());
        assert_eq!(
            trash.entries().unwrap().len(),
            1,
            "listed in the Trash view"
        );

        chmod(0o777);
        let other = temp.path().join("b.txt");
        fs::write(&other, b"b").unwrap();
        let e = trash.put(&other).unwrap_err();
        assert!(format!("{e:#}").contains("other users"), "{e:#}");
        assert!(other.exists());
        chmod(0o700);
    }

    #[test]
    fn permanent_removal_from_trash_does_not_follow_links() {
        let temp = crate::test_tempdir();
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), b"outside").unwrap();
        let original = temp.path().join("folder");
        fs::create_dir(&original).unwrap();
        symlink(&outside, original.join("external-directory")).unwrap();
        let trash = Trash::new(&temp.path().join("data"));
        let target = trash.put(&original).unwrap();
        let entries = trash.entries().unwrap();
        trash
            .delete(entries.iter().find(|entry| entry.path == target).unwrap())
            .unwrap();
        assert!(!target.exists());
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"outside");
    }
}
