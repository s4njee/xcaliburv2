//! A TCP lane that left rustls, and perhaps the process that accepted it.
//!
//! rustls keeps a connection in memory that no other process can have. After the handshake, TLS 1.3
//! is two counters and two keys, so another process of the same user can go on with those. The same
//! process gains too: rustls reads 4 KiB at a time and copies the data twice more. This code only
//! sends and receives application data. A change of keys ends the lane, and its user takes
//! another.

use std::io::{self, Read};
use std::ops::Range;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::task::{Context as TaskContext, Poll, ready};

use anyhow::{Context, Result, ensure};
use aws_lc_rs::aead::{AES_256_GCM, Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use rustls::ConnectionTrafficSecrets;
use tokio::io::{AsyncBufRead, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio_rustls::TlsStream;
use zeroize::{Zeroize, Zeroizing};

use crate::{LaneCipher, LaneStream};

const HEADER: usize = 5;
const TAG: usize = 16;
const KEY: usize = 32;
const IV: usize = 12;
/// The most data in one record.
const PLAIN: usize = 16 << 10;
/// The most that may follow a header: data, its type, padding and the tag.
const SEALED: usize = PLAIN + 256;
const ALERT: u8 = 21;
const DATA: u8 = 23;
const CLOSE_NOTIFY: [u8; 2] = [1, 0];
/// rustls changes its AES keys after this many records, which is 256 GiB.
const MOST_AES_RECORDS: u64 = 1 << 24;
/// How much to read at once. rustls asks for 4 KiB, which would be a system call each.
const READ: usize = 256 << 10;
/// How much may wait in a writer for the kernel before it takes no more.
const MOST_WAITING: usize = 256 << 10;
/// Pieces shorter than this are copied together into one record. A longer one is encrypted from
/// where it is, which saves a copy of the bulk of what is sent.
const GATHER: usize = 512;

/// Follows the records that pass, to know where one ends.
#[derive(Default)]
struct Boundary {
    header: [u8; HEADER],
    seen: usize,
    left: usize,
}

impl Boundary {
    /// How many of these bytes belong to the present record.
    fn pass(&mut self, bytes: &[u8]) -> usize {
        let mut passed = 0;
        if self.left == 0 {
            passed = (HEADER - self.seen).min(bytes.len());
            self.header[self.seen..][..passed].copy_from_slice(&bytes[..passed]);
            self.seen += passed;
            if self.seen < HEADER {
                return passed;
            }
            self.seen = 0;
            self.left = u16::from_be_bytes([self.header[3], self.header[4]]).into();
        }
        let body = self.left.min(bytes.len() - passed);
        self.left -= body;
        passed + body
    }

    fn between(&self) -> bool {
        self.seen == 0 && self.left == 0
    }
}

/// The socket below rustls.
pub struct LaneSocket {
    inner: BufReader<TcpStream>,
    /// For a lane that may be detached. rustls then never gets parts of two records at once, so
    /// whenever it has something to say, it has read whole records and keeps nothing back.
    boundary: Option<Boundary>,
}

impl LaneSocket {
    pub(crate) fn dialed(tcp: TcpStream) -> Self {
        Self {
            inner: BufReader::with_capacity(READ, tcp),
            boundary: None,
        }
    }

    /// For a lane that can be detached.
    pub(crate) fn followed(tcp: TcpStream) -> Self {
        Self {
            boundary: Some(Boundary::default()),
            ..Self::dialed(tcp)
        }
    }

    pub fn tcp(&self) -> &TcpStream {
        self.inner.get_ref()
    }
}

impl AsyncRead for LaneSocket {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let Self { inner, boundary } = self.get_mut();
        let data = ready!(Pin::new(&mut *inner).poll_fill_buf(cx))?;
        let data = &data[..data.len().min(buffer.remaining())];
        let count = boundary
            .as_mut()
            .map_or(data.len(), |boundary| boundary.pass(data));
        buffer.put_slice(&data[..count]);
        Pin::new(inner).consume(count);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for LaneSocket {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, bytes)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        bytes: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bytes)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

struct Secrets {
    cipher: LaneCipher,
    sequence: u64,
    key: [u8; KEY],
    iv: [u8; IV],
}

impl Drop for Secrets {
    fn drop(&mut self) {
        self.key.zeroize();
        self.iv.zeroize();
    }
}

impl Secrets {
    const BYTES: usize = 8 + KEY + IV;

    fn new((sequence, secrets): &(u64, ConnectionTrafficSecrets)) -> Result<Self> {
        let (cipher, key, iv) = match secrets {
            ConnectionTrafficSecrets::Aes256Gcm { key, iv } => (LaneCipher::Aes256Gcm, key, iv),
            ConnectionTrafficSecrets::Chacha20Poly1305 { key, iv } => {
                (LaneCipher::ChaCha20Poly1305, key, iv)
            }
            _ => anyhow::bail!("unexpected TCP lane cipher"),
        };
        Ok(Self {
            cipher,
            sequence: *sequence,
            key: key.as_ref().try_into()?,
            iv: iv.as_ref().try_into()?,
        })
    }

    fn write(&self, bytes: &mut Vec<u8>) {
        bytes.extend_from_slice(&self.sequence.to_be_bytes());
        bytes.extend_from_slice(&self.key);
        bytes.extend_from_slice(&self.iv);
    }

    fn read(cipher: LaneCipher, bytes: &[u8]) -> Result<Self> {
        Ok(Self {
            cipher,
            sequence: u64::from_be_bytes(bytes[..8].try_into()?),
            key: bytes[8..][..KEY].try_into()?,
            iv: bytes[8 + KEY..][..IV].try_into()?,
        })
    }
}

/// What a process needs, beside the socket, to go on with a lane. It holds the keys, so it may only
/// travel over a private socket.
pub struct DetachedLane {
    cipher: LaneCipher,
    send: Secrets,
    receive: Secrets,
    /// Received and not read yet, in the clear.
    plain: Zeroizing<Vec<u8>>,
    /// The same, as it came.
    sealed: Vec<u8>,
}

impl DetachedLane {
    /// Take a lane from rustls: an accepted one, or one of a [`LaneClient::detachable`].
    ///
    /// [`LaneClient::detachable`]: crate::LaneClient::detachable
    pub async fn new(mut lane: LaneStream) -> Result<(TcpStream, Self)> {
        lane.flush().await?;
        let mut plain = Zeroizing::new(Vec::new());
        let rest = match &mut lane {
            TlsStream::Client(lane) => lane.get_mut().1.reader().read_to_end(&mut plain),
            TlsStream::Server(lane) => lane.get_mut().1.reader().read_to_end(&mut plain),
        };
        match rest {
            Err(error) if error.kind() != io::ErrorKind::WouldBlock => return Err(error.into()),
            _ => {}
        }
        let (socket, secrets) = match lane {
            TlsStream::Client(lane) => {
                let (socket, tls) = lane.into_inner();
                (socket, tls.dangerous_extract_secrets()?)
            }
            TlsStream::Server(lane) => {
                let (socket, tls) = lane.into_inner();
                (socket, tls.dangerous_extract_secrets()?)
            }
        };
        ensure!(
            socket.boundary.is_some_and(|boundary| boundary.between()),
            "a TLS record is incomplete"
        );
        let send = Secrets::new(&secrets.tx)?;
        let receive = Secrets::new(&secrets.rx)?;
        let sealed = socket.inner.buffer().to_vec();
        Ok((
            socket.inner.into_inner(),
            Self {
                cipher: send.cipher,
                send,
                receive,
                plain,
                sealed,
            },
        ))
    }

    pub fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        // Never reallocated, which would leave a copy of the keys.
        let mut bytes = Zeroizing::new(Vec::with_capacity(
            1 + 2 * Secrets::BYTES + 4 + self.plain.len() + self.sealed.len(),
        ));
        bytes.push(match self.cipher {
            LaneCipher::Aes256Gcm => 0,
            LaneCipher::ChaCha20Poly1305 => 1,
        });
        self.send.write(&mut bytes);
        self.receive.write(&mut bytes);
        bytes.extend_from_slice(&(self.plain.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&self.plain);
        bytes.extend_from_slice(&self.sealed);
        bytes
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let (head, rest) = bytes
            .split_at_checked(1 + 2 * Secrets::BYTES)
            .context("short TCP lane state")?;
        let cipher = match head[0] {
            0 => LaneCipher::Aes256Gcm,
            1 => LaneCipher::ChaCha20Poly1305,
            _ => anyhow::bail!("unknown TCP lane cipher"),
        };
        let (count, rest) = rest
            .split_first_chunk::<4>()
            .context("short TCP lane state")?;
        let (plain, sealed) = rest
            .split_at_checked(u32::from_be_bytes(*count) as usize)
            .context("short TCP lane state")?;
        Ok(Self {
            cipher,
            send: Secrets::read(cipher, &head[1..][..Secrets::BYTES])?,
            receive: Secrets::read(cipher, &head[1 + Secrets::BYTES..])?,
            plain: Zeroizing::new(plain.to_vec()),
            sealed: sealed.to_vec(),
        })
    }

    /// Go on with the lane on its socket.
    pub fn resume(self, tcp: TcpStream) -> Result<(LaneReader, LaneWriter)> {
        let (input, output) = tcp.into_split();
        let mut buffer = vec![0; READ.max(self.sealed.len())];
        buffer[..self.sealed.len()].copy_from_slice(&self.sealed);
        Ok((
            LaneReader {
                input,
                key: Key::new(&self.receive)?,
                earlier: self.plain,
                given: 0,
                open: 0..0,
                held: 0..self.sealed.len(),
                buffer,
                closed: false,
                count: LaneCount::default(),
            },
            LaneWriter {
                output,
                key: Key::new(&self.send)?,
                sealed: Outgoing::default(),
                written: 0,
                ended: false,
                count: LaneCount::default(),
            },
        ))
    }
}

/// The key of one direction. Its counter makes every nonce, so there must be only one of these.
struct Key {
    key: LessSafeKey,
    iv: [u8; IV],
    sequence: u64,
    most: u64,
}

impl Key {
    fn new(secrets: &Secrets) -> Result<Self> {
        let (algorithm, most) = match secrets.cipher {
            LaneCipher::Aes256Gcm => (&AES_256_GCM, MOST_AES_RECORDS),
            LaneCipher::ChaCha20Poly1305 => (&CHACHA20_POLY1305, u64::MAX),
        };
        Ok(Self {
            key: LessSafeKey::new(UnboundKey::new(algorithm, &secrets.key)?),
            iv: secrets.iv,
            sequence: secrets.sequence,
            most,
        })
    }

    fn nonce(&mut self) -> io::Result<Nonce> {
        if self.sequence >= self.most {
            return Err(io::Error::other("the TCP lane needs new keys"));
        }
        let mut nonce = self.iv;
        for (byte, count) in nonce[IV - 8..].iter_mut().zip(self.sequence.to_be_bytes()) {
            *byte ^= count;
        }
        self.sequence += 1;
        Ok(Nonce::assume_unique_for_key(nonce))
    }

    /// Append one record.
    fn seal(
        &mut self,
        kind: u8,
        data: &mut Pieces<'_, '_>,
        output: &mut Outgoing,
    ) -> io::Result<()> {
        let nonce = self.nonce()?;
        let count = data.record(PLAIN);
        let length = (count + 1 + TAG) as u16;
        let [high, low] = length.to_be_bytes();
        let header = [DATA, 3, 3, high, low];
        let (head, body) = output.room(HEADER + count + 1 + TAG).split_at_mut(HEADER);
        head.copy_from_slice(&header);
        let (sealed, kind_and_tag) = body.split_at_mut(count);
        let aad = Aad::from(header);
        let done = match data.whole(count) {
            Some(plain) => {
                self.key
                    .seal_out_of_place_scatter(nonce, aad, plain, sealed, &[kind], kind_and_tag)
            }
            None => {
                data.copy(sealed);
                self.key
                    .seal_in_place_scatter(nonce, aad, sealed, &[kind], kind_and_tag)
            }
        };
        data.skip(count);
        done.map_err(|_| io::Error::other("cannot encrypt"))
    }

    /// The type and the length of what one record holds. The data takes the record's place.
    fn open(&mut self, record: &mut [u8]) -> io::Result<(u8, usize)> {
        let nonce = self.nonce()?;
        let (header, body) = record.split_at_mut(HEADER);
        let data = self
            .key
            .open_in_place(nonce, Aad::from(&*header), body)
            .map_err(|_| broken("a TLS record does not match its tag"))?;
        // Zeros may follow the type.
        let end = data
            .iter()
            .rposition(|&byte| byte != 0)
            .ok_or_else(|| broken("a TLS record has no type"))?;
        Ok((data[end], end))
    }
}

fn broken(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

/// Several slices, taken as one.
struct Pieces<'a, 'b> {
    rest: &'a [&'b [u8]],
    /// Taken from the first of them.
    at: usize,
    left: usize,
}

impl<'a, 'b> Pieces<'a, 'b> {
    fn new(rest: &'a [&'b [u8]]) -> Self {
        Self {
            rest,
            at: 0,
            left: rest.iter().map(|piece| piece.len()).sum(),
        }
    }

    /// How much the next record holds: at most `most`, and either all of one long piece or only
    /// short ones.
    fn record(&self, most: usize) -> usize {
        let mut count = 0;
        let mut at = self.at;
        for piece in self.rest {
            let length = piece.len() - at;
            at = 0;
            if length >= GATHER {
                return if count == 0 { length.min(most) } else { count };
            }
            count += length;
            if count >= most {
                return most;
            }
        }
        count
    }

    /// The next `count` bytes, if one piece holds them.
    fn whole(&self, count: usize) -> Option<&'b [u8]> {
        let mut at = self.at;
        for piece in self.rest {
            if at < piece.len() {
                return piece.get(at..at + count);
            }
            at = 0;
        }
        None
    }

    /// Copy the next bytes, as many as `output` holds, without taking them.
    fn copy(&self, output: &mut [u8]) {
        let mut filled = 0;
        let mut at = self.at;
        for piece in self.rest {
            let part = (piece.len() - at).min(output.len() - filled);
            output[filled..filled + part].copy_from_slice(&piece[at..at + part]);
            filled += part;
            at = 0;
        }
    }

    fn skip(&mut self, mut count: usize) {
        self.left -= count;
        while count > 0
            || self
                .rest
                .first()
                .is_some_and(|piece| self.at == piece.len())
        {
            let part = (self.rest[0].len() - self.at).min(count);
            count -= part;
            self.at += part;
            if self.at == self.rest[0].len() {
                self.rest = &self.rest[1..];
                self.at = 0;
            }
        }
    }
}

