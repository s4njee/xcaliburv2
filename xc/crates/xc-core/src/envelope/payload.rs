//! The encrypted part of an age file (PQ4.1, PQ4.2): chunks of 64 KiB, each sealed with
//! ChaCha20-Poly1305 under one key and its own nonce, which counts the chunks and marks the last.
//! That lets threads work on them side by side, and any one be read alone.
//!
//! The `age` crate does the header, which wraps the key. It works on one chunk at a time, on one
//! thread, so the chunks are done here.

use crate::browse::Source;
use crate::codec::ordered::Ordered;
use crate::locked::Locked;
use age_core::format::FileKey;
use age_core::primitives::hkdf_into;
use age_core::secrecy::ExposeSecret;
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::sync::{Arc, Mutex, PoisonError};
use zeroize::{Zeroize, Zeroizing};

const CHUNK: usize = 64 << 10;
const TAG: usize = 16;
const SEALED: usize = CHUNK + TAG;
/// How many chunks a thread works on at a time.
const PIECE: usize = 16;
/// The bytes between the header and the first chunk, which the key depends on.
pub(super) const SALT: usize = 16;
/// Four threads do several GB/s, and more would take time from the compressor's.
const THREADS: usize = 4;

/// The key of one file's chunks.
#[derive(Clone)]
pub(super) struct Key(Arc<Locked>);

impl Key {
    pub(super) fn new(file_key: &FileKey, salt: &[u8]) -> Self {
        let mut key = Zeroizing::new([0; 32]);
        hkdf_into(salt, b"payload", file_key.expose_secret(), &mut key);
        Self(Arc::new(Locked::new(&[&*key])))
    }

    fn cipher(&self) -> Cipher {
        let key = UnboundKey::new(&CHACHA20_POLY1305, &self.0).expect("the key is 32 bytes long");
        Cipher(MaybeUninit::new(LessSafeKey::new(key)))
    }
}

/// The key as ring uses it, wiped at the end, which ring doesn't do.
struct Cipher(MaybeUninit<LessSafeKey>);

impl Drop for Cipher {
    fn drop(&mut self) {
        const { assert!(!std::mem::needs_drop::<LessSafeKey>()) };
        self.0.zeroize();
    }
}

impl Cipher {
    fn key(&self) -> &LessSafeKey {
        // SAFETY: `Key::cipher` initializes it, and only `drop` wipes it.
        unsafe { self.0.assume_init_ref() }
    }

    fn nonce(chunk: u64, last: bool) -> Nonce {
        let mut nonce = [0; 12];
        nonce[3..11].copy_from_slice(&chunk.to_be_bytes());
        nonce[11] = last.into();
        Nonce::assume_unique_for_key(nonce)
    }

    /// Encrypt `slot`, a chunk and the room for its tag.
    fn seal(&self, slot: &mut [u8], chunk: u64, last: bool) -> io::Result<()> {
        let (plain, room) = slot.split_at_mut(slot.len() - TAG);
        let tag = self
            .key()
            .seal_in_place_separate_tag(Self::nonce(chunk, last), Aad::empty(), plain)
            .map_err(|_| io::Error::other("encryption failed"))?;
        room.copy_from_slice(tag.as_ref());
        Ok(())
    }

    /// Decrypt the chunk that starts at `from` in `buf`, to the start of `buf`. Returns its length.
    fn open(&self, buf: &mut [u8], from: usize, chunk: u64, last: bool) -> io::Result<usize> {
        let plain = self
            .key()
            .open_within(Self::nonce(chunk, last), Aad::empty(), buf, from..)
            .map_err(|_| damaged())?;
        if plain.is_empty() && chunk > 0 {
            return Err(damaged());
        }
        Ok(plain.len())
    }
}

fn damaged() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "the encrypted data is damaged or was changed",
    )
}

fn threads() -> usize {
    crate::resources::threads_for(3 * (PIECE * SEALED) as u64, 4 << 20).min(THREADS)
}

/// Encrypts what is written to it. Call [`Sealer::finish`] at the end, or the file is cut short.
pub struct Sealer<W: Write> {
    output: W,
    /// Chunks from `number` on, each with room for its tag.
    piece: Vec<u8>,
    /// How much of it is filled, with the room for the tags of the full chunks before.
    filled: usize,
    number: u64,
    pool: Ordered<Unsealed, Vec<u8>>,
    /// Buffers to use again.
    spare: Vec<Vec<u8>>,
}

