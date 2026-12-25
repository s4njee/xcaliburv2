//! Shell-style source paths on the sending host, without running a shell.

use std::ffi::{CString, OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

/// Charge both pathname bytes and the per-path allocation while expanding server requests.
pub(super) const MATCH_BUDGET: usize = 32 << 20;

pub(super) fn has_pattern(path: &[u8]) -> bool {
    // A backslash only quotes in a pattern; alone it is part of a name.
    path.iter().any(|byte| matches!(byte, b'*' | b'?' | b'['))
}

pub(super) fn charge(path: &OsStr) -> usize {
    std::mem::size_of::<OsString>() + path.as_bytes().len()
}

/// Expand one pattern on the sender, preserving pathname bytes and a trailing slash.
/// Components use the platform's POSIX matching rules, including the leading-dot rule.
pub(super) fn expand(prefix: &[u8], pattern: &[u8], budget: usize) -> io::Result<Vec<OsString>> {
    let root = OsString::from_vec(prefix.to_vec());
    let mut bytes = within_budget(0, charge(&root), budget)?;
    let mut paths = vec![root];
    for part in pattern.split_inclusive(|&byte| byte == b'/') {
        let (component, suffix) = match part.strip_suffix(b"/") {
            Some(component) => {
                // An escaped slash still separates path components. Its escape does not
                // belong to the component sent to fnmatch.
                let escapes = component.iter().rev().take_while(|&&byte| byte == b'\\').count();
                (&component[..component.len() - escapes % 2], &b"/"[..])
            }
            None => (part, &b""[..]),
        };
        if !component.iter().any(|byte| matches!(byte, b'*' | b'?' | b'[')) {
            let Some(literal) = unescape(component) else { return Ok(Vec::new()) };
            bytes = within_budget(bytes, (literal.len() + suffix.len()) * paths.len(), budget)?;
            for path in &mut paths {
                path.push(OsStr::from_bytes(&literal));
                path.push(OsStr::from_bytes(suffix));
            }
            continue;
        }

        let component = CString::new(component)?;
        let mut next = Vec::new();
        bytes = 0;
        for prefix in paths {
            let directory = if prefix.is_empty() { Path::new(".") } else { Path::new(&prefix) };
            let entries = match fs::read_dir(directory) {
                Ok(entries) => entries,
                Err(error) if missing(&error) => continue,
                Err(error) => return Err(error),
            };
            for entry in entries {
                let name = entry?.file_name();
                let candidate = CString::new(name.as_bytes())?;
                // SAFETY: both arguments point to live, NUL-terminated strings.
                if unsafe { libc::fnmatch(component.as_ptr(), candidate.as_ptr(), libc::FNM_PERIOD) } == 0 {
                    bytes = within_budget(bytes, charge(&prefix) + name.as_bytes().len() + suffix.len(), budget)?;
                    let mut path = prefix.clone();
                    path.push(name);
                    path.push(OsStr::from_bytes(suffix));
                    next.push(path);
                }
            }
        }
        paths = next;
        if paths.is_empty() {
            break;
        }
    }

    let mut matches = Vec::new();
    for path in paths {
        // A literal suffix after a wildcard still needs to exist. A dangling final
        // symlink is a match, while a trailing slash requires a usable directory.
        match fs::symlink_metadata(&path) {
            Ok(_) => matches.push(path),
            Err(error) if missing(&error) => {}
            Err(error) => return Err(error),
        }
    }
    matches.sort_unstable();
    Ok(matches)
}

fn unescape(component: &[u8]) -> Option<Vec<u8>> {
    let mut unescaped = Vec::with_capacity(component.len());
    let mut bytes = component.iter().copied();
    while let Some(byte) = bytes.next() {
        unescaped.push(if byte == b'\\' { bytes.next()? } else { byte });
    }
    Some(unescaped)
}

fn missing(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory)
}

fn within_budget(bytes: usize, additional: usize, limit: usize) -> io::Result<usize> {
    let total = bytes.saturating_add(additional);
    if total > limit {
        return Err(io::Error::other("remote source expansion exceeds its pathname memory limit"));
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_on_the_sender_and_preserves_literal_names_and_trailing_slashes() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("[literal home]");
        fs::create_dir(&home).unwrap();
        fs::create_dir(home.join("source")).unwrap();
        for name in ["doc.txt", ".hidden.txt", "file[1].txt"] {
            fs::write(home.join(name), b"").unwrap();
        }
        let prefix = home.as_os_str().as_bytes();
        assert_eq!(
            expand(prefix, b"/*.txt", MATCH_BUDGET).unwrap(),
            [home.join("doc.txt").into_os_string(), home.join("file[1].txt").into_os_string()],
        );
        assert_eq!(expand(prefix, b"/file\\[1\\].txt", MATCH_BUDGET).unwrap(), [home.join("file[1].txt").into_os_string()]);
        assert_eq!(expand(prefix, b"/s*/", MATCH_BUDGET).unwrap(), [home.join("source/").into_os_string()]);
        assert!(expand(prefix, b"/absent/*", MATCH_BUDGET).unwrap().is_empty());
        assert!(expand(prefix, b"/*.txt", charge(home.as_os_str()) + 1).is_err());
    }
}
