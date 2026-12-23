//! The folders last picked in the item menu's Copy to ▸ and Move to ▸ (V2), in
//! `~/.local/state/xxplorer/destinations`: one path a line, the last first. A name with a line
//! break in it is not kept.

use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// How many are kept.
pub const KEPT: usize = 5;

/// The folders in `file`. A missing file is an empty list.
pub fn load(file: &Path) -> Vec<PathBuf> {
    let text = std::fs::read(file).unwrap_or_default();
    let mut out: Vec<PathBuf> = Vec::new();
    for line in text.split(|byte| *byte == b'\n') {
        let path = Path::new(OsStr::from_bytes(line));
        if path.is_absolute() && !out.iter().any(|kept| kept == path) {
            out.push(path.to_owned());
        }
    }
    out.truncate(KEPT);
    out
}

/// Put `folder` first.
pub fn remember(file: &Path, folder: &Path) -> io::Result<()> {
    if folder.as_os_str().as_bytes().contains(&b'\n') {
        return Ok(());
    }
    let mut list = load(file);
    list.retain(|kept| kept != folder);
    list.insert(0, folder.to_owned());
    list.truncate(KEPT);
    save(file, &list)
}

/// Take `folder` out, as when it is gone.
pub fn forget(file: &Path, folder: &Path) -> io::Result<()> {
    let mut list = load(file);
    let before = list.len();
    list.retain(|kept| kept != folder);
    if list.len() == before {
        return Ok(());
    }
    save(file, &list)
}

fn save(file: &Path, list: &[PathBuf]) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut text = Vec::new();
    for path in list {
        text.extend_from_slice(path.as_os_str().as_bytes());
        text.push(b'\n');
    }
    std::fs::write(file, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_five_are_kept_the_last_first() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state/destinations");
        assert!(load(&file).is_empty());
        for name in ["/a", "/b", "/c", "/d", "/e", "/f", "/c"] {
            remember(&file, Path::new(name)).unwrap();
        }
        let paths = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(load(&file), paths(&["/c", "/f", "/e", "/d", "/b"]));
        // Two lines would be two folders.
        remember(&file, Path::new("/x\n/y")).unwrap();
        assert_eq!(load(&file).len(), KEPT);
        assert_eq!(load(&file)[0], Path::new("/c"));
        forget(&file, Path::new("/f")).unwrap();
        assert_eq!(load(&file), paths(&["/c", "/e", "/d", "/b"]));
        // Names that aren't UTF-8 come back as they were.
        let odd = Path::new(OsStr::from_bytes(b"/od\xffd"));
        remember(&file, odd).unwrap();
        assert_eq!(load(&file)[0], odd);
    }
}
