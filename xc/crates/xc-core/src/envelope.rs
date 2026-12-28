//! Archives inside age (PQ1): a `.tar.zst.age` is a plain archive encrypted as one age v1 file,
//! so stock `age -d backup.tar.zst.age | tar -x --zstd` restores it without xc.
//!
//! Writing wraps the archive's output in a [`Sealer`]: nothing but ciphertext reaches the disk.
//! Reading has two ways in. A stream decrypts as it goes (`decrypt`), for extraction. A file
//! decrypts at any offset (`AgeSource`), for browsing: age authenticates each 64 KiB chunk on
//! its own, so `xc cat` of one member of a seekable `.tar.zst.age` reads and checks only the
//! chunks that hold it.
//!
//! The keys that open an archive are scoped to the calling thread ([`with_identities`]), like
//! archive passwords, and never serialized.
//!
//! # Example
//!
//! ```
//! use std::io::{Read, Write};
//! use xc_core::envelope::{Seal, Unsealer, generate_identity, parse_identities, parse_recipients};
//! use xc_core::envelope::ExposeSecret;
//!
//! # fn main() -> xc_core::Result<()> {
//! // The identity is the secret: keep it in a file that only its owner reads.
//! let (identity, recipient) = generate_identity(false);
//! let recipients = parse_recipients(recipient.text.as_bytes())?;
//! let mut sealer = Seal::Recipients(recipients).wrap(Vec::new())?;
//! sealer.write_all(b"contents")?;
//! let sealed = sealer.finish()?;
//!
//! let keys = Unsealer::new(parse_identities(identity.expose_secret().as_bytes())?);
//! let mut contents = String::new();
//! keys.stream(&sealed[..])?.read_to_string(&mut contents)?;
//! assert_eq!(contents, "contents");
//! # Ok(())
//! # }
//! ```

mod keep;
mod padding;
mod payload;
mod plugin;
mod rekey;
mod scratch;
mod unsealer;
mod write;

#[doc(hidden)]
pub use keep::{Kept, Readers, keep};
pub(crate) use padding::zeros;
#[doc(hidden)]
pub use padding::{can_pad, pad, padded_size};
pub use payload::Sealer;
pub use plugin::{PluginKey, PluginPrompts, PluginScope};
#[doc(hidden)]
pub use rekey::{Change, Rekeyed, reseal, rewrap};
pub(crate) use scratch::Scratch;
// A `Seal` takes a passphrase as age does.
pub use age::secrecy::{ExposeSecret, SecretString};
pub use unsealer::{Unsealed, UnsealedFile, Unsealer};
#[doc(hidden)]
pub use write::{Encode, write_archive};

use crate::browse::Source;
use crate::error::{Error, ErrorKind, Result};
use crate::manifest::DigestKey;
use age::armor::{ArmoredReader, ArmoredWriter};
use age_core::format::{FileKey, Stanza};
use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::str::FromStr;
use std::sync::{Arc, Mutex, OnceLock};
use zeroize::Zeroizing;

/// The first line of a binary age v1 file.
pub const MAGIC: &[u8] = b"age-encryption.org/v1\n";

/// The first line of an ASCII-armoured age file.
const ARMOR: &[u8] = b"-----BEGIN AGE ENCRYPTED FILE-----";

/// The longest header xc reads: a header with hundreds of recipients is a few dozen KiB.
const MAX_HEADER: u64 = 1 << 20;

/// Whether `prefix`, the first bytes of a file (eight are enough), starts an age file.
///
/// # Example
///
/// ```
/// use xc_core::envelope::{MAGIC, is_age};
///
/// assert!(is_age(MAGIC));
/// assert!(!is_age(b"PK\x03\x04 and the rest"));
/// ```
pub fn is_age(prefix: &[u8]) -> bool {
    let len = prefix.len().min(MAGIC.len());
    len >= 8
        && (prefix[..len] == MAGIC[..len] || prefix.starts_with(&ARMOR[..len.min(ARMOR.len())]))
}

#[doc(hidden)]
/// The most ASCII armour xc writes. It is for mail and paste, and a third larger than the file.
pub const MAX_ARMORED: u64 = 16 << 20;

/// A kind of public key an archive can be encrypted to. Everything xc knows about one is here:
/// another kind, or another library for one, changes [`KINDS`] and nothing else (PQ2.4).
struct Kind {
    /// The stanza's type in an age header.
    stanza: &'static str,
    /// Its name for people.
    name: &'static str,
    /// Whether it resists a quantum computer.
    post_quantum: bool,
    parse: fn(&str) -> Option<Box<dyn age::Recipient + Send + Sync>>,
}

const KINDS: [Kind; 2] = [
    Kind {
        stanza: "mlkem768x25519",
        name: "post-quantum (ML-KEM-768 + X25519)",
        post_quantum: true,
        parse: |text| Some(Box::new(age::pq::Recipient::from_str(text).ok()?)),
    },
    Kind {
        stanza: "X25519",
        name: "X25519",
        post_quantum: false,
        // age deprecates X25519 for new files. Existing keys stay usable on purpose: the CLI
        // warns (PQ2.3), and a mix with post-quantum recipients is refused.
        #[allow(deprecated)]
        parse: |text| Some(Box::new(age::x25519::Recipient::from_str(text).ok()?)),
    },
];

