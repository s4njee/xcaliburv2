//! Rekeying (PQ6): change who can open an age file, in the header alone or with a new key for
//! the contents.
//!
//! The `age` crate can't write a header for a key that exists, so the header is written here. Then
//! the crate reads it back, before anything replaces the original.

use super::{
    FileIdentity, Header, Identity, KINDS, KnownKey, MAGIC, Recipient, Seal, Unlocked, copy_key,
    is_age, mixed, payload, seal_error, with_identities,
};
use crate::browse::{Source, source::FileSource};
use crate::error::{Error, Result, ensure};
use crate::manifest;
use crate::progress::Progress;
use crate::stream::tap::TapWriter;
use age::armor::ArmoredWriter;
use age_core::format::{FileKey, Stanza};
use age_core::primitives::hkdf_into;
use age_core::secrecy::ExposeSecret;
use base64::Engine;
use base64::prelude::BASE64_STANDARD_NO_PAD;
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

/// How to change who can open a file.
pub enum Change<'a> {
    /// These, and nobody else.
    To(&'a Seal),
    /// Everyone who can now, but for some, and with others.
    Edit {
        /// Who can open it from now on.
        add: &'a [Recipient],
        /// The identities of each one who can't any more. A header doesn't name who it is for, so
        /// their identities are the only way to find them.
        remove: &'a [Vec<Identity>],
    },
}

/// A changed age file, ready to replace the original.
pub struct Rekeyed {
    /// The new file, in the original's directory.
    pub file: NamedTempFile,
    /// The original's header.
    pub before: Header,
    /// The new header.
    pub after: Header,
    /// Whether it shares the contents' blocks with the original, so that they were not copied.
    pub shared: bool,
    /// Whether the contents were encrypted again.
    pub again: bool,
}

/// The start of a stanza that makes the header longer. Readers skip stanzas of unknown types, and
/// age writes ones that end in "-grease" to make sure that they do.
const PAD: &str = "-> xc-grease";
/// File systems share blocks of this size, or of a divisor.
const BLOCK: u64 = 4096;
/// A smaller file is copied as fast.
const WORTH_SHARING: u64 = 1 << 20;

/// Change the header of the age file at `path`, which one of this thread's identities opens. The
/// contents stay as they are, under the same key.
pub fn rewrap(path: &Path, change: &Change<'_>) -> Result<Rekeyed> {
    let mut input = File::open(path)?;
    let (before, armored) = inspect(&mut input)?;
    let (unlocked, opened) = Unlocked::open_header(FileSource::open(input.try_clone()?)?)?;
    let source = Arc::clone(&unlocked.source);
    // This fails when the end of the file is missing.
    unlocked.seekable()?;
    let old = opened.start - payload::SALT as u64;
    let stanzas = change.stanzas(opened.stanzas, &opened.file_key)?;
    let mut header = write_header(&stanzas, &opened.file_key);

    let (file, shared) = if armored {
        let mut file = crate::stage_output(path, None)?;
        let mut output =
            ArmoredWriter::wrap_output(BufWriter::new(&mut file), age::armor::Format::AsciiArmor)?;
        output.write_all(&header)?;
        copy_from(&*source, old, &mut output)?;
        output.finish()?.flush()?;
        (file, false)
    } else {
        if source.len() - old >= WORTH_SHARING {
            header = padded(header, &stanzas, old, &opened.file_key);
        }
        match share(path, &input, old, &header)? {
            Some(file) => (file, true),
            None => {
                let mut file = crate::stage_output(path, None)?;
                file.write_all(&header)?;
                copy_from(&*source, old, &mut file)?;
                (file, false)
            }
        }
    };
    check(&file, &opened.file_key, source.len() - old, armored)?;
    let after = inspect(&mut file.reopen()?)?.0;
    Ok(Rekeyed {
        file,
        before,
        after,
        shared,
        again: false,
    })
}

