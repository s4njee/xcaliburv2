//! The names that repository objects can have.

use std::io::{self, ErrorKind};

pub const PENDING_PREFIX: &str = ".pending-";

pub fn valid_segment(segment: &str) -> bool {
    !matches!(segment, "" | "." | "..")
        && !segment.starts_with(PENDING_PREFIX)
        && valid_prefix(segment)
}

pub fn valid_prefix(prefix: &str) -> bool {
    prefix
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

pub fn invalid_key() -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, "invalid repository object key")
}

/// Check a whole key, for storage without directories.
pub fn check(key: &str) -> io::Result<()> {
    if key.split('/').all(valid_segment) {
        Ok(())
    } else {
        Err(invalid_key())
    }
}

/// Check the start of a key. It can end within a segment or after a slash.
pub fn check_prefix(prefix: &str) -> io::Result<()> {
    let (parents, start) = prefix.rsplit_once('/').unwrap_or(("", prefix));
    if valid_prefix(start) && (!prefix.contains('/') || check(parents).is_ok()) {
        Ok(())
    } else {
        Err(invalid_key())
    }
}
