//! Archives inside age (PQ1): a `.tar.zst.age` is a plain archive encrypted as one age v1 file,
//! so stock `age -d backup.tar.zst.age | tar -x --zstd` restores it without xc.
//!
//! Writing wraps the archive's output in age's [`StreamWriter`]: nothing but ciphertext reaches
//! the disk. Reading has two ways in. A stream decrypts as it goes ([`decrypt`]), for
//! extraction. A file decrypts at any offset ([`AgeSource`]), for browsing: age authenticates
//! each 64 KiB chunk on its own, so `xc cat` of one member of a seekable `.tar.zst.age` reads
//! and checks only the chunks that hold it.
//!
//! The keys that open an archive are scoped to the calling thread ([`with_identities`]), like
//! archive passwords, and never serialized.

use crate::browse::Source;
use crate::error::{Error, ErrorKind, Result};
use age::secrecy::SecretString;
use age::stream::{StreamReader, StreamWriter};
use std::cell::RefCell;
use std::fmt;
use std::io::{self, BufRead, Read, Seek, SeekFrom, Write};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

/// The first line of a binary age v1 file.
pub const MAGIC: &[u8] = b"age-encryption.org/v1\n";

/// The first line of an ASCII-armoured age file.
const ARMOR: &[u8] = b"-----BEGIN AGE ENCRYPTED FILE-----";

/// The longest header xc reads: a header with hundreds of recipients is a few dozen KiB.
const MAX_HEADER: u64 = 1 << 20;

/// Whether `prefix`, the first bytes of a file (eight are enough), starts an age file.
pub fn is_age(prefix: &[u8]) -> bool {
    let len = prefix.len().min(MAGIC.len());
    len >= 8
        && (prefix[..len] == MAGIC[..len] || prefix.starts_with(&ARMOR[..len.min(ARMOR.len())]))
}

fn is_armored(prefix: &[u8]) -> bool {
    prefix.len() >= 8 && ARMOR.starts_with(&prefix[..prefix.len().min(ARMOR.len())])
}

/// What an age header says without the key: the type of each recipient stanza.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// Each stanza's type, as written: `X25519`, `mlkem768x25519`, `scrypt`, or another.
    pub stanzas: Vec<String>,
}

impl Header {
    /// Read the header at the start of `input`; None when it is not an age file.
    pub fn read(input: impl Read) -> Result<Option<Self>> {
        let mut input = io::BufReader::new(input.take(MAX_HEADER));
        let mut line = Vec::new();
        input.read_until(b'\n', &mut line)?;
        if line != MAGIC {
            if is_armored(&line) {
                return Err(armored());
            }
            return Ok(None);
        }
        let mut stanzas = Vec::new();
        loop {
            line.clear();
            if input.read_until(b'\n', &mut line)? == 0 {
                return Err(Error::corrupt("the age header is cut short"));
            }
            if line.starts_with(b"---") {
                return Ok(Some(Self { stanzas }));
            }
            if let Some(stanza) = line.strip_prefix(b"-> ") {
                let kind = stanza
                    .split(|&b| b == b' ' || b == b'\n')
                    .next()
                    .unwrap_or(b"");
                // age adds "…-grease" stanzas of random types so that readers learn to skip
                // unknown ones; they are no one's key.
                if !kind.ends_with(b"-grease") {
                    // The type is the file's text: keep it short and printable for messages.
                    let kind: String = String::from_utf8_lossy(kind)
                        .chars()
                        .filter(|c| c.is_ascii_graphic())
                        .take(32)
                        .collect();
                    stanzas.push(kind);
                }
            }
        }
    }

    /// Whether a passphrase opens the file (age's scrypt stanza, which is always alone).
    pub fn is_passphrase(&self) -> bool {
        self.stanzas.iter().any(|kind| kind == "scrypt")
    }

    /// Whether a quantum computer can't open it: a passphrase, or only post-quantum keys.
    pub fn post_quantum(&self) -> bool {
        self.is_passphrase() || self.stanzas.iter().all(|kind| kind == "mlkem768x25519")
    }

