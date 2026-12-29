//! Browsing an archive without extracting it (backlog E2).
//!
//! [`ArchiveIndex::open`] reads an archive's list of entries once and keeps
//! it: for ZIP, its central directory; for tar, every header; for 7z and
//! RAR, the headers libarchive reports. Each entry has an [`EntryId`] and
//! its metadata, as [`EntryInfo`]. Fields the format does not store are
//! `None`, never zero: `docs/browsing.md` lists which formats store which.
//!
//! An index reads any member's contents on demand ([`ArchiveIndex::read`]):
//! a ZIP member or an uncompressed tar member without reading the members
//! before it. An [`IndexCache`] keeps indexes on disk, so that opening an
//! unchanged archive again reads nothing but the cache.
//! [`ArchiveIndex::tree`] shows the entries as directories, with paths
//! normalized, implicit directories filled in and unsafe names flagged.
//! [`ArchiveIndex::info`] sums up the whole archive, names in legacy
//! encodings are guessed and can be re-decoded
//! ([`ArchiveIndex::set_name_encoding`]), and
//! [`ArchiveIndex::open_member`] opens an archive inside another.
//! [`probe`] tells whether any file is an archive, reading 8 KiB at most.
//! [`Engine::open`] builds an index on its own thread, with events and
//! cancellation, like any job.

mod cache;
mod complete;
mod encoding;
#[cfg(feature = "libarchive")]
pub(crate) mod exact_names;
pub(crate) mod framed;
mod nested;
mod probe;
#[cfg(feature = "libarchive")]
mod protected_7z;
#[cfg(feature = "libarchive")]
pub(crate) use protected_7z::visit as visit_protected_7z;
mod read;
pub(crate) mod salvage;
mod scan;
mod sevenzip;
pub(crate) mod source;
mod store;
mod temp;
mod tree;
pub mod volumes;
mod zip;

pub(crate) use zip::check_end as check_zip_end;

pub use cache::{IndexCache, Testing};
pub use complete::next_parts;
pub use encoding::{Encoding, NameEncoding, with_name_encoding};
pub(crate) use encoding::{tar_entry, tar_path};
pub(crate) use framed::VerificationReader;
pub(crate) use probe::is_tar_header;
pub use probe::{FormatInfo, PROBE_BLOCK, ProbeKind, probe};
pub use read::MemberReader;
pub(crate) use source::Source;
#[doc(hidden)]
pub use source::Source as ArchiveSource;
pub use temp::{TempArea, TempMember};
pub use tree::{ListOptions, NodeId, NodeInfo, Page, SortBy, TreeView, UnsafeName};

use crate::Error;
use crate::archive::Format;
use crate::cancel::{self, CancelToken};
use crate::codec::Filter;
use crate::downloaded::Mark;
use crate::error::{Context, Result};
use crate::job::Engine;
use crate::progress::{self, Phase, Progress};
use crate::questions::Timestamp;
use serde::{Deserialize, Serialize};
use source::{FileSource, Identity};
#[cfg(feature = "libarchive")]
use std::collections::HashSet;
use std::convert::Infallible;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::thread;
use store::{Record, Store, Time, flag, kind};

pub(crate) fn embedded_manifest_range(file: &File) -> Result<Option<std::ops::Range<u64>>> {
    let source = FileSource::open(file.try_clone()?)?;
    manifest_range(&*source)
}

/// Where the records of the manifest inside a seekable tar.zst are.
pub(crate) fn manifest_range(source: &dyn Source) -> Result<Option<std::ops::Range<u64>>> {
    match framed::SeekTable::read(source)? {
        Some(table) => table.manifest_range(source),
        None => Ok(None),
    }
}

/// Whether nothing is hidden in the padding of a seekable tar.zst.
pub(crate) fn is_padding_empty(file: &File) -> Result<bool> {
    let source = FileSource::open(file.try_clone()?)?;
    framed::SeekTable::read(&*source)?.map_or(Ok(true), |table| table.is_padding_empty(&*source))
}

/// Facts about a whole archive, for a Properties dialog or a status bar,
/// from [`ArchiveIndex::info`].
///
/// # Example
///
/// ```
/// use xc_core::browse::ArchiveIndex;
/// use xc_core::stream::tar::TarWriter;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let path = folder.path().join("a.tar");
/// let mut tar = TarWriter::new(std::fs::File::create(&path)?);
/// tar.append_bytes("a.txt", b"text")?;
/// tar.finish()?;
///
/// let info = ArchiveIndex::open(&path)?.info();
/// assert_eq!((info.files, info.unpacked_size), (1, 4));
/// assert_eq!(info.format_name, "tar");
/// // A tar has no place for a comment, so this is not an empty one.
/// assert_eq!(info.comment, None);
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ArchiveInfo {
    /// The archive's path.
    pub path: PathBuf,
    /// Its format, and for a tar its compression.
    pub format: Format,
    /// The format's name for display, such as `tar.zst`, `ZIP` or `RAR5`.
    pub format_name: String,
    /// Whether members are compressed together, so that reaching one
    /// decodes those before it: a compressed tar, or a solid 7z or RAR.
    /// None when xc cannot tell.
    pub solid: Option<bool>,
    /// How many entries have encrypted contents.
    pub encrypted_entries: u64,
    /// Whether the list of entries itself is encrypted.
    pub encrypted_headers: bool,
    /// The archive's comment, as text.
    pub comment: Option<String>,
    /// Whether the archive says it is one volume of several, and the others were not read.
    pub multi_volume: bool,
    /// How many files it was read from: more than 1 for a split archive, see [`volumes`].
    #[serde(default = "one")]
    pub volumes: u64,
    /// Bytes before the archive proper, such as a self-extractor's
    /// program; zero for most archives.
    pub prefix: u64,
    /// The number of entries.
    pub entries: u64,
    /// The number of regular files.
    pub files: u64,
    /// The number of directories the archive stores.
    pub directories: u64,
    /// The total size of the files' contents.
    pub unpacked_size: u64,
    /// The total size of the files' contents inside the archive, when the
    /// format records it for every file.
    pub packed_size: Option<u64>,
    /// The archive file's size.
    pub archive_size: u64,
    /// `archive_size` divided by `unpacked_size`; None when nothing is
    /// unpacked.
    pub ratio: Option<f64>,
    /// The program or system that made the archive, where it says.
    pub creator: Option<String>,
    /// For a `.tar.zst` with a seek table, a `.tar.xz` of several blocks and a `.tar.bz2`, the number
    /// of parts that decode on their own: any member is read by decoding only those that hold
    /// it. None for anything else.
    #[serde(default)]
    pub frames: Option<u64>,
    /// The maximum decoded size of a frame in the seek table.
    #[serde(default)]
    pub largest_frame_size: Option<u64>,
    /// When a test last found the whole archive in order, in seconds since 1970, if the file did
    /// not change since. It comes from the cache that the archive was opened with, where
    /// [`IndexCache::testing`] notes it. None for one volume of several.
    #[serde(default)]
    pub tested: Option<i64>,
}

impl ArchiveInfo {
    /// Whether the archive is made up of several files, including incomplete sets.
    pub fn is_split(&self) -> bool {
        self.volumes > 1 || self.multi_volume
    }
}

fn one() -> u64 {
    1
}

/// The encoding of a ZIP file's names that are not marked UTF-8, guessed
/// from its central directory, for jobs that list or extract it through
/// libarchive. None when the directory
/// cannot be read.
#[cfg(feature = "libarchive")]
pub(crate) fn zip_name_encoding(source: &Arc<dyn Source>) -> Option<ZipNames> {
    let mut builder = store::Builder::default();
    let mut input = source::Cursor::whole(source.clone());
    zip::scan(&mut input, source.len(), &mut builder, |_| {}).ok()?;
    let store = builder.finish();
    let Some(chosen) = encoding::chosen() else {
        return Some(ZipNames {
            encoding: guess_encoding(&store).encoding,
            decode: HashSet::new(),
        });
    };
    let unmarked = (store.records.iter()).filter(|record| !record.has(flag::UTF8));
    Some(ZipNames {
        encoding: chosen,
        decode: unmarked
            .map(|record| store.name(record))
            .filter(|name| !name.is_ascii() && std::str::from_utf8(name).is_ok())
            .map(<[u8]>::to_vec)
            .collect(),
    })
}

/// How the names of a ZIP that are not marked UTF-8 read.
#[cfg(feature = "libarchive")]
pub(crate) struct ZipNames {
    encoding: Encoding,
    /// Names that are not marked and look like UTF-8, when the caller chose the encoding.
    decode: HashSet<Vec<u8>>,
}

/// A ZIP name or link target from libarchive, which passes on the bytes of
/// names that are not marked UTF-8: valid UTF-8 stays, anything else is
/// decoded with `encoding`, or with a guess from the name alone.
#[cfg(feature = "libarchive")]
pub(crate) fn zip_name(bytes: &[u8], names: Option<&ZipNames>) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) if names.is_none_or(|names| !names.decode.contains(bytes)) => text.to_owned(),
        _ => names
            .map(|names| names.encoding)
            .or_else(encoding::chosen)
            .unwrap_or_else(|| encoding::guess(std::iter::once(bytes)).encoding)
            .decode(bytes),
    }
}

/// Guess the encoding of the names in `store` that are not marked UTF-8.
fn guess_encoding(store: &Store) -> NameEncoding {
    encoding::guess(
        store
            .records
            .iter()
            .filter(|record| !record.has(flag::UTF8))
            .map(|record| store.name(record)),
    )
}

/// What reading one member costs, from [`ArchiveIndex::access`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "access", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Access {
    /// Stored as it is, in a ZIP or an uncompressed tar: read straight
    /// from its offset, and seekable anywhere.
    Direct,
    /// Decoded from its own data only: a compressed ZIP member, or a sparse
    /// tar member.
    Decoded {
        /// The bytes of its data in the archive, when known.
        packed: Option<u64>,
    },
    /// Decoded from the frames that hold it, and nothing before them: a
    /// member of a `.tar.zst` with a seek table or a `.tar.xz` of several blocks, as `xc create`
    /// writes them, or of a `.tar.bz2`. It seeks anywhere, decoding at most one frame per seek.
    Framed {
        /// How many frames hold its contents.
        frames: u32,
        /// The decoded size of those frames: what reading all of it costs.
        decoded: u64,
    },
    /// Reached by decoding what comes before it: a member of a compressed
    /// tar, or of a 7z or RAR, which may be solid.
    AfterOthers {
        /// The bytes of other members' contents decoded first.
        before: u64,
        /// Whether `before` is exact. It is an upper bound for 7z and RAR,
        /// where a solid block may start after the archive's start, or
        /// members may not be solid at all.
        exact: bool,
    },
}

