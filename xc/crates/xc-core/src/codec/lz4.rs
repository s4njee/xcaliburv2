//! The LZ4 frame format, as <https://github.com/lz4/lz4/blob/dev/doc/lz4_Frame_format.md> has it.
//! `lz4_flex` does the blocks. Its own reader of frames takes the end of the file for the end of a
//! frame, so a file that was cut off would look complete.

use std::io::{self, Read};
use xxhash_rust::xxh32::xxh32;

pub(super) const MAGIC: [u8; 4] = 0x184d_2204u32.to_le_bytes();
/// The format of the first versions of lz4, which Linux kernels still use.
pub(super) const LEGACY: [u8; 4] = 0x184c_2102u32.to_le_bytes();
/// How far back a block can refer.
const WINDOW: usize = 64 << 10;
/// In the size of a block that is stored as it is.
const STORED: u32 = 1 << 31;

/// The start of a frame whose blocks of up to 4 MiB are on their own and have checksums.
pub(super) fn header() -> Vec<u8> {
    let descriptor = [0b0111_0000, 0b0111_0000];
    let mut header = MAGIC.to_vec();
    header.extend(descriptor);
    header.push((xxh32(&descriptor, 0) >> 8) as u8);
    header
}

/// A block with its size and checksum.
pub(super) fn block(data: &[u8]) -> Vec<u8> {
    let room = lz4_flex::block::get_maximum_output_size(data.len());
    let mut bytes = vec![0; 4 + room];
    let size = match lz4_flex::block::compress_into(data, &mut bytes[4..]) {
        Ok(size) if size < data.len() => size as u32,
        _ => {
            bytes.truncate(4);
            bytes.extend_from_slice(data);
            data.len() as u32 | STORED
        }
    };
    bytes[..4].copy_from_slice(&size.to_le_bytes());
    bytes.truncate(4 + (size & !STORED) as usize);
    let check = xxh32(&bytes[4..], 0);
    bytes.extend(check.to_le_bytes());
    bytes
}

/// What the start of a frame says.
struct Frame {
    legacy: bool,
    /// The most that a block can hold.
    largest: usize,
    linked: bool,
    block_checks: bool,
    check: Option<xxhash_rust::xxh32::Xxh32>,
    /// What is left of the size that it gives.
    left: Option<u64>,
}

pub(crate) struct Reader<R> {
    input: R,
    frame: Option<Frame>,
    packed: Vec<u8>,
    /// The block that is being read, after up to `WINDOW` bytes from before it.
    data: Vec<u8>,
    at: usize,
    /// Four bytes that were read too early: the start of the next frame.
    next: Option<[u8; 4]>,
    begun: bool,
}

