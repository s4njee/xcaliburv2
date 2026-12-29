//! Single-component Windows opens rooted at a live directory handle (WIN-O01/D13).
//!
//! A retained handle identifies a directory object, not its current pathname. Opening a
//! child after a rename stays with the retained object. This does not freeze the directory's
//! name or authorize traversal through an ancestor of the drive/share/volume root.

pub mod attributes;
pub mod content;
pub mod copy;
pub mod delete;
pub mod disk_usage;
mod edit;
mod enumeration;
pub mod link_copy;
pub mod links;
pub mod rename;
pub mod transfer;
pub mod trash;

use crate::errors::retry_lock;
use crate::file_identity::{
    FileId, FileSystem, MetadataHandle, Reliability, Stamp, VolumeGuid, valid_component,
    validate_path,
};
pub use crate::restart_manager::LockHolder;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf};
use std::ptr;
use windows_sys::Wdk::{
    Foundation::OBJECT_ATTRIBUTES,
    Storage::FileSystem::{
        FILE_CREATE, FILE_DELETE_ON_CLOSE, FILE_DIRECTORY_FILE, FILE_INFORMATION_CLASS,
        FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION,
        FILE_SYNCHRONOUS_IO_NONALERT, FileFsDeviceInformation, FileRenameInformation,
        NTCREATEFILE_CREATE_DISPOSITION, NtCreateFile, NtFlushBuffersFileEx,
        NtQueryVolumeInformationFile, NtSetInformationFile,
    },
    System::SystemServices::{
        FILE_FS_DEVICE_INFORMATION, FILE_REMOTE_DEVICE, FILE_REMOVABLE_MEDIA,
    },
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_CALL_NOT_IMPLEMENTED, ERROR_INVALID_FUNCTION,
        ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, GENERIC_READ,
        GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, NTSTATUS, OBJ_DONT_REPARSE,
        RtlNtStatusToDosError, STATUS_REPARSE_POINT_ENCOUNTERED, UNICODE_STRING,
    },
    Storage::FileSystem::{
        DELETE, FILE_ADD_FILE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN,
        FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
        FILE_WRITE_ATTRIBUTES, FileBasicInfo, SYNCHRONIZE, SetFileInformationByHandle,
    },
    System::{IO::IO_STATUS_BLOCK, WindowsProgramming::FILE_CREATED},
};

const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
const ENTRY_ACCESS: u32 = FILE_READ_ATTRIBUTES | SYNCHRONIZE;
const DIRECTORY_ACCESS: u32 = ENTRY_ACCESS | FILE_TRAVERSE;
const STAGE_ATTRIBUTES: u32 = FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;

#[derive(Clone, Copy)]
struct RelativeOpen {
    access: u32,
    share: u32,
    options: u32,
    disposition: NTCREATEFILE_CREATE_DISPOSITION,
    attributes: u32,
    object_attributes: u32,
    retry_locks: bool,
}

#[derive(Debug)]
pub struct Directory(MetadataHandle);

/// An acknowledged Windows flush is not a promise about the device's own power-loss behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlushStatus {
    Acknowledged,
    Unconfirmed(FlushLimit),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlushLimit {
    Remote,
    FatOrExfat,
    Removable,
    UnknownVolume,
    Unsupported(i32),
    AccessDenied,
}

/// How sure a flush has to be when it returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flush {
    /// It is on the disk.
    Now,
    /// Its data has gone to the drive, whose own memory may still hold it, and what the file
    /// system notes about it hasn't. Nothing may rely on it before [`Directory::sync_drive`],
    /// which is the way git makes sure of many small files on Windows (`core.fsyncMethod=batch`).
    /// Only a fixed NTFS drive makes a difference; anywhere else this is [`Now`](Self::Now).
    Data,
}

/// The file that [`Directory::sync_drive`] makes for a moment.
pub const SYNC: &str = ".xxpart-sync";

/// A newly created staging file. Flush the same data handle before closing it, rather than
/// opening an existing file for write access just to flush it. That open can itself alter NTFS
/// change time, which the publication and journal must continue to check exactly.
pub struct StagedWriter<'a> {
    parent: &'a Directory,
    name: &'a OsStr,
    writer: MetadataHandle,
}

impl Write for StagedWriter<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.writer.0.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.0.flush()
    }
}

#[derive(Debug)]
pub struct FinishedFile {
    stamp: Stamp,
    flush_status: FlushStatus,
}

impl FinishedFile {
    pub fn stamp(&self) -> Stamp {
        self.stamp
    }

