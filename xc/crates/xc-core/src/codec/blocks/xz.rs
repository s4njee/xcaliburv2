//! One xz stream of many blocks, as `xz -T` makes. liblzma compresses each as a stream of one block,
//! and the index of all of them is written here. liblzma's own threads can't be stopped in the
//! middle of a block, which can take a minute.

use super::{Block, Check, Cut, Format, Pack, Packed};
use crate::resources;
use std::io;
use xz2::stream::{Action, Check as Checksum, Status, Stream};

/// The stream's flags: a CRC64 for each block.
const FLAGS: [u8; 2] = [0, 4];
pub(crate) const HEADER: usize = 12;
/// What every stream that is made here starts with.
pub(crate) const STREAM_HEADER: [u8; HEADER] = *b"\xfd7zXZ\0\0\x04\xe6\xd6\xb4\x46";
pub(crate) const FOOTER: usize = 12;

/// Blocks of three times the dictionary, as `xz -T` cuts them, unless the memory is short.
pub(super) fn cut(level: u32) -> Cut {
    let dictionary = dictionary(level);
    // SAFETY: it only computes a number.
    let encoder = unsafe { lzma_sys::lzma_easy_encoder_memusage(level) };
    let mut block = (3 * dictionary).max(1 << 20);
    while block > 1 << 20 && !resources::fits(needs(encoder, block).0 + needs(encoder, block).1) {
        block /= 2;
    }
    let (thread, shared) = needs(encoder, block);
    Cut {
        block,
        threads: resources::threads_for(thread, shared),
    }
}

/// How far back a level looks for repetitions.
pub(crate) fn dictionary(level: u32) -> usize {
    match level {
        0 => 256 << 10,
        1 => 1 << 20,
        2 => 2 << 20,
        3 | 4 => 4 << 20,
        5 | 6 => 8 << 20,
        7 => 16 << 20,
        8 => 32 << 20,
        _ => 64 << 20,
    }
}

/// The memory of a thread, and of all of them together. A thread has the input and output of its
/// block. Two more blocks wait, and one fills.
fn needs(encoder: u64, block: usize) -> (u64, u64) {
    (encoder + 2 * block as u64, 3 * block as u64)
}

/// How many threads fit the budget with blocks of `block` bytes.
pub(super) fn threads(level: u32, block: usize) -> usize {
    // SAFETY: it only computes a number.
    let encoder = unsafe { lzma_sys::lzma_easy_encoder_memusage(level) };
    let (thread, shared) = needs(encoder, block);
    resources::threads_for(thread, shared)
}

#[derive(Default)]
pub(super) struct Xz {
    /// For each block, its size without padding, and that of its input.
    records: Vec<(u64, u64)>,
}

impl Format for Xz {
    fn begin(&mut self) -> Vec<u8> {
        STREAM_HEADER.to_vec()
    }

    fn join(&mut self, packed: Packed) -> io::Result<Vec<u8>> {
        self.records.push((packed.check, packed.input as u64));
        Ok(packed.bytes)
    }

    fn end(&mut self) -> io::Result<Vec<u8>> {
        let mut index = vec![0];
        put(&mut index, self.records.len() as u64);
        for &(size, input) in &self.records {
            put(&mut index, size);
            put(&mut index, input);
        }
        index.resize(index.len().next_multiple_of(4), 0);
        index.extend(crc32fast::hash(&index).to_le_bytes());

        let size = u32::try_from(index.len() / 4 - 1)
            .map_err(|_| io::Error::other("too many blocks for an xz stream"))?;
        let mut footer = size.to_le_bytes().to_vec();
        footer.extend(FLAGS);
        index.extend(crc32fast::hash(&footer).to_le_bytes());
        index.extend(footer);
        index.extend(b"YZ");
        Ok(index)
    }
}

/// The LZMA2 data of the blocks as one stream, without xz around it, as in 7z.
#[cfg(feature = "libarchive")]
pub(super) struct Lzma2;

#[cfg(feature = "libarchive")]
impl Format for Lzma2 {
    fn begin(&mut self) -> Vec<u8> {
        Vec::new()
    }

    fn join(&mut self, packed: Packed) -> io::Result<Vec<u8>> {
        let mut bytes = packed.bytes;
        // The header says its size in units of four bytes, and a CRC64 is at the end. The data
        // starts with a reset of the dictionary, and its last byte says that no more comes.
        let start = bytes.first().map_or(0, |&size| (size as usize + 1) * 4);
        let end = (packed.check as usize).checked_sub(8 + 1);
        match end.filter(|&end| start < end && bytes.get(end) == Some(&0)) {
            Some(end) => {
                bytes.truncate(end);
                bytes.drain(..start);
                Ok(bytes)
            }
            None => Err(io::Error::other("an xz block without LZMA2 data")),
        }
    }

    fn end(&mut self) -> io::Result<Vec<u8>> {
        Ok(vec![0])
    }
}

/// xz's numbers: seven bits a byte, the lowest first.
fn put(bytes: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

pub(crate) fn take(bytes: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..63).step_by(7) {
        let (&byte, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// The block of a stream that has one, and its size without padding.
fn block_of(stream: &[u8]) -> Option<(&[u8], u64)> {
    let footer = stream.len().checked_sub(FOOTER)?;
    let size = u32::from_le_bytes(stream[footer + 4..footer + 8].try_into().ok()?);
    let index = footer.checked_sub((size as usize + 1) * 4)?;
    let block = stream.get(HEADER..index)?;
    let mut records = stream[index..footer].strip_prefix(&[0, 1])?;
    let size = take(&mut records)?;
    (size.next_multiple_of(4) == block.len() as u64).then_some((block, size))
}

pub(super) fn pack() -> Pack {
    Box::new(|block: Block, check: Check<'_>| {
        let mut stream =
            Stream::new_easy_encoder(block.level, Checksum::Crc64).map_err(io::Error::from)?;
        let mut bytes = Vec::with_capacity(block.data.len() / 3 + 1024);
        loop {
            check()?;
            // Some tens of milliseconds at the slowest level.
            let read = stream.total_in() as usize;
            let piece = block.data.len().min(read + (64 << 10));
            let action = if piece == block.data.len() {
                Action::Finish
            } else {
                Action::Run
            };
            let status = stream.process_vec(&block.data[read..piece], &mut bytes, action)?;
            if status == Status::StreamEnd {
                break;
            }
            if bytes.len() == bytes.capacity() {
                bytes.reserve(bytes.capacity() / 2);
            }
        }
        let (packed, check) =
            block_of(&bytes).ok_or_else(|| io::Error::other("xz made more than one block"))?;
        Ok(vec![Packed {
            bytes: packed.to_vec(),
            input: block.data.len(),
            check,
        }])
    })
}
