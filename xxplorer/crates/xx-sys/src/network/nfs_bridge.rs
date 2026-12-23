//! Remote folders on a Mac, which has no FUSE (spike D7, MAC-N5; `spikes/mac-remote-fs/RESULTS.md`).
//! xxplorer serves the folder as NFSv3 on 127.0.0.1 and the Mac's own NFS client mounts it,
//! without an administrator, a kernel extension or a dialog.
//!
//! [`Remote`] is the far side (SFTP). [`Export`] makes it the NFS server's file system, with the
//! rules the FUSE mounts keep on Linux (`sftp/filesystem.rs`): file ids are stable for the session
//! and follow renames, a link that leaves the folder reads as refused, attribute changes never
//! follow a remote link, and names are bytes.
//!
//! Only this account should reach the folder: the mount sits in the user's private temporary
//! folder, the server answers only a random export path, and file handles carry a random secret.
//! Another account that reads the mount table can still learn the export path, so on a Mac
//! shared between accounts the folder is open to them while it is mounted.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use nessie_nfsserve::nfs::{
    fattr3, fileid3, filename3, ftype3, nfs_fh3, nfspath3, nfsstat3, nfstime3, sattr3, set_atime,
    set_gid3, set_mode3, set_mtime, set_size3, set_uid3, specdata3,
};
use nessie_nfsserve::vfs::{DirEntry, NFSFileSystem, ReadDirResult, VFSCapabilities};

/// How long a listing answers for its children, and attributes for their file.
const FRESH: Duration = Duration::from_secs(1);
const ROOT: fileid3 = 1;
/// The file system id the Mac sees ("xx").
const FSID: u64 = 0x7878;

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
    fn is_empty(&self) -> bool {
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
    async fn lstat(&self, path: &[u8]) -> Result<Attr, nfsstat3>;
    /// The folder's entries without `.` and `..`, in any order.
    async fn list(&self, path: &[u8]) -> Result<Vec<(Vec<u8>, Attr)>, nfsstat3>;
    /// Up to `count` bytes from `offset`; fewer only at the end of the file.
    async fn read(&self, path: &[u8], offset: u64, count: u32) -> Result<Vec<u8>, nfsstat3>;
    /// Where the link at `path` leads, as an absolute remote path with every link resolved.
    async fn resolve(&self, path: &[u8]) -> Result<Vec<u8>, nfsstat3>;
    async fn write(&self, _path: &[u8], _offset: u64, _data: &[u8]) -> Result<(), nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    /// Create a file, or with `exclusive` only a new one; `truncate` empties an existing one.
    async fn create(
        &self,
        _path: &[u8],
        _exclusive: bool,
        _mode: Option<u32>,
        _truncate: bool,
    ) -> Result<(), nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    async fn mkdir(&self, _path: &[u8]) -> Result<(), nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    async fn remove(&self, _path: &[u8], _dir: bool) -> Result<(), nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    /// Rename, replacing what is at `to` as POSIX rename does.
    async fn rename(&self, _from: &[u8], _to: &[u8]) -> Result<(), nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    async fn symlink(&self, _path: &[u8], _target: &[u8]) -> Result<(), nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    async fn hard_link(&self, _from: &[u8], _to: &[u8]) -> Result<(), nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    /// Change attributes of an item that is not a link.
    async fn set(&self, _path: &[u8], _change: &Change) -> Result<(), nfsstat3> {
        Err(nfsstat3::NFS3ERR_ROFS)
    }
    /// Make the file's written data durable, where the far side can.
    async fn sync(&self, _path: &[u8]) -> Result<(), nfsstat3> {
        Ok(())
    }
}

