//! Reading compressed files whose parts decode on their own: the blocks of an xz file, which its
//! index lists, those of a bzip2 file, which [`super::scan`] finds, and a zstd file in the seekable format: the seek table at its end,
//! and a reader of the decoded stream that decodes only the frames it
//! touches. The writer is `codec::seekable`.
//!
//! The table is untrusted. One that does not add up to the file is
//! ignored, so the archive is read from its start as plain zstd. A frame
//! that is not what the table says fails the read with `Corrupt`; it
//! never gives wrong bytes.

use super::source::{Source, read_at_most};
use crate::Error;
use crate::codec::Filter;
use crate::codec::blocks::{self, unbzip2};
use crate::codec::ordered::Ordered;
use crate::codec::seekable::{
    FOOTER_LEN, FrameSizes, MANIFEST_MAGIC, MANIFEST_PREFIX_LEN, MANIFEST_TAG, MAX_FRAME_SIZE,
    MAX_FRAMES, PADDING_MAGIC, SEEKABLE_MAGIC, SKIPPABLE_MAGIC, seek_table,
};
use crate::stream::frame::FrameRecord;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// The most that a block of xz may hold for this. `xz -T` at the highest level makes 192 MiB.
const MAX_XZ_BLOCK: u64 = 256 << 20;

/// Where each frame starts, compressed and decoded. For xz and bzip2 a frame is a block.
#[derive(Debug)]
pub(crate) struct SeekTable {
    filter: Filter,
    /// The compressed start of each frame, then the end of the last. For bzip2 it counts bits.
    compressed: Vec<u64>,
    /// The decoded start of each frame, then the end of the last.
    decoded: Vec<u64>,
    /// Frames decoded through this table, for tests of what a read costs.
    decodes: AtomicU64,
}

impl PartialEq for SeekTable {
    fn eq(&self, other: &Self) -> bool {
        self.filter == other.filter && self.offsets().eq(other.offsets())
    }
}

impl Eq for SeekTable {}

fn le32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().expect("four bytes"))
}

impl SeekTable {
    /// The table at the end of `source`. None when there is none, or when
    /// it does not describe the file exactly: frames from offset zero up
    /// to the table, each of a sane size.
    pub fn read(source: &dyn Source) -> io::Result<Option<Self>> {
        let len = source.len();
        if len < (8 + FOOTER_LEN) as u64 {
            return Ok(None);
        }
        let mut footer = [0u8; FOOTER_LEN];
        if read_at_most(source, &mut footer, len - FOOTER_LEN as u64)? < FOOTER_LEN {
            return Ok(None);
        }
        let count = u64::from(le32(&footer[..4]));
        let descriptor = footer[4];
        if le32(&footer[5..]) != SEEKABLE_MAGIC || descriptor & 0b0111_1100 != 0 {
            return Ok(None);
        }
        let entry = if descriptor & 0x80 != 0 { 12 } else { 8 };
        if count == 0 || count > MAX_FRAMES {
            return Ok(None);
        }
        let content = count * entry + FOOTER_LEN as u64;
        let Some(frames_end) = len.checked_sub(8 + content) else {
            return Ok(None);
        };
        let mut table = vec![0u8; (8 + content) as usize - FOOTER_LEN];
        if read_at_most(source, &mut table, frames_end)? < table.len() {
            return Ok(None);
        }
        if le32(&table[..4]) != SKIPPABLE_MAGIC || u64::from(le32(&table[4..8])) != content {
            return Ok(None);
        }
        let mut compressed = Vec::with_capacity(count as usize + 1);
        let mut decoded = Vec::with_capacity(count as usize + 1);
        let (mut at, mut out) = (0u64, 0u64);
        for entry in table[8..].chunks_exact(entry as usize) {
            let packed = u64::from(le32(&entry[..4]));
            let size = u64::from(le32(&entry[4..8]));
            if packed == 0 || size > MAX_FRAME_SIZE as u64 {
                return Ok(None);
            }
            compressed.push(at);
            decoded.push(out);
            at += packed;
            out += size;
        }
        compressed.push(at);
        decoded.push(out);
        if at != frames_end {
            return Ok(None);
        }
        Ok(Some(Self {
            filter: Filter::Zstd,
            compressed,
            decoded,
            decodes: AtomicU64::new(0),
        }))
    }

