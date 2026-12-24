//! Streaming BZ3v1 file format (the upstream CLI's 9-byte header, without a block count).

use super::ordered::Ordered;
use super::{BZIP3_MAGIC, BZIP3_MAX_BLOCK_MIB};
use std::ffi::{CStr, c_char, c_void};
use std::io::{self, Read};
use std::ptr::NonNull;

const MIB: usize = 1024 * 1024;
const MIN_BLOCK: usize = 65 * 1024;
const MAX_BLOCK: usize = BZIP3_MAX_BLOCK_MIB as usize * MIB;

// libbz3.h. The state is opaque and each Block owns one allocation.
unsafe extern "C" {
    fn bz3_new(block_size: i32) -> *mut c_void;
    fn bz3_free(state: *mut c_void);
    fn bz3_bound(input_size: usize) -> usize;
    fn bz3_strerror(state: *mut c_void) -> *const c_char;
    fn bz3_encode_block(state: *mut c_void, buffer: *mut u8, size: i32) -> i32;
    fn bz3_decode_block(
        state: *mut c_void,
        buffer: *mut u8,
        buffer_size: usize,
        compressed_size: i32,
        original_size: i32,
    ) -> i32;
}

/// One thread's state, with the buffer it works in.
pub(super) struct Codec {
    state: NonNull<c_void>,
    bytes: Vec<u8>,
}

// SAFETY: the state may be used from any thread, by one at a time, which `&mut self` ensures.
unsafe impl Send for Codec {}

/// Threads for blocks of `block_size`, whose state takes some five blocks. Each thread also has a
/// block in and one out, and three more are on the way.
pub(super) fn threads(block_size: usize) -> usize {
    let block = block_size as u64;
    crate::resources::threads_for(8 * block + (4 << 20), 3 * block)
}

fn bound(block_size: usize) -> usize {
    // SAFETY: bz3_bound is pure arithmetic and block_size is at most MAX_BLOCK.
    unsafe { bz3_bound(block_size) }
}

impl Codec {
    pub(super) fn new(block_size: usize) -> io::Result<Self> {
        let capacity = bound(block_size);
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(capacity)
            .map_err(io::Error::other)?;
        bytes.resize(capacity, 0);
        // SAFETY: block_size was validated and fits in a positive i32.
        let state = NonNull::new(unsafe { bz3_new(block_size as i32) }).ok_or_else(|| {
            io::Error::new(io::ErrorKind::OutOfMemory, "allocating bzip3 codec state")
        })?;
        Ok(Self { state, bytes })
    }

    /// `input`, at most the block size, as a block with its header.
    pub(super) fn encode(&mut self, input: &[u8]) -> io::Result<Vec<u8>> {
        self.bytes[..input.len()].copy_from_slice(input);
        // SAFETY: the input is within the block size, and the buffer holds bz3_bound of that. The
        // state and buffer are exclusively borrowed.
        let encoded = unsafe {
            bz3_encode_block(
                self.state.as_ptr(),
                self.bytes.as_mut_ptr(),
                input.len() as i32,
            )
        };
        if encoded < 0 || encoded as usize > self.bytes.len() {
            return Err(self.error(io::ErrorKind::Other));
        }
        let mut block = Vec::with_capacity(8 + encoded as usize);
        block.extend(encoded.to_le_bytes());
        block.extend((input.len() as u32).to_le_bytes());
        block.extend(&self.bytes[..encoded as usize]);
        Ok(block)
    }

    fn decode(&mut self, block: &Encoded) -> io::Result<Vec<u8>> {
        self.bytes[..block.bytes.len()].copy_from_slice(&block.bytes);
        // SAFETY: both lengths were checked against the state size when they were read, and the
        // initialized buffer holds bz3_bound(block_size) bytes. The state is exclusively borrowed.
        let result = unsafe {
            bz3_decode_block(
                self.state.as_ptr(),
                self.bytes.as_mut_ptr(),
                self.bytes.len(),
                block.bytes.len() as i32,
                block.decoded as i32,
            )
        };
        if result < 0 {
            return Err(self.error(io::ErrorKind::InvalidData));
        }
        if result as usize != block.decoded {
            return Err(invalid(
                "bzip3 decoded length does not match the block header",
            ));
        }
        Ok(self.bytes[..block.decoded].to_vec())
    }

    fn error(&self, kind: io::ErrorKind) -> io::Error {
        // SAFETY: the state is live and bz3_strerror returns a static C string.
        let detail = unsafe { CStr::from_ptr(bz3_strerror(self.state.as_ptr())) };
        io::Error::new(kind, format!("bzip3: {}", detail.to_string_lossy()))
    }
}

impl Drop for Codec {
    fn drop(&mut self) {
        // SAFETY: this Codec owns the state returned by bz3_new and frees it once.
        unsafe { bz3_free(self.state.as_ptr()) };
    }
}

/// A block as it is in the stream.
struct Encoded {
    bytes: Vec<u8>,
    decoded: usize,
}

