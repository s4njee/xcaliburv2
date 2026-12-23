//! Read archives without mounting them and publish output through anchored, no-replace renames.

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::JobControl;
use crate::control::Reservation;
use crate::tree::{self, Bytes, Dir, Kind, PinnedDir, Stamp, component};

mod job;
mod mac;
pub(crate) use job::is_archive_journal;
pub use job::{ArchiveJob, PendingArchive, pending_archives};
pub use mac::MacMetadata;

const CHUNK: usize = 128 * 1024;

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

fn archive_suffix(name: &OsStr) -> Option<(usize, Format)> {
    let lower = name.as_bytes().to_ascii_lowercase();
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
    let bytes = name.as_bytes();
    read_suffix(name)
        .or_else(|| archive_suffix(name).map(|(length, _)| length))
        .and_then(|length| {
            bytes
                .get(..bytes.len().saturating_sub(length))
                .filter(|stem| !stem.is_empty())
        })
        .map_or_else(
            || "Archive".into(),
            |stem| OsStr::from_bytes(stem).to_owned(),
        )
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

struct Member {
    entry: Entry,
    mode: Option<u32>,
    target: Option<PathBuf>,
}

impl Member {
    fn new(path: &[u8], kind: EntryKind, size: u64, mode: Option<u32>) -> anyhow::Result<Self> {
        Ok(Self {
            entry: Entry {
                path: normalized_path(path)?,
                kind,
                size,
            },
            mode,
            target: None,
        })
    }
}

fn normalized_path(bytes: &[u8]) -> anyhow::Result<PathBuf> {
    ensure!(bytes.len() < 4096, "Archive member path is too long");
    ensure!(!bytes.contains(&0), "Archive path contains a NUL byte");
    let path = Path::new(OsStr::from_bytes(bytes));
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => clean.push(name),
            Component::CurDir => {}
            _ => bail!("Archive path leaves the output folder: {}", path.display()),
        }
    }
    ensure!(
        clean.components().count() <= 128,
        "Archive folders are nested too deeply"
    );
    Ok(clean)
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