    pub fn flush_status(&self) -> FlushStatus {
        self.flush_status
    }
}

impl StagedWriter<'_> {
    pub fn finish(self) -> io::Result<FinishedFile> {
        self.finish_with(Flush::Now)
    }

    fn finish_with(self, flush: Flush) -> io::Result<FinishedFile> {
        let native_status = self.parent.flush_file(&self.writer.0, flush)?;
        let flush_status = self
            .parent
            .flush_limit()?
            .map_or(native_status, FlushStatus::Unconfirmed);
        let written = self.writer.stamp()?;
        // Acquire the checked metadata handle while the writer still prevents delete and new
        // data writers. Read the final times after the writer closes, when Windows publishes them.
        let held = self.parent.open_entry(self.name)?;
        let peer = held.stamp()?;
        if peer.file_id != written.file_id || peer.volume_guid != written.volume_guid {
            return Err(io::Error::other(
                "The staging name no longer binds the file that was flushed",
            ));
        }
        drop(self.writer);
        // Windows' WebDAV client sends the file when it is closed, and only a new handle knows what
        // the server made of it.
        let held = if held.is_unnumbered()? {
            drop(held);
            self.parent.open_entry(self.name)?
        } else {
            held
        };
        let stamp = held.stamp()?;
        if stamp.file_id != written.file_id
            || stamp.volume_guid != written.volume_guid
            || stamp.created != written.created
            || stamp.len != written.len
            || stamp.directory
            || stamp.delete_pending
            || stamp.is_reparse_point()
        {
            return Err(io::Error::other(
                "The staged file changed while finishing its data flush",
            ));
        }
        Ok(FinishedFile {
            stamp,
            flush_status,
        })
    }
}

