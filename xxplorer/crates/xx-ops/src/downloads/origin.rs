//! What a finished file gets before its name: ordinary permissions, and where it came from,
//! written on the file as browsers do.
use std::fs::{File, Permissions};
use std::os::unix::fs::PermissionsExt;

use rustix::fs::{XattrFlags, fsetxattr};

/// Gives `file`, private while it was partial, the permissions of any new file. The umask can't
/// be read without changing it for every thread, so a new file shows them.
pub(super) fn usual_permissions(file: &File) {
    let usual = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o666))
        .tempfile()
        .and_then(|new| new.as_file().metadata());
    if let Ok(usual) = usual {
        let _ = file.set_permissions(Permissions::from_mode(usual.permissions().mode() & 0o666));
    }
}

/// Marks `file` as downloaded from `url`. A volume that can't hold the mark goes without.
#[cfg(target_os = "linux")]
pub(super) fn mark(file: &File, url: &str) {
    let _ = fsetxattr(
        file,
        "user.xdg.origin.url",
        url.as_bytes(),
        XattrFlags::empty(),
    );
}

/// Marks `file` as downloaded from `url`: what Finder shows as "Where from", and the quarantine
/// that has Gatekeeper check an app before it first opens.
#[cfg(target_os = "macos")]
pub(super) fn mark(file: &File, url: &str) {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());
    let quarantine = format!("0081;{seconds:08x};xxplorer;");
    let _ = fsetxattr(
        file,
        "com.apple.quarantine",
        quarantine.as_bytes(),
        XattrFlags::empty(),
    );
    let mut from = Vec::new();
    if plist::to_writer_binary(&mut from, &[url]).is_ok() {
        let _ = fsetxattr(
            file,
            "com.apple.metadata:kMDItemWhereFroms",
            &from,
            XattrFlags::empty(),
        );
    }
}