/// An entry's position in its archive, counting from zero in the order the
/// archive stores entries. It identifies the entry for as long as the
/// archive does not change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EntryId(pub u32);

/// What an entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EntryKind {
    /// A regular file.
    File,
    /// A directory.
    Directory,
    /// A symbolic link; see [`EntryInfo::link_target`].
    Symlink,
    /// A hard link to an earlier entry; see [`EntryInfo::link_target`].
    Hardlink,
    /// A device, FIFO or another kind xc does not extract.
    Other,
}

/// How an entry is compressed inside its archive. Only ZIP names a method
/// per entry; tar compresses the whole archive ([`crate::codec::Filter`]).
///
/// # Example
///
/// ```
/// use xc_core::browse::Method;
///
/// assert_eq!(Method::Deflate.label(), "Deflate");
/// // A method that xc does not know keeps its number.
/// println!("{}", Method::Other { id: 99 }.label());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Method {
    /// Not compressed.
    Stored,
    /// Deflate.
    Deflate,
    /// Deflate64.
    Deflate64,
    /// bzip2.
    Bzip2,
    /// LZMA.
    Lzma,
    /// PPMd, which xc reads through libarchive.
    Ppmd,
    /// xz.
    Xz,
    /// Zstandard.
    Zstd,
    /// A method xc does not know, by its number in the format.
    Other {
        /// The format's number for it.
        id: u16,
    },
}

impl Method {
    fn from_zip(id: u16) -> Self {
        match id {
            zip::STORED => Self::Stored,
            zip::DEFLATE => Self::Deflate,
            zip::DEFLATE64 => Self::Deflate64,
            zip::BZIP2 => Self::Bzip2,
            zip::LZMA => Self::Lzma,
            zip::PPMD => Self::Ppmd,
            zip::XZ => Self::Xz,
            zip::ZSTD => Self::Zstd,
            id => Self::Other { id },
        }
    }

    /// A short English name, such as "Deflate".
    pub fn label(self) -> String {
        match self {
            Self::Stored => "Stored".into(),
            Self::Deflate => "Deflate".into(),
            Self::Deflate64 => "Deflate64".into(),
            Self::Bzip2 => "bzip2".into(),
            Self::Lzma => "LZMA".into(),
            Self::Ppmd => "PPMd".into(),
            Self::Xz => "xz".into(),
            Self::Zstd => "Zstandard".into(),
            Self::Other { id } => format!("method {id}"),
        }
    }
}

/// One entry's metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct EntryInfo {
    /// Its position in the archive; also its original order.
    pub id: EntryId,
    /// Its name exactly as the archive stores it, for exact round trips.
    /// A directory's trailing `/` is left out.
    pub raw_name: Vec<u8>,
    /// Its name as text, decoded for display.
    pub name: String,
    /// What it is.
    pub kind: EntryKind,
    /// Its uncompressed size in bytes. Zero for directories and links.
    pub size: u64,
    /// The bytes it takes in the archive, when the format records it.
    pub packed_size: Option<u64>,
    /// Its compression method, for formats that compress each entry.
    pub method: Option<Method>,
    /// The CRC-32 of its contents, when the archive stores one.
    pub crc32: Option<u32>,
    /// Whether its contents are encrypted.
    pub encrypted: bool,
    /// Whether the ZIP member uses the weak ZipCrypto scheme.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub weak_encryption: bool,
    /// Its permission bits, including setuid, setgid and sticky.
    pub mode: Option<u32>,
    /// Its owner's user id.
    pub uid: Option<u32>,
    /// Its group id.
    pub gid: Option<u32>,
    /// Its owner's user name.
    pub user: Option<String>,
    /// Its group name.
    pub group: Option<String>,
    /// When it was last modified.
    pub modified: Option<Timestamp>,
    /// When it was last read.
    pub accessed: Option<Timestamp>,
    /// When its metadata last changed.
    pub changed: Option<Timestamp>,
    /// When it was created.
    pub created: Option<Timestamp>,
    /// What a link points to: a path for a symlink, an earlier entry's
    /// name for a hard link.
    pub link_target: Option<String>,
    /// Whether the archive stores it as a sparse file.
    pub sparse: bool,
    /// Its comment, for formats with per-entry comments.
    pub comment: Option<String>,
}

/// Facts about the whole archive, gathered while indexing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Facts {
    pub comment: Option<Vec<u8>>,
    pub creator: Option<String>,
    pub encrypted_headers: bool,
    /// libarchive's name for the format, such as "RAR5".
    pub format_name: Option<String>,
    pub solid: Option<bool>,
    pub multi_volume: bool,
    /// Bytes before the archive proper, such as a self-extractor's program.
    pub prefix: u64,
    /// Where the blocks of a bzip2 file are. It says so nowhere, so this is kept with the index.
    pub blocks: Option<Arc<framed::SeekTable>>,
}

impl Facts {
    /// These facts, with what the 7z or RAR headers say.
    fn with(mut self, headers: sevenzip::Headers) -> Self {
        self.solid = headers.solid.or(self.solid);
        self.encrypted_headers |= headers.encrypted_headers;
        self.multi_volume |= headers.multi_volume;
        self
    }
}

/// How to open an index.
///
/// # Example
///
/// ```
/// use xc_core::browse::{ArchiveIndex, IndexCache, OpenOptions};
/// use xc_core::stream::tar::TarWriter;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let path = folder.path().join("a.tar");
/// let mut tar = TarWriter::new(std::fs::File::create(&path)?);
/// tar.append_bytes("a.txt", b"text")?;
/// tar.finish()?;
///
/// // An application uses `IndexCache::default_location`.
/// let cache = IndexCache::new(folder.path().join("cache")).limit(64 << 20);
/// let options = OpenOptions::new()
///     .cache(cache)
///     // Archives inside this one: three levels, and 1 GiB of temporary copies.
///     .nesting(3, 1 << 30);
/// assert!(!ArchiveIndex::open_with(&path, &options)?.is_cached());
/// assert!(ArchiveIndex::open_with(&path, &options)?.is_cached());
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct OpenOptions {
    progress: Progress,
    cache: Option<IndexCache>,
    max_depth: u32,
    max_spool: u64,
    password: Option<Arc<crate::archive_secret::Secret>>,
}

impl Default for OpenOptions {
    fn default() -> Self {
        Self {
            progress: Progress::default(),
            cache: None,
            max_depth: Self::DEFAULT_MAX_DEPTH,
            max_spool: 8 << 30,
            password: None,
        }
    }
}

impl std::fmt::Debug for OpenOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenOptions")
            .field("cache", &self.cache)
            .field("max_depth", &self.max_depth)
            .field("max_spool", &self.max_spool)
            .finish_non_exhaustive()
    }
}

impl OpenOptions {
    /// Default number of nested archives beneath a top-level archive.
    pub const DEFAULT_MAX_DEPTH: u32 = 8;
    /// Open with no progress reports and no cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Report to `progress`: a `Scanning` phase and the bytes read.
    pub fn progress(mut self, progress: Progress) -> Self {
        self.progress = progress;
        self
    }

    /// Load the index from `cache` when it has one for the archive as it
    /// is now, and save it there otherwise.
    pub fn cache(mut self, cache: IndexCache) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Limits for archives opened inside this one
    /// ([`ArchiveIndex::open_member`]): at most `max_depth` levels below
    /// it, and at most `max_spool` bytes of members copied to temporary
    /// files at once, across every level. The defaults are 8 levels and
    /// 8 GiB. Archives opened inside keep the limits of the outermost.
    pub fn nesting(mut self, max_depth: u32, max_spool: u64) -> Self {
        self.max_depth = max_depth;
        self.max_spool = max_spool;
        self
    }
    /// Supply a password for protected headers and member reads. The
    /// resulting index keeps it in memory and skips the persistent cache.
    pub fn password(mut self, password: crate::questions::Secret) -> Result<Self> {
        self.password = Some(password.into_archive_password()?);
        Ok(self)
    }

    fn with_password<T>(&self, read: impl FnOnce() -> T) -> T {
        if let Some(password) = &self.password {
            crate::archive_secret::with(Some(Arc::clone(password)), None, read)
        } else {
            read()
        }
    }

    /// The cache, unless a password is in use: protected names are never cached.
    fn validated_cache(&self) -> Option<&IndexCache> {
        self.cache
            .as_ref()
            .filter(|_| crate::archive_secret::current().is_none())
    }
}

