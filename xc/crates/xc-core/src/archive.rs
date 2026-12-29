//! Container selection and shared entry I/O for the archive frontends.
//!
//! A tar container may wrap a byte-stream filter. ZIP, 7z, and RAR
//! choose their entry codecs inside the container instead.

use crate::Sink;
use crate::browse::ArchiveSource;
use crate::browse::source::{FileSource, behind_program, seven_zip_start};
use crate::capabilities::Build;
use crate::codec::Filter;
use crate::entry::{self, Entry, EntryContent, Source, WalkDecision, WalkSettings};
use crate::error::{Context, Result, require};
#[cfg(feature = "libarchive")]
use crate::native;
use crate::progress::Phase;
use crate::progress::Progress;
use crate::tarball;
use crate::{Error, ErrorKind};
use std::borrow::Cow;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

// File-type bits in the archive headers, independent of the host C runtime's file types.
pub(crate) const MODE_TYPE: u32 = 0o170000;
pub(crate) const MODE_FILE: u32 = 0o100000;
pub(crate) const MODE_DIR: u32 = 0o040000;
pub(crate) const MODE_LINK: u32 = 0o120000;

/// Recover the stored archive bytes of an internal path (see `platform::os_str`).
pub(crate) fn member_bytes(name: &OsStr) -> Cow<'_, [u8]> {
    #[cfg(unix)]
    return Cow::Borrowed(name.as_encoded_bytes());
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        if let Some(text) = name.to_str() {
            return Cow::Borrowed(text.as_bytes());
        }
        let mut bytes = Vec::new();
        for unit in char::decode_utf16(name.encode_wide()) {
            match unit {
                Ok(c) => bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
                Err(e) if (0xdc80..=0xdcff).contains(&e.unpaired_surrogate()) => {
                    bytes.push(e.unpaired_surrogate() as u8);
                }
                Err(_) => return Cow::Borrowed(name.as_encoded_bytes()),
            }
        }
        Cow::Owned(bytes)
    }
}

/// Write member separators in the portable archive spelling.
pub(crate) fn stored_member_bytes(path: &Path) -> Cow<'_, [u8]> {
    let bytes = member_bytes(path.as_os_str());
    #[cfg(windows)]
    if bytes.contains(&b'\\') {
        return Cow::Owned(
            bytes
                .iter()
                .map(|&c| if c == b'\\' { b'/' } else { c })
                .collect(),
        );
    }
    bytes
}