/// What an age header says without the key: the type of each recipient stanza.
///
/// # Example
///
/// ```
/// use xc_core::envelope::{Header, Seal, SecretString, generate_identity};
///
/// # fn main() -> xc_core::Result<()> {
/// let (_, recipient) = generate_identity(false);
/// let sealed = Seal::Recipients(vec![recipient]).wrap(Vec::new())?.finish()?;
/// let header = Header::read(&sealed[..])?.expect("an age file");
/// assert_eq!(header.describe(), "1 post-quantum (ML-KEM-768 + X25519) key");
/// assert!(header.post_quantum() && !header.is_passphrase());
///
/// // Which question to ask the user.
/// let passphrase = Seal::Passphrase(SecretString::from("correct horse".to_owned()), Some(10));
/// let sealed = passphrase.wrap(Vec::new())?.finish()?;
/// assert!(Header::read(&sealed[..])?.unwrap().is_passphrase());
/// assert!(Header::read(&b"not an age file"[..])?.is_none());
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// Each stanza's type, as written: `X25519`, `mlkem768x25519`, `scrypt`, or another.
    pub stanzas: Vec<String>,
}

impl Header {
    /// Read the header at the start of `input`; None when it is not an age file.
    pub fn read(input: impl Read) -> Result<Option<Self>> {
        let mut input = BufReader::new(input.take(MAX_HEADER));
        if !is_age(input.fill_buf()?) {
            return Ok(None);
        }
        let mut input = ArmoredReader::new(input);
        let mut line = Vec::new();
        input
            .read_until(b'\n', &mut line)
            .map_err(|error| damaged_armor(error, "reading the age header"))?;
        if line != MAGIC {
            return Ok(None);
        }
        let mut stanzas = Vec::new();
        loop {
            line.clear();
            let read = input
                .read_until(b'\n', &mut line)
                .map_err(|error| damaged_armor(error, "reading the age header"))?;
            if read == 0 {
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
        self.is_passphrase()
            || self.stanzas.iter().all(|stanza| {
                KINDS
                    .iter()
                    .any(|kind| kind.stanza == stanza && kind.post_quantum)
            })
    }

    /// Who can open it, in words: "a passphrase", "2 X25519 keys",
    /// "1 post-quantum (ML-KEM-768 + X25519) key".
    pub fn describe(&self) -> String {
        if self.is_passphrase() {
            return "a passphrase".into();
        }
        let mut kinds: Vec<(String, usize)> = Vec::new();
        for stanza in &self.stanzas {
            let name = KINDS
                .iter()
                .find(|kind| kind.stanza == stanza)
                .map_or(stanza.as_str(), |kind| kind.name)
                .to_owned();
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

/// An error reading age input, which is corruption when the armour itself is malformed.
fn damaged_armor(error: io::Error, doing: &'static str) -> Error {
    match error.kind() {
        io::ErrorKind::InvalidData => {
            Error::corrupt(format!("the age file's ASCII armour is damaged: {error}"))
        }
        _ => Error::from(error).context(doing),
    }
}

/// An age file as its decryptor reads it: any ASCII armour removed, a plain file as it is.
type Unarmored<R> = ArmoredReader<BufReader<R>>;

/// The plaintext of an age file, as it decrypts.
pub(crate) type Plain<R> = payload::Opener<Unarmored<R>>;

/// A key that opens age files: an X25519 or post-quantum identity, or a passphrase.
pub type Identity = Box<dyn age::Identity + Send + Sync>;

thread_local! {
    static IDENTITIES: RefCell<Option<Arc<Keys>>> = const { RefCell::new(None) };
}

/// The keys in use, with the header that they opened last and the key in it: scrypt takes a second,
/// and an archive may be opened again for its manifest.
struct Keys {
    identities: Vec<Identity>,
    last: Mutex<Option<(Vec<Stanza>, FileKey)>>,
}

impl Keys {
    fn new(identities: Vec<Identity>) -> Self {
        Self {
            identities,
            last: Mutex::default(),
        }
    }
}

/// Run `run` with `identities` as the keys that open age archives on this thread.
///
/// # Example
///
/// ```
/// use xc_core::browse::ArchiveIndex;
/// use xc_core::envelope::{ExposeSecret, Seal, generate_identity, parse_identities, with_identities};
/// use xc_core::stream::tar::TarWriter;
///
/// # fn main() -> xc_core::Result<()> {
/// let folder = tempfile::tempdir()?;
/// let path = folder.path().join("secret.tar.age");
/// let (identity, recipient) = generate_identity(false);
/// let file = Seal::Recipients(vec![recipient]).wrap(std::fs::File::create(&path)?)?;
/// let mut tar = TarWriter::new(file);
/// tar.append_bytes("a.txt", b"text")?;
/// tar.finish()?.finish()?;
///
/// let keys = parse_identities(identity.expose_secret().as_bytes())?;
/// let index = with_identities(keys, || ArchiveIndex::open(&path))?;
/// assert_eq!(index.len(), 1);
/// # Ok(())
/// # }
/// ```
pub fn with_identities<T>(identities: Vec<Identity>, run: impl FnOnce() -> T) -> T {
    let _scope = IdentityScope::new(identities);
    run()
}

/// Makes identities the keys that open age archives on this thread until it is dropped, when
/// the keys before come back.
///
/// # Example
///
/// ```
/// use xc_core::envelope::{IdentityScope, SecretString, passphrase_identity};
///
/// let identity = passphrase_identity(SecretString::from("correct horse".to_owned()));
/// let scope = IdentityScope::new(vec![identity]);
/// // Jobs that run on this thread open archives with that passphrase, until:
/// drop(scope);
/// ```
pub struct IdentityScope(Option<Arc<Keys>>);

impl IdentityScope {
    /// Use `identities` on this thread from now on.
    pub fn new(identities: Vec<Identity>) -> Self {
        Self::enter(Arc::new(Keys::new(identities)))
    }

    fn enter(keys: Arc<Keys>) -> Self {
        Self(IDENTITIES.with(|slot| slot.replace(Some(keys))))
    }
}

impl Drop for IdentityScope {
    fn drop(&mut self) {
        IDENTITIES.with(|slot| {
            slot.replace(self.0.take());
        });
    }
}

fn identities() -> Option<Arc<Keys>> {
    IDENTITIES.with(|slot| slot.borrow().clone())
}

/// The keys of one thread, for a job that it starts on another.
pub(crate) struct Inherited(Option<Arc<Keys>>);

impl Inherited {
    /// This thread's keys. Without any, `password` is the passphrase of the archives.
    pub(crate) fn new(password: Option<&crate::questions::Secret>) -> Self {
        Self(identities().or_else(|| {
            let passphrase = std::str::from_utf8(password?.expose()).ok()?;
            let passphrase = SecretString::from(passphrase.to_owned());
            Some(Arc::new(Keys::new(vec![passphrase_identity(passphrase)])))
        }))
    }

    /// Use them on this thread.
    pub(crate) fn scope<T>(self, run: impl FnOnce() -> T) -> T {
        let _scope = self.0.map(IdentityScope::enter);
        run()
    }
}

#[doc(hidden)]
/// A key that has to be unlocked, or read, before it opens anything.
pub trait LockedKey: Send + Sync {
    /// The key's public half when it is known, so that a key that can't fit is not asked for.
    fn recipient(&self) -> Option<&Recipient>;

    /// Its identities. With `ask` false, None when that would take asking a person.
    fn unlock(&self, ask: bool) -> Result<Option<Vec<Identity>>>;
}

#[doc(hidden)]
/// One identity made of `keys`, each unlocked at most once and only when an archive may need it:
/// first those that nobody has to be asked for, then the others in turn.
pub fn locked_identity(keys: Vec<Box<dyn LockedKey>>) -> Identity {
    Box::new(Locked(
        keys.into_iter()
            .map(|key| Slot {
                key,
                unlocked: OnceLock::new(),
            })
            .collect(),
    ))
}

struct Slot {
    key: Box<dyn LockedKey>,
    unlocked: OnceLock<Vec<Identity>>,
}

struct Locked(Vec<Slot>);

type Unwrapped = std::result::Result<FileKey, age::DecryptError>;

impl age::Identity for Locked {
    fn unwrap_stanza(&self, stanza: &Stanza) -> Option<Unwrapped> {
        self.unwrap_stanzas(std::slice::from_ref(stanza))
    }

    fn unwrap_stanzas(&self, stanzas: &[Stanza]) -> Option<Unwrapped> {
        // A passphrase is no one's key.
        if stanzas.iter().any(|stanza| stanza.tag == "scrypt") {
            return None;
        }
        for ask in [false, true] {
            for Slot { key, unlocked } in &self.0 {
                let fits = key
                    .recipient()
                    .and_then(|key| key.stanza)
                    .is_none_or(|kind| stanzas.iter().any(|stanza| stanza.tag == kind));
                // The first round has tried every key that is unlocked.
                if !fits || ask && unlocked.get().is_some() {
                    continue;
                }
                let identities = match unlocked.get() {
                    Some(identities) => identities,
                    None => match key.unlock(ask) {
                        Ok(Some(identities)) => unlocked.get_or_init(|| identities),
                        Ok(None) => continue,
                        Err(error) => return Some(Err(io::Error::other(error).into())),
                    },
                };
                let opened = identities
                    .iter()
                    .find_map(|identity| identity.unwrap_stanzas(stanzas));
                if opened.is_some() {
                    return opened;
                }
            }
        }
        None
    }
}

#[doc(hidden)]
/// Check that this thread's identities open the age file `input`, reading no more than its
/// header. Unlocking a key can ask for a passphrase, which is best done before any progress shows.
pub fn check_identities(input: impl Read) -> Result<()> {
    decrypt(input).map(|_| ())
}

/// An identity file larger than this is something else.
const MAX_IDENTITIES: u64 = 1 << 24;

/// The identities in an age identity file: `AGE-SECRET-KEY-1…` and `AGE-SECRET-KEY-PQ-1…`
/// lines, with `#` comments. In a [`PluginScope`] also `AGE-PLUGIN-NAME-1…` lines, for keys that the
/// program `age-plugin-NAME` holds.
pub fn parse_identities(text: impl BufRead) -> Result<Vec<Identity>> {
    let mut identities: Vec<Identity> = Vec::new();
    let mut text = text.take(MAX_IDENTITIES);
    let mut line = Zeroizing::new(String::new());
    for number in 1.. {
        line.clear();
        // No message repeats the text, which may be a key with a typing mistake.
        let bad = || {
            Error::invalid_request(format!(
                "not an age identity file: line {number} is no identity"
            ))
        };
        match text.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::InvalidData => return Err(bad()),
            Err(error) => return Err(error.into()),
        }
        let key = line.trim();
        if key.is_empty() || key.starts_with('#') {
            continue;
        }
        #[allow(deprecated)] // See KINDS.
        let classic = age::x25519::Identity::from_str(key);
        identities.push(if let Ok(identity) = age::pq::Identity::from_str(key) {
            Box::new(identity)
        } else if let Ok(identity) = classic {
            Box::new(identity)
        } else {
            plugin::identity(key)?.ok_or_else(bad)?
        });
    }
    if identities.is_empty() {
        return Err(Error::invalid_request(
            "the identity file holds no identities",
        ));
    }
    Ok(identities)
}

/// The identity a passphrase-encrypted archive needs.
///
/// # Example
///
/// ```
/// use std::io::{Read, Write};
/// use xc_core::envelope::{Seal, SecretString, Unsealer, passphrase_identity};
///
/// # fn main() -> xc_core::Result<()> {
/// let passphrase = SecretString::from("correct horse battery staple".to_owned());
/// // The low work factor is only for a quick example. `None` takes a good one.
/// let mut sealer = Seal::Passphrase(passphrase.clone(), Some(10)).wrap(Vec::new())?;
/// sealer.write_all(b"contents")?;
/// let sealed = sealer.finish()?;
///
/// let mut contents = Vec::new();
/// let keys = Unsealer::new(vec![passphrase_identity(passphrase)]);
/// keys.stream(&sealed[..])?.read_to_end(&mut contents)?;
/// assert_eq!(contents, b"contents");
/// # Ok(())
/// # }
/// ```
pub fn passphrase_identity(passphrase: SecretString) -> Identity {
    let mut identity = age::scrypt::Identity::new(passphrase);
    // The crate's own limit comes from timing this machine, so a busy one would refuse a file it
    // made itself a moment ago.
    identity.set_max_work_factor(MAX_WORK_FACTOR);
    Box::new(identity)
}

#[doc(hidden)]
/// The most work a passphrase may cost to try, as log2 of scrypt's N: Go age's limit. It takes
/// 4 GiB of memory; more is a file made to stall the machine.
pub const MAX_WORK_FACTOR: u8 = 22;

#[doc(hidden)]
/// Decrypt the start of the passphrase-protected `input`, an identity file: at most `limit` bytes.
pub fn decrypt_protected(input: &[u8], passphrase: SecretString, limit: usize) -> Result<Vec<u8>> {
    let identities = vec![passphrase_identity(passphrase)];
    let mut plain = Vec::with_capacity(limit);
    with_identities(identities, || decrypt(input))?
        .take(limit as u64)
        .read_to_end(&mut plain)?;
    Ok(plain)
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
        // A key that could not be unlocked says so in its own words.
        E::Io(error) => match error.downcast::<Error>() {
            Ok(error) => error,
            Err(error) => damaged_armor(error, "reading the age file"),
        },
        other => Error::invalid_request(format!("age: {other}")),
    }
}

/// Decrypt the age file `input` with this thread's identities, as a stream.
pub(crate) fn decrypt<R: Read>(input: R) -> Result<Plain<R>> {
    let mut input = ArmoredReader::new(input);
    let key = unlock(&mut input)?.key();
    Ok(payload::Opener::new(key, input))
}

/// What a header holds for who can open it.
struct Opened {
    file_key: FileKey,
    stanzas: Vec<Stanza>,
    salt: [u8; payload::SALT],
    /// Where the chunks start, after the salt.
    start: u64,
}

impl Opened {
    fn key(&self) -> payload::Key {
        payload::Key::new(&self.file_key, &self.salt)
    }

    fn digest_key(&self) -> DigestKey {
        DigestKey::derive(self.file_key.expose_secret())
    }
}

/// Read the header with this thread's identities.
fn unlock(input: &mut impl BufRead) -> Result<Opened> {
    let mut input = Tail {
        input,
        read: 0,
        tail: [0; payload::SALT],
    };
    let decryptor =
        age::Decryptor::new_buffered(&mut input).map_err(|error| open_error(error, false))?;
    let passphrase = decryptor.is_scrypt();
    let keys = identities()
        .filter(|keys| !keys.identities.is_empty())
        .ok_or_else(|| needs_key(passphrase))?;
    let kept = RefCell::new(None);
    let look = Look {
        stanzas: RefCell::default(),
        keys: &keys,
        kept: &kept,
    };
    let keepers: Vec<Keep<'_, dyn age::Identity>> = keys
        .identities
        .iter()
        .map(|identity| Keep {
            inner: identity.as_ref() as &dyn age::Identity,
            kept: &kept,
        })
        .collect();
    // This also checks the header against the key.
    decryptor
        .decrypt(
            std::iter::once(&look as &dyn age::Identity)
                .chain(keepers.iter().map(|keeper| keeper as &dyn age::Identity)),
        )
        .map_err(|error| open_error(error, passphrase))?;
    let file_key = kept.take().expect("an identity gave the key");
    let stanzas = look.stanzas.take();
    *lock(&keys.last) = Some((copy_stanzas(&stanzas), copy_key(&file_key)));
    Ok(Opened {
        file_key,
        stanzas,
        salt: input.tail,
        start: input.read,
    })
}

/// An identity that remembers the header's stanzas, which the `age` crate shows to nothing else. It
/// opens only the header that was opened last.
struct Look<'a> {
    stanzas: RefCell<Vec<Stanza>>,
    keys: &'a Keys,
    kept: &'a RefCell<Option<FileKey>>,
}

impl age::Identity for Look<'_> {
    fn unwrap_stanza(&self, _: &Stanza) -> Option<Unwrapped> {
        None
    }

    fn unwrap_stanzas(&self, stanzas: &[Stanza]) -> Option<Unwrapped> {
        self.stanzas.replace(copy_stanzas(stanzas));
        let last = lock(&self.keys.last);
        let (_, key) = last.as_ref().filter(|(last, _)| {
            last.iter()
                .map(|stanza| (&stanza.tag, &stanza.args, &stanza.body))
                .eq(stanzas
                    .iter()
                    .map(|stanza| (&stanza.tag, &stanza.args, &stanza.body)))
        })?;
        self.kept.replace(Some(copy_key(key)));
        Some(Ok(copy_key(key)))
    }
}

fn copy_stanzas(stanzas: &[Stanza]) -> Vec<Stanza> {
    stanzas
        .iter()
        .map(|stanza| Stanza {
            tag: stanza.tag.clone(),
            args: stanza.args.clone(),
            body: stanza.body.clone(),
        })
        .collect()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The key of one file, which opens it whoever it is encrypted to.
struct FileIdentity(FileKey);

impl age::Identity for FileIdentity {
    fn unwrap_stanza(&self, _: &Stanza) -> Option<Unwrapped> {
        Some(Ok(copy_key(&self.0)))
    }
}

#[doc(hidden)]
/// The key of a file that was just written.
pub struct KnownKey(FileKey);

impl KnownKey {
    /// An identity that opens this one file.
    pub fn identity(&self) -> Identity {
        Box::new(FileIdentity(copy_key(&self.0)))
    }

    /// The key for digests in the manifest inside.
    pub fn digest_key(&self) -> DigestKey {
        DigestKey::derive(self.0.expose_secret())
    }
}

fn copy_key(key: &FileKey) -> FileKey {
    FileKey::init_with_mut(|copy| copy.copy_from_slice(key.expose_secret()))
}

/// Remembers the last bytes that were read, and how many there were.
struct Tail<'a, R> {
    input: &'a mut R,
    read: u64,
    tail: [u8; payload::SALT],
}

impl<R: BufRead> Read for Tail<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut available = self.fill_buf()?;
        let count = available.read(buf)?;
        self.consume(count);
        Ok(count)
    }
}

