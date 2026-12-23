//! Frames: a 5-byte header (payload length as a little-endian `u32`, then the type) and the payload.

use std::fmt;
use std::io::{self, Read, Write};

use crate::consts::{HEADER_LEN, MAX_PAYLOAD};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: u8,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn new(kind: u8, payload: Vec<u8>) -> Self {
        Self { kind, payload }
    }

    /// The frame as it goes on the wire.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(HEADER_LEN + self.payload.len());
        bytes.extend_from_slice(&(self.payload.len() as u32).to_le_bytes());
        bytes.push(self.kind);
        bytes.extend_from_slice(&self.payload);
        bytes
    }
}

#[derive(Debug)]
pub enum FrameError {
    Io(io::Error),
    /// The stream ended inside a frame.
    Truncated,
    /// A payload exceeding this reader’s configured limit.
    Oversized(u32),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::Io(error) => write!(f, "{error}"),
            FrameError::Truncated => write!(f, "connection closed inside a frame"),
            FrameError::Oversized(len) => write!(f, "protocol error: oversized frame ({len} bytes)"),
        }
    }
}

impl std::error::Error for FrameError {}

impl From<io::Error> for FrameError {
    fn from(error: io::Error) -> Self {
        FrameError::Io(error)
    }
}

pub fn write_frame(out: &mut impl Write, kind: u8, payload: &[u8]) -> io::Result<()> {
    write_frame_parts(out, kind, &[payload])
}

/// Write one frame without copying its payload parts into an intermediate buffer.
pub fn write_frame_parts(out: &mut impl Write, kind: u8, parts: &[&[u8]]) -> io::Result<()> {
    let len = parts
        .iter()
        .try_fold(0u32, |sum, part| sum.checked_add(u32::try_from(part.len()).ok()?))
        .filter(|&len| len <= MAX_PAYLOAD)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "payload over 1 GiB"))?;
    let mut header = [0u8; HEADER_LEN];
    header[..4].copy_from_slice(&len.to_le_bytes());
    header[4] = kind;
    out.write_all(&header)?;
    for part in parts {
        out.write_all(part)?;
    }
    Ok(())
}

/// The next frame, or `None` when the stream ends cleanly between frames.
pub fn read_frame(input: &mut impl Read) -> Result<Option<Frame>, FrameError> {
    read_frame_with_limit(input, MAX_PAYLOAD)
}

/// Reads the same wire framing with a smaller allocation limit for control messages.
pub fn read_frame_with_limit(input: &mut impl Read, max_payload: u32) -> Result<Option<Frame>, FrameError> {
    read_frame_with_kind_limit(input, |_| max_payload)
}

/// Check each message's limit immediately after reading its header.
pub fn read_frame_with_kind_limit(
    input: &mut impl Read,
    max_payload: impl FnOnce(u8) -> u32,
) -> Result<Option<Frame>, FrameError> {
    let Some((kind, len)) = read_header(input, max_payload)? else { return Ok(None) };
    // The length is the peer's word. Memory follows the bytes that arrive, so that a header
    // alone cannot make this end allocate and clear a gibibyte.
    let mut payload = Vec::new();
    payload.try_reserve_exact(len.min(UNSEEN_MAX)).map_err(|error| io::Error::new(io::ErrorKind::OutOfMemory, error))?;
    if input.take(len as u64).read_to_end(&mut payload)? < len {
        return Err(FrameError::Truncated);
    }
    Ok(Some(Frame::new(kind, payload)))
}

/// The most `read_frame` reserves for a payload before any of it has arrived.
const UNSEEN_MAX: usize = 4 << 20;

pub fn allocate_payload(len: usize) -> io::Result<Vec<u8>> {
    let mut payload = Vec::new();
    payload.try_reserve_exact(len).map_err(|error| io::Error::new(io::ErrorKind::OutOfMemory, error))?;
    payload.resize(len, 0);
    Ok(payload)
}

/// Read a frame directly into storage supplied by the caller, including on a short read.
pub fn read_frame_with_payload<P: AsMut<[u8]>>(
    input: &mut impl Read,
    max_payload: impl FnOnce(u8) -> u32,
    allocate: impl FnOnce(u8, usize) -> io::Result<P>,
) -> Result<Option<(u8, P)>, FrameError> {
    let Some((kind, len)) = read_header(input, max_payload)? else { return Ok(None) };
    let mut payload = allocate(kind, len)?;
    let body = payload.as_mut();
    if body.len() != len {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame allocation has the wrong length").into());
    }
    input.read_exact(body).map_err(|error| match error.kind() {
        io::ErrorKind::UnexpectedEof => FrameError::Truncated,
        _ => FrameError::Io(error),
    })?;
    Ok(Some((kind, payload)))
}

