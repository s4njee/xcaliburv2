//! Thumbnails drawn by Quick Look (MAC-Q1) and large pictures read by ImageIO. macOS only.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{class, msg_send};
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo, kCGColorSpaceSRGB,
};
use objc2_foundation::{NSError, NSURL};

/// Quick Look gives up on a file after this; a hung disk shouldn't hold a thread for ever.
const PATIENCE: Duration = Duration::from_secs(20);

/// A picture: width, height and RGBA bytes, with the colour not multiplied by the alpha.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[link(name = "QuickLookThumbnailing", kind = "framework")]
unsafe extern "C" {}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C-unwind" {
    static kCGImageSourceCreateThumbnailFromImageAlways: &'static CFString;
    static kCGImageSourceCreateThumbnailWithTransform: &'static CFString;
    static kCGImageSourceThumbnailMaxPixelSize: &'static CFString;
    fn CGImageSourceCreateWithURL(url: &CFURL, options: *const c_void) -> Option<NonNull<CFType>>;
    fn CGImageSourceCreateThumbnailAtIndex(
        source: &CFType,
        index: usize,
        options: &CFDictionary,
    ) -> Option<NonNull<CGImage>>;
}

/// What Quick Look shows for the contents of `path`, at most `size` pixels long. `None` if it
/// only has an icon to offer. Blocks; the drawing happens in a process of the system's.
pub fn thumbnail(path: &Path, size: u32) -> Option<Picture> {
    /// `QLThumbnailGenerationRequestRepresentationTypeThumbnail`.
    const CONTENTS: usize = 1 << 2;
    // It would download the file in its own process, where our rules don't hold.
    if xx_core::cloud::online_only(path) {
        return None;
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let (generator, request) = autoreleasepool(|_| {
        let url = NSURL::from_file_path(path)?;
        let size = CGSize::new(f64::from(size), f64::from(size));
        let done = RcBlock::new(move |drawn: *mut AnyObject, _: *mut NSError| {
            // SAFETY: a representation or nothing, alive during the call; its image is too.
            let picture = unsafe { drawn.as_ref() }.and_then(|drawn| {
                let image: *mut CGImage = unsafe { msg_send![drawn, CGImage] };
                pixels(unsafe { image.as_ref() }?)
            });
            let _ = tx.try_send(picture);
        });
        // SAFETY: the messages are as QuickLookThumbnailing declares them, for any thread.
        unsafe {
            let request: Allocated<AnyObject> =
                msg_send![class!(QLThumbnailGenerationRequest), alloc];
            let request: Retained<AnyObject> = msg_send![
                request,
                initWithFileAtURL: &*url,
                size: size,
                scale: 1.0_f64,
                representationTypes: CONTENTS
            ];
            let kind: &AnyClass = class!(QLThumbnailGenerator);
            let generator: Retained<AnyObject> = msg_send![kind, sharedGenerator];
            let () = msg_send![
                &*generator,
                generateBestRepresentationForRequest: &*request,
                completionHandler: &*done
            ];
            Some((generator, request))
        }
    })?;
    match rx.recv_timeout(PATIENCE) {
        Ok(picture) => picture,
        Err(_) => {
            // SAFETY: as above.
            let () = unsafe { msg_send![&*generator, cancelRequest: &*request] };
            None
        }
    }
}

/// The picture in `path`, upright and at most `size` pixels long, read in this process.
/// ImageIO knows HEIC, camera raw files and more.
pub fn picture(path: &Path, size: u32) -> Option<Picture> {
    autoreleasepool(|_| {
        let url = CFURL::from_file_path(path)?;
        let size = CFNumber::new_i32(i32::try_from(size).ok()?);
        let yes = CFBoolean::new(true);
        // SAFETY: the functions and constants are as ImageIO declares them; what they create is
        // ours to release.
        unsafe {
            let source = CGImageSourceCreateWithURL(&url, std::ptr::null())?;
            let source = CFRetained::from_raw(source);
            let options = CFDictionary::<CFString, CFType>::from_slices(
                &[
                    kCGImageSourceCreateThumbnailFromImageAlways,
                    kCGImageSourceCreateThumbnailWithTransform,
                    kCGImageSourceThumbnailMaxPixelSize,
                ],
                &[yes.as_ref(), yes.as_ref(), size.as_ref()],
            );
            let image = CGImageSourceCreateThumbnailAtIndex(&source, 0, options.as_opaque())?;
            pixels(&CFRetained::from_raw(image))
        }
    })
}

fn pixels(image: &CGImage) -> Option<Picture> {
    let (width, height) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
    if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
        return None;
    }
    let mut rgba = vec![0_u8; width * height * 4];
    // SAFETY: the buffer has room for the rows, and outlives the context.
    unsafe {
        let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB))?;
        let context = CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0,
        )?;
        let all = CGRect::new(
            CGPoint::new(0., 0.),
            CGSize::new(width as f64, height as f64),
        );
        CGContext::draw_image(Some(&context), all, Some(image));
    }
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if alpha != 0 && alpha != 255 {
            for colour in &mut pixel[..3] {
                *colour = ((u32::from(*colour) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    Some(Picture {
        width: u32::try_from(width).ok()?,
        height: u32::try_from(height).ok()?,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WALL: &str = "/System/Library/CoreServices/DefaultDesktop.heic";

    #[test]
    fn quick_look_draws_contents_but_not_icons() {
        let folder = tempfile::tempdir().unwrap();
        let drawn = thumbnail(WALL.as_ref(), 256).unwrap();
        assert_eq!(drawn.width.max(drawn.height), 256);
        assert_eq!(drawn.rgba.len() as u32, drawn.width * drawn.height * 4);
        assert!(
            drawn.rgba.chunks(4).any(|p| p != &drawn.rgba[..4]),
            "not blank"
        );
        for (name, text) in [("a.zzq", "nothing"), ("b.png", "no picture")] {
            let file = folder.path().join(name);
            std::fs::write(&file, text).unwrap();
            assert_eq!(thumbnail(&file, 256), None, "{name}");
        }
        assert_eq!(thumbnail(&folder.path().join("gone.png"), 64), None);
    }

    #[test]
    fn large_pictures_come_upright_and_whole() {
        let large = picture(WALL.as_ref(), 4096).unwrap();
        assert!(large.width.max(large.height) > 1000);
        assert_eq!(picture("/etc/hosts".as_ref(), 100), None);
    }

    /// How long a folder of photos takes: `XXPLORER_PHOTO=big.jpg cargo test -- --ignored`.
    #[test]
    #[ignore = "a measurement"]
    fn a_folder_of_photos() {
        let photo =
            std::path::PathBuf::from(std::env::var_os("XXPLORER_PHOTO").expect("a photo to copy"));
        let extension = photo.extension().unwrap().to_str().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let files: Vec<_> = (0..400)
            .map(|n| {
                let to = folder.path().join(format!("{n}.{extension}"));
                std::fs::copy(&photo, &to).unwrap();
                to
            })
            .collect();
        let started = std::time::Instant::now();
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    while let Some(file) =
                        files.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                    {
                        assert!(thumbnail(file, 256).is_some());
                    }
                });
            }
        });
        println!("{} photos in {:?}", files.len(), started.elapsed());
        // The gallery's large picture, one at a time.
        let started = std::time::Instant::now();
        for file in &files[..20] {
            assert!(thumbnail(file, 1024).is_some());
        }
        println!("a large one in {:?}", started.elapsed() / 20);
    }
}