/// Encrypt the contents of the age file at `path` again, under a new key and for `seal`.
pub fn reseal(path: &Path, seal: &Seal, progress: &Progress) -> Result<Rekeyed> {
    let mut input = File::open(path)?;
    let (before, armored) = inspect(&mut input)?;
    let unlocked = Unlocked::open(FileSource::open(input)?)?;
    let mut plain = unlocked.stream();
    let sealed = manifest::Sealed::unlocked(unlocked)?;
    let mut contents = |mut output: &mut dyn Write, key: &KnownKey| -> Result<blake3::Hash> {
        let mut output = TapWriter::new(&mut output, blake3::Hasher::new());
        // The digests in a manifest depend on the key.
        if let Some((start, length, mut records)) = manifest::rekeyed(&sealed, &key.digest_key())? {
            crate::copy(&mut (&mut plain).take(start), &mut output)?;
            crate::copy(&mut records, &mut output)?;
            crate::copy(&mut (&mut plain).take(length), &mut io::sink())?;
        }
        crate::copy(&mut plain, &mut output)?;
        Ok(output.finish().1)
    };
    let mut file = crate::stage_output(path, None)?;
    let mut output = progress.writer(BufWriter::with_capacity(1 << 20, &mut file));
    let (key, written) = if armored {
        let armor = ArmoredWriter::wrap_output(&mut output, age::armor::Format::AsciiArmor)?;
        let (mut sealer, key) = seal.wrap_known(armor)?;
        let written = contents(&mut sealer, &key)?;
        sealer.finish()?.finish()?;
        (key, written)
    } else {
        let (mut sealer, key) = seal.wrap_known(&mut output)?;
        let written = contents(&mut sealer, &key)?;
        sealer.finish()?;
        (key, written)
    };
    output.flush()?;
    drop(output);

    // Read it back before it replaces the original.
    let input = file.reopen()?;
    let mut again = TapWriter::new(io::sink(), blake3::Hasher::new());
    let mut input = with_identities(vec![key.identity()], || super::decrypt(input))?;
    crate::copy(&mut input, &mut again)?;
    ensure!(
        again.finish().1 == written,
        "the archive differs after it was encrypted again"
    );
    let after = inspect(&mut file.reopen()?)?.0;
    Ok(Rekeyed {
        file,
        before,
        after,
        shared: false,
        again: true,
    })
}

/// The header of `input`, and whether it is armoured.
pub(super) fn inspect(input: &mut File) -> Result<(Header, bool)> {
    let mut magic = [0; 8];
    input.rewind()?;
    let armored = input.read_exact(&mut magic).is_ok() && is_age(&magic) && magic != MAGIC[..8];
    input.rewind()?;
    let header = Header::read(&mut *input)?
        .ok_or_else(|| Error::invalid_request("the archive is not encrypted with age"))?;
    Ok((header, armored))
}

impl Change<'_> {
    fn stanzas(&self, old: Vec<Stanza>, key: &FileKey) -> Result<Vec<Stanza>> {
        let mut stanzas = Vec::new();
        let add = match self {
            Self::To(Seal::Passphrase(passphrase, work_factor)) => {
                let mut recipient = age::scrypt::Recipient::new(passphrase.clone());
                if let Some(log_n) = work_factor {
                    recipient.set_work_factor(*log_n);
                }
                return wrap(&recipient, key);
            }
            Self::To(Seal::Recipients(recipients)) => recipients,
            Self::To(Seal::Same(_)) => return Ok(old),
            Self::Edit { add, remove } => {
                if old.iter().any(|stanza| stanza.tag == "scrypt") {
                    return Err(Error::invalid_request(
                        "a passphrase opens this archive, and it can't share one with recipients",
                    ));
                }
                stanzas = old;
                stanzas.retain(|stanza| !stanza.tag.ends_with("-grease"));
                for identities in *remove {
                    let mut opened = Ok(false);
                    stanzas.retain(|stanza| {
                        for identity in identities {
                            match identity.unwrap_stanza(stanza) {
                                Some(Ok(_)) => {
                                    opened = opened.as_ref().map_or(Ok(true), |_| Ok(true));
                                    return false;
                                }
                                // A key that could not be unlocked says why.
                                Some(Err(age::DecryptError::Io(error))) if opened.is_ok() => {
                                    opened = Err(error);
                                }
                                _ => {}
                            }
                        }
                        true
                    });
                    let opened = opened.map_err(|error| match error.downcast::<Error>() {
                        Ok(error) => error,
                        Err(error) => error.into(),
                    })?;
                    if !opened {
                        return Err(Error::invalid_request(
                            "a key to remove does not open this archive",
                        ));
                    }
                }
                *add
            }
        };
        for recipient in add {
            stanzas.extend(wrap(recipient.key.as_ref(), key)?);
        }
        if stanzas.is_empty() {
            return Err(Error::invalid_request(
                "nobody would be left who can open the archive",
            ));
        }
        let count = stanzas.iter().filter(|stanza| resists(stanza)).count();
        if count != 0 && count != stanzas.len() {
            return Err(mixed());
        }
        Ok(stanzas)
    }
}

