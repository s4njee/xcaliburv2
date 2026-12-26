//! Reading an age file for a program that keeps its own files (PQ7.1), such as xxbackup's parts.

use super::{AgeSource, Identity, IdentityScope, Keys, Plain, SourceReader, decrypt};
use crate::browse::Source;
use crate::error::Result;
use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};

/// Opens age files with a set of keys. It is the counterpart of [`Seal`](super::Seal), can be
/// shared between threads, and doesn't change which keys a thread uses for archives.
///
/// ```
/// use std::io::{Cursor, Read, Seek, SeekFrom, Write};
/// use xc_core::envelope::{Seal, Unsealer, generate_identity, parse_identities};
///
/// // A post-quantum key pair. The secret is a line that `age -i` reads too.
/// let (secret, recipient) = generate_identity(false);
/// let mut sealed = Seal::Recipients(vec![recipient]).wrap(Vec::new())?;
/// sealed.write_all(b"a part of a backup")?;
/// let file = sealed.finish()?;
///
/// use age::secrecy::ExposeSecret;
/// let keys = Unsealer::new(parse_identities(secret.expose_secret().as_bytes())?);
/// let mut plain = keys.seekable(Cursor::new(file))?;
/// plain.seek(SeekFrom::Start(12))?;
/// let mut text = String::new();
/// plain.read_to_string(&mut text)?;
/// assert_eq!(text, "backup");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Example
///
/// ```
/// use std::io::{Cursor, Read, Seek, SeekFrom, Write};
/// use xc_core::envelope::{ExposeSecret, Seal, Unsealer, generate_identity, parse_identities};
///
/// # fn main() -> xc_core::Result<()> {
/// let (identity, recipient) = generate_identity(false);
/// let mut sealer = Seal::Recipients(vec![recipient]).wrap(Vec::new())?;
/// sealer.write_all(&[b'x'; 1_000_000])?;
/// sealer.write_all(b"the end")?;
/// let sealed = sealer.finish()?;
///
/// let keys = Unsealer::new(parse_identities(identity.expose_secret().as_bytes())?);
/// // Only the last chunk is decrypted for this.
/// let mut file = keys.seekable(Cursor::new(sealed))?;
/// assert_eq!(file.size(), 1_000_007);
/// file.seek(SeekFrom::End(-7))?;
/// let mut end = String::new();
/// file.read_to_string(&mut end)?;
/// assert_eq!(end, "the end");
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct Unsealer(Arc<Keys>);

impl Unsealer {
    /// Open files with whichever of `identities` fits.
    pub fn new(identities: Vec<Identity>) -> Self {
        Self(Arc::new(Keys::new(identities)))
    }

    /// The plaintext of `input` from its start. Every byte that comes out is authenticated, but a
    /// file that was cut short is found only at its end: read that far before you trust the whole.
    pub fn stream<R: Read>(&self, input: R) -> Result<Unsealed<R>> {
        let _scope = IdentityScope::enter(Arc::clone(&self.0));
        decrypt(input).map(Unsealed)
    }

    /// The plaintext of `input` at any offset. Only the 64 KiB chunks that a read needs are
    /// decrypted, and the end of the file is checked first, so one that was cut short is refused.
    pub fn seekable<R: Read + Seek + Send + 'static>(&self, mut input: R) -> Result<UnsealedFile> {
        let len = input.seek(SeekFrom::End(0))?;
        let input = Shared {
            input: Mutex::new(input),
            len,
        };
        let _scope = IdentityScope::enter(Arc::clone(&self.0));
        let source = Arc::new(AgeSource::open(Arc::new(input))?);
        Ok(UnsealedFile(SourceReader { source, at: 0 }))
    }
}

/// The plaintext of an age file, as it decrypts. From [`Unsealer::stream`].
pub struct Unsealed<R: Read>(Plain<R>);

impl<R: Read> Read for Unsealed<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

/// The plaintext of an age file, at any offset. From [`Unsealer::seekable`].
pub struct UnsealedFile(SourceReader);

impl UnsealedFile {
    /// The number of plaintext bytes, padding included.
    pub fn size(&self) -> u64 {
        self.0.source.len()
    }
}

impl Read for UnsealedFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Seek for UnsealedFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.0.seek(to)
    }
}

/// A file with one position, for reads at any offset.
struct Shared<R> {
    input: Mutex<R>,
    len: u64,
}

impl<R> fmt::Debug for Shared<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared").field("len", &self.len).finish()
    }
}

impl<R: Read + Seek + Send> Source for Shared<R> {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let mut input = super::lock(&self.input);
        input.seek(SeekFrom::Start(offset))?;
        input.read(buf)
    }

    fn len(&self) -> u64 {
        self.len
    }
}
