//! shared-mime-info content sniffing: the binary `magic` file (spec "The magic files").
//!
//! ```text
//! MIME-Magic\0\n
//! [priority:mime/type]\n
//! [indent]>start-offset=<u16 BE length><value>[&<mask>][~word-size][+range-length]\n
//! ```
//!
//! A section matches when any top-level rule matches; a rule with nested (indent + 1) rules
//! matches only if one of those does too.

use std::io::Read;
use std::path::Path;

/// Bytes read from a file to sniff it. Rules past this offset are skipped (none of the stock
/// rules go beyond ~33 KB, for ISO 9660).
pub const MAX_READ: usize = 64 * 1024;

#[derive(Debug, Clone)]
struct Rule {
    indent: u32,
    offset: usize,
    value: Vec<u8>,
    mask: Option<Vec<u8>>,
    range: usize,
}

impl Rule {
    fn end(&self) -> usize {
        self.offset + self.range + self.value.len()
    }

    fn matches(&self, data: &[u8]) -> bool {
        let n = self.value.len();
        for start in self.offset..self.offset + self.range {
            let Some(window) = data.get(start..start + n) else {
                return false;
            };
            let hit = match &self.mask {
                None => window == self.value.as_slice(),
                Some(mask) => window
                    .iter()
                    .zip(&self.value)
                    .zip(mask)
                    .all(|((d, v), m)| d & m == v & m),
            };
            if hit {
                return true;
            }
        }
        false
    }
}

#[derive(Debug, Clone)]
struct Section {
    priority: u32,
    mime: String,
    rules: Vec<Rule>,
}

impl Section {
    fn matches(&self, data: &[u8]) -> bool {
        let mut i = 0;
        while i < self.rules.len() {
            let (hit, next) = eval(&self.rules, i, data);
            if hit {
                return true;
            }
            i = next;
        }
        false
    }
}

/// Evaluate rule `i` and its subtree; returns (matched, index after the subtree).
fn eval(rules: &[Rule], i: usize, data: &[u8]) -> (bool, usize) {
    let r = &rules[i];
    let own = r.matches(data);
    let mut j = i + 1;
    let mut has_child = false;
    let mut child_hit = false;
    while j < rules.len() && rules[j].indent > r.indent {
        has_child = true;
        if own && !child_hit {
            let (hit, next) = eval(rules, j, data);
            child_hit = hit;
            j = next;
        } else {
            j += 1;
        }
    }
    (own && (!has_child || child_hit), j)
}

#[derive(Debug, Default, Clone)]
pub struct Magic {
    /// Highest priority first.
    sections: Vec<Section>,
    /// Bytes needed to evaluate every rule, capped at [`MAX_READ`].
    extent: usize,
}

