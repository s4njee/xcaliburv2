//! WIN-O08. Delete by checked handle, using metadata-only, non-recalling enumeration.

use super::*;
use super::{
    disk_usage::DiskUsageProtection,
    enumeration::{DirectoryIds, ListedEntry, OPAQUE_ATTRIBUTES, SHAPE_ATTRIBUTES},
    transfer::unlink_plain,
};
use std::fmt;
use windows_sys::Wdk::Storage::FileSystem::FILE_OPEN_NO_RECALL;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_READONLY, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_FORCE_IMAGE_SECTION_CHECK,
    FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
    FILE_DISPOSITION_INFO_EX, FILE_LIST_DIRECTORY, FileDispositionInfoEx,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOnlyPolicy {
    Keep,
    /// The user confirmed permanent deletion including read-only files. Never clear the
    /// attribute, which can also affect an unselected hard link to the same file.
    DeleteConfirmed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeleteProgress {
    /// Links whose removal was accepted and whose deletion handle was closed.
    pub removed: u64,
}

#[derive(Debug)]
pub struct DeleteFailure {
    pub progress: DeleteProgress,
    /// Literal path relative to the retained selection parent.
    pub entry: PathBuf,
    pub source: io::Error,
}

impl fmt::Display for DeleteFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Permanent deletion stopped after {} removals at {} ({})",
            self.progress.removed,
            self.entry.display(),
            self.source
        )
    }
}

impl std::error::Error for DeleteFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

#[derive(Debug)]
pub struct ReadOnlyNeedsConfirmation;

impl fmt::Display for ReadOnlyNeedsConfirmation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Read-only file needs separate confirmation for permanent deletion")
    }
}

impl std::error::Error for ReadOnlyNeedsConfirmation {}

/// A remote selection has no transferable local identity. Keep the original
/// no-follow delete handle through the prompt instead of promising to reopen it.
#[derive(Debug)]
pub struct HeldRemoteDelete {
    file: MetadataHandle,
    expected: Stamp,
    name: std::ffi::OsString,
}

impl HeldRemoteDelete {
    pub fn name(&self) -> &OsStr {
        &self.name
    }

    pub fn confirm(
        self,
        mut progress: impl FnMut(&Path, DeleteProgress) -> io::Result<()>,
    ) -> Result<DeleteProgress, DeleteFailure> {
        let mut walk = Walk {
            path: PathBuf::from(&self.name),
            progress: DeleteProgress::default(),
            readonly: ReadOnlyPolicy::Keep,
            checkpoint: &mut progress,
            remote: true,
            plain: false,
            protection: None,
            known: &mut |_, _| Ok(()),
        };
        let scope = match local_identity(self.expected) {
            Ok(share) => IdentityScope::Local(share, self.expected.reliability),
            Err(_) => IdentityScope::Remote(self.expected.file_id),
        };
        let result = walk
            .poll()
            .and_then(|()| walk.run_held(self.file, self.expected, scope));
        match result {
            Ok(()) => Ok(walk.progress),
            Err(source) => Err(DeleteFailure {
                progress: walk.progress,
                entry: walk.path,
                source,
            }),
        }
    }
}

enum IdentityScope {
    Local((VolumeGuid, u64), Reliability),
    Remote(FileId),
}

impl IdentityScope {
    fn directory_ids(&self) -> DirectoryIds {
        match self {
            Self::Remote(FileId::Legacy { .. }) => DirectoryIds::Short,
            Self::Local(_, reliability) => DirectoryIds::of(*reliability),
            _ => DirectoryIds::Extended,
        }
    }

    fn matches_child(&self, stamp: Stamp, item: &ListedEntry) -> io::Result<bool> {
        if stamp.delete_pending || stamp.attributes & SHAPE_ATTRIBUTES != item.shape {
            return Ok(false);
        }
        let expected = match self {
            Self::Local(volume, reliability) => {
                if local_identity(stamp)? != *volume || stamp.reliability != *reliability {
                    return Ok(false);
                }
                // Some exFAT and server listings leave the ID out.
                if *reliability == Reliability::InPlace && item.id == [0; 16] {
                    return Ok(stamp.created == crate::file_identity::NO_DATE
                        || item.created == stamp.created);
                }
                FileId::Full {
                    serial: volume.1,
                    id: item.id,
                }
            }
            Self::Remote(FileId::Full { serial, .. }) => FileId::Full {
                serial: *serial,
                id: item.id,
            },
            Self::Remote(FileId::Legacy { serial, .. }) => {
                let id = u64::from_ne_bytes(item.id[..8].try_into().expect("64-bit file ID"));
                if id == 0 || item.created == 0 || item.created != stamp.created {
                    return Ok(false);
                }
                FileId::Legacy {
                    serial: *serial,
                    id,
                }
            }
        };
        Ok(stamp.file_id == expected)
    }
}

