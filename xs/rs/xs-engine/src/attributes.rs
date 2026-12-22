//! Setting a destination entry's owner, mode and times, and saying so when that fails: as
//! rsync, a refusal is that name's error (exit 23) and the rest of the transfer goes on.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::sync::atomic::Ordering;

use crate::ffi;

/// Report `error` in rsync's words and note that this run ends with a partial-transfer error.
pub fn failed(what: &str, path: &Path, error: &io::Error) {
    let (before, after) = if what.starts_with("ch") { (what, " failed") } else { (what, "") };
    crate::progress::eprint(&format!("xs-rs: {before} \"{}\"{after}: {}", path.display(), crate::errors::describe(error)));
    crate::context::with(|context| context.attributes_failed.store(true, Ordering::Relaxed));
}

/// Another call that failed for one name: `CALL "PATH" failed: WHY`.
pub fn call_failed(call: &str, path: &Path, error: &io::Error) {
    crate::progress::eprint(&format!("xs-rs: {call} \"{}\" failed: {}", path.display(), crate::errors::describe(error)));
    crate::context::with(|context| context.attributes_failed.store(true, Ordering::Relaxed));
}

/// Whether an error is about one name, so that the rest of the transfer can go on, as
/// rsync's does; a full or failing disk is not.
pub fn one_name(error: &io::Error) -> bool {
    use io::ErrorKind::*;
    matches!(
        error.kind(),
        PermissionDenied
            | NotFound
            | AlreadyExists
            | NotADirectory
            | IsADirectory
            | DirectoryNotEmpty
            | InvalidFilename
            | InvalidInput
            | ReadOnlyFilesystem
            | ExecutableFileBusy
            | ResourceBusy
            | TooManyLinks
            | Unsupported
    ) || matches!(error.raw_os_error(), Some(libc::ELOOP | libc::EPERM | libc::EXDEV | libc::EILSEQ))
}

/// Whether any attribute could not be set.
pub fn any_failed() -> bool {
    crate::context::with(|context| context.attributes_failed.load(Ordering::Relaxed))
}

fn owner_result(path: &Path, uid: Option<u32>, result: io::Result<()>) {
    if let Err(error) = result {
        failed(if uid.is_some() { "chown" } else { "chgrp" }, path, &error);
    }
}

/// `path` names the open `file` in an error.
pub fn chown_open(file: &File, path: &Path, uid: Option<u32>, gid: Option<u32>) {
    if uid.is_some() || gid.is_some() {
        owner_result(path, uid, ffi::fchown_fd(file.as_raw_fd(), uid, gid));
    }
}

/// A symlink is changed itself with `nofollow`.
pub fn chown(path: &Path, uid: Option<u32>, gid: Option<u32>, nofollow: bool) {
    if uid.is_some() || gid.is_some() {
        owner_result(path, uid, ffi::chown_path(path, uid, gid, nofollow));
    }
}

pub fn chmod_open(file: &File, path: &Path, mode: u32) {
    if let Err(error) = file.set_permissions(fs::Permissions::from_mode(mode)) {
        failed("failed to set permissions on", path, &error);
    }
}

pub fn chmod(path: &Path, mode: u32) {
    if let Err(error) = fs::set_permissions(path, fs::Permissions::from_mode(mode)) {
        failed("failed to set permissions on", path, &error);
    }
}

pub fn set_times_open(file: &File, path: &Path, atime: Option<i64>, mtime: Option<(i64, i64)>) {
    if let Err(error) = ffi::set_file_times(file, atime, mtime) {
        failed("failed to set times on", path, &error);
    }
}

/// `-A`.
pub fn keep_acls(path: &Path, kind: u8, attrs: &crate::protocol::Attrs, opts: &crate::protocol::Options) {
    if !opts.keeps_acls() {
        return;
    }
    match crate::acls::apply(&attrs.acls, path, kind, attrs.mode, opts) {
        // A file system without them, as rsync takes it.
        Err(error) if error.raw_os_error() != Some(libc::ENOTSUP) => failed("failed to set ACLs on", path, &error),
        _ => {}
    }
}

/// `-A` for a file that has yet to be renamed into place. A Mac's ACL can deny that very
/// rename, so there it is [`keep_acls_late`]'s.
pub fn keep_acls_early(path: &Path, kind: u8, attrs: &crate::protocol::Attrs, opts: &crate::protocol::Options) {
    if !cfg!(target_os = "macos") {
        keep_acls(path, kind, attrs, opts);
    }
}

pub fn keep_acls_late(path: &Path, attrs: &crate::protocol::Attrs, opts: &crate::protocol::Options) {
    if cfg!(target_os = "macos") {
        keep_acls(path, crate::protocol::T_REG, attrs, opts);
    }
}

/// Whether two creation times are one: to the second, or within `--modify-window`.
pub fn same_crtime(one: i64, other: i64, opts: &crate::protocol::Options) -> bool {
    one.abs_diff(other) <= u64::try_from(opts.modify_window).unwrap_or(0)
}

/// `-N`: the source's creation time, which setting an older mtime may have moved.
pub fn keep_crtime(path: &Path, kind: u8, attrs: &crate::protocol::Attrs, opts: &crate::protocol::Options) {
    if !opts.preserve_crtime(kind) {
        return;
    }
    use std::os::unix::fs::MetadataExt;
    let Ok(now) = fs::symlink_metadata(path) else { return };
    // A volume's root (inode 2) keeps its own.
    if same_crtime(ffi::crtime(&now), attrs.crtime, opts) || now.is_dir() && now.ino() == 2 {
        return;
    }
    if let Err(error) = ffi::set_crtime(path, attrs.crtime) {
        failed("failed to set creation time on", path, &error);
    }
}

/// A symlink's own permissions, where it has any.
pub fn chmod_link(path: &Path, mode: u32) {
    if !ffi::LINK_MODES || fs::symlink_metadata(path).is_ok_and(|now| now.permissions().mode() & 0o7777 == mode) {
        return;
    }
    if let Err(error) = ffi::set_link_mode(path, mode) {
        failed("failed to set permissions on", path, &error);
    }
}

pub fn set_times(path: &Path, atime: Option<i64>, mtime: Option<(i64, i64)>, nofollow: bool) {
    if let Err(error) = ffi::set_times(path, atime, mtime, nofollow) {
        failed("failed to set times on", path, &error);
    }
}
