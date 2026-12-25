//! Keep who can open an age file when what is in it is replaced.

use super::rekey::{inspect, write_header};
use super::{FileKey, Seal, Unlocked, can_pad, copy_key, padded_size, payload};
use crate::archive::Format;
use crate::browse::source::FileSource;
use crate::error::Result;
use crate::manifest;
use age_core::format::Stanza;
use ring::rand::{SecureRandom, SystemRandom};
use std::fs::File;
use std::path::Path;

/// Who can open an age file, and the key that its header holds for them. The header doesn't tell
/// their public keys, so a new file for them needs the same key. Its salt is new, and with it
/// the key of the contents.
pub struct Readers {
    stanzas: Vec<Stanza>,
    key: FileKey,
}

/// How an archive inside age was written, for one that replaces it.
pub struct Kept {
    /// Encrypts to the same people, or with the same passphrase.
    pub seal: Seal,
    /// Whether the file is text.
    pub armored: bool,
    /// Whether the archive inside is as large as [`pad`](super::pad) makes one.
    pub padded: bool,
    /// The header of the manifest inside.
    pub manifest: Option<manifest::Header>,
}

/// Look at the age file at `path`, which one of this thread's identities opens.
pub fn keep(path: &Path) -> Result<Kept> {
    let mut input = File::open(path)?;
    let armored = inspect(&mut input)?.1;
    let (unlocked, opened) = Unlocked::open_header(FileSource::open(input)?)?;
    let sealed = manifest::Sealed::unlocked(unlocked)?;
    let mut prefix = [0; 512];
    let count = sealed.source.read_at(&mut prefix, 0)?;
    let size = sealed.source.len();
    Ok(Kept {
        armored,
        padded: can_pad(Format::detect(&prefix[..count])) && size == padded_size(size),
        manifest: sealed.manifest()?.map(|records| records.header().clone()),
        seal: Seal::Same(Readers {
            stanzas: opened.stanzas,
            key: opened.file_key,
        }),
    })
}

impl Readers {
    pub(super) fn post_quantum(&self) -> bool {
        self.stanzas
            .iter()
            .filter(|stanza| !stanza.tag.ends_with("-grease"))
            .all(|stanza| stanza.tag == "scrypt" || super::rekey::resists(stanza))
    }

    /// A header with a new salt after it, and the key that it holds.
    pub(super) fn header(&self) -> Result<(Vec<u8>, FileKey)> {
        let mut header = write_header(&self.stanzas, &self.key);
        let mut salt = [0; payload::SALT];
        SystemRandom::new()
            .fill(&mut salt)
            .map_err(|_| std::io::Error::other("the system gives no random numbers"))?;
        header.extend_from_slice(&salt);
        Ok((header, copy_key(&self.key)))
    }
}
