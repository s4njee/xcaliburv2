//! WIN-U01. Read disk-usage metadata from retained NTFS/ReFS directory handles.
//! Ordinary files use the batch allocation. Sparse and compressed files need a metadata-only query.

use super::{
    enumeration::{self, ListedEntry, OPAQUE_ATTRIBUTES, SHAPE_ATTRIBUTES},
    rename::NameCase,
    *,
};
use std::{
    ffi::OsString,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::Prefix,
};
use windows_sys::{
    Wdk::Storage::FileSystem::FILE_OPEN_NO_RECALL,
    Win32::{
        Storage::FileSystem::{
            FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_OFFLINE,
            FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
            FILE_ATTRIBUTE_SPARSE_FILE, FILE_ATTRIBUTE_SYSTEM, FILE_FLAG_OPEN_NO_RECALL,
            FILE_LIST_DIRECTORY, GetDiskFreeSpaceExW, GetDriveTypeW,
        },
        System::{
            IO::DeviceIoControl,
            Ioctl::FSCTL_GET_REPARSE_POINT,
            SystemServices::IO_REPARSE_TAG_MOUNT_POINT,
            WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
        },
    },
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Volume {
    pub guid: [u8; 16],
    pub serial: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Identity {
    pub id: [u8; 16],
    pub created: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    File,
    Directory,
    Reparse,
    VolumeMount,
    OnlineOnly { directory: bool },
}

#[derive(Clone, Copy, Debug)]
pub struct DiskMetadata {
    pub volume: Volume,
    pub identity: Identity,
    pub apparent: u64,
    pub allocated: u64,
    pub last_write_ticks: i64,
    pub shape: Shape,
    pub hidden: bool,
    /// Windows metadata and boot areas are visible, but not traversed.
    pub system_area: bool,
    pub windows_installation: bool,
}

fn shape(attributes: u32) -> Shape {
    let directory = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    if attributes
        & (FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
        != 0
    {
        Shape::OnlineOnly { directory }
    } else if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        Shape::Reparse
    } else if directory {
        Shape::Directory
    } else {
        Shape::File
    }
}

fn metadata(
    volume: Volume,
    identity: Identity,
    attributes: u32,
    apparent: u64,
    allocated: i64,
    last_write_ticks: i64,
) -> io::Result<DiskMetadata> {
    Ok(DiskMetadata {
        volume,
        identity,
        apparent,
        allocated: positive(allocated)?,
        last_write_ticks,
        shape: shape(attributes),
        hidden: attributes & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0,
        system_area: false,
        windows_installation: false,
    })
}

fn positive(raw: i64) -> io::Result<u64> {
    u64::try_from(raw).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Negative Windows disk-usage size",
        )
    })
}

fn stamp_id(stamp: Stamp) -> io::Result<(Volume, Identity)> {
    if let (Some(guid), FileId::Full { serial, id }, Reliability::Strong) =
        (stamp.volume_guid, stamp.file_id, stamp.reliability)
        && !stamp.delete_pending
        && id != [0; 16]
        && stamp.created != 0
    {
        return Ok((
            Volume {
                guid: guid.as_bytes(),
                serial,
            },
            Identity {
                id,
                created: stamp.created,
            },
        ));
    }
    Err(unsupported(
        "Disk Usage needs a local filesystem with stable Windows file IDs",
    ))
}

fn needs_physical_query(attributes: u32) -> bool {
    attributes & SHAPE_ATTRIBUTES == 0
        && attributes & (FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_SPARSE_FILE) != 0
}

fn handle_metadata(handle: &MetadataHandle) -> io::Result<DiskMetadata> {
    let stamp = handle.stamp()?;
    let (volume, identity) = stamp_id(stamp)?;
    let allocated = if needs_physical_query(stamp.attributes) {
        handle.compressed_allocation()?
    } else {
        handle.allocation()?
    };
    let mut result = metadata(
        volume,
        identity,
        stamp.attributes,
        stamp.len,
        allocated,
        stamp.modified,
    )?;
    let normalized = handle.normalized_volume_path()?;
    result.system_area = under_system_area(&normalized);
    result.windows_installation = DiskUsageProtection::current()
        .is_ok_and(|policy| is_prefix(&policy.windows, &normalized).unwrap_or(false));
    if result.shape == Shape::Reparse
        && handle
            .reparse_tag()
            .is_ok_and(|tag| tag == IO_REPARSE_TAG_MOUNT_POINT)
        && volume_mount(handle).unwrap_or(false)
    {
        result.shape = Shape::VolumeMount;
    }
    Ok(result)
}

