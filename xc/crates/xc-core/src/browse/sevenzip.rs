//! Just enough of the 7z and RAR headers to say whether an archive is
//! solid and whether its headers are encrypted, which libarchive does not
//! report (backlog BRW-5). Before native decoding, recognized LZMA coder
//! properties also enforce the configured dictionary limit.

use super::source::{Source, read_at_most};
use std::io::Read;

/// What the archive-level headers say.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Headers {
    pub solid: Option<bool>,
    pub encrypted_headers: bool,
    #[cfg(feature = "libarchive")]
    pub encrypted_data: bool,
    pub multi_volume: bool,
    /// Packed sizes whose uncompressed sizes can be checked against the index.
    pub members: Option<PackedSizes>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PackedSizes {
    pub entries: Vec<(u64, Option<u64>)>,
    /// 7-Zip puts the files with no data stream outside the pack table.
    pub nonempty_files_only: bool,
}

const SIGNATURE: [u8; 6] = [b'7', b'z', 0xbc, 0xaf, 0x27, 0x1c];
/// A decoded header larger than this is not decoded, to bound memory.
const MAX_HEADER: u64 = 64 << 20;

mod id {
    pub const END: u8 = 0x00;
    pub const HEADER: u8 = 0x01;
    pub const ARCHIVE_PROPERTIES: u8 = 0x02;
    pub const ADDITIONAL_STREAMS: u8 = 0x03;
    pub const MAIN_STREAMS: u8 = 0x04;
    #[cfg(all(feature = "libarchive", any(test, target_os = "macos")))]
    pub const FILES_INFO: u8 = 0x05;
    pub const PACK_INFO: u8 = 0x06;
    pub const UNPACK_INFO: u8 = 0x07;
    pub const SUBSTREAMS_INFO: u8 = 0x08;
    pub const SIZE: u8 = 0x09;
    pub const CRC: u8 = 0x0a;
    pub const FOLDER: u8 = 0x0b;
    pub const UNPACK_SIZE: u8 = 0x0c;
    pub const NUM_UNPACK_STREAM: u8 = 0x0d;
    #[cfg(all(feature = "libarchive", any(test, target_os = "macos")))]
    pub const NAMES: u8 = 0x11;
    pub const ENCODED_HEADER: u8 = 0x17;
}

const COPY: &[u8] = &[0x00];
const LZMA: &[u8] = &[0x03, 0x01, 0x01];
const LZMA2: &[u8] = &[0x21];
pub(super) const AES: &[u8] = &[0x06, 0xf1, 0x07, 0x01];

/// A cursor over header bytes. Every read fails with None at the end.
struct Bytes<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Bytes<'a> {
    fn byte(&mut self) -> Option<u8> {
        let byte = *self.data.get(self.at)?;
        self.at += 1;
        Some(byte)
    }

    fn take(&mut self, n: u64) -> Option<&'a [u8]> {
        let n = usize::try_from(n).ok()?;
        let slice = self.data.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(slice)
    }

    /// 7z's variable-length number: the leading one bits of the first byte
    /// count the bytes that follow.
    fn number(&mut self) -> Option<u64> {
        let first = self.byte()?;
        let mut mask = 0x80u8;
        let mut value = 0u64;
        for i in 0..8 {
            if first & mask == 0 {
                let high = u64::from(first & mask.wrapping_sub(1));
                return Some(value | (high << (8 * i)));
            }
            value |= u64::from(self.byte()?) << (8 * i);
            mask >>= 1;
        }
        Some(value)
    }

    /// A count that indexes something in memory.
    fn count(&mut self) -> Option<usize> {
        let n = self.number()?;
        // No real header has more items than it has bytes.
        (n <= self.data.len() as u64).then_some(n as usize)
    }

    fn bits(&mut self, n: usize) -> Option<Vec<bool>> {
        let bytes = self.take(n.div_ceil(8) as u64)?;
        Some(
            (0..n)
                .map(|i| bytes[i / 8] & (0x80 >> (i % 8)) != 0)
                .collect(),
        )
    }

    /// Skip `n` checksums. Says which of them there are.
    fn digests(&mut self, n: usize) -> Option<Vec<bool>> {
        let defined = if self.byte()? == 0 {
            self.bits(n)?
        } else {
            vec![true; n]
        };
        let count = defined.iter().filter(|&&bit| bit).count();
        self.take(4 * count as u64)?;
        Some(defined)
    }
}

