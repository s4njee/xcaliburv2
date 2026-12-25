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

/// One thread's state.
pub(super) struct Codec {
    state: NonNull<c_void>,
}

// SAFETY: the state may be used from any thread, by one at a time, which `&mut self` ensures.
unsafe impl Send for Codec {}

/// Memory for one thread with blocks of `block_size`: about five in the state, and a buffer that can
/// be twice as large while it grows.
fn needed(block_size: usize) -> u64 {
    7 * block_size as u64 + (16 << 20)
}

/// Threads for blocks of `block_size`. Each also has a block on the way out, and three more wait.
pub(super) fn threads(block_size: usize) -> usize {
    let block = block_size as u64;
    crate::resources::threads_for(needed(block_size) + block, 3 * block)
}

/// Refuse to write blocks for which even one thread needs more than the memory budget.
pub(super) fn check_memory(block_size: usize) -> crate::Result<()> {
    let (needed, budget) = (needed(block_size), crate::resources::budget());
    crate::error::require!(
        needed <= budget,
        crate::ErrorKind::LimitExceeded {
            limit: "compression memory".into()
        },
        "bzip3 blocks of {} MiB need {} of memory, and the limit is {}; choose a lower level, or raise --memory-limit",
        block_size / MIB,
        crate::resources::binary_size(needed),
        crate::resources::binary_size(budget)
    );
    Ok(())
}

fn bound(block_size: usize) -> usize {
    // SAFETY: bz3_bound is pure arithmetic and block_size is at most MAX_BLOCK.
    unsafe { bz3_bound(block_size) }
}

impl Codec {
    pub(super) fn new(block_size: usize) -> io::Result<Self> {
        // SAFETY: block_size was validated and fits in a positive i32.
        let state = NonNull::new(unsafe { bz3_new(block_size as i32) }).ok_or_else(|| {
            io::Error::new(io::ErrorKind::OutOfMemory, "allocating bzip3 codec state")
        })?;
        Ok(Self { state })
    }

    /// `block`, at most the block size, compressed in place, and the header for it.
    pub(super) fn encode(&mut self, mut block: Vec<u8>) -> io::Result<([u8; 8], Vec<u8>)> {
        let input = block.len();
        resize(&mut block, bound(input))?;
        // SAFETY: the input is within the block size, and the buffer holds bz3_bound of that. The
        // state and buffer are exclusively borrowed.
        let encoded =
            unsafe { bz3_encode_block(self.state.as_ptr(), block.as_mut_ptr(), input as i32) };
        if encoded < 0 || encoded as usize > block.len() {
            return Err(self.error(io::ErrorKind::Other));
        }
        block.truncate(encoded as usize);
        let mut header = [0; 8];
        header[..4].copy_from_slice(&encoded.to_le_bytes());
        header[4..].copy_from_slice(&(input as u32).to_le_bytes());
        Ok((header, block))
    }

    fn decode(&mut self, block: Encoded) -> io::Result<Vec<u8>> {
        let Encoded { mut bytes, decoded } = block;
        let encoded = bytes.len();
        resize(&mut bytes, bound(decoded).max(encoded))?;
        // SAFETY: both lengths were checked against the state size when they were read, and the
        // initialized buffer has the length given. The state is exclusively borrowed.
        let result = unsafe {
            bz3_decode_block(
                self.state.as_ptr(),
                bytes.as_mut_ptr(),
                bytes.len(),
                encoded as i32,
                decoded as i32,
            )
        };
        if result < 0 {
            return Err(self.error(io::ErrorKind::InvalidData));
        }
        if result as usize != decoded {
            return Err(invalid(
                "bzip3 decoded length does not match the block header",
            ));
        }
        bytes.truncate(decoded);
        Ok(bytes)
    }

    fn error(&self, kind: io::ErrorKind) -> io::Error {
        // SAFETY: the state is live and bz3_strerror returns a static C string.
        let detail = unsafe { CStr::from_ptr(bz3_strerror(self.state.as_ptr())) };
        io::Error::new(kind, format!("bzip3: {}", detail.to_string_lossy()))
    }
}

/// Fill up to `len` with zeros, or fail if there isn't the memory.
fn resize(bytes: &mut Vec<u8>, len: usize) -> io::Result<()> {
    bytes
        .try_reserve_exact(len.saturating_sub(bytes.len()))
        .map_err(io::Error::other)?;
    bytes.resize(len, 0);
    Ok(())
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
pub(crate) struct Reader<R> {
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
        if !(MIN_BLOCK..=MAX_BLOCK).contains(&block_size) {
            return Err(invalid("invalid bzip3 block size"));
        }
        let (needed, most) = (needed(block_size), crate::resources::most_memory());
        if needed > most {
            return Err(io::Error::new(
                io::ErrorKind::OutOfMemory,
                format!(
                    "bzip3 blocks of {} MiB need {} of memory to read, and the limit is {}",
                    block_size.div_ceil(MIB),
                    crate::resources::binary_size(needed),
                    crate::resources::binary_size(most)
                ),
            ));
        }
        let work = Ordered::new(threads(block_size), move || {
            let mut codec = Codec::new(block_size)?;
            Ok(Box::new(move |block: Encoded, _| codec.decode(block)))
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
            let (header, block) = codec.encode(part.clone())?;
            stream.extend(header);
            stream.extend(block);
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
