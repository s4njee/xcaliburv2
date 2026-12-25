//! How a path in an archive can go on, for a shell's Tab (USE-3).

use super::source::Identity;
use super::{ArchiveIndex, EntryKind, OpenOptions};
use crate::archive::Format;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::Path;

/// An archive that is not in the cache is read up to this size. ZIP and 7z have a directory, so
/// they are read at any size.
const QUICK: u64 = 16 << 20;

/// `typed` with the next part of each path that begins with it, with `/` after a folder. None
/// when that would take long, or needs a password. `typed` can begin with `./`, whether or not
/// the archive's names do.
#[doc(hidden)]
pub fn next_parts(
    archive: &Path,
    typed: &[u8],
    options: &OpenOptions,
) -> Option<BTreeSet<Vec<u8>>> {
    let metadata = fs::metadata(archive).ok()?;
    if !metadata.is_file() {
        return None;
    }
    if let Some(cache) = options.validated_cache() {
        let identity = Identity::of(&File::open(archive).ok()?).ok()?;
        let canonical = fs::canonicalize(archive).ok()?;
        match cache.next_parts(&canonical, &identity, typed) {
            Some((Format::Tar(_), found)) => return Some(found),
            // How the names of others read is guessed from all of them.
            Some(_) => {}
            None => slow_unless_small(archive, metadata.len())?,
        }
    } else {
        slow_unless_small(archive, metadata.len())?;
    }
    let index = ArchiveIndex::open_with(archive, options).ok()?;
    let mut parts = Parts::new(typed);
    for entry in index.entries() {
        let is_folder = entry.kind == EntryKind::Directory;
        parts.add(entry.name.as_bytes(), is_folder);
    }
    Some(parts.found)
}

fn slow_unless_small(archive: &Path, size: u64) -> Option<()> {
    let has_directory = matches!(
        Format::from_path(archive),
        Some(Format::Zip | Format::SevenZip)
    );
    (size <= QUICK || has_directory).then_some(())
}

pub(super) struct Parts<'a> {
    typed: &'a [u8],
    /// How much of `typed` names are compared with, and where its last part starts.
    dots: usize,
    folder: usize,
    /// Many names in a row are in the same folder.
    last: Vec<u8>,
    pub(super) found: BTreeSet<Vec<u8>>,
}

impl<'a> Parts<'a> {
    pub(super) fn new(typed: &'a [u8]) -> Self {
        Self {
            typed,
            dots: if typed.starts_with(b"./") { 2 } else { 0 },
            folder: (typed.iter().rposition(|&byte| byte == b'/')).map_or(0, |n| n + 1),
            last: Vec::new(),
            found: BTreeSet::new(),
        }
    }

    pub(super) fn add(&mut self, name: &[u8], is_folder: bool) {
        let name = name.strip_prefix(b"./").unwrap_or(name);
        if !name.starts_with(&self.typed[self.dots..]) {
            return;
        }
        let part = &name[self.folder - self.dots..];
        if !self.last.is_empty() && part.starts_with(&self.last) {
            return;
        }
        let end = memchr::memchr(b'/', part);
        let mut part = part[..end.map_or(part.len(), |n| n + 1)].to_vec();
        if end.is_none() && is_folder {
            part.push(b'/');
        }
        if part.is_empty() || part == b"/" {
            return;
        }
        // None that would confuse a terminal, or that could not be typed.
        let odd = |c: char| c.is_control() || c == char::REPLACEMENT_CHARACTER;
        if String::from_utf8_lossy(&part).contains(odd) {
            return;
        }
        if part.ends_with(b"/") {
            self.last.clone_from(&part);
        }
        (self.found).insert([&self.typed[..self.folder], &part].concat());
    }
}
