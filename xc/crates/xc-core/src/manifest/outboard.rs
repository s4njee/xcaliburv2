//! Pre-order Bao parent pairs with power-of-two groups of BLAKE3 chunks.

use super::{Algorithm, Hashers, Kind, Member};
use crate::{Error, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use blake3::hazmat::{
    ChainingValue, HasherExt, Mode, merge_subtrees_non_root, merge_subtrees_root,
};
use serde_json::Value;
use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::Range;

/// Manifest extension key for the grouped BLAKE3 outboard.
pub const OUTBOARD_EXTENSION: &str = "xc.blake3-outboard";
pub const THRESHOLD: u64 = 64 << 20;
const MIN_GROUP_SIZE: u64 = 64 << 10;
// At most 512 KiB of parent pairs before base64 encoding.
const MAX_GROUPS: u64 = 8192;
const PAIR_BYTES: usize = 64;

fn group_size(size: u64) -> u64 {
    size.div_ceil(MAX_GROUPS)
        .max(MIN_GROUP_SIZE)
        .next_power_of_two()
}

fn split(groups: usize) -> usize {
    groups.next_power_of_two() / 2
}

fn split_pair(bytes: &[u8]) -> (&ChainingValue, &ChainingValue) {
    let (left, right) = bytes.split_at(32);
    (left.try_into().unwrap(), right.try_into().unwrap())
}

pub(super) struct Builder {
    size: u64,
    group_size: u64,
    offset: u64,
    group: blake3::Hasher,
    leaves: Vec<ChainingValue>,
    overflow: bool,
}

impl Builder {
    pub(super) fn new(size: u64) -> Self {
        let group_size = group_size(size);
        Self {
            size,
            group_size,
            offset: 0,
            group: blake3::Hasher::new(),
            leaves: Vec::with_capacity(size.div_ceil(group_size) as usize),
            overflow: false,
        }
    }

    pub(super) fn update(&mut self, mut bytes: &[u8]) {
        while self.offset < self.size && !bytes.is_empty() {
            let boundary =
                (self.group_size - self.offset % self.group_size).min(self.size - self.offset);
            let len = boundary.min(bytes.len() as u64) as usize;
            self.group.update(&bytes[..len]);
            self.offset += len as u64;
            bytes = &bytes[len..];
            if len as u64 == boundary {
                self.leaves.push(self.group.finalize_non_root());
                if self.offset < self.size {
                    self.group = blake3::Hasher::new();
                    self.group.set_input_offset(self.offset);
                }
            }
        }
        self.overflow |= !bytes.is_empty();
    }

    pub(super) fn finish(self) -> Result<(blake3::Hash, Value)> {
        if self.offset != self.size || self.overflow {
            return Err(Error::corrupt(
                "member size changed while building its BLAKE3 outboard",
            ));
        }
        let mut pairs = vec![0; (self.leaves.len() - 1) * PAIR_BYTES];
        write_pairs(&self.leaves, &mut pairs);
        let (left, right) = split_pair(&pairs[..PAIR_BYTES]);
        let root = merge_subtrees_root(left, right, Mode::Hash);
        Ok((root, STANDARD.encode(pairs).into()))
    }
}

fn write_pairs(leaves: &[ChainingValue], output: &mut [u8]) -> ChainingValue {
    if let [leaf] = leaves {
        return *leaf;
    }
    let (left, right) = leaves.split_at(split(leaves.len()));
    let (pair, children) = output.split_at_mut(PAIR_BYTES);
    let (left_bytes, right_bytes) = children.split_at_mut((left.len() - 1) * PAIR_BYTES);
    let left = write_pairs(left, left_bytes);
    let right = write_pairs(right, right_bytes);
    pair[..32].copy_from_slice(&left);
    pair[32..].copy_from_slice(&right);
    merge_subtrees_non_root(&left, &right, Mode::Hash)
}

/// Verify and copy a range of a regular member. The caller must keep output
/// staged until this succeeds. A full read can use the ordinary member digests.
pub fn copy_verified(
    input: &mut (impl Read + Seek),
    member: &Member,
    range: Range<u64>,
    staged: &mut impl Write,
) -> Result<()> {
    if member.kind != Kind::File || range.start > range.end || range.end > member.size {
        return Err(Error::invalid_request(
            "invalid range for verified member read",
        ));
    }
    if let Some(value) = member.extensions.get(OUTBOARD_EXTENSION) {
        return copy_with_outboard(input, member, range, value, staged);
    }
    if member.size > THRESHOLD && range != (0..member.size) {
        return Err(Error::invalid_request(
            "verifying a range of this member needs a manifest created with --outboard",
        ));
    }
    let algorithms: Vec<_> = member.digests.keys().copied().collect();
    if algorithms.is_empty() {
        return Err(Error::corrupt("manifest has no member digests"));
    }
    let mut hashes = Hashers::new(&algorithms);
    let mut buffer = [0; 64 << 10];
    input.seek(SeekFrom::Start(0))?;
    copy_clipped(
        input,
        0..member.size,
        &range,
        staged,
        &mut buffer,
        |bytes| {
            crate::stream::tap::Tap::update(&mut hashes, bytes);
        },
    )?;
    if crate::stream::tap::Tap::finish(hashes) != member.digests {
        return Err(Error::corrupt("manifest member digest mismatch"));
    }
    Ok(())
}

fn copy_with_outboard(
    input: &mut (impl Read + Seek),
    member: &Member,
    range: Range<u64>,
    value: &Value,
    staged: &mut impl Write,
) -> Result<()> {
    let invalid = || Error::corrupt("invalid BLAKE3 member outboard");
    if member.size <= THRESHOLD {
        return Err(invalid());
    }
    let group_size = group_size(member.size);
    let groups = member.size.div_ceil(group_size) as usize;
    let raw_len = (groups - 1) * PAIR_BYTES;
    let encoded = value.as_str().ok_or_else(invalid)?;
    if encoded.len() != raw_len.div_ceil(3) * 4 {
        return Err(invalid());
    }
    let pairs = STANDARD.decode(encoded).map_err(|_| invalid())?;
    if pairs.len() != raw_len {
        return Err(invalid());
    }
    let (left, right) = split_pair(&pairs[..PAIR_BYTES]);
    let root = merge_subtrees_root(left, right, Mode::Hash);
    let expected = member.digests.get(&Algorithm::Blake3).ok_or_else(invalid)?;
    if root.to_hex().as_str() != expected {
        return Err(invalid());
    }

    let mut buffer = [0; 64 << 10];
    if range.is_empty() {
        return Ok(());
    }
    let start = range.start / group_size;
    let end = range.end.div_ceil(group_size);
    input.seek(SeekFrom::Start(start * group_size))?;
    for group in start..end {
        let offset = group * group_size;
        let limit = offset.saturating_add(group_size).min(member.size);
        let mut hash = blake3::Hasher::new();
        hash.set_input_offset(offset);
        copy_clipped(input, offset..limit, &range, staged, &mut buffer, |bytes| {
            hash.update(bytes);
        })?;
        let (pair, _) = pairs.split_at(PAIR_BYTES);
        let (left, right) = split_pair(pair);
        let left_groups = split(groups);
        let leaf = hash.finalize_non_root();
        let verified = if (group as usize) < left_groups {
            matches_leaf(
                &pairs[PAIR_BYTES..left_groups * PAIR_BYTES],
                left_groups,
                group as usize,
                left,
                &leaf,
            )
        } else {
            matches_leaf(
                &pairs[left_groups * PAIR_BYTES..],
                groups - left_groups,
                group as usize - left_groups,
                right,
                &leaf,
            )
        };
        if !verified {
            return Err(Error::corrupt("BLAKE3 member range verification failed"));
        }
    }
    Ok(())
}

fn matches_leaf(
    bytes: &[u8],
    groups: usize,
    index: usize,
    expected: &ChainingValue,
    leaf: &ChainingValue,
) -> bool {
    if groups == 1 {
        return expected == leaf;
    }
    let (left, right) = split_pair(&bytes[..PAIR_BYTES]);
    if &merge_subtrees_non_root(left, right, Mode::Hash) != expected {
        return false;
    }
    let left_groups = split(groups);
    if index < left_groups {
        matches_leaf(
            &bytes[PAIR_BYTES..left_groups * PAIR_BYTES],
            left_groups,
            index,
            left,
            leaf,
        )
    } else {
        matches_leaf(
            &bytes[left_groups * PAIR_BYTES..],
            groups - left_groups,
            index - left_groups,
            right,
            leaf,
        )
    }
}

fn copy_clipped(
    input: &mut impl Read,
    span: Range<u64>,
    requested: &Range<u64>,
    staged: &mut impl Write,
    buffer: &mut [u8],
    mut hash: impl FnMut(&[u8]),
) -> Result<()> {
    let mut offset = span.start;
    while offset < span.end {
        crate::check_interrupt()?;
        let len = (span.end - offset).min(buffer.len() as u64) as usize;
        let bytes = &mut buffer[..len];
        input.read_exact(bytes)?;
        hash(bytes);
        let start = requested.start.max(offset);
        let end = requested.end.min(offset + len as u64);
        if start < end {
            staged.write_all(&bytes[(start - offset) as usize..(end - offset) as usize])?;
        }
        offset += len as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Cursor};

    #[test]
    fn requested_groups_match_blake3_root_and_bound_payload_io() {
        struct Counted {
            data: Cursor<Vec<u8>>,
            bytes_read: usize,
        }

        impl Read for Counted {
            fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
                let count = self.data.read(bytes)?;
                self.bytes_read += count;
                Ok(count)
            }
        }

        impl Seek for Counted {
            fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
                self.data.seek(position)
            }
        }

        let group = MIN_GROUP_SIZE as usize;
        let size = THRESHOLD as usize + group * 2 + 7;
        let mut data = vec![0; size];
        data[group - 1..group + 2].copy_from_slice(b"abc");
        data[size - 4..].copy_from_slice(b"tail");
        let mut builder = Builder::new(size as u64);
        for bytes in data.chunks(9251) {
            builder.update(bytes);
        }
        let (root, outboard) = builder.finish().unwrap();
        assert_eq!(root, blake3::hash(&data));
        let mut member = Member {
            atime: None,
            ctime: None,
            digests: [(Algorithm::Blake3, root.to_hex().to_string())].into(),
            extensions: [(OUTBOARD_EXTENSION.into(), outboard)].into(),
            gid: None,
            kind: Kind::File,
            link: None,
            mode: None,
            mtime: None,
            path: "member".into(),
            size: size as u64,
            uid: None,
        };
        let mut input = Counted {
            data: Cursor::new(data),
            bytes_read: 0,
        };
        let mut output = Vec::new();
        let range = group as u64 - 1..group as u64 + 2;
        copy_verified(&mut input, &member, range.clone(), &mut output).unwrap();
        assert_eq!(output, b"abc");
        assert_eq!(input.bytes_read, group * 2);

        output.clear();
        input.bytes_read = 0;
        copy_verified(
            &mut input,
            &member,
            size as u64 - 4..size as u64,
            &mut output,
        )
        .unwrap();
        assert_eq!(output, b"tail");
        assert_eq!(input.bytes_read, 7);

        // Unreturned bytes in a requested group are also covered.
        input.data.get_mut()[group * 2 - 1] ^= 1;
        assert!(copy_verified(&mut input, &member, range.clone(), &mut io::sink()).is_err());
        input.data.get_mut()[group * 2 - 1] ^= 1;

        // A correct top-level pair does not make a tampered descendant valid.
        let value = member.extensions.get_mut(OUTBOARD_EXTENSION).unwrap();
        let mut pairs = STANDARD.decode(value.as_str().unwrap()).unwrap();
        pairs[PAIR_BYTES] ^= 1;
        *value = STANDARD.encode(pairs).into();
        assert!(copy_verified(&mut input, &member, range, &mut io::sink()).is_err());
    }
}
