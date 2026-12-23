//! Whether a picture file has its end. ImageIO decodes a half-copied photo without a word and
//! says it is complete (measured with every way of asking), so on a Mac without libvips the
//! file's own structure is read first. libvips refuses such files itself (`fail-on=truncated`).

use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Result, bail};

/// Refuses a JPEG, PNG, HEIF, AVIF or WebP file whose end is missing. Other kinds, and files
/// that are damaged in other ways, are left to the decoder.
pub(crate) fn check(source: &Path) -> Result<()> {
    let file = File::open(source)?;
    let length = file.metadata()?.len();
    match is_cut(&mut BufReader::new(file), length) {
        Ok(false) => Ok(()),
        Ok(true) => bail!("This picture is cut short: the end of the file is missing"),
        Err(err) if err.kind() == ErrorKind::UnexpectedEof => {
            bail!("This picture is cut short: the end of the file is missing")
        }
        Err(err) => Err(err.into()),
    }
}

/// An early end is `UnexpectedEof` or `Ok(true)`.
fn is_cut(file: &mut (impl BufRead + Seek), length: u64) -> std::io::Result<bool> {
    let mut magic = [0; 12];
    if length < 12 {
        return Ok(false);
    }
    file.read_exact(&mut magic)?;
    if magic.starts_with(&[0xff, 0xd8, 0xff]) {
        file.seek(SeekFrom::Start(2))?;
        return jpeg_is_cut(file);
    }
    if magic.starts_with(b"\x89PNG\r\n\x1a\n") {
        let mut at = 8;
        loop {
            file.seek(SeekFrom::Start(at))?;
            let mut chunk = [0; 8];
            file.read_exact(&mut chunk)?;
            // The length, the kind, the data and a CRC.
            at += 12 + u64::from(be32(&chunk));
            if at > length {
                return Ok(true);
            }
            if &chunk[4..] == b"IEND" {
                return Ok(false);
            }
        }
    }
    if &magic[4..8] == b"ftyp" {
        let mut at = 0;
        while at < length {
            file.seek(SeekFrom::Start(at))?;
            let mut head = [0; 8];
            file.read_exact(&mut head)?;
            let size = match be32(&head) {
                0 => return Ok(false), // To the end of the file.
                1 => {
                    let mut large = [0; 8];
                    file.read_exact(&mut large)?;
                    u64::from_be_bytes(large)
                }
                size => u64::from(size),
            };
            if size < 8 {
                return Ok(false); // Not a box: for the decoder to judge.
            }
            at = at.saturating_add(size);
        }
        return Ok(at > length);
    }
    if magic.starts_with(b"RIFF") && &magic[8..] == b"WEBP" {
        let size = u32::from_le_bytes([magic[4], magic[5], magic[6], magic[7]]);
        return Ok(u64::from(size) + 8 > length);
    }
    Ok(false)
}

/// From after the first marker to the end-of-image one. A thumbnail's own end marker is inside a
/// segment, which is stepped over.
fn jpeg_is_cut(file: &mut (impl BufRead + Seek)) -> std::io::Result<bool> {
    let mut skipped = Vec::new();
    loop {
        // Picture data and stray bytes go by here: in them 0xFF is always followed by a zero
        // or a restart marker.
        skipped.clear();
        file.by_ref().take(1 << 20).read_until(0xff, &mut skipped)?;
        match skipped.last() {
            None => return Ok(true),
            Some(0xff) => (),
            Some(_) => continue,
        }
        let mut marker = [0xff];
        while marker[0] == 0xff {
            file.read_exact(&mut marker)?;
        }
        match marker[0] {
            0xd9 => return Ok(false),
            0x00 | 0x01 | 0xd0..=0xd8 => (),
            _ => {
                let mut size = [0; 2];
                file.read_exact(&mut size)?;
                let rest = i64::from(u16::from_be_bytes(size)) - 2;
                file.seek_relative(rest.max(0))?;
            }
        }
    }
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn cut(data: &[u8]) -> bool {
        is_cut(&mut Cursor::new(data), data.len() as u64).unwrap_or_else(|err| {
            assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
            true
        })
    }

    fn every_cut_shows(whole: &[u8]) {
        assert!(!cut(whole));
        assert!(!cut(&[whole, b"trailing data"].concat()));
        for length in 12..whole.len() {
            assert!(cut(&whole[..length]), "{length} of {}", whole.len());
        }
    }

    #[test]
    fn a_missing_end_shows_wherever_the_file_was_cut() {
        let segment = |marker: u8, body: &[u8]| {
            let size = (body.len() as u16 + 2).to_be_bytes();
            [&[0xff, marker], &size[..], body].concat()
        };
        let scan = [1, 2, 0xff, 0, 3, 0xff, 0xd0, 4, 0xff, 0xff, 0xd1, 5];
        every_cut_shows(
            &[
                vec![0xff, 0xd8],
                // A thumbnail with an end marker of its own.
                segment(0xe1, b"Exif\0\0\xff\xd8thumbnail\xff\xd9"),
                segment(0xda, b"scan one"),
                scan.to_vec(),
                segment(0xc4, b"tables between scans \xff\xd9"),
                segment(0xda, b"scan two"),
                scan.to_vec(),
                vec![0xff, 0xd9],
            ]
            .concat(),
        );
        let chunk = |kind: &[u8], body: &[u8]| {
            [&(body.len() as u32).to_be_bytes()[..], kind, body, b"crc!"].concat()
        };
        every_cut_shows(
            &[
                b"\x89PNG\r\n\x1a\n".to_vec(),
                chunk(b"IHDR", b"sizes"),
                chunk(b"IDAT", b"IEND is only a word here"),
                chunk(b"IEND", b""),
            ]
            .concat(),
        );
        every_cut_shows(b"RIFF\x0c\0\0\0WEBPVP8 data");
    }

    #[test]
    fn a_box_that_goes_past_the_end_is_cut() {
        let part = |kind: &[u8], body: &[u8]| {
            [&(body.len() as u32 + 8).to_be_bytes()[..], kind, body].concat()
        };
        let whole = [
            part(b"ftyp", b"heic\0\0\0\0"),
            part(b"meta", b"items"),
            part(b"mdat", b"tiles"),
        ]
        .concat();
        assert!(!cut(&whole));
        assert!(cut(&whole[..whole.len() - 1]));
        assert!(cut(&whole[..whole.len() - 11]), "in the header");
        let mut large = part(b"ftyp", b"heic\0\0\0\0");
        large.extend(b"\0\0\0\x01mdat\0\0\0\0\0\0\0\x14tile");
        assert!(!cut(&large));
        assert!(cut(&large[..large.len() - 1]));
        let mut open = part(b"ftyp", b"heic\0\0\0\0");
        open.extend(b"\0\0\0\0mdatto the end");
        assert!(!cut(&open));
    }
}
