//! `--immutable` (LIB-5): files that never change once they are written, many of them named after
//! their content. What has a name at the destination is left alone. A new file whose name is a BLAKE3
//! gets that name only if it is right, which also finds a file that was damaged at the source.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

/// The BLAKE3 that a file name gives: 64 hex digits, alone or before a dot.
pub fn named_digest(name: &[u8]) -> Option<blake3::Hash> {
    let stem = name.split(|&byte| byte == b'.').next()?;
    blake3::Hash::from_hex(stem).ok()
}

/// Whether `bytes` may have this name.
pub fn fits(name: &[u8], bytes: &[u8]) -> bool {
    named_digest(name).is_none_or(|digest| blake3::hash(bytes) == digest)
}

/// Whether the file may have this name.
pub fn file_fits(name: &[u8], file: &File) -> io::Result<bool> {
    let Some(digest) = named_digest(name) else { return Ok(true) };
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; 1 << 20];
    let mut at = 0;
    loop {
        match file.read_at(&mut buffer, at) {
            Ok(0) => return Ok(hasher.finalize() == digest),
            Ok(count) => {
                hasher.update(&buffer[..count]);
                at += count as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_name_that_is_a_digest_is_checked() {
        let digest = blake3::hash(b"content").to_hex();
        for name in [digest.to_string(), format!("{digest}.tar"), format!("{digest}.tar.zst")] {
            assert!(fits(name.as_bytes(), b"content"), "{name}");
            assert!(!fits(name.as_bytes(), b"contents"), "{name}");
        }
        for name in ["config.json", "", ".", &digest[..63], &format!("{digest}0"), &format!("a-{digest}"), &format!(".{digest}")]
        {
            assert!(fits(name.as_bytes(), b"anything"), "{name}");
        }
    }
}
