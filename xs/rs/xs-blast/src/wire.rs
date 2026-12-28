//! The datagrams, their keys and the socket: what both ends share.
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use aws_lc_rs::{hkdf, hmac};
use raptorq::ObjectTransmissionInformation;

use crate::Key;

pub const CHUNK: usize = 64 << 10;
pub const TAG: usize = 16;
pub const MAGIC: [u8; 2] = *b"XB";
pub const T_DATA: u8 = 1;
pub const T_FEEDBACK: u8 = 2;
pub const T_OPEN: u8 = 3;
pub const T_ACCEPT: u8 = 4;
pub const T_STATE: u8 = 5;
/// The flag of a FEEDBACK whose receiver holds everything and knows that it does.
pub const COMPLETE: u8 = 1;
/// magic 2, type 1, flags 1, stream 8.
pub const HEAD: usize = 12;
/// The head, then packet 8, time 4, chunk 8, length 4, symbol 4.
pub const DATA_HEADER: usize = HEAD + 28;
/// Datagrams handed to the kernel per system call where it takes several (sendmmsg).
pub const BATCH: usize = 32;
pub const MAX_NACKS: usize = 64;

pub fn head(kind: u8, stream: u64) -> Vec<u8> {
    let mut h = Vec::with_capacity(128);
    h.extend_from_slice(&MAGIC);
    h.push(kind);
    h.push(0);
    h.extend_from_slice(&stream.to_le_bytes());
    h
}

/// A datagram's type, stream and the rest. None: not one of ours.
pub fn parse_head(b: &[u8]) -> Option<(u8, u64, &[u8])> {
    let (head, rest) = b.split_at_checked(HEAD)?;
    let stream = u64::from_le_bytes(head[4..].try_into().ok()?);
    (head[..2] == MAGIC).then_some((head[2], stream, rest))
}

/// Tags every datagram that is not DATA. The type and the stream are under the tag.
pub struct Control(hmac::Key);

impl Control {
    pub fn seal(&self, mut datagram: Vec<u8>) -> Vec<u8> {
        let tag = hmac::sign(&self.0, &datagram);
        datagram.extend_from_slice(tag.as_ref());
        datagram
    }

    /// The datagram's body, without head and tag, if the tag is right.
    pub fn open<'a>(&self, datagram: &'a [u8]) -> Option<&'a [u8]> {
        let (signed, tag) = datagram.split_at_checked(datagram.len().checked_sub(32)?)?;
        hmac::verify(&self.0, signed, tag).ok()?;
        signed.get(HEAD..)
    }
}

/// The keys of one stream. Both ends put a random number into them, so that no two streams share a
/// key (chunk numbers are the nonces) and an old stream sent again is not taken for a new one.
pub struct StreamKeys {
    data: LessSafeKey,
    stream: u64,
    pub control: Control,
}

fn derive(key: &Key, salt: &[u8]) -> hkdf::Prk {
    hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(&key.0)
}

/// The key for the first two datagrams, before the receiver's number is known.
pub fn opening(key: &Key) -> Control {
    let prk = derive(key, b"xs-blast open");
    Control(prk.expand(&[b"control"], hmac::HMAC_SHA256).expect("a hash-sized key").into())
}

impl StreamKeys {
    pub fn new(key: &Key, stream: u64, receiver: u64) -> Self {
        let mut salt = [0u8; 16];
        salt[..8].copy_from_slice(&stream.to_le_bytes());
        salt[8..].copy_from_slice(&receiver.to_le_bytes());
        let prk = derive(key, &salt);
        let data: UnboundKey = prk.expand(&[b"data"], &AES_256_GCM).expect("an AES key").into();
        let control = prk.expand(&[b"control"], hmac::HMAC_SHA256).expect("a hash-sized key").into();
        StreamKeys { data: LessSafeKey::new(data), stream, control: Control(control) }
    }

    pub fn seal(&self, seq: u64, chunk: &mut Vec<u8>) {
        self.data.seal_in_place_append_tag(nonce(seq), Aad::from(self.stream.to_le_bytes()), chunk).expect("seal");
    }

    pub fn open(&self, seq: u64, chunk: &mut Vec<u8>) -> bool {
        let Ok(plain) = self.data.open_in_place(nonce(seq), Aad::from(self.stream.to_le_bytes()), chunk) else {
            return false;
        };
        let len = plain.len();
        chunk.truncate(len);
        true
    }
}