/// Records that wait to be sent. The bytes after them were written before and stay, so that a
/// record is sealed into them without zeroing them first.
#[derive(Default)]
struct Outgoing {
    bytes: Vec<u8>,
    end: usize,
}

impl Outgoing {
    fn room(&mut self, count: usize) -> &mut [u8] {
        let start = self.end;
        self.end += count;
        if self.bytes.len() < self.end {
            self.bytes.resize(self.end, 0);
        }
        &mut self.bytes[start..self.end]
    }

    fn len(&self) -> usize {
        self.end
    }

    fn clear(&mut self) {
        self.end = 0;
    }
}

impl std::ops::Deref for Outgoing {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes[..self.end]
    }
}

/// Counts data bytes, for a process that reports them.
#[derive(Clone, Default)]
pub struct LaneCount(Arc<AtomicU64>);

impl LaneCount {
    fn add(&self, count: usize) {
        self.0.fetch_add(count as u64, Relaxed);
    }

    /// The bytes since the last call.
    pub fn take(&self) -> u64 {
        self.0.swap(0, Relaxed)
    }
}

pub struct LaneReader {
    input: OwnedReadHalf,
    key: Key,
    /// What the former owner had read already, and how much of that was given out.
    earlier: Zeroizing<Vec<u8>>,
    given: usize,
    buffer: Vec<u8>,
    /// Data of the last record that was opened.
    open: Range<usize>,
    /// What came after it, as it came.
    held: Range<usize>,
    closed: bool,
    count: LaneCount,
}

