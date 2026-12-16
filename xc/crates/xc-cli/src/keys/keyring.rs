//! The system wallet stores the passphrase for a particular ciphertext.
use age::secrecy::{ExposeSecret, SecretString};
use sha2::{Digest, Sha256};
use xc_core::{Error, ErrorKind, Result};
use zeroize::Zeroizing;

const SERVICE: &str = "xcalibur.xc.signing";

fn account(ciphertext: &[u8]) -> String {
    format!("{:x}", Sha256::digest(ciphertext))
}

pub(super) fn lookup(ciphertext: &[u8]) -> Option<SecretString> {
    let bytes = Zeroizing::new(platform::get(&account(ciphertext))?);
    let text = std::str::from_utf8(&bytes).ok()?;
    Some(SecretString::from(text.to_owned()))
}

pub(super) fn store(ciphertext: &[u8], password: &SecretString) -> Result<()> {
    platform::set(&account(ciphertext), password.expose_secret().as_bytes()).map_err(|error| {
        Error::new(
            ErrorKind::Other,
            format!("could not save passphrase in the system keyring: {error}"),
        )
    })
}

pub(super) fn discard(ciphertext: &[u8]) {
    platform::delete(&account(ciphertext));
}

#[cfg(target_os = "linux")]
mod platform {
    use super::SERVICE;
    use oo7::dbus::Service;
    use std::time::Duration;

    fn attributes(account: &str) -> [(&str, &str); 2] {
        [("application", SERVICE), ("encrypted-key", account)]
    }

    pub(super) fn get(account: &str) -> Option<Vec<u8>> {
        async_io::block_on(futures_lite::future::race(
            async {
                // Automatic lookup never creates or unlocks a wallet.
                let service = Service::encrypted().await.ok()?;
                let collection = service
                    .with_alias(Service::DEFAULT_COLLECTION)
                    .await
                    .ok()??;
                if collection.is_locked().await.ok()? {
                    return None;
                }
                for item in collection.search_items(&attributes(account)).await.ok()? {
                    if !item.is_locked().await.ok()?
                        && let Ok(secret) = item.secret().await
                    {
                        return Some(secret.as_bytes().to_vec());
                    }
                }
                None
            },
            async {
                async_io::Timer::after(Duration::from_secs(2)).await;
                None
            },
        ))
    }

    pub(super) fn set(account: &str, bytes: &[u8]) -> Result<(), String> {
        async_io::block_on(async {
            let service = Service::encrypted().await?;
            let collection = service.default_collection().await?;
            if collection.is_locked().await? {
                collection.unlock(None).await?;
            }
            collection
                .create_item(
                    "XC signing key passphrase",
                    &attributes(account),
                    oo7::Secret::blob(bytes),
                    true,
                    None,
                )
                .await?;
            Ok::<(), oo7::dbus::Error>(())
        })
        .map_err(|error| error.to_string())
    }

    pub(super) fn delete(account: &str) {
        let _ = async_io::block_on(futures_lite::future::race(
            async {
                let service = Service::encrypted().await.ok()?;
                let collection = service
                    .with_alias(Service::DEFAULT_COLLECTION)
                    .await
                    .ok()??;
                for item in collection.search_items(&attributes(account)).await.ok()? {
                    if item.is_locked().await.ok() == Some(false) {
                        let _ = item.delete(None).await;
                    }
                }
                Some(())
            },
            async {
                async_io::Timer::after(Duration::from_secs(2)).await;
                None
            },
        ));
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::SERVICE;
    use security_framework::{os::macos::keychain::SecKeychain, passwords};

    pub(super) fn get(account: &str) -> Option<Vec<u8>> {
        let _no_prompt = if SecKeychain::user_interaction_allowed().ok()? {
            Some(SecKeychain::disable_user_interaction().ok()?)
        } else {
            None
        };
        passwords::get_generic_password(SERVICE, account).ok()
    }

    pub(super) fn set(account: &str, bytes: &[u8]) -> Result<(), String> {
        passwords::set_generic_password(SERVICE, account, bytes).map_err(|error| error.to_string())
    }

    pub(super) fn delete(account: &str) {
        let _ = passwords::delete_generic_password(SERVICE, account);
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::SERVICE;
    pub(super) fn get(account: &str) -> Option<Vec<u8>> {
        keyring::Entry::new(SERVICE, account)
            .ok()?
            .get_secret()
            .ok()
    }
    pub(super) fn set(account: &str, bytes: &[u8]) -> Result<(), String> {
        keyring::Entry::new(SERVICE, account)
            .and_then(|entry| entry.set_secret(bytes))
            .map_err(|error| error.to_string())
    }
    pub(super) fn delete(account: &str) {
        if let Ok(entry) = keyring::Entry::new(SERVICE, account) {
            let _ = entry.delete_credential();
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod platform {
    pub(super) fn get(_: &str) -> Option<Vec<u8>> {
        None
    }
    pub(super) fn set(_: &str, _: &[u8]) -> Result<(), String> {
        Err("system keyring unavailable on this platform".into())
    }
    pub(super) fn delete(_: &str) {}
}
