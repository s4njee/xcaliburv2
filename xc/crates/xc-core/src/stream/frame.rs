//! Compressing in independent frames, and reading from the middle of the result.
//!
//! [`FramedEncoder`] cuts its input into frames that are compressed on their own, on several threads.
//! Damage in one frame doesn't reach the others, and [`SeekableDecoder`] decodes only the frames that a
//! read touches. Any `zstd` or `xz` reads the output as one stream.
//!
//! | Filter | A frame is | The list of them is |
//! |---|---|---|
//! | [`Filter::Zstd`] | A zstd frame with a checksum | A [seek table] at the end, which other tools know too |
//! | [`Filter::Xz`] | An xz block with a CRC64 | The index that every xz stream has |
//! | [`Filter::None`] | The bytes as they are | Not stored |
//!
//! [seek table]: https://github.com/facebook/zstd/blob/dev/contrib/seekable_format/zstd_seekable_compression_format.md
//!
//! ```
//! use std::io::{Cursor, Read, Seek, SeekFrom, Write};
//! use xc_core::codec::Filter;
//! use xc_core::stream::frame::{FrameSettings, SeekableDecoder, FramedEncoder};
//!
//! # fn main() -> xc_core::Result<()> {
//! let mut settings = FrameSettings::new(Filter::Zstd);
//! settings.frame_size = Some(1000);
//! let mut encoder = FramedEncoder::new(Vec::new(), settings)?;
//! for number in 0..1000 {
//!     writeln!(encoder, "line {number:03}")?;
//! }
//! let (compressed, table) = encoder.finish()?;
//! assert_eq!(table.frames().len(), 9);
//!
//! let mut decoder = SeekableDecoder::open(Cursor::new(compressed), Filter::Zstd)?;
//! decoder.seek(SeekFrom::Start(9 * 500))?;
//! let mut line = [0; 8];
//! decoder.read_exact(&mut line)?;
//! assert_eq!(&line, b"line 500");
//! assert_eq!(decoder.frames_decoded(), 1);
//! # Ok(())
//! # }
//! ```

use crate::browse::framed::{Decoder as ZstdDecoder, SeekTable};
use crate::browse::salvage::ends_in_table;
use crate::browse::source::{Cursor, Source, read_at_most};
use crate::codec::blocks::{self, xz};
use crate::codec::seekable::{self, FrameSizes, MAX_FRAME_SIZE, MAX_FRAMES};
use crate::codec::{self, Filter};
use crate::error::{Error, ErrorKind, Result};
use crate::resources::{self, Resources};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

/// Where one frame is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameRecord {
    /// Where it starts in the compressed stream.
    pub compressed_offset: u64,
    /// How many bytes it takes there.
    pub compressed_size: u64,
    /// Where its contents start in the uncompressed stream.
    pub uncompressed_offset: u64,
    /// How many bytes it holds.
    pub uncompressed_size: u64,
}

impl FrameRecord {
    /// Its bytes in the compressed stream.
    pub fn compressed(&self) -> Range<u64> {
        self.compressed_offset..self.compressed_offset + self.compressed_size
    }

    /// Its bytes in the uncompressed stream.
    pub fn uncompressed(&self) -> Range<u64> {
        self.uncompressed_offset..self.uncompressed_offset + self.uncompressed_size
    }
}

/// Where every frame of a stream is. Store it apart from the stream to still read that when its end
/// is damaged.
///
/// # Example
///
/// ```
/// use std::io::{Cursor, Read, Write};
/// use xc_core::codec::Filter;
/// use xc_core::stream::frame::{FrameSettings, FrameTable, FramedEncoder, SeekableDecoder};
///
/// # fn main() -> xc_core::Result<()> {
/// let mut encoder = FramedEncoder::new(Vec::new(), FrameSettings::new(Filter::Zstd))?;
/// encoder.write_all(b"the first frame")?;
/// encoder.cut()?;
/// encoder.set_level(19)?;
/// encoder.write_all(b"the second")?;
/// assert_eq!(encoder.uncompressed_bytes(), 25);
/// let (compressed, table) = encoder.finish()?;
///
/// assert_eq!((table.filter(), table.uncompressed_size()), (Filter::Zstd, 25));
/// // Which frames to fetch for some of the contents, and what is in them.
/// let frames = table.holding(16..20);
/// assert_eq!(frames, 1..2);
/// assert_eq!(table.frames()[1].uncompressed(), 15..25);
/// println!("fetch {:?}", table.frames()[1].compressed());
///
/// // The stream has it too, but its end can get lost.
/// assert_eq!(FrameTable::read(&mut Cursor::new(&compressed), Filter::Zstd)?.as_ref(), Some(&table));
/// let damaged = Cursor::new(compressed[..table.frames()[1].compressed().end as usize].to_vec());
/// let mut decoder = SeekableDecoder::with_table(damaged, table)?.keep(4);
/// let mut contents = String::new();
/// decoder.read_to_string(&mut contents)?;
/// assert_eq!(contents, "the first framethe second");
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawTable", into = "RawTable")]
pub struct FrameTable {
    filter: Filter,
    frames: Vec<FrameRecord>,
}

