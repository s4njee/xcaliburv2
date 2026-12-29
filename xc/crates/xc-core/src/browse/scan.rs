//! Reading an archive's list of entries into an index.

use super::framed::{FramedReader, SeekTable};
use super::source::{Cursor, Source, read_at_most};
use super::store::{Builder, Store, Time, flag, kind};
use super::zip;
use super::{Facts, sevenzip};
use crate::Error;
use crate::archive::member_bytes;
use crate::archive::{Container, Format};
use crate::codec::Filter;
use crate::codec::blocks::unbzip2;
use crate::entry::Kind;
use crate::error::Result;
use crate::progress::Progress;
use crate::tarball::reader as tar_reader;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;

/// A name without the trailing `/` some formats give directories.
pub(super) fn trim_slash(name: &[u8]) -> &[u8] {
    match name {
        [rest @ .., b'/'] if !rest.is_empty() => rest,
        name => name,
    }
}

/// Read the list of entries of the archive in `source`.
pub(super) fn build(
    source: &Arc<dyn Source>,
    progress: &Progress,
) -> Result<(Format, Store, Facts)> {
    let mut prefix = [0u8; 8];
    let read = read_at_most(&**source, &mut prefix, 0)?;
    if read == 0 {
        return Err(crate::archive::empty_input());
    }
    let mut detected = Format::detect(&prefix[..read]);
    if detected == Format::Tar(Filter::None)
        && crate::archive::read_only_disk(source.len(), |at, buf| read_at_most(&**source, buf, at))?
    {
        detected = Format::ReadOnly;
    }
    let mut builder = Builder::default();
    let mut packed = None;
    let (format, facts) = match detected {
        Format::Tar(Filter::None)
            if crate::archive::is_program(&prefix[..read])
                && crate::archive::prefixed_zip_tail(source.len(), |at, buf| {
                    read_at_most(&**source, buf, at)
                })? =>
        {
            (Format::Zip, scan_zip(source, &mut builder, progress)?)
        }
        Format::Tar(filter) => {
            let mut frames = match filter {
                Filter::Zstd => SeekTable::read(&**source)?.map(Arc::new),
                Filter::Xz => SeekTable::read_xz(&**source)?.map(Arc::new),
                _ => None,
            };
            let mut dialect = None;
            if filter == Filter::Bzip2 {
                match scan_bzip2(source, &mut builder, progress) {
                    Ok(scanned) => (dialect, frames) = (scanned.0, Some(Arc::new(scanned.1))),
                    Err(error) if error.is_cancelled() => return Err(error),
                    // The reader below says what is wrong, if anything is.
                    Err(_) => builder = Builder::default(),
                }
            }
            if filter != Filter::Bzip2 || frames.is_none() {
                let input = match &frames {
                    Some(table) => Input::Frames(table),
                    None => Input::Stream,
                };
                dialect = scan_tar(source, filter, input, &mut builder, progress)?;
            }
            let facts = Facts {
                // A compressed tar is one stream: reaching any member
                // decodes those before it. With a seek table, only the
                // frames that hold it.
                solid: Some(filter != Filter::None && frames.is_none()),
                creator: dialect.map(str::to_owned),
                blocks: frames.filter(|_| filter == Filter::Bzip2),
                ..Facts::default()
            };
            (detected, facts)
        }
        Format::Zip => (Format::Zip, scan_zip(source, &mut builder, progress)?),
        Format::ReadOnly => (
            detected,
            scan_native(&**source, Container::ReadOnly, &mut builder, progress)?,
        ),
        Format::SevenZip | Format::Rar => {
            let container = if detected == Format::SevenZip {
                Container::SevenZip
            } else {
                Container::Rar
            };
            let mut headers = if detected == Format::SevenZip {
                sevenzip::seven_zip(&**source)?
            } else {
                sevenzip::rar(&**source)
            };
            #[cfg(feature = "libarchive")]
            let facts = if detected == Format::SevenZip
                && (headers.encrypted_headers || headers.encrypted_data)
            {
                super::protected_7z::index(source, &headers, &mut builder)?
            } else {
                scan_native(&**source, container, &mut builder, progress)?
            };
            #[cfg(not(feature = "libarchive"))]
            let facts = scan_native(&**source, container, &mut builder, progress)?;
            packed = headers.members.take();
            (detected, facts.with(headers))
        }
    };
    let mut store = builder.finish();
    if let Some(packed) = packed {
        apply_packed(&mut store, packed);
    }
    if format == Format::Zip {
        zip_links(&mut store, source)?;
    }
    crate::check_interrupt()?;
    Ok((format, store, facts))
}

