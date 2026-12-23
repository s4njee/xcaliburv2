//! Linux file contexts represented as native bytes, without a libselinux dependency.
#[cfg(target_os = "linux")]
use super::{Kind, Source};
#[cfg(target_os = "linux")]
use crate::diagnostics::{self, Warning};
#[cfg(target_os = "linux")]
use std::fs::File;
#[cfg(target_os = "linux")]
use std::io;
#[cfg(target_os = "linux")]
use std::path::Path;
#[cfg(target_os = "linux")]
use xattr::FileExt;

pub(crate) const PAX_KEY: &[u8] = b"RHT.security.selinux";
#[cfg(target_os = "linux")]
pub(crate) const XATTR_NAME: &str = "security.selinux";

// GNU's PAX field represents a C string without its terminator.
pub(crate) fn context(bytes: &[u8]) -> &[u8] {
    bytes.split(|&byte| byte == 0).next().unwrap_or_default()
}

#[cfg(target_os = "linux")]
pub(crate) fn get(source: &Source, file: Option<&File>) -> Option<Vec<u8>> {
    let (call, result) = if let Some(file) = file {
        ("fgetfilecon", file.get_xattr(XATTR_NAME))
    } else {
        let attr = if matches!(source.entry.kind, Kind::Symlink(_)) {
            xattr::get(&source.disk, XATTR_NAME)
        } else {
            xattr::get_deref(&source.disk, XATTR_NAME)
        };
        ("lgetfileconat", attr)
    };
    match result {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::Unsupported => None,
        Err(error) => {
            diagnostics::warn(Warning::SelinuxRead {
                path: source.entry.path.clone(),
                call,
                reason: reason(&error),
            });
            None
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn terminated(bytes: &[u8]) -> Vec<u8> {
    let mut bytes = context(bytes).to_vec();
    bytes.push(0);
    bytes
}

#[cfg(target_os = "linux")]
pub(crate) fn report_set_error(path: &Path, is_link: bool, error: &io::Error) {
    let call = if is_link {
        "lsetfileconat"
    } else {
        "setfileconat"
    };
    diagnostics::warn(Warning::SelinuxWrite {
        path: path.to_owned(),
        call,
        reason: reason(error),
    });
}

#[cfg(target_os = "linux")]
fn reason(error: &io::Error) -> String {
    let mut message = error.to_string();
    if let Some(code) = error.raw_os_error() {
        let suffix = format!(" (os error {code})");
        if message.ends_with(&suffix) {
            message.truncate(message.len() - suffix.len());
        }
    }
    message
}