#[derive(Serialize, Deserialize)]
struct RawTable {
    filter: Filter,
    frames: Vec<FrameRecord>,
}

impl From<FrameTable> for RawTable {
    fn from(FrameTable { filter, frames }: FrameTable) -> Self {
        Self { filter, frames }
    }
}

impl TryFrom<RawTable> for FrameTable {
    type Error = Error;

    fn try_from(raw: RawTable) -> Result<Self> {
        Self::new(raw.filter, raw.frames)
    }
}

impl FrameTable {
    /// A table of `frames`, which have to follow each other in both streams.
    pub fn new(filter: Filter, frames: Vec<FrameRecord>) -> Result<Self> {
        let mut at = None;
        for frame in &frames {
            let follows =
                at.is_none_or(|at| at == (frame.compressed_offset, frame.uncompressed_offset));
            let end = frame
                .compressed_offset
                .checked_add(frame.compressed_size)
                .zip(
                    frame
                        .uncompressed_offset
                        .checked_add(frame.uncompressed_size),
                );
            // What is not compressed is never held whole.
            let fits = filter == Filter::None
                || frame.uncompressed_size <= MAX_FRAME_SIZE as u64
                    && frame.compressed_size <= 2 * MAX_FRAME_SIZE as u64;
            if !follows || !fits || end.is_none() {
                return Err(Error::corrupt("the table of frames does not add up"));
            }
            at = end;
        }
        if frames
            .first()
            .is_some_and(|frame| frame.uncompressed_offset != 0)
        {
            return Err(Error::corrupt(
                "the table of frames does not start at the start",
            ));
        }
        Ok(Self { filter, frames })
    }

    fn from_sizes(filter: Filter, start: u64, sizes: impl IntoIterator<Item = (u64, u64)>) -> Self {
        let (mut compressed, mut uncompressed) = (start, 0);
        let frames = sizes
            .into_iter()
            .map(|(packed, size)| {
                let frame = FrameRecord {
                    compressed_offset: compressed,
                    compressed_size: packed,
                    uncompressed_offset: uncompressed,
                    uncompressed_size: size,
                };
                compressed += packed;
                uncompressed += size;
                frame
            })
            .collect();
        Self { filter, frames }
    }

    /// The table that is at the end of `source`. `None` when it has none that fits the stream.
    pub fn read(source: &mut (impl Read + Seek + Send), filter: Filter) -> Result<Option<Self>> {
        let len = source.seek(SeekFrom::End(0))?;
        let source = Shared {
            inner: Mutex::new(source),
            len,
        };
        Ok(Self::at_end(&source, filter)?)
    }

    fn at_end(source: &dyn Source, filter: Filter) -> io::Result<Option<Self>> {
        match filter {
            Filter::Zstd => Ok(SeekTable::read(source)?.map(|table| {
                let sizes = (0..table.frames()).map(|frame| {
                    let packed = table.compressed_range(frame);
                    let decoded = table.decoded_range(frame);
                    (packed.end - packed.start, decoded.end - decoded.start)
                });
                Self::from_sizes(filter, 0, sizes)
            })),
            Filter::Xz => {
                Ok(xz_index(source)?
                    .map(|sizes| Self::from_sizes(filter, xz::HEADER as u64, sizes)))
            }
            Filter::None => Ok(Some(Self::from_sizes(
                filter,
                0,
                [(source.len(), source.len())],
            ))),
            Filter::Gzip | Filter::Bzip2 | Filter::Bzip3 | Filter::Lz4 => Ok(None),
        }
    }

    /// How the frames are compressed.
    pub fn filter(&self) -> Filter {
        self.filter
    }

