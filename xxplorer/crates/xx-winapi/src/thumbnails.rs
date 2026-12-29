//! Pictures of a file's contents from the programs that registered with Windows for its type
//! (WIN-V02), as Explorer shows for videos, PDFs and documents. They read the file themselves, so
//! [`draw`] belongs in the thumbnail helper.

use std::fs::{File, OpenOptions};
use std::io;
use std::mem::size_of;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP,
};
use windows::Win32::UI::Shell::{
    BHID_ThumbnailHandler, IShellItem, IThumbnailProvider, SHCreateItemFromParsingName, WTSAT_ARGB,
    WTSAT_UNKNOWN,
};
use windows::core::PCWSTR;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
};

use crate::openers::{Picture, apartment, failed, shell_extension};

mod pdf;
pub use pdf::pdf_page;

/// `IThumbnailProvider`, the name such programs register under.
const PROVIDER: &str = "{e357fccd-a995-4576-b01f-234630154e96}";
/// No provider asked for more than we want is taken to be right.
const LARGEST: i32 = 4096;

/// Whether a program draws files with this one's extension. It opens nothing.
pub fn known(file: &Path) -> bool {
    shell_extension(file, PROVIDER).is_some()
}

/// Open a document for our own thumbnail fallback. Its decoder reads this handle instead of
/// reopening the path. An open reader holds the name and contents still during decoding.
pub fn open_document(path: &Path) -> io::Result<File> {
    let path = crate::shell_item::ordinary(path)?;
    if crate::volumes::is_remote(&path) {
        return Err(io::Error::other(
            "Document thumbnailing requires a local file",
        ));
    }
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_NO_RECALL | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)?;
    let meta = file.metadata()?;
    if crate::cloud::attributes_are_online_only(meta.file_attributes()) {
        return Err(io::Error::other(crate::cloud::ONLINE_ONLY));
    }
    if !meta.is_file() || crate::volumes::is_remote(&crate::file_identity::path_of(&file)?) {
        return Err(io::Error::other(
            "Document thumbnailing requires a local file",
        ));
    }
    Ok(file)
}

/// `file` about `size` wide and high. One that takes longer than `patience` is left behind on its
/// thread, so the process should end soon after.
pub fn draw(file: &Path, size: u32, patience: Duration) -> io::Result<Picture> {
    let path = crate::shell_item::ordinary(file)?;
    let (done, wait) = channel();
    std::thread::spawn(move || {
        let _ = done.send(draw_here(&path, size));
    });
    wait.recv_timeout(patience).map_err(|error| match error {
        RecvTimeoutError::Timeout => io::Error::from(io::ErrorKind::TimedOut),
        RecvTimeoutError::Disconnected => io::Error::other("The program that draws it failed"),
    })?
}

fn draw_here(path: &Path, size: u32) -> io::Result<Picture> {
    let _apartment = apartment()?;
    // The job may have waited since the caller last checked the file. The Shell provider
    // opens it on its own, so check its current attributes before binding the handler.
    let attrs = std::fs::metadata(path)?.file_attributes();
    if crate::cloud::attributes_are_online_only(attrs) {
        return Err(io::Error::other(crate::cloud::ONLINE_ONLY));
    }
    let path = crate::openers::wide(path.as_os_str());
    let mut bitmap = Bitmap(HBITMAP::default());
    let mut alpha = WTSAT_UNKNOWN;
    // SAFETY: the path ends with a NUL. COM has started here and outlives the interfaces; both outputs are writable, and
    // the bitmap is ours to delete.
    unsafe {
        let item: IShellItem =
            SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None).map_err(failed)?;
        let provider: IThumbnailProvider = item
            .BindToHandler(None, &BHID_ThumbnailHandler)
            .map_err(failed)?;
        provider
            .GetThumbnail(size, &mut bitmap.0, &mut alpha)
            .map_err(failed)?;
    }
    bitmap.read(alpha == WTSAT_ARGB)
}

pub(crate) struct Bitmap(pub(crate) HBITMAP);

impl Drop for Bitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: the bitmap is ours, and in no device context.
            let _ = unsafe { DeleteObject(self.0.into()) };
        }
    }
}