impl LaneReader {
    pub fn count(&self) -> LaneCount {
        self.count.clone()
    }

    /// Open the next record if it is here.
    fn next(&mut self) -> io::Result<bool> {
        let Some(header) = self.buffer[self.held.clone()].first_chunk::<HEADER>() else {
            return Ok(false);
        };
        let length = usize::from(u16::from_be_bytes([header[3], header[4]]));
        if header[0] != DATA || length > SEALED {
            return Err(broken("invalid TLS record"));
        }
        if self.held.len() < HEADER + length {
            return Ok(false);
        }
        let start = self.held.start;
        self.held.start += HEADER + length;
        let (kind, count) = self.key.open(&mut self.buffer[start..self.held.start])?;
        let data = start + HEADER..start + HEADER + count;
        match kind {
            DATA => self.open = data,
            ALERT if self.buffer[data.clone()] == CLOSE_NOTIFY => self.closed = true,
            ALERT => return Err(broken("the peer reported a TLS error")),
            // It changes its keys, which no lane lives long enough for, or sends what only rustls
            // would understand.
            _ => return Err(broken("unexpected TLS message")),
        }
        Ok(true)
    }
}

impl AsyncRead for LaneReader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        output: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            let earlier = &this.earlier[this.given..];
            if !earlier.is_empty() {
                let count = earlier.len().min(output.remaining());
                output.put_slice(&earlier[..count]);
                this.given += count;
                this.count.add(count);
                return Poll::Ready(Ok(()));
            }
            if !this.open.is_empty() {
                let count = this.open.len().min(output.remaining());
                output.put_slice(&this.buffer[this.open.start..][..count]);
                this.open.start += count;
                this.count.add(count);
                return Poll::Ready(Ok(()));
            }
            if this.closed || output.remaining() == 0 {
                return Poll::Ready(Ok(()));
            }
            if this.next()? {
                continue;
            }
            // Only a part of one record is left.
            this.buffer.copy_within(this.held.clone(), 0);
            this.held = 0..this.held.len();
            let mut space = ReadBuf::new(&mut this.buffer[this.held.end..]);
            ready!(Pin::new(&mut this.input).poll_read(cx, &mut space))?;
            let count = space.filled().len();
            if count == 0 {
                // The sender says when it is done, so this was cut.
                return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
            }
            this.held.end += count;
        }
    }
}