/// An archive's entries, read once and kept, for browsing.
///
/// Opening reads the archive's directory: ZIP's central directory, or
/// every tar or libarchive header. It does not read or decode member data,
/// except for compressed tar, where reaching each header means decoding
/// everything before it. The index keeps the archive open, and notices if
/// the file changes: reading from a changed archive fails with
/// `SourceChanged`.
///
/// ```
/// use std::io::Read;
/// use xc_core::browse::{ArchiveIndex, EntryKind};
/// use xc_core::job::{Create, Engine, Request};
///
/// # if cfg!(not(feature = "libarchive")) {
/// #     return Ok(());
/// # }
/// let dir = tempfile::tempdir()?;
/// std::fs::write(dir.path().join("a.txt"), "hello")?;
/// let archive = dir.path().join("a.zip");
/// Engine::new()
///     .run(Request::Create(Create {
///         archive: archive.clone(),
///         sources: vec![dir.path().join("a.txt")],
///         format: None,
///         level: None,
///         overwrite: false,
///     }))
///     .into_outcome()?;
///
/// let index = ArchiveIndex::open(&archive)?;
/// let entry = index.entries().find(|entry| entry.name.ends_with("a.txt")).unwrap();
/// assert_eq!(entry.kind, EntryKind::File);
/// assert_eq!(entry.size, 5);
/// assert_eq!(entry.crc32, Some(0x3610a686));
///
/// let mut contents = String::new();
/// index.read(entry.id)?.read_to_string(&mut contents)?;
/// assert_eq!(contents, "hello");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Example
///
/// ```
/// use std::io::Read;
/// use xc_core::browse::{Access, ArchiveIndex, EntryKind};
/// use xc_core::stream::tar::TarWriter;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let path = folder.path().join("notes.tar");
/// let mut tar = TarWriter::new(std::fs::File::create(&path)?);
/// tar.append_bytes("notes/one.txt", b"one")?;
/// tar.append_bytes("notes/two.txt", b"two and more")?;
/// tar.finish()?;
///
/// let index = ArchiveIndex::open(&path)?;
/// assert_eq!(index.len(), 2);
/// for entry in index.entries() {
///     assert_eq!(entry.kind, EntryKind::File);
///     println!("{} has {} bytes", entry.name, entry.size);
/// }
///
/// // A name is found without building the metadata of every entry.
/// let (two, _) = index.entry_names().find(|(_, name)| name.ends_with("two.txt")).unwrap();
/// assert_eq!(index.member_size(two)?, 12);
/// // What reading it costs is known before it is read.
/// assert_eq!(index.access(two)?, Access::Direct);
/// assert_eq!(index.preview(two, 3)?, b"two");
/// let mut contents = String::new();
/// index.read(two)?.read_to_string(&mut contents)?;
/// assert_eq!(contents, "two and more");
///
/// // The path that extracting it gives it.
/// let entry = index.entry(two).unwrap();
/// assert_eq!(index.path_on_disk(&entry), std::path::Path::new("notes/two.txt"));
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct ArchiveIndex {
    path: PathBuf,
    format: Format,
    source: Arc<dyn Source>,
    edit_revision: Option<source::EditRevision>,
    store: Store,
    facts: Facts,
    cached: bool,
    /// When a test found the archive in order.
    tested: Option<i64>,
    password: Option<Arc<crate::archive_secret::Secret>>,
    /// Built on first use.
    tree: OnceLock<tree::Tree>,
    /// A `.tar.zst`'s seek table, when it has one.
    frames: Option<Arc<framed::SeekTable>>,
    /// For 7z and RAR, the bytes of file contents before each entry, built
    /// on first use.
    before: OnceLock<Vec<u64>>,
    /// The guessed encoding of names that are not marked UTF-8.
    guessed: NameEncoding,
    /// The caller's choice, which wins over the guess.
    chosen: Option<Encoding>,
    /// How many files it was read from.
    volumes: u64,
    /// How deep inside other archives this one is, and the limits.
    nesting: nested::Nesting,
    /// The temporary copy this index reads, for an archive that was a
    /// compressed member of another. Removed when the index is dropped.
    _spool: Option<nested::Spool>,
}

