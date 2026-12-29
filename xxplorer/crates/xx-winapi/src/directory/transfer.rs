//! Native space, verification and source retirement for cross-volume transfers.

use std::io::Read;
use windows_sys::Wdk::{
    Storage::FileSystem::FileFsFullSizeInformation,
    System::SystemServices::FILE_FS_FULL_SIZE_INFORMATION,
};
use windows_sys::Win32::{
    Storage::FileSystem::{
        FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_OFFLINE, FILE_DISPOSITION_FLAG_DELETE,
        FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS,
        FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FileDispositionInfo,
        FileDispositionInfoEx,
    },
    System::SystemServices::FILE_NAMED_STREAMS,
};

use super::copy::{Stream, stream_info};
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeSpace {
    pub allocation_unit: u64,
    /// Free bytes available to the caller, limited by its quota and actual free space.
    pub available_to_caller: u64,
}

/// A regular file under a retained parent. `observed` is the exact expected native stamp.
#[derive(Clone, Copy)]
pub struct CheckedFile<'a> {
    pub parent: &'a Directory,
    pub name: &'a OsStr,
    pub observed: Stamp,
}

impl Directory {
    pub fn is_cross_volume_with(&self, target: &Directory) -> io::Result<bool> {
        Ok(self.rename_volume()? != target.rename_volume()?)
    }

    pub fn holds_named_streams(&self) -> io::Result<bool> {
        Ok(self.0.volume_info()?.1 & FILE_NAMED_STREAMS != 0)
    }

    pub fn volume_space(&self) -> io::Result<VolumeSpace> {
        self.check_directory()?;
        let mut info = FILE_FS_FULL_SIZE_INFORMATION::default();
        let mut io_status = IO_STATUS_BLOCK::default();
        // SAFETY: the held synchronous directory and both writable output buffers live through
        // the call. `info` is the exact FileFsFullSizeInformation layout.
        let status = unsafe {
            NtQueryVolumeInformationFile(
                self.0.0.as_raw_handle(),
                &mut io_status,
                ptr::from_mut(&mut info).cast(),
                size_of::<FILE_FS_FULL_SIZE_INFORMATION>() as u32,
                FileFsFullSizeInformation,
            )
        };
        if status != 0 {
            return Err(nt_error(status));
        }
        let caller = u64::try_from(info.CallerAvailableAllocationUnits)
            .map_err(|_| invalid("Negative caller space on Windows volume"))?;
        let actual = u64::try_from(info.ActualAvailableAllocationUnits)
            .map_err(|_| invalid("Negative available space on Windows volume"))?;
        let unit = u64::from(info.SectorsPerAllocationUnit) * u64::from(info.BytesPerSector);
        if unit == 0 {
            return Err(invalid("Windows volume returned no allocation-unit size"));
        }
        let available_to_caller = caller
            .min(actual)
            .checked_mul(unit)
            .ok_or_else(|| invalid("Windows volume space does not fit in bytes"))?;
        Ok(VolumeSpace {
            allocation_unit: unit,
            available_to_caller,
        })
    }

    /// Remove a verified and empty owned staging directory. The filesystem enforces emptiness
    /// at unlink time. No traversal or recursive deletion is possible here.
    pub fn remove_empty_stage(&self, name: &str, observed: Stamp) -> io::Result<()> {
        validate_stage_name(name)?;
        self.rename_volume()?;
        if !observed.directory {
            return Err(invalid("Expected a Windows staging directory"));
        }
        let handle = MetadataHandle(self.relative(
            OsStr::new(name),
            DELETE | DIRECTORY_ACCESS,
            FILE_SHARE_READ,
            FILE_DIRECTORY_FILE,
            FILE_OPEN,
            0,
        )?);
        // A Samba server's folder shows its latest dates only through a new handle, so `observed`
        // can be older than what we did in it ourselves. It has to be the same folder, and empty.
        let live = handle.stamp()?;
        let same = |stamp: Stamp| (stamp.file_id, stamp.volume_guid, stamp.created);
        if !live.reliability.is_tracked()
            || !live.directory
            || live.is_reparse_point()
            || live.delete_pending
            || same(live) != same(observed)
        {
            return Err(io::Error::other(
                crate::file_identity::RecheckError::Changed,
            ));
        }
        unlink(&handle)
    }
}

