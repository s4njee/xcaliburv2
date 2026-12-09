//! Freedesktop Trash directories and byte-safe .trashinfo records.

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
use crate::tree::{Dir, PinnedDir, Stamp};

#[derive(Clone, Debug)]
pub struct Trash {
    home: PathBuf,
}

#[derive(Clone, Debug)]
struct TrashDirectory {
    base: PathBuf,
    volume: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct TrashEntry {
    pub path: PathBuf,
    pub original: PathBuf,
    pub deletion_date: String,
    directory: TrashDirectory,
    identity: Stamp,
    marker: OsString,
}

pub(crate) struct Trashed {
    pub path: PathBuf,
    pub identity: Stamp,
}

type PrepareMove<'a> = &'a mut dyn FnMut(&Path) -> anyhow::Result<()>;

impl Trash {
    pub fn new(data_home: &Path) -> Self {
        Self {
            home: data_home.join("Trash"),
        }
    }

    pub fn put(&self, path: &Path) -> anyhow::Result<PathBuf> {
        xx_core::shares::refuse_writes(path)?;
        let source = PinnedDir::resolve(path.parent().context("Missing source folder")?)?;
        let name = path.file_name().context("Cannot trash a filesystem root")?;
        let identity = source
            .open()?
            .stamp(name)?
            .context("Source no longer exists")?;
        self.put_checked(&source, name, identity, |_, _, _| Ok(()))
            .map(|entry| entry.path)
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
        mut verify: impl FnMut(&Dir, &OsStr, Stamp) -> anyhow::Result<()>,
        mut prepare: Option<PrepareMove<'_>>,
    ) -> anyhow::Result<Trashed> {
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
                    files.sync()?;
                    parent.sync()?;
                    return Ok(Trashed {
                        path: stored,
                        identity: result?,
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
            .context("This volume does not have a writable Trash")?;
        Ok(fallback)
    }

    pub fn entries(&self) -> anyhow::Result<Vec<TrashEntry>> {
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
                            original,
                            deletion_date,
                            directory: directory.clone(),
                            identity,
                            marker,
                        });
                    }
                }
            }
        }
        entries.sort_by(|a, b| {
            b.deletion_date
                .cmp(&a.deletion_date)
                .then_with(|| a.path.cmp(&b.path))
        });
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
        self.entries()?
            .into_iter()
            .find(|item| item.path == stored && item.original == original && item.identity == found)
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
        if let Some(entry) = self.entries()?.into_iter().find(|entry| {
            entry.path == path && entry.identity == identity && entry.original == original_path
        }) {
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
        let (files, info) = entry.directory.open(false)?;
        let (original, date) = entry.directory.read_marker(&info, &entry.marker)?;
        ensure!(
            original == entry.original && date == entry.deletion_date,
            "Trash metadata changed"
        );
        xx_core::shares::refuse_writes(&original)?;
        let name = entry.path.file_name().context("Missing Trash filename")?;
        let destination =
            PinnedDir::resolve(original.parent().context("Missing original folder")?)?;
        if let Some(recorded_parent) = recorded_parent {
            ensure!(
                destination.inode == recorded_parent.inode,
                "Original folder changed"
            );
        }
        if let Some(volume) = &entry.directory.volume {
            ensure!(
                destination.path.0.starts_with(volume),
                "Original folder leaves the source volume"
            );
        }
        let target = destination.open()?;
        let identity = files
            .stamp(name)?
            .context("Item is no longer in the Trash")?;
        let _device = Reservation::acquire(
            HashSet::from([identity.inode.dev, destination.inode.dev]),
            || Ok(()),
        )?;
        let target_name = original.file_name().context("Missing original filename")?;
        ensure!(
            identity == entry.identity && files.stamp(name)? == Some(identity),
            "Trash entry changed"
        );
        let moved = if strict {
            crate::publish_noreplace(&files, Path::new(name), &target, Path::new(target_name))
        } else {
            files.rename(name, &target, target_name)
        };
        moved.context("Restoring item from the Trash")?;
        let restored = target
            .stamp(target_name)?
            .filter(|stamp| identity.matches_after_rename(*stamp));
        let Some(restored) = restored else {
            target
                .rename(target_name, &files, name)
                .context("Could not return the changed item to the Trash")?;
            bail!("Trash entry changed during restore");
        };
        target.sync()?;
        files.sync()?;
        info.unlink(&entry.marker)?;
        info.sync()?;
        Ok((destination.path.0.join(target_name), restored))
    }

    pub fn delete(&self, entry: &TrashEntry) -> anyhow::Result<()> {
        let (files, info) = entry.directory.open(false)?;
        let (original, date) = entry.directory.read_marker(&info, &entry.marker)?;
        ensure!(
            original == entry.original && date == entry.deletion_date,
            "Trash metadata changed"
        );
        let _device = Reservation::acquire(HashSet::from([files.inode()?.dev]), || Ok(()))?;
        let name = entry.path.file_name().context("Missing Trash filename")?;
        ensure!(
            files.stamp(name)? == Some(entry.identity),
            "Trash entry changed"
        );
        files.erase(name)?;
        files.sync()?;
        info.unlink(&entry.marker)?;
        info.sync()?;
        Ok(())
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
    let mut key = name[..name.len().min(200)].to_vec();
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
    fn trash_and_restore_preserve_byte_names_and_never_replace() {
        let temp = tempfile::tempdir().unwrap();
        let original = temp.path().join(OsStr::from_bytes(b"a-\xff\n %"));
        fs::write(&original, b"original").unwrap();
        let trash = Trash::new(&temp.path().join("data"));
        let target = trash.put(&original).unwrap();
        assert!(!original.exists());
        assert_eq!(fs::read(&target).unwrap(), b"original");
        let entries = trash.entries().unwrap();
        let entry = entries.iter().find(|entry| entry.path == target).unwrap();
        assert_eq!(entry.original, original);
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
        let temp = tempfile::tempdir().unwrap();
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
        let temp = tempfile::tempdir().unwrap();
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
