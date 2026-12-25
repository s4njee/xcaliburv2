//! What the Properties dialog shows (plan §5 "Metadata"): folder sizes, checksums, and owner
//! and group names. All of it reads the filesystem, so callers run it off the UI thread.

use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use md5::Md5;
#[cfg(unix)]
use rustix::fs::OFlags;
use sha1::Sha1;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirSize {
    pub files: u64,
    pub dirs: u64,
    /// Apparent size (sum of file lengths).
    pub bytes: u64,
    /// Disk usage (allocated blocks; hard links counted once).
    pub allocated: u64,
    /// Folders that couldn't be read.
    pub unreadable: u64,
    /// Folders inside that are other filesystems (mounted drives, `/proc`): not counted.
    pub other_fs: u64,
}

/// Total size of a folder tree, on one thread: the reference for `xx_du::total`, which
/// Properties uses (parallel, ZFS-pool aware). Symlinks are counted, not followed; other
/// filesystems mounted inside are skipped (a folder size of `/` shouldn't include every mounted drive). `progress`
/// is called about every 100 ms; setting `cancel` stops early with the partial count.
#[cfg(unix)]
pub fn dir_size(root: &Path, cancel: &AtomicBool, mut progress: impl FnMut(&DirSize)) -> DirSize {
    use rustix::fs::{AtFlags, Dir, FileType, statat};
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};
    let _local = crate::cloud::no_downloads();
    let mut total = DirSize::default();
    let Ok(meta) = fs::symlink_metadata(root) else {
        total.unreadable = 1;
        return total;
    };
    if !meta.is_dir() {
        total.files = 1;
        total.bytes = meta.len();
        total.allocated = meta.blocks() * 512;
        return total;
    }
    let dev = meta.dev();
    let mut seen_links = std::collections::HashSet::new();
    let mut stack: Vec<(PathBuf, u64)> = vec![(root.to_path_buf(), meta.ino())];
    let mut last = Instant::now();
    'walk: while let Some((dir, ino)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let rd = (|| {
            let file = fs::OpenOptions::new()
                .read(true)
                .custom_flags((OFlags::DIRECTORY | OFlags::NOFOLLOW).bits() as i32)
                .open(&dir)?;
            let meta = file.metadata()?;
            if (meta.dev(), meta.ino()) != (dev, ino) {
                return Err(io::Error::other("Folder changed while calculating size"));
            }
            let entries = Dir::read_from(&file)?;
            Ok::<_, io::Error>((file, entries))
        })();
        let Ok((folder, entries)) = rd else {
            total.unreadable += 1;
            continue;
        };
        for e in entries {
            if cancel.load(Ordering::Relaxed) {
                break 'walk;
            }
            let Ok(entry) = e else {
                total.unreadable += 1;
                continue;
            };
            let bytes = entry.file_name().to_bytes();
            if matches!(bytes, b"." | b"..") {
                continue;
            }
            let name = OsStr::from_bytes(bytes);
            let Ok(m) = statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW) else {
                total.unreadable += 1;
                continue;
            };
            #[cfg(target_os = "linux")]
            let entry_dev = m.st_dev;
            #[cfg(target_os = "macos")]
            let entry_dev = u64::from(m.st_dev as u32);
            if FileType::from_raw_mode(m.st_mode) == FileType::Directory {
                if entry_dev == dev {
                    total.dirs += 1;
                    stack.push((dir.join(name), m.st_ino));
                }
            } else if entry_dev == dev {
                total.files += 1;
                total.bytes = total.bytes.saturating_add(m.st_size.max(0) as u64);
                if m.st_nlink <= 1 || seen_links.insert((entry_dev, m.st_ino)) {
                    total.allocated = total
                        .allocated
                        .saturating_add((m.st_blocks.max(0) as u64).saturating_mul(512));
                }
            }
            if last.elapsed() > Duration::from_millis(100) {
                last = Instant::now();
                progress(&total);
            }
        }
    }
    total
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checksums {
    pub md5: String,
    pub sha1: String,
    pub sha256: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Open a file for reading, but not what a link points at.
#[cfg(unix)]
fn open_itself(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)
}

/// Whether the open `file`, which was `original`, is as it was and still at `path`.
#[cfg(unix)]
fn unchanged(path: &Path, original: &fs::Metadata, file: &fs::File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let identity = |meta: &fs::Metadata| {
        (
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec(),
        )
    };
    let was = identity(original);
    Ok(was == identity(&file.metadata()?) && was == identity(&fs::symlink_metadata(path)?))
}

#[cfg(windows)]
fn open_itself(path: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    const FILE_SHARE_READ_AND_DELETE: u32 = 1 | 4;
    // Nobody can write to it while it is open here.
    let file = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ_AND_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("Checksums are for regular files"));
    }
    Ok(file)
}

/// Whether the open `file`, which was `original`, is as it was and still at `path`.
#[cfg(windows)]
fn unchanged(path: &Path, original: &fs::Metadata, file: &fs::File) -> io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    let identity = |meta: &fs::Metadata| {
        (
            meta.creation_time(),
            meta.last_write_time(),
            meta.file_size(),
        )
    };
    let was = identity(original);
    Ok(was == identity(&file.metadata()?) && was == identity(&fs::symlink_metadata(path)?))
}

