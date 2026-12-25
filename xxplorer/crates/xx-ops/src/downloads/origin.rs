//! What a finished file gets before its name: ordinary permissions, and where it came from,
//! written on the file as browsers do.
#[cfg(unix)]
use rustix::fs::{XattrFlags, fsetxattr};
use std::fs::File;

/// Gives `file`, private while it was partial, the permissions of any new file. The umask can't
/// be read without changing it for every thread, so a new file shows them.
#[cfg(unix)]
pub(super) fn usual_permissions(file: &File) {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;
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

/// A partial file has the permissions of its folder from the start.
#[cfg(windows)]
pub(super) fn usual_permissions(_file: &File) {}

/// Marks `file` as downloaded from `url`, which has Windows ask before it first opens a program.
#[cfg(windows)]
pub(super) fn mark(file: &File, url: &str) {
    use std::io::Write;
    let text = format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={url}\r\n");
    let marked = xx_winapi::file_identity::path_of(file).and_then(|path| {
        let mut stream = path.into_os_string();
        stream.push(":Zone.Identifier");
        File::create(stream)?.write_all(text.as_bytes())
    });
    // A drive without streams, such as a stick, goes without.
    let _ = marked;
}
