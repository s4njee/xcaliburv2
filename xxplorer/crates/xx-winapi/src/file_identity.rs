//! Metadata-only handles and conservative identity checks for Windows recovery.
//!
//! The open does not follow the final reparse point. It does not protect ancestor traversal.
//! A confirmed handle pins the object, not the name or its contents. Future mutators must use
//! that handle with appropriate access, or open relative to a pinned parent and recheck again.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr;
use windows_sys::Win32::Foundation::{
    ERROR_CALL_NOT_IMPLEMENTED, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER,
    ERROR_NOT_SUPPORTED,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_HIDDEN,
    FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_READONLY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM, FILE_BASIC_INFO, FILE_COMPRESSION_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_INFO, FILE_INFO_BY_HANDLE_CLASS, FILE_NAME_NORMALIZED, FILE_NAME_OPENED,
    FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO,
    FileBasicInfo, FileCompressionInfo, FileIdInfo, FileStandardInfo,
    GETFINALPATHNAMEBYHANDLE_FLAGS, GetFileInformationByHandle, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, VOLUME_NAME_DOS, VOLUME_NAME_GUID,
    VOLUME_NAME_NT,
};
use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_CLOUD;

/// FILE_ID_INFO, or an older 64-bit identifier that is not durable proof.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum FileId {
    Full { serial: u64, id: [u8; 16] },
    Legacy { serial: u32, id: u64 },
}

/// The GUID from a mount-manager volume path, in displayed digit order (not GUID memory order).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct VolumeGuid([u8; 16]);

impl VolumeGuid {
    pub fn as_bytes(self) -> [u8; 16] {
        self.0
    }

    /// One that was saved earlier. It proves nothing until it is compared with a live one.
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum WeakIdentity {
    LegacyId,
    NoLocalVolumeGuid,
    UnknownFileSystem,
    MissingChangeTime,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Reliability {
    Strong,
    /// On FAT and exFAT the ID tells where the entry is in its folder, so a rename changes it.
    /// It tells two entries apart while both stay where they are. A network share is taken the
    /// same way: its server says what the ID is, and may be anything. A WebDAV server says none,
    /// so there the item's path stands for it.
    InPlace,
    Weak(WeakIdentity),
}

pub(crate) enum FileSystem {
    Ntfs,
    Refs,
    Fat,
    Exfat,
    Nfs,
    /// xxplorer's own drives (WIN-N06).
    Sftp,
    Other,
}

/// Stands in a [`Stamp`] for a date that says nothing about the item, on shares where it isn't
/// the item's own: a WebDAV server can give any, such as the last change of its name.
pub(crate) const NO_DATE: i64 = 1;

/// Left out of a [`Stamp`] on the same shares.
const UNSURE_ATTRIBUTES: u32 = FILE_ATTRIBUTE_ARCHIVE
    | FILE_ATTRIBUTE_HIDDEN
    | FILE_ATTRIBUTE_NORMAL
    | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED
    | FILE_ATTRIBUTE_SYSTEM;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Stamp {
    pub file_id: FileId,
    pub volume_guid: Option<VolumeGuid>,
    pub reliability: Reliability,
    pub len: u64,
    pub directory: bool,
    pub delete_pending: bool,
    pub attributes: u32,
    /// Native 100-nanosecond timestamps, not converted through Unix seconds.
    pub created: i64,
    pub modified: i64,
    pub changed: i64,
}

impl Reliability {
    /// The entry is on a volume or share that can be told from all others, and can be compared
    /// with a later look at the same place.
    pub fn is_tracked(self) -> bool {
        matches!(self, Self::Strong | Self::InPlace)
    }
}

impl Stamp {
    pub fn is_reparse_point(self) -> bool {
        self.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }

    pub fn is_read_only_file(self) -> bool {
        !self.directory && self.attributes & FILE_ATTRIBUTE_READONLY != 0
    }

    /// Compare a fresh observation with a previously recorded stamp for an unchanged object.
    /// A self-match on a redirector, or with any other weak identity, is not authorization.
    pub fn require_unchanged(self, live: Self) -> Result<(), RecheckError> {
        if self.is_reparse_point() || live.is_reparse_point() {
            return Err(RecheckError::ReparsePoint);
        }
        if self.delete_pending || live.delete_pending {
            return Err(RecheckError::DeletePending);
        }
        if !self.reliability.is_tracked() || !live.reliability.is_tracked() {
            return Err(RecheckError::WeakIdentity);
        }
        if self != live {
            return Err(RecheckError::Changed);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum RecheckError {
    Io(io::Error),
    ReparsePoint,
    DeletePending,
    WeakIdentity,
    Changed,
}

impl fmt::Display for RecheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "Reading the Windows file identity: {error}"),
            Self::ReparsePoint => f.write_str("Cannot confirm an unchanged reparse point"),
            Self::DeletePending => f.write_str("The filesystem object is pending deletion"),
            Self::WeakIdentity => {
                f.write_str("This volume cannot confirm a stable Windows file identity")
            }
            Self::Changed => f.write_str("The filesystem object changed since it was recorded"),
        }
    }
}

impl std::error::Error for RecheckError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for RecheckError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug)]
pub struct MetadataHandle(pub(crate) File);