/// An archive format: a container, and for tar its compression filter.
///
/// What a format can do in this build is [`Format::support`].
///
/// ```
/// use std::path::Path;
/// use xc_core::archive::Format;
/// use xc_core::codec::Filter;
///
/// assert_eq!(Format::from_path(Path::new("a.tar.zst")), Some(Format::Tar(Filter::Zstd)));
/// assert_eq!(Format::detect(b"PK\x03\x04"), Format::Zip);
/// assert_eq!(Format::detect(b"\x1f\x8b"), Format::Tar(Filter::Gzip));
/// ```
///
/// # Example
///
/// ```
/// use std::path::Path;
/// use xc_core::archive::Format;
/// use xc_core::codec::Filter;
///
/// let format = Format::from_path(Path::new("backup.TGZ")).unwrap();
/// assert_eq!(format, Format::Tar(Filter::Gzip));
/// assert_eq!(format.suffixes()[0], ".tar.gz");
/// assert_eq!(Format::detect(b"PK\x03\x04"), Format::Zip);
///
/// // Refuse a request before it starts.
/// assert!(format.check_create(Some(9)).is_ok());
/// assert!(format.check_create(Some(42)).is_err());
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    /// A tar archive, through a byte-stream [`Filter`] (`Filter::None` for plain tar).
    Tar(Filter),
    /// A ZIP archive. Needs the `libarchive` feature.
    Zip,
    /// A 7z archive. Needs the `libarchive` feature.
    SevenZip,
    /// A RAR archive. Reading needs the `libarchive` feature; creating also
    /// needs `rar-create` and RARLAB's `rar` program.
    Rar,
    /// A read-only archive handled by libarchive.
    ReadOnly,
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadAccess {
    Stream,
    SeekableFile,
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WriteAccess {
    /// Writes directly to a byte sink, which can be stdout.
    Stream,
    /// Takes a byte sink but may stage compressed data before writing it.
    BufferedStream,
    /// Runs a helper in a temporary workspace, then copies to the sink.
    Staged { helper: &'static str },
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Metadata {
    /// Tar modes, timestamps and links, with extensions controlled by the tar dialect.
    TarRecords,
    /// Container modes, timestamps and symlinks. No tar-specific restore metadata.
    UnixBasics,
    /// Only regular files and directories. Staging copies a subset of attributes.
    StagedFilesAndDirectories,
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputProgress {
    /// Counts bytes consumed from each file, even when output is buffered.
    PerFile,
    /// Can report phases and a final count, but no live per-file counts.
    Phases,
}

// How the frontends drive a format. Callers use [`Format::support`].
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capabilities {
    pub read: ReadAccess,
    pub write: WriteAccess,
    /// Can skip unread payload by seeking over raw tar records when the
    /// source supports it. Not the same as requiring a seekable input.
    pub seek_records: bool,
    pub read_metadata: Metadata,
    pub write_metadata: Metadata,
    pub input_progress: InputProgress,
}

/// Containers that libarchive reads, recognized by their signatures. The
/// detection itself needs no libarchive.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Container {
    Zip,
    SevenZip,
    Rar,
    /// A read-only archive handled by libarchive.
    ReadOnly,
}

impl Container {
    pub fn detect(prefix: &[u8]) -> Option<Self> {
        // An empty ZIP64 archive can start with its 64-bit end record.
        if [b"PK\x03\x04", b"PK\x05\x06", b"PK\x06\x06", b"PK\x07\x08"]
            .into_iter()
            .any(|magic| prefix.starts_with(magic))
        {
            Some(Self::Zip)
        } else if prefix.starts_with(&[55, 122, 188, 175, 39, 28]) {
            Some(Self::SevenZip)
        } else if prefix.starts_with(&[82, 97, 114, 33, 26, 7]) {
            Some(Self::Rar)
        } else if crate::read_only::detect(prefix).is_some() {
            Some(Self::ReadOnly)
        } else {
            None
        }
    }
}

const NO_LIBARCHIVE: &str =
    "ZIP, 7z and RAR need libarchive, and this build has the libarchive feature turned off";

const NO_RAR_CREATE: &str =
    "creating RAR archives needs the rar-create feature, which this build has turned off";

impl Format {
    pub(crate) const ALL: [Self; 10] = [
        Self::Tar(Filter::None),
        Self::Tar(Filter::Gzip),
        Self::Tar(Filter::Bzip2),
        Self::Tar(Filter::Bzip3),
        Self::Tar(Filter::Xz),
        Self::Tar(Filter::Zstd),
        Self::Tar(Filter::Lz4),
        Self::Zip,
        Self::SevenZip,
        Self::Rar,
    ];

    #[doc(hidden)]
    pub const fn capabilities(self) -> Capabilities {
        use {InputProgress::*, Metadata::*, ReadAccess::SeekableFile, WriteAccess::*};
        match self {
            Self::Tar(filter) => Capabilities {
                read: ReadAccess::Stream,
                write: Stream,
                seek_records: matches!(filter, Filter::None),
                read_metadata: TarRecords,
                write_metadata: TarRecords,
                input_progress: PerFile,
            },
            Self::Zip | Self::SevenZip | Self::ReadOnly => Capabilities {
                read: SeekableFile,
                write: if matches!(self, Self::Zip) {
                    Stream
                } else {
                    BufferedStream
                },
                seek_records: false,
                read_metadata: UnixBasics,
                write_metadata: UnixBasics,
                input_progress: PerFile,
            },
            Self::Rar => Capabilities {
                read: SeekableFile,
                write: Staged { helper: "rar" },
                seek_records: false,
                read_metadata: UnixBasics,
                write_metadata: StagedFilesAndDirectories,
                input_progress: Phases,
            },
        }
    }

    /// Whether this build can create the format at `level`. Does no I/O, so
    /// a request can be refused before it starts.
    /// The checks come from [`Format::support_with`], so they agree with
    /// what [`crate::capabilities`] reports.
    pub fn check_create(self, level: Option<u32>) -> Result<()> {
        if self == Self::ReadOnly {
            return Err(Error::unsupported_format(
                "this archive family is read-only",
            ));
        }
        let Self::Tar(filter) = self else {
            let support = self.support_with(&Build::compiled());
            if !support.create.is_available() {
                let reason = if self == Self::Rar {
                    NO_RAR_CREATE
                } else {
                    NO_LIBARCHIVE
                };
                crate::error::fail!(ErrorKind::UnsupportedFormat, "{reason}");
            }
            let levels = support.levels.expect("ZIP, 7z and RAR take levels");
            let prefix = if self == Self::Rar { "RAR c" } else { "c" };
            require!(
                level.is_none_or(|level| levels.contains(level)),
                ErrorKind::InvalidRequest,
                "{prefix}ompression level must be between {} and {}",
                levels.min,
                levels.max
            );
            return Ok(());
        };
        filter.check_available()?;
        filter.check_level(level)
    }

    /// The format a file name's extension names, such as `.tar.gz` or `.7z`,
    /// ignoring case. `-` (standard input or output) is plain tar. None for
    /// an extension xc does not know.
    pub fn from_path(path: &Path) -> Option<Self> {
        if path == Path::new("-") {
            return Some(Self::Tar(Filter::None));
        }
        let name = path.as_os_str().to_string_lossy().to_ascii_lowercase();
        Self::ALL.into_iter().find(|format| {
            format
                .suffixes()
                .iter()
                .any(|suffix| name.ends_with(suffix))
        })
    }

    /// The output suffixes that select this format, most common first.
    pub const fn suffixes(self) -> &'static [&'static str] {
        match self {
            Self::Tar(Filter::None) => &[".tar"],
            Self::Tar(Filter::Gzip) => &[".tar.gz", ".tgz"],
            Self::Tar(Filter::Bzip2) => &[".tar.bz2", ".tbz", ".tbz2"],
            Self::Tar(Filter::Bzip3) => &[".tar.bz3", ".tbz3"],
            Self::Tar(Filter::Xz) => &[".tar.xz", ".txz"],
            Self::Tar(Filter::Zstd) => &[".tar.zst", ".tar.zstd", ".tzst"],
            Self::Tar(Filter::Lz4) => &[".tar.lz4", ".tlz4"],
            Self::Zip => &[".zip"],
            Self::SevenZip => &[".7z"],
            Self::Rar => &[".rar"],
            Self::ReadOnly => &[],
        }
    }

    /// The format whose signature `prefix` starts with; plain tar when none matches.
    pub fn detect(prefix: &[u8]) -> Self {
        match Container::detect(prefix) {
            Some(Container::Zip) => Self::Zip,
            Some(Container::SevenZip) => Self::SevenZip,
            Some(Container::Rar) => Self::Rar,
            Some(Container::ReadOnly) => Self::ReadOnly,
            None => Self::Tar(Filter::detect(prefix)),
        }
    }

    #[doc(hidden)]
    pub fn payload_total(self, sources: &[Source]) -> Result<Option<u64>> {
        if self == Self::Zip && crate::macos_metadata::enabled() {
            return Ok(None);
        }
        if self.capabilities().input_progress == InputProgress::Phases {
            // RARLAB does not expose a trustworthy live count. Measure the
            // exact byte total while staging, not by assuming every input
            // path will turn into a regular file.
            return Ok(None);
        }
        if matches!(self, Self::Tar(_)) {
            return tarball::total(sources).map(Some);
        }
        sources
            .iter()
            .try_fold(0u64, |sum, source| {
                sum.checked_add(source.entry.size)
                    .ok_or_else(crate::error::input_size_overflow)
            })
            .map(Some)
    }

    #[doc(hidden)]
    /// Create using XC's atomic publication policy for named destinations.
    /// All current writers accept a stream, but staged writers may emit late.
    pub fn create(
        self,
        destination: Sink<'_>,
        level: Option<u32>,
        roots: impl IntoIterator<Item = (PathBuf, PathBuf)>,
        overwrite: bool,
        progress: &Progress,
    ) -> Result<()> {
        let output = destination
            .path()
            .map(crate::canonical_output)
            .transpose()?
            .flatten();
        let outputs = output.as_deref().into_iter().collect::<Vec<_>>();
        let sources = entry::walk_sources(
            roots,
            &outputs,
            WalkSettings {
                depth_limit: usize::MAX,
                archive_inode: destination.stream_file(),
                // A job's caller decides whether to show it.
                report_output: true,
                ..WalkSettings::default()
            },
            |_| Ok(WalkDecision::Include),
            |_, _, _| true,
        )?;
        require!(
            !sources.is_empty(),
            ErrorKind::InvalidRequest,
            "no archive inputs"
        );
        progress.start(self.payload_total(&sources)?);
        crate::write_output(destination, overwrite, None, |output| {
            self.encode(&mut progress.writer(output), level, &sources, progress)
        })?;
        progress.finish();
        Ok(())
    }

    #[doc(hidden)]
    pub fn encode(
        self,
        output: &mut dyn Write,
        level: Option<u32>,
        sources: &[Source],
        progress: &Progress,
    ) -> Result<()> {
        self.encode_with(
            output,
            level,
            crate::codec::ArchiveCompression::default(),
            None,
            sources,
            progress,
        )
        .map(|_| ())
    }

    /// [`encode`](Self::encode), which also returns the index of a seekable tar.zst.
    #[doc(hidden)]
    pub fn encode_with_index(
        self,
        output: &mut dyn Write,
        level: Option<u32>,
        sources: &[Source],
        progress: &Progress,
    ) -> Result<Option<crate::codec::ZstdSeekIndex>> {
        self.encode_with(
            output,
            level,
            crate::codec::ArchiveCompression::default(),
            None,
            sources,
            progress,
        )
    }

    pub(crate) fn encode_with(
        self,
        output: &mut dyn Write,
        level: Option<u32>,
        compression: crate::codec::ArchiveCompression,
        reproducible: Option<filetime::FileTime>,
        sources: &[Source],
        progress: &Progress,
    ) -> Result<Option<crate::codec::ZstdSeekIndex>> {
        match self {
            Self::Tar(filter) => {
                return filter.encode_archive_with(
                    output,
                    level,
                    compression,
                    |writer| match reproducible {
                        Some(stamp) => {
                            let metadata = crate::reproducible::metadata(stamp)?;
                            let settings =
                                tarball::CreateSettings::new(tarball::Style::Gnu, &metadata);
                            tarball::create_with(writer, sources, progress, None, settings)
                        }
                        None => tarball::create_everyday(writer, sources, progress),
                    },
                    || progress.phase(crate::progress::Phase::FinishingCompression),
                );
            }
            Self::Zip if reproducible.is_some() => {
                // Its writer goes back to fill in sizes.
                let mut staged = tempfile::tempfile()?;
                crate::reproducible::write_zip(&mut staged, level, sources, progress, None)?;
                staged.rewind()?;
                crate::copy(&mut staged, output)?;
                Ok(())
            }
            #[cfg(feature = "libarchive")]
            Self::Zip => native::create(output, Container::Zip, level, sources, progress),
            #[cfg(feature = "libarchive")]
            Self::SevenZip => native::create(output, Container::SevenZip, level, sources, progress),
            #[cfg(not(feature = "libarchive"))]
            Self::Zip | Self::SevenZip => {
                crate::error::fail!(ErrorKind::UnsupportedFormat, "{NO_LIBARCHIVE}")
            }
            Self::ReadOnly => Err(Error::unsupported_format(
                "this archive family is read-only",
            )),
            #[cfg(feature = "rar-create")]
            Self::Rar => native::rar_create(output, level, sources, progress),
            #[cfg(not(feature = "rar-create"))]
            Self::Rar => crate::error::fail!(ErrorKind::UnsupportedFormat, "{NO_RAR_CREATE}"),
        }?;
        Ok(None)
    }
}

/// A writer for a single member while converting an archive.
#[doc(hidden)]
pub type MemberSink<'a> =
    dyn FnMut(&Entry, Option<(u32, u32)>, &mut dyn EntryContent) -> Result<()> + 'a;

/// Encode an archive from a sequential producer without an extracted tree.
#[doc(hidden)]
pub fn encode_members(
    format: Format,
    output: &mut dyn Write,
    level: Option<u32>,
    progress: &Progress,
    feed: impl FnOnce(&mut MemberSink<'_>) -> Result<()>,
) -> Result<()> {
    encode_members_with_index(format, output, level, progress, feed)?;
    Ok(())
}

/// Encode members and return the seek index for a zstd tar output.
#[doc(hidden)]
pub fn encode_members_with_index(
    format: Format,
    output: &mut dyn Write,
    level: Option<u32>,
    progress: &Progress,
    feed: impl FnOnce(&mut MemberSink<'_>) -> Result<()>,
) -> Result<Option<crate::codec::ZstdSeekIndex>> {
    match format {
        Format::Tar(filter) => filter.encode_archive_with_index(
            output,
            level,
            |writer| {
                let mut archive = tar::Builder::new(writer);
                feed(&mut |entry, owner, data| {
                    use crate::entry::Kind;
                    let _ = crate::entry::stripped(&entry.path, 0)?;
                    let mut header = tar::Header::new_gnu();
                    header.set_mode(entry.mode);
                    if let Some((uid, gid)) = owner {
                        header.set_uid(uid.into());
                        header.set_gid(gid.into());
                    }
                    if let Some(time) = entry.mtime {
                        header.set_mtime(time.unix_seconds().max(0) as u64);
                    }
                    progress.file(&entry.path, Some(entry.size));
                    if matches!(entry.kind, Kind::File | Kind::Directory | Kind::Symlink(_)) {
                        tarball::append_kept(&mut archive, entry, data.take_attributes())?;
                    }
                    match &entry.kind {
                        Kind::File => {
                            header.set_entry_type(tar::EntryType::Regular);
                            header.set_size(entry.size);
                            let mut data = progress.reader(data).take(entry.size);
                            archive.append_data(&mut header, &entry.path, &mut data)?;
                            if data.limit() != 0 {
                                return Err(Error::corrupt("archive member was truncated"));
                            }
                        }
                        Kind::Directory => {
                            header.set_entry_type(tar::EntryType::Directory);
                            header.set_size(0);
                            archive.append_data(&mut header, &entry.path, std::io::empty())?;
                        }
                        Kind::Symlink(target) | Kind::Hardlink(target) => {
                            header.set_entry_type(if matches!(entry.kind, Kind::Symlink(_)) {
                                tar::EntryType::Symlink
                            } else {
                                tar::EntryType::Link
                            });
                            header.set_size(0);
                            archive.append_link(&mut header, &entry.path, target)?;
                        }
                        Kind::Unsupported => {
                            return Err(Error::unsupported_format(
                                "unsupported archive member type",
                            ));
                        }
                    }
                    progress.file_done();
                    Ok(())
                })?;
                progress.phase(Phase::FinalizingArchive);
                archive.finish()?;
                Ok(())
            },
            || progress.phase(Phase::FinishingCompression),
        ),
        #[cfg(feature = "libarchive")]
        Format::Zip | Format::SevenZip => native::create_members(
            output,
            if format == Format::Zip {
                Container::Zip
            } else {
                Container::SevenZip
            },
            level,
            progress,
            feed,
        )
        .map(|()| None),
        #[cfg(not(feature = "libarchive"))]
        Format::Zip | Format::SevenZip => {
            crate::error::fail!(ErrorKind::UnsupportedFormat, "{NO_LIBARCHIVE}")
        }
        Format::ReadOnly => Err(Error::unsupported_format(
            "this archive family is read-only",
        )),
        #[cfg(feature = "rar-create")]
        Format::Rar => {
            // RARLAB's command takes a tree, not an entry stream. Only this
            // format needs to stage members on disk before encoding.
            let stage = tempfile::tempdir()?;
            let mut extractor = crate::entry::Extractor::new(stage.path(), false, false, 0)?;
            feed(&mut |entry, _, data| {
                extractor.entry_with(entry, data, crate::entry::Restore::default())
            })?;
            extractor.finish()?;
            let mut roots = std::fs::read_dir(stage.path())?
                .map(|item| {
                    let item = item?;
                    Ok((item.path(), PathBuf::from(item.file_name())))
                })
                .collect::<std::io::Result<Vec<_>>>()?;
            roots.sort();
            format.create(
                Sink::Stream {
                    writer: output,
                    file: None,
                },
                level,
                roots,
                false,
                progress,
            )?;
            Ok(None)
        }
        #[cfg(not(feature = "rar-create"))]
        Format::Rar => crate::error::fail!(ErrorKind::UnsupportedFormat, "{NO_RAR_CREATE}"),
    }
}

#[doc(hidden)]
/// Detect an archive by content and visit entries without materializing
/// their payloads. The adapter drains and validates any unread data.
pub fn visit(
    path: &Path,
    visitor: impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()>,
) -> Result<()> {
    visit_impl(path, None, None, VisitMode::Contents, |_| true, visitor)
}

/// Visit members using the name bytes stored in the archive.
#[doc(hidden)]
pub fn visit_stored(
    path: &Path,
    visitor: impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()>,
) -> Result<()> {
    visit_impl(path, None, None, VisitMode::StoredNames, |_| true, visitor)
}

pub(crate) fn visit_with_progress(
    path: &Path,
    file: Option<File>,
    progress: &Progress,
    phase: Phase,
    visitor: impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()>,
) -> Result<()> {
    visit_with_progress_hint(path, file, progress, phase, None, visitor)
}

pub(crate) fn visit_with_progress_hint(
    path: &Path,
    file: Option<File>,
    progress: &Progress,
    phase: Phase,
    hint: Option<u64>,
    visitor: impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()>,
) -> Result<()> {
    visit_impl(
        path,
        file,
        progress.is_active().then_some((progress, phase, hint)),
        VisitMode::Contents,
        |_| true,
        visitor,
    )
}

pub(crate) fn visit_selected(
    path: &Path,
    progress: &Progress,
    include: impl FnMut(&Entry) -> bool,
    visitor: impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()>,
) -> Result<()> {
    visit_impl(
        path,
        None,
        progress
            .is_active()
            .then_some((progress, Phase::Reading, None)),
        VisitMode::Contents,
        include,
        visitor,
    )
}

/// Visit members for a visitor that reads each one to its end and records the damaged ones, as
/// `native::visit` describes.
pub(crate) fn visit_past_damage(
    path: &Path,
    file: Option<File>,
    progress: &Progress,
    include: impl FnMut(&Entry) -> bool,
    visitor: impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()>,
) -> Result<()> {
    visit_impl(
        path,
        file,
        progress
            .is_active()
            .then_some((progress, Phase::Reading, None)),
        VisitMode::Salvage,
        include,
        visitor,
    )
}

/// Test a named compressed file when its content is a raw stream. Archives
/// retain their structural checks, including when a compressed tar has a bare suffix.
pub(crate) fn test_named_stream(path: &Path, progress: &Progress) -> Result<bool> {
    use crate::platform::FileReadAt as _;

    let Some(filter) = Filter::from_suffix(path).filter(|_| Format::from_path(path).is_none())
    else {
        return Ok(false);
    };
    if !std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return Ok(false);
    }
    let mut file = File::open(path)?;
    let mut magic = [0; 8];
    let read = file.read_at(&mut magic, 0)?;
    if Filter::detect(&magic[..read]) != filter {
        return Ok(false);
    }

    file.rewind()?;
    let mut first = Vec::with_capacity(512);
    filter
        .reader(&mut file)?
        .take(512)
        .read_to_end(&mut first)?;
    // The initial block can be a tar header or the zero block of an empty
    // tar. An incomplete ustar header also belongs to the archive reader.
    if crate::browse::is_tar_header(&first)
        || first.get(257..262) == Some(b"ustar")
        || (first.len() == 512 && first.iter().all(|&byte| byte == 0))
    {
        return Ok(false);
    }

    file.rewind()?;
    progress.begin(Some(file.metadata()?.len()), Phase::Reading);
    progress.file(path.file_name().map(Path::new).unwrap_or(path), None);
    let mut reader = filter.reader(progress.reader(file))?;
    crate::copy(&mut reader, &mut std::io::sink())?;
    progress.file_done();
    progress.finish();
    Ok(true)
}

/// Walk every selected member and require the archive's structural end records.
pub(crate) fn visit_integrity(
    path: &Path,
    file: Option<File>,
    progress: &Progress,
    keep_going: bool,
    include: impl FnMut(&Entry) -> bool,
    visitor: impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()>,
) -> Result<()> {
    visit_impl(
        path,
        file,
        progress
            .is_active()
            .then_some((progress, Phase::Reading, None)),
        VisitMode::Integrity { keep_going },
        include,
        visitor,
    )
}

#[derive(Clone, Copy)]
enum VisitMode {
    Contents,
    StoredNames,
    Salvage,
    Integrity { keep_going: bool },
}

/// An archive, opened for reading once.
pub(crate) enum Input {
    /// A regular file, or a copy of a pipe whose format has to be read at any offset.
    File(File),
    /// A tar or age file from a pipe.
    Stream(Stream),
}

/// An archive that can only be read forward: only tar and age are.
pub(crate) struct Stream {
    prefix: Vec<u8>,
    input: Box<dyn Read>,
}

impl Input {
    /// Open the archive in `file`, or else at `path`, where `-` is standard input. A ZIP, 7z or RAR
    /// from a pipe goes to a temporary file first: its directory is at its end, and without that a
    /// ZIP's links, permissions and deleted members are not known.
    pub fn open(
        path: &Path,
        file: Option<File>,
        progress: Option<(&Progress, Option<u64>)>,
    ) -> Result<Self> {
        let input: Box<dyn Read> = match file {
            None if path == Path::new("-") => Box::new(crate::open_input(path)?),
            file => {
                let file = match file {
                    Some(file) => file,
                    None => crate::browse::volumes::open(path)?,
                };
                if file.metadata()?.is_file() {
                    return Ok(Self::File(file));
                }
                Box::new(BufReader::new(file))
            }
        };
        let (prefix, input) = crate::probe(input)?;
        if prefix.is_empty() {
            return Err(empty_input());
        }
        let stream = Stream {
            input: Box::new(input),
            prefix,
        };
        if stream.is_age() || stream.filter().is_some() {
            return Ok(Self::Stream(stream));
        }
        stream.spool(progress).map(Self::File)
    }
}

impl Stream {
    pub fn is_age(&self) -> bool {
        crate::envelope::is_age(&self.prefix)
    }

    /// How a tar is compressed. None for formats that are not tar.
    pub fn filter(&self) -> Option<Filter> {
        match Format::detect(&self.prefix) {
            Format::Tar(filter) => Some(filter),
            _ => None,
        }
    }

    /// Copy it to a temporary file that has no name.
    pub fn spool(mut self, progress: Option<(&Progress, Option<u64>)>) -> Result<File> {
        use std::io::Seek;
        let mut spool = crate::platform::temporary_file()
            .context("creating a temporary copy of the archive")?;
        match progress {
            Some((progress, hint)) => {
                progress.begin(hint, Phase::Reading);
                crate::copy(&mut progress.reader(&mut self.input), &mut spool)
            }
            None => crate::copy(&mut self.input, &mut spool),
        }
        .context("copying the archive to a temporary file")?;
        spool.rewind()?;
        Ok(spool)
    }

    pub fn visit(
        self,
        report: Option<(&Progress, Phase, Option<u64>)>,
        visitor: impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()>,
    ) -> Result<()> {
        if self.is_age() {
            return visit_age(self.input, None, report, visitor);
        }
        let Some(filter) = self.filter() else {
            unreachable!("only tar and age are read forward")
        };
        visit_tar(
            filter,
            self.input,
            report.and_then(|(_, _, hint)| hint),
            report.map(|(progress, phase, _)| (progress, phase)),
            visitor,
        )
    }
}

fn visit_impl(
    path: &Path,
    file: Option<File>,
    report: Option<(&Progress, Phase, Option<u64>)>,
    mode: VisitMode,
    include: impl FnMut(&Entry) -> bool,
    visitor: impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()>,
) -> Result<()> {
    let progress = report.map(|(progress, _, hint)| (progress, hint));
    let file = match Input::open(path, file, progress)? {
        Input::File(file) => file,
        Input::Stream(stream) => return stream.visit(report, visit_if(include, visitor)),
    };
    let mut input = BufReader::new(file);
    let (prefix, _) = crate::probe(&mut input)?;
    if prefix.is_empty() {
        return Err(crate::archive::empty_input());
    }
    if crate::envelope::is_age(&prefix) {
        let metadata = input.get_ref().metadata()?;
        // PQ4.4: the plaintext of a file can be read at any offset, as ZIP and 7z need.
        let age = crate::envelope::Unlocked::open(FileSource::open(input.into_inner())?)?;
        let (prefix, plain) = crate::probe(age.stream())?;
        if prefix.is_empty() {
            return Err(empty_age());
        }
        let format = Format::detect(&prefix);
        if let Format::Tar(filter) = format {
            return visit_tar(
                filter,
                plain,
                Some(metadata.len()),
                report.map(|(progress, phase, _)| (progress, phase)),
                visit_if(include, visitor),
            );
        }
        drop(plain);
        return visit_container(
            path,
            Arc::new(age.seekable()?),
            format,
            report,
            mode,
            include,
            visitor,
        );
    }
    let mut format = Format::detect(&prefix);
    if format == Format::Tar(Filter::None) && input.get_ref().metadata()?.is_file() {
        use crate::platform::FileReadAt as _;
        let len = input.get_ref().metadata()?.len();
        if read_only_disk(len, |at, buf| input.get_ref().read_at(buf, at))? {
            format = Format::ReadOnly;
        } else if is_program(&prefix)
            && prefixed_zip_tail(len, |at, buf| input.get_ref().read_at(buf, at))?
        {
            format = Format::Zip;
        } else if is_program(&prefix)
            && seven_zip_start(&*FileSource::open(input.get_ref().try_clone()?)?)?.is_some()
        {
            format = Format::SevenZip;
        }
    }
    if let Format::Tar(filter) = format {
        let expected = report
            .and_then(|_| input.get_ref().metadata().ok())
            .filter(std::fs::Metadata::is_file)
            .map(|metadata| metadata.len())
            .or_else(|| report.and_then(|(_, _, hint)| hint));
        return visit_tar(
            filter,
            Cursor::new(prefix).chain(input),
            expected,
            report.map(|(progress, phase, _)| (progress, phase)),
            visit_if(include, visitor),
        );
    }
    let file = input.into_inner();
    require!(
        file.metadata()?.is_file(),
        ErrorKind::InvalidRequest,
        "archive format needs a seekable file"
    );
    let mut source = FileSource::open(file)?;
    if format == Format::SevenZip {
        source = behind_program(&source)?;
    }
    visit_container(path, source, format, report, mode, include, visitor)
}

/// Visit the members of an archive that has to be read at any offset.
#[allow(clippy::too_many_arguments)]
fn visit_container(
    path: &Path,
    source: Arc<dyn ArchiveSource>,
    format: Format,
    report: Option<(&Progress, Phase, Option<u64>)>,
    mode: VisitMode,
    include: impl FnMut(&Entry) -> bool,
    visitor: impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()>,
) -> Result<()> {
    if format == Format::Zip && matches!(mode, VisitMode::Integrity { .. }) {
        // Libarchive can read local ZIP records without seeing a complete central
        // directory. That is useful for salvage, but cannot certify an archive.
        let mut input = crate::browse::source::Cursor::whole(source.clone());
        crate::browse::check_zip_end(&mut input, source.len())
            .map_err(|error| error.in_archive(path))?;
    }
    let stored_names = matches!(mode, VisitMode::StoredNames);
    let past_damage = matches!(
        mode,
        VisitMode::Integrity { keep_going: true } | VisitMode::Salvage
    );
    let native = match format {
        Format::Tar(_) => unreachable!("tar is read as a stream"),
        Format::Zip => Container::Zip,
        Format::SevenZip => Container::SevenZip,
        Format::Rar => Container::Rar,
        Format::ReadOnly => Container::ReadOnly,
    };
    if let Some((progress, phase, _)) = report {
        // Native readers can seek or buffer work internally. No byte total
        // is implied by their current position in the archive.
        progress.begin(None, phase);
    }
    #[cfg(feature = "libarchive")]
    {
        #[cfg(target_os = "macos")]
        let appledouble = format == Format::Zip && crate::macos_metadata::enabled();
        #[cfg(not(target_os = "macos"))]
        let appledouble = false;
        if format == Format::SevenZip || appledouble {
            let index = crate::browse::ArchiveIndex::open_source(
                path,
                source.clone(),
                None,
                &crate::browse::OpenOptions::new(),
            )?;
            #[cfg(target_os = "macos")]
            if appledouble {
                for info in index
                    .entries()
                    .filter(|info| crate::macos_metadata::is_sidecar(Path::new(&info.name)))
                {
                    crate::limits::check(
                        info.size,
                        crate::macos_metadata::MAXIMUM_BYTES,
                        "AppleDouble metadata bytes",
                    )?;
                }
            }
            if index.has_protected_7z() && !past_damage {
                return crate::browse::visit_protected_7z(&index, include, visitor);
            }
            if index.has_protected_7z() {
                let mut include = include;
                let mut visitor = visitor;
                for info in index.entries() {
                    crate::check_interrupt()?;
                    let entry = index.extraction_entry(&info);
                    if !include(&entry) {
                        continue;
                    }
                    if matches!(entry.kind, crate::entry::Kind::File) {
                        let mut reader = match index.read(info.id) {
                            Ok(reader) => Ok(reader),
                            Err(error) if past_damage => Err(FailedRead(Some(error))),
                            Err(error) => return Err(error),
                        };
                        let mut data: &mut dyn Read = match &mut reader {
                            Ok(reader) => reader,
                            Err(failed) => failed,
                        };
                        visitor(&entry, &mut data)?;
                        let rest = crate::copy(&mut data, &mut std::io::sink())
                            .map_err(Error::from)
                            .map_err(|error| error.at_member(&entry.path));
                        if !past_damage {
                            rest?;
                        }
                    } else {
                        let mut empty = std::io::empty();
                        let mut data: &mut dyn Read = &mut empty;
                        visitor(&entry, &mut data)?;
                    }
                }
                return Ok(());
            }
        }
        native::visit(&source, native, stored_names, past_damage, include, visitor)?;
        Ok(())
    }
    #[cfg(not(feature = "libarchive"))]
    {
        let _ = (
            source,
            path,
            include,
            visitor,
            native,
            stored_names,
            past_damage,
        );
        crate::error::fail!(ErrorKind::UnsupportedFormat, "{NO_LIBARCHIVE}")
    }
}

/// The contents of a member that could not be opened: its first read fails with the reason.
pub(crate) struct FailedRead(pub Option<Error>);

impl Read for FailedRead {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        self.0
            .take()
            .map_or(Ok(0), |error| Err(std::io::Error::other(error)))
    }
}

/// PQ1.2: visit the archive inside an age file as it decrypts. Only tar formats stream.
pub(crate) fn visit_age(
    input: impl Read,
    expected: Option<u64>,
    report: Option<(&Progress, Phase, Option<u64>)>,
    visitor: impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()>,
) -> Result<()> {
    let (prefix, plain) = crate::probe(crate::envelope::decrypt(input)?)?;
    if prefix.is_empty() {
        return Err(empty_age());
    }
    let Format::Tar(filter) = Format::detect(&prefix) else {
        return Err(Error::invalid_request(
            "ZIP, 7z and RAR input inside age needs an archive file",
        ));
    };
    let expected = expected.or_else(|| report.and_then(|(_, _, hint)| hint));
    visit_tar(
        filter,
        plain,
        expected,
        report.map(|(progress, phase, _)| (progress, phase)),
        visitor,
    )
}

fn empty_age() -> Error {
    Error::new(ErrorKind::NotAnArchive, "the age file is empty")
}

fn visit_if(
    mut include: impl FnMut(&Entry) -> bool,
    mut visit: impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()>,
) -> impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()> {
    move |entry, data| {
        if include(entry) {
            visit(entry, data)?;
        }
        Ok(())
    }
}

pub(crate) fn visit_tar(
    filter: Filter,
    input: impl Read,
    expected: Option<u64>,
    report: Option<(&Progress, Phase)>,
    visitor: impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()>,
) -> Result<()> {
    if let Some((progress, phase)) = report {
        progress.begin(expected, phase);
        visit_tar_data(filter, progress.reader(input), visitor)
    } else {
        visit_tar_data(filter, input, visitor)
    }
}

fn visit_tar_data(
    filter: Filter,
    input: impl Read,
    mut visitor: impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()>,
) -> Result<()> {
    let mut decoded = decode_tar(filter, input)?;
    tarball::visit_metadata(&mut decoded, false, |entry, header, _, data| {
        if matches!(header.entry_type().as_byte(), b'V' | b'g') {
            return Ok(());
        }
        visitor(&crate::browse::tar_entry(entry), data)
    })
    .map_err(|error| tar_error(filter, error, &mut decoded))
}

/// ISO9660 volume descriptors and the DMG footer sit outside the data prefix.
pub(crate) fn read_only_disk(
    len: u64,
    mut read: impl FnMut(u64, &mut [u8]) -> std::io::Result<usize>,
) -> std::io::Result<bool> {
    let mut magic = [0; 5];
    if len >= 32774 && read(32769, &mut magic)? == 5 && matches!(&magic, b"CD001" | b"BEA01") {
        return Ok(true);
    }
    Ok(len >= 512 && read(len - 512, &mut magic[..4])? == 4 && &magic[..4] == b"koly")
}

/// Whether a file starts as a program does: it may have an archive behind it.
pub(crate) fn is_program(prefix: &[u8]) -> bool {
    const MAGIC: [&[u8]; 8] = [
        b"MZ",
        b"\x7fELF",
        // macOS: 64 and 32 bits in either byte order, and for more than one processor.
        b"\xcf\xfa\xed\xfe",
        b"\xce\xfa\xed\xfe",
        b"\xfe\xed\xfa\xcf",
        b"\xfe\xed\xfa\xce",
        b"\xca\xfe\xba\xbe",
        b"\xca\xfe\xba\xbf",
    ];
    MAGIC.iter().any(|magic| prefix.starts_with(magic))
}

/// Check an executable's tail for a ZIP end record, allowing a full ZIP comment.
pub(crate) fn prefixed_zip_tail(
    len: u64,
    read: impl FnOnce(u64, &mut [u8]) -> std::io::Result<usize>,
) -> std::io::Result<bool> {
    if len < 22 {
        return Ok(false);
    }
    let tail_len = len.min(65_557);
    let mut tail = vec![0; tail_len as usize];
    let read = read(len - tail_len, &mut tail)?;
    Ok(tail[..read]
        .windows(4)
        .any(|window| window == b"PK\x05\x06"))
}

/// The decoder produced bytes, but they didn't start with a tar header.
/// Decoder errors and damage to a recognizable tar are reported separately.
#[doc(hidden)]
#[derive(Debug)]
pub struct NonTarStream(pub Filter);

impl std::fmt::Display for NonTarStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a {} stream with no tar inside", self.0.name())
    }
}

