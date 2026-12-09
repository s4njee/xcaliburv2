//! Shares xxplorer reads but doesn't write (share backlog N6). NFS mounted through GVfs can't be
//! written safely: opening an existing file to write in place hangs the whole mount, a call to
//! a server that stops answering never times out, and `fsync` does nothing
//! (`spikes/shares/RESULTS.md` findings 3–5). Until the kernel NFS client arrives through the
//! mount helper (N16), xxplorer browses those shares and copies off them, and every write
//! (`xx-ops` jobs, new items, Trash, attribute changes) is refused with [`ReadOnlyShare`].

use std::path::{Component, Path};

/// A path inside a GVfs NFS mount: below a `gvfs` folder (the FUSE bridge, in the runtime
/// folder), in a mount named `nfs:host=…`. Lexical: it touches nothing, so it never waits on
/// the server.
pub fn read_only_share(path: &Path) -> bool {
    let mut after_gvfs = false;
    for component in path.components() {
        let Component::Normal(name) = component else {
            after_gvfs = false;
            continue;
        };
        let name = name.as_encoded_bytes();
        if after_gvfs && name.starts_with(b"nfs:") {
            return true;
        }
        after_gvfs = name == b"gvfs";
    }
    false
}

/// Refuse a write to `path` when it is on a read-only share.
pub fn refuse_writes(path: &Path) -> Result<(), ReadOnlyShare> {
    if read_only_share(path) {
        Err(ReadOnlyShare)
    } else {
        Ok(())
    }
}

/// A write refused because it is on an NFS share mounted through GVfs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReadOnlyShare;

impl ReadOnlyShare {
    /// The short form, for a folder's bar.
    pub const NOTE: &'static str = "Read-only: xxplorer can't write to NFS shares safely yet";
}

impl std::fmt::Display for ReadOnlyShare {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "This NFS share is read-only in xxplorer: writing through GVfs can hang or lose \
             data. Copy files off the share instead.",
        )
    }
}

impl std::error::Error for ReadOnlyShare {}

impl From<ReadOnlyShare> for std::io::Error {
    fn from(refused: ReadOnlyShare) -> Self {
        std::io::Error::other(refused)
    }
}

/// Whether `error` (anywhere in its chain) is a refused write to a read-only share.
pub fn is_read_only_share(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.is::<ReadOnlyShare>()
            || cause
                .downcast_ref::<std::io::Error>()
                .and_then(|io| io.get_ref())
                .is_some_and(|inner| inner.is::<ReadOnlyShare>())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_gvfs_nfs_mounts_are_read_only() {
        let yes = [
            "/run/user/1000/gvfs/nfs:host=nas,prefix=%2Fsrv%2Fmedia",
            "/run/user/1000/gvfs/nfs:host=127.0.0.1/sub/a.txt",
        ];
        for path in yes {
            assert!(read_only_share(Path::new(path)), "{path}");
            assert!(refuse_writes(Path::new(path)).is_err(), "{path}");
        }
        let no = [
            "/run/user/1000/gvfs/smb-share:server=nas,share=media/x",
            "/run/user/1000/gvfs",
            "/mnt/nas/nfs:odd",
            "/home/me/gvfs/notes/nfs:x",
            "/home/me/nfs:host=x",
            "/",
        ];
        for path in no {
            assert!(!read_only_share(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn the_refusal_is_found_through_io_and_anyhow() {
        let error = anyhow::Error::from(ReadOnlyShare).context("Copy failed");
        assert!(is_read_only_share(&error));
        let io: std::io::Error = ReadOnlyShare.into();
        assert!(is_read_only_share(&anyhow::Error::from(io)));
        assert!(!is_read_only_share(&anyhow::anyhow!("other")));
        assert!(ReadOnlyShare.to_string().contains("read-only"));
    }
}
