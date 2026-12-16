//! What the system can tell about videos, sounds, pictures and documents (MAC-Q4), so that the
//! media columns and the inspector need no helper programs. Everything reads the disk: not for
//! the main thread. macOS only.

// The replacements for AVFoundation's plain getters only exist with completion blocks.
#![allow(deprecated)]

use std::path::Path;

use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_av_foundation::{AVMediaTypeAudio, AVMediaTypeVideo, AVURLAsset};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL,
};
use objc2_core_media::CMFormatDescription;
use objc2_core_services::MDItem;
use objc2_foundation::{NSDictionary, NSString, NSURL};
use xx_core::Media;

/// A video or a sound.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clip {
    pub media: Media,
    pub codecs: Vec<String>,
}

/// `None`: AVFoundation can't play it (a Matroska file, say).
pub fn clip(path: &Path) -> Option<Clip> {
    autoreleasepool(|_| {
        let url = NSURL::from_file_path(path)?;
        // SAFETY: plain getters of an asset only this thread has; the file is local.
        unsafe {
            let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
            let seconds = asset.duration().seconds();
            let video = asset.tracksWithMediaType(AVMediaTypeVideo?);
            let audio = asset.tracksWithMediaType(AVMediaTypeAudio?);
            if video.is_empty() && audio.is_empty() {
                return None;
            }
            let mut clip = Clip::default();
            if seconds.is_finite() && seconds > 0. {
                clip.media.duration_ms = Some((seconds * 1000.).round() as u64);
            }
            if let Some(track) = video.firstObject() {
                let (size, turn) = (track.naturalSize(), track.preferredTransform());
                // A phone held upright records on its side and says by how much to turn.
                let w = (size.width * turn.a + size.height * turn.c).abs().round() as u32;
                let h = (size.width * turn.b + size.height * turn.d).abs().round() as u32;
                clip.media.dimensions = (w > 0 && h > 0).then_some((w, h));
            }
            let tracks = video.iter().chain(audio.iter());
            let mut rate = 0.;
            for track in tracks {
                rate += f64::from(track.estimatedDataRate());
                for format in track.formatDescriptions().iter() {
                    // SAFETY: AVFoundation promises format descriptions in this list.
                    let format = &*Retained::as_ptr(&format).cast::<CMFormatDescription>();
                    let name = codec(format.media_sub_type());
                    if !clip.codecs.contains(&name) {
                        clip.codecs.push(name);
                    }
                }
            }
            clip.media.bitrate = Some((rate / 1000.).round() as u32).filter(|rate| *rate > 0);
            clip.media.taken = (asset.creationDate())
                .and_then(|made| made.dateValue())
                .map(|date| date.timeIntervalSince1970() as i64)
                // Cameras without a clock say 1904 or 1970.
                .filter(|taken| *taken > 86_400);
            for item in asset.commonMetadata().iter() {
                let (Some(key), Some(value)) = (item.commonKey(), item.stringValue()) else {
                    continue;
                };
                let slot = match key.to_string().as_str() {
                    "title" => &mut clip.media.title,
                    "artist" => &mut clip.media.artist,
                    "albumName" => &mut clip.media.album,
                    _ => continue,
                };
                let value = value.to_string();
                if slot.is_none() && !value.trim().is_empty() {
                    *slot = Some(value.trim().into());
                }
            }
            Some(clip)
        }
    })
}