impl Progress {
    /// The event for an error that a password would fix, if `error` is one.
    pub fn for_password(error: &anyhow::Error) -> Option<Progress> {
        match reader_error(error)? {
            xx_archive::Error::PasswordRequired => Some(Progress::NeedsPassword { wrong: false }),
            xx_archive::Error::WrongPassword => Some(Progress::NeedsPassword { wrong: true }),
            _ => None,
        }
    }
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

/// Test Archive (plan-extract §4.3): decode every member and check it (CRCs where the format
/// has them), writing nothing. A damaged member is reported and testing goes on when the
/// format allows; otherwise the error ends the test.
pub fn test(
    archive: &Path,
    options: &ReadOptions,
    control: &JobControl,
    mut report: impl FnMut(Progress) -> io::Result<()>,
) -> anyhow::Result<TestSummary> {
    let source = Source::resolve(archive)?;
    let mut file = source.file()?;
    let packed_total = source.packed_total(&file)?;
    let mut reader = source.reader(&mut file, options)?;
    let mut summary = TestSummary::default();
    let mut buffer = vec![0; CHUNK];
    let mut opened = false;
    loop {
        control.check()?;
        let header = match reader.next_header() {
            Ok(Some(h)) => h,
            Ok(None) => break,
            Err(e) if summary.members > 0 && !summary.damaged.is_empty() => {
                // A damaged member often leaves the stream unreadable past it.
                report(Progress::Note(format!("error: {e}")))?;
                break;
            }
            Err(e) => return Err(e.into()),
        };
        if !opened {
            let f = reader.format();
            report(Progress::Opened {
                format: f.name,
                filters: f.filters,
                backend: xx_archive::version(),
            })?;
            opened = true;
        }
        let path = PathBuf::from(OsString::from_vec(header.path.clone()));
        summary.members += 1;
        let mut size = 0u64;
        let outcome = loop {
            control.check()?;
            match reader.read(&mut buffer) {
                Ok(0) => break MemberOutcome::Written,
                Ok(n) => size += n as u64,
                Err(
                    e @ (xx_archive::Error::PasswordRequired | xx_archive::Error::WrongPassword),
                ) => {
                    return Err(e.into());
                }
                Err(e) => break MemberOutcome::Failed(e.to_string()),
            }
        };
        summary.bytes += size;
        if matches!(outcome, MemberOutcome::Failed(_)) {
            summary.damaged.push(path.clone());
        }
        report(Progress::Member {
            path,
            size,
            outcome,
        })?;
        report(Progress::Reading {
            packed: reader.packed_position(),
            packed_total,
            unpacked: summary.bytes,
        })?;
    }
    if reader.format().filters.iter().any(|f| f == "gzip")
        && let Err(e) = verify_gzip(&mut file, control)
    {
        let name = archive.file_name().map(PathBuf::from).unwrap_or_default();
        summary.damaged.push(name.clone());
        report(Progress::Member {
            path: name,
            size: 0,
            outcome: MemberOutcome::Failed(format!("{e:#}")),
        })?;
    }
    source.unchanged()?;
    Ok(summary)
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

/// `name`, or the first of "name (2)", "name (3)"… not taken in `dir`. The number goes before
/// a file's extension ("notes (2).txt").
fn unique_name(dir: &Dir, name: &OsStr) -> io::Result<OsString> {
    if dir.stamp(name)?.is_none() {
        return Ok(name.to_owned());
    }
    let bytes = name.as_bytes();
    let (stem, ext) = match bytes.iter().rposition(|&b| b == b'.') {
        Some(dot) if dot > 0 => (&bytes[..dot], &bytes[dot..]),
        _ => (bytes, &b""[..]),
    };
    for n in 2..10_000 {
        let mut candidate = stem.to_vec();
        candidate.extend_from_slice(format!(" ({n})").as_bytes());
        candidate.extend_from_slice(ext);
        let candidate = OsString::from_vec(candidate);
        if dir.stamp(&candidate)?.is_none() {
            return Ok(candidate);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "No free name for the output",
    ))
}

impl Action {
    pub fn completed(&self) -> &'static str {
        match self {
            Self::Compress { .. } => "Created archive",
            Self::Extract { .. } => "Extracted archive",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Source {
    parent: PinnedDir,
    name: Bytes,
    stamp: Stamp,
}

impl Source {
    fn resolve(path: &Path) -> anyhow::Result<Self> {
        let parent = PinnedDir::resolve(path.parent().context("Missing source folder")?)?;
        let name = path
            .file_name()
            .context("Missing source filename")?
            .to_owned();
        let stamp = parent
            .open()?
            .stamp(&name)?
            .context("Source no longer exists")?;
        Ok(Self {
            parent,
            name: Bytes(name.into()),
            stamp,
        })
    }

    fn file(&self) -> anyhow::Result<File> {
        ensure!(
            self.stamp.kind == Kind::Regular,
            "Expected a regular archive file"
        );
        let file = self.parent.open()?.open_file(component(&self.name.0)?)?;
        ensure!(
            Stamp::of(&file.metadata()?)? == self.stamp,
            "Archive changed before it was opened"
        );
        Ok(file)
    }

    fn unchanged(&self) -> anyhow::Result<()> {
        ensure!(
            self.parent.open()?.stamp(component(&self.name.0)?)? == Some(self.stamp),
            "Source changed while reading the archive"
        );
        Ok(())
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

impl ReadOptions {
    /// Whether the member at `path` is to be extracted.
    pub fn wanted(&self, path: &Path) -> bool {
        let chosen = |path: &Path| self.only.iter().any(|o| path.starts_with(o));
        self.only.is_empty()
            || chosen(path)
            // A chosen item's Mac metadata comes with it, to be folded back (MAC-Z2).
            || (cfg!(target_os = "macos") && mac::described_by(path).is_some_and(|i| chosen(&i)))
    }

    /// Whether `path` is a folder holding something wanted (created for it, not for itself).
    fn holds_wanted(&self, path: &Path) -> bool {
        self.only.iter().any(|o| o.starts_with(path))
    }

    fn open(&self) -> xx_archive::OpenOptions {
        xx_archive::OpenOptions {
            password: self.password.clone(),
            zip_charset: self.zip_charset.clone(),
        }
    }
}

/// The reading error behind `error`, if it came from the archive reader: a password is needed,
/// it was wrong, the format needs the external fallback, or the archive is damaged.
pub fn reader_error(error: &anyhow::Error) -> Option<&xx_archive::Error> {
    error.chain().find_map(|cause| {
        cause.downcast_ref::<xx_archive::Error>().or_else(|| {
            cause
                .downcast_ref::<io::Error>()
                .and_then(|e| e.get_ref())
                .and_then(|inner| inner.downcast_ref::<xx_archive::Error>())
        })
    })
}

fn open_reader(file: &mut File, options: &ReadOptions) -> anyhow::Result<xx_archive::Reader> {
    use std::os::fd::AsRawFd;
    file.rewind()?;
    Ok(xx_archive::Reader::open_fd(
        file.as_raw_fd(),
        &options.open(),
    )?)
}

impl Source {
    fn path(&self) -> PathBuf {
        self.parent.path.0.join(&self.name.0)
    }

    /// The split set this source belongs to, if it's a volume (plan-extract §7.2).
    fn volumes(&self) -> anyhow::Result<Option<xx_archive::volumes::Volumes>> {
        Ok(xx_archive::volumes::discover(&self.path())?.filter(|v| v.paths.len() > 1))
    }

    /// A reader over the whole set when this is a volume, else over the pinned file.
    fn reader(&self, file: &mut File, options: &ReadOptions) -> anyhow::Result<xx_archive::Reader> {
        match self.volumes()? {
            Some(set) => Ok(xx_archive::Reader::open_volumes(
                &set.paths,
                &options.open(),
            )?),
            None => open_reader(file, options),
        }
    }

    /// The set's total size (or the file's), for progress on streams.
    fn packed_total(&self, file: &File) -> anyhow::Result<u64> {
        Ok(match self.volumes()? {
            Some(set) => set
                .paths
                .iter()
                .map(|p| fs::metadata(p).map_or(0, |m| m.len()))
                .sum(),
            None => file.metadata()?.len(),
        })
    }
}

fn member_of(header: &xx_archive::Header) -> anyhow::Result<Member> {
    let kind = match header.kind {
        xx_archive::Kind::File => EntryKind::File,
        xx_archive::Kind::Dir => EntryKind::Directory,
        xx_archive::Kind::Symlink => EntryKind::Symlink,
        xx_archive::Kind::Hardlink => EntryKind::Hardlink,
        xx_archive::Kind::Special => EntryKind::Special,
    };
    let mut member = Member::new(
        &header.path,
        kind,
        header.size.unwrap_or(0),
        Some(header.perm),
    )?;
    member.target = header
        .link
        .as_ref()
        .map(|t| PathBuf::from(OsString::from_vec(t.clone())));
    Ok(member)
}

/// Members seen so far, with the checks that keep the output well formed: no member twice, no
/// folder overlapping a file.
#[derive(Default)]
struct Catalog {
    entries: BTreeMap<PathBuf, Entry>,
    bytes: u64,
}

impl Catalog {
    /// Add a member; `Ok(false)` for the archive's own root ("" or "."), which is skipped.
    fn add(&mut self, entry: &Entry) -> anyhow::Result<bool> {
        if entry.path.as_os_str().is_empty() {
            ensure!(
                entry.kind == EntryKind::Directory,
                "Archive member is missing a filename"
            );
            return Ok(false);
        }
        for parent in entry
            .path
            .ancestors()
            .skip(1)
            .take_while(|path| !path.as_os_str().is_empty())
        {
            let parent = self
                .entries
                .entry(parent.to_owned())
                .or_insert_with(|| Entry {
                    path: parent.to_owned(),
                    kind: EntryKind::Directory,
                    size: 0,
                });
            ensure!(
                parent.kind == EntryKind::Directory,
                "Archive folder overlaps a non-directory entry"
            );
        }
        if let Some(previous) = self.entries.get(&entry.path) {
            ensure!(
                previous.kind == EntryKind::Directory && entry.kind == EntryKind::Directory,
                "Archive contains more than one entry named {}",
                entry.path.display()
            );
        }
        if entry.kind == EntryKind::File {
            self.bytes = self
                .bytes
                .checked_add(entry.size)
                .context("Archive is too large to address")?;
        }
        self.entries.insert(entry.path.clone(), entry.clone());
        Ok(true)
    }
}

/// List an archive's members without extracting (headers only; data is skipped).
fn catalog(
    source: &Source,
    file: &mut File,
    options: &ReadOptions,
    control: &JobControl,
    mut report: impl FnMut(Progress) -> io::Result<()>,
) -> anyhow::Result<(Catalog, xx_archive::FormatInfo)> {
    let mut reader = source.reader(file, options)?;
    let mut catalog = Catalog::default();
    while let Some(header) = reader.next_header()? {
        control.check()?;
        let member = member_of(&header)?;
        if catalog.add(&member.entry)? {
            report(Progress::Planning {
                items: catalog.entries.len(),
                bytes: catalog.bytes,
            })?;
        }
        reader.skip()?;
    }
    Ok((catalog, reader.format()))
}

pub fn list(path: &Path, control: &JobControl) -> anyhow::Result<Vec<Entry>> {
    list_with(path, &ReadOptions::default(), control)
}

/// [`list`], with a password or zip charset.
pub fn list_with(
    path: &Path,
    options: &ReadOptions,
    control: &JobControl,
) -> anyhow::Result<Vec<Entry>> {
    let source = Source::resolve(path)?;
    let mut file = source.file()?;
    let (catalog, _) = catalog(&source, &mut file, options, control, |_| Ok(()))?;
    source.unchanged()?;
    Ok(catalog.entries.into_values().collect())
}

pub use xx_archive::Family;

/// Whether 7-Zip is installed (looked up once).
pub fn seven_zip_installed() -> bool {
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FOUND.get_or_init(|| xx_archive::external::Tool::seven_zip().is_some())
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

/// Read the first few headers (at most 64) to see the format and any encryption. A 7z with
/// encrypted headers counts as encrypted.
pub fn probe(path: &Path) -> anyhow::Result<Probe> {
    // Read by 7-Zip alone (EXT-FMT): its type, without a password check.
    if seven_zip_only(path) {
        let kind = (xx_archive::external::Tool::seven_zip())
            .and_then(|tool| tool.archive_type(path))
            .unwrap_or_else(|| "Disk image".into());
        return Ok(Probe {
            family: Family::Other,
            format: format!("{kind} (read by 7-Zip)"),
            encrypted: false,
        });
    }
    let source = Source::resolve(path)?;
    let mut file = source.file()?;
    let mut reader = source.reader(&mut file, &ReadOptions::default())?;
    let mut encrypted = false;
    for _ in 0..64 {
        match reader.next_header() {
            Ok(Some(h)) => encrypted |= h.encrypted,
            Ok(None) => break,
            Err(xx_archive::Error::PasswordRequired | xx_archive::Error::WrongPassword) => {
                encrypted = true;
                break;
            }
            Err(xx_archive::Error::Unsupported(m)) => {
                encrypted |= m.to_lowercase().contains("encrypt");
                break;
            }
            Err(e) => return Err(e.into()),
        }
        if encrypted {
            break;
        }
    }
    encrypted |= reader.has_encrypted() == Some(true);
    let format = reader.format();
    Ok(Probe {
        family: format.family(),
        format: format.name,
        encrypted,
    })
}

/// Whether `path`'s name looks like an archive or compressed file xxplorer can extract
/// (plan-extract §3.1). Content decides in the end; this gates menu items.
pub fn is_extractable_name(path: &Path) -> bool {
    path.file_name().is_some_and(|n| read_suffix(n).is_some())
        && (!needs_seven_zip_name(path) || seven_zip_installed())
}

/// Formats only 7-Zip reads here (EXT-FMT, plan-extract §12.3): Mac disk images, SquashFS
/// images and AppImages (a program with a SquashFS image after it).
const SEVEN_ZIP_SUFFIXES: &[&[u8]] = &[b".dmg", b".squashfs", b".sqfs", b".appimage"];

/// Programs that may carry an archive: a self-extracting `.exe` and an AppImage. Extract Here
/// isn't offered at the menu's top level for them, and a plain program is refused.
const PROGRAM_SUFFIXES: &[&[u8]] = &[b".exe", b".appimage"];

fn has_suffix(path: &Path, suffixes: &[&[u8]]) -> bool {
    path.file_name().is_some_and(|n| {
        let lower = n.as_bytes().to_ascii_lowercase();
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

/// Offered for extraction only with 7-Zip installed: libarchive reads a self-extracting zip
/// or 7z, but not an installer's NSIS data, a disk image or SquashFS.
fn needs_seven_zip_name(path: &Path) -> bool {
    seven_zip_only(path) || is_program_name(path)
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
fn read_suffix(name: &OsStr) -> Option<usize> {
    let lower = name.as_bytes().to_ascii_lowercase();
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

/// Where a `.partN` (before `.rar`) starts in `stem`.
fn find_part(stem: &[u8]) -> Option<usize> {
    let dot = stem.iter().rposition(|&b| b == b'.')?;
    let tail = &stem[dot + 1..];
    (tail.starts_with(b"part") && tail.len() > 4 && tail[4..].iter().all(u8::is_ascii_digit))
        .then_some(dot)
}

fn archive_location(path: &Path, require_free: bool) -> anyhow::Result<(PinnedDir, OsString)> {
    let parent = PinnedDir::resolve(
        path.parent()
            .context("Missing archive destination folder")?,
    )?;
    let name = path
        .file_name()
        .context("Missing archive destination name")?
        .to_owned();
    component(Path::new(&name))?;
    if require_free {
        require_free_name(&parent.open()?, &name)?;
    }
    Ok((parent, name))
}

fn require_free_name(dir: &Dir, name: &OsStr) -> io::Result<()> {
    if dir.stamp(name)?.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Destination already exists",
        ));
    }
    Ok(())
}

struct Stage {
    parent: PinnedDir,
    directory: Dir,
    temp: tempfile::TempDir,
}

impl Stage {
    fn new(parent: PinnedDir) -> anyhow::Result<Self> {
        let dir = parent.open()?;
        let temp = tempfile::Builder::new()
            .prefix(".xxpart-archive-")
            .tempdir_in(&parent.path.0)?;
        let directory = dir.open(temp.path().file_name().context("Missing stage name")?)?;
        let local = fs::symlink_metadata(temp.path())?;
        let opened = directory.metadata()?;
        ensure!(
            (local.dev(), local.ino()) == (opened.dev(), opened.ino()),
            "Archive stage changed"
        );
        Ok(Self {
            parent,
            directory,
            temp,
        })
    }

    /// Publish the staged `item` under `name` (or as `placement` decides), returning the name
    /// it got.
    fn publish(
        self,
        name: &OsStr,
        placement: Placement,
        control: &JobControl,
        job: Option<&mut ArchiveJob>,
    ) -> anyhow::Result<OsString> {
        control.check()?;
        let target = self.parent.open()?;
        let item = OsStr::new("item");
        let mut desired = name.to_owned();
        if placement == Placement::Smart
            && let Some(only) = self.single_child()?
        {
            // Lift the one item up: stage/item/<only> becomes stage/item.
            let lifted = OsStr::new("item-only");
            let folder = self.directory.open(item)?;
            folder.rename(&only, &self.directory, lifted)?;
            self.directory.remove_empty(item)?;
            self.directory.rename(lifted, &self.directory, item)?;
            desired = only;
        }
        let name = match placement {
            Placement::Exact => desired,
            Placement::Unique | Placement::Smart => unique_name(&target, &desired)?,
        };
        self.directory.sync()?;
        if let Some(job) = job {
            job.ready(&self.directory, control, &name)?;
            let _ = self.temp.keep();
            control.check()?;
            self.directory.rename(item, &target, &name)?;
            self.directory.sync()?;
            ensure!(
                job.reconcile(&target, false, control)?,
                "Published archive output changed"
            );
        } else {
            self.directory.rename(item, &target, &name)?;
            self.directory.sync()?;
            self.temp.close()?;
            target.sync()?;
        }
        Ok(name)
    }

    /// The staged folder's only entry, if it has exactly one.
    fn single_child(&self) -> anyhow::Result<Option<OsString>> {
        let item = OsStr::new("item");
        if self.directory.stamp(item)?.map(|s| s.kind) != Some(Kind::Directory) {
            return Ok(None);
        }
        let mut names = self.directory.open(item)?.names()?;
        Ok((names.len() == 1).then(|| names.remove(0)))
    }
}

fn parent_at(root: &Dir, path: &Path) -> anyhow::Result<Dir> {
    let mut directory = root.open(OsStr::new("."))?;
    for part in path
        .parent()
        .context("Missing archive member parent")?
        .iter()
    {
        directory = directory.open(part)?;
    }
    Ok(directory)
}

fn safe_symlink(path: &Path, links: &BTreeMap<PathBuf, PathBuf>) -> anyhow::Result<()> {
    fn expand(
        target: &Path,
        resolved: &mut PathBuf,
        links: &BTreeMap<PathBuf, PathBuf>,
        hops: &mut u8,
    ) -> anyhow::Result<()> {
        ensure!(
            !target.as_os_str().is_empty() && !target.as_os_str().as_bytes().contains(&0),
            "Invalid archive link"
        );
        for part in target.components() {
            match part {
                Component::Normal(name) => {
                    resolved.push(name);
                    if let Some(next) = links.get(resolved) {
                        ensure!(
                            *hops < 40,
                            "Archive contains a chain of symbolic links that cannot be resolved"
                        );
                        *hops += 1;
                        resolved.pop();
                        expand(next, resolved, links, hops)?;
                    }
                }
                Component::CurDir => {}
                Component::ParentDir if resolved.pop() => {}
                _ => bail!("Archive link leaves the output folder"),
            }
        }
        Ok(())
    }
    expand(
        &links[path],
        &mut path.parent().unwrap_or(Path::new("")).to_owned(),
        links,
        &mut 0,
    )
    .with_context(|| format!("Checking archive link {}", path.display()))
}

fn copy_member(
    from: &mut dyn Read,
    to: &mut impl Write,
    expected: u64,
    mut progress: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    let mut remaining = expected;
    let mut buffer = vec![0; CHUNK];
    while remaining != 0 {
        progress(0)?;
        let chunk = &mut buffer[..remaining.min(CHUNK as u64) as usize];
        let n = from.read(chunk)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Archive member ended early",
            ));
        }
        to.write_all(&chunk[..n])?;
        remaining -= n as u64;
        progress(n as u64)?;
    }
    if from.read(&mut buffer[..1])? != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Archive member exceeded its declared size",
        ));
    }
    Ok(())
}

/// Extract into a new directory. The requested name is published only after all members
/// have been validated, written, and synced.
pub fn extract(
    archive: &Path,
    output: &Path,
    control: &JobControl,
    report: impl FnMut(Progress) -> io::Result<()>,
) -> anyhow::Result<()> {
    extract_with(archive, output, &ReadOptions::default(), control, report)
}

/// [`extract`], with a password or zip charset.
pub fn extract_with(
    archive: &Path,
    output: &Path,
    options: &ReadOptions,
    control: &JobControl,
    report: impl FnMut(Progress) -> io::Result<()>,
) -> anyhow::Result<()> {
    extract_placed(archive, output, Placement::Exact, options, control, report).map(|_| ())
}

/// Extract `archive` next to `output`'s name as `placement` decides; returns the path it was
/// published at.
pub fn extract_placed(
    archive: &Path,
    output: &Path,
    placement: Placement,
    options: &ReadOptions,
    control: &JobControl,
    report: impl FnMut(Progress) -> io::Result<()>,
) -> anyhow::Result<PathBuf> {
    let source = Source::resolve(archive)?;
    let (destination, name) = archive_location(output, placement == Placement::Exact)?;
    let folder = destination.path.0.clone();
    let published = extract_impl(
        source,
        destination,
        name,
        placement,
        options,
        control,
        report,
        None,
    )?;
    Ok(folder.join(published))
}

/// Why libarchive can't extract this archive, if it can't: an encrypted 7z, Deflate64 zip
/// members… Found by reading the start of the first member with data, before anything is
/// staged; in a zip, where each member has its own method, the start of every member (7-Zip
/// stores small files even with `-mm=Deflate64`). A password it needs (but can decrypt) isn't a
/// reason: the normal path asks for it. If that password is wrong and the archive needs 7-Zip
/// too, the password is what the user hears about.
fn needs_external(
    source: &Source,
    file: &mut File,
    options: &ReadOptions,
    every_member: bool,
) -> anyhow::Result<Option<String>> {
    let mut reader = match source.reader(file, options) {
        Ok(r) => r,
        Err(e) => {
            return match reader_error(&e) {
                Some(xx_archive::Error::Unsupported(m)) => Ok(Some(m.clone())),
                _ => Err(e),
            };
        }
    };
    let mut buffer = [0; 512];
    let mut wrong = false;
    loop {
        let header = match reader.next_header() {
            Ok(Some(h)) => h,
            Ok(None) => return Ok(None),
            Err(xx_archive::Error::Unsupported(_)) if wrong => {
                return Err(xx_archive::Error::WrongPassword.into());
            }
            Err(xx_archive::Error::Unsupported(m)) => return Ok(Some(m)),
            Err(_) => return Ok(None),
        };
        if header.kind != xx_archive::Kind::File || header.size == Some(0) {
            continue;
        }
        match reader.read(&mut buffer) {
            Err(xx_archive::Error::Unsupported(m)) => return Ok(Some(m)),
            Ok(_) if every_member => {}
            Err(xx_archive::Error::WrongPassword) if every_member => wrong = true,
            _ => return Ok(None),
        }
    }
}

/// Remove what Extract Selected didn't ask for from a tree an external tool wrote in full.
fn prune_unwanted(root: &Path, rel: &Path, options: &ReadOptions) -> anyhow::Result<()> {
    for entry in fs::read_dir(root.join(rel))? {
        let entry = entry?;
        let path = rel.join(entry.file_name());
        if options.wanted(&path) {
            continue;
        }
        let is_dir = entry.file_type()?.is_dir();
        if is_dir && options.holds_wanted(&path) {
            prune_unwanted(root, &path, options)?;
        } else if is_dir {
            fs::remove_dir_all(root.join(&path))?;
        } else {
            fs::remove_file(root.join(&path))?;
        }
    }
    Ok(())
}

/// Make a tree an external tool wrote safe to publish, as the in-process path is: links that
/// leave the output and special files are removed (reported as skipped), setuid/setgid/sticky
/// bits are stripped, and the total size is held to the expansion limit.
/// Returns the bytes in regular files.
fn validate_staged(
    root: &Path,
    limit: u64,
    report: &mut impl FnMut(Progress) -> io::Result<()>,
) -> anyhow::Result<u64> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    let mut links = BTreeMap::new();
    let mut total = 0u64;
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        for entry in fs::read_dir(root.join(&rel))? {
            let entry = entry?;
            let relative = rel.join(entry.file_name());
            let full = root.join(&relative);
            let meta = fs::symlink_metadata(&full)?;
            let ft = meta.file_type();
            if ft.is_dir() {
                stack.push(relative);
            } else if ft.is_symlink() {
                links.insert(relative, fs::read_link(&full)?);
            } else if ft.is_file() {
                total += meta.len();
                ensure!(
                    total <= limit,
                    "This archive expands far beyond its size; stopped as a safety measure"
                );
                if meta.mode() & 0o7000 != 0 {
                    fs::set_permissions(&full, fs::Permissions::from_mode(meta.mode() & 0o777))?;
                    report(Progress::Member {
                        path: relative,
                        size: meta.len(),
                        outcome: MemberOutcome::Warning("setuid/setgid/sticky bits removed".into()),
                    })?;
                }
            } else if ft.is_fifo() || ft.is_socket() || ft.is_block_device() || ft.is_char_device()
            {
                fs::remove_file(&full)?;
                report(Progress::Member {
                    path: relative,
                    size: 0,
                    outcome: MemberOutcome::Skipped("a device, pipe or socket".into()),
                })?;
            }
        }
    }
    for path in links.keys().cloned().collect::<Vec<_>>() {
        if let Err(e) = safe_symlink(&path, &links) {
            fs::remove_file(root.join(&path))?;
            report(Progress::Member {
                path,
                size: 0,
                outcome: MemberOutcome::Skipped(format!("{e:#}")),
            })?;
        }
    }
    Ok(total)
}

/// Check a gzip stream's CRC32 and length trailers with an independent decoder. libarchive
/// doesn't verify them, so damage inside stored (incompressible) data would otherwise pass
/// unnoticed (found in E3; bzip2, xz, zstd and lzip are verified by libarchive's own decoders).
fn verify_gzip(file: &mut File, control: &JobControl) -> anyhow::Result<()> {
    file.rewind()?;
    let mut decoder = flate2::read::MultiGzDecoder::new(io::BufReader::new(&mut *file));
    let mut buffer = vec![0; CHUNK];
    loop {
        control.check()?;
        match decoder.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(e) => {
                return Err(io::Error::other(xx_archive::Error::Corrupt(format!(
                    "the gzip checksum doesn't match ({e})"
                )))
                .into());
            }
        }
    }
}