    /// The table of the blocks of an xz file of one stream, if it has several, of a size that can be
    /// decoded whole.
    pub fn read_xz(source: &dyn Source) -> io::Result<Option<Self>> {
        let Some(sizes) = crate::stream::frame::xz_index(source)? else {
            return Ok(None);
        };
        if sizes.len() < 2 || sizes.iter().any(|&(_, size)| size > MAX_XZ_BLOCK) {
            return Ok(None);
        }
        let (mut packed, mut decoded) = (blocks::xz::HEADER as u64, 0);
        let mut starts = vec![(packed, decoded)];
        for (size, holds) in sizes {
            packed += size;
            decoded += holds;
            starts.push((packed, decoded));
        }
        Ok(Self::from_offsets(Filter::Xz, &starts))
    }

    /// The table of what was read of a bzip2 file.
    pub fn of_bzip2(pieces: &[unbzip2::Piece]) -> Option<Self> {
        let mut decoded = 0;
        let mut starts = vec![(32, 0)];
        for piece in pieces {
            decoded += piece.size;
            starts.push((piece.end, decoded));
        }
        Self::from_offsets(Filter::Bzip2, &starts)
    }

    /// The compressed and decoded offsets of each frame, and at last those of the end.
    pub fn offsets(&self) -> impl ExactSizeIterator<Item = (u64, u64)> {
        (0..self.compressed.len()).map(|at| (self.compressed[at], self.decoded[at]))
    }

    /// The table with these [`Self::offsets`].
    pub fn from_offsets(filter: Filter, offsets: &[(u64, u64)]) -> Option<Self> {
        let rising = offsets
            .windows(2)
            .all(|pair| pair[0].0 < pair[1].0 && pair[0].1 <= pair[1].1);
        let (&end, starts) = offsets.split_last()?;
        (rising && !starts.is_empty()).then(|| Self {
            filter,
            ..Self::from_starts(starts, end)
        })
    }

    /// A table of the zstd frames that start at these compressed and decoded offsets.
    pub(super) fn from_starts(starts: &[(u64, u64)], end: (u64, u64)) -> Self {
        let (compressed, decoded) = starts.iter().copied().chain([end]).unzip();
        Self {
            filter: Filter::Zstd,
            compressed,
            decoded,
            decodes: AtomicU64::new(0),
        }
    }

