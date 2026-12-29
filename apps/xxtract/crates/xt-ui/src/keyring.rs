//! Store only explicitly opted-in, successful credentials in Secret Service.
//! Attribute values describe the source file, never the password.

use std::{
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
};

use oo7::dbus::Service;
use xt_core::engine::questions::Secret;

pub(crate) const UNAVAILABLE: Option<&str> = None;
const APP_ATTRIBUTE: (&str, &str) = ("application", crate::APP_ID);

#[derive(Clone, Eq, PartialEq)]
pub(crate) struct ArchiveKey {
    path: PathBuf,
    size: u64,
    mtime: (i64, i64),
}

impl ArchiveKey {
    pub(crate) fn of(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        metadata.is_file().then(|| Self {
            path: path.to_owned(),
            size: metadata.len(),
            mtime: (metadata.mtime(), metadata.mtime_nsec()),
        })
    }

    fn path_attribute(path: &Path) -> String {
        use std::fmt::Write;
        let mut encoded = String::with_capacity(path.as_os_str().as_bytes().len() * 2);
        for byte in path.as_os_str().as_bytes() {
            write!(encoded, "{byte:02x}").expect("writing into String");
        }
        encoded
    }

    fn path_attributes(path: &Path) -> [(&'static str, String); 2] {
        [
            (APP_ATTRIBUTE.0, APP_ATTRIBUTE.1.into()),
            ("archive-path", Self::path_attribute(path)),
        ]
    }

    fn attributes(&self) -> [(&'static str, String); 4] {
        let [app, path] = Self::path_attributes(&self.path);
        [
            app,
            path,
            ("archive-size", self.size.to_string()),
            (
                "archive-mtime",
                format!("{}:{}", self.mtime.0, self.mtime.1),
            ),
        ]
    }
}

pub(crate) struct Lookup {
    pub(crate) key: ArchiveKey,
    pub(crate) password: Option<Secret>,
}

pub(crate) async fn lookup(path: &Path, try_saved: bool) -> Option<Lookup> {
    let key = ArchiveKey::of(path)?;
    let service = Service::encrypted().await.ok()?;
    // An automatic lookup must never create or unlock a wallet.
    let collection = service.with_alias(Service::DEFAULT_COLLECTION).await.ok()?;
    let mut password = None;
    if try_saved && let Some(collection) = collection {
        for item in collection.search_items(&key.attributes()).await.ok()? {
            if item.is_locked().await.ok() == Some(false)
                && let Ok(saved) = item.secret().await
            {
                password = Some(Secret::new(saved.as_bytes().to_vec()));
                break;
            }
        }
    }
    Some(Lookup { key, password })
}

pub(crate) async fn store(key: ArchiveKey, password: Secret) -> bool {
    if ArchiveKey::of(&key.path).as_ref() != Some(&key) {
        return false;
    }
    let Ok(service) = Service::encrypted().await else {
        return false;
    };
    let Ok(collection) = service.default_collection().await else {
        return false;
    };
    if collection.is_locked().await.ok() == Some(true) && collection.unlock(None).await.is_err() {
        return false;
    }
    collection
        .create_item(
            "xxtract archive password",
            &key.attributes(),
            oo7::Secret::blob(password.expose()),
            true,
            None,
        )
        .await
        .is_ok()
}

pub(crate) async fn count(path: &Path) -> Option<usize> {
    let service = Service::encrypted().await.ok()?;
    let Some(collection) = service.with_alias(Service::DEFAULT_COLLECTION).await.ok()? else {
        return Some(0);
    };
    collection
        .search_items(&ArchiveKey::path_attributes(path))
        .await
        .ok()
        .map(|items| items.len())
}

pub(crate) async fn forget(path: &Path) -> bool {
    let Ok(service) = Service::encrypted().await else {
        return false;
    };
    let Ok(collection) = service.with_alias(Service::DEFAULT_COLLECTION).await else {
        return false;
    };
    let Some(collection) = collection else {
        return true;
    };
    let Ok(items) = collection
        .search_items(&ArchiveKey::path_attributes(path))
        .await
    else {
        return false;
    };
    if !items.is_empty()
        && collection.is_locked().await.ok() == Some(true)
        && collection.unlock(None).await.is_err()
    {
        return false;
    }
    for item in items {
        if item.delete(None).await.is_err() {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    #[test]
    #[cfg_attr(target_os = "macos", ignore = "macOS file names are UTF-8")]
    fn identity_uses_raw_path_size_and_modification_time() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(OsStr::from_bytes(b"a-\xff.zip"));
        fs::write(&path, b"a").unwrap();
        let original = ArchiveKey::of(&path).unwrap();
        assert!(original.attributes()[1].1.ends_with("612dff2e7a6970"));
        fs::write(&path, b"larger").unwrap();
        assert!(ArchiveKey::of(&path).is_some_and(|key| key != original));
        let key = ArchiveKey {
            mtime: (original.mtime.0 + 1, original.mtime.1),
            ..original.clone()
        };
        assert_ne!(key.attributes(), original.attributes());
    }

    // Run explicitly in an isolated Secret Service session with a fixture vault.
    #[test]
    #[ignore = "requires an isolated, unlocked Secret Service"]
    fn secret_service_round_trip() {
        assert_eq!(
            std::env::var("XXTRACT_TEST_ISOLATED_KEYRING").as_deref(),
            Ok("1")
        );
        futures_lite::future::block_on(async move {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("Fixture.zip");
            fs::write(&path, b"synthetic fixture").unwrap();
            assert_eq!(count(&path).await, Some(0));
            let key = lookup(&path, false).await.unwrap().key;
            assert!(store(key, Secret::new(b"fixture-only".to_vec())).await);
            assert_eq!(count(&path).await, Some(1));
            assert!(
                lookup(&path, true)
                    .await
                    .unwrap()
                    .password
                    .is_some_and(|p| p.expose() == b"fixture-only")
            );
            fs::write(&path, b"changed").unwrap();
            assert!(lookup(&path, true).await.unwrap().password.is_none());
            assert!(forget(&path).await);
            assert_eq!(count(&path).await, Some(0));
        });
    }
}
