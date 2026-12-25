//! One LZ4 frame from blocks that don't refer to each other.

use super::{Block, Check, Format, Pack, Packed};
use crate::codec::lz4;
use std::io;

/// The most that a block of a frame can hold.
pub(super) const BLOCK: usize = 4 << 20;

pub(super) struct Lz4;

impl Format for Lz4 {
    fn begin(&mut self) -> Vec<u8> {
        lz4::header()
    }

    fn join(&mut self, packed: Packed) -> io::Result<Vec<u8>> {
        Ok(packed.bytes)
    }

    fn end(&mut self) -> io::Result<Vec<u8>> {
        Ok(vec![0; 4])
    }
}

pub(super) fn pack() -> Pack {
    Box::new(|block: Block, _: Check<'_>| {
        Ok(vec![Packed {
            bytes: lz4::block(&block.data),
            input: block.data.len(),
            check: 0,
        }])
    })
}