/// Where an open file is now.
pub fn path_of(file: &std::fs::File) -> io::Result<PathBuf> {
    MetadataHandle(file.try_clone()?).final_path(VOLUME_NAME_DOS | FILE_NAME_NORMALIZED)
}

/// [`std::fs::canonicalize`], also on a drive that a program makes, where that fails: see
/// [`is_unnamed`](crate::volumes::is_unnamed).
pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    std::fs::canonicalize(path).or_else(|error| {
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .map_err(|_| error)?;
        MetadataHandle(file).final_path(VOLUME_NAME_DOS | FILE_NAME_NORMALIZED)
    })
}

/// Whether the item at `path` is one a cloud provider keeps, such as everything in OneDrive's
/// folder. Downloads nothing.
pub fn is_cloud_item(path: &Path) -> io::Result<bool> {
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL,
        )
        .open(path)
        .and_then(|file| MetadataHandle(file).is_cloud_item())
}

/// `IO_REPARSE_TAG_CLOUD` and its fifteen variants, one for each kind of provider.
fn is_cloud_tag(tag: u32) -> bool {
    tag & !0xf000 == IO_REPARSE_TAG_CLOUD
}

/// The name of the file system that `path` is on, such as "NTFS", or "NFS". Asks the server of a
/// share, about this item only: an NFS server may offer nothing above it.
pub fn filesystem_of(path: &Path) -> io::Result<String> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let (name, _) = MetadataHandle(file).system_info()?;
    Ok(String::from_utf16_lossy(&name))
}

/// `attributes` without the mark of a reparse point, if that only says that a cloud provider
/// keeps the item. It leads nowhere: the item is an ordinary file or folder in its place. Whether
/// its contents are here is in the `RECALL` attributes, which stay.
pub(crate) fn without_cloud(attributes: u32, tag: u32) -> u32 {
    if is_cloud_tag(tag) {
        attributes & !FILE_ATTRIBUTE_REPARSE_POINT
    } else {
        attributes
    }
}

impl MetadataHandle {
    pub(crate) fn allocation(&self) -> io::Result<i64> {
        // SAFETY: StandardInfo is the output layout for FileStandardInfo.
        let info: StandardInfo = unsafe { self.query(FileStandardInfo)? };
        Ok(info.allocation_size)
    }

    pub(crate) fn compressed_allocation(&self) -> io::Result<i64> {
        // SAFETY: FILE_COMPRESSION_INFO is the output layout for FileCompressionInfo.
        let info: FILE_COMPRESSION_INFO = unsafe { self.query(FileCompressionInfo)? };
        Ok(info.CompressedFileSize)
    }

    /// Open a pre-resolved, absolute verbatim drive, UNC, or volume-GUID filesystem path.
    /// No file-data rights are requested. No file can be created or truncated by this call.
    pub fn open(path: &Path) -> io::Result<Self> {
        validate_path(path)?;
        OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map(Self)
    }

