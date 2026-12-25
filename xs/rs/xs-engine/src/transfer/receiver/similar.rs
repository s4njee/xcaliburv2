//! What a new file may be sent as changes to: with `--fuzzy` (P2-10), the file in its folder that
//! it is most likely a later version of; with `--detect-renames` (UX-U9), one of the same size and
//! time anywhere in the destination.
//!
//! Neither is trusted: the file is compared as an older version of its own is, block by block,
//! and only what differs is sent. The other file stays as it is until `--delete` removes it, which
//! happens after everything is in place.

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::delta::DELTA_THRESHOLD;

/// Below this a file has no delta (`delta::destination_basis`).
const SMALLEST: i64 = 1024;
/// The most pairs of names compared in one folder. Past this only size and time decide.
const MOST_PAIRS: usize = 20_000_000;

/// How alike two names are: the bytes they share at the start and at the end, if those are at
/// least half of the longer name.
fn likeness(a: &[u8], b: &[u8]) -> Option<usize> {
    let start = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let end = a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(a, b)| a == b).count();
    let same = start + end;
    (same * 2 >= a.len().max(b.len())).then_some(same)
}

/// For each of `new` (index, name, size, time): a file in `folder` of the same size and time,
/// which is likely the same one renamed, or else the one whose name is most alike.
pub(super) fn find<'a>(folder: &Path, new: impl Iterator<Item = (u32, &'a [u8], i64, i64)>) -> HashMap<u32, OsString> {
    let new: Vec<_> = new.filter(|&(_, _, size, _)| size >= SMALLEST).collect();
    let mut found = HashMap::new();
    if new.is_empty() {
        return found;
    }
    let Ok(folder) = std::fs::read_dir(folder) else { return found };
    let mut here: Vec<(OsString, i64, i64)> = folder
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok().filter(|meta| meta.is_file() && meta.size() >= SMALLEST as u64)?;
            Some((entry.file_name(), i64::try_from(meta.size()).ok()?, meta.mtime()))
        })
        .collect();
    // The same choice whatever order the folder is read in.
    here.sort();
    let same: HashMap<(i64, i64), &OsString> = here.iter().rev().map(|(name, size, time)| ((*size, *time), name)).collect();
    let by_name = here.len().saturating_mul(new.len()) <= MOST_PAIRS;
    for (index, name, size, time) in new {
        let alike = || {
            let alike = here.iter().filter_map(|(other, _, _)| Some((likeness(name, other.as_bytes())?, other)));
            alike.max_by_key(|&(alike, _)| alike).map(|(_, other)| other)
        };
        let chosen = same.get(&(size, time)).copied().or_else(|| by_name.then(alike).flatten());
        if let Some(chosen) = chosen {
            found.insert(index, chosen.clone());
        }
    }
    found
}

/// The destination's files that may be compared, by size and time: folder and name.
#[derive(Default)]
pub(super) struct Index {
    folders: Vec<PathBuf>,
    files: HashMap<(i64, i64), Vec<(usize, OsString)>>,
}

impl Index {
    /// The files below `root`, without following a link out of it. What cannot be read is only
    /// not found.
    fn of(root: &Path) -> Index {
        let mut index = Index::default();
        let mut left = vec![root.to_path_buf()];
        while let Some(folder) = left.pop() {
            let Ok(entries) = std::fs::read_dir(&folder) else { continue };
            let at = index.folders.len();
            for entry in entries.flatten() {
                let Ok(meta) = entry.metadata() else { continue };
                if meta.is_dir() {
                    let own = [crate::trash::DIR.as_bytes(), crate::protocol::KEEP_LARGE_DIR];
                    if !own.contains(&entry.file_name().as_bytes()) {
                        left.push(entry.path());
                    }
                } else if meta.is_file() && meta.size() > DELTA_THRESHOLD as u64 {
                    let Ok(size) = i64::try_from(meta.size()) else { continue };
                    index.files.entry((size, meta.mtime())).or_default().push((at, entry.file_name()));
                }
            }
            index.folders.push(folder);
        }
        index
    }

    /// The file of this size and time whose name, and then whose folder, is most alike.
    fn best(&self, rel: &[u8], name: &[u8], size: i64, time: i64) -> Option<PathBuf> {
        /// Files that share a size and a time, as unpacked ones may, are looked through only so far.
        const LOOKED_AT: usize = 1000;
        let shared_end =
            |folder: &Path| folder.as_os_str().as_bytes().iter().rev().zip(rel.iter().rev()).take_while(|(a, b)| a == b).count();
        let alike = |(at, other): &&(usize, OsString)| {
            (other.as_bytes() == name, likeness(name, other.as_bytes()), shared_end(&self.folders[*at]))
        };
        let (at, other) = self.files.get(&(size, time))?.iter().take(LOOKED_AT).max_by_key(alike)?;
        Some(self.folders[*at].join(other))
    }
}

/// For each of `new`, in the folder `rel` of `root`: a file of the same size and time. The
/// destination is looked through when the first new file comes.
pub(super) fn find_moved<'a>(
    index: &OnceLock<Index>,
    root: &Path,
    rel: &[u8],
    new: impl Iterator<Item = (u32, &'a [u8], i64, i64)>,
) -> HashMap<u32, OsString> {
    let mut found = HashMap::new();
    // A smaller one is always sent whole, which takes no longer than asking.
    for (at, name, size, time) in new.filter(|&(_, _, size, _)| size > DELTA_THRESHOLD) {
        // A whole path, which is not taken for one inside the new file's folder.
        let index = index.get_or_init(|| std::path::absolute(root).map_or_else(|_| Index::default(), |root| Index::of(&root)));
        if let Some(path) = index.best(rel, name, size, time) {
            found.insert(at, path.into_os_string());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_later_version_is_alike() {
        assert_eq!(likeness(b"app.log.1", b"app.log.2"), Some(8));
        assert_eq!(likeness(b"v1-disk.iso", b"v2-disk.iso"), Some(10));
        assert_eq!(likeness(b"aaa", b"aaaa"), Some(3));
        assert_eq!(likeness(b"notes.txt", b"photo.jpg"), None);
    }
}