    /// Whether each frame that still states its size states the table's.
    pub(super) fn agrees(&self, source: &dyn Source) -> io::Result<bool> {
        for frame in 0..self.frames() {
            crate::check_interrupt()?;
            let mut header = [0; 18];
            let n = read_at_most(source, &mut header, self.compressed[frame])?;
            let decoded = self.decoded_range(frame);
            if let Ok(Some(size)) = zstd::zstd_safe::get_frame_content_size(&header[..n])
                && size != decoded.end - decoded.start
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether every frame ends in a checksum of its contents.
    pub(super) fn has_checksums(&self, source: &dyn Source) -> io::Result<bool> {
        let magic = zstd::zstd_safe::MAGICNUMBER.to_le_bytes();
        for &start in &self.compressed[..self.frames()] {
            let mut header = [0; 5];
            read_at_most(source, &mut header, start)?;
            // Damaged frames are not read, and other frames have no contents.
            if header[..4] == magic && header[4] & 0x04 == 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(crate) fn compressed_range(&self, frame: usize) -> Range<u64> {
        self.compressed[frame]..self.compressed[frame + 1]
    }

    pub(crate) fn decoded_range(&self, frame: usize) -> Range<u64> {
        self.decoded[frame]..self.decoded[frame + 1]
    }

    /// The number of frames.
    pub fn frames(&self) -> usize {
        self.compressed.len() - 1
    }

    /// How many of these frames hold something. What is between two bzip2 streams doesn't.
    pub fn holding(&self, frames: Range<usize>) -> usize {
        frames
            .filter(|&frame| self.decoded[frame] < self.decoded[frame + 1])
            .count()
    }

    /// Range of the manifest records, after checking both indexes against the wire layout.
    pub(super) fn manifest_range(&self, source: &dyn Source) -> crate::Result<Option<Range<u64>>> {
        let mut count = self.frames();
        let corrupt =
            || Error::corrupt("invalid seek tables or skippable frame for embedded manifest");
        // An archive that was inside age may be padded after its manifest.
        while count > 3 && self.decoded[count - 1] == self.decoded[count] {
            let start = self.compressed[count - 1];
            let size = self.compressed[count] - start;
            let mut header = [0; 8];
            if size < 8
                || read_at_most(source, &mut header, start)? != header.len()
                || le32(&header[..4]) != PADDING_MAGIC
            {
                break;
            }
            if size != 8 + u64::from(le32(&header[4..])) {
                return Err(corrupt());
            }
            count -= 1;
        }
        if count < 3 || self.decoded[count - 1] != self.decoded[count] {
            return Ok(None);
        }
        let start = self.compressed[count - 1];
        let end = self.compressed[count];
        let mut header = [0; MANIFEST_PREFIX_LEN];
        if end - start < header.len() as u64
            || read_at_most(source, &mut header, start)? != header.len()
            || le32(&header[..4]) != MANIFEST_MAGIC
            || &header[8..] != MANIFEST_TAG
        {
            return Ok(None);
        }
        if end - start != 8 + u64::from(le32(&header[4..8]))
            || self.decoded[count - 2] != self.decoded[count]
        {
            return Err(corrupt());
        }
        let prefix_index = self.compressed[count - 2];
        let mut entries = (0..count - 2).map(|i| self.sizes(i)).collect::<Vec<_>>();
        let prefix_table = seek_table(&entries);
        if prefix_table.len() as u64 != start - prefix_index
            || !matches_at(source, prefix_index, &prefix_table)?
        {
            return Err(corrupt());
        }
        entries.extend((count - 2..self.frames()).map(|i| self.sizes(i)));
        let terminal_table = seek_table(&entries);
        let end_of_frames = self.compressed[self.frames()];
        if terminal_table.len() as u64 != source.len() - end_of_frames
            || !matches_at(source, end_of_frames, &terminal_table)?
        {
            return Err(corrupt());
        }
        Ok(Some(start + MANIFEST_PREFIX_LEN as u64..end))
    }

    /// Whether the padding after a manifest, which no digest covers, is all zeros.
    pub(super) fn is_padding_empty(&self, source: &dyn Source) -> crate::Result<bool> {
        let mut buf = vec![0; 64 << 10];
        for frame in (0..self.frames()).rev() {
            let mut at = self.compressed[frame];
            let end = self.compressed[frame + 1];
            if self.decoded[frame] != self.decoded[frame + 1]
                || end - at < 8
                || read_at_most(source, &mut buf[..8], at)? != 8
                || le32(&buf[..4]) != PADDING_MAGIC
            {
                break;
            }
            at += 8;
            while at < end {
                let want = buf.len().min((end - at) as usize);
                if read_at_most(source, &mut buf[..want], at)? != want
                    || buf[..want].iter().any(|&byte| byte != 0)
                {
                    return Ok(false);
                }
                at += want as u64;
            }
        }
        Ok(true)
    }

    fn sizes(&self, i: usize) -> FrameSizes {
        FrameSizes {
            compressed: (self.compressed[i + 1] - self.compressed[i]) as u32,
            decompressed: (self.decoded[i + 1] - self.decoded[i]) as u32,
        }
    }

    pub(super) fn largest_frame(&self) -> u64 {
        self.decoded
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .max()
            .unwrap_or(0)
    }

    /// The decoded stream's length.
    pub fn decoded_len(&self) -> u64 {
        *self.decoded.last().expect("an end entry")
    }

    pub(super) fn splice(&self, at: u64) -> (u64, u64, Vec<crate::codec::seekable::FrameSizes>) {
        let frame = self.frame_at(at);
        let before = (0..frame).map(|i| self.sizes(i)).collect();
        (self.compressed[frame], self.decoded[frame], before)
    }

    /// The frame holding decoded offset `at`, which is before the end.
    pub(super) fn frame_at(&self, at: u64) -> usize {
        self.decoded.partition_point(|&start| start <= at) - 1
    }

    /// Where the frame holding decoded offset `at` starts in the file,
    /// for progress.
    pub fn compressed_at(&self, at: u64) -> u64 {
        let frame = if at >= self.decoded_len() {
            self.frames()
        } else {
            self.frame_at(at)
        };
        match self.filter {
            Filter::Bzip2 => self.compressed[frame] / 8,
            _ => self.compressed[frame],
        }
    }

    /// The frames holding decoded bytes `start..start + len`, as a range
    /// of frame numbers, and their decoded size.
    pub fn span(&self, start: u64, len: u64) -> (std::ops::Range<usize>, u64) {
        let end = start.saturating_add(len).min(self.decoded_len());
        if start >= end {
            return (0..0, 0);
        }
        let first = self.frame_at(start);
        let last = self.frame_at(end - 1);
        (
            first..last + 1,
            self.decoded[last + 1] - self.decoded[first],
        )
    }

    /// Frames decoded so far through this table.
    #[cfg(test)]
    pub fn decodes(&self) -> u64 {
        self.decodes.load(Ordering::Relaxed)
    }
}

fn matches_at(source: &dyn Source, mut offset: u64, expected: &[u8]) -> io::Result<bool> {
    let mut scratch = [0; 8192];
    for chunk in expected.chunks(scratch.len()) {
        crate::check_interrupt()?;
        let actual = &mut scratch[..chunk.len()];
        if read_at_most(source, actual, offset)? != chunk.len() || actual != chunk {
            return Ok(false);
        }
        offset += chunk.len() as u64;
    }
    Ok(true)
}

/// The decoded stream of a file with a [`SeekTable`], read and seeked anywhere.
/// It keeps the last frame it decoded.
pub(crate) struct FramedReader {
    source: Arc<dyn Source>,
    table: Arc<SeekTable>,
    position: u64,
    /// The frame `frame` holds, decoded.
    frame: Option<usize>,
    decoded: Vec<u8>,
    decoder: Decoder,
    ahead: Option<Box<Ahead>>,
}

impl FramedReader {
    pub fn new(source: Arc<dyn Source>, table: Arc<SeekTable>) -> io::Result<Self> {
        Ok(Self {
            source,
            table,
            position: 0,
            frame: None,
            decoded: Vec::new(),
            decoder: Decoder::new()?,
            ahead: None,
        })
    }

    pub(super) fn table(&self) -> &SeekTable {
        &self.table
    }

    pub(super) fn position(&self) -> u64 {
        self.position
    }

    /// Pass over `bytes` without decoding them.
    pub(super) fn advance(&mut self, bytes: u64) {
        self.position += bytes;
    }

    /// Decode on several threads from now on, wherever frames are read one after the other.
    pub(super) fn ahead(mut self) -> Self {
        let frame = self.table.largest_frame();
        self.ahead = Some(Box::new(Ahead {
            // Parsing what they decode keeps no more than these busy.
            threads: crate::resources::threads_for(2 * frame, 4 * frame).min(4),
            row: 0,
            pool: None,
            given: 0,
        }));
        self
    }

    /// Decode frame `at` into `decoded`.
    fn decode(&mut self, at: usize) -> io::Result<()> {
        crate::check_interrupt()?;
        let before = self.frame.take();
        if let Some(ahead) = &mut self.ahead
            && ahead.threads > 1
        {
            if before.is_some_and(|before| before + 1 == at) {
                ahead.row += 1;
            } else {
                ahead.row = 0;
                ahead.pool = None;
            }
            // Where members are large, headers are far apart, and most frames aren't needed.
            if ahead.row >= Ahead::ROW {
                self.decoded = ahead.next(&self.source, &self.table, at)?;
                self.frame = Some(at);
                return Ok(());
            }
        }
        self.decoder
            .decode(&*self.source, &self.table, at, &mut self.decoded)?;
        self.frame = Some(at);
        Ok(())
    }
}

/// Frames decoded before they are asked for.
struct Ahead {
    threads: usize,
    /// How many frames were read right after the one before them.
    row: usize,
    pool: Option<Ordered<usize, Vec<u8>>>,
    /// The next frame to give to the pool.
    given: usize,
}

impl Ahead {
    const ROW: usize = 3;

    fn next(
        &mut self,
        source: &Arc<dyn Source>,
        table: &Arc<SeekTable>,
        at: usize,
    ) -> io::Result<Vec<u8>> {
        let pool = self.pool.get_or_insert_with(|| {
            self.given = at;
            let (source, table) = (source.clone(), table.clone());
            Ordered::new(self.threads, move || {
                let (source, table) = (source.clone(), table.clone());
                let mut decoder = Decoder::new()?;
                Ok(Box::new(move |at, check| {
                    check()?;
                    let mut decoded = Vec::new();
                    decoder.decode(&*source, &table, at, &mut decoded)?;
                    Ok(decoded)
                }))
            })
        });
        while self.given < table.frames() && !pool.is_full() {
            // A frame that nobody asks for may be damaged, or no zstd at all: errors come with the
            // frame, not before.
            pool.give(self.given, false)?;
            self.given += 1;
        }
        pool.next()?
            .ok_or_else(|| io::Error::other("no frame to decode"))
    }
}

/// Decodes frames, each by itself.
pub(crate) struct Decoder {
    compressed: Vec<u8>,
    decoder: zstd::bulk::Decompressor<'static>,
}

impl Decoder {
    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self {
            compressed: Vec::new(),
            decoder: zstd::bulk::Decompressor::new()?,
        })
    }

    fn corrupt(what: &str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, Error::corrupt(what.to_owned()))
    }

    /// Decode frame `at` into `decoded`.
    fn decode(
        &mut self,
        source: &dyn Source,
        table: &SeekTable,
        at: usize,
        decoded: &mut Vec<u8>,
    ) -> io::Result<()> {
        let decoded_range = table.decoded_range(at);
        let size = (decoded_range.end - decoded_range.start) as usize;
        let packed = table.compressed_range(at);
        match table.filter {
            Filter::Xz => {
                let block = FrameRecord {
                    compressed_offset: packed.start,
                    compressed_size: packed.end - packed.start,
                    uncompressed_offset: decoded_range.start,
                    uncompressed_size: size as u64,
                };
                crate::stream::frame::decode_xz(source, &block, decoded)?;
            }
            Filter::Bzip2 => unbzip2::decode(source, packed, size, decoded)?,
            _ => self.decode_range(source, packed, size, decoded)?,
        }
        table.decodes.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Decode the one frame in `compressed`, which must make `size` bytes, into `decoded`.
    pub(crate) fn decode_range(
        &mut self,
        source: &dyn Source,
        compressed: Range<u64>,
        size: usize,
        decoded: &mut Vec<u8>,
    ) -> io::Result<()> {
        let start = compressed.start;
        let packed = (compressed.end - start) as usize;
        self.compressed.resize(packed, 0);
        if read_at_most(source, &mut self.compressed, start)? < packed {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the archive ends inside a zstd frame",
            ));
        }
        // Exactly one frame, so a lying table cannot decode several.
        if zstd::zstd_safe::find_frame_compressed_size(&self.compressed) != Ok(packed) {
            return Err(Self::corrupt(
                "a zstd frame is not the size its seek table says",
            ));
        }
        let stated = zstd::zstd_safe::get_frame_content_size(&self.compressed);
        if matches!(stated, Ok(Some(stated)) if stated != size as u64) {
            return Err(Self::corrupt(
                "a zstd frame decodes to a size other than its seek table says",
            ));
        }
        decoded.clear();
        decoded.reserve_exact(size);
        let made = self
            .decoder
            .decompress_to_buffer(&self.compressed[..], decoded)
            .map_err(|error| Self::corrupt(&format!("a zstd frame does not decode: {error}")))?;
        if made != size {
            return Err(Self::corrupt(
                "a zstd frame decodes to a size other than its seek table says",
            ));
        }
        Ok(())
    }
}