/// `avc1` and its like, by the names people know.
fn codec(code: u32) -> String {
    let code: String = (code.to_be_bytes().iter())
        .map(|b| char::from(*b))
        .filter(|c| c.is_ascii_graphic())
        .collect();
    match code.as_str() {
        "avc1" | "avc3" => "H.264",
        "hvc1" | "hev1" | "dvh1" | "dvhe" => "HEVC",
        "av01" => "AV1",
        "vp09" => "VP9",
        "mp4v" => "MPEG-4",
        "mp4a" | "aac" => "AAC",
        ".mp3" => "MP3",
        "alac" => "ALAC",
        "flac" => "FLAC",
        "ac-3" => "AC-3",
        "ec-3" => "E-AC-3",
        "opus" | "Opus" => "Opus",
        "lpcm" => "PCM",
        "ap4h" | "ap4x" | "apch" | "apcn" | "apcs" | "apco" => "ProRes",
        "jpeg" | "mjpa" | "mjpb" => "JPEG",
        other => return other.to_owned(),
    }
    .to_owned()
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C-unwind" {
    static kCGImagePropertyPixelWidth: &'static CFString;
    static kCGImagePropertyPixelHeight: &'static CFString;
    static kCGImagePropertyOrientation: &'static CFString;
    static kCGImagePropertyHasAlpha: &'static CFString;
    static kCGImagePropertyTIFFDictionary: &'static CFString;
    static kCGImagePropertyTIFFMake: &'static CFString;
    static kCGImagePropertyTIFFModel: &'static CFString;
    static kCGImagePropertyExifDictionary: &'static CFString;
    static kCGImagePropertyExifDateTimeOriginal: &'static CFString;
    fn CGImageSourceCreateWithURL(
        url: &CFURL,
        options: *const std::ffi::c_void,
    ) -> Option<std::ptr::NonNull<CFType>>;
    fn CGImageSourceCopyPropertiesAtIndex(
        source: &CFType,
        index: usize,
        options: *const std::ffi::c_void,
    ) -> Option<std::ptr::NonNull<CFDictionary>>;
}

/// What a picture's headers say, in the system's reading.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Photo {
    /// As stored, not turned.
    pub size: Option<(u32, u32)>,
    pub orientation: Option<u8>,
    pub make: Option<String>,
    pub model: Option<String>,
    /// `2026:12:14 13:00:00`, as EXIF has it.
    pub taken: Option<String>,
    /// Parts of it may be see-through.
    pub alpha: bool,
}

pub fn photo(path: &Path) -> Option<Photo> {
    type Properties = CFDictionary<CFString, CFType>;
    fn number(from: &Properties, key: &CFString) -> Option<i32> {
        from.get(key)?.downcast_ref::<CFNumber>()?.as_i32()
    }
    fn text(from: &Properties, key: &CFString) -> Option<String> {
        Some(from.get(key)?.downcast_ref::<CFString>()?.to_string())
    }
    autoreleasepool(|_| {
        let url = CFURL::from_file_path(path)?;
        // SAFETY: the functions and constants are as ImageIO declares them, dictionaries of its
        // have text for keys, and what it creates or copies is ours to release.
        unsafe {
            let source = CGImageSourceCreateWithURL(&url, std::ptr::null())?;
            let source = CFRetained::from_raw(source);
            let all = CGImageSourceCopyPropertiesAtIndex(&source, 0, std::ptr::null())?;
            let all = CFRetained::from_raw(all);
            let all = all.cast_unchecked::<CFString, CFType>();
            let part = |key: &CFString| {
                let part = all.get(key)?.downcast::<CFDictionary>().ok()?;
                Some(CFRetained::cast_unchecked::<Properties>(part))
            };
            let (tiff, exif) = (
                part(kCGImagePropertyTIFFDictionary),
                part(kCGImagePropertyExifDictionary),
            );
            let side = |key| number(all, key).and_then(|n| u32::try_from(n).ok());
            Some(Photo {
                size: side(kCGImagePropertyPixelWidth)
                    .zip(side(kCGImagePropertyPixelHeight))
                    .filter(|(w, h)| *w > 0 && *h > 0),
                orientation: number(all, kCGImagePropertyOrientation)
                    .and_then(|o| u8::try_from(o).ok())
                    .filter(|o| (1..=8).contains(o)),
                make: (tiff.as_deref()).and_then(|t| text(t, kCGImagePropertyTIFFMake)),
                model: (tiff.as_deref()).and_then(|t| text(t, kCGImagePropertyTIFFModel)),
                taken: (exif.as_deref())
                    .and_then(|e| text(e, kCGImagePropertyExifDateTimeOriginal)),
                alpha: (all.get(kCGImagePropertyHasAlpha))
                    .and_then(|alpha| Some(alpha.downcast_ref::<CFBoolean>()?.as_bool()))
                    .unwrap_or_default(),
            })
        }
    })
}

