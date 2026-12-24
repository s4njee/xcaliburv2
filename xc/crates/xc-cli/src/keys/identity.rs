//! Encryption keys. Each is an age identity file, which `age -i` reads too, with its public half
//! beside it as a recipients file for `age -R`.

use super::protection::Guard;
use super::{KeyFiles, Kind, paper, protection, store};
use age::secrecy::{ExposeSecret, SecretString};
use std::fs::File;
use std::io::{Read, Take};
use std::path::Path;
use xc_core::envelope::{self, Identity, LockedKey, Recipient};
use xc_core::{Error, ErrorKind, Result};
use zeroize::Zeroizing;

/// An identity file larger than this is something else.
const LIMIT: u64 = 1 << 20;

/// Make and store a key called `files`' name. `secret` is the identity as age writes it.
pub(super) fn create(files: &KeyFiles, secret: &str, guard: Option<Guard>) -> Result<Recipient> {
    let recipient = envelope::identity_recipient(secret)?;
    // What age-keygen writes, without the date.
    let plain = Zeroizing::new(format!(
        "# public key: {}\n{}\n",
        recipient.text,
        secret.trim()
    ));
    let public = format!("# xc encryption key {}\n{}\n", files.name(), recipient.text);
    files.publish(plain.as_bytes(), public.as_bytes(), guard)?;
    Ok(recipient)
}

/// The public half of the key.
pub(super) fn recipient(files: &KeyFiles) -> Result<Recipient> {
    let mut recipients = envelope::parse_recipients(&files.public_text()?[..])?;
    match recipients.pop() {
        Some(recipient) if recipients.is_empty() => Ok(recipient),
        _ => Err(Error::corrupt("an encryption key has one public half")),
    }
}

/// The identity's own line in an identity file that holds one.
fn secret(plain: &[u8]) -> Result<Zeroizing<String>> {
    let corrupt = || Error::corrupt("a stored encryption key must hold one age identity");
    let text = std::str::from_utf8(plain).map_err(|_| corrupt())?;
    let mut lines = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    match (lines.next(), lines.next()) {
        (Some(line), None) => Ok(Zeroizing::new(line.to_owned())),
        _ => Err(corrupt()),
    }
}

/// Check that `plain`, the unlocked private file of `files`, belongs with its public half.
pub(super) fn check(files: &KeyFiles, plain: &[u8]) -> Result<()> {
    if envelope::identity_recipient(&secret(plain)?)?.text != recipient(files)?.text {
        return Err(Error::corrupt(
            "stored encryption private and public keys differ",
        ));
    }
    Ok(())
}

/// The printable backup of an unlocked key.
pub(super) fn to_paper(files: &KeyFiles, plain: &[u8]) -> Result<Zeroizing<String>> {
    Ok(paper::encode(
        Kind::Encryption,
        files.name(),
        secret(plain)?.as_bytes(),
    ))
}

/// Where a key that `--identity` names, or that xc keeps, comes from.
enum Source {
    Managed(KeyFiles),
    /// An identity file that is itself encrypted with a passphrase.
    File(Zeroizing<Vec<u8>>),
}

struct Key {
    /// Its name or path, for people.
    label: String,
    source: Source,
    recipient: Option<Recipient>,
    /// The passphrase that `--password-file` or `--password-fd` gave.
    passphrase: Option<SecretString>,
    can_ask: bool,
}

impl LockedKey for Key {
    fn recipient(&self) -> Option<&Recipient> {
        self.recipient.as_ref()
    }