fn apply_packed(store: &mut Store, packed: sevenzip::PackedSizes) {
    let included = |record: &super::store::Record| {
        !packed.nonempty_files_only || record.kind == kind::FILE && record.size > 0
    };
    let records = store.records.iter().filter(|record| included(record));
    if records.clone().count() != packed.entries.len()
        || records
            .zip(&packed.entries)
            .any(|(record, (size, _))| record.kind == kind::FILE && record.size != *size)
    {
        return;
    }
    for (record, (_, count)) in store
        .records
        .iter_mut()
        .filter(|record| included(record))
        .zip(packed.entries)
    {
        if let Some(count) = count.filter(|_| record.kind == kind::FILE) {
            record.packed = count;
            record.flags |= flag::PACKED;
        }
    }
}

/// A ZIP stores a symlink's target as its contents: read them now, so
/// that the index has every link target.
pub(super) fn zip_links(store: &mut Store, source: &Arc<dyn Source>) -> Result<()> {
    let links: Vec<usize> = (0..store.records.len())
        .filter(|&at| {
            let record = &store.records[at];
            record.kind == kind::SYMLINK && !record.has(flag::ENCRYPTED) && record.size <= 64 * 1024
        })
        .collect();
    for at in links {
        let record = store.records[at];
        let mut input = BufReader::new(Cursor::new(source.clone(), record.header, u64::MAX));
        zip::skip_local_header(&mut input)?;
        let Some(decoder) = zip::decoder(Box::new(input), &record)? else {
            continue;
        };
        let mut target = Vec::new();
        zip::Checked::new(decoder, &record)
            .read_to_end(&mut target)
            .map_err(|error| {
                let name = crate::platform::os_str(store.name(&record));
                Error::from(error).at_member(Path::new(&*name))
            })?;
        let mut updated = record;
        store.set_link(&mut updated, &target)?;
        store.records[at] = updated;
    }
    Ok(())
}

fn scan_zip(source: &Arc<dyn Source>, builder: &mut Builder, progress: &Progress) -> Result<Facts> {
    let len = source.len();
    let mut input = Cursor::whole(source.clone());
    let facts = zip::scan(&mut input, len, builder, |read| {
        progress.external_input(read.min(len));
    })?;
    Ok(Facts {
        comment: (!facts.comment.is_empty()).then_some(facts.comment),
        creator: facts.made_by.map(zip::creator),
        encrypted_headers: facts.encrypted_directory,
        format_name: None,
        solid: Some(false),
        multi_volume: facts.disks > 1,
        prefix: facts.prefix,
        blocks: None,
    })
}