impl Bitmap {
    pub(crate) fn read(&self, transparent: bool) -> io::Result<Picture> {
        let unusable = || io::Error::other("The program that draws it gave no usable picture");
        let mut about = BITMAP::default();
        // SAFETY: `about` is the structure of a bitmap, and of the given size.
        let read = unsafe {
            GetObjectW(
                self.0.into(),
                size_of::<BITMAP>() as i32,
                Some((&raw mut about).cast()),
            )
        };
        let (width, height) = (about.bmWidth, about.bmHeight.saturating_abs());
        if read == 0 || !(1..=LARGEST).contains(&width) || !(1..=LARGEST).contains(&height) {
            return Err(unusable());
        }
        let mut layout = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // From the top.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0; width as usize * height as usize * 4];
        // SAFETY: the buffer holds `height` rows of `width` pixels of 4 bytes, as the layout says,
        // and the context is ours.
        let rows = unsafe {
            let context = CreateCompatibleDC(None);
            let rows = GetDIBits(
                context,
                self.0,
                0,
                height as u32,
                Some(pixels.as_mut_ptr().cast()),
                &mut layout,
                DIB_RGB_COLORS,
            );
            let _ = DeleteDC(context);
            rows
        };
        if rows != height {
            return Err(unusable());
        }
        to_rgba(&mut pixels, transparent);
        Ok(Picture {
            width: width as u32,
            height: height as u32,
            pixels,
        })
    }
}

/// From BGRA. Providers differ in whether transparent pixels were already darkened for it: no
/// colour is above its opacity then.
fn to_rgba(pixels: &mut [u8], transparent: bool) {
    let pixels = pixels.as_chunks_mut::<4>().0;
    let transparent = transparent && pixels.iter().any(|pixel| pixel[3] != 0);
    let darkened = transparent && (pixels.iter()).all(|[b, g, r, a]| b <= a && g <= a && r <= a);
    for pixel in pixels {
        let [b, g, r, a] = *pixel;
        let light = |colour: u8| match a {
            1.. if darkened => (u32::from(colour) * 255 / u32::from(a)) as u8,
            _ => colour,
        };
        *pixel = if transparent {
            [light(r), light(g), light(b), a]
        } else {
            [r, g, b, 255]
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_come_out_whole() {
        // Blue at half, darkened for it; then the same as it was given.
        let mut pixels = [128, 0, 0, 128, 0, 0, 0, 0];
        to_rgba(&mut pixels, true);
        assert_eq!(pixels, [0, 0, 255, 128, 0, 0, 0, 0]);
        let mut pixels = [255, 0, 0, 128];
        to_rgba(&mut pixels, true);
        assert_eq!(pixels, [0, 0, 255, 128]);
        // A program that says nothing of opacity, and one that forgot to fill it in.
        for transparent in [false, true] {
            let mut pixels = [1, 2, 3, 0];
            to_rgba(&mut pixels, transparent);
            assert_eq!(pixels, [3, 2, 1, 255]);
        }
    }

    fn bmp_fixture(width: u32, height: u32) -> Vec<u8> {
        // The fixtures use widths divisible by four, so BGR rows need no padding.
        assert_eq!(width % 4, 0);
        let contents = width * height * 3;
        let mut bytes = b"BM".to_vec();
        for value in [
            54 + contents,
            0,
            54,
            40,
            width,
            height,
            1 | 24 << 16,
            0,
            contents,
        ] {
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend([0; 16]);
        for row in 0..height {
            // From the bottom, as BGR.
            let colour = if row < height / 2 {
                [0, 0, 255]
            } else {
                [255, 0, 0]
            };
            bytes.extend(colour.repeat(width as usize));
        }
        bytes
    }

    /// Windows' own program for pictures, through the way every other one is asked.
    #[test]
    fn windows_draws_a_picture() {
        let f = tempfile::tempdir().unwrap();
        let file = f.path().join("Bild 100% å.bmp");
        std::fs::write(&file, bmp_fixture(200, 100)).unwrap();
        assert!(known(&file));
        let picture = draw(&file, 100, Duration::from_secs(20)).unwrap();
        assert_eq!((picture.width, picture.height), (100, 50));
        let at = |x: usize, y: usize| &picture.pixels[(y * 100 + x) * 4..][..4];
        assert_eq!(at(50, 5), [0, 0, 255, 255]);
        assert_eq!(at(50, 45), [255, 0, 0, 255]);

        let odd = f.path().join("notes.xx-nobody");
        std::fs::write(&odd, "text").unwrap();
        assert!(!known(&odd));
        assert!(draw(&odd, 100, Duration::from_secs(20)).is_err());
        let broken = f.path().join("broken.bmp");
        std::fs::write(&broken, "BMnothing").unwrap();
        assert!(draw(&broken, 100, Duration::from_secs(20)).is_err());
    }

    #[cfg(feature = "test-cloud")]
    #[test]
    fn shell_thumbnail_refuses_an_online_only_cloud_picture() {
        let root = tempfile::tempdir().unwrap();
        let cloud = crate::test_cloud::Cloud::new(root.path()).unwrap();
        let offline = cloud.file("offline.bmp", &bmp_fixture(20, 10)).unwrap();
        assert!(known(&offline));
        let error = draw(&offline, 100, Duration::from_secs(20))
            .expect_err("Shell provider accepted an online-only file");
        assert_eq!(error.to_string(), crate::cloud::ONLINE_ONLY);
        assert_eq!(cloud.downloads(), 0);
    }
}
