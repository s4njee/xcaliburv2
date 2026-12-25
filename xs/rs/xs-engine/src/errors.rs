//! Per-file errors that do not stop a transfer: each is printed at once, as rsync and the
//! C++ `err_line` print them, and the worst code is kept for the exit status (the sender's
//! goes to the receiver in DATA_END, which returns it in DONE).
//!
//! Each is also an `error` event for `--progress=json` (XDO-02), naming the file relative to
//! the transfer's root, the side and the errno: written by a client into its own events, or
//! sent by a server to a client that asked (`extended::ERROR_RECORDS`) as a `RECORD`
//! message, which the server then does not print.

use std::fmt;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

/// Which end hit an error: the one reading the source, or the one writing the destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Sender,
    Receiver,
}

/// What an `error` event says beyond its message: the side, the file (relative to the
/// transfer's root) and the errno, where known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detail {
    pub side: Side,
    pub path: Option<Vec<u8>>,
    pub errno: Option<i32>,
}

impl Detail {
    pub fn new(side: Side, path: Option<&[u8]>, error: Option<&io::Error>) -> Self {
        let path = path.map(|path| if path.is_empty() { b".".to_vec() } else { path.to_vec() });
        Detail { side, path, errno: error.and_then(io::Error::raw_os_error) }
    }
}

/// An error about one file inside an `io::Error`, so that a fatal path can name the file in
/// its `error` event: its absolute path and errno. Displays as its message.
#[derive(Debug)]
pub struct FileError {
    pub path: PathBuf,
    pub errno: Option<i32>,
    pub text: String,
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for FileError {}

impl FileError {
    pub fn wrap(path: &Path, error: &io::Error, text: String) -> io::Error {
        io::Error::new(error.kind(), FileError { path: path.to_path_buf(), errno: error.raw_os_error(), text })
    }

