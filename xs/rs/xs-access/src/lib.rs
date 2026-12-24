//! Reading a library on another computer: the media source of `xs/mc.md`.
//!
//! The server offers folders by name ([`Request::Roots`]) to the clients it knows, and nothing in
//! the protocol writes. Both ends are iroh endpoints, so a client dials the server by its public
//! key on any network.
//!
//! The protocol is apart from xs's transfers, under a name of its own in the TLS handshake
//! ([`ALPN`]), so that neither can be mistaken for the other, and a change that an older end could
//! not read gets a new name.
//!
//! Each request is a QUIC stream of its own: one frame from the client, then the answer's frames,
//! the last of which is [`END`] or [`ERROR`]. A client that no longer wants an answer stops the
//! stream, and the server stops the work. Frames are xs-wire's: a little-endian `u32` length, a
//! type byte, the payload.
//!
//! | Request | Answer |
//! | --- | --- |
//! | ROOTS | ROOT… |
//! | STAT root path | ENTRIES with one entry, whose path is empty |
//! | LIST root path recursive | ENTRIES… and UNREADABLE…, in no particular order |
//! | OPEN root path | OPENED: a handle and the file's entry |
//! | READ handle offset length | DATA…; shorter than asked for only at the file's end |
//! | CLOSE handle | nothing |
//! | PAIR code name | nothing: the device is known from now on |
//! | WATCH root cursor | CHANGES…, one each time something changed, until the client stops it |
//!
//! Paths are bytes, relative to their root, with `/` between names. The empty path is the root.

// A client alone does not write answers.
#![cfg_attr(not(feature = "server"), allow(dead_code))]

use xs_wire::{DecodeError, Decoder, Encoder};

#[cfg(feature = "server")]
mod beneath;
pub mod client;
#[cfg(feature = "server")]
mod list;
#[cfg(feature = "server")]
pub mod pairing;
#[cfg(feature = "server")]
pub mod server;
#[cfg(feature = "server")]
mod watch;

pub use client::{Client, File, Listing, Watch};

pub const ALPN: &[u8] = b"xs-access/1";

pub(crate) const ENTRIES: u8 = 0x20;
pub(crate) const ROOT: u8 = 0x21;
pub(crate) const UNREADABLE: u8 = 0x22;
pub(crate) const OPENED: u8 = 0x23;
pub(crate) const DATA: u8 = 0x24;
pub(crate) const CHANGES: u8 = 0x25;
pub(crate) const END: u8 = 0x2e;
pub(crate) const ERROR: u8 = 0x2f;

/// The most that one READ may ask for.
pub const MAX_READ: u64 = 16 << 20;
/// The most file content in one DATA frame.
pub(crate) const CHUNK: usize = 1 << 20;
/// The most that a request may hold: its path is at most 4 KiB on any system.
pub(crate) const MAX_REQUEST: usize = 16 << 10;
/// The most that a frame of an answer may hold.
pub(crate) const MAX_ANSWER: usize = 2 << 20;

/// Why the server closed a connection, in QUIC's close code.
pub const NOT_ALLOWED: u32 = 1;

/// Why a request was not answered. The codes below 64 are refusals, for which asking again
/// changes nothing; the others are failures, which may pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Code {
    NotFound = 1,
    /// The server's user may not read it.
    Denied = 2,
    /// `..`, or a link that leads out of the root.
    Outside = 3,
    /// No such root, or not for this client.
    NoRoot = 4,
    /// The handle was closed, or closed for newer ones: open the file again.
    NoHandle = 5,
    /// Not a file, for OPEN, or not a folder, for LIST.
    WrongKind = 6,
    BadRequest = 7,
    /// After a lost connection the path is another file, or has other content. A client says so,
    /// never a server.
    Changed = 8,
    /// The server does not watch the root: list it again to see what changed.
    NotWatched = 9,
    /// The file or folder could not be read.
    Failed = 64,
    /// The connection is gone, or was never made.
    Lost = 65,
}