/// Whether `path` is `prefix` or lies inside it.
fn within(path: &[u8], prefix: &[u8]) -> bool {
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

fn parent(path: &[u8]) -> &[u8] {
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
struct Ids {
    root: Vec<u8>,
    next: fileid3,
    by_path: HashMap<Vec<u8>, fileid3>,
    paths: HashMap<fileid3, Vec<u8>>,
}

impl Ids {
    fn new(root: Vec<u8>) -> Self {
        Ids {
            root,
            next: ROOT + 1,
            by_path: HashMap::new(),
            paths: HashMap::new(),
        }
    }

    fn id(&mut self, path: Vec<u8>) -> fileid3 {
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

    fn path(&self, id: fileid3) -> Result<Vec<u8>, nfsstat3> {
        if id == ROOT {
            return Ok(self.root.clone());
        }
        self.paths
            .get(&id)
            .filter(|path| !path.is_empty())
            .cloned()
            .ok_or(nfsstat3::NFS3ERR_STALE)
    }

    fn rename(&mut self, from: &[u8], to: &[u8]) {
        self.remove(to);
        let moved: Vec<(Vec<u8>, fileid3)> = self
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

    fn remove(&mut self, path: &[u8]) {
        let gone: Vec<(Vec<u8>, fileid3)> = self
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

type Listing = Arc<Vec<(fileid3, Vec<u8>, Attr)>>;

/// Attributes and listings, each good for [`FRESH`].
#[derive(Default)]
struct Cache {
    attrs: HashMap<fileid3, (Instant, Attr)>,
    listings: HashMap<fileid3, (Instant, Listing)>,
}

impl Cache {
    fn attr(&self, id: fileid3) -> Option<Attr> {
        self.attrs
            .get(&id)
            .filter(|(at, _)| at.elapsed() < FRESH)
            .map(|(_, attr)| *attr)
    }

    fn listing(&self, dir: fileid3) -> Option<Listing> {
        self.listings
            .get(&dir)
            .filter(|(at, _)| at.elapsed() < FRESH)
            .map(|(_, listing)| listing.clone())
    }

    fn clear(&mut self) {
        self.attrs.clear();
        self.listings.clear();
    }
}

/// The remote user's files read as this user's, as the Mac shows an NFS server's owners as they
/// are and would lock everything else away.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Owner {
    pub remote: (u32, u32),
    pub local: (u32, u32),
}

impl Owner {
    fn shown(&self, uid: u32, gid: u32) -> (u32, u32) {
        (
            if uid == self.remote.0 {
                self.local.0
            } else {
                uid
            },
            if gid == self.remote.1 {
                self.local.1
            } else {
                gid
            },
        )
    }

    fn stored(&self, uid: u32, gid: u32) -> (u32, u32) {
        (
            if uid == self.local.0 {
                self.remote.0
            } else {
                uid
            },
            if gid == self.local.1 {
                self.remote.1
            } else {
                gid
            },
        )
    }
}

/// The NFS server's view of a [`Remote`] folder.
pub(crate) struct Export<R> {
    remote: R,
    ids: Mutex<Ids>,
    cache: Mutex<Cache>,
    owner: Owner,
    secret: [u8; 16],
}

fn time(seconds: u32) -> nfstime3 {
    nfstime3 {
        seconds,
        nseconds: 0,
    }
}

fn now() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs().min(u64::from(u32::MAX)) as u32)
}

impl<R: Remote> Export<R> {
    pub(crate) fn new(remote: R, root: Vec<u8>, owner: Owner, secret: [u8; 16]) -> Self {
        Export {
            remote,
            ids: Mutex::new(Ids::new(root)),
            cache: Mutex::new(Cache::default()),
            owner,
            secret,
        }
    }

    fn path(&self, id: fileid3) -> Result<Vec<u8>, nfsstat3> {
        self.ids.lock().unwrap().path(id)
    }

    fn root(&self) -> Vec<u8> {
        self.ids.lock().unwrap().root.clone()
    }

    fn fattr(&self, id: fileid3, attr: &Attr) -> fattr3 {
        let (uid, gid) = self.owner.shown(attr.uid, attr.gid);
        fattr3 {
            ftype: match attr.kind {
                Kind::File => ftype3::NF3REG,
                Kind::Dir => ftype3::NF3DIR,
                Kind::Link => ftype3::NF3LNK,
            },
            mode: attr.mode & 0o7777,
            nlink: if attr.kind == Kind::Dir { 2 } else { 1 },
            uid,
            gid,
            size: attr.size,
            used: attr.size.div_ceil(4096) * 4096,
            rdev: specdata3::default(),
            fsid: FSID,
            fileid: id,
            atime: time(attr.atime),
            mtime: time(attr.mtime),
            ctime: time(attr.mtime),
        }
    }

    /// Ask the far side about `path`, give it an id, and remember its attributes.
    async fn learn(&self, path: Vec<u8>) -> Result<(fileid3, Attr), nfsstat3> {
        let attr = self.remote.lstat(&path).await?;
        let id = self.ids.lock().unwrap().id(path);
        self.cache
            .lock()
            .unwrap()
            .attrs
            .insert(id, (Instant::now(), attr));
        Ok((id, attr))
    }

    async fn attr(&self, id: fileid3) -> Result<Attr, nfsstat3> {
        if let Some(attr) = self.cache.lock().unwrap().attr(id) {
            return Ok(attr);
        }
        let path = self.path(id)?;
        let attr = self.remote.lstat(&path).await?;
        self.cache
            .lock()
            .unwrap()
            .attrs
            .insert(id, (Instant::now(), attr));
        Ok(attr)
    }

    fn writable(&self) -> Result<(), nfsstat3> {
        if self.remote.read_only() {
            Err(nfsstat3::NFS3ERR_ROFS)
        } else {
            Ok(())
        }
    }

    /// The path for a new or changed name in folder `dir`.
    fn named(&self, dir: fileid3, name: &filename3) -> Result<Vec<u8>, nfsstat3> {
        if !plain_name(&name.0) {
            return Err(nfsstat3::NFS3ERR_INVAL);
        }
        Ok(child(&self.path(dir)?, &name.0))
    }

    /// Something changed: every listing and attribute is asked for again.
    fn changed(&self) {
        self.cache.lock().unwrap().clear();
    }

    async fn listing(&self, dir: fileid3, fresh: bool) -> Result<Listing, nfsstat3> {
        if !fresh && let Some(listing) = self.cache.lock().unwrap().listing(dir) {
            return Ok(listing);
        }
        let path = self.path(dir)?;
        let mut entries = self.remote.list(&path).await?;
        entries.retain(|(name, _)| plain_name(name));
        // Cookies are positions in the listing, so it must come back in the same order.
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let listing: Listing = {
            let mut ids = self.ids.lock().unwrap();
            Arc::new(
                entries
                    .into_iter()
                    .map(|(name, attr)| (ids.id(child(&path, &name)), name, attr))
                    .collect(),
            )
        };
        let now = Instant::now();
        let mut cache = self.cache.lock().unwrap();
        for (id, _, attr) in listing.iter() {
            cache.attrs.insert(*id, (now, *attr));
        }
        cache.listings.insert(dir, (now, listing.clone()));
        Ok(listing)
    }
}

/// A link's target as the Mac should see it: relative, and inside the folder. Anything that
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
    let depth = inside(parent(link)).len();
    let mut relative: Vec<Vec<u8>> = vec![b"..".to_vec(); depth];
    relative.extend(target_parts);
    if relative.is_empty() {
        return Some(b".".to_vec());
    }
    Some(relative.join(&b'/'))
}

#[async_trait]
impl<R: Remote> NFSFileSystem for Export<R> {
    fn capabilities(&self) -> VFSCapabilities {
        if self.remote.read_only() {
            VFSCapabilities::ReadOnly
        } else {
            VFSCapabilities::ReadWrite
        }
    }

    fn root_dir(&self) -> fileid3 {
        ROOT
    }

    async fn lookup(&self, dirid: fileid3, filename: &filename3) -> Result<fileid3, nfsstat3> {
        let dir = self.path(dirid)?;
        match &filename.0[..] {
            b"." => return Ok(dirid),
            b".." => {
                let root = self.root();
                if dir == root {
                    return Ok(ROOT);
                }
                return Ok(self.ids.lock().unwrap().id(parent(&dir).to_vec()));
            }
            name if !plain_name(name) => return Err(nfsstat3::NFS3ERR_NOENT),
            _ => {}
        }
        // A fresh listing answers for its children, present or not.
        let listed = self.cache.lock().unwrap().listing(dirid);
        if let Some(listing) = listed {
            return listing
                .iter()
                .find(|(_, name, _)| name[..] == filename.0[..])
                .map(|(id, _, _)| *id)
                .ok_or(nfsstat3::NFS3ERR_NOENT);
        }
        Ok(self.learn(child(&dir, &filename.0)).await?.0)
    }

    async fn getattr(&self, id: fileid3) -> Result<fattr3, nfsstat3> {
        let attr = self.attr(id).await?;
        Ok(self.fattr(id, &attr))
    }

    async fn setattr(&self, id: fileid3, setattr: sattr3) -> Result<fattr3, nfsstat3> {
        self.writable()?;
        let path = self.path(id)?;
        let current = self.remote.lstat(&path).await?;
        let mut change = Change::default();
        if let set_size3::size(size) = setattr.size {
            change.size = Some(size);
        }
        if let set_mode3::mode(mode) = setattr.mode {
            change.mode = Some(mode & 0o7777);
        }
        let uid = match setattr.uid {
            set_uid3::uid(uid) => Some(uid),
            set_uid3::Void => None,
        };
        let gid = match setattr.gid {
            set_gid3::gid(gid) => Some(gid),
            set_gid3::Void => None,
        };
        if uid.is_some() || gid.is_some() {
            let (shown_uid, shown_gid) = self.owner.shown(current.uid, current.gid);
            change.owner = Some(
                self.owner
                    .stored(uid.unwrap_or(shown_uid), gid.unwrap_or(shown_gid)),
            );
        }
        let atime = match setattr.atime {
            set_atime::DONT_CHANGE => None,
            set_atime::SET_TO_SERVER_TIME => Some(now()),
            set_atime::SET_TO_CLIENT_TIME(t) => Some(t.seconds),
        };
        let mtime = match setattr.mtime {
            set_mtime::DONT_CHANGE => None,
            set_mtime::SET_TO_SERVER_TIME => Some(now()),
            set_mtime::SET_TO_CLIENT_TIME(t) => Some(t.seconds),
        };
        if atime.is_some() || mtime.is_some() {
            change.times = Some((
                atime.unwrap_or(current.atime),
                mtime.unwrap_or(current.mtime),
            ));
        }
        if current.kind == Kind::Link {
            // SFTP setstat follows links, so a change here could land on a file outside the
            // folder. Link modes and times are cosmetic: leave them.
            if change.size.is_some() || change.owner.is_some() {
                return Err(nfsstat3::NFS3ERR_PERM);
            }
            return Ok(self.fattr(id, &current));
        }
        if !change.is_empty() {
            self.remote.set(&path, &change).await?;
            self.changed();
        }
        Ok(self.fattr(id, &self.learn(path).await?.1))
    }

    async fn read(
        &self,
        id: fileid3,
        offset: u64,
        count: u32,
    ) -> Result<(Vec<u8>, bool), nfsstat3> {
        let path = self.path(id)?;
        let data = self.remote.read(&path, offset, count).await?;
        let eof = (data.len() as u64) < u64::from(count);
        Ok((data, eof))
    }

    async fn write(&self, id: fileid3, offset: u64, data: &[u8]) -> Result<fattr3, nfsstat3> {
        self.writable()?;
        let path = self.path(id)?;
        self.remote.write(&path, offset, data).await?;
        // The file grew or changed; spare a round trip when its attributes are known.
        let known = self.cache.lock().unwrap().attr(id);
        let attr = match known {
            Some(mut attr) => {
                attr.size = attr.size.max(offset + data.len() as u64);
                attr.mtime = now();
                self.cache
                    .lock()
                    .unwrap()
                    .attrs
                    .insert(id, (Instant::now(), attr));
                attr
            }
            None => self.learn(path).await?.1,
        };
        self.cache.lock().unwrap().listings.clear();
        Ok(self.fattr(id, &attr))
    }

    /// Writes reply UNSTABLE (the default `write_stable`), so COMMIT makes them durable.
    async fn commit(&self, id: fileid3, _offset: u64, _count: u32) -> Result<(), nfsstat3> {
        let path = self.path(id)?;
        self.remote.sync(&path).await
    }

    async fn create(
        &self,
        dirid: fileid3,
        filename: &filename3,
        attr: sattr3,
    ) -> Result<(fileid3, fattr3), nfsstat3> {
        self.writable()?;
        let path = self.named(dirid, filename)?;
        let mode = match attr.mode {
            set_mode3::mode(mode) => Some(mode & 0o7777),
            set_mode3::Void => None,
        };
        let truncate = matches!(attr.size, set_size3::size(0));
        self.remote.create(&path, false, mode, truncate).await?;
        self.changed();
        let (id, attr) = self.learn(path).await?;
        Ok((id, self.fattr(id, &attr)))
    }

    async fn create_exclusive(
        &self,
        dirid: fileid3,
        filename: &filename3,
    ) -> Result<fileid3, nfsstat3> {
        self.writable()?;
        let path = self.named(dirid, filename)?;
        self.remote.create(&path, true, None, false).await?;
        self.changed();
        Ok(self.learn(path).await?.0)
    }

    async fn mkdir(
        &self,
        dirid: fileid3,
        dirname: &filename3,
    ) -> Result<(fileid3, fattr3), nfsstat3> {
        self.writable()?;
        let path = self.named(dirid, dirname)?;
        self.remote.mkdir(&path).await?;
        self.changed();
        let (id, attr) = self.learn(path).await?;
        Ok((id, self.fattr(id, &attr)))
    }

    async fn remove(&self, dirid: fileid3, filename: &filename3) -> Result<(), nfsstat3> {
        self.writable()?;
        let path = self.named(dirid, filename)?;
        let attr = self.remote.lstat(&path).await?;
        self.remote.remove(&path, attr.kind == Kind::Dir).await?;
        self.ids.lock().unwrap().remove(&path);
        self.changed();
        Ok(())
    }

    async fn rename(
        &self,
        from_dirid: fileid3,
        from_filename: &filename3,
        to_dirid: fileid3,
        to_filename: &filename3,
    ) -> Result<(), nfsstat3> {
        self.writable()?;
        let from = self.named(from_dirid, from_filename)?;
        let to = self.named(to_dirid, to_filename)?;
        if from == to {
            return Ok(());
        }
        if within(&to, &from) {
            return Err(nfsstat3::NFS3ERR_INVAL);
        }
        self.remote.rename(&from, &to).await?;
        self.ids.lock().unwrap().rename(&from, &to);
        self.changed();
        Ok(())
    }

    async fn readdir(
        &self,
        dirid: fileid3,
        start_after: u64,
        max_entries: usize,
    ) -> Result<ReadDirResult, nfsstat3> {
        // A listing starts fresh; later pages come from the one it started.
        let listing = self.listing(dirid, start_after == 0).await?;
        let start = usize::try_from(start_after).unwrap_or(usize::MAX);
        let entries: Vec<DirEntry> = listing
            .iter()
            .enumerate()
            .skip(start)
            .take(max_entries)
            .map(|(at, (id, name, attr))| DirEntry {
                fileid: *id,
                cookie: at as u64 + 1,
                name: name.clone().into(),
                attr: self.fattr(*id, attr),
            })
            .collect();
        let end = start.saturating_add(entries.len()) >= listing.len();
        Ok(ReadDirResult { entries, end })
    }

    async fn symlink(
        &self,
        dirid: fileid3,
        linkname: &filename3,
        symlink: &nfspath3,
        _attr: &sattr3,
    ) -> Result<(fileid3, fattr3), nfsstat3> {
        self.writable()?;
        let path = self.named(dirid, linkname)?;
        if symlink.0.is_empty() || symlink.0.contains(&0) {
            return Err(nfsstat3::NFS3ERR_INVAL);
        }
        self.remote.symlink(&path, &symlink.0).await?;
        self.changed();
        let (id, attr) = self.learn(path).await?;
        Ok((id, self.fattr(id, &attr)))
    }

    async fn readlink(&self, id: fileid3) -> Result<nfspath3, nfsstat3> {
        let path = self.path(id)?;
        let target = self.remote.resolve(&path).await?;
        local_link(&self.root(), &path, &target)
            .map(Into::into)
            .ok_or(nfsstat3::NFS3ERR_ACCES)
    }

    async fn link(
        &self,
        id: fileid3,
        dirid: fileid3,
        linkname: &filename3,
    ) -> Result<fattr3, nfsstat3> {
        self.writable()?;
        let from = self.path(id)?;
        let to = self.named(dirid, linkname)?;
        self.remote.hard_link(&from, &to).await?;
        self.changed();
        let (id, attr) = self.learn(to).await?;
        Ok(self.fattr(id, &attr))
    }

    /// The handle is the file id and a secret only this server knows, so handles can't be made
    /// up by anyone who didn't get one from it.
    fn id_to_fh(&self, id: fileid3) -> nfs_fh3 {
        let mut data = self.secret.to_vec();
        data.extend_from_slice(&id.to_le_bytes());
        nfs_fh3 { data }
    }

    fn fh_to_id(&self, handle: &nfs_fh3) -> Result<fileid3, nfsstat3> {
        let data = &handle.data;
        if data.len() != 24 {
            return Err(nfsstat3::NFS3ERR_BADHANDLE);
        }
        // Compared in full, whatever differs, so timing says nothing about the secret.
        let differs = data[..16]
            .iter()
            .zip(&self.secret)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b));
        if differs != 0 {
            return Err(nfsstat3::NFS3ERR_STALE);
        }
        Ok(u64::from_le_bytes(data[16..].try_into().unwrap()))
    }
}

