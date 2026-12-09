//! What an image file is (plan-imager.md §3): its container format, its size once
//! decompressed, and what the bytes are (a bootable hybrid ISO, a plain ISO, a Windows
//! installer, a raw disk image).

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// How the image is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Raw,
    Xz,
    Gzip,
    Zstd,
    Bzip2,
    /// A zip holding exactly one image (Raspberry Pi images ship this way).
    Zip,
}

/// A disk's partition table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Table {
    Mbr,
    Gpt,
}

/// What the image's bytes are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An ISO with a partition table on top (what Linux distributions ship): boots from USB.
    Hybrid { table: Table },
    /// An ISO without a partition table: may not boot from a USB stick.
    PlainIso,
    /// A Windows installer: refused (plan §3.3).
    Windows,
    /// A raw disk image with this table and partition count.
    Disk { table: Table, partitions: usize },
    /// Bytes without a recognisable start (written as they are).
    Unknown,
}

impl Kind {
    pub fn describe(&self) -> &'static str {
        match self {
            Kind::Hybrid { .. } => "Boots from USB",
            Kind::PlainIso => "ISO without a partition table: it may not boot from USB",
            Kind::Windows => "Windows installer",
            Kind::Disk { .. } => "Disk image",
            Kind::Unknown => "Unrecognised contents",
        }
    }
}

/// An image file, inspected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub path: PathBuf,
    pub format: Format,
    /// Bytes on disk.
    pub file_size: u64,
    /// Bytes once decompressed, when the container says (§3.2).
    pub size: Option<u64>,
    pub kind: Kind,
    /// The ISO's volume label, when it is one.
    pub label: Option<String>,
    /// For a zip: the image entry's index.
    pub entry: Option<usize>,
}

/// Why a file can't be written.
#[derive(Debug)]
pub enum Refused {
    Unreadable(io::Error),
    /// The zip holds this many files; Flash needs exactly one image.
    ZipCount(usize),
    /// The compressed data is damaged near the start.
    Damaged(String),
}

impl std::error::Error for Refused {}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Unreadable(e) => write!(f, "Can't read the image: {e}"),
            Refused::ZipCount(n) => write!(f, "This zip holds {n} files; Flash needs one image"),
            Refused::Damaged(e) => write!(f, "The image is damaged: {e}"),
        }
    }
}

/// The container format from the first bytes, else the extension.
pub fn format_of(head: &[u8], path: &Path) -> Format {
    if head.starts_with(&[0xfd, b'7', b'z', b'X', b'Z', 0]) {
        Format::Xz
    } else if head.starts_with(&[0x1f, 0x8b]) {
        Format::Gzip
    } else if head.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        Format::Zstd
    } else if head.starts_with(b"BZh") {
        Format::Bzip2
    } else if head.starts_with(b"PK\x03\x04") {
        Format::Zip
    } else {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        match ext.as_deref() {
            Some("xz") => Format::Xz,
            Some("gz") => Format::Gzip,
            Some("zst") => Format::Zstd,
            Some("bz2") => Format::Bzip2,
            _ => Format::Raw,
        }
    }
}

/// Whether a file name looks like something Flash to ▸ offers (plan §3.1).
pub fn is_image_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let stem = ["xz", "gz", "zst", "bz2"]
        .iter()
        .find_map(|c| name.strip_suffix(&format!(".{c}")))
        .unwrap_or(&name);
    [".iso", ".img", ".raw", ".bin", ".dd"]
        .iter()
        .any(|ext| stem.ends_with(ext))
        || name.ends_with(".zip") && (name.contains(".img") || name.contains(".iso"))
}