    /// Who can open it, in words: "a passphrase", "2 X25519 keys", "1 post-quantum key".
    pub fn describe(&self) -> String {
        if self.is_passphrase() {
            return "a passphrase".into();
        }
        let mut kinds: Vec<(String, usize)> = Vec::new();
        for kind in &self.stanzas {
            let name = match kind.as_str() {
                "mlkem768x25519" => "post-quantum (ML-KEM-768 + X25519)".to_owned(),
                "X25519" => "X25519".to_owned(),
                other => other.to_owned(),
            };
            match kinds.iter_mut().find(|(seen, _)| *seen == name) {
                Some((_, count)) => *count += 1,
                None => kinds.push((name, 1)),
            }
        }
        let parts: Vec<String> = kinds
            .into_iter()
            .map(|(name, n)| format!("{n} {name} {}", if n == 1 { "key" } else { "keys" }))
            .collect();
        if parts.is_empty() {
            "no recipients".into()
        } else {
            parts.join(" and ")
        }
    }
}

fn armored() -> Error {
    Error::unsupported_format(
        "ASCII-armoured age files can't be read yet; run age -d to remove the armour first",
    )
}

/// A key that opens age files: an X25519 or post-quantum identity, or a passphrase.
pub type Identity = Box<dyn age::Identity + Send + Sync>;

thread_local! {
    static IDENTITIES: RefCell<Option<Arc<Vec<Identity>>>> = const { RefCell::new(None) };
}

/// Run `run` with `identities` as the keys that open age archives on this thread.
pub fn with_identities<T>(identities: Vec<Identity>, run: impl FnOnce() -> T) -> T {
    let _scope = IdentityScope::new(identities);
    run()
}

/// Makes identities the keys that open age archives on this thread until it is dropped, when
/// the keys before come back.
pub struct IdentityScope(Option<Arc<Vec<Identity>>>);

impl IdentityScope {
    /// Use `identities` on this thread from now on.
    pub fn new(identities: Vec<Identity>) -> Self {
        Self(IDENTITIES.with(|slot| slot.replace(Some(Arc::new(identities)))))
    }
}

impl Drop for IdentityScope {
    fn drop(&mut self) {
        IDENTITIES.with(|slot| {
            slot.replace(self.0.take());
        });
    }
}

fn identities() -> Option<Arc<Vec<Identity>>> {
    IDENTITIES.with(|slot| slot.borrow().clone())
}

/// The identities in an age identity file: `AGE-SECRET-KEY-1…` and `AGE-SECRET-KEY-PQ-1…`
/// lines, with `#` comments.
pub fn parse_identities(text: impl BufRead) -> Result<Vec<Identity>> {
    let file = age::IdentityFile::from_buffer(text)
        .map_err(|error| Error::invalid_request(format!("not an age identity file: {error}")))?;
    let identities = file.into_identities().map_err(|error| {
        Error::invalid_request(format!("the identity file can't be used: {error}"))
    })?;
    if identities.is_empty() {
        return Err(Error::invalid_request(
            "the identity file holds no identities",
        ));
    }
    Ok(identities)
}

/// The identity a passphrase-encrypted archive needs.
pub fn passphrase_identity(passphrase: SecretString) -> Identity {
    Box::new(age::scrypt::Identity::new(passphrase))
}