#[derive(Default)]
struct Coder {
    id: Vec<u8>,
    properties: Vec<u8>,
}

#[derive(Default)]
struct Folder {
    coders: Vec<Coder>,
    /// Out streams in all coders, and which are bound to another coder.
    outs: usize,
    bound_outs: Vec<usize>,
    sizes: Vec<u64>,
    packed_streams: usize,
}

impl Folder {
    /// The folder's final size: its one out stream no bind pair uses.
    fn size(&self) -> Option<u64> {
        (0..self.outs)
            .find(|out| !self.bound_outs.contains(out))
            .and_then(|out| self.sizes.get(out).copied())
    }
}

#[derive(Default)]
struct Streams {
    pack_position: u64,
    pack_sizes: Vec<u64>,
    folders: Vec<Folder>,
    /// Files per folder; one each when the header leaves it out.
    unpack_streams: Option<Vec<u64>>,
    /// Which folders have a checksum.
    #[cfg_attr(
        not(all(feature = "libarchive", target_os = "macos")),
        allow(dead_code)
    )]
    folder_digests: Vec<bool>,
    /// Reading stopped inside the substreams, whose counts alone matter to most callers.
    #[cfg_attr(
        not(all(feature = "libarchive", target_os = "macos")),
        allow(dead_code)
    )]
    stopped_in_substreams: bool,
    /// The section type already read there.
    #[cfg_attr(
        not(all(feature = "libarchive", target_os = "macos")),
        allow(dead_code)
    )]
    stopped_at: Option<u8>,
}

fn folder(bytes: &mut Bytes) -> Option<Folder> {
    let mut folder = Folder::default();
    let mut ins = 0;
    for _ in 0..bytes.count()? {
        let flags = bytes.byte()?;
        if flags & 0x80 != 0 {
            return None; // Alternative methods: never written.
        }
        let mut coder = Coder {
            id: bytes.take(u64::from(flags & 0x0f))?.to_vec(),
            ..Coder::default()
        };
        if flags & 0x10 != 0 {
            ins += bytes.count()?;
            folder.outs += bytes.count()?;
        } else {
            ins += 1;
            folder.outs += 1;
        }
        if flags & 0x20 != 0 {
            let len = bytes.number()?;
            coder.properties = bytes.take(len)?.to_vec();
        }
        folder.coders.push(coder);
    }
    for _ in 0..folder.outs.checked_sub(1)? {
        bytes.number()?; // In index.
        folder.bound_outs.push(bytes.count()?);
    }
    let packed = ins.checked_sub(folder.outs - 1)?;
    folder.packed_streams = packed;
    if packed > 1 {
        for _ in 0..packed {
            bytes.number()?;
        }
    }
    Some(folder)
}

