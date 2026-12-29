//! Parts of the tar that some sources would become, without writing the rest of it.

use super::volume::BLOCK;
use super::{inode, set_source_metadata};
use crate::archive::stored_member_bytes;
use crate::codec::{Choice, Estimate, Filter};
use crate::entry::{Kind, Source};
use crate::error::Result;
use crate::platform::FileReadAt;
use std::collections::HashSet;
use std::time::Duration;
use tar::{EntryType, Header};

struct Sample<'a> {
    sources: &'a [Source],
    /// Where each member starts, whether it has contents, and at last where the tar ends.
    starts: Vec<(u64, bool)>,
}

/// The longest name that fits in a header.
const NAME: usize = 100;

fn head(source: &Source) -> u64 {
    let name = stored_member_bytes(&source.entry.path).len() as u64;
    // A longer one is a member of its own.
    let long = if name > NAME as u64 {
        BLOCK + name.next_multiple_of(BLOCK)
    } else {
        0
    };
    BLOCK + long
}

impl<'a> Sample<'a> {
    fn new(sources: &'a [Source]) -> Self {
        let mut linked = HashSet::new();
        let mut starts = Vec::with_capacity(sources.len() + 1);
        let mut at = 0u64;
        for source in sources {
            let stored = matches!(source.entry.kind, Kind::File)
                && inode(source).is_none_or(|key| linked.insert(key));
            starts.push((at, stored));
            let size = if stored { source.entry.size } else { 0 };
            let size = size.checked_next_multiple_of(BLOCK).unwrap_or(size);
            at = at.saturating_add(head(source)).saturating_add(size);
        }
        starts.push((at, false));
        Self { sources, starts }
    }

    fn total(&self) -> u64 {
        self.starts.last().map_or(0, |&(end, _)| end)
    }

    fn head(&self, index: usize) -> Vec<u8> {
        let source = &self.sources[index];
        let mut header = Header::new_gnu();
        set_source_metadata(&mut header, source);
        let stored = self.starts[index].1;
        header.set_size(if stored { source.entry.size } else { 0 });
        header.set_entry_type(match &source.entry.kind {
            Kind::Directory => EntryType::Directory,
            Kind::Symlink(_) => EntryType::Symlink,
            _ if stored => EntryType::Regular,
            _ => EntryType::Link,
        });
        let name = stored_member_bytes(&source.entry.path);
        let mut data = Vec::new();
        if name.len() > NAME {
            data.extend_from_slice(header.as_bytes());
            data.extend_from_slice(&name);
            data.resize(data.len().next_multiple_of(BLOCK as usize), 0);
        }
        let short = &name[..name.len().min(NAME)];
        header.as_old_mut().name[..short.len()].copy_from_slice(short);
        header.set_cksum();
        data.extend_from_slice(header.as_bytes());
        data
    }

    /// The `size` bytes at `offset`. What can't be read is zeros: creating the archive says why.
    fn read(&self, offset: u64, size: usize) -> Vec<u8> {
        let mut data = vec![0; size];
        let end = offset + size as u64;
        let first = self.starts.partition_point(|&(start, _)| start <= offset) - 1;
        for (index, source) in self.sources.iter().enumerate().skip(first) {
            let (start, stored) = self.starts[index];
            if start >= end {
                break;
            }
            let head = self.head(index);
            let contents = start + head.len() as u64;
            // The part of the header that is in the window.
            let from = offset.max(start);
            let to = end.min(contents);
            if from < to {
                data[(from - offset) as usize..(to - offset) as usize]
                    .copy_from_slice(&head[(from - start) as usize..(to - start) as usize]);
            }
            let from = offset.max(contents);
            let to = end.min(contents + source.entry.size);
            if stored
                && from < to
                && let Ok(file) = source.open()
            {
                let mut part = &mut data[(from - offset) as usize..(to - offset) as usize];
                let mut at = from - contents;
                while !part.is_empty() {
                    match file.read_at(part, at) {
                        Ok(0) | Err(_) => break,
                        Ok(count) => {
                            part = &mut part[count..];
                            at += count as u64;
                        }
                    }
                }
            }
        }
        data
    }
}

/// How large a compressed tar of `sources` will be and how long writing it takes. Looks at samples
/// of them for about `patience`.
pub fn estimate(
    sources: &[Source],
    filter: Filter,
    level: Option<u32>,
    patience: Duration,
) -> Result<Estimate> {
    let sample = Sample::new(sources);
    crate::codec::estimate(filter, level, sample.total(), patience, |offset, size| {
        Ok(sample.read(offset, size))
    })
}

/// The level of `filter` that makes a tar of `sources` smallest among those that write it within
/// `budget` from now. Measures the levels on samples of the sources, in a small part of that time.
pub fn fit(sources: &[Source], filter: Filter, budget: Duration) -> Result<Choice> {
    let sample = Sample::new(sources);
    crate::codec::fit(filter, sample.total(), budget, |offset, size| {
        Ok(sample.read(offset, size))
    })
}