/// What a failure to open an age file means for the user.
fn open_error(error: age::DecryptError, passphrase: bool) -> Error {
    use age::DecryptError as E;
    match error {
        E::NoMatchingKeys => Error::new(
            ErrorKind::WrongPassword,
            "none of the identities given can open this archive",
        ),
        E::DecryptionFailed | E::KeyDecryptionFailed if passphrase => {
            Error::new(ErrorKind::WrongPassword, "the passphrase is wrong")
        }
        E::KeyDecryptionFailed => Error::new(
            ErrorKind::WrongPassword,
            "an identity file is encrypted and could not be unlocked",
        ),
        E::ExcessiveWork { required, target } => Error::new(
            ErrorKind::LimitExceeded {
                limit: "passphrase work factor".into(),
            },
            format!(
                "the passphrase's work factor is 2^{required}, more than xc spends on one \
                 (2^{target}); a file made to stall the machine looks like this"
            ),
        ),
        E::InvalidMac => Error::corrupt("the age header was changed after it was written"),
        E::InvalidHeader | E::DecryptionFailed => Error::corrupt("the age header is damaged"),
        E::UnknownFormat => Error::unsupported_format("a version of age that xc can't read"),
        E::Io(error) => error.into(),
        other => Error::invalid_request(format!("age: {other}")),
    }
}

/// Decrypt the age file `input` with this thread's identities, as a stream.
pub(crate) fn decrypt<R: Read>(input: R) -> Result<StreamReader<R>> {
    let decryptor = age::Decryptor::new(input).map_err(|error| open_error(error, false))?;
    let passphrase = decryptor.is_scrypt();
    let identities = identities()
        .filter(|identities| !identities.is_empty())
        .ok_or_else(|| needs_key(passphrase))?;
    decryptor
        .decrypt(
            identities
                .iter()
                .map(|identity| identity.as_ref() as &dyn age::Identity),
        )
        .map_err(|error| open_error(error, passphrase))
}

fn needs_key(passphrase: bool) -> Error {
    let message = if passphrase {
        "the archive is encrypted with a passphrase"
    } else {
        "the archive is encrypted with age"
    };
    Error::new(ErrorKind::PasswordRequired, message)
}

/// Reads a [`Source`] from a position, for age's decryptor.
struct SourceReader {
    source: Arc<dyn Source>,
    at: u64,
}

impl Read for SourceReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.source.read_at(buf, self.at)?;
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for SourceReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(delta) => self.source.len().checked_add_signed(delta),
            SeekFrom::Current(delta) => self.at.checked_add_signed(delta),
        };
        self.at = at.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.at)
    }
}

/// The plaintext of an age file, readable at any offset. Each read decrypts and authenticates
/// the chunks it touches; the length comes from the last chunk, which is authenticated too.
pub(crate) struct AgeSource {
    reader: Mutex<StreamReader<SourceReader>>,
    len: u64,
}

impl AgeSource {
    pub(crate) fn open(source: Arc<dyn Source>) -> Result<Self> {
        let mut reader = decrypt(SourceReader { source, at: 0 })?;
        let len = reader.seek(SeekFrom::End(0))?;
        Ok(Self {
            reader: Mutex::new(reader),
            len,
        })
    }
}

impl fmt::Debug for AgeSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgeSource").field("len", &self.len).finish()
    }
}

impl Source for AgeSource {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        if offset >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let mut reader = self
            .reader
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        reader.seek(SeekFrom::Start(offset))?;
        reader.read(buf)
    }

    fn len(&self) -> u64 {
        self.len
    }
}

/// A recipient an archive can be encrypted to.
pub struct Recipient {
    key: Box<dyn age::Recipient + Send>,
    /// Whether it resists a quantum computer: ML-KEM-768 + X25519, not X25519 alone.
    pub post_quantum: bool,
}

impl Recipient {
    /// A post-quantum recipient.
    pub fn post_quantum(recipient: age::pq::Recipient) -> Self {
        Self {
            key: Box::new(recipient),
            post_quantum: true,
        }
    }
}

