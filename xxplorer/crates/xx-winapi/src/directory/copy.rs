//! WIN-O05 regular-file staging. No path-based copy fallback and no source ACL replay.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStringExt;

use windows_sys::Win32::{
    Foundation::{ERROR_HANDLE_EOF, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA},
    Storage::FileSystem::{
        FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_READONLY,
        FILE_ATTRIBUTE_SPARSE_FILE, FILE_ATTRIBUTE_SYSTEM, FILE_STREAM_INFO, FileStreamInfo,
        GetFileInformationByHandleEx,
    },
    System::{
        IO::DeviceIoControl,
        Ioctl::{
            DUPLICATE_EXTENTS_DATA, FILE_ALLOCATED_RANGE_BUFFER, FSCTL_DUPLICATE_EXTENTS_TO_FILE,
            FSCTL_GET_INTEGRITY_INFORMATION, FSCTL_GET_INTEGRITY_INFORMATION_BUFFER,
            FSCTL_QUERY_ALLOCATED_RANGES, FSCTL_SET_SPARSE,
        },
        SystemServices::{
            FILE_NAMED_STREAMS, FILE_SUPPORTS_BLOCK_REFCOUNTING, FILE_SUPPORTS_SPARSE_FILES,
        },
    },
};

use super::enumeration::OPAQUE_ATTRIBUTES;
use super::*;

const COPYABLE: u32 = FILE_ATTRIBUTE_ARCHIVE
    | FILE_ATTRIBUTE_HIDDEN
    | FILE_ATTRIBUTE_READONLY
    | FILE_ATTRIBUTE_SYSTEM
    | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;

/// The name a file has while it goes to a WebDAV server. A copy that was cut off can leave it.
pub const UPLOAD: &str = ".xxpart-upload";

/// Smaller files are written again even where they could share their blocks.
pub const SHARED_FROM: u64 = 128 * 1024;

#[derive(Debug)]
pub enum CopyError {
    Io(io::Error),
    NeedsEncryptionSupport,
    CannotPreserveMarkOfTheWeb,
}

impl fmt::Display for CopyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::NeedsEncryptionSupport => {
                f.write_str("Copy refused because EFS encryption cannot be preserved")
            }
            Self::CannotPreserveMarkOfTheWeb => {
                f.write_str("Copy refused because the destination cannot preserve Mark of the Web")
            }
        }
    }
}

impl std::error::Error for CopyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for CopyError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MetadataDifference {
    NamedStream(OsString),
    SparseAllocation,
    Attributes { missing: u32, added: u32 },
    CreationTime,
    ModifiedTime,
    AccessTime,
}

#[derive(Debug)]
pub struct StagedCopy {
    pub file: FinishedFile,
    pub differences: Vec<MetadataDifference>,
    pub named_streams_copied: usize,
    /// How much of the file shares its blocks with the original instead of being written again.
    pub shared: u64,
    source: FileMetadata,
    staged: FileMetadata,
}

/// The no-replace rename succeeded. If the post-rename metadata repair failed,
/// the published data still exists at its final name and must not be retried as a missing copy.
#[derive(Debug)]
pub struct CopyPublication {
    pub differences: Vec<MetadataDifference>,
    pub metadata_error: Option<io::Error>,
}

#[derive(Debug, Clone, Copy)]
struct FileMetadata {
    created: i64,
    accessed: i64,
    modified: i64,
    attributes: u32,
}

impl From<FILE_BASIC_INFO> for FileMetadata {
    fn from(info: FILE_BASIC_INFO) -> Self {
        Self {
            created: info.CreationTime,
            accessed: info.LastAccessTime,
            modified: info.LastWriteTime,
            attributes: info.FileAttributes,
        }
    }
}

impl Directory {
    /// Whether files on this volume can share their blocks, as on ReFS.
    pub fn shares_blocks(&self) -> io::Result<bool> {
        Ok(self.0.volume_info()?.1 & FILE_SUPPORTS_BLOCK_REFCOUNTING != 0)
    }