impl Directory {
    pub fn is_remote_delete_location(&self) -> io::Result<bool> {
        self.is_remote()
    }

    pub fn hold_remote_delete(&self, name: &OsStr) -> io::Result<HeldRemoteDelete> {
        if !self.is_remote_delete_location()? {
            return Err(unsupported("Expected a remote Windows delete location"));
        }
        // Read the shape without taking write permissions, then verify on the exact
        // handle used for any eventual deletion. Never follow the leaf.
        let probe = self.open_delete_entry(name, false, false)?;
        let observed = probe.stamp()?;
        drop(probe);
        let is_directory = can_list(observed.attributes);
        let file = self.open_delete_entry(name, true, is_directory)?;
        let live = file.stamp()?;
        // SMB can give a short-lived metadata probe a cached directory mtime.
        // Match the object and kind across the opens, then snapshot the held handle.
        let same = if is_directory {
            observed.file_id == live.file_id
                && observed.created != 0
                && observed.created == live.created
                && observed.directory
                && live.directory
                && observed.attributes == live.attributes
        } else {
            live == observed
        };
        if observed.delete_pending
            || live.delete_pending
            || matches!(live.file_id, FileId::Legacy { id: 0, .. })
            || !same
        {
            return Err(io::Error::other(
                crate::file_identity::RecheckError::Changed,
            ));
        }
        Ok(HeldRemoteDelete {
            file,
            expected: live,
            name: name.to_owned(),
        })
    }

    /// Capture the selection for a permanent-delete prompt. A reparse point is represented
    /// by its own metadata, not that of its target. This acquires no data or delete access.
    pub fn inspect_delete_entry(&self, name: &OsStr) -> io::Result<Stamp> {
        let file = self.open_delete_entry(name, false, false)?;
        let stamp = file.stamp()?;
        local_identity(stamp)?;
        Ok(stamp)
    }

    /// Inspect one Disk Usage selection before offering destructive confirmation.
    pub fn inspect_disk_usage_delete(&self, name: &OsStr) -> io::Result<Stamp> {
        let policy = DiskUsageProtection::current()?;
        let file = self.open_delete_entry(name, false, false)?;
        let stamp = file.stamp()?;
        policy.check(&file, stamp)?;
        Ok(stamp)
    }

    /// Execute one already-confirmed selection. Never follow a reparse or retry a mutation.
    /// Failure or cancellation may leave a partially deleted tree, with the removed count.
    pub fn delete_confirmed(
        &self,
        name: &OsStr,
        expected: Stamp,
        readonly: ReadOnlyPolicy,
        checkpoint: impl FnMut(&Path, DeleteProgress) -> io::Result<()>,
    ) -> Result<DeleteProgress, DeleteFailure> {
        self.delete_in_scope(name, expected, readonly, checkpoint, None, &mut |_, _| {
            Ok(())
        })
    }

    /// `delete_confirmed`, only for what `known` accepts. It is asked about each entry below
    /// `name`, by its path from there, while the entry is held for deletion: nobody can write to
    /// it or put another in its place any more.
    pub fn delete_known(
        &self,
        name: &OsStr,
        expected: Stamp,
        readonly: ReadOnlyPolicy,
        mut known: impl FnMut(&Path, Stamp) -> io::Result<()>,
    ) -> Result<DeleteProgress, DeleteFailure> {
        self.delete_in_scope(
            name,
            expected,
            readonly,
            |_, _| Ok(()),
            None,
            &mut |path, stamp| known(path.strip_prefix(name).unwrap_or(path), stamp),
        )
    }

    /// The Disk Usage route repeats its protected-path check on the actual delete handle.
    pub fn delete_disk_usage_confirmed(
        &self,
        name: &OsStr,
        expected: Stamp,
        readonly: ReadOnlyPolicy,
        checkpoint: impl FnMut(&Path, DeleteProgress) -> io::Result<()>,
    ) -> Result<DeleteProgress, DeleteFailure> {
        let protection = DiskUsageProtection::current().map_err(|source| DeleteFailure {
            progress: DeleteProgress::default(),
            entry: PathBuf::from(name),
            source,
        })?;
        self.delete_in_scope(
            name,
            expected,
            readonly,
            checkpoint,
            Some(protection),
            &mut |_, _| Ok(()),
        )
    }

