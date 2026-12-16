//! Compiled terminal descriptions, so that programs on the far side know an unusual terminal.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const LIMIT: u64 = 32 << 10;

fn valid(term: &str) -> bool {
    (1..=64).contains(&term.len())
        && term.as_bytes()[0].is_ascii_alphanumeric()
        && term
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-._".contains(&b))
}

/// Both layouts of the database: by first letter, and by its hexadecimal code as on macOS.
fn entries(directory: &Path, term: &str) -> [PathBuf; 2] {
    let first = term.as_bytes()[0];
    [char::from(first).to_string(), format!("{first:02x}")]
        .map(|folder| directory.join(folder).join(term))
}

fn directories(home: Option<&Path>) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::env::var_os("TERMINFO")
        .map(PathBuf::from)
        .into_iter()
        .chain(home.map(|home| home.join(".terminfo")))
        .collect();
    if let Some(list) = std::env::var_os("TERMINFO_DIRS") {
        found.extend(std::env::split_paths(&list).filter(|path| path.is_absolute()));
    }
    found.extend(
        [
            "/etc/terminfo",
            "/lib/terminfo",
            "/usr/share/terminfo",
            "/usr/share/misc/terminfo",
        ]
        .map(PathBuf::from),
    );
    found
}

fn find(home: Option<&Path>, term: &str) -> Option<PathBuf> {
    directories(home)
        .iter()
        .flat_map(|directory| entries(directory, term))
        .find(|path| path.is_file())
}

pub(crate) fn local(term: &str) -> Vec<u8> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    valid(term)
        .then(|| find(home.as_deref(), term))
        .flatten()
        .filter(|path| fs::metadata(path).is_ok_and(|metadata| metadata.len() <= LIMIT))
        .and_then(|path| fs::read(path).ok())
        .unwrap_or_default()
}

/// The `TERM` to use here: the client's, with its description installed if it was missing.
pub(crate) fn install(home: &Path, term: &str, entry: &[u8]) -> String {
    const FALLBACK: &str = "xterm-256color";
    if !valid(term) {
        return FALLBACK.into();
    }
    if find(Some(home), term).is_some() {
        return term.into();
    }
    // The magic numbers of ncurses's two compiled formats.
    let compiled =
        matches!(entry, [0x1a, 0x01, ..] | [0x1e, 0x02, ..]) && entry.len() as u64 <= LIMIT;
    let write = || -> std::io::Result<()> {
        let [path, _] = entries(&home.join(".terminfo"), term);
        let folder = path.parent().expect("an entry is in a folder");
        fs::create_dir_all(folder)?;
        let mut staged = tempfile::NamedTempFile::new_in(folder)?;
        staged.write_all(entry)?;
        staged
            .as_file()
            .set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
        staged.persist(path)?;
        Ok(())
    };
    if compiled && write().is_ok() {
        term.into()
    } else {
        FALLBACK.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_description_is_installed_once() {
        let home = tempfile::tempdir().unwrap();
        let entry = [0x1a, 0x01, 1, 2, 3];
        let term = "xsh-test-terminal";
        assert_eq!(install(home.path(), term, b"text"), "xterm-256color");
        assert_eq!(install(home.path(), term, &entry), term);
        let path = home.path().join(".terminfo/x").join(term);
        assert_eq!(fs::read(&path).unwrap(), entry);
        assert_eq!(install(home.path(), term, &[0x1a, 0x01, 9]), term);
        assert_eq!(fs::read(&path).unwrap(), entry);
        for bad in ["", "../x", "/etc", ".x", "a b"] {
            assert_eq!(install(home.path(), bad, &entry), "xterm-256color");
        }
    }
}