    /// Copy an unchanged regular file into a new staging name under `self`. The new file is
    /// created with the destination directory's normal security inheritance, not the source's
    /// security descriptor. On error, a partially written stage may remain and is not publishable.
    pub fn copy_regular_from(
        &self,
        source_dir: &Directory,
        source_name: &OsStr,
        expected: Stamp,
        staged_name: &OsStr,
        progress: impl FnMut(u64) -> io::Result<()>,
    ) -> Result<StagedCopy, CopyError> {
        self.copy_regular_with(
            source_dir,
            source_name,
            expected,
            staged_name,
            Flush::Now,
            progress,
        )
    }

    /// [`copy_regular_from`](Self::copy_regular_from), for one of many files.
    pub fn copy_regular_with(
        &self,
        source_dir: &Directory,
        source_name: &OsStr,
        expected: Stamp,
        staged_name: &OsStr,
        flush: Flush,
        mut progress: impl FnMut(u64) -> io::Result<()>,
    ) -> Result<StagedCopy, CopyError> {
        if !valid_component(staged_name) || expected.directory {
            return Err(invalid("Expected a regular file and one staging name").into());
        }
        // Check encryption and placeholder-related attributes before asking to read any data.
        let observed = source_dir.open_entry(source_name)?.stamp()?;
        expected
            .require_unchanged(observed)
            .map_err(io::Error::other)?;
        if observed.attributes & FILE_ATTRIBUTE_ENCRYPTED != 0 {
            return Err(CopyError::NeedsEncryptionSupport);
        }
        // A download would change the file while it is copied, and couldn't be cancelled.
        if observed.attributes & OPAQUE_ATTRIBUTES != 0 {
            return Err(unsupported("Refusing to hydrate an offline Windows source").into());
        }
        let mut source = MetadataHandle(source_dir.relative(
            source_name,
            GENERIC_READ | ENTRY_ACCESS,
            FILE_SHARE_READ,
            FILE_NON_DIRECTORY_FILE,
            FILE_OPEN,
            0,
        )?);
        expected
            .require_unchanged(source.stamp()?)
            .map_err(io::Error::other)?;
        let basic = source.basic_info()?;
        let (source_system, source_flags) = source.volume_info()?;
        let holes = match source_system {
            FileSystem::Ntfs => Holes::Listed,
            _ => Holes::Read,
        };
        let streams = if source_flags & FILE_NAMED_STREAMS != 0 {
            stream_info(&source)?
        } else {
            Vec::new()
        };
        let has_zone = streams.iter().any(Stream::is_zone);
        let (system, target_flags) = self.0.volume_info()?;
        let named_streams = target_flags & FILE_NAMED_STREAMS != 0;
        // A stick can't hold the mark, for Explorer either, nor can some servers. It is reported
        // with what else was left out. Any other place without streams is refused.
        let without = matches!(system, FileSystem::Fat | FileSystem::Exfat) || self.is_remote()?;
        if has_zone && !named_streams && !without {
            return Err(CopyError::CannotPreserveMarkOfTheWeb);
        }

        progress(0)?;
        // Windows shows the dates and attributes that a file on a WebDAV server was given, whether
        // the server kept them or not, until the file has another path. So it gets its name last.
        let mut upload = OsString::from(UPLOAD);
        if self.0.is_unnumbered()? {
            for count in 2..100 {
                if self.open_entry(&upload).is_err() {
                    break;
                }
                upload = format!("{UPLOAD}{count}").into();
            }
        } else {
            staged_name.clone_into(&mut upload);
        }
        let written = upload.as_os_str();
        let mut writer = self.create_staged_file(written)?;
        let mut differences = Vec::new();
        let mut buffer = vec![0; 128 * 1024];
        // ReFS, as on a Dev Drive, can let two files share their blocks until one is changed.
        let mut sharing = Sharing::default();
        if target_flags & FILE_SUPPORTS_BLOCK_REFCOUNTING != 0
            && expected.len >= SHARED_FROM
            && expected.volume_guid.is_some()
            && expected.volume_guid == self.0.stamp()?.volume_guid
        {
            sharing.cluster = shared_cluster(&source.0, &writer.writer.0);
        }
        let mut transferred = 0u64;
        let mut advance = |n| {
            transferred = transferred.saturating_add(n);
            progress(transferred)
        };
        let sparse = basic.FileAttributes & FILE_ATTRIBUTE_SPARSE_FILE != 0;
        let sparse_target = target_flags & FILE_SUPPORTS_SPARSE_FILES != 0;
        if !copy_data(
            &mut source.0,
            &mut writer.writer.0,
            expected.len,
            sparse.then_some(holes),
            sparse_target,
            &mut sharing,
            &mut buffer,
            &mut advance,
        )? {
            differences.push(MetadataDifference::SparseAllocation);
        }

        let mut named_streams_copied = 0;
        let mut unconfirmed_stream = None;
        for stream in streams {
            if !named_streams {
                differences.push(MetadataDifference::NamedStream(stream.name()));
                continue;
            }
            // The base handles remain open without delete sharing. Neither validated base
            // binding can be replaced between enumerating and opening an ADS.
            let mut input =
                source_dir.open_stream(source_name, &stream, GENERIC_READ, FILE_OPEN)?;
            let mut output = self.open_stream(written, &stream, GENERIC_WRITE, FILE_CREATE)?;
            let stream_meta = input.metadata()?;
            use std::os::windows::fs::MetadataExt;
            let stream_sparse = stream_meta.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE != 0;
            if stream_meta.len() != stream.size {
                return Err(io::Error::other("The Windows stream changed during staging").into());
            }
            if !copy_data(
                &mut input,
                &mut output,
                stream.size,
                stream_sparse.then_some(holes),
                sparse_target,
                &mut Sharing::default(),
                &mut buffer,
                &mut advance,
            )? && !differences.contains(&MetadataDifference::SparseAllocation)
            {
                differences.push(MetadataDifference::SparseAllocation);
            }
            if let FlushStatus::Unconfirmed(limit) = self.flush_file(&output, flush)? {
                unconfirmed_stream = Some(limit);
            }
            named_streams_copied += 1;
        }
        expected
            .require_unchanged(source.stamp()?)
            .map_err(io::Error::other)?;
        put_basic(&writer.writer, basic)?;
        let mut file = writer.finish_with(flush)?;
        if file.flush_status == FlushStatus::Acknowledged
            && let Some(limit) = unconfirmed_stream
        {
            file.flush_status = FlushStatus::Unconfirmed(limit);
        }
        let mut after = self.open_entry(written)?;
        if self.is_in_place()? {
            // Closing it can be a change of its own there, as on a drive made with WinFsp.
            file.stamp.changed = after.stamp()?.changed;
        }
        let wanted = basic.FileAttributes & COPYABLE;
        if self.is_in_place()?
            && (file.stamp.modified.abs_diff(basic.LastWriteTime) > self.date_grain()?
                || after.is_unnumbered()? && after.attributes()? & COPYABLE != wanted)
        {
            // Closing a written file on exFAT sometimes dates it now, over the date it was given.
            // A WebDAV server gets the file only then, and forgets what it was told before.
            // This handle writes nothing, so what it sets stays.
            drop(after);
            after = MetadataHandle(self.relative(
                written,
                ENTRY_ACCESS | FILE_WRITE_ATTRIBUTES,
                FILE_SHARE_READ,
                FILE_NON_DIRECTORY_FILE,
                FILE_OPEN,
                0,
            )?);
            if after.stamp()? != file.stamp {
                return Err(
                    io::Error::other("The copied staging file changed after finishing").into(),
                );
            }
            put_basic(&after, basic)?;
            if after.is_unnumbered()? {
                // This handle's stamp is older than the change.
                drop(after);
                after = self.open_entry(written)?;
            }
            file.stamp = after.stamp()?;
        }
        // On a weaker target this can still be a staging result, but not authorization to
        // publish. Normal rename/overwrite must verify strong identity separately.
        if file.stamp != after.stamp()? {
            return Err(io::Error::other("The copied staging file changed after finishing").into());
        }
        if written != staged_name {
            drop(after);
            self.publish_from(self, written, file.stamp, staged_name)?;
            after = self.open_entry(staged_name)?;
            file.stamp = after.stamp()?;
            if file.stamp.len != expected.len {
                return Err(io::Error::other("The server kept another size than was sent").into());
            }
        }
        let source = basic.into();
        let staged = after.basic_info()?.into();
        compare_metadata(source, staged, self.date_grain()?, &mut differences);
        Ok(StagedCopy {
            file,
            differences,
            named_streams_copied,
            shared: sharing.shared,
            source,
            staged,
        })
    }

