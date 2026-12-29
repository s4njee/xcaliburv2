//! The far side of a remote folder that xxplorer shows as files by itself, path by path: what
//! the loopback NFS server on a Mac (`nfs_bridge.rs`) and the WinFsp drive on Windows
//! (`drive.rs`) ask an SFTP session for.

use std::collections::HashMap;

use async_trait::async_trait;

/// The file id of the folder itself.
pub(crate) const ROOT: u64 = 1;

/// Why the far side refused, or didn't answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    NoEntry,
    Access,
    NotPermitted,
    Exists,
    NotEmpty,
    Unsupported,
    ReadOnly,
    /// The item was removed, or replaced by another.
    Stale,
    /// The connection is gone, or the server took too long.
    Lost,
    Io,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    File,
    Dir,
    Link,
}

/// What the far side says about one item (seconds since the epoch, as SFTP has them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Attr {
    pub kind: Kind,
    pub size: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub atime: u32,
    pub mtime: u32,
}

/// An attribute change; `None` leaves that attribute as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Change {
    pub size: Option<u64>,
    pub mode: Option<u32>,
    /// Owner and group, both given (SFTP sets them together).
    pub owner: Option<(u32, u32)>,
    /// Access and modification times, both given.
    pub times: Option<(u32, u32)>,
}

impl Change {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Change::default()
    }
}

/// The far side, path by path. Paths are absolute remote paths, as bytes. A read-only remote
/// leaves the changing calls at their default, which refuses.
#[async_trait]
pub(crate) trait Remote: Send + Sync + 'static {
    fn read_only(&self) -> bool {
        false
    }
    /// The item itself, never what a link points at.
    async fn lstat(&self, path: &[u8]) -> Result<Attr, Fault>;
    /// What a link points at, or the item itself if it is none.
    async fn follow(&self, path: &[u8]) -> Result<Attr, Fault> {
        self.lstat(&self.resolve(path).await?).await
    }
    /// The folder's entries without `.` and `..`, in any order.
    async fn list(&self, path: &[u8]) -> Result<Vec<(Vec<u8>, Attr)>, Fault>;
    /// Up to `count` bytes from `offset`; fewer only at the end of the file.
    async fn read(&self, path: &[u8], offset: u64, count: u32) -> Result<Vec<u8>, Fault>;
    /// Where the link at `path` leads, as an absolute remote path with every link resolved.
    async fn resolve(&self, path: &[u8]) -> Result<Vec<u8>, Fault>;
    async fn write(&self, _path: &[u8], _offset: u64, _data: &[u8]) -> Result<(), Fault> {
        Err(Fault::ReadOnly)
    }
    /// Create a file, or with `exclusive` only a new one; `truncate` empties an existing one.
    async fn create(
        &self,
        _path: &[u8],
        _exclusive: bool,
        _mode: Option<u32>,
        _truncate: bool,
    ) -> Result<(), Fault> {
        Err(Fault::ReadOnly)
    }
    async fn mkdir(&self, _path: &[u8]) -> Result<(), Fault> {
        Err(Fault::ReadOnly)
    }
    async fn remove(&self, _path: &[u8], _dir: bool) -> Result<(), Fault> {
        Err(Fault::ReadOnly)
    }
    /// Rename, replacing what is at `to` as POSIX rename does.
    async fn rename(&self, _from: &[u8], _to: &[u8]) -> Result<(), Fault> {
        Err(Fault::ReadOnly)
    }
    /// Rename where nothing is at `to` yet; refused with [`Fault::Exists`] otherwise.
    async fn rename_new(&self, from: &[u8], to: &[u8]) -> Result<(), Fault> {
        match self.lstat(to).await {
            Ok(_) => Err(Fault::Exists),
            Err(Fault::NoEntry) => self.rename(from, to).await,
            Err(fault) => Err(fault),
        }
    }
    async fn symlink(&self, _path: &[u8], _target: &[u8]) -> Result<(), Fault> {
        Err(Fault::ReadOnly)
    }
    async fn hard_link(&self, _from: &[u8], _to: &[u8]) -> Result<(), Fault> {
        Err(Fault::ReadOnly)
    }
    /// Change attributes of an item that is not a link.
    async fn set(&self, _path: &[u8], _change: &Change) -> Result<(), Fault> {
        Err(Fault::ReadOnly)
    }
    /// The size of the file system `path` is on and what is free there, in bytes, if known.
    async fn space(&self, _path: &[u8]) -> Result<Option<(u64, u64)>, Fault> {
        Ok(None)
    }
    /// Make the file's written data durable, where the far side can.
    async fn sync(&self, _path: &[u8]) -> Result<(), Fault> {
        Ok(())
    }
}

