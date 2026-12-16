//! Keys for archives inside age (PQ1): `--identity` to open them, `-r` and `-R` to make them.

use crate::diagnostics::{Diagnostic, Result};
use crate::passwd;
use age::secrecy::SecretString;
use std::fs::File;
use std::io::{self, BufReader, IsTerminal, Read};
use std::path::{Path, PathBuf};
use xc_core::envelope::{self, Header, Seal as Sealing};
use xc_core::{Error, ErrorKind};

/// The suffix that asks for an encrypted archive.
pub(crate) const SUFFIX: &str = ".age";

/// `name` without a final `.age`, if it has one.
pub(crate) fn inner_name(name: &Path) -> Option<PathBuf> {
    let text = name.as_os_str().as_encoded_bytes();
    let cut = text.len().checked_sub(SUFFIX.len())?;
    text[cut..]
        .eq_ignore_ascii_case(SUFFIX.as_bytes())
        .then(|| {
            // SAFETY: the bytes end before an ASCII suffix that the name came with.
            PathBuf::from(unsafe { std::ffi::OsStr::from_encoded_bytes_unchecked(&text[..cut]) })
        })
}

#[derive(clap::Args, Default)]
pub(crate) struct Open {
    /// Open an age-encrypted archive with the identities in FILE: AGE-SECRET-KEY-PQ-1… or
    /// AGE-SECRET-KEY-1… lines, as age-keygen writes them. Repeat for more files.
    #[arg(long = "identity", value_name = "FILE")]
    identities: Vec<PathBuf>,
}

impl Open {
    /// Whether `install` can find a key for an archive with `header` without failing: an
    /// identity file was given, or it takes a passphrase that can be read or asked for.
    pub(crate) fn has_key(&self, password: &passwd::Input, header: &Header) -> bool {
        !self.identities.is_empty() || header.is_passphrase() && (password.given() || terminal())
    }

    /// Make the keys that open `archive` this thread's until the scope is dropped: the identity
    /// files, and for a passphrase-encrypted archive the passphrase from `password`'s file or
    /// descriptor, or from the terminal when `allow_prompt`. None when `archive` is not
    /// encrypted with age and no identity was given.
    pub(crate) fn install(
        &self,
        password: &passwd::Input,
        archive: &Path,
        allow_prompt: bool,
    ) -> Result<Option<envelope::IdentityScope>> {
        let header = header(archive)?;
        // Standard input can't be looked at in advance: a password given for it may be an age
        // passphrase, and ZIP, the other use for one, can't be read from a pipe.
        let piped = archive == Path::new("-") && password.given();
        if header.is_none() && self.identities.is_empty() && !piped {
            return Ok(None);
        }
        let mut identities = Vec::new();
        for path in &self.identities {
            identities.extend(read_identities(path)?);
        }
        if header.as_ref().is_some_and(Header::is_passphrase) || piped {
            let passphrase = match password.read(archive)? {
                Some(secret) => passphrase_text(secret.expose())?,
                None if allow_prompt && terminal() => {
                    prompt_passphrase(&format!("Passphrase for {}: ", show(archive)))?
                }
                None => {
                    return Err(Diagnostic::with_hint(
                        Error::new(
                            ErrorKind::PasswordRequired,
                            "the archive is encrypted with a passphrase",
                        ),
                        "Give it with --password-file or --password-fd, or run on a terminal.",
                    ));
                }
            };
            identities.push(envelope::passphrase_identity(passphrase));
        } else if header.is_some() && identities.is_empty() {
            let who = header.as_ref().map(Header::describe).unwrap_or_default();
            return Err(Diagnostic::with_hint(
                Error::new(
                    ErrorKind::PasswordRequired,
                    format!("the archive is encrypted with age, to {who}"),
                ),
                "Give the matching key with --identity FILE.",
            ));
        }
        Ok(Some(envelope::IdentityScope::new(identities)))
    }
}

/// The age header of `archive`, when it is a named file that starts with one.
pub(crate) fn header(archive: &Path) -> xc_core::Result<Option<Header>> {
    if archive == Path::new("-") {
        return Ok(None);
    }
    let Ok(file) = File::open(archive) else {
        // The command reports a missing archive in its own words.
        return Ok(None);
    };
    if !file.metadata()?.is_file() {
        return Ok(None);
    }
    Header::read(file)
}