impl Code {
    fn from_byte(byte: u8) -> Code {
        use Code::*;
        // A code from a newer server keeps its class.
        let known = [NotFound, Denied, Outside, NoRoot, NoHandle, WrongKind, BadRequest, Changed, NotWatched, Failed, Lost];
        known.into_iter().find(|code| *code as u8 == byte).unwrap_or(if byte < 64 { BadRequest } else { Failed })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub code: Code,
    pub text: String,
}

impl Error {
    pub(crate) fn new(code: Code, text: impl Into<String>) -> Error {
        Error { code, text: text.into() }
    }

    /// Whether asking again is no use, as nothing about the connection caused it.
    pub fn is_refusal(&self) -> bool {
        (self.code as u8) < 64
    }

    fn put(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.byte(self.code as u8).str(&self.text);
        e.into_bytes()
    }

    fn get(payload: &[u8]) -> std::result::Result<Error, DecodeError> {
        let mut d = Decoder::new(payload);
        Ok(Error { code: Code::from_byte(d.byte()?), text: d.text()? })
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for Error {}

impl From<DecodeError> for Error {
    fn from(error: DecodeError) -> Error {
        Error::new(Code::BadRequest, format!("malformed message: {error}"))
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Lets one device in, once.
#[derive(Clone)]
pub struct PairingCode([u8; 16]);

impl PartialEq for PairingCode {
    /// Takes as long for any two, so that the time says nothing about where they differ.
    fn eq(&self, other: &PairingCode) -> bool {
        self.0.iter().zip(other.0).fold(0, |all, (a, b)| all | (a ^ b)) == 0
    }
}

impl Eq for PairingCode {}

impl std::fmt::Debug for PairingCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairingCode")
    }
}

impl PairingCode {
    fn get(d: &mut Decoder) -> std::result::Result<PairingCode, DecodeError> {
        Ok(PairingCode(d.raw(16)?.try_into().expect("sixteen bytes")))
    }
}

/// What `xs-helper pair` shows: which server, and a code for it. As text it is what the QR code holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invitation {
    pub server: iroh::EndpointId,
    pub code: PairingCode,
}

const INVITATION: &str = "xs-access:";

impl std::fmt::Display for Invitation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{INVITATION}{}/{:032x}", self.server, u128::from_be_bytes(self.code.0))
    }
}

impl std::str::FromStr for Invitation {
    type Err = Error;

    fn from_str(text: &str) -> Result<Invitation> {
        let read = || {
            let (server, code) = text.trim().strip_prefix(INVITATION)?.split_once('/')?;
            let code = (code.len() == 32 && !code.starts_with('+')).then(|| u128::from_str_radix(code, 16).ok())??;
            Some(Invitation { server: server.parse().ok()?, code: PairingCode(code.to_be_bytes()) })
        };
        read().ok_or_else(|| Error::new(Code::BadRequest, "this is not a code from xs-helper pair"))
    }
}

/// A folder that the server offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root {
    pub name: String,
    /// What it holds, in the owner's words: `movies`, `shows`.
    pub kind: String,
    /// Whether [`Client::watch`] can tell what changes in it.
    pub watched: bool,
}

/// Up to where a client knows a root's changes. Kept as text, it is good after a restart of either end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    journal: u64,
    count: u64,
}

impl std::fmt::Display for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:016x}-{}", self.journal, self.count)
    }
}

impl std::str::FromStr for Cursor {
    type Err = Error;

    fn from_str(text: &str) -> Result<Cursor> {
        let read =
            text.split_once('-').and_then(|(journal, count)| Some((u64::from_str_radix(journal, 16).ok()?, count.parse().ok()?)));
        read.map(|(journal, count)| Cursor { journal, count })
            .ok_or_else(|| Error::new(Code::BadRequest, format!("{text:?} is not a cursor")))
    }
}

/// What changed in a root since a cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changes {
    /// The server cannot tell, or too much changed: list the whole root again.
    pub everything: bool,
    /// Folders in which something was added, removed, renamed or written. Each is to be listed
    /// again by itself: a folder in it that changed or is new has a line of its own. A folder that
    /// is gone has none, and is missing in the one it was in.
    pub folders: Vec<Vec<u8>>,
    /// Where these changes end. Ask from here next.
    pub cursor: Cursor,
}

