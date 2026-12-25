//! Changing when a photo was taken (V10): EXIF's `DateTimeOriginal`, in JPEG, PNG and HEIF.
//!
//! A date that is there is overwritten where it stands, as it always has the same length. A
//! JPEG or PNG without one gets it: the directories that need another entry are written again
//! at the end of the EXIF block, so nothing in the block moves and camera makers' notes stay
//! readable. The picture itself is never decoded.
//!
//! Turning a JPEG (V6) changes its `Orientation` the same way.

use anyhow::{Context, bail, ensure};

const ORIENTATION: u16 = 0x0112;
const EXIF_IFD: u16 = 0x8769;
const TAKEN: u16 = 0x9003;
const DIGITIZED: u16 = 0x9004;
const ASCII: u16 = 2;
const SHORT: u16 = 3;
const LONG: u16 = 4;
/// `2025:01:02 03:04:05` and a NUL.
const LEN: usize = 20;

const JPEG_EXIF: &[u8] = b"Exif\0\0";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

pub(crate) fn supported(start: &[u8]) -> bool {
    start.starts_with(&[0xff, 0xd8, 0xff]) || start.starts_with(PNG) || heif(start)
}

fn heif(start: &[u8]) -> bool {
    start.get(4..8) == Some(b"ftyp")
        && start.get(8..12).is_some_and(|brand| {
            matches!(
                brand,
                b"heic" | b"heix" | b"heim" | b"heis" | b"mif1" | b"avif"
            )
        })
}

/// `photo` with this date, which is in EXIF's form.
pub(crate) fn set(photo: &[u8], date: &str) -> anyhow::Result<Vec<u8>> {
    let mut text = [0; LEN];
    ensure!(date.len() == LEN - 1, "Not an EXIF date");
    text[..LEN - 1].copy_from_slice(date.as_bytes());
    if photo.starts_with(PNG) {
        png(photo, &text)
    } else if photo.starts_with(&[0xff, 0xd8]) {
        jpeg(photo, |exif| with_date(exif, &text))
    } else if heif(photo) {
        in_place(photo, &text)
    } else {
        bail!("The date can be changed in JPEG, PNG and HEIC photos only")
    }
}

/// EXIF's number for a picture after a quarter turn. The second circle has the mirrored ones.
pub(crate) fn turned(orientation: u32, right: bool) -> u32 {
    for circle in [[1, 6, 3, 8], [2, 7, 4, 5]] {
        if let Some(at) = circle.iter().position(|o| *o == orientation) {
            return circle[(at + if right { 1 } else { 3 }) % 4];
        }
    }
    // No number, or one that means nothing: it is shown as it is.
    if right { 6 } else { 8 }
}

/// `photo` with another way up. Nothing else changes, so it loses nothing.
pub(crate) fn turn(photo: &[u8], orientation: u16) -> anyhow::Result<Vec<u8>> {
    ensure!(
        photo.starts_with(&[0xff, 0xd8]),
        "Only JPEG photos can be turned"
    );
    jpeg(photo, |exif| with_orientation(exif, orientation))
}

fn jpeg(
    photo: &[u8],
    change: impl FnOnce(&[u8]) -> anyhow::Result<Vec<u8>>,
) -> anyhow::Result<Vec<u8>> {
    let broken = "The photo's header is damaged";
    let mut at = 2;
    let mut insert = 2;
    let (range, exif) = loop {
        ensure!(photo.get(at) == Some(&0xff), broken);
        let marker = *photo.get(at + 1).context(broken)?;
        if marker == 0xff {
            at += 1;
            continue;
        }
        // The picture starts, or one of the headers that describe it: no EXIF is coming.
        if marker == 0xda || marker == 0xd9 {
            break (insert..insert, None);
        }
        let len = photo.get(at + 2..at + 4).context(broken)?;
        let end = at + 2 + usize::from(u16::from_be_bytes([len[0], len[1]]));
        let body = photo.get(at + 4..end).context(broken)?;
        if marker == 0xe1
            && let Some(exif) = body.strip_prefix(JPEG_EXIF)
        {
            break (at..end, Some(exif));
        }
        // JFIF wants to be first.
        if marker == 0xe0 && at == 2 {
            insert = end;
        }
        at = end;
    };
    let exif = change(exif.unwrap_or(EMPTY))?;
    let len = u16::try_from(2 + JPEG_EXIF.len() + exif.len())
        .context("The photo's details have no room for more")?;
    Ok([
        &photo[..range.start],
        &[0xff, 0xe1],
        &len.to_be_bytes(),
        JPEG_EXIF,
        &exif,
        &photo[range.end..],
    ]
    .concat())
}

