//! Media and document metadata for the list view's extra columns (`docs/research.md`, "Media
//! and document columns"; plan §11, 2026-12-03). Headless.
//!
//! - Images: dimensions from the header (`imagesize`), then EXIF (`kamadak-exif`) for date
//!   taken, camera and rotation.
//! - Audio: length, bit rate, artist, album, track number and title (`lofty`), cover art skipped.
//! - Video: dimensions, length, bit rate and creation time from `ffprobe`, when installed.
//! - PDF: pages, authors and title from the Info dictionary: `lopdf`'s metadata loader for
//!   files up to 32 MB, Poppler's `pdfinfo` (when installed) for bigger ones.
//! - On a Mac the system reads videos, PDFs, camera raw files and, through Spotlight, other
//!   documents (MAC-Q4). `ffprobe` is only asked about videos the system can't play.
//! - OpenDocument and Office Open XML: pages, authors and title from their metadata parts.
//!
//! Every reader is best effort: a file it can't read gives an empty [`Media`]. [`Cache`]
//! keeps results by (device, inode, mtime, size), so a file is read again only once it changes.

mod edit;
mod image;
mod office;
mod sound;
mod taken;
mod tool;
mod video;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use xx_core::cloud;

pub use edit::{Change, Details, Song, SongChange, apply, details, turns};
pub use xx_core::Media;

/// Which reader a file goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Image,
    Audio,
    Video,
    Pdf,
    Office,
}

/// The reader for a file, from its MIME type when known, else its extension. None: no column
/// has anything to say about it.
pub fn format(name: &str, mime: Option<&str>) -> Option<Format> {
    if let Some(m) = mime
        && let Some(f) = from_mime(m)
    {
        return Some(f);
    }
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "jpg" | "jpeg" | "jpe" | "png" | "gif" | "webp" | "heic" | "heif" | "avif" | "tif"
        | "tiff" | "bmp" | "jxl" | "dng" | "cr2" | "nef" | "arw" | "orf" | "rw2" | "pef"
        | "qoi" | "ico" | "psd" => Format::Image,
        "mp3" | "flac" | "ogg" | "oga" | "opus" | "wav" | "m4a" | "aac" | "aiff" | "aif"
        | "ape" | "wv" | "mpc" | "spx" => Format::Audio,
        "mp4" | "m4v" | "mkv" | "webm" | "mov" | "avi" | "wmv" | "flv" | "mpg" | "mpeg" | "ts"
        | "m2ts" | "3gp" | "ogv" => Format::Video,
        "pdf" => Format::Pdf,
        "odt" | "ods" | "odp" | "odg" | "docx" | "xlsx" | "pptx" => Format::Office,
        #[cfg(target_os = "macos")]
        "pages" | "numbers" | "key" | "doc" | "xls" | "ppt" | "rtf" | "epub" => Format::Office,
        #[cfg(target_os = "macos")]
        "cr3" | "raf" | "srw" | "erf" | "nrw" | "heics" => Format::Image,
        _ => return None,
    })
}

fn from_mime(mime: &str) -> Option<Format> {
    let (media, sub) = mime.split_once('/')?;
    Some(match media {
        // SVG has no pixel size worth showing.
        "image" if sub != "svg+xml" => Format::Image,
        "audio" => Format::Audio,
        "video" => Format::Video,
        "application" if sub == "pdf" => Format::Pdf,
        "application"
            if sub.starts_with("vnd.oasis.opendocument.")
                || sub.starts_with("vnd.openxmlformats-officedocument.") =>
        {
            Format::Office
        }
        _ => return None,
    })
}

/// Read what `path` says about itself: nothing if it is online only, as that would download it.
/// Blocking; call off the UI thread.
pub fn read(path: &Path, format: Format) -> Media {
    let _local = cloud::no_downloads();
    if cloud::online_only(path) {
        return Media::default();
    }
    match format {
        Format::Image => image::read(path),
        Format::Audio => sound::read(path),
        Format::Video => video::read(path),
        #[cfg(target_os = "macos")]
        Format::Pdf => xx_sys::media::pdf(path).or_else(|| pdf(path)),
        #[cfg(target_os = "macos")]
        Format::Office => office::read(path)
            .filter(|media| !media.is_empty())
            .or_else(|| xx_sys::media::indexed(path)),
        #[cfg(not(target_os = "macos"))]
        Format::Pdf => pdf(path),
        #[cfg(not(target_os = "macos"))]
        Format::Office => office::read(path),
    }
    .unwrap_or_default()
}