/// Past this much written, an archive expanding more than [`MAX_RATIO`] times its size stops
/// (plan-extract §6: archive bombs).
const BOMB_FLOOR: u64 = 1 << 30;
const MAX_RATIO: u64 = 1000;

/// A member's data as `Read`, with reader errors carried inside `io::Error` (so
/// [`reader_error`] finds them) and cancellation checked on every read.
struct MemberData<'a> {
    reader: &'a mut xx_archive::Reader,
    control: &'a JobControl,
}

impl Read for MemberData<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.control.check()?;
        self.reader.read(buf).map_err(io::Error::other)
    }
}

/// Copy to the end of the member, for formats that don't declare sizes; `limit` caps it.
fn copy_unsized(
    from: &mut dyn Read,
    to: &mut impl Write,
    limit: u64,
    mut progress: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<u64> {
    let mut buffer = vec![0; CHUNK];
    let mut total = 0u64;
    loop {
        let n = from.read(&mut buffer)?;
        if n == 0 {
            return Ok(total);
        }
        total += n as u64;
        if total > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "This archive expands far beyond its size; stopped as a safety measure",
            ));
        }
        to.write_all(&buffer[..n])?;
        progress(n as u64)?;
    }
}

/// Create the folders above `path` in `root` as needed, and return the innermost.
fn make_parents(root: &Dir, path: &Path) -> anyhow::Result<Dir> {
    let mut directory = root.open(OsStr::new("."))?;
    for part in path
        .parent()
        .context("Missing archive member parent")?
        .iter()
    {
        directory = match directory.open(part) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                directory.mkdir(part, 0o755)?;
                directory.open(part)?
            }
            Err(e) => return Err(e.into()),
        };
    }
    Ok(directory)
}