pub fn random() -> std::io::Result<u64> {
    let mut b = [0u8; 8];
    aws_lc_rs::rand::fill(&mut b).map_err(|_| std::io::Error::other("no random numbers"))?;
    Ok(u64::from_le_bytes(b))
}

fn nonce(seq: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&seq.to_le_bytes());
    Nonce::assume_unique_for_key(n)
}

/// A chunk's coding parameters: one source block of `len` bytes, padded to whole symbols of `symbol`
/// bytes (RaptorQ codes whole symbols; the last source symbol goes out padded with zeros as well).
pub fn oti(len: u32, symbol: u16) -> ObjectTransmissionInformation {
    ObjectTransmissionInformation::new(padded(len, symbol) as u64, symbol, 1, 1, 8)
}

pub fn padded(len: u32, symbol: u16) -> u32 {
    symbols_for(len, symbol) * symbol as u32
}

pub fn symbols_for(len: u32, symbol: u16) -> u32 {
    len.div_ceil(symbol as u32)
}

pub fn micros(epoch: Instant) -> u32 {
    epoch.elapsed().as_micros() as u32
}

pub fn socket(bind: SocketAddr) -> std::io::Result<UdpSocket> {
    let domain = if bind.is_ipv4() { socket2::Domain::IPV4 } else { socket2::Domain::IPV6 };
    let s = socket2::Socket::new(domain, socket2::Type::DGRAM, Some(socket2::Protocol::UDP))?;
    // Large buffers: at gigabit, 8 MiB is 60 ms of datagrams waiting to be sent or read.
    let _ = s.set_send_buffer_size(8 << 20);
    let _ = s.set_recv_buffer_size(8 << 20);
    s.bind(&bind.into())?;
    Ok(s.into())
}

/// Send datagrams; on Linux many per system call.
pub fn send_batch(sock: &UdpSocket, to: SocketAddr, datagrams: &[Vec<u8>]) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let addr: socket2::SockAddr = to.into();
        let mut iovs: Vec<libc::iovec> =
            datagrams.iter().map(|d| libc::iovec { iov_base: d.as_ptr() as *mut _, iov_len: d.len() }).collect();
        let mut msgs: Vec<libc::mmsghdr> = iovs
            .iter_mut()
            .map(|iov| {
                // SAFETY: an all-zero mmsghdr is valid; the fields set below point into live buffers.
                let mut m: libc::mmsghdr = unsafe { std::mem::zeroed() };
                m.msg_hdr.msg_name = addr.as_ptr() as *mut _;
                m.msg_hdr.msg_namelen = addr.len();
                m.msg_hdr.msg_iov = iov;
                m.msg_hdr.msg_iovlen = 1;
                m
            })
            .collect();
        let mut sent = 0;
        while sent < msgs.len() {
            // SAFETY: msgs[sent..] are initialised headers over buffers that outlive the call.
            let n = unsafe { libc::sendmmsg(sock.as_raw_fd(), msgs[sent..].as_mut_ptr(), (msgs.len() - sent) as u32, 0) };
            if n < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::WouldBlock || error.raw_os_error() == Some(libc::ENOBUFS) {
                    std::thread::sleep(Duration::from_micros(50));
                    continue;
                }
                return Err(error);
            }
            sent += n as usize;
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        for d in datagrams {
            loop {
                match sock.send_to(d, to) {
                    Ok(_) => break,
                    // ENOBUFS (55 on macOS): the interface queue is full; wait for it rather than drop.
                    Err(e) if e.raw_os_error() == Some(55) || e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_micros(50));
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }
}

pub struct Reader<'a>(pub &'a [u8]);
impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, tail) = self.0.split_at_checked(N)?;
        self.0 = tail;
        head.try_into().ok()
    }
    pub fn u16(&mut self) -> Option<u16> {
        self.take::<2>().map(u16::from_le_bytes)
    }
    pub fn u32(&mut self) -> Option<u32> {
        self.take::<4>().map(u32::from_le_bytes)
    }
    pub fn u64(&mut self) -> Option<u64> {
        self.take::<8>().map(u64::from_le_bytes)
    }
}
