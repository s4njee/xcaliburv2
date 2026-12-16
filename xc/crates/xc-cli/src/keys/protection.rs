use super::{keyring, paper};
use age::secrecy::{ExposeSecret, SecretString};
use std::io::{Read, Write};
use xc_core::{Error, ErrorKind, Result};
use zeroize::Zeroizing;

pub(super) fn protected(bytes: &[u8]) -> bool {
    bytes.starts_with(b"age-encryption.org/")
}

pub(super) fn encrypt(bytes: &[u8], password: &SecretString) -> Result<Zeroizing<Vec<u8>>> {
    let mut result = Zeroizing::new(Vec::new());
    let encryptor = age::Encryptor::with_user_passphrase(password.clone());
    let mut output = encryptor.wrap_output(&mut *result).map_err(|error| {
        Error::new(
            ErrorKind::Other,
            format!("starting key protection: {error}"),
        )
    })?;
    output.write_all(bytes)?;
    output.finish()?;
    Ok(result)
}

pub(super) fn decrypt(bytes: &[u8], password: SecretString) -> Result<Zeroizing<Vec<u8>>> {
    let invalid = |error| Error::corrupt(format!("invalid protected signing key: {error}"));
    let decryptor = age::Decryptor::new(bytes).map_err(invalid)?;
    if !decryptor.is_scrypt() {
        return Err(Error::corrupt(
            "protected signing key must use an age passphrase",
        ));
    }
    let identity = age::scrypt::Identity::new(password);
    let reader = decryptor
        .decrypt(std::iter::once(&identity as &dyn age::Identity))
        .map_err(|_| {
            Error::new(
                ErrorKind::WrongPassword,
                "could not unlock signing key with that passphrase",
            )
        })?;
    let mut plain = Zeroizing::new(Vec::new());
    reader
        .take(paper::LIMIT as u64 + 1)
        .read_to_end(&mut plain)?;
    if plain.len() > paper::LIMIT {
        return Err(Error::corrupt(
            "decrypted signing key exceeds its size limit",
        ));
    }
    Ok(plain)
}

fn terminal(label: &str) -> Result<SecretString> {
    let text = rpassword::prompt_password(label).map_err(|error| {
        Error::new(
            ErrorKind::PasswordRequired,
            format!(
                "signing key needs a passphrase. Use --password-file or --password-fd ({error})"
            ),
        )
    })?;
    xc_core::check_interrupt()?;
    let secret = SecretString::from(text);
    if secret.expose_secret().is_empty() || secret.expose_secret().len() > 4096 {
        return Err(Error::invalid_request(
            "passphrase must contain 1 to 4096 bytes",
        ));
    }
    Ok(secret)
}

pub(crate) fn supplied(
    input: &crate::passwd::Input,
    reserves_stdin: bool,
) -> Result<Option<SecretString>> {
    let source = if reserves_stdin { "-" } else { "." };
    input
        .read(std::path::Path::new(source))?
        .map(|secret| {
            std::str::from_utf8(secret.expose())
                .map(|text| SecretString::from(text.to_owned()))
                .map_err(|_| Error::invalid_request("signing key passphrase must be UTF-8"))
        })
        .transpose()
}

pub(super) fn new_passphrase(explicit: Option<SecretString>) -> Result<SecretString> {
    if let Some(explicit) = explicit {
        return Ok(explicit);
    }
    let password = terminal("New signing key passphrase: ")?;
    let confirm = terminal("Confirm signing key passphrase: ")?;
    if password.expose_secret() != confirm.expose_secret() {
        return Err(Error::invalid_request("signing key passphrases differ"));
    }
    Ok(password)
}

pub(super) fn unlock(
    bytes: &[u8],
    explicit: Option<SecretString>,
) -> Result<(Zeroizing<Vec<u8>>, SecretString)> {
    if let Some(password) = explicit {
        return Ok((decrypt(bytes, password.clone())?, password));
    }
    if let Some(password) = keyring::lookup(bytes)
        && let Ok(plain) = decrypt(bytes, password.clone())
    {
        return Ok((plain, password));
    }
    let password = terminal("Signing key passphrase: ")?;
    Ok((decrypt(bytes, password.clone())?, password))
}
