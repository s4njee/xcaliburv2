//! A printable, checksummed representation of an XC signing private key.
use base64::{Engine, engine::general_purpose::STANDARD};
use qrcode::{EcLevel, QrCode, render::unicode::Dense1x2};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::io::{self, Write};
use xc_core::{Error, Result};
use zeroize::Zeroizing;

const BEGIN: &str = "-----BEGIN XC SIGNING KEY V1-----";
const END: &str = "-----END XC SIGNING KEY V1-----";
const CHUNK: usize = 36;
pub(super) const LIMIT: usize = 32 * 1024;

fn checksum(name: &str, index: u32, data: &[u8]) -> u64 {
    let mut hash = Sha256::new();
    hash.update(b"xc signing key paper backup v1\0");
    hash.update(name.as_bytes());
    hash.update([0]);
    hash.update(index.to_be_bytes());
    hash.update(data);
    u64::from_be_bytes(hash.finalize()[..8].try_into().expect("eight digest bytes"))
}

pub(super) fn encode(name: &str, secret: &[u8]) -> Zeroizing<String> {
    let mut record = Zeroizing::new(format!("{BEGIN}\n{name}\n"));
    for (index, chunk) in secret.chunks(CHUNK).enumerate() {
        let index = index as u32 + 1;
        let encoded = Zeroizing::new(STANDARD.encode(chunk));
        writeln!(
            record,
            "{index:03} {} {:016x}",
            *encoded,
            checksum(name, index, chunk)
        )
        .expect("writing to a string");
    }
    writeln!(record, "{END}").expect("writing to a string");
    record
}

pub(super) fn decode(input: &[u8]) -> Result<(&str, Zeroizing<Vec<u8>>)> {
    let input =
        std::str::from_utf8(input).map_err(|_| Error::corrupt("paper signing key is not UTF-8"))?;
    let mut lines = input.lines();
    if !lines.any(|line| line.trim() == BEGIN) {
        return Err(Error::corrupt("missing paper signing key header"));
    }
    let name = lines
        .next()
        .ok_or_else(|| Error::corrupt("missing paper signing key name"))?;
    super::validate_name(name)?;
    let mut key = Zeroizing::new(Vec::new());
    let mut last = CHUNK;
    for (line_index, line) in lines.by_ref().enumerate() {
        if line.trim() == END {
            if key.is_empty() || lines.any(|line| line.trim() == BEGIN) {
                return Err(Error::corrupt("expected one complete paper signing key"));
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
            || declared != Some(checksum(name, index, &chunk))
            || fields.next().is_some()
        {
            return Err(invalid());
        }
        last = chunk.len();
        key.extend_from_slice(&chunk);
    }
    Err(Error::corrupt("missing paper signing key end marker"))
}

pub(super) fn print(mut out: impl Write, record: &str) -> io::Result<()> {
    out.write_all(record.as_bytes())?;
    if let Ok(code) = QrCode::with_error_correction_level(record, EcLevel::M) {
        let qr = Zeroizing::new(code.render::<Dense1x2>().build());
        writeln!(out, "\n{}", *qr)?;
    }
    writeln!(
        out,
        "\nKeep this backup private. To recover it, scan the QR or transcribe every line\n\
         between the markers and run xc key import --sign --paper < backup.txt.\n\
         For an age-protected on-disk copy, Go age 1.3 can decrypt the file back to this record."
    )
}
