//! Folders Disk Usage won't move to the Trash or delete on a Mac (MAC-D8): the system and the
//! folders macOS is built around. The sealed system volume and SIP refuse most of them anyway;
//! here they are refused before anything starts, with the reason.

use std::path::{Component, Path, PathBuf};

/// macOS's `SF_RESTRICTED` (System Integrity Protection), `SF_NOUNLINK` and `SF_FIRMLINK`.
const SIP_FLAGS: u32 = 0x0008_0000 | 0x0010_0000 | 0x0080_0000;

/// Why `path` mustn't be cleaned, or `None`. `home` is the user's home folder; `bsd_flags` its
/// `st_flags` (0 where there are none).
pub fn protected(path: &Path, home: Option<&Path>, bsd_flags: u32) -> Option<&'static str> {
    if bsd_flags & SIP_FLAGS != 0 {
        return Some("macOS protects it (System Integrity Protection)");
    }
    // The data volume's own path for a folder is the same folder as at `/`.
    let shown: PathBuf = match path.strip_prefix("/System/Volumes/Data") {
        Ok(rest) => Path::new("/").join(rest),
        Err(_) => path.to_path_buf(),
    };
    let names: Vec<&std::ffi::OsStr> = shown
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n),
            _ => None,
        })
        .collect();
    let is = |p: &[&str]| names.len() >= p.len() && names.iter().zip(p).all(|(n, p)| *n == *p);
    if names.is_empty() {
        return Some("it is the whole disk");
    }
    if is(&["System"]) || is(&["bin"]) || is(&["sbin"]) || is(&["private", "var", "db"]) {
        return Some("it is part of macOS");
    }
    if is(&["usr"]) && !is(&["usr", "local"]) {
        return Some("it is part of macOS");
    }
    if is(&["Library", "Apple"])
        || is(&["private", "var", "vm"])
        || is(&["private", "var", "folders"])
    {
        return Some("macOS uses it while running");
    }
    // The folders everything else lives in.
    let top = [
        "Applications",
        "Library",
        "Users",
        "Volumes",
        "private",
        "cores",
        "opt",
        "etc",
        "var",
        "tmp",
        "dev",
    ];
    if names.len() == 1 && top.iter().any(|t| names[0] == *t) {
        return Some("macOS needs this folder");
    }
    if let Some(home) = home {
        if shown == home {
            return Some("it is your home folder");
        }
        let library = home.join("Library");
        if shown == library
            || [
                "Application Support",
                "Preferences",
                "Containers",
                "Group Containers",
                "Keychains",
                "Mobile Documents",
                "Mail",
                "Messages",
                "Photos",
            ]
            .iter()
            .any(|f| shown == library.join(f))
        {
            return Some("apps keep their data and settings in it");
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_macs_own_folders_are_refused() {
        let home = Path::new("/Users/me");
        let p = |s: &str| protected(Path::new(s), Some(home), 0);
        for refused in [
            "/",
            "/System/Library/Fonts",
            "/System/Volumes/Data",
            "/usr/lib",
            "/private/var/db/uuidtext",
            "/private/var/vm/sleepimage",
            "/Library",
            "/Applications",
            "/Users",
            "/System/Volumes/Data/Users",
            "/Users/me",
            "/Users/me/Library",
            "/Users/me/Library/Containers",
            "/System/Volumes/Data/Users/me/Library/Mail",
        ] {
            assert!(p(refused).is_some(), "{refused}");
        }
        for allowed in [
            "/usr/local/Cellar/old",
            "/Applications/Old.app",
            "/Library/Caches/x",
            "/Users/me/Downloads/a.dmg",
            "/Users/me/Library/Caches",
            "/Users/me/Library/Developer/Xcode/DerivedData",
            "/System/Volumes/Data/Users/me/Movies/x.mov",
            "/Volumes/Stick/x",
        ] {
            assert_eq!(p(allowed), None, "{allowed}");
        }
        // Safari is in /Applications but SIP-protected.
        assert!(
            protected(
                Path::new("/Applications/Safari.app"),
                Some(home),
                0x0008_0000
            )
            .is_some()
        );
    }
}
