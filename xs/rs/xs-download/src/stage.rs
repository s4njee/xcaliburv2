use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use xxhash_rust::xxh3::Xxh3Default;

use crate::pieces::covers;

/// The XXH3-128 of a staged prefix, as the C library's `XXH3_128bits` gives it, so stage files
/// written before this crate existed still resume.
#[derive(Clone)]
pub(crate) struct PrefixHash(Xxh3Default);

impl PrefixHash {
    pub fn new() -> Self {
        Self(Xxh3Default::new())
    }

    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    /// The low and high halves, in the order the stage records them.
    pub fn digest(&self) -> [u64; 2] {
        let hash = self.0.digest128();
        [hash as u64, (hash >> 64) as u64]
    }
}

pub(crate) fn parent(path: &Path) -> &Path {
    path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."))
}

pub(crate) fn check_destination(path: &Path, overwrite: bool) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if overwrite && meta.is_file() => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "destination exists (only a regular file can be replaced with --allow-overwrite)",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn atomic_record(dir: &Path, path: &Path, data: &[u8]) -> io::Result<()> {
    let mut temp = tempfile::Builder::new().prefix(".record-").tempfile_in(dir)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

/// The first `pos` bytes of the piece that starts at `first`, and their hash.
pub(crate) struct Range {
    pub first: u64,
    pub pos: u64,
    pub hash: [u64; 2],
}

pub(crate) struct Stage {
    pub dir: PathBuf,
    lock: File,
    pub payload: File,
}

/// The private folder that holds the partial file for `dest`.
fn stage_dir(dest: &Path) -> io::Result<PathBuf> {
    let name = dest.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing output filename"))?;
    let hash = Sha256::digest(name.as_bytes());
    Ok(parent(dest).join(format!(".xs-download-{:x}.part", hash)))
}

/// The bytes an earlier run saved of the file for `dest`, which the next run checks and keeps.
/// `None` when there is no partial file, or none that can resume.
pub fn saved(dest: &Path) -> Option<u64> {
    let dir = stage_dir(dest).ok()?;
    fs::symlink_metadata(dir.join("identity")).ok()?;
    let mut bytes = 0u64;
    for entry in fs::read_dir(&dir).ok()?.flatten() {
        if entry.file_name().as_bytes().starts_with(b"range-") {
            let record = fs::read_to_string(entry.path()).ok()?;
            bytes = bytes.saturating_add(record.split_whitespace().next()?.parse().ok()?);
        }
    }
    Some(bytes)
}

/// Deletes the partial file for `dest`, if there is one. Fails while a download is writing it.
pub fn discard(dest: &Path) -> io::Result<()> {
    let dir = stage_dir(dest)?;
    match fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
        Ok(_) => {}
    }
    Stage::open(dest)?.clean();
    match fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(_) => Err(io::Error::other("could not delete the partial download")),
    }
}

/// Renames `staged` to `dest` where no rename refuses to replace and there are no hard links, as on
/// exFAT: the name is taken by an empty file first, which only this could have made.
fn claim_name(staged: &Path, dest: &Path) -> io::Result<()> {
    let claim = OpenOptions::new().write(true).create_new(true).open(dest)?.metadata()?;
    let ours = |meta: &fs::Metadata| meta.len() == 0 && (meta.dev(), meta.ino()) == (claim.dev(), claim.ino());
    let result = match fs::symlink_metadata(dest) {
        Ok(now) if ours(&now) => fs::rename(staged, dest),
        _ => Err(io::ErrorKind::AlreadyExists.into()),
    };
    if result.is_err() && fs::symlink_metadata(dest).is_ok_and(|now| ours(&now)) {
        let _ = fs::remove_file(dest);
    }
    result
}

/// The filesystem has neither a rename that refuses to replace nor hard links. macOS has two codes
/// for that; on Linux they are one.
fn no_links(e: &io::Error) -> bool {
    e.raw_os_error().is_some_and(|code| [libc::ENOTSUP, libc::EOPNOTSUPP, libc::ENOSYS, libc::EPERM].contains(&code))
}

/// Renames `staged` to `dest`, which must be free.
pub(crate) fn name_file(staged: &Path, dest: &Path) -> io::Result<()> {
    // Prefer an atomic no-replace rename, including on filesystems
    // that don't support hard links. Preserve resume data on failure.
    let mut temp = tempfile::TempPath::try_from_path(staged)?;
    temp.disable_cleanup(true);
    match temp.persist_noclobber(dest).map_err(|e| e.error) {
        Err(e) if no_links(&e) => {
            claim_name(staged, dest)?;
        }
        other => other?,
    }
    File::open(parent(dest))?.sync_all()
}