impl std::error::Error for NonTarStream {}

/// The archive has no bytes at all, as when the program before a pipe failed.
#[doc(hidden)]
#[derive(Debug)]
pub struct EmptyInput;

impl std::fmt::Display for EmptyInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no input: the archive is empty")
    }
}

impl std::error::Error for EmptyInput {}

pub(crate) fn empty_input() -> Error {
    Error::from(anyhow::Error::new(EmptyInput)).with_kind(ErrorKind::NotAnArchive)
}

fn non_tar_stream(filter: Filter) -> Error {
    Error::from(anyhow::Error::new(NonTarStream(filter))).with_kind(ErrorKind::NotAnArchive)
}

pub(crate) fn decode_tar<'a>(filter: Filter, input: impl Read + 'a) -> Result<impl Read + 'a> {
    let mut decoded = filter.reader(input)?;
    let mut first = Vec::new();
    if filter != Filter::None && (&mut decoded).take(1).read_to_end(&mut first)? == 0 {
        // An empty tar contains end-of-archive blocks, not zero bytes.
        return Err(non_tar_stream(filter));
    }
    Ok(Cursor::new(first).chain(decoded))
}

pub(crate) fn tar_error(filter: Filter, error: Error, decoded: &mut dyn Read) -> Error {
    if filter != Filter::None && *error.kind() == ErrorKind::NotAnArchive {
        // A damaged stream can emit a bad first header before its decoder
        // notices damage. Give it a bounded look ahead to check the block
        // or stream checksum, without draining a possibly huge raw stream.
        match crate::copy(&mut decoded.take(1024 * 1024), &mut std::io::sink()) {
            Ok(_) => non_tar_stream(filter),
            Err(error) => error.into(),
        }
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "libarchive")]
    use crate::entry::{Kind, scan};
    #[cfg(feature = "libarchive")]
    use std::fs;

    #[test]
    fn format_capabilities_distinguish_seeking_staging_and_progress() {
        for filter in [
            Filter::None,
            Filter::Gzip,
            Filter::Bzip2,
            Filter::Bzip3,
            Filter::Xz,
            Filter::Zstd,
        ] {
            let tar = Format::Tar(filter).capabilities();
            assert_eq!(tar.read, ReadAccess::Stream);
            assert_eq!(tar.write, WriteAccess::Stream);
            assert_eq!(tar.seek_records, filter == Filter::None);
            assert_eq!(tar.read_metadata, Metadata::TarRecords);
            assert_eq!(tar.write_metadata, Metadata::TarRecords);
            assert_eq!(tar.input_progress, InputProgress::PerFile);
        }
        for (format, write, metadata, progress) in [
            (
                Format::Zip,
                WriteAccess::Stream,
                Metadata::UnixBasics,
                InputProgress::PerFile,
            ),
            (
                Format::SevenZip,
                WriteAccess::BufferedStream,
                Metadata::UnixBasics,
                InputProgress::PerFile,
            ),
            (
                Format::Rar,
                WriteAccess::Staged { helper: "rar" },
                Metadata::StagedFilesAndDirectories,
                InputProgress::Phases,
            ),
        ] {
            let got = format.capabilities();
            assert_eq!(got.read, ReadAccess::SeekableFile);
            assert!(!got.seek_records);
            assert_eq!(got.write, write);
            assert_eq!(got.read_metadata, Metadata::UnixBasics);
            assert_eq!(got.write_metadata, metadata);
            assert_eq!(got.input_progress, progress);
        }
    }

    #[cfg(feature = "libarchive")]
    #[test]
    fn shared_writer_counts_payloads_and_reader_yields_partial_streams() -> Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("one");
        let alias = root.path().join("two");
        fs::write(&source, b"contents")?;
        fs::hard_link(&source, &alias)?;
        let roots = [
            (source, PathBuf::from("one")),
            (alias, PathBuf::from("two")),
        ];
        let sources = scan(roots.clone(), None, |_| false)?;
        let tar = Format::Tar(Filter::Zstd);
        assert_eq!(tar.payload_total(&sources)?, Some(8));
        assert_eq!(Format::Zip.payload_total(&sources)?, Some(16));
        assert_eq!(Format::Rar.payload_total(&sources)?, None);

        // Neither the input suffix nor the test reader supplies the format.
        // Read only a single byte from each body and let the adapter drain it.
        for format in [tar, Format::Zip, Format::SevenZip] {
            let output = root.path().join("extensionless");
            format.create(
                crate::Sink::File(&output),
                None,
                roots.clone(),
                false,
                &Progress::default(),
            )?;
            let mut names = Vec::new();
            let mut links = Vec::new();
            visit(&output, |entry, content| {
                names.push(entry.path.clone());
                match &entry.kind {
                    Kind::Hardlink(target) => links.push(target.clone()),
                    Kind::File => {
                        let mut first = [0; 1];
                        content.read_exact(&mut first)?;
                        assert_eq!(first, *b"c");
                    }
                    other => panic!("unexpected entry type {other:?}"),
                }
                Ok(())
            })?;
            assert_eq!(names, [PathBuf::from("one"), PathBuf::from("two")]);
            if format == tar {
                assert_eq!(links, [PathBuf::from("one")]);
            } else {
                assert!(links.is_empty());
            }
            fs::remove_file(output)?;
        }
        Ok(())
    }
}
