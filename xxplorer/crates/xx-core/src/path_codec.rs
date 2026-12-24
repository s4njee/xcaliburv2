//! Versioned native path tokens for explicitly opted-in stores (WIN-C01).
//!
//! A token preserves spelling, not identity. It does not validate a field's role (such as
//! absolute path vs. name component), resolve a path, or fall back to a legacy format.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use std::ffi::{OsStr, OsString};
use std::fmt;
#[cfg(unix)]
use std::os::unix::ffi::{OsStrExt, OsStringExt};
#[cfg(windows)]
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;

const PATH: &[u8; 4] = b"XXP\x01";
const LIST: &[u8; 4] = b"XXL\x01";
const TEXT_PREFIX: &str = "xxp:";
const HEADER_LEN: usize = 9;
const MAX_PAYLOAD: usize = 65_536;
#[cfg(unix)]
const NATIVE: u8 = 1;
#[cfg(windows)]
const NATIVE: u8 = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidHeader,
    WrongPlatform,
    TooLong,
    InvalidLength,
    EmbeddedNul,
    EmptyListEntry,
    InvalidText,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidHeader => "unrecognized path encoding or version",
            Self::WrongPlatform => "path encoding is not for this platform",
            Self::TooLong => "path encoding exceeds the v1 limit",
            Self::InvalidLength => "invalid path or path-list length",
            Self::EmbeddedNul => "path contains a NUL",
            Self::EmptyListEntry => "a path list contains an empty entry",
            Self::InvalidText => "invalid path token text",
        })
    }
}

impl std::error::Error for Error {}

fn append(out: &mut Vec<u8>, value: &OsStr) -> Result<(), Error> {
    let start = out.len();
    out.extend_from_slice(PATH);
    out.push(NATIVE);
    out.extend_from_slice(&[0; 4]);
    #[cfg(unix)]
    {
        let bytes = value.as_bytes();
        if bytes.len() > MAX_PAYLOAD {
            return Err(Error::TooLong);
        }
        if bytes.contains(&0) {
            return Err(Error::EmbeddedNul);
        }
        out.extend_from_slice(bytes);
    }
    #[cfg(windows)]
    for (i, unit) in value.encode_wide().enumerate() {
        if i >= MAX_PAYLOAD / 2 {
            return Err(Error::TooLong);
        }
        if unit == 0 {
            return Err(Error::EmbeddedNul);
        }
        out.extend_from_slice(&unit.to_le_bytes());
    }
    let len = u32::try_from(out.len() - start - HEADER_LEN).map_err(|_| Error::TooLong)?;
    out[start + 5..start + HEADER_LEN].copy_from_slice(&len.to_le_bytes());
    Ok(())
}

fn decode_prefix(bytes: &[u8]) -> Result<(OsString, &[u8]), Error> {
    let rest = bytes.strip_prefix(PATH).ok_or(Error::InvalidHeader)?;
    let (&tag, rest) = rest.split_first().ok_or(Error::InvalidLength)?;
    if tag != NATIVE {
        return Err(Error::WrongPlatform);
    }
    let (length, rest) = rest.split_first_chunk::<4>().ok_or(Error::InvalidLength)?;
    let length = usize::try_from(u32::from_le_bytes(*length)).map_err(|_| Error::TooLong)?;
    if length > MAX_PAYLOAD {
        return Err(Error::TooLong);
    }
    let (payload, tail) = rest.split_at_checked(length).ok_or(Error::InvalidLength)?;
    #[cfg(unix)]
    let value = {
        if payload.contains(&0) {
            return Err(Error::EmbeddedNul);
        }
        OsString::from_vec(payload.to_vec())
    };
    #[cfg(windows)]
    let value = {
        let (pairs, remainder) = payload.as_chunks::<2>();
        if !remainder.is_empty() {
            return Err(Error::InvalidLength);
        }
        let units = pairs
            .iter()
            .map(|&pair| match u16::from_le_bytes(pair) {
                0 => Err(Error::EmbeddedNul),
                unit => Ok(unit),
            })
            .collect::<Result<Vec<_>, _>>()?;
        OsString::from_wide(&units)
    };
    Ok((value, tail))
}

/// An `XXP` token. Empty is representable, for fields with an explicit empty sentinel.
pub fn encode(value: &OsStr) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    append(&mut out, value)?;
    Ok(out)
}

pub fn decode(bytes: &[u8]) -> Result<OsString, Error> {
    let (value, tail) = decode_prefix(bytes)?;
    tail.is_empty().then_some(value).ok_or(Error::InvalidLength)
}

pub fn encode_text(value: &OsStr) -> Result<String, Error> {
    let mut text = TEXT_PREFIX.to_owned();
    URL_SAFE_NO_PAD.encode_string(encode(value)?, &mut text);
    Ok(text)
}

