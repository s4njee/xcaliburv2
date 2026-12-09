//! A hex dump for files nothing else can show: offset, bytes, and the printable ASCII.

/// Bytes per line.
pub const WIDTH: usize = 16;

/// One line for `bytes` (at most [`WIDTH`]) at `offset`:
/// `00000010  48 65 6c 6c 6f 0a 00 ff  …  |Hello...|`.
pub fn line(offset: usize, bytes: &[u8]) -> String {
    let mut s = format!("{offset:08x} ");
    for i in 0..WIDTH {
        if i % 8 == 0 {
            s.push(' ');
        }
        match bytes.get(i) {
            Some(b) => s.push_str(&format!("{b:02x} ")),
            None => s.push_str("   "),
        }
    }
    s.push(' ');
    s.push('|');
    s.extend(bytes.iter().map(|&b| {
        if b.is_ascii_graphic() || b == b' ' {
            b as char
        } else {
            '.'
        }
    }));
    s.push('|');
    s
}

/// Every line of `data`.
pub fn lines(data: &[u8]) -> Vec<String> {
    data.chunks(WIDTH)
        .enumerate()
        .map(|(i, c)| line(i * WIDTH, c))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hexdump_c_layout() {
        assert_eq!(
            line(0x10, b"Hello\n\x00\xffABCDEFGH"),
            "00000010  48 65 6c 6c 6f 0a 00 ff  41 42 43 44 45 46 47 48  |Hello...ABCDEFGH|"
        );
        // A short last line keeps the ASCII column where the full lines have it.
        let short = line(0, b"ab");
        let full = line(0, &[b'a'; WIDTH]);
        assert!(short.starts_with("00000000  61 62    "));
        assert!(short.ends_with("  |ab|"));
        assert_eq!(short.find('|'), full.find('|'));
        let all = lines(&[0u8; 33]);
        assert_eq!(all.len(), 3);
        assert!(all[2].starts_with("00000020  00    "));
        assert!(lines(&[]).is_empty());
    }
}