    /// Give the copied folder `name` in `self` the dates and attributes of `source`, once its
    /// contents are in place, and its own named streams, such as its tags.
    pub fn finish_directory_copy(
        &self,
        name: &OsStr,
        source: &Directory,
    ) -> io::Result<Vec<MetadataDifference>> {
        let basic = source.0.basic_info()?;
        let mut differences = Vec::new();
        if source.0.volume_info()?.1 & FILE_NAMED_STREAMS != 0 {
            let copy = self.open_dir(name)?;
            let keeps_streams = copy.0.volume_info()?.1 & FILE_NAMED_STREAMS != 0;
            for stream in stream_info(&source.0)? {
                if !keeps_streams {
                    differences.push(MetadataDifference::NamedStream(stream.name()));
                    continue;
                }
                let mut input = source.own_stream(&stream, GENERIC_READ, FILE_OPEN)?;
                let mut output = copy.own_stream(&stream, GENERIC_WRITE, FILE_CREATE)?;
                if io::copy(&mut input, &mut output)? != stream.size {
                    return Err(io::Error::other(
                        "The Windows stream changed during staging",
                    ));
                }
                flush_result(output.sync_all())?;
            }
        }
        let mut target = MetadataHandle(self.relative(
            name,
            DIRECTORY_ACCESS | FILE_WRITE_ATTRIBUTES,
            SHARE,
            FILE_DIRECTORY_FILE,
            FILE_OPEN,
            0,
        )?);
        refuse_reparse(target.attributes()?)?;
        put_basic(&target, basic)?;
        if target.is_unnumbered()? {
            // Windows' own answer, not the server's, as for a file. Its path can't change here
            // without taking everything in it along, so a loss may go unsaid.
            drop(target);
            target = self.open_entry(name)?;
        }
        compare_metadata(
            basic.into(),
            target.basic_info()?.into(),
            self.date_grain()?,
            &mut differences,
        );
        Ok(differences)
    }