impl<R: BufRead> BufRead for Tail<'_, R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.input.fill_buf()
    }

    fn consume(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        // What was filled is still there until it is consumed.
        if let Ok(filled) = self.input.fill_buf() {
            let new = &filled[count.saturating_sub(self.tail.len())..count];
            self.tail.rotate_left(new.len());
            let start = self.tail.len() - new.len();
            self.tail[start..].copy_from_slice(new);
        }
        self.read += count as u64;
        self.input.consume(count);
    }
}

/// Keeps the file key that passes through an identity or a recipient: the `age` crate has no other
/// way to get it, and [`payload`] needs it.
struct Keep<'a, T: ?Sized> {
    inner: &'a T,
    kept: &'a RefCell<Option<FileKey>>,
}

impl<T: ?Sized> Keep<'_, T> {
    fn keep(&self, key: &FileKey) {
        self.kept.replace(Some(copy_key(key)));
    }
}

impl age::Identity for Keep<'_, dyn age::Identity + '_> {
    fn unwrap_stanza(&self, stanza: &Stanza) -> Option<Unwrapped> {
        self.unwrap_stanzas(std::slice::from_ref(stanza))
    }

    fn unwrap_stanzas(&self, stanzas: &[Stanza]) -> Option<Unwrapped> {
        let unwrapped = self.inner.unwrap_stanzas(stanzas);
        if let Some(Ok(key)) = &unwrapped {
            self.keep(key);
        }
        unwrapped
    }
}