    fn unlock(&self, ask: bool) -> Result<Option<Vec<Identity>>> {
        let unlock = |passphrase: Option<SecretString>| match (&self.source, passphrase) {
            (Source::Managed(files), passphrase) => files.private_text(passphrase),
            (Source::File(bytes), Some(passphrase)) => {
                protection::decrypt(Kind::Encryption, bytes, passphrase)
            }
            (Source::File(_), None) => {
                unreachable!("an encrypted file is opened with a passphrase")
            }
        };
        let bytes = match &self.source {
            Source::Managed(files) => &files.private_bytes()?,
            Source::File(bytes) => bytes,
        };
        let plain = if !protection::sealed(bytes) {
            unlock(None)?
        } else if matches!(self.source, Source::Managed(_)) && protection::needs_plugin(bytes) {
            // It may want a touch or a PIN, so keys that need nobody come first.
            if !ask {
                return Ok(None);
            }
            unlock(None)?
        } else if ask {
            if self.passphrase.is_some() {
                return Err(Error::new(
                    ErrorKind::WrongPassword,
                    format!("that passphrase does not unlock the key {}", self.label),
                ));
            }
            if !self.can_ask {
                return Err(Error::new(
                    ErrorKind::PasswordRequired,
                    format!(
                        "the key {} is protected; give its passphrase with --password-file or \
                         --password-fd, or run on a terminal",
                        self.label
                    ),
                ));
            }
            unlock(Some(protection::ask(&format!(
                "Passphrase for the key {}: ",
                self.label
            ))?))?
        } else {
            let known = self
                .passphrase
                .clone()
                .or_else(|| super::keyring::lookup(bytes));
            let Some(passphrase) = known else {
                return Ok(None);
            };
            match unlock(Some(passphrase)) {
                // It may be another key's: the round that asks says so.
                Err(error) if *error.kind() == ErrorKind::WrongPassword => return Ok(None),
                plain => plain?,
            }
        };
        envelope::parse_identities(&plain[..])
            .map(Some)
            .map_err(|error| error.context(format!("reading the key {}", self.label)))
    }
}

/// The keys to open archives with.
pub(crate) struct Keys {
    pub(crate) identities: Vec<Identity>,
    locked: Vec<Box<dyn LockedKey>>,
    passphrase: Option<SecretString>,
    can_ask: bool,
}

impl Keys {
    /// No keys yet. A protected one opens with `passphrase`, the system's keyring, or by asking
    /// when `can_ask`.
    pub(crate) fn new(passphrase: Option<SecretString>, can_ask: bool) -> Self {
        Self {
            identities: Vec::new(),
            locked: Vec::new(),
            passphrase,
            can_ask,
        }
    }

    /// Add every key xc keeps that may open an archive with `header`.
    pub(crate) fn managed(&mut self, header: Option<&envelope::Header>) -> Result<()> {
        for name in store::names(Kind::Encryption)? {
            let files = KeyFiles::named(Kind::Encryption, &name)?;
            let recipient = match recipient(&files) {
                Ok(recipient) => recipient,
                Err(error) => {
                    // One bad key must not stop the others.
                    crate::warnings::note(
                        crate::warnings::Kind::Other,
                        format!("skipping the key {name}: {error}"),
                    );
                    continue;
                }
            };
            if header.is_none_or(|header| recipient.may_open(header)) {
                self.add(name, Source::Managed(files), Some(recipient));
            }
        }
        Ok(())
    }

    /// Add the key called `name`, or the identities in that file.
    pub(crate) fn named(&mut self, name: &Path) -> Result<()> {
        if let Some(files) = KeyFiles::lookup(Kind::Encryption, name)? {
            let recipient = recipient(&files)?;
            self.add(
                files.name().to_owned(),
                Source::Managed(files),
                Some(recipient),
            );
            return Ok(());
        }
        let label = crate::listing::safe(&name.to_string_lossy());
        let file = File::open(name)
            .map_err(|error| Error::from(error).context(format!("reading the key {label}")))?;
        self.read(file, label)
    }

    /// Add the identities in `file`, which messages call `label`.
    pub(crate) fn read(&mut self, file: File, label: String) -> Result<()> {
        xc_core::archive_secret::no_core_dumps();
        let mut bytes = Zeroizing::new(Vec::new());
        let mut input: Take<File> = file.take(LIMIT + 1);
        input.read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(Error::invalid_request(format!(
                "{label} is too large for an identity file"
            )));
        }
        if protection::sealed(&bytes) {
            self.add(label, Source::File(bytes), None);
        } else {
            self.identities.extend(
                envelope::parse_identities(&bytes[..])
                    .map_err(|error| error.context(format!("reading the key {label}")))?,
            );
        }
        Ok(())
    }

    fn add(&mut self, label: String, source: Source, recipient: Option<Recipient>) {
        self.locked.push(Box::new(Key {
            label,
            source,
            recipient,
            passphrase: self.passphrase.clone(),
            can_ask: self.can_ask,
        }));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.identities.is_empty() && self.locked.is_empty()
    }

    pub(crate) fn finish(mut self) -> Vec<Identity> {
        if !self.locked.is_empty() {
            self.identities.push(envelope::locked_identity(self.locked));
        }
        self.identities
    }
}

/// A new identity.
pub(super) fn generate(classic: bool) -> Zeroizing<String> {
    let (secret, _) = envelope::generate_identity(classic);
    Zeroizing::new(secret.expose_secret().to_owned())
}