/// A frame's type and payload length, refused when over the limit for its type; `None` when the
/// stream ends before it.
fn read_header(input: &mut impl Read, max_payload: impl FnOnce(u8) -> u32) -> Result<Option<(u8, usize)>, FrameError> {
    let mut header = [0u8; HEADER_LEN];
    let mut filled = 0;
    while filled < HEADER_LEN {
        match input.read(&mut header[filled..]) {
            Ok(0) if filled == 0 => return Ok(None),
            Ok(0) => return Err(FrameError::Truncated),
            Ok(n) => filled += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }
    let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let kind = header[4];
    if len > max_payload(kind).min(MAX_PAYLOAD) {
        return Err(FrameError::Oversized(len));
    }
    Ok(Some((kind, len as usize)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_is_little_endian_length_then_type() {
        let frame = Frame::new(8, b"hi".to_vec());
        assert_eq!(frame.to_bytes(), [2, 0, 0, 0, 8, b'h', b'i']);
        let mut out = Vec::new();
        write_frame(&mut out, 8, b"hi").unwrap();
        assert_eq!(out, frame.to_bytes());
    }

    #[test]
    fn frames_round_trip_and_end_cleanly() {
        let mut stream = Vec::new();
        write_frame(&mut stream, 1, b"one").unwrap();
        write_frame(&mut stream, 18, b"").unwrap();
        let mut input = stream.as_slice();
        assert_eq!(read_frame(&mut input).unwrap(), Some(Frame::new(1, b"one".to_vec())));
        assert_eq!(read_frame(&mut input).unwrap(), Some(Frame::new(18, Vec::new())));
        assert!(read_frame(&mut input).unwrap().is_none());
    }

    #[test]
    fn a_frame_cut_short_or_over_a_gibibyte_is_refused() {
        assert!(matches!(read_frame(&mut [5u8, 0, 0, 0, 1, b'a'].as_slice()), Err(FrameError::Truncated)));
        assert!(matches!(read_frame(&mut [1u8, 0].as_slice()), Err(FrameError::Truncated)));
        let oversized = ((1u32 << 30) + 1).to_le_bytes();
        let header = [oversized[0], oversized[1], oversized[2], oversized[3], 4];
        assert!(matches!(read_frame(&mut header.as_slice()), Err(FrameError::Oversized(_))));
    }

    #[test]
    fn a_header_alone_does_not_get_its_payload_allocated() {
        /// Counts the room offered to it: `read_to_end` grows only as bytes arrive.
        struct Peer<'a>(&'a [u8], usize);
        impl Read for Peer<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                self.1 = self.1.max(buffer.len());
                self.0.read(buffer)
            }
        }
        let mut header = MAX_PAYLOAD.to_le_bytes().to_vec();
        header.extend([4, b'a', b'b']);
        let mut peer = Peer(&header, 0);
        assert!(matches!(read_frame(&mut peer), Err(FrameError::Truncated)));
        assert!(peer.1 <= UNSEEN_MAX, "{} bytes offered", peer.1);

        // A long payload that does arrive is read whole, and the next frame is found after it.
        let long = vec![7; 3 * UNSEEN_MAX + 5];
        let mut stream = Frame::new(4, long.clone()).to_bytes();
        stream.extend(Frame::new(5, b"next".to_vec()).to_bytes());
        let mut input = stream.as_slice();
        assert!(read_frame(&mut input).unwrap().unwrap().payload == long);
        assert_eq!(read_frame(&mut input).unwrap().unwrap().payload, b"next");
    }

    #[test]
    fn kind_limit_is_applied_before_reading_the_body() {
        let frame = [3, 0, 0, 0, 8, b'a', b'b', b'c'];
        let mut input = frame.as_slice();
        let result = read_frame_with_kind_limit(&mut input, |kind| {
            assert_eq!(kind, 8);
            2
        });
        assert!(matches!(result, Err(FrameError::Oversized(3))));
        assert_eq!(input, b"abc");
        assert_eq!(read_frame_with_kind_limit(&mut frame.as_slice(), |_| 3).unwrap().unwrap().payload, b"abc");
    }
}