/// How a tar is read.
enum Input<'a> {
    Stream,
    /// Passing over frames without headers.
    Frames(&'a Arc<SeekTable>),
    Bzip2(&'a mut unbzip2::Blocks),
}

/// Read a tar.bz2 and note where its blocks are.
fn scan_bzip2(
    source: &Arc<dyn Source>,
    builder: &mut Builder,
    progress: &Progress,
) -> Result<(Option<&'static str>, SeekTable)> {
    let mut blocks = unbzip2::Blocks::new(source.clone(), progress.clone())?;
    let input = Input::Bzip2(&mut blocks);
    let dialect = scan_tar(source, Filter::Bzip2, input, builder, progress)?;
    // What is after the end of the tar.
    crate::copy(&mut blocks, &mut std::io::sink())?;
    let table = blocks.pieces().and_then(SeekTable::of_bzip2);
    let table = table.ok_or_else(|| Error::corrupt("the bzip2 file has no blocks"))?;
    Ok((dialect, table))
}

fn scan_tar(
    source: &Arc<dyn Source>,
    filter: Filter,
    how: Input<'_>,
    builder: &mut Builder,
    progress: &Progress,
) -> Result<Option<&'static str>> {
    let input = BufReader::with_capacity(64 * 1024, Cursor::whole(source.clone()));
    let frames = match &how {
        Input::Frames(table) => Some(*table),
        _ => None,
    };
    let seek = |input: &mut BufReader<Cursor>, to: u64| input.seek(SeekFrom::Start(to)).map(drop);
    let mut dialect = 0;
    let mut add = |entry: &crate::entry::Entry,
                   header: &::tar::Header,
                   pax: &tar_reader::Pax,
                   span: tar_reader::MemberSpan|
     -> Result<()> {
        let ty = header.entry_type();
        dialect = dialect.max(
            if ty == ::tar::EntryType::XGlobalHeader || pax.records().next().is_some() {
                3
            } else if header.as_gnu().is_some() {
                2
            } else if header.as_ustar().is_some() {
                1
            } else {
                0
            },
        );
        if ty == ::tar::EntryType::XGlobalHeader || ty.as_byte() == b'V' {
            return Ok(());
        }
        let (kind, link) = match &entry.kind {
            Kind::File => (kind::FILE, None),
            Kind::Directory => (kind::DIRECTORY, None),
            Kind::Symlink(target) => (kind::SYMLINK, Some(target)),
            Kind::Hardlink(target) => (kind::HARDLINK, Some(target)),
            Kind::Unsupported => (kind::OTHER, None),
        };
        let mut record = builder.record(trim_slash(&member_bytes(entry.path.as_os_str())), kind)?;
        if let Some(target) = link {
            builder.link(&mut record, &member_bytes(target.as_os_str()))?;
        }
        record.size = if matches!(entry.kind, Kind::File) {
            entry.size
        } else {
            0
        };
        record.flags |= flag::SIZE;
        record.header = span.start;
        record.data = span.data;
        if span.sparse {
            record.flags |= flag::SPARSE;
        } else if filter == Filter::None && matches!(entry.kind, Kind::File) {
            record.flags |= flag::DIRECT;
        }
        if let Ok(mode) = header.mode() {
            record.mode = mode & 0o7777;
            record.flags |= flag::MODE;
        }
        let number = |key: &[u8]| {
            pax.get(key)
                .and_then(|value| std::str::from_utf8(value).ok()?.parse::<u64>().ok())
        };
        if let Some(uid) = number(b"uid").or_else(|| header.uid().ok())
            && let Ok(uid) = u32::try_from(uid)
        {
            record.uid = uid;
            record.flags |= flag::UID;
        }
        if let Some(gid) = number(b"gid").or_else(|| header.gid().ok())
            && let Ok(gid) = u32::try_from(gid)
        {
            record.gid = gid;
            record.flags |= flag::GID;
        }
        if tar_reader::has_attributes(pax) {
            record.flags |= flag::ATTRIBUTES;
        }
        if let Some(user) = pax.get(b"uname").or_else(|| header.username_bytes()) {
            record.user = builder.owner(user);
        }
        if let Some(group) = pax.get(b"gname").or_else(|| header.groupname_bytes()) {
            record.group = builder.owner(group);
        }
        if let Some(mtime) = entry.mtime {
            record.set_time(Time::Modified, mtime.unix_seconds(), mtime.nanoseconds());
        }
        let gnu = header.as_gnu();
        for (which, key, old) in [
            (
                Time::Accessed,
                &b"atime"[..],
                gnu.and_then(|gnu| gnu.atime().ok()),
            ),
            (
                Time::Changed,
                b"ctime",
                gnu.and_then(|gnu| gnu.ctime().ok()),
            ),
            (Time::Created, b"LIBARCHIVE.creationtime", None),
        ] {
            let pax_time = pax
                .get(key)
                .and_then(|value| tar_reader::parse_time(value).ok());
            if let Some(time) = pax_time {
                record.set_time(which, time.unix_seconds(), time.nanoseconds());
            } else if let Some(seconds) = old.filter(|&seconds| seconds != 0) {
                record.set_time(which, seconds as i64, 0);
            }
        }
        if let Some(comment) = pax.get(b"comment") {
            builder.comment(&mut record, comment);
        }
        builder.push(record)?;
        if let Some(table) = frames {
            progress.external_input(table.compressed_at(span.start));
        } else if filter == Filter::None {
            progress.external_input(span.start);
        }
        // With a streaming codec, span.start is a decoded offset. Only the
        // metered compressed reader reports progress in archive bytes.
        Ok(())
    };
    if filter == Filter::None {
        tar_reader::scan_members(input, Some(&seek), &mut add)
    } else if let Some(table) = frames {
        // Members' data is skipped, so only frames with headers decode.
        let mut decoded = FramedReader::new(source.clone(), table.clone())?.ahead();
        let skip =
            |reader: &mut &mut FramedReader, to: u64| reader.seek(SeekFrom::Start(to)).map(drop);
        tar_reader::scan_members(&mut decoded, Some(&skip), &mut add)
            .map_err(|error| crate::archive::tar_error(filter, error, &mut decoded))
    } else if let Input::Bzip2(blocks) = how {
        tar_reader::scan_members(blocks, None, &mut add)
    } else {
        // Offsets are then positions in the decoded stream.
        let mut decoded = crate::archive::decode_tar(filter, progress.reader(input))?;
        tar_reader::scan_members(&mut decoded, None, &mut add)
            .map_err(|error| crate::archive::tar_error(filter, error, &mut decoded))
    }?;
    Ok(match dialect {
        3 => Some("PAX"),
        2 => Some("GNU"),
        1 => Some("ustar"),
        _ => None,
    })
}