/// The uncompressed size from an xz file's index (the last stream; the usual single one).
pub fn xz_size(file: &mut (impl Read + Seek)) -> io::Result<Option<u64>> {
    let len = file.seek(SeekFrom::End(0))?;
    // Stream padding (multiples of four zero bytes) may follow the footer.
    let mut end = len;
    let mut word = [0u8; 4];
    while end >= 4 {
        file.seek(SeekFrom::Start(end - 4))?;
        file.read_exact(&mut word)?;
        if word != [0; 4] {
            break;
        }
        end -= 4;
    }
    if end < 12 + 12 {
        return Ok(None);
    }
    let mut footer = [0u8; 12];
    file.seek(SeekFrom::Start(end - 12))?;
    file.read_exact(&mut footer)?;
    if &footer[10..12] != b"YZ" {
        return Ok(None);
    }
    let backward = u32::from_le_bytes(footer[4..8].try_into().expect("4 bytes")) as u64;
    let index_len = (backward + 1) * 4;
    if index_len + 12 > end {
        return Ok(None);
    }
    let mut index = vec![0u8; index_len as usize];
    file.seek(SeekFrom::Start(end - 12 - index_len))?;
    file.read_exact(&mut index)?;
    if index.first() != Some(&0) {
        return Ok(None);
    }
    let mut at = 1;
    let varint = |at: &mut usize| -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..63).step_by(7) {
            let byte = *index.get(*at)?;
            *at += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    };
    let Some(records) = varint(&mut at) else {
        return Ok(None);
    };
    let mut total = 0u64;
    for _ in 0..records {
        let (Some(_unpadded), Some(uncompressed)) = (varint(&mut at), varint(&mut at)) else {
            return Ok(None);
        };
        total = total.saturating_add(uncompressed);
    }
    Ok(Some(total))
}

/// The content size in a zstd frame header, when the frame declares it.
pub fn zstd_size(head: &[u8]) -> Option<u64> {
    let rest = head.strip_prefix(&[0x28, 0xb5, 0x2f, 0xfd])?;
    let fhd = *rest.first()?;
    let single = fhd & 0x20 != 0;
    let dict = [0usize, 1, 2, 4][(fhd & 0x03) as usize];
    let fcs = match fhd >> 6 {
        0 if single => 1,
        0 => return None,
        1 => 2,
        2 => 4,
        _ => 8,
    };
    let start = 1 + usize::from(!single) + dict;
    let bytes = rest.get(start..start + fcs)?;
    let mut value = 0u64;
    for (i, b) in bytes.iter().enumerate() {
        value |= u64::from(*b) << (8 * i);
    }
    Some(if fcs == 2 { value + 256 } else { value })
}

/// Bytes the decompressed image starts with, enough to tell what it is.
const HEAD: usize = 64 * 1024;

/// Inspect an image file (reads its start, decompressing as needed, and a compressed file's
/// size records).
pub fn inspect(path: &Path) -> Result<Image, Refused> {
    let mut file = File::open(path).map_err(Refused::Unreadable)?;
    let file_size = file.metadata().map_err(Refused::Unreadable)?.len();
    let mut magic = [0u8; 16];
    let n = read_up_to(&mut file, &mut magic).map_err(Refused::Unreadable)?;
    let format = format_of(&magic[..n], path);
    file.seek(SeekFrom::Start(0)).map_err(Refused::Unreadable)?;
    let (size, entry) = match format {
        Format::Raw => (Some(file_size), None),
        Format::Xz => (xz_size(&mut file).map_err(Refused::Unreadable)?, None),
        Format::Zstd => {
            let mut head = [0u8; 32];
            let n = read_up_to(&mut file, &mut head).map_err(Refused::Unreadable)?;
            (zstd_size(&head[..n]), None)
        }
        Format::Gzip | Format::Bzip2 => (None, None),
        Format::Zip => {
            let (index, size) = zip_entry(path)?;
            (Some(size), Some(index))
        }
    };
    let mut head = vec![0u8; HEAD];
    let n = {
        let mut reader = open_decoded(path, format, entry).map_err(Refused::Unreadable)?;
        read_up_to(&mut reader, &mut head).map_err(|e| Refused::Damaged(e.to_string()))?
    };
    head.truncate(n);
    let label = iso_label(&head);
    let mut kind = kind_of(&head);
    // A Windows installer is an ISO; look for its install image (raw files only: the
    // directory tree needs random access).
    if label.is_some()
        && matches!(kind, Kind::PlainIso | Kind::Hybrid { .. })
        && (format == Format::Raw && windows_tree(path).unwrap_or(false)
            || label.as_deref().is_some_and(windows_label))
    {
        kind = Kind::Windows;
    }
    Ok(Image {
        path: path.to_path_buf(),
        format,
        file_size,
        size,
        kind,
        label,
        entry,
    })
}

