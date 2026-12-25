//! bzip3's format is made of blocks already.

use super::{Block, Check, Format, Pack, Packed};
use crate::codec::BZIP3_MAGIC;
use crate::codec::bzip3::Codec;
use std::io;

pub(super) struct Bzip3 {
    block: usize,
}

impl Bzip3 {
    pub(super) fn new(block: usize) -> Self {
        Self { block }
    }
}

impl Format for Bzip3 {
    fn begin(&mut self) -> Vec<u8> {
        let mut bytes = BZIP3_MAGIC.to_vec();
        bytes.extend((self.block as u32).to_le_bytes());
        bytes
    }

    fn join(&mut self, packed: Packed) -> io::Result<Vec<u8>> {
        Ok(packed.bytes)
    }

    fn end(&mut self) -> io::Result<Vec<u8>> {
        Ok(Vec::new())
    }
}

pub(super) fn pack(block: usize) -> io::Result<Pack> {
    let mut codec = Codec::new(block)?;
    Ok(Box::new(move |block: Block, _: Check<'_>| {
        let input = block.data.len();
        let (header, bytes) = codec.encode(block.data)?;
        let part = |bytes, input| Packed {
            bytes,
            input,
            check: 0,
        };
        Ok(vec![part(header.to_vec(), 0), part(bytes, input)])
    }))
}
