//! What the remote backends share: reading ahead, and comparing what is stored.

use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::ops::Range;

/// Reads start small and get four times as long while they continue where the
/// last one ended.
const MIN_READ: u64 = 256 << 10;
const MAX_READ: u64 = 8 << 20;
/// Smaller objects are read at once. The format reads them twice, first to
/// verify them.
pub const WHOLE: u64 = 4 << 20;

type Fetch = dyn Fn(Range<u64>) -> io::Result<Vec<u8>> + Send;

/// An object that is read in ranges, a window at a time.
pub struct Window {
    fetch: Box<Fetch>,
    pub size: u64,
    position: u64,
    /// Where `data` starts in the object.
    start: u64,
    data: Vec<u8>,
    /// How much to read next.
    next: u64,
}

impl Window {
    pub fn new(
        size: u64,
        fetch: impl Fn(Range<u64>) -> io::Result<Vec<u8>> + Send + 'static,
    ) -> Self {
        Self {
            fetch: Box::new(fetch),
            size,
            position: 0,
            start: 0,
            data: Vec::new(),
            next: MIN_READ,
        }
    }

    /// The object is here already.
    #[must_use]
    pub fn with_data(mut self, data: Vec<u8>) -> Self {
        self.data = data;
        self
    }

    /// Only this range, from its start to its end.
    pub fn only(mut self, range: Range<u64>) -> io::Result<io::Take<Self>> {
        let length = range
            .end
            .checked_sub(range.start)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "reversed object range"))?;
        if range.end > self.size {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "object range past end of file",
            ));
        }
        self.position = range.start;
        // Nothing past the range is needed.
        self.size = range.end;
        self.next = length.clamp(1, MAX_READ);
        Ok(self.take(length))
    }

    fn fill(&mut self) -> io::Result<()> {
        let end = self.start + self.data.len() as u64;
        let whole = self.size <= WHOLE;
        let start = if whole { 0 } else { self.position };
        if !whole && !self.data.is_empty() {
            self.next = if self.position == end {
                (self.next * 4).min(MAX_READ)
            } else {
                MIN_READ
            };
        }
        let stop = if whole {
            self.size
        } else {
            self.size.min(start + self.next)
        };
        // Free the last window first.
        self.data = Vec::new();
        let data = (self.fetch)(start..stop)?;
        if data.len() as u64 != stop - start {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "the storage returned less than was asked for",
            ));
        }
        self.start = start;
        self.data = data;
        Ok(())
    }
}

impl Read for Window {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.size || output.is_empty() {
            return Ok(0);
        }
        let held = self.start..self.start + self.data.len() as u64;
        if !held.contains(&self.position) {
            self.fill()?;
        }
        let from = (self.position - self.start) as usize;
        let count = output.len().min(self.data.len() - from);
        output[..count].copy_from_slice(&self.data[from..from + count]);
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for Window {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let position = match to {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::End(offset) => self.size.checked_add_signed(offset),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
        };
        self.position = position.ok_or_else(|| {
            io::Error::new(
                ErrorKind::InvalidInput,
                "seek before the start of an object",
            )
        })?;
        Ok(self.position)
    }
}

/// Read `size` bytes, or fewer at the end of the input.
pub fn read_chunk(data: &mut dyn Read, size: usize) -> io::Result<Vec<u8>> {
    let mut chunk = Vec::new();
    data.take(size as u64).read_to_end(&mut chunk)?;
    Ok(chunk)
}

/// Whether an object holds exactly the bytes with this hash.
pub fn holds(object: &mut Window, size: u64, hash: &blake3::Hash) -> io::Result<bool> {
    if object.size != size {
        return Ok(false);
    }
    let mut hasher = blake3::Hasher::new();
    io::copy(object, &mut hasher)?;
    Ok(hasher.finalize() == *hash)
}

pub struct CountAndHash<'a>(pub &'a mut blake3::Hasher, pub &'a mut u64);

impl io::Write for CountAndHash<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.update(data);
        *self.1 += data.len() as u64;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
