//! User-facing advice keyed by the engine's stable error codes.

use std::{
    fmt, io,
    path::{Path, PathBuf},
};

use xc_core::{ErrorKind, ErrorReport};

use crate::filesystem;

/// Keep the destination and original I/O error available to the caller.
pub fn destination_error(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        DestinationError {
            path: path.to_owned(),
            error,
        },
    )
}

#[derive(Debug)]
struct DestinationError {
    path: PathBuf,
    error: io::Error,
}

const RECONNECT_SHARE: &str = "Reconnect to the share or choose another destination.";
const CLOUD_DESTINATION: &str = "Reconnect your cloud storage or choose a local destination.";

impl fmt::Display for DestinationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = crate::fmt::label(&self.path.to_string_lossy());
        if filesystem::network_unavailable(self.error.raw_os_error()) {
            return write!(f, "Could not reach destination “{path}”. {RECONNECT_SHARE}");
        }
        if filesystem::cloud_unavailable(self.error.raw_os_error()) {
            return write!(
                f,
                "Could not reach the cloud destination “{path}”. {CLOUD_DESTINATION}"
            );
        }
        match self.error.kind() {
            io::ErrorKind::PermissionDenied => write!(
                f,
                "Access denied at destination “{path}”. Check that you can write there or choose another destination."
            ),
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => write!(
                f,
                "Not enough space at destination “{path}”. Free up space or choose another destination."
            ),
            _ => write!(
                f,
                "Could not prepare destination “{path}”. {} Check the path or choose another destination.",
                self.error
            ),
        }
    }
}

