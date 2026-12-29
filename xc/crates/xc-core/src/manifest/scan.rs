use super::{
    Algorithm, Archive, ArchiveWriter, DEFAULT_ALGORITHMS, Hashers, Header, Kind, Member,
    MemberHashing, MemberOptions, Sealed, Timestamp,
};
use crate::archive::{Format, decode_tar, tar_error};
use crate::browse::source::{Cursor as SourceReader, FileSource, seven_zip_start};
use crate::codec::Filter;
use crate::entry::{Entry, Kind as EntryKind};
use crate::error::{Context, Result};
use crate::platform::FileReadAt;
use crate::progress::{Phase, Progress};
use crate::stream::tap::{Tap, TapReader, TapWriter};
use crate::{Error, ErrorKind, tarball};
use std::fs::File;
use std::io::{self, BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

/// Generate a manifest without reopening the input to hash its bytes.
/// Seekable native decoders and nonseekable zstd inputs use a temporary copy.
pub fn generate(path: &Path, output: &mut dyn Write, progress: &Progress) -> Result<()> {
    generate_with_algorithms(path, output, progress, None)
}

/// Generate with a nonempty, sorted set of algorithms. Without an explicit choice,
/// reproduce the embedded header's algorithm set, or use BLAKE3 for other archives.
pub fn generate_with_algorithms(
    path: &Path,
    output: &mut dyn Write,
    progress: &Progress,
    algorithms: Option<&[Algorithm]>,
) -> Result<()> {
    generate_with_options(
        path,
        output,
        progress,
        algorithms.map(|algorithms| MemberOptions {
            algorithms,
            outboard: false,
            key: None,
        }),
    )
}

/// Generate a manifest with explicit member integrity options, or inherit the embedded policy.
/// That of an age file describes only the encrypted bytes; see [`generate_inside`].
pub fn generate_with_options(
    path: &Path,
    output: &mut dyn Write,
    progress: &Progress,
    options: Option<MemberOptions<'_>>,
) -> Result<()> {
    if std::fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
        let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        if super::sealed::is_sealed(&file)? {
            let algorithms = options.map_or(DEFAULT_ALGORITHMS, |options| options.algorithms);
            return super::write_header(output, &super::describe_sealed(&file, algorithms)?);
        }
    }
    generate_inside(path, output, progress, options)
}

/// Like [`generate_with_options`], and for an age file list what is inside, which one of this
/// thread's identities opens. Without options the digests take the key of the file.
pub fn generate_inside(
    path: &Path,
    output: &mut dyn Write,
    progress: &Progress,
    options: Option<MemberOptions<'_>>,
) -> Result<()> {
    if crate::browse::volumes::Volumes::find(path)?.is_some() {
        return Err(Error::unsupported_format(
            "a manifest describes an archive in one file; make one of this split archive with \
             convert first",
        ));
    }
    let (header, mut records) = stage_records(path, progress, options)?;
    super::write_header(&mut *output, &header)?;
    crate::copy(&mut records, output)?;
    Ok(())
}

pub(super) fn stage_records(
    path: &Path,
    progress: &Progress,
    options: Option<MemberOptions<'_>>,
) -> Result<(Header, File)> {
    if let Some(options) = options {
        options.validate()?;
    }
    let mut records = BufWriter::new(tempfile::tempfile()?);
    let header = if path == Path::new("-") {
        let (prefix, input) = crate::probe(crate::open_input(path)?)?;
        let format = detect(&prefix)?;
        scan_stream(format, input, progress, options, &mut records)?
    } else {
        let file = crate::browse::volumes::open(path)?;
        scan_file(file, progress, options, &mut records)?
    };
    let mut records = records.into_inner().map_err(|error| error.into_error())?;
    records.rewind()?;
    Ok((header, records))
}

fn scan_file(
    mut file: File,
    progress: &Progress,
    options: Option<MemberOptions<'_>>,
    records: &mut BufWriter<File>,
) -> Result<Header> {
    if super::sealed::is_sealed(&file)? {
        return scan_sealed(&Sealed::open(&file)?, progress, options, records);
    }
    let metadata = file.metadata()?;
    let mut prefix = Vec::with_capacity(8);
    (&mut file).take(8).read_to_end(&mut prefix)?;
    let mut format = detect(&prefix)?;
    if !metadata.is_file() {
        return scan_stream(
            format,
            Cursor::new(prefix).chain(file),
            progress,
            options,
            records,
        );
    }
    if format == Some(Format::Tar(Filter::None))
        && crate::archive::read_only_disk(metadata.len(), |offset, bytes| {
            file.read_at(bytes, offset)
        })?
    {
        format = Some(Format::ReadOnly);
    }
    let embedded = if format == Some(Format::Tar(Filter::Zstd)) {
        let header = super::embedded_tar_zstd(&mut file)?.map(|reader| reader.header().clone());
        file.seek(SeekFrom::Start(prefix.len() as u64))?;
        header
    } else {
        None
    };
    let expected = embedded
        .as_ref()
        .map_or(metadata.len(), |header| header.archive.bytes);
    progress.begin(Some(expected), Phase::Reading);
    scan(
        format,
        progress.reader(Cursor::new(prefix).chain(file)),
        embedded,
        options,
        records,
    )
}

