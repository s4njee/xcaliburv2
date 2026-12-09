//! Share backlog N0: a userspace NFSv3 server that mirrors one folder, for the loopback fixture.
//!
//!     xx-spike-nfs-server DIR 127.0.0.1:111
//!
//! nfsserve answers the portmapper's GETPORT, MOUNT and NFS on one port. libnfs (GVfs's NFS
//! client) always asks the portmapper on port 111, so the fixture runs this on 111 inside a
//! private user and network namespace, never on the host's.
//!
//! Built on `nessie-nfsserve`, a fork of nfsserve that implements COMMIT (nfsserve 0.10 and
//! 0.11 don't, and GVfs then waits forever on the first `fsync`). File ids are inode numbers, so
//! they survive renames; writes reply UNSTABLE and COMMIT syncs the file.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use async_trait::async_trait;
use nfsserve::fs_util::{metadata_to_fattr3, path_setattr};
use nfsserve::nfs::{fattr3, fileid3, filename3, nfspath3, nfsstat3, sattr3};
use nfsserve::tcp::{NFSTcp, NFSTcpListener};
use nfsserve::vfs::{DirEntry, NFSFileSystem, ReadDirResult, VFSCapabilities};

struct Mirror {
    root: PathBuf,
    root_id: fileid3,
    paths: Mutex<HashMap<fileid3, PathBuf>>,
}

fn status(e: io::Error) -> nfsstat3 {
    match e.raw_os_error() {
        Some(libc_errno::ENOENT) => nfsstat3::NFS3ERR_NOENT,
        Some(libc_errno::EEXIST) => nfsstat3::NFS3ERR_EXIST,
        Some(libc_errno::EACCES) | Some(libc_errno::EPERM) => nfsstat3::NFS3ERR_ACCES,
        Some(libc_errno::ENOTDIR) => nfsstat3::NFS3ERR_NOTDIR,
        Some(libc_errno::EISDIR) => nfsstat3::NFS3ERR_ISDIR,
        Some(libc_errno::ENOTEMPTY) => nfsstat3::NFS3ERR_NOTEMPTY,
        Some(libc_errno::EINVAL) => nfsstat3::NFS3ERR_INVAL,
        _ => nfsstat3::NFS3ERR_IO,
    }
}

/// The errno values this needs, without a libc dependency.
mod libc_errno {
    pub const EPERM: i32 = 1;
    pub const ENOENT: i32 = 2;
    pub const EACCES: i32 = 13;
    pub const EEXIST: i32 = 17;
    pub const ENOTDIR: i32 = 20;
    pub const EISDIR: i32 = 21;
    pub const EINVAL: i32 = 22;
    pub const ENOTEMPTY: i32 = 39;
}

impl Mirror {
    fn new(root: PathBuf) -> io::Result<Self> {
        let root_id = fs::symlink_metadata(&root)?.ino();
        let paths = Mutex::new(HashMap::from([(root_id, root.clone())]));
        Ok(Self {
            root,
            root_id,
            paths,
        })
    }

    fn path(&self, id: fileid3) -> Result<PathBuf, nfsstat3> {
        self.paths
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or(nfsstat3::NFS3ERR_STALE)
    }

    fn child(&self, dir: fileid3, name: &filename3) -> Result<PathBuf, nfsstat3> {
        let name = OsStr::from_bytes(&name.0);
        if name.is_empty() || name.as_bytes().contains(&b'/') {
            return Err(nfsstat3::NFS3ERR_INVAL);
        }
        Ok(self.path(dir)?.join(name))
    }

    /// Remember `path` under its inode number and return its attributes.
    fn learn(&self, path: &Path) -> Result<(fileid3, fattr3), nfsstat3> {
        let meta = fs::symlink_metadata(path).map_err(status)?;
        let id = meta.ino();
        self.paths.lock().unwrap().insert(id, path.to_owned());
        Ok((id, metadata_to_fattr3(id, &meta)))
    }

    /// After renaming `from` to `to`, every remembered path under `from` moves too.
    fn moved(&self, from: &Path, to: &Path) {
        let mut paths = self.paths.lock().unwrap();
        for path in paths.values_mut() {
            if let Ok(rest) = path.strip_prefix(from) {
                *path = if rest.as_os_str().is_empty() {
                    to.to_owned()
                } else {
                    to.join(rest)
                };
            }
        }
    }
}

#[async_trait]
impl NFSFileSystem for Mirror {
    fn capabilities(&self) -> VFSCapabilities {
        VFSCapabilities::ReadWrite
    }

    fn root_dir(&self) -> fileid3 {
        self.root_id
    }

    async fn lookup(&self, dirid: fileid3, filename: &filename3) -> Result<fileid3, nfsstat3> {
        let dir = self.path(dirid)?;
        let path = match filename.0.as_slice() {
            b"." => dir,
            b".." if dir == self.root => dir,
            b".." => dir.parent().map(Path::to_owned).unwrap_or(dir),
            _ => self.child(dirid, filename)?,
        };
        Ok(self.learn(&path)?.0)
    }

    async fn getattr(&self, id: fileid3) -> Result<fattr3, nfsstat3> {
        Ok(self.learn(&self.path(id)?)?.1)
    }

    async fn setattr(&self, id: fileid3, setattr: sattr3) -> Result<fattr3, nfsstat3> {
        let path = self.path(id)?;
        path_setattr(&path, &setattr).await?;
        Ok(self.learn(&path)?.1)
    }