fn png(photo: &[u8], text: &[u8; LEN]) -> anyhow::Result<Vec<u8>> {
    let broken = "The picture's header is damaged";
    let mut at = PNG.len();
    let mut insert = None;
    let (range, exif) = loop {
        // At the end, after the picture data too, which is where some apps put it.
        let Some(head) = photo.get(at..at + 8) else {
            let insert = insert.context(broken)?;
            break (insert..insert, None);
        };
        let len = u32::from_be_bytes(head[..4].try_into()?) as usize;
        let end = at
            .checked_add(12)
            .and_then(|end| end.checked_add(len))
            .context(broken)?;
        let body = photo.get(at + 8..end - 4).context(broken)?;
        if &head[4..] == b"eXIf" {
            break (at..end, Some(body));
        }
        if insert.is_none() {
            ensure!(&head[4..] == b"IHDR", broken);
            insert = Some(end);
        }
        at = end;
    };
    let chunk = [b"eXIf", &with_date(exif.unwrap_or(EMPTY), text)?[..]].concat();
    let len = u32::try_from(chunk.len() - 4)?;
    let mut crc = flate2::Crc::new();
    crc.update(&chunk);
    Ok([
        &photo[..range.start],
        &len.to_be_bytes(),
        &chunk,
        &crc.sum().to_be_bytes(),
        &photo[range.end..],
    ]
    .concat())
}

/// HEIF keeps EXIF among the picture's own data, and tables say where each part starts, so only
/// a date that is there can be changed.
fn in_place(photo: &[u8], text: &[u8; LEN]) -> anyhow::Result<Vec<u8>> {
    let none = "This photo has no date to change, and one can't be added to this kind of file";
    let exif = exif::Reader::new()
        .read_from_container(&mut std::io::Cursor::new(photo))
        .ok()
        .context(none)?;
    let block = exif.buf();
    let changed = with_date(block, text)?;
    ensure!(changed.len() == block.len(), none);
    let finder = photo.windows(block.len().max(1));
    let mut places = finder
        .enumerate()
        .filter(|(_, part)| *part == block)
        .map(|(at, _)| at);
    let at = places
        .next()
        .context("The date is stored in several parts")?;
    ensure!(
        places.next().is_none(),
        "The photo's details are in it twice"
    );
    let mut photo = photo.to_vec();
    photo[at..at + block.len()].copy_from_slice(&changed);
    Ok(photo)
}

/// A TIFF block whose first directory is empty.
const EMPTY: &[u8] = b"MM\0\x2a\0\0\0\x08\0\0\0\0\0\0";

struct Tiff {
    bytes: Vec<u8>,
    big: bool,
}

#[derive(Clone, Copy)]
struct Entry {
    kind: u16,
    count: u32,
    /// Where its four value bytes are.
    at: usize,
}

const DAMAGED: &str = "The photo's details are damaged";

fn with_orientation(block: &[u8], orientation: u16) -> anyhow::Result<Vec<u8>> {
    let mut tiff = Tiff::new(block)?;
    let first = tiff.long(4)? as usize;
    let bytes = tiff.short_bytes(orientation);
    match tiff.find(first, ORIENTATION)? {
        Some(entry) if entry.kind == SHORT && entry.count == 1 => {
            tiff.bytes[entry.at..entry.at + 2].copy_from_slice(&bytes);
        }
        _ => {
            // A short stands first in its four bytes.
            let value = u32::from(orientation) << if tiff.big { 16 } else { 0 };
            let first = tiff.add(Some(first), ORIENTATION, SHORT, 1, value)?;
            tiff.put_long(4, first);
        }
    }
    Ok(tiff.bytes)
}

fn with_date(block: &[u8], text: &[u8; LEN]) -> anyhow::Result<Vec<u8>> {
    let mut tiff = Tiff::new(block)?;
    let first = tiff.long(4)? as usize;
    let exif = match tiff.find(first, EXIF_IFD)? {
        Some(entry) => Some((entry, tiff.long(entry.at)? as usize)),
        None => None,
    };
    if let Some((_, ifd)) = exif
        && let Some(taken) = tiff.find(ifd, TAKEN)?
        && let Some(at) = tiff.date_at(taken)?
    {
        // Cameras write both. A scan's date is its own.
        let old = tiff.bytes[at..at + LEN].to_vec();
        if let Some(digitized) = tiff.find(ifd, DIGITIZED)?
            && let Some(at) = tiff.date_at(digitized)?
            && tiff.bytes[at..at + LEN] == old
        {
            tiff.bytes[at..at + LEN].copy_from_slice(text);
        }
        tiff.bytes[at..at + LEN].copy_from_slice(text);
        return Ok(tiff.bytes);
    }

    let date = tiff.append(text)?;
    let ifd = tiff.add(exif.map(|(_, ifd)| ifd), TAKEN, ASCII, LEN as u32, date)?;
    match exif {
        Some((entry, _)) => tiff.put_long(entry.at, ifd),
        None => {
            let first = tiff.add(Some(first), EXIF_IFD, LONG, 1, ifd)?;
            tiff.put_long(4, first);
        }
    }
    Ok(tiff.bytes)
}