#[cfg(feature = "libarchive")]
fn scan_native(
    source: &dyn Source,
    container: Container,
    builder: &mut Builder,
    progress: &Progress,
) -> Result<Facts> {
    let mut encrypted_headers = false;
    let facts = crate::native::scan(source, container, |scanned, position| {
        let (kind, link) = match &scanned.kind {
            Kind::File => (kind::FILE, None),
            Kind::Directory => (kind::DIRECTORY, None),
            Kind::Symlink(target) => (kind::SYMLINK, Some(target)),
            Kind::Hardlink(target) => (kind::HARDLINK, Some(target)),
            Kind::Unsupported => (kind::OTHER, None),
        };
        let mut record = builder.record(trim_slash(scanned.name), kind)?;
        record.flags |= flag::UTF8;
        if let Some(target) = link {
            builder.link(&mut record, &member_bytes(target.as_os_str()))?;
        }
        if let Some(size) = scanned.size {
            record.size = size;
            record.flags |= flag::SIZE;
        }
        record.mode = scanned.mode & 0o7777;
        record.flags |= flag::MODE;
        if let Some(uid) = scanned.uid {
            record.uid = uid;
            record.flags |= flag::UID;
        }
        if let Some(gid) = scanned.gid {
            record.gid = gid;
            record.flags |= flag::GID;
        }
        if let Some(user) = scanned.user {
            record.user = builder.owner(user);
        }
        if let Some(group) = scanned.group {
            record.group = builder.owner(group);
        }
        for (slot, time) in scanned.times.iter().enumerate() {
            if let Some((seconds, nanos)) = time {
                let which = [Time::Modified, Time::Accessed, Time::Changed, Time::Created][slot];
                record.set_time(which, *seconds, *nanos);
            }
        }
        if scanned.encrypted {
            record.flags |= flag::ENCRYPTED;
        }
        encrypted_headers |= scanned.encrypted_metadata;
        if scanned.sparse {
            record.flags |= flag::SPARSE;
        }
        builder.push(record)?;
        progress.external_input(position);
        Ok(())
    })?;
    Ok(Facts {
        encrypted_headers,
        format_name: facts.format_name,
        ..Facts::default()
    })
}

#[cfg(not(feature = "libarchive"))]
fn scan_native(_: &dyn Source, _: Container, _: &mut Builder, _: &Progress) -> Result<Facts> {
    crate::error::fail!(
        crate::ErrorKind::UnsupportedFormat,
        "7z and RAR need libarchive, and this build has the libarchive feature turned off"
    )
}