struct Unsealed {
    /// Whole chunks, but for the last of all.
    piece: Vec<u8>,
    number: u64,
    last: bool,
}

impl<W: Write> Sealer<W> {
    pub(super) fn new(key: Key, output: W) -> Self {
        Self::with_threads(key, output, threads())
    }

    fn with_threads(key: Key, output: W, threads: usize) -> Self {
        let pool = Ordered::new(threads, move || {
            let key = key.clone();
            Ok(Box::new(move |job: Unsealed, _| {
                let cipher = key.cipher();
                let mut piece = job.piece;
                let count = piece.len().div_ceil(SEALED);
                for (n, slot) in piece.chunks_mut(SEALED).enumerate() {
                    let last = job.last && n + 1 == count;
                    cipher.seal(slot, job.number + n as u64, last)?;
                }
                Ok(piece)
            }))
        });
        Self {
            output,
            piece: Vec::new(),
            filled: 0,
            number: 0,
            pool,
            spare: Vec::new(),
        }
    }

    fn store(&mut self, sealed: Vec<u8>) -> io::Result<()> {
        self.output.write_all(&sealed)?;
        self.spare.push(sealed);
        Ok(())
    }

    /// Give the filled chunks to the threads, and write what they have done.
    fn give(&mut self, last: bool) -> io::Result<()> {
        while self.pool.is_full() {
            if let Some(sealed) = self.pool.next()? {
                self.store(sealed)?;
            }
        }
        while let Some(sealed) = self.pool.ready() {
            self.store(sealed?)?;
        }
        let mut piece = std::mem::take(&mut self.piece);
        // The last chunk may be short, or empty in an empty file.
        piece.resize(
            if last {
                self.filled + TAG
            } else {
                PIECE * SEALED
            },
            0,
        );
        let number = self.number;
        self.number += PIECE as u64;
        self.filled = 0;
        self.pool.give(
            Unsealed {
                piece,
                number,
                last,
            },
            last,
        )
    }

    /// Write the last chunk, which says that the file is complete.
    pub fn finish(mut self) -> io::Result<W> {
        self.give(true)?;
        while let Some(sealed) = self.pool.next()? {
            self.store(sealed)?;
        }
        Ok(self.output)
    }
}