/// Extract with 7-Zip (or unrar) into staging, validate, publish (plan-extract §3.3).
#[allow(clippy::too_many_arguments)]
fn extract_external(
    source: &Source,
    destination: PinnedDir,
    name: &OsStr,
    placement: Placement,
    options: &ReadOptions,
    reason: &str,
    packed_total: u64,
    control: &JobControl,
    report: &mut impl FnMut(Progress) -> io::Result<()>,
    mut job: Option<&mut ArchiveJob>,
) -> anyhow::Result<OsString> {
    let archive = match source.volumes()? {
        Some(set) => set.paths[0].clone(),
        None => source.path(),
    };
    let Some(tool) = xx_archive::external::Tool::for_archive(&archive) else {
        return Err(xx_archive::Error::Unsupported(format!(
            "{reason}. Install 7-Zip (the 7zip package) to extract it"
        ))
        .into());
    };
    report(Progress::Note(
        if xx_archive::external::Tool::apple(&archive).is_some() {
            format!("{reason}: extracting with macOS's {}", tool.name())
        } else {
            format!(
                "libarchive can't read this ({reason}); extracting with {}",
                tool.name()
            )
        },
    ))?;
    if let Some(verdict) = tool.signature(&archive)? {
        report(Progress::Note(verdict))?;
    }
    // A program with no archive inside: 7-Zip would unpack its sections (EXT-FMT).
    if let Some(kind) = tool.archive_type(&archive) {
        if xx_archive::external::is_program_type(&kind) {
            return Err(xx_archive::Error::NotAnArchive(format!(
                "this is a program ({kind}), not a self-extracting archive; nothing was extracted"
            ))
            .into());
        }
        report(Progress::Note(format!("7-Zip reads it as {kind}")))?;
    }
    let stage = Stage::new(destination)?;
    if let Some(job) = job.as_deref_mut() {
        stage.parent.open()?.sync()?;
        job.staging(&stage)?;
    }
    let root = stage.directory.make(OsStr::new("item"))?;
    drop(root);
    let dest = stage.temp.path().join("item");
    let mut refused = Vec::new();
    let result = xx_archive::external::extract(
        &tool,
        &archive,
        &dest,
        options.password.as_deref(),
        &|| control.is_cancelled(),
        |e| {
            let _ = match e {
                xx_archive::external::ToolEvent::Line(l) => {
                    report(Progress::Note(format!("tool: {l}")))
                }
                xx_archive::external::ToolEvent::Member(m) => report(Progress::Member {
                    path: PathBuf::from(m),
                    size: 0,
                    outcome: MemberOutcome::Written,
                }),
                xx_archive::external::ToolEvent::Refused(path, why) => {
                    refused.push(PathBuf::from(&path));
                    report(Progress::Member {
                        path: PathBuf::from(path),
                        size: 0,
                        outcome: MemberOutcome::Skipped(why),
                    })
                }
                xx_archive::external::ToolEvent::Percent(p) => report(Progress::Reading {
                    packed: packed_total * u64::from(p) / 100,
                    packed_total,
                    unpacked: 0,
                }),
            };
        },
    );
    control.check()?;
    result?;
    if !options.only.is_empty() {
        prune_unwanted(&dest, Path::new(""), options)?;
    }
    // 7-Zip writes a refused link as a small file holding its target: not the link, not data.
    for path in refused {
        let plain = path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)));
        let full = dest.join(&path);
        if plain && fs::symlink_metadata(&full).is_ok_and(|m| !m.is_dir()) {
            fs::remove_file(&full)?;
        }
    }
    let limit = options
        .expansion_limit
        .unwrap_or_else(|| packed_total.saturating_mul(MAX_RATIO).max(BOMB_FLOOR));
    let unpacked = validate_staged(&dest, limit, report)?;
    report(Progress::Reading {
        packed: packed_total,
        packed_total,
        unpacked,
    })?;
    mac::finish_stage(
        &dest,
        mac::quarantine_of(&source.file()?).as_deref(),
        report,
    )?;
    stage.directory.open(OsStr::new("item"))?.sync()?;
    source.unchanged()?;
    report(Progress::Publishing)?;
    let published = stage.publish(name, placement, control, job)?;
    report(Progress::Published {
        name: published.clone(),
    })?;
    Ok(published)
}

