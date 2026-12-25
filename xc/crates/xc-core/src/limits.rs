//! Fixed bounds for data decoded outside libarchive.

use crate::{Error, ErrorKind, Result};

/// The most memory one decoder may ask for.
pub(crate) const DECODER_MEMORY: u64 = 256 << 20;

pub(crate) fn check(value: u64, maximum: u64, limit: &str) -> Result<()> {
    if value > maximum {
        return Err(exceeded(limit, maximum));
    }
    Ok(())
}

pub(crate) fn exceeded(limit: &str, maximum: u64) -> Error {
    debug_assert!(crate::messages::limit(limit).is_some(), "{limit}");
    Error::new(
        ErrorKind::LimitExceeded {
            limit: limit.into(),
        },
        format!("{limit} exceeds {maximum}"),
    )
}