    /// Reopen a name and return the actual handle that passed the comparison. The caller must
    /// not discard this result and treat the path as independently verified for later use.
    pub fn reopen_unchanged(path: &Path, expected: Stamp) -> Result<Self, RecheckError> {
        let handle = Self::open(path)?;
        expected.require_unchanged(handle.stamp()?)?;
        Ok(handle)
    }

    pub fn stamp(&self) -> io::Result<Stamp> {
        // SAFETY: these are the output layouts for the respective info classes. Standard
        // info uses our byte-based representation for the Win32 BOOLEAN fields.
        let basic = self.basic_info()?;
        let standard: StandardInfo = unsafe { self.query(FileStandardInfo)? };
        let local = self
            .volume_path()
            .ok()
            .and_then(|path| guid_from_path(&path));
        let volume_guid = local.or_else(|| self.share());
        let share = local.is_none() && volume_guid.is_some();
        let system = self.file_system();
        let mut unnumbered = false;
        let (file_id, reliability) = if share
            || local.is_some() && matches!(system, Ok(FileSystem::Fat | FileSystem::Exfat))
        {
            let mut place = self.place_id()?;
            if share
                && let FileId::Full { id, .. } = &mut place
                && *id == [0; 16]
            {
                unnumbered = true;
                *id = self.path_id()?;
            }
            (place, Reliability::InPlace)
        } else {
            let id = self.file_id()?;
            let known = matches!(system, Ok(FileSystem::Ntfs | FileSystem::Refs));
            (id, reliability(id, volume_guid, known, basic.ChangeTime))
        };
        Ok(Stamp {
            file_id,
            volume_guid,
            reliability,
            len: u64::try_from(standard.end_of_file).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "Negative Windows file size")
            })?,
            directory: standard.directory != 0,
            delete_pending: standard.delete_pending != 0,
            // The client shows the others as they were set, until the item is opened again. Then
            // they are what the server kept, which may be nothing.
            attributes: if unnumbered {
                basic.FileAttributes & !UNSURE_ATTRIBUTES
            } else {
                basic.FileAttributes
            },
            // NFS and SFTP keep none. One is made up from the other dates, so writing a file, or
            // even reading it, is enough to change it.
            created: if unnumbered || matches!(system, Ok(FileSystem::Nfs | FileSystem::Sftp)) {
                NO_DATE
            } else {
                basic.CreationTime
            },
            // A folder's comes and goes there with what the client remembers.
            modified: if unnumbered && standard.directory != 0 {
                NO_DATE
            } else {
                basic.LastWriteTime
            },
            changed: if unnumbered {
                NO_DATE
            } else {
                basic.ChangeTime
            },
        })
    }

    pub(crate) fn attributes(&self) -> io::Result<u32> {
        Ok(self.basic_info()?.FileAttributes)
    }

    pub(crate) fn reparse_tag(&self) -> io::Result<u32> {
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_TAG_INFO, FileAttributeTagInfo,
        };
        // SAFETY: FILE_ATTRIBUTE_TAG_INFO matches the requested native info class.
        let info: FILE_ATTRIBUTE_TAG_INFO = unsafe { self.query(FileAttributeTagInfo)? };
        Ok(info.ReparseTag)
    }

    /// With the attributes of an ordinary file or folder for what a cloud provider keeps.
    pub(crate) fn basic_info(&self) -> io::Result<FILE_BASIC_INFO> {
        // SAFETY: FILE_BASIC_INFO is the output type for FileBasicInfo.
        let mut info: FILE_BASIC_INFO = unsafe { self.query(FileBasicInfo)? };
        if info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            info.FileAttributes = without_cloud(info.FileAttributes, self.reparse_tag()?);
        }
        Ok(info)
    }

    /// Whether a cloud provider keeps this, whether or not its contents are here.
    pub(crate) fn is_cloud_item(&self) -> io::Result<bool> {
        Ok(is_cloud_tag(self.reparse_tag()?))
    }

    pub(crate) fn require_single_file_link(&self) -> io::Result<()> {
        if !self.is_unaliased_file()? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Expected one live, unaliased Windows journal file",
            ));
        }
        Ok(())
    }

    pub(crate) fn is_unaliased_file(&self) -> io::Result<bool> {
        // SAFETY: StandardInfo is the output layout for FileStandardInfo.
        let info: StandardInfo = unsafe { self.query(FileStandardInfo)? };
        Ok(info.directory == 0 && info.delete_pending == 0 && info.number_of_links == 1)
    }

    /// The opened filename on a volume-GUID path, preserving raw UTF-16 units. A reopening
    /// hint independent of drive letters, not evidence that the current name binds the object.
    pub fn volume_path(&self) -> io::Result<PathBuf> {
        let path = self.final_path(VOLUME_NAME_GUID | FILE_NAME_OPENED)?;
        if guid_from_path(&path).is_some() {
            Ok(path)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Expected a Windows volume GUID path",
            ))
        }
    }

    /// What stands for the volume when this is on a network share: the share's address. On a
    /// drive that a program makes it is the letter.
    fn share(&self) -> Option<VolumeGuid> {
        self.share_path().and_then(|path| share_key(&path))
    }

    fn share_path(&self) -> Option<PathBuf> {
        let path = self.final_path(VOLUME_NAME_DOS | FILE_NAME_OPENED).ok()?;
        match path.components().next()? {
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::VerbatimUNC(..) => Some(path),
                Prefix::VerbatimDisk(letter) if crate::volumes::is_unnamed(letter) => Some(path),
                _ => None,
            },
            _ => None,
        }
    }

    /// On a drive that a program makes: see [`is_unnamed`](crate::volumes::is_unnamed).
    pub(crate) fn is_unnamed(&self) -> bool {
        self.volume_path().is_err()
            && (self.share_path()).is_some_and(|path| !crate::file_identity::is_unc(&path))
    }

    /// Where to find this again: by volume GUID, or on a network share by its address.
    pub(crate) fn locator(&self) -> io::Result<PathBuf> {
        (self.volume_path()).or_else(|error| self.share_path().ok_or(error))
    }

    pub(crate) fn diagnostic_drive_path(&self) -> io::Result<PathBuf> {
        let path = self.final_path(VOLUME_NAME_DOS | FILE_NAME_NORMALIZED)?;
        if path.is_absolute()
            && matches!(
                path.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_))
            )
        {
            Ok(path)
        } else {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "No local Windows drive path",
            ))
        }
    }

    pub(crate) fn normalized_name(&self) -> io::Result<OsString> {
        let path = match self.normalized_volume_path() {
            Ok(path) => path,
            Err(error) => self
                .final_path(VOLUME_NAME_DOS | FILE_NAME_NORMALIZED)
                .ok()
                .filter(|path| share_key(path).is_some())
                .ok_or(error)?,
        };
        path.file_name()
            .map(OsStr::to_os_string)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Missing native entry name"))
    }

    pub(crate) fn normalized_volume_path(&self) -> io::Result<PathBuf> {
        let path = self.final_path(VOLUME_NAME_GUID | FILE_NAME_NORMALIZED)?;
        if guid_from_path(&path).is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Expected a Windows volume GUID path",
            ));
        }
        Ok(path)
    }

    fn final_path(&self, flags: GETFINALPATHNAMEBYHANDLE_FLAGS) -> io::Result<PathBuf> {
        self.windows_path(flags).or_else(|error| {
            // Windows finds a letter only for a drive that it can name (WIN-N07).
            if flags & (VOLUME_NAME_GUID | VOLUME_NAME_NT) != 0 {
                return Err(error);
            }
            self.windows_path(flags | VOLUME_NAME_NT)
                .ok()
                .and_then(|path| crate::volumes::with_letter(&path))
                .ok_or(error)
        })
    }

    fn windows_path(&self, flags: GETFINALPATHNAMEBYHANDLE_FLAGS) -> io::Result<PathBuf> {
        let mut buffer = vec![0u16; 260];
        loop {
            let capacity = buffer.len() as u32;
            // SAFETY: the Rust file keeps the handle live and the mutable buffer has capacity
            // UTF-16 code units. The API reports the required capacity if it doesn't fit.
            let written = unsafe {
                GetFinalPathNameByHandleW(
                    self.0.as_raw_handle(),
                    buffer.as_mut_ptr(),
                    capacity,
                    flags,
                )
            };
            match written {
                0 => return Err(io::Error::last_os_error()),
                n if n < capacity => {
                    return Ok(PathBuf::from(OsString::from_wide(&buffer[..n as usize])));
                }
                n if n <= 65_536 && n > capacity => buffer.resize(n as usize, 0),
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Invalid Windows filesystem path length",
                    ));
                }
            }
        }
    }

    fn file_id(&self) -> io::Result<FileId> {
        // SAFETY: FILE_ID_INFO is the output type for FileIdInfo.
        match unsafe { self.query::<FILE_ID_INFO>(FileIdInfo) } {
            Ok(info) if info.FileId.Identifier != [0; 16] => {
                return Ok(FileId::Full {
                    serial: info.VolumeSerialNumber,
                    id: info.FileId.Identifier,
                });
            }
            Ok(_) => (),
            Err(error) if id_not_supported(&error) => (),
            Err(error) => return Err(error),
        }
        let (serial, id) = self.legacy_id()?;
        Ok(FileId::Legacy { serial, id })
    }

    /// The ID of an entry on FAT or exFAT, always from the one call that both answer.
    fn place_id(&self) -> io::Result<FileId> {
        let (serial, place) = self.legacy_id()?;
        let mut id = [0; 16];
        id[..8].copy_from_slice(&place.to_ne_bytes());
        Ok(FileId::Full {
            serial: u64::from(serial),
            id,
        })
    }

    /// Whether it is on a share whose items have no IDs, as Windows' WebDAV client shows them.
    pub(crate) fn is_unnumbered(&self) -> io::Result<bool> {
        Ok(self.legacy_id()?.1 == 0 && self.volume_path().is_err() && self.share().is_some())
    }

    /// Where it is on its share, in place of an ID.
    fn path_id(&self) -> io::Result<[u8; 16]> {
        let path = self.final_path(VOLUME_NAME_DOS | FILE_NAME_OPENED)?;
        let units: Vec<u16> = path.as_os_str().encode_wide().collect();
        let end = units.iter().rposition(|&unit| unit != 0x5c);
        let units = &units[..end.map_or(0, |last| last + 1)];
        let mut id = [0; 16];
        id[..8].copy_from_slice(&fnv(0, units.iter().copied()).max(1).to_le_bytes());
        Ok(id)
    }

    fn legacy_id(&self) -> io::Result<(u32, u64)> {
        let mut legacy = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the Rust file keeps the handle live, and legacy is writable with the exact layout.
        if unsafe { GetFileInformationByHandle(self.0.as_raw_handle(), &mut legacy) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((
            legacy.dwVolumeSerialNumber,
            (u64::from(legacy.nFileIndexHigh) << 32) | u64::from(legacy.nFileIndexLow),
        ))
    }

    pub(crate) fn file_system(&self) -> io::Result<FileSystem> {
        self.volume_info().map(|(system, _)| system)
    }

    /// The name of the file system it is on, and what that can do.
    fn system_info(&self) -> io::Result<(Vec<u16>, u32)> {
        let mut name = [0u16; 261];
        let mut flags = 0;
        // SAFETY: the requested outputs are writable and the file owns the live handle.
        let ok = unsafe {
            GetVolumeInformationByHandleW(
                self.0.as_raw_handle(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut flags,
                name.as_mut_ptr(),
                name.len() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let len = name
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(name.len());
        Ok((name[..len].to_vec(), flags))
    }

    pub(crate) fn volume_info(&self) -> io::Result<(FileSystem, u32)> {
        let (name, flags) = self.system_info()?;
        let name = &name[..];
        let system = if eq_ascii(name, b"NTFS") {
            FileSystem::Ntfs
        } else if eq_ascii(name, b"ReFS") {
            FileSystem::Refs
        } else if eq_ascii(name, b"exFAT") {
            FileSystem::Exfat
        } else if [b"FAT".as_slice(), b"FAT12", b"FAT16", b"FAT32"]
            .iter()
            .any(|fs| eq_ascii(name, fs))
        {
            FileSystem::Fat
        } else if eq_ascii(name, b"NFS") {
            FileSystem::Nfs
        } else if eq_ascii(name, b"SFTP") {
            FileSystem::Sftp
        } else {
            FileSystem::Other
        };
        Ok((system, flags))
    }

    /// # Safety
    /// `T` must be the C output layout for `class` and allow all values written by that API.
    unsafe fn query<T: Default>(&self, class: FILE_INFO_BY_HANDLE_CLASS) -> io::Result<T> {
        let mut info = T::default();
        // SAFETY: the caller supplies the matching initialized layout. The Rust File keeps the
        // handle live and the InfoEx call receives exactly the size of the writable object.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                self.0.as_raw_handle(),
                class,
                ptr::from_mut(&mut info).cast(),
                size_of::<T>() as u32,
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(info)
        }
    }
}

// The API uses BOOLEAN bytes. Do not interpret a foreign byte as a Rust bool.
#[repr(C)]
#[derive(Default)]
struct StandardInfo {
    allocation_size: i64,
    end_of_file: i64,
    number_of_links: u32,
    delete_pending: u8,
    directory: u8,
}

const _: () = {
    assert!(size_of::<StandardInfo>() == size_of::<FILE_STANDARD_INFO>());
    assert!(
        std::mem::offset_of!(StandardInfo, directory)
            == std::mem::offset_of!(FILE_STANDARD_INFO, Directory)
    );
    assert!(
        std::mem::offset_of!(StandardInfo, delete_pending)
            == std::mem::offset_of!(FILE_STANDARD_INFO, DeletePending)
    );
};

pub(crate) fn id_not_supported(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(
            ERROR_INVALID_FUNCTION
                | ERROR_INVALID_PARAMETER
                | ERROR_NOT_SUPPORTED
                | ERROR_CALL_NOT_IMPLEMENTED
        )
    )
}

fn reliability(
    id: FileId,
    guid: Option<VolumeGuid>,
    known_file_system: bool,
    changed: i64,
) -> Reliability {
    if !matches!(id, FileId::Full { .. }) {
        Reliability::Weak(WeakIdentity::LegacyId)
    } else if guid.is_none() {
        Reliability::Weak(WeakIdentity::NoLocalVolumeGuid)
    } else if !known_file_system {
        Reliability::Weak(WeakIdentity::UnknownFileSystem)
    } else if changed <= 0 {
        Reliability::Weak(WeakIdentity::MissingChangeTime)
    } else {
        Reliability::Strong
    }
}

fn eq_ascii(wide: &[u16], ascii: &[u8]) -> bool {
    wide.len() == ascii.len()
        && wide.iter().zip(ascii).all(|(&unit, &byte)| {
            u8::try_from(unit).is_ok_and(|actual| actual.eq_ignore_ascii_case(&byte))
        })
}

/// An existing literal filesystem name, not a path, stream name or dot component.
pub fn valid_component(name: &OsStr) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name
            .encode_wide()
            .any(|c| c < 32 || b"<>:\"/\\|?*".iter().any(|&byte| c == u16::from(byte)))
}

