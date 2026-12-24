//! Padding (PQ5.2): bytes after an archive that every reader skips, so that the size of the
//! encrypted file says little about what is in it.

use crate::Result;
use crate::archive::Format;
use crate::codec::{Filter, ZstdSeekIndex, seekable};
use crate::error::{ErrorKind, fail};
use std::io::{self, Read, Write};

/// The smallest size.
const LEAST: u64 = 4096;
/// Sizes are multiples of this, which tar and xz need.
const UNIT: u64 = 512;

/// The size that an archive of `size` bytes is padded to: the next power of 2^(1/4). It is at most
/// 19% larger, apart from archives under 4 KiB.
pub fn padded_size(size: u64) -> u64 {
    // 2^(1/4), 2^(1/2) and 2^(3/4), of 2^32.
    const STEPS: [u64; 4] = [1 << 32, 5_107_605_667, 6_074_001_000, 7_223_244_213];
    if size <= LEAST {
        return LEAST;
    }
    let power = 1u128 << size.ilog2();
    STEPS
        .iter()
        .map(|&step| ((power * u128::from(step)) >> 32) as u64)
        .map(|bucket| bucket.next_multiple_of(UNIT))
        .find(|&bucket| bucket >= size)
        .unwrap_or_else(|| u64::try_from(2 * power).unwrap_or(u64::MAX))
}

/// Whether an archive in `format` can be padded: a tar, a tar.zst, a tar.gz or a tar.xz.
pub fn can_pad(format: Format) -> bool {
    matches!(
        format,
        Format::Tar(Filter::None | Filter::Zstd | Filter::Gzip | Filter::Xz)
    )
}

/// Pad an archive in `format` of which `written` bytes, all there are, went to `output`. A seekable
/// tar.zst needs its `index`, and ends in a new one.
pub fn pad(
    format: Format,
    index: Option<ZstdSeekIndex>,
    written: u64,
    output: &mut dyn Write,
) -> Result<()> {
    match (format, index) {
        // Blocks of zeros end a tar, and there may be any number of them. In xz they are called
        // stream padding.
        (Format::Tar(Filter::None | Filter::Xz), _) => {
            zeros(output, padded_size(written) - written)?;
        }
        (Format::Tar(Filter::Gzip), _) => gzip(output, written)?,
        (Format::Tar(Filter::Zstd), Some(index)) => index.append_padding(output, written)?,
        (Format::Tar(Filter::Zstd), None) => {
            let size = padded_size(written + 8);
            for size in seekable::skipped_sizes(size - written) {
                seekable::skipped(output, size)?;
            }
        }
        _ => fail!(ErrorKind::UnsupportedFormat, "this archive can't be padded"),
    }
    Ok(())
}

pub(crate) fn zeros(output: &mut dyn Write, count: u64) -> io::Result<()> {
    crate::copy(&mut io::repeat(0).take(count), output).map(|_| ())
}

/// Empty members, with zeros in the header's extra field.
fn gzip(output: &mut dyn Write, written: u64) -> io::Result<()> {
    /// The header with an extra field that has one subfield, an empty block, and the trailer.
    const EMPTY: u64 = 10 + 2 + 4 + 2 + 8;
    const MOST: u64 = EMPTY + u16::MAX as u64 - 4;
    let mut left = padded_size(written + EMPTY) - written;
    while left > 0 {
        let mut size = left.min(MOST);
        if left > size && left - size < EMPTY {
            size -= EMPTY;
        }
        left -= size;
        let zeros = (size - EMPTY) as usize;
        let mut member = Vec::with_capacity(size as usize);
        member.extend_from_slice(&[0x1f, 0x8b, 8, 4, 0, 0, 0, 0, 0, 255]);
        member.extend_from_slice(&(zeros as u16 + 4).to_le_bytes());
        member.extend_from_slice(b"XP");
        member.extend_from_slice(&(zeros as u16).to_le_bytes());
        member.resize(member.len() + zeros, 0);
        member.extend_from_slice(&[3, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        output.write_all(&member)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_grow_by_a_fifth_at_most() {
        assert_eq!(padded_size(0), 4096);
        assert_eq!(padded_size(4096), 4096);
        assert_eq!(padded_size(1 << 20), 1 << 20);
        assert_eq!(padded_size((1 << 20) + 1), 1_247_232);
        assert_eq!(padded_size(u64::MAX), u64::MAX);
        let mut size = 4097;
        let mut sizes = std::collections::BTreeSet::new();
        while size < 1 << 45 {
            let padded = padded_size(size);
            assert!(padded >= size && padded.is_multiple_of(UNIT));
            assert!(padded <= size + size / 5 + UNIT, "{size}: {padded}");
            assert_eq!(padded_size(padded), padded, "{size}");
            sizes.insert(padded);
            size += size / 97;
        }
        assert_eq!(sizes.len(), 33 * 4);
    }

    #[test]
    fn padding_reaches_the_size_and_changes_no_contents() {
        // Sizes just under a step leave no room for the smallest piece of padding.
        for len in (0..200).chain([9_000, 300_000, 1_100_000]) {
            let mut plain = vec![0; 1024 + len];
            ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut plain).unwrap();
            for filter in [Filter::Gzip, Filter::Xz, Filter::Zstd] {
                if filter != Filter::Gzip && len > 0 && len < 190 {
                    continue;
                }
                let format = Format::Tar(filter);
                let mut file = Vec::new();
                let index = filter
                    .encode_archive_with_index(
                        &mut file,
                        None,
                        |output| Ok(output.write_all(&plain)?),
                        || {},
                    )
                    .unwrap();
                let written = file.len() as u64;
                pad(format, index, written, &mut file).unwrap();
                let size = file.len() as u64;
                assert_eq!(size, padded_size(size), "{filter:?} {len}");
                assert!(
                    size <= padded_size(written + 100).max(8192),
                    "{filter:?} {len}"
                );
                let mut decoded = Vec::new();
                filter
                    .decoder(&file[..])
                    .unwrap()
                    .read_to_end(&mut decoded)
                    .unwrap();
                assert!(decoded == plain, "{filter:?} {len}");
            }
        }
    }
}
