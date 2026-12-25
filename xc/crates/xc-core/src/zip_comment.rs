//! The comment of a ZIP archive, for writers that end with an empty one (XC-N5).

use crate::{Error, ErrorKind, Result};
use std::io::{self, Write};

/// Refuse a text that a ZIP can't have as its comment.
pub fn check(comment: &str) -> Result<()> {
    if comment.len() > usize::from(u16::MAX) {
        return Err(Error::invalid_request(
            "a ZIP comment can have at most 65535 bytes",
        ));
    }
    if comment.contains("PK\u{5}\u{6}") {
        return Err(Error::invalid_request(
            "a ZIP comment cannot contain the mark that ends a ZIP archive",
        ));
    }
    Ok(())
}

/// Have `write` write a ZIP archive to `output`, and give it this comment.
pub fn write<T>(
    output: &mut dyn Write,
    comment: Option<&str>,
    write: impl FnOnce(&mut dyn Write) -> Result<T>,
) -> Result<T> {
    let Some(comment) = comment.filter(|comment| !comment.is_empty()) else {
        return write(output);
    };
    check(comment)?;
    let mut output = HoldLast {
        output,
        held: Vec::with_capacity(2),
    };
    let result = write(&mut output)?;
    // The archive ends with the length of its comment.
    if output.held != [0, 0] {
        return Err(Error::new(
            ErrorKind::Other,
            "the ZIP writer did not end the archive as expected",
        ));
    }
    let output = output.output;
    output.write_all(&(comment.len() as u16).to_le_bytes())?;
    output.write_all(comment.as_bytes())?;
    output.flush()?;
    Ok(result)
}

/// Passes on everything but the last two bytes.
struct HoldLast<'a> {
    output: &'a mut dyn Write,
    held: Vec<u8>,
}

impl Write for HoldLast<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let keep = bytes.len().min(2);
        let (now, last) = bytes.split_at(bytes.len() - keep);
        let out = (self.held.len() + keep).saturating_sub(2);
        self.output.write_all(&self.held[..out])?;
        self.held.drain(..out);
        self.output.write_all(now)?;
        self.held.extend_from_slice(last);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_comment_follows_however_the_archive_is_written() {
        let archive = b"some archive\0\0";
        for size in 1..=archive.len() {
            let mut out = Vec::new();
            write(&mut out, Some("text"), |output| {
                for part in archive.chunks(size) {
                    output.write_all(part)?;
                }
                Ok(())
            })
            .unwrap();
            assert_eq!(out, b"some archive\x04\0text", "{size}");
        }
        let error = write(&mut Vec::new(), Some("text"), |output| {
            Ok(output.write_all(b"not a zip")?)
        });
        assert_eq!(error.unwrap_err().kind(), &ErrorKind::Other);
        assert!(check(&"x".repeat(65536)).is_err());
        assert!(check("PK\u{5}\u{6}").is_err());
    }
}
