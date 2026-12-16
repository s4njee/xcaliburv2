//! Turning pictures and making PDFs of them (MAC-S11). macOS only.

use std::ffi::c_void;
use std::io;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{AnyThread, class, msg_send};
use objc2_app_kit::NSImage;
use objc2_core_foundation::{CFDictionary, CFError, CFNumber, CFRetained, CFString, CFType, CFURL};
use objc2_foundation::{NSFileManager, NSFileManagerItemReplacementOptions, NSURL};

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C-unwind" {
    static kCGImagePropertyOrientation: &'static CFString;
    static kCGImageDestinationOrientation: &'static CFString;
    fn CGImageSourceCreateWithURL(url: &CFURL, options: *const c_void) -> Option<NonNull<CFType>>;
    fn CGImageSourceGetType(source: &CFType) -> Option<&CFString>;
    fn CGImageSourceGetCount(source: &CFType) -> usize;
    fn CGImageSourceCopyPropertiesAtIndex(
        source: &CFType,
        index: usize,
        options: *const c_void,
    ) -> Option<NonNull<CFDictionary>>;
    fn CGImageDestinationCreateWithURL(
        url: &CFURL,
        kind: &CFString,
        count: usize,
        options: *const c_void,
    ) -> Option<NonNull<CFType>>;
    fn CGImageDestinationCopyImageSource(
        destination: &CFType,
        source: &CFType,
        options: &CFDictionary,
        error: *mut *mut CFError,
    ) -> bool;
}

#[link(name = "PDFKit", kind = "framework")]
unsafe extern "C" {}

/// What EXIF calls the picture after a quarter turn. The other half of the numbers are the
/// mirrored ones.
fn turned(orientation: i32, right: bool) -> i32 {
    for circle in [[1, 6, 3, 8], [2, 7, 4, 5]] {
        if let Some(at) = circle.iter().position(|o| *o == orientation) {
            return circle[(at + if right { 1 } else { 3 }) % 4];
        }
    }
    if right { 6 } else { 8 }
}

/// Turn the picture a quarter. Only the mark that says which way is up changes: the picture
/// itself is copied as it is, so a JPEG loses nothing however often it is turned.
pub fn rotate(file: &Path, right: bool) -> io::Result<()> {
    let refused = || io::Error::other("this kind of picture can't be turned");
    xx_core::shares::refuse_writes(file)?;
    let parent = file.parent().ok_or_else(refused)?;
    let temporary = tempfile::Builder::new()
        .prefix(".xxplorer-turn-")
        .tempfile_in(parent)?;
    let url = |path: &Path| CFURL::from_file_path(path).ok_or_else(refused);
    // SAFETY: the functions and constants are as ImageIO declares them; what they create or
    // copy is ours to release.
    unsafe {
        let source = CGImageSourceCreateWithURL(&*url(file)?, std::ptr::null())
            .map(|source| CFRetained::from_raw(source))
            .ok_or_else(refused)?;
        let kind = CGImageSourceGetType(&source).ok_or_else(refused)?;
        let count = CGImageSourceGetCount(&source);
        let now = CGImageSourceCopyPropertiesAtIndex(&source, 0, std::ptr::null())
            .map(|properties| CFRetained::from_raw(properties))
            .and_then(|properties| {
                let properties = properties.cast_unchecked::<CFString, CFType>();
                let value = properties.get(kCGImagePropertyOrientation)?;
                value.downcast_ref::<CFNumber>()?.as_i32()
            })
            .unwrap_or(1);
        let target = CGImageDestinationCreateWithURL(
            &*url(temporary.path())?,
            kind,
            count,
            std::ptr::null(),
        )
        .map(|target| CFRetained::from_raw(target))
        .ok_or_else(refused)?;
        let options = CFDictionary::from_slices(
            &[kCGImageDestinationOrientation],
            &[&*CFNumber::new_i32(turned(now, right))],
        );
        let mut error = std::ptr::null_mut();
        let copied =
            CGImageDestinationCopyImageSource(&target, &source, options.as_opaque(), &mut error);
        let error = NonNull::new(error).map(|error| CFRetained::from_raw(error));
        if !copied {
            tracing::debug!("turning a picture: {error:?}");
            return Err(refused());
        }
    }
    temporary.as_file().sync_all()?;
    // The new one takes over the tags, dates and permissions, and the swap is one step.
    let (old, new) = (
        NSURL::from_file_path(file),
        NSURL::from_file_path(temporary.path()),
    );
    let (Some(old), Some(new)) = (old, new) else {
        return Err(refused());
    };
    let swapped = NSFileManager::defaultManager()
        .replaceItemAtURL_withItemAtURL_backupItemName_options_resultingItemURL_error(
            &old,
            &new,
            None,
            NSFileManagerItemReplacementOptions::empty(),
            None,
        );
    swapped.map_err(|error| io::Error::other(error.localizedDescription().to_string()))
}

/// Whether [`create_pdf`] can use a file of this name.
pub fn fits_pdf(file: &Path) -> bool {
    let extension = file.extension().unwrap_or_default().to_ascii_lowercase();
    [
        "jpg", "jpeg", "png", "heic", "heif", "tif", "tiff", "gif", "bmp", "webp", "pdf",
    ]
    .iter()
    .any(|known| extension == *known)
}

