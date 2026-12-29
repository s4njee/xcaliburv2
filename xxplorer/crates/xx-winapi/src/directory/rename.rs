//! P02 and WIN-O13 native case policy and non-replacing, handle-based rename.

use super::*;
use std::{cmp::Ordering, ffi::OsString};
use windows_sys::{
    Wdk::Storage::FileSystem::FILE_OPEN_NO_RECALL,
    Win32::{
        Foundation::OBJ_CASE_INSENSITIVE,
        Globalization::{CSTR_EQUAL, CSTR_GREATER_THAN, CSTR_LESS_THAN, CompareStringOrdinal},
        Storage::FileSystem::{
            FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_CASE_SENSITIVE_INFO, FileCaseSensitiveInfo,
            GetFileInformationByHandleEx,
        },
        System::SystemServices::{
            FILE_CS_FLAG_CASE_SENSITIVE_DIR, IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK,
        },
    },
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NameCase {
    Sensitive,
    Insensitive,
}

impl NameCase {
    /// Compare the native code units. This is for planning, never permission to replace.
    pub fn compare(self, first: &[u16], second: &[u16]) -> io::Result<Ordering> {
        if self == Self::Sensitive || first.is_empty() || second.is_empty() {
            return Ok(first.cmp(second));
        }
        let first_len = i32::try_from(first.len()).map_err(|_| invalid("Windows name too long"))?;
        let second_len =
            i32::try_from(second.len()).map_err(|_| invalid("Windows name too long"))?;
        // SAFETY: both counted UTF-16 buffers remain valid. TRUE requests the operating
        // system ordinal upcase table, not locale-sensitive comparison or Unicode folding.
        let result = unsafe {
            CompareStringOrdinal(first.as_ptr(), first_len, second.as_ptr(), second_len, 1)
        };
        match result {
            CSTR_LESS_THAN => Ok(Ordering::Less),
            CSTR_EQUAL => Ok(Ordering::Equal),
            CSTR_GREATER_THAN => Ok(Ordering::Greater),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub fn same_name(self, first: &OsStr, second: &OsStr) -> io::Result<bool> {
        let first: Vec<_> = first.encode_wide().collect();
        let second: Vec<_> = second.encode_wide().collect();
        self.compare(&first, &second)
            .map(|result| result == Ordering::Equal)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RenameStamp {
    pub stamp: Stamp,
    pub reparse_tag: Option<u32>,
}

impl Directory {
    /// Query the mode of the directory itself, not a mount's advertised capability.
    pub fn name_case(&self) -> io::Result<NameCase> {
        self.check_directory()?;
        let mut case = FILE_CASE_SENSITIVE_INFO::default();
        // SAFETY: the retained directory lives through the call and the output has
        // exactly the FileCaseSensitiveInfo layout.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                self.0.0.as_raw_handle(),
                FileCaseSensitiveInfo,
                ptr::from_mut(&mut case).cast(),
                size_of::<FILE_CASE_SENSITIVE_INFO>() as u32,
            )
        };
        if ok == 0 {
            let error = io::Error::last_os_error();
            if matches!(self.0.file_system(), Ok(FileSystem::Sftp)) {
                return Ok(NameCase::Sensitive);
            }
            // FAT and exFAT have no such setting, and never tell case apart. Servers without it
            // are taken the same way, so two names that differ only in case are a conflict.
            if crate::file_identity::id_not_supported(&error) && self.is_in_place()? {
                return Ok(NameCase::Insensitive);
            }
            return Err(error);
        }
        if case.Flags & !FILE_CS_FLAG_CASE_SENSITIVE_DIR != 0 {
            return Err(unsupported("Windows returned unknown directory case flags"));
        }
        Ok(if case.Flags == 0 {
            NameCase::Insensitive
        } else {
            NameCase::Sensitive
        })
    }

    /// Obtain the exact directory binding. An 8.3 alias or differently cased spelling
    /// is not accepted as the requested source or as proof of a published target.
    pub fn inspect_rename(&self, name: &OsStr) -> io::Result<RenameStamp> {
        let item = self.open_rename(name, 0, None)?;
        rename_stamp(&item, Some(name))
    }

    /// Move the exact checked link with the replacement bit off. An ordinary same-volume
    /// rename can rename files, real directories, and known opaque symlinks/junctions.
    /// No rewrite, dereference or native fallback on errors.
    pub fn rename_item_from(
        &self,
        source: &Self,
        old: &OsStr,
        expected: RenameStamp,
        new: &OsStr,
        unaliased: bool,
    ) -> io::Result<()> {
        self.require_same_publication_volume(source)?;
        let request = RenameRequest::new(self.0.0.as_raw_handle(), new)?;
        let item = source.open_rename(old, DELETE, None)?;
        if rename_stamp(&item, Some(old))? != expected {
            return Err(io::Error::other(
                crate::file_identity::RecheckError::Changed,
            ));
        }
        if unaliased && !expected.stamp.directory && !item.is_unaliased_file()? {
            return Err(unsupported(
                "Windows staged rename cannot track a file with multiple hard links",
            ));
        }
        self.rename_checked_handle(&item, &request)
    }

    /// Validate alias safety before beginning a batch so rejection does not park other items.
    pub fn inspect_batch_rename(&self, name: &OsStr) -> io::Result<RenameStamp> {
        let item = self.open_rename(name, 0, None)?;
        let observed = rename_stamp(&item, Some(name))?;
        if !observed.stamp.directory && !item.is_unaliased_file()? {
            return Err(unsupported(
                "Windows staged rename cannot track a file with multiple hard links",
            ));
        }
        Ok(observed)
    }

    /// Repair an NTFS-tunneled creation time on the exact renamed entry only.
    pub fn restore_rename_creation(
        &self,
        name: &OsStr,
        observed: RenameStamp,
        created: i64,
    ) -> io::Result<RenameStamp> {
        if created <= 0 {
            return Err(invalid("Invalid Windows rename creation time"));
        }
        let entry = self.open_rename(name, FILE_WRITE_ATTRIBUTES, None)?;
        if rename_stamp(&entry, Some(name))? != observed
            || (!observed.stamp.directory && !entry.is_unaliased_file()?)
        {
            return Err(io::Error::other(
                crate::file_identity::RecheckError::Changed,
            ));
        }
        let info = FILE_BASIC_INFO {
            CreationTime: created,
            ..Default::default()
        };
        // SAFETY: this is the checked, non-followed handle, with attribute-write access
        // and without delete/write sharing. Zero leaves all other basic fields unchanged.
        if unsafe {
            SetFileInformationByHandle(
                entry.0.as_raw_handle(),
                FileBasicInfo,
                ptr::from_ref(&info).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        rename_stamp(&entry, Some(name))
    }

    pub(super) fn open_rename(
        &self,
        name: &OsStr,
        access: u32,
        lookup_case: Option<NameCase>,
    ) -> io::Result<MetadataHandle> {
        self.relative_open(
            component_wide(name)?,
            RelativeOpen {
                access: ENTRY_ACCESS | access,
                share: if access != 0 { FILE_SHARE_READ } else { SHARE },
                options: FILE_OPEN_NO_RECALL,
                disposition: FILE_OPEN,
                attributes: 0,
                // This is one literal component and FILE_OPEN_REPARSE_POINT is mandatory
                // in relative_open. This permits opening only the leaf reparse itself.
                object_attributes: if lookup_case == Some(NameCase::Insensitive) {
                    OBJ_CASE_INSENSITIVE
                } else {
                    0
                },
                retry_locks: true,
            },
        )
        .map(MetadataHandle)
    }

    /// What has `name` here, under any spelling this directory treats as the same: its own exact
    /// name, and its stamp if it can be tracked. For asking about a conflict, not for changing it.
    pub fn occupant(
        &self,
        name: &OsStr,
        case: NameCase,
    ) -> io::Result<Option<(OsString, io::Result<RenameStamp>)>> {
        match self.open_rename(name, 0, Some(case)) {
            Ok(item) => Ok(Some((item.normalized_name()?, rename_stamp(&item, None)))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Check a destination for any alias (including one short name). Do not use the
    /// answer to authorize mutation or to infer that two names bind the same link.
    pub fn rename_name_occupied(&self, name: &OsStr, case: NameCase) -> io::Result<bool> {
        match self.open_rename(name, 0, Some(case)) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

pub(super) fn rename_stamp(
    item: &MetadataHandle,
    exact_name: Option<&OsStr>,
) -> io::Result<RenameStamp> {
    let stamp = item.stamp()?;
    if !stamp.reliability.is_tracked() || stamp.delete_pending {
        return Err(unsupported(
            "Windows rename requires stable local file identity",
        ));
    }
    if stamp.attributes
        & (FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
        != 0
        // What a cloud provider keeps can change its name without its contents.
        && !item.is_cloud_item()?
    {
        return Err(unsupported(
            "Refusing to change a recalled or offline entry",
        ));
    }
    let reparse_tag = if stamp.is_reparse_point() {
        let tag = item.reparse_tag()?;
        if !matches!(tag, IO_REPARSE_TAG_MOUNT_POINT | IO_REPARSE_TAG_SYMLINK) {
            return Err(unsupported(
                "This kind of Windows reparse point cannot be renamed",
            ));
        }
        Some(tag)
    } else {
        None
    };
    if let Some(name) = exact_name {
        let actual: OsString = item.normalized_name()?;
        if actual != name {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Windows filename spelling changed",
            ));
        }
    }
    Ok(RenameStamp { stamp, reparse_tag })
}
