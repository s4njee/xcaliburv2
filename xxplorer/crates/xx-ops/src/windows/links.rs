//! Windows create-link intent, local Shell fallback, and identity-checked undo receipt.

use super::{Dir, PinnedDir, invalid_name};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Component, Path},
};
use xx_core::{path_codec, windows_path::validate_new_name};
use xx_winapi::file_identity::{FileId, Reliability, Stamp};

pub use xx_winapi::directory::links::LinkKind;

#[derive(Debug)]
pub struct CreatedLink {
    pub name: OsString,
    pub kind: LinkKind,
    /// The user-facing operation already succeeded even if a receipt could not be captured.
    pub undo: io::Result<LinkUndo>,
    pub cleanup_error: Option<io::Error>,
}

impl Dir {
    /// Create under a fresh, job-owned stage. Returns the actual filename, which may
    /// end in `.lnk` if native symlink creation was unavailable.
    pub fn create_link(
        &self,
        source: &Dir,
        source_name: &OsStr,
        requested_name: &OsStr,
        stage_name: &str,
    ) -> io::Result<CreatedLink> {
        validate_new_name(requested_name).map_err(invalid_name)?;
        let parent = self.pin()?;
        let target = source.0.link_target(source_name)?;
        let shell_path = target.shortcut_candidate();
        let shortcut_name = shortcut_name(requested_name);
        let shortcut = if shell_path.components().all(|component| match component {
            Component::Prefix(prefix) => matches!(prefix.kind(), std::path::Prefix::Disk(_)),
            Component::RootDir => true,
            Component::Normal(name) => validate_new_name(name).is_ok(),
            _ => false,
        }) && validate_new_name(&shortcut_name).is_ok()
        {
            Some((shortcut_name.as_os_str(), shell_path.as_path()))
        } else {
            None
        };
        let result = self
            .0
            .create_link(stage_name, requested_name, &target, shortcut)?;
        let name = match result.kind {
            LinkKind::Symbolic => requested_name.to_os_string(),
            LinkKind::Shortcut => shortcut_name,
        };
        let undo = result.stamp.and_then(|stamp| {
            Ok(LinkUndo {
                parent,
                name: name.clone(),
                expected: Fingerprint::capture(stamp, result.kind)?,
                kind: match result.kind {
                    LinkKind::Symbolic => RecordedKind::Symbolic,
                    LinkKind::Shortcut => RecordedKind::Shortcut,
                },
            })
        });
        Ok(CreatedLink {
            name,
            kind: result.kind,
            undo,
            cleanup_error: result.cleanup_error,
        })
    }
}

fn shortcut_name(name: &OsStr) -> OsString {
    let mut result = name.to_os_string();
    if !has_shortcut_extension(name) {
        result.push(".lnk");
    }
    result
}

fn has_shortcut_extension(name: &OsStr) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(OsStr::new("lnk")))
}

/// Persistable Windows undo action. It can unlink only the unchanged link at the
/// original bound name and never reads, follows or deletes that link's target.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LinkUndo {
    parent: PinnedDir,
    #[serde(with = "coded_name")]
    name: OsString,
    expected: Fingerprint,
    kind: RecordedKind,
}

impl LinkUndo {
    pub fn undo(&self) -> io::Result<()> {
        validate_new_name(&self.name).map_err(invalid_name)?;
        let kind = match self.kind {
            RecordedKind::Symbolic => LinkKind::Symbolic,
            RecordedKind::Shortcut if has_shortcut_extension(&self.name) => LinkKind::Shortcut,
            RecordedKind::Shortcut => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Undo receipt does not name a Shell Link",
                ));
            }
        };
        let directory = self.parent.open()?;
        let observed = directory.0.inspect_delete_entry(&self.name)?;
        if self.expected != Fingerprint::capture(observed, kind)? {
            return Err(io::Error::other("The created link changed before undo"));
        }
        // A symlink of either shape is an opaque leaf. A shortcut must be a regular file.
        // The native deletion operation rechecks this same stamp on its final DELETE handle.
        directory
            .0
            .delete_confirmed(
                &self.name,
                observed,
                super::delete::ReadOnlyPolicy::Keep,
                |_, _| Ok(()),
            )
            .map_err(io::Error::other)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum RecordedKind {
    Symbolic,
    Shortcut,
}

#[derive(Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Fingerprint {
    volume: [u8; 16],
    serial: u64,
    id: [u8; 16],
    created: i64,
    modified: i64,
    changed: i64,
    attributes: u32,
    len: u64,
}

mod coded_name {
    use super::*;
    use serde::{Deserializer, Serializer, de, ser};

    pub fn serialize<S: Serializer>(name: &OsStr, serializer: S) -> Result<S::Ok, S::Error> {
        let encoded = path_codec::encode_text(name).map_err(ser::Error::custom)?;
        serializer.serialize_str(&encoded)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<OsString, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        path_codec::decode_text(&encoded).map_err(de::Error::custom)
    }
}

impl Fingerprint {
    fn capture(stamp: Stamp, kind: LinkKind) -> io::Result<Self> {
        let shape = match kind {
            LinkKind::Symbolic => stamp.is_reparse_point(),
            LinkKind::Shortcut => !stamp.is_reparse_point() && !stamp.directory,
        };
        if !stamp.delete_pending
            && shape
            && let (Reliability::Strong, Some(guid), FileId::Full { serial, id }) =
                (stamp.reliability, stamp.volume_guid, stamp.file_id)
        {
            return Ok(Self {
                volume: guid.as_bytes(),
                serial,
                id,
                created: stamp.created,
                modified: stamp.modified,
                changed: stamp.changed,
                attributes: stamp.attributes,
                len: stamp.len,
            });
        }
        Err(io::Error::other("Undo could not verify the created link"))
    }
}
