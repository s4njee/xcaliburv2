//! Photos: header dimensions, then EXIF for date taken, camera and rotation.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::OnceLock;

use jiff::tz::TimeZone;

use crate::{Media, clean};

pub(crate) fn read(path: &Path) -> Option<Media> {
    let mut media = Media {
        dimensions: imagesize::size(path)
            .ok()
            .and_then(|s| Some((u32::try_from(s.width).ok()?, u32::try_from(s.height).ok()?))),
        ..Media::default()
    };
    if let Some(exif) = File::open(path).ok().and_then(|f| {
        exif::Reader::new()
            .read_from_container(&mut BufReader::new(f))
            .ok()
    }) {
        apply_exif(&mut media, &exif, heif(path));
    }
    #[cfg(target_os = "macos")]
    if media.dimensions.is_none() || raw(path) {
        ask_system(&mut media, path);
    }
    Some(media)
}

/// Camera raw files start with a small preview, whose size isn't the picture's.
#[cfg(target_os = "macos")]
fn raw(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|e| {
            [
                "dng", "cr2", "cr3", "nef", "nrw", "arw", "orf", "rw2", "pef", "raf", "srw", "erf",
            ]
            .contains(&&*e)
        })
}

#[cfg(target_os = "macos")]
fn ask_system(media: &mut Media, path: &Path) {
    let Some(photo) = xx_sys::media::photo(path) else {
        return;
    };
    let turned = matches!(photo.orientation, Some(5..=8));
    if let Some((w, h)) = photo.size {
        media.dimensions = Some(if turned { (h, w) } else { (w, h) });
        media.image_orientation = photo.orientation;
    }
    media.camera = media.camera.take().or(camera(photo.make, photo.model));
    media.taken = media.taken.or_else(|| {
        let taken = photo.taken?;
        xx_gallery::parse_exif_time(&taken, None, local_zone())
    });
}

/// HEIF and AVIF rotate with their own `irot` box; their EXIF orientation is informational.
fn heif(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|e| matches!(e.as_str(), "heic" | "heif" | "avif"))
}

fn local_zone() -> &'static TimeZone {
    static TZ: OnceLock<TimeZone> = OnceLock::new();
    TZ.get_or_init(TimeZone::system)
}

pub(crate) fn apply_exif(media: &mut Media, exif: &exif::Exif, heif: bool) {
    let field = |tag| exif.get_field(tag, exif::In::PRIMARY);
    let ascii = |tag| -> Option<String> {
        match &field(tag)?.value {
            exif::Value::Ascii(parts) => parts
                .first()
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned()),
            _ => None,
        }
    };
    let uint = |tag| field(tag).and_then(|f| f.value.get_uint(0));

    for (tag, offset) in [
        (exif::Tag::DateTimeOriginal, exif::Tag::OffsetTimeOriginal),
        (exif::Tag::DateTimeDigitized, exif::Tag::OffsetTimeDigitized),
        (exif::Tag::DateTime, exif::Tag::OffsetTime),
    ] {
        if let Some(text) = ascii(tag)
            && let Some(t) =
                xx_gallery::parse_exif_time(&text, ascii(offset).as_deref(), local_zone())
        {
            media.taken = Some(t);
            break;
        }
    }

    media.camera = camera(ascii(exif::Tag::Make), ascii(exif::Tag::Model));

    if media.dimensions.is_none()
        && let (Some(w), Some(h)) = (
            uint(exif::Tag::PixelXDimension),
            uint(exif::Tag::PixelYDimension),
        )
        && w > 0
        && h > 0
    {
        media.dimensions = Some((w, h));
    }
    media.image_orientation = (!heif)
        .then(|| uint(exif::Tag::Orientation))
        .flatten()
        .and_then(|orientation| u8::try_from(orientation).ok())
        .filter(|orientation| (1..=8).contains(orientation));
    // Orientations 5–8 turn the picture a quarter: show it as it's displayed.
    if !heif
        && matches!(media.image_orientation, Some(5..=8))
        && let Some((w, h)) = media.dimensions
    {
        media.dimensions = Some((h, w));
    }
}

/// "Canon EOS R5", not "Canon Canon EOS R5": many models already start with the make.
pub(crate) fn camera(make: Option<String>, model: Option<String>) -> Option<Box<str>> {
    let make = clean(make);
    let model = clean(model);
    match (make, model) {
        (Some(make), Some(model)) => {
            let first = make.split_whitespace().next().unwrap_or(&make);
            if model
                .to_ascii_lowercase()
                .starts_with(&first.to_ascii_lowercase())
            {
                Some(model)
            } else {
                Some(format!("{make} {model}").into())
            }
        }
        (make, model) => model.or(make),
    }
}
