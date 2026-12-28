//! WIN-O10. Scope metadata-only Windows attribute edits to checked, non-opaque handles.

use super::{
    enumeration::{DirectoryIds, OPAQUE_ATTRIBUTES},
    *,
};
use crate::file_identity::RecheckError;
use std::ffi::OsString;
use windows_sys::Wdk::Storage::FileSystem::FILE_OPEN_NO_RECALL;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM,
    FILE_ATTRIBUTE_TEMPORARY, FILE_LIST_DIRECTORY,
};

#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditableAttribute {
    ReadOnly = FILE_ATTRIBUTE_READONLY,
    Hidden = FILE_ATTRIBUTE_HIDDEN,
    System = FILE_ATTRIBUTE_SYSTEM,
    Archive = FILE_ATTRIBUTE_ARCHIVE,
    NotContentIndexed = FILE_ATTRIBUTE_NOT_CONTENT_INDEXED,
}

const EDITABLE: u32 = FILE_ATTRIBUTE_READONLY
    | FILE_ATTRIBUTE_HIDDEN
    | FILE_ATTRIBUTE_SYSTEM
    | FILE_ATTRIBUTE_ARCHIVE
    | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;

// FILE_BASIC_INFO changes the entire mutable attribute set. Preserve other legal flags
// and leave structural flags (e.g. sparse, encrypted, directory) to the filesystem.
const BASIC_SET: u32 = EDITABLE | FILE_ATTRIBUTE_TEMPORARY | FILE_ATTRIBUTE_OFFLINE;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AttributePatch {
    mask: u32,
    desired: u32,
}

impl AttributePatch {
    pub fn from_bits(mask: u32, desired: u32) -> io::Result<Self> {
        if mask == 0 || mask & !EDITABLE != 0 || desired & !mask != 0 {
            return Err(invalid("Invalid Windows attribute edit mask"));
        }
        Ok(Self { mask, desired })
    }

    pub fn bits(self) -> (u32, u32) {
        (self.mask, self.desired)
    }

    pub fn new(flags: &[(EditableAttribute, bool)]) -> io::Result<Self> {
        let (mut mask, mut desired) = (0, 0);
        for &(attribute, value) in flags {
            let bit = attribute as u32;
            if mask & bit != 0 {
                return Err(invalid("Duplicate Windows attribute in edit"));
            }
            mask |= bit;
            if value {
                desired |= bit;
            }
        }
        Self::from_bits(mask, desired)
    }

    fn mask(self, directory: bool) -> u32 {
        // Read-only is not a directory write-permission bit on Windows. Do not clear
        // folder customization metadata as a side effect of a recursive read-only edit.
        if directory {
            self.mask & !FILE_ATTRIBUTE_READONLY
        } else {
            self.mask
        }
    }

    pub fn observed(self, stamp: Stamp) -> u32 {
        stamp.attributes & self.mask(stamp.directory)
    }

    pub fn validate_observed(self, directory: bool, bits: u32) -> bool {
        bits & !self.mask(directory) == 0
    }
}

#[derive(Debug)]
pub struct AttributeChild {
    pub name: OsString,
    pub id: [u8; 16],
    pub directory: bool,
    pub opaque: bool,
}

