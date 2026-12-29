//! Finder aliases (MAC-F10): small files that find their original by its identity, so they still
//! work after it is moved or renamed. Windows' shortcuts take their place there. Linux has none.

use std::fs::Metadata;
use std::io;
use std::path::{Path, PathBuf};

/// Finder keeps its flags for an item in this attribute.
#[cfg(target_os = "macos")]
const FINDER_INFO: &std::ffi::CStr = c"com.apple.FinderInfo";
/// `kIsAlias`, in the flags at bytes 8 and 9.
#[cfg(target_os = "macos")]
const IS_ALIAS: u8 = 0x80;
/// Aliases take a few kilobytes, or hundreds when they carry an icon. Larger files aren't asked
/// about.
#[cfg(target_os = "macos")]
const LARGEST: u64 = 8 << 20;

/// `path`, described by `meta` (not followed), is an alias. One system call at most.
#[cfg(target_os = "macos")]
pub fn is_alias(path: &Path, meta: &Metadata) -> bool {
    meta.is_file()
        && meta.len() <= LARGEST
        && finder_info(path).is_some_and(|info| info[8] & IS_ALIAS != 0)
}

/// What Finder keeps about `path` itself, not what it links to: `None` if nothing.
#[cfg(target_os = "macos")]
pub fn finder_info(path: &Path) -> Option<[u8; 32]> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut info = [0_u8; 32];
    // SAFETY: both strings are terminated, and the buffer is as long as it says.
    let read = unsafe {
        libc::getxattr(
            path.as_ptr(),
            FINDER_INFO.as_ptr(),
            info.as_mut_ptr().cast(),
            info.len(),
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    (read == info.len() as isize).then_some(info)
}

#[cfg(target_os = "linux")]
pub fn is_alias(_: &Path, _: &Metadata) -> bool {
    false
}

/// Only its name says so. Looking into every shortcut of a folder would take too long.
#[cfg(windows)]
pub fn is_alias(path: &Path, meta: &Metadata) -> bool {
    meta.is_file() && is_shortcut(path)
}

/// Whether `path` is called as a shortcut is.
#[cfg(windows)]
pub fn is_shortcut(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
}

/// Where the original is now. `mount` may connect to the disk or server it is on; nothing asks
/// the user anything. This can take a while.
#[cfg(target_os = "macos")]
pub fn resolve(alias: &Path, mount: bool) -> io::Result<PathBuf> {
    use objc2::rc::autoreleasepool;
    use objc2_foundation::{NSURL, NSURLBookmarkResolutionOptions as Options};
    autoreleasepool(|_| {
        let missing = || io::Error::new(io::ErrorKind::NotFound, "The original can't be found");
        let url = NSURL::from_file_path(alias).ok_or(io::ErrorKind::InvalidInput)?;
        let mut options = Options::WithoutUI;
        if !mount {
            options |= Options::WithoutMounting;
        }
        let original = NSURL::URLByResolvingAliasFileAtURL_options_error(&url, options)
            .map_err(|_| missing())?;
        let original = original.to_file_path().ok_or_else(missing)?;
        // What isn't an alias resolves to itself.
        if original == alias || std::fs::symlink_metadata(&original).is_err() {
            return Err(missing());
        }
        Ok(original)
    })
}

#[cfg(target_os = "linux")]
pub fn resolve(_: &Path, _: bool) -> io::Result<PathBuf> {
    Err(io::ErrorKind::Unsupported.into())
}

/// Where a shortcut says it leads. Only with `mount` is that looked at: it may be on a server.
/// Shortcuts to things without a path, such as an app from the Store, lead nowhere here.
#[cfg(windows)]
pub fn resolve(alias: &Path, mount: bool) -> io::Result<PathBuf> {
    let target = xx_winapi::shortcut::targets(&[alias.to_owned()])?
        .pop()
        .flatten()
        .ok_or(io::ErrorKind::NotFound)?;
    if mount {
        std::fs::symlink_metadata(&target.path)?;
    }
    Ok(target.path)
}

/// What an alias to `original` contains, and its Finder information. The system writes one to
/// `scratch`, a name that nothing has yet, because only it knows the format of the file.
#[cfg(target_os = "macos")]
pub fn contents(original: &Path, scratch: &Path) -> io::Result<(Vec<u8>, [u8; 32])> {
    use objc2::rc::autoreleasepool;
    use objc2_foundation::{NSError, NSURL, NSURLBookmarkCreationOptions};
    let folder = std::fs::symlink_metadata(original)?.is_dir();
    autoreleasepool(|_| {
        let said = |error: objc2::rc::Retained<NSError>| {
            io::Error::other(error.localizedDescription().to_string())
        };
        let to = NSURL::from_file_path(scratch).ok_or(io::ErrorKind::InvalidInput)?;
        let url = NSURL::from_file_path(original).ok_or(io::ErrorKind::InvalidInput)?;
        let bookmark = url
            .bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
                NSURLBookmarkCreationOptions::SuitableForBookmarkFile,
                None,
                None,
            )
            .map_err(said)?;
        NSURL::writeBookmarkData_toURL_options_error(&bookmark, &to, 0).map_err(said)
    })?;
    let mut info = [0; 32];
    info[..8].copy_from_slice(if folder { b"fdrpMACS" } else { b"alisMACS" });
    info[8] = IS_ALIAS;
    Ok((std::fs::read(scratch)?, info))
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn a_shortcut_says_where_it_leads() {
        let dir = tempfile::tempdir().unwrap();
        let root = crate::paths::canonicalize(dir.path()).unwrap();
        let (file, link) = (root.join("file.txt"), root.join("file.LNK"));
        std::fs::write(&file, b"x").unwrap();
        std::fs::write(&link, xx_winapi::shortcut::encode(&file).unwrap()).unwrap();
        assert!(crate::fs::stat_entry(&link).unwrap().is_alias);
        assert!(!crate::fs::stat_entry(&file).unwrap().is_alias);
        assert_eq!(resolve(&link, true).unwrap(), file);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(resolve(&link, false).unwrap(), file);
        assert!(resolve(&link, true).is_err());
        std::fs::create_dir(root.join("folder.lnk")).unwrap();
        assert!(
            !crate::fs::stat_entry(&root.join("folder.lnk"))
                .unwrap()
                .is_alias
        );
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn aliases_are_recognised_and_follow_what_they_point_at() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let at = |name: &str| root.join(name);
        fs::write(at("file.png"), b"x").unwrap();
        fs::create_dir(at("folder")).unwrap();
        contents(&at("file.png"), &at("file alias")).unwrap();
        contents(&at("folder"), &at("folder alias")).unwrap();
        std::os::unix::fs::symlink("file.png", at("link")).unwrap();

        let entry = |name: &str| crate::fs::stat_entry(&at(name)).unwrap();
        for name in ["file.png", "folder", "link"] {
            assert!(!entry(name).is_alias, "{name}");
        }
        let (file, folder) = (entry("file alias"), entry("folder alias"));
        assert!(file.is_alias && folder.is_alias);
        assert!(!folder.is_dir, "file operations act on the alias itself");
        assert_eq!(file.kind, entry("file.png").kind);
        assert_eq!(folder.kind, crate::EntryKind::Folder);

        let follow = |name: &str| resolve(&at(name), false).unwrap().canonicalize().unwrap();
        assert_eq!(follow("folder alias"), at("folder"));
        fs::rename(at("file.png"), at("folder/new name.png")).unwrap();
        fs::rename(at("file alias"), at("folder/moved alias")).unwrap();
        assert_eq!(follow("folder/moved alias"), at("folder/new name.png"));
        fs::remove_file(at("folder/new name.png")).unwrap();
        let gone = resolve(&at("folder/moved alias"), false).unwrap_err();
        assert_eq!(gone.kind(), io::ErrorKind::NotFound);
    }
}
