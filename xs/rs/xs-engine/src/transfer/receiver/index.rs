//! `--dest-index` (FEAT-F2 in xs/backlog.md): what the destination held when the last
//! clean run ended, so a directory that has not changed since need not be read again.
//!
//! The index keeps each directory's listing, its entries' metadata as the receiver compares
//! it, and the directory's own identity: device, inode and change time. A directory's change
//! time moves whenever a name in it is added, removed or renamed, and nothing can set it
//! back. So when a directory still has the identity the index recorded, its names are the
//! ones recorded, and one `stat` of the directory stands for reading it and every entry.
//!
//! What a directory's change time does not see is a file changed under its own name: its
//! contents written in place, or its mode, owner or times set. xs never does that
//! between runs (it replaces a file by renaming a new one over it), and when it sets
//! attributes, the directory is listed again at the end. Anything else that writes into the
//! destination must not do so, or the next run trusts a stale entry; docs/features.md and
//! docs/zfs.md say so where the option is described.
//!
//! The index is taken away at the start of every run that writes to the destination
//! (registry.rs), and written back only after a run that ended with code 0.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use xs_wire::{Decoder, Encoder};

use crate::protocol::{EntryMeta, Options, T_DIR, T_LNK, T_REG};
use crate::transfer::event::wanted_perms;
use crate::transfer::file::{destination_listing, Stat};

const VERSION: u64 = 1;

/// What identifies a directory's set of names: it, and its change time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DirKey {
    dev: u64,
    ino: u64,
    ctime: i64,
    ctime_nsec: i64,
}

impl DirKey {
    pub(super) fn of(metadata: &fs::Metadata) -> DirKey {
        DirKey { dev: metadata.dev(), ino: metadata.ino(), ctime: metadata.ctime(), ctime_nsec: metadata.ctime_nsec() }
    }
}

pub(super) type Listing = BTreeMap<Vec<u8>, Stat>;

struct Indexed {
    key: DirKey,
    entries: Listing,
}

/// One directory this run listed: what the index needs to describe it afterwards.
struct Visit {
    rel: Vec<u8>,
    path: PathBuf,
    /// Its identity when it was listed, and its listing if nothing in it changed since.
    unchanged: Option<(DirKey, Listing)>,
    /// This run opened it up to work in and put its mode back: its change time moved, by
    /// this run's doing, and its names did not.
    reopened: bool,
}

pub(super) struct DestIndex {
    /// The last clean run's index; each directory is taken out as this run lists it.
    old: Mutex<HashMap<Vec<u8>, Indexed>>,
    visits: Mutex<Vec<Visit>>,
    pub(super) hits: AtomicU64,
    pub(super) misses: AtomicU64,
}

impl DestIndex {
    /// The index from `body` (registry.rs), or an empty one when there is none or it does
    /// not read cleanly.
    pub(super) fn load(body: Option<&[u8]>) -> DestIndex {
        let old = body.and_then(|body| decode(body).ok()).unwrap_or_default();
        DestIndex { old: Mutex::new(old), visits: Mutex::new(Vec::new()), hits: AtomicU64::new(0), misses: AtomicU64::new(0) }
    }

