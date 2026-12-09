//! Stream one archive through all three checksum algorithms off the UI thread.

use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

use rustix::fs::OFlags;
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

fn open_regular(path: &Path) -> io::Result<(File, Metadata)> {
    // A file may have been replaced since the tab or the drop was opened.
    // A FIFO must not leave a background checksum permanently blocked.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(OFlags::NONBLOCK.bits() as i32)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("Expected a regular file."));
    }
    Ok((file, meta))
}

impl Checksums {
    pub fn compute(
        path: &Path,
        cancel: &CancelToken,
        mut progress: impl FnMut(u64, u64),
    ) -> io::Result<Self> {
        fn identity(meta: &Metadata) -> (u64, u64, u64, i64, i64, i64, i64) {
            (
                meta.dev(),
                meta.ino(),
                meta.len(),
                meta.mtime(),
                meta.mtime_nsec(),
                meta.ctime(),
                meta.ctime_nsec(),
            )
        }
        if cancel.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Checksum cancelled.",
            ));
        }
        let (mut file, meta) = open_regular(path)?;
        let mut crc32 = crc32fast::Hasher::new();
        let mut sha256 = Sha256::new();
        let mut blake3 = blake3::Hasher::new();
        let mut buffer = vec![0; 128 * 1024];
        let mut done = 0;
        progress(done, meta.len());
        loop {
            if cancel.is_cancelled() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Checksum cancelled.",
                ));
            }
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            let chunk = &buffer[..read];
            crc32.update(chunk);
            sha256.update(chunk);
            blake3.update(chunk);
            done += read as u64;
            progress(done, meta.len());
        }
        if done != meta.len()
            || identity(&file.metadata()?) != identity(&meta)
            || identity(&fs::metadata(path)?) != identity(&meta)
        {
            return Err(io::Error::other(
                "The archive changed while its checksums were being calculated.",
            ));
        }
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
    let (file, _) = open_regular(path)?;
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
}