impl<W: Write> Write for Sealer<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut left = buf;
        while !left.is_empty() {
            // The last chunk is never empty after others, so a full one waits for more.
            if self.filled % SEALED == CHUNK {
                if self.filled + TAG == PIECE * SEALED {
                    self.give(false)?;
                } else {
                    self.filled += TAG;
                }
            }
            if self.piece.is_empty() {
                self.piece = self.spare.pop().unwrap_or_default();
                self.piece.resize(PIECE * SEALED, 0);
            }
            let count = left.len().min(CHUNK - self.filled % SEALED);
            self.piece[self.filled..self.filled + count].copy_from_slice(&left[..count]);
            self.filled += count;
            left = &left[count..];
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

/// Decrypts a stream. What comes before damage is given out, and nothing after it.
pub(crate) struct Opener<R> {
    input: R,
    pool: Ordered<Sealed, Opened>,
    /// The number of the next chunk to read.
    number: u64,
    /// Why there is no more to read: the end, or an error.
    over: Option<io::Result<()>>,
    /// The last chunk was seen.
    complete: bool,
    plain: Vec<u8>,
    at: usize,
    /// An error for when `plain` is read.
    error: Option<io::Error>,
}

struct Sealed {
    piece: Vec<u8>,
    number: u64,
}

struct Opened {
    plain: Vec<u8>,
    last: bool,
    error: Option<io::Error>,
}

/// Decrypt a piece in place, up to the first chunk that is damaged.
fn open_piece(cipher: &Cipher, job: Sealed) -> Opened {
    let Sealed { mut piece, number } = job;
    let (mut plain, mut last, mut error) = (0, false, None);
    let count = piece.len().div_ceil(SEALED);
    let mut copy = Vec::new();
    for n in 0..count {
        if last {
            error = Some(damaged());
            break;
        }
        let from = n * SEALED;
        let to = piece.len().min(from + SEALED);
        let whole = to - from == SEALED;
        // Only its nonce tells whether a whole chunk is the last, and decryption that fails leaves
        // nothing to try the other one on.
        copy.clear();
        if whole {
            copy.extend_from_slice(&piece[from..to]);
        }
        let number = number + n as u64;
        let mut opened = cipher.open(&mut piece[plain..to], from - plain, number, !whole);
        last = !whole;
        if opened.is_err() && whole {
            piece[from..to].copy_from_slice(&copy);
            opened = cipher.open(&mut piece[plain..to], from - plain, number, true);
            last = true;
        }
        match opened {
            Ok(count) => plain += count,
            Err(damage) => {
                error = Some(damage);
                break;
            }
        }
    }
    piece.truncate(plain);
    Opened {
        plain: piece,
        last,
        error,
    }
}

impl<R: Read> Opener<R> {
    pub(super) fn new(key: Key, input: R) -> Self {
        Self::with_threads(key, input, threads())
    }

    fn with_threads(key: Key, input: R, threads: usize) -> Self {
        let pool = Ordered::new(threads, move || {
            let key = key.clone();
            Ok(Box::new(move |job, _| Ok(open_piece(&key.cipher(), job))))
        });
        Self {
            input,
            pool,
            number: 0,
            over: None,
            complete: false,
            plain: Vec::new(),
            at: 0,
            error: None,
        }
    }

    /// Read a piece and give it to the threads.
    fn read_piece(&mut self) -> io::Result<()> {
        // The buffer that was read last, to use again.
        let mut piece = std::mem::take(&mut self.plain);
        self.at = 0;
        piece.resize(PIECE * SEALED, 0);
        let mut filled = 0;
        while filled < piece.len() {
            match self.input.read(&mut piece[filled..]) {
                Ok(0) => {
                    self.over = Some(Ok(()));
                    break;
                }
                Ok(count) => filled += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    self.over = Some(Err(error));
                    // A chunk that was not read whole is not damaged.
                    filled -= filled % SEALED;
                    break;
                }
            }
        }
        if filled == 0 {
            return Ok(());
        }
        piece.truncate(filled);
        let number = self.number;
        self.number += PIECE as u64;
        self.pool
            .give(Sealed { piece, number }, self.over.is_some())
    }

    /// The next piece, from the threads. False at the end.
    fn next_piece(&mut self) -> io::Result<bool> {
        let opened = loop {
            // What is done comes first: reading more may have to wait for a pipe.
            if let Some(opened) = self.pool.ready() {
                break Some(opened?);
            }
            if self.over.is_some() || self.pool.is_full() {
                break self.pool.next()?;
            }
            self.read_piece()?;
        };
        let Some(opened) = opened else {
            return match self.over.take() {
                Some(Err(error)) => Err(error),
                _ if self.complete => {
                    self.over = Some(Ok(()));
                    Ok(false)
                }
                _ => Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the encrypted data is cut short",
                )),
            };
        };
        if self.complete {
            return Err(damaged());
        }
        self.complete = opened.last;
        self.plain = opened.plain;
        self.at = 0;
        self.error = opened.error;
        Ok(true)
    }
}

impl<R: Read> Read for Opener<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.at == self.plain.len() {
            // Whoever reads on after an error gets it again, never what follows the damage.
            if let Some(error) = &self.error {
                return Err(io::Error::new(error.kind(), error.to_string()));
            }
            match self.next_piece() {
                Ok(true) => {}
                Ok(false) => return Ok(0),
                Err(error) => {
                    self.error = Some(io::Error::new(error.kind(), error.to_string()));
                    return Err(error);
                }
            }
        }
        let count = buf.len().min(self.plain.len() - self.at);
        buf[..count].copy_from_slice(&self.plain[self.at..self.at + count]);
        self.at += count;
        Ok(count)
    }
}

/// The plaintext of an age file, readable at any offset. Each read decrypts and authenticates
/// the chunks it touches; the length comes from the last chunk, which is authenticated too.
pub(crate) struct Chunks {
    source: Arc<dyn Source>,
    /// Where the first chunk starts.
    start: u64,
    chunks: u64,
    key: Key,
    len: u64,
    /// The chunk that was last read in part, for the read after it.
    kept: Mutex<Option<(u64, Vec<u8>)>>,
}

