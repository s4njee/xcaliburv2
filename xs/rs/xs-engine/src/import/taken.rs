//! The day a photo was taken, from its EXIF. Only the first part of a file is read.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// Year, month and day.
pub type Day = (i32, u32, u32);

/// Raw photos keep their directories near the start; the picture comes after them.
const RAW_START: u64 = 2 << 20;

/// What the camera's clock said, if the file has it: JPEG, HEIC, PNG, WebP and the raw formats
/// that are TIFF inside (CR2, NEF, ARW, DNG, ORF, RW2) or carry a JPEG (RAF).
pub fn day(path: &Path) -> io::Result<Option<Day>> {
    let mut file = File::open(path)?;
    let mut start = Vec::new();
    file.by_ref().take(96).read_to_end(&mut start)?;
    let exif = if let Some(order) = tiff(&start) {
        file.rewind()?;
        let mut data = Vec::new();
        file.take(RAW_START).read_to_end(&mut data)?;
        // Olympus and Panasonic changed only the number after the byte order.
        data[2..4].copy_from_slice(order);
        exif::Reader::new().continue_on_error(true).read_raw(data)
    } else {
        // Fuji's raw names where its JPEG begins.
        let jpeg = start.starts_with(b"FUJIFILMCCD-RAW").then(|| start.get(84..88)).flatten();
        let at = jpeg.map_or(0, |at| u64::from(u32::from_be_bytes(at.try_into().unwrap_or_default())));
        file.seek(SeekFrom::Start(at))?;
        // The reader seeks by itself, but in HEIC only, which starts at 0.
        exif::Reader::new().continue_on_error(true).read_from_container(&mut BufReader::new(file))
    };
    let exif = match exif.or_else(|error| error.distill_partial_result(|_| {})) {
        Ok(exif) => exif,
        Err(exif::Error::Io(error)) if error.raw_os_error().is_some() => return Err(error),
        Err(_) => return Ok(None),
    };
    let tags = [exif::Tag::DateTimeOriginal, exif::Tag::DateTimeDigitized, exif::Tag::DateTime];
    Ok(tags.iter().find_map(|tag| match &exif.get_field(*tag, exif::In::PRIMARY)?.value {
        exif::Value::Ascii(parts) => parse(parts.first()?),
        _ => None,
    }))
}

/// The TIFF number in the byte order of a file that starts like one.
fn tiff(start: &[u8]) -> Option<&'static [u8; 2]> {
    match start.get(..4)? {
        b"II*\0" | b"IIU\0" | b"IIRO" | b"IIRS" => Some(b"*\0"),
        b"MM\0*" | b"MMOR" => Some(b"\0*"),
        _ => None,
    }
}

/// `2026:12:08 10:11:12`. A camera whose clock was never set writes zeros or blanks.
fn parse(text: &[u8]) -> Option<Day> {
    let text = std::str::from_utf8(text.get(..10)?).ok()?;
    let mut parts = text.split([':', '-', '/']).map(|part| part.parse::<u32>().ok());
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    (year >= 1800 && (1..=days).contains(&day)).then_some((year as i32, month, day))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A TIFF whose EXIF directory has `when` as `DateTimeOriginal`.
    fn tiff_taken(magic: &[u8; 4], when: &str) -> Vec<u8> {
        let mut data = magic.to_vec();
        data.extend(8u32.to_le_bytes());
        data.extend([1, 0, 0x69, 0x87, 4, 0, 1, 0, 0, 0, 26, 0, 0, 0, 0, 0, 0, 0]);
        data.extend([1, 0, 0x03, 0x90, 2, 0, 20, 0, 0, 0, 44, 0, 0, 0, 0, 0, 0, 0]);
        data.extend(when.as_bytes());
        data.push(0);
        data
    }

    fn jpeg_taken(when: &str) -> Vec<u8> {
        let mut exif = b"Exif\0\0".to_vec();
        exif.extend(tiff_taken(b"II*\0", when));
        let mut data = vec![0xff, 0xd8, 0xff, 0xe1];
        data.extend((exif.len() as u16 + 2).to_be_bytes());
        data.extend(exif);
        data.extend([0xff, 0xd9]);
        data
    }

    fn of(data: &[u8]) -> Option<Day> {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), data).unwrap();
        day(file.path()).unwrap()
    }

    #[test]
    fn photos_and_raws_say_when_they_were_taken() {
        let when = "2026:12:08 23:59:59";
        assert_eq!(of(&jpeg_taken(when)), Some((2026, 12, 8)));
        for magic in [b"II*\0", b"IIU\0", b"IIRO", b"IIRS"] {
            let mut raw = tiff_taken(magic, when);
            raw.resize(3 << 20, 7);
            assert_eq!(of(&raw), Some((2026, 12, 8)), "{magic:?}");
        }
        let mut raf = b"FUJIFILMCCD-RAW ".to_vec();
        raf.resize(84, 0);
        raf.extend(200u32.to_be_bytes());
        raf.resize(200, 0);
        raf.extend(jpeg_taken(when));
        assert_eq!(of(&raf), Some((2026, 12, 8)));
    }

    #[test]
    fn what_says_no_day_has_none() {
        for when in ["0000:00:00 00:00:00", "    :  :     :  :  ", "2026:02:30 10:00:00", "2026:13:01 10:00:00"] {
            assert_eq!(of(&jpeg_taken(when)), None, "{when}");
        }
        assert_eq!(parse(b"2024:02:29 "), Some((2024, 2, 29)));
        for data in [b"".as_slice(), b"text", b"II*\0", b"II*\0\xff\xff\xff\xff", b"\xff\xd8\xff", b"FUJIFILMCCD-RAW"] {
            assert_eq!(of(data), None, "{data:?}");
        }
        // Cut anywhere, it is no panic.
        let whole = jpeg_taken("2026:12:08 23:59:59");
        for end in 0..whole.len() {
            of(&whole[..end]);
        }
    }
}
