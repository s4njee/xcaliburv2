use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use x_link::{EndpointId, SecretKey, fingerprint};
use zeroize::Zeroizing;

use crate::settings::Paths;

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct PublicIdentity {
    pub key: EndpointId,
    pub fingerprint: String,
    pub adopted: Option<String>,
}

pub(crate) fn load(paths: &Paths) -> Result<(SecretKey, PublicIdentity)> {
    let directory = paths.base.join("identity");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)?;
    let meta = fs::symlink_metadata(&directory)?;
    ensure!(
        meta.is_dir() && meta.uid() == uid() && meta.permissions().mode() & 0o077 == 0,
        "{directory:?} must be a private directory owned by this user"
    );
    let output = directory.join("secret.key");
    let (key, adopted) = if let Some(key) = read(&output)? {
        (key, None)
    } else {
        let (key, adopted) = match legacy(paths)? {
            Some((key, description)) => (key, Some(description)),
            None => (SecretKey::generate(), None),
        };
        let mut file = tempfile::NamedTempFile::new_in(&directory)?;
        let secret = Zeroizing::new(key.to_bytes());
        file.write_all(secret.as_ref())?;
        file.as_file().sync_all()?;
        match file.persist_noclobber(&output) {
            Ok(_) => {
                File::open(directory)?.sync_all()?;
                (key, adopted)
            }
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => (
                read(&output)?.context("concurrent identity creation left no key")?,
                None,
            ),
            Err(e) => return Err(e.error.into()),
        }
    };
    let id = key.public();
    Ok((
        key,
        PublicIdentity {
            key: id,
            fingerprint: fingerprint(id),
            adopted,
        },
    ))
}

fn legacy(paths: &Paths) -> Result<Option<(SecretKey, String)>> {
    let override_key = std::env::var_os("XS_HELPER_KEY").map(std::path::PathBuf::from);
    let helper = override_key.or_else(|| {
        std::env::var_os("HOME")
            .map(|home| std::path::PathBuf::from(home).join(".config/xs-helper/secret.key"))
    });
    let mut candidates = Vec::new();
    if let Some(path) = helper {
        candidates.push((path, "xs-helper"));
    }
    let send = paths.state_base.join("xcalibur/xsend");
    candidates.push((send.join("receiver.key"), "xsend receiver"));
    candidates.push((send.join("sender.key"), "xsend sender"));
    for (path, description) in candidates {
        if let Some(key) = read(&path)? {
            return Ok(Some((key, description.into())));
        }
    }
    Ok(None)
}

fn read(path: &Path) -> Result<Option<SecretKey>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("open key at {path:?}")),
    };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.uid() == uid() && meta.permissions().mode() & 0o077 == 0,
        "{path:?} must be a private file owned by this user"
    );
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(33).read_to_end(&mut bytes)?;
    let seed: &[u8; 32] = bytes
        .as_slice()
        .try_into()
        .with_context(|| format!("invalid key length at {path:?}"))?;
    Ok(Some(SecretKey::from_bytes(seed)))
}

fn uid() -> u32 {
    // SAFETY: geteuid has no pointer arguments and no side effects.
    unsafe { libc::geteuid() }
}
