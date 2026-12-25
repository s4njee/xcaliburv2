//! File steps: hashing, atomic writes, and publishing without ever replacing a file.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut digest = Sha256::new();
    io::copy(&mut File::open(path)?, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

/// A portable source identity sample. The window and order are part of the cache key.
pub fn source_sample(path: &Path) -> io::Result<String> {
    const WINDOW: u64 = 16 << 20;
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    hash.update(&size.to_le_bytes());
    let mut buffer = vec![0u8; 256 << 10];
    for offset in [Some(0), (size > WINDOW).then(|| size - WINDOW)]
        .into_iter()
        .flatten()
    {
        file.seek(SeekFrom::Start(offset))?;
        let mut remaining = WINDOW.min(size - offset);
        while remaining != 0 {
            let len = (remaining as usize).min(buffer.len());
            file.read_exact(&mut buffer[..len])?;
            hash.update(&buffer[..len]);
            remaining -= len as u64;
        }
    }
    Ok(format!("{:032x}", hash.digest128()))
}

/// xxh3-128 of a file's bytes, and its size.
pub fn hash_file(path: &Path) -> io::Result<(u64, String)> {
    hash_file_while(path, &|| true)
}

fn keep_going(wanted: &dyn Fn() -> bool) -> io::Result<()> {
    if wanted() {
        Ok(())
    } else {
        Err(io::Error::other("cancelled"))
    }
}

/// [`hash_file`], given up with an error once `wanted` is false.
pub fn hash_file_while(path: &Path, wanted: &dyn Fn() -> bool) -> io::Result<(u64, String)> {
    let mut f = File::open(path)?;
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    let mut buf = vec![0u8; 4 << 20];
    let mut size = 0u64;
    loop {
        keep_going(wanted)?;
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        size += n as u64;
    }
    Ok((size, format!("{:032x}", h.digest128())))
}

fn fsync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Writes `bytes` beside `path` and renames it into place.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("no parent folder"))?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    let mut f = File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Where a part file for `target` goes: hidden, beside it, so the link is on one filesystem.
pub fn part_path(target: &Path) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(format!(".{name}.xdis2-part"))
}

/// Copies `from` to `to` (which must not exist), fsyncs it, and checks its size and hash.
pub fn copy_checked(from: &Path, to: &Path, size: u64, xxh3: &str) -> io::Result<()> {
    copy_checked_while(from, to, size, xxh3, &|| true)
}

/// [`copy_checked`], given up with an error once `wanted` is false. The caller removes `to`.
pub fn copy_checked_while(
    from: &Path,
    to: &Path,
    size: u64,
    xxh3: &str,
    wanted: &dyn Fn() -> bool,
) -> io::Result<()> {
    const STEP: u64 = 64 << 20;
    let mut src = File::open(from)?;
    let mut dst = OpenOptions::new().write(true).create_new(true).open(to)?;
    loop {
        keep_going(wanted)?;
        // A step of `io::copy`, so the kernel still does the copying where it can.
        if io::copy(&mut (&mut src).take(STEP), &mut dst)? == 0 {
            break;
        }
    }
    dst.sync_all()?;
    drop(dst);
    let (got, hash) = hash_file_while(to, wanted)?;
    if (got, hash.as_str()) != (size, xxh3) {
        let _ = fs::remove_file(to);
        return Err(io::Error::other(format!(
            "the copy of {} differs from it",
            from.display()
        )));
    }
    Ok(())
}

/// [`fs::hard_link`], which a test can take away.
pub fn hard_link(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(debug_assertions)]
    if std::env::var_os("XDIS2_TEST_NO_LINKS").is_some() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    fs::hard_link(from, to)
}

/// Whether a hard link failed because the disk has none, such as ExFAT and many network disks.
/// Linux says "not permitted" there.
pub fn no_hard_links(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::Unsupported | io::ErrorKind::PermissionDenied
    )
}

/// Links `part` to `target` without replacing anything there, then makes both durable.
pub fn link_no_replace(part: &Path, target: &Path) -> io::Result<()> {
    hard_link(part, target)?;
    if let Some(dir) = target.parent() {
        fsync_dir(dir)?;
    }
    Ok(())
}

/// Gives `part` its name `target`, without replacing anything there, also where there are no hard
/// links. There, a crash can leave an empty `target` beside the whole `part`.
pub fn rename_no_replace(part: &Path, target: &Path) -> io::Result<()> {
    match link_no_replace(part, target) {
        Ok(()) => remove_durably(part),
        Err(error) if no_hard_links(&error) => {
            // The name is taken first, by an empty file that only this call can have made.
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(target)?;
            fs::rename(part, target).inspect_err(|_| {
                if fs::symlink_metadata(target).is_ok_and(|meta| meta.len() == 0) {
                    let _ = fs::remove_file(target);
                }
            })?;
            target.parent().map_or(Ok(()), fsync_dir)
        }
        Err(error) => Err(error),
    }
}

/// Gives `target` the contents of `from`, which stays, without replacing anything there. A
/// checked copy where a hard link is not possible.
pub fn link_or_copy_no_replace(
    from: &Path,
    target: &Path,
    size: u64,
    xxh3: &str,
) -> io::Result<()> {
    match link_no_replace(from, target) {
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices || no_hard_links(&error) => {
            if target.symlink_metadata().is_ok() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            let part = part_path(target);
            remove_durably(&part)?;
            let copied = copy_checked(from, &part, size, xxh3)
                .and_then(|()| rename_no_replace(&part, target));
            if copied.is_err() {
                let _ = remove_durably(&part);
            }
            copied
        }
        linked => linked,
    }
}

/// Removes `path` if it is there, and makes the removal durable.
pub fn remove_durably(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => path.parent().map_or(Ok(()), fsync_dir),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_the_source_at_both_ends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source");
        let mut file = File::create(&path).unwrap();
        file.set_len(40 << 20).unwrap();
        let original = source_sample(&path).unwrap();
        file.seek(SeekFrom::Start(20 << 20)).unwrap();
        file.write_all(b"middle").unwrap();
        assert_eq!(source_sample(&path).unwrap(), original);
        file.seek(SeekFrom::End(-8)).unwrap();
        file.write_all(b"end").unwrap();
        assert_ne!(source_sample(&path).unwrap(), original);
    }

    #[test]
    fn publishing_never_replaces() {
        let d = tempfile::tempdir().unwrap();
        let target = d.path().join("out.mkv");
        let part = part_path(&target);
        assert_eq!(part.file_name().unwrap(), ".out.mkv.xdis2-part");
        fs::write(&part, b"new").unwrap();
        link_no_replace(&part, &target).unwrap();
        fs::write(d.path().join("other"), b"x").unwrap();
        let err = link_no_replace(&d.path().join("other"), &target).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&target).unwrap(), b"new");
    }

    #[test]
    fn copies_are_checked() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        fs::write(&a, b"hello").unwrap();
        let (size, hash) = hash_file(&a).unwrap();
        copy_checked(&a, &d.path().join("b"), size, &hash).unwrap();
        assert!(copy_checked(&a, &d.path().join("c"), size, "00").is_err());
        assert!(hash_file_while(&a, &|| false).is_err());
        assert!(copy_checked_while(&a, &d.path().join("e"), size, &hash, &|| false).is_err());
        assert!(!d.path().join("c").exists());
        write_atomic(&d.path().join("j.json"), b"{}").unwrap();
        assert_eq!(fs::read(d.path().join("j.json")).unwrap(), b"{}");
    }
}
