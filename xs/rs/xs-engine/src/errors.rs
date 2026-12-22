//! Per-file errors that do not stop a transfer: each is printed at once, as rsync and the
//! C++ `err_line` print them, and the worst code is kept for the exit status (the sender's
//! goes to the receiver in DATA_END, which returns it in DONE).

use std::io;
use std::path::Path;
use std::sync::atomic::Ordering;

/// rsync's `RERR_PARTIAL`: some files or attributes were not transferred.
pub const PARTIAL: i32 = 23;
/// rsync's `RERR_VANISHED`: a source file vanished before it could be sent.
pub const VANISHED: i32 = 24;

/// A hard error outranks "partial transfer", which outranks "vanished files" (`record_code`).
fn rank(code: i32) -> u8 {
    match code {
        0 => 0,
        VANISHED => 1,
        PARTIAL => 2,
        _ => 3,
    }
}

/// Print `xs-rs: message` and keep `code` if it is the worst so far.
pub fn report(code: i32, message: &str) {
    if code != VANISHED {
        crate::context::with(|context| context.hard_error.store(true, Ordering::Relaxed));
    }
    report_soft(code, message);
}

/// The same for an error that says a name is not there, or is about something already sent: as
/// rsync's, it does not stop --delete.
pub fn report_soft(code: i32, message: &str) {
    crate::progress::eprint_code(code, &format!("xs-rs: {message}"));
    record(code);
}

/// Whether the errors so far mean that a listing may lack a file that is there.
pub fn listing_unsure() -> bool {
    crate::context::with(|context| context.hard_error.load(Ordering::Relaxed))
}

/// Keep a status for a diagnostic already sent over the wire.
pub(crate) fn record(code: i32) {
    crate::context::with(|context| {
        let mut current = context.code.load(Ordering::Relaxed);
        while rank(code) > rank(current) {
            match context.code.compare_exchange_weak(current, code, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(seen) => current = seen,
            }
        }
    });
}

/// The worst code reported so far, or 0.
pub fn code() -> i32 {
    crate::context::with(|context| context.code.load(Ordering::Relaxed))
}

/// An OS error as rsync prints it: `Permission denied (13)`.
pub fn describe(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(errno) => {
            let text = error.to_string();
            let text = text.strip_suffix(&format!(" (os error {errno})")).unwrap_or(&text);
            format!("{text} ({errno})")
        }
        None => error.to_string(),
    }
}

/// A source file that could not be opened: vanished (24) when it no longer exists,
/// otherwise a partial transfer (23).
///
/// rsync has deleted by then what it deletes, unless that waits for the end (`late`).
pub fn open_failed(path: &Path, error: &io::Error, late: bool) {
    let report = if late { report } else { report_soft };
    if error.kind() == io::ErrorKind::NotFound {
        report(VANISHED, &format!("file has vanished: \"{}\"", path.display()));
    } else {
        report(PARTIAL, &format!("send_files failed to open \"{}\": {}", path.display(), describe(error)));
    }
}

/// A source file that failed part way through reading.
pub fn read_failed(path: &Path, error: &io::Error, late: bool) {
    let report = if late { report } else { report_soft };
    report(PARTIAL, &format!("read errors mapping \"{}\": {}", path.display(), describe(error)));
}

/// A source directory that could not be listed: it is sent, empty.
pub fn opendir_failed(path: &Path, error: &io::Error) {
    if error.kind() == io::ErrorKind::NotFound {
        report(VANISHED, &format!("file has vanished: \"{}\"", path.display()));
    } else {
        report(PARTIAL, &format!("opendir \"{}\" failed: {}", path.display(), describe(error)));
    }
}

/// A directory entry that could not be described: vanished since it was listed, a symlink
/// with no referent under -L, or a stat error.
pub fn stat_failed(path: &Path, error: &io::Error, followed: bool) {
    if followed
        && error.kind() == io::ErrorKind::NotFound
        && std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
    {
        report(PARTIAL, &format!("symlink has no referent: \"{}\"", path.display()));
    } else if error.kind() == io::ErrorKind::NotFound {
        report(VANISHED, &format!("file has vanished: \"{}\"", path.display()));
    } else {
        report(PARTIAL, &format!("readlink_stat(\"{}\") failed: {}", path.display(), describe(error)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_errors_read_as_rsync_prints_them() {
        assert_eq!(describe(&io::Error::from_raw_os_error(13)), "Permission denied (13)");
        assert!(rank(PARTIAL) > rank(VANISHED));
        assert!(rank(12) > rank(PARTIAL));
    }
}