impl Read for FramedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.position >= self.table.decoded_len() {
            return Ok(0);
        }
        let at = self.table.frame_at(self.position);
        if self.frame != Some(at) {
            self.decode(at)?;
        }
        let offset = (self.position - self.table.decoded[at]) as usize;
        let n = buf.len().min(self.decoded.len() - offset);
        buf[..n].copy_from_slice(&self.decoded[offset..offset + n]);
        self.position += n as u64;
        Ok(n)
    }
}

impl Seek for FramedReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
            SeekFrom::End(delta) => self.table.decoded_len().checked_add_signed(delta),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        self.position = target;
        Ok(target)
    }
}

/// A verification-only reader that can resume after an unreadable frame.
/// The caller uses its damage map to invalidate every overlapping member.
pub(crate) struct VerificationReader<'a> {
    inner: FramedReader,
    damage: &'a std::cell::RefCell<Vec<crate::manifest::FrameDamage>>,
    zero_until: u64,
}

impl<'a> VerificationReader<'a> {
    pub(crate) fn open(
        source: Arc<dyn Source>,
        damage: &'a std::cell::RefCell<Vec<crate::manifest::FrameDamage>>,
    ) -> io::Result<Option<Self>> {
        let Some(table) = SeekTable::read(&*source)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            inner: FramedReader::new(source, Arc::new(table))?,
            damage,
            zero_until: 0,
        }))
    }

    fn zero_fill(&mut self, buf: &mut [u8]) -> usize {
        let len = (self.zero_until - self.inner.position).min(buf.len() as u64) as usize;
        buf[..len].fill(0);
        self.inner.position += len as u64;
        len
    }
}

