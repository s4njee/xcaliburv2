//! Keys for archives inside age (PQ1): `--identity` to open them, `-r` and `-R` to make them.

use crate::diagnostics::{Diagnostic, Result};
use crate::keys::Keys;
use crate::passwd;
use age::secrecy::{ExposeSecret, SecretString};
use std::fs::File;
use std::io::{self, BufReader, IsTerminal};
use std::path::{Path, PathBuf};
use xc_core::archive::Format;
use xc_core::envelope::{self, Header, Recipient, Seal as Sealing};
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
    /// Open an age-encrypted archive with this key: a name from xc key list, or a file of age
    /// identities as age-keygen writes it. Repeat for more. By default xc tries its own keys.
    #[arg(long = "identity", value_name = "NAME|FILE")]
    identities: Vec<PathBuf>,
    /// Read age identities from an already-open descriptor.
    #[arg(long, value_name = "FD")]
    identity_fd: Option<i32>,
}

impl Open {
    pub(crate) fn given(&self) -> bool {
        !self.identities.is_empty() || self.identity_fd.is_some()
    }

    /// Whether `install` may find a key for an archive with `header`: one was given, xc keeps
    /// one of its kind, or it takes a passphrase that can be read or asked for.
    pub(crate) fn has_key(&self, password: &passwd::Input, header: &Header) -> bool {
        if header.is_passphrase() {
            return self.given() || password.given() || terminal();
        }
        let mut keys = Keys::new(None, false);
        self.given() || keys.managed(Some(header)).is_ok() && !keys.is_empty()
    }

    /// Make the keys that open `archive` this thread's until the scope is dropped: the identities
    /// given, or else the keys xc keeps, and for a passphrase-encrypted archive the passphrase from `password`'s file or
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
        let stdin = archive == Path::new("-");
        if header.is_none() && !self.given() && !stdin {
            return Ok(None);
        }
        // A password given for an archive that takes a key unlocks the key.
        let sealed_to_key = header
            .as_ref()
            .is_some_and(|header| !header.is_passphrase());
        let unlocks = if sealed_to_key {
            crate::keys::supplied(password, false)?
        } else {
            None
        };
        if !allow_prompt {
            crate::keys::plugin::no_questions();
        }
        let mut keys = Keys::new(unlocks, allow_prompt && terminal());
        for name in &self.identities {
            keys.named(name)?;
        }
        if let Some(fd) = self.identity_fd {
            if fd == 0 && stdin {
                return Err(Error::invalid_request(
                    "the archive and identity cannot both use stdin",
                )
                .into());
            }
            keys.read(passwd::descriptor(fd)?, format!("descriptor {fd}"))?;
        }
        if !self.given() && (sealed_to_key || stdin) {
            keys.managed(header.as_ref())?;
        }
        if !piped && header.is_none() && keys.is_empty() {
            return Ok(None);
        }
        let mut identities = Vec::new();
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
        } else if header.is_some() && keys.is_empty() {
            let who = header.as_ref().map(Header::describe).unwrap_or_default();
            return Err(Diagnostic::with_hint(
                Error::new(
                    ErrorKind::PasswordRequired,
                    format!("the archive is encrypted with age, to {who}"),
                ),
                "Give the matching key with --identity NAME or FILE.",
            ));
        }
        identities.extend(keys.finish());
        let scope = envelope::IdentityScope::new(identities);
        if sealed_to_key {
            envelope::check_identities(File::open(archive)?)?;
        }
        Ok(Some(scope))
    }
}

/// Unlock the key that opens the age archive on standard input, while keys can still be read: a
/// sandbox shuts them out. Anything else there stays as it is, and is reported where it is used.
pub(crate) fn unlock_stdin() -> Result<()> {
    let header = xc_core::cancel::look_at_stdin(|input| Header::read(input))?;
    if matches!(header, Ok(Some(header)) if !header.is_passphrase()) {
        xc_core::cancel::look_at_stdin(|input| envelope::check_identities(input))??;
    }
    Ok(())
}

