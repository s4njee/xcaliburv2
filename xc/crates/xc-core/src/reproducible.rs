//! Archives whose bytes depend only on names, contents and permissions (CRT-6), for `xc create
//! --reproducible` and [`crate::job::CreateEncoding::reproducible`], and the ZIP writer they use.

use crate::entry::{Entry, Kind, Source};
use crate::progress::{Phase, Progress};
use crate::tarball::{Account, CreateMetadata, NameKind};
use crate::{Error, Result};
use filetime::FileTime;
use std::ffi::OsStr;
use std::io::{Read, Seek, Write};
use std::path::Path;
use zip::write::SimpleFileOptions;

/// Put `sources` in order, with one time for all of them and the modes that git keeps.
pub fn normalize(sources: &mut [Source], stamp: FileTime) {
    sources.sort_by(|a, b| a.entry.path.cmp(&b.entry.path));
    for source in sources {
        let executable = source.entry.mode & 0o111 != 0;
        source.entry.mtime = Some(stamp);
        source.entry.mode = match source.entry.kind {
            Kind::Directory => 0o755,
            Kind::Symlink(_) => 0o777,
            Kind::File if executable => 0o755,
            _ => 0o644,
        };
    }
}

/// The other half of [`normalize`]: what the headers of a tar say.
pub fn metadata(stamp: FileTime) -> Result<CreateMetadata> {
    Ok(CreateMetadata {
        reproducible: true,
        owner: Some(Account::parse(OsStr::new("0"), NameKind::User, None)?),
        group: Some(Account::parse(OsStr::new("0"), NameKind::Group, None)?),
        numeric_owner: true,
        time: Some(stamp),
        ..CreateMetadata::default()
    })
}

fn time(seconds: i64) -> zip::DateTime {
    #[allow(clippy::useless_conversion)] // time_t can be narrower on some targets.
    let seconds: Option<libc::time_t> = seconds.try_into().ok();
    let Some(seconds) = seconds else {
        return zip::DateTime::default();
    };
    let mut fields = std::mem::MaybeUninit::uninit();
    #[cfg(unix)]
    // SAFETY: conversion receives an input value and storage.
    let converted = !unsafe { libc::gmtime_r(&seconds, fields.as_mut_ptr()) }.is_null();
    #[cfg(windows)]
    let converted = {
        unsafe extern "C" {
            fn _gmtime64_s(fields: *mut libc::tm, seconds: *const i64) -> i32;
        }
        // SAFETY: conversion receives an input value and storage.
        unsafe { _gmtime64_s(fields.as_mut_ptr(), &seconds) == 0 }
    };
    if !converted {
        return zip::DateTime::default();
    }
    // SAFETY: gmtime_r initialized the fields.
    let fields = unsafe { fields.assume_init() };
    let year = fields.tm_year.saturating_add(1900);
    zip::DateTime::from_date_and_time(
        year.clamp(1980, 2107) as u16,
        (fields.tm_mon + 1) as u8,
        fields.tm_mday as u8,
        fields.tm_hour as u8,
        fields.tm_min as u8,
        fields.tm_sec as u8,
    )
    .unwrap_or_default()
}

fn zip_error(error: zip::result::ZipError) -> Error {
    match error {
        zip::result::ZipError::Io(error) => error.into(),
        error => Error::invalid_request(error.to_string()),
    }
}

/// Gives the name that a member gets in a ZIP for other systems.
pub type Rename<'a> = dyn FnMut(&Path, &Entry) -> String + 'a;

/// Write a ZIP with times in UTC and nothing that belongs to this machine. With `portable`, for
/// other systems: that names the members, modes are 0755 and 0644, and a symlink becomes a text file.
pub fn write_zip(
    output: &mut (impl Write + Seek),
    level: Option<u32>,
    sources: &[Source],
    progress: &Progress,
    mut portable: Option<&mut Rename<'_>>,
) -> Result<()> {
    let mut writer = zip::ZipWriter::new(output);
    for source in sources {
        crate::check_interrupt()?;
        let entry = &source.entry;
        let path = crate::entry::stripped(&entry.path, 0)?
            .ok_or_else(|| Error::invalid_request("missing ZIP member path"))?;
        if path.as_os_str().is_empty() && matches!(entry.kind, Kind::Directory) {
            continue;
        }
        let name = match &mut portable {
            Some(rename) => rename(&path, entry),
            None => path
                .to_str()
                .ok_or_else(|| {
                    Error::invalid_request(format!(
                        "{} has a name that is not UTF-8",
                        path.display()
                    ))
                })?
                .to_owned(),
        };
        let stored = level == Some(0);
        let perms = if portable.is_some() {
            if matches!(entry.kind, Kind::Directory) {
                0o755
            } else {
                0o644
            }
        } else {
            entry.mode
        };
        let mut options = SimpleFileOptions::default()
            .compression_method(if stored {
                zip::CompressionMethod::Stored
            } else {
                zip::CompressionMethod::Deflated
            })
            .compression_level((!stored).then(|| i64::from(level.unwrap_or(6))))
            .large_file(entry.size >= u64::from(u32::MAX))
            .unix_permissions(perms);
        if let Some(date) = entry.mtime {
            options = options.last_modified_time(time(date.unix_seconds()));
        }
        progress.file(&entry.path, Some(entry.size));
        match &entry.kind {
            Kind::Directory => writer.add_directory(name, options).map_err(zip_error)?,
            Kind::Symlink(target) if portable.is_some() => {
                writer.start_file(name, options).map_err(zip_error)?;
                writer.write_all(target.as_os_str().as_encoded_bytes())?;
            }
            Kind::Symlink(target) => writer
                .add_symlink(
                    name,
                    target
                        .to_str()
                        .ok_or_else(|| Error::invalid_request("non-UTF-8 ZIP symlink target"))?,
                    options,
                )
                .map_err(zip_error)?,
            Kind::File => {
                let mut file = source.open()?;
                writer.start_file(name, options).map_err(zip_error)?;
                let copied = crate::copy(
                    &mut progress.reader((&mut file).take(entry.size)),
                    &mut writer,
                )?;
                if copied != entry.size {
                    return Err(Error::source_changed(format!(
                        "{} changed while archiving",
                        source.disk.display()
                    )));
                }
                source.check_file(&file)?;
            }
            _ => return Err(Error::unsupported_format("unsupported ZIP source kind")),
        }
        progress.file_done();
    }
    progress.phase(Phase::FinalizingArchive);
    writer.finish().map_err(zip_error)?;
    Ok(())
}