fn streams(bytes: &mut Bytes) -> Option<Streams> {
    let mut streams = Streams::default();
    loop {
        match bytes.byte()? {
            id::END => return Some(streams),
            id::PACK_INFO => {
                streams.pack_position = bytes.number()?;
                let n = bytes.count()?;
                loop {
                    match bytes.byte()? {
                        id::END => break,
                        id::SIZE => {
                            streams.pack_sizes =
                                (0..n).map(|_| bytes.number()).collect::<Option<_>>()?;
                        }
                        id::CRC => drop(bytes.digests(n)?),
                        _ => return None,
                    }
                }
            }
            id::UNPACK_INFO => {
                if bytes.byte()? != id::FOLDER {
                    return None;
                }
                let n = bytes.count()?;
                if bytes.byte()? != 0 {
                    return None; // External folders: never written.
                }
                streams.folders = (0..n).map(|_| folder(bytes)).collect::<Option<_>>()?;
                if bytes.byte()? != id::UNPACK_SIZE {
                    return None;
                }
                for folder in &mut streams.folders {
                    folder.sizes = (0..folder.outs)
                        .map(|_| bytes.number())
                        .collect::<Option<_>>()?;
                }
                loop {
                    match bytes.byte()? {
                        id::END => break,
                        id::CRC => {
                            streams.folder_digests = bytes.digests(streams.folders.len())?;
                        }
                        _ => return None,
                    }
                }
            }
            id::SUBSTREAMS_INFO => {
                // Only the counts matter here, and they come first; the
                // sizes and digests after them are not needed.
                let section = bytes.byte()?;
                if section == id::NUM_UNPACK_STREAM {
                    streams.unpack_streams = Some(
                        (0..streams.folders.len())
                            .map(|_| bytes.number())
                            .collect::<Option<_>>()?,
                    );
                } else {
                    streams.stopped_at = Some(section);
                }
                streams.stopped_in_substreams = true;
                return Some(streams);
            }
            _ => return None,
        }
    }
}

/// Decode the packed header that `streams` describes, if xc can.
fn decode_header(source: &dyn Source, streams: &Streams) -> Option<Vec<u8>> {
    let [folder] = streams.folders.as_slice() else {
        return None;
    };
    let [coder] = folder.coders.as_slice() else {
        return None;
    };
    let size = folder.size()?;
    let packed = *streams.pack_sizes.first()?;
    if size > MAX_HEADER || packed > MAX_HEADER {
        return None;
    }
    let mut data = vec![0; packed as usize];
    let start = 32u64.checked_add(streams.pack_position)?;
    if read_at_most(source, &mut data, start).ok()? != data.len() {
        return None;
    }
    match coder.id.as_slice() {
        COPY => Some(data),
        LZMA if coder.properties.len() == 5 => {
            // liblzma's "alone" format: properties, then the size.
            let alone = [&coder.properties[..], &size.to_le_bytes()[..], &data[..]].concat();
            let stream = xz2::stream::Stream::new_lzma_decoder(MAX_HEADER * 2).ok()?;
            let mut out = Vec::with_capacity(size as usize);
            xz2::read::XzDecoder::new_stream(&alone[..], stream)
                .take(size)
                .read_to_end(&mut out)
                .ok()?;
            (out.len() as u64 == size).then_some(out)
        }
        LZMA2 if coder.properties.len() == 1 => {
            lzma2(&data, coder.properties[0], size).filter(|out| out.len() as u64 == size)
        }
        _ => None,
    }
}