/// Pages, title and author of a PDF, without reading all of it.
pub fn pdf(path: &Path) -> Option<Media> {
    autoreleasepool(|_| {
        let url = NSURL::from_file_path(path)?;
        // SAFETY: the messages are PDFKit's own; its attributes are keyed by text.
        unsafe {
            let document: Allocated<AnyObject> = msg_send![class!(PDFDocument), alloc];
            let document: Option<Retained<AnyObject>> = msg_send![document, initWithURL: &*url];
            let document = document?;
            let pages: usize = msg_send![&*document, pageCount];
            let about: Option<Retained<NSDictionary<NSString, AnyObject>>> =
                msg_send![&*document, documentAttributes];
            let text = |key: &str| {
                let value = about.as_ref()?.objectForKey(&NSString::from_str(key))?;
                let value = value.downcast_ref::<NSString>()?.to_string();
                (!value.trim().is_empty()).then(|| value.trim().into())
            };
            Some(Media {
                pages: u32::try_from(pages).ok().filter(|pages| *pages > 0),
                title: text("Title"),
                authors: text("Author"),
                ..Media::default()
            })
        }
    })
}

/// What Spotlight noted about a document: Pages, Keynote, the old Office formats and others.
/// `None` where it doesn't index.
pub fn indexed(path: &Path) -> Option<Media> {
    let name = path.file_name()?.to_string_lossy();
    autoreleasepool(|_| {
        let path = CFString::from_str(path.to_str()?);
        // SAFETY: the default allocator, and a path.
        let item = unsafe { MDItem::new(None, Some(&path)) }?;
        let value = |key: &'static str| {
            // SAFETY: a name of an attribute.
            unsafe { item.attribute(Some(&CFString::from_static_str(key))) }
        };
        let text = |key| -> Option<Box<str>> {
            let text = value(key)?.downcast::<CFString>().ok()?.to_string();
            (!text.trim().is_empty()).then(|| text.trim().into())
        };
        let authors = value("kMDItemAuthors")
            .and_then(|authors| authors.downcast::<CFArray>().ok())
            .map(|authors| {
                // SAFETY: Spotlight's list of authors holds text.
                let authors = unsafe { authors.cast_unchecked::<CFString>() };
                let names: Vec<String> = authors.iter().map(|name| name.to_string()).collect();
                names.join(", ")
            })
            .filter(|authors| !authors.trim().is_empty());
        let media = Media {
            pages: value("kMDItemNumberOfPages")
                .and_then(|pages| pages.downcast::<CFNumber>().ok())
                .and_then(|pages| u32::try_from(pages.as_i32()?).ok())
                .filter(|pages| *pages > 0),
            // Without a title it gives the file's name.
            title: text("kMDItemTitle").filter(|title| title[..] != *name),
            authors: authors.map(Into::into),
            ..Media::default()
        };
        (!media.is_empty()).then_some(media)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn sounds_and_pictures_of_the_system() {
        let ping = clip("/System/Library/Sounds/Ping.aiff".as_ref()).unwrap();
        assert!(
            ping.media.duration_ms.is_some_and(|ms| ms > 100),
            "{ping:?}"
        );
        assert_eq!(ping.codecs, ["PCM"]);
        assert_eq!(clip("/etc/hosts".as_ref()), None);
        let wall = photo("/System/Library/CoreServices/DefaultDesktop.heic".as_ref()).unwrap();
        assert!(wall.size.is_some_and(|(w, _)| w > 1000));
        assert_eq!(photo("/etc/hosts".as_ref()), None);
        assert_eq!(codec(u32::from_be_bytes(*b"hvc1")), "HEVC");
    }

    #[test]
    fn pages_of_a_pdf() {
        let folder = tempfile::tempdir().unwrap();
        let (png, file) = (folder.path().join("a.png"), folder.path().join("ü.pdf"));
        let wall = "/System/Library/CoreServices/DefaultDesktop.heic";
        let made = Command::new("sips")
            .args(["-s", "format", "png", "-Z", "50", wall, "--out"])
            .arg(&png)
            .output()
            .unwrap();
        assert!(made.status.success());
        crate::pictures::create_pdf(&[png.clone(), png], &file).unwrap();
        assert_eq!(pdf(&file).unwrap().pages, Some(2));
        assert_eq!(pdf("/etc/hosts".as_ref()), None);
        // Not indexed there, or nothing to say: no crash either way.
        let _ = indexed(&file);
    }
}
