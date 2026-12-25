//! gzip, bzip2, xz and bzip3 on several threads. The input is cut into blocks, each is compressed on
//! its own, and they are joined into one ordinary stream. The output depends on the level and the
//! block size, never on the number of threads.

use super::Filter;
use super::ordered::{Check, Ordered, Work};
use crate::resources;
use std::io::{self, Write};

mod bzip2;
#[cfg(feature = "experimental-bzip3")]
mod bzip3;
mod gzip;
mod lz4;
pub(crate) mod unbzip2;
pub(crate) mod xz;

/// Input for one thread.
pub(super) struct Block {
    data: Vec<u8>,
    /// The level, for formats whose blocks can each have their own.
    level: u32,
    /// The end of the block before, for formats that can refer to it.
    before: Vec<u8>,
    last: bool,
}

/// A compressed block. What `check` holds is up to the format.
pub(super) struct Packed {
    bytes: Vec<u8>,
    input: usize,
    check: u64,
}

type Pack = Work<Block, Vec<Packed>>;

/// How blocks become a stream. The calls come in the order of the stream, from one thread.
trait Format: Send {
    fn begin(&mut self) -> Vec<u8>;
    /// `packed`, as it goes into the stream.
    fn join(&mut self, packed: Packed) -> io::Result<Vec<u8>>;
    fn end(&mut self) -> io::Result<Vec<u8>>;
    /// How much of a block the next one can refer to.
    fn history(&self) -> usize {
        0
    }
    /// Whether an empty input still has a block.
    fn needs_block(&self) -> bool {
        false
    }
}

/// How large blocks are, and on how many threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cut {
    block: usize,
    threads: usize,
}

pub(crate) struct Writer<W> {
    output: W,
    level: u32,
    /// For each block, how much it added to the output, and the size of its input.
    sizes: Vec<(u64, u64)>,
    format: Box<dyn Format>,
    block: usize,
    input: Vec<u8>,
    before: Vec<u8>,
    begun: bool,
    work: Ordered<Block, Vec<Packed>>,
}

fn gzip_cut() -> Cut {
    Cut {
        block: gzip::BLOCK,
        threads: resources::threads_for(1 << 20, 0),
    }
}

fn lz4_cut() -> Cut {
    Cut {
        block: lz4::BLOCK,
        threads: resources::threads_for(3 * lz4::BLOCK as u64, 0),
    }
}

fn bzip2_cut(level: u32) -> Cut {
    Cut {
        block: bzip2::block(level),
        threads: resources::threads_for(20 << 20, 0),
    }
}

#[cfg(feature = "experimental-bzip3")]
fn bzip3_cut(block: usize) -> Cut {
    Cut {
        block,
        threads: super::bzip3::threads(block),
    }
}

/// The size of a block of an archive, and how many threads work on them.
pub(crate) fn shape(filter: Filter, level: Option<u32>) -> (usize, usize) {
    let cut = match filter {
        Filter::Gzip => gzip_cut(),
        Filter::Lz4 => lz4_cut(),
        Filter::Bzip2 => bzip2_cut(level.unwrap_or(6).max(1)),
        Filter::Xz => xz::cut(level.unwrap_or(6)),
        #[cfg(feature = "experimental-bzip3")]
        Filter::Bzip3 => bzip3_cut((level.unwrap_or(16) as usize) << 20),
        #[cfg(not(feature = "experimental-bzip3"))]
        Filter::Bzip3 => return (1 << 20, 1),
        Filter::Zstd => {
            let plan = resources::zstd_plan(level.unwrap_or(3));
            return (plan.frame_size, plan.threads);
        }
        Filter::None => return (1 << 20, 1),
    };
    (cut.block, cut.threads)
}

/// Like [`shape`] for zstd and xz, with blocks of `size` bytes if given, whatever memory they need.
pub(crate) fn framed(filter: Filter, level: Option<u32>, size: Option<usize>) -> (usize, usize) {
    let Some(size) = size else {
        return shape(filter, level);
    };
    let threads = match filter {
        Filter::Zstd => {
            let limits = resources::Resources {
                frames: resources::Frames::Size(size),
                ..resources::get()
            };
            let plan = resources::plan(level.unwrap_or(3), limits, resources::detect());
            // With frames of this size not even one thread fits.
            if plan.frame_size < size {
                1
            } else {
                plan.threads
            }
        }
        Filter::Xz => xz::threads(level.unwrap_or(6), size),
        _ => 1,
    };
    (size, threads)
}

impl<W: Write> Writer<W> {
    pub(super) fn gzip(output: W, level: u32) -> Self {
        Self::new(output, gzip::Gzip::new(level), gzip_cut(), move || {
            Ok(gzip::pack(level))
        })
    }

