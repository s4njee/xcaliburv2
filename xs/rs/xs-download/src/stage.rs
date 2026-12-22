use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use xxhash_rust::xxh3::Xxh3Default;

/// The XXH3-128 of a staged prefix, as the C library's `XXH3_128bits` gives it, so stage files
/// written before this crate existed still resume.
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

pub(crate) fn atomic_record(dir: &Path, path: &Path, data: &[u8]) -> io::Result<()> {
    let mut temp = tempfile::Builder::new().prefix(".record-").tempfile_in(dir)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

pub(crate) struct Stage {
    pub dir: PathBuf,
    lock: File,
    pub payload: File,
}

impl Stage {
    pub fn open(dest: &Path) -> io::Result<Self> {
        let name = dest.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing output filename"))?;
        let hash = Sha256::digest(name.as_bytes());
        let dir = parent(dest).join(format!(".xs-download-{:x}.part", hash));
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

    pub fn publish(&self, dest: &Path, overwrite: bool) -> io::Result<()> {
        self.payload.sync_all()?;
        check_destination(dest, overwrite)?;
        let from = self.dir.join("payload");
        if overwrite && dest.exists() {
            fs::rename(&from, dest)?;
        } else {
            // Prefer an atomic no-replace rename, including on filesystems
            // that don't support hard links. Preserve resume data on failure.
            let mut staged = tempfile::TempPath::try_from_path(from)?;
            staged.disable_cleanup(true);
            staged.persist_noclobber(dest).map_err(|e| e.error)?;
        }
        File::open(parent(dest))?.sync_all()?;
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
        || bytes.starts_with(b".record-")
        || bytes.strip_prefix(b"range-").is_some_and(|id| !id.is_empty() && id.iter().all(u8::is_ascii_digit))
}

pub(crate) fn resume_prefix(stage: &Stage, id: usize, first: u64, len: u64) -> io::Result<(u64, PrefixHash)> {
    use std::os::unix::fs::FileExt;

    let mut sum = PrefixHash::new();
    let Ok(record) = fs::read_to_string(stage.dir.join(format!("range-{id}"))) else { return Ok((0, sum)) };
    let fields: Vec<_> = record.split_whitespace().collect();
    let [pos, low, high] = fields.as_slice() else { return Ok((0, sum)) };
    let (Ok(pos), Ok(low), Ok(high)) = (pos.parse::<u64>(), low.parse::<u64>(), high.parse::<u64>()) else { return Ok((0, sum)) };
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
    if sum.digest() == [low, high] {
        Ok((pos, sum))
    } else {
        Ok((0, PrefixHash::new()))
    }
}

pub(crate) fn checkpoint(stage: &Stage, id: usize, pos: u64, sum: &PrefixHash) -> io::Result<()> {
    let [low, high] = sum.digest();
    stage.payload.sync_data()?;
    atomic_record(&stage.dir, &stage.dir.join(format!("range-{id}")), format!("{pos} {low} {high}\n").as_bytes())?;
    stage.lock.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