fn scan_sealed(
    sealed: &Sealed,
    progress: &Progress,
    options: Option<MemberOptions<'_>>,
    records: &mut BufWriter<File>,
) -> Result<Header> {
    let mut input = SourceReader::whole(Arc::clone(&sealed.source));
    let mut prefix = Vec::with_capacity(8);
    (&mut input).take(8).read_to_end(&mut prefix)?;
    input.rewind()?;
    let format = detect(&prefix)?;
    if !matches!(format, Some(Format::Tar(_))) {
        // The others need a copy on the disk.
        return Err(Error::unsupported_format(
            "a manifest of what is inside age is only for a tar",
        ));
    }
    let embedded = sealed.manifest()?.map(|reader| reader.header().clone());
    let expected = embedded
        .as_ref()
        .map_or(sealed.source.len(), |header| header.archive.bytes);
    progress.begin(Some(expected), Phase::Reading);
    let options = sealed.options(options, embedded.as_ref());
    scan(
        format,
        progress.reader(input),
        embedded.clone(),
        Some(options),
        records,
    )
}

fn scan_stream(
    format: Option<Format>,
    input: impl Read,
    progress: &Progress,
    options: Option<MemberOptions<'_>>,
    records: &mut BufWriter<File>,
) -> Result<Header> {
    progress.begin(None, Phase::Reading);
    let mut reader = progress.reader(input);
    if format == Some(Format::Tar(Filter::Zstd)) {
        // The terminal index locates the embedded manifest and its digested prefix.
        let mut staged = crate::platform::temporary_file()?;
        crate::copy(&mut reader, &mut staged)?;
        staged.rewind()?;
        return scan_file(staged, &Progress::default(), options, records);
    }
    scan(format, reader, None, options, records)
}

fn detect(prefix: &[u8]) -> Result<Option<Format>> {
    if prefix.is_empty() {
        return Err(crate::archive::empty_input());
    }
    let format = Format::detect(prefix);
    Ok(
        (format != Format::Tar(Filter::None) || !crate::archive::is_program(prefix))
            .then_some(format),
    )
}

fn scan(
    format: Option<Format>,
    mut input: impl Read,
    embedded: Option<Header>,
    options: Option<MemberOptions<'_>>,
    records: &mut BufWriter<File>,
) -> Result<Header> {
    let options = options
        .or_else(|| embedded.as_ref().map(Header::member_options))
        .unwrap_or(MemberOptions {
            algorithms: DEFAULT_ALGORITHMS,
            outboard: false,
            key: None,
        });
    options.validate()?;
    let algorithms = options.algorithms;
    let (mut archive, name) = match format {
        Some(format @ Format::Tar(filter)) => {
            let limit = embedded
                .as_ref()
                .map_or(u64::MAX, |header| header.archive.bytes);
            let mut archive_algorithms = algorithms.to_vec();
            if let Some(header) = &embedded
                && !algorithms
                    .iter()
                    .any(|algorithm| header.archive.digests.contains_key(algorithm))
            {
                archive_algorithms.push(header.algorithms[0]);
            }
            let mut hash = Hashers::keyed(&archive_algorithms, options.key);
            let mut input = TapReader::new(input.take(limit), &mut hash);
            scan_tar(filter, &mut input, options, &mut |member| {
                super::write_member(&mut *records, &member, options.algorithms)
            })?;
            let bytes = TapReader::bytes(&input);
            (
                Archive {
                    bytes,
                    digests: hash.finish(),
                },
                format_name(format),
            )
        }
        format => {
            let mut staged =
                ArchiveWriter::with_algorithms(crate::platform::temporary_file()?, algorithms);
            crate::copy(&mut input, &mut staged)?;
            let (mut file, archive) = staged.finish();
            file.rewind()?;
            let format = match format {
                Some(format) => format,
                None if crate::archive::read_only_disk(archive.bytes, |at, buf| {
                    file.read_at(buf, at)
                })? =>
                {
                    Format::ReadOnly
                }
                None if crate::archive::prefixed_zip_tail(archive.bytes, |at, buf| {
                    file.read_at(buf, at)
                })? =>
                {
                    Format::Zip
                }
                None if seven_zip_start(&*FileSource::open(file.try_clone()?)?)?.is_some() => {
                    Format::SevenZip
                }
                None => Format::Tar(Filter::None),
            };
            let mut name = format_name(format);
            if let Format::Tar(filter) = format {
                scan_tar(filter, file, options, &mut |member| {
                    super::write_member(&mut *records, &member, options.algorithms)
                })?;
            } else {
                match write_native_members(file, format, options, records) {
                    Ok(Some(detected)) if format == Format::ReadOnly => name = detected,
                    Ok(_) => {}
                    // An outer manifest describes encrypted bytes without member identities or digests.
                    Err(error) if *error.kind() == ErrorKind::PasswordRequired => {
                        records.flush()?;
                        records.get_mut().set_len(0)?;
                        records.get_mut().rewind()?;
                    }
                    Err(error) => return Err(error),
                }
            }
            (archive, name)
        }
    };
    let mut settings = Default::default();
    if let Some(embedded) = &embedded {
        if archive.bytes != embedded.archive.bytes {
            return Err(Error::truncated(
                "archive ended inside its manifest digest prefix",
            ));
        }
        // Carry over creation settings when their source describes these same bytes.
        if archive.digests.iter().all(|(algorithm, digest)| {
            embedded
                .archive
                .digests
                .get(algorithm)
                .is_none_or(|expected| digest == expected)
        }) {
            settings = embedded.settings.clone();
        }
    }
    archive
        .digests
        .retain(|algorithm, _| algorithms.contains(algorithm));
    let mut header = Header {
        algorithms: algorithms.to_vec(),
        archive,
        format: name,
        settings,
        version: super::VERSION,
        extensions: Default::default(),
    };
    header.record_outboard_policy(options.outboard);
    Ok(header)
}