#[allow(clippy::too_many_arguments)]
fn extract_impl(
    source: Source,
    destination: PinnedDir,
    name: OsString,
    placement: Placement,
    options: &ReadOptions,
    control: &JobControl,
    mut report: impl FnMut(Progress) -> io::Result<()>,
    mut job: Option<&mut ArchiveJob>,
) -> anyhow::Result<OsString> {
    let _queue = Reservation::acquire(
        HashSet::from([destination.inode.dev, source.stamp.inode.dev]),
        || {
            control.check()?;
            report(Progress::Waiting)
        },
    )?;
    let mut file = source.file()?;
    let packed_total = source.packed_total(&file)?;

    // What is it? One header tells the format; listing first only when it's cheap.
    // A first header libarchive can't read (a 7z with encrypted headers) goes to 7-Zip too.
    // On a Mac, Apple's formats go to Apple's tools, which check signatures and unpack what
    // libarchive leaves packed (a package's payloads, a .xip's content) (MAC-Z4).
    if !options.no_external
        && let Some(tool) = xx_archive::external::Tool::apple(&source.path())
    {
        report(Progress::Opened {
            format: tool.name().to_owned(),
            filters: Vec::new(),
            backend: tool.name().to_owned(),
        })?;
        return extract_external(
            &source,
            destination,
            &name,
            placement,
            options,
            "an Apple format",
            packed_total,
            control,
            &mut report,
            job,
        );
    }
    // Disk images, SquashFS and AppImages: 7-Zip only (EXT-FMT).
    if !options.no_external && seven_zip_only(&source.path()) {
        report(Progress::Opened {
            format: "Disk or file system image".to_owned(),
            filters: Vec::new(),
            backend: "7-Zip".to_owned(),
        })?;
        return extract_external(
            &source,
            destination,
            &name,
            placement,
            options,
            "a disk or file system image",
            packed_total,
            control,
            &mut report,
            job,
        );
    }
    let (format, unreadable) = {
        let mut probe = source.reader(&mut file, options)?;
        let first = probe.next_header();
        let format = probe.format();
        match first {
            Ok(_) => (format, None),
            Err(xx_archive::Error::Unsupported(m)) if !options.no_external => (format, Some(m)),
            // Data before the signature (a self-extracting stub, a stray byte): libarchive
            // only looks at the start; 7-Zip searches. A real non-archive fails there too and
            // is reported as one.
            Err(xx_archive::Error::NotAnArchive(m))
                if !options.no_external && seven_zip_installed() =>
            {
                (
                    format,
                    Some(format!(
                        "{m}; trying 7-Zip, which finds archives after a stub"
                    )),
                )
            }
            Err(e) => return Err(e.into()),
        }
    };
    report(Progress::Opened {
        format: format.name.clone(),
        filters: format.filters.clone(),
        backend: xx_archive::version(),
    })?;
    let external = match unreadable {
        Some(m) => Some(m),
        None if !options.no_external => needs_external(
            &source,
            &mut file,
            options,
            format.family() == xx_archive::Family::Zip,
        )?,
        None => None,
    };
    if let Some(reason) = external {
        return extract_external(
            &source,
            destination,
            &name,
            placement,
            options,
            &reason,
            packed_total,
            control,
            &mut report,
            job,
        );
    }
    let listed = if format.cheap_listing() && !format.is_raw() {
        let (catalog, _) = catalog(&source, &mut file, options, control, &mut report)?;
        let (available, _) = xx_core::fs::free_space(&destination.path.0)?;
        ensure!(
            catalog.bytes <= available,
            "Archive does not fit in the destination ({} needed)",
            xx_core::format_size(catalog.bytes)
        );
        Some(catalog)
    } else {
        None
    };
    let total = listed.as_ref().map(|c| {
        if options.only.is_empty() {
            c.bytes
        } else {
            c.entries
                .values()
                .filter(|e| e.kind == EntryKind::File && options.wanted(&e.path))
                .map(|e| e.size)
                .sum()
        }
    });

    let stage = Stage::new(destination)?;
    if let Some(job) = job.as_deref_mut() {
        stage.parent.open()?.sync()?;
        job.staging(&stage)?;
    }
    let mut reader = source.reader(&mut file, options)?;
    let limit = options
        .expansion_limit
        .unwrap_or_else(|| packed_total.saturating_mul(MAX_RATIO).max(BOMB_FLOOR));
    let mut done = 0_u64;
    let progress = |reader: &xx_archive::Reader,
                    done: u64,
                    report: &mut dyn FnMut(Progress) -> io::Result<()>| {
        match total {
            Some(total) => report(Progress::Transferring { done, total }),
            None => report(Progress::Reading {
                packed: reader.packed_position(),
                packed_total,
                unpacked: done,
            }),
        }
    };

    // A single compressed file: one member, written as the output itself.
    if format.is_raw() {
        let item = stage.directory.create_file(OsStr::new("item"))?;
        let mut item = item;
        reader
            .next_header()?
            .context("The compressed file is empty")?;
        let written = {
            let mut data = MemberData {
                reader: &mut reader,
                control,
            };
            copy_unsized(&mut data, &mut item, limit, |n| {
                done += n;
                Ok(())
            })?
        };
        progress(&reader, done, &mut report)?;
        if format.filters.iter().any(|f| f == "gzip") {
            report(Progress::Note("verifying the gzip checksum".into()))?;
            verify_gzip(&mut file, control)?;
        }
        // A share that keeps no modes (GVfs SMB) still gets the data.
        crate::tree::set_mode(&item, 0o644)?;
        mac::finish_stage(
            &stage.temp.path().join("item"),
            mac::quarantine_of(&file).as_deref(),
            &mut report,
        )?;
        item.sync_all()?;
        report(Progress::Member {
            path: PathBuf::from(&name),
            size: written,
            outcome: MemberOutcome::Written,
        })?;
        source.unchanged()?;
        report(Progress::Publishing)?;
        let published = stage.publish(&name, placement, control, job)?;
        report(Progress::Published {
            name: published.clone(),
        })?;
        return Ok(published);
    }

    let root = stage.directory.make(OsStr::new("item"))?;
    let keep_going = options.publish_damaged
        && matches!(
            format.family(),
            Family::Zip | Family::SevenZip | Family::Rar
        );
    let mut damaged = 0usize;
    let mut seen = Catalog::default();
    let mut symlinks = BTreeMap::new();
    let mut hardlinks = BTreeMap::new();
    let mut files = HashSet::new();
    while let Some(header) = reader.next_header()? {
        control.check()?;
        for w in reader.warnings.drain(..) {
            report(Progress::Note(format!("warning: {w}")))?;
        }
        let member = member_of(&header)?;
        let entry = member.entry.clone();
        if !seen.add(&entry)? {
            continue;
        }
        if !options.wanted(&entry.path) {
            continue;
        }
        if let Some(listed) = &listed {
            ensure!(
                listed.entries.get(&entry.path).map(|e| (&e.path, e.kind))
                    == Some((&entry.path, entry.kind)),
                "Archive changed during extraction"
            );
        }
        let file_name = entry
            .path
            .file_name()
            .context("Missing archive member name")?;
        // The member's Mac metadata, which libarchive took from the zip's `__MACOSX`: staged
        // where a zip keeps it, for `mac::finish_stage` to fold back (MAC-Z2).
        // A tar's attributes (pax headers, as macOS's tar writes them) take the same way.
        #[cfg(target_os = "macos")]
        if let Some(metadata) = header.mac_metadata.clone().or_else(|| {
            (!header.xattrs.is_empty())
                .then(|| mac::encode(&header.xattrs))
                .flatten()
        }) {
            let sidecar = mac::sidecar_path(&entry.path).context("Missing archive member name")?;
            let parent = make_parents(&root, &sidecar)?;
            match parent.create_file(sidecar.file_name().context("Missing sidecar name")?) {
                Ok(mut file) => file.write_all(&metadata)?,
                // The zip had both, or holds the member twice: the first one stands.
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        let mut outcome = MemberOutcome::Written;
        match entry.kind {
            EntryKind::Directory => {
                let parent = make_parents(&root, &entry.path)?;
                if let Err(e) = parent.mkdir(file_name, 0o755)
                    && e.kind() != io::ErrorKind::AlreadyExists
                {
                    return Err(e.into());
                }
            }
            EntryKind::File => {
                let parent = make_parents(&root, &entry.path)?;
                let mut output = parent.create_file(file_name).map_err(|error| {
                    let twice = error.kind() == io::ErrorKind::AlreadyExists;
                    let error = anyhow::Error::from(error);
                    if twice {
                        error.context(format!(
                            "The archive has two files that are both “{}” on this disk",
                            entry.path.display()
                        ))
                    } else {
                        error
                    }
                })?;
                let mut data = MemberData {
                    reader: &mut reader,
                    control,
                };
                let copied = if header.size.is_some() {
                    copy_member(&mut data, &mut output, entry.size, |bytes| {
                        done += bytes;
                        Ok(())
                    })
                    .map(|()| entry.size)
                } else {
                    copy_unsized(
                        &mut data,
                        &mut output,
                        limit.saturating_sub(done),
                        |bytes| {
                            done += bytes;
                            Ok(())
                        },
                    )
                };
                let written = match copied {
                    Ok(written) => written,
                    // A member that fails its own checksum: left out, the rest goes on.
                    Err(e)
                        if keep_going
                            && matches!(
                                e.get_ref()
                                    .and_then(|i| i.downcast_ref::<xx_archive::Error>()),
                                Some(xx_archive::Error::Corrupt(_))
                            ) =>
                    {
                        drop(output);
                        parent.unlink(file_name)?;
                        damaged += 1;
                        report(Progress::Member {
                            path: entry.path.clone(),
                            size: 0,
                            outcome: MemberOutcome::Failed(e.to_string()),
                        })?;
                        continue;
                    }
                    Err(e) => return Err(e.into()),
                };
                ensure!(
                    done <= limit,
                    "This archive expands far beyond its size; stopped as a safety measure"
                );
                let mode = member.mode.unwrap_or(0o644);
                if mode & 0o7000 != 0 {
                    outcome = MemberOutcome::Warning("setuid/setgid/sticky bits removed".into());
                }
                crate::tree::set_mode(&output, mode & 0o777)?;
                crate::tree::hand_over(&output)?;
                #[cfg(target_os = "linux")]
                parent.sync()?;
                files.insert(entry.path.clone());
                report(Progress::Member {
                    path: entry.path.clone(),
                    size: written,
                    outcome,
                })?;
                progress(&reader, done, &mut report)?;
                continue;
            }
            EntryKind::Symlink => {
                let target = match member.target {
                    Some(target) => target,
                    None => {
                        let mut bytes = Vec::new();
                        MemberData {
                            reader: &mut reader,
                            control,
                        }
                        .take(4097)
                        .read_to_end(&mut bytes)?;
                        ensure!(bytes.len() <= 4096, "Archive link target is too long");
                        PathBuf::from(OsString::from_vec(bytes))
                    }
                };
                symlinks.insert(entry.path.clone(), target);
            }
            EntryKind::Hardlink => {
                let target = member
                    .target
                    .context("Archive hardlink is missing its target")?;
                hardlinks.insert(
                    entry.path.clone(),
                    normalized_path(target.as_os_str().as_bytes())?,
                );
            }
            EntryKind::Special => {
                // Devices, FIFOs and sockets aren't recreated (plan-extract §6).
                report(Progress::Member {
                    path: entry.path.clone(),
                    size: 0,
                    outcome: MemberOutcome::Skipped("a device, pipe or socket".into()),
                })?;
                continue;
            }
        }
        report(Progress::Member {
            path: entry.path.clone(),
            size: 0,
            outcome,
        })?;
    }
    for w in reader.warnings.drain(..) {
        report(Progress::Note(format!("warning: {w}")))?;
    }
    if damaged > 0 {
        report(Progress::Note(format!(
            "warning: {damaged} damaged {} left out; the rest was extracted",
            if damaged == 1 {
                "file was"
            } else {
                "files were"
            }
        )))?;
    }
    for (path, target) in &hardlinks {
        control.check()?;
        let mut target = target;
        let mut visited = HashSet::new();
        while let Some(next) = hardlinks.get(target) {
            ensure!(visited.insert(target), "Archive contains a hardlink cycle");
            target = next;
        }
        if !files.contains(target) && !options.only.is_empty() {
            report(Progress::Member {
                path: path.clone(),
                size: 0,
                outcome: MemberOutcome::Skipped(
                    "a hard link to a file that wasn't selected".into(),
                ),
            })?;
            continue;
        }
        ensure!(
            files.contains(target),
            "Archive hardlink does not point to an extracted file"
        );
        let parent = make_parents(&root, path)?;
        parent_at(&root, target)?.hardlink(
            target.file_name().unwrap(),
            &parent,
            path.file_name().unwrap(),
        )?;
        parent.hand_over()?;
    }
    for (path, target) in &symlinks {
        control.check()?;
        if let Err(e) = safe_symlink(path, &symlinks) {
            // A link pointing outside the output is left out, not created (plan-extract §6).
            report(Progress::Member {
                path: path.clone(),
                size: 0,
                outcome: MemberOutcome::Skipped(format!("{e:#}")),
            })?;
            continue;
        }
        let parent = make_parents(&root, path)?;
        parent.symlink(path.file_name().unwrap(), target)?;
        parent.hand_over()?;
    }
    for entry in seen
        .entries
        .values()
        .rev()
        .filter(|entry| entry.kind == EntryKind::Directory)
    {
        if let Ok(d) =
            parent_at(&root, &entry.path).and_then(|p| Ok(p.open(entry.path.file_name().unwrap())?))
        {
            d.hand_over()?;
        }
    }
    mac::finish_stage(
        &stage.temp.path().join("item"),
        mac::quarantine_of(&file).as_deref(),
        &mut report,
    )?;
    // On a Mac, this is what makes all of it safe.
    root.sync()?;
    if format.filters.iter().any(|f| f == "gzip") {
        report(Progress::Note("verifying the gzip checksum".into()))?;
        verify_gzip(&mut file, control)?;
    }
    source.unchanged()?;
    report(Progress::Publishing)?;
    let published = stage.publish(&name, placement, control, job)?;
    report(Progress::Published {
        name: published.clone(),
    })?;
    Ok(published)
}

fn visit_sources(
    sources: &[Source],
    control: &JobControl,
    mut item: impl FnMut(&Dir, &OsStr, &Path, Stamp, fs::Metadata) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    fn walk(
        dir: &Dir,
        name: &OsStr,
        path: &Path,
        stamp: Stamp,
        control: &JobControl,
        item: &mut impl FnMut(&Dir, &OsStr, &Path, Stamp, fs::Metadata) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        control.check()?;
        let meta = dir.entry_metadata(name)?;
        ensure!(
            Stamp::of(&meta)? == stamp,
            "Source changed while compressing: {}",
            path.display()
        );
        item(dir, name, path, stamp, meta)?;
        if stamp.kind == Kind::Directory {
            let children = dir.open(name)?;
            ensure!(children.inode()? == stamp.inode, "Source folder changed");
            for child in children.items()? {
                let before = children
                    .stamp(&child)?
                    .context("Source disappeared during compression")?;
                ensure!(
                    before.inode.dev == stamp.inode.dev,
                    "Source folder contains a mounted filesystem"
                );
                walk(&children, &child, &path.join(&child), before, control, item)?;
            }
        }
        ensure!(
            dir.stamp(name)? == Some(stamp),
            "Source changed while compressing: {}",
            path.display()
        );
        Ok(())
    }

    for source in sources {
        walk(
            &source.parent.open()?,
            component(&source.name.0)?,
            &source.name.0,
            source.stamp,
            control,
            &mut item,
        )?;
    }
    Ok(())
}

fn file_for_archive(dir: &Dir, name: &OsStr, stamp: Stamp) -> anyhow::Result<File> {
    let file = dir.open_file(name)?;
    ensure!(
        Stamp::of(&file.metadata()?)? == stamp,
        "Source changed before compression"
    );
    Ok(file)
}

struct ProgressReader<'a> {
    file: File,
    remaining: u64,
    progress: &'a mut dyn FnMut(u64) -> io::Result<()>,
}

impl Read for ProgressReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 || buffer.is_empty() {
            return Ok(0);
        }
        (self.progress)(0)?;
        let length = buffer.len().min(CHUNK).min(self.remaining as usize);
        let count = self.file.read(&mut buffer[..length])?;
        if count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Source ended during compression",
            ));
        }
        self.remaining -= count as u64;
        (self.progress)(count as u64)?;
        Ok(count)
    }
}

