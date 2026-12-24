//! The exit status of every `xc` command (SCR-1).

use xc_core::error::NoSuchMember;
use xc_core::{Error, ErrorKind};

pub(crate) const FAILURE: i32 = 1;
const USAGE: i32 = 2;
const NOT_FOUND: i32 = 3;
const UNSUPPORTED: i32 = 4;
const CORRUPT: i32 = 5;
const REFUSED: i32 = 6;
const STRICT: i32 = 7;
const UNKNOWN_SIGNER: i32 = 8;
const SIGNER_OUT_OF_SCOPE: i32 = 9;
const BAD_SIGNATURE: i32 = 10;
pub(crate) const INTERRUPTED: i32 = 128 + libc::SIGINT;

/// The status for a command that failed with `error`.
pub(crate) fn status(error: &Error) -> i32 {
    if error.is::<crate::warnings::StrictWarnings>() {
        return STRICT;
    }
    if error.is::<NoSuchMember>() || error.is::<crate::expect::NoLine>() {
        return NOT_FOUND;
    }
    if error.is::<crate::expect::BadSignature>() {
        return BAD_SIGNATURE;
    }
    match error.kind() {
        ErrorKind::InvalidRequest => USAGE,
        ErrorKind::Io {
            os_error: Some(libc::ENOENT | libc::ENOTDIR),
            ..
        } => NOT_FOUND,
        ErrorKind::NotAnArchive
        | ErrorKind::UnsupportedFormat
        | ErrorKind::UnsupportedMethod { .. } => UNSUPPORTED,
        ErrorKind::Corrupt { .. } | ErrorKind::Truncated => CORRUPT,
        ErrorKind::Conflict | ErrorKind::UnsafePath { .. } | ErrorKind::LimitExceeded { .. } => {
            REFUSED
        }
        ErrorKind::UnknownSigner { .. } => UNKNOWN_SIGNER,
        ErrorKind::SignerOutOfScope { .. } => SIGNER_OUT_OF_SCOPE,
        ErrorKind::Cancelled => INTERRUPTED,
        _ => FAILURE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table in `man/xc.roff` and `docs/errors.md`.
    const TABLE: [(i32, &str); 12] = [
        (0, "Success"),
        (
            FAILURE,
            "General failure, such as a read or permission error",
        ),
        (USAGE, "Usage error, or an invalid configuration"),
        (NOT_FOUND, "A file or archive member was not found"),
        (
            UNSUPPORTED,
            "Not an archive, or an unsupported format or method",
        ),
        (CORRUPT, "Damaged or truncated data, or failed verification"),
        (
            REFUSED,
            "Conflict with an existing file, or a refused entry or limit",
        ),
        (STRICT, "Stopped by a warning under --strict"),
        (UNKNOWN_SIGNER, "The signer is unknown"),
        (
            SIGNER_OUT_OF_SCOPE,
            "The signer is outside its configured archive-name scope",
        ),
        (
            BAD_SIGNATURE,
            "The signature given with --sig is missing or not good",
        ),
        (INTERRUPTED, "Interrupted"),
    ];

    #[test]
    fn the_documented_tables_match_the_code() {
        let man = include_str!("../../../man/xc.roff");
        let section = man.split(".SH EXIT STATUS").nth(1).unwrap();
        let section = section.split("\n.SH ").next().unwrap();
        let rows: String = TABLE
            .iter()
            .map(|(code, text)| format!(".TP\n.B {code}\n{}.\n", text.replace("--", "\\-\\-")))
            .collect();
        assert!(section.contains(&rows), "man/xc.roff needs:\n{rows}");
        let docs = include_str!("../../../docs/errors.md");
        let section = docs.split("## Exit status").nth(1).unwrap();
        let section = section.split("\n## ").next().unwrap();
        let rows: String = TABLE
            .iter()
            .map(|(code, text)| {
                let text = text.replace("--strict", "`--strict`");
                format!("| {code} | {} |\n", text.replace("--sig", "`--sig`"))
            })
            .collect();
        assert!(section.contains(&rows), "docs/errors.md needs:\n{rows}");
    }

    #[test]
    fn kinds_without_a_code_of_their_own_are_general_failures() {
        for kind in [
            ErrorKind::Other,
            ErrorKind::NoSpace,
            ErrorKind::WrongPassword,
        ] {
            assert_eq!(status(&Error::new(kind, "failure")), FAILURE);
        }
        let strict = Error::from(std::io::Error::other(crate::warnings::StrictWarnings))
            .with_kind(ErrorKind::InvalidRequest);
        assert_eq!(status(&strict), STRICT);
    }
}
