//! Hashing what passes through a reader or a writer.
//!
//! ```
//! use std::io::Read;
//! use xc_core::stream::tap::{Blake3, Tap, TapReader};
//!
//! # fn main() -> std::io::Result<()> {
//! let mut hash = Blake3::new();
//! let mut text = String::new();
//! TapReader::new(&b"contents"[..], &mut hash).read_to_string(&mut text)?;
//! assert_eq!(Tap::finish(hash), blake3::hash(b"contents"));
//! # Ok(())
//! # }
//! ```

use std::io::{self, Read, Write};

/// Incrementally observe the bytes of a single stream.
///
/// # Example
///
/// ```
/// use std::io::Write;
/// use xc_core::stream::tap::{Tap, TapWriter};
///
/// /// Counts lines.
/// #[derive(Default)]
/// struct Lines(usize);
///
/// impl Tap for Lines {
///     type Digest = usize;
///     fn update(&mut self, bytes: &[u8]) {
///         self.0 += bytes.iter().filter(|&&byte| byte == b'\n').count();
///     }
///     // The holes of a file have no lines, so there is no need to look at them.
///     fn update_zeros(&mut self, _: u64) -> std::io::Result<()> {
///         Ok(())
///     }
///     fn finish(self) -> usize {
///         self.0
///     }
/// }
///
/// let mut output = TapWriter::new(Vec::new(), Lines::default());
/// output.write_all(b"one\ntwo\n").unwrap();
/// let (output, lines, bytes) = output.finish();
/// assert_eq!((output.len(), lines, bytes), (8, 2, 8));
/// ```
pub trait Tap {
    /// The algorithm's final digest type.
    type Digest;

    /// Include the next bytes in the digest.
    fn update(&mut self, bytes: &[u8]);

    /// Include zero-filled logical bytes, for instance from a sparse hole.
    fn update_zeros(&mut self, mut size: u64) -> io::Result<()> {
        static ZEROS: [u8; 64 * 1024] = [0; 64 * 1024];
        while size != 0 {
            crate::check_interrupt()?;
            let count = size.min(ZEROS.len() as u64) as usize;
            self.update(&ZEROS[..count]);
            size -= count as u64;
        }
        Ok(())
    }

    /// Finalize the digest of the bytes seen so far.
    fn finish(self) -> Self::Digest;
}

pub use blake3::Hasher as Blake3;
pub use crc32fast::Hasher as Crc32;
pub use sha2::Sha256;

impl Tap for Blake3 {
    type Digest = blake3::Hash;

    fn update(&mut self, bytes: &[u8]) {
        self.update(bytes);
    }

    fn finish(self) -> Self::Digest {
        self.finalize()
    }
}

impl Tap for Crc32 {
    type Digest = u32;

    fn update(&mut self, bytes: &[u8]) {
        self.update(bytes);
    }

    fn finish(self) -> Self::Digest {
        self.finalize()
    }
}

impl Tap for Sha256 {
    type Digest = sha2::digest::Output<Self>;

    fn update(&mut self, bytes: &[u8]) {
        sha2::Digest::update(self, bytes);
    }

    fn finish(self) -> Self::Digest {
        sha2::Digest::finalize(self)
    }
}

/// Looks at nothing.
impl Tap for () {
    type Digest = ();

    fn update(&mut self, _: &[u8]) {}

    fn update_zeros(&mut self, _: u64) -> io::Result<()> {
        Ok(())
    }

    fn finish(self) {}
}

/// Two taps at once.
impl<A: Tap, B: Tap> Tap for (A, B) {
    type Digest = (A::Digest, B::Digest);

    fn update(&mut self, bytes: &[u8]) {
        Tap::update(&mut self.0, bytes);
        Tap::update(&mut self.1, bytes);
    }

    fn update_zeros(&mut self, size: u64) -> io::Result<()> {
        self.0.update_zeros(size)?;
        self.1.update_zeros(size)
    }

    fn finish(self) -> Self::Digest {
        (Tap::finish(self.0), Tap::finish(self.1))
    }
}

/// Feeds a tap the bytes successfully returned by a reader.
pub struct TapReader<'a, R, T> {
    inner: R,
    tap: &'a mut T,
    bytes: u64,
}

impl<'a, R, T> TapReader<'a, R, T> {
    /// Observe the reader with a borrowed tap.
    pub fn new(inner: R, tap: &'a mut T) -> Self {
        Self {
            inner,
            tap,
            bytes: 0,
        }
    }

    /// The number of bytes delivered and observed so far.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl<R: Read, T: Tap> Read for TapReader<'_, R, T> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(bytes)?;
        self.tap.update(&bytes[..n]);
        self.bytes += n as u64;
        Ok(n)
    }
}

/// Feeds a tap the bytes successfully accepted by a writer.
pub struct TapWriter<W, T> {
    inner: W,
    tap: T,
    bytes: u64,
}

impl<W, T: Tap> TapWriter<W, T> {
    /// Observe the writer starting at its current position.
    pub fn new(inner: W, tap: T) -> Self {
        Self {
            inner,
            tap,
            bytes: 0,
        }
    }

    /// Return the writer, digest, and number of observed bytes.
    pub fn finish(self) -> (W, T::Digest, u64) {
        (self.inner, self.tap.finish(), self.bytes)
    }
}

impl<W: Write, T: Tap> Write for TapWriter<W, T> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(bytes)?;
        self.tap.update(&bytes[..n]);
        self.bytes += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_writes_only_hash_accepted_bytes() {
        let mut buffer = [0; 3];
        let mut output = TapWriter::new(buffer.as_mut_slice(), Blake3::default());
        assert_eq!(output.write(b"abcde").unwrap(), 3);
        let (_, digest, bytes) = output.finish();
        assert_eq!(bytes, 3);
        assert_eq!(digest, blake3::hash(&buffer));
    }
}
