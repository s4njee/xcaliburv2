//! Names on another system as Windows can have them, and back.
//!
//! A name there is bytes, and may have characters that no Windows name can: `:`, `?`, a `\\`, a
//! full stop at the end, or bytes that aren't text at all. Each such byte is shown as the
//! character 0xF000 above it, from a range Unicode leaves to programs. Cygwin, WSL and Windows'
//! own services for the Mac do the same, so Explorer lists every file and each can be opened.

/// Where the stand-ins start. The one for `/` is never a name's.
const STAND_IN: u16 = 0xf000;

fn forbidden(c: char) -> bool {
    c < ' ' || matches!(c, '"' | '*' | ':' | '<' | '>' | '?' | '\\' | '|')
}

/// The name Windows shows for `name`.
pub(crate) fn shown(name: &[u8]) -> Vec<u16> {
    let mut wide = Vec::with_capacity(name.len());
    let stand_in = |wide: &mut Vec<u16>, bytes: &[u8]| {
        wide.extend(bytes.iter().map(|&b| STAND_IN + u16::from(b)));
    };
    for chunk in name.utf8_chunks() {
        for c in chunk.valid().chars() {
            let mut buffer = [0; 4];
            // One of the stand-ins as a real name's character is spelled out, or it would lead back
            // to another name.
            if forbidden(c) || ('\u{f000}'..='\u{f0ff}').contains(&c) {
                stand_in(&mut wide, c.encode_utf8(&mut buffer).as_bytes());
            } else {
                wide.extend_from_slice(c.encode_utf16(&mut [0; 2]));
            }
        }
        stand_in(&mut wide, chunk.invalid());
    }
    // Windows drops these at the end of a name.
    if let Some(last) = wide.last_mut().filter(|last| [0x20, 0x2e].contains(*last)) {
        *last += STAND_IN;
    }
    wide
}

/// The name that `name`, as Windows has it, stands for. `None` if there can be none.
pub(crate) fn stored(name: &[u16]) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(name.len());
    for c in char::decode_utf16(name.iter().copied()) {
        let c = c.ok()?;
        match c {
            '\u{f000}'..='\u{f0ff}' => bytes.push((u32::from(c) & 0xff) as u8),
            _ if forbidden(c) => return None,
            _ => bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    super::far::plain_name(&bytes).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_comes_back_as_it_was() {
        let all: Vec<u8> = (1..=255).filter(|b| *b != b'/').collect();
        for name in [
            &b"notes.txt"[..],
            "Köln 日本 🎞".as_bytes(),
            b"12:30?.txt",
            b"back\\slash",
            b"ends with a dot.",
            b"ends with a space ",
            b"...",
            b"tab\there",
            b"\xff\xfe not text",
            "\u{f03a} \u{f0ff} \u{e000}".as_bytes(),
            &all,
        ] {
            let shown = shown(name);
            assert_eq!(stored(&shown).as_deref(), Some(name), "{name:?}");
            let text = String::from_utf16(&shown).unwrap();
            assert!(!text.contains(forbidden), "{text:?}");
            assert!(!text.ends_with(['.', ' ']), "{text:?}");
        }
        assert_eq!(
            shown(b"notes.txt"),
            "notes.txt".encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!(shown(b"a:b"), [0x61, 0xf03a, 0x62]);
    }

    #[test]
    fn a_name_that_would_lead_elsewhere_is_none() {
        for name in [
            &[][..],
            &[0x61, 0x3a, 0x62],
            &[0x2a],
            &[0x2e],
            &[0x2e, 0x2e],
            &[0xf02e, 0xf02e],
            &[0x61, 0xf02f, 0x62],
            &[0xf000],
            &[0xd800],
        ] {
            assert_eq!(stored(name), None, "{name:x?}");
        }
    }
}
