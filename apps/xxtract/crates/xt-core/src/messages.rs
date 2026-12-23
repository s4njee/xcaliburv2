//! User-facing advice keyed by the engine's stable error codes.

use std::path::Path;

use xc_core::{ErrorKind, ErrorReport};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserMessage {
    pub title: &'static str,
    pub body: String,
    pub action: String,
    pub code: &'static str,
}

impl UserMessage {
    pub fn for_error(path: &Path, error: &xc_core::Error) -> Self {
        Self::for_report(path, &ErrorReport::from(error))
    }

    pub fn for_report(path: &Path, report: &ErrorReport) -> Self {
        let code = report.kind.code();
        if matches!(&report.kind, ErrorKind::LimitExceeded { limit }
            if limit == crate::member_run::TEMP_COPY_LIMIT)
        {
            return Self {
                title: "Temporary copy too large",
                body: crate::fmt::label(&report.message),
                action: "Use Extract to…".into(),
                code,
            };
        }
        let missing = matches!(report.kind, ErrorKind::Io { os_error: Some(errno), .. }
            if std::io::Error::from_raw_os_error(errno).kind() == std::io::ErrorKind::NotFound);
        let (title, description, action) = if missing {
            (
                "File or folder not found",
                "The file or folder xc tried to access no longer exists.",
                "Refresh the archive or choose another path.",
            )
        } else {
            copy(code).unwrap_or((
                "Archive operation failed",
                "The operation did not finish.",
                "Try again or check the engine log.",
            ))
        };
        let archive = report.archive.as_deref().unwrap_or(path);
        let archive = crate::fmt::label(&archive.to_string_lossy());
        let mut body = format!("“{archive}” — {description}");
        if let Some(member) = &report.member {
            body.push_str(&format!(
                " Member “{}”.",
                crate::fmt::label(&member.to_string_lossy())
            ));
        }
        let action = match report.kind {
            ErrorKind::HelperMissing { helper: "rar" } => {
                "Install rar to create RAR archives.".into()
            }
            ErrorKind::HelperMissing { helper } => {
                format!("Install or enable {helper}, then try again.")
            }
            _ => action.into(),
        };
        Self {
            title,
            body,
            action,
            code,
        }
    }
}

fn copy(code: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match code {
        "not_an_archive" => (
            "Not an archive",
            "xc did not recognize this file as an archive.",
            "Choose a supported archive.",
        ),
        "unsupported_format" => (
            "Unsupported archive format",
            "This build cannot perform the operation on this format.",
            "Check the file format or try a build that supports it.",
        ),
        "unsupported_method" => (
            "Unsupported compression method",
            "A member uses a method xc cannot read.",
            "Try another copy of the archive.",
        ),
        "password_required" => (
            "Password needed",
            "The archive or member is encrypted.",
            "Unlock it with a version that supports its encryption.",
        ),
        "wrong_password" => (
            "Wrong password",
            "The supplied password did not unlock the archive.",
            "Check the password and retry.",
        ),
        "unknown_signer" => (
            "Archive signer is unknown",
            "The signing key has no matching trust entry.",
            "Verify the signing key before adding it to xc's trust store.",
        ),
        "signer_out_of_scope" => (
            "Trust rule does not cover this archive",
            "The signing key is known, but its trust rule does not cover this archive.",
            "Check the archive name and the trust rule for the signer.",
        ),
        "corrupt" => (
            "Archive is damaged",
            "xc found inconsistent archive data.",
            "Get a fresh copy.",
        ),
        "truncated" => (
            "Archive is incomplete",
            "xc reached the end of the file before the archive was complete.",
            "Finish the download or get a fresh copy.",
        ),
        "limit_exceeded" => (
            "Archive limit reached",
            "The operation exceeded an engine safety limit.",
            "Use a smaller archive or review the engine limit.",
        ),
        "unsafe_path" => (
            "Unsafe member path",
            "A member path is not safe to extract as written.",
            "Leave the member out or get a corrected archive.",
        ),
        "conflict" => (
            "Destination already exists",
            "The operation could not safely publish its result.",
            "Choose another destination or change the conflict setting.",
        ),
        "source_changed" => (
            "Archive changed on disk",
            "The file no longer matches the open archive.",
            "Refresh or reopen the archive.",
        ),
        "invalid_request" => (
            "Invalid archive request",
            "The settings for this operation are not valid together.",
            "Review the options and retry.",
        ),
        "io" => (
            "Could not access the file",
            "xc could not read or write a file.",
            "Check that it still exists and that the drive is available.",
        ),
        "no_space" => (
            "Not enough space",
            "The destination has no room to finish.",
            "Free up space or choose another destination.",
        ),
        "permission_denied" => (
            "Permission denied",
            "The operating system did not allow this file operation.",
            "Check access to the source and destination.",
        ),
        "helper_missing" => (
            "Required helper unavailable",
            "One of the system helpers needed by xc is unavailable.",
            "Install the required helper.",
        ),
        "helper_failed" => (
            "Archive helper failed",
            "A system helper did not finish the operation.",
            "Check the helper installation and try again.",
        ),
        "worker_crashed" => (
            "Archive worker stopped",
            "The worker exited without a result.",
            "Try another copy of the archive.",
        ),
        "timed_out" => (
            "Archive operation timed out",
            "The worker did not finish in time.",
            "Retry or try another copy of the archive.",
        ),
        "cancelled" => (
            "Archive operation cancelled",
            "The operation was stopped.",
            "Restart it if needed.",
        ),
        "other" => (
            "Archive operation failed",
            "xc could not finish the operation.",
            "Try again or check the engine log.",
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pinned_engine_code_has_user_copy_and_names_the_archive() {
        // ErrorKind is non_exhaustive. Read the authoritative stable-code match from the
        // workspace engine so adding a code fails this test even before any fixtures emit it.
        let source = include_str!("../../../../../xc/crates/xc-core/src/error.rs");
        let codes = source
            .split_once("pub fn code(&self)")
            .unwrap()
            .1
            .split_once("pub fn suggestion(&self)")
            .unwrap()
            .0
            .lines()
            .filter_map(|line| line.split_once("=> \""))
            .filter_map(|(_, value)| value.split_once('"').map(|(code, _)| code));
        let mut checked = 0;
        for code in codes {
            let (title, body, suggestion) =
                copy(code).unwrap_or_else(|| panic!("no copy for {code}"));
            assert!(
                !title.is_empty() && !body.is_empty() && !suggestion.is_empty(),
                "{code}"
            );
            checked += 1;
        }
        assert!(checked >= 21);
        let error = xc_core::Error::new(ErrorKind::NotAnArchive, "engine detail");
        let message = UserMessage::for_error(Path::new("/tmp/looks-like.zip"), &error);
        assert!(message.body.contains("/tmp/looks-like.zip"));
        assert_eq!(message.code, "not_an_archive");
    }
}