/// A fresh, no-follow observation of the explicit scan root. Ancestors must
/// be local, traversable directories. The final component is metadata-only.
pub fn stat_root(path: &Path) -> io::Result<DiskMetadata> {
    validate_path(path)?;
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        let dir = open_chain(parent, false)?;
        let file = child(&dir, name, ENTRY_ACCESS, 0)?;
        handle_metadata(&MetadataHandle(file))
    } else {
        let root = open_chain(path, false)?;
        handle_metadata(&root.0)
    }
}

/// Free bytes available to this user on the scanned local volume.
pub fn free_space(path: &Path) -> io::Result<u64> {
    let dir = open_chain(path, false)?;
    let path = dir.volume_path()?;
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: path is an owned, NUL-terminated UTF-16 path from a live directory handle.
    // Only the requested output is non-null and it is writable for the whole call.
    if unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(free)
}

pub struct DiskDirectory {
    dir: Directory,
    volume: Volume,
    identity: Identity,
    buffer: Vec<u64>,
    restart: bool,
    at_volume_root: bool,
}

pub type DiskEntry = (OsString, io::Result<DiskMetadata>);

impl DiskDirectory {
    pub fn open(path: &Path) -> io::Result<Self> {
        let dir = open_chain(path, true)?;
        let (volume, identity) = stamp_id(dir.stamp()?)?;
        let normalized = dir.0.normalized_volume_path()?;
        if under_system_area(&normalized) {
            return Err(unsupported(
                "Disk Usage does not enter Windows system metadata areas",
            ));
        }
        let at_volume_root = normalized.file_name().is_none();
        Ok(Self {
            dir,
            volume,
            identity,
            buffer: vec![0; 8192],
            restart: true,
            at_volume_root,
        })
    }

    pub fn id(&self) -> (Volume, Identity) {
        (self.volume, self.identity)
    }

    /// Consume one native batch. It carries sizes, attributes and full IDs,
    /// so callers do not reopen filenames to collect ordinary file metadata.
    /// A failed entry observation does not discard its siblings.
    pub fn read_batch(&mut self) -> io::Result<Option<Vec<DiskEntry>>> {
        scanable(&self.dir)?;
        let Some(bytes) = enumeration::directory_batch(&self.dir, &mut self.buffer, self.restart)?
        else {
            return Ok(None);
        };
        self.restart = false;
        let mut entries = Vec::new();
        enumeration::parse_batch(bytes, &mut entries)?;
        Ok(Some(
            entries
                .into_iter()
                .map(|entry| {
                    let data = self.entry_metadata(&entry);
                    (entry.name, data)
                })
                .collect(),
        ))
    }

    fn entry_metadata(&self, entry: &ListedEntry) -> io::Result<DiskMetadata> {
        let identity = Identity {
            id: entry.id,
            created: entry.created,
        };
        if shape(entry.attributes) == Shape::Directory
            && (entry.id == [0; 16] || entry.created == 0)
        {
            return Err(unsupported(
                "Cannot verify a listed directory's Windows file ID",
            ));
        }
        let system_area = self.at_volume_root && system_area_name(&entry.name);
        let (apparent, allocated) = if system_area {
            // These entries are only markers. Don't open them to refine allocation.
            (0, 0)
        } else {
            let apparent = positive(entry.end)?;
            (apparent, self.entry_allocation(entry, identity, apparent)?)
        };
        let mut result = metadata(
            self.volume,
            identity,
            entry.attributes,
            apparent,
            allocated,
            entry.modified,
        )?;
        result.system_area = system_area;
        if result.shape == Shape::Reparse
            && !result.system_area
            && entry.reparse_tag == IO_REPARSE_TAG_MOUNT_POINT
            && let Ok(file) = child(&self.dir, &entry.name, ENTRY_ACCESS, 0)
        {
            let handle = MetadataHandle(file);
            if handle
                .stamp()
                .and_then(stamp_id)
                .is_ok_and(|seen| seen == (self.volume, identity))
                && volume_mount(&handle).unwrap_or(false)
            {
                result.shape = Shape::VolumeMount;
            }
        }
        Ok(result)
    }

    fn entry_allocation(
        &self,
        entry: &ListedEntry,
        identity: Identity,
        apparent: u64,
    ) -> io::Result<i64> {
        if !needs_physical_query(entry.attributes) {
            return Ok(entry.allocation);
        }
        // NTFS may report zero or logical allocation for a sparse entry in the batch.
        // Recheck the metadata-only handle before trusting its specialized allocation query.
        let handle = MetadataHandle(child(
            &self.dir,
            &entry.name,
            ENTRY_ACCESS,
            OBJ_DONT_REPARSE,
        )?);
        let stamp = handle.stamp()?;
        if stamp_id(stamp)? != (self.volume, identity)
            || !needs_physical_query(stamp.attributes)
            || stamp.len != apparent
            || stamp.modified != entry.modified
        {
            return Err(io::Error::other(
                "Windows file changed during disk-usage scan",
            ));
        }
        handle.compressed_allocation()
    }
}