impl Directory {
    /// Walk an already absolute verbatim path from its drive, UNC share or volume root.
    /// Each child directory is acquired from the previous handle without following junctions or
    /// symbolic links. A folder that a drive is mounted in leads to that drive: only an
    /// administrator can make one, and it is where the drive is.
    pub fn open_verbatim(path: &Path) -> io::Result<Self> {
        validate_path(path)?;
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(invalid("Missing verbatim filesystem prefix"));
        };
        let mut root = prefix.as_os_str().to_os_string();
        root.push("\\");
        let mut dir = Self::open_root(Path::new(&root), SHARE)?;
        for component in components {
            match component {
                Component::RootDir => (),
                Component::Normal(name) => {
                    dir = match dir.open_dir(name) {
                        Err(error) if is_link_refusal(&error) => match dir.drive_in(name, SHARE)? {
                            Some((_, root)) => Self::open_root(&root, SHARE)?,
                            None => return Err(error),
                        },
                        child => child?,
                    }
                }
                _ => return Err(invalid("Expected a literal Windows path component")),
            }
        }
        Ok(dir)
    }

    /// The top folder of a drive, a share or a volume, by its path with a last backslash.
    fn open_root(root: &Path, share: u32) -> io::Result<Self> {
        let root = OpenOptions::new()
            .access_mode(DIRECTORY_ACCESS)
            .share_mode(share)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(root)?;
        Self::from_file(root)
    }

    /// The folder `name` itself, and the root of the volume that is mounted in it, if one is.
    fn drive_in(&self, name: &OsStr, share: u32) -> io::Result<Option<(MetadataHandle, PathBuf)>> {
        let folder = self.relative_open(
            component_wide(name)?,
            RelativeOpen {
                access: ENTRY_ACCESS,
                share,
                options: FILE_DIRECTORY_FILE,
                disposition: FILE_OPEN,
                attributes: 0,
                // The item itself is opened, which follows nothing.
                object_attributes: 0,
                retry_locks: true,
            },
        )?;
        let folder = MetadataHandle(folder);
        Ok(link_copy::volume_of(&folder)?.map(|root| (folder, root)))
    }

    fn from_file(file: File) -> io::Result<Self> {
        let dir = Self(MetadataHandle(file));
        dir.check_directory()?;
        Ok(dir)
    }

    fn check_directory(&self) -> io::Result<()> {
        let attributes = self.0.attributes()?;
        refuse_reparse(attributes)?;
        if attributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "Expected a Windows directory",
            ));
        }
        Ok(())
    }

    pub fn volume_path(&self) -> io::Result<PathBuf> {
        self.0.volume_path()
    }

    /// Where to find this folder again, on a network share too.
    pub fn locator(&self) -> io::Result<PathBuf> {
        self.0.locator()
    }

    pub fn stamp(&self) -> io::Result<Stamp> {
        self.0.stamp()
    }

    /// Open a child directory by a single name. Does not reopen this directory by path.
    pub fn open_dir(&self, name: &OsStr) -> io::Result<Self> {
        Self::from_file(self.relative(
            name,
            DIRECTORY_ACCESS,
            SHARE,
            FILE_DIRECTORY_FILE,
            FILE_OPEN,
            0,
        )?)
    }

    /// Open a child for metadata only, refusing a final reparse point as well.
    pub fn open_entry(&self, name: &OsStr) -> io::Result<MetadataHandle> {
        let entry = MetadataHandle(self.relative(name, ENTRY_ACCESS, SHARE, 0, FILE_OPEN, 0)?);
        refuse_reparse(entry.attributes()?)?;
        Ok(entry)
    }

    /// Best-effort diagnostics for the inspected local file, never authority to mutate it.
    /// The original operation error must remain visible if Restart Manager returns no names.
    pub fn lock_holders(&self, name: &OsStr, expected: Stamp) -> io::Result<Vec<LockHolder>> {
        if expected.directory {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Lock lookup requires a local file",
            ));
        }
        let entry = self.open_entry(name)?;
        let check = |handle: &MetadataHandle| -> io::Result<()> {
            expected
                .require_unchanged(handle.stamp()?)
                .map_err(io::Error::other)
        };
        check(&entry)?;
        let path = entry.diagnostic_drive_path()?;
        let holders = crate::restart_manager::lock_holders(&path)?;
        check(&self.open_entry(name)?)?;
        // A parent's binding can move while the API resolves its path. Confirm the
        // inspected object still has that drive path, even though its handle stayed live.
        if path != entry.diagnostic_drive_path()? {
            return Err(io::Error::other("File moved during lock lookup"));
        }
        Ok(holders)
    }

    /// Create a new hidden staging directory. Neither an existing directory nor a reparse
    /// point is adopted. A failure after a successful create can leave an empty stage for
    /// inspection; this method does not remove a name on failure.
    pub fn create_stage(&self, name: &str) -> io::Result<Self> {
        validate_stage_name(name)?;
        let stage = Self::from_file(self.relative(
            OsStr::new(name),
            DIRECTORY_ACCESS | FILE_WRITE_ATTRIBUTES,
            SHARE,
            FILE_DIRECTORY_FILE,
            FILE_CREATE,
            STAGE_ATTRIBUTES,
        )?)?;
        stage.confirm_stage_attributes()?;
        Ok(stage)
    }

    /// Exclusively create a new, visible directory. The returned handle is the claim.
    /// No existing entry is adopted, and this does not authorize replacing anything by name.
    pub fn claim_folder(&self, name: &OsStr) -> io::Result<Self> {
        self.rename_volume()?;
        Self::from_file(self.relative(
            name,
            DIRECTORY_ACCESS,
            SHARE,
            FILE_DIRECTORY_FILE,
            FILE_CREATE,
            0,
        )?)
    }

    /// Move a checked file or directory into `self`, never replacing an existing entry.
    /// Both parents must be retained handles on the same supported local volume.
    pub fn publish_from(
        &self,
        from: &Self,
        source_name: &OsStr,
        expected: Stamp,
        target_name: &OsStr,
    ) -> io::Result<()> {
        self.publish_retaining(from, source_name, expected, target_name, 0)?;
        Ok(())
    }

    // Return the same source handle after it was published. Copy can use it to repair metadata
    // changed by the native rename without reopening the destination name.
    fn publish_retaining(
        &self,
        from: &Self,
        source_name: &OsStr,
        expected: Stamp,
        target_name: &OsStr,
        extra_access: u32,
    ) -> io::Result<MetadataHandle> {
        let rename = RenameRequest::new(self.0.0.as_raw_handle(), target_name)?;
        self.require_same_publication_volume(from)?;
        // Until this handle closes, other opens cannot acquire data-write or delete access to
        // the source. The handle that passed the comparison is the rename source.
        let source = MetadataHandle(from.relative(
            source_name,
            ENTRY_ACCESS | DELETE | extra_access,
            FILE_SHARE_READ,
            0,
            FILE_OPEN,
            0,
        )?);
        expected
            .require_unchanged(source.stamp()?)
            .map_err(io::Error::other)?;
        self.rename_checked_handle(&source, &rename)?;
        Ok(source)
    }

    fn rename_checked_handle(
        &self,
        source: &MetadataHandle,
        rename: &RenameRequest,
    ) -> io::Result<()> {
        self.check_directory()?;
        // The request's replace flag is zero, except in `replace_from`.
        send_rename(source, rename, FileRenameInformation)
    }

    /// Check both held directories before recording an intent that requires native rename.
    pub fn require_same_publication_volume(&self, other: &Self) -> io::Result<()> {
        if self.rename_volume()? != other.rename_volume()? {
            return Err(io::Error::new(
                io::ErrorKind::CrossesDevices,
                "Publication requires both directories on the same Windows volume",
            ));
        }
        Ok(())
    }

    /// Open one exclusively held journal in the caller's dedicated jobs directory. Keep the
    /// returned handle for both reads and writes. No reparse, aliases, or truncating open.
    pub fn open_journal(&self, name: &OsStr, create: bool) -> io::Result<File> {
        self.publication_volume()?;
        let file = MetadataHandle(self.relative_open(
            component_wide(name)?,
            RelativeOpen {
                access: GENERIC_READ | GENERIC_WRITE | SYNCHRONIZE,
                // Read-side clients can open a handle but cannot read the locked range.
                // Deny write and delete sharing even to clients which ignore journal locks.
                share: FILE_SHARE_READ,
                options: FILE_NON_DIRECTORY_FILE,
                disposition: if create { FILE_CREATE } else { FILE_OPEN },
                attributes: 0,
                object_attributes: OBJ_DONT_REPARSE,
                retry_locks: false,
            },
        )?);
        refuse_reparse(file.attributes()?)?;
        file.require_single_file_link()?;
        crate::journal_lock::try_lock(&file.0)?;
        Ok(file.0)
    }

    /// Exclusively create a staging file. `finish` flushes the writer before closing it.
    pub fn create_staged_file<'a>(&'a self, name: &'a OsStr) -> io::Result<StagedWriter<'a>> {
        let writer = MetadataHandle(self.relative(
            name,
            GENERIC_WRITE | ENTRY_ACCESS,
            FILE_SHARE_READ,
            FILE_NON_DIRECTORY_FILE,
            FILE_CREATE,
            0,
        )?);
        refuse_reparse(writer.attributes()?)?;
        Ok(StagedWriter {
            parent: self,
            name,
            writer,
        })
    }

    /// Request a namespace flush on the same directory object without reopening its path.
    /// Missing support or rights downgrades the assurance. Device I/O errors are propagated.
    pub fn flush_namespace(&self) -> io::Result<FlushStatus> {
        if let Some(limit) = self.flush_limit()? {
            return Ok(FlushStatus::Unconfirmed(limit));
        }
        let before = self.stamp()?;
        // An empty name opens the held folder itself again. ReOpenFile can't add the right to
        // write to a folder, and without it nothing is flushed.
        let opened = self.relative_open_itself(
            Vec::new(),
            RelativeOpen {
                access: DIRECTORY_ACCESS | FILE_ADD_FILE,
                share: SHARE,
                options: FILE_DIRECTORY_FILE,
                disposition: FILE_OPEN,
                attributes: 0,
                object_attributes: 0,
                retry_locks: true,
            },
        );
        let reopened = match opened {
            Ok(file) => Self::from_file(file)?,
            Err(error) => return flush_result(Err(error)),
        };
        let after = reopened.stamp()?;
        if before.reliability != Reliability::Strong
            || after.reliability != Reliability::Strong
            || before.volume_guid != after.volume_guid
            || before.file_id != after.file_id
            || before.created != after.created
            || before.delete_pending
            || after.delete_pending
            || before.is_reparse_point()
            || after.is_reparse_point()
        {
            return Err(io::Error::other(
                "Could not recheck the Windows directory flush handle",
            ));
        }
        flush_result(reopened.0.0.sync_all())
    }

    /// Make sure of everything on this drive that [`Flush::Data`] was enough for so far. NTFS
    /// writes its notes in order, so those about a file made last take all earlier ones along.
    pub fn sync_drive(&self) -> io::Result<FlushStatus> {
        if let Some(limit) = self.flush_limit()? {
            return Ok(FlushStatus::Unconfirmed(limit));
        }
        if !self.syncs_together()? {
            return Ok(FlushStatus::Acknowledged);
        }
        // Windows says of files that flushing one does this. It doesn't say so of folders.
        let mut file = self.relative(
            OsStr::new(SYNC),
            GENERIC_WRITE | DELETE | ENTRY_ACCESS,
            FILE_SHARE_READ | FILE_SHARE_DELETE,
            FILE_NON_DIRECTORY_FILE | FILE_DELETE_ON_CLOSE,
            FILE_CREATE,
            0,
        )?;
        file.write_all(b"x")?;
        flush_result(file.sync_all())
    }

    /// Whether [`Flush::Data`] does less here, and [`sync_drive`](Self::sync_drive) the rest. On a
    /// stick each file is flushed as well as it can be, since nothing confirms the end.
    fn syncs_together(&self) -> io::Result<bool> {
        Ok(matches!(self.0.file_system()?, FileSystem::Ntfs) && self.flush_limit()?.is_none())
    }

    fn flush_file(&self, file: &File, flush: Flush) -> io::Result<FlushStatus> {
        const FLUSH_FLAGS_FILE_DATA_ONLY: u32 = 1;
        if flush == Flush::Now || !self.syncs_together()? {
            return flush_result(file.sync_all());
        }
        let mut io_status = IO_STATUS_BLOCK::default();
        // SAFETY: a live synchronous handle and a writable status block. The call takes no
        // parameters yet, which is said with none of length 0.
        let status = unsafe {
            NtFlushBuffersFileEx(
                file.as_raw_handle(),
                FLUSH_FLAGS_FILE_DATA_ONLY,
                ptr::null(),
                0,
                &mut io_status,
            )
        };
        if status == 0 {
            Ok(FlushStatus::Acknowledged)
        } else {
            // Whatever it was, the full one says it better, or does it.
            flush_result(file.sync_all())
        }
    }

    fn flush_limit(&self) -> io::Result<Option<FlushLimit>> {
        let characteristics = self.device_characteristics()?;
        if characteristics & FILE_REMOTE_DEVICE != 0 || self.0.is_unnamed() {
            return Ok(Some(FlushLimit::Remote));
        }
        Ok(match self.0.file_system()? {
            FileSystem::Fat | FileSystem::Exfat => Some(FlushLimit::FatOrExfat),
            FileSystem::Nfs | FileSystem::Sftp | FileSystem::Other => {
                Some(FlushLimit::UnknownVolume)
            }
            FileSystem::Ntfs | FileSystem::Refs if characteristics & FILE_REMOVABLE_MEDIA != 0 => {
                Some(FlushLimit::Removable)
            }
            FileSystem::Ntfs | FileSystem::Refs => None,
        })
    }

    /// A volume whose items keep their IDs, so that they can be recognised after a crash
    /// wherever they are.
    fn publication_volume(&self) -> io::Result<(VolumeGuid, u64)> {
        if self.is_remote()? {
            return Err(unsupported(
                "A network share cannot provide the required publication identity",
            ));
        }
        if self.is_fat()? {
            return Err(unsupported(
                "FAT and exFAT cannot provide the required publication identity",
            ));
        }
        self.rename_volume()
    }

    /// FAT or exFAT, as on most sticks and cards.
    pub fn is_fat(&self) -> io::Result<bool> {
        Ok(matches!(
            self.0.file_system()?,
            FileSystem::Fat | FileSystem::Exfat
        ))
    }

    /// On a network share, or a drive that a program makes: see
    /// [`is_unnamed`](crate::volumes::is_unnamed).
    pub fn is_remote(&self) -> io::Result<bool> {
        Ok(self.device_characteristics()? & FILE_REMOTE_DEVICE != 0 || self.0.is_unnamed())
    }

    /// See [`Reliability::InPlace`].
    fn is_in_place(&self) -> io::Result<bool> {
        Ok(self.is_fat()? || self.is_remote()?)
    }

    /// The longest file this volume takes, where that is less than any drive holds.
    pub fn longest_file(&self) -> io::Result<Option<u64>> {
        Ok(matches!(self.0.file_system()?, FileSystem::Fat).then_some(u64::from(u32::MAX)))
    }

    /// A volume or share on which a rename by handle never replaces anything. On a share the
    /// server checks that, as part of the one request.
    fn rename_volume(&self) -> io::Result<(VolumeGuid, u64)> {
        match self.0.file_system()? {
            _ if self.is_remote()? => (),
            FileSystem::Ntfs | FileSystem::Refs | FileSystem::Fat | FileSystem::Exfat => (),
            FileSystem::Nfs | FileSystem::Sftp | FileSystem::Other => {
                return Err(unsupported(
                    "This Windows filesystem is not supported for no-replace publication",
                ));
            }
        }
        let stamp = self.stamp()?;
        if let (Some(guid), FileId::Full { serial, .. }) = (stamp.volume_guid, stamp.file_id)
            && stamp.reliability.is_tracked()
            && !stamp.delete_pending
            && !stamp.is_reparse_point()
            && stamp.directory
        {
            return Ok((guid, serial));
        }
        Err(unsupported(
            "This directory has no stable local publication identity",
        ))
    }

    fn device_characteristics(&self) -> io::Result<u32> {
        self.check_directory()?;
        let mut device = FILE_FS_DEVICE_INFORMATION::default();
        let mut io_status = IO_STATUS_BLOCK::default();
        // SAFETY: the synchronous directory handle lives through the call, both output
        // buffers are writable, and `device` matches FileFsDeviceInformation's layout.
        let status = unsafe {
            NtQueryVolumeInformationFile(
                self.0.0.as_raw_handle(),
                &mut io_status,
                ptr::from_mut(&mut device).cast(),
                size_of::<FILE_FS_DEVICE_INFORMATION>() as u32,
                FileFsDeviceInformation,
            )
        };
        if status == 0 {
            Ok(device.Characteristics)
        } else {
            Err(nt_error(status))
        }
    }

    fn confirm_stage_attributes(&self) -> io::Result<()> {
        let current = self.0.attributes()?;
        refuse_reparse(current)?;
        // FAT has no attribute for the search index, nor do some servers.
        let wanted = if self.is_in_place()? {
            FILE_ATTRIBUTE_HIDDEN
        } else {
            STAGE_ATTRIBUTES
        };
        if current & wanted == wanted {
            return Ok(());
        }
        // NTFS may omit NOT_CONTENT_INDEXED on create. Set it on the newly created
        // handle rather than reopening a name, and leave its timestamps alone.
        let basic = FILE_BASIC_INFO {
            FileAttributes: (current & !FILE_ATTRIBUTE_NORMAL) | wanted,
            ..Default::default()
        };
        // SAFETY: this live handle was created with FILE_WRITE_ATTRIBUTES and `basic`
        // supplies a correctly sized input buffer for FileBasicInfo for the duration of the call.
        if unsafe {
            SetFileInformationByHandle(
                self.0.0.as_raw_handle(),
                FileBasicInfo,
                ptr::from_ref(&basic).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let updated = self.0.attributes()?;
        refuse_reparse(updated)?;
        if updated & wanted != wanted {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Staging directory was created but the volume did not confirm its hidden and not-indexed attributes",
            ));
        }
        Ok(())
    }

    fn relative(
        &self,
        name: &OsStr,
        access: u32,
        share: u32,
        options: u32,
        disposition: NTCREATEFILE_CREATE_DISPOSITION,
        attributes: u32,
    ) -> io::Result<File> {
        self.relative_wide(
            component_wide(name)?,
            access,
            share,
            options,
            disposition,
            attributes,
        )
    }

    // Only call with one previously checked component, optionally followed by a validated
    // stream suffix from the kernel's enumeration. Never pass a path or arbitrary user ADS.
    fn relative_wide(
        &self,
        wide: Vec<u16>,
        access: u32,
        share: u32,
        options: u32,
        disposition: NTCREATEFILE_CREATE_DISPOSITION,
        attributes: u32,
    ) -> io::Result<File> {
        self.relative_open(
            wide,
            RelativeOpen {
                access,
                share,
                options,
                disposition,
                attributes,
                object_attributes: OBJ_DONT_REPARSE,
                retry_locks: share != 0,
            },
        )
    }

    // The default refuses any reparsing. The delete module can open an opaque final leaf
    // by omitting OBJ_DONT_REPARSE, but only with a validated name containing no separator.
    // FILE_OPEN_REPARSE_POINT remains mandatory for every call.
    fn relative_open(&self, wide: Vec<u16>, request: RelativeOpen) -> io::Result<File> {
        let strict = request.object_attributes & OBJ_DONT_REPARSE != 0;
        if !strict || request.disposition != FILE_OPEN {
            return self.relative_open_itself(wide, request);
        }
        let mut again = request;
        let result = self.relative_open_itself(wide.clone(), again);
        if !matches!(&result, Err(error) if is_link_refusal(error)) {
            return result;
        }
        // Windows also refuses what a cloud provider keeps. Open the item itself, which follows
        // nothing either, and accept only that kind.
        again.object_attributes &= !OBJ_DONT_REPARSE;
        let file = MetadataHandle(self.relative_open_itself(wide, again)?);
        if file.is_cloud_item()? {
            Ok(file.0)
        } else {
            Err(reparse())
        }
    }

    fn relative_open_itself(&self, mut wide: Vec<u16>, request: RelativeOpen) -> io::Result<File> {
        let RelativeOpen {
            access,
            share,
            options,
            disposition,
            attributes,
            object_attributes,
            retry_locks,
        } = request;
        // A different binding elsewhere cannot redirect the retained root handle.
        self.check_directory()?;
        let bytes =
            u16::try_from(wide.len() * 2).map_err(|_| invalid("Windows filename is too long"))?;
        let unicode = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: wide.as_mut_ptr(),
        };
        let object = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: self.0.0.as_raw_handle(),
            ObjectName: &unicode,
            Attributes: object_attributes,
            SecurityDescriptor: ptr::null(),
            SecurityQualityOfService: ptr::null(),
        };
        let open = || {
            let mut handle: HANDLE = ptr::null_mut();
            let mut status_block = IO_STATUS_BLOCK::default();
            // SAFETY: the directory owns the live root handle, the name points to a stable counted
            // UTF-16 buffer, and handle/status_block are writable native output objects. No
            // security descriptor or EA buffer is supplied.
            let status = unsafe {
                NtCreateFile(
                    &mut handle,
                    access,
                    &object,
                    &mut status_block,
                    ptr::null(),
                    attributes,
                    share,
                    disposition,
                    options | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                    ptr::null(),
                    0,
                )
            };
            if status < 0 {
                return Err(nt_error(status));
            }
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::other("Windows returned no handle for the child"));
            }
            // SAFETY: the successful NtCreateFile call produced a new owned handle. Transfer it
            // immediately so even an unexpected success code can only close our own handle.
            let file = File::from(unsafe { OwnedHandle::from_raw_handle(handle) });
            if status != 0
                || (disposition == FILE_CREATE && status_block.Information != FILE_CREATED as usize)
            {
                return Err(io::Error::other(
                    "Unexpected Windows child open disposition",
                ));
            }
            Ok(file)
        };
        // Keep intentional exclusive journal locks fail-fast. Only repeat an existing
        // object open, never a create, publication, or other mutating operation.
        if disposition == FILE_OPEN && retry_locks {
            retry_lock(open)
        } else {
            open()
        }
    }
}