fn write_tar<W: Write>(
    output: W,
    sources: &[Source],
    control: &JobControl,
    progress: &mut dyn FnMut(u64) -> io::Result<()>,
) -> anyhow::Result<W> {
    let mut tar = tar::Builder::new(output);
    visit_sources(sources, control, |dir, name, path, stamp, meta| {
        let mut header = tar::Header::new_gnu();
        header.set_mode(meta.mode() & 0o777);
        header.set_mtime(meta.mtime().try_into().unwrap_or(0));
        header.set_size(0);
        match stamp.kind {
            Kind::Regular => {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_size(stamp.len);
                let file = file_for_archive(dir, name, stamp)?;
                let mut reader = ProgressReader {
                    file,
                    remaining: stamp.len,
                    progress,
                };
                tar.append_data(&mut header, path, &mut reader)?;
            }
            Kind::Directory => {
                header.set_entry_type(tar::EntryType::Directory);
                tar.append_data(&mut header, path, io::empty())?;
            }
            Kind::Symlink => {
                header.set_entry_type(tar::EntryType::Symlink);
                tar.append_link(&mut header, path, dir.read_link(name)?)?;
            }
        }
        Ok(())
    })?;
    Ok(tar.into_inner()?)
}

/// Whether [`MacMetadata::Clean`] leaves this item out: a `.DS_Store`, or a `._` file holding
/// AppleDouble metadata (what macOS writes beside items on disks without attributes).
fn mac_only(dir: &Dir, name: &OsStr, stamp: Stamp) -> anyhow::Result<bool> {
    if stamp.kind != Kind::Regular {
        return Ok(false);
    }
    if mac::is_finder_file(name.as_bytes()) {
        return Ok(true);
    }
    if mac::sidecar_name(name.as_bytes()).is_none() {
        return Ok(false);
    }
    let mut head = [0u8; 8];
    let mut file = file_for_archive(dir, name, stamp)?;
    let n = file.read(&mut head)?;
    Ok(mac::is_apple_double(&head[..n]))
}