impl age::Recipient for Keep<'_, dyn age::Recipient + '_> {
    fn wrap_file_key(
        &self,
        key: &FileKey,
    ) -> std::result::Result<(Vec<Stanza>, HashSet<String>), age::EncryptError> {
        self.keep(key);
        self.inner.wrap_file_key(key)
    }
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

/// An age file without its ASCII armour.
struct Armored {
    reader: Mutex<Unarmored<SourceReader>>,
    len: u64,
}

impl fmt::Debug for Armored {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Armored").field("len", &self.len).finish()
    }
}

impl Source for Armored {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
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

/// The plaintext of an age file, readable at any offset.
pub(crate) struct AgeSource(payload::Chunks);

impl AgeSource {
    pub(crate) fn open(source: Arc<dyn Source>) -> Result<Self> {
        Unlocked::open(source)?.seekable()
    }
}

/// An age file that one of this thread's identities opened.
pub(crate) struct Unlocked {
    /// The file, without armour.
    source: Arc<dyn Source>,
    /// Where the chunks start.
    start: u64,
    key: payload::Key,
    digest_key: DigestKey,
}

impl Unlocked {
    pub(crate) fn open(source: Arc<dyn Source>) -> Result<Self> {
        Ok(Self::open_header(source)?.0)
    }