    /// How far off a kept date can be here, in 100 ns steps. FAT rounds to two seconds, and a
    /// server may keep its files on anything.
    fn date_grain(&self) -> io::Result<u64> {
        Ok(if self.is_in_place()? { 20_000_000 } else { 0 })
    }

    /// Publish a finished copy without replacement and repair timestamps through the checked
    /// handle. In particular NTFS can tunnel a deleted name's creation time onto the new file.
    pub fn publish_regular_copy(
        &self,
        stage: &Directory,
        stage_name: &OsStr,
        copy: &StagedCopy,
        final_name: &OsStr,
    ) -> io::Result<CopyPublication> {
        let target = self.publish_retaining(
            stage,
            stage_name,
            copy.file.stamp(),
            final_name,
            FILE_WRITE_ATTRIBUTES,
        )?;
        let mut differences = copy.differences.clone();
        let repair = (|| -> io::Result<()> {
            let current = target.basic_info()?;
            let expected = copy.staged;
            if (
                current.CreationTime,
                current.LastWriteTime,
                current.LastAccessTime,
            ) != (expected.created, expected.modified, expected.accessed)
            {
                set_basic(
                    &target,
                    &FILE_BASIC_INFO {
                        CreationTime: expected.created,
                        LastAccessTime: expected.accessed,
                        LastWriteTime: expected.modified,
                        // Zero attributes leave the current flags unchanged.
                        ..FILE_BASIC_INFO::default()
                    },
                )?;
            }
            let final_metadata = target.basic_info()?.into();
            differences.retain(|item| {
                matches!(
                    item,
                    MetadataDifference::NamedStream(_) | MetadataDifference::SparseAllocation
                )
            });
            compare_metadata(
                copy.source,
                final_metadata,
                self.date_grain()?,
                &mut differences,
            );
            Ok(())
        })();
        Ok(CopyPublication {
            differences,
            metadata_error: repair.err(),
        })
    }

    /// A stream of this folder itself.
    fn own_stream(
        &self,
        stream: &Stream,
        access: u32,
        disposition: NTCREATEFILE_CREATE_DISPOSITION,
    ) -> io::Result<File> {
        self.relative_wide(
            stream.suffix.clone(),
            access | ENTRY_ACCESS,
            FILE_SHARE_READ,
            FILE_NON_DIRECTORY_FILE,
            disposition,
            0,
        )
    }