/// Decode raw LZMA2 data, whose dictionary size `property` gives, to at
/// most `size` bytes. 7z stores LZMA2 without the .xz container, so this
/// uses liblzma's raw decoder, which the `xz2` crate does not expose.
fn lzma2(data: &[u8], property: u8, size: u64) -> Option<Vec<u8>> {
    use lzma_sys::*;
    let dict_size = lzma2_dictionary(property)?;
    // SAFETY: lzma_options_lzma is plain data, and zero is a valid start.
    let mut options: lzma_options_lzma = unsafe { std::mem::zeroed() };
    options.dict_size = dict_size;
    let filters = [
        lzma_filter {
            id: LZMA_FILTER_LZMA2,
            options: (&raw mut options).cast(),
        },
        lzma_filter {
            id: LZMA_VLI_UNKNOWN,
            options: std::ptr::null_mut(),
        },
    ];
    let mut out = vec![0u8; usize::try_from(size).ok()?];
    // SAFETY: a zeroed lzma_stream is LZMA_STREAM_INIT. The filters and
    // options outlive the call that reads them; the input and output
    // buffers outlive every lzma_code call, and lzma_end frees the stream
    // on every path.
    unsafe {
        let mut stream: lzma_stream = std::mem::zeroed();
        if lzma_raw_decoder(&mut stream, filters.as_ptr()) != LZMA_OK {
            lzma_end(&mut stream);
            return None;
        }
        stream.next_in = data.as_ptr();
        stream.avail_in = data.len();
        stream.next_out = out.as_mut_ptr();
        stream.avail_out = out.len();
        let result = loop {
            let before = (stream.avail_in, stream.avail_out);
            match lzma_code(&mut stream, LZMA_FINISH) {
                LZMA_STREAM_END => break true,
                LZMA_OK if stream.avail_out == 0 => break true,
                LZMA_OK if (stream.avail_in, stream.avail_out) != before => {}
                _ => break false,
            }
        };
        let written = out.len() - stream.avail_out;
        lzma_end(&mut stream);
        out.truncate(written);
        result.then_some(out)
    }
}

/// Read a 7z's headers.
fn lzma2_dictionary(property: u8) -> Option<u32> {
    match property {
        40 => Some(u32::MAX),
        0..40 => Some((2 | u32::from(property & 1)) << (property / 2 + 11)),
        _ => None,
    }
}

/// Refuse a password that would take too many hash rounds to derive a key from.
fn check_password_rounds(streams: &Streams) -> crate::Result<()> {
    for coder in streams.folders.iter().flat_map(|folder| &folder.coders) {
        if let (AES, [first, ..]) = (coder.id.as_slice(), coder.properties.as_slice()) {
            let power = first & 0x3f;
            if power != 0x3f {
                crate::limits::check(u64::from(power), 24, "7z password rounds exponent")?;
            }
        }
    }
    Ok(())
}

/// Refuse compressed headers whose dictionary is larger than any real one.
fn check_header_memory(streams: &Streams) -> crate::Result<()> {
    for coder in streams.folders.iter().flat_map(|folder| &folder.coders) {
        let bytes = match (coder.id.as_slice(), coder.properties.as_slice()) {
            (LZMA, [_, a, b, c, d]) => Some(u32::from_le_bytes([*a, *b, *c, *d])),
            (LZMA2, [property]) => lzma2_dictionary(*property),
            _ => None,
        };
        if let Some(bytes) = bytes {
            crate::limits::check(
                u64::from(bytes),
                crate::limits::DECODER_MEMORY,
                "decoder memory",
            )?;
        }
    }
    Ok(())
}

/// The decoded header, from its [`id::HEADER`] byte on, or None when there is none to read.
/// Notes on the way whether the header is encrypted.
fn header(source: &dyn Source, headers: &mut Headers) -> crate::Result<Option<Vec<u8>>> {
    let mut start = [0u8; 32];
    if read_at_most(source, &mut start, 0).ok() != Some(32) || start[..6] != SIGNATURE {
        return Ok(None);
    }
    let offset = u64::from_le_bytes(start[12..20].try_into().unwrap());
    let size = u64::from_le_bytes(start[20..28].try_into().unwrap());
    if size == 0 || size > MAX_HEADER {
        return Ok(None);
    }
    let mut data = vec![0; size as usize];
    let Some(at) = 32u64.checked_add(offset) else {
        return Ok(None);
    };
    if read_at_most(source, &mut data, at).ok() != Some(data.len()) {
        return Ok(None);
    }
    if data[0] == id::ENCODED_HEADER {
        let Some(packed) = streams(&mut Bytes { data: &data, at: 1 }) else {
            return Ok(None);
        };
        check_password_rounds(&packed)?;
        check_header_memory(&packed)?;
        headers.encrypted_headers = packed
            .folders
            .iter()
            .flat_map(|folder| &folder.coders)
            .any(|coder| coder.id == AES);
        if headers.encrypted_headers {
            for folder in &packed.folders {
                for size in &folder.sizes {
                    crate::limits::check(*size, MAX_HEADER, "7z header bytes")?;
                }
            }
        }
        let Some(decoded) = decode_header(source, &packed) else {
            return Ok(None);
        };
        data = decoded;
    }
    Ok((data.first() == Some(&id::HEADER)).then_some(data))
}