impl ArchiveIndex {
    /// Index the archive at `path`, on this thread. Cancel it through
    /// [`crate::cancel::scope`].
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with(path, &OpenOptions::default())
    }

    /// [`open`](Self::open), with `options`.
    pub fn open_with(path: impl AsRef<Path>, options: &OpenOptions) -> Result<Self> {
        let path = path.as_ref();
        if path == Path::new("-") {
            return Err(Error::invalid_request(
                "browsing needs an archive file, not standard input",
            )
            .in_archive(path));
        }
        let volumes = volumes::Volumes::find(path).map_err(|error| error.in_archive(path))?;
        if let Some(volumes) = volumes {
            let source = volumes.source().and_then(|source| {
                let mut start = [0; 8];
                let n = source::read_at_most(&*source, &mut start, 0)?;
                if crate::envelope::is_age(&start[..n]) {
                    let inside = crate::envelope::AgeSource::open(source)?;
                    return Ok(Arc::new(inside) as Arc<dyn Source>);
                }
                Ok(source)
            });
            let source = source.map_err(|error| error.in_archive(path))?;
            let mut index = Self::open_source(path, source, None, options)
                .map_err(|error| error.in_archive(path))?;
            index.volumes = volumes.paths().len() as u64;
            // The whole set is here.
            index.facts.multi_volume = false;
            return Ok(index);
        }
        let file = File::open(path)
            .with_context(|| format!("opening {}", path.display()))
            .map_err(|error| error.in_archive(path))?;
        Self::open_file(path, file, options)
    }

    /// An index of only the files `names`, in that order, if the cache of `options` has them. It
    /// takes a few small reads, however many entries the archive has. None means to open the whole
    /// index: it isn't cached, or a name is missing or no regular file.
    #[doc(hidden)]
    pub fn open_cached_files(
        path: &Path,
        names: &[&[u8]],
        options: &OpenOptions,
    ) -> Result<Option<Self>> {
        let Some(cache) = options.validated_cache() else {
            return Ok(None);
        };
        let Ok(canonical) = std::fs::canonicalize(path) else {
            return Ok(None);
        };
        let file = File::open(path)
            .with_context(|| format!("opening {}", path.display()))
            .map_err(|error| error.in_archive(path))?;
        let identity = Identity::of(&file)?;
        let Some((format, store, facts)) = cache.find(&canonical, &identity, names) else {
            return Ok(None);
        };
        // Elsewhere a member is found by its number, and may need those before it.
        // How other ZIP names than ASCII ones read is guessed from all of them.
        if !match format {
            Format::Tar(_) => true,
            Format::Zip => names.iter().all(|name| name.is_ascii()),
            _ => false,
        } {
            return Ok(None);
        }
        let source = Arc::new(FileSource::with_identity(file, identity)?);
        let mut index = Self::assemble(path.to_owned(), format, source, store, facts);
        index.cached = true;
        index.nesting = nested::Nesting::outermost(options);
        Ok(Some(index))
    }

    /// Index an already open regular file, keeping the caller's display path.
    #[doc(hidden)]
    pub fn open_file(path: &Path, file: File, options: &OpenOptions) -> Result<Self> {
        options.with_password(|| {
            Self::build(path, file, options).map_err(|error| error.in_archive(path))
        })
    }

    fn build(path: &Path, file: File, options: &OpenOptions) -> Result<Self> {
        let metadata = crate::platform::file_metadata(&file)?;
        let identity = Identity::from_metadata(&metadata);
        if !metadata.is_file() {
            return Err(Error::invalid_request(
                "browsing needs a regular archive file",
            ));
        }
        let edit_revision = source::EditRevision::of(&file, &metadata).ok();
        let progress = &options.progress;
        progress.begin(Some(identity.len), Phase::Scanning);
        // PQ1.2: an age file is browsed through its plaintext. PQ1.6, PQ5.3: its index, which
        // holds names and sizes, is never cached.
        let mut source: Arc<dyn Source> = Arc::new(FileSource::with_identity(file, identity)?);
        let mut magic = [0u8; 8];
        let n = source.read_at(&mut magic, 0)?;
        let encrypted = crate::envelope::is_age(&magic[..n]);
        let cache = options.validated_cache().filter(|_| !encrypted);
        let canonical = cache.and_then(|_| std::fs::canonicalize(path).ok());
        let key = cache.zip(canonical.as_deref());
        let cached = key.and_then(|(cache, canonical)| cache.load(canonical, &identity));
        let tested = options.cache.as_ref().and_then(|cache| {
            let canonical = std::fs::canonicalize(path).ok()?;
            cache.tested(&canonical, &identity)
        });
        if encrypted {
            source = Arc::new(crate::envelope::AgeSource::open(source)?);
        }
        let was_cached = cached.is_some();
        let (format, store, facts) = match cached {
            Some(index) => index,
            None => {
                let built = Self::scan_index(path, &source, progress)?;
                if let Some((cache, canonical)) = key
                    && !built.2.encrypted_headers
                {
                    cache.save(canonical, &identity, built.0, &built.1, &built.2);
                }
                built
            }
        };
        progress.external_input(identity.len);
        progress.finish();
        let mut index = Self::assemble(path.to_owned(), format, source, store, facts);
        index.edit_revision = edit_revision.filter(|_| !encrypted);
        index.cached = was_cached;
        index.tested = tested;
        index.nesting = nested::Nesting::outermost(options);
        Ok(index)
    }

    /// Open a positioned source, caching only with a strong object validator.
    #[doc(hidden)]
    pub fn open_source(
        path: &Path,
        source: Arc<dyn ArchiveSource>,
        validator: Option<&str>,
        options: &OpenOptions,
    ) -> Result<Self> {
        options.with_password(|| Self::build_source(path, source, validator, options))
    }

    fn build_source(
        path: &Path,
        source: Arc<dyn ArchiveSource>,
        validator: Option<&str>,
        options: &OpenOptions,
    ) -> Result<Self> {
        let progress = &options.progress;
        let len = source.len();
        progress.begin(Some(len), Phase::Scanning);
        let identity = validator.map(|tag| {
            use std::hash::{Hash, Hasher};
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            tag.hash(&mut hash);
            let suffix = hash.finish();
            path.hash(&mut hash);
            Identity {
                len,
                modified: (0, 0),
                device: suffix,
                inode: hash.finish(),
            }
        });
        let key = options.validated_cache().zip(identity.as_ref());
        let cached = key.and_then(|(cache, identity)| cache.load(path, identity));
        let was_cached = cached.is_some();
        let (format, store, facts) = match cached {
            Some(built) => built,
            None => {
                let built = Self::scan_index(path, &source, progress)?;
                if let Some((cache, identity)) = key
                    && !built.2.encrypted_headers
                {
                    cache.save(path, identity, built.0, &built.1, &built.2);
                }
                built
            }
        };
        let mut index = Self::assemble(path.to_owned(), format, source, store, facts);
        index.cached = was_cached;
        index.nesting = nested::Nesting::outermost(options);
        progress.finish();
        Ok(index)
    }

    /// An index of what `source` holds, read now.
    fn scan(path: PathBuf, source: Arc<dyn Source>, progress: &Progress) -> Result<Self> {
        let len = source.len();
        progress.begin(Some(len), Phase::Scanning);
        let (format, store, facts) = Self::scan_index(&path, &source, progress)?;
        progress.external_input(len);
        progress.finish();
        Ok(Self::assemble(path, format, source, store, facts))
    }

    fn scan_index(
        path: &Path,
        source: &Arc<dyn Source>,
        progress: &Progress,
    ) -> Result<(Format, Store, Facts)> {
        let source = &source::behind_program(source)?;
        let mut result = scan::build(source, progress);
        let mut attempt = if crate::archive_secret::current().is_some() {
            2u32
        } else {
            1
        };
        while let Err(error) = result {
            if !matches!(
                error.kind(),
                crate::ErrorKind::PasswordRequired | crate::ErrorKind::WrongPassword
            ) {
                return Err(error.in_archive(path));
            }
            let Some(password) = crate::archive_secret::ask(path, None, attempt)? else {
                return Err(error.in_archive(path));
            };
            result = crate::archive_secret::with(Some(Arc::clone(&password)), None, || {
                scan::build(source, progress)
            });
            if result.is_ok() {
                crate::archive_secret::accepted(password);
            }
            attempt = attempt.saturating_add(1);
        }
        result
    }

    #[cfg(feature = "libarchive")]
    pub(crate) fn has_protected_7z(&self) -> bool {
        self.format == Format::SevenZip
            && (self.facts.encrypted_headers
                || self
                    .store
                    .records
                    .iter()
                    .any(|record| record.has(flag::PROTECTED_7Z)))
    }

    fn assemble(
        path: PathBuf,
        format: Format,
        source: Arc<dyn Source>,
        store: Store,
        facts: Facts,
    ) -> Self {
        let guessed = guess_encoding(&store);
        let source = match format {
            Format::SevenZip => source::behind_program(&source).unwrap_or(source),
            _ => source,
        };
        // Read again for a cached index; it is a few small reads.
        let frames = match format {
            Format::Tar(Filter::Zstd) => framed::SeekTable::read(&*source)
                .ok()
                .flatten()
                .map(Arc::new),
            Format::Tar(Filter::Xz) => framed::SeekTable::read_xz(&*source)
                .ok()
                .flatten()
                .map(Arc::new),
            Format::Tar(Filter::Bzip2) => facts.blocks.clone(),
            _ => None,
        };
        Self {
            path,
            format,
            frames,
            source,
            edit_revision: None,
            store,
            facts,
            cached: false,
            tested: None,
            password: crate::archive_secret::current(),
            tree: OnceLock::new(),
            before: OnceLock::new(),
            guessed,
            chosen: encoding::chosen(),
            volumes: 1,
            nesting: nested::Nesting::outermost(&OpenOptions::default()),
            _spool: None,
        }
    }

    /// The archive's path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn edit_revision(&self) -> Result<source::EditRevision> {
        self.source.check()?;
        self.edit_revision.ok_or_else(|| {
            Error::invalid_request("editing needs a file revision from the open archive")
        })
    }

    /// The archive's format.
    pub fn format(&self) -> Format {
        self.format
    }

    /// A streamable copy for the extraction frontend. A stored nested archive
    /// is materialized only when extraction is requested.
    #[doc(hidden)]
    pub fn extraction_input(&self) -> Result<File> {
        use std::io::Seek;
        self.source.check()?;
        let mut file = match self.source.duplicate_file()? {
            Some(file) => file,
            None => {
                let mut spool = crate::platform::temporary_file()?;
                let mut input = source::Cursor::whole(self.source.clone());
                let copied = crate::copy(&mut input, &mut spool)?;
                self.source.check()?;
                if copied != self.source.len() {
                    return Err(Error::source_changed(
                        "the indexed archive changed while copying",
                    ));
                }
                spool
            }
        };
        file.rewind()?;
        Ok(file)
    }

    /// Whether this index came from an [`IndexCache`] rather than from
    /// reading the archive.
    pub fn is_cached(&self) -> bool {
        self.cached
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        self.store.records.len()
    }

    /// Whether the archive has no entries.
    pub fn is_empty(&self) -> bool {
        self.store.records.is_empty()
    }

    /// The entry `id`, or None when there is no such entry.
    pub fn entry(&self, id: EntryId) -> Option<EntryInfo> {
        let record = self.store.records.get(id.0 as usize)?;
        Some(self.entry_info(id, record))
    }

    /// What `info` stores that its extraction entry has no field for.
    pub(crate) fn extras(&self, info: &EntryInfo) -> crate::entry::Extras {
        crate::entry::Extras {
            uid: info.uid.map(u64::from),
            attributes: self.has_attributes(info.id),
        }
    }

    /// Whether the member `id` has extended attributes, ACLs or a security label.
    #[doc(hidden)]
    pub fn has_attributes(&self, id: EntryId) -> bool {
        self.store.records[id.0 as usize].has(store::flag::ATTRIBUTES)
    }

    /// The attributes of the member `id`, when its headers can be read on their own.
    pub(crate) fn attributes(&self, id: EntryId) -> Result<crate::tarball::Pax> {
        let record = &self.store.records[id.0 as usize];
        if !record.has(store::flag::ATTRIBUTES)
            || !matches!(self.format, Format::Tar(_))
            || self.format != Format::Tar(Filter::None) && self.frames.is_none()
        {
            return Ok(crate::tarball::Pax::default());
        }
        read::attributes(&self.source, self.frames.as_ref(), record)
    }

    pub(crate) fn extraction_entry(&self, info: &EntryInfo) -> crate::entry::Entry {
        use crate::job::selection::{indexed_entry, raw_path};
        let record = &self.store.records[info.id.0 as usize];
        let target = self.store.link(record).unwrap_or_default();
        let target = if self.names_are_decoded() {
            PathBuf::from(self.text(target, Some(record)))
        } else {
            raw_path(target)
        };
        indexed_entry(info, self.path_on_disk(info), target)
    }

    /// The size of the tar in frames or blocks.
    pub(crate) fn framed_size(&self) -> Option<u64> {
        self.frames.as_ref().map(|table| table.decoded_len())
    }

    #[doc(hidden)]
    pub fn names_are_decoded(&self) -> bool {
        self.format == Format::Zip || self.chosen.is_some()
    }

    /// The path that extracting this entry gives it: its decoded name in a ZIP, or when the caller
    /// chose an encoding, and otherwise the bytes that the archive has.
    pub fn path_on_disk(&self, info: &EntryInfo) -> PathBuf {
        if self.names_are_decoded() {
            PathBuf::from(&info.name)
        } else {
            crate::job::selection::raw_path(&info.raw_name)
        }
    }

    /// Every entry, in archive order.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = EntryInfo> + '_ {
        self.store
            .records
            .iter()
            .enumerate()
            .map(|(at, record)| self.entry_info(EntryId(at as u32), record))
    }

    /// Decoded member names in archive order, using the same spelling and
    /// encoding as [`EntryInfo::name`]. Names already stored as UTF-8 can
    /// borrow directly from the index.
    pub fn entry_names(
        &self,
    ) -> impl ExactSizeIterator<Item = (EntryId, std::borrow::Cow<'_, str>)> + '_ {
        self.store.records.iter().enumerate().map(|(at, record)| {
            (
                EntryId(at as u32),
                self.text_cow(self.store.name(record), Some(record)),
            )
        })
    }

    /// Facts about the whole archive. Counting walks the index once.
    pub fn info(&self) -> ArchiveInfo {
        let mut info = ArchiveInfo {
            path: self.path.clone(),
            format: self.format,
            format_name: self.format_name(),
            solid: self.facts.solid,
            encrypted_entries: 0,
            encrypted_headers: self.facts.encrypted_headers,
            comment: self
                .facts
                .comment
                .as_deref()
                .map(|comment| self.text(comment, None)),
            multi_volume: self.facts.multi_volume,
            volumes: self.volumes,
            prefix: self.facts.prefix,
            entries: self.len() as u64,
            files: 0,
            directories: 0,
            unpacked_size: 0,
            packed_size: Some(0),
            archive_size: self.source.len(),
            ratio: None,
            creator: self.facts.creator.clone(),
            frames: (self.frames.as_ref()).map(|table| match self.format {
                Format::Tar(Filter::Bzip2) => table.holding(0..table.frames()),
                _ => table.frames(),
            } as u64),
            largest_frame_size: self.frames.as_ref().map(|table| table.largest_frame()),
            tested: self.tested.filter(|_| !self.facts.multi_volume),
        };
        for record in &self.store.records {
            info.encrypted_entries += u64::from(record.has(flag::ENCRYPTED));
            match record.kind {
                kind::FILE => {
                    info.files += 1;
                    info.unpacked_size = info.unpacked_size.saturating_add(record.size);
                    info.packed_size = info
                        .packed_size
                        .filter(|_| record.has(flag::PACKED))
                        .map(|sum| sum.saturating_add(record.packed));
                }
                kind::DIRECTORY => info.directories += 1,
                _ => {}
            }
        }
        if info.files == 0 && self.format != Format::Zip {
            info.packed_size = None;
        }
        info.ratio =
            (info.unpacked_size > 0).then(|| info.archive_size as f64 / info.unpacked_size as f64);
        info
    }

    fn format_name(&self) -> String {
        match self.format {
            Format::Tar(filter) => match filter {
                Filter::None => "tar",
                Filter::Gzip => "tar.gz",
                Filter::Bzip2 => "tar.bz2",
                Filter::Bzip3 => "tar.bz3",
                Filter::Xz => "tar.xz",
                Filter::Zstd => "tar.zst",
                Filter::Lz4 => "tar.lz4",
            }
            .into(),
            Format::Zip if self.facts.prefix > 0 => "ZIP (self-extracting)".into(),
            Format::Zip => "ZIP".into(),
            Format::SevenZip => "7z".into(),
            Format::ReadOnly => {
                let description = self
                    .facts
                    .format_name
                    .as_deref()
                    .unwrap_or("read-only archive");
                // "ar", or "ar (BSD)" and "ar (GNU/SVR4)" when the archive shows which it is.
                if description.split(' ').next() == Some("ar")
                    && self
                        .store
                        .records
                        .iter()
                        .any(|record| self.store.name(record) == b"debian-binary")
                {
                    let data = self
                        .store
                        .records
                        .iter()
                        .map(|record| self.store.name(record))
                        .find(|name| name.starts_with(b"data.tar"));
                    data.map_or_else(
                        || "Debian package (ar)".into(),
                        |name| {
                            format!(
                                "Debian package (ar), containing {}",
                                String::from_utf8_lossy(name)
                            )
                        },
                    )
                } else if description.contains("cpio")
                    && self.path.extension().is_some_and(|ext| ext == "rpm")
                {
                    "RPM package (cpio)".into()
                } else {
                    description.into()
                }
            }
            Format::Rar => match self.facts.format_name.as_deref() {
                Some(name) if name.contains('5') => "RAR5".into(),
                _ => "RAR".into(),
            },
        }
    }

    /// The heap memory the index holds, in bytes, its tree included once
    /// built.
    pub fn memory_bytes(&self) -> usize {
        self.store.memory() + self.tree.get().map_or(0, tree::Tree::memory)
    }

    /// The archive as a directory tree: implicit directories filled in,
    /// paths normalized, repeated names kept as versions and unsafe names
    /// flagged. The first call builds it, walking every entry once; after
    /// that, listing a directory costs time in that directory's size.
    pub fn tree(&self) -> TreeView<'_> {
        let tree = self
            .tree
            .get_or_init(|| self.build_tree(|| Ok::<_, Infallible>(())).unwrap());
        TreeView {
            tree,
            store: &self.store,
        }
    }

    /// Build the directory tree before sharing the index with other readers.
    /// An interrupted build leaves the tree uninitialized and can be retried.
    ///
    /// # Example
    ///
    /// ```
    /// # fn main() -> xc_core::Result<()> {
    /// # let folder = tempfile::tempdir()?;
    /// # let path = folder.path().join("a.tar");
    /// # let mut tar = xc_core::stream::tar::TarWriter::new(std::fs::File::create(&path)?);
    /// # tar.append_bytes("a.txt", b"text")?;
    /// # tar.finish()?;
    /// use std::sync::Arc;
    /// use xc_core::browse::ArchiveIndex;
    ///
    /// let mut index = ArchiveIndex::open(&path)?;
    /// index.prepare_tree()?;
    /// // The window's thread now shows it without waiting.
    /// let index = Arc::new(index);
    /// assert_eq!(index.tree().len(), 2);
    /// # Ok(())
    /// # }
    /// ```
    pub fn prepare_tree(&mut self) -> Result<()> {
        cancel::check()?;
        if self.tree.get().is_none() {
            let tree = self.build_tree(cancel::check)?;
            cancel::check()?;
            let _ = self.tree.set(tree);
        }
        Ok(())
    }

    fn build_tree<E>(
        &self,
        check: impl Fn() -> std::result::Result<(), E>,
    ) -> std::result::Result<tree::Tree, E> {
        let mut names = Vec::with_capacity(self.store.records.len());
        for records in self.store.records.chunks(256) {
            check()?;
            names.extend(
                records
                    .iter()
                    .map(|record| self.text_cow(self.store.name(record), Some(record))),
            );
        }
        tree::Tree::build(&self.store, &names, check)
    }

    /// Read the contents of entry `id`.
    ///
    /// A ZIP member and a member of an uncompressed tar are read without
    /// reading the members before them. A member of a compressed tar is
    /// reached by decoding the stream from its start, and a 7z or RAR member
    /// may need the members before it in its solid block decoded first.
    /// A hard link reads the entry it links to.
    ///
    /// Fails with `InvalidRequest` for an entry that has no contents, such
    /// as a directory, with `PasswordRequired` for an encrypted member, and
    /// with `SourceChanged` when the archive changed since it was indexed.
    pub fn read(&self, id: EntryId) -> Result<MemberReader> {
        if let Some(password) = &self.password {
            crate::archive_secret::with(Some(Arc::clone(password)), None, || self.read_entry(id))
        } else {
            self.read_entry(id)
        }
    }

    /// Retry a protected member using the same archive source and entry ID.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use std::io::Read;
    /// use xc_core::ErrorKind;
    /// use xc_core::browse::ArchiveIndex;
    /// use xc_core::questions::Secret;
    ///
    /// # fn ask() -> Vec<u8> { Vec::new() }
    /// let index = ArchiveIndex::open("secret.zip")?;
    /// let entry = index.entries().next().unwrap();
    /// let mut reader = match index.read(entry.id) {
    ///     Err(error) if *error.kind() == ErrorKind::PasswordRequired => {
    ///         index.read_with_password(entry.id, Secret::new(ask()))?
    ///     }
    ///     other => other?,
    /// };
    /// reader.read_to_end(&mut Vec::new())?;
    /// # Ok::<(), xc_core::Error>(())
    /// ```
    pub fn read_with_password(
        &self,
        id: EntryId,
        password: crate::questions::Secret,
    ) -> Result<MemberReader> {
        let password = password.into_archive_password()?;
        crate::archive_secret::with(Some(password), None, || self.read_entry(id))
    }

    /// Check the password of `ids`, and ask for it. A 7z has one for each block, so the first of
    /// them in a block is read; the others are checked as they are extracted.
    pub(crate) fn authenticate_all(&self, ids: Vec<EntryId>) -> Result<()> {
        #[cfg(feature = "libarchive")]
        let ids = if !ids.is_empty() && self.has_protected_7z() {
            protected_7z::first_in_blocks(self, ids)?
        } else {
            ids
        };
        ids.into_iter().try_for_each(|id| self.authenticate(id))
    }

    pub(crate) fn authenticate(&self, id: EntryId) -> Result<()> {
        let info = self
            .entry(id)
            .ok_or_else(|| Error::invalid_request("unknown archive entry"))?;
        if !info.encrypted {
            return Ok(());
        }
        let member = self.extraction_entry(&info).path;
        let verify = |mut reader: MemberReader| {
            crate::copy(&mut reader, &mut std::io::sink())
                .map(|_| ())
                .map_err(Error::from)
                .map_err(|error| error.in_archive(&self.path).at_member(&member))
        };
        let mut result = self.read(id).and_then(verify);
        let mut attempt = if self.password.is_some() || crate::archive_secret::current().is_some() {
            2u32
        } else {
            1
        };
        while let Err(error) = result {
            if !matches!(
                error.kind(),
                crate::ErrorKind::PasswordRequired | crate::ErrorKind::WrongPassword
            ) {
                return Err(error);
            }
            let Some(password) = crate::archive_secret::ask(&self.path, Some(&member), attempt)?
            else {
                return Err(error);
            };
            result = crate::archive_secret::with(Some(Arc::clone(&password)), None, || {
                self.read_entry(id).and_then(verify)
            });
            if result.is_ok() {
                crate::archive_secret::accepted(password);
            }
            attempt = attempt.saturating_add(1);
        }
        self.source.check()
    }

    fn read_entry(&self, id: EntryId) -> Result<MemberReader> {
        let (id, record) = self.contents_of(id)?;
        self.source.check()?;
        if self.format == Format::Rar && record.has(flag::ENCRYPTED) {
            return Err(crate::archive_secret::unsupported_rar().in_archive(&self.path));
        }
        read::open(
            &self.source,
            self.format,
            self.frames.as_ref(),
            id.0,
            record,
        )
        .map_err(|error| {
            error.in_archive(&self.path).at_member(Path::new(
                &String::from_utf8_lossy(self.store.name(record)).into_owned(),
            ))
        })
    }

    /// What reading entry `id` costs, known before reading it, so that a
    /// GUI can warn before a slow preview. Fails like [`read`](Self::read)
    /// for an entry without contents.
    pub fn access(&self, id: EntryId) -> Result<Access> {
        let (id, record) = self.contents_of(id)?;
        if record.has(flag::DIRECT) {
            return Ok(Access::Direct);
        }
        Ok(match self.format {
            Format::Zip => Access::Decoded {
                packed: record.has(flag::PACKED).then_some(record.packed),
            },
            Format::Tar(Filter::None) => Access::Decoded { packed: None },
            Format::Tar(_) if self.frames.is_some() => {
                let table = self.frames.as_ref().expect("checked above");
                // A sparse member's data is stored packed after its
                // headers; its logical size bounds what it spans.
                let start = if record.has(flag::SPARSE) {
                    record.header
                } else {
                    record.data
                };
                let (frames, decoded) = table.span(start, record.size);
                Access::Framed {
                    frames: table.holding(frames) as u32,
                    decoded,
                }
            }
            Format::Tar(_) => Access::AfterOthers {
                before: record.header,
                exact: true,
            },
            Format::SevenZip | Format::Rar | Format::ReadOnly => {
                let before = self.before.get_or_init(|| {
                    let mut sum = 0u64;
                    self.store
                        .records
                        .iter()
                        .map(|record| {
                            let at = sum;
                            if record.kind == kind::FILE {
                                sum = sum.saturating_add(record.size);
                            }
                            at
                        })
                        .collect()
                });
                Access::AfterOthers {
                    before: before[id.0 as usize],
                    exact: false,
                }
            }
        })
    }

    /// The first `limit` bytes of entry `id`, or all of it when it is
    /// shorter: for thumbnails and sniffing a file's type. For a member
    /// stored as it is, this costs one positioned read of the archive.
    pub fn preview(&self, id: EntryId, limit: usize) -> Result<Vec<u8>> {
        let mut reader = self.read(id)?;
        let mut out = vec![0; limit.min(usize::try_from(reader.size()).unwrap_or(usize::MAX))];
        let mut done = 0;
        while done < out.len() {
            match std::io::Read::read(&mut reader, &mut out[done..]) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(Error::from(error).in_archive(&self.path)),
            }
        }
        out.truncate(done);
        Ok(out)
    }

    /// Copy entry `id` into a new directory in `area`, for "open with",
    /// and return its path. The file keeps the member's own name, and its
    /// modification time where the archive stores one. The copy is
    /// removed when the returned [`TempMember`] is dropped, and if this
    /// fails or is cancelled. Copies left by a process that crashed are
    /// removed when the next process starts using the same area.
    ///
    /// # Example
    ///
    /// ```
    /// # fn main() -> xc_core::Result<()> {
    /// # let folder = tempfile::tempdir()?;
    /// # let path = folder.path().join("a.tar");
    /// # let mut tar = xc_core::stream::tar::TarWriter::new(std::fs::File::create(&path)?);
    /// # tar.append_bytes("letters/a.txt", b"text")?;
    /// # tar.finish()?;
    /// use xc_core::browse::{ArchiveIndex, TempArea};
    ///
    /// // An application uses that of its `Engine`, or `TempArea::default_location`.
    /// let area = TempArea::new(folder.path().join("open"));
    /// let index = ArchiveIndex::open(&path)?;
    /// let entry = index.entries().next().unwrap();
    /// let copy = index.extract_to_temp(entry.id, &area)?;
    /// assert!(copy.path().starts_with(area.root()) && copy.path().ends_with("a.txt"));
    /// let place = copy.path().to_owned();
    /// // Keep `copy` for as long as the other program needs the file.
    /// drop(copy);
    /// assert!(!place.exists());
    /// # Ok(())
    /// # }
    /// ```
    pub fn extract_to_temp(&self, id: EntryId, area: &TempArea) -> Result<TempMember> {
        self.copy_to_temp(id, area, None).map(|(member, _)| member)
    }

    /// The logical payload size used when reading a member. For a hard
    /// link, this is the size of its target's contents.
    pub fn member_size(&self, id: EntryId) -> Result<u64> {
        self.contents_of(id).map(|(_, record)| record.size)
    }

    /// Copy entry `id` into `area`, counting what it writes against
    /// `budget` when given. Returns the copy and its size.
    fn copy_to_temp(
        &self,
        id: EntryId,
        area: &TempArea,
        budget: Option<&nested::Budget>,
    ) -> Result<(TempMember, u64)> {
        #[cfg(unix)]
        use std::os::unix::fs::OpenOptionsExt;
        let record = self
            .store
            .records
            .get(id.0 as usize)
            .ok_or_else(|| Error::invalid_request(format!("there is no entry {}", id.0)))?;
        let name = temp::file_name(&self.text(self.store.name(record), Some(record)));
        let (content_id, _) = self.contents_of(id)?;
        self.authenticate(content_id)?;
        let mut reader = self.read(id)?;
        let session = area.session()?;
        let dir = session.slot()?;
        let copied = (|| -> Result<(PathBuf, u64)> {
            let path = dir.join(&name);
            let mut options = File::options();
            options.write(true).create_new(true);
            #[cfg(unix)]
            options.mode(0o600);
            let file = options
                .open(&path)
                .with_context(|| format!("creating {}", path.display()))?;
            if let Some(mark) = Mark::read(&self.path, None)? {
                mark.put(&file)?;
            }
            let mut out = nested::Counted::new(&file, budget);
            let size = crate::copy(&mut reader, &mut out).map_err(|error| {
                Error::from(error)
                    .in_archive(&self.path)
                    .at_member(Path::new(&name))
            })?;
            out.keep();
            if let Some((seconds, nanos)) = record.time(Time::Modified) {
                let when = if seconds >= 0 {
                    std::time::UNIX_EPOCH + std::time::Duration::new(seconds as u64, nanos)
                } else {
                    std::time::UNIX_EPOCH - std::time::Duration::from_secs(seconds.unsigned_abs())
                        + std::time::Duration::from_nanos(u64::from(nanos))
                };
                let _ = file.set_modified(when);
            }
            Ok((path, size))
        })();
        match copied {
            Ok((path, size)) => Ok((TempMember::new(path, dir, session), size)),
            Err(error) => {
                let _ = std::fs::remove_dir_all(&dir);
                Err(error)
            }
        }
    }

    /// The entry whose contents `id` has: itself, or for a hard link the
    /// entry it links to.
    fn contents_of(&self, id: EntryId) -> Result<(EntryId, &Record)> {
        let record = self
            .store
            .records
            .get(id.0 as usize)
            .ok_or_else(|| Error::invalid_request(format!("there is no entry {}", id.0)))?;
        match record.kind {
            kind::FILE => Ok((id, record)),
            kind::HARDLINK => {
                let target = self.store.link(record).unwrap_or_default();
                let target = target.strip_prefix(b"./").unwrap_or(target);
                (0..id.0)
                    .rev()
                    .map(EntryId)
                    .find(|earlier| {
                        let name = self.store.name(&self.store.records[earlier.0 as usize]);
                        name.strip_prefix(b"./").unwrap_or(name) == target
                    })
                    .ok_or_else(|| Error::corrupt("a hard link's target is not an earlier entry"))
                    .and_then(|earlier| self.contents_of(earlier))
            }
            _ => Err(Error::invalid_request("only files have contents to read")),
        }
    }

    /// The encoding of the archive's names: xc's guess, or the caller's
    /// choice.
    pub fn name_encoding(&self) -> NameEncoding {
        match self.chosen {
            Some(encoding) => NameEncoding {
                encoding,
                confidence: 1.0,
                overridden: true,
            },
            None => self.guessed,
        }
    }

    /// Decode names that are not marked UTF-8 with `encoding`, or with
    /// xc's guess again when None. Names, link targets and comments are
    /// decoded again from the bytes the index keeps; the archive is not
    /// read. A tree from [`tree`](Self::tree) is rebuilt on next use.
    ///
    /// # Example
    ///
    /// ```
    /// # #[cfg(unix)]
    /// # fn main() -> xc_core::Result<()> {
    /// # let folder = tempfile::tempdir()?;
    /// # let path = folder.path().join("a.tar");
    /// # use std::os::unix::ffi::OsStringExt;
    /// # let mut tar = xc_core::stream::tar::TarWriter::new(std::fs::File::create(&path)?);
    /// # tar.append_bytes(std::ffi::OsString::from_vec(b"\x8f\xe2.txt".to_vec()), b"text")?;
    /// # tar.finish()?;
    /// use xc_core::browse::{ArchiveIndex, Encoding};
    ///
    /// let mut index = ArchiveIndex::open(&path)?;
    /// let guess = index.name_encoding();
    /// println!("{}, {:.0}% sure", guess.encoding.label(), guess.confidence * 100.0);
    ///
    /// // The user knows that the archive comes from an old Russian DOS program.
    /// index.set_name_encoding(Some(Encoding::Cp866));
    /// assert_eq!(index.entries().next().unwrap().name, "Пт.txt");
    /// assert!(index.name_encoding().overridden);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(unix))]
    /// # fn main() {}
    /// ```
    pub fn set_name_encoding(&mut self, encoding: Option<Encoding>) {
        if self.chosen != encoding {
            self.chosen = encoding;
            self.tree = OnceLock::new();
        }
    }

    /// Bytes from the archive as text. A ZIP entry with the UTF-8 flag, and
    /// any 7z or RAR name, is UTF-8. Otherwise the caller's encoding
    /// applies, or else UTF-8 when the bytes are valid UTF-8, or else the
    /// guess.
    fn text(&self, bytes: &[u8], record: Option<&Record>) -> String {
        self.text_cow(bytes, record).into_owned()
    }

    fn text_cow<'a>(&self, bytes: &'a [u8], record: Option<&Record>) -> std::borrow::Cow<'a, str> {
        if record.is_some_and(|record| record.has(flag::UTF8)) {
            return String::from_utf8_lossy(bytes);
        }
        if let Some(chosen) = self.chosen {
            return chosen.decode(bytes).into();
        }
        match std::str::from_utf8(bytes) {
            Ok(text) => text.into(),
            Err(_) => self.guessed.encoding.decode(bytes).into(),
        }
    }

    fn entry_info(&self, id: EntryId, record: &Record) -> EntryInfo {
        let raw_name = self.store.name(record).to_vec();
        let time = |which| {
            record.time(which).map(|(seconds, nanoseconds)| Timestamp {
                seconds,
                nanoseconds,
            })
        };
        let owner = |id| {
            self.store
                .owner(id)
                .map(|name| String::from_utf8_lossy(name).into_owned())
        };
        EntryInfo {
            id,
            name: self.text(&raw_name, Some(record)),
            raw_name,
            kind: match record.kind {
                kind::FILE => EntryKind::File,
                kind::DIRECTORY => EntryKind::Directory,
                kind::SYMLINK => EntryKind::Symlink,
                kind::HARDLINK => EntryKind::Hardlink,
                _ => EntryKind::Other,
            },
            size: record.size,
            packed_size: record.has(flag::PACKED).then_some(record.packed),
            method: (record.method != store::NO_METHOD).then(|| Method::from_zip(record.method)),
            crc32: record.has(flag::CRC).then_some(record.crc),
            encrypted: record.has(flag::ENCRYPTED),
            weak_encryption: record.has(flag::WEAK_ZIP_CRYPTO),
            mode: record.has(flag::MODE).then_some(record.mode),
            uid: record.has(flag::UID).then_some(record.uid),
            gid: record.has(flag::GID).then_some(record.gid),
            user: owner(record.user),
            group: owner(record.group),
            modified: time(Time::Modified),
            accessed: time(Time::Accessed),
            changed: time(Time::Changed),
            created: time(Time::Created),
            link_target: self
                .store
                .link(record)
                .map(|target| self.text(target, Some(record))),
            sparse: record.has(flag::SPARSE),
            comment: self
                .store
                .comments
                .get(&id.0)
                .map(|comment| self.text(comment, Some(record))),
        }
    }
}

