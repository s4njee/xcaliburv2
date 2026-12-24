//! Read-only identity of a resolved Windows directory entry (WIN-P03).

use std::{io, path::Path};

pub use xx_winapi::file_identity::{
    FileId, MetadataHandle, RecheckError, Reliability, Stamp, VolumeGuid, WeakIdentity,
};

/// Open a drive or UNC entry for metadata, without following its final reparse point.
/// Callers must not use this in place of handle-relative traversal for mutations.
pub fn open_entry(path: &Path) -> io::Result<MetadataHandle> {
    MetadataHandle::open(&crate::windows_path::folder_io_path(path)?)
}

/// Return the live handle that passed the check. This checks absolute names and does not
/// authorize a later path-based operation. GUID aliases from a handle can be reopened directly
/// through `MetadataHandle::reopen_unchanged` without resolving a drive letter.
pub fn reopen_entry(path: &Path, expected: Stamp) -> Result<MetadataHandle, RecheckError> {
    MetadataHandle::reopen_unchanged(&crate::windows_path::folder_io_path(path)?, expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_a_drive_path_without_using_display_text_for_reopen() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("entry");
        std::fs::write(&path, b"disposable fixture")?;
        let stamp = open_entry(&path)?.stamp()?;
        assert!(reopen_entry(&path, stamp).is_ok());
        assert!(open_entry(Path::new("C:relative")).is_err());
        Ok(())
    }
}