impl Changes {
    fn put(&self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.var(self.cursor.journal).var(self.cursor.count).byte(self.everything.into());
        for folder in &self.folders {
            e.str(folder);
        }
        e.into_bytes()
    }

    fn get(payload: &[u8]) -> std::result::Result<Changes, DecodeError> {
        let mut d = Decoder::new(payload);
        let cursor = Cursor { journal: d.var()?, count: d.var()? };
        let everything = d.byte()? != 0;
        let mut folders = Vec::new();
        while !d.is_empty() {
            folders.push(d.str()?.to_vec());
        }
        Ok(Changes { everything, folders, cursor })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
    /// A link that leads nowhere, or out of the root.
    Link,
    /// A device, socket or pipe.
    Other,
}

/// A file or folder. For a link it is what the link leads to, if that is in the root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Relative to what was asked for.
    pub path: Vec<u8>,
    pub kind: Kind,
    /// It is reached through a link. A recursive listing does not go into such a folder.
    pub linked: bool,
    pub size: u64,
    pub mtime: i64,
    pub mtime_nanos: u32,
    /// Device, inode and change time in nanoseconds: another value is another file, or other content.
    pub identity: (u64, u64, i64),
}

impl Entry {
    fn put(&self, e: &mut Encoder) {
        let kind = match self.kind {
            Kind::File => b'f',
            Kind::Folder => b'd',
            Kind::Link => b'l',
            Kind::Other => b'o',
        };
        e.str(&self.path).byte(kind).byte(self.linked.into()).var(self.size).svar(self.mtime).var(self.mtime_nanos.into());
        e.var(self.identity.0).var(self.identity.1).svar(self.identity.2);
    }