pub(crate) fn validate_path(path: &Path) -> io::Result<()> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected an absolute verbatim Windows filesystem path",
        )
    };
    if !path.is_absolute() {
        return Err(invalid());
    }
    let mut components = path.components();
    match components.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::VerbatimDisk(_) => (),
            Prefix::VerbatimUNC(server, share)
                if valid_component(server) && valid_component(share) => {}
            Prefix::Verbatim(_) if guid_from_path(path).is_some() => (),
            _ => return Err(invalid()),
        },
        _ => return Err(invalid()),
    }
    if components.all(|part| match part {
        Component::RootDir => true,
        Component::Normal(name) => valid_component(name),
        _ => false,
    }) {
        Ok(())
    } else {
        Err(invalid())
    }
}

fn is_unc(path: &Path) -> bool {
    matches!(path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimUNC(..)))
}

/// An ID made from the server and the share in a `\\?\UNC\` path, the same in either case, or
/// from the letter of a drive that a program makes.
fn share_key(path: &Path) -> Option<VolumeGuid> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return None;
    };
    let letter;
    let (server, share) = match prefix.kind() {
        Prefix::VerbatimUNC(server, share) => (server, share),
        // No server has such a name.
        Prefix::VerbatimDisk(drive) => {
            letter = char::from(drive).to_string();
            (OsStr::new(":"), OsStr::new(&letter))
        }
        _ => return None,
    };
    if server.is_empty() || share.is_empty() {
        return None;
    }
    let half = |seed: u64| {
        let units = server.encode_wide().chain([0x5c]);
        fnv(seed, units.chain(share.encode_wide()))
    };
    let mut key = [0; 16];
    key[..8].copy_from_slice(&half(0).to_le_bytes());
    key[8..].copy_from_slice(&half(0x9e37_79b9_7f4a_7c15).to_le_bytes());
    Some(VolumeGuid(key))
}