impl CheckedFile<'_> {
    /// Count primary data and each independently allocated named data stream before writing.
    pub fn logical_stream_lengths(self) -> io::Result<Vec<u64>> {
        readable(self.observed)?;
        let mut sizes = vec![self.observed.len];
        sizes.extend(self.named_stream_lengths()?);
        Ok(sizes)
    }

    /// Read the stream inventory without opening file data. The copy worker handles EFS refusal.
    pub fn named_stream_lengths(self) -> io::Result<Vec<u64>> {
        if self.observed.attributes & FILE_ATTRIBUTE_ENCRYPTED != 0 {
            return Ok(Vec::new());
        }
        let metadata = self.parent.open_entry(self.name)?;
        self.observed
            .require_unchanged(metadata.stamp()?)
            .map_err(io::Error::other)?;
        Ok(streams(&metadata)?
            .into_iter()
            .map(|stream| stream.size)
            .collect())
    }

    /// Check both byte payloads and ADS inventories while data writers and rename are excluded.
    pub fn verify_copy(self, target: Self) -> io::Result<()> {
        let _verified = VerifiedPair::open(self, target, false)?;
        Ok(())
    }

    /// Verify again and remove the exact quarantined source link with the destination still
    /// held. Caller must already have durably recorded the retirement intent in its journal.
    pub fn retire_verified(self, target: Self) -> io::Result<()> {
        let verified = VerifiedPair::open(self, target, true)?;
        unlink(&verified.source)?;
        // POSIX unlink happens when this delete handle closes, with the destination still open.
        drop(verified.source);
        Ok(())
    }

    /// Restore the intended creation time if NTFS tunneled the old name's creation time onto
    /// a published copy. The exact converged destination stamp must be checked again by caller.
    pub fn restore_creation_time(self, created: i64) -> io::Result<Stamp> {
        if created <= 0 || self.observed.directory {
            return Err(invalid("Unsupported Windows creation-time repair"));
        }
        let file = self.open(FILE_WRITE_ATTRIBUTES)?;
        let times = FILE_BASIC_INFO {
            CreationTime: created,
            ..Default::default()
        };
        // SAFETY: this live, checked handle has attribute-write access. Only creation time is
        // set, using the exact FileBasicInfo structure and size.
        let ok = unsafe {
            SetFileInformationByHandle(
                file.0.as_raw_handle(),
                FileBasicInfo,
                ptr::from_ref(&times).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        file.stamp()
    }

    fn open(self, access: u32) -> io::Result<MetadataHandle> {
        readable(self.observed)?;
        let handle = MetadataHandle(self.parent.relative(
            self.name,
            GENERIC_READ | access | ENTRY_ACCESS,
            FILE_SHARE_READ,
            FILE_NON_DIRECTORY_FILE,
            FILE_OPEN,
            0,
        )?);
        self.observed
            .require_unchanged(handle.stamp()?)
            .map_err(io::Error::other)?;
        Ok(handle)
    }
}

/// The one kind of deletion that FAT, exFAT and shares know. The name goes when the handle is
/// closed.
pub(super) fn unlink_plain(file: &MetadataHandle) -> io::Result<()> {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: a synchronous call on the held handle, which has DELETE access, with the exact
    // layout of FileDispositionInfo.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.0.as_raw_handle(),
            FileDispositionInfo,
            ptr::from_ref(&disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(super) fn unlink(file: &MetadataHandle) -> io::Result<()> {
    if file.stamp()?.reliability == Reliability::InPlace {
        return unlink_plain(file);
    }
    let disposition = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE
            | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
            | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };
    // SAFETY: this is the exact FILE_DISPOSITION_INFO_EX layout and the synchronous,
    // non-reparse handle remains live with DELETE access until the caller closes it.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.0.as_raw_handle(),
            FileDispositionInfoEx,
            ptr::from_ref(&disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

struct VerifiedPair {
    source: MetadataHandle,
    _destination: MetadataHandle,
    _streams: Vec<(File, File)>,
}

impl VerifiedPair {
    fn open(from: CheckedFile<'_>, to: CheckedFile<'_>, delete: bool) -> io::Result<Self> {
        if !from.parent.is_cross_volume_with(to.parent)? || from.observed.len != to.observed.len {
            return Err(invalid(
                "Expected an equivalent regular file on another Windows volume",
            ));
        }
        let mut source = from.open(if delete { DELETE } else { 0 })?;
        let mut destination = to.open(0)?;
        let sources = streams(&source)?;
        let targets = streams(&destination)?;
        if !sources
            .iter()
            .map(|s| (&s.suffix, s.size))
            .eq(targets.iter().map(|s| (&s.suffix, s.size)))
        {
            return Err(io::Error::other(
                "The destination's Windows stream inventory differs from the source",
            ));
        }
        let mut held_streams = Vec::with_capacity(sources.len());
        for (old, new) in sources.iter().zip(&targets) {
            held_streams.push((
                from.parent
                    .open_stream(from.name, old, GENERIC_READ, FILE_OPEN)?,
                to.parent
                    .open_stream(to.name, new, GENERIC_READ, FILE_OPEN)?,
            ));
        }
        let mut buffers = (vec![0; 128 * 1024], vec![0; 128 * 1024]);
        compare(
            &mut source.0,
            &mut destination.0,
            from.observed.len,
            &mut buffers,
        )?;
        for ((input, output), stream) in held_streams.iter_mut().zip(&sources) {
            compare(input, output, stream.size, &mut buffers)?;
        }
        from.observed
            .require_unchanged(source.stamp()?)
            .map_err(io::Error::other)?;
        to.observed
            .require_unchanged(destination.stamp()?)
            .map_err(io::Error::other)?;
        Ok(Self {
            source,
            _destination: destination,
            _streams: held_streams,
        })
    }
}

fn streams(file: &MetadataHandle) -> io::Result<Vec<Stream>> {
    let mut found = if file.volume_info()?.1 & FILE_NAMED_STREAMS != 0 {
        stream_info(file)?
    } else {
        Vec::new()
    };
    found.sort_unstable_by(|left, right| left.suffix.cmp(&right.suffix));
    Ok(found)
}

fn compare(
    source: &mut File,
    destination: &mut File,
    mut bytes: u64,
    buffers: &mut (Vec<u8>, Vec<u8>),
) -> io::Result<()> {
    while bytes != 0 {
        let count = bytes.min(buffers.0.len() as u64) as usize;
        crate::errors::read_exact(&mut *source, &mut buffers.0[..count])?;
        crate::errors::read_exact(&mut *destination, &mut buffers.1[..count])?;
        if buffers.0[..count] != buffers.1[..count] {
            return Err(io::Error::other(
                "The destination's file data differs from the source",
            ));
        }
        bytes -= count as u64;
    }
    // Verify EOF of each stream too, not just a prefix of the expected length.
    if retry_lock(|| source.read(&mut [0]))? != 0 || retry_lock(|| destination.read(&mut [0]))? != 0
    {
        return Err(io::Error::other(
            "A Windows data stream grew during verification",
        ));
    }
    Ok(())
}

fn readable(stamp: Stamp) -> io::Result<()> {
    stamp.require_unchanged(stamp).map_err(io::Error::other)?;
    if stamp.directory
        || stamp.attributes & (FILE_ATTRIBUTE_ENCRYPTED | FILE_ATTRIBUTE_OFFLINE) != 0
    {
        return Err(unsupported(
            "Cross-volume verification requires an ordinary unencrypted local file",
        ));
    }
    Ok(())
}
