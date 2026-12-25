//! AES decoding for 7z archives whose encryption libarchive cannot read, and the link targets
//! that it changes.

use super::sevenzip::{AES, Headers};
use super::source::{Cursor, Source};
use super::store::{Builder, Time, flag, kind};
use super::{EntryId, Facts, scan};
use crate::entry::{Entry, EntryContent, Kind};
use crate::{Error, ErrorKind, Result};
use sevenz_rust2::{Archive, ArchiveEntry, BlockDecoder, Password};
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Arc;

fn open(source: &Arc<dyn Source>, headers: &Headers) -> Result<(Archive, Cursor, Password)> {
    source.check()?;
    let mut input = Cursor::whole(Arc::clone(source));
    let (archive, password) = open_input(&mut input, headers)?;
    Ok((archive, input, password))
}

fn open_input(input: &mut (impl Read + Seek), headers: &Headers) -> Result<(Archive, Password)> {
    crate::check_interrupt()?;
    let secret = crate::archive_secret::current();
    if headers.encrypted_headers && secret.is_none() {
        return Err(Error::new(
            ErrorKind::PasswordRequired,
            "this 7z archive has encrypted headers",
        ));
    }
    let password = if let Some(secret) = secret {
        Password::new(secret.as_utf8()?)
    } else {
        Password::empty()
    };

    let archive = sevenz_rust2::with_limits(
        64 << 20,
        (crate::limits::DECODER_MEMORY / 1024) as usize,
        || Archive::read(input, &password),
    )
    .map_err(|error| decode_error(error, headers.encrypted_headers && !password.is_empty()))?;
    crate::check_interrupt()?;
    Ok((archive, password))
}

/// Reads a borrowed source from start to end, for the reader above.
struct Input<'a> {
    source: &'a dyn Source,
    at: u64,
}

impl Read for Input<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.source.read_at(buf, self.at)?;
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Input<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
            SeekFrom::End(by) => self.source.len().checked_add_signed(by),
        };
        self.at = at.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

const MAX_LINK: u64 = 64 * 1024;

fn is_link(file: &ArchiveEntry) -> bool {
    file.has_windows_attributes
        && !file.is_anti_item
        && (file.windows_attributes >> 16) & 0o170000 == 0o120000
        && (1..=MAX_LINK).contains(&file.size)
}

/// Remembers whether reading failed, to tell a wrong password from a full disk.
struct Watched<'a> {
    input: &'a mut dyn Read,
    failed: bool,
}

impl Read for Watched<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.input.read(buf).inspect_err(|error| {
            self.failed |= error.kind() != io::ErrorKind::Interrupted;
        })
    }
}

/// Visit the members that `include` wants, in the archive's order, and decode each block once.
pub(crate) fn visit(
    index: &super::ArchiveIndex,
    mut include: impl FnMut(&Entry) -> bool,
    mut visitor: impl FnMut(&Entry, &mut dyn EntryContent) -> Result<()>,
) -> Result<()> {
    let headers = super::sevenzip::seven_zip(&*index.source)?;
    let (archive, mut input, password) = open(&index.source, &headers)?;
    let mut wanted: Vec<Option<Entry>> = index
        .entries()
        .map(|info| Some(index.extraction_entry(&info)).filter(&mut include))
        .collect();
    let blocks = &archive.stream_map.file_block_index;
    if wanted.len() != archive.files.len() || blocks.len() != archive.files.len() {
        return Err(Error::corrupt("the 7z archive changed while it was read"));
    }
    let mut last_wanted = vec![0; archive.blocks.len()];
    for (at, block) in blocks.iter().enumerate() {
        if let Some(block) = *block
            && wanted[at].is_some()
        {
            last_wanted[block] = at + 1;
        }
    }
    let mut unlocked = false;
    let mut next = 0;
    while next < blocks.len() {
        crate::check_interrupt()?;
        let Some(block) = blocks[next] else {
            if let Some(entry) = wanted[next].take() {
                visitor(&entry, &mut (&mut io::empty() as &mut dyn Read))?;
            }
            next += 1;
            continue;
        };
        if last_wanted[block] <= next {
            next += 1;
            continue;
        }
        let encrypted = is_encrypted(&archive, block);
        if encrypted && password.is_empty() {
            return Err(Error::new(
                ErrorKind::PasswordRequired,
                "this 7z member needs a password",
            ));
        }
        let mut failure = None;
        let mut each = |file: &ArchiveEntry, input: &mut dyn Read| -> Result<bool> {
            while !std::ptr::eq(file, &raw const archive.files[next]) {
                if let Some(entry) = wanted[next].take() {
                    visitor(&entry, &mut (&mut io::empty() as &mut dyn Read))?;
                }
                next += 1;
            }
            let entry = wanted[next].take();
            next += 1;
            let mut input = Watched {
                input,
                failed: false,
            };
            let result = match entry {
                Some(mut entry) if is_link(file) => {
                    let mut target = Vec::new();
                    input
                        .read_to_end(&mut target)
                        .map_err(Error::from)
                        .and_then(|_| {
                            entry.kind = Kind::Symlink(crate::job::selection::raw_path(&target));
                            visitor(&entry, &mut (&mut io::empty() as &mut dyn Read))
                        })
                }
                Some(entry) => visitor(&entry, &mut (&mut input as &mut dyn Read)),
                None => Ok(()),
            };
            // The block goes on after this member.
            let result = result.and_then(|()| {
                crate::copy(&mut input, &mut io::sink())?;
                Ok(())
            });
            match result {
                Err(_) if input.failed && encrypted && !unlocked => Err(Error::new(
                    ErrorKind::WrongPassword,
                    "the password could not unlock the 7z archive",
                )),
                Err(error) => {
                    Err(error.at_member(&crate::job::selection::raw_path(file.name.as_bytes())))
                }
                Ok(()) => {
                    unlocked |= file.has_crc;
                    Ok(next < last_wanted[block])
                }
            }
        };
        sevenz_rust2::with_limits(
            64 << 20,
            (crate::limits::DECODER_MEMORY / 1024) as usize,
            || {
                BlockDecoder::new(1, block, &archive, &password, &mut input).for_each_entries(
                    &mut |file: &ArchiveEntry, input: &mut dyn Read| {
                        each(file, input).map_err(|error| {
                            failure = Some(error);
                            io::Error::other("a member failed").into()
                        })
                    },
                )
            },
        )
        .map_err(|error| {
            failure
                .take()
                .unwrap_or_else(|| decode_error(error, encrypted))
        })?;
    }
    index.source.check()
}