    /// A directory's listing: the index's, when the directory (whose `metadata` the caller
    /// has just read) is the one it recorded; else read from the disk. Also its identity.
    pub(super) fn listing(&self, rel: &[u8], path: &Path, metadata: Option<&fs::Metadata>) -> (Listing, Option<DirKey>) {
        let key = metadata.map(DirKey::of);
        let indexed = self.old.lock().unwrap().remove(rel);
        if let (Some(indexed), Some(key)) = (indexed, key) {
            if indexed.key == key {
                self.hits.fetch_add(1, Ordering::Relaxed);
                return (indexed.entries, Some(key));
            }
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        (destination_listing(path), key)
    }

    /// After a directory's pass: `unchanged` when this run wrote nothing in it, with the
    /// identity and listing it had, which then still hold.
    pub(super) fn visited(&self, rel: Vec<u8>, path: PathBuf, unchanged: Option<(DirKey, Listing)>, reopened: bool) {
        self.visits.lock().unwrap().push(Visit { rel, path, unchanged, reopened });
    }

    /// After a run that ended with code 0, once everything is in place: the index of the
    /// destination as it is now. Directories this run did not list keep what the last index
    /// said of them, unless their parent no longer has them.
    pub(super) fn finish(&self) -> Vec<u8> {
        let mut dirs: BTreeMap<Vec<u8>, Indexed> = std::mem::take(&mut *self.old.lock().unwrap()).into_iter().collect();
        let mut fresh: Vec<(Vec<u8>, Stat)> = Vec::new();
        for visit in std::mem::take(&mut *self.visits.lock().unwrap()) {
            // The root as the destination names it, through a symlink; the rest as they are.
            let metadata = if visit.rel.is_empty() { fs::metadata(&visit.path) } else { fs::symlink_metadata(&visit.path) };
            let Ok(metadata) = metadata else {
                dirs.remove(&visit.rel);
                continue;
            };
            let key = DirKey::of(&metadata);
            let entries = match visit.unchanged {
                Some((before, entries)) if before == key || visit.reopened => entries,
                // Something here was made, replaced, removed or given new attributes.
                _ => destination_listing(&visit.path),
            };
            fresh.push((visit.rel.clone(), Stat::from(&metadata)));
            dirs.insert(visit.rel, Indexed { key, entries });
        }
        // A subdirectory's own attributes change after its parent is listed (its contents
        // arrive, then its times are set): its entry in the parent is what it is now.
        for (rel, stat) in fresh {
            if rel.is_empty() {
                continue;
            }
            let (parent, name) = split(&rel);
            if let Some(entry) = dirs.get_mut(parent).and_then(|dir| dir.entries.get_mut(name)) {
                *entry = stat;
            }
        }
        // Drop what is no longer there: a directory whose parent, as indexed, lacks it.
        let rels: Vec<Vec<u8>> = dirs.keys().cloned().collect();
        for rel in rels {
            if rel.is_empty() {
                continue;
            }
            let (parent, name) = split(&rel);
            let kept = dirs.get(parent).is_some_and(|dir| dir.entries.get(name).is_some_and(Stat::is_dir));
            if !kept {
                dirs.remove(&rel);
            }
        }
        encode(&dirs)
    }
}

fn split(rel: &[u8]) -> (&[u8], &[u8]) {
    match rel.iter().rposition(|&b| b == b'/') {
        Some(at) => (&rel[..at], &rel[at + 1..]),
        None => (b"", rel),
    }
}

/// Whether an entry already matched the source before this pass, so that nothing about it
/// was written. Only what the index keeps counts here; contents, symlink targets, xattrs
/// and ACLs, when changed, replace the entry or are read from the disk on every run.
pub(super) fn untouched(opts: &Options, before: Option<&Stat>, entry: &EntryMeta) -> bool {
    let Some(before) = before else { return false };
    if before.kind() != entry.kind {
        return false;
    }
    if entry.kind == T_DIR {
        // Its own attributes are its own pass's.
        return true;
    }
    if entry.kind == T_REG && before.len() as i64 != entry.size {
        return false;
    }
    let preserve_mtime = opts.preserve_mtime(entry.kind);
    let mtime_compared = preserve_mtime || (entry.kind == T_REG && !opts.size_only);
    if mtime_compared && before.mtime() != entry.attrs.mtime {
        return false;
    }
    if preserve_mtime && opts.checksum && before.mtime_nsec() != entry.attrs.mtime_ns as i64 {
        return false;
    }
    if entry.kind != T_LNK
        && wanted_perms(opts, entry.kind, before, entry.attrs.mode).is_some_and(|mode| before.mode() & 0o7777 != mode)
    {
        return false;
    }
    let (uid, gid) = crate::idmap::targets(opts, &entry.attrs);
    uid.is_none_or(|id| before.uid() == id) && gid.is_none_or(|id| before.gid() == id)
}

fn encode(dirs: &BTreeMap<Vec<u8>, Indexed>) -> Vec<u8> {
    let mut e = Encoder::new();
    e.var(VERSION).var(dirs.len() as u64);
    for (rel, dir) in dirs {
        e.str(rel).var(dir.key.dev).var(dir.key.ino).svar(dir.key.ctime).svar(dir.key.ctime_nsec);
        e.var(dir.entries.len() as u64);
        for (name, stat) in &dir.entries {
            e.str(name);
            stat.put(&mut e);
        }
    }
    let sum = crate::ffi::xxh3_64(&e.bytes);
    e.raw(&sum.to_le_bytes());
    e.bytes
}

#[cfg(fuzzing)]
pub(in crate::transfer) fn fuzz_decode(body: &[u8]) {
    let _ = decode(body);
}

fn decode(body: &[u8]) -> Result<HashMap<Vec<u8>, Indexed>, xs_wire::DecodeError> {
    let bad = |text: &str| xs_wire::DecodeError::Invalid(text.into());
    let (data, sum) = body.split_at(body.len().checked_sub(8).ok_or_else(|| bad("index too short"))?);
    if crate::ffi::xxh3_64(data).to_le_bytes() != sum {
        return Err(bad("index checksum"));
    }
    let mut d = Decoder::new(data);
    if d.var()? != VERSION {
        return Err(bad("index version"));
    }
    let count = d.var()?;
    let mut dirs = HashMap::new();
    for _ in 0..count {
        let rel = d.str()?.to_vec();
        let key = DirKey { dev: d.var()?, ino: d.var()?, ctime: d.svar()?, ctime_nsec: d.svar()? };
        let mut entries = BTreeMap::new();
        for _ in 0..d.var()? {
            let name = d.str()?.to_vec();
            entries.insert(name, Stat::get(&mut d)?);
        }
        dirs.insert(rel, Indexed { key, entries });
    }
    if !d.is_empty() {
        return Err(bad("index trailing bytes"));
    }
    Ok(dirs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_index_round_trips_and_a_damaged_one_is_refused() {
        let dir = std::env::temp_dir().join(format!("xs-index-unit-{}", std::process::id()));
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("file"), b"x").unwrap();
        let metadata = fs::symlink_metadata(&dir).unwrap();
        let mut dirs = BTreeMap::new();
        dirs.insert(Vec::new(), Indexed { key: DirKey::of(&metadata), entries: destination_listing(&dir) });
        let body = encode(&dirs);
        let back = decode(&body).unwrap();
        let root = &back[&Vec::new()];
        assert_eq!(root.key, DirKey::of(&metadata));
        assert_eq!(root.entries.keys().cloned().collect::<Vec<_>>(), vec![b"file".to_vec(), b"sub".to_vec()]);
        assert_eq!(root.entries[&b"file".to_vec()].len(), 1);
        let mut damaged = body.clone();
        damaged[3] ^= 1;
        assert!(decode(&damaged).is_err());
        assert!(decode(&body[..4]).is_err());
        // An index that does not read is an empty one: everything is listed.
        let index = DestIndex::load(Some(&damaged));
        let (listing, _) = index.listing(b"", &dir, Some(&metadata));
        assert_eq!(listing.len(), 2);
        assert_eq!(index.misses.load(Ordering::Relaxed), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_whose_names_changed_is_read_again() {
        let dir = std::env::temp_dir().join(format!("xs-index-unit2-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a"), b"x").unwrap();
        let metadata = fs::symlink_metadata(&dir).unwrap();
        let mut dirs = BTreeMap::new();
        dirs.insert(Vec::new(), Indexed { key: DirKey::of(&metadata), entries: destination_listing(&dir) });
        let body = encode(&dirs);
        let index = DestIndex::load(Some(&body));
        let (listing, _) = index.listing(b"", &dir, Some(&metadata));
        assert_eq!(listing.len(), 1);
        assert_eq!(index.hits.load(Ordering::Relaxed), 1);
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(dir.join("b"), b"y").unwrap();
        let index = DestIndex::load(Some(&body));
        let metadata = fs::symlink_metadata(&dir).unwrap();
        let (listing, _) = index.listing(b"", &dir, Some(&metadata));
        assert_eq!(listing.len(), 2);
        assert_eq!(index.misses.load(Ordering::Relaxed), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