impl Read for VerificationReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.inner.position < self.zero_until {
            return Ok(self.zero_fill(buf));
        }
        match self.inner.read(buf) {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                ) =>
            {
                let table = &self.inner.table;
                let frame = table.frame_at(self.inner.position);
                let decoded = table.decoded[frame]..table.decoded[frame + 1];
                self.zero_until = decoded.end;
                self.damage.borrow_mut().push(crate::manifest::FrameDamage {
                    frame,
                    compressed: table.compressed[frame]..table.compressed[frame + 1],
                    decoded,
                    message: error.to_string(),
                });
                Ok(self.zero_fill(buf))
            }
            result => result,
        }
    }
}

/// `len` bytes of a [`FramedReader`] from `start`: one member's data.
/// Positions count from `start`.
pub(crate) struct Window {
    inner: FramedReader,
    start: u64,
    len: u64,
    position: u64,
}

impl Window {
    pub fn new(mut inner: FramedReader, start: u64, len: u64) -> Self {
        inner.position = start;
        Self {
            inner,
            start,
            len,
            position: 0,
        }
    }
}

impl Read for Window {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let room = self.len.saturating_sub(self.position);
        let want = buf.len().min(usize::try_from(room).unwrap_or(usize::MAX));
        if want == 0 {
            return Ok(0);
        }
        let n = self.inner.read(&mut buf[..want])?;
        self.position += n as u64;
        Ok(n)
    }
}