    fn open_header(source: Arc<dyn Source>) -> Result<(Self, Opened)> {
        let mut magic = [0; 8];
        let count = source.read_at(&mut magic, 0)?;
        let mut reader = ArmoredReader::new(SourceReader {
            source: Arc::clone(&source),
            at: 0,
        });
        let opened = unlock(&mut reader)?;
        let source = if MAGIC.starts_with(&magic[..count]) {
            source
        } else {
            let len = reader.seek(SeekFrom::End(0))?;
            Arc::new(Armored {
                reader: Mutex::new(reader),
                len,
            })
        };
        let unlocked = Self {
            source,
            start: opened.start,
            key: opened.key(),
            digest_key: opened.digest_key(),
        };
        Ok((unlocked, opened))
    }

    /// The key for digests in the manifest inside.
    pub(crate) fn digest_key(&self) -> DigestKey {
        self.digest_key.clone()
    }

    /// The plaintext from its start, as far as the file is whole.
    pub(crate) fn stream(&self) -> payload::Opener<impl Read + use<>> {
        let input = SourceReader {
            source: Arc::clone(&self.source),
            at: self.start,
        };
        payload::Opener::new(self.key.clone(), input)
    }

    /// The plaintext at any offset. The end of the file has to be there.
    pub(crate) fn seekable(self) -> Result<AgeSource> {
        Ok(AgeSource(payload::Chunks::new(
            self.source,
            self.start,
            self.key,
        )?))
    }
}

impl fmt::Debug for AgeSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AgeSource")
            .field("len", &self.len())
            .finish()
    }
}

impl Source for AgeSource {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        self.0.read_at(buf, offset)
    }

    fn len(&self) -> u64 {
        self.0.len()
    }
}