/// `lopdf` reads the whole file to find the Info dictionary; bigger PDFs (scanned books run to
/// hundreds of MB) go to `pdfinfo`, which follows the cross-reference table instead.
const LOPDF_LIMIT: u64 = 32 << 20;

fn pdf(path: &Path) -> Option<Media> {
    if std::fs::metadata(path).ok()?.len() > LOPDF_LIMIT {
        return pdfinfo(path);
    }
    let meta = lopdf::Document::load_metadata(path).ok()?;
    Some(Media {
        pages: (meta.page_count > 0).then_some(meta.page_count),
        authors: clean(meta.author),
        title: clean(meta.title),
        ..Media::default()
    })
}

fn pdfinfo(path: &Path) -> Option<Media> {
    if !path.is_absolute() {
        return None;
    }
    let out = tool::run(
        "pdfinfo",
        &["-enc".as_ref(), "UTF-8".as_ref(), path.as_os_str()],
    )?;
    Some(parse_pdfinfo(&out))
}

/// `pdfinfo` prints `Key:   value` lines.
pub(crate) fn parse_pdfinfo(out: &str) -> Media {
    let mut media = Media::default();
    for line in out.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key {
            "Pages" => media.pages = value.trim().parse().ok().filter(|p| *p > 0),
            "Title" => media.title = clean(Some(value)),
            "Author" => media.authors = clean(Some(value)),
            _ => {}
        }
    }
    media
}

/// Trimmed, without NULs, None when empty.
pub(crate) fn clean(s: Option<impl AsRef<str>>) -> Option<Box<str>> {
    let s = s?;
    let t = s
        .as_ref()
        .trim_matches(|c: char| c == '\0' || c.is_whitespace());
    (!t.is_empty()).then(|| t.into())
}

/// One version of a file: which file, when it changed, and its size.
#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    dev: u64,
    ino: u64,
    mtime: i64,
    mtime_nsec: i64,
    size: u64,
}

#[cfg(unix)]
impl Key {
    fn new(_: &Path, m: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            dev: m.dev(),
            ino: m.ino(),
            mtime: m.mtime(),
            mtime_nsec: m.mtime_nsec(),
            size: m.size(),
        }
    }
}

/// By its path: asking Windows for a file's identity means opening it. The creation time tells
/// a file from another one that took its name.
#[cfg(windows)]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    path: std::path::PathBuf,
    created: u64,
    modified: u64,
    size: u64,
}

#[cfg(windows)]
impl Key {
    fn new(path: &Path, m: &std::fs::Metadata) -> Self {
        use std::os::windows::fs::MetadataExt;
        Self {
            path: path.to_owned(),
            created: m.creation_time(),
            modified: m.last_write_time(),
            size: m.file_size(),
        }
    }
}

/// Results by file identity and version, shared by every pane.
#[derive(Default)]
pub struct Cache {
    map: Mutex<HashMap<Key, Arc<Media>>>,
}

/// Entries kept before the cache starts over (a few hundred bytes each).
const CACHE_LIMIT: usize = 100_000;

impl Cache {
    /// The process-wide cache.
    pub fn global() -> &'static Cache {
        static CACHE: OnceLock<Cache> = OnceLock::new();
        CACHE.get_or_init(Cache::default)
    }

    /// `path`'s metadata, read only if this version of the file hasn't been. None when the
    /// file can't be stat'ed (gone, or no permission).
    pub fn get(&self, path: &Path, format: Format) -> Option<Arc<Media>> {
        let m = std::fs::metadata(path).ok()?;
        let key = Key::new(path, &m);
        if let Some(hit) = self.lock().get(&key) {
            return Some(hit.clone());
        }
        let media = Arc::new(read(path, format));
        // Downloading it changes neither its size nor its date, so don't remember "nothing".
        if cloud::is_online_only(path, &m) {
            return Some(media);
        }
        let mut map = self.lock();
        if map.len() >= CACHE_LIMIT {
            map.clear();
        }
        map.insert(key, media.clone());
        Some(media)
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Key, Arc<Media>>> {
        self.map.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests;