fn bad(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

impl<R: Read> Reader<R> {
    pub(super) fn new(input: R) -> Self {
        Self {
            input,
            frame: None,
            packed: Vec::new(),
            data: Vec::new(),
            at: 0,
            next: None,
            begun: false,
        }
    }

    fn number(&mut self) -> io::Result<u32> {
        let mut bytes = [0; 4];
        self.input.read_exact(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    /// Four bytes, or None at the end of the file.
    fn number_or_end(&mut self) -> io::Result<Option<[u8; 4]>> {
        if let Some(next) = self.next.take() {
            return Ok(Some(next));
        }
        let mut bytes = [0; 4];
        let mut have = 0;
        while have < 4 {
            match self.input.read(&mut bytes[have..]) {
                Ok(0) if have == 0 => return Ok(None),
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(read) => have += read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(Some(bytes))
    }

    /// Read the start of the next frame, or return false at the end.
    fn begin(&mut self) -> io::Result<bool> {
        let Some(magic) = self.number_or_end()? else {
            return Ok(false);
        };
        self.data.clear();
        self.at = 0;
        if magic == LEGACY {
            self.frame = Some(Frame {
                legacy: true,
                largest: 8 << 20,
                linked: false,
                block_checks: false,
                check: None,
                left: None,
            });
            self.begun = true;
            return Ok(true);
        }
        if u32::from_le_bytes(magic) & !0xf == 0x184d_2a50 {
            // Something for another program.
            let size = u64::from(self.number()?);
            if io::copy(&mut (&mut self.input).take(size), &mut io::sink())? != size {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            return Ok(true);
        }
        if magic != MAGIC {
            return Err(bad(if self.begun {
                "there is something else after the LZ4 data"
            } else {
                "this is not LZ4 data"
            }));
        }
        self.begun = true;
        // The flags and the block size, and up to 13 bytes more.
        let mut descriptor = [0; 15];
        self.input.read_exact(&mut descriptor[..2])?;
        let [flags, sizes, ..] = descriptor;
        if flags >> 6 != 1 || flags & 2 != 0 || sizes & 0x8f != 0 || sizes >> 4 < 4 {
            return Err(bad("this kind of LZ4 frame is unknown"));
        }
        if flags & 1 != 0 {
            return Err(bad("this LZ4 frame needs a dictionary"));
        }
        let sized = flags & 8 != 0;
        let end = if sized { 10 } else { 2 };
        self.input.read_exact(&mut descriptor[2..=end])?;
        if (xxh32(&descriptor[..end], 0) >> 8) as u8 != descriptor[end] {
            return Err(bad("the start of the LZ4 frame is damaged"));
        }
        let size = descriptor[2..10].try_into().expect("eight bytes");
        self.frame = Some(Frame {
            legacy: false,
            largest: 1 << (8 + 2 * (sizes >> 4)),
            linked: flags & 0x20 == 0,
            block_checks: flags & 0x10 != 0,
            check: (flags & 4 != 0).then(|| xxhash_rust::xxh32::Xxh32::new(0)),
            left: sized.then(|| u64::from_le_bytes(size)),
        });
        Ok(true)
    }

    /// Read a block, or the end of the frame.
    fn block(&mut self) -> io::Result<()> {
        let Some(frame) = &self.frame else {
            return Ok(());
        };
        let (legacy, checked) = (frame.legacy, frame.block_checks);
        let size = if legacy {
            // It ends with the file or where another one starts.
            let Some(size) = self.number_or_end()? else {
                self.frame = None;
                return Ok(());
            };
            if size == MAGIC || size == LEGACY {
                self.next = Some(size);
                self.frame = None;
                return Ok(());
            }
            u32::from_le_bytes(size)
        } else {
            self.number()?
        };
        let frame = self.frame.as_mut().expect("checked above");
        if size == 0 && !legacy {
            if frame.left.is_some_and(|left| left != 0) {
                return Err(bad("the LZ4 frame does not have the size that it gives"));
            }
            let check = frame.check.as_ref().map(|check| check.digest());
            self.frame = None;
            if let Some(check) = check
                && self.number()? != check
            {
                return Err(bad("the checksum of the LZ4 frame does not match"));
            }
            return Ok(());
        }
        let stored = !legacy && size & STORED != 0;
        let size = if legacy { size } else { size & !STORED } as usize;
        // A block that got larger is stored instead, except in the old format.
        let most = if legacy {
            lz4_flex::block::get_maximum_output_size(frame.largest)
        } else {
            frame.largest
        };
        if size > most {
            return Err(bad("a block of the LZ4 data is too large"));
        }
        // What the next block can refer to moves to the front.
        let keep = if frame.linked {
            self.data.len().min(WINDOW)
        } else {
            0
        };
        let from = self.data.len() - keep;
        self.data.copy_within(from.., 0);
        self.data.truncate(keep);
        self.packed.clear();
        if (&mut self.input)
            .take(size as u64)
            .read_to_end(&mut self.packed)?
            != size
        {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if checked && self.number()? != xxh32(&self.packed, 0) {
            return Err(bad("the checksum of an LZ4 block does not match"));
        }
        let frame = self.frame.as_mut().expect("checked above");
        if stored {
            self.data.extend_from_slice(&self.packed);
        } else {
            self.data.resize(keep + frame.largest, 0);
            let (before, room) = self.data.split_at_mut(keep);
            let size = lz4_flex::block::decompress_into_with_dict(&self.packed, room, before)
                .map_err(|_| bad("an LZ4 block is damaged"))?;
            self.data.truncate(keep + size);
        }
        self.at = keep;
        let new = &self.data[keep..];
        if let Some(left) = &mut frame.left {
            *left = left
                .checked_sub(new.len() as u64)
                .ok_or_else(|| bad("the LZ4 frame does not have the size that it gives"))?;
        }
        if let Some(check) = &mut frame.check {
            check.update(new);
        }
        Ok(())
    }
}

impl<R: Read> Read for Reader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.at == self.data.len() {
            if self.frame.is_some() {
                self.block()?;
            } else if !self.begin()? {
                return Ok(0);
            }
        }
        let size = buf.len().min(self.data.len() - self.at);
        buf[..size].copy_from_slice(&self.data[self.at..][..size]);
        self.at += size;
        Ok(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(len: usize) -> Vec<u8> {
        let mut state = 5u64;
        let mut out = Vec::new();
        while out.len() < len {
            state = state.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
            out.extend_from_slice(format!("{} ", (state >> 40) % 3000).as_bytes());
        }
        out.truncate(len);
        out
    }

    fn read(bytes: &[u8]) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        Reader::new(bytes).read_to_end(&mut out).map(|_| out)
    }

    /// A frame with every option, which `block` never makes.
    fn full(data: &[u8]) -> Vec<u8> {
        let mut frame = MAGIC.to_vec();
        // Linked blocks of 64 KiB, the size, and a checksum of everything.
        let mut descriptor = vec![0b0100_1100, 0x40];
        descriptor.extend((data.len() as u64).to_le_bytes());
        descriptor.push((xxh32(&descriptor, 0) >> 8) as u8);
        frame.extend(descriptor);
        for (number, block) in data.chunks(64 << 10).enumerate() {
            let at = number * (64 << 10);
            let before = &data[at.saturating_sub(WINDOW)..at];
            let packed = lz4_flex::block::compress_with_dict(block, before);
            frame.extend((packed.len() as u32).to_le_bytes());
            frame.extend(packed);
        }
        frame.extend([0; 4]);
        frame.extend(xxh32(data, 0).to_le_bytes());
        frame
    }

    fn legacy(data: &[u8]) -> Vec<u8> {
        let mut bytes = LEGACY.to_vec();
        for block in data.chunks(8 << 20) {
            let packed = lz4_flex::block::compress(block);
            bytes.extend((packed.len() as u32).to_le_bytes());
            bytes.extend(packed);
        }
        bytes
    }

    #[test]
    fn frames_of_every_kind_are_read_one_after_another() {
        let data = text(300_000);
        let mut ours = header();
        ours.extend(block(&data));
        ours.extend(block(b"not smaller"));
        ours.extend([0; 4]);
        let mut wanted = data.clone();
        wanted.extend(b"not smaller");
        assert!(read(&ours).unwrap() == wanted);
        assert!(read(&full(&data)).unwrap() == data);
        assert!(read(&legacy(&data)).unwrap() == data);
        let skipped = [
            &0x184d_2a53u32.to_le_bytes()[..],
            &3u32.to_le_bytes(),
            b"abc",
        ]
        .concat();
        let all = [legacy(&data), skipped, full(&data), ours.clone()].concat();
        // Only frames of LZ4 end the old format.
        assert!(read(&all).is_err());
        let all = [legacy(&data), full(&data), ours].concat();
        assert!(read(&all).unwrap() == [&data[..], &data, &wanted].concat());
        assert!(read(b"").unwrap().is_empty());
    }

    #[test]
    fn damage_and_cut_off_files_are_noticed() {
        let data = text(200_000);
        let whole = full(&data);
        for cut in [
            1,
            5,
            14,
            20,
            40_000,
            whole.len() - 8,
            whole.len() - 4,
            whole.len() - 1,
        ] {
            let error = read(&whole[..cut]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof, "{cut}");
        }
        let mut ours = header();
        ours.extend(block(&data));
        ours.extend([0; 4]);
        for bytes in [&whole, &ours] {
            for at in (4..bytes.len()).step_by(997) {
                let mut bytes = bytes.clone();
                bytes[at] ^= 0x10;
                assert!(read(&bytes).is_err(), "{at}");
            }
        }
        let after = [&ours[..], b"more"].concat();
        assert!(read(&after).is_err());
    }
}