pub(crate) fn seven_zip(source: &dyn Source) -> crate::Result<Headers> {
    let mut headers = Headers::default();
    let Some(data) = header(source, &mut headers)? else {
        return Ok(headers);
    };
    let mut bytes = Bytes { data: &data, at: 1 };
    if let Some(streams) = main_streams(&mut bytes) {
        check_password_rounds(&streams)?;
        headers.solid = Some(
            streams
                .unpack_streams
                .as_ref()
                .is_some_and(|counts| counts.iter().any(|&count| count > 1)),
        );
        #[cfg(feature = "libarchive")]
        {
            headers.encrypted_data = streams
                .folders
                .iter()
                .flat_map(|folder| &folder.coders)
                .any(|coder| coder.id == AES);
        }
        headers.members = sizes_7z(&streams);
    }
    Ok(headers)
}

/// Turn pack streams into file sizes only when there is an unambiguous
/// folder-to-file mapping. A shared solid stream has no per-file packed size.
fn sizes_7z(streams: &Streams) -> Option<PackedSizes> {
    if streams
        .unpack_streams
        .as_ref()
        .is_some_and(|counts| counts.iter().any(|&count| count != 1))
    {
        return None;
    }
    let mut packs = streams.pack_sizes.as_slice();
    let mut entries = Vec::new();
    for folder in &streams.folders {
        let n = folder.packed_streams;
        let packed = packs
            .get(..n)?
            .iter()
            .try_fold(0u64, |sum, &n| sum.checked_add(n))?;
        packs = &packs[n..];
        let size = folder.size()?;
        if size == 0 || n == 0 {
            return None;
        }
        entries.push((size, Some(packed)));
    }
    packs.is_empty().then_some(PackedSizes {
        entries,
        nonempty_files_only: true,
    })
}

/// The main streams of a decoded header, which starts after its
/// [`id::HEADER`] byte.
fn main_streams(bytes: &mut Bytes) -> Option<Streams> {
    loop {
        match bytes.byte()? {
            id::ARCHIVE_PROPERTIES => loop {
                if bytes.byte()? == 0 {
                    break;
                }
                let len = bytes.number()?;
                bytes.take(len)?;
            },
            id::ADDITIONAL_STREAMS => {
                streams(bytes)?;
            }
            id::MAIN_STREAMS => return streams(bytes),
            // Files only, or empty: nothing is packed, so nothing is solid.
            _ => return Some(Streams::default()),
        }
    }
}

/// Read past the sizes and checksums that [`streams`] leaves unread.
#[cfg(all(feature = "libarchive", any(test, target_os = "macos")))]
fn skip_substreams(bytes: &mut Bytes, streams: &Streams) -> Option<()> {
    if !streams.stopped_in_substreams {
        return Some(());
    }
    let files = |folder: usize| match &streams.unpack_streams {
        Some(counts) => counts[folder],
        None => 1,
    };
    let folders = 0..streams.folders.len();
    let mut section = match streams.stopped_at {
        Some(section) => section,
        None => bytes.byte()?,
    };
    loop {
        match section {
            id::END => {
                // The end of the substreams, then the end of the streams.
                return (bytes.byte()? == id::END).then_some(());
            }
            id::SIZE => {
                for folder in folders.clone() {
                    // The last size of a folder is what the others leave.
                    for _ in 1..files(folder) {
                        bytes.number()?;
                    }
                }
            }
            id::CRC => {
                // A folder of one file has its checksum with the folder.
                let missing = folders
                    .clone()
                    .filter(|&folder| {
                        files(folder) != 1
                            || !streams.folder_digests.get(folder).is_some_and(|&crc| crc)
                    })
                    .try_fold(0u64, |sum, folder| sum.checked_add(files(folder)))?;
                // Every checksum takes some of the header.
                (missing <= 8 * bytes.data.len() as u64).then_some(())?;
                bytes.digests(missing as usize)?;
            }
            _ => return None,
        }
        section = bytes.byte()?;
    }
}