fn read_up_to(r: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// The zip's single image entry and its size.
fn zip_entry(path: &Path) -> Result<(usize, u64), Refused> {
    let file = File::open(path).map_err(Refused::Unreadable)?;
    let mut zip =
        zip::ZipArchive::new(BufReader::new(file)).map_err(|e| Refused::Damaged(e.to_string()))?;
    let mut files = Vec::new();
    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .map_err(|e| Refused::Damaged(e.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().map(|n| n.into_owned()).unwrap_or_default();
        if name.starts_with("__MACOSX/") {
            continue;
        }
        files.push((i, entry.size()));
    }
    match files.as_slice() {
        [(i, size)] => Ok((*i, *size)),
        _ => Err(Refused::ZipCount(files.len())),
    }
}

/// A reader of the image's decompressed bytes.
pub fn open_decoded(
    path: &Path,
    format: Format,
    entry: Option<usize>,
) -> io::Result<Box<dyn Read + Send>> {
    let file = BufReader::with_capacity(1 << 20, File::open(path)?);
    Ok(match format {
        Format::Raw => Box::new(file),
        // Multi-threaded across the file's blocks (`xz -T0` writes several); a single-block
        // file decodes on one thread either way. The single-threaded reader managed ~40 MiB/s
        // (I1), slower than a fast USB 3 stick.
        Format::Xz => {
            let threads = std::thread::available_parallelism()
                .map_or(4, |n| n.get())
                .min(16) as u32;
            Box::new(lzma_rust2::XzReaderMt::new(file, true, threads)?)
        }
        Format::Gzip => Box::new(flate2::read::MultiGzDecoder::new(file)),
        Format::Zstd => Box::new(zstd::stream::read::Decoder::with_buffer(file)?),
        Format::Bzip2 => Box::new(bzip2::read::MultiBzDecoder::new(file)),
        Format::Zip => {
            let index = entry.unwrap_or(0);
            Box::new(ZipEntryReader::new(path.to_path_buf(), index)?)
        }
    })
}

/// A zip entry's bytes, read through a pipe from a thread that owns the archive (its entry
/// reader borrows the archive, so it can't be handed out on its own).
struct ZipEntryReader {
    rx: std::sync::mpsc::Receiver<io::Result<Vec<u8>>>,
    chunk: Vec<u8>,
    at: usize,
}

impl ZipEntryReader {
    fn new(path: PathBuf, index: usize) -> io::Result<Self> {
        let (tx, rx) = std::sync::mpsc::sync_channel(4);
        std::thread::Builder::new()
            .name("xx-image-zip".into())
            .spawn(move || {
                let result = (|| -> io::Result<()> {
                    let mut zip = zip::ZipArchive::new(BufReader::new(File::open(&path)?))
                        .map_err(io::Error::other)?;
                    let mut entry = zip.by_index(index).map_err(io::Error::other)?;
                    loop {
                        let mut buf = vec![0u8; 1 << 20];
                        let n = read_up_to(&mut entry, &mut buf)?;
                        if n == 0 {
                            return Ok(());
                        }
                        buf.truncate(n);
                        if tx.send(Ok(buf)).is_err() {
                            return Ok(()); // the reader went away
                        }
                    }
                })();
                if let Err(e) = result {
                    let _ = tx.send(Err(e));
                }
            })?;
        Ok(Self {
            rx,
            chunk: Vec::new(),
            at: 0,
        })
    }
}

impl Read for ZipEntryReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at == self.chunk.len() {
            match self.rx.recv() {
                Ok(Ok(chunk)) => {
                    self.chunk = chunk;
                    self.at = 0;
                }
                Ok(Err(e)) => return Err(e),
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.chunk.len() - self.at);
        buf[..n].copy_from_slice(&self.chunk[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// The partition table at the start of `head`, with its partition count.
fn table(head: &[u8]) -> Option<(Table, usize)> {
    // GPT: "EFI PART" at LBA 1 (512-byte sectors; 4 KiB-sector images are rare on USB).
    if head.get(512..520) == Some(b"EFI PART") {
        // Up to 128 entries of 128 bytes from LBA 2, as many as `head` holds.
        let end = (1024 + 128 * 128).min(head.len());
        let count = head
            .get(1024..end)
            .map(|entries| {
                entries
                    .chunks(128)
                    .filter(|e| e[..16].iter().any(|&b| b != 0))
                    .count()
            })
            .unwrap_or(0);
        return Some((Table::Gpt, count));
    }
    if head.get(510..512) == Some(&[0x55, 0xaa]) {
        let count = (0..4)
            .filter(|i| head.get(446 + 16 * i + 4).is_some_and(|&t| t != 0))
            .count();
        if count > 0 {
            return Some((Table::Mbr, count));
        }
    }
    None
}

/// What the decompressed image's first bytes say it is.
pub fn kind_of(head: &[u8]) -> Kind {
    let iso = head.get(0x8001..0x8006) == Some(b"CD001");
    match (iso, table(head)) {
        (true, Some((table, _))) => Kind::Hybrid { table },
        (true, None) => Kind::PlainIso,
        (false, Some((table, partitions))) => Kind::Disk { table, partitions },
        (false, None) => Kind::Unknown,
    }
}

/// The ISO's volume identifier (primary volume descriptor, bytes 40–71 of sector 16).
pub fn iso_label(head: &[u8]) -> Option<String> {
    if head.get(0x8001..0x8006) != Some(b"CD001") {
        return None;
    }
    let raw = head.get(0x8028..0x8048)?;
    let text = String::from_utf8_lossy(raw).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Volume labels Microsoft's installer ISOs use.
fn windows_label(label: &str) -> bool {
    let label = label.to_ascii_uppercase();
    [
        "CCCOMA_", "CPBA_", "CENA_", "CCSA_", "J_CCSA_", "ESD-ISO", "WIN11", "WIN10",
    ]
    .iter()
    .any(|p| label.starts_with(p))
}

/// An ISO 9660 directory record: name, (extent LBA, length), whether it is a directory.
type DirEntry = (String, (u64, u64), bool);

/// Whether the ISO's tree has `sources/install.wim` or `install.esd` (ISO 9660 records).
fn windows_tree(path: &Path) -> io::Result<bool> {
    let mut file = File::open(path)?;
    let mut pvd = [0u8; 2048];
    file.seek(SeekFrom::Start(16 * 2048))?;
    file.read_exact(&mut pvd)?;
    if &pvd[1..6] != b"CD001" {
        return Ok(false);
    }
    let root = &pvd[156..156 + 34];
    let extent = |record: &[u8]| -> (u64, u64) {
        (
            u64::from(u32::from_le_bytes(
                record[2..6].try_into().expect("4 bytes"),
            )),
            u64::from(u32::from_le_bytes(
                record[10..14].try_into().expect("4 bytes"),
            )),
        )
    };
    let read_dir = |file: &mut File, (lba, len): (u64, u64)| -> io::Result<Vec<DirEntry>> {
        let len = len.min(1 << 20);
        let mut data = vec![0u8; len as usize];
        file.seek(SeekFrom::Start(lba * 2048))?;
        file.read_exact(&mut data)?;
        let mut out = Vec::new();
        let mut at = 0;
        while at < data.len() {
            let rec_len = data[at] as usize;
            if rec_len == 0 {
                // Records don't cross sectors: skip to the next one.
                at = (at / 2048 + 1) * 2048;
                continue;
            }
            let Some(record) = data.get(at..at + rec_len) else {
                break;
            };
            let name_len = record.get(32).copied().unwrap_or(0) as usize;
            let name = record
                .get(33..33 + name_len)
                .map(|n| String::from_utf8_lossy(n).to_ascii_uppercase())
                .unwrap_or_default();
            let is_dir = record.get(25).is_some_and(|f| f & 0x02 != 0);
            out.push((name, extent(record), is_dir));
            at += rec_len;
        }
        Ok(out)
    };
    let top = read_dir(&mut file, extent(root))?;
    let Some((_, sources, _)) = top.iter().find(|(n, _, d)| *d && n == "SOURCES") else {
        return Ok(false);
    };
    let inside = read_dir(&mut file, *sources)?;
    Ok(inside
        .iter()
        .any(|(n, _, d)| !d && (n.starts_with("INSTALL.WIM") || n.starts_with("INSTALL.ESD"))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// An ISO 9660 head: the primary volume descriptor at sector 16 with `label`.
    pub(crate) fn iso(label: &str, hybrid: bool) -> Vec<u8> {
        let mut img = vec![0u8; 40 * 2048];
        if hybrid {
            img[446 + 4] = 0x17; // one partition entry
            img[510] = 0x55;
            img[511] = 0xaa;
        }
        let pvd = &mut img[16 * 2048..17 * 2048];
        pvd[0] = 1;
        pvd[1..6].copy_from_slice(b"CD001");
        let mut padded = [b' '; 32];
        padded[..label.len()].copy_from_slice(label.as_bytes());
        pvd[40..72].copy_from_slice(&padded);
        img
    }

    /// An ISO whose root holds SOURCES/INSTALL.WIM (a Windows installer's tree).
    fn windows_iso() -> Vec<u8> {
        let mut img = iso("MY_DISK", false);
        let record = |lba: u32, len: u32, dir: bool, name: &str| -> Vec<u8> {
            let mut r = vec![0u8; 33 + name.len() + (name.len() + 1) % 2];
            r[0] = r.len() as u8;
            r[2..6].copy_from_slice(&lba.to_le_bytes());
            r[10..14].copy_from_slice(&len.to_le_bytes());
            r[25] = if dir { 2 } else { 0 };
            r[32] = name.len() as u8;
            r[33..33 + name.len()].copy_from_slice(name.as_bytes());
            r
        };
        let root = record(20, 2048, true, "\0");
        img[16 * 2048 + 156..16 * 2048 + 156 + root.len()].copy_from_slice(&root);
        let sources = record(21, 2048, true, "SOURCES");
        img[20 * 2048..20 * 2048 + sources.len()].copy_from_slice(&sources);
        let wim = record(30, 10, false, "INSTALL.WIM;1");
        img[21 * 2048..21 * 2048 + wim.len()].copy_from_slice(&wim);
        img
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn formats_by_magic_then_extension() {
        let p = Path::new("x.img");
        assert_eq!(format_of(&[0xfd, b'7', b'z', b'X', b'Z', 0], p), Format::Xz);
        assert_eq!(format_of(&[0x1f, 0x8b, 8], p), Format::Gzip);
        assert_eq!(format_of(&[0x28, 0xb5, 0x2f, 0xfd], p), Format::Zstd);
        assert_eq!(format_of(b"BZh9", p), Format::Bzip2);
        assert_eq!(format_of(b"PK\x03\x04", p), Format::Zip);
        assert_eq!(format_of(b"\0\0\0", p), Format::Raw);
        assert_eq!(format_of(b"\0", Path::new("x.img.xz")), Format::Xz);
    }

    #[test]
    fn image_names_for_flash_to() {
        for yes in [
            "a.iso",
            "A.ISO",
            "pi.img.xz",
            "x.img.gz",
            "y.raw",
            "z.iso.zst",
            "rpi.img.zip",
        ] {
            assert!(is_image_name(yes), "{yes}");
        }
        for no in ["notes.txt", "a.tar.xz", "photos.zip", "x.isolated"] {
            assert!(!is_image_name(no), "{no}");
        }
    }

    #[test]
    fn kinds_from_the_first_bytes() {
        assert_eq!(
            kind_of(&iso("DEBIAN", true)),
            Kind::Hybrid { table: Table::Mbr }
        );
        assert_eq!(kind_of(&iso("DEBIAN", false)), Kind::PlainIso);
        assert_eq!(
            iso_label(&iso("Debian 13.2.0 amd64 n", true)).as_deref(),
            Some("Debian 13.2.0 amd64 n")
        );
        let mut gpt = vec![0u8; 2048 * 4];
        gpt[512..520].copy_from_slice(b"EFI PART");
        gpt[1024] = 1; // one entry with a type GUID
        gpt[1024 + 128] = 1;
        assert_eq!(
            kind_of(&gpt),
            Kind::Disk {
                table: Table::Gpt,
                partitions: 2
            }
        );
        assert_eq!(kind_of(&[0u8; 4096]), Kind::Unknown);
    }

    #[test]
    fn raw_and_compressed_images_inspect_alike() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = iso("DEBIAN_13", true);
        let raw = inspect(&write(dir.path(), "d.iso", &bytes)).unwrap();
        assert_eq!(raw.format, Format::Raw);
        assert_eq!(raw.size, Some(bytes.len() as u64));
        assert_eq!(raw.kind, Kind::Hybrid { table: Table::Mbr });
        assert_eq!(raw.label.as_deref(), Some("DEBIAN_13"));

        let mut xz = Vec::new();
        {
            let mut w =
                lzma_rust2::XzWriter::new(&mut xz, lzma_rust2::XzOptions::default()).unwrap();
            w.write_all(&bytes).unwrap();
            w.finish().unwrap();
        }
        let xz = inspect(&write(dir.path(), "d.iso.xz", &xz)).unwrap();
        assert_eq!((xz.format, xz.size), (Format::Xz, Some(bytes.len() as u64)));
        assert_eq!(xz.kind, raw.kind);

        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&bytes).unwrap();
        let gz = inspect(&write(dir.path(), "d.img.gz", &gz.finish().unwrap())).unwrap();
        assert_eq!(
            (gz.format, gz.size),
            (Format::Gzip, None),
            "gzip's size is unknown"
        );
        assert_eq!(gz.kind, raw.kind);

        let zst = zstd::bulk::compress(&bytes, 3).unwrap();
        let zst = inspect(&write(dir.path(), "d.img.zst", &zst)).unwrap();
        assert_eq!(
            (zst.format, zst.size),
            (Format::Zstd, Some(bytes.len() as u64))
        );

        let mut bz = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
        bz.write_all(&bytes).unwrap();
        let bz = inspect(&write(dir.path(), "d.img.bz2", &bz.finish().unwrap())).unwrap();
        assert_eq!(bz.format, Format::Bzip2);
        assert_eq!(bz.kind, raw.kind);
    }

    fn zip_with(names: &[&str], bytes: &[u8]) -> Vec<u8> {
        let mut out = io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut out);
            for name in names {
                zip.start_file(*name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(bytes).unwrap();
            }
            zip.finish().unwrap();
        }
        out.into_inner()
    }

    #[test]
    fn a_zip_needs_exactly_one_image() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = iso("PI", true);
        let one = inspect(&write(
            dir.path(),
            "pi.img.zip",
            &zip_with(&["pi.img"], &bytes),
        ))
        .unwrap();
        assert_eq!(
            (one.format, one.size),
            (Format::Zip, Some(bytes.len() as u64))
        );
        assert_eq!(one.kind, Kind::Hybrid { table: Table::Mbr });
        let mut all = Vec::new();
        open_decoded(&one.path, one.format, one.entry)
            .unwrap()
            .read_to_end(&mut all)
            .unwrap();
        assert_eq!(all, bytes);
        let three = write(dir.path(), "three.zip", &zip_with(&["a", "b", "c"], b"x"));
        assert!(matches!(inspect(&three), Err(Refused::ZipCount(3))));
    }

    #[test]
    fn windows_installers_are_recognised() {
        let dir = tempfile::tempdir().unwrap();
        let tree = inspect(&write(dir.path(), "w.iso", &windows_iso())).unwrap();
        assert_eq!(tree.kind, Kind::Windows, "by its sources/install.wim");
        let label = inspect(&write(
            dir.path(),
            "w2.iso",
            &iso("CCCOMA_X64FRE_EN-US_DV9", false),
        ))
        .unwrap();
        assert_eq!(label.kind, Kind::Windows, "by its volume label");
        let linux = inspect(&write(dir.path(), "l.iso", &iso("Fedora-WS-Live-43", true))).unwrap();
        assert_eq!(linux.kind, Kind::Hybrid { table: Table::Mbr });
    }

    #[test]
    fn xz_index_with_padding_and_garbage() {
        let mut xz = Vec::new();
        {
            let mut w =
                lzma_rust2::XzWriter::new(&mut xz, lzma_rust2::XzOptions::default()).unwrap();
            w.write_all(&[7u8; 100_000]).unwrap();
            w.finish().unwrap();
        }
        xz.extend([0u8; 8]); // stream padding
        assert_eq!(xz_size(&mut io::Cursor::new(&xz)).unwrap(), Some(100_000));
        assert_eq!(
            xz_size(&mut io::Cursor::new(b"not xz at all, not xz at all")).unwrap(),
            None
        );
    }

    #[test]
    fn zstd_frame_sizes() {
        // One-shot compression (as the `zstd` tool does) records the content size.
        let small = zstd::bulk::compress(&[1u8; 300], 1).unwrap();
        assert_eq!(zstd_size(&small), Some(300));
        assert_eq!(zstd_size(b"nope"), None);
    }
}
