//! Handle-relative Windows enumeration shared by tree operations.

use super::*;
use std::ffi::OsString;
use std::mem::offset_of;
use std::os::windows::ffi::OsStringExt;
use std::slice;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_FULL_DIR_INFORMATION, FILE_ID_EXTD_DIR_INFORMATION, FILE_ID_FULL_DIR_INFORMATION,
    FileFullDirectoryInformation, FileIdExtdDirectoryInformation, FileIdFullDirectoryInformation,
    NtQueryDirectoryFile,
};
use windows_sys::Win32::{
    Foundation::{STATUS_NO_MORE_FILES, STATUS_NO_SUCH_FILE, STATUS_SUCCESS},
    Storage::FileSystem::{
        FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    },
};

pub(super) const OPAQUE_ATTRIBUTES: u32 = FILE_ATTRIBUTE_REPARSE_POINT
    | FILE_ATTRIBUTE_OFFLINE
    | FILE_ATTRIBUTE_RECALL_ON_OPEN
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
pub(super) const SHAPE_ATTRIBUTES: u32 = OPAQUE_ATTRIBUTES | FILE_ATTRIBUTE_DIRECTORY;

pub(super) struct ListedEntry {
    pub name: OsString,
    pub id: [u8; 16],
    pub shape: u32,
    pub created: i64,
    pub modified: i64,
    pub end: i64,
    pub allocation: i64,
    pub attributes: u32,
    pub reparse_tag: u32,
}

pub(super) fn directory_batch<'a>(
    directory: &Directory,
    buffer: &'a mut [u64],
    restart: bool,
) -> io::Result<Option<&'a [u8]>> {
    DirectoryIds::Extended.batch(directory, buffer, restart)
}

pub(super) fn parse_batch(data: &[u8], entries: &mut Vec<ListedEntry>) -> io::Result<()> {
    DirectoryIds::Extended.parse(data, entries)
}

#[derive(Clone, Copy)]
pub(super) enum DirectoryIds {
    Extended,
    /// The 64-bit IDs of FAT, exFAT and older servers.
    Short,
    /// None, all zeros: Windows' NFS and WebDAV clients list no IDs.
    Absent,
}

impl DirectoryIds {
    /// What a local volume with this kind of IDs answers.
    pub(super) fn of(reliability: Reliability) -> Self {
        if reliability == Reliability::InPlace {
            Self::Short
        } else {
            Self::Extended
        }
    }