    fn delete_in_scope(
        &self,
        name: &OsStr,
        expected: Stamp,
        readonly: ReadOnlyPolicy,
        mut checkpoint: impl FnMut(&Path, DeleteProgress) -> io::Result<()>,
        protection: Option<DiskUsageProtection>,
        known: &mut dyn FnMut(&Path, Stamp) -> io::Result<()>,
    ) -> Result<DeleteProgress, DeleteFailure> {
        let mut walk = Walk {
            path: PathBuf::from(name),
            progress: DeleteProgress::default(),
            readonly,
            checkpoint: &mut checkpoint,
            remote: false,
            plain: expected.reliability == Reliability::InPlace,
            protection,
            known,
        };
        match walk.run(self, name, expected) {
            Ok(()) => Ok(walk.progress),
            Err(source) => Err(DeleteFailure {
                progress: walk.progress,
                entry: walk.path,
                source,
            }),
        }
    }

    fn open_delete_entry(
        &self,
        name: &OsStr,
        for_delete: bool,
        list: bool,
    ) -> io::Result<MetadataHandle> {
        let mut access = ENTRY_ACCESS;
        if for_delete {
            access |= DELETE;
            if self.is_in_place()? {
                // To delete a read-only file.
                access |= FILE_WRITE_ATTRIBUTES;
            }
        }
        if list {
            access |= FILE_LIST_DIRECTORY | FILE_TRAVERSE;
        }
        self.relative_open(
            component_wide(name)?,
            RelativeOpen {
                access,
                share: if for_delete { FILE_SHARE_READ } else { SHARE },
                // FILE_DIRECTORY_FILE is incompatible with FILE_OPEN_NO_RECALL on NTFS.
                // Open without that type hint and verify shape and identity before the
                // first query. Even if a name was swapped, no data stream is read.
                options: FILE_OPEN_NO_RECALL,
                disposition: FILE_OPEN,
                attributes: 0,
                // Only leaf opens omit OBJ_DONT_REPARSE. The sole component stays under
                // the checked parent and opens the reparse itself, with no data access.
                object_attributes: if list { OBJ_DONT_REPARSE } else { 0 },
                retry_locks: true,
            },
        )
        .map(MetadataHandle)
    }
}

struct Walk<'a, F> {
    path: PathBuf,
    progress: DeleteProgress,
    readonly: ReadOnlyPolicy,
    checkpoint: &'a mut F,
    remote: bool,
    /// FAT, exFAT or a share, which know only the plain deletion and no read-only override.
    plain: bool,
    protection: Option<DiskUsageProtection>,
    /// Refuses an entry that was not there when the deletion was decided on.
    known: &'a mut dyn FnMut(&Path, Stamp) -> io::Result<()>,
}