    /// The frames, in order.
    pub fn frames(&self) -> &[FrameRecord] {
        &self.frames
    }

    /// The size of the uncompressed stream.
    pub fn uncompressed_size(&self) -> u64 {
        self.frames
            .last()
            .map_or(0, |frame| frame.uncompressed().end)
    }

    /// The frames that hold any of the uncompressed bytes in `range`, as positions in
    /// [`Self::frames`].
    pub fn holding(&self, range: Range<u64>) -> Range<usize> {
        if range.is_empty() {
            return 0..0;
        }
        let first = self
            .frames
            .partition_point(|frame| frame.uncompressed().end <= range.start);
        let end = self
            .frames
            .partition_point(|frame| frame.uncompressed_offset < range.end);
        first..end.max(first)
    }
}

/// The sizes of the blocks that the index of an xz file lists. `None` unless the file is one stream
/// that is just those blocks.
pub(crate) fn xz_index(source: &dyn Source) -> io::Result<Option<Vec<(u64, u64)>>> {
    let Some(footer_at) = source.len().checked_sub(xz::FOOTER as u64) else {
        return Ok(None);
    };
    let mut footer = [0; xz::FOOTER];
    if read_at_most(source, &mut footer, footer_at)? < footer.len()
        || &footer[10..] != b"YZ"
        || crc32fast::hash(&footer[4..10]).to_le_bytes() != footer[..4]
    {
        return Ok(None);
    }
    let size = u32::from_le_bytes(footer[4..8].try_into().expect("four bytes"));
    let size = (u64::from(size) + 1) * 4;
    // At least two bytes for each block.
    let Some(index_at) = footer_at
        .checked_sub(size)
        .filter(|at| *at >= xz::HEADER as u64 && size <= MAX_FRAMES * 18)
    else {
        return Ok(None);
    };
    let mut index = vec![0; size as usize];
    if read_at_most(source, &mut index, index_at)? < index.len() {
        return Ok(None);
    }
    let (index, checksum) = index.split_at(index.len() - 4);
    if crc32fast::hash(index).to_le_bytes() != checksum || index.first() != Some(&0) {
        return Ok(None);
    }
    let mut rest = &index[1..];
    let Some(count) = xz::take(&mut rest).filter(|count| *count <= MAX_FRAMES) else {
        return Ok(None);
    };
    let mut sizes = Vec::with_capacity((count as usize).min(rest.len() / 2));
    let mut end = xz::HEADER as u64;
    for _ in 0..count {
        let Some((packed, size)) = xz::take(&mut rest).zip(xz::take(&mut rest)) else {
            return Ok(None);
        };
        if packed == 0 || packed > 2 * MAX_FRAME_SIZE as u64 || size > MAX_FRAME_SIZE as u64 {
            return Ok(None);
        }
        let packed = packed.next_multiple_of(4);
        end += packed;
        sizes.push((packed, size));
    }
    Ok((end == index_at && rest.len() < 4 && rest.iter().all(|byte| *byte == 0)).then_some(sizes))
}

/// How [`FramedEncoder`] compresses.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct FrameSettings {
    /// zstd, xz, or none.
    pub filter: Filter,
    /// The level, or the filter's default.
    pub level: Option<u32>,
    /// The input bytes in a frame, up to 1 GiB. By default it depends on the level. Small frames limit
    /// damage and make reading from the middle cheaper, and cost some compression.
    pub frame_size: Option<usize>,
    /// How many threads compress. By default as many as the processor has and the memory allows.
    pub threads: Option<usize>,
    /// The most memory in bytes that compression takes. By default 2 GiB, or half of what there is.
    /// Fewer threads compress when it is short. When it is short for one thread, frames get smaller,
    /// unless `frame_size` is set, and that changes the output.
    pub memory: Option<u64>,
}

impl FrameSettings {
    /// The defaults for `filter`.
    pub fn new(filter: Filter) -> Self {
        Self {
            filter,
            level: None,
            frame_size: None,
            threads: None,
            memory: None,
        }
    }
}

/// Compresses what is written to it in independent frames. The output depends on the settings and on
/// where frames end, never on the number of threads.
pub struct FramedEncoder<W: Write> {
    filter: Filter,
    written: u64,
    inner: Encoder<W>,
}

enum Encoder<W: Write> {
    Zstd(seekable::Writer<W>),
    Xz(blocks::Writer<W>),
    Plain(W),
}