/// A recipient an archive can be encrypted to.
///
/// # Example
///
/// ```
/// use xc_core::envelope::{ExposeSecret, Header, Seal};
/// use xc_core::envelope::{generate_identity, identity_recipient, parse_recipient};
///
/// # fn main() -> xc_core::Result<()> {
/// let (identity, recipient) = generate_identity(true);
/// assert_eq!(identity_recipient(identity.expose_secret())?.text, recipient.text);
/// let same = parse_recipient(&recipient.text)?;
/// assert!(!same.post_quantum);
/// // What two people read to each other.
/// assert_eq!(same.fingerprint(), recipient.fingerprint());
///
/// let sealed = Seal::Recipients(vec![recipient]).wrap(Vec::new())?.finish()?;
/// let header = Header::read(&sealed[..])?.unwrap();
/// assert!(same.may_open(&header));
/// // The other kind of key can't fit.
/// let (_, other) = generate_identity(false);
/// assert!(!other.may_open(&header));
/// # Ok(())
/// # }
/// ```
pub struct Recipient {
    key: Box<dyn age::Recipient + Send + Sync>,
    /// The type of its stanza in a header. A plugin chooses its own.
    stanza: Option<&'static str>,
    /// The key as text: `age1pq1…` or `age1…`.
    pub text: String,
    /// Whether it resists a quantum computer: ML-KEM-768 + X25519, not X25519 alone.
    pub post_quantum: bool,
    /// The age plugin that encrypts to it: `yubikey` for `age-plugin-yubikey`.
    pub plugin: Option<String>,
}

impl Recipient {
    /// Whether a file with `header` may be encrypted to this key: it has a stanza of its kind.
    pub fn may_open(&self, header: &Header) -> bool {
        self.stanza
            .is_none_or(|kind| header.stanzas.iter().any(|stanza| stanza == kind))
    }

    /// A short name for the key, to compare with what its owner reads out.
    pub fn fingerprint(&self) -> String {
        fingerprint(std::slice::from_ref(&self.text))
    }
}

#[doc(hidden)]
/// `xc:` and the first 16 hex digits of the SHA-256 of `recipients`, sorted, one a line.
pub fn fingerprint(recipients: &[String]) -> String {
    use sha2::Digest;
    let mut lines: Vec<&str> = recipients.iter().map(String::as_str).collect();
    lines.sort_unstable();
    let mut hash = sha2::Sha256::new();
    for line in lines {
        hash.update(line.as_bytes());
        hash.update(b"\n");
    }
    let digits: Vec<String> = hash.finalize()[..8]
        .chunks(2)
        .map(|pair| format!("{:02x}{:02x}", pair[0], pair[1]))
        .collect();
    format!("xc:{}", digits.join("-"))
}

/// A new identity, as the text of an age identity file's line, and its recipient. It is
/// post-quantum unless `classic` asks for X25519.
pub fn generate_identity(classic: bool) -> (SecretString, Recipient) {
    use age::secrecy::ExposeSecret;
    let (secret, public) = if classic {
        #[allow(deprecated)]
        let identity = age::x25519::Identity::generate();
        (identity.to_string(), identity.to_public().to_string())
    } else {
        let identity = age::pq::Identity::generate();
        (identity.to_string(), identity.to_public().to_string())
    };
    let secret = SecretString::from(secret.expose_secret().to_owned());
    let recipient = parse_recipient(&public).expect("a new key's recipient");
    (secret, recipient)
}

/// The recipient of an identity's text.
pub fn identity_recipient(identity: &str) -> Result<Recipient> {
    let text = identity.trim();
    if let Ok(identity) = age::pq::Identity::from_str(text) {
        return parse_recipient(&identity.to_public().to_string());
    }
    #[allow(deprecated)]
    if let Ok(identity) = age::x25519::Identity::from_str(text) {
        return parse_recipient(&identity.to_public().to_string());
    }
    // Never quote it: it may be a key with a typing mistake.
    Err(Error::invalid_request("not an age identity"))
}