impl<F: FnMut(&Path, DeleteProgress) -> io::Result<()>> Walk<'_, F> {
    fn poll(&mut self) -> io::Result<()> {
        (self.checkpoint)(&self.path, self.progress)
    }

    fn run(&mut self, parent: &Directory, name: &OsStr, expected: Stamp) -> io::Result<()> {
        self.poll()?;
        let volume = local_identity(expected)?;
        let root = parent.open_delete_entry(name, true, can_list(expected.attributes))?;
        self.run_held(
            root,
            expected,
            IdentityScope::Local(volume, expected.reliability),
        )
    }

    fn run_held(
        &mut self,
        root: MetadataHandle,
        expected: Stamp,
        scope: IdentityScope,
    ) -> io::Result<()> {
        let is_dir = can_list(expected.attributes);
        let live = root.stamp()?;
        if live != expected {
            return Err(io::Error::other(
                crate::file_identity::RecheckError::Changed,
            ));
        }
        if let Some(policy) = &self.protection {
            policy.check(&root, live)?;
        }
        if !is_dir {
            return self.remove(root, expected.attributes & SHAPE_ATTRIBUTES);
        }

        let mut buffer = vec![0u64; 8192];
        let directory_ids = scope.directory_ids();
        let mut stack = vec![self.frame(root, &mut buffer, directory_ids)?];
        // A single scan per retained directory. Never rescan for and delete entries
        // added after enumeration, even if they prevent removal of the parent.
        loop {
            let frame = stack.last_mut().expect("the root frame is retained");
            if let Some(item) = frame.children.next() {
                self.path.push(&item.name);
                self.poll()?;
                let is_dir = can_list(item.shape);
                let child = frame
                    .directory
                    .open_delete_entry(&item.name, true, is_dir)?;
                let stamp = child.stamp()?;
                if !scope.matches_child(stamp, &item)? {
                    return Err(io::Error::other(
                        crate::file_identity::RecheckError::Changed,
                    ));
                }
                (self.known)(&self.path, stamp)?;
                if is_dir {
                    stack.push(self.frame(child, &mut buffer, directory_ids)?);
                } else {
                    self.remove(child, item.shape)?;
                    self.path.pop();
                }
            } else {
                let frame = stack.pop().expect("the current frame exists");
                self.remove(frame.directory.0, FILE_ATTRIBUTE_DIRECTORY)?;
                if stack.is_empty() {
                    return Ok(());
                }
                self.path.pop();
            }
        }
    }

    fn frame(
        &mut self,
        file: MetadataHandle,
        buffer: &mut [u64],
        mut directory_ids: DirectoryIds,
    ) -> io::Result<Frame> {
        let directory = Directory(file);
        directory.check_directory()?;
        let mut children = Vec::new();
        let mut restart = true;
        loop {
            self.poll()?;
            directory.check_directory()?;
            let Some(batch) = directory_ids.batch(&directory, buffer, restart)? else {
                break;
            };
            directory_ids.parse(batch, &mut children)?;
            restart = false;
        }
        if self.protection.is_some()
            && children
                .iter()
                .any(|entry| entry.shape & OPAQUE_ATTRIBUTES != 0)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Disk Usage cannot delete a tree containing links, mounted folders or offline items",
            ));
        }
        Ok(Frame {
            directory,
            children: children.into_iter(),
        })
    }

    fn remove(&mut self, file: MetadataHandle, shape: u32) -> io::Result<()> {
        self.poll()?;
        let attributes = file.attributes()?;
        if attributes & SHAPE_ATTRIBUTES != shape {
            return Err(io::Error::other(
                crate::file_identity::RecheckError::Changed,
            ));
        }
        let mut flags = FILE_DISPOSITION_FLAG_DELETE
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
            | FILE_DISPOSITION_FLAG_FORCE_IMAGE_SECTION_CHECK;
        if self.readonly == ReadOnlyPolicy::DeleteConfirmed {
            flags |= FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE;
        } else if attributes & FILE_ATTRIBUTE_DIRECTORY == 0
            && attributes & FILE_ATTRIBUTE_READONLY != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                ReadOnlyNeedsConfirmation,
            ));
        }
        if self.plain && attributes & FILE_ATTRIBUTE_READONLY != 0 {
            if attributes & FILE_ATTRIBUTE_DIRECTORY == 0 && !file.is_unaliased_file()? {
                return Err(unsupported(
                    "This read-only file has another name on the server, which would change too",
                ));
            }
            let basic = FILE_BASIC_INFO {
                FileAttributes: match attributes & !FILE_ATTRIBUTE_READONLY {
                    0 => FILE_ATTRIBUTE_NORMAL,
                    rest => rest,
                },
                ..Default::default()
            };
            // SAFETY: the held handle was opened with FILE_WRITE_ATTRIBUTES on these volumes,
            // and `basic` is the exact input layout of FileBasicInfo.
            let ok = unsafe {
                SetFileInformationByHandle(
                    file.0.as_raw_handle(),
                    FileBasicInfo,
                    ptr::from_ref(&basic).cast(),
                    size_of::<FILE_BASIC_INFO>() as u32,
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        if self.remote || self.plain {
            // SMB's baseline disposition acts on this exact handle and takes effect
            // when it closes. It does not require the optional POSIX disposition.
            unlink_plain(&file)?;
            drop(file);
            self.progress.removed += 1;
            return Ok(());
        }
        let disposition = FILE_DISPOSITION_INFO_EX { Flags: flags };
        // SAFETY: the checked, synchronous delete handle and the exact C layout remain live.
        // Applies to the opened object/link, not to a replacement pathname or reparse target.
        let result = unsafe {
            SetFileInformationByHandle(
                file.0.as_raw_handle(),
                FileDispositionInfoEx,
                ptr::from_ref(&disposition).cast(),
                size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
            )
        };
        if result == 0 {
            return Err(io::Error::last_os_error());
        }
        drop(file);
        self.progress.removed += 1;
        Ok(())
    }
}

fn local_identity(stamp: Stamp) -> io::Result<(VolumeGuid, u64)> {
    if let (Some(guid), FileId::Full { serial, .. }) = (stamp.volume_guid, stamp.file_id)
        && stamp.reliability.is_tracked()
        && !stamp.delete_pending
    {
        Ok((guid, serial))
    } else {
        Err(unsupported(
            "Permanent deletion requires a stable local Windows file identity",
        ))
    }
}

fn can_list(attributes: u32) -> bool {
    attributes & SHAPE_ATTRIBUTES == FILE_ATTRIBUTE_DIRECTORY
}

struct Frame {
    directory: Directory,
    children: std::vec::IntoIter<ListedEntry>,
}