/// Parse one recipient: `age1pq1…` (post-quantum) or `age1…` (X25519).
pub fn parse_recipient(text: &str) -> Result<Recipient> {
    let text = text.trim();
    if let Ok(recipient) = age::pq::Recipient::from_str(text) {
        return Ok(Recipient::post_quantum(recipient));
    }
    // age deprecates X25519 for new files. Existing keys stay usable on purpose: the CLI warns
    // (PQ2.3), and a mix with post-quantum recipients is refused.
    #[allow(deprecated)]
    if let Ok(recipient) = age::x25519::Recipient::from_str(text) {
        return Ok(Recipient {
            key: Box::new(recipient),
            post_quantum: false,
        });
    }
    if text.starts_with("ssh-") {
        return Err(Error::invalid_request(
            "SSH keys can't be recipients; give an age1… or age1pq1… recipient",
        ));
    }
    let shown: String = text.chars().take(80).collect();
    Err(Error::invalid_request(format!(
        "{} is not an age recipient (age1… or age1pq1…)",
        shown.escape_debug()
    )))
}

/// The recipients in a recipients file, as `age -R` reads it: one a line, `#` comments.
pub fn parse_recipients(text: impl BufRead) -> Result<Vec<Recipient>> {
    let mut recipients = Vec::new();
    for line in text.lines() {
        let line = line?;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        recipients.push(parse_recipient(line)?);
    }
    if recipients.is_empty() {
        return Err(Error::invalid_request(
            "the recipients file holds no recipients",
        ));
    }
    Ok(recipients)
}

/// Who an archive is encrypted to.
pub enum Seal {
    /// A passphrase (age's scrypt recipient, alone in the file), with an optional work factor
    /// (log2 of scrypt's N; age's default is 18).
    Passphrase(SecretString, Option<u8>),
    /// One or more X25519 or post-quantum recipients.
    Recipients(Vec<Recipient>),
}

impl Seal {
    /// Whether whoever can open the archive needs more than a classical key: true for
    /// post-quantum recipients, and for a passphrase, which a quantum computer only halves.
    pub fn post_quantum(&self) -> bool {
        match self {
            Self::Passphrase(..) => true,
            Self::Recipients(recipients) => recipients.iter().all(|r| r.post_quantum),
        }
    }

    /// Encrypt what is written to the returned writer into `output`. Call
    /// [`StreamWriter::finish`] at the end, or the file is cut short.
    pub fn wrap<W: Write>(&self, output: W) -> Result<StreamWriter<W>> {
        let encryptor = match self {
            Self::Passphrase(passphrase, work_factor) => {
                let mut recipient = age::scrypt::Recipient::new(passphrase.clone());
                if let Some(log_n) = work_factor {
                    recipient.set_work_factor(*log_n);
                }
                age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
            }
            Self::Recipients(recipients) => age::Encryptor::with_recipients(
                recipients
                    .iter()
                    .map(|recipient| recipient.key.as_ref() as &dyn age::Recipient),
            ),
        }
        .map_err(seal_error)?;
        Ok(encryptor.wrap_output(output)?)
    }
}

fn seal_error(error: age::EncryptError) -> Error {
    use age::EncryptError as E;
    match error {
        E::IncompatibleRecipients { .. } => Error::invalid_request(
            "post-quantum and classical recipients can't share an archive: whoever breaks the \
             classical key reads it, so the post-quantum protection would be lost",
        ),
        E::MissingRecipients => Error::invalid_request("no recipients to encrypt to"),
        E::MixedRecipientAndPassphrase => {
            Error::invalid_request("a passphrase can't share an archive with recipients")
        }
        E::Io(error) => error.into(),
        other => Error::invalid_request(format!("age: {other}")),
    }
}

#[cfg(test)]
#[allow(deprecated)] // X25519 keys, which xc still reads and writes on request.
mod tests {
    use super::*;
    use age::secrecy::ExposeSecret;

    fn classical() -> Recipient {
        Recipient {
            key: Box::new(age::x25519::Identity::generate().to_public()),
            post_quantum: false,
        }
    }

    fn seal_and_open(seal: &Seal, identities: Vec<Identity>, plain: &[u8]) -> Result<Vec<u8>> {
        let mut sealed = Vec::new();
        let mut writer = seal.wrap(&mut sealed)?;
        writer.write_all(plain)?;
        writer.finish()?;
        with_identities(identities, || {
            let mut out = Vec::new();
            decrypt(&sealed[..])?.read_to_end(&mut out)?;
            Ok(out)
        })
    }