/// The member names as the archive stores them, in its order. None when the header can't be
/// read here, as when it is encrypted.
#[cfg(all(feature = "libarchive", any(test, target_os = "macos")))]
pub(super) fn names(source: &dyn Source) -> Option<Vec<String>> {
    let data = header(source, &mut Headers::default()).ok()??;
    let mut bytes = Bytes { data: &data, at: 1 };
    loop {
        match bytes.byte()? {
            id::ARCHIVE_PROPERTIES => loop {
                if bytes.byte()? == 0 {
                    break;
                }
                let len = bytes.number()?;
                bytes.take(len)?;
            },
            id::ADDITIONAL_STREAMS | id::MAIN_STREAMS => {
                let streams = streams(&mut bytes)?;
                skip_substreams(&mut bytes, &streams)?;
            }
            id::FILES_INFO => break,
            _ => return None,
        }
    }
    let files = bytes.count()?;
    loop {
        let property = bytes.byte()?;
        if property == id::END {
            return None;
        }
        let len = bytes.number()?;
        let value = bytes.take(len)?;
        if property != id::NAMES {
            continue;
        }
        // The first byte says whether the names are in another stream.
        let (0, text) = value.split_first()? else {
            return None;
        };
        let units: Vec<u16> = text
            .as_chunks()
            .0
            .iter()
            .map(|&unit| u16::from_le_bytes(unit))
            .collect();
        let names: Vec<_> = units
            .strip_suffix(&[0])?
            .split(|&unit| unit == 0)
            .map(String::from_utf16_lossy)
            .collect();
        return (names.len() == files).then_some(names);
    }
}