impl<W: Write> FramedEncoder<W> {
    /// Write to `output`. Gzip and bzip2 have no list of frames, so they are not supported.
    pub fn new(output: W, settings: FrameSettings) -> Result<Self> {
        let FrameSettings {
            filter,
            level,
            frame_size,
            threads,
            memory,
        } = settings;
        filter.check_level(level)?;
        if frame_size.is_some_and(|size| size == 0 || size > MAX_FRAME_SIZE) || threads == Some(0) {
            return Err(Error::invalid_request(
                "a frame has 1 byte to 1 GiB, and at least one thread compresses",
            ));
        }
        let budget = Resources {
            threads,
            memory_limit: memory,
            ..Resources::default()
        };
        resources::scope(budget, || Self::within(output, filter, level, frame_size))
    }

    /// Make it with the threads and memory that [`resources::get`] allows.
    fn within(
        output: W,
        filter: Filter,
        level: Option<u32>,
        frame_size: Option<usize>,
    ) -> Result<Self> {
        let (frame_size, threads) = blocks::framed(filter, level, frame_size);
        let inner = match filter {
            Filter::Zstd => Encoder::Zstd(seekable::Writer::new(
                output,
                level.unwrap_or(3) as i32,
                frame_size,
                threads,
            )?),
            Filter::Xz => Encoder::Xz(blocks::Writer::xz_blocks(
                output,
                level.unwrap_or(6),
                Some(frame_size),
                threads,
            )),
            Filter::None => Encoder::Plain(output),
            Filter::Gzip | Filter::Bzip2 | Filter::Bzip3 | Filter::Lz4 => {
                return Err(Error::new(
                    ErrorKind::UnsupportedFormat,
                    "only zstd and xz can be written in frames",
                ));
            }
        };
        Ok(Self {
            filter,
            written: 0,
            inner,
        })
    }

    /// The level of the frames that start from now on. A frame that is filling gets it too, so end
    /// that first if it should not.
    pub fn set_level(&mut self, level: u32) -> Result<()> {
        self.filter.check_level(Some(level))?;
        match &mut self.inner {
            Encoder::Zstd(writer) => writer.set_level(level as i32),
            Encoder::Xz(writer) => writer.set_level(level),
            Encoder::Plain(_) => {}
        }
        Ok(())
    }

    /// End the frame that is filling, so that the next byte starts a new one.
    pub fn cut(&mut self) -> io::Result<()> {
        match &mut self.inner {
            Encoder::Zstd(writer) => writer.end_frame(),
            Encoder::Xz(writer) => writer.end_block(),
            Encoder::Plain(_) => Ok(()),
        }
    }

    /// The bytes written to it so far.
    pub fn uncompressed_bytes(&self) -> u64 {
        self.written
    }

    /// The frames that are in the output already. Others are still being compressed.
    pub fn table(&self) -> FrameTable {
        match &self.inner {
            Encoder::Zstd(writer) => zstd_table(writer.frames()),
            Encoder::Xz(writer) => xz_table(writer.sizes()),
            Encoder::Plain(_) => plain_table(self.written),
        }
    }

    /// Compress what is left, write the list of frames, and return the output with that list.
    pub fn finish(self) -> io::Result<(W, FrameTable)> {
        let (mut output, table) = match self.inner {
            Encoder::Zstd(writer) => {
                let (output, index) = writer.finish()?;
                (output, zstd_table(index.frames()))
            }
            Encoder::Xz(writer) => {
                let (output, sizes) = writer.finish_sized()?;
                (output, xz_table(&sizes))
            }
            Encoder::Plain(output) => (output, plain_table(self.written)),
        };
        output.flush()?;
        Ok((output, table))
    }
}

fn zstd_table(frames: &[FrameSizes]) -> FrameTable {
    let sizes = frames
        .iter()
        .map(|frame| (u64::from(frame.compressed), u64::from(frame.decompressed)));
    FrameTable::from_sizes(Filter::Zstd, 0, sizes)
}

fn xz_table(sizes: &[(u64, u64)]) -> FrameTable {
    FrameTable::from_sizes(Filter::Xz, xz::HEADER as u64, sizes.iter().copied())
}

fn plain_table(size: u64) -> FrameTable {
    FrameTable::from_sizes(Filter::None, 0, [(size, size)])
}