    #[test]
    fn keys_and_passphrases_open_what_they_sealed_and_nothing_else() {
        let pq = age::pq::Identity::generate();
        let seal = Seal::Recipients(vec![Recipient::post_quantum(pq.to_public())]);
        let plain = vec![7u8; 200_000];
        assert_eq!(
            seal_and_open(&seal, vec![Box::new(pq)], &plain).unwrap(),
            plain
        );
        let other = age::x25519::Identity::generate();
        let error = seal_and_open(&seal, vec![Box::new(other)], &plain).unwrap_err();
        assert_eq!(*error.kind(), ErrorKind::WrongPassword);
        let error = seal_and_open(&seal, vec![], &plain).unwrap_err();
        assert_eq!(*error.kind(), ErrorKind::PasswordRequired);

        let passphrase = SecretString::from("correct horse".to_owned());
        let seal = Seal::Passphrase(passphrase.clone(), Some(10));
        let right = passphrase_identity(passphrase.clone());
        assert_eq!(seal_and_open(&seal, vec![right], b"hi").unwrap(), b"hi");
        let wrong = passphrase_identity(SecretString::from("battery".to_owned()));
        let error = seal_and_open(&seal, vec![wrong], b"hi").unwrap_err();
        assert_eq!(*error.kind(), ErrorKind::WrongPassword, "{error}");
        assert!(!passphrase.expose_secret().is_empty());
    }

    #[test]
    fn classical_and_post_quantum_recipients_do_not_mix() {
        let seal = Seal::Recipients(vec![
            Recipient::post_quantum(age::pq::Identity::generate().to_public()),
            classical(),
        ]);
        let error = seal.wrap(Vec::new()).err().unwrap();
        assert!(error.to_string().contains("can't share"), "{error}");
    }

    #[test]
    fn the_header_names_the_recipients_without_a_key() {
        let seal = Seal::Recipients(vec![classical(), classical()]);
        let mut sealed = Vec::new();
        seal.wrap(&mut sealed).unwrap().finish().unwrap();
        let header = Header::read(&sealed[..]).unwrap().unwrap();
        assert_eq!(header.describe(), "2 X25519 keys");
        assert!(is_age(&sealed[..8]) && !is_age(b"\x28\xb5\x2f\xfd1234"));
        assert_eq!(Header::read(&b"not age\n"[..]).unwrap(), None);
    }

    #[test]
    fn a_source_reads_the_plaintext_at_any_offset() {
        #[derive(Debug)]
        struct Bytes(Vec<u8>);
        impl Source for Bytes {
            fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
                let at = (offset as usize).min(self.0.len());
                let n = buf.len().min(self.0.len() - at);
                buf[..n].copy_from_slice(&self.0[at..at + n]);
                Ok(n)
            }
            fn len(&self) -> u64 {
                self.0.len() as u64
            }
        }
        let identity = age::x25519::Identity::generate();
        let seal = Seal::Recipients(vec![Recipient {
            key: Box::new(identity.to_public()),
            post_quantum: false,
        }]);
        let plain: Vec<u8> = (0..300_000u32).map(|n| n as u8).collect();
        let mut sealed = Vec::new();
        let mut writer = seal.wrap(&mut sealed).unwrap();
        writer.write_all(&plain).unwrap();
        writer.finish().unwrap();
        with_identities(vec![Box::new(identity)], || {
            let source = AgeSource::open(Arc::new(Bytes(sealed))).unwrap();
            assert_eq!(source.len(), plain.len() as u64);
            let mut buf = [0u8; 100];
            let n = source.read_at(&mut buf, 131_000).unwrap();
            assert_eq!(&buf[..n], &plain[131_000..131_000 + n]);
            assert_eq!(source.read_at(&mut buf, plain.len() as u64).unwrap(), 0);
        });
    }
}
