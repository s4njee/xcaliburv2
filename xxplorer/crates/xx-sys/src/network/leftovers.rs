//! Mounts a killed xxplorer left behind (XXPLORER-N4).
//!
//! SFTP and `xs://` folders are FUSE mounts served by the xxplorer that made them, in a fresh
//! `host-*` folder under `$XDG_RUNTIME_DIR/xxplorer/sftp` or `…/xs`. If that xxplorer is
//! killed, the mount stays in the table with no one serving it: every call on it fails with
//! "Transport endpoint is not connected", and the sidebar keeps showing it. At launch, those are
//! unmounted and their folders removed.
//!
//! A mount is touched only if it is one of ours (its type and its folder say so) and it answers
//! ENOTCONN. A mount another running xxplorer serves answers, and is left alone; so is one that
//! doesn't answer in time, since a slow server isn't a dead one.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, SystemTime};

use crate::mounts::MountEntry;

/// The FUSE types xxplorer's own mounts carry (`filesystem::spawn`'s subtype).
pub const KINDS: [&str; 2] = ["fuse.xxplorer-sftp", "fuse.xxplorer-xs"];

/// How long a mount has to answer before it counts as slow rather than dead.
const ANSWER: Duration = Duration::from_secs(2);

/// An empty folder younger than this may be one another xxplorer is about to mount on.
const FRESH: Duration = Duration::from_secs(60);

/// The folders xxplorer mounts SFTP and `xs://` folders in, under `runtime`
/// (`$XDG_RUNTIME_DIR`).
pub fn roots(runtime: &Path) -> [PathBuf; 2] {
    [runtime.join("xxplorer/sftp"), runtime.join("xxplorer/xs")]
}

/// What a sweep did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Swept {
    /// Dead mounts unmounted, with their folders removed.
    pub unmounted: Vec<PathBuf>,
    /// Mounts of ours that answered, or didn't in time: left alone.
    pub kept: Vec<PathBuf>,
    /// Empty folders of earlier mounts removed.
    pub removed: Vec<PathBuf>,
}

/// xxplorer's own mounts in `roots`: the right type, directly in a root, in a `host-*` folder.
pub fn ours(entries: &[MountEntry], roots: &[PathBuf]) -> Vec<PathBuf> {
    entries
        .iter()
        .filter(|e| KINDS.contains(&e.fs_type.as_str()))
        .filter(|e| {
            e.mount_point
                .parent()
                .is_some_and(|parent| roots.iter().any(|r| r == parent))
        })
        .filter(|e| {
            e.mount_point
                .file_name()
                .is_some_and(|n| n.as_encoded_bytes().starts_with(b"host-"))
        })
        .map(|e| e.mount_point.clone())
        .collect()
}

/// Whether the mount at `path` has lost its server: `Some(true)` for ENOTCONN, `Some(false)`
/// when it answers anything else, `None` when it doesn't answer in time.
pub fn dead(path: &Path) -> Option<bool> {
    let (tx, rx) = mpsc::channel();
    let path = path.to_path_buf();
    // A hung server would hang this thread too, so it is left to finish (or not) on its own.
    std::thread::Builder::new()
        .name("xx-mount-check".into())
        .spawn(move || {
            let _ = tx.send(std::fs::symlink_metadata(&path));
        })
        .ok()?;
    match rx.recv_timeout(ANSWER).ok()? {
        Err(e) => Some(e.raw_os_error() == Some(rustix::io::Errno::NOTCONN.raw_os_error())),
        Ok(_) => Some(false),
    }
}