/// FNV-1a, the same in either case. It only has to be the same in the next run.
fn fnv(seed: u64, units: impl Iterator<Item = u16>) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325 ^ seed;
    for unit in units {
        let unit = u8::try_from(unit).map_or(unit, |byte| byte.to_ascii_lowercase().into());
        for byte in unit.to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}

/// The volume or share that a locator path names.
pub(crate) fn volume_key(path: &Path) -> Option<VolumeGuid> {
    guid_from_path(path).or_else(|| share_key(path))
}

pub(crate) fn guid_from_path(path: &Path) -> Option<VolumeGuid> {
    // The slash after the closing brace is required. A bare volume device is not a file path.
    let units = path.as_os_str().encode_wide().take(49).collect::<Vec<_>>();
    let outer: &[u16; 49] = units.as_slice().try_into().ok()?;
    if !eq_ascii(&outer[..11], br"\\?\Volume{") || outer[47..] != [b'}' as u16, b'\\' as u16] {
        return None;
    }
    let mut digits = [0; 32];
    let mut index = 0;
    for (offset, &unit) in outer[11..47].iter().enumerate() {
        if matches!(offset, 8 | 13 | 18 | 23) {
            if unit != b'-' as u16 {
                return None;
            }
        } else {
            digits[index] = char::from(u8::try_from(unit).ok()?).to_digit(16)? as u8;
            index += 1;
        }
    }
    Some(VolumeGuid(std::array::from_fn(|i| {
        digits[2 * i] << 4 | digits[2 * i + 1]
    })))
}

