//! XSUM starts a separate, versioned, read-only session over xs framing.
//! After OPEN the peer streams FILEs and LIST_END. NEED names inventory indexes; HASH
//! carries one digest per index, in order. DONE is echoed after the last request.

use std::io::{self, Read, Write};

use crate::{Decoder, Encoder, Frame};

const OPEN: u8 = 128;
const FILE: u8 = 129;
const LIST_END: u8 = 130;
const NEED: u8 = 131;
const HASH: u8 = 132;
const DONE: u8 = 133;
const VERSION: &[u8] = b"XSUM\x01";
const MAX_FRAME: u32 = 128 * 1024;
pub const BATCH: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Stamp {
    pub len: u64,
    pub mtime: i64,
    pub nanos: i64,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Message {
    Open { path: Vec<u8>, algorithm: String },
    File { path: Vec<u8>, stamp: Stamp },
    ListEnd,
    Need(Vec<usize>),
    Hash(Vec<Vec<u8>>),
    Done,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

impl Message {
    pub fn send(&self, out: &mut impl Write) -> io::Result<()> {
        let mut payload = Encoder::new();
        let kind = match self {
            Self::Open { path, algorithm } => {
                payload.raw(VERSION).str(path).str(algorithm);
                OPEN
            }
            Self::File { path, stamp } => {
                payload.str(path).var(stamp.len).svar(stamp.mtime).var(stamp.nanos as u64);
                FILE
            }
            Self::ListEnd => LIST_END,
            Self::Need(ids) => {
                for &index in ids {
                    payload.var(index as u64);
                }
                NEED
            }
            Self::Hash(sums) => {
                for sum in sums {
                    payload.str(sum);
                }
                HASH
            }
            Self::Done => DONE,
        };
        if payload.bytes.len() > MAX_FRAME as usize {
            return Err(invalid("xsum control frame exceeds limit"));
        }
        crate::write_frame(out, kind, &payload.bytes)
    }

    pub fn receive(input: &mut impl Read) -> io::Result<Self> {
        let frame = crate::frame::read_frame_with_limit(input, MAX_FRAME)
            .map_err(|e| invalid(e.to_string()))?
            .ok_or_else(|| invalid("xsum peer closed the connection"))?;
        Self::parse(&frame).map_err(|e| invalid(e.to_string()))
    }

    fn parse(frame: &Frame) -> Result<Self, Box<dyn std::error::Error>> {
        let mut payload = Decoder::new(&frame.payload);
        let message = match frame.kind {
            OPEN => {
                if payload.raw(VERSION.len())? != VERSION {
                    return Err(invalid("incompatible xsum protocol version").into());
                }
                Self::Open { path: payload.str()?.to_vec(), algorithm: payload.text()? }
            }
            FILE => {
                let path = payload.str()?.to_vec();
                let len = payload.var()?;
                let mtime = payload.svar()?;
                let nanos = payload.var()?;
                if nanos >= 1_000_000_000 {
                    return Err(invalid("invalid file modification time").into());
                }
                Self::File { path, stamp: Stamp { len, mtime, nanos: nanos as i64 } }
            }
            LIST_END => Self::ListEnd,
            NEED => Self::Need(items(&mut payload, |d| Ok(usize::try_from(d.var()?)?))?),
            HASH => Self::Hash(items(&mut payload, |d| Ok(d.str()?.to_vec()))?),
            DONE => Self::Done,
            _ => return Err(invalid("unexpected xsum frame type").into()),
        };
        if !payload.is_empty() {
            return Err(invalid("trailing xsum payload").into());
        }
        Ok(message)
    }
}

fn items<T>(
    payload: &mut Decoder<'_>,
    mut read: impl FnMut(&mut Decoder<'_>) -> Result<T, Box<dyn std::error::Error>>,
) -> Result<Vec<T>, Box<dyn std::error::Error>> {
    let mut items = Vec::new();
    while !payload.is_empty() {
        if items.len() == BATCH {
            return Err(invalid("xsum request exceeds batch limit").into());
        }
        items.push(read(payload)?);
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xsum_control_messages_preserve_path_bytes_and_signed_times() {
        let messages = [
            Message::Open { path: b"/tree/\xff".to_vec(), algorithm: "sha3-512".to_owned() },
            Message::File { path: b"file\nname".to_vec(), stamp: Stamp { len: 0, mtime: -86_400, nanos: 999_999_999 } },
            Message::ListEnd,
            Message::Need(vec![42, 1, 20_000]),
            Message::Hash(vec![vec![0x42; 64], vec![0x51; 64]]),
            Message::Done,
        ];
        let mut stream = Vec::new();
        for message in &messages {
            message.send(&mut stream).unwrap();
        }
        let mut input = stream.as_slice();
        for message in messages {
            assert_eq!(message, Message::receive(&mut input).unwrap());
        }
        assert!(input.is_empty());
    }

    #[test]
    fn xsum_rejects_an_oversized_frame_before_reading_its_body() {
        let mut header = (MAX_FRAME + 1).to_le_bytes().to_vec();
        header.push(OPEN);
        let error = Message::receive(&mut header.as_slice()).unwrap_err();
        assert!(error.to_string().contains("oversized"));
    }

    #[test]
    fn xsum_rejects_an_unknown_version_and_an_oversized_batch() {
        for (kind, bytes) in [(OPEN, b"XSUM\x02\x00\x00".to_vec()), (NEED, vec![0; BATCH + 1])] {
            let frame = Frame::new(kind, bytes).to_bytes();
            assert!(Message::receive(&mut frame.as_slice()).is_err());
        }
    }
}