fn scanable(dir: &Directory) -> io::Result<()> {
    if dir.0.attributes()? & OPAQUE_ATTRIBUTES != 0 {
        return Err(unsupported(
            "Disk Usage does not enter reparse points or offline folders",
        ));
    }
    Ok(())
}

fn child(dir: &Directory, name: &OsStr, access: u32, object_attributes: u32) -> io::Result<File> {
    scanable(dir)?;
    dir.relative_open(
        component_wide(name)?,
        RelativeOpen {
            access,
            share: SHARE,
            options: FILE_OPEN_NO_RECALL,
            disposition: FILE_OPEN,
            attributes: 0,
            object_attributes,
            retry_locks: false,
        },
    )
}

fn open_chain(path: &Path, list_final: bool) -> io::Result<Directory> {
    validate_path(path)?;
    let mut parts = path.components().peekable();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(invalid("Missing Windows scan root"));
    };
    if matches!(prefix.kind(), std::path::Prefix::VerbatimUNC(..)) {
        return Err(unsupported("Disk Usage is not enabled for remote shares"));
    }
    if let std::path::Prefix::VerbatimDisk(letter) = prefix.kind() {
        let drive = [u16::from(letter), 58, 92, 0];
        // SAFETY: a NUL-terminated drive root. Reject mapped remote drives before opening them.
        if !matches!(
            unsafe { GetDriveTypeW(drive.as_ptr()) },
            DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK
        ) {
            return Err(unsupported("Disk Usage needs a local Windows drive"));
        }
    }
    if parts.peek() == Some(&Component::RootDir) {
        parts.next();
    }
    let access = |list| DIRECTORY_ACCESS | if list { FILE_LIST_DIRECTORY } else { 0 };
    let mut root = prefix.as_os_str().to_os_string();
    root.push("\\");
    let file = OpenOptions::new()
        .access_mode(access(list_final && parts.peek().is_none()))
        .share_mode(SHARE)
        .custom_flags(
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL,
        )
        .open(Path::new(&root))?;
    let mut dir = Directory::from_file(file)?;
    if dir.device_characteristics()? & FILE_REMOTE_DEVICE != 0
        || !matches!(dir.0.file_system()?, FileSystem::Ntfs | FileSystem::Refs)
    {
        return Err(unsupported(
            "Disk Usage currently requires local NTFS or ReFS",
        ));
    }
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(invalid("Expected a literal Windows scan directory"));
        };
        let file = child(
            &dir,
            name,
            access(list_final && parts.peek().is_none()),
            OBJ_DONT_REPARSE,
        )?;
        dir = Directory::from_file(file)?;
    }
    scanable(&dir)?;
    Ok(dir)
}

/// Open a selection's parent without following reparses or recalling offline ancestors.
pub fn open_delete_parent(path: &Path) -> io::Result<Directory> {
    open_chain(path, false)
}

fn system_area_name(name: &OsStr) -> bool {
    [
        "System Volume Information",
        "$Recycle.Bin",
        "Recovery",
        "Boot",
        "EFI",
        "bootmgr",
        "BOOTNXT",
        "hiberfil.sys",
        "pagefile.sys",
        "swapfile.sys",
    ]
    .into_iter()
    .any(|reserved| name.eq_ignore_ascii_case(reserved))
}

