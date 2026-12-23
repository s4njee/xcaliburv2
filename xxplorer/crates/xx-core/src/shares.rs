//! Shares xxplorer reads but doesn't write (share backlog N6). NFS mounted through GVfs can't be
//! written safely: opening an existing file to write in place hangs the whole mount, a call to
//! a server that stops answering never times out, and `fsync` does nothing
//! (`spikes/shares/RESULTS.md` findings 3–5). Until the kernel NFS client arrives through the
//! mount helper (N16), xxplorer browses those shares and copies off them, and every write
//! (`xx-ops` jobs, new items, Trash, attribute changes) is refused with [`ReadOnlyShare`].

//!
//! Shares the user chose to keep read-only (Connect to Server's Options, N17) are refused the
//! same way: the app says which they are through [`set_chosen`].

use std::path::{Component, Path};
use std::sync::{Arc, RwLock};

/// Whether a path is on a share the user keeps read-only. Called for every write and for every
/// frame that shows a folder's lock, so it must not wait on a server.
pub type Chosen = dyn Fn(&Path) -> bool + Send + Sync;

static CHOSEN: RwLock<Option<Arc<Chosen>>> = RwLock::new(None);

/// Say which shares the user keeps read-only (N17); `None` for none.
pub fn set_chosen(chosen: Option<Arc<Chosen>>) {
    if let Ok(mut slot) = CHOSEN.write() {
        *slot = chosen;
    }
}

/// Why nothing may be written at `path`, if so: an NFS share through GVfs, or a share the user
/// keeps read-only.
pub fn why_read_only(path: &Path) -> Option<ReadOnlyShare> {
    if gvfs_nfs(path) {
        return Some(ReadOnlyShare::Nfs);
    }
    let chosen = CHOSEN.read().ok().and_then(|slot| slot.clone());
    chosen
        .is_some_and(|chosen| chosen(path))
        .then_some(ReadOnlyShare::Chosen)
}

/// Whether `path` is on a read-only share ([`why_read_only`]).
pub fn read_only_share(path: &Path) -> bool {
    why_read_only(path).is_some()
}

/// A path inside a GVfs NFS mount: below a `gvfs` folder (the FUSE bridge, in the runtime
/// folder), in a mount named `nfs:host=…`. Lexical: it touches nothing, so it never waits on
/// the server.
fn gvfs_nfs(path: &Path) -> bool {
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
    match why_read_only(path) {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

/// A write refused because it is on a read-only share.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadOnlyShare {
    /// An NFS share mounted through GVfs (N6).
    Nfs,
    /// A share the user keeps read-only (N17).
    Chosen,
}

impl std::fmt::Display for ReadOnlyShare {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Nfs => {
                "This NFS share is read-only in xxplorer: writing through GVfs can hang or lose \
                 data. Copy files off the share instead."
            }
            Self::Chosen => {
                "This share is read-only: it was set so in Connect to Server's options. Copy \
                 files off the share instead."
            }
        })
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
        let error = anyhow::Error::from(ReadOnlyShare::Nfs).context("Copy failed");
        assert!(is_read_only_share(&error));
        let io: std::io::Error = ReadOnlyShare::Chosen.into();
        assert!(is_read_only_share(&anyhow::Error::from(io)));
        assert!(!is_read_only_share(&anyhow::anyhow!("other")));
        assert!(ReadOnlyShare::Nfs.to_string().contains("read-only"));
        assert!(ReadOnlyShare::Chosen.to_string().contains("read-only"));
    }

    /// N17: a share the app says the user keeps read-only refuses writes too, with its own
    /// reason; the GVfs NFS rule still comes first.
    #[test]
    fn a_share_chosen_read_only_refuses_writes() {
        // A place no other test asks about: the setting is the whole process's.
        let share = Path::new("/run/user/1000/gvfs/smb-share:server=n17-test,share=kept");
        assert_eq!(why_read_only(&share.join("a.txt")), None);
        set_chosen(Some(Arc::new(move |path: &Path| path.starts_with(share))));
        assert_eq!(
            refuse_writes(&share.join("a.txt")),
            Err(ReadOnlyShare::Chosen)
        );
        assert!(refuse_writes(Path::new("/home/me/a.txt")).is_ok());
        assert_eq!(
            why_read_only(Path::new("/run/user/1000/gvfs/nfs:host=nas/x")),
            Some(ReadOnlyShare::Nfs)
        );
        set_chosen(None);
        assert!(refuse_writes(&share.join("a.txt")).is_ok());
    }
}