fn component_wide(name: &OsStr) -> io::Result<Vec<u16>> {
    if !valid_component(name) {
        return Err(invalid("Expected one literal Windows filename"));
    }
    Ok(name
        .encode_wide()
        .take((u16::MAX as usize / 2) + 1)
        .collect())
}

const MAX_NAME_UNITS: usize = 255;

/// `rename` holds a live directory handle.
fn send_rename(
    source: &MetadataHandle,
    rename: &RenameRequest,
    class: FILE_INFORMATION_CLASS,
) -> io::Result<()> {
    let mut io_status = IO_STATUS_BLOCK::default();
    // SAFETY: both synchronous handles remain live. The aligned `rename` buffer matches
    // FILE_RENAME_INFORMATION's layout, which both classes take, and contains the full counted
    // name. The kernel receives a writable status block.
    let status = unsafe {
        NtSetInformationFile(
            source.0.as_raw_handle(),
            &mut io_status,
            ptr::from_ref(rename).cast(),
            size_of::<RenameRequest>() as u32,
            class,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(nt_error(status))
    }
}

#[repr(C)]
struct RenameRequest {
    replace_if_exists: u32,
    target_directory: HANDLE,
    name_bytes: u32,
    // The extra units cover native struct padding and leave a trailing zero even at the limit.
    name: [u16; MAX_NAME_UNITS + 4],
}

const _: () = {
    use std::mem::offset_of;
    assert!(
        offset_of!(RenameRequest, replace_if_exists)
            == offset_of!(FILE_RENAME_INFORMATION, Anonymous)
    );
    assert!(
        offset_of!(RenameRequest, target_directory)
            == offset_of!(FILE_RENAME_INFORMATION, RootDirectory)
    );
    assert!(
        offset_of!(RenameRequest, name_bytes)
            == offset_of!(FILE_RENAME_INFORMATION, FileNameLength)
    );
    assert!(offset_of!(RenameRequest, name) == offset_of!(FILE_RENAME_INFORMATION, FileName));
    assert!(
        size_of::<RenameRequest>() >= size_of::<FILE_RENAME_INFORMATION>() + MAX_NAME_UNITS * 2
    );
    assert!(
        std::mem::align_of::<RenameRequest>() == std::mem::align_of::<FILE_RENAME_INFORMATION>()
    );
};

impl RenameRequest {
    fn new(target_directory: HANDLE, name: &OsStr) -> io::Result<Self> {
        if !valid_component(name) {
            return Err(invalid("Expected one literal Windows publication name"));
        }
        let mut request = Self {
            replace_if_exists: 0,
            target_directory,
            name_bytes: 0,
            name: [0; MAX_NAME_UNITS + 4],
        };
        for (index, unit) in name.encode_wide().enumerate() {
            if index >= MAX_NAME_UNITS {
                return Err(invalid("Windows publication name is too long"));
            }
            request.name[index] = unit;
            request.name_bytes += size_of::<u16>() as u32;
        }
        Ok(request)
    }
}

/// Check that a saved locator is an absolute local GUID alias without touching the filesystem.
pub fn validate_volume_locator(path: &Path) -> io::Result<VolumeGuid> {
    validate_path(path)?;
    crate::file_identity::guid_from_path(path)
        .ok_or_else(|| invalid("Expected a volume-GUID directory locator"))
}

/// As `validate_volume_locator`, or a folder on a network share.
pub fn validate_locator(path: &Path) -> io::Result<VolumeGuid> {
    validate_path(path)?;
    crate::file_identity::volume_key(path)
        .ok_or_else(|| invalid("Expected a volume-GUID or network folder locator"))
}

pub fn validate_stage_name(name: &str) -> io::Result<()> {
    if name.strip_prefix(".xxpart-").is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
            && name.len() <= MAX_NAME_UNITS
    }) {
        Ok(())
    } else {
        Err(invalid("Expected a .xxpart- staging name"))
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn unsupported(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message)
}

