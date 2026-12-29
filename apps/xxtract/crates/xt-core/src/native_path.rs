//! Lossless path storage and ASCII filename edits on the host platform.

use std::ffi::{OsStr, OsString};

pub(crate) fn prefix(name: &OsStr, end: usize) -> &OsStr {
    let encoded = name.as_encoded_bytes();
    assert!(end == encoded.len() || encoded.get(end) == Some(&b'.'));
    // SAFETY: The split at an ASCII dot or at the end cannot bisect an encoded character.
    unsafe { OsStr::from_encoded_bytes_unchecked(&encoded[..end]) }
}

#[cfg(unix)]
pub(crate) fn encode(name: &OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    name.as_bytes().to_vec()
}

#[cfg(windows)]
pub(crate) fn encode(name: &OsStr) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    name.encode_wide().flat_map(u16::to_le_bytes).collect()
}

#[cfg(unix)]
pub(crate) fn decode(bytes: Vec<u8>) -> Option<OsString> {
    use std::os::unix::ffi::OsStringExt;
    Some(OsString::from_vec(bytes))
}

#[cfg(windows)]
pub(crate) fn decode(bytes: Vec<u8>) -> Option<OsString> {
    use std::os::windows::ffi::OsStringExt;
    let (pairs, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let units: Vec<_> = pairs.iter().copied().map(u16::from_le_bytes).collect();
    Some(OsString::from_wide(&units))
}

#[cfg(unix)]
pub(crate) fn valid_filename(_: &OsStr) -> bool {
    true
}

#[cfg(windows)]
pub(crate) fn valid_filename(name: &OsStr) -> bool {
    let text = name.to_string_lossy();
    if text.ends_with([' ', '.'])
        || text
            .chars()
            .any(|ch| ch <= '\u{1f}' || "<>:\"/\\|?*".contains(ch))
    {
        return false;
    }
    let head = text
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    !matches!(
        head.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !head
        .strip_prefix("COM")
        .or_else(|| head.strip_prefix("LPT"))
        .is_some_and(|port| {
            matches!(
                port,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}
