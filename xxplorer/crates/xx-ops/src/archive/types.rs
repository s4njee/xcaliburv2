//! Archive jobs in plain data, for every system: what can be asked, and what is reported.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::Family;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    Zip,
    Tar,
    TarGzip,
    TarBzip2,
    TarXz,
    TarZstd,
    SevenZip,
}

const SUFFIXES: &[(&[u8], Format)] = &[
    (b".tar.gz", Format::TarGzip),
    (b".tar.bz2", Format::TarBzip2),
    (b".tar.xz", Format::TarXz),
    (b".tar.zst", Format::TarZstd),
    (b".tgz", Format::TarGzip),
    (b".tbz2", Format::TarBzip2),
    (b".tbz", Format::TarBzip2),
    (b".txz", Format::TarXz),
    (b".tzst", Format::TarZstd),
    (b".zip", Format::Zip),
    (b".tar", Format::Tar),
    (b".7z", Format::SevenZip),
];

impl Format {
    pub const WRITABLE: [Self; 6] = [
        Self::Zip,
        Self::TarGzip,
        Self::Tar,
        Self::TarBzip2,
        Self::TarXz,
        Self::TarZstd,
    ];

    pub fn from_path(path: &Path) -> Option<Self> {
        let (_, format) = archive_suffix(path.file_name()?)?;
        Some(format)
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::Tar => "tar",
            Self::TarGzip => "tar.gz",
            Self::TarBzip2 => "tar.bz2",
            Self::TarXz => "tar.xz",
            Self::TarZstd => "tar.zst",
            Self::SevenZip => "7z",
        }
    }
}

pub(super) fn archive_suffix(name: &OsStr) -> Option<(usize, Format)> {
    let lower = name.as_encoded_bytes().to_ascii_lowercase();
    SUFFIXES
        .iter()
        .find_map(|(suffix, format)| lower.ends_with(suffix).then_some((suffix.len(), *format)))
}

/// The name for an archive's output: its name without the archive suffix ("Holiday Photos"
/// for `Holiday Photos.tar.zst`, `x` for `x.part1.rar` and `x.7z.001`, `notes.txt` for
/// `notes.txt.zst`).
pub fn folder_name(path: &Path) -> OsString {
    let Some(name) = path.file_name() else {
        return "Archive".into();
    };
    read_suffix(name)
        .or_else(|| archive_suffix(name).map(|(length, _)| length))
        .and_then(|length| without_end(name, length))
        .unwrap_or_else(|| "Archive".into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Directory,
    File,
    Symlink,
    Hardlink,
    Special,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub kind: EntryKind,
    pub size: u64,
}

/// What a job reports while it runs. Extraction also reports each member and notes, for the
/// Extract dialog's console (plan-extract §4).
#[derive(Clone, Debug)]
pub enum Progress {
    Waiting,
    /// The archive was recognised.
    Opened {
        format: String,
        filters: Vec<String>,
        backend: String,
    },
    Planning {
        items: usize,
        bytes: u64,
    },
    /// Unpacked bytes written, of a known total.
    Transferring {
        done: u64,
        total: u64,
    },
    /// For archives whose unpacked size isn't known up front: compressed bytes read of the
    /// file's size, and unpacked bytes written so far.
    Reading {
        packed: u64,
        packed_total: u64,
        unpacked: u64,
    },
    Member {
        path: PathBuf,
        size: u64,
        outcome: MemberOutcome,
    },
    Note(String),
    Publishing,
    /// The output is in place, under this name (in the destination folder).
    Published {
        name: OsString,
    },
    /// The job stopped for a password: none was given, or `wrong` (sent by the job's host,
    /// before the error, so a dialog can ask for one and run again).
    NeedsPassword {
        wrong: bool,
    },
}

/// What happened to one member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemberOutcome {
    Written,
    Skipped(String),
    Warning(String),
    /// Damaged (Test Archive).
    Failed(String),
}

/// The result of Test Archive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TestSummary {
    pub members: u64,
    pub bytes: u64,
    pub damaged: Vec<PathBuf>,
}