/// The first of `ids` in each block, in the archive's order.
pub(super) fn first_in_blocks(
    index: &super::ArchiveIndex,
    mut ids: Vec<EntryId>,
) -> Result<Vec<EntryId>> {
    let headers = super::sevenzip::seven_zip(&*index.source)?;
    let (archive, _, _) = open(&index.source, &headers)?;
    let blocks = &archive.stream_map.file_block_index;
    ids.sort_unstable_by_key(|id| id.0);
    // The files of a block are next to each other.
    ids.dedup_by_key(|id| blocks.get(id.0 as usize).copied().flatten());
    Ok(ids)
}

fn is_encrypted(archive: &Archive, block: usize) -> bool {
    archive.blocks[block]
        .coders
        .iter()
        .any(|coder| coder.encoder_method_id() == AES)
}

/// The targets of an archive's symlinks as it stores them, in its order. They are members'
/// contents, so this decodes each block that has one, up to its last.
pub(super) fn links(source: &dyn Source) -> Result<Vec<Vec<u8>>> {
    let headers = super::sevenzip::seven_zip(source)?;
    let mut input = Input { source, at: 0 };
    let (archive, password) = open_input(&mut input, &headers)?;
    links_in(&archive, &password, &mut input)
}

fn links_in(
    archive: &Archive,
    password: &Password,
    input: &mut (impl Read + Seek),
) -> Result<Vec<Vec<u8>>> {
    let mut left = vec![0usize; archive.blocks.len()];
    for (file, block) in archive
        .files
        .iter()
        .zip(&archive.stream_map.file_block_index)
    {
        if let Some(block) = block.filter(|_| is_link(file)) {
            left[block] += 1;
        }
    }
    let mut links = Vec::new();
    for (block, mut left) in left.into_iter().enumerate().filter(|(_, left)| *left > 0) {
        sevenz_rust2::with_limits(
            64 << 20,
            (crate::limits::DECODER_MEMORY / 1024) as usize,
            || {
                BlockDecoder::new(1, block, archive, password, input).for_each_entries(
                    &mut |file: &ArchiveEntry, input: &mut dyn Read| {
                        crate::check_interrupt()?;
                        if is_link(file) {
                            let mut target = Vec::new();
                            input.read_to_end(&mut target)?;
                            links.push(target);
                            left -= 1;
                        } else {
                            crate::copy(input, &mut io::sink())?;
                        }
                        Ok(left > 0)
                    },
                )
            },
        )
        .map_err(|error| decode_error(error, !password.is_empty()))?;
    }
    Ok(links)
}

fn decode_error(error: sevenz_rust2::Error, encrypted: bool) -> Error {
    use sevenz_rust2::Error as Decode;
    match error {
        Decode::PasswordRequired => Error::new(
            ErrorKind::PasswordRequired,
            "this 7z archive needs a password",
        ),
        Decode::NextHeaderCrcMismatch => Error::corrupt("7z next-header checksum mismatch"),
        Decode::MaxMemLimited { max_kb, .. } => {
            crate::limits::exceeded("decoder memory", (max_kb as u64).saturating_mul(1024))
        }
        Decode::Io(error, _) if error.kind() == io::ErrorKind::Interrupted => error.into(),
        Decode::MaybeBadPassword(error) if error.kind() == io::ErrorKind::Interrupted => {
            error.into()
        }
        Decode::Io(error, _) if error.get_ref().is_some_and(|source| source.is::<Error>()) => {
            error.into()
        }
        Decode::MaybeBadPassword(error)
            if error.get_ref().is_some_and(|source| source.is::<Error>()) =>
        {
            error.into()
        }
        Decode::UnsupportedCompressionMethod(method) => Error::new(
            ErrorKind::UnsupportedMethod { method },
            "the 7z compression method is unsupported",
        ),
        _ if encrypted => Error::new(
            ErrorKind::WrongPassword,
            "the password could not unlock the 7z archive",
        ),
        error => Error::corrupt(error.to_string()),
    }
}