/// Whether a quantum computer doesn't help to open this stanza.
pub(super) fn resists(stanza: &Stanza) -> bool {
    KINDS
        .iter()
        .any(|kind| kind.post_quantum && kind.stanza == stanza.tag)
}

fn wrap(recipient: &dyn age::Recipient, key: &FileKey) -> Result<Vec<Stanza>> {
    Ok(recipient.wrap_file_key(key).map_err(seal_error)?.0)
}

pub(super) fn write_header(stanzas: &[Stanza], file_key: &FileKey) -> Vec<u8> {
    finish_header(stanzas, "", file_key)
}

/// The header with `extra`, one more stanza as text or nothing.
fn finish_header(stanzas: &[Stanza], extra: &str, file_key: &FileKey) -> Vec<u8> {
    let mut header = String::from_utf8(MAGIC.to_vec()).expect("ASCII");
    for stanza in stanzas {
        header.push_str("-> ");
        header.push_str(&stanza.tag);
        for arg in &stanza.args {
            header.push(' ');
            header.push_str(arg);
        }
        header.push('\n');
        push_body(&mut header, &stanza.body);
    }
    header.push_str(extra);
    header.push_str("---");
    let mut mac_key = Zeroizing::new([0; 32]);
    hkdf_into(&[], b"header", file_key.expose_secret(), &mut mac_key);
    let mac = ring::hmac::sign(
        &ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &*mac_key),
        header.as_bytes(),
    );
    header.push(' ');
    BASE64_STANDARD_NO_PAD.encode_string(mac, &mut header);
    header.push('\n');
    header.into_bytes()
}

/// Lines of 64 characters and a shorter one, which may be empty.
fn push_body(header: &mut String, body: &[u8]) {
    let text = BASE64_STANDARD_NO_PAD.encode(body);
    let mut rest = text.as_str();
    while rest.len() >= 64 {
        let (line, after) = rest.split_at(64);
        header.push_str(line);
        header.push('\n');
        rest = after;
    }
    header.push_str(rest);
    header.push('\n');
}

/// `header` with padding, so that the contents stay where they are in the file's blocks: at `old`,
/// or whole blocks later. As it is when that can't be done.
fn padded(header: Vec<u8>, stanzas: &[Stanza], old: u64, file_key: &FileKey) -> Vec<u8> {
    let len = header.len() as u64;
    // A passphrase has to be alone in the header.
    if len == old || stanzas.iter().any(|stanza| stanza.tag == "scrypt") {
        return header;
    }
    let first = len.saturating_sub(old).div_ceil(BLOCK);
    (first..first + 2)
        .find_map(|blocks| pad_stanza((old + blocks * BLOCK).checked_sub(len)?))
        .map_or(header, |pad| finish_header(stanzas, &pad, file_key))
}

/// A stanza of `size` bytes that says nothing.
fn pad_stanza(size: u64) -> Option<String> {
    let size = usize::try_from(size).ok()?;
    // The body's length moves in steps of up to three characters, and an argument fills those in.
    ["", " -", " --", " ---", " ----"].iter().find_map(|arg| {
        let body = size.checked_sub(PAD.len() + arg.len() + 2)? * 48 / 65;
        (body.saturating_sub(3)..body + 3).find_map(|body| {
            let mut stanza = format!("{PAD}{arg}\n");
            push_body(&mut stanza, &vec![0; body]);
            (stanza.len() == size).then_some(stanza)
        })
    })
}