pub fn decode_text(text: &str) -> Result<OsString, Error> {
    let body = text.strip_prefix(TEXT_PREFIX).ok_or(Error::InvalidText)?;
    if body.len() > ((HEADER_LEN + MAX_PAYLOAD) * 4).div_ceil(3) {
        return Err(Error::TooLong);
    }
    // URL_SAFE_NO_PAD rejects padding, non-alphabet bytes and noncanonical trailing bits.
    let bytes = URL_SAFE_NO_PAD
        .decode(body)
        .map_err(|_| Error::InvalidText)?;
    decode(&bytes)
}

/// An `XXL` list of nonempty native paths. An empty list is not an empty entry.
pub fn encode_list(paths: &[PathBuf]) -> Result<Vec<u8>, Error> {
    let count = u32::try_from(paths.len()).map_err(|_| Error::InvalidLength)?;
    let mut out = LIST.to_vec();
    out.extend_from_slice(&count.to_le_bytes());
    for path in paths {
        if path.as_os_str().is_empty() {
            return Err(Error::EmptyListEntry);
        }
        append(&mut out, path.as_os_str())?;
    }
    Ok(out)
}

pub fn decode_list(bytes: &[u8]) -> Result<Vec<PathBuf>, Error> {
    let bytes = bytes.strip_prefix(LIST).ok_or(Error::InvalidHeader)?;
    let (count, mut rest) = bytes.split_first_chunk::<4>().ok_or(Error::InvalidLength)?;
    let count = usize::try_from(u32::from_le_bytes(*count)).map_err(|_| Error::InvalidLength)?;
    if count > rest.len() / HEADER_LEN {
        return Err(Error::InvalidLength);
    }
    let mut out = Vec::new();
    for _ in 0..count {
        let (value, tail) = decode_prefix(rest)?;
        if value.is_empty() {
            return Err(Error::EmptyListEntry);
        }
        out.push(value.into());
        rest = tail;
    }
    rest.is_empty().then_some(out).ok_or(Error::InvalidLength)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_native_token_and_text() {
        #[cfg(unix)]
        let (native, wire, text) = (
            OsString::from_vec(b"/a\xff".to_vec()),
            b"XXP\x01\x01\x03\0\0\0/a\xff".as_slice(),
            "xxp:WFhQAQEDAAAAL2H_",
        );
        #[cfg(windows)]
        let (native, wire, text) = (
            OsString::from_wide(&[0x43, 0x3a, 0x5c, 0xd800, 0x2e]),
            b"XXP\x01\x02\x0a\0\0\0C\0:\0\\\0\0\xd8.\0".as_slice(),
            "xxp:WFhQAQIKAAAAQwA6AFwAANguAA",
        );
        assert_eq!(encode(&native).unwrap(), wire);
        assert_eq!(decode(wire).unwrap(), native);
        assert_eq!(encode_text(&native).unwrap(), text);
        assert_eq!(decode_text(text).unwrap(), native);
        assert!(decode_text(&format!("{text}=")).is_err());
        assert!(decode_text(&format!("{text}\n")).is_err());
    }

    #[test]
    fn rejects_bad_framing_and_foreign_tokens() {
        let wire = encode(OsStr::new("x")).unwrap();
        for valid_len in 0..wire.len() {
            assert!(decode(&wire[..valid_len]).is_err());
        }
        let mut foreign = wire.clone();
        foreign[4] = if NATIVE == 1 { 2 } else { 1 };
        assert_eq!(decode(&foreign), Err(Error::WrongPlatform));
        let mut future = wire.clone();
        future[3] = 2;
        assert_eq!(decode(&future), Err(Error::InvalidHeader));
        let mut appended = wire.clone();
        appended.push(0);
        assert_eq!(decode(&appended), Err(Error::InvalidLength));
        let mut nul = wire;
        nul[9] = 0;
        assert_eq!(decode(&nul), Err(Error::EmbeddedNul));
        assert_eq!(encode(OsStr::new("a\0b")), Err(Error::EmbeddedNul));
        assert!(encode(OsStr::new(&"a".repeat(MAX_PAYLOAD + 1))).is_err());
        #[cfg(windows)]
        assert_eq!(decode(b"XXP\x01\x02\x01\0\0\0x"), Err(Error::InvalidLength));
    }

    #[test]
    fn lists_are_counted_and_keep_order() {
        let paths = [
            PathBuf::from("one"),
            PathBuf::from("two"),
            PathBuf::from("one"),
        ];
        let list = encode_list(&paths).unwrap();
        assert_eq!(decode_list(&list).unwrap(), paths);
        assert!(decode_list(&encode_list(&[]).unwrap()).unwrap().is_empty());
        assert!(decode_list(&list[..list.len() - 1]).is_err());
        let mut appended = list;
        appended.push(0);
        assert!(decode_list(&appended).is_err());
        assert_eq!(encode_list(&[PathBuf::new()]), Err(Error::EmptyListEntry));
        assert_eq!(decode(&encode(OsStr::new("")).unwrap()).unwrap(), "");
    }
}
