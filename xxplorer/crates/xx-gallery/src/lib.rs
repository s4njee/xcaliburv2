//! The Gallery's index (research.md "Gallery", 2026-12-03; plan §11): every photo and video
//! under the Gallery folders, newest first by date taken, with albums (subfolders) and months.
//!
//! - Date taken is EXIF `DateTimeOriginal` (then `DateTimeDigitized`, `DateTime`) in its
//!   `OffsetTimeOriginal` when given, else local time. Files without one, and videos, use
//!   their modification time.
//! - Photo-library bundles keep previews beside originals. Inside a `.photoslibrary` only
//!   `originals` (and older libraries' `Masters`) are walked; `thumbs`/`thumbnails` folders,
//!   Lightroom's `*.lrdata` and `*.lrcat-data`, NAS metadata folders and hidden folders are
//!   skipped everywhere, so no photo shows twice.
//! - A cache keyed by (path, size, mtime) means only new or changed files are opened again.

use std::collections::HashMap;
#[cfg(unix)]
use std::collections::HashSet;
use std::ffi::OsStr;
#[cfg(unix)]
use std::io::{self, BufReader, Write};
#[cfg(unix)]
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::Mutex;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(unix)]
use std::time::UNIX_EPOCH;

use jiff::tz::TimeZone;
#[cfg(unix)]
use xx_core::cloud;

#[cfg(windows)]
mod cache_windows;

/// One photo or video.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub path: PathBuf,
    /// Date taken (or modified), seconds since the epoch.
    pub taken: i64,
    pub size: u64,
    /// Modification time, seconds since the epoch.
    pub mtime: i64,
    pub video: bool,
    /// Whether `taken` came from EXIF rather than the file's time.
    pub dated: bool,
    /// Online only when scanned: its EXIF is read once it has been downloaded.
    pub online_only: bool,
}

const PHOTOS: &[&str] = &[
    "jpg", "jpeg", "jpe", "png", "heic", "heif", "avif", "webp", "gif", "tif", "tiff", "bmp",
    "dng", "nef", "cr2", "cr3", "arw", "raf", "orf", "rw2", "pef", "srw", "jxl",
];
const VIDEOS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "3gp", "mts", "m2ts", "wmv", "mpg", "mpeg",
];
/// Containers `kamadak-exif` reads: JPEG, HEIF, PNG, WebP and TIFF-based raws.
#[cfg(unix)]
const EXIF: &[&str] = &[
    "jpg", "jpeg", "jpe", "heic", "heif", "avif", "png", "webp", "tif", "tiff", "dng", "nef",
    "cr2", "arw", "pef", "srw",
];

fn extension(path: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        Some(path.extension()?.to_str()?.to_ascii_lowercase())
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        // Classify a verbatim legacy name even if it ends in a dot or space.
        // Only inspect the suffix. Keep every unit of the actual path unchanged.
        let name: Vec<_> = path.file_name()?.encode_wide().collect();
        let end = name.iter().rposition(|unit| !matches!(unit, 32 | 46))? + 1;
        let dot = name[..end].iter().rposition(|&unit| unit == 46)?;
        if dot == 0 {
            return None;
        }
        Some(
            String::from_utf16(&name[dot + 1..end])
                .ok()?
                .to_ascii_lowercase(),
        )
    }
}

/// `Some(false)` for a photo, `Some(true)` for a video, by extension.
pub fn media(path: &Path) -> Option<bool> {
    let ext = extension(path)?;
    if PHOTOS.contains(&ext.as_str()) {
        Some(false)
    } else if VIDEOS.contains(&ext.as_str()) {
        Some(true)
    } else {
        None
    }
}

/// Whether the walk leaves out this folder (not a Gallery folder itself).
pub fn skip_dir(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let name = name.to_string_lossy().to_lowercase();
    if name.starts_with('.') {
        return true;
    }
    if matches!(
        name.as_str(),
        "thumbs" | "thumbnails" | "@eadir" | "#recycle" | "lost+found" | "$recycle.bin"
    ) || name.ends_with(".lrdata")
        || name.ends_with(".lrcat-data")
    {
        return true;
    }
    // Apple Photos: originals only (resources/derivatives and the rest are previews).
    let in_library = path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|parent| {
            parent
                .to_string_lossy()
                .to_lowercase()
                .ends_with(".photoslibrary")
        });
    in_library && !matches!(name.as_str(), "originals" | "masters")
}