fn write_zip(
    output: File,
    sources: &[Source],
    metadata: MacMetadata,
    control: &JobControl,
    progress: &mut dyn FnMut(u64) -> io::Result<()>,
) -> anyhow::Result<File> {
    let mut zip = zip::ZipWriter::new(output);
    visit_sources(sources, control, |dir, name, path, stamp, meta| {
        if metadata == MacMetadata::Clean && mac_only(dir, name, stamp)? {
            return Ok(());
        }
        let label = path.to_str().context(
            "ZIP creation requires UTF-8 filenames. Use a TAR format for this selection.",
        )?;
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .large_file(stamp.len >= u32::MAX as u64)
            .unix_permissions(meta.mode() & 0o777);
        match stamp.kind {
            Kind::Regular => {
                zip.start_file(label, options)?;
                copy_member(
                    &mut file_for_archive(dir, name, stamp)?,
                    &mut zip,
                    stamp.len,
                    &mut *progress,
                )?;
            }
            Kind::Directory => zip.add_directory(label, options)?,
            Kind::Symlink => {
                let target = dir.read_link(name)?;
                let target = target.to_str().context("ZIP creation requires UTF-8 link targets. Use a TAR format for this selection.")?;
                zip.add_symlink(label, target, options)?;
            }
        }
        // As Finder's Compress: the item's attributes in `__MACOSX/<folder>/._<name>`.
        #[cfg(target_os = "macos")]
        if metadata == MacMetadata::Keep {
            let attributes = mac::attributes_of(&dir.open_metadata(name)?)?;
            if !attributes.is_empty() {
                let bytes = mac::encode(&attributes)
                    .with_context(|| format!("{label}'s Mac metadata is too large for a zip"))?;
                let sidecar = match label.rsplit_once('/') {
                    Some((folder, leaf)) => format!("{}/{folder}/._{leaf}", mac::FOLDER),
                    None => format!("{}/._{label}", mac::FOLDER),
                };
                let options = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated)
                    .unix_permissions(0o644);
                zip.start_file(sidecar, options)?;
                zip.write_all(&bytes)?;
            }
        }
        Ok(())
    })?;
    Ok(zip.finish()?)
}