/// Parse one recipient: `age1pq1…` (post-quantum), `age1…` (X25519), or `age1NAME1…`, for which the
/// program `age-plugin-NAME` encrypts, in a [`PluginScope`].
pub fn parse_recipient(text: &str) -> Result<Recipient> {
    let text = text.trim();
    for kind in &KINDS {
        if let Some(key) = (kind.parse)(text) {
            return Ok(Recipient {
                key,
                text: text.to_owned(),
                post_quantum: kind.post_quantum,
                stanza: Some(kind.stanza),
                plugin: None,
            });
        }
    }
    if let Some(recipient) = plugin::recipient(text)? {
        return Ok(recipient);
    }
    if text.starts_with("ssh-") {
        return Err(Error::invalid_request(
            "SSH keys can't be recipients; give an age1… or age1pq1… recipient",
        ));
    }
    // The secret half, pasted by mistake, must not be repeated in a message or a log.
    if text.to_ascii_uppercase().contains("SECRET-KEY") {
        return Err(Error::invalid_request(
            "that is a private key (an age identity), which stays with its owner; encrypt to its \
             public half, which xc key show or age-keygen -y prints",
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
    #[doc(hidden)]
    /// Whoever can open a file that is there. See `keep`.
    Same(Readers),
}

impl Seal {
    /// Whether whoever can open the archive needs more than a classical key: true for
    /// post-quantum recipients, and for a passphrase, which a quantum computer only halves.
    pub fn post_quantum(&self) -> bool {
        match self {
            Self::Passphrase(..) => true,
            Self::Recipients(recipients) => recipients.iter().all(|r| r.post_quantum),
            Self::Same(readers) => readers.post_quantum(),
        }
    }

    /// Encrypt what is written to the returned writer into `output`. Call [`Sealer::finish`] at
    /// the end, or the file is cut short.
    pub fn wrap<W: Write>(&self, output: W) -> Result<Sealer<W>> {
        Ok(self.wrap_known(output)?.0)
    }

    #[doc(hidden)]
    /// Like [`wrap`](Self::wrap), and return the key of this one file, to check it with.
    pub fn wrap_known<W: Write>(&self, mut output: W) -> Result<(Sealer<W>, KnownKey)> {
        let (header, file_key) = self.header()?;
        output.write_all(&header)?;
        let salt = &header[header.len() - payload::SALT..];
        let sealer = Sealer::new(payload::Key::new(&file_key, salt), output);
        Ok((sealer, KnownKey(file_key)))
    }

    /// A new header, with the salt after it, and the key that it holds.
    fn header(&self) -> Result<(Vec<u8>, FileKey)> {
        let kept = RefCell::new(None);
        let keep = |inner| Keep { inner, kept: &kept };
        let encryptor = match self {
            Self::Same(readers) => return readers.header(),
            Self::Passphrase(passphrase, work_factor) => {
                let mut recipient = age::scrypt::Recipient::new(passphrase.clone());
                if let Some(log_n) = work_factor {
                    recipient.set_work_factor(*log_n);
                }
                let keeper = keep(&recipient as &dyn age::Recipient);
                age::Encryptor::with_recipients(std::iter::once(&keeper as &dyn age::Recipient))
            }
            Self::Recipients(recipients) => {
                let keepers: Vec<_> = recipients
                    .iter()
                    .map(|recipient| keep(recipient.key.as_ref() as &dyn age::Recipient))
                    .collect();
                age::Encryptor::with_recipients(
                    keepers.iter().map(|keeper| keeper as &dyn age::Recipient),
                )
            }
        }
        .map_err(seal_error)?;
        let mut header = Vec::new();
        // The chunks would come next, from a writer that is not used.
        encryptor.wrap_output(&mut header)?;
        let file_key = kept.take().expect("a recipient was given the key");
        Ok((header, file_key))
    }
}

#[doc(hidden)]
/// Wrap what is written to the returned writer in ASCII armour. Call its `finish` at the end.
/// More than [`MAX_ARMORED`] of age file is refused.
pub fn armor<W: Write>(output: W) -> Result<Armor<W>> {
    Ok(Armor {
        output: ArmoredWriter::wrap_output(output, age::armor::Format::AsciiArmor)?,
        left: MAX_ARMORED,
    })
}

#[doc(hidden)]
/// Writes ASCII armour, up to a limit.
pub struct Armor<W: Write> {
    output: ArmoredWriter<W>,
    left: u64,
}

impl<W: Write> Armor<W> {
    /// Write the armour's last line.
    pub fn finish(self) -> io::Result<W> {
        self.output.finish()
    }
}

impl<W: Write> Write for Armor<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() as u64 > self.left {
            return Err(io::Error::other(Error::invalid_request(
                "ASCII armour is for archives up to 16 MiB; leave out --armor for a larger one",
            )));
        }
        let n = self.output.write(buf)?;
        self.left -= n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

fn mixed() -> Error {
    Error::invalid_request(
        "post-quantum and classical recipients can't share an archive: whoever breaks the \
         classical key reads it, so the post-quantum protection would be lost",
    )
}

fn seal_error(error: age::EncryptError) -> Error {
    use age::EncryptError as E;
    match error {
        E::IncompatibleRecipients { .. } => mixed(),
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
        generate_identity(true).1
    }

    fn post_quantum(identity: &age::pq::Identity) -> Recipient {
        parse_recipient(&identity.to_public().to_string()).unwrap()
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
        let seal = Seal::Recipients(vec![post_quantum(&pq)]);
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

    #[derive(Debug)]
    pub(super) struct Bytes(pub(super) Vec<u8>);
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

    /// The age specification's test vectors (tests/fixtures/age): each file opens, or fails, as it
    /// says, read as a stream and at any offset.
    #[test]
    fn the_age_test_vectors_open_or_fail_as_they_say() {
        use sha2::Digest;
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/age");
        let mut seen = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            if name.contains('.') {
                continue; // The README and the licence.
            }
            seen += 1;
            let bytes = std::fs::read(&path).unwrap();
            let blank = bytes.windows(2).position(|two| two == b"\n\n").unwrap();
            let (mut expect, mut payload, mut compressed) = ("", "", false);
            let mut identities: Vec<Identity> = Vec::new();
            for line in std::str::from_utf8(&bytes[..blank]).unwrap().lines() {
                match line.split_once(": ").unwrap() {
                    ("expect", value) => expect = value,
                    ("payload", value) => payload = value,
                    ("compressed", _) => compressed = true,
                    ("identity", value) => {
                        identities.extend(parse_identities(value.as_bytes()).unwrap());
                    }
                    ("passphrase", value) => {
                        // One vector asks for 2^23, past the limit.
                        identities.push(passphrase_identity(value.to_owned().into()));
                    }
                    _ => {}
                }
            }
            let mut file = bytes[blank + 2..].to_vec();
            if compressed {
                let mut plain = Vec::new();
                flate2::read::ZlibDecoder::new(&file[..])
                    .read_to_end(&mut plain)
                    .unwrap();
                file = plain;
            }
            let hash = |plain: &[u8]| format!("{:x}", sha2::Sha256::digest(plain));
            let mut plain = Vec::new();
            let mut opened = false;
            let (stream, at_offsets) = with_identities(identities, || {
                let stream = decrypt(&file[..]).and_then(|mut reader| {
                    opened = true;
                    reader.read_to_end(&mut plain).map_err(Error::from)
                });
                let source = AgeSource::open(Arc::new(Bytes(file.clone()))).and_then(|source| {
                    let mut plain = vec![0; source.len() as usize];
                    let mut at = 0;
                    while at < plain.len() {
                        match source.read_at(&mut plain[at..], at as u64)? {
                            0 => return Err(Error::corrupt("short")),
                            n => at += n,
                        }
                    }
                    Ok(plain)
                });
                (stream, source)
            });
            // age reads two old forms of a stanza that the specification has since ruled out.
            let expect = match name.as_str() {
                "stanza_missing_body" | "stanza_missing_final_line" => "success",
                // The library does not look for armour after blank space.
                "armor_whitespace_outside" => "header failure",
                _ => expect,
            };
            match expect {
                "success" => {
                    stream.unwrap_or_else(|error| panic!("{name}: {error}"));
                    let at_offsets = at_offsets.unwrap_or_else(|error| panic!("{name}: {error}"));
                    assert_eq!(at_offsets, plain, "{name}");
                    assert!(payload.is_empty() || hash(&plain) == payload, "{name}");
                }
                "no match" => {
                    let error = stream.expect_err(&name);
                    assert_eq!(*error.kind(), ErrorKind::WrongPassword, "{name}: {error}");
                }
                "header failure" | "HMAC failure" => {
                    stream.expect_err(&name);
                    assert!(!opened, "{name}");
                }
                "payload failure" => {
                    // What came before the damage is right; nothing after it is given out.
                    stream.expect_err(&name);
                    assert_eq!(hash(&plain), payload, "{name}");
                }
                "armor failure" => {
                    stream.expect_err(&name);
                }
                other => panic!("{name}: {other}"),
            }
        }
        assert_eq!(seen, 143);
    }

    #[test]
    fn armour_wraps_an_age_file_up_to_a_limit() {
        let identity = age::pq::Identity::generate();
        let seal = Seal::Recipients(vec![post_quantum(&identity)]);
        let plain = vec![3u8; 100_000];
        let mut writer = seal.wrap(armor(Vec::new()).unwrap()).unwrap();
        writer.write_all(&plain).unwrap();
        let armoured = writer.finish().unwrap().finish().unwrap();
        assert!(armoured.starts_with(ARMOR) && is_age(&armoured[..8]));
        let header = Header::read(&armoured[..]).unwrap().unwrap();
        assert_eq!(header.stanzas, ["mlkem768x25519"]);
        with_identities(vec![Box::new(identity)], || {
            let mut out = Vec::new();
            decrypt(&armoured[..])
                .unwrap()
                .read_to_end(&mut out)
                .unwrap();
            assert!(out == plain);
        });

        let mut writer = armor(io::sink()).unwrap();
        let chunk = vec![0u8; 1 << 20];
        for _ in 0..16 {
            writer.write_all(&chunk).unwrap();
        }
        let error = writer.write_all(b"x").unwrap_err();
        assert!(error.to_string().contains("16 MiB"), "{error}");
    }

    #[test]
    fn a_new_identity_is_post_quantum_unless_asked() {
        use age::secrecy::ExposeSecret;
        for classic in [false, true] {
            let (secret, recipient) = generate_identity(classic);
            assert_eq!(recipient.post_quantum, !classic);
            let again = identity_recipient(secret.expose_secret()).unwrap();
            assert_eq!(again.text, recipient.text);
            assert_eq!(again.fingerprint(), recipient.fingerprint());
            assert_eq!(
                recipient.fingerprint().len(),
                "xc:0123-4567-89ab-cdef".len()
            );
        }
        let error = identity_recipient("AGE-SECRET-KEY-1TYPO").err().unwrap();
        assert!(!error.to_string().contains("TYPO"));
    }

    #[test]
    fn classical_and_post_quantum_recipients_do_not_mix() {
        let seal = Seal::Recipients(vec![generate_identity(false).1, classical()]);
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
        let identity = age::x25519::Identity::generate();
        let seal = Seal::Recipients(vec![
            parse_recipient(&identity.to_public().to_string()).unwrap(),
        ]);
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

    /// PQ4.1, PQ4.4: little of a large encrypted archive is read to list it or to read one member.
    #[test]
    fn an_encrypted_archive_is_read_only_where_it_has_to_be() {
        use crate::browse::source::recording::Recording;
        use crate::browse::{ArchiveIndex, OpenOptions};
        use crate::job::{Create, Engine, Request};

        let temp = tempfile::tempdir().unwrap();
        let sources = temp.path().join("s");
        std::fs::create_dir(&sources).unwrap();
        std::fs::write(sources.join("small"), "what is wanted").unwrap();
        let mut noise = vec![0; 64 << 20];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut noise).unwrap();
        std::fs::write(sources.join("large"), noise).unwrap();
        for name in ["a.tar", "a.zip", "a.tar.zst"] {
            if name == "a.zip" && !cfg!(feature = "libarchive") {
                continue;
            }
            let archive = temp.path().join(name);
            Engine::new()
                .run(Request::Create(Create {
                    archive: archive.clone(),
                    sources: vec![sources.clone()],
                    format: None,
                    level: None,
                    overwrite: false,
                }))
                .into_outcome()
                .unwrap();
            let identity = age::pq::Identity::generate();
            let mut sealed = Seal::Recipients(vec![post_quantum(&identity)])
                .wrap(Vec::new())
                .unwrap();
            sealed.write_all(&std::fs::read(archive).unwrap()).unwrap();
            let file = Recording::new(sealed.finish().unwrap());
            with_identities(vec![Box::new(identity)], || {
                let source = Arc::new(AgeSource::open(file.clone()).unwrap());
                let index =
                    ArchiveIndex::open_source("a".as_ref(), source, None, &OpenOptions::new())
                        .unwrap();
                let size = file.len() as usize;
                let read = || file.take().iter().map(|(_, len)| len).sum::<usize>();
                let listing = read();
                // A tar.zst has no list of its members: it is decoded once, and then seeks.
                assert!(
                    name == "a.tar.zst" || listing < size / 50,
                    "{name}: {listing}"
                );
                let small = index.entries().find(|entry| entry.name.ends_with("small"));
                let mut plain = String::new();
                index
                    .read(small.unwrap().id)
                    .unwrap()
                    .read_to_string(&mut plain)
                    .unwrap();
                assert_eq!(plain, "what is wanted");
                let member = read();
                assert!(member < size / 3, "{name}: {member} of {size}");
            });
        }
    }
}