    pub(super) fn open_stream(
        &self,
        base: &OsStr,
        stream: &Stream,
        access: u32,
        disposition: NTCREATEFILE_CREATE_DISPOSITION,
    ) -> io::Result<File> {
        if !valid_component(base) {
            return Err(invalid("Invalid base file component for a Windows stream"));
        }
        let mut name: Vec<u16> = base
            .encode_wide()
            .take((u16::MAX as usize / 2) + 1)
            .collect();
        name.extend_from_slice(&stream.suffix);
        self.relative_wide(
            name,
            access | ENTRY_ACCESS,
            if disposition == FILE_OPEN {
                FILE_SHARE_READ | FILE_SHARE_DELETE
            } else {
                FILE_SHARE_READ
            },
            FILE_NON_DIRECTORY_FILE,
            disposition,
            0,
        )
    }
}

pub(super) fn put_basic(target: &MetadataHandle, basic: FILE_BASIC_INFO) -> io::Result<()> {
    let attributes = basic.FileAttributes & COPYABLE;
    let mut next = FILE_BASIC_INFO {
        CreationTime: basic.CreationTime,
        LastAccessTime: basic.LastAccessTime,
        LastWriteTime: basic.LastWriteTime,
        ChangeTime: 0,
        FileAttributes: if attributes == 0 {
            FILE_ATTRIBUTE_NORMAL
        } else {
            attributes
        },
    };
    match set_basic(target, &next) {
        Err(error) if unsupported_metadata(&error) => {
            next.FileAttributes &= !FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;
            if next.FileAttributes == 0 {
                next.FileAttributes = FILE_ATTRIBUTE_NORMAL;
            }
            match set_basic(target, &next) {
                Err(error) if unsupported_metadata(&error) => Ok(()),
                result => result,
            }
        }
        result => result,
    }
}

fn set_basic(target: &MetadataHandle, next: &FILE_BASIC_INFO) -> io::Result<()> {
    // SAFETY: the staging writer has attribute write rights. `next` is the exact
    // FileBasicInfo input layout and remains live throughout the synchronous call.
    let ok = unsafe {
        SetFileInformationByHandle(
            target.0.as_raw_handle(),
            FileBasicInfo,
            ptr::from_ref(next).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn unsupported_metadata(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) || unsupported_sparse(error)
}

fn compare_metadata(
    source: FileMetadata,
    target: FileMetadata,
    grain: u64,
    differences: &mut Vec<MetadataDifference>,
) {
    let ignored = FILE_ATTRIBUTE_NORMAL | FILE_ATTRIBUTE_SPARSE_FILE;
    let missing = source.attributes & !target.attributes & !ignored;
    let added = target.attributes & !source.attributes & !ignored;
    if missing != 0 || added != 0 {
        differences.push(MetadataDifference::Attributes { missing, added });
    }
    if source.created.abs_diff(target.created) > grain {
        differences.push(MetadataDifference::CreationTime);
    }
    if source.modified.abs_diff(target.modified) > grain {
        differences.push(MetadataDifference::ModifiedTime);
    }
    if source.accessed != target.accessed {
        differences.push(MetadataDifference::AccessTime);
    }
}

pub(super) struct Stream {
    pub(super) suffix: Vec<u16>,
    pub(super) size: u64,
}

impl Stream {
    fn name(&self) -> OsString {
        OsString::from_wide(&self.suffix[1..self.suffix.len() - 6])
    }
    fn is_zone(&self) -> bool {
        eq_ascii_wide(&self.suffix[1..self.suffix.len() - 6], b"Zone.Identifier")
    }
}

fn eq_ascii_wide(wide: &[u16], ascii: &[u8]) -> bool {
    wide.len() == ascii.len()
        && wide.iter().zip(ascii).all(|(&wide, ascii)| {
            u8::try_from(wide).is_ok_and(|byte| byte.eq_ignore_ascii_case(ascii))
        })
}

pub(super) fn stream_info(source: &MetadataHandle) -> io::Result<Vec<Stream>> {
    let mut buffer = vec![0u64; 512];
    loop {
        let size = buffer.len() * size_of::<u64>();
        // SAFETY: Windows receives a live file handle and an aligned, initialized output buffer
        // of `size` bytes. Stream records are read only after the call and bounds-checked.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                source.0.as_raw_handle(),
                FileStreamInfo,
                buffer.as_mut_ptr().cast(),
                size as u32,
            )
        };
        if ok != 0 {
            // SAFETY: u64 has no invalid bit pattern, and the initialized allocation covers `size`.
            return decode_streams(unsafe {
                std::slice::from_raw_parts(buffer.as_ptr().cast(), size)
            });
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_HANDLE_EOF) => return Ok(Vec::new()),
            Some(ERROR_MORE_DATA | ERROR_INSUFFICIENT_BUFFER) if size < 1024 * 1024 => {
                buffer.resize(buffer.len() * 2, 0)
            }
            _ => return Err(error),
        }
    }
}

