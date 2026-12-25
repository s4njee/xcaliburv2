//! WIN-O09. Stage platform-native links and publish without replacing an existing name.

use super::*;
use std::{fs, os::windows::ffi::OsStringExt};
use windows_sys::{
    Wdk::Storage::FileSystem::FILE_OPEN_NO_RECALL,
    Win32::{
        Foundation::ERROR_PRIVILEGE_NOT_HELD,
        Storage::FileSystem::{
            CreateSymbolicLinkW, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            FILE_ATTRIBUTE_RECALL_ON_OPEN, SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE,
            SYMBOLIC_LINK_FLAG_DIRECTORY,
        },
        System::SystemServices::IO_REPARSE_TAG_SYMLINK,
    },
};

const ENTRY: &str = "item";
const MARKER: &str = "path-guard";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Symbolic,
    Shortcut,
}

#[derive(Debug)]
pub struct LinkTarget {
    drive_path: PathBuf,
    directory: bool,
}

impl LinkTarget {
    /// Exact unprefixed spelling for Shell Link. The caller must still validate that
    /// every path component has the same meaning without the verbatim path prefix.
    pub fn shortcut_candidate(&self) -> PathBuf {
        let wide: Vec<_> = self.drive_path.as_os_str().encode_wide().collect();
        PathBuf::from(std::ffi::OsString::from_wide(&wide[4..]))
    }
}

/// A successful native publication may have a separate undo or cleanup diagnostic.
/// An error in either must not trigger repeating the publication.
#[derive(Debug)]
pub struct PublishedLink {
    pub kind: LinkKind,
    pub stamp: io::Result<Stamp>,
    pub cleanup_error: Option<io::Error>,
}