    pub(super) fn lz4(output: W) -> Self {
        Self::new(output, lz4::Lz4, lz4_cut(), || Ok(lz4::pack()))
    }

    pub(super) fn bzip2(output: W, level: u32) -> Self {
        Self::new(
            output,
            bzip2::Bzip2::new(level),
            bzip2_cut(level),
            move || Ok(bzip2::pack(level)),
        )
    }

    pub(super) fn xz(output: W, level: u32) -> Self {
        let mut writer = Self::new(output, xz::Xz::default(), xz::cut(level), move || {
            Ok(xz::pack())
        });
        writer.level = level;
        writer
    }

    /// Bare LZMA2, as 7z archives have it.
    #[cfg(feature = "libarchive")]
    pub(crate) fn lzma2(output: W, level: u32) -> Self {
        let mut writer = Self::new(output, xz::Lzma2, xz::cut(level), || Ok(xz::pack()));
        writer.level = level;
        writer
    }

    /// An xz stream whose blocks have `size` bytes of input, or the level's usual size.
    pub(crate) fn xz_blocks(output: W, level: u32, size: Option<usize>, threads: usize) -> Self {
        let mut writer = Self::xz(output, level).at_most(Some(threads));
        writer.block = size.unwrap_or(writer.block);
        writer
    }

    /// The level of the blocks that start from now on, and of the one that is filling.
    pub(crate) fn set_level(&mut self, level: u32) {
        self.level = level;
    }

    /// End the block that is filling, unless it is empty.
    pub(crate) fn end_block(&mut self) -> io::Result<()> {
        if self.input.is_empty() {
            return Ok(());
        }
        self.cut(false)
    }

    /// How much each block so far added to the output, and the size of its input.
    pub(crate) fn sizes(&self) -> &[(u64, u64)] {
        &self.sizes
    }

    #[cfg(feature = "experimental-bzip3")]
    pub(super) fn bzip3(output: W, block_mib: u32) -> Self {
        let block = (block_mib as usize) << 20;
        Self::new(
            output,
            bzip3::Bzip3::new(block),
            bzip3_cut(block),
            move || bzip3::pack(block),
        )
    }

    fn new(
        output: W,
        format: impl Format + 'static,
        cut: Cut,
        pack: impl Fn() -> io::Result<Pack> + Send + 'static,
    ) -> Self {
        Self {
            output,
            level: 0,
            sizes: Vec::new(),
            format: Box::new(format),
            block: cut.block,
            input: Vec::new(),
            before: Vec::new(),
            begun: false,
            work: Ordered::new(cut.threads, pack),
        }
    }

    /// Use at most `threads`, if given.
    pub(super) fn at_most(mut self, threads: Option<usize>) -> Self {
        if let Some(threads) = threads {
            self.work.limit_threads(threads);
        }
        self
    }

    fn put(&mut self, blocks: Vec<Packed>) -> io::Result<()> {
        for packed in blocks {
            let input = packed.input as u64;
            let bytes = self.format.join(packed)?;
            self.output.write_all(&bytes)?;
            self.sizes.push((bytes.len() as u64, input));
        }
        Ok(())
    }

    fn cut(&mut self, last: bool) -> io::Result<()> {
        if !self.begun {
            self.begun = true;
            let bytes = self.format.begin();
            self.output.write_all(&bytes)?;
        }
        let data = std::mem::take(&mut self.input);
        let history = data.len().saturating_sub(self.format.history());
        let next = data[history..].to_vec();
        let block = Block {
            before: std::mem::replace(&mut self.before, next),
            data,
            level: self.level,
            last,
        };
        while self.work.is_full()
            && let Some(blocks) = self.work.next()?
        {
            self.put(blocks)?;
        }
        self.work.give(block, last)?;
        while let Some(blocks) = self.work.ready() {
            self.put(blocks?)?;
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> io::Result<W> {
        self.finish_sized().map(|(output, _)| output)
    }

    /// Finish, and return the sizes of all blocks too.
    pub(crate) fn finish_sized(mut self) -> io::Result<(W, Vec<(u64, u64)>)> {
        // A full block waits for more, so only an empty input has nothing left here.
        if !self.input.is_empty() || self.format.needs_block() {
            self.cut(true)?;
        } else if !self.begun {
            let bytes = self.format.begin();
            self.output.write_all(&bytes)?;
        }
        while let Some(blocks) = self.work.next()? {
            self.put(blocks)?;
        }
        let bytes = self.format.end()?;
        self.output.write_all(&bytes)?;
        Ok((self.output, self.sizes))
    }
}

impl<W: Write> Write for Writer<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // A full block waits for more, so that the last one is known.
        if self.input.len() == self.block && !bytes.is_empty() {
            self.cut(false)?;
        }
        if self.input.capacity() == 0 {
            // Large blocks get their room as they fill: most input is small.
            self.input.reserve(self.block.min(1 << 20));
        }
        let taken = bytes.len().min(self.block - self.input.len());
        self.input.extend_from_slice(&bytes[..taken]);
        Ok(taken)
    }

