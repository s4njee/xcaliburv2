//! Opt-in archive passwords in the local Windows Credential Manager.

use gpui::AppContext;
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use xt_core::engine::questions::Secret;
use xx_winapi::{
    file_identity::{FileId, MetadataHandle, Stamp},
    secrets,
};

pub(crate) const UNAVAILABLE: Option<&str> = None;
pub(crate) const REMOVING: &str = "Removing the saved password…";

#[derive(Clone)]
pub(crate) struct ArchiveKey {
    path: PathBuf,
    stamp: Stamp,
}

impl ArchiveKey {
    fn of(path: &Path) -> Option<Self> {
        let path = fs::canonicalize(path).ok()?;
        let stamp = MetadataHandle::open(&path).ok()?.stamp().ok()?;
        if stamp.directory || stamp.require_unchanged(stamp).is_err() {
            return None;
        }
        Some(Self { path, stamp })
    }

    fn tag(&self) -> String {
        let (serial, id) = match self.stamp.file_id {
            FileId::Full { serial, id } => (serial, u128::from_le_bytes(id)),
            FileId::Legacy { serial, id } => (u64::from(serial), u128::from(id)),
        };
        format!(
            "{serial:x}/{id:x}/{:x}/{:x}/{:x}/{:x}",
            self.stamp.created, self.stamp.modified, self.stamp.changed, self.stamp.len
        )
    }
}

fn credential_name(canonical: &Path) -> String {
    let mut digest = Sha256::new();
    for unit in canonical.as_os_str().encode_wide() {
        digest.update(unit.to_le_bytes());
    }
    format!("xxtract:archive:v1:{:x}", digest.finalize())
}

pub(crate) struct Lookup {
    pub(crate) key: ArchiveKey,
    pub(crate) password: Option<Secret>,
}

pub(crate) async fn lookup(path: &Path, try_saved: bool) -> Option<Lookup> {
    let key = ArchiveKey::of(path)?;
    let password = if try_saved {
        secrets::find_tagged(&credential_name(&key.path), &key.tag())
            .ok()
            .flatten()
            .map(Secret::new)
    } else {
        None
    };
    Some(Lookup { key, password })
}

pub(crate) async fn store(key: ArchiveKey, password: Secret) -> bool {
    let Ok(_handle) = MetadataHandle::reopen_unchanged(&key.path, key.stamp) else {
        return false;
    };
    secrets::keep_tagged(
        &credential_name(&key.path),
        "xxtract",
        &key.tag(),
        password.expose(),
    )
    .is_ok()
}

pub(crate) async fn count(path: &Path) -> Option<usize> {
    let path = fs::canonicalize(path).ok()?;
    secrets::exists(&credential_name(&path))
        .ok()
        .map(usize::from)
}

pub(crate) async fn forget(path: &Path) -> bool {
    fs::canonicalize(path)
        .ok()
        .is_some_and(|path| secrets::forget(&credential_name(&path)).is_ok())
}

impl crate::browser::Browser {
    pub(crate) fn forget_windows_password(&mut self, id: u64, cx: &mut gpui::Context<Self>) {
        let Some(path) = self
            .tabs
            .iter()
            .find(|tab| tab.id == id && tab.nested.is_none())
            .map(|tab| tab.path.clone())
        else {
            return;
        };
        self.notice = Some(REMOVING.into());
        if let Some(dialog) = self.info_dialog.as_mut().filter(|d| d.tab == id) {
            dialog.credential_note = Some(REMOVING);
        }
        cx.spawn(async move |this, cx| {
            let removed = cx
                .background_spawn(async move { forget(&path).await })
                .await;
            let note = if removed {
                "No password is saved in Windows Credential Manager for this archive."
            } else {
                "Could not remove the password from Windows Credential Manager."
            };
            let _ = this.update(cx, |this, cx| {
                this.notice = Some(note.into());
                if let Some(dialog) = this.info_dialog.as_mut().filter(|d| d.tab == id) {
                    dialog.credential_note = Some(note);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    #[ignore = "writes and removes a synthetic credential for a unique temporary archive"]
    async fn credential_manager_round_trip(_cx: &mut gpui::TestAppContext) {
        struct Remove(String);
        impl Drop for Remove {
            fn drop(&mut self) {
                let _ = secrets::forget(&self.0);
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret-filename-写.zip");
        fs::write(&path, b"fixture").unwrap();
        let key = lookup(&path, false).await.unwrap().key;
        let cleanup = Remove(credential_name(&key.path));
        assert!(!cleanup.0.contains("secret-filename"));
        assert_eq!(count(&path).await, Some(0));
        let password = Secret::new("fixture only");
        assert!(store(key.clone(), password.clone()).await);
        assert_eq!(count(&path).await, Some(1));
        assert!(lookup(&path, false).await.unwrap().password.is_none());
        assert_eq!(
            lookup(&path, true).await.unwrap().password,
            Some(password.clone())
        );
        fs::write(&path, b"edited fixture").unwrap();
        assert!(!store(key, password).await);
        assert!(lookup(&path, true).await.unwrap().password.is_none());
        assert!(forget(&path).await);
        assert_eq!(count(&path).await, Some(0));
    }
}