fn under_system_area(normalized: &Path) -> bool {
    normalized
        .components()
        .find_map(|part| match part {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .is_some_and(system_area_name)
}

fn is_prefix(parent: &Path, target: &Path) -> io::Result<bool> {
    let mut target = target.components();
    for left in parent.components() {
        let Some(right) = target.next() else {
            return Ok(false);
        };
        if !NameCase::Insensitive.same_name(left.as_os_str(), right.as_os_str())? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The system installation comes from Windows rather than the process environment. All
/// comparisons are against normalized volume paths queried from no-follow, local handles.
pub(super) struct DiskUsageProtection {
    windows: PathBuf,
    identity: (Volume, Identity),
}

impl DiskUsageProtection {
    pub(super) fn current() -> io::Result<Self> {
        let known = crate::known_folders::KnownFolder::Windows.path()?;
        let path = match known.components().next() {
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)) => {
                let mut verbatim = OsString::from(r"\\?\");
                verbatim.push(known);
                PathBuf::from(verbatim)
            }
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)) => {
                known
            }
            _ => return Err(unsupported("Cannot verify the installed Windows directory")),
        };
        let dir = open_chain(&path, false)?;
        let identity = stamp_id(dir.stamp()?)?;
        Ok(Self {
            windows: dir.0.normalized_volume_path()?,
            identity,
        })
    }

    pub(super) fn check(&self, handle: &MetadataHandle, stamp: Stamp) -> io::Result<()> {
        stamp_id(stamp)?;
        if stamp.attributes & OPAQUE_ATTRIBUTES != 0 {
            return Err(protected(
                "Disk Usage cannot delete links, mounted folders or offline items",
            ));
        }
        let target = handle.normalized_volume_path()?;
        if target.file_name().is_none()
            || under_system_area(&target)
            || is_prefix(&self.windows, &target)?
            || stamp.directory && is_prefix(&target, &self.windows)?
        {
            return Err(protected("Disk Usage cannot delete a Windows system path"));
        }
        Ok(())
    }
}

/// The installed Windows folder's strong identity, for marking it in a parent scan.
pub fn installation_identity() -> io::Result<(Volume, Identity)> {
    Ok(DiskUsageProtection::current()?.identity)
}

/// Read-only availability check for a displayed path. To execute an action use the
/// checked delete primitives, which apply the policy again on the actual held object.
pub fn check_delete_path(path: &Path) -> io::Result<()> {
    let Some((parent, name)) = path.parent().zip(path.file_name()) else {
        return Err(protected("Disk Usage cannot delete a volume root"));
    };
    let policy = DiskUsageProtection::current()?;
    let parent = open_chain(parent, false)?;
    let handle = MetadataHandle(child(&parent, name, ENTRY_ACCESS, 0)?);
    policy.check(&handle, handle.stamp()?)
}

fn protected(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

fn volume_mount(handle: &MetadataHandle) -> io::Result<bool> {
    let mut bytes = vec![0u8; 16 * 1024];
    let mut written = 0;
    // SAFETY: the metadata-only handle opened the reparse itself. The initialized output
    // buffer and byte count remain live for the synchronous filesystem metadata query.
    let ok = unsafe {
        DeviceIoControl(
            handle.0.as_raw_handle(),
            FSCTL_GET_REPARSE_POINT,
            ptr::null(),
            0,
            bytes.as_mut_ptr().cast(),
            bytes.len() as u32,
            &mut written,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(volume_mount_payload(
        bytes.get(..written as usize).unwrap_or_default(),
    ))
}

fn volume_mount_payload(bytes: &[u8]) -> bool {
    let Some((header, payload)) = bytes.split_first_chunk::<16>() else {
        return false;
    };
    let short = |i| usize::from(u16::from_le_bytes([header[i], header[i + 1]]));
    if u32::from_le_bytes([header[0], header[1], header[2], header[3]])
        != IO_REPARSE_TAG_MOUNT_POINT
        || short(4) != payload.len() + 8
    {
        return false;
    }
    let (offset, length) = (short(8), short(10));
    // Match only a bare native volume GUID root, not a junction to a directory on that volume.
    if offset % 2 != 0 || length != 98 {
        return false;
    }
    let Some(path) = payload.get(offset..offset + length) else {
        return false;
    };
    let mut units: Vec<_> = path
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&unit| u16::from_le_bytes(unit))
        .collect();
    if units[..4] != [92, 63, 63, 92] {
        return false;
    }
    units[1] = 92; // Translate \\??\\ to the equivalent Win32 volume-GUID prefix for validation.
    crate::file_identity::guid_from_path(Path::new(&OsString::from_wide(&units))).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(substitute: &str) -> Vec<u8> {
        let path: Vec<u8> = substitute
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut bytes = vec![0u8; 16];
        bytes[..4].copy_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
        bytes[4..6].copy_from_slice(&(path.len() as u16 + 8).to_le_bytes());
        bytes[10..12].copy_from_slice(&(path.len() as u16).to_le_bytes());
        bytes.extend_from_slice(&path);
        bytes
    }

    #[test]
    fn mount_point_tag_alone_does_not_make_a_volume_boundary() {
        let volume = r"\??\Volume{01234567-89ab-cdef-8192-0123456789ab}\";
        assert!(volume_mount_payload(&buffer(volume)));
        assert!(!volume_mount_payload(&buffer(r"\??\C:\ordinary-junction")));
        assert!(!volume_mount_payload(&buffer(&format!("{volume}folder"))));
        assert!(!volume_mount_payload(&buffer(
            r"\??\Volume{01234567-89ab-cdef-8192-0123456789ax}\"
        )));
        let mut malformed = buffer(volume);
        malformed[8] = 1;
        assert!(!volume_mount_payload(&malformed));
    }
}