pub(super) fn index(
    source: &Arc<dyn Source>,
    headers: &Headers,
    builder: &mut Builder,
) -> Result<Facts> {
    let (archive, mut input, password) = open(source, headers)?;
    // Links into folders matter to whoever extracts, but the names can be read without them.
    let readable = !password.is_empty() || !headers.encrypted_data;
    let mut links = if readable && archive.files.iter().any(is_link) {
        let links = links_in(&archive, &password, &mut input);
        crate::check_interrupt()?;
        // A wrong password is reported when contents are wanted.
        links.unwrap_or_default().into_iter()
    } else {
        Vec::new().into_iter()
    };
    for (id, file) in archive.files.iter().enumerate() {
        crate::check_interrupt()?;
        let (kind, mode) = metadata(file);
        let mut record = builder.record(scan::trim_slash(file.name.as_bytes()), kind)?;
        record.mode = mode;
        record.size = file.size;
        record.flags = flag::UTF8 | flag::MODE | flag::SIZE | flag::PROTECTED_7Z;
        if is_link(file)
            && let Some(target) = links.next()
        {
            builder.link(&mut record, &target)?;
        }
        let encrypted = archive.stream_map.file_block_index[id]
            .is_some_and(|block| file.has_stream && is_encrypted(&archive, block));
        if encrypted {
            record.flags |= flag::ENCRYPTED;
        }
        if file.has_crc {
            record.flags |= flag::CRC;
            record.crc = file.crc as u32;
        }
        for (present, date, slot) in [
            (
                file.has_last_modified_date,
                file.last_modified_date,
                Time::Modified,
            ),
            (file.has_access_date, file.access_date, Time::Accessed),
            (file.has_creation_date, file.creation_date, Time::Created),
        ] {
            if present {
                let time = filetime::FileTime::from_system_time(date.into());
                record.set_time(slot, time.unix_seconds(), time.nanoseconds());
            }
        }
        builder.push(record)?;
    }
    Ok(Facts {
        format_name: Some("7-Zip".into()),
        solid: Some(archive.is_solid),
        encrypted_headers: headers.encrypted_headers,
        ..Facts::default()
    })
}

fn metadata(file: &ArchiveEntry) -> (u8, u32) {
    let unix = file.windows_attributes >> 16;
    let mode = unix & 0o7777;
    if file.is_anti_item {
        return (kind::OTHER, mode);
    }
    if is_link(file) {
        return (kind::SYMLINK, mode);
    }
    if file.is_directory {
        (kind::DIRECTORY, if unix == 0 { 0o755 } else { mode })
    } else {
        (kind::FILE, if unix == 0 { 0o644 } else { mode })
    }
}

pub(super) fn read(
    source: &Arc<dyn Source>,
    id: u32,
    encrypted: bool,
    out: &mut dyn io::Write,
) -> Result<()> {
    let headers = super::sevenzip::seven_zip(&**source)?;
    let (archive, mut input, password) = open(source, &headers)?;
    if encrypted && password.is_empty() {
        return Err(Error::new(
            ErrorKind::PasswordRequired,
            "this 7z member needs a password",
        ));
    }
    let id = id as usize;
    let Some(wanted) = archive.files.get(id) else {
        return Err(Error::corrupt("encrypted 7z member is missing"));
    };
    let Some(block) = archive.stream_map.file_block_index[id] else {
        return Ok(());
    };
    let mut found = false;
    sevenz_rust2::with_limits(
        64 << 20,
        (crate::limits::DECODER_MEMORY / 1024) as usize,
        || {
            BlockDecoder::new(1, block, &archive, &password, &mut input).for_each_entries(
                &mut |file: &ArchiveEntry, input: &mut dyn Read| {
                    crate::check_interrupt()?;
                    if std::ptr::eq(file, wanted) {
                        crate::copy(input, out)?;
                        found = true;
                        Ok(false)
                    } else {
                        // A solid block must be decoded up to the requested member.
                        crate::copy(input, &mut io::sink())?;
                        Ok(true)
                    }
                },
            )
        },
    )
    .map_err(|error| decode_error(error, encrypted))?;
    if !found {
        return Err(Error::corrupt("encrypted 7z member has no data stream"));
    }
    source.check()
}
