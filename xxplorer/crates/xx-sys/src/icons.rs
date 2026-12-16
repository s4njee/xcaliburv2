//! The icons macOS draws for files, folders, apps and drives (MAC-A10).

use std::path::Path;

/// The icon Finder shows for `path`, as a PNG `size` pixels square. Downloads nothing.
#[cfg(target_os = "macos")]
pub fn draw(path: &Path, size: u32) -> Option<Vec<u8>> {
    let _local = xx_core::cloud::no_downloads();
    crate::cloud::provider_icon(path, size)
}

#[cfg(not(target_os = "macos"))]
pub fn draw(_: &Path, _: u32) -> Option<Vec<u8>> {
    None
}

/// Whether the folder at `path` has an icon apart from the usual one: an app or another bundle,
/// a drive, or a folder someone gave one.
pub fn has_own(path: &Path) -> bool {
    let bundle = path.extension().is_some_and(|extension| {
        [
            "app",
            "photoslibrary",
            "prefpane",
            "bundle",
            "plugin",
            "appex",
        ]
        .iter()
        .any(|known| extension.eq_ignore_ascii_case(known))
    });
    bundle || path.parent() == Some(Path::new("/Volumes")) || custom(path)
}

/// Finder's mark for a pasted icon, in the folder's own information.
#[cfg(target_os = "macos")]
fn custom(path: &Path) -> bool {
    const CUSTOM_ICON: u8 = 0x04;
    // Two 16-byte halves; the flags are big-endian at 8.
    (xx_core::alias::finder_info(path)).is_some_and(|info| info[8] & CUSTOM_ICON != 0)
}

#[cfg(not(target_os = "macos"))]
fn custom(_: &Path) -> bool {
    false
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn apps_and_marked_folders_have_icons_of_their_own() {
        assert!(has_own(Path::new("/System/Applications/Calculator.app")));
        let folder = tempfile::tempdir().unwrap();
        assert!(!has_own(folder.path()));
        let mut info = [0u8; 32];
        info[8] = 0x04;
        let path = std::ffi::CString::new(folder.path().to_str().unwrap()).unwrap();
        // SAFETY: both strings end in a NUL, and the length is the buffer's.
        let set = unsafe {
            libc::setxattr(
                path.as_ptr(),
                c"com.apple.FinderInfo".as_ptr(),
                info.as_ptr().cast(),
                info.len(),
                0,
                0,
            )
        };
        assert_eq!(set, 0);
        assert!(has_own(folder.path()));
    }

    #[test]
    fn an_app_is_drawn_as_itself() {
        let app = draw(Path::new("/System/Applications/Calculator.app"), 64).unwrap();
        assert_eq!(&app[1..4], b"PNG");
        let folder = draw(Path::new("/System/Applications"), 64).unwrap();
        assert_ne!(app, folder);
    }
}
