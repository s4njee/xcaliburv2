//! Windows transfer primitives and the confirmed-overwrite journal.

pub mod attributes;
mod blame;
pub mod conversion;
pub mod copy;
pub mod delete;
#[cfg(feature = "archives")]
pub(crate) mod downloaded;
pub mod durability;
pub mod edit;
pub mod failures;
pub mod links;
pub mod move_job;
pub mod overwrite;
pub mod permissions;
mod redo;
mod relink;
pub mod rename;
pub mod shell;
pub mod templates;
pub mod transfer;
pub mod trash;
#[cfg(feature = "archives")]
pub(crate) mod tree;
pub mod undo;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de, ser};
use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
};
use xx_core::{
    path_codec,
    windows_path::{resolve_folder_argument, validate_new_name},
};
use xx_winapi::{
    directory::{Directory, is_link_refusal, validate_locator},
    file_identity::{FileId, MetadataHandle, Reliability, Stamp},
};

#[derive(Debug)]
pub struct Dir(Directory);

impl Dir {
    /// Open an absolute drive/share path without following a child reparse point.
    pub fn open_absolute(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Expected an absolute Windows directory",
            ));
        }
        Directory::open_verbatim(&resolve_folder_argument(path)?).map(Self)
    }

    /// Open the folder that the user sees at `path`. A link on the way is followed, once: what it
    /// leads to is then opened without following any, so a link put in the way later is refused.
    /// For a folder the user chose, not for one that a journal remembers.
    pub fn open_shown(path: &Path) -> io::Result<Self> {
        match Self::open_absolute(path) {
            Err(error) if is_link_refusal(&error) => {
                let real = xx_winapi::file_identity::real_path(&resolve_folder_argument(path)?)?;
                Directory::open_verbatim(&real).map(Self)
            }
            dir => dir,
        }
    }

    /// [`open_shown`](Self::open_shown) to change something in it: refused on a share that is only
    /// read (WIN-N05, N17).
    pub fn open_to_change(path: &Path) -> io::Result<Self> {
        xx_core::shares::refuse_writes(path)?;
        Self::open_shown(path)
    }

    pub fn open_dir(&self, name: &OsStr) -> io::Result<Self> {
        self.0.open_dir(name).map(Self)
    }

    pub fn open_entry(&self, name: &OsStr) -> io::Result<MetadataHandle> {
        self.0.open_entry(name)
    }

    pub fn stamp(&self) -> io::Result<Stamp> {
        self.0.stamp()
    }

    /// Record a stable directory locator. A returned locator is not a checked handle.
    pub fn pin(&self) -> io::Result<PinnedDir> {
        let identity = DirectoryIdentity::checked(self.stamp()?)?;
        let path = self.0.locator()?;
        let pin = PinnedDir { path, identity };
        pin.validate_locator()?;
        Ok(pin)
    }

    /// Make a journal that only this process can read or write while it is open.
    #[cfg(feature = "archives")]
    pub(crate) fn new_journal(&self, name: &OsStr) -> io::Result<std::fs::File> {
        self.0.open_journal(name, true)
    }

    #[cfg(feature = "archives")]
    pub(crate) fn old_journal(&self, name: &OsStr) -> io::Result<std::fs::File> {
        self.0.open_journal(name, false)
    }

    /// Reserve a new stage relative to this directory, with no adoption or overwrite.
    pub fn create_stage(&self, name: &str) -> io::Result<Self> {
        DirectoryIdentity::checked(self.stamp()?)?;
        self.0.create_stage(name).map(Self)
    }

    /// Claim a visible folder name for a new directory. Existing entries are not opened.
    pub fn claim_folder(&self, name: &OsStr) -> io::Result<Self> {
        validate_new_name(name).map_err(invalid_name)?;
        self.0.claim_folder(name).map(Self)
    }

    /// Publish a file or directory from another held parent, with no replacement or fallback.
    /// Record `expected` after finishing the staging writes and closing their data handles.
    pub fn publish_from(
        &self,
        source_dir: &Self,
        source_name: &OsStr,
        expected: Stamp,
        target_name: &OsStr,
    ) -> io::Result<()> {
        validate_new_name(target_name).map_err(invalid_name)?;
        self.0
            .publish_from(&source_dir.0, source_name, expected, target_name)
    }
}

fn invalid_name(error: xx_core::windows_path::NameError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, error)
}

/// A serialized directory identity tolerates changes to the directory's contents, but not a
/// replacement object. Files have a separate full change-stamp check in `xx-winapi`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectoryIdentity {
    volume_guid: [u8; 16],
    volume_serial: u64,
    file_id: [u8; 16],
    created: i64,
    /// On FAT, exFAT or a share: see [`Reliability::InPlace`]. The top folder there has no dates.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    in_place: bool,
}

impl DirectoryIdentity {
    fn checked(stamp: Stamp) -> io::Result<Self> {
        if !stamp.directory || stamp.is_reparse_point() || stamp.delete_pending {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Cannot pin this directory object",
            ));
        }
        let in_place = stamp.reliability == Reliability::InPlace;
        if let (FileId::Full { serial, id }, Some(volume_guid)) = (stamp.file_id, stamp.volume_guid)
            && (in_place || stamp.reliability == Reliability::Strong && stamp.created > 0)
        {
            return Ok(Self {
                volume_guid: volume_guid.as_bytes(),
                volume_serial: serial,
                file_id: id,
                created: stamp.created,
                in_place,
            });
        }
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Directory has no stable local Windows identity",
        ))
    }
}

/// A volume-GUID location and the identity expected there when a job is resumed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedDir {
    path: PathBuf,
    identity: DirectoryIdentity,
}

impl PinnedDir {
    pub fn resolve(path: &Path) -> io::Result<Self> {
        Dir::open_shown(path)?.pin()
    }

    /// Reopen without following reparses and return only the directory handle that matched.
    pub fn open(&self) -> io::Result<Dir> {
        self.open_with(Directory::open_verbatim)
    }

    fn open_with(&self, open: impl FnOnce(&Path) -> io::Result<Directory>) -> io::Result<Dir> {
        self.validate_locator()?;
        let dir = Dir(open(&self.path)?);
        if DirectoryIdentity::checked(dir.stamp()?)? != self.identity {
            return Err(io::Error::other("Directory changed since it was pinned"));
        }
        Ok(dir)
    }

    fn validate_locator(&self) -> io::Result<()> {
        if validate_locator(&self.path)?.as_bytes() != self.identity.volume_guid
            || !self.identity.in_place
                && (self.identity.file_id == [0; 16] || self.identity.created <= 0)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Inconsistent Windows directory locator",
            ));
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PinnedRecord {
    path: String,
    identity: DirectoryIdentity,
}

impl Serialize for PinnedDir {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        PinnedRecord {
            path: path_codec::encode_text(self.path.as_os_str()).map_err(ser::Error::custom)?,
            identity: self.identity,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PinnedDir {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let record = PinnedRecord::deserialize(deserializer)?;
        let pin = Self {
            path: path_codec::decode_text(&record.path)
                .map_err(de::Error::custom)?
                .into(),
            identity: record.identity,
        };
        pin.validate_locator().map_err(de::Error::custom)?;
        Ok(pin)
    }
}
