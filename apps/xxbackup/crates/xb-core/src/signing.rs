//! The files with the keys of signatures (SEC-4).

use crate::job::{Error, Result};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use xb_format::{SigningKey, TrustedKeys};
use zeroize::Zeroizing;

/// A key file has two lines.
const MAX_KEY: u64 = 4 << 10;

fn wrong(path: &Path, error: &dyn std::fmt::Display) -> Error {
    Error::invalid_request(format!("{}: {error}", path.display()))
}

/// Read a secret key, which others must not be able to read.
pub fn read(path: &Path) -> Result<SigningKey> {
    let failed = |error: io::Error| Error::io(error, "read", path);
    let file = File::open(path).map_err(failed)?;
    if file.metadata().map_err(failed)?.permissions().mode() & 0o007 != 0 {
        return Err(wrong(
            path,
            &"other users can use this signing key, so its mode has to be 0600",
        ));
    }
    let mut text = Zeroizing::new(String::with_capacity(MAX_KEY as usize));
    file.take(MAX_KEY)
        .read_to_string(&mut text)
        .map_err(failed)?;
    SigningKey::parse(&text).map_err(|error| wrong(path, &error))
}

/// Make a secret key file. One that exists stays as it is.
pub fn create(path: &Path) -> Result<SigningKey> {
    let failed = |error: io::Error| Error::io(error, "create", path);
    let key = SigningKey::generate().map_err(failed)?;
    let text = key.secret_text().map_err(failed)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(failed)?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(failed)?;
    Ok(key)
}

pub fn trusted(path: &Path) -> Result<TrustedKeys> {
    let text = fs::read_to_string(path).map_err(|error| Error::io(error, "read", path))?;
    TrustedKeys::parse(&text).map_err(|error| wrong(path, &error))
}