/// Whether `path` is `prefix` or lies inside it.
pub(crate) fn within(path: &[u8], prefix: &[u8]) -> bool {
    path == prefix
        || (path.starts_with(prefix)
            && (prefix.ends_with(b"/") || path.get(prefix.len()) == Some(&b'/')))
}

pub(crate) fn child(dir: &[u8], name: &[u8]) -> Vec<u8> {
    let mut path = dir.to_vec();
    if !path.ends_with(b"/") {
        path.push(b'/');
    }
    path.extend_from_slice(name);
    path
}

pub(crate) fn parent(path: &[u8]) -> &[u8] {
    match path.iter().rposition(|&b| b == b'/') {
        Some(0) => b"/",
        Some(at) => &path[..at],
        None => path,
    }
}

/// A single name: not empty, `.` or `..`, and without `/` or NUL.
pub(crate) fn plain_name(name: &[u8]) -> bool {
    !name.is_empty() && name != b"." && name != b".." && !name.contains(&b'/') && !name.contains(&0)
}

/// File ids for remote paths, stable for the session: they follow renames, and a removed
/// item's id goes stale rather than being reused (the job engine identifies items by id).
pub(crate) struct Ids {
    pub(crate) root: Vec<u8>,
    next: u64,
    by_path: HashMap<Vec<u8>, u64>,
    paths: HashMap<u64, Vec<u8>>,
}

impl Ids {
    pub(crate) fn new(root: Vec<u8>) -> Self {
        Ids {
            root,
            next: ROOT + 1,
            by_path: HashMap::new(),
            paths: HashMap::new(),
        }
    }

    pub(crate) fn id(&mut self, path: Vec<u8>) -> u64 {
        if path == self.root {
            return ROOT;
        }
        if let Some(&id) = self.by_path.get(&path) {
            return id;
        }
        let id = self.next;
        self.next += 1;
        self.paths.insert(id, path.clone());
        self.by_path.insert(path, id);
        id
    }

    pub(crate) fn path(&self, id: u64) -> Result<Vec<u8>, Fault> {
        if id == ROOT {
            return Ok(self.root.clone());
        }
        self.paths
            .get(&id)
            .filter(|path| !path.is_empty())
            .cloned()
            .ok_or(Fault::Stale)
    }

    pub(crate) fn rename(&mut self, from: &[u8], to: &[u8]) {
        self.remove(to);
        let moved: Vec<(Vec<u8>, u64)> = self
            .by_path
            .iter()
            .filter(|(path, _)| within(path, from))
            .map(|(path, id)| (path.clone(), *id))
            .collect();
        for (old, id) in moved {
            let mut new = to.to_vec();
            new.extend_from_slice(&old[from.len()..]);
            self.by_path.remove(&old);
            self.by_path.insert(new.clone(), id);
            self.paths.insert(id, new);
        }
    }

    pub(crate) fn remove(&mut self, path: &[u8]) {
        let gone: Vec<(Vec<u8>, u64)> = self
            .by_path
            .iter()
            .filter(|(p, _)| within(p, path))
            .map(|(p, id)| (p.clone(), *id))
            .collect();
        for (p, id) in gone {
            self.by_path.remove(&p);
            self.paths.insert(id, Vec::new());
        }
    }
}

/// A link's target as this computer should see it: relative, and inside the folder. Anything that
/// leads out of the folder, or can't be written as plain names, is `None`.
pub(crate) fn local_link(root: &[u8], link: &[u8], target: &[u8]) -> Option<Vec<u8>> {
    if !within(link, root) || !within(target, root) {
        return None;
    }
    let inside = |path: &[u8]| -> Vec<Vec<u8>> {
        path[root.len()..]
            .split(|&b| b == b'/')
            .filter(|part| !part.is_empty())
            .map(<[u8]>::to_vec)
            .collect()
    };
    let target_parts = inside(target);
    if target_parts.iter().any(|part| !plain_name(part)) {
        return None;
    }
    let link_parts = inside(parent(link));
    // Not further up than needed, so that a folder can be moved with the links in it.
    let same = (link_parts.iter().zip(&target_parts))
        .take_while(|(a, b)| a == b)
        .count();
    let mut relative: Vec<Vec<u8>> = vec![b"..".to_vec(); link_parts.len() - same];
    relative.extend(target_parts.into_iter().skip(same));
    if relative.is_empty() {
        return Some(b".".to_vec());
    }
    Some(relative.join(&b'/'))
}