/// A RAR 5 variable-length integer: seven bits a byte, low bits first.
fn vint(bytes: &mut Bytes) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = bytes.byte()?;
        if shift == 63 && byte > 1 {
            return None;
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// Read a RAR's main archive header.
pub(crate) fn rar(source: &dyn Source) -> Headers {
    let mut headers = Headers::default();
    let mut data = [0u8; 64];
    let n = read_at_most(source, &mut data, 0).unwrap_or(0);
    let data = &data[..n];
    if let Some(rest) = data.strip_prefix(b"Rar!\x1a\x07\x01\x00") {
        let mut bytes = Bytes { data: rest, at: 4 };
        let parsed = (|| {
            vint(&mut bytes)?; // Header size.
            let kind = vint(&mut bytes)?;
            if kind == 4 {
                return Some((true, None, false));
            }
            if kind != 1 {
                return None;
            }
            let flags = vint(&mut bytes)?;
            if flags & 1 != 0 {
                vint(&mut bytes)?;
            }
            if flags & 2 != 0 {
                vint(&mut bytes)?;
            }
            let archive = vint(&mut bytes)?;
            Some((false, Some(archive & 4 != 0), archive & 1 != 0))
        })();
        if let Some((encrypted, solid, volume)) = parsed {
            headers.encrypted_headers = encrypted;
            headers.solid = solid;
            headers.multi_volume = volume;
        }
    } else if let Some(rest) = data.strip_prefix(b"Rar!\x1a\x07\x00") {
        // RAR 4: CRC (2), type (1), flags (2).
        if rest.len() >= 5 && rest[2] == 0x73 {
            let flags = u16::from_le_bytes([rest[3], rest[4]]);
            headers.multi_volume = flags & 0x0001 != 0;
            headers.solid = Some(flags & 0x0008 != 0);
            headers.encrypted_headers = flags & 0x0080 != 0;
        }
    }
    if !headers.encrypted_headers && !headers.multi_volume {
        headers.members = if data.starts_with(b"Rar!\x1a\x07\x01\x00") {
            sizes_rar(source, 8, rar5_block)
        } else if data.starts_with(b"Rar!\x1a\x07\x00") {
            sizes_rar(source, 7, rar4_block)
        } else {
            None
        };
    }
    headers
}

struct RarBlock {
    header: u64,
    data: u64,
    member: Option<u64>,
    end: bool,
}

fn sizes_rar(
    source: &dyn Source,
    mut at: u64,
    parse: fn(&[u8]) -> Option<RarBlock>,
) -> Option<PackedSizes> {
    let mut entries = Vec::new();
    while at < source.len() {
        crate::check_interrupt().ok()?;
        let mut data = [0; 64];
        let len = read_at_most(source, &mut data, at).ok()?;
        let block = parse(&data[..len])?;
        at = at.checked_add(block.header)?.checked_add(block.data)?;
        if at > source.len() {
            return None;
        }
        if let Some(size) = block.member {
            entries.push((size, Some(block.data)));
        }
        if block.end {
            break;
        }
    }
    Some(PackedSizes {
        entries,
        nonempty_files_only: false,
    })
}

fn rar5_block(bytes: &[u8]) -> Option<RarBlock> {
    let mut input = Bytes { data: bytes, at: 4 };
    let size = vint(&mut input)?;
    let header = (input.at as u64).checked_add(size)?;
    input.data = input
        .data
        .get(..input.data.len().min(usize::try_from(header).ok()?))?;
    let kind = vint(&mut input)?;
    let flags = vint(&mut input)?;
    if flags & 0x18 != 0 || kind == 4 {
        return None;
    } // Spanned data or encrypted headers.
    if flags & 1 != 0 {
        vint(&mut input)?;
    } // Extra area length.
    let data = if flags & 2 != 0 { vint(&mut input)? } else { 0 };
    let member = if kind == 2 {
        let flags = vint(&mut input)?;
        if flags & 8 != 0 {
            return None;
        } // File size not recorded.
        Some(vint(&mut input)?)
    } else {
        None
    };
    Some(RarBlock {
        header,
        data,
        member,
        end: kind == 5,
    })
}

fn rar4_block(bytes: &[u8]) -> Option<RarBlock> {
    let short = |at| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    let kind = *bytes.get(2)?;
    let flags = short(3)?;
    let header = u64::from(short(5)?);
    if header < 7 || kind == 0x74 && flags & 3 != 0 {
        return None;
    }
    let bytes = bytes.get(..bytes.len().min(header as usize))?;
    let number = |at| {
        Some(u64::from(u32::from_le_bytes(
            bytes.get(at..at + 4)?.try_into().ok()?,
        )))
    };
    let mut data = if flags & 0x8000 != 0 || kind == 0x74 {
        number(7)?
    } else {
        0
    };
    let member = if kind == 0x74 {
        let mut size = number(11)?;
        if flags & 0x0100 != 0 {
            data |= number(32)? << 32;
            size |= number(36)? << 32;
        }
        Some(size)
    } else {
        None
    };
    Some(RarBlock {
        header,
        data,
        member,
        end: kind == 0x7b,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "libarchive")]
    #[test]
    fn names_follow_the_sizes_and_checksums() {
        use unicode_normalization::UnicodeNormalization;

        use crate::browse::source::{FileSource, Identity};
        use crate::job::{Create, Engine, Request};

        let temp = tempfile::tempdir().unwrap();
        // One file has its checksum with the folder; more have a list of sizes and checksums.
        for count in [0, 1, 12] {
            let source = temp.path().join(format!("s\u{e9}{count}"));
            std::fs::create_dir(&source).unwrap();
            std::fs::write(source.join("empty"), "").unwrap();
            for n in 0..count {
                std::fs::write(source.join(format!("\u{d55c}{n}")), "x".repeat(n + 1)).unwrap();
            }
            let archive = temp.path().join(format!("{count}.7z"));
            Engine::new()
                .run(Request::Create(Create {
                    archive: archive.clone(),
                    sources: vec![source],
                    format: Some(crate::archive::Format::SevenZip),
                    level: None,
                    overwrite: false,
                }))
                .into_outcome()
                .unwrap();
            let file = std::fs::File::open(&archive).unwrap();
            let identity = Identity::of(&file).unwrap();
            let mut names = names(&FileSource { file, identity }).unwrap();
            for name in &mut names {
                // They start with the path of the temporary folder.
                let start = name.rfind("/s").unwrap() + 1;
                *name = name[start..].nfc().collect::<String>();
                name.truncate(name.trim_end_matches('/').len());
            }
            names.sort();
            let root = format!("s\u{e9}{count}");
            let mut expected = vec![root.clone(), format!("{root}/empty")];
            expected.extend((0..count).map(|n| format!("{root}/\u{d55c}{n}")));
            expected.sort();
            assert_eq!(names, expected);
        }
    }

    #[test]
    fn numbers_decode_like_7_zip_writes_them() {
        let read = |data: &[u8]| Bytes { data, at: 0 }.number();
        assert_eq!(read(&[0x7f]), Some(0x7f));
        assert_eq!(read(&[0x80, 0x80]), Some(0x80));
        assert_eq!(read(&[0xbf, 0xff]), Some(0x3fff));
        assert_eq!(read(&[0xc0, 0x00, 0x40]), Some(0x4000));
        assert_eq!(
            read(&[0xff, 1, 2, 3, 4, 5, 6, 7, 8]),
            Some(0x0807_0605_0403_0201)
        );
        assert_eq!(read(&[0x80]), None);
    }

    fn rar_of(bytes: &[u8]) -> Headers {
        let source = crate::browse::source::recording::Recording::new(bytes.to_vec());
        rar(&*source)
    }

    #[test]
    fn rar_main_headers_say_solid_volume_and_encrypted() {
        // RAR 4: marker, then the main header's CRC, type 0x73 and flags.
        let rar4 = |flags: u16| {
            let mut bytes = b"Rar!\x1a\x07\x00\0\0\x73".to_vec();
            bytes.extend(flags.to_le_bytes());
            bytes.extend([13, 0, 0, 0, 0, 0, 0, 0]);
            rar_of(&bytes)
        };
        assert_eq!(rar4(0).solid, Some(false));
        assert_eq!(rar4(0x0008).solid, Some(true));
        assert!(rar4(0x0001).multi_volume);
        assert!(rar4(0x0080).encrypted_headers);
        // RAR 5: signature, CRC, size, type 1, flags 0, archive flags.
        let rar5 = |archive: u8| {
            let mut bytes = b"Rar!\x1a\x07\x01\x00".to_vec();
            bytes.extend([0, 0, 0, 0, 3, 1, 0, archive]);
            rar_of(&bytes)
        };
        assert_eq!(rar5(0).solid, Some(false));
        assert_eq!(rar5(4).solid, Some(true));
        assert!(rar5(1).multi_volume);
        // An archive encryption header first: the headers are encrypted.
        let mut encrypted = b"Rar!\x1a\x07\x01\x00".to_vec();
        encrypted.extend([0, 0, 0, 0, 3, 4, 0, 0]);
        let headers = rar_of(&encrypted);
        assert!(headers.encrypted_headers);
        assert_eq!(headers.solid, None);
        assert_eq!(rar_of(b"not a rar"), Headers::default());
    }
}