fn copy_from(source: &dyn Source, mut at: u64, output: &mut dyn Write) -> Result<()> {
    let mut buf = vec![0; 1 << 20];
    while at < source.len() {
        crate::check_interrupt()?;
        let count = source.read_at(&mut buf, at)?;
        ensure!(count > 0, "the archive changed while it was being read");
        output.write_all(&buf[..count])?;
        at += count as u64;
    }
    Ok(())
}

/// Check that the `age` crate reads the new file, that it has `len` bytes after the header, and
/// that its first and last chunks are the ones that `key` opens.
fn check(file: &NamedTempFile, key: &FileKey, len: u64, armored: bool) -> Result<()> {
    let identity: Identity = Box::new(FileIdentity(copy_key(key)));
    let source = FileSource::open(file.reopen()?)?;
    let (unlocked, opened) = with_identities(vec![identity], || Unlocked::open_header(source))?;
    let size = unlocked.source.len();
    ensure!(
        size - (opened.start - payload::SALT as u64) == len
            && inspect(&mut file.reopen()?)?.1 == armored,
        "the changed archive is not whole"
    );
    let plain = unlocked.seekable()?;
    if plain.len() > 0 {
        for at in [0, plain.len() - 1] {
            plain.read_at(&mut [0], at)?;
        }
    }
    Ok(())
}

/// A copy of `input` with `header` in place of the first `old` bytes, made without copying the
/// contents. None when the file system can't.
fn share(path: &Path, input: &File, old: u64, header: &[u8]) -> Result<Option<NamedTempFile>> {
    let len = header.len() as u64;
    if input.metadata()?.len() < WORTH_SHARING {
        return Ok(None);
    }
    let mut file = if len == old {
        match clone_file(path, input)? {
            Some(file) => file,
            None => return Ok(None),
        }
    } else if len > old && (len - old).is_multiple_of(BLOCK) {
        match clone_blocks(path, input, old, len)? {
            Some(file) => file,
            None => return Ok(None),
        }
    } else {
        return Ok(None);
    };
    file.seek(SeekFrom::Start(0))?;
    file.write_all(header)?;
    Ok(Some(file))
}

#[cfg(target_os = "macos")]
fn clone_file(path: &Path, input: &File) -> Result<Option<NamedTempFile>> {
    use rustix::fs::{CWD, CloneFlags, fclonefileat};
    let cloned = tempfile::Builder::new().make_in(crate::parent_of(path), |to| {
        fclonefileat(input, CWD, to, CloneFlags::empty())?;
        File::options()
            .read(true)
            .write(true)
            .open(to)
            .inspect_err(|_| {
                // It is this function's until it returns.
                let _ = std::fs::remove_file(to);
            })
    });
    Ok(cloned.ok())
}

