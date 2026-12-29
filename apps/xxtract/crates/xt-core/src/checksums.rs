//! Stream files for checksum calculation and compare user-selected references.

use std::{
    borrow::Cow,
    collections::HashMap,
    fs::{File, Metadata, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
};

use crate::filesystem::{self, Stamp};
use sha2::{Digest, Sha256};
use xc_core::cancel::CancelToken;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Algorithm {
    Crc32,
    Sha256,
    Blake3,
}

impl Algorithm {
    pub const ALL: [Self; 3] = [Self::Crc32, Self::Sha256, Self::Blake3];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Crc32 => "CRC32",
            Self::Sha256 => "SHA-256",
            Self::Blake3 => "BLAKE3",
        }
    }

    const fn digits(self) -> usize {
        match self {
            Self::Crc32 => 8,
            Self::Sha256 | Self::Blake3 => 64,
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct Checksums {
    crc32: String,
    sha256: String,
    blake3: String,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Comparison {
    Match(Algorithm),
    Mismatch,
    Invalid,
}

fn open_regular(path: &Path) -> io::Result<(File, Metadata, Stamp)> {
    // A file may have been replaced since the tab or the drop was opened.
    // A FIFO must not leave a background checksum permanently blocked.
    let file = filesystem::nonblocking(OpenOptions::new().read(true)).open(path)?;
    let (meta, stamp) = filesystem::file_stamp(&file)?;
    if !meta.is_file() {
        return Err(io::Error::other("Expected a regular file."));
    }
    Ok((file, meta, stamp))
}

fn read_for_checksum(
    path: &Path,
    cancel: &CancelToken,
    mut update: impl FnMut(&[u8]),
    mut progress: impl FnMut(u64, u64),
) -> io::Result<()> {
    let cancelled = || io::Error::new(io::ErrorKind::Interrupted, "Checksum cancelled.");
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    let (mut file, meta, stamp) = open_regular(path)?;
    let mut buffer = vec![0; 128 * 1024];
    let mut done = 0;
    progress(done, meta.len());
    loop {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        update(&buffer[..read]);
        done += read as u64;
        progress(done, meta.len());
    }
    if done != meta.len()
        || filesystem::file_stamp(&file)?.1 != stamp
        || filesystem::path_stamp(path, true)?.1 != stamp
    {
        return Err(io::Error::other(
            "The file changed while its checksums were being calculated.",
        ));
    }
    Ok(())
}

impl Checksums {
    pub fn compute(
        path: &Path,
        cancel: &CancelToken,
        progress: impl FnMut(u64, u64),
    ) -> io::Result<Self> {
        let mut crc32 = crc32fast::Hasher::new();
        let mut sha256 = Sha256::new();
        let mut blake3 = blake3::Hasher::new();
        read_for_checksum(
            path,
            cancel,
            |chunk| {
                crc32.update(chunk);
                sha256.update(chunk);
                blake3.update(chunk);
            },
            progress,
        )?;
        Ok(Self {
            crc32: format!("{:08X}", crc32.finalize()),
            sha256: format!("{:x}", sha256.finalize()),
            blake3: blake3.finalize().to_hex().to_string(),
        })
    }

    pub fn hex(&self, algorithm: Algorithm) -> &str {
        match algorithm {
            Algorithm::Crc32 => &self.crc32,
            Algorithm::Sha256 => &self.sha256,
            Algorithm::Blake3 => &self.blake3,
        }
    }

    pub fn compare(&self, text: &str, algorithm: Option<Algorithm>) -> Comparison {
        let Some(value) = reference_hex(text) else {
            return Comparison::Invalid;
        };
        let mut valid = false;
        for choice in Algorithm::ALL {
            if algorithm.is_none_or(|required| required == choice) && value.len() == choice.digits()
            {
                valid = true;
                if value.eq_ignore_ascii_case(self.hex(choice)) {
                    return Comparison::Match(choice);
                }
            }
        }
        if valid {
            Comparison::Mismatch
        } else {
            Comparison::Invalid
        }
    }
}

pub fn sha256(path: &Path, cancel: &CancelToken) -> io::Result<String> {
    let mut hash = Sha256::new();
    read_for_checksum(path, cancel, |chunk| hash.update(chunk), |_, _| {})?;
    Ok(format!("{:x}", hash.finalize()))
}

fn sha256_line(line: &str) -> Option<(&str, Option<&str>)> {
    let line = line.trim_start();
    let is_digest =
        |text: &str| text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit());
    if let Some(name_and_digest) = line
        .strip_prefix("SHA256 (")
        .or_else(|| line.strip_prefix("SHA-256 ("))
    {
        let (name, hash) = name_and_digest.rsplit_once(") = ")?;
        return (is_digest(hash.trim()) && !name.is_empty()).then_some((hash.trim(), Some(name)));
    }
    let (hash, rest) = line.split_at_checked(64)?;
    if !is_digest(hash) {
        return None;
    }
    if rest.trim().is_empty() {
        return Some((hash, None));
    }
    let name = rest
        .strip_prefix("  ")
        .or_else(|| rest.strip_prefix(" *"))?;
    (!name.is_empty()).then_some((hash, Some(name)))
}

fn checksum_text(bytes: &[u8]) -> io::Result<Cow<'_, str>> {
    let invalid = || io::Error::other("Use a UTF-8 or BOM-marked UTF-16 checksum file.");
    if let Some(body) = bytes.strip_prefix(&[0xff, 0xfe]) {
        let (words, remainder) = body.as_chunks::<2>();
        if !remainder.is_empty() {
            return Err(invalid());
        }
        return char::decode_utf16(words.iter().copied().map(u16::from_le_bytes))
            .collect::<Result<String, _>>()
            .map(Cow::Owned)
            .map_err(|_| invalid());
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    std::str::from_utf8(bytes)
        .map(Cow::Borrowed)
        .map_err(|_| invalid())
}

/// Match a checksum list against explicitly chosen paths. Manifest names are
/// only compared to those paths. They are never opened or used as output paths.
pub fn sha256_expectations(
    reference: &Path,
    selected: &[PathBuf],
) -> io::Result<Vec<Option<String>>> {
    const MAX_REFERENCE: u64 = 4 * 1024 * 1024;
    let (mut file, _, stamp) = open_regular(reference)?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_REFERENCE + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_REFERENCE {
        return Err(io::Error::other("The checksum file exceeds 4 MiB."));
    }
    if filesystem::file_stamp(&file)?.1 != stamp
        || filesystem::path_stamp(reference, true)?.1 != stamp
    {
        return Err(io::Error::other(
            "The checksum file changed while it was being read.",
        ));
    }
    let document = checksum_text(&bytes)?;
    let mut by_name = HashMap::<_, Vec<usize>>::new();
    for (index, path) in selected.iter().enumerate() {
        if let Some(name) = path.file_name() {
            by_name.entry(name).or_default().push(index);
        }
    }
    let mut expected = vec![None; selected.len()];
    let mut records = 0;
    let mut bare = None;
    for (index, line) in document.lines().enumerate() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        records += 1;
        let (hash, name) = sha256_line(line).ok_or_else(|| {
            io::Error::other(format!("Invalid SHA-256 record on line {}.", index + 1))
        })?;
        let Some(name) = name else {
            bare = Some(hash);
            continue;
        };
        let name = Path::new(name);
        let name = name.strip_prefix(".").unwrap_or(name);
        let candidates = name.file_name().and_then(|leaf| by_name.get(leaf));
        let mut matching = candidates.into_iter().flatten().copied().filter(|&i| {
            if name.is_absolute() {
                selected[i] == name
            } else {
                selected[i].ends_with(name)
            }
        });
        if let Some(i) = matching.next() {
            if matching.next().is_some() || expected[i].is_some() {
                return Err(io::Error::other(format!(
                    "Ambiguous checksum on line {}. Use one matching path per file.",
                    index + 1
                )));
            }
            expected[i] = Some(hash.into());
        }
    }
    if let Some(hash) = bare {
        if selected.len() != 1 || records != 1 {
            return Err(io::Error::other(
                "A bare SHA-256 digest requires exactly one selected file.",
            ));
        }
        expected[0] = Some(hash.into());
    }
    if records == 0 {
        return Err(io::Error::other("The file contains no SHA-256 checksums."));
    }
    Ok(expected)
}

/// A bare digest, the first field of a GNU checksum line, or a BSD tagged
/// checksum such as `SHA256 (archive.zip) = <digest>`.
fn reference_hex(text: &str) -> Option<&str> {
    let line = text.lines().find(|line| !line.trim().is_empty())?;
    let first = line.split_ascii_whitespace().next()?;
    let first = first.strip_prefix('\\').unwrap_or(first);
    let value = if first.bytes().all(|b| b.is_ascii_hexdigit()) {
        first
    } else {
        let (prefix, value) = line.rsplit_once('=')?;
        if !["SHA256", "SHA-256", "BLAKE3", "CRC32", "B3"]
            .contains(&prefix.split_ascii_whitespace().next()?)
        {
            return None;
        }
        value.trim()
    };
    matches!(value.len(), 8 | 64)
        .then_some(value)
        .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub fn load_reference(path: &Path) -> io::Result<(Algorithm, String)> {
    let extension = path.extension().map(|ext| ext.as_encoded_bytes());
    let expected = match extension {
        Some(ext) if ext.eq_ignore_ascii_case(b"sha256") => Algorithm::Sha256,
        Some(ext) if ext.eq_ignore_ascii_case(b"b3") => Algorithm::Blake3,
        _ => return Err(io::Error::other("Drop a .sha256 or .b3 checksum file.")),
    };
    let (file, _, _) = open_regular(path)?;
    let mut bytes = Vec::new();
    // A small checksum file can include the named archive after the digest.
    file.take(64 * 1024).read_to_end(&mut bytes)?;
    let input = String::from_utf8_lossy(&bytes);
    let hex = reference_hex(&input)
        .filter(|hex| hex.len() == expected.digits())
        .ok_or_else(|| io::Error::other("No matching checksum was found in the file."))?;
    Ok((expected, hex.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn hashes_match_reference_vectors_and_compare_by_algorithm() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("known.bin");
        fs::write(&archive, b"abc").unwrap();
        let mut updates = Vec::new();
        let hashes = Checksums::compute(&archive, &CancelToken::new(), |read, total| {
            updates.push((read, total))
        })
        .unwrap();
        assert_eq!(updates, [(0, 3), (3, 3)]);
        assert_eq!(hashes.hex(Algorithm::Crc32), "352441C2");
        assert_eq!(
            hashes.hex(Algorithm::Sha256),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256(&archive, &CancelToken::new()).unwrap(),
            hashes.hex(Algorithm::Sha256)
        );
        assert_eq!(
            hashes.hex(Algorithm::Blake3),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
        let path = dir.path().join("known.b3");
        fs::write(
            &path,
            format!("{}  known.bin\n", hashes.hex(Algorithm::Blake3)),
        )
        .unwrap();
        let (kind, expected) = load_reference(&path).unwrap();
        assert_eq!(
            hashes.compare(&expected, Some(kind)),
            Comparison::Match(Algorithm::Blake3)
        );
        assert_eq!(
            hashes.compare(&expected, Some(Algorithm::Sha256)),
            Comparison::Mismatch
        );
        assert_eq!(
            hashes.compare("352441c2", None),
            Comparison::Match(Algorithm::Crc32)
        );
        assert_eq!(hashes.compare("35XYZ", None), Comparison::Invalid);
        let tagged = format!("SHA256 (known.bin) = {}", hashes.hex(Algorithm::Sha256));
        assert_eq!(
            hashes.compare(&tagged, None),
            Comparison::Match(Algorithm::Sha256)
        );
        let cancel = CancelToken::new();
        cancel.cancel();
        assert_eq!(
            Checksums::compute(&archive, &cancel, |_, _| unreachable!())
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn a_named_checksum_list_matches_only_selected_paths() {
        let dir = tempfile::tempdir().unwrap();
        let reference = dir.path().join("files.sha256");
        let selected = [
            dir.path().join("first/写真 & 100%.txt"),
            dir.path().join("second/写真 & 100%.txt"),
            dir.path().join("notes.txt"),
        ];
        let left = "a".repeat(64);
        let right = "b".repeat(64);
        fs::write(&reference, format!(
                "\u{feff}{right} *./second/写真 & 100%.txt\r\nSHA256 ({}) = {left}\r\n{left}  ../outside.txt\r\n",
            selected[0].display(),
        )).unwrap();
        assert_eq!(
            sha256_expectations(&reference, &selected).unwrap(),
            [Some(left.clone()), Some(right), None]
        );

        fs::write(&reference, format!("{left}  写真 & 100%.txt\n")).unwrap();
        assert!(
            sha256_expectations(&reference, &selected)
                .unwrap_err()
                .to_string()
                .contains("Ambiguous")
        );

        let mut utf16 = vec![0xff, 0xfe];
        utf16.extend(
            format!("{left}\r\n")
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        fs::write(&reference, utf16).unwrap();
        assert!(sha256_expectations(&reference, &selected).is_err());
        assert_eq!(
            sha256_expectations(&reference, &selected[2..]).unwrap(),
            [Some(left)]
        );
    }
}