/// Append members to an xc seekable tar.zst, preserving every preceding
/// compressed frame. Reflink when supported; otherwise copy the prefix.
#[doc(hidden)]
pub fn append_seekable(
    file: File,
    output: &mut File,
    sources: &[crate::entry::Source],
    level: Option<u32>,
    progress: &Progress,
) -> Result<bool> {
    let prefix = |output: &mut &mut File, file: &File, length| {
        #[cfg(target_os = "linux")]
        if rustix::fs::ioctl_ficlone(&**output, file).is_ok() {
            use std::io::{Seek, SeekFrom};
            output.set_len(length)?;
            output.seek(SeekFrom::Start(length))?;
            return Ok(true);
        }
        copy_prefix(output, file, length).map(|()| false)
    };
    let source = file_source(&file)?;
    let prefix = |output: &mut &mut File, length| prefix(output, &file, length);
    append_after(source, output, prefix, sources, level, progress).map(|(cloned, _)| cloned)
}

/// Like [`append_seekable`], but to any output, and with the index that a manifest goes behind.
#[doc(hidden)]
pub fn append_seekable_to(
    file: File,
    output: &mut dyn std::io::Write,
    sources: &[crate::entry::Source],
    level: Option<u32>,
    progress: &Progress,
) -> Result<crate::codec::ZstdSeekIndex> {
    let prefix = |output: &mut &mut dyn std::io::Write, length| copy_prefix(output, &file, length);
    append_after(
        file_source(&file)?,
        output,
        prefix,
        sources,
        level,
        progress,
    )
    .map(|((), index)| index)
}