/// The age header of `archive`, when it is a named file that starts with one.
pub(crate) fn header(archive: &Path) -> xc_core::Result<Option<Header>> {
    // Opening a named pipe and closing it again would lose what is in it. The command reports a
    // missing archive in its own words.
    if archive == Path::new("-") || !archive.is_file() {
        return Ok(None);
    }
    let Ok(file) = File::open(archive) else {
        return Ok(None);
    };
    Header::read(file)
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

pub(crate) fn terminal() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

fn show(path: &Path) -> String {
    crate::listing::safe(&path.to_string_lossy())
}

/// Who can open an archive from now on.
#[derive(clap::Args, Default)]
pub(crate) struct To {
    /// Encrypt to RECIPIENT: a name from xc key list, or a public key, age1pq1… (post-quantum),
    /// age1… (X25519) or age1NAME1… (hardware, with age-plugin-NAME). Repeat for more; each can open the archive alone. The default is the
    /// nearest .xc-recipients file, then the setting encrypt.recipients, then a passphrase.
    #[arg(short = 'r', long = "recipient", value_name = "RECIPIENT")]
    recipients: Vec<String>,
    /// Encrypt to every recipient in FILE, one a line, as age -R reads it.
    #[arg(short = 'R', long = "recipients-file", value_name = "FILE")]
    recipient_files: Vec<PathBuf>,
    /// For a passphrase, scrypt's work factor: log2 of N, 10 to 22. By default age picks one
    /// that takes about a second on this machine.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u8).range(10..=22))]
    work_factor: Option<u8>,
    /// Accept that a future quantum computer could open what goes to X25519 recipients, without a
    /// warning, or to hardware keys, which are refused otherwise.
    #[arg(long)]
    classic_ok: bool,
}

/// The options of a command that makes an archive inside age, with a name that ends in .age.
#[derive(clap::Args, Default)]
pub(crate) struct Seal {
    #[command(flatten)]
    to: To,
    /// Write the age file as text, for mail and paste. For archives up to 16 MiB.
    #[arg(long)]
    armor: bool,
    /// Pad the archive to one of a few sizes, so that the size of the file says little about what is
    /// inside. It gets 9% larger on average and 19% at most. This is the default for tar, tar.zst,
    /// tar.gz and tar.xz, unless the setting encrypt.pad is false.
    #[arg(long, overrides_with = "no_pad")]
    pad: bool,
    /// Do not pad the archive.
    #[arg(long, overrides_with = "pad")]
    no_pad: bool,
}

/// Who an archive is encrypted to, and how it is written.
pub(crate) struct Sealed {
    pub(crate) to: Sealing,
    pub(crate) armor: bool,
    pub(crate) pad: bool,
}

impl Sealed {
    /// Whether a passphrase opens the archive.
    pub(crate) fn takes_passphrase(&self) -> bool {
        matches!(self.to, Sealing::Passphrase(..))
    }
}

impl Seal {
    /// Refuse these options for an archive that is not inside age.
    pub(crate) fn check_unused(&self, hint: &str) -> Result<()> {
        let to = &self.to;
        if to.given()
            || to.work_factor.is_some()
            || to.classic_ok
            || self.armor
            || self.pad
            || self.no_pad
        {
            return Err(Diagnostic::with_hint(
                Error::invalid_request(
                    "-r, -R, --armor, --pad, --classic-ok and --work-factor are for age-encrypted archives",
                ),
                hint,
            ));
        }
        Ok(())
    }

    /// Check that an archive in `format` can be made inside age, as these options ask.
    pub(crate) fn check_format(&self, format: Format) -> Result<()> {
        // The other writers go back to change what they wrote, so they keep the archive in a file.
        if !matches!(format, Format::Tar(_) | Format::Zip) {
            return Err(Diagnostic::with_hint(
                Error::invalid_request("xc can put a tar or a ZIP inside age, but no 7z or RAR"),
                "Making one would leave a copy on the disk that is not encrypted. Name it NAME.tar.zst.age.",
            ));
        }
        if self.pad && !envelope::can_pad(format) {
            return Err(Error::invalid_request(
                "--pad is for tar, tar.zst, tar.gz and tar.xz archives inside age",
            )
            .into());
        }
        Ok(())
    }

    /// See [`To::sealing`].
    pub(crate) fn sealing(
        &self,
        password: &passwd::Input,
        weak_ok: bool,
        archive: &Path,
        sources: &[PathBuf],
    ) -> Result<Sealed> {
        Ok(Sealed {
            to: self.to.sealing(password, weak_ok, archive, sources)?,
            armor: self.armor,
            pad: !self.no_pad && (self.pad || crate::config::get().encrypt_pad()),
        })
    }
}

impl To {
    /// Whether any recipient was given.
    pub(crate) fn given(&self) -> bool {
        !self.recipients.is_empty() || !self.recipient_files.is_empty()
    }

    /// The recipients that were given.
    pub(crate) fn recipients(&self) -> Result<Vec<Recipient>> {
        let mut recipients = Vec::new();
        for text in &self.recipients {
            recipients.extend(crate::keys::resolve(text)?);
        }
        for path in &self.recipient_files {
            let file = File::open(path)
                .map_err(|error| Error::from(error).context(format!("reading {}", show(path))))?;
            recipients.extend(
                envelope::parse_recipients(BufReader::new(file))
                    .map_err(|error| error.context(format!("reading {}", show(path))))?,
            );
        }
        self.accept(&recipients)?;
        Ok(recipients)
    }

    /// Refuse X25519 recipients or warn about them, as the settings say.
    fn accept(&self, recipients: &[Recipient]) -> Result<()> {
        if recipients.is_empty() {
            return Ok(());
        }
        if self.work_factor.is_some() {
            return Err(Error::invalid_request(
                "--work-factor is for a passphrase, not recipients",
            )
            .into());
        }
        if let Some(plugin) = recipients.iter().find_map(|key| key.plugin.as_deref()) {
            if crate::config::get().encrypt_require_pq() {
                return Err(Error::invalid_request(format!(
                    "encrypt.require-pq refuses the age-plugin-{plugin} recipient: hardware keys are \
                     not safe against a future quantum computer"
                ))
                .into());
            }
            if !self.classic_ok {
                return Err(Diagnostic::with_hint(
                    Error::invalid_request(format!(
                        "an archive for age-plugin-{plugin} is not safe against a future quantum \
                         computer"
                    )),
                    "Let the hardware protect a post-quantum key: xc key new NAME --plugin FILE. Or \
                     accept it with --classic-ok.",
                ));
            }
            return Ok(());
        }
        // A mix of both kinds is refused when the file is written; warn only for X25519 alone.
        if recipients.iter().any(|recipient| recipient.post_quantum) {
            return Ok(());
        }
        if crate::config::get().encrypt_require_pq() {
            return Err(Error::invalid_request(
                "encrypt.require-pq refuses X25519 recipients, which are not safe against a \
                 future quantum computer; ask for a post-quantum key (age1pq1…)",
            )
            .into());
        }
        if !self.classic_ok {
            crate::warnings::note(
                crate::warnings::Kind::WeakEncryption,
                "X25519 recipients are not safe against a future quantum computer; use \
                 age1pq1… keys, as xc key new makes, or --classic-ok to accept it",
            );
            crate::warnings::check()?;
        }
        Ok(())
    }

    /// Who to encrypt `archive` to: the recipients given, else a passphrase from `password`'s
    /// file or descriptor, else the default recipients of `sources`, else a passphrase asked
    /// twice on the terminal.
    pub(crate) fn sealing(
        &self,
        password: &passwd::Input,
        weak_ok: bool,
        archive: &Path,
        sources: &[PathBuf],
    ) -> Result<Sealing> {
        let mut recipients = self.recipients()?;
        if recipients.is_empty() && !password.given() && self.work_factor.is_none() {
            recipients = crate::keys::defaults(sources)?;
            self.accept(&recipients)?;
        }
        if !recipients.is_empty() {
            return Ok(Sealing::Recipients(recipients));
        }
        let passphrase = match password.read(archive)? {
            Some(secret) => passphrase_text(secret.expose())?,
            None if terminal() => {
                let first = prompt_passphrase("Passphrase for the new archive: ")?;
                let again = prompt_passphrase("The same passphrase again: ")?;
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
        crate::strength::check(passphrase.expose_secret(), weak_ok)?;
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
