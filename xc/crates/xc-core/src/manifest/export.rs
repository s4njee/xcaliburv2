//! Portable verification files for the restored filesystem.

use super::tree::{ExpectedTree, RestoredEntry};
use super::{Algorithm, Kind, Member, MemberOptions, Reader, decode_path, encode_path, scan};
use crate::error::{Error, Result};
use crate::progress::Progress;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum ExportFormat {
    B3sum,
    Sha256sum,
    Mtree,
}

impl ExportFormat {
    fn algorithm(self) -> Algorithm {
        match self {
            Self::B3sum => Algorithm::Blake3,
            Self::Sha256sum | Self::Mtree => Algorithm::Sha256,
        }
    }

    fn hash_name(self) -> &'static str {
        match self.algorithm() {
            Algorithm::Blake3 => "blake3",
            _ => "sha256",
        }
    }
}

/// Export a stock verification file directly from an archive. The selected
/// format determines which digest is computed during the scan.
pub fn export_archive(
    path: &Path,
    output: &mut dyn Write,
    format: ExportFormat,
    progress: &Progress,
) -> Result<()> {
    let algorithms = [format.algorithm()];
    let (header, file) = scan::stage_records(
        path,
        progress,
        Some(MemberOptions {
            algorithms: &algorithms,
            outboard: false,
            key: None,
        }),
    )?;
    export_records(
        Reader {
            input: BufReader::new(file),
            header,
            line: Vec::new(),
        },
        output,
        format,
    )
}

/// Export an existing detached manifest without reading the source archive. That of an age file
/// has no members, so it gives the checksum of the file itself, which is called `archive`.
pub fn export_manifest(
    input: impl BufRead,
    archive: Option<&OsStr>,
    output: &mut dyn Write,
    format: ExportFormat,
) -> Result<()> {
    let reader = Reader::new(input)?;
    if reader.header().format == super::SEALED_FORMAT
        && format != ExportFormat::Mtree
        && let Some(archive) = archive
    {
        let digest = reader.header().archive.digests.get(&format.algorithm());
        let digest = digest.ok_or_else(|| {
            Error::invalid_request(format!(
                "manifest is missing the {} digest",
                format.hash_name()
            ))
        })?;
        write_checksum_line(output, digest, archive.as_bytes())?;
        return Ok(());
    }
    export_records(reader, output, format)
}

fn export_records(
    mut reader: Reader<impl BufRead>,
    output: &mut dyn Write,
    format: ExportFormat,
) -> Result<()> {
    let has_digest = reader.header().algorithms.contains(&format.algorithm());
    let tree = ExpectedTree::read(&mut reader)?;
    let mut links = HashMap::new();
    let mut has_root = false;
    let mut files = false;
    // Validate every record before emitting anything to a pipe.
    for entry in tree.entries() {
        crate::check_interrupt()?;
        let path = entry.path;
        has_root |= path.as_os_str().is_empty();
        if let Some((id, _)) = entry.file {
            files = true;
            if !has_digest {
                return Err(Error::invalid_request(format!(
                    "manifest is missing the {} member digest; export directly from the archive or regenerate with --hash {}",
                    format.hash_name(),
                    format.hash_name()
                )));
            }
            if format == ExportFormat::B3sum
                && path.to_str().is_none_or(|name| name.contains('\u{fffd}'))
            {
                return Err(Error::invalid_request(format!(
                    "b3sum cannot check the filename {}; use --export sha256sum or mtree",
                    encode_path(path.as_os_str())
                )));
            }
            if format == ExportFormat::Mtree {
                *links.entry(id).or_insert(0usize) += 1;
            }
        }
        if format == ExportFormat::Mtree {
            if path
                .as_os_str()
                .as_bytes()
                .iter()
                .any(|byte| b"?*[".contains(byte))
            {
                return Err(Error::invalid_request(format!(
                    "mtree treats {} as a wildcard; use a checksum export for literal file names",
                    encode_path(path.as_os_str())
                )));
            }
            if entry
                .member
                .is_some_and(|member| member.kind == Kind::Other)
            {
                return Err(Error::unsupported_format(format!(
                    "mtree cannot represent the type of {}",
                    encode_path(path.as_os_str())
                )));
            }
        }
    }
    if format != ExportFormat::Mtree && !files {
        return Err(Error::invalid_request(
            "a checksum list needs at least one regular file",
        ));
    }

    if format == ExportFormat::Mtree {
        output.write_all(b"#mtree\n")?;
        if !has_root {
            output.write_all(b". type=dir\n")?;
        }
        for entry in tree.entries() {
            crate::check_interrupt()?;
            let nlink = entry.file.map(|(id, _)| links[&id]);
            write_mtree(output, entry, nlink)?;
        }
    } else {
        for entry in tree.entries() {
            crate::check_interrupt()?;
            if let Some((_, file)) = entry.file {
                let name = Path::new(".").join(entry.path);
                write_checksum_line(
                    &mut *output,
                    &file.digests[&format.algorithm()],
                    name.as_os_str().as_bytes(),
                )?;
            }
        }
    }
    Ok(())
}