/// Like [`append_seekable_to`], for the archive inside the age file `file`, which one of this
/// thread's identities opens. What is written to `output` is not encrypted.
#[doc(hidden)]
pub fn append_seekable_inside(
    file: File,
    output: &mut dyn std::io::Write,
    sources: &[crate::entry::Source],
    level: Option<u32>,
    progress: &Progress,
) -> Result<crate::codec::ZstdSeekIndex> {
    let outside = file_source(&file)?;
    let source: Arc<dyn Source> = Arc::new(crate::envelope::AgeSource::open(Arc::clone(&outside))?);
    let inside = Arc::clone(&source);
    let prefix = |output: &mut &mut dyn std::io::Write, length| {
        copy_exactly(source::Cursor::new(inside, 0, length), output, length)
    };
    let index = append_after(source, output, prefix, sources, level, progress)?.1;
    outside.check()?;
    Ok(index)
}

fn file_source(file: &File) -> Result<Arc<dyn Source>> {
    Ok(FileSource::open(file.try_clone()?)?)
}

fn copy_prefix(output: &mut impl std::io::Write, file: &File, length: u64) -> Result<()> {
    use std::io::{Read, Seek};
    let mut file = file;
    file.rewind()?;
    copy_exactly(file.take(length), output, length)
}

fn copy_exactly(
    mut input: impl std::io::Read,
    output: &mut impl std::io::Write,
    length: u64,
) -> Result<()> {
    if crate::copy(&mut input, output)? != length {
        return Err(Error::source_changed("archive changed before append"));
    }
    Ok(())
}