impl Magic {
    /// Parse and merge `magic` files; earlier files win on equal priority (pass the user's
    /// data dir first, as the XDG search path orders them).
    pub fn load_from<'a>(files: impl IntoIterator<Item = &'a Path>) -> Self {
        let mut m = Magic::default();
        for f in files {
            if let Ok(bytes) = std::fs::read(f) {
                m.sections.extend(parse(&bytes));
            }
        }
        m.finish();
        m
    }

    /// Signatures of common types, for systems without a shared-mime-info database. Each rule
    /// is a type and the (offset, bytes) pairs that must all be there.
    pub fn builtin() -> Self {
        type Signature = (&'static str, &'static [(usize, &'static [u8])]);
        const SIGNATURES: &[Signature] = &[
            ("image/png", &[(0, b"\x89PNG\r\n\x1a\n")]),
            ("image/jpeg", &[(0, b"\xff\xd8\xff")]),
            ("image/gif", &[(0, b"GIF8")]),
            ("image/webp", &[(0, b"RIFF"), (8, b"WEBP")]),
            ("image/tiff", &[(0, b"II*\0")]),
            ("image/tiff", &[(0, b"MM\0*")]),
            ("image/avif", &[(4, b"ftypavif")]),
            ("image/heif", &[(4, b"ftyphei")]),
            ("audio/vnd.wave", &[(0, b"RIFF"), (8, b"WAVE")]),
            ("audio/flac", &[(0, b"fLaC")]),
            ("audio/ogg", &[(0, b"OggS")]),
            ("audio/mpeg", &[(0, b"ID3")]),
            ("audio/mp4", &[(4, b"ftypM4A")]),
            ("video/vnd.avi", &[(0, b"RIFF"), (8, b"AVI ")]),
            ("video/quicktime", &[(4, b"ftypqt")]),
            ("video/mp4", &[(4, b"ftyp")]),
            ("video/matroska", &[(0, b"\x1a\x45\xdf\xa3")]),
            ("application/pdf", &[(0, b"%PDF-")]),
            ("application/zip", &[(0, b"PK\x03\x04")]),
            ("application/gzip", &[(0, b"\x1f\x8b")]),
            ("application/x-bzip2", &[(0, b"BZh")]),
            ("application/x-xz", &[(0, b"\xfd7zXZ\0")]),
            ("application/zstd", &[(0, b"\x28\xb5\x2f\xfd")]),
            ("application/x-7z-compressed", &[(0, b"7z\xbc\xaf\x27\x1c")]),
            ("application/vnd.rar", &[(0, b"Rar!\x1a\x07")]),
            ("application/x-tar", &[(257, b"ustar")]),
            ("application/vnd.sqlite3", &[(0, b"SQLite format 3\0")]),
            ("application/x-mach-binary", &[(0, b"\xcf\xfa\xed\xfe")]),
            (
                "application/x-mach-binary",
                &[(0, b"\xca\xfe\xba\xbe\0\0\0")],
            ),
            ("application/x-executable", &[(0, b"\x7fELF")]),
            ("text/x-python", &[(0, b"#!/usr/bin/env python")]),
            ("text/x-python", &[(0, b"#!/usr/bin/python")]),
            ("text/x-shellscript", &[(0, b"#!/bin/")]),
            ("text/x-shellscript", &[(0, b"#!/usr/bin/env bash")]),
            ("text/x-shellscript", &[(0, b"#!/usr/bin/env zsh")]),
            ("text/x-shellscript", &[(0, b"#!/usr/bin/env sh")]),
            ("application/xml", &[(0, b"<?xml")]),
        ];
        let mut m = Magic {
            sections: SIGNATURES
                .iter()
                .map(|(mime, parts)| Section {
                    priority: 50,
                    mime: (*mime).into(),
                    // Each part is nested in the one before it, so all of them must match.
                    rules: parts
                        .iter()
                        .zip(0..)
                        .map(|((offset, value), indent)| Rule {
                            indent,
                            offset: *offset,
                            value: value.to_vec(),
                            mask: None,
                            range: 1,
                        })
                        .collect(),
                })
                .collect(),
            extent: 0,
        };
        m.finish();
        m
    }

    pub fn parse(bytes: &[u8]) -> Self {
        let mut m = Magic {
            sections: parse(bytes),
            extent: 0,
        };
        m.finish();
        m
    }

    fn finish(&mut self) {
        // Stable: equal priorities keep file order.
        self.sections.sort_by_key(|s| std::cmp::Reverse(s.priority));
        self.extent = self
            .sections
            .iter()
            .flat_map(|s| s.rules.iter().map(Rule::end))
            .max()
            .unwrap_or(0)
            .min(MAX_READ);
    }

    pub fn is_empty(&self) -> bool {
        self.sections.is_empty()
    }

    /// How many leading bytes of a file `sniff` wants.
    pub fn extent(&self) -> usize {
        self.extent
    }

    /// The highest-priority type whose rules match `data`.
    pub fn sniff(&self, data: &[u8]) -> Option<&str> {
        self.sections
            .iter()
            .find(|s| s.matches(data))
            .map(|s| s.mime.as_str())
    }
}

/// shared-mime-info's fallback: data that looks like text is `text/plain`. No NULs and valid
/// UTF-8 in the first bytes (a character cut off at the end is fine).
pub fn looks_like_text(data: &[u8]) -> bool {
    let head = &data[..data.len().min(512)];
    if head.contains(&0) {
        return false;
    }
    match std::str::from_utf8(head) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none() && head.len() - e.valid_up_to() < 4,
    }
}

/// Read up to `n` leading bytes. Opens non-blocking so a file that turned into a FIFO since it
/// was stat'ed can't hang the caller. An online-only file is refused, not downloaded.
pub fn read_head(path: &Path, n: usize) -> std::io::Result<Vec<u8>> {
    let _local = xx_core::cloud::no_downloads();
    xx_core::cloud::local(path)?;
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags};
        std::fs::File::from(rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
            Mode::empty(),
        )?)
    };
    #[cfg(not(unix))]
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    let mut buf = Vec::with_capacity(n);
    file.take(n as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

fn parse(bytes: &[u8]) -> Vec<Section> {
    const HEADER: &[u8] = b"MIME-Magic\0\n";
    let Some(mut rest) = bytes.strip_prefix(HEADER) else {
        return Vec::new();
    };
    let mut sections: Vec<Section> = Vec::new();
    while !rest.is_empty() {
        if rest[0] == b'[' {
            let Some(end) = rest.iter().position(|&b| b == b'\n') else {
                break;
            };
            let head = String::from_utf8_lossy(&rest[1..end]);
            rest = &rest[end + 1..];
            if let Some((prio, mime)) = head.trim_end_matches(']').split_once(':') {
                sections.push(Section {
                    priority: prio.parse().unwrap_or(50),
                    mime: mime.to_string(),
                    rules: Vec::new(),
                });
            }
            continue;
        }
        match parse_rule(rest) {
            Some((rule, after)) => {
                if let Some(s) = sections.last_mut() {
                    s.rules.push(rule);
                }
                rest = after;
            }
            None => {
                // Unknown syntax: skip to the next line, as the spec asks of readers.
                match rest.iter().position(|&b| b == b'\n') {
                    Some(i) => rest = &rest[i + 1..],
                    None => break,
                }
            }
        }
    }
    sections.retain(|s| !s.rules.is_empty());
    sections
}

fn digits(s: &[u8]) -> (Option<usize>, &[u8]) {
    let n = s.iter().take_while(|b| b.is_ascii_digit()).count();
    if n == 0 {
        return (None, s);
    }
    let v = std::str::from_utf8(&s[..n])
        .ok()
        .and_then(|t| t.parse().ok());
    (v, &s[n..])
}

fn parse_rule(s: &[u8]) -> Option<(Rule, &[u8])> {
    let (indent, s) = digits(s);
    let s = s.strip_prefix(b">")?;
    let (offset, s) = digits(s);
    let s = s.strip_prefix(b"=")?;
    let len = u16::from_be_bytes([*s.first()?, *s.get(1)?]) as usize;
    let s = &s[2..];
    let mut value = s.get(..len)?.to_vec();
    let mut s = &s[len..];
    let mut mask = None;
    if let Some(m) = s.strip_prefix(b"&") {
        mask = Some(m.get(..len)?.to_vec());
        s = &m[len..];
    }
    let mut word = 1;
    if let Some(w) = s.strip_prefix(b"~") {
        let (v, r) = digits(w);
        word = v.unwrap_or(1);
        s = r;
    }
    let mut range = 1;
    if let Some(r) = s.strip_prefix(b"+") {
        let (v, r) = digits(r);
        range = v.unwrap_or(1).max(1);
        s = r;
    }
    let s = s.strip_prefix(b"\n")?;
    // Multi-byte words are stored big-endian; compare in host order.
    if cfg!(target_endian = "little") && word > 1 && len.is_multiple_of(word) {
        for chunk in value.chunks_mut(word) {
            chunk.reverse();
        }
        if let Some(m) = mask.as_mut() {
            for chunk in m.chunks_mut(word) {
                chunk.reverse();
            }
        }
    }
    Some((
        Rule {
            indent: indent.unwrap_or(0) as u32,
            offset: offset?,
            value,
            mask,
            range,
        },
        s,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(indent: &str, offset: usize, value: &[u8], extra: &[u8]) -> Vec<u8> {
        let mut v = indent.as_bytes().to_vec();
        v.extend(format!(">{offset}=").as_bytes());
        v.extend((value.len() as u16).to_be_bytes());
        v.extend(value);
        v.extend(extra);
        v.push(b'\n');
        v
    }

    fn db() -> Magic {
        let mut f = b"MIME-Magic\0\n".to_vec();
        f.extend(b"[50:image/png]\n");
        f.extend(rule("", 0, b"\x89PNG", b""));
        // Nested: "PK" at 0 and then "mimetype" at 30 → OpenDocument; plain PK → zip.
        f.extend(b"[70:application/vnd.oasis.opendocument.text]\n");
        f.extend(rule("", 0, b"PK\x03\x04", b""));
        f.extend(rule("1", 30, b"mimetype", b""));
        f.extend(b"[40:application/zip]\n");
        f.extend(rule("", 0, b"PK\x03\x04", b""));
        // Range: "%PDF-" anywhere in the first 10 bytes.
        f.extend(b"[50:application/pdf]\n");
        f.extend(rule("", 0, b"%PDF-", b"+10"));
        // Mask: high nibble only.
        f.extend(b"[50:application/x-masked]\n");
        f.extend(rule("", 0, b"\xA0", b"&\xF0"));
        f.extend(b"[50:application/x-unknown-syntax]\n");
        f.extend(b"garbage line\n");
        Magic::parse(&f)
    }

    #[test]
    fn plain_nested_range_and_mask_rules() {
        let m = db();
        assert_eq!(m.sniff(b"\x89PNG\r\n"), Some("image/png"));
        let mut odt = b"PK\x03\x04".to_vec();
        odt.resize(30, 0);
        odt.extend(b"mimetypeapplication/vnd.oasis");
        assert_eq!(
            m.sniff(&odt),
            Some("application/vnd.oasis.opendocument.text")
        );
        assert_eq!(m.sniff(b"PK\x03\x04rest"), Some("application/zip"));
        assert_eq!(m.sniff(b"\xef\xbb\xbf  %PDF-1.7"), Some("application/pdf"));
        assert_eq!(m.sniff(b"0123456789%PDF-"), None, "outside the range");
        assert_eq!(m.sniff(b"\xA7"), Some("application/x-masked"));
        assert_eq!(m.sniff(b"\xB0"), None);
        assert_eq!(m.sniff(b""), None);
        assert!(m.extent() >= 38);
    }

    #[test]
    fn word_size_is_host_order() {
        let mut f = b"MIME-Magic\0\n[50:x/le16]\n".to_vec();
        f.extend(rule("", 0, b"\x12\x34", b"~2"));
        let m = Magic::parse(&f);
        let host = 0x1234u16.to_ne_bytes();
        assert_eq!(m.sniff(&host), Some("x/le16"));
    }

    #[test]
    fn text_heuristic() {
        assert!(looks_like_text(b"hello\nworld\n"));
        assert!(looks_like_text("héllo".as_bytes()));
        assert!(
            looks_like_text(&"é".as_bytes()[..1]),
            "cut-off char at the end"
        );
        assert!(!looks_like_text(b"\x00\x01binary"));
        assert!(!looks_like_text(b"\xff\xfe\xfd text"));
    }

    #[test]
    fn system_magic_parses_and_sniffs() {
        let path = Path::new("/usr/share/mime/magic");
        if !path.exists() {
            return; // no shared-mime-info on this machine
        }
        let m = Magic::load_from([path]);
        assert!(!m.is_empty());
        assert_eq!(m.sniff(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"), Some("image/png"));
        assert_eq!(m.sniff(b"%PDF-1.7\n"), Some("application/pdf"));
        // Renamed text/x-shellscript in shared-mime-info 2.3; older databases use application/.
        let sh = m.sniff(b"#!/bin/sh\necho hi\n").unwrap();
        assert!(sh.ends_with("/x-shellscript"), "{sh}");
    }

    #[test]
    fn fifo_is_not_read() {
        let d = tempfile::tempdir().unwrap();
        let fifo = d.path().join("pipe");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        // Must return promptly instead of blocking for a writer.
        assert!(read_head(&fifo, 16).is_err());
        let f = d.path().join("f");
        std::fs::write(&f, b"abcdef").unwrap();
        assert_eq!(read_head(&f, 3).unwrap(), b"abc");
    }
}