/// EXIF's "YYYY:MM:DD HH:MM:SS", in `offset` ("+02:00") if given, else in `tz`.
pub fn parse_exif_time(text: &str, offset: Option<&str>, tz: &TimeZone) -> Option<i64> {
    let text = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    let (date, time) = text.split_once(' ')?;
    let mut d = date.split(':').map(|p| p.parse::<i32>().ok());
    let (y, mo, da) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.split(':').map(|p| p.parse::<i32>().ok());
    let (h, mi, s) = (t.next()??, t.next()??, t.next().flatten().unwrap_or(0));
    let civil = jiff::civil::DateTime::new(
        i16::try_from(y).ok()?,
        i8::try_from(mo).ok()?,
        i8::try_from(da).ok()?,
        i8::try_from(h).ok()?,
        i8::try_from(mi).ok()?,
        i8::try_from(s).ok()?,
        0,
    )
    .ok()?;
    let zone = match offset.and_then(parse_offset) {
        Some(offset) => TimeZone::fixed(offset),
        None => tz.clone(),
    };
    Some(civil.to_zoned(zone).ok()?.timestamp().as_second())
}

fn parse_offset(text: &str) -> Option<jiff::tz::Offset> {
    let text = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    let (sign, rest) = match text.as_bytes().first()? {
        b'+' => (1, &text[1..]),
        b'-' => (-1, &text[1..]),
        _ => return None,
    };
    let (h, m) = rest.split_once(':')?;
    let seconds = sign * (h.parse::<i32>().ok()? * 3600 + m.parse::<i32>().ok()? * 60);
    jiff::tz::Offset::from_seconds(seconds).ok()
}