/// 16 random bytes from the system's generator.
pub(crate) fn secret() -> std::io::Result<[u8; 16]> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[cfg(target_os = "macos")]
pub use mount::{Mount, sweep};
#[cfg(target_os = "macos")]
pub(crate) use mount::{bridged, mount};

#[cfg(target_os = "macos")]
mod mount {
    use std::io;
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Mutex;
    use std::time::Duration;

    use anyhow::{Context, bail};
    use nessie_nfsserve::tcp::{NFSTcp, NFSTcpListener};

    use super::{Export, Remote};

    /// This process's mounts and their names for people, for the sidebar: the Mac lists only
    /// `/Volumes`, and an NFS mount carries no name of its own.
    static MOUNTED: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());

    /// The name of this process's bridge mount at `path`, if it is one.
    pub(crate) fn bridged(path: &Path) -> Option<String> {
        MOUNTED
            .lock()
            .unwrap()
            .iter()
            .find(|(mounted, _)| mounted == path)
            .map(|(_, label)| label.clone())
    }

    /// A remote folder mounted through the loopback NFS server. Unmounts when dropped.
    pub struct Mount {
        directory: Option<tempfile::TempDir>,
        runtime: Option<tokio::runtime::Runtime>,
        /// Kept as long as the mount: dropped after it is gone.
        _held: Option<Box<dyn std::any::Any + Send>>,
    }

    impl Mount {
        /// Keeps `value` until the mount goes.
        pub(crate) fn hold(mut self, value: Box<dyn std::any::Any + Send>) -> Self {
            self._held = Some(value);
            self
        }

        pub fn path(&self) -> &Path {
            self.directory
                .as_ref()
                .map_or(Path::new(""), tempfile::TempDir::path)
        }

        pub fn disconnect(mut self) -> io::Result<()> {
            self.unmount()
        }

        fn unmount(&mut self) -> io::Result<()> {
            let Some(directory) = self.directory.take() else {
                return Ok(());
            };
            let result = unmount(directory.path());
            if result.is_ok() {
                MOUNTED
                    .lock()
                    .unwrap()
                    .retain(|(path, _)| path != directory.path());
                // The server goes only once nothing is mounted from it.
                drop(self.runtime.take());
                drop(directory);
            } else {
                // Still mounted: keep serving it rather than leave a mount without a server.
                std::mem::forget(directory);
                std::mem::forget(self.runtime.take());
            }
            result
        }
    }

    impl Drop for Mount {
        fn drop(&mut self) {
            if let Err(error) = self.unmount() {
                tracing::warn!("unmounting a remote folder: {error}");
            }
        }
    }

    /// Unmount `path`, forcing it if the plain unmount is refused (a dead server).
    fn unmount(path: &Path) -> io::Result<()> {
        let plain = Command::new("/sbin/umount").arg(path).output()?;
        if plain.status.success() {
            return Ok(());
        }
        let forced = Command::new("/sbin/umount").arg("-f").arg(path).output()?;
        if forced.status.success() {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "Could not unmount {}: {}",
            path.display(),
            String::from_utf8_lossy(&plain.stderr).trim()
        )))
    }

    /// Whether a mount-table source names a loopback bridge export (`127.0.0.1:/` and 32 hex).
    pub(super) fn is_bridge_source(source: &str) -> bool {
        source
            .strip_prefix("127.0.0.1:/")
            .is_some_and(|name| name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit()))
    }

    /// The port in the name of a mount's folder, `host-<port>-…`.
    pub(super) fn port(folder: &Path) -> Option<u16> {
        let name = folder.file_name()?.to_str()?.strip_prefix("host-")?;
        name.split_once('-')?.0.parse().ok()
    }

    /// Whether the xxplorer that serves the mount in `folder` still runs.
    fn served(folder: &Path) -> bool {
        port(folder).is_some_and(|port| {
            let server = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
            TcpStream::connect_timeout(&server, Duration::from_secs(1)).is_ok()
        })
    }

    /// Mounts left in `mount_root` by an xxplorer that ended without unmounting (a crash): their
    /// server is gone, so every call on them would wait out the timeout. Unmount them, and leave
    /// those of another xxplorer that still runs.
    pub fn sweep(mount_root: &Path) {
        // As the mount table has it (/var is a link to /private/var).
        let Ok(mount_root) = std::fs::canonicalize(mount_root) else {
            return;
        };
        let mounted = MOUNTED.lock().unwrap().clone();
        for mount in xx_core::fs::system_mounts().unwrap_or_default() {
            if mount.path.parent() == Some(&*mount_root)
                && is_bridge_source(&mount.source)
                && !mounted.iter().any(|(path, _)| *path == mount.path)
                && !served(&mount.path)
                && unmount(&mount.path).is_ok()
            {
                let _ = std::fs::remove_dir(&mount.path);
            }
        }
    }

    /// Serve `export` on a free loopback port from `runtime` and mount it in a new folder in
    /// `mount_root` (which must sit in the user's private temporary folder).
    pub(crate) fn mount<R: Remote>(
        runtime: tokio::runtime::Runtime,
        export: Export<R>,
        label: &str,
        mount_root: &Path,
    ) -> anyhow::Result<Mount> {
        std::fs::create_dir_all(mount_root)?;
        // As the mount table has it (/var is a link to /private/var).
        let mount_root = std::fs::canonicalize(mount_root)?;
        sweep(&mount_root);
        let read_only = export.remote.read_only();
        let name = super::secret()?
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let listener = runtime.block_on(async {
            let mut listener = NFSTcpListener::bind("127.0.0.1:0", export).await?;
            listener.with_export_name(&name);
            Ok::<_, io::Error>(listener)
        })?;
        let port = listener.get_listen_port();
        // The port tells another xxplorer whether this one still serves the mount.
        let directory = tempfile::Builder::new()
            .prefix(&format!("host-{port}-"))
            .tempdir_in(&mount_root)?;
        runtime.spawn(async move {
            if let Err(error) = listener.handle_forever().await {
                tracing::warn!("the loopback NFS server stopped: {error}");
            }
        });
        // xs copies files there behind this mount's back: a name it lacked may exist now.
        let mut options = format!(
            "vers=3,tcp,port={port},mountport={port},nolocks,locallocks,nobrowse,nodev,nosuid,\
             soft,intr,timeo=10,retrans=3,nonegnamecache"
        );
        if read_only {
            options.push_str(",rdonly");
        }
        let output = Command::new("/sbin/mount_nfs")
            .arg("-o")
            .arg(&options)
            .arg(format!("127.0.0.1:/{name}"))
            .arg(directory.path())
            .output()
            .context("Could not run mount_nfs")?;
        if !output.status.success() {
            bail!(
                "Could not mount {label}: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        MOUNTED
            .lock()
            .unwrap()
            .push((directory.path().to_path_buf(), label.to_string()));
        Ok(Mount {
            directory: Some(directory),
            runtime: Some(runtime),
            _held: None,
        })
    }

    #[cfg(test)]
    mod tests {
        use std::path::Path;

        #[test]
        fn a_folder_names_its_servers_port() {
            let port = |name: &str| super::port(&Path::new("/tmp/sftp").join(name));
            assert_eq!(port("host-51234-aB3xYz"), Some(51234));
            // As earlier versions named them, and others.
            assert_eq!(port("host-aB3xYz"), None);
            assert_eq!(port("host-99999-aB3xYz"), None);
            assert_eq!(port("51234-aB3xYz"), None);
        }

        #[test]
        fn only_bridge_exports_are_swept() {
            assert!(super::is_bridge_source(
                "127.0.0.1:/0123456789abcdef0123456789abcdef"
            ));
            assert!(!super::is_bridge_source("127.0.0.1:/"));
            assert!(!super::is_bridge_source("freya:/mnt/raid6/tv"));
            assert!(!super::is_bridge_source(
                "127.0.0.1:/0123456789abcdef0123456789abcdeg"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};

    /// A local folder standing in for the far side, with the same contract SFTP keeps.
    struct Local;

    fn os(path: &[u8]) -> &Path {
        Path::new(std::ffi::OsStr::from_bytes(path))
    }

    fn status(error: std::io::Error) -> nfsstat3 {
        match error.kind() {
            std::io::ErrorKind::NotFound => nfsstat3::NFS3ERR_NOENT,
            std::io::ErrorKind::AlreadyExists => nfsstat3::NFS3ERR_EXIST,
            std::io::ErrorKind::PermissionDenied => nfsstat3::NFS3ERR_ACCES,
            std::io::ErrorKind::DirectoryNotEmpty => nfsstat3::NFS3ERR_NOTEMPTY,
            _ => nfsstat3::NFS3ERR_IO,
        }
    }

    fn attr(meta: &std::fs::Metadata) -> Attr {
        Attr {
            kind: if meta.is_symlink() {
                Kind::Link
            } else if meta.is_dir() {
                Kind::Dir
            } else {
                Kind::File
            },
            size: meta.len(),
            mode: meta.mode() & 0o7777,
            uid: meta.uid(),
            gid: meta.gid(),
            atime: meta.atime() as u32,
            mtime: meta.mtime() as u32,
        }
    }

    #[async_trait]
    impl Remote for Local {
        async fn lstat(&self, path: &[u8]) -> Result<Attr, nfsstat3> {
            Ok(attr(&std::fs::symlink_metadata(os(path)).map_err(status)?))
        }
        async fn list(&self, path: &[u8]) -> Result<Vec<(Vec<u8>, Attr)>, nfsstat3> {
            let mut out = Vec::new();
            for entry in std::fs::read_dir(os(path)).map_err(status)? {
                let entry = entry.map_err(status)?;
                let meta = std::fs::symlink_metadata(entry.path()).map_err(status)?;
                out.push((entry.file_name().as_bytes().to_vec(), attr(&meta)));
            }
            Ok(out)
        }
        async fn read(&self, path: &[u8], offset: u64, count: u32) -> Result<Vec<u8>, nfsstat3> {
            use std::io::{Read, Seek};
            let mut file = std::fs::File::open(os(path)).map_err(status)?;
            file.seek(std::io::SeekFrom::Start(offset))
                .map_err(status)?;
            let mut data = Vec::new();
            file.take(u64::from(count))
                .read_to_end(&mut data)
                .map_err(status)?;
            Ok(data)
        }
        async fn resolve(&self, path: &[u8]) -> Result<Vec<u8>, nfsstat3> {
            Ok(std::fs::canonicalize(os(path))
                .map_err(status)?
                .as_os_str()
                .as_bytes()
                .to_vec())
        }
        async fn write(&self, path: &[u8], offset: u64, data: &[u8]) -> Result<(), nfsstat3> {
            use std::os::unix::fs::FileExt;
            let file = std::fs::OpenOptions::new()
                .write(true)
                .open(os(path))
                .map_err(status)?;
            file.write_all_at(data, offset).map_err(status)
        }
        async fn create(
            &self,
            path: &[u8],
            exclusive: bool,
            mode: Option<u32>,
            truncate: bool,
        ) -> Result<(), nfsstat3> {
            use std::os::unix::fs::OpenOptionsExt;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).truncate(truncate);
            if exclusive {
                options.create_new(true);
            } else {
                options.create(true);
            }
            options.mode(mode.unwrap_or(0o644));
            options.open(os(path)).map(drop).map_err(status)
        }
        async fn mkdir(&self, path: &[u8]) -> Result<(), nfsstat3> {
            std::fs::create_dir(os(path)).map_err(status)
        }
        async fn remove(&self, path: &[u8], dir: bool) -> Result<(), nfsstat3> {
            if dir {
                std::fs::remove_dir(os(path)).map_err(status)
            } else {
                std::fs::remove_file(os(path)).map_err(status)
            }
        }
        async fn rename(&self, from: &[u8], to: &[u8]) -> Result<(), nfsstat3> {
            std::fs::rename(os(from), os(to)).map_err(status)
        }
        async fn symlink(&self, path: &[u8], target: &[u8]) -> Result<(), nfsstat3> {
            std::os::unix::fs::symlink(os(target), os(path)).map_err(status)
        }
        async fn hard_link(&self, from: &[u8], to: &[u8]) -> Result<(), nfsstat3> {
            std::fs::hard_link(os(from), os(to)).map_err(status)
        }
        async fn set(&self, path: &[u8], change: &Change) -> Result<(), nfsstat3> {
            if let Some(size) = change.size {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(os(path))
                    .and_then(|f| f.set_len(size))
                    .map_err(status)?;
            }
            if let Some(mode) = change.mode {
                std::fs::set_permissions(os(path), std::fs::Permissions::from_mode(mode))
                    .map_err(status)?;
            }
            if let Some((_, mtime)) = change.times {
                let when = UNIX_EPOCH + Duration::from_secs(mtime.into());
                std::fs::File::options()
                    .write(true)
                    .open(os(path))
                    .and_then(|f| f.set_modified(when))
                    .map_err(status)?;
            }
            Ok(())
        }
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        export: Export<Local>,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap().join("share");
        std::fs::create_dir(&root).unwrap();
        let me = (
            rustix::process::getuid().as_raw(),
            rustix::process::getgid().as_raw(),
        );
        let owner = Owner {
            remote: me,
            local: (me.0 + 1, me.1 + 1),
        };
        let export = Export::new(Local, root.as_os_str().as_bytes().to_vec(), owner, [7; 16]);
        Fixture {
            _dir: dir,
            root,
            export,
        }
    }

    fn name(text: &str) -> filename3 {
        text.as_bytes().into()
    }

    fn block<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    fn sattr() -> sattr3 {
        sattr3 {
            mode: set_mode3::Void,
            uid: set_uid3::Void,
            gid: set_gid3::Void,
            size: set_size3::Void,
            atime: set_atime::DONT_CHANGE,
            mtime: set_mtime::DONT_CHANGE,
        }
    }

    #[test]
    fn lookups_listings_and_reads_follow_the_far_side() {
        let f = fixture();
        std::fs::write(f.root.join("b.txt"), b"hello world").unwrap();
        std::fs::create_dir(f.root.join("a dir")).unwrap();
        std::fs::write(f.root.join("a dir/inner"), b"x").unwrap();
        block(async {
            let e = &f.export;
            let listing = e.readdir(ROOT, 0, 10).await.unwrap();
            let names: Vec<_> = listing.entries.iter().map(|d| d.name.0.clone()).collect();
            assert_eq!(names, [b"a dir".to_vec(), b"b.txt".to_vec()]);
            assert!(listing.end);
            // Pages continue after the cookie they were given.
            let first = e.readdir(ROOT, 0, 1).await.unwrap();
            assert!(!first.end);
            let rest = e.readdir(ROOT, first.entries[0].cookie, 10).await.unwrap();
            assert_eq!(rest.entries[0].name.0, b"b.txt");
            assert!(rest.end);

            let file = e.lookup(ROOT, &name("b.txt")).await.unwrap();
            assert_eq!(file, listing.entries[1].fileid, "one id per path");
            let attr = e.getattr(file).await.unwrap();
            assert!(matches!(attr.ftype, ftype3::NF3REG));
            assert_eq!(attr.size, 11);
            let me = rustix::process::getuid().as_raw();
            assert_eq!(
                attr.uid,
                me + 1,
                "the remote user's files read as this user's"
            );
            assert_eq!(
                e.read(file, 6, 100).await.unwrap(),
                (b"world".to_vec(), true)
            );
            assert_eq!(
                e.read(file, 0, 5).await.unwrap(),
                (b"hello".to_vec(), false)
            );

            let dir = e.lookup(ROOT, &name("a dir")).await.unwrap();
            assert_eq!(e.lookup(dir, &name("..")).await.unwrap(), ROOT);
            assert_eq!(e.lookup(ROOT, &name("..")).await.unwrap(), ROOT);
            assert_eq!(e.lookup(dir, &name(".")).await.unwrap(), dir);
            assert!(e.lookup(dir, &name("inner")).await.is_ok());
            assert!(matches!(
                e.lookup(ROOT, &name("missing")).await,
                Err(nfsstat3::NFS3ERR_NOENT)
            ));
            assert!(matches!(
                e.lookup(ROOT, &name("a/b")).await,
                Err(nfsstat3::NFS3ERR_NOENT)
            ));
        });
    }

    #[test]
    fn writes_land_on_the_far_side_and_ids_follow_renames() {
        let f = fixture();
        block(async {
            let e = &f.export;
            let (file, _) = e.create(ROOT, &name("new.txt"), sattr()).await.unwrap();
            e.write(file, 0, b"hello world").await.unwrap();
            let attr = e.write(file, 6, b"there").await.unwrap();
            assert_eq!(attr.size, 11);
            assert_eq!(
                std::fs::read(f.root.join("new.txt")).unwrap(),
                b"hello there"
            );
            e.commit(file, 0, 0).await.unwrap();
            assert!(matches!(
                e.create_exclusive(ROOT, &name("new.txt")).await,
                Err(nfsstat3::NFS3ERR_EXIST)
            ));

            let mut truncate = sattr();
            truncate.size = set_size3::size(5);
            truncate.mode = set_mode3::mode(0o640);
            let attr = e.setattr(file, truncate).await.unwrap();
            assert_eq!((attr.size, attr.mode), (5, 0o640));
            assert_eq!(std::fs::read(f.root.join("new.txt")).unwrap(), b"hello");

            let (dir, _) = e.mkdir(ROOT, &name("dir")).await.unwrap();
            e.rename(ROOT, &name("new.txt"), dir, &name("moved.txt"))
                .await
                .unwrap();
            assert!(f.root.join("dir/moved.txt").exists());
            assert_eq!(
                e.lookup(dir, &name("moved.txt")).await.unwrap(),
                file,
                "a rename keeps the file's id"
            );
            assert_eq!(e.read(file, 0, 10).await.unwrap().0, b"hello");
            // Renaming a folder carries everything inside it along.
            e.rename(ROOT, &name("dir"), ROOT, &name("dir2"))
                .await
                .unwrap();
            assert_eq!(e.read(file, 0, 10).await.unwrap().0, b"hello");
            assert!(matches!(
                e.rename(ROOT, &name("dir2"), dir, &name("inside")).await,
                Err(nfsstat3::NFS3ERR_INVAL)
            ));

            assert!(matches!(
                e.remove(ROOT, &name("dir2")).await,
                Err(nfsstat3::NFS3ERR_NOTEMPTY)
            ));
            e.remove(dir, &name("moved.txt")).await.unwrap();
            assert!(matches!(
                e.getattr(file).await,
                Err(nfsstat3::NFS3ERR_STALE)
            ));
            e.remove(ROOT, &name("dir2")).await.unwrap();
            assert!(std::fs::read_dir(&f.root).unwrap().next().is_none());

            assert!(matches!(
                e.create(ROOT, &name(".."), sattr()).await,
                Err(nfsstat3::NFS3ERR_INVAL)
            ));
            assert!(matches!(
                e.mkdir(ROOT, &name("a/b")).await,
                Err(nfsstat3::NFS3ERR_INVAL)
            ));
        });
    }

    #[test]
    fn links_stay_inside_the_folder_and_are_never_followed_by_changes() {
        let f = fixture();
        std::fs::create_dir(f.root.join("sub")).unwrap();
        std::fs::write(f.root.join("target.txt"), b"t").unwrap();
        std::os::unix::fs::symlink("../target.txt", f.root.join("sub/inside")).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", f.root.join("outside")).unwrap();
        block(async {
            let e = &f.export;
            let sub = e.lookup(ROOT, &name("sub")).await.unwrap();
            let inside = e.lookup(sub, &name("inside")).await.unwrap();
            assert_eq!(e.readlink(inside).await.unwrap().0, b"../target.txt");
            let outside = e.lookup(ROOT, &name("outside")).await.unwrap();
            assert!(matches!(
                e.readlink(outside).await,
                Err(nfsstat3::NFS3ERR_ACCES | nfsstat3::NFS3ERR_NOENT)
            ));
            let mut grow = sattr();
            grow.size = set_size3::size(0);
            assert!(matches!(
                e.setattr(inside, grow).await,
                Err(nfsstat3::NFS3ERR_PERM)
            ));
            assert_eq!(std::fs::read(f.root.join("target.txt")).unwrap(), b"t");
        });
    }

    /// The NFS protocol end to end, as the Mac's client speaks it: an NFSv3 client in this
    /// process mounts the export over TCP (no kernel mount, so no administrator).
    #[cfg(target_os = "linux")]
    #[test]
    fn the_export_speaks_nfs3_over_loopback() {
        use nessie_nfsserve::tcp::{NFSTcp, NFSTcpListener};
        use nfs3_client::Nfs3ConnectionBuilder;
        use nfs3_client::nfs3_types::nfs3::{
            self as wire, COMMIT3args, CREATE3args, GETATTR3args, LOOKUP3args, Nfs3Option,
            Nfs3Result, READ3args, READDIRPLUS3args, WRITE3args, createhow3, diropargs3,
            stable_how,
        };
        use nfs3_client::nfs3_types::rpc::{auth_unix, opaque_auth};
        use nfs3_client::nfs3_types::xdr_codec::Opaque;
        use nfs3_client::tokio::TokioConnector;

        let f = fixture();
        let wanted: Vec<Vec<u8>> = (0..300)
            .map(|i| format!("file {i:03}").into_bytes())
            .collect();
        for name in &wanted {
            std::fs::write(f.root.join(os(name)), name).unwrap();
        }
        let export = Export::new(
            Local,
            f.root.as_os_str().as_bytes().to_vec(),
            f.export.owner,
            secret().unwrap(),
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut listener = NFSTcpListener::bind("127.0.0.1:0", export).await.unwrap();
            listener.with_export_name("0123abcd");
            let port = listener.get_listen_port();
            tokio::spawn(async move { listener.handle_forever().await });
            let credential = || {
                opaque_auth::auth_unix(&auth_unix {
                    stamp: 1,
                    machinename: Opaque::borrowed(b"test"),
                    uid: 501,
                    gid: 20,
                    gids: vec![],
                })
            };
            let connect = |path: &'static str| {
                Nfs3ConnectionBuilder::new(TokioConnector, "127.0.0.1", path)
                    .connect_from_privileged_port(false)
                    .mount_port(port)
                    .nfs3_port(port)
                    .credential(credential())
                    .mount()
            };
            assert!(
                connect("/guessed").await.is_err(),
                "only the export's own name mounts"
            );
            let mut nfs = connect("/0123abcd").await.unwrap();
            let root = nfs.root_nfs_fh3();

            // A listing in small pages: every name once, in order, then the end.
            let mut names = Vec::new();
            let mut cookie = 0;
            let mut cookieverf = wire::cookieverf3::default();
            loop {
                let page = nfs
                    .readdirplus(&READDIRPLUS3args {
                        dir: root.clone(),
                        cookie,
                        cookieverf,
                        dircount: 1024,
                        maxcount: 4096,
                    })
                    .await
                    .unwrap()
                    .unwrap();
                cookieverf = page.cookieverf;
                let entries = page.reply.entries.into_inner();
                for entry in &entries {
                    let name = entry.name.0.0.to_vec();
                    if name != b"." && name != b".." {
                        names.push(name);
                    }
                    cookie = entry.cookie;
                }
                if page.reply.eof {
                    break;
                }
                assert!(
                    !entries.is_empty(),
                    "a page that isn't the last has entries"
                );
            }
            assert_eq!(names, wanted);

            // Lookup and read.
            let found = nfs
                .lookup(&LOOKUP3args {
                    what: diropargs3 {
                        dir: root.clone(),
                        name: b"file 042".as_slice().into(),
                    },
                })
                .await
                .unwrap()
                .unwrap();
            let read = nfs
                .read(&READ3args {
                    file: found.object.clone(),
                    offset: 5,
                    count: 100,
                })
                .await
                .unwrap()
                .unwrap();
            assert_eq!((&read.data.0[..], read.eof), (&b"042"[..], true));

            // Create, write unstable, commit: it lands in the folder.
            let made = nfs
                .create(&CREATE3args {
                    where_: diropargs3 {
                        dir: root.clone(),
                        name: b"new.bin".as_slice().into(),
                    },
                    how: createhow3::UNCHECKED(wire::sattr3::default()),
                })
                .await
                .unwrap()
                .unwrap();
            let Nfs3Option::Some(file) = made.obj else {
                panic!("CREATE returns the new file's handle");
            };
            let data = vec![7u8; 100_000];
            let wrote = nfs
                .write(&WRITE3args {
                    file: file.clone(),
                    offset: 0,
                    count: data.len() as u32,
                    stable: stable_how::UNSTABLE,
                    data: Opaque::borrowed(&data),
                })
                .await
                .unwrap()
                .unwrap();
            assert_eq!(wrote.count, 100_000);
            nfs.commit(&COMMIT3args {
                file: file.clone(),
                offset: 0,
                count: 0,
            })
            .await
            .unwrap()
            .unwrap();
            assert_eq!(std::fs::read(f.root.join("new.bin")).unwrap(), data);

            // A handle this server didn't give out is refused.
            let mut forged = file.clone();
            forged.data.0.to_mut()[0] ^= 1;
            let refused = nfs.getattr(&GETATTR3args { object: forged }).await.unwrap();
            assert!(matches!(refused, Nfs3Result::Err(_)));
        });
    }

    #[test]
    fn handles_carry_the_secret() {
        let f = fixture();
        assert_ne!(secret().unwrap(), secret().unwrap());
        let handle = f.export.id_to_fh(42);
        assert_eq!(f.export.fh_to_id(&handle).unwrap(), 42);
        let mut forged = handle.clone();
        forged.data[0] ^= 1;
        assert!(matches!(
            f.export.fh_to_id(&forged),
            Err(nfsstat3::NFS3ERR_STALE)
        ));
        let short = nfs_fh3 {
            data: 42u64.to_le_bytes().to_vec(),
        };
        assert!(matches!(
            f.export.fh_to_id(&short),
            Err(nfsstat3::NFS3ERR_BADHANDLE)
        ));
    }

    #[test]
    fn link_targets_are_made_relative_or_refused() {
        let root = b"/srv/share";
        let link = |l: &[u8], t: &[u8]| local_link(root, l, t);
        assert_eq!(link(b"/srv/share/a", b"/srv/share/b").unwrap(), b"b");
        assert_eq!(
            link(b"/srv/share/x/y/a", b"/srv/share/b").unwrap(),
            b"../../b"
        );
        assert_eq!(link(b"/srv/share/a", b"/srv/share").unwrap(), b".");
        assert_eq!(link(b"/srv/share/a", b"/srv/other/b"), None);
        assert_eq!(link(b"/srv/share/a", b"/srv/sharex/b"), None);
        assert_eq!(link(b"/srv/share/a", b"/etc/passwd"), None);
    }

    #[test]
    fn read_only_far_sides_refuse_changes() {
        struct ReadOnly;
        #[async_trait]
        impl Remote for ReadOnly {
            fn read_only(&self) -> bool {
                true
            }
            async fn lstat(&self, _: &[u8]) -> Result<Attr, nfsstat3> {
                Ok(Attr {
                    kind: Kind::Dir,
                    size: 0,
                    mode: 0o755,
                    uid: 0,
                    gid: 0,
                    atime: 0,
                    mtime: 0,
                })
            }
            async fn list(&self, _: &[u8]) -> Result<Vec<(Vec<u8>, Attr)>, nfsstat3> {
                Ok(Vec::new())
            }
            async fn read(&self, _: &[u8], _: u64, _: u32) -> Result<Vec<u8>, nfsstat3> {
                Ok(Vec::new())
            }
            async fn resolve(&self, path: &[u8]) -> Result<Vec<u8>, nfsstat3> {
                Ok(path.to_vec())
            }
        }
        let owner = Owner {
            remote: (0, 0),
            local: (0, 0),
        };
        let e = Export::new(ReadOnly, b"/".to_vec(), owner, [1; 16]);
        assert!(matches!(e.capabilities(), VFSCapabilities::ReadOnly));
        block(async {
            assert!(matches!(
                e.create(ROOT, &name("x"), sattr()).await,
                Err(nfsstat3::NFS3ERR_ROFS)
            ));
            assert!(matches!(
                e.mkdir(ROOT, &name("x")).await,
                Err(nfsstat3::NFS3ERR_ROFS)
            ));
            assert!(matches!(
                e.write(ROOT, 0, b"x").await,
                Err(nfsstat3::NFS3ERR_ROFS)
            ));
        });
    }
}