fn decode_streams(mut bytes: &[u8]) -> io::Result<Vec<Stream>> {
    const NAME: usize = std::mem::offset_of!(FILE_STREAM_INFO, StreamName);
    const _: () = assert!(NAME == 24);
    let mut named = Vec::new();
    loop {
        let bad = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid Windows file stream record",
            )
        };
        let header = bytes.get(..NAME).ok_or_else(bad)?;
        let next = u32::from_le_bytes(header[..4].try_into().expect("offset field")) as usize;
        let count = u32::from_le_bytes(header[4..8].try_into().expect("length field")) as usize;
        let size = i64::from_le_bytes(header[8..16].try_into().expect("size field"));
        let limit = if next == 0 { bytes.len() } else { next };
        if count == 0
            || !count.is_multiple_of(2)
            || size < 0
            || NAME
                .checked_add(count)
                .is_none_or(|end| end > limit || end > bytes.len())
        {
            return Err(bad());
        }
        let suffix: Vec<_> = bytes[NAME..NAME + count]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        if !eq_ascii_wide(&suffix, b"::$DATA") {
            validate_stream_suffix(&suffix)?;
            named.push(Stream {
                suffix,
                size: size as u64,
            });
        }
        if next == 0 {
            return Ok(named);
        }
        bytes = bytes.get(next..).ok_or_else(bad)?;
    }
}

fn validate_stream_suffix(suffix: &[u16]) -> io::Result<()> {
    if suffix.len() < 8
        || suffix[0] != u16::from(b':')
        || !eq_ascii_wide(&suffix[suffix.len() - 6..], b":$DATA")
        || suffix[1..suffix.len() - 6]
            .iter()
            .any(|&unit| unit < 32 || matches!(unit, 0x2f | 0x5c | 0x3a))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Refusing an unsupported Windows stream name",
        ));
    }
    Ok(())
}

/// Whether and how much of a copy shares its blocks with the original.
#[derive(Default)]
struct Sharing {
    /// The size of a block, where the two files can share them.
    cluster: Option<u64>,
    shared: u64,
}

/// The cluster size, if the file system can let `output` share blocks with `source`. Both must
/// have the same checksums, which a new file takes from its folder.
fn shared_cluster(source: &File, output: &File) -> Option<u64> {
    let (from, to) = (integrity(source)?, integrity(output)?);
    let cluster = u64::from(from.ClusterSizeInBytes);
    (from.ChecksumAlgorithm == to.ChecksumAlgorithm
        && from.Flags == to.Flags
        && from.ClusterSizeInBytes == to.ClusterSizeInBytes
        && cluster.is_power_of_two())
    .then_some(cluster)
}

fn integrity(file: &File) -> Option<FSCTL_GET_INTEGRITY_INFORMATION_BUFFER> {
    let mut info = FSCTL_GET_INTEGRITY_INFORMATION_BUFFER::default();
    let mut bytes = 0;
    // SAFETY: the synchronous file handle is live, the control has no input, and `info` is its
    // exact output layout, writable until the call returns.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_GET_INTEGRITY_INFORMATION,
            ptr::null(),
            0,
            ptr::from_mut(&mut info).cast(),
            size_of::<FSCTL_GET_INTEGRITY_INFORMATION_BUFFER>() as u32,
            &mut bytes,
            ptr::null_mut(),
        )
    };
    (ok != 0 && bytes as usize == size_of::<FSCTL_GET_INTEGRITY_INFORMATION_BUFFER>())
        .then_some(info)
}