impl Seek for Window {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
            SeekFrom::End(delta) => self.len.checked_add_signed(delta),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        self.position = target;
        self.inner.position = self.start.saturating_add(target);
        Ok(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browse::source::recording::Recording;
    use std::io::Write;

    fn file(input: &[u8], frame: usize) -> Vec<u8> {
        let mut writer = crate::codec::seekable::Writer::new(Vec::new(), 3, frame, 1).unwrap();
        writer.write_all(input).unwrap();
        writer.finish().unwrap().0
    }

    fn input() -> Vec<u8> {
        (0..200_000u32)
            .flat_map(|n| format!("{n:08}\n").into_bytes())
            .collect()
    }

    fn table_of(bytes: Vec<u8>) -> (Arc<Recording>, Option<SeekTable>) {
        let source = Recording::new(bytes);
        let table = SeekTable::read(&*source).unwrap();
        (source, table)
    }

    #[test]
    fn reads_any_range_decoding_only_the_frames_it_spans() {
        let input = input();
        let (source, table) = table_of(file(&input, 100_000));
        let table = Arc::new(table.expect("a seek table"));
        assert_eq!(table.frames(), 18);
        assert_eq!(table.decoded_len(), input.len() as u64);
        for (start, len) in [(0, 10), (99_990, 20), (1_234_567, 300_000), (1_799_999, 1)] {
            let before = table.decodes();
            let mut reader = Window::new(
                FramedReader::new(source.clone(), table.clone()).unwrap(),
                start,
                len,
            );
            let mut out = Vec::new();
            reader.read_to_end(&mut out).unwrap();
            assert_eq!(out, input[start as usize..(start + len) as usize]);
            let (frames, _) = table.span(start, len);
            assert_eq!(
                table.decodes() - before,
                frames.len() as u64,
                "{start}+{len}"
            );
        }
        // Back and forth within a member.
        let mut reader = Window::new(
            FramedReader::new(source.clone(), table.clone()).unwrap(),
            500_000,
            1_000_000,
        );
        let mut tail = [0u8; 9];
        reader.seek(SeekFrom::End(-9)).unwrap();
        reader.read_exact(&mut tail).unwrap();
        assert_eq!(tail, input[1_499_991..1_500_000]);
        reader.seek(SeekFrom::Start(0)).unwrap();
        reader.read_exact(&mut tail).unwrap();
        assert_eq!(tail, input[500_000..500_009]);
    }

    #[test]
    fn reading_ahead_gives_the_same_bytes_and_errors() {
        let input = input();
        let good = file(&input, 50_000);
        let open = |bytes: &[u8]| {
            let (source, table) = table_of(bytes.to_vec());
            let table = Arc::new(table.unwrap());
            let mut reader = FramedReader::new(source, table.clone()).unwrap().ahead();
            reader.ahead.as_mut().unwrap().threads = 3;
            (reader, table)
        };
        let (mut reader, table) = open(&good);
        let mut all = Vec::new();
        reader.read_to_end(&mut all).unwrap();
        assert_eq!(all, input);
        assert_eq!(table.decodes(), 36);
        // Going elsewhere in between.
        for start in [1_700_000u64, 1_000_000, 1_000_010, 0] {
            reader.seek(SeekFrom::Start(start)).unwrap();
            let mut part = vec![0; 100_000];
            reader.read_exact(&mut part).unwrap();
            assert_eq!(part, input[start as usize..][..100_000]);
        }
        // Far apart, only the frames asked for are decoded.
        let (mut reader, table) = open(&good);
        for start in (0..1_800_000).step_by(150_000) {
            reader.seek(SeekFrom::Start(start)).unwrap();
            reader.read_exact(&mut [0; 9]).unwrap();
        }
        assert_eq!(table.decodes(), 12);
        // Damage in frame 20 stops the reader there, not earlier.
        let mut bad = good.clone();
        let at = table.compressed_range(20);
        bad[(at.start + at.end) as usize / 2] ^= 0xff;
        let (mut reader, _) = open(&bad);
        let mut seen = Vec::new();
        let error = reader.read_to_end(&mut seen).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(seen, input[..1_000_000]);
        assert!(reader.read(&mut [0; 9]).is_err());
    }

    #[test]
    fn plain_zstd_has_no_table() {
        let plain = zstd::encode_all(&input()[..], 3).unwrap();
        assert!(table_of(plain).1.is_none());
        assert!(table_of(Vec::new()).1.is_none());
    }

    #[test]
    fn seekable_manifest_tail_has_no_decoded_bytes() {
        let input = input();
        let mut writer = crate::codec::seekable::Writer::new(Vec::new(), 3, 100_000, 1).unwrap();
        writer.write_all(&input).unwrap();
        let (mut archive, index) = writer.finish().unwrap();
        let prefix_len = archive.len();
        let manifest = b"example manifest bytes\n";
        index
            .append_manifest(
                &mut archive,
                &mut manifest.as_slice(),
                manifest.len() as u64,
            )
            .unwrap();
        let mut damaged = archive.clone();
        damaged[prefix_len - FOOTER_LEN - 1] ^= 1;
        let (bad_source, bad_table) = table_of(damaged);
        assert!(bad_table.unwrap().manifest_range(&*bad_source).is_err());
        let (source, table) = table_of(archive);
        let table = Arc::new(table.unwrap());
        assert_eq!(
            table.manifest_range(&*source).unwrap().unwrap(),
            (prefix_len + MANIFEST_PREFIX_LEN) as u64
                ..(prefix_len + MANIFEST_PREFIX_LEN + manifest.len()) as u64,
        );
        assert_eq!(table.frames(), 20);
        assert_eq!(table.decoded_len(), input.len() as u64);
        let mut reader = FramedReader::new(source, table.clone()).unwrap();
        reader.seek(SeekFrom::End(-9)).unwrap();
        let mut tail = Vec::new();
        reader.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, input[input.len() - 9..]);
        assert_eq!(table.decodes(), 1);
    }

