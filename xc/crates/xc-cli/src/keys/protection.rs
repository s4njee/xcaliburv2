use super::{Kind, keyring, paper};
use age::secrecy::{ExposeSecret, SecretString};
use std::io::Write;
use xc_core::envelope::PluginKey;
use xc_core::{Error, ErrorKind, Result};
use zeroize::Zeroizing;

/// What protects a private key.
pub(super) enum Guard {
    Passphrase(SecretString),
    /// A key on hardware.
    Plugin(PluginKey),
}

impl Guard {
    pub(super) fn encrypt(&self, bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        let plugin = match self {
            Self::Passphrase(password) => return encrypt(bytes, password),
            Self::Plugin(plugin) => plugin,
        };
        let sealed = Zeroizing::new(plugin.protect(bytes)?);
        // Whether the hardware opens it has to be known before the key exists nowhere else.
        if *open(plugin, &sealed)? != *bytes {
            return Err(Error::corrupt(format!(
                "age-plugin-{} did not give back what it protected",
                plugin.plugin()
            )));
        }
        Ok(sealed)
    }
}

/// Whether `bytes` are encrypted, and not with a passphrase.
pub(super) fn needs_plugin(bytes: &[u8]) -> bool {
    matches!(xc_core::envelope::Header::read(bytes), Ok(Some(header)) if !header.is_passphrase())
}

/// Open a private key that `plugin` protects.
pub(super) fn open(plugin: &PluginKey, bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let limit = paper::LIMIT + 1;
    let plain = Zeroizing::new(plugin.open(bytes, limit)?);
    if plain.len() == limit {
        return Err(Error::corrupt("decrypted key exceeds its size limit"));
    }
    Ok(plain)
}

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

pub(super) fn decrypt(
    kind: Kind,
    bytes: &[u8],
    password: SecretString,
) -> Result<Zeroizing<Vec<u8>>> {
    let header = xc_core::envelope::Header::read(bytes)?;
    if !header.is_some_and(|header| header.is_passphrase()) {
        return Err(Error::corrupt(format!(
            "protected {kind} key must use an age passphrase"
        )));
    }
    let limit = paper::LIMIT + 1;
    let plain = Zeroizing::new(
        xc_core::envelope::decrypt_protected(bytes, password, limit).map_err(|error| {
            if *error.kind() == ErrorKind::WrongPassword {
                return Error::new(
                    ErrorKind::WrongPassword,
                    format!("could not unlock {kind} key with that passphrase"),
                );
            }
            error.context(format!("unlocking the protected {kind} key"))
        })?,
    );
    if plain.len() == limit {
        return Err(Error::corrupt(format!(
            "decrypted {kind} key exceeds its size limit"
        )));
    }
    Ok(plain)
}

/// Whether an identity file from elsewhere is encrypted, with or without ASCII armour.
pub(super) fn sealed(bytes: &[u8]) -> bool {
    xc_core::envelope::is_age(&bytes[..bytes.len().min(64)])
}

/// Ask on the terminal for the passphrase of an encryption key.
pub(super) fn ask(label: &str) -> Result<SecretString> {
    terminal(Kind::Encryption, label)
}

fn terminal(kind: Kind, label: &str) -> Result<SecretString> {
    xc_core::archive_secret::no_core_dumps();
    let text = rpassword::prompt_password(label).map_err(|error| {
        Error::new(
            ErrorKind::PasswordRequired,
            format!(
                "{kind} key needs a passphrase. Use --password-file or --password-fd ({error})"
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
                .map_err(|_| Error::invalid_request("a key passphrase must be UTF-8"))
        })
        .transpose()
}

pub(super) fn new_passphrase(
    kind: Kind,
    explicit: Option<SecretString>,
    weak_ok: bool,
) -> Result<SecretString> {
    let password = if let Some(explicit) = explicit {
        explicit
    } else {
        let password = terminal(kind, &format!("New {kind} key passphrase: "))?;
        let confirm = terminal(kind, &format!("Confirm {kind} key passphrase: "))?;
        if password.expose_secret() != confirm.expose_secret() {
            return Err(Error::invalid_request(format!(
                "{kind} key passphrases differ"
            )));
        }
        password
    };
    crate::strength::check(password.expose_secret(), weak_ok)?;
    Ok(password)
}

pub(super) fn unlock(
    kind: Kind,
    bytes: &[u8],
    explicit: Option<SecretString>,
) -> Result<(Zeroizing<Vec<u8>>, SecretString)> {
    if let Some(password) = explicit {
        return Ok((decrypt(kind, bytes, password.clone())?, password));
    }
    if let Some(password) = keyring::lookup(bytes)
        && let Ok(plain) = decrypt(kind, bytes, password.clone())
    {
        return Ok((plain, password));
    }
    let password = terminal(kind, &format!("{} key passphrase: ", kind.title()))?;
    Ok((decrypt(kind, bytes, password.clone())?, password))
}
