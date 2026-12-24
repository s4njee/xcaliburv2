//! Compact in-memory arena names. Persistence must use its own versioned format.

#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::{borrow::Cow, ffi::OsStr};
#[cfg(windows)]
use std::{
    ffi::OsString,
    os::windows::ffi::{OsStrExt, OsStringExt},
};

pub fn encode(name: &OsStr) -> Cow<'_, [u8]> {
    #[cfg(unix)]
    {
        Cow::Borrowed(name.as_bytes())
    }
    #[cfg(windows)]
    {
        Cow::Owned(name.encode_wide().flat_map(u16::to_le_bytes).collect())
    }
}

pub fn decode(bytes: &[u8]) -> Cow<'_, OsStr> {
    #[cfg(unix)]
    {
        Cow::Borrowed(OsStr::from_bytes(bytes))
    }
    #[cfg(windows)]
    {
        let parts = bytes.as_chunks::<2>().0;
        let units: Vec<_> = parts.iter().map(|&pair| u16::from_le_bytes(pair)).collect();
        Cow::Owned(OsString::from_wide(&units))
    }
}

pub fn textual(bytes: &[u8]) -> Cow<'_, str> {
    #[cfg(unix)]
    {
        String::from_utf8_lossy(bytes)
    }
    #[cfg(windows)]
    {
        Cow::Owned(decode(bytes).to_string_lossy().into_owned())
    }
}

pub fn class_bytes(bytes: &[u8]) -> Cow<'_, [u8]> {
    #[cfg(unix)]
    {
        Cow::Borrowed(bytes)
    }
    #[cfg(windows)]
    {
        Cow::Owned(textual(bytes).into_owned().into_bytes())
    }
}