/// Writes the frames that stay with `prefix`, and then the rest of the new archive.
fn append_after<W: std::io::Write, T>(
    source: Arc<dyn Source>,
    mut output: W,
    prefix: impl FnOnce(&mut W, u64) -> Result<T>,
    sources: &[crate::entry::Source],
    level: Option<u32>,
    progress: &Progress,
) -> Result<(T, crate::codec::ZstdSeekIndex)> {
    use crate::codec::seekable::Writer;
    use std::io::{Read, Seek, SeekFrom};
    crate::codec::Filter::Zstd.check_level(level)?;
    let reject = || Error::invalid_request("append needs an xc seekable tar.zst archive");
    let table = Arc::new(framed::SeekTable::read(&*source)?.ok_or_else(reject)?);
    let tail = table
        .decoded_len()
        .checked_sub(1024)
        .filter(|&n| n > 0 && n % 512 == 0)
        .ok_or_else(reject)?;
    let mut reader = framed::FramedReader::new(source.clone(), table.clone())?;
    let mut first = [0u8; 512];
    reader.read_exact(&mut first)?;
    let first = tar::Header::from_byte_slice(&first);
    if first.as_gnu().is_none() && first.as_ustar().is_none() {
        return Err(reject());
    }
    reader.seek(SeekFrom::Start(tail))?;
    let mut trailer = [0u8; 1024];
    reader.read_exact(&mut trailer)?;
    if trailer != [0u8; 1024] {
        return Err(reject());
    }
    let (compressed, decoded, preceding) = table.splice(tail);
    let done = prefix(&mut output, compressed)?;
    reader.seek(SeekFrom::Start(decoded))?;
    let level = level.unwrap_or(3);
    let plan = crate::resources::zstd_plan(level);
    let mut writer = Writer::new(output, level as i32, plan.frame_size, plan.threads)?;
    let copied = crate::copy(&mut reader.take(tail - decoded), &mut writer)?;
    if copied != tail - decoded {
        return Err(Error::corrupt("the tail frame was truncated"));
    }
    crate::tarball::create_everyday(&mut writer, sources, progress)?;
    let (mut output, index) = writer.finish_indexed(preceding)?;
    output.flush()?;
    source.check()?;
    Ok((done, index))
}

impl Engine {
    /// Index the archive at `path` on a new thread, the way
    /// [`Engine::start`] runs a job: watch its events, cancel it, and
    /// wait for the index.
    pub fn open(&self, path: impl Into<PathBuf>, options: OpenOptions) -> Result<Opening> {
        let path = path.into();
        let token = CancelToken::new();
        let (sender, events) = progress::channel();
        let job_token = token.clone();
        let chosen = encoding::chosen();
        let keys = crate::envelope::Inherited::new(None);
        let thread = thread::Builder::new()
            .name("xc-open".into())
            .spawn(move || {
                let options = options.progress(Progress::new(Arc::new(sender)));
                keys.scope(|| {
                    cancel::scope(&job_token, || {
                        with_name_encoding(chosen, || ArchiveIndex::open_with(&path, &options))
                    })
                })
            })
            .context("starting an index thread")?;
        Ok(Opening {
            events,
            token,
            thread,
        })
    }
}

/// An index being built on its own thread; see [`Engine::open`].
///
/// # Example
///
/// ```
/// # fn main() -> xc_core::Result<()> {
/// # let folder = tempfile::tempdir()?;
/// # let path = folder.path().join("a.tar");
/// # let mut tar = xc_core::stream::tar::TarWriter::new(std::fs::File::create(&path)?);
/// # tar.append_bytes("a.txt", b"text")?;
/// # tar.finish()?;
/// use xc_core::browse::OpenOptions;
/// use xc_core::job::Engine;
///
/// let opening = Engine::new().open(&path, OpenOptions::new())?;
/// // A Cancel button keeps this; `opening.cancel()` does the same from here.
/// let token = opening.cancel_token();
/// while let Some(event) = opening.events().recv() {
///     let _ = event; // Show how far it is.
/// }
/// let index = opening.wait()?;
/// assert_eq!(index.len(), 1);
/// # let _ = token;
/// # Ok(())
/// # }
/// ```
pub struct Opening {
    events: progress::Receiver,
    token: CancelToken,
    thread: thread::JoinHandle<Result<ArchiveIndex>>,
}

impl std::fmt::Debug for Opening {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Opening")
            .field("finished", &self.is_finished())
            .finish_non_exhaustive()
    }
}

impl Opening {
    /// Its events: `Totals`, the `Scanning` phase, bytes read and
    /// `Finished`.
    pub fn events(&self) -> &progress::Receiver {
        &self.events
    }

    /// Stop building the index. It stops within 250 ms, and
    /// [`wait`](Self::wait) then fails with `Cancelled`.
    pub fn cancel(&self) {
        self.token.cancel();
    }

    /// A token that cancels it, for another thread.
    pub fn cancel_token(&self) -> CancelToken {
        self.token.clone()
    }

    /// Whether it has ended.
    ///
    /// # Example
    ///
    /// ```
    /// # fn main() -> xc_core::Result<()> {
    /// # let folder = tempfile::tempdir()?;
    /// # let path = folder.path().join("a.tar");
    /// # xc_core::stream::tar::TarWriter::new(std::fs::File::create(&path)?).finish()?;
    /// # use xc_core::browse::OpenOptions;
    /// # use xc_core::job::Engine;
    /// let opening = Engine::new().open(&path, OpenOptions::new())?;
    /// // Look again whenever the program is idle, rather than wait.
    /// while !opening.is_finished() {
    ///     std::thread::yield_now();
    /// }
    /// assert!(opening.wait()?.is_empty());
    /// # Ok(())
    /// # }
    /// ```
    pub fn is_finished(&self) -> bool {
        self.thread.is_finished()
    }

    /// Wait for the index.
    pub fn wait(self) -> Result<ArchiveIndex> {
        self.thread
            .join()
            .unwrap_or_else(|_| Err(std::io::Error::other("the index thread panicked").into()))
    }
}

#[cfg(test)]
mod tests {
    use super::source::recording::Recording;
    use super::*;
    use crate::archive::Format;
    use crate::codec::Filter;
    use std::io::Read;

    /// A ZIP is made through libarchive.
    const FORMATS: &[Format] = if cfg!(feature = "libarchive") {
        &[Format::Zip, Format::Tar(Filter::None)]
    } else {
        &[Format::Tar(Filter::None)]
    };

