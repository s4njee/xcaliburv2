//! The b3sum-compatible XXBackup files.b3 and parts.b3 format.
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{BufRead, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use aws_lc_rs::digest::{self, SHA3_512};

use crate::hash::{Algorithm, Sum};

const HEADER: &[u8] = b"# xsum v1 ";
const LIMIT: u64 = 64 * 1024;

pub struct Manifest {
    pub algorithm: Algorithm,
    pub entries: BTreeMap<PathBuf, Sum>,
    /// SHA3-512 of the exact bytes, including separators and line endings, for signatures.
    pub fingerprint: digest::Digest,
}

/// Reads the manifest completely and validates every name before any file is opened.
pub fn read(mut input: impl BufRead, override_algorithm: Option<Algorithm>) -> Result<Manifest> {
    let mut entries = BTreeMap::new();
    let mut algorithm = override_algorithm.unwrap_or_default();
    let mut fingerprint = digest::Context::new(&SHA3_512);
    let mut line = Vec::new();
    for number in 1.. {
        line.clear();
        if input.by_ref().take(LIMIT).read_until(b'\n', &mut line)? == 0 {
            break;
        }
        let parsed = (|| -> Result<()> {
            ensure!((line.len() as u64) < LIMIT, "manifest line too long");
            fingerprint.update(&line);
            let contents = line.strip_suffix(b"\n").unwrap_or(&line);
            let contents = contents.strip_suffix(b"\r").unwrap_or(contents);
            if number == 1
                && let Some(name) = contents.strip_prefix(HEADER)
            {
                algorithm = Algorithm::parse(std::str::from_utf8(name)?)
                    .context("unknown checksum algorithm")?;
                ensure!(
                    override_algorithm.is_none_or(|expected| expected == algorithm),
                    "manifest algorithm disagrees with --algo"
                );
            } else {
                let (path, sum) = parse_line(contents, algorithm)?;
                ensure!(
                    entries.insert(path.clone(), sum).is_none(),
                    "duplicate path {path:?}"
                );
            }
            Ok(())
        })();
        parsed.with_context(|| format!("manifest line {number}"))?;
    }
    Ok(Manifest {
        algorithm,
        entries,
        fingerprint: fingerprint.finish(),
    })
}

fn parse_line(line: &[u8], algorithm: Algorithm) -> Result<(PathBuf, Sum)> {
    let escaped = line.first() == Some(&b'\\');
    let line = &line[usize::from(escaped)..];
    let digits = algorithm.digest_len() * 2;
    let (hex, path) = if algorithm == Algorithm::Blake3
        && let Some(tagged) = line.strip_prefix(b"BLAKE3 (")
        && let Some(split) = tagged.windows(4).rposition(|part| part == b") = ")
    {
        (&tagged[split + 4..], &tagged[..split])
    } else if line
        .get(digits..digits + 2)
        .is_some_and(|separator| matches!(separator, b"  " | b" *"))
    {
        (&line[..digits], &line[digits + 2..])
    } else {
        bail!("invalid checksum record");
    };
    let bytes = hex::decode(hex).context("invalid checksum hex")?;
    let sum = Sum::from_bytes(algorithm, &bytes)?;
    let path = if escaped {
        unescape(path)?
    } else {
        path.to_vec()
    };
    let path = crate::tree::relative(Path::new(OsStr::from_bytes(&path)))?;
    Ok((path, sum))
}

fn unescape(path: &[u8]) -> Result<Vec<u8>> {
    let mut output = Vec::with_capacity(path.len());
    let mut input = path.iter().copied();
    while let Some(ch) = input.next() {
        output.push(match ch {
            b'\\' => match input.next() {
                Some(b'\\') => b'\\',
                Some(b'n') => b'\n',
                Some(b'r') => b'\r',
                _ => bail!("invalid filename escape"),
            },
            other => other,
        });
    }
    Ok(output)
}

pub fn write_header(mut out: impl Write, algorithm: Algorithm) -> std::io::Result<()> {
    if algorithm != Algorithm::Blake3 {
        out.write_all(HEADER)?;
        writeln!(out, "{}", algorithm.name())?;
    }
    Ok(())
}

pub fn write_entry(mut out: impl Write, path: &Path, digest: &Sum) -> std::io::Result<()> {
    let bytes = path.as_os_str().as_bytes();
    let escaped = bytes.iter().any(|&ch| matches!(ch, b'\\' | b'\n' | b'\r'));
    if escaped {
        out.write_all(b"\\")?;
    }
    write!(out, "{digest}  ")?;
    if escaped {
        for &ch in bytes {
            match ch {
                b'\\' => out.write_all(b"\\\\")?,
                b'\n' => out.write_all(b"\\n")?,
                b'\r' => out.write_all(b"\\r")?,
                _ => out.write_all(&[ch])?,
            }
        }
    } else {
        out.write_all(bytes)?;
    }
    out.write_all(b"\n")
}