/// Decodes on several threads, reading a few blocks ahead.
pub(super) struct Reader<R> {
    input: R,
    block_size: usize,
    /// The block read last, until it is known whether it is the last one.
    pending: Option<Encoded>,
    /// What ended the input, if not its end. It is reported after the blocks before it.
    failed: Option<io::Error>,
    ended: bool,
    work: Ordered<Encoded, Vec<u8>>,
    block: Vec<u8>,
    next: usize,
}

impl<R: Read> Reader<R> {
    pub(super) fn new(mut input: R) -> io::Result<Self> {
        let mut header = [0; 9];
        read_part(&mut input, &mut header, "file header")?;
        if !header.starts_with(BZIP3_MAGIC) {
            return Err(invalid("invalid bzip3 magic"));
        }
        let block_size = u32::from_le_bytes(header[5..].try_into().unwrap()) as usize;
        if block_size > MAX_BLOCK {
            return Err(invalid("bzip3 block size exceeds the 32 MiB decoder limit"));
        }
        if block_size < MIN_BLOCK {
            return Err(invalid("invalid bzip3 block size"));
        }
        let work = Ordered::new(threads(block_size), move || {
            let mut codec = Codec::new(block_size)?;
            Ok(Box::new(move |block: Encoded, _| codec.decode(&block)))
        });
        Ok(Self {
            input,
            block_size,
            pending: None,
            failed: None,
            ended: false,
            work,
            block: Vec::new(),
            next: 0,
        })
    }

    fn read_encoded(&mut self) -> io::Result<Option<Encoded>> {
        let mut header = [0; 8];
        // Clean EOF is legal between blocks, but not partway through a header.
        if self.input.read(&mut header[..1])? == 0 {
            return Ok(None);
        }
        read_part(&mut self.input, &mut header[1..], "block header")?;
        let encoded = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
        let decoded = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
        if !(8..=bound(self.block_size)).contains(&encoded) || decoded > self.block_size {
            return Err(invalid("invalid bzip3 block lengths"));
        }
        // Only what is there takes memory, whatever the header says.
        let mut bytes = Vec::new();
        (&mut self.input)
            .take(encoded as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() < encoded {
            return Err(truncated("block payload"));
        }
        Ok(Some(Encoded { bytes, decoded }))
    }

    fn fill(&mut self) -> io::Result<()> {
        while !self.ended && !self.work.is_full() {
            crate::check_interrupt()?;
            let next = self.read_encoded().unwrap_or_else(|error| {
                self.failed = Some(error);
                None
            });
            self.ended = next.is_none();
            if let Some(block) = std::mem::replace(&mut self.pending, next) {
                self.work.give(block, self.ended)?;
            }
        }
        Ok(())
    }
}

impl<R: Read> Read for Reader<R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        while self.next == self.block.len() {
            self.fill()?;
            let Some(block) = self.work.next()? else {
                return self.failed.take().map_or(Ok(0), Err);
            };
            (self.block, self.next) = (block, 0);
        }
        let len = output.len().min(self.block.len() - self.next);
        output[..len].copy_from_slice(&self.block[self.next..self.next + len]);
        self.next += len;
        Ok(len)
    }
}

fn read_part(input: &mut impl Read, bytes: &mut [u8], part: &str) -> io::Result<()> {
    input.read_exact(bytes).map_err(|err| {
        if err.kind() == io::ErrorKind::UnexpectedEof {
            truncated(part)
        } else {
            err
        }
    })
}

fn truncated(part: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        format!("truncated bzip3 {part}"),
    )
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bzip3_blocks_are_decoded_in_order_with_errors_in_their_place() -> io::Result<()> {
        struct ByteReader<'a>(&'a [u8]);

        impl Read for ByteReader<'_> {
            fn read(&mut self, dest: &mut [u8]) -> io::Result<usize> {
                let len = dest.len().min(1);
                self.0.read(&mut dest[..len])
            }
        }

        let mut codec = Codec::new(MIB)?;
        let mut stream = BZIP3_MAGIC.to_vec();
        stream.extend((MIB as u32).to_le_bytes());
        let parts: Vec<Vec<u8>> = (0..40).map(|n| vec![n; 100 + n as usize]).collect();
        for part in &parts {
            stream.extend(codec.encode(part)?);
        }
        let whole = parts.concat();
        for threads in [1, 4] {
            let read = |stream: &[u8]| -> (Vec<u8>, io::Result<usize>) {
                let mut reader = Reader::new(ByteReader(stream)).unwrap();
                reader.work.limit_threads(threads);
                let mut decoded = Vec::new();
                let result = reader.read_to_end(&mut decoded);
                (decoded, result)
            };
            let (decoded, result) = read(&stream);
            result?;
            assert_eq!(decoded, whole);
            // Everything before the damage comes out first.
            let (decoded, result) = read(&stream[..stream.len() - 1]);
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
            assert_eq!(decoded, whole[..whole.len() - 139]);
        }
        Ok(())
    }
}