/// Unmount and remove xxplorer's dead mounts in `roots`, then the empty `host-*` folders that
/// earlier mounts left there. Live mounts, other mounts and other files are never touched.
pub fn sweep(roots: &[PathBuf]) -> Swept {
    // Compare with the table's real paths.
    let roots: Vec<PathBuf> = roots
        .iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect();
    let mut swept = Swept::default();
    if roots.is_empty() {
        return swept;
    }
    let table = || {
        crate::mounts::parse_mountinfo(&std::fs::read("/proc/self/mountinfo").unwrap_or_default())
    };
    for path in ours(&table(), &roots) {
        if dead(&path) == Some(true) && unmount(&path).is_ok() {
            let _ = std::fs::remove_dir(&path);
            swept.unmounted.push(path);
        } else {
            swept.kept.push(path);
        }
    }
    let mounted: Vec<PathBuf> = table().into_iter().map(|e| e.mount_point).collect();
    for root in &roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let old = entry
                .metadata()
                .ok()
                .filter(|m| m.is_dir())
                .and_then(|m| m.modified().ok())
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_some_and(|age| age >= FRESH);
            if entry.file_name().as_encoded_bytes().starts_with(b"host-")
                && old
                && !mounted.contains(&path)
                // Only an empty folder goes.
                && std::fs::remove_dir(&path).is_ok()
            {
                swept.removed.push(path);
            }
        }
    }
    swept
}

/// Lazily unmount a FUSE mount of ours, as fuser does for a session that ends.
fn unmount(path: &Path) -> io::Result<()> {
    let mut last = io::Error::other("no fusermount found");
    for program in ["fusermount3", "fusermount"] {
        match std::process::Command::new(program)
            .args(["-u", "-z", "--"])
            .arg(path)
            .stdin(std::process::Stdio::null())
            .output()
        {
            Ok(out) if out.status.success() => return Ok(()),
            Ok(out) => {
                last = io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_owned());
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => last = e,
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, kind: &str) -> MountEntry {
        MountEntry {
            mount_point: PathBuf::from(path),
            fs_type: kind.into(),
            source: "x".into(),
            options: "rw".into(),
        }
    }

    #[test]
    fn only_our_own_mounts_in_our_folders_are_candidates() {
        let roots = roots(Path::new("/run/user/7"));
        let table = [
            entry("/run/user/7/xxplorer/sftp/host-a1", "fuse.xxplorer-sftp"),
            entry("/run/user/7/xxplorer/xs/host-b2", "fuse.xxplorer-xs"),
            // Someone else's sshfs in our folder, ours elsewhere, deeper, or not host-*.
            entry("/run/user/7/xxplorer/sftp/host-c3", "fuse.sshfs"),
            entry("/home/me/mnt/host-d4", "fuse.xxplorer-sftp"),
            entry("/run/user/7/xxplorer/xs/host-e5/inner", "fuse.xxplorer-xs"),
            entry("/run/user/7/xxplorer/xs/mine", "fuse.xxplorer-xs"),
            entry("/run/user/7/gvfs", "fuse.gvfsd-fuse"),
        ];
        assert_eq!(
            ours(&table, &roots),
            [
                PathBuf::from("/run/user/7/xxplorer/sftp/host-a1"),
                PathBuf::from("/run/user/7/xxplorer/xs/host-b2"),
            ]
        );
    }

    #[test]
    fn a_plain_folder_answers_and_is_not_dead() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(dead(dir.path()), Some(false));
        assert_eq!(dead(&dir.path().join("missing")), Some(false));
    }

    #[test]
    fn a_sweep_removes_only_old_empty_host_folders() {
        let root = tempfile::tempdir().unwrap();
        let r = root.path();
        for name in ["host-old", "host-new", "host-full", "other"] {
            std::fs::create_dir(r.join(name)).unwrap();
        }
        std::fs::write(r.join("host-full/kept"), b"x").unwrap();
        std::fs::write(r.join("host-file"), b"x").unwrap();
        let old = SystemTime::now() - Duration::from_secs(3600);
        for name in ["host-old", "host-full", "other", "host-file"] {
            std::fs::File::open(r.join(name))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        let swept = sweep(&[r.to_path_buf()]);
        let real = std::fs::canonicalize(r).unwrap();
        assert_eq!(swept.removed, [real.join("host-old")]);
        assert!(swept.unmounted.is_empty() && swept.kept.is_empty());
        for kept in ["host-new", "host-full/kept", "other", "host-file"] {
            assert!(r.join(kept).exists(), "{kept} is kept");
        }
    }
}