impl<W: Write> Write for FramedEncoder<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = match &mut self.inner {
            Encoder::Zstd(writer) => writer.write(bytes),
            Encoder::Xz(writer) => writer.write(bytes),
            Encoder::Plain(writer) => writer.write(bytes),
        }?;
        self.written += written as u64;
        Ok(written)
    }

    /// Flushes the output. It does not end a frame; see [`Self::cut`].
    fn flush(&mut self) -> io::Result<()> {
        match &mut self.inner {
            Encoder::Zstd(writer) => writer.flush(),
            Encoder::Xz(writer) => writer.flush(),
            Encoder::Plain(writer) => writer.flush(),
        }
    }
}

/// A reader that anyone can read from at any offset, one at a time.
struct Shared<R> {
    inner: Mutex<R>,
    len: u64,
}

impl<R> fmt::Debug for Shared<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Shared({} bytes)", self.len)
    }
}

impl<R: Read + Seek + Send> Source for Shared<R> {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.seek(SeekFrom::Start(offset))?;
        inner.read(buf)
    }

    fn len(&self) -> u64 {
        self.len
    }
}

/// Reads the uncompressed stream from anywhere. With a list of frames it decodes only those that it
/// touches. Without one it decodes from the start, as any reader does.
///
/// It holds a whole decoded frame, and the compressed one while it decodes that. Frames are 1 GiB at
/// most, and a few MiB unless the writer asked for more.
pub struct SeekableDecoder {
    source: Arc<dyn Source>,
    filter: Filter,
    position: u64,
    table: Option<FrameTable>,
    /// Decoded frames, the last used one last.
    recent: VecDeque<(usize, Vec<u8>)>,
    keep: usize,
    zstd: Option<ZstdDecoder>,
    /// Without a table: the stream from its start, and how much of it was read.
    sequential: Option<(codec::Decoder<Cursor>, u64)>,
    decoded: u64,
    /// Frames that don't decode read as zeros, and are listed here in order.
    healed: Option<Vec<Damage>>,
}

/// A part of the compressed stream that doesn't decode.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Damage {
    /// The number of the frame, from 0. `None` for a stream without a list of frames, and for damage to
    /// that list.
    pub frame: Option<usize>,
    /// Where it is in the compressed stream.
    pub compressed: Range<u64>,
    /// What it holds of the uncompressed stream. Without a list of frames this is empty, and nothing after
    /// it could be read.
    pub uncompressed: Range<u64>,
    /// What is wrong.
    pub cause: String,
}

impl SeekableDecoder {
    /// Read frames that don't decode as zeros, and list them. The list of frames at the end can be damaged
    /// too, and isn't used then.
    pub(crate) fn healing(
        source: impl Read + Seek + Send + 'static,
        filter: Filter,
        table: Option<FrameTable>,
    ) -> Result<Self> {
        let source = share(source)?;
        let mut damage = Vec::new();
        let table = match table {
            Some(table) => Some(table),
            None => FrameTable::at_end(&*source, filter).or_else(|error| {
                if !is_damage(&error) {
                    return Err(error);
                }
                damage.push(Damage {
                    frame: None,
                    compressed: source.len()..source.len(),
                    uncompressed: 0..0,
                    cause: error.to_string(),
                });
                Ok(None)
            })?,
        };
        if table.as_ref().is_some_and(|table| table.filter != filter) {
            return Err(Error::invalid_request(
                "the list of frames is of another kind of compression",
            ));
        }
        if table.is_none()
            && damage.is_empty()
            && filter == Filter::Zstd
            && ends_in_table(&*source)?
        {
            damage.push(Damage {
                frame: None,
                compressed: source.len()..source.len(),
                uncompressed: 0..0,
                cause: "the list of frames does not fit them".to_owned(),
            });
        }
        let mut decoder = Self::new(source, filter, table).keep(2);
        decoder.healed = Some(damage);
        Ok(decoder)
    }

    /// The size of the uncompressed stream, if that is known without decoding it.
    pub(crate) fn known_size(&self) -> Option<u64> {
        if self.filter == Filter::None {
            return Some(self.source.len());
        }
        self.table.as_ref().map(FrameTable::uncompressed_size)
    }

    pub(crate) fn compressed_size(&self) -> u64 {
        self.source.len()
    }

    pub(crate) fn take_damage(&mut self) -> Vec<Damage> {
        self.healed.take().unwrap_or_default()
    }