/// Write one GNU-style checksum record, escaping the filename byte-for-byte.
#[doc(hidden)]
pub fn write_checksum_line(output: &mut dyn Write, digest: &str, name: &[u8]) -> io::Result<()> {
    if name
        .iter()
        .any(|byte| matches!(byte, b'\\' | b'\n' | b'\r'))
    {
        output.write_all(b"\\")?;
    }
    write!(output, "{digest}  ")?;
    let mut start = 0;
    for (index, byte) in name.iter().enumerate() {
        let escape = match byte {
            b'\\' => b"\\\\",
            b'\n' => b"\\n",
            b'\r' => b"\\r",
            _ => continue,
        };
        output.write_all(&name[start..index])?;
        output.write_all(escape)?;
        start = index + 1;
    }
    output.write_all(&name[start..])?;
    output.write_all(b"\n")
}

fn write_mtree(
    output: &mut dyn Write,
    entry: RestoredEntry<'_>,
    nlink: Option<usize>,
) -> Result<()> {
    let path = entry.path.as_os_str().as_bytes();
    output.write_all(b".")?;
    if !path.is_empty() {
        output.write_all(b"/")?;
        write_mtree_name(output, path)?;
    }
    let kind = entry.member.map_or(Kind::Directory, |member| member.kind);
    let name = match kind {
        Kind::File | Kind::Hardlink => "file",
        Kind::Directory => "dir",
        Kind::Symlink => "link",
        Kind::Fifo => "fifo",
        Kind::CharacterDevice => "char",
        Kind::BlockDevice => "block",
        Kind::Other => unreachable!("validated mtree entry types"),
    };
    write!(output, " type={name}")?;
    if let Some(member) = entry.file.map(|(_, file)| file).or(entry.member) {
        write_mtree_metadata(output, member)?;
    }
    if let Some((_, file)) = entry.file {
        write!(
            output,
            " size={} sha256digest={}",
            file.size,
            file.digests[&Algorithm::Sha256]
        )?;
        if let Some(nlink) = nlink.filter(|&count| count > 1) {
            write!(output, " nlink={nlink}")?;
        }
    } else if kind == Kind::Symlink {
        let target = entry
            .member
            .and_then(|member| member.link.as_deref())
            .expect("validated link");
        let target = decode_path(target)?;
        output.write_all(b" link=")?;
        write_mtree_name(output, target.as_os_str().as_bytes())?;
    }
    writeln!(output)?;
    Ok(())
}

fn write_mtree_metadata(output: &mut dyn Write, member: &Member) -> io::Result<()> {
    if member.kind != Kind::Symlink
        && let Some(mode) = member.mode
    {
        write!(output, " mode={mode:04o}")?;
    }
    if let Some(uid) = member.uid {
        write!(output, " uid={uid}")?;
    }
    if let Some(gid) = member.gid {
        write!(output, " gid={gid}")?;
    }
    if let Some(time) = member.mtime {
        write!(output, " time={}.{:09}", time.seconds, time.nanos)?;
    }
    Ok(())
}

fn write_mtree_name(output: &mut dyn Write, name: &[u8]) -> io::Result<()> {
    let mut start = 0;
    for (index, &byte) in name.iter().enumerate() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-') {
            continue;
        }
        output.write_all(&name[start..index])?;
        write!(output, "\\{byte:03o}")?;
        start = index + 1;
    }
    output.write_all(&name[start..])
}