    #[test]
    fn a_table_that_does_not_add_up_is_ignored() {
        let input = input();
        let good = file(&input, 100_000);
        let table_len = 8 + 18 * 8 + FOOTER_LEN;
        let frames_end = good.len() - table_len;
        // A byte more or less in one frame's listed size.
        for delta in [1i64, -1] {
            let mut bad = good.clone();
            let at = frames_end + 8 + 3 * 8;
            let size = le32(&bad[at..]) as i64 + delta;
            bad[at..at + 4].copy_from_slice(&(size as u32).to_le_bytes());
            assert!(table_of(bad).1.is_none(), "{delta}");
        }
        // Reserved descriptor bits, a wrong count, a wrong skippable size.
        for (at, value) in [
            (good.len() - 5, 0x04u8),
            (good.len() - FOOTER_LEN, 17),
            (frames_end + 4, 0),
        ] {
            let mut bad = good.clone();
            bad[at] = value;
            assert!(table_of(bad).1.is_none(), "byte {at}");
        }
        // Frames that are not where the file starts: something before them.
        let mut prefixed = vec![0u8; 3];
        prefixed.extend_from_slice(&good);
        assert!(table_of(prefixed).1.is_none());
    }

    #[test]
    fn a_frame_that_lies_about_its_decoded_size_fails_the_read() {
        let input = input();
        let good = file(&input, 100_000);
        let frames_end = good.len() - (8 + 18 * 8 + FOOTER_LEN);
        let mut frames = Vec::new();
        for entry in good[frames_end + 8..good.len() - FOOTER_LEN]
            .as_chunks::<8>()
            .0
        {
            frames.push(FrameSizes {
                compressed: le32(entry),
                decompressed: le32(&entry[4..]),
            });
        }
        // Move 10 decoded bytes from frame 2 to frame 3: sizes still sum.
        frames[2].decompressed -= 10;
        frames[3].decompressed += 10;
        let mut bad = good[..frames_end].to_vec();
        bad.extend_from_slice(&seek_table(&frames));
        let (source, table) = table_of(bad);
        let table = Arc::new(table.expect("it adds up"));
        let mut reader = FramedReader::new(source, table).unwrap();
        reader.seek(SeekFrom::Start(250_000)).unwrap();
        let error = reader.read(&mut [0u8; 16]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("seek table"), "{error}");
    }

    #[test]
    fn tables_with_checksums_are_read() {
        // As zstd's contrib tool writes them: 12-byte entries, bit 7 set.
        let input = input();
        let good = file(&input, 1_000_000);
        let frames_end = good.len() - (8 + 2 * 8 + FOOTER_LEN);
        let mut with = good[..frames_end].to_vec();
        with.extend_from_slice(&SKIPPABLE_MAGIC.to_le_bytes());
        with.extend_from_slice(&((2 * 12 + FOOTER_LEN) as u32).to_le_bytes());
        for entry in good[frames_end + 8..good.len() - FOOTER_LEN]
            .as_chunks::<8>()
            .0
        {
            with.extend_from_slice(entry);
            with.extend_from_slice(&[0xaa; 4]);
        }
        with.extend_from_slice(&2u32.to_le_bytes());
        with.push(0x80);
        with.extend_from_slice(&SEEKABLE_MAGIC.to_le_bytes());
        let (source, table) = table_of(with);
        let table = Arc::new(table.expect("a table with checksums"));
        let mut all = Vec::new();
        FramedReader::new(source, table)
            .unwrap()
            .read_to_end(&mut all)
            .unwrap();
        assert_eq!(all, input);
    }
}