    async fn read(
        &self,
        id: fileid3,
        offset: u64,
        count: u32,
    ) -> Result<(Vec<u8>, bool), nfsstat3> {
        let mut file = fs::File::open(self.path(id)?).map_err(status)?;
        let len = file.metadata().map_err(status)?.len();
        file.seek(SeekFrom::Start(offset)).map_err(status)?;
        let mut buf = Vec::with_capacity(count as usize);
        file.take(u64::from(count))
            .read_to_end(&mut buf)
            .map_err(status)?;
        Ok((buf, offset + u64::from(count) >= len))
    }

    async fn write(&self, id: fileid3, offset: u64, data: &[u8]) -> Result<fattr3, nfsstat3> {
        let path = self.path(id)?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .map_err(status)?;
        file.seek(SeekFrom::Start(offset)).map_err(status)?;
        file.write_all(data).map_err(status)?;
        Ok(self.learn(&path)?.1)
    }

    async fn create(
        &self,
        dirid: fileid3,
        filename: &filename3,
        attr: sattr3,
    ) -> Result<(fileid3, fattr3), nfsstat3> {
        let path = self.child(dirid, filename)?;
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(status)?;
        path_setattr(&path, &attr).await?;
        self.learn(&path)
    }

    async fn create_exclusive(
        &self,
        dirid: fileid3,
        filename: &filename3,
    ) -> Result<fileid3, nfsstat3> {
        let path = self.child(dirid, filename)?;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(status)?;
        Ok(self.learn(&path)?.0)
    }

    async fn mkdir(
        &self,
        dirid: fileid3,
        dirname: &filename3,
    ) -> Result<(fileid3, fattr3), nfsstat3> {
        let path = self.child(dirid, dirname)?;
        fs::create_dir(&path).map_err(status)?;
        self.learn(&path)
    }

    async fn remove(&self, dirid: fileid3, filename: &filename3) -> Result<(), nfsstat3> {
        let path = self.child(dirid, filename)?;
        let meta = fs::symlink_metadata(&path).map_err(status)?;
        if meta.is_dir() {
            fs::remove_dir(&path).map_err(status)?;
        } else {
            fs::remove_file(&path).map_err(status)?;
        }
        self.paths.lock().unwrap().remove(&meta.ino());
        Ok(())
    }

    async fn rename(
        &self,
        from_dirid: fileid3,
        from_filename: &filename3,
        to_dirid: fileid3,
        to_filename: &filename3,
    ) -> Result<(), nfsstat3> {
        let from = self.child(from_dirid, from_filename)?;
        let to = self.child(to_dirid, to_filename)?;
        fs::rename(&from, &to).map_err(status)?;
        self.moved(&from, &to);
        Ok(())
    }

    async fn readdir(
        &self,
        dirid: fileid3,
        start_after: u64,
        max_entries: usize,
    ) -> Result<ReadDirResult, nfsstat3> {
        // Cookies are positions in the name-sorted listing (1 for the first entry).
        let dir = self.path(dirid)?;
        let mut names: Vec<_> = fs::read_dir(&dir)
            .map_err(status)?
            .filter_map(|e| e.ok().map(|e| e.file_name()))
            .collect();
        names.sort();
        let mut entries = Vec::new();
        let mut end = true;
        for (i, name) in names.into_iter().enumerate().skip(start_after as usize) {
            if entries.len() == max_entries {
                end = false;
                break;
            }
            let Ok((id, attr)) = self.learn(&dir.join(&name)) else {
                continue;
            };
            entries.push(DirEntry {
                fileid: id,
                cookie: i as u64 + 1,
                name: name.as_bytes().into(),
                attr,
            });
        }
        Ok(ReadDirResult { entries, end })
    }

    async fn link(
        &self,
        id: fileid3,
        dirid: fileid3,
        linkname: &filename3,
    ) -> Result<fattr3, nfsstat3> {
        let path = self.child(dirid, linkname)?;
        fs::hard_link(self.path(id)?, &path).map_err(status)?;
        Ok(self.learn(&path)?.1)
    }

    /// Writes reply UNSTABLE (the default `write_stable`), so COMMIT must make them durable.
    async fn commit(&self, id: fileid3, _offset: u64, _count: u32) -> Result<(), nfsstat3> {
        let path = self.path(id)?;
        fs::File::open(path)
            .and_then(|f| f.sync_all())
            .map_err(status)
    }

    async fn symlink(
        &self,
        dirid: fileid3,
        linkname: &filename3,
        target: &nfspath3,
        _attr: &sattr3,
    ) -> Result<(fileid3, fattr3), nfsstat3> {
        let path = self.child(dirid, linkname)?;
        symlink(OsStr::from_bytes(&target.0), &path).map_err(status)?;
        self.learn(&path)
    }

    async fn readlink(&self, id: fileid3) -> Result<nfspath3, nfsstat3> {
        let target = fs::read_link(self.path(id)?).map_err(status)?;
        Ok(target.as_os_str().as_bytes().into())
    }
}

#[tokio::main]
async fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let (Some(dir), Some(addr)) = (args.next(), args.next()) else {
        eprintln!("usage: xx-spike-nfs-server DIR IP:PORT [EXPORT]");
        std::process::exit(2);
    };
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(io::stderr)
        .init();
    let fs = Mirror::new(fs::canonicalize(dir)?)?;
    let mut listener = NFSTcpListener::bind(&addr.to_string_lossy(), fs).await?;
    // The export's name, without slashes ("media" exports /media); "/" when not given.
    if let Some(export) = args.next() {
        listener.with_export_name(export.to_string_lossy());
    }
    println!("listening on {}", addr.to_string_lossy());
    listener.handle_forever().await
}