    fn get(d: &mut Decoder) -> std::result::Result<Entry, DecodeError> {
        Ok(Entry {
            path: d.str()?.to_vec(),
            kind: match d.byte()? {
                b'f' => Kind::File,
                b'd' => Kind::Folder,
                b'l' => Kind::Link,
                _ => Kind::Other,
            },
            linked: d.byte()? != 0,
            size: d.var()?,
            mtime: d.svar()?,
            mtime_nanos: u32::try_from(d.var()?).map_err(|_| DecodeError::Invalid("a time's nanoseconds".into()))?,
            identity: (d.var()?, d.var()?, d.svar()?),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    Roots,
    Stat { root: String, path: Vec<u8> },
    List { root: String, path: Vec<u8>, recursive: bool },
    Open { root: String, path: Vec<u8> },
    Read { handle: u64, offset: u64, length: u64 },
    Close { handle: u64 },
    Watch { root: String, cursor: Option<Cursor> },
    Pair { code: PairingCode, name: String },
}

impl Request {
    pub(crate) fn frame(&self) -> xs_wire::Frame {
        let mut e = Encoder::new();
        let kind = match self {
            Request::Roots => 1,
            Request::Stat { root, path } => {
                e.str(root).str(path);
                2
            }
            Request::List { root, path, recursive } => {
                e.str(root).str(path).byte((*recursive).into());
                3
            }
            Request::Open { root, path } => {
                e.str(root).str(path);
                4
            }
            Request::Read { handle, offset, length } => {
                e.var(*handle).var(*offset).var(*length);
                5
            }
            Request::Close { handle } => {
                e.var(*handle);
                6
            }
            Request::Watch { root, cursor } => {
                e.str(root).byte(cursor.is_some().into());
                if let Some(cursor) = cursor {
                    e.var(cursor.journal).var(cursor.count);
                }
                7
            }
            Request::Pair { code, name } => {
                e.raw(&code.0).str(name);
                8
            }
        };
        xs_wire::Frame::new(kind, e.into_bytes())
    }

    #[cfg(any(feature = "server", test))]
    pub(crate) fn read(kind: u8, payload: &[u8]) -> Result<Request> {
        let mut d = Decoder::new(payload);
        let request = match kind {
            1 => Request::Roots,
            2 => Request::Stat { root: d.text()?, path: d.str()?.to_vec() },
            3 => Request::List { root: d.text()?, path: d.str()?.to_vec(), recursive: d.byte()? != 0 },
            4 => Request::Open { root: d.text()?, path: d.str()?.to_vec() },
            5 => Request::Read { handle: d.var()?, offset: d.var()?, length: d.var()? },
            6 => Request::Close { handle: d.var()? },
            7 => Request::Watch {
                root: d.text()?,
                cursor: if d.byte()? != 0 { Some(Cursor { journal: d.var()?, count: d.var()? }) } else { None },
            },
            8 => Request::Pair { code: PairingCode::get(&mut d)?, name: d.text()? },
            _ => return Err(Error::new(Code::BadRequest, format!("unknown request {kind}"))),
        };
        if !d.is_empty() {
            return Err(Error::new(Code::BadRequest, "malformed message: more than the request holds"));
        }
        Ok(request)
    }
}

/// One frame from `from`, whose payload is at most `most` bytes; none at the stream's end.
pub(crate) async fn read_frame(from: &mut iroh::endpoint::RecvStream, most: usize) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    use tokio::io::AsyncReadExt;
    let mut header = [0; 5];
    if from.read(&mut header[..1]).await?.unwrap_or(0) == 0 {
        return Ok(None);
    }
    AsyncReadExt::read_exact(from, &mut header[1..]).await?;
    let length = u32::from_le_bytes(header[..4].try_into().expect("four bytes")) as usize;
    if length > most {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("a frame of {length} bytes")));
    }
    let mut payload = vec![0; length];
    AsyncReadExt::read_exact(from, &mut payload).await?;
    Ok(Some((header[4], payload)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_read_back_as_written() {
        let (root, path) = ("tv".to_string(), b"a/\xff b".to_vec());
        for request in [
            Request::Roots,
            Request::Stat { root: root.clone(), path: path.clone() },
            Request::List { root: root.clone(), path: path.clone(), recursive: true },
            Request::Open { root: root.clone(), path: path.clone() },
            Request::Watch { root: root.clone(), cursor: None },
            Request::Pair { code: PairingCode([9; 16]), name: "tablet".into() },
            Request::Watch { root, cursor: Some(Cursor { journal: u64::MAX, count: 300 }) },
            Request::Read { handle: 3, offset: u64::MAX, length: 9 },
            Request::Close { handle: 300 },
        ] {
            let frame = request.frame();
            assert_eq!(Request::read(frame.kind, &frame.payload).unwrap(), request);
            // Cut short or with something after it, it is refused and nothing panics.
            for end in 0..frame.payload.len() {
                assert_eq!(Request::read(frame.kind, &frame.payload[..end]).unwrap_err().code, Code::BadRequest);
            }
            assert!(Request::read(frame.kind, &[&frame.payload[..], b"x"].concat()).is_err());
        }
        assert!(Request::read(99, &[]).is_err());

        for (kind, linked) in [(Kind::File, false), (Kind::Folder, true), (Kind::Link, true), (Kind::Other, false)] {
            let entry = Entry {
                path: path.clone(),
                kind,
                linked,
                size: 1 << 40,
                mtime: -5,
                mtime_nanos: 999_999_999,
                identity: (1, u64::MAX, -7),
            };
            let mut e = Encoder::new();
            entry.put(&mut e);
            assert_eq!(Entry::get(&mut Decoder::new(&e.into_bytes())).unwrap(), entry);
        }
        let changes = Changes { everything: true, folders: vec![vec![], path], cursor: Cursor { journal: u64::MAX, count: 7 } };
        assert_eq!(Changes::get(&changes.put()).unwrap(), changes);
        assert_eq!(changes.cursor.to_string().parse::<Cursor>().unwrap(), changes.cursor);
        assert!(["", "7", "x-1", "1-", "1-x"].iter().all(|text| text.parse::<Cursor>().is_err()));
        for code in [Code::Outside, Code::Lost] {
            let error = Error::new(code, "why");
            assert_eq!(Error::get(&error.put()).unwrap(), error);
        }
        // From a newer server.
        assert!(Error::get(&[40, 0]).unwrap().is_refusal() && !Error::get(&[90, 0]).unwrap().is_refusal());
    }
}
