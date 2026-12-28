use crate::invalid;
use crate::snapshot::{Compression, Object};
use age::secrecy::ExposeSecret;
use std::cell::Cell;
use std::io::{self, Read, Write};
use std::ops::Deref;
use zeroize::Zeroizing;

mod seekable;

/// What `age -p` uses too: about a second on small computers, and 256 MiB of
/// memory. Without a fixed value a fast computer would ask for a GiB, which
/// others may not have.
const WORK_FACTOR: u8 = 18;

/// 2^22 is 4 GiB of memory. More is an attack or a mistake.
const MAX_WORK_FACTOR: u8 = 22;

#[derive(Clone, Eq, PartialEq)]
pub(crate) struct ContentKey(Zeroizing<[u8; 32]>);

impl Deref for ContentKey {
    type Target = [u8; 32];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// An age X25519 identity supplied by the repository owner.
pub struct RepositoryIdentity(age::x25519::Identity);

impl RepositoryIdentity {
    #[expect(
        deprecated,
        reason = "xxbackup v1 stores classic age X25519 identities"
    )]
    pub fn generate() -> Self {
        Self(age::x25519::Identity::generate())
    }

    pub fn from_key(key: &age::secrecy::SecretString) -> io::Result<Self> {
        key.expose_secret()
            .trim_end_matches(['\r', '\n'])
            .parse()
            .map(Self)
            .map_err(|_| invalid("invalid repository age identity"))
    }

    /// Write the offline recovery identity to a private sink.
    pub fn write_key(&self, mut output: impl Write) -> io::Result<()> {
        let key = self.0.to_string();
        writeln!(output, "{}", key.expose_secret())
    }

    /// The object stored as `keys/K.age` for a passphrase: this identity in
    /// age's scrypt mode, which stock `age -d` opens.
    pub fn wrap(&self, passphrase: &age::secrecy::SecretString) -> io::Result<Vec<u8>> {
        let mut recipient = age::scrypt::Recipient::new(passphrase.clone());
        recipient.set_work_factor(WORK_FACTOR);
        let encryptor =
            age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
                .map_err(io::Error::other)?;
        let mut stored = Vec::new();
        let mut stream = encryptor.wrap_output(&mut stored)?;
        self.write_key(&mut stream)?;
        stream.finish()?;
        Ok(stored)
    }

    /// The object stored as `keys/K.age` for someone with an age key.
    pub fn wrap_for(&self, recipient: xc_core::envelope::Recipient) -> io::Result<Vec<u8>> {
        let seal = xc_core::envelope::Seal::Recipients(vec![recipient]);
        let mut stream = seal.wrap(Vec::new()).map_err(io::Error::other)?;
        self.write_key(&mut stream)?;
        stream.finish()
    }

    /// The object stored as `keys/K.age` that another identity of the
    /// repository opens: the one that took the place of this one.
    pub fn wrap_for_identity(&self, newer: &Self) -> io::Result<Vec<u8>> {
        let mut line = Zeroizing::new(Vec::with_capacity(256));
        self.write_key(&mut *line)?;
        let mut stored = Vec::new();
        newer.encrypt(&line[..], &mut stored)?;
        Ok(stored)
    }

    /// An older identity that [`Self::wrap_for_identity`] wrapped for this one.
    pub fn unwrap_earlier(&self, stored: &[u8]) -> Option<Self> {
        let object = Box::new(io::Cursor::new(stored.to_vec()));
        self.decrypt(object).and_then(Self::read).ok()
    }

    pub fn is(&self, other: &Self) -> bool {
        // The public keys, whose comparison tells nobody anything.
        self.0.to_public() == other.0.to_public()
    }

    /// Whether this identity opens an object of the repository.
    pub fn opens(&self, stored: Box<dyn Object>) -> bool {
        self.decrypt(stored).is_ok()
    }

    /// Read the one line that a wrapper has.
    pub fn read(mut input: impl Read) -> io::Result<Self> {
        // An identity line has 75 bytes. Room for more keeps it from moving.
        let mut line = Zeroizing::new(Vec::with_capacity(256));
        (&mut input).take(200).read_to_end(&mut line)?;
        let text = str::from_utf8(&line).map_err(|_| invalid("invalid repository age identity"))?;
        Self::from_key(&age::secrecy::SecretString::from(text))
    }

    /// Open a passphrase wrapper. `Ok(None)` means it is not one, or that the
    /// passphrase does not open it.
    pub fn unwrap(
        stored: &[u8],
        passphrase: &age::secrecy::SecretString,
    ) -> io::Result<Option<Self>> {
        let damaged = |error| io::Error::new(io::ErrorKind::InvalidData, error);
        let decryptor = age::Decryptor::new(stored).map_err(damaged)?;
        if !decryptor.is_scrypt() {
            return Ok(None);
        }
        let mut identity = age::scrypt::Identity::new(passphrase.clone());
        identity.set_max_work_factor(MAX_WORK_FACTOR);
        let stream = match decryptor.decrypt(std::iter::once(&identity as &dyn age::Identity)) {
            Ok(stream) => stream,
            Err(
                age::DecryptError::DecryptionFailed
                | age::DecryptError::KeyDecryptionFailed
                | age::DecryptError::NoMatchingKeys,
            ) => return Ok(None),
            Err(error) => return Err(damaged(error)),
        };
        Self::read(stream).map(Some)
    }

    pub(crate) fn content_key(&self, repository: &str) -> io::Result<ContentKey> {
        let mut material = Zeroizing::new([0; 48]);
        hex::decode_to_slice(repository, &mut material[..16])
            .map_err(|_| invalid("invalid repository ID"))?;
        let encoded = self.0.to_string();
        let (_, decoded) = bech32::decode(encoded.expose_secret())
            .map_err(|_| invalid("invalid repository age identity"))?;
        let decoded = Zeroizing::new(decoded);
        if decoded.len() != 32 {
            return Err(invalid("invalid repository age identity length"));
        }
        material[16..].copy_from_slice(&decoded);
        Ok(ContentKey(Zeroizing::new(blake3::derive_key(
            "xxbackup v1 content IDs",
            &*material,
        ))))
    }

    pub(crate) fn encrypt(&self, mut input: impl Read, output: impl Write) -> io::Result<()> {
        let recipient = self.0.to_public();
        let encryptor =
            age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
                .map_err(io::Error::other)?;
        let mut stream = encryptor.wrap_output(output)?;
        io::copy(&mut input, &mut stream)?;
        stream.finish()?;
        Ok(())
    }

    pub(crate) fn decrypt(&self, input: Box<dyn Object>) -> io::Result<Box<dyn Object>> {
        Ok(decrypt_with(std::iter::once(self), input)?.0)
    }
}