    /// The pieces of `range` that were damaged, as far as it was read.
    pub(crate) fn damaged_in(&self, range: Range<u64>) -> impl Iterator<Item = Range<u64>> {
        let damage = self.healed.as_deref().unwrap_or_default();
        let first = damage.partition_point(|bad| bad.uncompressed.end <= range.start);
        damage[first..]
            .iter()
            .take_while(move |bad| bad.uncompressed.start < range.end)
            .map(move |bad| {
                bad.uncompressed.start.max(range.start)..bad.uncompressed.end.min(range.end)
            })
    }

    /// Read `source`, with the list of frames at its end if it has one.
    pub fn open(source: impl Read + Seek + Send + 'static, filter: Filter) -> Result<Self> {
        let source = share(source)?;
        let table = FrameTable::at_end(&*source, filter)?;
        Ok(Self::new(source, filter, table))
    }

    /// Read `source` with a list of frames from elsewhere. The one in the stream, which can be
    /// damaged, is not looked at.
    pub fn with_table(
        source: impl Read + Seek + Send + 'static,
        table: FrameTable,
    ) -> Result<Self> {
        Ok(Self::new(share(source)?, table.filter, Some(table)))
    }

    fn new(source: Arc<dyn Source>, filter: Filter, table: Option<FrameTable>) -> Self {
        Self {
            source,
            filter,
            position: 0,
            table,
            recent: VecDeque::new(),
            keep: 1,
            zstd: None,
            sequential: None,
            decoded: 0,
            healed: None,
        }
    }

    /// Keep the last `frames` decoded frames, at least one, for reads that go back and forth.
    #[must_use]
    pub fn keep(mut self, frames: usize) -> Self {
        self.keep = frames.max(1);
        self
    }

    /// The list of frames, if there is one.
    pub fn table(&self) -> Option<&FrameTable> {
        self.table.as_ref()
    }

    /// How many frames were decoded so far.
    pub fn frames_decoded(&self) -> u64 {
        self.decoded
    }

    fn frame(&mut self, at: usize) -> io::Result<&[u8]> {
        if let Some(found) = self.recent.iter().position(|(frame, _)| *frame == at) {
            let recent = self.recent.remove(found).expect("just found");
            self.recent.push_back(recent);
        } else {
            crate::check_interrupt()?;
            let mut bytes = Vec::new();
            while self.recent.len() >= self.keep {
                // Its room is used again.
                bytes = self
                    .recent
                    .pop_front()
                    .map(|(_, bytes)| bytes)
                    .unwrap_or_default();
            }
            let frame = self.table.as_ref().expect("read by frames").frames[at];
            let size = frame.uncompressed_size as usize;
            let result = if self.filter == Filter::Zstd {
                if self.zstd.is_none() {
                    self.zstd = Some(ZstdDecoder::new()?);
                }
                let decoder = self.zstd.as_mut().expect("made above");
                decoder.decode_range(&*self.source, frame.compressed(), size, &mut bytes)
            } else {
                decode_xz(&*self.source, &frame, &mut bytes)
            };
            if let Err(error) = result {
                let Some(healed) = self.healed.as_mut().filter(|_| is_damage(&error)) else {
                    return Err(error);
                };
                bytes.clear();
                bytes.resize(size, 0);
                let after = healed.partition_point(|bad| bad.frame < Some(at));
                if healed.get(after).is_none_or(|bad| bad.frame != Some(at)) {
                    healed.insert(
                        after,
                        Damage {
                            frame: Some(at),
                            compressed: frame.compressed(),
                            uncompressed: frame.uncompressed(),
                            cause: error.to_string(),
                        },
                    );
                }
            }
            self.decoded += 1;
            self.recent.push_back((at, bytes));
        }
        Ok(&self.recent.back().expect("just put there").1)
    }

    fn read_sequential(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self
            .sequential
            .as_ref()
            .is_none_or(|(_, at)| *at > self.position)
        {
            let input = Cursor::whole(self.source.clone());
            let reader = self.filter.decoder(input).map_err(io::Error::other)?;
            self.sequential = Some((reader, 0));
        }
        let (reader, at) = self.sequential.as_mut().expect("made above");
        let skip = self.position - *at;
        *at += crate::copy(&mut reader.take(skip), &mut io::sink())?;
        if *at < self.position {
            return Ok(0);
        }
        let read = reader.read(buf)?;
        *at += read as u64;
        self.position += read as u64;
        Ok(read)
    }