    /// Flushes what is written so far; it does not end a block early.
    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::super::Filter;
    use super::*;
    use std::io::Read;

    fn sample(len: usize) -> Vec<u8> {
        let words = ["alpha ", "beta ", "gamma ", "delta\n", "aaaa", "zeta "];
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut out = Vec::with_capacity(len + 8);
        while out.len() < len {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            out.extend_from_slice(words[(state % words.len() as u64) as usize].as_bytes());
            out.push(state as u8);
        }
        out.truncate(len);
        out
    }

    fn writer(filter: Filter, cut: Cut) -> Writer<Vec<u8>> {
        let mut writer = match filter {
            Filter::Gzip => Writer::gzip(Vec::new(), 6),
            Filter::Bzip2 => Writer::bzip2(Vec::new(), 1),
            Filter::Lz4 => Writer::lz4(Vec::new()),
            Filter::Xz => Writer::xz(Vec::new(), 1),
            #[cfg(feature = "experimental-bzip3")]
            Filter::Bzip3 => Writer::bzip3(Vec::new(), 1),
            _ => unreachable!(),
        };
        writer.block = cut.block;
        writer.work.limit_threads(cut.threads);
        writer
    }

    fn filters() -> Vec<Filter> {
        let mut filters = vec![Filter::Gzip, Filter::Bzip2, Filter::Xz, Filter::Lz4];
        if cfg!(feature = "experimental-bzip3") {
            filters.push(Filter::Bzip3);
        }
        filters
    }

    #[test]
    fn blocks_make_one_stream_that_every_reader_takes() {
        let input = sample(700_001);
        for filter in filters() {
            // Lengths around the ends of blocks, and an input that fits in one.
            for len in [0, 1, 3, 65_536, 65_537, 131_072, input.len()] {
                let input = &input[..len];
                let mut first: Option<Vec<u8>> = None;
                for (threads, pieces) in [(1, 7_000), (2, 65_536), (8, 1 << 20)] {
                    let block = 65_536;
                    let mut writer = writer(filter, Cut { block, threads });
                    for piece in input.chunks(pieces) {
                        writer.write_all(piece).unwrap();
                    }
                    let stream = writer.finish().unwrap();
                    let first = first.get_or_insert_with(|| stream.clone());
                    assert!(*first == stream, "{filter:?} {len} on {threads} threads");
                }
                let stream = first.unwrap();
                assert_eq!(Filter::detect(&stream), filter);
                // One stream, for readers that stop after the first.
                let single: Box<dyn Read> = match filter {
                    Filter::Gzip => Box::new(flate2::read::GzDecoder::new(&stream[..])),
                    Filter::Bzip2 => Box::new(::bzip2::read::BzDecoder::new(&stream[..])),
                    Filter::Xz => Box::new(xz2::read::XzDecoder::new(&stream[..])),
                    _ => filter.reader(&stream[..]).unwrap(),
                };
                for mut reader in [single, filter.reader(&stream[..]).unwrap()] {
                    let mut decoded = Vec::new();
                    reader.read_to_end(&mut decoded).unwrap();
                    assert!(decoded == input, "{filter:?} {len}");
                }
            }
        }
    }

    #[test]
    fn runs_that_grow_in_bzip2_are_cut_again() {
        // Four equal bytes take five, so this doesn't fit in one block.
        let input: Vec<u8> = (0..300_000u32).map(|n| (n / 4 % 251) as u8).collect();
        for level in [1, 2] {
            let mut writer = Writer::bzip2(Vec::new(), level);
            writer.write_all(&input).unwrap();
            let stream = writer.finish().unwrap();
            let mut decoded = Vec::new();
            ::bzip2::read::BzDecoder::new(&stream[..])
                .read_to_end(&mut decoded)
                .unwrap();
            assert!(decoded == input);
        }
    }

    #[test]
    fn blocks_lose_little() {
        let input = sample(3_000_000);
        let mut stock = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
        stock.write_all(&input).unwrap();
        let mut writer = Writer::gzip(Vec::new(), 6);
        writer.write_all(&input).unwrap();
        let (stock, ours) = (
            stock.finish().unwrap().len(),
            writer.finish().unwrap().len(),
        );
        assert!(ours < stock + stock / 200, "{ours} {stock}");
    }
}