/// A photo's date taken from its EXIF, if it has one and is on this computer.
#[cfg(unix)]
pub fn exif_taken(path: &Path, tz: &TimeZone) -> Option<i64> {
    let _local = cloud::no_downloads();
    cloud::local(path).ok()?;
    let file = std::fs::File::open(path).ok()?;
    let exif = exif::Reader::new()
        .read_from_container(&mut BufReader::new(file))
        .ok()?;
    let ascii = |tag: exif::Tag| -> Option<String> {
        match &exif.get_field(tag, exif::In::PRIMARY)?.value {
            exif::Value::Ascii(parts) => parts
                .first()
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned()),
            _ => None,
        }
    };
    for (tag, offset) in [
        (exif::Tag::DateTimeOriginal, exif::Tag::OffsetTimeOriginal),
        (exif::Tag::DateTimeDigitized, exif::Tag::OffsetTimeDigitized),
        (exif::Tag::DateTime, exif::Tag::OffsetTime),
    ] {
        if let Some(text) = ascii(tag)
            && let Some(t) = parse_exif_time(&text, ascii(offset).as_deref(), tz)
        {
            return Some(t);
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cached {
    size: u64,
    mtime: i64,
    taken: i64,
    dated: bool,
    online_only: bool,
}

/// What earlier scans found, by path.
#[derive(Debug, Default)]
pub struct Cache {
    map: HashMap<PathBuf, Cached>,
}

#[cfg(unix)]
const MAGIC: &[u8] = b"xxgallery1\n";

#[cfg(unix)]
impl Cache {
    /// Read `file`; a missing or damaged one is an empty cache.
    pub fn load(file: &Path) -> Self {
        let Ok(bytes) = std::fs::read(file) else {
            return Self::default();
        };
        Self::decode(&bytes).unwrap_or_default()
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let mut rest = bytes.strip_prefix(MAGIC)?;
        let mut take = |n: usize| -> Option<&[u8]> {
            if rest.len() < n {
                return None;
            }
            let (head, tail) = rest.split_at(n);
            rest = tail;
            Some(head)
        };
        let mut map = HashMap::new();
        while let Some(len) = take(4) {
            let len = u32::from_le_bytes(len.try_into().ok()?) as usize;
            let path = PathBuf::from(std::ffi::OsString::from_vec(take(len)?.to_vec()));
            let size = u64::from_le_bytes(take(8)?.try_into().ok()?);
            let mtime = i64::from_le_bytes(take(8)?.try_into().ok()?);
            let taken = i64::from_le_bytes(take(8)?.try_into().ok()?);
            // 0: undated, 1: dated, 2: online only, so not known yet.
            let state = take(1)?[0];
            map.insert(
                path,
                Cached {
                    size,
                    mtime,
                    taken,
                    dated: state == 1,
                    online_only: state == 2,
                },
            );
        }
        Some(Self { map })
    }

    /// Write `items` as the cache, atomically (a temporary next to it, then rename).
    pub fn save(file: &Path, items: &[Item]) -> io::Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = file.with_extension("tmp");
        let mut out = io::BufWriter::new(std::fs::File::create(&tmp)?);
        out.write_all(MAGIC)?;
        for item in items {
            let path = item.path.as_os_str().as_bytes();
            out.write_all(&(path.len() as u32).to_le_bytes())?;
            out.write_all(path)?;
            out.write_all(&item.size.to_le_bytes())?;
            out.write_all(&item.mtime.to_le_bytes())?;
            out.write_all(&item.taken.to_le_bytes())?;
            out.write_all(&[if item.online_only {
                2
            } else {
                u8::from(item.dated)
            }])?;
        }
        out.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        std::fs::rename(&tmp, file)
    }
}

impl Cache {
    /// The cached items under `roots` (shown at once, before a scan confirms them), newest
    /// first.
    pub fn items(&self, roots: &[PathBuf]) -> Vec<Item> {
        let mut items: Vec<Item> = self
            .map
            .iter()
            .filter(|(path, _)| roots.iter().any(|root| path.starts_with(root)))
            .filter_map(|(path, c)| {
                Some(Item {
                    path: path.clone(),
                    taken: c.taken,
                    size: c.size,
                    mtime: c.mtime,
                    video: media(path)?,
                    dated: c.dated,
                    online_only: c.online_only,
                })
            })
            .collect();
        sort(&mut items);
        items
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// Newest first; equal times by path.
pub fn sort(items: &mut [Item]) {
    items.sort_by(|a, b| b.taken.cmp(&a.taken).then_with(|| a.path.cmp(&b.path)));
}

/// The default cache file: `$XDG_CACHE_HOME/xxplorer/gallery.idx`.
#[cfg(unix)]
pub fn default_cache() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(
                if cfg!(target_os = "macos") {
                    "Library/Caches"
                } else {
                    ".cache"
                },
            )
        })
        .join("xxplorer/gallery.idx")
}

/// `roots` without any inside another (that one's walk covers it), in their order.
#[cfg(unix)]
fn outermost(roots: &[PathBuf]) -> Vec<PathBuf> {
    roots
        .iter()
        .filter(|root| {
            !roots
                .iter()
                .any(|other| other != *root && root.starts_with(other))
        })
        .cloned()
        .collect::<Vec<_>>()
        .into_iter()
        .fold(Vec::new(), |mut acc, root| {
            if !acc.contains(&root) {
                acc.push(root);
            }
            acc
        })
}