pub struct LaneWriter {
    output: OwnedWriteHalf,
    key: Key,
    sealed: Outgoing,
    written: usize,
    /// Whether the peer is being told that nothing follows.
    ended: bool,
    count: LaneCount,
}

impl LaneWriter {
    pub fn count(&self) -> LaneCount {
        self.count.clone()
    }

    /// Encrypt this data, to be sent by `flush`. The caller limits how much waits.
    pub fn push(&mut self, data: &[&[u8]]) -> io::Result<()> {
        let mut data = Pieces::new(data);
        self.count.add(data.left);
        while data.left > 0 {
            self.key.seal(DATA, &mut data, &mut self.sealed)?;
        }
        Ok(())
    }

    fn poll_send(&mut self, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        while self.written < self.sealed.len() {
            let rest = &self.sealed[self.written..];
            // Counted at once, so that nothing is sent twice if this wait is given up.
            self.written += match ready!(Pin::new(&mut self.output).poll_write(cx, rest))? {
                0 => return Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
                count => count,
            };
        }
        self.sealed.clear();
        self.written = 0;
        Poll::Ready(Ok(()))
    }

    /// Send what was pushed.
    pub async fn flush(&mut self) -> io::Result<()> {
        std::future::poll_fn(|cx| self.poll_send(cx)).await
    }

