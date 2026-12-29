//! Writes 7z archives: one solid block of LZMA2, compressed on several threads, and AES-256 with a
//! password. libarchive compresses on one thread and can't encrypt.

use crate::archive::{MODE_DIR, MODE_FILE, MODE_LINK, stored_member_bytes};
use crate::archive_secret::{self, ZipEncryption};
use crate::codec::blocks;
use crate::entry::Kind;
use crate::error::{Context, ErrorKind, Result, fail, require};
use crate::progress::{Phase, Progress};
use sevenz_rust2::encoder_options::{AesEncoderOptions, Lzma2Options};
use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderConfiguration, EncoderMethod, Password};
use std::io::{self, Read, Seek, Write};
use std::path::Path;

const DEFAULT_LEVEL: u32 = 6;

/// The high half of the attributes has the Unix mode.
const UNIX_MODE: u32 = 0x8000;
const DIRECTORY: u32 = 0x10;
const READ_ONLY: u32 = 0x1;

/// 1601, where the times of 7z start, in seconds before 1970, and their steps in a second.
const EPOCH: i64 = 11_644_473_600;
const STEPS: u64 = 10_000_000;

/// Write what `feed` gives. The first bytes of a 7z archive say where its list is, so the archive is
/// complete in a temporary file before `output` gets it. With a password that file is encrypted too.
pub(crate) fn create_members(
    output: &mut dyn Write,
    level: Option<u32>,
    progress: &Progress,
    feed: impl FnOnce(&mut crate::archive::MemberSink<'_>) -> Result<()>,
) -> Result<()> {
    let level = level.unwrap_or(DEFAULT_LEVEL);
    require!(
        level <= 9,
        ErrorKind::InvalidRequest,
        "compression level must be between 0 and 9"
    );
    let mut methods = Vec::new();
    if let Some(encryption) = archive_secret::writing() {
        require!(
            encryption == ZipEncryption::Aes,
            ErrorKind::InvalidRequest,
            "7z archives are encrypted with AES"
        );
        let password = archive_secret::current().context("no password for the 7z archive")?;
        let options = AesEncoderOptions::new(Password::new(password.as_utf8()?));
        methods.push(options.into());
    }
    let stored = level == 0;
    methods.push(if stored {
        EncoderConfiguration::new(EncoderMethod::COPY)
    } else {
        let mut options = Lzma2Options::from_level(level);
        options.set_dictionary_size(blocks::xz::dictionary(level) as u32);
        options.into()
    });

    let mut archive =
        ArchiveWriter::new(io::BufWriter::new(tempfile::tempfile()?)).map_err(failed)?;
    archive.set_content_methods(methods);
    archive.push_encoded(|encoded| -> Result<_, Failed> {
        if stored {
            let mut encoded = io::BufWriter::with_capacity(128 << 10, encoded);
            let entries = write(&mut encoded, progress, feed)?;
            encoded.flush().map_err(crate::Error::from)?;
            Ok(entries)
        } else {
            let mut encoder = blocks::Writer::lzma2(encoded, level);
            let entries = write(&mut encoder, progress, feed)?;
            // Without data for any file there is no block.
            if entries.iter().any(|entry| entry.has_stream) {
                encoder.finish().map_err(crate::Error::from)?;
            }
            Ok(entries)
        }
    })?;
    progress.phase(Phase::FinalizingArchive);
    let mut made = archive
        .finish()?
        .into_inner()
        .map_err(io::IntoInnerError::into_error)?;
    made.rewind()?;
    crate::copy(&mut made, output)?;
    Ok(())
}

/// An error of xc's, or of the library that writes the container.
struct Failed(crate::Error);

impl From<crate::Error> for Failed {
    fn from(error: crate::Error) -> Self {
        Self(error)
    }
}

impl From<sevenz_rust2::Error> for Failed {
    fn from(error: sevenz_rust2::Error) -> Self {
        Self(failed(error))
    }
}

impl From<Failed> for crate::Error {
    fn from(failed: Failed) -> Self {
        failed.0
    }
}

fn failed(error: sevenz_rust2::Error) -> crate::Error {
    match error {
        sevenz_rust2::Error::Io(error, _) => error.into(),
        error => io::Error::other(error.to_string()).into(),
    }
}

fn write(
    output: &mut dyn Write,
    progress: &Progress,
    feed: impl FnOnce(&mut crate::archive::MemberSink<'_>) -> Result<()>,
) -> Result<Vec<ArchiveEntry>> {
    let mut entries = Vec::new();
    feed(&mut |entry, _, input| {
        crate::check_interrupt()?;
        if entry.path == Path::new(".") && matches!(entry.kind, Kind::Directory) {
            return Ok(());
        }
        let member = crate::entry::stripped(&entry.path, 0)?.context("missing archive member")?;
        let bytes = stored_member_bytes(&member);
        let Ok(name) = std::str::from_utf8(&bytes) else {
            fail!(
                ErrorKind::UnsupportedFormat,
                "{} is not UTF-8, which 7z needs names to be",
                member.display()
            );
        };
        let mut made = ArchiveEntry {
            name: name.to_owned(),
            is_directory: matches!(entry.kind, Kind::Directory),
            has_windows_attributes: true,
            ..ArchiveEntry::default()
        };
        let kind = match &entry.kind {
            Kind::File => {
                progress.file(&entry.path, Some(entry.size));
                let mut input = progress.reader(input.take(entry.size));
                contents(&mut made, &mut input, output)?;
                require!(
                    made.size == entry.size,
                    ErrorKind::SourceChanged,
                    "{} shrank while archiving",
                    entry.path.display()
                );
                progress.file_done();
                MODE_FILE
            }
            Kind::Directory => {
                made.windows_attributes = DIRECTORY;
                MODE_DIR
            }
            // The target is the contents.
            Kind::Symlink(target) => {
                contents(&mut made, &mut stored_member_bytes(target).as_ref(), output)?;
                MODE_LINK
            }
            _ => fail!(
                ErrorKind::UnsupportedFormat,
                "unsupported archive source {}",
                entry.path.display()
            ),
        };
        if entry.mode & 0o222 == 0 {
            made.windows_attributes |= READ_ONLY;
        }
        let mode = kind | entry.mode & 0o7777;
        made.windows_attributes |= UNIX_MODE | mode << 16;
        if let Some(steps) = entry.mtime.and_then(|time| {
            let seconds = u64::try_from(time.unix_seconds().checked_add(EPOCH)?).ok()?;
            seconds
                .checked_mul(STEPS)?
                .checked_add(u64::from(time.nanoseconds()) / 100)
        }) {
            made.has_last_modified_date = true;
            made.last_modified_date = sevenz_rust2::NtTime::new(steps);
        }
        entries.push(made);
        Ok(())
    })?;
    Ok(entries)
}

/// Copy the contents of `entry`, and note their size and CRC. An empty file has no stream.
fn contents(entry: &mut ArchiveEntry, input: &mut dyn Read, output: &mut dyn Write) -> Result<()> {
    struct Checked<'a> {
        output: &'a mut dyn Write,
        crc: crc32fast::Hasher,
    }
    impl Write for Checked<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let taken = self.output.write(bytes)?;
            self.crc.update(&bytes[..taken]);
            Ok(taken)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.output.flush()
        }
    }
    let mut checked = Checked {
        output,
        crc: crc32fast::Hasher::new(),
    };
    entry.size = crate::copy(input, &mut checked)?;
    entry.has_stream = entry.size > 0;
    entry.has_crc = entry.has_stream;
    entry.crc = checked.crc.finalize().into();
    Ok(())
}
