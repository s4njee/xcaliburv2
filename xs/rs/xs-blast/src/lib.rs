//! One byte stream over UDP, sent at a rate instead of through a congestion window. For long, fast
//! links, where TCP and QUIC wait on round trips. See README.md for the design and the wire format.
//!
//! [`Sender`] is a [`Write`](std::io::Write) and [`Receiver`] a [`Read`](std::io::Read). Both ends
//! hold the same [`Key`], which the caller gets to them some other way.
//!
//! ```
//! use std::io::{Read, Write};
//! use xs_blast::{Key, Receiver, ReceiveOptions, SendOptions, Sender};
//!
//! let key = Key::random()?;
//! let mut receiver = Receiver::bind("127.0.0.1:0".parse().unwrap(), &key, ReceiveOptions::default())?;
//! let to = receiver.local_addr();
//! let reading = std::thread::spawn(move || {
//!     let mut all = Vec::new();
//!     receiver.read_to_end(&mut all).map(|_| all)
//! });
//!
//! // Start at 50 Mb/s and never go over 100.
//! let options = SendOptions { rate_mbps: 50.0, max_rate_mbps: 100.0, ..SendOptions::default() };
//! let mut sender = Sender::connect(to, &key, options)?;
//! sender.write_all(b"hello")?;
//! let sent = sender.finish()?;
//!
//! assert_eq!(sent.bytes, 5);
//! assert_eq!(reading.join().unwrap()?, b"hello");
//! # std::io::Result::Ok(())
//! ```
//!
//! # What a caller can rely on
//!
//! - The receiver hands out bytes in order, and only after checking them against the key. It
//!   reports the end of the stream only when the sender called [`Sender::finish`] and every byte
//!   arrived. A sender that is dropped or dies gives the reader an error, never a short stream.
//! - [`Sender::finish`] succeeds once the receiver holds every byte. The program at the other end
//!   may not have read or stored them yet. If the connection breaks at the very end it can fail
//!   although everything arrived.
//! - A key may be used for several streams, one after another. A recorded stream sent again is refused.
//! - Neither end waits for ever on a peer that has gone: see the `timeout` options.
//!
//! The stream takes what the rate allows, and yields to other traffic only by slowing down when
//! packets are lost or delayed.
mod recv;
mod send;
mod wire;

pub use recv::{ReceiveOptions, ReceiveStats, Receiver};
pub use send::{SendOptions, SendStats, Sender};

/// The secret both ends share. It cannot be printed.
#[derive(Clone)]
pub struct Key([u8; 32]);

impl Key {
    pub fn new(bytes: [u8; 32]) -> Self {
        Key(bytes)
    }

    pub fn random() -> std::io::Result<Self> {
        let mut bytes = [0; 32];
        aws_lc_rs::rand::fill(&mut bytes).map_err(|_| std::io::Error::other("no random numbers"))?;
        Ok(Key(bytes))
    }

    /// From 64 hex digits. None if it is anything else.
    pub fn from_hex(hex: &str) -> Option<Self> {
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut bytes = [0; 32];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(Key(bytes))
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}