impl Tiff {
    fn new(block: &[u8]) -> anyhow::Result<Self> {
        Ok(Self {
            big: match block.get(..4) {
                Some(b"MM\0\x2a") => true,
                Some(b"II\x2a\0") => false,
                _ => bail!(DAMAGED),
            },
            bytes: block.to_vec(),
        })
    }

    fn short(&self, at: usize) -> anyhow::Result<u16> {
        let bytes = self.bytes.get(at..at + 2).context(DAMAGED)?.try_into()?;
        Ok(if self.big {
            u16::from_be_bytes(bytes)
        } else {
            u16::from_le_bytes(bytes)
        })
    }

    fn long(&self, at: usize) -> anyhow::Result<u32> {
        let bytes = self.bytes.get(at..at + 4).context(DAMAGED)?.try_into()?;
        Ok(if self.big {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        })
    }

    fn short_bytes(&self, value: u16) -> [u8; 2] {
        if self.big {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        }
    }

    fn long_bytes(&self, value: u32) -> [u8; 4] {
        if self.big {
            value.to_be_bytes()
        } else {
            value.to_le_bytes()
        }
    }

    fn put_long(&mut self, at: usize, value: u32) {
        let bytes = self.long_bytes(value);
        self.bytes[at..at + 4].copy_from_slice(&bytes);
    }

    fn find(&self, ifd: usize, tag: u16) -> anyhow::Result<Option<Entry>> {
        for index in 0..usize::from(self.short(ifd)?) {
            let at = ifd + 2 + index * 12;
            if self.short(at)? == tag {
                return Ok(Some(Entry {
                    kind: self.short(at + 2)?,
                    count: self.long(at + 4)?,
                    at: at + 8,
                }));
            }
        }
        Ok(None)
    }

    /// Where a date of the usual form is. `None` for one that isn't.
    fn date_at(&self, entry: Entry) -> anyhow::Result<Option<usize>> {
        if entry.kind != ASCII || entry.count as usize != LEN {
            return Ok(None);
        }
        let at = self.long(entry.at)? as usize;
        ensure!(self.bytes.get(at..at + LEN).is_some(), DAMAGED);
        Ok(Some(at))
    }

    fn append(&mut self, bytes: &[u8]) -> anyhow::Result<u32> {
        if self.bytes.len() % 2 == 1 {
            self.bytes.push(0);
        }
        let at = u32::try_from(self.bytes.len())?;
        self.bytes.extend(bytes);
        Ok(at)
    }

    /// Write the directory `ifd` again at the end, with this entry, replacing one of its tag.
    fn add(
        &mut self,
        ifd: Option<usize>,
        tag: u16,
        kind: u16,
        count: u32,
        value: u32,
    ) -> anyhow::Result<u32> {
        let mut entries: Vec<(u16, Vec<u8>)> = Vec::new();
        let mut next = 0;
        if let Some(ifd) = ifd {
            let len = usize::from(self.short(ifd)?);
            for index in 0..len {
                let at = ifd + 2 + index * 12;
                let entry = self.bytes.get(at..at + 12).context(DAMAGED)?;
                entries.push((self.short(at)?, entry.to_vec()));
            }
            // Some writers leave the last one out at the very end.
            next = self.long(ifd + 2 + len * 12).unwrap_or(0);
        }
        entries.retain(|(other, _)| *other != tag);
        let new = [
            &self.short_bytes(tag)[..],
            &self.short_bytes(kind),
            &self.long_bytes(count),
            &self.long_bytes(value),
        ]
        .concat();
        entries.push((tag, new));
        entries.sort_by_key(|(tag, _)| *tag);
        let mut bytes = self.short_bytes(u16::try_from(entries.len())?).to_vec();
        for (_, entry) in entries {
            bytes.extend(entry);
        }
        bytes.extend(self.long_bytes(next));
        self.append(&bytes)
    }
}