/// Whether the folder of `dest` can hold its partial file: a private folder that locks, and a
/// file written in any order whose records are replaced as it grows. Some shares and phones
/// can't. An error is one that a file there would meet too.
pub fn can_stage(dest: &Path) -> io::Result<bool> {
    let dir = stage_dir(dest)?;
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        // One from an earlier run, which was possible then.
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(true),
        Err(e) => return Err(e),
    }
    let tried: io::Result<bool> = (|| {
        let stage = Stage::open(dest)?;
        stage.payload.write_all_at(b"b", 1)?;
        stage.payload.write_all_at(b"a", 0)?;
        let mut read = [0; 2];
        stage.payload.read_exact_at(&mut read, 0)?;
        stage.payload.sync_all()?;
        stage.payload.set_len(0)?;
        stage.lock.sync_all()?;
        for record in [b"1", b"2"] {
            atomic_record(&stage.dir, &stage.dir.join("identity"), record)?;
        }
        Ok(read == *b"ab")
    })();
    // The folder was made here, so what is in it is too.
    for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let _ = fs::remove_file(entry.path());
    }
    let _ = fs::remove_dir(&dir);
    match tried {
        Err(e) if matches!(e.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded) => Err(e),
        tried => Ok(tried.unwrap_or(false)),
    }
}

impl Stage {
    pub fn open(dest: &Path) -> io::Result<Self> {
        let dir = stage_dir(dest)?;
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let lock = OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(&dir)?;
        let meta = lock.metadata()?;
        if
        // SAFETY: geteuid has no preconditions and cannot fail.
        meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "partial directory must be private and owned by the current user",
            ));
        }
        // SAFETY: lock owns a valid descriptor and is held for the entire download.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::other("could not lock partial directory (another download may be using it)"));
        }
        let named = fs::symlink_metadata(&dir)?;
        if (named.dev(), named.ino()) != (meta.dev(), meta.ino()) {
            return Err(io::Error::other("partial directory changed while opening it"));
        }
        let payload = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join("payload"))?;
        let meta = payload.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(io::Error::other("partial payload is not a private regular file"));
        }
        Ok(Self { dir, lock, payload })
    }

    /// A different representation or range layout must never reuse old checkpoints.
    pub fn prepare(&self, key: &str, total: u64, resume: bool) -> io::Result<()> {
        let identity = self.dir.join("identity");
        if !resume || self.payload.metadata()?.len() != total || !fs::read_to_string(&identity).is_ok_and(|old| old == key) {
            self.reset()?;
            self.payload.set_len(total)?;
            self.payload.sync_all()?;
            atomic_record(&self.dir, &identity, key.as_bytes())?;
            self.lock.sync_all()?;
        }
        Ok(())
    }

    /// Records the pieces, as each one's start and length in id order, once they are no longer
    /// the even ones every run of this file starts from, and how much of which piece is written.
    pub fn save(&self, layout: Option<&[(u64, u64)]>, ranges: &BTreeMap<usize, Range>) -> io::Result<()> {
        if !ranges.is_empty() {
            // The bytes first: a record must not outlive them.
            self.payload.sync_data()?;
        }
        if let Some(pieces) = layout {
            let text: String = pieces.iter().map(|(first, len)| format!("{first} {len}\n")).collect();
            atomic_record(&self.dir, &self.dir.join("layout"), text.as_bytes())?;
        }
        for (id, Range { first, pos, hash: [low, high] }) in ranges {
            let text = format!("{pos} {low} {high} {first}\n");
            atomic_record(&self.dir, &self.dir.join(format!("range-{id}")), text.as_bytes())?;
        }
        self.lock.sync_all()
    }

    /// The recorded pieces, if they still make sense for a file of `total` bytes.
    pub fn layout(&self, total: u64) -> Option<Vec<(u64, u64)>> {
        let text = fs::read_to_string(self.dir.join("layout")).ok()?;
        let pieces: Option<Vec<_>> = text
            .lines()
            .map(|line| {
                let (first, len) = line.split_once(' ')?;
                Some((first.parse().ok()?, len.parse().ok()?))
            })
            .collect();
        pieces.filter(|pieces| covers(pieces, total))
    }

    pub fn reset(&self) -> io::Result<()> {
        // Drop the identity before truncating anything a checkpoint refers to.
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            if is_record(&entry.file_name()) {
                fs::remove_file(entry.path())?;
            }
        }
        self.lock.sync_all()?;
        self.payload.set_len(0)
    }

    /// Where the partial file is.
    pub fn path(&self) -> PathBuf {
        self.dir.join("payload")
    }

    pub fn publish(&self, dest: &Path, overwrite: bool) -> io::Result<()> {
        self.payload.sync_all()?;
        check_destination(dest, overwrite)?;
        if overwrite && dest.exists() {
            fs::rename(self.path(), dest)?;
            File::open(parent(dest))?.sync_all()?;
        } else {
            name_file(&self.path(), dest)?;
        }
        self.clean();
        Ok(())
    }

    pub fn clean(&self) {
        // This folder is private and contains only this transfer's temporary files.
        if let Ok(entries) = fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                if entry.file_name() == "payload" || is_record(&entry.file_name()) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        let _ = fs::remove_dir(&self.dir);
    }
}