/// Notes when it was the one that opened an object.
struct Candidate<'a> {
    identity: &'a age::x25519::Identity,
    used: Cell<bool>,
}

impl age::Identity for Candidate<'_> {
    fn unwrap_stanza(
        &self,
        stanza: &age_core::format::Stanza,
    ) -> Option<Result<age_core::format::FileKey, age::DecryptError>> {
        let result = self.identity.unwrap_stanza(stanza);
        if matches!(result, Some(Ok(_))) {
            self.used.set(true);
        }
        result
    }
}

/// Open an object with one of these, and say with which.
pub(crate) fn decrypt_with<'a>(
    identities: impl Iterator<Item = &'a RepositoryIdentity>,
    input: Box<dyn Object>,
) -> io::Result<(Box<dyn Object>, usize)> {
    let all: Vec<Candidate> = identities
        .map(|identity| Candidate {
            identity: &identity.0,
            used: Cell::new(false),
        })
        .collect();
    let stream = age::Decryptor::new(input)
        .and_then(|reader| reader.decrypt(all.iter().map(|it| it as &dyn age::Identity)))
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let used = all.iter().position(|it| it.used.get()).unwrap_or(0);
    Ok((Box::new(stream), used))
}

pub(crate) fn encode_part(
    compression: Compression,
    input: &mut dyn Read,
    output: &mut dyn Write,
) -> io::Result<()> {
    if compression == Compression::Off {
        io::copy(input, output)?;
        return Ok(());
    }
    seekable::V1.encode(input, output, compression == Compression::Auto)
}

pub(crate) fn open_part(
    compression: Compression,
    input: Box<dyn Object>,
) -> io::Result<Box<dyn Object>> {
    if compression == Compression::Off {
        return Ok(input);
    }
    seekable::V1.open(input)
}

// interim until xc LIB-2 and LIB-6 (BKP-3)
trait PartCodec {
    fn encode(&self, input: &mut dyn Read, output: &mut dyn Write, auto: bool) -> io::Result<()>;
    fn open(&self, input: Box<dyn Object>) -> io::Result<Box<dyn Object>>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, SeekFrom};

    #[test]
    fn age_can_seek_to_authenticated_plaintext_and_rejects_a_damaged_final_block() {
        let identity = RepositoryIdentity::generate();
        let plain: Vec<_> = (0..200_000).map(|i| (i % 251) as u8).collect();
        let mut stored = Vec::new();
        identity.encrypt(plain.as_slice(), &mut stored).unwrap();
        let mut reader = identity
            .decrypt(Box::new(Cursor::new(stored.clone())))
            .unwrap();
        let offset = 2 * 65536 - 10;
        reader.seek(SeekFrom::Start(offset as u64)).unwrap();
        let mut result = [0; 30];
        reader.read_exact(&mut result).unwrap();
        assert_eq!(result, plain[offset..offset + result.len()]);
        *stored.last_mut().unwrap() ^= 1;
        let mut damaged = identity.decrypt(Box::new(Cursor::new(stored))).unwrap();
        assert!(io::copy(&mut damaged, &mut io::sink()).is_err());
    }
}
