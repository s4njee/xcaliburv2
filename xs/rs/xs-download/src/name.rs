//! File names: the one a server gives in `Content-Disposition`, and the checks every name from
//! the far end must pass before it is used on disk.

/// Whether `bytes` can be a file name in a folder: not empty, not `.` or `..`, and with no
/// slash, backslash or NUL.
pub fn safe_name(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && !matches!(bytes, b"." | b"..")
        && !bytes.contains(&b'/')
        && !bytes.contains(&b'\\')
        && !bytes.contains(&0)
        && (!cfg!(windows) || windows_name(bytes))
}

/// Windows refuses more: these characters (a colon would name a stream of another file), an end it
/// drops, and the names of devices.
fn windows_name(bytes: &[u8]) -> bool {
    let Ok(name) = std::str::from_utf8(bytes) else { return false };
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let port = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"));
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || port.is_some_and(|n| matches!(n, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"));
    !device && !name.ends_with(['.', ' ']) && !name.chars().any(|c| c < ' ' || "<>:\"|?*".contains(c))
}

/// A name that passed [`safe_name`], as the system writes it.
pub fn os_name(bytes: Vec<u8>) -> std::ffi::OsString {
    #[cfg(unix)]
    return std::os::unix::ffi::OsStringExt::from_vec(bytes);
    #[cfg(windows)]
    String::from_utf8_lossy(&bytes).into_owned().into()
}

/// Whether a name chosen by the far end (a URL's last segment or a server's
/// `Content-Disposition`) is fit to use: [`safe_name`], and no leading `-` that a later command
/// could read as an option, no control characters, at most 255 bytes.
pub fn remote_name(bytes: &[u8]) -> bool {
    safe_name(bytes) && !bytes.starts_with(b"-") && !bytes.iter().any(|&b| b < 0x20 || b == 0x7f) && bytes.len() <= 255
}

/// The file name a URL ends in, decoded: `index.html` when its path ends in a slash. `None` when
/// that name fails [`remote_name`].
pub fn url_name(url: &url::Url) -> Option<Vec<u8>> {
    let part = url.path().rsplit('/').next().unwrap_or_default();
    if part.is_empty() {
        return Some(b"index.html".to_vec());
    }
    // A decoded slash must never become a path separator: remote_name refuses it.
    Some(percent_encoding::percent_decode_str(part).collect()).filter(|name: &Vec<u8>| remote_name(name))
}

/// The file name in a `Content-Disposition` value (RFC 6266), as bytes. `filename*` (RFC 5987,
/// UTF-8 or ISO-8859-1) wins over `filename`; a name that fails [`remote_name`] is passed over.
/// `None` when neither gives a usable name.
pub fn disposition_name(value: &[u8]) -> Option<Vec<u8>> {
    let params = parameters(value);
    let extended = params.iter().filter(|(name, _)| name == "filename*").find_map(|(_, value)| extended_value(value));
    let plain = params.iter().filter(|(name, _)| name == "filename").map(|(_, value)| value.clone());
    extended.into_iter().chain(plain).find(|name| remote_name(name))
}

/// The parameters after the disposition type, names in lower case, quoted strings unquoted.
fn parameters(value: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut params = Vec::new();
    let mut rest = match value.iter().position(|&b| b == b';') {
        Some(at) => &value[at + 1..],
        None => return params,
    };
    loop {
        rest = trim_start(rest);
        if rest.is_empty() {
            return params;
        }
        let end = rest.iter().position(|&b| b == b'=' || b == b';').unwrap_or(rest.len());
        let name = String::from_utf8_lossy(trim_end(&rest[..end])).to_ascii_lowercase();
        rest = &rest[end..];
        if rest.first() != Some(&b'=') {
            // A parameter with no value: skip it.
            rest = rest.get(1..).unwrap_or_default();
            continue;
        }
        rest = trim_start(&rest[1..]);
        let value = if rest.first() == Some(&b'"') {
            let mut value = Vec::new();
            let mut at = 1;
            while let Some(&b) = rest.get(at) {
                match b {
                    b'"' => break,
                    b'\\' if at + 1 < rest.len() => {
                        value.push(rest[at + 1]);
                        at += 2;
                        continue;
                    }
                    _ => value.push(b),
                }
                at += 1;
            }
            rest = rest.get(at + 1..).unwrap_or_default();
            value
        } else {
            let end = rest.iter().position(|&b| b == b';').unwrap_or(rest.len());
            let value = trim_end(&rest[..end]).to_vec();
            rest = &rest[end..];
            value
        };
        params.push((name, value));
        // Whatever follows up to the next `;` is not part of this parameter.
        rest = match rest.iter().position(|&b| b == b';') {
            Some(at) => &rest[at + 1..],
            None => &[],
        };
    }
}

/// `charset'language'percent-encoded` (RFC 5987), decoded to UTF-8 bytes.
fn extended_value(value: &[u8]) -> Option<Vec<u8>> {
    let mut parts = value.splitn(3, |&b| b == b'\'');
    let (charset, _language, encoded) = (parts.next()?, parts.next()?, parts.next()?);
    let bytes: Vec<u8> = percent_decode(encoded)?;
    match charset.to_ascii_lowercase().as_slice() {
        b"utf-8" => Some(bytes),
        b"iso-8859-1" => Some(bytes.iter().map(|&b| char::from(b)).collect::<String>().into_bytes()),
        _ => None,
    }
}

fn percent_decode(text: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0;
    while let Some(&b) = text.get(at) {
        if b == b'%' {
            let hex = std::str::from_utf8(text.get(at + 1..at + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            out.push(b);
            at += 1;
        }
    }
    Some(out)
}

fn trim_start(bytes: &[u8]) -> &[u8] {
    let start = bytes.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(bytes.len());
    &bytes[start..]
}

fn trim_end(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().rposition(|b| !b.is_ascii_whitespace()).map_or(0, |at| at + 1);
    &bytes[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(value: &str) -> Option<String> {
        disposition_name(value.as_bytes()).map(|n| String::from_utf8(n).unwrap())
    }

    #[test]
    fn reads_plain_and_quoted_names() {
        assert_eq!(name("attachment; filename=report.pdf").as_deref(), Some("report.pdf"));
        assert_eq!(name("attachment; filename=\"two words.txt\"").as_deref(), Some("two words.txt"));
        // Windows has no name with a quotation mark in it.
        let quoted = name("Attachment ; FileName = \"a\\\"b.txt\" ; size=3");
        assert_eq!(quoted.as_deref(), cfg!(unix).then_some("a\"b.txt"));
        assert_eq!(name("inline; filename=\"semi;colon.txt\"").as_deref(), Some("semi;colon.txt"));
        assert_eq!(name("attachment; size=3; filename=last.bin").as_deref(), Some("last.bin"));
    }

    #[test]
    fn the_extended_name_wins() {
        assert_eq!(
            name("attachment; filename=\"resume.pdf\"; filename*=UTF-8''r%C3%A9sum%C3%A9.pdf").as_deref(),
            Some("résumé.pdf")
        );
        assert_eq!(name("attachment; filename*=utf-8'en'na%C3%AFve.txt; filename=naive.txt").as_deref(), Some("naïve.txt"));
        assert_eq!(name("attachment; filename*=ISO-8859-1''caf%E9.txt").as_deref(), Some("café.txt"));
        // A charset this can't read, or bad escapes, leave the plain name.
        assert_eq!(name("attachment; filename*=KOI8-R''%E1.txt; filename=plain.txt").as_deref(), Some("plain.txt"));
        assert_eq!(name("attachment; filename*=UTF-8''bad%G1.txt; filename=plain.txt").as_deref(), Some("plain.txt"));
    }

    #[cfg(windows)]
    #[test]
    fn names_that_windows_gives_another_meaning_are_passed_over() {
        for bad in ["a.txt:stream", "NUL", "con.txt", "COM1", "lpt¹.log", "end.", "end ", "what?.txt", "a|b"] {
            assert!(!safe_name(bad.as_bytes()), "{bad}");
        }
        for good in ["report.pdf", "COM10", "console.log", "né.txt", ".config"] {
            assert!(safe_name(good.as_bytes()), "{good}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn names_keep_their_bytes() {
        assert_eq!(disposition_name(b"attachment; filename=\"\xff\xfe.bin\""), Some(b"\xff\xfe.bin".to_vec()));
        assert_eq!(disposition_name(b"attachment; filename*=UTF-8''%FF.bin"), Some(b"\xff.bin".to_vec()));
    }

    #[test]
    fn unsafe_names_are_passed_over() {
        for bad in [
            "attachment; filename=\"../../etc/passwd\"",
            "attachment; filename=\"dir/file\"",
            "attachment; filename=\"C:\\\\temp\\\\x.exe\"",
            "attachment; filename=..",
            "attachment; filename=.",
            "attachment; filename=\"\"",
            "attachment; filename=-rf",
            "attachment; filename*=UTF-8''a%0Ab.txt",
            "attachment; filename*=UTF-8''a%00b.txt",
            "attachment",
            "attachment; filename",
        ] {
            assert_eq!(name(bad), None, "{bad}");
        }
        assert_eq!(name(&format!("attachment; filename={}", "a".repeat(256))), None);
        // An unsafe extended name leaves a safe plain one.
        assert_eq!(name("attachment; filename*=UTF-8''..%2Fx; filename=x").as_deref(), Some("x"));
    }

    #[test]
    fn remote_names_are_stricter_than_safe_ones() {
        assert!(safe_name(b"-x") && !remote_name(b"-x"));
        assert_eq!(safe_name(b"a\tb"), cfg!(unix));
        assert!(!remote_name(b"a\tb"));
        assert!(remote_name("café.txt".as_bytes()));
    }
}