/// What a network share says of the item that has this 128-bit ID on its own drive.
///
/// NTFS uses 64 bits. ReFS numbers folders in the upper half, and in the lower half the files of
/// each, with 0 for the folder itself. A share says both in 64 bits: how many digits the folder's
/// number has, the file's number, and the folder's. That isn't documented; a test compares it with
/// what Windows says. IDs too large for it are still told from all others on their drive.
pub fn share_id(id: [u8; 16]) -> [u8; 8] {
    let id = u128::from_le_bytes(id);
    let (file, folder) = (id as u64, (id >> 64) as u64);
    let digits = |number: u64| 16 - number.leading_zeros() / 4;
    let short = if folder == 0 {
        file
    } else if digits(folder) + digits(file) <= 15 {
        (u64::from(digits(folder)) << 60) | (file << (4 * digits(folder))) | folder
    } else {
        folder.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ file
    };
    short.to_le_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On NTFS, and with the temporary folder on ReFS there too.
    #[test]
    fn a_share_says_the_same_id_as_the_drive() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = std::fs::canonicalize(temp.path())?;
        assert_eq!(super::real_path(temp.path())?, root);
        std::fs::create_dir_all(root.join("one/two"))?;
        for i in 0..40 {
            std::fs::write(root.join(format!("one/{i}")), b"1")?;
            std::fs::write(root.join(format!("one/two/{i}")), b"2")?;
        }
        let mut seen = std::collections::HashSet::new();
        for path in [
            "one",
            "one/two",
            "one/0",
            "one/39",
            "one/two/0",
            "one/two/39",
        ] {
            let entry = MetadataHandle::open(
                &path.split('/').fold(root.clone(), |to, name| to.join(name)),
            )?;
            let FileId::Full { id, .. } = entry.file_id()? else {
                panic!("no full ID");
            };
            let (_, said) = entry.legacy_id()?;
            assert_eq!(u64::from_le_bytes(share_id(id)), said, "{path}: {id:x?}");
            assert!(seen.insert(said));
        }
        Ok(())
    }

    #[test]
    fn large_ids_stay_apart() {
        let id = |folder: u64, file: u64| {
            share_id((u128::from(folder) << 64 | u128::from(file)).to_le_bytes())
        };
        assert_eq!(id(0x703, 2), 0x3000_0000_0000_2703u64.to_le_bytes());
        assert_eq!(id(0x703, 0), 0x3000_0000_0000_0703u64.to_le_bytes());
        assert_eq!(
            id(0, 0x4_0000_0000_9b33),
            0x4_0000_0000_9b33u64.to_le_bytes()
        );
        assert_ne!(id(u64::MAX, 1), id(u64::MAX, 2));
        assert_ne!(
            id(0x1234_5678_9abc, 0x12_3456),
            id(0x1234_5678_9abd, 0x12_3456)
        );
    }

    #[test]
    fn a_share_is_known_by_its_address_in_any_case() {
        let key = |path: &str| super::share_key(std::path::Path::new(path));
        let share = key(r"\\?\UNC\Nas\Photos\2020");
        assert!(share.is_some());
        assert_eq!(share, key(r"\\?\UNC\nas\PHOTOS\"));
        assert_ne!(share, key(r"\\?\UNC\nas\Photo\s"));
        assert_ne!(share, key(r"\\?\UNC\other\Photos\"));
        let drive = key(r"\\?\X:\Photos");
        assert!(drive.is_some());
        assert_eq!(drive, key(r"\\?\x:\"));
        assert_ne!(drive, key(r"\\?\Y:\Photos"));
    }

    #[test]
    fn requires_a_local_guid_known_filesystem_and_native_stamps_for_strength() {
        let guid = guid_from_path(Path::new(
            r"\\?\Volume{01234567-89aB-cdef-0123-456789abcdef}\",
        ));
        assert_eq!(
            guid.unwrap().as_bytes(),
            [
                1, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 1, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd,
                0xef
            ]
        );
        assert!(
            guid_from_path(Path::new(
                r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdeX}\x"
            ))
            .is_none()
        );
        let id = FileId::Full {
            serial: 1,
            id: [7; 16],
        };
        assert_eq!(reliability(id, guid, true, 1), Reliability::Strong);
        assert_eq!(
            reliability(id, guid, false, 1),
            Reliability::Weak(WeakIdentity::UnknownFileSystem)
        );
        assert_eq!(
            reliability(id, None, true, 1),
            Reliability::Weak(WeakIdentity::NoLocalVolumeGuid)
        );
        assert_eq!(
            reliability(id, guid, true, 0),
            Reliability::Weak(WeakIdentity::MissingChangeTime)
        );
        let legacy = FileId::Legacy { serial: 1, id: 7 };
        assert_eq!(
            reliability(legacy, guid, true, 1),
            Reliability::Weak(WeakIdentity::LegacyId)
        );
        let weak = Stamp {
            file_id: legacy,
            volume_guid: guid,
            reliability: Reliability::Weak(WeakIdentity::LegacyId),
            len: 0,
            directory: false,
            delete_pending: false,
            attributes: 0,
            created: 1,
            changed: 2,
            modified: 3,
        };
        assert!(matches!(
            weak.require_unchanged(weak),
            Err(RecheckError::WeakIdentity)
        ));
    }
}