impl std::error::Error for DestinationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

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
        let os_error = match report.kind {
            ErrorKind::Io { os_error, .. } => os_error,
            _ => None,
        };
        let missing = os_error
            .is_some_and(|code| filesystem::path_missing(&io::Error::from_raw_os_error(code)));
        #[cfg(windows)]
        let locked = {
            use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};
            matches!(
                os_error.map(|code| code as u32),
                Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
            )
        };
        #[cfg(not(windows))]
        let locked = false;
        let (title, description, action) = if locked {
            (
                "File in use",
                "Another process is using the file.",
                "Close the file in the other application or choose another destination, then retry.",
            )
        } else if filesystem::cloud_unavailable(os_error) {
            (
                "Cloud file unavailable",
                "Windows could not reach the cloud storage provider. Make the file available offline in Explorer.",
                "Retry after the provider reconnects or choose a local path.",
            )
        } else if filesystem::network_unavailable(os_error) {
            (
                "Network location unavailable",
                "Windows could not reach the network location.",
                "Reconnect to the share or choose another path.",
            )
        } else if missing {
            (
                "File or folder not found",
                "The file or folder xc tried to access no longer exists.",
                "Refresh the archive or choose another path.",
            )
        } else if matches!(&report.kind, ErrorKind::UnsupportedMethod { method } if method == "RAR encryption")
        {
            (
                "Encrypted RAR is unsupported",
                "xxtract cannot decrypt this RAR archive.",
                "Open it with an application that supports encrypted RAR archives.",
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
        let description = if matches!(
            report.kind,
            ErrorKind::Truncated
                | ErrorKind::NoSpace
                | ErrorKind::PermissionDenied
                | ErrorKind::Io { os_error: None, .. }
        ) {
            crate::fmt::label(&report.message)
        } else {
            description.to_owned()
        };
        let mut body = format!("“{archive}” — {description}");
        if let ErrorKind::Io {
            path: Some(path), ..
        } = &report.kind
        {
            body.push_str(&format!(
                " File “{}”.",
                crate::fmt::label(&path.to_string_lossy())
            ));
        } else if let Some(member) = &report.member {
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

    #[test]
    fn an_incomplete_archive_keeps_the_engine_reason() {
        let archive = Path::new("example.7z.001");
        let error = xc_core::Error::truncated("example.7z.002 is missing");
        let message = UserMessage::for_error(archive, &error);
        assert!(message.body.contains("example.7z.002 is missing"));
    }

    #[test]
    fn a_denied_destination_retains_the_path_and_io_error_in_both_reports() {
        let archive = Path::new("archive.tar");
        let path = Path::new("example").join("blocked");
        let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
        let error = destination_error(&path, denied());
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let context = error
            .get_ref()
            .unwrap()
            .downcast_ref::<DestinationError>()
            .unwrap();
        assert_eq!(context.path, path);
        assert_eq!(context.error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("Check that you can write there"));

        let error = xc_core::Error::io(denied(), "publishing", &path);
        let message = UserMessage::for_error(archive, &error);
        assert!(message.body.contains(&*path.to_string_lossy()));
        assert!(message.action.contains("Check access"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_destination_errors_distinguish_missing_paths_and_unavailable_shares() {
        use windows_sys::Win32::Foundation::{
            ERROR_BAD_NET_NAME, ERROR_BAD_NETPATH, ERROR_CONNECTION_UNAVAIL, ERROR_DISK_FULL,
            ERROR_PATH_NOT_FOUND,
        };

        let archive = Path::new("archive.tar");
        let path = Path::new(r"\\example\export\output");
        for code in [
            ERROR_BAD_NET_NAME,
            ERROR_BAD_NETPATH,
            ERROR_CONNECTION_UNAVAIL,
        ] {
            let error = || io::Error::from_raw_os_error(code as i32);
            assert!(!filesystem::path_missing(&error()));
            let contextual = destination_error(path, error());
            assert!(contextual.to_string().contains(path.to_str().unwrap()));
            assert!(contextual.to_string().contains("Reconnect to the share"));
            let engine = xc_core::Error::io(error(), "publishing", path);
            let message = UserMessage::for_error(archive, &engine);
            assert_eq!(message.title, "Network location unavailable");
            assert!(message.body.contains(path.to_str().unwrap()));
        }
        assert!(filesystem::path_missing(&io::Error::from_raw_os_error(
            ERROR_PATH_NOT_FOUND as i32
        )));
        let full = destination_error(path, io::Error::from_raw_os_error(ERROR_DISK_FULL as i32));
        assert!(full.to_string().contains("Free up space"));
    }

    #[cfg(windows)]
    #[test]
    fn offline_cloud_errors_name_the_path_and_explain_how_to_retry() {
        use windows_sys::Win32::Foundation::{
            ERROR_CLOUD_FILE_NETWORK_UNAVAILABLE, ERROR_CLOUD_FILE_PROVIDER_NOT_RUNNING,
        };

        let path = Path::new(r"C:\sync\Photos.zip");
        for code in [
            ERROR_CLOUD_FILE_NETWORK_UNAVAILABLE,
            ERROR_CLOUD_FILE_PROVIDER_NOT_RUNNING,
        ] {
            let error = || io::Error::from_raw_os_error(code as i32);
            assert!(!filesystem::path_missing(&error()));
            let engine = xc_core::Error::io(error(), "opening", path);
            let message = UserMessage::for_error(path, &engine);
            assert_eq!(message.title, "Cloud file unavailable");
            assert!(message.body.contains(path.to_str().unwrap()));
            assert!(message.body.contains("available offline in Explorer"));

            let destination = path.parent().unwrap();
            let message = destination_error(destination, error()).to_string();
            assert!(message.contains(destination.to_str().unwrap()));
            assert!(message.contains(CLOUD_DESTINATION));
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_sharing_violation_names_the_file_and_suggests_retry() {
        use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
        let archive = Path::new("archive.tar");
        let destination = Path::new(r"C:\example\locked.txt");
        let error = xc_core::Error::io(
            std::io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION as i32),
            "publishing",
            destination,
        );
        let message = UserMessage::for_error(archive, &error);
        assert_eq!(message.title, "File in use");
        assert!(message.body.contains(destination.to_str().unwrap()));
        assert!(message.action.contains("retry"));
    }
}