impl Directory {
    /// Inspect a local regular file or directory without following child reparses.
    pub fn link_target(&self, name: &OsStr) -> io::Result<LinkTarget> {
        self.publication_volume()?;
        let entry = self.open_entry(name)?;
        let stamp = entry.stamp()?;
        if stamp.reliability != Reliability::Strong
            || stamp.delete_pending
            || stamp.attributes
                & (FILE_ATTRIBUTE_OFFLINE
                    | FILE_ATTRIBUTE_RECALL_ON_OPEN
                    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
                != 0
        {
            return Err(unsupported(
                "The selected link target has no stable local path",
            ));
        }
        Ok(LinkTarget {
            drive_path: entry.diagnostic_drive_path()?,
            directory: stamp.directory,
        })
    }

    /// Fall back only when the platform explicitly reports lack of privilege or support.
    /// `shortcut` carries the separately validated output name and the conventional,
    /// non-device local DOS target. No fallback is attempted on access denial or collision.
    pub fn create_link(
        &self,
        stage_name: &str,
        name: &OsStr,
        target: &LinkTarget,
        shortcut: Option<(&OsStr, &Path)>,
    ) -> io::Result<PublishedLink> {
        self.create_link_with(stage_name, name, target, shortcut, create_symbolic)
    }

    fn create_link_with(
        &self,
        stage_name: &str,
        name: &OsStr,
        target: &LinkTarget,
        shortcut: Option<(&OsStr, &Path)>,
        symbolic: impl FnOnce(&Path, &LinkTarget) -> io::Result<()>,
    ) -> io::Result<PublishedLink> {
        let rename = RenameRequest::new(self.0.0.as_raw_handle(), name)?;
        let shortcut = shortcut
            .map(|(name, path)| {
                if path != target.shortcut_candidate() {
                    return Err(invalid(
                        "Shortcut spelling differs from the checked target path",
                    ));
                }
                component_wide(name)?;
                Ok((name, path))
            })
            .transpose()?;
        self.publication_volume()?;
        let stage = self.create_stage(stage_name)?;
        let result = match self.try_symbolic(&stage, target, &rename, symbolic) {
            Ok(receipt) => Ok((LinkKind::Symbolic, receipt)),
            Err(SymbolicFailure::Unavailable) => match shortcut {
                Some((name, path)) => self
                    .stage_shortcut(&stage, name, path)
                    .map(|receipt| (LinkKind::Shortcut, receipt)),
                None => Err(unsupported(
                    "Symbolic links are unavailable and the Shell cannot safely name this target",
                )),
            },
            Err(SymbolicFailure::Other(error)) => Err(error),
        };
        let cleanup_error = stage
            .stamp()
            .and_then(|stamp| self.remove_empty_stage(stage_name, stamp))
            .err();
        let (kind, stamp) = result?;
        Ok(PublishedLink {
            kind,
            stamp,
            cleanup_error,
        })
    }

    fn try_symbolic(
        &self,
        stage: &Self,
        target: &LinkTarget,
        rename: &RenameRequest,
        create: impl FnOnce(&Path, &LinkTarget) -> io::Result<()>,
    ) -> Result<io::Result<Stamp>, SymbolicFailure> {
        // An owned, non-removable child prevents any ancestor (including the new stage)
        // from becoming an empty directory on which a reparse point could be installed.
        let marker = Marker::new(stage, OsStr::new(MARKER))?;
        let path = StableStagePath::open(stage)?;
        let item = path.path.join(ENTRY);
        match create(&item, target) {
            Err(error) if may_fallback(&error) => return Err(SymbolicFailure::Unavailable),
            Err(error) => return Err(error.into()),
            Ok(()) => (),
        }
        let link = MetadataHandle(stage.relative_open(
            component_wide(OsStr::new(ENTRY))?,
            RelativeOpen {
                access: ENTRY_ACCESS | DELETE,
                share: FILE_SHARE_READ,
                options: FILE_OPEN_NO_RECALL,
                disposition: FILE_OPEN,
                attributes: 0,
                object_attributes: 0,
                retry_locks: true,
            },
        )?);
        let stamp = link.stamp()?;
        if !stamp.is_reparse_point()
            || stamp.delete_pending
            || stamp.reliability != Reliability::Strong
            || stamp.directory != target.directory
            || link.reparse_tag()? != IO_REPARSE_TAG_SYMLINK
            || !same_target(&fs::read_link(&item)?, &target.drive_path)
        {
            return Err(io::Error::other(
                "The staged symbolic link did not match the requested target",
            )
            .into());
        }
        // The path is no longer needed, and its guards would refuse the new name: Windows opens this
        // folder for writing to rename into it. The rest goes through the link's own handle, which
        // nobody else can change or replace, and the marker still keeps the stage in place.
        drop(path);
        let outcome = match self.rename_checked_handle(&link, rename) {
            Ok(()) => Ok(link.stamp()),
            Err(error) => {
                let _ = transfer::unlink(&link);
                Err(SymbolicFailure::Other(error))
            }
        };
        drop(marker);
        outcome
    }

    fn stage_shortcut(
        &self,
        stage: &Self,
        name: &OsStr,
        target: &Path,
    ) -> io::Result<io::Result<Stamp>> {
        let bytes = crate::shortcut::encode(target)?;
        let entry = OsStr::new(ENTRY);
        let mut writer = stage.create_staged_file(entry)?;
        writer.write_all(&bytes)?;
        let finished = writer.finish()?;
        match self.publish_retaining(stage, entry, finished.stamp(), name, 0) {
            Ok(link) => Ok(link.stamp()),
            Err(error) => {
                let _ = stage.delete_confirmed(
                    entry,
                    finished.stamp(),
                    delete::ReadOnlyPolicy::Keep,
                    |_, _| Ok(()),
                );
                Err(error)
            }
        }
    }
}

enum SymbolicFailure {
    Unavailable,
    Other(io::Error),
}

impl From<io::Error> for SymbolicFailure {
    fn from(error: io::Error) -> Self {
        Self::Other(error)
    }
}

fn may_fallback(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(ERROR_PRIVILEGE_NOT_HELD | ERROR_NOT_SUPPORTED | ERROR_INVALID_FUNCTION)
    )
}

pub(super) fn wide_path(path: &Path) -> io::Result<Vec<u16>> {
    let mut name: Vec<_> = path.as_os_str().encode_wide().collect();
    if name.len() >= 32_767 || name.contains(&0) {
        return Err(invalid(
            "Windows symbolic link path is too long or contains NUL",
        ));
    }
    name.push(0);
    Ok(name)
}

