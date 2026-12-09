//! Portable ZIP metadata and Windows-safe names, kept separate from the
//! default libarchive writer so Unix archives retain their normal semantics.
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use xc_core::entry::{Kind, Source};
use xc_core::progress::{Phase, Progress};
use xc_core::{Error, Result};
use zip::write::SimpleFileOptions;

#[derive(Clone, Copy, clap::ValueEnum)]
pub(crate) enum Profile {
    Windows,
    Mac,
    Portable,
}

fn component(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean = sanitized.trim_end_matches([' ', '.']);
    if clean.is_empty() {
        return "_".into();
    }
    let stem = clean
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let fixed = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    let mut value = if fixed {
        String::from("_")
    } else {
        String::new()
    };
    let mut len = value.len();
    for c in clean.chars() {
        if len + c.len_utf16() > 240 {
            break;
        }
        len += c.len_utf16();
        value.push(c);
    }
    value.trim_end_matches([' ', '.']).to_owned()
}

#[derive(Default)]
struct Names {
    assigned: HashMap<PathBuf, String>,
    used: HashSet<String>,
}
impl Names {
    fn map(&mut self, path: &Path) -> String {
        let mut input = PathBuf::new();
        let mut parent = String::new();
        for part in path.components() {
            let Component::Normal(part) = part else {
                continue;
            };
            input.push(part);
            if let Some(name) = self.assigned.get(&input) {
                parent.clone_from(name);
                continue;
            }
            let name = component(&part.to_string_lossy());
            let concat = |name| {
                if parent.is_empty() {
                    name
                } else {
                    format!("{parent}/{name}")
                }
            };
            let mut assigned = concat(name.clone());
            for serial in 2.. {
                if self.used.insert(assigned.to_lowercase()) {
                    break;
                }
                assigned = concat(format!("{name} ({serial})"));
            }
            self.assigned.insert(input.clone(), assigned.clone());
            parent = assigned;
        }
        parent
    }
}

fn time(seconds: i64) -> zip::DateTime {
    #[allow(clippy::useless_conversion)] // time_t can be narrower on some targets.
    let seconds: Option<libc::time_t> = seconds.try_into().ok();
    let Some(seconds) = seconds else {
        return zip::DateTime::default();
    };
    let mut fields = std::mem::MaybeUninit::uninit();
    // SAFETY: conversion receives an input value and storage.
    if unsafe { libc::gmtime_r(&seconds, fields.as_mut_ptr()) }.is_null() {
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

pub(crate) fn write(
    output: &mut File,
    level: Option<u32>,
    sources: &[Source],
    progress: &Progress,
    profile: Option<Profile>,
) -> Result<()> {
    let mut writer = zip::ZipWriter::new(output);
    let mut names = Names::default();
    for source in sources {
        xc_core::check_interrupt()?;
        let entry = &source.entry;
        let path = xc_core::entry::stripped(&entry.path, 0)?
            .ok_or_else(|| Error::invalid_request("missing ZIP member path"))?;
        if path.as_os_str().is_empty() && matches!(entry.kind, Kind::Directory) {
            continue;
        }
        let original = path.to_str().ok_or_else(|| {
            Error::invalid_request(format!("{} has a name that is not UTF-8", path.display()))
        });
        let name = if profile.is_some() {
            names.map(&path)
        } else {
            original?.to_owned()
        };
        if profile.is_some() && path.as_os_str() != std::ffi::OsStr::new(&name) {
            crate::warnings::note(
                crate::warnings::Kind::ZipNames,
                format!("{} stored as {name} for portability", path.display()),
            );
        }
        if profile.is_some() && name.encode_utf16().count() > 260 {
            crate::warnings::note(
                crate::warnings::Kind::ZipLongPath,
                format!("{name}: ZIP path may exceed 260 UTF-16 units when extracted"),
            );
        }
        let stored = level == Some(0);
        let perms = if profile.is_some() {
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
            Kind::Symlink(target) if profile.is_some() => {
                crate::warnings::note(
                    crate::warnings::Kind::ZipLink,
                    format!("{name}: stored the symbolic link target as text"),
                );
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
                let copied = xc_core::copy(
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