#[cfg(unix)]
fn seconds(time: std::io::Result<std::time::SystemTime>) -> i64 {
    time.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// Walk `roots` (in parallel, not following links), reading EXIF only for files the cache
/// doesn't know at this size and time. Nothing is downloaded: online-only photos go by their
/// file's date, and online-only folders are skipped. `progress` gets the running count now and
/// then.
#[cfg(unix)]
pub fn scan(
    roots: &[PathBuf],
    cache: &Cache,
    tz: &TimeZone,
    cancel: &AtomicBool,
    progress: &(dyn Fn(usize) + Sync),
) -> Vec<Item> {
    let roots = outermost(roots);
    let Some((first, rest)) = roots.split_first() else {
        return Vec::new();
    };
    let mut builder = ignore::WalkBuilder::new(first);
    for root in rest {
        builder.add(root);
    }
    builder
        .standard_filters(false)
        .follow_links(false)
        .filter_entry(|entry| {
            entry.depth() == 0
                || !entry.file_type().is_some_and(|t| t.is_dir())
                || !(skip_dir(entry.path()) || cloud::online_only(entry.path()))
        });
    let found = Mutex::new(Vec::new());
    let seen = AtomicUsize::new(0);
    builder.build_parallel().run(|| {
        Box::new(|entry| {
            if cancel.load(Ordering::Relaxed) {
                return ignore::WalkState::Quit;
            }
            let Ok(entry) = entry else {
                return ignore::WalkState::Continue;
            };
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                return ignore::WalkState::Continue;
            }
            let path = entry.path();
            let Some(video) = media(path) else {
                return ignore::WalkState::Continue;
            };
            let Ok(meta) = entry.metadata() else {
                return ignore::WalkState::Continue;
            };
            let (size, mtime) = (meta.len(), seconds(meta.modified()));
            let online_only = cloud::is_online_only(path, &meta);
            let (taken, dated) = match cache.map.get(path) {
                // One that wasn't here last time may have its date now.
                Some(c)
                    if c.size == size && c.mtime == mtime && (online_only || !c.online_only) =>
                {
                    (c.taken, c.dated)
                }
                _ => {
                    let exif = (!video
                        && extension(path).is_some_and(|e| EXIF.contains(&e.as_str())))
                    .then(|| exif_taken(path, tz))
                    .flatten();
                    (exif.unwrap_or(mtime), exif.is_some())
                }
            };
            found.lock().expect("gallery scan lock").push(Item {
                path: path.to_path_buf(),
                taken,
                size,
                mtime,
                video,
                dated,
                online_only: online_only && !dated,
            });
            let n = seen.fetch_add(1, Ordering::Relaxed) + 1;
            if n.is_multiple_of(512) {
                progress(n);
            }
            ignore::WalkState::Continue
        })
    });
    let mut items = found.into_inner().expect("gallery scan lock");
    let mut unique = HashSet::new();
    items.retain(|item| unique.insert(item.path.clone()));
    sort(&mut items);
    progress(items.len());
    items
}

/// A subfolder holding photos or videos.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Album {
    pub path: PathBuf,
    pub count: usize,
    /// Index into the items of its newest photo or video, for the cover.
    pub cover: usize,
}

/// The albums directly inside `parent`: each subfolder with media at any depth, counted, A–Z.
/// `items` are newest first, so a cover is the newest.
pub fn albums(items: &[Item], parent: &Path) -> Vec<Album> {
    let mut found: Vec<Album> = Vec::new();
    let mut index: HashMap<PathBuf, usize> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        let Ok(rest) = item.path.strip_prefix(parent) else {
            continue;
        };
        let mut parts = rest.components();
        let (Some(first), Some(_)) = (parts.next(), parts.next()) else {
            continue; // directly in `parent`: not in an album
        };
        let album = parent.join(first);
        match index.get(&album) {
            Some(&at) => found[at].count += 1,
            None => {
                index.insert(album.clone(), found.len());
                found.push(Album {
                    path: album,
                    count: 1,
                    cover: i,
                });
            }
        }
    }
    found.sort_by_key(|a| {
        a.path
            .file_name()
            .unwrap_or(OsStr::new(""))
            .to_string_lossy()
            .to_lowercase()
    });
    found
}

/// A month of the timeline: `start..end` into the list it was made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Month {
    pub year: i16,
    pub month: i8,
    pub start: usize,
    pub end: usize,
}

/// Group `shown` (indices into `items`, newest first) into months in `tz`.
pub fn months(items: &[Item], shown: &[usize], tz: &TimeZone) -> Vec<Month> {
    let mut out: Vec<Month> = Vec::new();
    for (pos, &i) in shown.iter().enumerate() {
        let date = jiff::Timestamp::from_second(items[i].taken)
            .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
            .to_zoned(tz.clone())
            .date();
        match out.last_mut() {
            Some(m) if m.year == date.year() && m.month == date.month() => m.end = pos + 1,
            _ => out.push(Month {
                year: date.year(),
                month: date.month(),
                start: pos,
                end: pos + 1,
            }),
        }
    }
    out
}

#[cfg(all(test, unix))]
mod tests;
