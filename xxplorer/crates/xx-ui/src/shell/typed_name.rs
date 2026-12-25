//! A file's name as text to edit, and back, without losing what isn't text in it.

use std::ffi::{OsStr, OsString};

/// `\` is `\\`, and a byte that isn't text is `\xFF`.
#[cfg(unix)]
pub(super) fn editable_name(name: &OsStr) -> String {
    use std::fmt::Write;
    use std::os::unix::ffi::OsStrExt;
    let bytes = name.as_bytes();
    if let Ok(text) = std::str::from_utf8(bytes)
        && !text.contains(|ch: char| ch.is_control())
    {
        return text.replace('\\', "\\\\");
    }
    let mut result = String::new();
    for &b in bytes {
        if b == b'\\' {
            result.push_str("\\\\");
        } else if b.is_ascii_graphic() || b == b' ' {
            result.push(char::from(b));
        } else {
            let _ = write!(result, "\\x{b:02X}");
        }
    }
    result
}

#[cfg(unix)]
pub(super) fn parse_name(input: &str) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    let mut rest = input.as_bytes();
    let mut out = Vec::new();
    while let Some((&byte, tail)) = rest.split_first() {
        if let [b'\\', b'\\', ..] = rest {
            out.push(byte);
            rest = &rest[2..];
        } else if let [b'\\', b'x', a, b, ..] = rest
            && let (Some(a), Some(b)) = (char::from(*a).to_digit(16), char::from(*b).to_digit(16))
        {
            out.push((a * 16 + b) as u8);
            rest = &rest[4..];
        } else {
            out.push(byte);
            rest = tail;
        }
    }
    OsString::from_vec(out)
}

/// `from` as `to` wherever it is in `name`.
#[cfg(unix)]
pub(super) fn replaced(name: &OsStr, from: &OsStr, to: &OsStr) -> OsString {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    OsString::from_vec(replace_all(name.as_bytes(), from.as_bytes(), to.as_bytes()))
}

/// Half of a surrogate pair is `*D800`: no name has a `*`, while `\` divides folders.
#[cfg(windows)]
pub(super) fn editable_name(name: &OsStr) -> String {
    use std::os::windows::ffi::OsStrExt;
    char::decode_utf16(name.encode_wide())
        .map(|ch| {
            ch.map_or_else(
                |half| format!("*{:04X}", half.unpaired_surrogate()),
                String::from,
            )
        })
        .collect()
}

#[cfg(windows)]
pub(super) fn parse_name(input: &str) -> OsString {
    use std::os::windows::ffi::OsStringExt;
    let mut out: Vec<u16> = Vec::new();
    let mut rest = input;
    while let Some(ch) = rest.chars().next() {
        let half = (rest.strip_prefix('*'))
            .and_then(|tail| tail.get(..4))
            .and_then(|digits| u16::from_str_radix(digits, 16).ok())
            .filter(|unit| (0xD800..0xE000).contains(unit));
        if let Some(half) = half {
            out.push(half);
            rest = &rest[5..];
        } else {
            out.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
            rest = &rest[ch.len_utf8()..];
        }
    }
    OsString::from_wide(&out)
}

/// `from` as `to` wherever it is in `name`.
#[cfg(windows)]
pub(super) fn replaced(name: &OsStr, from: &OsStr, to: &OsStr) -> OsString {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let units = |text: &OsStr| -> Vec<u16> { text.encode_wide().collect() };
    OsString::from_wide(&replace_all(&units(name), &units(from), &units(to)))
}

fn replace_all<T: Clone + PartialEq>(mut name: &[T], from: &[T], to: &[T]) -> Vec<T> {
    let mut result = Vec::new();
    while let Some(index) = name.windows(from.len()).position(|part| part == from) {
        result.extend_from_slice(&name[..index]);
        result.extend_from_slice(to);
        name = &name[index + from.len()..];
    }
    result.extend_from_slice(name);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn escaped_name_round_trips_byte_names_and_backslashes() {
        use std::os::unix::ffi::OsStrExt;
        let name = OsStr::from_bytes(b"a-\xff\n\\xFF");
        assert_eq!(parse_name(&editable_name(name)), name);
        assert_eq!(
            replaced(name, "a-".as_ref(), "new-".as_ref()).as_bytes(),
            b"new-\xff\n\\xFF"
        );
    }

    #[cfg(windows)]
    #[test]
    fn half_a_surrogate_pair_survives_editing() {
        use std::os::windows::ffi::OsStringExt;
        let units: Vec<u16> = "a-é😀".encode_utf16().chain([0xD800, 0x62]).collect();
        let name = OsString::from_wide(&units);
        assert_eq!(editable_name(&name), "a-é😀*D800b");
        assert_eq!(parse_name("a-é😀*D800b"), name);
        assert_eq!(parse_name(r"C:\up"), r"C:\up");
        let new = replaced(&name, "a-".as_ref(), "b".as_ref());
        assert_eq!(editable_name(&new), "bé😀*D800b");
    }
}