impl Chunks {
    pub(super) fn new(source: Arc<dyn Source>, start: u64, key: Key) -> io::Result<Self> {
        let sealed = source.len().saturating_sub(start);
        let chunks = sealed.div_ceil(SEALED as u64);
        let mut this = Self {
            source,
            start,
            chunks,
            key,
            // Up to the last chunk, for now.
            len: chunks.saturating_sub(1) * CHUNK as u64,
            kept: Mutex::default(),
        };
        let last = chunks.checked_sub(1).ok_or_else(damaged)?;
        this.len += this.open(last, 1)?.len() as u64;
        Ok(this)
    }

    /// Decrypt `count` chunks from `first` on.
    fn open(&self, first: u64, count: usize) -> io::Result<Vec<u8>> {
        let start = self.start + first * SEALED as u64;
        let room = (count * SEALED) as u64;
        let mut buf = vec![0; room.min(self.source.len().saturating_sub(start)) as usize];
        let mut filled = 0;
        while filled < buf.len() {
            match self
                .source
                .read_at(&mut buf[filled..], start + filled as u64)
            {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(count) => filled += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        let cipher = self.key.cipher();
        let mut plain = 0;
        for n in 0..count {
            let from = n * SEALED;
            let to = filled.min(from + SEALED);
            let chunk = first + n as u64;
            let last = chunk + 1 == self.chunks;
            match cipher.open(&mut buf[plain..to], from - plain, chunk, last) {
                Ok(count) => plain += count,
                // The chunks before are good, and whoever wants this one asks again.
                Err(_) if n > 0 => break,
                Err(error) => return Err(error),
            }
        }
        buf.truncate(plain);
        Ok(buf)
    }

    pub(super) fn len(&self) -> u64 {
        self.len
    }

    pub(super) fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let wanted = buf
            .len()
            .min(usize::try_from(self.len.saturating_sub(offset)).unwrap_or(usize::MAX));
        let mut done = 0;
        while done < wanted {
            let at = offset + done as u64;
            let (chunk, skip) = (at / CHUNK as u64, (at % CHUNK as u64) as usize);
            let mut copy = |plain: &[u8]| {
                let count = (wanted - done).min(plain.len().saturating_sub(skip));
                buf[done..done + count].copy_from_slice(&plain[skip..skip + count]);
                count
            };
            let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some((_, plain)) = kept.as_ref().filter(|(kept, _)| *kept == chunk) {
                done += copy(plain);
                continue;
            }
            drop(kept);
            let count = (skip + wanted - done).div_ceil(CHUNK).min(PIECE);
            let mut plain = match self.open(chunk, count) {
                Ok(plain) => plain,
                Err(_) if done > 0 => break,
                Err(error) => return Err(error),
            };
            let copied = copy(&plain);
            if copied == 0 {
                return Err(damaged());
            }
            done += copied;
            let end = skip + copied;
            if end < plain.len() {
                let whole = end / CHUNK;
                plain.drain(..whole * CHUNK);
                *self.kept.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some((chunk + whole as u64, plain));
            }
        }
        Ok(done)
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;

    /// `plain` as the `age` crate encrypts it, on one thread: the header, the chunks, and their
    /// key.
    fn sealed_by_age(identity: &age::pq::Identity, plain: &[u8]) -> (Vec<u8>, Vec<u8>, Key) {
        let kept = RefCell::new(None);
        let recipient = identity.to_public();
        let keep = Keep {
            inner: &recipient as &dyn age::Recipient,
            kept: &kept,
        };
        let encryptor =
            age::Encryptor::with_recipients(std::iter::once(&keep as &dyn age::Recipient)).unwrap();
        let mut file = Vec::new();
        let mut writer = encryptor.wrap_output(&mut file).unwrap();
        writer.write_all(plain).unwrap();
        writer.finish().unwrap();
        let chunks = plain.len().div_ceil(CHUNK).max(1);
        let sealed = file.split_off(file.len() - plain.len() - chunks * TAG);
        let key = Key::new(&kept.take().unwrap(), &file[file.len() - SALT..]);
        (file, sealed, key)
    }

    /// What a reader gives out, and whether it reaches the end.
    fn read_all(mut reader: impl Read) -> (Vec<u8>, bool) {
        let mut plain = Vec::new();
        let complete = reader.read_to_end(&mut plain).is_ok();
        if !complete {
            assert!(reader.read(&mut [0]).is_err(), "nothing follows an error");
        }
        (plain, complete)
    }

    fn sample(len: usize) -> Vec<u8> {
        let mut state = 1u32;
        std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) as u8
        })
        .take(len)
        .collect()
    }

    #[test]
    fn threads_write_and_read_the_same_bytes_as_age() {
        let identity = age::pq::Identity::generate();
        let piece = PIECE * CHUNK;
        let plain = sample(9 * piece + 1);
        for len in [
            0,
            1,
            CHUNK - 1,
            CHUNK,
            CHUNK + 1,
            2 * CHUNK,
            piece - 1,
            piece,
            piece + 1,
            2 * piece,
            9 * piece + 1,
        ] {
            let plain = &plain[..len];
            let (header, sealed, key) = sealed_by_age(&identity, plain);
            for threads in [1, 3] {
                // Writes of any size.
                let mut writer = Sealer::with_threads(key.clone(), Vec::new(), threads);
                for part in plain.chunks(50_021) {
                    writer.write_all(part).unwrap();
                }
                assert!(
                    writer.finish().unwrap() == sealed,
                    "{len} on {threads} threads"
                );
                let reader = Opener::with_threads(key.clone(), &sealed[..], threads);
                assert!(read_all(reader) == (plain.to_vec(), true), "{len}");
            }
            let mut file = header.clone();
            file.extend_from_slice(&sealed);
            let source = Arc::new(super::super::tests::Bytes(file));
            let chunks = Chunks::new(source, header.len() as u64, key).unwrap();
            assert_eq!(chunks.len(), len as u64);
            for size in [1000, CHUNK, 3 * CHUNK + 7, 2 * piece] {
                for offset in [0, 1, CHUNK - 1, CHUNK, piece - 5, piece + 1, len] {
                    let mut buf = vec![0; size];
                    let count = chunks.read_at(&mut buf, offset as u64).unwrap();
                    let from = offset.min(len);
                    let wanted = &plain[from..len.min(from + size)];
                    assert!(&buf[..count] == wanted, "{size} at {offset} of {len}");
                }
            }
        }
    }

    /// Cut short, changed, repeated or continued, a file gives out what the `age` crate does.
    #[test]
    fn damage_ends_a_stream_where_it_does_for_age() {
        let identity = age::pq::Identity::generate();
        let piece = PIECE * SEALED;
        for len in [2 * CHUNK, PIECE * CHUNK, 2 * PIECE * CHUNK + 100] {
            let plain = sample(len);
            let (header, sealed, key) = sealed_by_age(&identity, &plain);
            let mut damaged = Vec::new();
            for cut in [
                0,
                5,
                TAG,
                SEALED,
                SEALED + 5,
                SEALED + TAG,
                piece,
                piece + 9,
            ] {
                damaged.push(sealed[..cut.min(sealed.len() - 1)].to_vec());
            }
            for at in [0, SEALED - 1, SEALED, piece - 1, piece, sealed.len() - 1] {
                let mut changed = sealed.clone();
                changed[at.min(sealed.len() - 1)] ^= 1;
                damaged.push(changed);
            }
            for more in [&sealed[..1], &sealed[..TAG], &sealed[..], &sealed[..SEALED]] {
                damaged.push([&sealed, more].concat());
            }
            for (n, damaged) in damaged.iter().enumerate() {
                let file = [&header, &damaged[..]].concat();
                let reference = age::Decryptor::new_buffered(&file[..])
                    .unwrap()
                    .decrypt(std::iter::once(&identity as &dyn age::Identity))
                    .unwrap();
                let expected = read_all(reference);
                assert!(!expected.1, "{len}, {n}");
                for threads in [1, 3] {
                    let reader = Opener::with_threads(key.clone(), &damaged[..], threads);
                    let found = read_all(reader);
                    assert!(
                        found == expected,
                        "{len}, {n}: {} bytes and not {}",
                        found.0.len(),
                        expected.0.len()
                    );
                }
            }
        }
    }

    #[test]
    fn an_error_of_the_input_comes_after_what_was_read() {
        struct Fails;
        impl Read for Fails {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::ConnectionReset, "gone"))
            }
        }
        let plain = sample(3 * CHUNK);
        let (_, sealed, key) = sealed_by_age(&age::pq::Identity::generate(), &plain);
        let input = sealed[..2 * SEALED + 9].chain(Fails);
        let mut reader = Opener::with_threads(key, input, 2);
        let mut read = Vec::new();
        let error = reader.read_to_end(&mut read).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
        assert!(read == plain[..2 * CHUNK]);
    }
}
