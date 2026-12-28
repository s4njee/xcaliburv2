//! The icons macOS draws for files, folders, apps and drives (MAC-A10), and Windows (WIN-S05).

use std::path::Path;

/// The icon Finder shows for `path`, as a PNG `size` pixels square. Downloads nothing.
#[cfg(target_os = "macos")]
pub fn draw(path: &Path, size: u32) -> Option<Vec<u8>> {
    let _local = xx_core::cloud::no_downloads();
    crate::cloud::provider_icon(path, size)
}

/// The icon Windows shows for the item at `path`, as a PNG at most `size` pixels square.
#[cfg(windows)]
pub fn draw(path: &Path, size: u32) -> Option<Vec<u8>> {
    crate::openers::png(xx_winapi::shell_icons::of_item(path, size).ok()?)
}

/// The icon Windows shows for files with `extension`. No file is read.
#[cfg(windows)]
pub fn draw_type(extension: Option<&std::ffi::OsStr>, size: u32) -> Option<Vec<u8>> {
    crate::openers::png(xx_winapi::shell_icons::of_type(extension, size).ok()?)
}

#[cfg(target_os = "linux")]
pub fn draw(_: &Path, _: u32) -> Option<Vec<u8>> {
    None
}

/// Give the item at `path` the picture `icon` (a PNG or anything else macOS opens) as Finder's
/// Get Info does, or take it back. Blocking.
#[cfg(target_os = "macos")]
pub fn set(path: &Path, icon: Option<&[u8]>) -> std::io::Result<()> {
    use objc2::AnyThread;
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::{NSImage, NSWorkspace, NSWorkspaceIconCreationOptions};
    use objc2_foundation::{NSData, NSString};
    let name = (path.to_str())
        .ok_or_else(|| std::io::Error::other("its name has characters macOS can't use"))?;
    autoreleasepool(|_| {
        let image = match icon {
            Some(bytes) => Some(
                NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(bytes))
                    .ok_or_else(|| std::io::Error::other("macOS can't open the picture"))?,
            ),
            None => None,
        };
        let set = NSWorkspace::sharedWorkspace().setIcon_forFile_options(
            image.as_deref(),
            &NSString::from_str(name),
            NSWorkspaceIconCreationOptions(0),
        );
        if set {
            Ok(())
        } else {
            Err(std::io::Error::other("macOS refused it"))
        }
    })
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
    fn a_folder_is_given_an_icon_and_loses_it() {
        let folder = tempfile::tempdir().unwrap();
        let plain = draw(folder.path(), 64).unwrap();
        let icon = draw(Path::new("/System/Applications/Calculator.app"), 256).unwrap();
        set(folder.path(), Some(&icon)).unwrap();
        assert!(has_own(folder.path()));
        assert_ne!(draw(folder.path(), 64).unwrap(), plain);
        assert!(set(folder.path(), Some(b"not a picture")).is_err());
        assert!(has_own(folder.path()), "it keeps the one it had");
        set(folder.path(), None).unwrap();
        assert!(!has_own(folder.path()));
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
    }

    #[test]
    fn an_app_is_drawn_as_itself() {
        let app = draw(Path::new("/System/Applications/Calculator.app"), 64).unwrap();
        assert_eq!(&app[1..4], b"PNG");
        let folder = draw(Path::new("/System/Applications"), 64).unwrap();
        assert_ne!(app, folder);
    }
}
