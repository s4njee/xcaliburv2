//! Reading a bzip2 file block by block, on several threads, and noting where each block is.
//!
//! bzip2 has no list of its blocks, and they start at any bit. Each starts with the same 48 bits,
//! which don't happen anywhere else in practice. When they do, or when the file is not just whole
//! streams, reading fails, and the caller reads the file the ordinary way.

use super::super::ordered::Ordered;
use super::bzip2::{BLOCK_MAGIC, END_MAGIC, alone, number};
use crate::Error;
use crate::browse::source::{Source, read_at_most};
use crate::progress::Progress;
use crate::resources;
use std::collections::VecDeque;
use std::io::{self, Read};
use std::ops::Range;
use std::sync::Arc;

/// Runs of 259 equal bytes take five, and a block holds 900,000.
const LARGEST: usize = 48 << 20;
/// More than a block can take in the file.
const LONGEST: usize = 4 << 20;

fn corrupt(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, Error::corrupt(what.to_owned()))
}

/// A block, or what is between the last block of a stream and the first of the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Piece {
    /// The bit after it.
    pub end: u64,
    /// How much it holds.
    pub size: u64,
}

/// Decode the block in these bits of `source`.
pub(crate) fn decode(
    source: &dyn Source,
    bits: Range<u64>,
    size: usize,
    decoded: &mut Vec<u8>,
) -> io::Result<()> {
    decoded.clear();
    if size == 0 {
        return Ok(());
    }
    let first = bits.start / 8;
    let mut bytes = vec![0; (bits.end.div_ceil(8) - first) as usize];
    if read_at_most(source, &mut bytes, first)? < bytes.len() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let skip = (bits.start % 8) as usize;
    unpack(
        &bytes,
        skip..skip + (bits.end - bits.start) as usize,
        decoded,
    )?;
    if decoded.len() != size {
        return Err(corrupt("a bzip2 block has another size than before"));
    }
    Ok(())
}

fn unpack(bytes: &[u8], bits: Range<usize>, decoded: &mut Vec<u8>) -> io::Result<()> {
    let stream = alone(bytes, bits)?;
    ::bzip2::read::BzDecoder::new(&stream[..])
        .take(LARGEST as u64)
        .read_to_end(decoded)
        .map_err(|error| corrupt(&format!("a bzip2 block does not decode: {error}")))?;
    Ok(())
}

/// The decoded file, from its start.
pub(crate) struct Blocks {
    source: Arc<dyn Source>,
    progress: Progress,
    /// A part of the file, and where it is.
    bytes: Vec<u8>,
    base: u64,
    /// Where the next block or end of a stream is, in bits.
    at: u64,
    /// The checksum of the blocks of this stream.
    checksum: u32,
    ended: bool,
    work: Ordered<(Vec<u8>, Range<usize>), Vec<u8>>,
    /// The ends of the blocks at work and of gaps, which hold nothing.
    pending: VecDeque<(u64, bool)>,
    pieces: Vec<Piece>,
    current: Vec<u8>,
    read: usize,
}

impl Blocks {
    pub(crate) fn new(source: Arc<dyn Source>, progress: Progress) -> io::Result<Self> {
        let mut blocks = Self {
            source,
            progress,
            bytes: Vec::new(),
            base: 0,
            at: 0,
            checksum: 0,
            ended: false,
            work: Ordered::new(resources::threads_for(8 << 20, 8 << 20), || {
                Ok(Box::new(|(bytes, bits): (Vec<u8>, Range<usize>), check| {
                    check()?;
                    let mut decoded = Vec::new();
                    unpack(&bytes, bits, &mut decoded)?;
                    Ok(decoded)
                }))
            }),
            pending: VecDeque::new(),
            pieces: Vec::new(),
            current: Vec::new(),
            read: 0,
        };
        blocks.header(0)?;
        Ok(blocks)
    }

    /// The blocks, and the gaps between streams, which follow each other from bit 32 on. None until
    /// everything is read.
    pub(crate) fn pieces(&self) -> Option<&[Piece]> {
        (self.ended && self.pending.is_empty()).then_some(&self.pieces)
    }