#[cfg(target_os = "linux")]
fn clone_file(path: &Path, input: &File) -> Result<Option<NamedTempFile>> {
    let file = crate::stage_output(path, None)?;
    Ok(rustix::fs::ioctl_ficlone(&file, input)
        .is_ok()
        .then_some(file))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn clone_file(_: &Path, _: &File) -> Result<Option<NamedTempFile>> {
    Ok(None)
}

/// A new file with what `input` has from `from` on, at `to`, which is whole blocks later. What is
/// before is not written yet.
#[cfg(target_os = "linux")]
fn clone_blocks(path: &Path, input: &File, from: u64, to: u64) -> Result<Option<NamedTempFile>> {
    use std::os::fd::AsRawFd;
    let mut file = crate::stage_output(path, None)?;
    let first = from.next_multiple_of(BLOCK);
    let range = libc::file_clone_range {
        src_fd: input.as_raw_fd().into(),
        src_offset: first,
        // To the end.
        src_length: 0,
        dest_offset: to + (first - from),
    };
    // SAFETY: both descriptors are open, and the kernel only reads `range`.
    if unsafe { libc::ioctl(file.as_file().as_raw_fd(), libc::FICLONERANGE, &range) } != 0 {
        return Ok(None);
    }
    // The rest of the block that the header ends in.
    let mut input = input;
    input.seek(SeekFrom::Start(from))?;
    file.seek(SeekFrom::Start(to))?;
    crate::copy(&mut input.take(first - from), &mut file)?;
    Ok(Some(file))
}

#[cfg(not(target_os = "linux"))]
fn clone_blocks(_: &Path, _: &File, _: u64, _: u64) -> Result<Option<NamedTempFile>> {
    Ok(None)
}

#[cfg(test)]
#[allow(deprecated)] // X25519 keys, which xc still reads and writes on request.
mod tests {
    use super::super::{armor, generate_identity, parse_identities, passphrase_identity};
    use super::*;
    use age::secrecy::SecretString;

    struct Person {
        secret: SecretString,
        public: String,
    }

    impl Person {
        fn new(classic: bool) -> Self {
            let (secret, recipient) = generate_identity(classic);
            Self {
                secret,
                public: recipient.text,
            }
        }

        fn identities(&self) -> Vec<Identity> {
            parse_identities(self.secret.expose_secret().as_bytes()).unwrap()
        }

        fn recipient(&self) -> Recipient {
            super::super::parse_recipient(&self.public).unwrap()
        }

        /// What this person reads in `path`, by xc and by the `age` crate.
        fn read(&self, path: &Path) -> Option<Vec<u8>> {
            let mut by_xc = Vec::new();
            with_identities(self.identities(), || {
                super::super::decrypt(File::open(path).unwrap())
            })
            .ok()?
            .read_to_end(&mut by_xc)
            .unwrap();
            let file = age::armor::ArmoredReader::new(File::open(path).unwrap());
            let keys = self.identities();
            let mut by_age = Vec::new();
            age::Decryptor::new_buffered(file)
                .unwrap()
                .decrypt(keys.iter().map(|key| &**key as &dyn age::Identity))
                .unwrap()
                .read_to_end(&mut by_age)
                .unwrap();
            assert!(by_xc == by_age);
            Some(by_xc)
        }
    }

    fn seal(path: &Path, to: &Seal, plain: &[u8]) {
        let mut sealer = to.wrap(File::create(path).unwrap()).unwrap();
        sealer.write_all(plain).unwrap();
        sealer.finish().unwrap();
    }

    fn change(path: &Path, who: &Person, change: &Change<'_>) -> Result<Rekeyed> {
        with_identities(who.identities(), || rewrap(path, change))
    }

    fn chunks(path: &Path, plain: usize) -> Vec<u8> {
        let file = std::fs::read(path).unwrap();
        let len = plain + plain.div_ceil(64 << 10).max(1) * 16;
        file[file.len() - len..].to_vec()
    }

    #[test]
    fn padding_stanzas_have_any_size() {
        // No text is one byte longer than an empty stanza.
        for size in PAD.len() as u64 + 4..9000 {
            assert_eq!(pad_stanza(size).unwrap().len() as u64, size);
        }
        assert_eq!(pad_stanza(5), None);
    }

    #[test]
    fn people_come_and_go_and_the_contents_stay() {
        let dir = tempfile::tempdir().unwrap();
        for classic in [false, true] {
            let [ann, bob, cat] = [(); 3].map(|()| Person::new(classic));
            for len in [0, 1000, 3 << 20] {
                let plain: Vec<u8> = (0..len).map(|n| (n / 999) as u8).collect();
                let path = dir.path().join("a.age");
                let both = Seal::Recipients(vec![ann.recipient(), bob.recipient()]);
                seal(&path, &both, &plain);
                let before = chunks(&path, len);

                let edit = Change::Edit {
                    add: &[cat.recipient()],
                    remove: &[bob.identities()],
                };
                let done = change(&path, &ann, &edit).unwrap();
                assert_eq!(done.before.stanzas.len(), 2);
                assert_eq!(done.after.stanzas.len(), 2);
                done.file.persist(&path).unwrap();
                assert!(ann.read(&path).unwrap() == plain);
                assert!(cat.read(&path).unwrap() == plain);
                assert!(bob.read(&path).is_none());

                // One of two leaves room for padding, so nothing moves.
                let only = Seal::Recipients(vec![bob.recipient()]);
                let done = change(&path, &cat, &Change::To(&only)).unwrap();
                #[cfg(target_os = "macos")]
                assert_eq!(done.shared, len > 1 << 20);
                done.file.persist(&path).unwrap();
                assert!(bob.read(&path).unwrap() == plain);
                assert!(ann.read(&path).is_none() && cat.read(&path).is_none());
                assert!(chunks(&path, len) == before);
            }
        }
    }

    #[test]
    fn a_change_that_can_not_be_made_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.age");
        let [ann, bob] = [(); 2].map(|()| Person::new(false));
        let old = Person::new(true);
        seal(&path, &Seal::Recipients(vec![ann.recipient()]), b"text");
        let refused = |who: &Person, add: &[Recipient], remove: &[Vec<Identity>], words: &str| {
            let error = change(&path, who, &Change::Edit { add, remove })
                .err()
                .unwrap();
            assert!(error.to_string().contains(words), "{error}");
        };
        refused(&bob, &[bob.recipient()], &[], "none of the identities");
        refused(&ann, &[old.recipient()], &[], "can't share");
        refused(&ann, &[], &[bob.identities()], "does not open");
        refused(&ann, &[], &[ann.identities()], "nobody");
        // An archive that is cut short is not made to look new.
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
        change(
            &path,
            &ann,
            &Change::To(&Seal::Recipients(vec![bob.recipient()])),
        )
        .err()
        .unwrap();
    }

    #[test]
    fn passphrases_and_armor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.age");
        let ann = Person::new(false);
        let phrase = |text: &str| Seal::Passphrase(SecretString::from(text.to_owned()), Some(10));
        let opens = |text: &str| {
            let identity = passphrase_identity(SecretString::from(text.to_owned()));
            let mut plain = Vec::new();
            with_identities(vec![identity], || {
                super::super::decrypt(File::open(&path).unwrap())
            })?
            .read_to_end(&mut plain)?;
            Ok::<_, Error>(plain)
        };
        let mut armored = armor(File::create(&path).unwrap()).unwrap();
        let mut sealer = Seal::Recipients(vec![ann.recipient()])
            .wrap(&mut armored)
            .unwrap();
        sealer.write_all(b"text").unwrap();
        sealer.finish().unwrap();
        armored.finish().unwrap();

        let done = change(&path, &ann, &Change::To(&phrase("one"))).unwrap();
        done.file.persist(&path).unwrap();
        assert_eq!(opens("one").unwrap(), b"text");
        assert!(opens("two").is_err());
        let one = passphrase_identity(SecretString::from("one".to_owned()));
        let before = std::fs::read(&path).unwrap();
        assert!(before.starts_with(super::super::ARMOR));
        let done = with_identities(vec![one], || {
            reseal(
                &path,
                &Seal::Recipients(vec![ann.recipient()]),
                &Progress::default(),
            )
        })
        .unwrap();
        done.file.persist(&path).unwrap();
        assert_eq!(ann.read(&path).unwrap(), b"text");
        assert!(opens("one").is_err());
        assert!(
            std::fs::read(&path)
                .unwrap()
                .starts_with(super::super::ARMOR)
        );
    }

    #[test]
    fn a_new_key_changes_every_chunk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.age");
        let [old, new] = [true, false].map(Person::new);
        let plain = vec![7; 200_000];
        seal(&path, &Seal::Recipients(vec![old.recipient()]), &plain);
        let before = chunks(&path, plain.len());
        let to = Seal::Recipients(vec![new.recipient()]);
        let done = with_identities(old.identities(), || {
            reseal(&path, &to, &Progress::default())
        })
        .unwrap();
        assert!(!done.before.post_quantum() && done.after.post_quantum());
        done.file.persist(&path).unwrap();
        assert!(new.read(&path).unwrap() == plain);
        assert!(old.read(&path).is_none());
        assert!(chunks(&path, plain.len()) != before);
    }
}
