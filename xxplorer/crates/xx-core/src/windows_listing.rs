//! Headless W1 seam for reading a local Windows folder.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::local_metadata;
use crate::windows_path::{folder_io_path, is_folder_path};

#[derive(Debug)]
pub struct Row {
    pub path: PathBuf,
    pub name: OsString,
    pub is_directory: bool,
    pub is_link_or_reparse_point: bool,
}

impl Row {
    /// A passive listing does not offer navigation into junctions or other reparse points.
    pub fn can_enter(&self) -> bool {
        self.is_directory && !self.is_link_or_reparse_point
    }
}

/// Start in the Windows user profile when available, otherwise use the current folder.
/// The profile is a starting location, not a navigation boundary.
pub fn start_folder() -> io::Result<PathBuf> {
    profile_or_current(crate::dirs::windows::profile().ok())
}

fn profile_or_current(profile: Option<PathBuf>) -> io::Result<PathBuf> {
    match profile.filter(|path| is_folder_path(path) && fs::read_dir(path).is_ok()) {
        Some(path) => Ok(path),
        None => std::env::current_dir(),
    }
}

/// Only offer parents that are absolute paths. A volume or share root has no parent.
pub fn parent_folder(path: &Path) -> Option<&Path> {
    if !is_folder_path(path) {
        return None;
    }
    path.parent().filter(|parent| is_folder_path(parent))
}

/// Read one directory without following any child links for classification.
/// The supplied folder itself is opened normally, so callers must decide whether to enter links.
pub fn read_folder(path: &Path) -> io::Result<Vec<Row>> {
    let path = folder_io_path(path)?;
    let mut rows = Vec::new();
    for item in fs::read_dir(&path)? {
        let Ok(item) = item else { continue };
        let path = item.path();
        let Ok(local) = local_metadata::read(&path) else {
            continue;
        };
        let is_link_or_reparse_point = local.is_symlink || local.is_reparse_point;
        rows.push(Row {
            path,
            name: item.file_name(),
            is_directory: local.metadata.is_dir() && !is_link_or_reparse_point,
            is_link_or_reparse_point,
        });
    }
    rows.sort_unstable_by(|a, b| {
        b.is_directory
            .cmp(&a.is_directory)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(rows)
}

/// Recheck the listed child's final component immediately before opening. This is a
/// read-only UI check, not a race-proof no-follow primitive for file operations.
pub fn enter_child(path: &Path) -> io::Result<Vec<Row>> {
    let path = folder_io_path(path)?;
    let local = local_metadata::read(&path)?;
    if local.is_symlink || local.is_reparse_point {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "opening links and junctions is not available in the Windows preview",
        ));
    }
    read_folder(&path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::ffi::OsStringExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn start_folder_is_browsable() -> io::Result<()> {
        let start = start_folder()?;
        assert!(start.is_absolute());
        fs::read_dir(start)?;
        assert_eq!(
            profile_or_current(Some(std::env::current_exe()?))?,
            std::env::current_dir()?
        );
        Ok(())
    }

    #[test]
    fn drive_and_share_roots_stop_parent_navigation() {
        for root in [r"C:\", r"\\host\share\", r"\\?\C:\", r"\\?\UNC\host\share\"] {
            let root = Path::new(root);
            let child = root.join("child");
            assert_eq!(parent_folder(&child), Some(root));
            assert_eq!(parent_folder(root), None);
        }
        assert_eq!(parent_folder(Path::new(r"C:relative")), None);
        assert_eq!(
            read_folder(Path::new(r"C:relative")).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn listing_keeps_raw_child_name_and_path() -> io::Result<()> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let folder = std::env::temp_dir().join(format!(
            "xxplorer-w1-listing-{}-{}",
            std::process::id(),
            nonce.as_nanos()
        ));
        fs::create_dir(&folder)?;
        let name = OsString::from_wide(&[b'x' as u16, 0xd800]);
        let path = folder.join(&name);
        let result = (|| {
            fs::create_dir(&path)?;
            let rows = read_folder(&folder);
            let children = enter_child(&path);
            fs::remove_dir(&path)?;
            assert!(children?.is_empty());
            assert_eq!(
                enter_child(&path).unwrap_err().kind(),
                io::ErrorKind::NotFound
            );
            rows
        })();
        fs::remove_dir(&folder)?;
        let rows = result?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, name);
        assert_eq!(rows[0].path, folder_io_path(&path)?.as_ref());
        assert!(rows[0].is_directory);
        assert!(!rows[0].is_link_or_reparse_point);
        assert!(rows[0].can_enter());
        assert_eq!(
            read_folder(&folder).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        Ok(())
    }
}
