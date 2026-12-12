//! AES decoding for 7z archives whose encryption libarchive cannot read.

use super::sevenzip::{AES, Headers};
use super::source::{Cursor, Source};
use super::store::{Builder, Time, flag, kind};
use super::{Facts, scan};
use crate::{Error, ErrorKind, Result};
use sevenz_rust2::{Archive, ArchiveEntry, BlockDecoder, Password};
use std::io::{self, Read};
use std::sync::Arc;

fn open(source: &Arc<dyn Source>, headers: &Headers) -> Result<(Archive, Cursor, Password)> {
    source.check()?;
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

    let mut input = Cursor::whole(Arc::clone(source));
    let limits = crate::limits::active().unwrap_or_default();
    let archive = sevenz_rust2::with_limits(
        limits.decoder_memory_bytes.min(64 << 20) as usize,
        (limits.decoder_memory_bytes / 1024) as usize,
        || Archive::read(&mut input, &password),
    )
    .map_err(|error| decode_error(error, headers.encrypted_headers && !password.is_empty()))?;
    crate::limits::check(
        archive.files.len() as u64,
        limits.entries,
        "archive entries",
    )?;
    for block in &archive.blocks {
        crate::limits::check(
            block.get_unpack_size(),
            limits.decoded_bytes,
            "decoded 7z block bytes",
        )?;
    }
    crate::check_interrupt()?;
    Ok((archive, input, password))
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
    let (archive, _, _) = open(source, headers)?;
    for (id, file) in archive.files.iter().enumerate() {
        crate::check_interrupt()?;
        let (kind, mode) = metadata(file);
        let mut record = builder.record(scan::trim_slash(file.name.as_bytes()), kind)?;
        record.mode = mode;
        record.size = file.size;
        record.flags = flag::UTF8 | flag::MODE | flag::SIZE | flag::PROTECTED_7Z;
        let encrypted = archive.stream_map.file_block_index[id].is_some_and(|block| {
            archive.blocks[block]
                .coders
                .iter()
                .any(|coder| coder.encoder_method_id() == AES)
        });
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
    if file.is_anti_item || file.has_windows_attributes && unix & 0o170000 == 0o120000 {
        return (kind::OTHER, mode);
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
    let limits = crate::limits::active().unwrap_or_default();
    sevenz_rust2::with_limits(
        limits.decoder_memory_bytes.min(64 << 20) as usize,
        (limits.decoder_memory_bytes / 1024) as usize,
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