/// MD5, SHA-1 and SHA-256 in one pass over the file. `progress` gets bytes read so far. An
/// online-only file is refused, not downloaded.
pub fn checksums(
    path: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64),
) -> io::Result<Checksums> {
    let _local = crate::cloud::no_downloads();
    crate::cloud::local(path)?;
    let mut f = open_itself(path)?;
    let original = f.metadata()?;
    if !original.is_file() {
        return Err(io::Error::other("Checksums are for regular files"));
    }
    let (mut a, mut b, mut c) = (Md5::new(), Sha1::new(), Sha256::new());
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        a.update(&buf[..n]);
        b.update(&buf[..n]);
        c.update(&buf[..n]);
        done += n as u64;
        progress(done);
    }
    if !unchanged(path, &original, &f)? {
        return Err(io::Error::other("File changed while calculating checksums"));
    }
    Ok(Checksums {
        md5: hex(&a.finalize()),
        sha1: hex(&b.finalize()),
        sha256: hex(&c.finalize()),
    })
}

/// Name for a uid/gid from an `/etc/passwd`-style file (name:x:id:…). Accounts only known
/// to NSS services (LDAP, systemd-homed) fall back to the number in the UI.
fn lookup_id(file: &Path, id: u32) -> Option<String> {
    let text = fs::read_to_string(file).ok()?;
    text.lines().find_map(|l| {
        let mut f = l.split(':');
        let name = f.next()?;
        f.next()?;
        (f.next()?.parse::<u32>().ok()? == id).then(|| name.to_string())
    })
}

pub fn user_name(uid: u32) -> Option<String> {
    lookup_id(Path::new("/etc/passwd"), uid)
}

pub fn group_name(gid: u32) -> Option<String> {
    lookup_id(Path::new("/etc/group"), gid)
}

/// The number of a name in such a file.
fn lookup_name(file: &Path, name: &str) -> Option<u32> {
    let text = fs::read_to_string(file).ok()?;
    text.lines().find_map(|line| {
        let mut fields = line.split(':');
        (fields.next()? == name).then(|| fields.nth(1)?.parse().ok())?
    })
}

pub fn user_id(name: &str) -> Option<u32> {
    lookup_name(Path::new("/etc/passwd"), name)
}

pub fn group_id(name: &str) -> Option<u32> {
    lookup_name(Path::new("/etc/group"), name)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn folder_sizes_count_files_dirs_and_links_once() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        fs::create_dir_all(r.join("a/b")).unwrap();
        fs::write(r.join("a/one"), vec![1u8; 1000]).unwrap();
        fs::write(r.join("a/b/two"), vec![2u8; 3000]).unwrap();
        fs::hard_link(r.join("a/b/two"), r.join("a/two-again")).unwrap();
        std::os::unix::fs::symlink("/nonexistent", r.join("link")).unwrap();
        let s = dir_size(r, &AtomicBool::new(false), |_| {});
        assert_eq!(s.dirs, 2);
        assert_eq!(s.files, 4, "one, two, its hard link, the symlink");
        assert_eq!(s.bytes, 1000 + 3000 + 3000 + "/nonexistent".len() as u64);
        let single = dir_size(&r.join("a/one"), &AtomicBool::new(false), |_| {});
        assert_eq!((single.files, single.bytes), (1, 1000));
        let cancelled = dir_size(r, &AtomicBool::new(true), |_| {});
        assert_eq!(cancelled.files, 0);
    }

    #[test]
    fn checksums_match_known_values() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("abc");
        fs::write(&f, "abc").unwrap();
        let c = checksums(&f, &AtomicBool::new(false), |_| {}).unwrap();
        assert_eq!(c.md5, "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(c.sha1, "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            c.sha256,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(checksums(d.path(), &AtomicBool::new(false), |_| {}).is_err());
        assert!(checksums(&f, &AtomicBool::new(true), |_| {}).is_err());
    }

    #[test]
    fn checksums_refuse_links_and_a_file_edited_during_the_read() {
        let fixture = tempfile::tempdir().unwrap();
        let file = fixture.path().join("file");
        let link = fixture.path().join("link");
        fs::write(&file, b"before").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(checksums(&link, &AtomicBool::new(false), |_| {}).is_err());
        let error = checksums(&file, &AtomicBool::new(false), |_| {
            fs::write(&file, b"changed contents").unwrap();
        })
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "File changed while calculating checksums"
        );
    }

    #[test]
    fn id_names() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("passwd");
        fs::write(
            &p,
            "root:x:0:0::/root:/bin/sh\nme:x:1000:1000::/home/me:/bin/zsh\n",
        )
        .unwrap();
        assert_eq!(lookup_id(&p, 1000).as_deref(), Some("me"));
        assert_eq!(lookup_id(&p, 5), None);
        assert_eq!(user_name(0).as_deref(), Some("root"));
    }
}