    /// Send what was pushed, and say that nothing follows.
    pub async fn finish(mut self) -> io::Result<()> {
        self.shutdown().await
    }
}

/// As with rustls, a write takes the data and sends what the kernel has room for. The rest goes
/// with the next write or a flush.
impl AsyncWrite for LaneWriter {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.poll_write_vectored(cx, &[io::IoSlice::new(data)])
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        data: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        if self.sealed.len() - self.written >= MOST_WAITING {
            ready!(self.poll_send(cx))?;
        }
        let data: Vec<&[u8]> = data.iter().map(|piece| &**piece).collect();
        self.push(&data)?;
        if let Poll::Ready(result) = self.poll_send(cx) {
            result?;
        }
        Poll::Ready(Ok(data.iter().map(|piece| piece.len()).sum()))
    }

    fn is_write_vectored(&self) -> bool {
        true
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        self.poll_send(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        if !self.ended {
            let this = &mut *self;
            this.key
                .seal(ALERT, &mut Pieces::new(&[&CLOSE_NOTIFY]), &mut this.sealed)?;
            this.ended = true;
        }
        ready!(self.poll_send(cx))?;
        Pin::new(&mut self.output).poll_shutdown(cx)
    }
}

#[cfg(test)]
#[path = "records_tests.rs"]
mod tests;