fn create_symbolic(link: &Path, target: &LinkTarget) -> io::Result<()> {
    let link = wide_path(link)?;
    let path = wide_path(&target.drive_path)?;
    let flags = SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE
        | if target.directory {
            SYMBOLIC_LINK_FLAG_DIRECTORY
        } else {
            0
        };
    // SAFETY: both buffers are valid, NUL-terminated UTF-16 for the entire call.
    if unsafe { CreateSymbolicLinkW(link.as_ptr(), path.as_ptr(), flags) } {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn same_target(actual: &Path, expected: &Path) -> bool {
    const VERBATIM: &[u16] = &[92, 92, 63, 92];
    let actual: Vec<_> = actual.as_os_str().encode_wide().collect();
    let expected: Vec<_> = expected.as_os_str().encode_wide().collect();
    actual.strip_prefix(VERBATIM).unwrap_or(&actual)
        == expected.strip_prefix(VERBATIM).unwrap_or(&expected)
}

pub(super) struct Marker(MetadataHandle);

impl Marker {
    pub(super) fn new(folder: &Directory, name: &OsStr) -> io::Result<Self> {
        let file = folder.relative(
            name,
            ENTRY_ACCESS | DELETE,
            FILE_SHARE_READ,
            FILE_NON_DIRECTORY_FILE,
            FILE_CREATE,
            0,
        )?;
        Ok(Self(MetadataHandle(file)))
    }
}

impl Drop for Marker {
    fn drop(&mut self) {
        let _ = transfer::unlink(&self.0);
    }
}

pub(super) struct StableStagePath {
    pub(super) path: PathBuf,
    _guards: Vec<Directory>,
}

impl StableStagePath {
    pub(super) fn open(stage: &Directory) -> io::Result<Self> {
        let path = stage.volume_path()?;
        validate_volume_locator(&path)?;
        let mut components = path.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(invalid("Missing Windows volume for symbolic link staging"));
        };
        let mut root = prefix.as_os_str().to_os_string();
        root.push("\\");
        let root = OpenOptions::new()
            .access_mode(DIRECTORY_ACCESS)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(Path::new(&root))?;
        let mut guards = vec![Directory::from_file(root)?];
        for piece in components {
            match piece {
                Component::RootDir => (),
                Component::Normal(name) => {
                    let last = guards.last().expect("retained root");
                    guards.push(Directory::from_file(last.relative(
                        name,
                        DIRECTORY_ACCESS,
                        FILE_SHARE_READ,
                        FILE_DIRECTORY_FILE,
                        FILE_OPEN,
                        0,
                    )?)?);
                }
                _ => return Err(invalid("Invalid symbolic link staging path")),
            }
        }
        let pinned = guards.last().expect("retained final directory").stamp()?;
        let expected = stage.stamp()?;
        if pinned.reliability != Reliability::Strong
            || pinned.volume_guid != expected.volume_guid
            || pinned.file_id != expected.file_id
            || pinned.created != expected.created
            || pinned.delete_pending
        {
            return Err(io::Error::other(
                "The symbolic link stage moved before the path was guarded",
            ));
        }
        Ok(Self {
            path,
            _guards: guards,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_identity::validate_path;

    #[test]
    fn only_an_unavailable_native_symlink_falls_back() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let directory = fs::canonicalize(temp.path())?;
        validate_path(&directory)?;
        let root = Directory::open_verbatim(&directory)?;
        fs::write(temp.path().join("source"), b"original")?;
        let target = root.link_target(OsStr::new("source"))?;
        let path = target.shortcut_candidate();
        let shortcut = Some((OsStr::new("alias.lnk"), path.as_path()));
        let fail = root
            .create_link_with(
                ".xxpart-access",
                OsStr::new("alias"),
                &target,
                shortcut,
                |_, _| Err(io::Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32)),
            )
            .unwrap_err();
        assert_eq!(fail.raw_os_error(), Some(5));
        assert!(!temp.path().join("alias.lnk").exists());
        let fallback = root.create_link_with(
            ".xxpart-privilege",
            OsStr::new("alias"),
            &target,
            shortcut,
            |_, _| {
                Err(io::Error::from_raw_os_error(
                    ERROR_PRIVILEGE_NOT_HELD as i32,
                ))
            },
        )?;
        assert_eq!(fallback.kind, LinkKind::Shortcut);
        assert!(
            fallback.cleanup_error.is_none(),
            "{:?}",
            fallback.cleanup_error
        );
        assert!(fallback.stamp.is_ok());
        assert!(fs::read(temp.path().join("alias.lnk"))?.starts_with(&[76, 0, 0, 0]));
        assert_eq!(fs::read(temp.path().join("source"))?, b"original");
        Ok(())
    }
}
