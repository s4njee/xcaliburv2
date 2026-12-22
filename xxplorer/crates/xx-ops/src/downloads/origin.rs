//! Where a downloaded file came from, written on the file as browsers do.
use std::fs::File;

use rustix::fs::{XattrFlags, fsetxattr};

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
