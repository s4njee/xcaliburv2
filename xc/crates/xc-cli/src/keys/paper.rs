//! A printable, checksummed representation of an XC private key.
use super::Kind;
use base64::{Engine, engine::general_purpose::STANDARD};
use qrcode::{EcLevel, QrCode, render::unicode::Dense1x2};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::io::{self, Write};
use xc_core::{Error, Result};
use zeroize::Zeroizing;

fn marker(kind: Kind, edge: &str) -> String {
    let kind = kind.word().to_ascii_uppercase();
    format!("-----{edge} XC {kind} KEY V1-----")
}

/// The kind of key a backup holds, from its first line.
pub(super) fn kind(input: &[u8]) -> Option<Kind> {
    [Kind::Signing, Kind::Encryption].into_iter().find(|kind| {
        let begin = marker(*kind, "BEGIN");
        input
            .split(|&byte| byte == b'\n')
            .any(|line| line.trim_ascii() == begin.as_bytes())
    })
}

const CHUNK: usize = 36;
pub(super) const LIMIT: usize = 32 * 1024;

fn checksum(kind: Kind, name: &str, index: u32, data: &[u8]) -> u64 {
    let mut hash = Sha256::new();
    hash.update(b"xc ");
    hash.update(kind.word());
    hash.update(b" key paper backup v1\0");
    hash.update(name.as_bytes());
    hash.update([0]);
    hash.update(index.to_be_bytes());
    hash.update(data);
    u64::from_be_bytes(hash.finalize()[..8].try_into().expect("eight digest bytes"))
}

pub(super) fn encode(kind: Kind, name: &str, secret: &[u8]) -> Zeroizing<String> {
    let mut record = Zeroizing::new(format!("{}\n{name}\n", marker(kind, "BEGIN")));
    for (index, chunk) in secret.chunks(CHUNK).enumerate() {
        let index = index as u32 + 1;
        let encoded = Zeroizing::new(STANDARD.encode(chunk));
        writeln!(
            record,
            "{index:03} {} {:016x}",
            *encoded,
            checksum(kind, name, index, chunk)
        )
        .expect("writing to a string");
    }
    writeln!(record, "{}", marker(kind, "END")).expect("writing to a string");
    record
}

pub(super) fn decode(kind: Kind, input: &[u8]) -> Result<(&str, Zeroizing<Vec<u8>>)> {
    let (begin, end) = (marker(kind, "BEGIN"), marker(kind, "END"));
    let input = std::str::from_utf8(input)
        .map_err(|_| Error::corrupt(format!("paper {kind} key is not UTF-8")))?;
    let mut lines = input.lines();
    if !lines.any(|line| line.trim() == begin) {
        return Err(Error::corrupt(format!("missing paper {kind} key header")));
    }
    let name = lines
        .next()
        .ok_or_else(|| Error::corrupt(format!("missing paper {kind} key name")))?;
    super::validate_name(name)?;
    let mut key = Zeroizing::new(Vec::new());
    let mut last = CHUNK;
    for (line_index, line) in lines.by_ref().enumerate() {
        if line.trim() == end {
            if key.is_empty() || lines.any(|line| line.trim() == begin) {
                return Err(Error::corrupt(format!(
                    "expected one complete paper {kind} key"
                )));
            }
            return Ok((name, key));
        }
        let index = line_index as u32 + 1;
        let invalid = || {
            Error::corrupt(format!(
                "invalid checksum or numbering on paper key line {index}"
            ))
        };
        let mut fields = line.split_ascii_whitespace();
        let number = fields.next().and_then(|field| field.parse::<u32>().ok());
        let text = fields.next().ok_or_else(invalid)?;
        let declared = fields
            .next()
            .and_then(|field| u64::from_str_radix(field, 16).ok());
        let chunk = Zeroizing::new(STANDARD.decode(text).map_err(|_| invalid())?);
        if number != Some(index)
            || last != CHUNK
            || !(1..=CHUNK).contains(&chunk.len())
            || declared != Some(checksum(kind, name, index, &chunk))
            || fields.next().is_some()
        {
            return Err(invalid());
        }
        last = chunk.len();
        key.extend_from_slice(&chunk);
    }
    Err(Error::corrupt(format!(
        "missing paper {kind} key end marker"
    )))
}

pub(super) fn print(kind: Kind, mut out: impl Write, record: &str) -> io::Result<()> {
    out.write_all(record.as_bytes())?;
    if let Ok(code) = QrCode::with_error_correction_level(record, EcLevel::M) {
        let qr = Zeroizing::new(code.render::<Dense1x2>().build());
        writeln!(out, "\n{}", *qr)?;
    }
    let flag = match kind {
        Kind::Signing => " --sign",
        Kind::Encryption => "",
    };
    writeln!(
        out,
        "\nKeep this backup private. To recover it, scan the QR or transcribe every line\n\
         between the markers and run xc key import{flag} --paper < backup.txt."
    )?;
    match kind {
        Kind::Signing => writeln!(
            out,
            "For an age-protected on-disk copy, Go age 1.3 can decrypt the file back to this record."
        ),
        Kind::Encryption => writeln!(
            out,
            "Without xc: the middle column, decoded from base64, is the key as age writes it. Save it\n\
             in a file and open archives with Go age 1.3 or later: age -d -i FILE ARCHIVE."
        ),
    }
}
