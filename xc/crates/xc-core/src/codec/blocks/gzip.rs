//! One gzip member from blocks that are compressed on their own, each with the end of the one before
//! as its dictionary, as pigz does.

use super::{Block, Check, Format, Pack, Packed};
use flate2::{Compress, Compression, FlushCompress, Status};
use std::io;

/// Input per block. The end of a block costs a few bytes.
pub(super) const BLOCK: usize = 256 << 10;
/// How far back deflate can refer.
const WINDOW: usize = 32 << 10;

pub(super) struct Gzip {
    level: u32,
    checksum: crc32fast::Hasher,
    length: u64,
}

impl Gzip {
    pub(super) fn new(level: u32) -> Self {
        Self {
            level,
            checksum: crc32fast::Hasher::new(),
            length: 0,
        }
    }
}

impl Format for Gzip {
    fn begin(&mut self) -> Vec<u8> {
        // No name and no time, so that the output depends only on the input. The end says how hard
        // it was compressed, and that the system is not known.
        let effort = match self.level {
            9.. => 2,
            0..=1 => 4,
            _ => 0,
        };
        vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, effort, 255]
    }

    fn join(&mut self, packed: Packed) -> io::Result<Vec<u8>> {
        self.checksum
            .combine(&crc32fast::Hasher::new_with_initial_len(
                packed.check as u32,
                packed.input as u64,
            ));
        self.length += packed.input as u64;
        Ok(packed.bytes)
    }

    fn end(&mut self) -> io::Result<Vec<u8>> {
        let mut bytes = self.checksum.clone().finalize().to_le_bytes().to_vec();
        // The low half of the length.
        bytes.extend((self.length as u32).to_le_bytes());
        Ok(bytes)
    }

    fn history(&self) -> usize {
        WINDOW
    }

    fn needs_block(&self) -> bool {
        true
    }
}

pub(super) fn pack(level: u32) -> Pack {
    Box::new(move |block: Block, _: Check<'_>| {
        // A new one each time: after a reset, zlib-rs can still choose other matches than a new one.
        let mut deflate = Compress::new(Compression::new(level), false);
        if !block.before.is_empty() {
            deflate
                .set_dictionary(&block.before)
                .map_err(io::Error::other)?;
        }
        let mut bytes = Vec::with_capacity(block.data.len() / 2 + 64);
        // A sync flush ends at a whole byte, where the next block can go on.
        let flush = if block.last {
            FlushCompress::Finish
        } else {
            FlushCompress::Sync
        };
        loop {
            let read = deflate.total_in() as usize;
            let status = deflate
                .compress_vec(&block.data[read..], &mut bytes, flush)
                .map_err(io::Error::other)?;
            let read = deflate.total_in() as usize;
            // With room left, everything is out.
            let done = if block.last {
                status == Status::StreamEnd
            } else {
                read == block.data.len() && bytes.len() < bytes.capacity()
            };
            if done {
                break;
            }
            bytes.reserve(bytes.capacity().max(1024) / 2);
        }
        Ok(vec![Packed {
            bytes,
            input: block.data.len(),
            check: crc32fast::hash(&block.data).into(),
        }])
    })
}
