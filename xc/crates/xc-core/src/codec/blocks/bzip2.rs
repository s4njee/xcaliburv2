//! One bzip2 stream from blocks that are compressed on their own, each as a stream of one block.
//! Blocks don't end at whole bytes, so joining them shifts their bits.

use super::{Block, Check, Format, Pack, Packed};
use bzip2::{Action, Compress, Compression, Status};
use std::io;
use std::ops::Range;

pub(super) const BLOCK_MAGIC: u64 = 0x3141_5926_5359;
pub(super) const END_MAGIC: u64 = 0x1772_4538_5090;

/// What fits in one of bzip2's blocks, less a few bytes that it keeps free.
fn room(level: u32) -> usize {
    level as usize * 100_000 - 32
}

/// Input for one thread: several of bzip2's blocks, because runs of a byte shrink before they are
/// counted, and the last one is not full then.
pub(super) fn block(level: u32) -> usize {
    4 * room(level)
}

pub(super) struct Bzip2 {
    level: u32,
    checksum: u32,
    /// Bits that don't fill a byte yet, from the top.
    rest: u8,
    used: u32,
}

impl Bzip2 {
    pub(super) fn new(level: u32) -> Self {
        Self {
            level,
            checksum: 0,
            rest: 0,
            used: 0,
        }
    }

    /// The first `bits` bits of `bytes`, after what is there. The unused bits are 0.
    fn append(&mut self, mut bytes: Vec<u8>, bits: usize) -> Vec<u8> {
        if self.used > 0 {
            let mut carry = self.rest;
            for byte in &mut bytes {
                let whole = *byte;
                *byte = carry | whole >> self.used;
                carry = whole << (8 - self.used);
            }
            bytes.push(carry);
        }
        let bits = bits + self.used as usize;
        self.used = (bits % 8) as u32;
        bytes.truncate(bits.div_ceil(8));
        self.rest = if self.used > 0 {
            bytes.pop().expect("it has bits")
        } else {
            0
        };
        bytes
    }
}

impl Format for Bzip2 {
    fn begin(&mut self) -> Vec<u8> {
        format!("BZh{}", self.level).into_bytes()
    }

    fn join(&mut self, packed: Packed) -> io::Result<Vec<u8>> {
        // Its stream starts with four bytes, and ends with a mark, the checksum and up to seven
        // bits to fill the last byte.
        let bytes = packed.bytes;
        let checksum = number(&bytes, 80, 32) as u32;
        let end = (0..8)
            .filter_map(|fill| (bytes.len() * 8).checked_sub(fill + 80))
            .find(|&at| {
                at >= 112
                    && number(&bytes, at, 48) == END_MAGIC
                    && number(&bytes, at + 48, 32) as u32 == checksum
            })
            .filter(|_| number(&bytes, 32, 48) == BLOCK_MAGIC)
            .ok_or_else(|| io::Error::other("bzip2 made more than one block"))?;
        self.checksum = self.checksum.rotate_left(1) ^ checksum;
        let bits = end - 32;
        let mut block = bytes[4..end.div_ceil(8)].to_vec();
        if bits % 8 > 0
            && let Some(last) = block.last_mut()
        {
            *last &= 0xff << (8 - bits % 8);
        }
        Ok(self.append(block, bits))
    }

    fn end(&mut self) -> io::Result<Vec<u8>> {
        let mut bytes = END_MAGIC.to_be_bytes()[2..].to_vec();
        bytes.extend(self.checksum.to_be_bytes());
        let mut bytes = self.append(bytes, 80);
        if self.used > 0 {
            bytes.push(self.rest);
        }
        Ok(bytes)
    }
}

/// The block in these bits of `bytes` as a stream of its own.
pub(super) fn alone(bytes: &[u8], bits: Range<usize>) -> io::Result<Vec<u8>> {
    // The level only says how large blocks can be.
    let mut stream = Bzip2::new(9);
    stream.checksum = number(bytes, bits.start + 48, 32) as u32;
    let mut whole = stream.begin();
    let mut block: Vec<u8> = (bits.clone().step_by(8))
        .map(|at| number(bytes, at, 8) as u8)
        .collect();
    let bits = bits.len();
    if !bits.is_multiple_of(8)
        && let Some(last) = block.last_mut()
    {
        *last &= 0xff << (8 - bits % 8);
    }
    whole.extend(stream.append(block, bits));
    whole.extend(stream.end()?);
    Ok(whole)
}

/// `count` bits of `bytes`, at most 56, from bit `at`.
pub(super) fn number(bytes: &[u8], at: usize, count: usize) -> u64 {
    let mut value = 0u64;
    for index in 0..8 {
        value = value << 8 | u64::from(bytes.get(at / 8 + index).copied().unwrap_or(0));
    }
    value << (at % 8) >> (64 - count)
}

/// How much of `data` is sure to fit in one block. bzip2 writes four equal bytes, and up to 251 more
/// of them, as five.
fn fitting(data: &[u8], limit: usize) -> usize {
    if data.len() + data.len() / 4 < limit {
        return data.len();
    }
    let (mut size, mut run, mut last) = (0, 0, None);
    for (at, &byte) in data.iter().enumerate() {
        if last == Some(byte) && run < 255 {
            run += 1;
        } else {
            (last, run) = (Some(byte), 1);
        }
        size += match run {
            1..=3 => 1,
            4 => 2,
            _ => 0,
        };
        if size > limit {
            return at;
        }
    }
    data.len()
}

pub(super) fn pack(level: u32) -> Pack {
    Box::new(move |block: Block, check: Check<'_>| {
        let mut data = &block.data[..];
        let mut packed = Vec::with_capacity(1);
        while !data.is_empty() {
            check()?;
            let (piece, rest) = data.split_at(fitting(data, room(level)));
            data = rest;
            let mut bzip2 = Compress::new(Compression::new(level), 0);
            let mut bytes = Vec::with_capacity(piece.len() / 2 + 1024);
            loop {
                let read = bzip2.total_in() as usize;
                let status = bzip2
                    .compress_vec(&piece[read..], &mut bytes, Action::Finish)
                    .map_err(io::Error::other)?;
                if status == Status::StreamEnd {
                    break;
                }
                bytes.reserve(bytes.capacity() / 2);
            }
            packed.push(Packed {
                bytes,
                input: piece.len(),
                check: 0,
            });
        }
        Ok(packed)
    })
}