fn format_name(format: Format) -> String {
    format
        .suffixes()
        .first()
        .map_or("libarchive", |suffix| &suffix[1..])
        .to_owned()
}

pub(super) fn scan_tar(
    filter: Filter,
    input: impl Read,
    options: MemberOptions<'_>,
    visit: &mut dyn FnMut(Member) -> Result<()>,
) -> Result<()> {
    let mut decoded = decode_tar(filter, input)?;
    visit_tar_members(
        &mut decoded,
        options,
        tarball::ReadOptions::default(),
        |_, member, _| visit(member?),
    )
    .map_err(|error| tar_error(filter, error, &mut decoded))
}

pub(super) fn visit_tar_members(
    input: impl Read,
    options: MemberOptions<'_>,
    settings: tarball::ReadOptions<'_>,
    mut visit: impl FnMut(&Entry, Result<Member>, Range<u64>) -> Result<()>,
) -> Result<()> {
    use tar::EntryType;

    let mut hashing = MemberHashing::new(crate::resources::manifest_hash_threads());
    tarball::reader::visit_metadata_with_spans(
        tarball::input::Stream(input),
        settings,
        || {},
        |entry, header, pax, input, span| {
            let ty = header.entry_type();
            if matches!(ty.as_byte(), b'V' | b'g') {
                return Ok(());
            }
            let member = (|| {
                let mut member = scan_member(entry, input, options, &mut hashing)?;
                if member.kind == Kind::File && member.size != entry.size {
                    return Err(Error::truncated(
                        "tar member ended before its declared size",
                    ));
                }
                member.kind = match ty {
                    EntryType::Fifo => Kind::Fifo,
                    EntryType::Char => Kind::CharacterDevice,
                    EntryType::Block => Kind::BlockDevice,
                    _ => member.kind,
                };
                member.uid = header.uid().ok();
                member.gid = header.gid().ok();
                let gnu = header.as_gnu();
                member.atime =
                    tar_time(pax.get(b"atime"), gnu.map(|gnu| (&gnu.atime, gnu.atime())))?;
                member.ctime =
                    tar_time(pax.get(b"ctime"), gnu.map(|gnu| (&gnu.ctime, gnu.ctime())))?;
                Ok(member)
            })();
            visit(entry, member, span)
        },
    )
}

/// Write member records from a finalized archive whose format is already known.
pub fn write_staged_members(
    file: File,
    format: Format,
    options: MemberOptions<'_>,
    records: &mut dyn Write,
) -> Result<()> {
    if let Format::Tar(filter) = format {
        scan_tar(filter, file, options, &mut |member| {
            super::write_member(&mut *records, &member, options.algorithms)
        })
    } else {
        write_native_members(file, format, options, records)?;
        Ok(())
    }
}