impl Directory {
    /// Reacquire the checked job directory with LIST_DIRECTORY. The path is only a
    /// locator, walked without following reparses, and is never used for enumeration.
    pub fn metadata_listing(&self) -> io::Result<Self> {
        self.publication_volume()?;
        let expected = checked(&self.0)?;
        let path = self.volume_path()?;
        validate_volume_locator(&path)?;
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(invalid(
                "This Windows metadata listing requires a folder below the volume root",
            ));
        };
        Self::open_verbatim(parent)?.open_attribute_directory(name, |live| {
            if live.file_id == expected.file_id
                && live.volume_guid == expected.volume_guid
                && live.created == expected.created
            {
                Ok(())
            } else {
                Err(io::Error::other(RecheckError::Changed))
            }
        })
    }

    /// Acquire metadata only, without following or recalling the selected entry.
    pub fn observe_attributes(&self, name: &OsStr) -> io::Result<Stamp> {
        checked(&self.attribute_open(name, false, false)?)
    }

    /// Return the same directory handle on which the caller's identity check succeeded.
    pub fn open_attribute_directory(
        &self,
        name: &OsStr,
        verify: impl FnOnce(Stamp) -> io::Result<()>,
    ) -> io::Result<Self> {
        let handle = self.attribute_open(name, true, false)?;
        let stamp = checked(&handle)?;
        if !stamp.directory {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        verify(stamp)?;
        Ok(Self(handle))
    }

    /// Query each directory by handle. This directory was opened with LIST_DIRECTORY.
    /// Neither the metadata query nor the returned name authorizes entering a child.
    pub fn attribute_children(&self, limit: usize) -> io::Result<Vec<AttributeChild>> {
        let mut buffer = vec![0u64; 8192];
        let mut entries = Vec::new();
        let mut restart = true;
        let mut ids = DirectoryIds::of(checked(&self.0)?.reliability);
        loop {
            let current = checked(&self.0)?;
            if !current.directory {
                return Err(io::ErrorKind::NotADirectory.into());
            }
            let batch = match ids.batch(self, &mut buffer, restart) {
                Err(error)
                    if restart
                        && matches!(ids, DirectoryIds::Short)
                        && crate::file_identity::id_not_supported(&error) =>
                {
                    ids = DirectoryIds::Absent;
                    continue;
                }
                batch => batch?,
            };
            let Some(batch) = batch else {
                break;
            };
            ids.parse(batch, &mut entries)?;
            if entries.len() > limit {
                return Err(invalid("Windows attribute job exceeds its item limit"));
            }
            restart = false;
        }
        Ok(entries
            .into_iter()
            .map(|entry| AttributeChild {
                name: entry.name,
                id: entry.id,
                directory: entry.shape & FILE_ATTRIBUTE_DIRECTORY != 0,
                opaque: entry.shape & OPAQUE_ATTRIBUTES != 0,
            })
            .collect())
    }

    /// Set only requested editable bits on the rechecked original object. Returns false
    /// for a no-op, including replay after a successful but unrecorded attribute write.
    pub fn update_attributes(
        &self,
        name: &OsStr,
        patch: AttributePatch,
        observed: u32,
        verify: impl Fn(Stamp) -> io::Result<()>,
    ) -> io::Result<bool> {
        let initial = self.observe_attributes(name)?;
        verify(initial)?;
        let mask = patch.mask(initial.directory);
        let desired = patch.desired & mask;
        if initial.attributes & mask == desired {
            return Ok(false);
        }
        let handle = self.attribute_open(name, false, true)?;
        let stamp = checked(&handle)?;
        verify(stamp)?;
        if !stamp.directory && !handle.is_unaliased_file()? {
            return Err(unsupported(
                "Refusing to change attributes through a hard link",
            ));
        }
        let current = handle.attributes()?;
        if current & OPAQUE_ATTRIBUTES != 0
            || (current & FILE_ATTRIBUTE_DIRECTORY != 0) != initial.directory
        {
            return Err(io::Error::other(RecheckError::Changed));
        }
        if current & mask == desired {
            return Ok(false);
        }
        if current & mask != observed {
            return Err(io::Error::other(RecheckError::Changed));
        }
        let next = (current & BASIC_SET & !mask) | desired;
        let basic = FILE_BASIC_INFO {
            FileAttributes: if next == 0 {
                FILE_ATTRIBUTE_NORMAL
            } else {
                next
            },
            ..Default::default()
        };
        // SAFETY: the checked, live handle has FILE_WRITE_ATTRIBUTES. The native input
        // is an initialized basic-info struct with all timestamp fields unchanged.
        let ok = unsafe {
            SetFileInformationByHandle(
                handle.0.as_raw_handle(),
                FileBasicInfo,
                ptr::from_ref(&basic).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let after = handle.attributes()?;
        if after & mask != desired || (after ^ current) & !(mask | FILE_ATTRIBUTE_NORMAL) != 0 {
            return Err(io::Error::other(
                "Windows did not confirm that only the selected attribute bits changed",
            ));
        }
        Ok(true)
    }

    fn attribute_open(&self, name: &OsStr, list: bool, write: bool) -> io::Result<MetadataHandle> {
        let access = ENTRY_ACCESS
            | if list {
                FILE_LIST_DIRECTORY | FILE_TRAVERSE
            } else {
                0
            }
            | if write { FILE_WRITE_ATTRIBUTES } else { 0 };
        self.relative_open(
            component_wide(name)?,
            RelativeOpen {
                access,
                share: if write || list {
                    FILE_SHARE_READ
                } else {
                    SHARE
                },
                options: FILE_OPEN_NO_RECALL,
                disposition: FILE_OPEN,
                attributes: 0,
                object_attributes: OBJ_DONT_REPARSE,
                retry_locks: true,
            },
        )
        .map(MetadataHandle)
    }
}

fn checked(handle: &MetadataHandle) -> io::Result<Stamp> {
    let stamp = handle.stamp()?;
    if !stamp.reliability.is_tracked()
        || stamp.delete_pending
        || stamp.attributes & OPAQUE_ATTRIBUTES != 0
    {
        return Err(unsupported(
            "This Windows entry is opaque or has no stable local identity",
        ));
    }
    Ok(stamp)
}