impl Sharing {
    /// Let `output` share the blocks of `source` from `start` on, and return how far that went.
    /// The rest, up to `end`, has to be written. A refusal is not an error: some blocks can't be
    /// shared, for one those that too many files share already.
    fn share(
        &mut self,
        source: &File,
        output: &File,
        start: u64,
        end: u64,
        advance: &mut impl FnMut(u64) -> io::Result<()>,
    ) -> io::Result<u64> {
        // Small enough to stop between two of them. Windows also sets aside space for each until
        // it is shared.
        const STEP: u64 = 64 * 1024 * 1024;
        let Some(cluster) = self
            .cluster
            .filter(|cluster| start.is_multiple_of(*cluster))
        else {
            return Ok(start);
        };
        let mut done = start;
        while done < end {
            let next = end.min(done + STEP);
            // Blocks are shared whole. The last one can reach past the end of both files, but not
            // into anything else.
            let whole = next.next_multiple_of(cluster);
            if whole != next && next != source.metadata()?.len() {
                break;
            }
            if output.metadata()?.len() < next {
                output.set_len(next)?;
            }
            let request = DUPLICATE_EXTENTS_DATA {
                FileHandle: source.as_raw_handle(),
                SourceFileOffset: done as i64,
                TargetFileOffset: done as i64,
                ByteCount: (whole - done) as i64,
            };
            let mut bytes = 0;
            // SAFETY: both synchronous file handles are live, `request` is the exact input layout
            // and lives until the call returns, and there is no output buffer.
            let ok = unsafe {
                DeviceIoControl(
                    output.as_raw_handle(),
                    FSCTL_DUPLICATE_EXTENTS_TO_FILE,
                    ptr::from_ref(&request).cast(),
                    size_of::<DUPLICATE_EXTENTS_DATA>() as u32,
                    ptr::null_mut(),
                    0,
                    &mut bytes,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                self.cluster = None;
                break;
            }
            self.shared += next - done;
            advance(next - done)?;
            done = next;
        }
        Ok(done)
    }
}

/// How the holes of a file are found.
#[derive(Clone, Copy)]
enum Holes {
    /// NTFS lists what is outside them.
    Listed,
    /// By reading it all. ReFS has a list too, but leaves out data that has only just been written.
    Read,
}

#[allow(clippy::too_many_arguments)]
fn copy_data(
    source: &mut File,
    output: &mut File,
    size: u64,
    sparse: Option<Holes>,
    sparse_target: bool,
    sharing: &mut Sharing,
    buffer: &mut [u8],
    advance: &mut impl FnMut(u64) -> io::Result<()>,
) -> io::Result<bool> {
    if let Some(holes) = sparse
        && sparse_target
        && set_sparse(output)?
    {
        output.set_len(size)?;
        let copied = match holes {
            Holes::Listed => for_each_allocated(source, size, |source, start, end| {
                source.seek(SeekFrom::Start(start))?;
                output.seek(SeekFrom::Start(start))?;
                transfer(source, output, end - start, buffer, advance)
            })?,
            Holes::Read => {
                // Blocks are shared with the holes between them.
                let start = sharing.share(source, output, 0, size, advance)?;
                transfer_with_holes(source, output, start, size, buffer, advance)?;
                true
            }
        };
        if copied {
            return Ok(true);
        }
        source.seek(SeekFrom::Start(0))?;
        output.seek(SeekFrom::Start(0))?;
    }
    // A file with holes can only share its blocks with another that has them.
    let start = match sparse {
        Some(_) => 0,
        None => sharing.share(source, output, 0, size, advance)?,
    };
    source.seek(SeekFrom::Start(start))?;
    output.seek(SeekFrom::Start(start))?;
    transfer(source, output, size - start, buffer, advance)?;
    Ok(sparse.is_none())
}

/// Copy `start` to `end` of a file into one that reads as zeros there, writing only what isn't.
fn transfer_with_holes(
    source: &mut File,
    output: &mut File,
    start: u64,
    end: u64,
    buffer: &mut [u8],
    advance: &mut impl FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    // As large as the holes of NTFS.
    const BLOCK: usize = 64 * 1024;
    source.seek(SeekFrom::Start(start))?;
    let mut at = start;
    while at < end {
        let count = buffer
            .len()
            .min(usize::try_from(end - at).unwrap_or(usize::MAX));
        crate::errors::read_exact(&mut *source, &mut buffer[..count])?;
        let mut written = 0;
        for block in buffer[..count].chunks(BLOCK) {
            if block.iter().any(|byte| *byte != 0) {
                output.seek(SeekFrom::Start(at))?;
                output.write_all(block)?;
                written += block.len() as u64;
            }
            at += block.len() as u64;
        }
        // Also in a hole, so that the copy can be stopped there.
        advance(written)?;
    }
    Ok(())
}

fn transfer(
    source: &mut File,
    output: &mut File,
    mut len: u64,
    buffer: &mut [u8],
    advance: &mut impl FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    while len != 0 {
        let count = buffer.len().min(usize::try_from(len).unwrap_or(usize::MAX));
        crate::errors::read_exact(&mut *source, &mut buffer[..count])?;
        output.write_all(&buffer[..count])?;
        len -= count as u64;
        advance(count as u64)?;
    }
    Ok(())
}

fn set_sparse(output: &File) -> io::Result<bool> {
    let mut bytes = 0;
    // SAFETY: the synchronous output handle is live. This control has optional null input
    // (set sparse) and no output buffer beyond the writable bytes-returned pointer.
    let ok = unsafe {
        DeviceIoControl(
            output.as_raw_handle(),
            FSCTL_SET_SPARSE,
            ptr::null(),
            0,
            ptr::null_mut(),
            0,
            &mut bytes,
            ptr::null_mut(),
        )
    };
    if ok != 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if unsupported_sparse(&error) {
        Ok(false)
    } else {
        Err(error)
    }
}

fn for_each_allocated(
    source: &mut File,
    size: u64,
    mut visit: impl FnMut(&mut File, u64, u64) -> io::Result<()>,
) -> io::Result<bool> {
    if size > i64::MAX as u64 {
        return Err(invalid("Cannot query this Windows file size"));
    }
    let mut entries = [FILE_ALLOCATED_RANGE_BUFFER::default(); 128];
    let entry_size = size_of::<FILE_ALLOCATED_RANGE_BUFFER>();
    let mut cursor = 0;
    while cursor < size {
        let query = FILE_ALLOCATED_RANGE_BUFFER {
            FileOffset: cursor as i64,
            Length: (size - cursor) as i64,
        };
        let mut bytes = 0;
        // SAFETY: exact input and array output layouts for QUERY_ALLOCATED_RANGES. The source
        // is synchronous; buffer pointers live until the call returns.
        let ok = unsafe {
            DeviceIoControl(
                source.as_raw_handle(),
                FSCTL_QUERY_ALLOCATED_RANGES,
                ptr::from_ref(&query).cast(),
                entry_size as u32,
                entries.as_mut_ptr().cast(),
                (entries.len() * entry_size) as u32,
                &mut bytes,
                ptr::null_mut(),
            )
        };
        let more = if ok != 0 {
            false
        } else {
            let error = io::Error::last_os_error();
            if unsupported_sparse(&error) && cursor == 0 {
                return Ok(false);
            }
            if error.raw_os_error() != Some(ERROR_MORE_DATA as i32) {
                return Err(error);
            }
            true
        };
        let bytes = bytes as usize;
        if !bytes.is_multiple_of(entry_size)
            || bytes > entries.len() * entry_size
            || more && bytes == 0
        {
            return Err(io::Error::other(
                "Invalid output from the Windows sparse-range query",
            ));
        }
        for entry in &entries[..bytes / entry_size] {
            let Some(end) = entry.FileOffset.checked_add(entry.Length) else {
                return Err(io::Error::other("Invalid Windows sparse range"));
            };
            if entry.FileOffset < 0
                || entry.Length <= 0
                || end as u64 <= cursor
                || entry.FileOffset as u64 >= size
            {
                return Err(io::Error::other("Invalid Windows sparse range"));
            }
            let start = (entry.FileOffset as u64).max(cursor);
            let end = (end as u64).min(size);
            visit(source, start, end)?;
            cursor = end;
        }
        if !more {
            return Ok(true);
        }
    }
    Ok(true)
}

fn unsupported_sparse(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED | ERROR_CALL_NOT_IMPLEMENTED)
    )
}