fn is_record(name: &std::ffi::OsStr) -> bool {
    let bytes = name.as_bytes();
    bytes == b"identity"
        || bytes == b"layout"
        || bytes.starts_with(b".record-")
        || bytes.strip_prefix(b"range-").is_some_and(|id| !id.is_empty() && id.iter().all(u8::is_ascii_digit))
}

/// A saved prefix, not yet checked: its length and hash. The record names the piece's start, since
/// a piece added by a split can have had another start in an earlier run. Records from before
/// splits don't, and are only of the first, even pieces, which never move.
fn recorded(stage: &Stage, id: usize, first: u64) -> Option<(u64, [u64; 2])> {
    let record = fs::read_to_string(stage.dir.join(format!("range-{id}"))).ok()?;
    let fields: Vec<u64> = record.split_whitespace().map(|field| field.parse().ok()).collect::<Option<_>>()?;
    match fields[..] {
        [pos, low, high] => Some((pos, [low, high])),
        [pos, low, high, start] if start == first => Some((pos, [low, high])),
        _ => None,
    }
}

/// Whether a piece looks complete, before anything is checked.
pub(crate) fn looks_complete(stage: &Stage, id: usize, first: u64, len: u64) -> bool {
    recorded(stage, id, first).is_some_and(|(pos, _)| pos == len)
}

pub(crate) fn resume_prefix(stage: &Stage, id: usize, first: u64, len: u64) -> io::Result<(u64, PrefixHash)> {
    use std::os::unix::fs::FileExt;

    let mut sum = PrefixHash::new();
    let Some((pos, saved)) = recorded(stage, id, first) else { return Ok((0, sum)) };
    if pos == 0 || pos > len {
        return Ok((0, sum));
    }
    let mut buffer = vec![0u8; 128 << 10];
    let mut offset = 0;
    while offset < pos {
        let size = (pos - offset).min(buffer.len() as u64) as usize;
        stage.payload.read_exact_at(&mut buffer[..size], first + offset)?;
        sum.update(&buffer[..size]);
        offset += size as u64;
    }
    if sum.digest() == saved {
        Ok((pos, sum))
    } else {
        Ok((0, PrefixHash::new()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_claimed_without_replacing_anything() {
        let dir = tempfile::tempdir().unwrap();
        let (staged, dest) = (dir.path().join("staged"), dir.path().join("dest"));
        fs::write(&staged, "whole").unwrap();
        fs::write(&dest, "mine").unwrap();
        assert_eq!(claim_name(&staged, &dest).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&dest).unwrap(), b"mine");
        fs::remove_file(&dest).unwrap();
        claim_name(&staged, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"whole");
        // Nothing to give the name to: the name is free again.
        fs::remove_file(&dest).unwrap();
        claim_name(&staged, &dest).unwrap_err();
        assert!(!dest.exists());
    }

    #[test]
    fn asking_whether_a_folder_can_stage_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(can_stage(&dir.path().join("file")).unwrap());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(can_stage(&dir.path().join("gone/file")).is_err());
        // One that is there already is kept.
        let stage = Stage::open(&dir.path().join("file")).unwrap();
        assert!(can_stage(&dir.path().join("file")).unwrap());
        assert!(stage.path().exists());
    }

    #[test]
    fn the_prefix_hash_is_xxh3_128() {
        // XXH3_128bits("") and XXH3_128bits("xs") from the reference implementation (xxhsum -H2).
        let empty = PrefixHash::new();
        assert_eq!(empty.digest(), [0x6001c324468d497f, 0x99aa06d3014798d8]);
        let mut pieces = PrefixHash::new();
        pieces.update(b"x");
        pieces.update(b"s");
        let mut whole = PrefixHash::new();
        whole.update(b"xs");
        assert_eq!(whole.digest(), [0xead8110be8626c64, 0x6f44a114482c7e6e]);
        assert_eq!(pieces.digest(), whole.digest());
    }

    #[test]
    fn a_record_counts_only_for_the_place_it_was_made() {
        let root = tempfile::tempdir().unwrap();
        let stage = Stage::open(&root.path().join("file")).unwrap();
        stage.payload.set_len(100).unwrap();
        let mut sum = PrefixHash::new();
        sum.update(&[0; 10]);
        let held = |first| resume_prefix(&stage, 0, first, 50).unwrap().0;
        stage.save(None, &BTreeMap::from([(0, Range { first: 50, pos: 10, hash: sum.digest() })])).unwrap();
        assert_eq!(held(50), 10);
        // The bytes at 0 are the same zeros, but nobody has fetched them.
        assert_eq!(held(0), 0);
        // Records from before splits name no place: the even pieces they are of never move.
        let [low, high] = sum.digest();
        fs::write(stage.dir.join("range-0"), format!("10 {low} {high}\n")).unwrap();
        assert_eq!(held(0), 10);
    }
}