    pub fn of(error: &io::Error) -> Option<&FileError> {
        error.get_ref().and_then(|inner| inner.downcast_ref::<FileError>())
    }
}

/// A server's way to its client for error records, while the client wants them.
pub(crate) type Records = Arc<dyn Fn(xs_wire::ErrorRecord) + Send + Sync>;

/// Send this run's error records through `to` (a server whose client asked), or stop.
pub(crate) fn forward(to: Option<Records>) {
    crate::context::with(|context| *context.records.lock().unwrap() = to);
}

/// Say `message` (without `xs: `) for `code`: as a record to the client when this server
/// forwards them, otherwise on stderr or as an `error` event.
fn say(code: i32, message: &str, detail: &Detail) {
    if !forward_record(code, message, detail) {
        crate::progress::eprint_detail(code, &format!("xs: {message}"), detail);
    }
}

/// The far end's record in an `F_MSG` payload, said here as an `error` event (or on stderr):
/// whether it was one. The far end printed nothing of it.
pub(crate) fn say_record(payload: &[u8]) -> io::Result<bool> {
    let Some(record) = xs_wire::ErrorRecord::decode(payload).map_err(crate::protocol::decode_err)? else {
        return Ok(false);
    };
    let side = if record.receiver { Side::Receiver } else { Side::Sender };
    let detail = Detail { side, path: record.path, errno: record.errno };
    crate::progress::eprint_detail(record.code as i32, &format!("xs: {}", record.text), &detail);
    Ok(true)
}

/// Send `message` about `detail` to the client as a record, when this server forwards them:
/// whether it did.
pub(crate) fn forward_record(code: i32, message: &str, detail: &Detail) -> bool {
    let forward = crate::context::with(|context| context.records.lock().unwrap().clone());
    let Some(send) = forward else { return false };
    send(xs_wire::ErrorRecord {
        code: code as u64,
        receiver: detail.side == Side::Receiver,
        path: detail.path.clone(),
        errno: detail.errno,
        text: message.to_string(),
    });
    true
}

/// A slot for `Records`, in a run's context.
pub(crate) type RecordSlot = Mutex<Option<Records>>;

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

/// Print `xs: message` and keep `code` if it is the worst so far: an error about no one
/// file, on the sending side.
pub fn report(code: i32, message: &str) {
    report_detail(code, message, &Detail::new(Side::Sender, None, None));
}

/// `report`, saying which file and side it was about.
pub fn report_detail(code: i32, message: &str, detail: &Detail) {
    say(code, message, detail);
    record(code);
}

/// A destination entry the receiver could not write or remove: said, as a partial transfer.
/// The caller marks the transfer partial.
pub(crate) fn receiver_failed(message: &str, detail: &Detail) {
    say(PARTIAL, message, detail);
}

/// An owner or group the receiver could not set on `path`, which is in place all the same:
/// said, and kept for the end of the transfer ([`attributes_failed`]).
pub(crate) fn attribute_failed(path: &Path, error: &io::Error, message: &str) {
    let detail = crate::context::with(|context| {
        context.attributes_failed.store(true, Ordering::Relaxed);
        let dest = context.destination.lock().unwrap();
        Detail::new(Side::Receiver, Some(path_bytes(path.strip_prefix(&*dest).unwrap_or(path))), Some(error))
    });
    receiver_failed(message, &detail);
}

/// The mode of `path` was set, or not: then said, as rsync says it.
pub(crate) fn perms_set(path: &Path, result: io::Result<()>) {
    if !crate::context::with(|context| context.modes_unkept.load(Ordering::Relaxed)) {
        set(path, "permissions", result);
    }
}

/// The times of `path` were set, or not.
pub(crate) fn times_set(path: &Path, result: io::Result<()>) {
    set(path, "times", result);
}

/// The ACLs of `path` were set, or not. A file system that has none is no error, as rsync takes it.
pub(crate) fn acls_set(path: &Path, result: io::Result<bool>) {
    if !matches!(&result, Err(error) if error.raw_os_error() == Some(libc::ENOTSUP)) {
        set(path, "ACLs", result.map(|_| ()));
    }
}

/// The creation time of `path` was set, or not.
pub(crate) fn crtime_set(path: &Path, result: io::Result<()>) {
    set(path, "creation time", result);
}

/// The flags of `path` were set, or not.
pub(crate) fn flags_set(path: &Path, result: io::Result<()>) {
    set(path, "flags", result);
}

fn set(path: &Path, what: &str, result: io::Result<()>) {
    if let Err(error) = result {
        attribute_failed(path, &error, &format!("failed to set {what} on \"{}\": {}", path.display(), describe(&error)));
    }
}

/// The receiver starts on `dest`, which [`attribute_failed`] names files under.
pub(crate) fn receiving(dest: &Path, modes_unkept: bool) {
    crate::context::with(|context| {
        context.modes_unkept.store(modes_unkept, Ordering::Relaxed);
        *context.destination.lock().unwrap() = dest.to_path_buf();
        context.attributes_failed.store(false, Ordering::Relaxed);
    });
}

/// Whether any [`attribute_failed`] since [`receiving`].
pub(crate) fn attributes_failed() -> bool {
    crate::context::with(|context| context.attributes_failed.load(Ordering::Relaxed))
}

/// The bytes of a path, for a record about it.
pub fn path_bytes(path: &Path) -> &[u8] {
    path.as_os_str().as_bytes()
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
/// otherwise a partial transfer (23). `rel` names it relative to the transfer's root.
pub fn open_failed(path: &Path, rel: Option<&[u8]>, error: &io::Error) {
    let detail = Detail::new(Side::Sender, rel, Some(error));
    if error.kind() == io::ErrorKind::NotFound {
        report_detail(VANISHED, &format!("file has vanished: \"{}\"", path.display()), &detail);
    } else {
        report_detail(PARTIAL, &format!("send_files failed to open \"{}\": {}", path.display(), describe(error)), &detail);
    }
}

/// A source file that failed part way through reading.
pub fn read_failed(path: &Path, rel: Option<&[u8]>, error: &io::Error) {
    let detail = Detail::new(Side::Sender, rel, Some(error));
    report_detail(PARTIAL, &format!("read errors mapping \"{}\": {}", path.display(), describe(error)), &detail);
}

/// A source file of which less than its `size` could be read, so that what was read is not
/// taken for the file. Mostly it was cut or written anew meanwhile.
pub fn read_short(path: &Path, rel: Option<&[u8]>, size: u64) {
    let detail = Detail::new(Side::Sender, rel, None);
    let shorter = std::fs::metadata(path).is_ok_and(|now| now.len() < size);
    let why = if shorter { "it became shorter while it was read" } else { "it could not be read to its end" };
    report_detail(PARTIAL, &format!("read errors mapping \"{}\": {why}, so it is left out", path.display()), &detail);
}

/// A source directory that could not be listed: it is sent, empty.
pub fn opendir_failed(path: &Path, rel: Option<&[u8]>, error: &io::Error) {
    let detail = Detail::new(Side::Sender, rel, Some(error));
    if error.kind() == io::ErrorKind::NotFound {
        report_detail(VANISHED, &format!("file has vanished: \"{}\"", path.display()), &detail);
    } else {
        report_detail(PARTIAL, &format!("opendir \"{}\" failed: {}", path.display(), describe(error)), &detail);
    }
}

/// A directory entry that could not be described: vanished since it was listed, a symlink
/// with no referent under -L, or a stat error.
pub fn stat_failed(path: &Path, rel: Option<&[u8]>, error: &io::Error, followed: bool) {
    let detail = Detail::new(Side::Sender, rel, Some(error));
    if followed && std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        report_detail(PARTIAL, &format!("symlink has no referent: \"{}\"", path.display()), &detail);
    } else if error.kind() == io::ErrorKind::NotFound {
        report_detail(VANISHED, &format!("file has vanished: \"{}\"", path.display()), &detail);
    } else {
        report_detail(PARTIAL, &format!("readlink_stat(\"{}\") failed: {}", path.display(), describe(error)), &detail);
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