#[derive(Clone, Debug)]
pub enum Action {
    Compress {
        sources: Vec<PathBuf>,
        format: Format,
        /// What happens to Mac-only metadata; [`MacMetadata::Leave`] off the Mac.
        mac: MacMetadata,
    },
    Extract {
        source: PathBuf,
        placement: Placement,
        /// Only these members (Extract Selected); empty for all. Journaled, so a resumed job
        /// extracts the same selection.
        only: Vec<PathBuf>,
    },
}

/// Where an extraction's output lands (plan-extract §5).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Placement {
    /// Exactly the requested name; fails if it exists.
    #[default]
    Exact,
    /// The requested name, or "name (2)", "name (3)"… if taken. Never merges or overwrites.
    Unique,
    /// Extract Here: an archive holding a single item publishes that item under its own
    /// name; anything else goes into a folder of the requested name. Both made unique.
    Smart,
}

impl Action {
    pub fn completed(&self) -> &'static str {
        match self {
            Self::Compress { .. } => "Created archive",
            Self::Extract { .. } => "Extracted archive",
        }
    }
}

/// How to open an archive for reading. Lives in memory only: a password is never journaled.
#[derive(Clone, Debug, Default)]
pub struct ReadOptions {
    pub password: Option<Vec<u8>>,
    /// Character set of zip names stored without the UTF-8 flag (plan-extract §7.3).
    pub zip_charset: Option<String>,
    /// Stop once this much has been written (archive-bomb guard). Default: 1000× the
    /// archive's size, and at least 1 GiB.
    pub expansion_limit: Option<u64>,
    /// Don't use 7-Zip or unrar for what libarchive can't read (setting
    /// `external_tools = "never"`).
    pub no_external: bool,
    /// Extract only these members and what's inside them (the archive browser's Extract
    /// Selected); empty for all. Paths as listed, relative, keeping their folders.
    pub only: Vec<PathBuf>,
    /// Publish the good members when some fail their checksum (setting `publish_damaged`,
    /// plan-extract §6). Only where each member has its own checksum and reading can go on
    /// (zip, 7z, RAR); a broken compressed stream still publishes nothing.
    pub publish_damaged: bool,
}

/// A quick look at an archive for the Extract To… dialog: what it is, and whether it needs a
/// password.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Probe {
    pub family: Family,
    /// Format name as libarchive gives it ("ZIP 2.0 (deflation)", "7-Zip").
    pub format: String,
    pub encrypted: bool,
}

/// Formats only 7-Zip reads here (EXT-FMT, plan-extract §12.3): Mac disk images, SquashFS
/// images and AppImages (a program with a SquashFS image after it).
const SEVEN_ZIP_SUFFIXES: &[&[u8]] = &[b".dmg", b".squashfs", b".sqfs", b".appimage"];

/// Programs that may carry an archive: a self-extracting `.exe` and an AppImage. Extract Here
/// isn't offered at the menu's top level for them, and a plain program is refused.
const PROGRAM_SUFFIXES: &[&[u8]] = &[b".exe", b".appimage"];

pub(super) fn has_suffix(path: &Path, suffixes: &[&[u8]]) -> bool {
    path.file_name().is_some_and(|n| {
        let lower = n.as_encoded_bytes().to_ascii_lowercase();
        suffixes
            .iter()
            .any(|s| lower.ends_with(s) && lower.len() > s.len())
    })
}

/// Whether `path` is one of the formats only 7-Zip reads, which skip libarchive.
pub fn seven_zip_only(path: &Path) -> bool {
    has_suffix(path, SEVEN_ZIP_SUFFIXES)
}

/// Whether `path` names a program that may carry an archive (`.exe`, `.AppImage`).
pub fn is_program_name(path: &Path) -> bool {
    has_suffix(path, PROGRAM_SUFFIXES)
}