fn read_identities(path: &Path) -> xc_core::Result<Vec<envelope::Identity>> {
    let mut file = File::open(path)
        .map_err(|error| Error::from(error).context(format!("reading {}", show(path))))?;
    let mut magic = [0u8; 8];
    let n = file.read(&mut magic)?;
    if envelope::is_age(&magic[..n]) {
        return Err(Error::invalid_request(format!(
            "{} is itself encrypted; decrypt it with age -d first",
            show(path)
        )));
    }
    let file = File::open(path)?;
    envelope::parse_identities(BufReader::new(file))
        .map_err(|error| error.context(format!("reading {}", show(path))))
}

fn passphrase_text(bytes: &[u8]) -> xc_core::Result<SecretString> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::invalid_request("an age passphrase must be UTF-8 text"))?;
    Ok(SecretString::from(text.to_owned()))
}

fn prompt_passphrase(label: &str) -> Result<SecretString> {
    let secret = passwd::prompt_with(label)?;
    Ok(passphrase_text(secret.expose())?)
}

fn terminal() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

fn show(path: &Path) -> String {
    crate::listing::safe(&path.to_string_lossy())
}

#[derive(clap::Args, Default)]
pub(crate) struct Seal {
    /// Encrypt to RECIPIENT: age1pq1… (post-quantum) or age1… (X25519). Repeat for more;
    /// each can open the archive alone. Used with a name ending in .age, or --encrypt age.
    #[arg(short = 'r', long = "recipient", value_name = "RECIPIENT")]
    recipients: Vec<String>,
    /// Encrypt to every recipient in FILE, one a line, as age -R reads it.
    #[arg(short = 'R', long = "recipients-file", value_name = "FILE")]
    recipient_files: Vec<PathBuf>,
    /// For a passphrase, scrypt's work factor: log2 of N, 10 to 30. By default age picks one
    /// that takes about a second on this machine.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u8).range(10..=30))]
    work_factor: Option<u8>,
}

impl Seal {
    /// Whether any age option was given.
    pub(crate) fn given(&self) -> bool {
        !self.recipients.is_empty()
            || !self.recipient_files.is_empty()
            || self.work_factor.is_some()
    }

    /// Who to encrypt `archive` to: the recipients given, else a passphrase from `password`'s
    /// file or descriptor, or asked twice on the terminal.
    pub(crate) fn sealing(&self, password: &passwd::Input, archive: &Path) -> Result<Sealing> {
        let mut recipients = Vec::new();
        for text in &self.recipients {
            recipients.push(envelope::parse_recipient(text)?);
        }
        for path in &self.recipient_files {
            let file = File::open(path)
                .map_err(|error| Error::from(error).context(format!("reading {}", show(path))))?;
            recipients.extend(
                envelope::parse_recipients(BufReader::new(file))
                    .map_err(|error| error.context(format!("reading {}", show(path))))?,
            );
        }
        if !recipients.is_empty() {
            if self.work_factor.is_some() {
                return Err(Error::invalid_request(
                    "--work-factor is for a passphrase, not recipients",
                )
                .into());
            }
            // A mix of both kinds is refused when the file is written; warn only for X25519 alone.
            let classical = !recipients.iter().any(|recipient| recipient.post_quantum);
            let sealing = Sealing::Recipients(recipients);
            if classical {
                crate::warnings::note(
                    crate::warnings::Kind::WeakEncryption,
                    "X25519 recipients are not safe against a future quantum computer; use \
                     age1pq1… recipients from age-keygen -pq for new archives",
                );
                crate::warnings::check()?;
            }
            return Ok(sealing);
        }
        let passphrase = match password.read(archive)? {
            Some(secret) => passphrase_text(secret.expose())?,
            None if terminal() => {
                let first = prompt_passphrase("Passphrase for the new archive: ")?;
                let again = prompt_passphrase("The same passphrase again: ")?;
                use age::secrecy::ExposeSecret;
                if first.expose_secret() != again.expose_secret() {
                    return Err(Error::invalid_request("the passphrases differ").into());
                }
                first
            }
            None => {
                return Err(Diagnostic::with_hint(
                    Error::invalid_request("an encrypted archive needs recipients or a passphrase"),
                    "Give -r RECIPIENT, -R FILE, or --password-file FILE.",
                ));
            }
        };
        Ok(Sealing::Passphrase(passphrase, self.work_factor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_age_suffix_comes_off_in_any_case() {
        assert_eq!(
            inner_name(Path::new("a/b.tar.zst.age")),
            Some(PathBuf::from("a/b.tar.zst"))
        );
        assert_eq!(
            inner_name(Path::new("B.TAR.AGE")),
            Some(PathBuf::from("B.TAR"))
        );
        assert_eq!(inner_name(Path::new("b.tar.zst")), None);
        assert_eq!(inner_name(Path::new("age")), None);
    }
}
