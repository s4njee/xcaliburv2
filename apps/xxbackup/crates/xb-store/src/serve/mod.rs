//! The protocol of `xxbackup serve`: frames of xs-wire over a stream, which
//! is the standard input and output of an ssh session.
//!
//! Each side starts with HELLO. Then the client sends requests with numbers
//! of its choice, as many as it wants at a time, and gets one answer for
//! each in any order. Every request can be repeated after the connection is
//! lost. Integers are LEB128 and strings have their length before them.
//!
//! | Frame | Content |
//! |---|---|
//! | `HELLO` to the server | `"xxbackup"`, version, path |
//! | `HELLO` to the client | `"xxbackup"`, version, features |
//! | `REFUSED` | why, as text. The connection ends |
//! | a request, see [`Op`] | number, then what the request needs |
//! | `DONE` | number, then the result |
//! | `FAILED` | number, kind of error, message |
//! | `BROKEN` | the UDP stream of the client broke off, and what was on it may be lost |

mod client;
mod fast;
mod server;

pub use client::{Connection, ServeStore};
pub use server::{ServeOptions, serve};

use std::io::{self, ErrorKind};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use xs_wire::codec::{DecodeError, Decoder, Encoder};
use xs_wire::frame::FrameError;

const PROTOCOL: &str = "xxbackup";
const VERSION: u64 = 1;
/// The server deletes nothing.
const APPEND_ONLY: u64 = 1;
/// The server takes data over UDP, see [`fast`].
const UDP: u64 = 2;

const HELLO: u8 = 1;
const REFUSED: u8 = 2;
const DONE: u8 = 3;
const FAILED: u8 = 4;
const BROKEN: u8 = 5;

/// Data in one frame. A window of these is on its way at a time.
const CHUNK: usize = 1 << 20;
/// Names in one answer, in bytes.
const NAMES: usize = 1 << 20;
/// The rest of a frame is numbers, a key and a digest.
const MAX_FRAME: u32 = (CHUNK + (64 << 10)) as u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Op {
    /// Key, BLAKE3, data: store a small object.
    Put = 16,
    /// Name, offset, data: part of a larger one.
    Write,
    /// Name, key, size, BLAKE3: make an object of it.
    Publish,
    /// Name: forget it.
    Abort,
    /// Key, start, length. Gives the size of the object and the data.
    Read,
    /// Key. Gives size, seconds and nanoseconds.
    Stat,
    /// Prefix, the last key so far. Gives the next keys.
    List,
    /// The same, with what `Stat` gives after each key.
    ListStats,
    /// 1 for snapshots, 0 for checkpoints, and the last name so far.
    Names,
    /// Key.
    Delete,
    /// Seconds and nanoseconds. Gives how many files went.
    Clean,
    /// Version. Gives a port and a key, where `Write` can go too.
    Udp,
}

impl Op {
    fn from_kind(kind: u8) -> Option<Self> {
        use Op::*;
        [
            Put, Write, Publish, Abort, Read, Stat, List, ListStats, Names, Delete, Clean, Udp,
        ]
        .into_iter()
        .find(|op| *op as u8 == kind)
    }
}

/// The errors that mean something to the other side.
const KINDS: [(u8, ErrorKind); 10] = [
    (1, ErrorKind::NotFound),
    (2, ErrorKind::AlreadyExists),
    (3, ErrorKind::PermissionDenied),
    (4, ErrorKind::InvalidInput),
    (5, ErrorKind::InvalidData),
    (6, ErrorKind::UnexpectedEof),
    (7, ErrorKind::StorageFull),
    (8, ErrorKind::QuotaExceeded),
    (9, ErrorKind::Unsupported),
    (10, ErrorKind::ReadOnlyFilesystem),
];

fn number_of(kind: ErrorKind) -> u8 {
    KINDS
        .iter()
        .find(|(_, known)| *known == kind)
        .map_or(0, |(number, _)| *number)
}

fn kind_of(number: u8) -> ErrorKind {
    KINDS
        .iter()
        .find(|(known, _)| *known == number)
        .map_or(ErrorKind::Other, |(_, kind)| *kind)
}

fn bad(error: DecodeError) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, format!("bad message: {error}"))
}

fn broken(error: FrameError) -> io::Error {
    match error {
        FrameError::Io(error) => error,
        error => io::Error::new(ErrorKind::ConnectionAborted, error.to_string()),
    }
}

fn put_time(out: &mut Encoder, time: SystemTime) {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    out.var(since.as_secs())
        .var(u64::from(since.subsec_nanos()));
}

fn get_time(input: &mut Decoder<'_>) -> io::Result<SystemTime> {
    let (seconds, nanos) = (input.var().map_err(bad)?, input.var().map_err(bad)?);
    u32::try_from(nanos)
        .ok()
        .filter(|nanos| *nanos < 1_000_000_000)
        .and_then(|nanos| UNIX_EPOCH.checked_add(Duration::new(seconds, nanos)))
        .ok_or_else(|| bad(DecodeError::Invalid("impossible time".into())))
}

fn get_digest(input: &mut Decoder<'_>) -> io::Result<blake3::Hash> {
    let bytes = input.raw(blake3::OUT_LEN).map_err(bad)?;
    Ok(blake3::Hash::from_slice(bytes).expect("the length is right"))
}