    /// An archive in `format` of 40 files with different contents.
    fn archive(format: Format) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let mut roots = Vec::new();
        for n in 0..40 {
            let name = format!("file{n:02}");
            let contents: Vec<u8> = (0..5000 + n * 100).map(|i| (i * 7 + n) as u8).collect();
            std::fs::write(dir.path().join(&name), contents).unwrap();
            roots.push((dir.path().join(&name), PathBuf::from(name)));
        }
        let out = dir.path().join("out");
        format
            .create(
                crate::Sink::File(&out),
                None,
                roots,
                false,
                &Progress::default(),
            )
            .unwrap();
        std::fs::read(out).unwrap()
    }

    /// Reading member 35 touches only bytes at or after its own header:
    /// none of the members before it.
    #[test]
    fn reading_a_member_reads_nothing_before_it() {
        for &format in FORMATS {
            let recording = Recording::new(archive(format));
            let source: Arc<dyn Source> = recording.clone();
            let (found, store, _) = scan::build(&source, &Progress::default()).unwrap();
            assert_eq!(found, format);
            recording.take();
            let id = 35;
            let record = store.records[id];
            let mut contents = Vec::new();
            read::open(&source, format, None, id as u32, &record)
                .unwrap()
                .read_to_end(&mut contents)
                .unwrap();
            assert_eq!(contents.len(), 5000 + 35 * 100);
            assert_eq!(contents[1], (7 + 35) as u8);
            let reads = recording.take();
            let start = if format == Format::Zip {
                record.header
            } else {
                record.data
            };
            assert!(
                reads.iter().all(|&(offset, _)| offset >= start),
                "{format:?}: reads {reads:?} start before {start}"
            );
            // One run of reads, each where the last stopped.
            assert!(
                reads
                    .windows(2)
                    .all(|pair| pair[1].0 == pair[0].0 + pair[0].1 as u64),
                "{format:?}: reads {reads:?} are not one contiguous run"
            );
        }
    }

    /// Previewing 64 KiB of a stored member, and seeking in it, reads
    /// one contiguous run where the member is and nothing else.
    #[test]
    fn previewing_a_stored_member_is_one_positioned_run() {
        let dir = tempfile::tempdir().unwrap();
        let big: Vec<u8> = (0..1_000_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(dir.path().join("before"), b"before").unwrap();
        std::fs::write(dir.path().join("big"), &big).unwrap();
        for &format in FORMATS {
            let out = dir.path().join(if format == Format::Zip {
                "out.zip"
            } else {
                "out.tar"
            });
            let roots = ["before", "big"].map(|name| (dir.path().join(name), PathBuf::from(name)));
            format
                .create(
                    crate::Sink::File(&out),
                    (format == Format::Zip).then_some(0),
                    roots.to_vec(),
                    false,
                    &Progress::default(),
                )
                .unwrap();
            let recording = Recording::new(std::fs::read(&out).unwrap());
            let source: Arc<dyn Source> = recording.clone();
            let (format, store, facts) = scan::build(&source, &Progress::default()).unwrap();
            let guessed = guess_encoding(&store);
            let index = ArchiveIndex {
                path: out.clone(),
                format,
                frames: None,
                source,
                edit_revision: None,
                store,
                facts,
                cached: false,
                tested: None,
                password: None,
                tree: OnceLock::new(),
                before: OnceLock::new(),
                guessed,
                chosen: None,
                volumes: 1,
                nesting: nested::Nesting::outermost(&OpenOptions::default()),
                _spool: None,
            };
            let id = index
                .entries()
                .find(|entry| entry.name == "big")
                .unwrap()
                .id;
            assert_eq!(index.access(id).unwrap(), Access::Direct, "{format:?}");
            recording.take();

            let preview = index.preview(id, 64 * 1024).unwrap();
            assert_eq!(preview, big[..64 * 1024]);
            let reads = recording.take();
            let record = &index.store.records[id.0 as usize];
            let start = if format == Format::Zip {
                record.header
            } else {
                record.data
            };
            assert_eq!(reads[0].0, start, "{format:?}: {reads:?}");
            assert!(reads.len() <= 3, "{format:?}: {reads:?}");
            assert!(
                reads
                    .windows(2)
                    .all(|pair| pair[1].0 == pair[0].0 + pair[0].1 as u64),
                "{format:?}: reads {reads:?} are not one contiguous run"
            );
            let total: usize = reads.iter().map(|&(_, n)| n).sum();
            assert!(total <= 64 * 1024 + 512, "{format:?}: read {total}");

            // A seek is one positioned read where it lands.
            let mut reader = index.read(id).unwrap();
            assert!(reader.is_direct());
            recording.take();
            use std::io::{Seek, SeekFrom};
            reader.seek(SeekFrom::Start(900_000)).unwrap();
            let mut four = [0; 4];
            reader.read_exact(&mut four).unwrap();
            assert_eq!(four, big[900_000..900_004]);
            let reads = recording.take();
            assert_eq!(reads.len(), 1, "{format:?}: {reads:?}");
        }
    }

    /// The blocks of xz and bzip2 decode on their own, whoever wrote them.
    #[test]
    fn members_of_a_tar_xz_and_tar_bz2_are_read_from_their_own_blocks() {
        use std::io::{Seek, SeekFrom, Write};
        let dir = tempfile::tempdir().unwrap();
        let mut tar = ::tar::Builder::new(Vec::new());
        let mut state = 7u64;
        let mut contents = Vec::new();
        for name in ["one", "two", "three"] {
            let mut data = Vec::new();
            while data.len() < 4 << 20 {
                state = state.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
                data.extend_from_slice(format!("{} ", (state >> 40) % 5000).as_bytes());
                // Runs, which bzip2 counts another way.
                data.resize(data.len() + (state >> 62) as usize * 9, b'-');
            }
            let mut header = ::tar::Header::new_ustar();
            header.set_mode(0o644);
            header.set_size(data.len() as u64);
            tar.append_data(&mut header, name, &data[..]).unwrap();
            contents.push(data);
        }
        let tar = tar.into_inner().unwrap();
        let stock = |data: &[u8]| {
            let mut writer =
                ::bzip2::write::BzEncoder::new(Vec::new(), ::bzip2::Compression::best());
            writer.write_all(data).unwrap();
            writer.finish().unwrap()
        };
        let ours = |filter: Filter| {
            let mut writer = filter.encoder(Vec::new(), Some(1)).unwrap();
            writer.write_all(&tar).unwrap();
            writer.finish().unwrap()
        };
        let mut joined = stock(&tar[..5_000_001]);
        joined.extend(stock(b""));
        joined.extend(stock(&tar[5_000_001..]));
        let cases = [
            ("xz", ours(Filter::Xz)),
            ("bz2", ours(Filter::Bzip2)),
            ("stock.bz2", stock(&tar)),
            ("joined.bz2", joined),
        ];
        for (name, bytes) in cases {
            let path = dir.path().join(name);
            std::fs::write(&path, &bytes).unwrap();
            let options = OpenOptions::new().cache(IndexCache::new(dir.path().join("cache")));
            for cached in [false, true] {
                let index = ArchiveIndex::open_with(&path, &options).unwrap();
                assert_eq!(index.is_cached(), cached);
                let table = index.frames.clone().expect(name);
                assert_eq!(table.decoded_len(), tar.len() as u64, "{name}");
                assert_eq!(index.info().solid, Some(false));
                for (entry, wanted) in index.entries().zip(&contents) {
                    let Access::Framed { frames, .. } = index.access(entry.id).unwrap() else {
                        panic!("{name}");
                    };
                    let before = table.decodes();
                    let mut reader = index.read(entry.id).unwrap();
                    let mut all = Vec::new();
                    reader.read_to_end(&mut all).unwrap();
                    assert!(all == *wanted, "{name} {}", entry.name);
                    assert_eq!(table.decodes() - before, u64::from(frames), "{name}");
                    assert!((frames as usize) < table.frames());
                    let before = table.decodes();
                    let mut few = [0; 8];
                    reader.seek(SeekFrom::Start(1 << 20)).unwrap();
                    reader.read_exact(&mut few).unwrap();
                    assert_eq!(few, wanted[1 << 20..][..8]);
                    assert!(table.decodes() - before <= 1);
                }
            }

            // Damage near the end leaves the first member alone once there is a list of blocks.
            let index = ArchiveIndex::open_with(&path, &options).unwrap();
            let (format, store, facts) = (index.format, index.store, index.facts);
            let mut damaged = bytes.clone();
            let at = damaged.len() * 9 / 10;
            damaged[at] ^= 0x55;
            let source: Arc<dyn Source> = Recording::new(damaged);
            let index = ArchiveIndex::assemble(path.clone(), format, source, store, facts);
            let read = |id| {
                let mut all = Vec::new();
                let mut reader = index.read(EntryId(id)).unwrap();
                reader.read_to_end(&mut all).map(|_| all)
            };
            assert!(read(0).unwrap() == contents[0], "{name}");
            assert!(read(2).is_err(), "{name}");
        }

        // What isn't just bzip2 is read as before, and says the same.
        for (extra, reads) in [(&b"BZ junk"[..], false), (b"", true)] {
            let path = dir.path().join("odd.tar.bz2");
            let mut bytes = stock(&tar[..100_000]);
            bytes.extend_from_slice(extra);
            std::fs::write(&path, &bytes).unwrap();
            let new = ArchiveIndex::open(&path)
                .err()
                .map(|error| error.to_string());
            let mut old = Vec::new();
            let result = Filter::Bzip2
                .reader(&bytes[..])
                .unwrap()
                .read_to_end(&mut old);
            assert_eq!(result.is_ok(), reads);
            assert!(new.is_some(), "the tar itself is cut off");
        }
    }

    /// A `.tar.zst` that xc writes has a seek table, so a member is read
    /// by decoding only the frames that hold it, and opening it decodes
    /// only frames that hold headers.
    #[test]
    fn a_seekable_tar_zst_reads_a_member_from_its_own_frames() {
        use std::io::{Seek, SeekFrom};
        let dir = tempfile::tempdir().unwrap();
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut contents = Vec::new();
        let mut roots = Vec::new();
        for name in ["first", "second"] {
            // 9 MiB of text from a small vocabulary: compressible, but not
            // to nothing.
            let mut data = Vec::with_capacity(9 << 20);
            while data.len() < 9 << 20 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                data.extend_from_slice(format!("{} ", state % 5000).as_bytes());
            }
            data.truncate(9 << 20);
            std::fs::write(dir.path().join(name), &data).unwrap();
            roots.push((dir.path().join(name), PathBuf::from(name)));
            contents.push(data);
        }
        let out = dir.path().join("out.tar.zst");
        crate::codec::seekable::TEST_FRAME_SIZE.with(|size| size.set(Some(4 << 20)));
        Format::Tar(Filter::Zstd)
            .create(
                crate::Sink::File(&out),
                None,
                roots,
                false,
                &Progress::default(),
            )
            .unwrap();
        let bytes = std::fs::read(&out).unwrap();
        // Plain zstd reads it as one stream.
        let plain = zstd::decode_all(&bytes[..]).unwrap();

        let recording = Recording::new(bytes);
        let source: Arc<dyn Source> = recording.clone();
        let index = ArchiveIndex::scan(out.clone(), source, &Progress::default()).unwrap();
        let table = index.frames.clone().expect("a seek table");
        assert_eq!(table.frames(), 5, "18 MiB and headers in 4 MiB frames");
        assert_eq!(table.decoded_len(), plain.len() as u64);
        let info = index.info();
        assert_eq!(info.frames, Some(5));
        assert_eq!(info.solid, Some(false));
        // Headers are at 0, 9 MiB and 18 MiB, in frames 0, 2 and 4: the
        // scan read nothing of frames 1 and 3.
        let reads = recording.take();
        for frame in [1u64, 3] {
            let from = table.compressed_at(frame * (4 << 20));
            let to = table.compressed_at((frame + 1) * (4 << 20));
            assert!(
                reads
                    .iter()
                    .all(|&(offset, n)| offset + n as u64 <= from || offset >= to),
                "the scan read frame {frame} ({from}..{to}): {reads:?}"
            );
        }

        let second = index
            .entries()
            .find(|entry| entry.name == "second")
            .unwrap()
            .id;
        let record = index.store.records[second.0 as usize];
        let Access::Framed { frames, decoded } = index.access(second).unwrap() else {
            panic!("{:?}", index.access(second));
        };
        assert_eq!(frames, 3);
        // Frames 2 to 4; the last is short.
        assert_eq!(decoded, table.decoded_len() - (8 << 20));

        recording.take();
        let before = table.decodes();
        let mut reader = index.read(second).unwrap();
        assert!(reader.seeks_anywhere() && !reader.is_direct());
        let mut all = Vec::new();
        reader.read_to_end(&mut all).unwrap();
        assert_eq!(all, contents[1]);
        assert_eq!(table.decodes() - before, 3);
        let (first_frame, _) = table.span(record.data, record.size);
        let start = table.compressed_at(record.data);
        assert_eq!(first_frame.start, 2);
        let reads = recording.take();
        assert!(
            reads.iter().all(|&(offset, _)| offset >= start),
            "reads {reads:?} start before frame 2 at {start}"
        );

        // Back to the start, then the last bytes: one frame each.
        let before = table.decodes();
        let mut eight = [0u8; 8];
        reader.seek(SeekFrom::Start(0)).unwrap();
        reader.read_exact(&mut eight).unwrap();
        assert_eq!(eight, contents[1][..8]);
        reader.seek(SeekFrom::End(-8)).unwrap();
        reader.read_exact(&mut eight).unwrap();
        assert_eq!(eight, contents[1][(9 << 20) - 8..]);
        assert_eq!(table.decodes() - before, 2);

        // The whole member through the CRC-checked path, from the start.
        let mut again = index.read(second).unwrap();
        let mut whole = Vec::new();
        again.read_to_end(&mut whole).unwrap();
        assert_eq!(whole.len(), 9 << 20);
    }
}