/// Whether [`rotate`] can turn a file of this name.
pub fn turns(file: &Path) -> bool {
    let extension = file.extension().unwrap_or_default().to_ascii_lowercase();
    ["jpg", "jpeg", "png", "heic", "tif", "tiff"]
        .iter()
        .any(|known| extension == *known)
}

/// Write a PDF at `output` with a page for each picture, in this order; pages of PDFs among
/// them go in whole.
pub fn create_pdf(files: &[PathBuf], output: &Path) -> io::Result<()> {
    autoreleasepool(|_| {
        // SAFETY: the messages are PDFKit's own, with the types it declares.
        unsafe {
            let document: Allocated<AnyObject> = msg_send![class!(PDFDocument), alloc];
            let document: Retained<AnyObject> = msg_send![document, init];
            let mut pages = 0_usize;
            for file in files {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                let unreadable = || io::Error::other(format!("“{name}” can't be read"));
                let url = NSURL::from_file_path(file).ok_or_else(unreadable)?;
                let is_pdf = (file.extension()).is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"));
                if is_pdf {
                    let other: Allocated<AnyObject> = msg_send![class!(PDFDocument), alloc];
                    let other: Option<Retained<AnyObject>> = msg_send![other, initWithURL: &*url];
                    let other = other.ok_or_else(unreadable)?;
                    let locked: bool = msg_send![&*other, isLocked];
                    if locked {
                        return Err(io::Error::other(format!("“{name}” has a password")));
                    }
                    let count: usize = msg_send![&*other, pageCount];
                    for index in 0..count {
                        let page: Option<Retained<AnyObject>> =
                            msg_send![&*other, pageAtIndex: index];
                        let page = page.ok_or_else(unreadable)?;
                        let page: Retained<AnyObject> = msg_send![&*page, copy];
                        let () = msg_send![&*document, insertPage: &*page, atIndex: pages];
                        pages += 1;
                    }
                    continue;
                }
                let image = NSImage::initWithContentsOfURL(NSImage::alloc(), &url)
                    .ok_or_else(unreadable)?;
                let page: Allocated<AnyObject> = msg_send![class!(PDFPage), alloc];
                let page: Option<Retained<AnyObject>> = msg_send![page, initWithImage: &*image];
                let page = page.ok_or_else(unreadable)?;
                let () = msg_send![&*document, insertPage: &*page, atIndex: pages];
                pages += 1;
            }
            let url = NSURL::from_file_path(output)
                .ok_or_else(|| io::Error::other("the PDF has nowhere to go"))?;
            let written: bool = msg_send![&*document, writeToURL: &*url];
            match written && pages > 0 {
                true => Ok(()),
                false => Err(io::Error::other("the PDF couldn't be written")),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn four_turns_are_none_and_left_undoes_right() {
        for orientation in 1..=8 {
            let right = turned(orientation, true);
            assert_ne!(right, orientation);
            assert_eq!(turned(right, false), orientation);
            let all = (0..4).fold(orientation, |o, _| turned(o, true));
            assert_eq!(all, orientation);
        }
    }

    fn sips(args: &[&str], file: &Path) -> String {
        let out = Command::new("sips").args(args).arg(file).output().unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// The compressed picture, which starts after the headers.
    fn scan(file: &Path) -> Vec<u8> {
        let bytes = std::fs::read(file).unwrap();
        let at = (bytes.windows(2).rposition(|b| b == [0xff, 0xda])).unwrap();
        bytes[at..].to_vec()
    }

    #[test]
    fn a_jpeg_turns_without_being_saved_again_and_pictures_become_a_pdf() {
        let folder = tempfile::tempdir().unwrap();
        let wall = "/System/Library/CoreServices/DefaultDesktop.heic";
        let jpeg = folder.path().join("é a.jpg");
        let made = Command::new("sips")
            .args(["-s", "format", "jpeg", "-z", "40", "60", wall, "--out"])
            .arg(&jpeg)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let tag = xx_core::tags::Tag::new("Red");
        xx_core::tags::set(&jpeg, std::slice::from_ref(&tag)).unwrap();
        let before = scan(&jpeg);
        rotate(&jpeg, true).unwrap();
        assert_eq!(scan(&jpeg), before, "not one bit of the picture changed");
        assert!(sips(&["-g", "all"], &jpeg).contains("pixelWidth: 60"));
        assert_eq!(xx_core::tags::of(&jpeg), [tag], "its tags stay");
        let left = std::fs::read_dir(folder.path()).unwrap().count();
        assert_eq!(left, 1, "nothing is left behind");
        rotate(&jpeg, false).unwrap();
        assert_eq!(scan(&jpeg), before);
        let text = folder.path().join("a.txt");
        std::fs::write(&text, "no picture").unwrap();
        assert!(rotate(&text, true).is_err());
        assert_eq!(std::fs::read(&text).unwrap(), b"no picture");

        let one = folder.path().join("one.pdf");
        create_pdf(&[jpeg.clone(), jpeg.clone()], &one).unwrap();
        let both = folder.path().join("both.pdf");
        create_pdf(&[one, jpeg], &both).unwrap();
        let bytes = std::fs::read(&both).unwrap();
        assert!(bytes.starts_with(b"%PDF"));
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(text.contains("/Count 3"), "two pages and one more");
        assert!(create_pdf(&[text.into()], &both).is_err());
    }
}