fn tar_time(
    pax: Option<&[u8]>,
    gnu: Option<(&[u8; 12], io::Result<u64>)>,
) -> Result<Option<Timestamp>> {
    if let Some(pax) = pax {
        return Ok(Some(timestamp(tarball::parse_time(pax)?)));
    }
    let Some((raw, unsigned)) = gnu else {
        return Ok(None);
    };
    if raw.iter().all(|&byte| matches!(byte, 0 | b' ')) {
        return Ok(None);
    }
    Ok(Some(timestamp(tarball::reader::field_timestamp(
        raw,
        || unsigned,
    )?)))
}

/// Write member records for a named, finalized ZIP, 7z, RAR or read-only container.
/// Returns the format name reported by the native decoder when available.
pub fn write_native_members(
    file: File,
    format: Format,
    options: MemberOptions<'_>,
    records: &mut dyn Write,
) -> Result<Option<String>> {
    visit_native_members(file, format, options, |_, member| {
        super::write_member(&mut *records, &member?, options.algorithms)
    })
}

pub(super) fn visit_native_members(
    file: File,
    format: Format,
    options: MemberOptions<'_>,
    mut visit: impl FnMut(&Entry, Result<Member>) -> Result<()>,
) -> Result<Option<String>> {
    #[cfg(feature = "libarchive")]
    {
        use crate::archive::Container;
        let container = match format {
            Format::Zip => Container::Zip,
            Format::SevenZip => Container::SevenZip,
            Format::Rar => Container::Rar,
            Format::ReadOnly => Container::ReadOnly,
            Format::Tar(_) => {
                return Err(Error::invalid_request(
                    "this manifest reader needs a native container",
                ));
            }
        };
        let zip_index = if format == Format::Zip {
            crate::browse::ArchiveIndex::open_file(
                Path::new("ZIP"),
                file.try_clone()?,
                &crate::browse::OpenOptions::default(),
            )
            .ok()
        } else {
            None
        };
        let mut ordinal = 0;
        let mut hashing = MemberHashing::new(crate::resources::manifest_hash_threads());
        crate::native::visit(
            &crate::browse::source::behind_program(&FileSource::open(file)?)?,
            container,
            true,
            false,
            |_| true,
            |entry, mut input| {
                let member = scan_member(entry, &mut input, options, &mut hashing);
                let Ok(mut member) = member else {
                    ordinal += 1;
                    return visit(entry, member);
                };
                if let Some(stored) = zip_index
                    .as_ref()
                    .and_then(|index| index.entry(crate::browse::EntryId(ordinal)))
                {
                    let bytes = super::path_bytes(entry.path.as_os_str());
                    let path = bytes.as_ref();
                    let path = if member.kind == Kind::Directory {
                        path.strip_suffix(b"/").unwrap_or(path)
                    } else {
                        path
                    };
                    if stored.raw_name == path {
                        member.uid = stored.uid.map(u64::from);
                        member.gid = stored.gid.map(u64::from);
                    }
                }
                ordinal += 1;
                visit(entry, Ok(member))
            },
        )
    }
    #[cfg(not(feature = "libarchive"))]
    {
        let _ = (file, format, options, &mut visit);
        Err(Error::unsupported_format(
            "this archive format needs a build with libarchive",
        ))
    }
}

fn scan_member(
    entry: &Entry,
    input: &mut dyn Read,
    options: MemberOptions<'_>,
    hashing: &mut MemberHashing,
) -> Result<Member> {
    let (kind, link) = match &entry.kind {
        EntryKind::File => (Kind::File, None),
        EntryKind::Directory => (Kind::Directory, None),
        EntryKind::Symlink(target) => (Kind::Symlink, Some(target)),
        EntryKind::Hardlink(target) => (Kind::Hardlink, Some(target)),
        EntryKind::Unsupported => (Kind::Other, None),
    };
    let (size, integrity) = if kind == Kind::File {
        let mut tap = TapWriter::new(io::sink(), hashing.start(entry.size, options)?);
        crate::copy(input, &mut tap)?;
        let (_, integrity, size) = tap.finish();
        (size, integrity?)
    } else {
        (0, Default::default())
    };
    Ok(Member {
        atime: None,
        ctime: None,
        digests: integrity.digests,
        extensions: integrity.extensions,
        gid: None,
        kind,
        link: link.map(|target| super::encode_path(target.as_os_str())),
        mode: Some(entry.mode & 0o7777),
        mtime: entry.mtime.map(timestamp),
        path: super::encode_path(entry.path.as_os_str()),
        size,
        uid: None,
    })
}

fn timestamp(time: filetime::FileTime) -> Timestamp {
    Timestamp {
        seconds: time.unix_seconds(),
        nanos: time.nanoseconds(),
    }
}
