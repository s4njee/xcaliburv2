//! `--log-file`: rsync's client log. Each line is stamped `YYYY/MM/DD HH:MM:SS [pid] `: a
//! first line saying which way the file list goes, one line per changed item in
//! `--log-file-format` (rendered by `output`), every diagnostic, and the totals.
//!
//! As rsync's: the log is written whatever `-q` says, a dry run logs no regular file and
//! no deletion, a deletion on the far side is logged only when `-v` or `-i` shows it, and a
//! log that cannot be opened is reported and ignored.

use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::Write;

/// Open `path` for appending; false (after rsync's two warnings) when it cannot be.
pub fn open(path: &OsStr) -> bool {
    match OpenOptions::new().append(true).create(true).open(path) {
        Ok(file) => {
            crate::context::with(|context| *context.log.lock().unwrap() = Some(file));
            true
        }
        Err(error) => {
            crate::progress::eprint(&format!(
                "xs: failed to open log-file {}: {}",
                path.to_string_lossy(),
                crate::errors::describe(&error)
            ));
            crate::progress::eprint("Ignoring \"log file\" setting.");
            false
        }
    }
}

pub fn active() -> bool {
    crate::context::with(|context| context.log.lock().unwrap().is_some())
}

/// `text` as one log line, stamped now.
pub fn line(text: &str) {
    line_bytes(text.as_bytes());
}

pub fn line_bytes(text: &[u8]) {
    crate::context::with(|context| {
        let mut guard = context.log.lock().unwrap();
        let Some(file) = guard.as_mut() else { return };
        let mut out = stamp().into_bytes();
        out.extend_from_slice(text);
        out.push(b'\n');
        // As rsync, a failed log write never fails the transfer.
        let _ = file.write_all(&out);
    });
}

/// The prefix of a line written now: `2026/12/06 13:22:05 [2872952] `.
pub fn stamp() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    format!("{} [{}] ", crate::ffi::local_time(now), std::process::id())
}

/// Lines already stamped (an ordered transfer's items, flushed at the end).
pub fn raw(text: &[u8]) {
    crate::context::with(|context| {
        if let Some(file) = context.log.lock().unwrap().as_mut() {
            let _ = file.write_all(text);
        }
    });
}

/// The end of a run: the summary as printed, one line each, or rsync's one-line totals
/// when nothing was printed.
pub fn totals(printed: &str) {
    if !active() {
        return;
    }
    // xs's own dry-run lines are not rsync's, so they stay out of the log.
    let own = |line: &str| line.starts_with("would transfer ") || line.starts_with(crate::progress::ROOM);
    let lines: Vec<&str> = printed.lines().filter(|line| !line.is_empty() && !own(line)).collect();
    if lines.is_empty() {
        let (sent, received, total) = crate::progress::wire_totals();
        line(&format!("sent {sent} bytes  received {received} bytes  total size {total}"));
    } else {
        for text in lines {
            line(text);
        }
    }
}