    /// Have the bytes from the one with bit `from` up to byte `to`, or up to the end of the file.
    fn fill(&mut self, from: u64, to: u64) -> io::Result<()> {
        let have = self.base + self.bytes.len() as u64;
        if have >= to || have == self.source.len() {
            return Ok(());
        }
        let drop = ((from / 8 - self.base) as usize).min(self.bytes.len());
        self.bytes.drain(..drop);
        self.base += drop as u64;
        let old = self.bytes.len();
        let more = (to.min(self.source.len()) - have).max(1 << 20);
        self.bytes.resize(old + more as usize, 0);
        let n = read_at_most(&*self.source, &mut self.bytes[old..], have)?;
        self.bytes.truncate(old + n);
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }

    /// `count` bits from bit `at`, where the file has that many.
    fn bits(&mut self, at: u64, count: usize) -> io::Result<u64> {
        let end = (at + count as u64).div_ceil(8);
        self.fill(at, end)?;
        if end > self.base + self.bytes.len() as u64 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(number(&self.bytes, (at - self.base * 8) as usize, count))
    }

    fn header(&mut self, at: u64) -> io::Result<()> {
        let header = self.bits(at, 32)?;
        if !(0x425a_6831..=0x425a_6839).contains(&header) {
            return Err(corrupt("no bzip2 stream follows"));
        }
        self.at = at + 32;
        self.checksum = 0;
        Ok(())
    }

    /// Find the next block and set a thread to it, or go to the end of the file.
    fn find(&mut self) -> io::Result<()> {
        self.progress.external_input(self.at / 8);
        let magic = self.bits(self.at, 48)?;
        let check = self.bits(self.at + 48, 32)? as u32;
        if magic == END_MAGIC {
            if check != self.checksum {
                return Err(corrupt("the checksum of a bzip2 stream is wrong"));
            }
            let end = (self.at + 80).div_ceil(8);
            if end == self.source.len() {
                self.at = end * 8;
                self.ended = true;
            } else {
                self.header(end * 8)?;
            }
            self.pending.push_back((self.at, false));
            return Ok(());
        }
        if magic != BLOCK_MAGIC {
            return Err(corrupt("a bzip2 block does not end where another starts"));
        }
        self.checksum = self.checksum.rotate_left(1) ^ check;
        self.fill(self.at, self.at / 8 + LONGEST as u64)?;
        let start = (self.at - self.base * 8) as usize;
        let end = next_magic(&self.bytes, start + 80)
            .ok_or_else(|| corrupt("a bzip2 block has no end"))?;
        let first = start / 8;
        let bytes = self.bytes[first..end.div_ceil(8)].to_vec();
        self.work
            .give((bytes, start - first * 8..end - first * 8), false)?;
        self.at = self.base * 8 + end as u64;
        self.pending.push_back((self.at, true));
        Ok(())
    }
}

impl Read for Blocks {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.read == self.current.len() {
            crate::check_interrupt()?;
            while !self.ended && !self.work.is_full() {
                self.find()?;
            }
            let Some((end, is_block)) = self.pending.pop_front() else {
                return Ok(0);
            };
            self.read = 0;
            self.current = if is_block {
                (self.work.next()?).ok_or_else(|| io::Error::other("a bzip2 block is missing"))?
            } else {
                Vec::new()
            };
            self.pieces.push(Piece {
                end,
                size: self.current.len() as u64,
            });
        }
        let n = buf.len().min(self.current.len() - self.read);
        buf[..n].copy_from_slice(&self.current[self.read..self.read + n]);
        self.read += n;
        Ok(n)
    }
}

/// The first bit at or after `from` where a block or the end of a stream starts.
fn next_magic(bytes: &[u8], from: usize) -> Option<usize> {
    // The third byte of a magic number, however its bits are shifted, is all its own.
    const POSSIBLE: [bool; 256] = {
        let mut possible = [false; 256];
        let mut shift = 0;
        while shift < 8 {
            possible[(BLOCK_MAGIC >> (24 + shift) & 0xff) as usize] = true;
            possible[(END_MAGIC >> (24 + shift) & 0xff) as usize] = true;
            shift += 1;
        }
        possible
    };
    for byte in from / 8..bytes.len().saturating_sub(5) {
        // For a start at bit `shift` of this byte, byte 2 after it has bits 16-shift..24-shift.
        if !POSSIBLE[bytes[byte + 2] as usize] {
            continue;
        }
        for shift in 0..8 {
            let at = byte * 8 + shift;
            if at >= from
                && at + 48 <= bytes.len() * 8
                && matches!(number(bytes, at, 48), BLOCK_MAGIC | END_MAGIC)
            {
                return Some(at);
            }
        }
    }
    None
}