/// Suffixes of every format libarchive reads, longest first, for naming the output.
const READ_SUFFIXES: &[&[u8]] = &[
    b".tar.gz",
    b".tar.bz2",
    b".tar.xz",
    b".tar.zst",
    b".tar.lz4",
    b".tar.lzma",
    b".tar.lz",
    b".tar.z",
    b".tgz",
    b".tbz2",
    b".tbz",
    b".txz",
    b".tzst",
    b".tlz",
    b".taz",
    b".zip",
    b".zipx",
    b".cbz",
    b".jar",
    b".war",
    b".apk",
    b".xpi",
    b".7z",
    b".cb7",
    b".rar",
    b".cbr",
    b".tar",
    b".cpio",
    b".iso",
    b".cab",
    b".lzh",
    b".lha",
    b".xar",
    b".pkg",
    b".mpkg",
    b".xip",
    b".deb",
    b".rpm",
    b".a",
    b".gz",
    b".bz2",
    b".xz",
    b".zst",
    b".lz4",
    b".lzma",
    b".lz",
    b".z",
];

/// Length of the archive suffix of `name`, if any (`.part1.rar` and `.7z.001` included).
pub(super) fn read_suffix(name: &OsStr) -> Option<usize> {
    let lower = name.as_encoded_bytes().to_ascii_lowercase();
    // Split sets: x.7z.001, x.zip.001, x.part01.rar.
    if let Some(dot) = lower.iter().rposition(|&b| b == b'.') {
        let tail = &lower[dot + 1..];
        if tail.len() == 3 && tail.iter().all(u8::is_ascii_digit) {
            let stem = &lower[..dot];
            if let Some(inner) = READ_SUFFIXES.iter().find(|s| stem.ends_with(s)) {
                return Some(lower.len() - dot + inner.len());
            }
        }
    }
    if lower.ends_with(b".rar")
        && let Some(p) = find_part(&lower[..lower.len() - 4])
    {
        return Some(lower.len() - p);
    }
    // Old RAR volumes (x.r00…) and zip volumes (x.z01…), opened as their set.
    if lower.len() > 4
        && lower[lower.len() - 4] == b'.'
        && matches!(lower[lower.len() - 3], b'r' | b'z')
        && lower[lower.len() - 2..].iter().all(u8::is_ascii_digit)
    {
        return Some(4);
    }
    // Apple Archive, which only macOS's `aa` reads (MAC-Z4).
    let apple: &[&[u8]] = if cfg!(target_os = "macos") {
        &[b".aar", b".yaa"]
    } else {
        &[]
    };
    READ_SUFFIXES
        .iter()
        .chain(apple)
        .chain(SEVEN_ZIP_SUFFIXES)
        .chain(PROGRAM_SUFFIXES)
        .find(|s| lower.ends_with(s) && lower.len() > s.len())
        .map(|s| s.len())
}

pub struct PendingArchive {
    pub journal: PathBuf,
    pub output: PathBuf,
    pub completed: &'static str,
}

/// What compressing does with Mac-only metadata (MAC-Z2). Linux always uses [`Self::Leave`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MacMetadata {
    /// Write the files as they are and nothing else: no attributes, but `.DS_Store` and any
    /// `._` file on disk go in like other files.
    #[default]
    Leave,
    /// Keep each item's attributes, Finder info and resource fork in `__MACOSX`, as Finder's
    /// Compress does. Only for zip.
    Keep,
    /// For other systems: leave out `.DS_Store` and AppleDouble `._` files, and write no
    /// attributes.
    Clean,
}

/// `name` without its last `length` bytes, which are ASCII; None if nothing is left.
fn without_end(name: &OsStr, length: usize) -> Option<OsString> {
    #[cfg(unix)]
    use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
    #[cfg(windows)]
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    #[cfg(unix)]
    let units = name.as_bytes();
    #[cfg(windows)]
    let units = &name.encode_wide().collect::<Vec<_>>()[..];
    let stem = units
        .get(..units.len().saturating_sub(length))
        .filter(|stem| !stem.is_empty())?;
    #[cfg(unix)]
    return Some(OsString::from_vec(stem.to_vec()));
    #[cfg(windows)]
    Some(OsString::from_wide(stem))
}

/// Where a `.partN` (before `.rar`) starts in `stem`.
fn find_part(stem: &[u8]) -> Option<usize> {
    let dot = stem.iter().rposition(|&b| b == b'.')?;
    let tail = &stem[dot + 1..];
    (tail.starts_with(b"part") && tail.len() > 4 && tail[4..].iter().all(u8::is_ascii_digit))
        .then_some(dot)
}