/// Archive selected local roots. TAR keeps byte filenames, regular permissions and symlinks.
/// The completed archive is synced and published as a single file without replacing an entry.
pub fn compress(
    paths: &[PathBuf],
    output: &Path,
    format: Format,
    control: &JobControl,
    report: impl FnMut(Progress) -> io::Result<()>,
) -> anyhow::Result<()> {
    compress_with(paths, output, format, MacMetadata::Leave, control, report)
}

/// [`compress`], choosing what happens to Mac metadata (MAC-Z2). Keep and Clean are for zip.
pub fn compress_with(
    paths: &[PathBuf],
    output: &Path,
    format: Format,
    metadata: MacMetadata,
    control: &JobControl,
    report: impl FnMut(Progress) -> io::Result<()>,
) -> anyhow::Result<()> {
    let (destination, name) = archive_location(output, true)?;
    let sources = paths
        .iter()
        .map(|path| Source::resolve(path))
        .collect::<anyhow::Result<Vec<_>>>()?;
    compress_impl(
        sources,
        destination,
        name,
        format,
        metadata,
        control,
        report,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn compress_impl(
    sources: Vec<Source>,
    destination: PinnedDir,
    name: OsString,
    format: Format,
    metadata: MacMetadata,
    control: &JobControl,
    mut report: impl FnMut(Progress) -> io::Result<()>,
    mut job: Option<&mut ArchiveJob>,
) -> anyhow::Result<()> {
    ensure!(!sources.is_empty(), "No items selected");
    ensure!(
        Format::WRITABLE.contains(&format),
        "Archive format is read-only"
    );
    ensure!(
        metadata == MacMetadata::Leave || format == Format::Zip,
        "Keeping or cleaning Mac metadata is for zip archives"
    );
    let _queue = Reservation::acquire(
        sources
            .iter()
            .map(|source| source.stamp.inode.dev)
            .chain([destination.inode.dev])
            .collect(),
        || {
            control.check()?;
            report(Progress::Waiting)
        },
    )?;
    let mut total = 0_u64;
    let mut items = 0;
    let mut filenames = HashSet::new();
    for source in &sources {
        ensure!(
            filenames.insert(source.name.0.as_path()),
            "Two inputs have the same archive filename"
        );
        ensure!(
            source.stamp.kind != Kind::Directory
                || !destination
                    .path
                    .0
                    .starts_with(source.parent.path.0.join(&source.name.0)),
            "An archive cannot be written inside a selected folder"
        );
        tree::scan(
            &source.parent.open()?,
            component(&source.name.0)?,
            source.stamp,
            xx_core::names::Rules::EXACT,
            &mut |info| {
                control.check()?;
                items += 1;
                total = total.saturating_add(info.bytes);
                report(Progress::Planning {
                    items,
                    bytes: total,
                })
            },
        )?;
    }
    let stage = Stage::new(destination)?;
    if let Some(job) = job.as_deref_mut() {
        stage.parent.open()?.sync()?;
        job.staging(&stage)?;
    }
    let file = stage.directory.create_file(OsStr::new("item"))?;
    let mut done = 0;
    let mut progress = |bytes| {
        control.check()?;
        done += bytes;
        report(Progress::Transferring { done, total })
    };
    let file = match format {
        Format::Zip => write_zip(file, &sources, metadata, control, &mut progress)?,
        Format::Tar => write_tar(file, &sources, control, &mut progress)?,
        Format::TarGzip => write_tar(
            flate2::write::GzEncoder::new(file, flate2::Compression::default()),
            &sources,
            control,
            &mut progress,
        )?
        .finish()?,
        Format::TarBzip2 => write_tar(
            bzip2::write::BzEncoder::new(file, bzip2::Compression::default()),
            &sources,
            control,
            &mut progress,
        )?
        .finish()?,
        Format::TarXz => write_tar(
            lzma_rust2::XzWriter::new(file, lzma_rust2::XzOptions::with_preset(3))?,
            &sources,
            control,
            &mut progress,
        )?
        .finish()?,
        Format::TarZstd => write_tar(
            zstd::stream::write::Encoder::new(file, 3)?,
            &sources,
            control,
            &mut progress,
        )?
        .finish()?,
        Format::SevenZip => unreachable!(),
    };
    file.sync_all()?;
    report(Progress::Publishing)?;
    stage
        .publish(&name, Placement::Exact, control, job)
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_paths_and_resolved_links_stay_inside_the_output() {
        assert!(normalized_path(b"/absolute").is_err());
        assert!(normalized_path(b"dir/../../outside").is_err());

        let links = BTreeMap::from([
            (PathBuf::from("dir/up"), PathBuf::from("..")),
            (PathBuf::from("local"), PathBuf::from("dir/up/inside")),
            (
                PathBuf::from("external"),
                PathBuf::from("dir/up/../outside"),
            ),
        ]);
        assert!(safe_symlink(Path::new("local"), &links).is_ok());
        assert!(safe_symlink(Path::new("external"), &links).is_err());
    }
}
