//! The system keyring integration is currently implemented on Linux.

use std::path::Path;
use xt_core::engine::questions::Secret;

pub(crate) const UNAVAILABLE: Option<&str> = Some(if cfg!(windows) {
    "Saving passwords in Windows Credential Manager is unavailable."
} else {
    "Saving passwords in the system keychain is unavailable."
});

#[derive(Clone)]
pub(crate) struct ArchiveKey;

pub(crate) struct Lookup {
    pub(crate) key: ArchiveKey,
    pub(crate) password: Option<Secret>,
}

pub(crate) async fn lookup(_: &Path, _: bool) -> Option<Lookup> {
    None
}

pub(crate) async fn store(_: ArchiveKey, _: Secret) -> bool {
    false
}

pub(crate) async fn count(_: &Path) -> Option<usize> {
    None
}

pub(crate) async fn forget(_: &Path) -> bool {
    false
}