fn nt_error(status: NTSTATUS) -> io::Error {
    if status == STATUS_REPARSE_POINT_ENCOUNTERED {
        return reparse();
    }
    if status >= 0 {
        return io::Error::other(format!(
            "Unexpected Windows filesystem status {status:#010x}"
        ));
    }
    // SAFETY: conversion has no pointers or failure-lifetime dependency.
    io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32)
}

fn flush_result(result: io::Result<()>) -> io::Result<FlushStatus> {
    let Err(error) = result else {
        return Ok(FlushStatus::Acknowledged);
    };
    match error.raw_os_error().map(|code| code as u32) {
        Some(
            ERROR_INVALID_FUNCTION
            | ERROR_INVALID_HANDLE
            | ERROR_INVALID_PARAMETER
            | ERROR_NOT_SUPPORTED
            | ERROR_CALL_NOT_IMPLEMENTED,
        ) => Ok(FlushStatus::Unconfirmed(FlushLimit::Unsupported(
            error.raw_os_error().expect("matched Windows error"),
        ))),
        Some(ERROR_ACCESS_DENIED) => Ok(FlushStatus::Unconfirmed(FlushLimit::AccessDenied)),
        _ => Err(error),
    }
}

const REPARSE: &str = "Refusing a Windows reparse point";