    /// The size of the uncompressed stream. Without a list of frames this decodes all of it.
    pub fn size(&mut self) -> io::Result<u64> {
        if self.filter == Filter::None {
            return Ok(self.source.len());
        }
        if let Some(table) = &self.table {
            return Ok(table.uncompressed_size());
        }
        let position = self.position;
        self.position = u64::MAX;
        let end = self.read_sequential(&mut [0]);
        self.position = position;
        end?;
        Ok(self.sequential.as_ref().expect("just read").1)
    }
}

/// Whether a stream is bad, and not something around it.
fn is_damage(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
    ) || error.raw_os_error() == Some(libc::EIO)
}

fn share(mut source: impl Read + Seek + Send + 'static) -> Result<Arc<dyn Source>> {
    let len = source.seek(SeekFrom::End(0))?;
    Ok(Arc::new(Shared {
        inner: Mutex::new(source),
        len,
    }))
}

impl fmt::Debug for SeekableDecoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SeekableDecoder")
            .field("filter", &self.filter)
            .field("position", &self.position)
            .field(
                "frames",
                &self.table.as_ref().map(|table| table.frames.len()),
            )
            .finish_non_exhaustive()
    }
}

impl Read for SeekableDecoder {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.filter == Filter::None {
            let room = self.source.len().saturating_sub(self.position);
            let want = buf.len().min(usize::try_from(room).unwrap_or(usize::MAX));
            let read = self.source.read_at(&mut buf[..want], self.position)?;
            self.position += read as u64;
            return Ok(read);
        }
        let Some(table) = &self.table else {
            return self.read_sequential(buf);
        };
        if self.position >= table.uncompressed_size() {
            return Ok(0);
        }
        let at = table.holding(self.position..self.position + 1).start;
        let offset = (self.position - table.frames[at].uncompressed_offset) as usize;
        let bytes = &self.frame(at)?[offset..];
        let read = bytes.len().min(buf.len());
        buf[..read].copy_from_slice(&bytes[..read]);
        self.position += read as u64;
        Ok(read)
    }
}

impl Seek for SeekableDecoder {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let target = match to {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
            SeekFrom::End(delta) => self.size()?.checked_add_signed(delta),
        };
        self.position = target
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        Ok(self.position)
    }
}

/// Decode one block of an xz stream, with the check that its header names.
pub(crate) fn decode_xz(
    source: &dyn Source,
    frame: &FrameRecord,
    bytes: &mut Vec<u8>,
) -> io::Result<()> {
    let corrupt = |what: String| io::Error::new(io::ErrorKind::InvalidData, Error::corrupt(what));
    let mut stream = [0; xz::HEADER];
    read_at_most(source, &mut stream, 0)?;
    let mut packed = vec![0; xz::HEADER + frame.compressed_size as usize];
    // A damaged header says nothing. This one is what xc writes.
    let intact = stream.starts_with(b"\xfd7zXZ\0")
        && crc32fast::hash(&stream[6..8]).to_le_bytes() == stream[8..];
    packed[..xz::HEADER].copy_from_slice(if intact { &stream } else { &xz::STREAM_HEADER });
    let block = &mut packed[xz::HEADER..];
    if read_at_most(source, block, frame.compressed_offset)? < block.len() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the archive ends inside an xz block",
        ));
    }
    let size = frame.uncompressed_size as usize;
    let mut decoder = xz2::stream::Stream::new_stream_decoder(crate::limits::DECODER_MEMORY, 0)?;
    bytes.clear();
    // One byte more, to notice a block that has more than it should.
    bytes.reserve(size + 1);
    // The decoder stops after the block, where the index of the stream would be. It has compared the
    // checksum by then, which is the last thing in the block.
    while (decoder.total_in() as usize) < packed.len() && bytes.len() <= size {
        crate::check_interrupt()?;
        let before = (decoder.total_in(), decoder.total_out());
        let read = before.0 as usize;
        let piece = packed.len().min(read + (1 << 20));
        decoder
            .process_vec(&packed[read..piece], bytes, xz2::stream::Action::Run)
            .map_err(|error| corrupt(format!("an xz block does not decode: {error}")))?;
        if before == (decoder.total_in(), decoder.total_out()) {
            break;
        }
    }
    if bytes.len() != size || decoder.total_in() != packed.len() as u64 {
        return Err(corrupt(
            "an xz block is not the size that its index says".into(),
        ));
    }
    Ok(())
}