    /// The next records. Turns to [`Absent`](Self::Absent) where a share has no IDs to list.
    pub(super) fn batch<'a>(
        &mut self,
        directory: &Directory,
        buffer: &'a mut [u64],
        restart: bool,
    ) -> io::Result<Option<&'a [u8]>> {
        match self.query(directory, buffer, restart) {
            Err(error)
                if restart
                    && matches!(self, Self::Short)
                    && crate::file_identity::id_not_supported(&error) =>
            {
                *self = Self::Absent;
                self.query(directory, buffer, restart)
            }
            result => result,
        }
        .map(|length| {
            // SAFETY: only expose bytes reported within the live, initialized allocation.
            length.map(|length| unsafe { slice::from_raw_parts(buffer.as_ptr().cast(), length) })
        })
    }

    /// How many bytes of records are in `buffer` now.
    fn query(
        self,
        directory: &Directory,
        buffer: &mut [u64],
        restart: bool,
    ) -> io::Result<Option<usize>> {
        let mut status_block = IO_STATUS_BLOCK::default();
        let capacity = size_of_val(buffer);
        // SAFETY: the synchronous directory handle is live and both outputs are writable.
        // The listing buffer is 8-byte aligned and the request contains no name or callback.
        let status = unsafe {
            NtQueryDirectoryFile(
                directory.0.0.as_raw_handle(),
                ptr::null_mut(),
                None,
                ptr::null(),
                &mut status_block,
                buffer.as_mut_ptr().cast(),
                capacity as u32,
                match self {
                    Self::Extended => FileIdExtdDirectoryInformation,
                    Self::Short => FileIdFullDirectoryInformation,
                    Self::Absent => FileFullDirectoryInformation,
                },
                false,
                ptr::null(),
                restart,
            )
        };
        match status {
            STATUS_NO_MORE_FILES => Ok(None),
            STATUS_NO_SUCH_FILE if restart => Ok(None),
            STATUS_SUCCESS if (1..=capacity).contains(&status_block.Information) => {
                Ok(Some(status_block.Information))
            }
            STATUS_SUCCESS => Err(bad_record()),
            _ => Err(nt_error(status)),
        }
    }

    pub(super) fn parse(self, mut data: &[u8], entries: &mut Vec<ListedEntry>) -> io::Result<()> {
        type Record = FILE_ID_EXTD_DIR_INFORMATION;
        type Legacy = FILE_ID_FULL_DIR_INFORMATION;
        const {
            assert!(offset_of!(Record, NextEntryOffset) == offset_of!(Legacy, NextEntryOffset));
            assert!(offset_of!(Record, FileNameLength) == offset_of!(Legacy, FileNameLength));
            assert!(offset_of!(Record, FileAttributes) == offset_of!(Legacy, FileAttributes));
            assert!(offset_of!(Record, CreationTime) == offset_of!(Legacy, CreationTime));
            assert!(offset_of!(Record, LastWriteTime) == offset_of!(Legacy, LastWriteTime));
            assert!(offset_of!(Record, EndOfFile) == offset_of!(Legacy, EndOfFile));
            assert!(offset_of!(Record, AllocationSize) == offset_of!(Legacy, AllocationSize));
            // The plain record is the legacy one without its ID.
            type Plain = FILE_FULL_DIR_INFORMATION;
            assert!(offset_of!(Plain, FileNameLength) == offset_of!(Legacy, FileNameLength));
            assert!(offset_of!(Plain, AllocationSize) == offset_of!(Legacy, AllocationSize));
            assert!(offset_of!(Plain, EaSize) == offset_of!(Legacy, EaSize));
        }
        let (name_offset, id_offset, id_len) = match self {
            Self::Extended => (offset_of!(Record, FileName), offset_of!(Record, FileId), 16),
            Self::Short => (offset_of!(Legacy, FileName), offset_of!(Legacy, FileId), 8),
            Self::Absent => (offset_of!(FILE_FULL_DIR_INFORMATION, FileName), 0, 0),
        };
        fn field(data: &[u8], offset: usize) -> u32 {
            u32::from_ne_bytes(
                data[offset..offset + 4]
                    .try_into()
                    .expect("fixed header field"),
            )
        }
        fn field64(data: &[u8], offset: usize) -> i64 {
            i64::from_ne_bytes(
                data[offset..offset + 8]
                    .try_into()
                    .expect("fixed header field"),
            )
        }

        loop {
            if data.len() < name_offset {
                return Err(bad_record());
            }
            let next = field(data, offset_of!(Record, NextEntryOffset)) as usize;
            let name_len = field(data, offset_of!(Record, FileNameLength)) as usize;
            let end = name_offset.checked_add(name_len).ok_or_else(bad_record)?;
            if name_len == 0
                || !name_len.is_multiple_of(2)
                || end > data.len()
                || (next != 0 && (next < end || next >= data.len() || !next.is_multiple_of(8)))
            {
                return Err(bad_record());
            }
            let mut wide: Vec<_> = data[name_offset..end]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&unit| u16::from_ne_bytes(unit))
                .collect();
            // The WebDAV client counts the NUL after a name too.
            if matches!(self, Self::Absent) && wide.last() == Some(&0) {
                wide.pop();
            }
            if !matches!(wide.as_slice(), [46] | [46, 46]) {
                let name = OsString::from_wide(&wide);
                if !valid_component(&name) {
                    return Err(bad_record());
                }
                let mut id = [0; 16];
                id[..id_len].copy_from_slice(&data[id_offset..id_offset + id_len]);
                let reparse_tag = match self {
                    Self::Extended => field(data, offset_of!(Record, ReparsePointTag)),
                    Self::Short | Self::Absent => 0,
                };
                let attributes = crate::file_identity::without_cloud(
                    field(data, offset_of!(Record, FileAttributes)),
                    reparse_tag,
                );
                entries.push(ListedEntry {
                    name,
                    id,
                    shape: attributes & SHAPE_ATTRIBUTES,
                    created: field64(data, offset_of!(Record, CreationTime)),
                    modified: field64(data, offset_of!(Record, LastWriteTime)),
                    end: field64(data, offset_of!(Record, EndOfFile)),
                    allocation: field64(data, offset_of!(Record, AllocationSize)),
                    attributes,
                    reparse_tag,
                });
            }
            if next == 0 {
                break Ok(());
            }
            data = &data[next..];
        }
    }
}

fn bad_record() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid Windows directory enumeration record",
    )
}