fn reparse() -> io::Error {
    unsupported(REPARSE)
}

/// Whether a folder or an item was refused because a link is in the way.
pub fn is_link_refusal(error: &io::Error) -> bool {
    error.raw_os_error().is_none() && error.to_string() == REPARSE
}

fn refuse_reparse(attributes: u32) -> io::Result<()> {
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        Err(reparse())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod durability_tests {
    use super::*;
    use windows_sys::Win32::Foundation::{ERROR_CRC, ERROR_DEVICE_NOT_CONNECTED, ERROR_DISK_FULL};

    #[test]
    fn only_explicitly_unsupported_or_denied_flushes_are_downgraded() {
        assert_eq!(flush_result(Ok(())).unwrap(), FlushStatus::Acknowledged);
        assert_eq!(
            flush_result(Err(io::Error::from_raw_os_error(
                ERROR_INVALID_FUNCTION as i32
            )))
            .unwrap(),
            FlushStatus::Unconfirmed(FlushLimit::Unsupported(ERROR_INVALID_FUNCTION as i32))
        );
        assert_eq!(
            flush_result(Err(io::Error::from_raw_os_error(
                ERROR_ACCESS_DENIED as i32
            )))
            .unwrap(),
            FlushStatus::Unconfirmed(FlushLimit::AccessDenied)
        );
        for code in [ERROR_CRC, ERROR_DEVICE_NOT_CONNECTED, ERROR_DISK_FULL] {
            assert_eq!(
                flush_result(Err(io::Error::from_raw_os_error(code as i32)))
                    .unwrap_err()
                    .raw_os_error(),
                Some(code as i32)
            );
        }
    }
}
