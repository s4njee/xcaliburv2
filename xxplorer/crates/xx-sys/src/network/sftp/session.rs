//! An SFTP session as a [`Remote`], for the loopback NFS bridge on a Mac (MAC-N5) and the drive
//! on Windows (WIN-N06): the counterpart of `filesystem.rs`, which mounts the same session
//! through FUSE on Linux.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use russh_sftp::client::{SftpSession, error::Error, fs::File};
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::Mutex;

use super::SymlinkOrder;
use crate::network::far::{Attr, Change, Fault, Kind, Remote};

/// Files kept open between calls, which name a file afresh each time.
const OPEN_FILES: usize = 8;

/// How much a file read in order is read at a time, and how many such pieces are kept. The Mac
/// asks for 32 KiB, several at once, and not always in order.
const PIECE: u64 = 1 << 20;
const PIECES: usize = 4;
/// How long a piece answers for the file, as attributes do.
const FRESH: Duration = Duration::from_secs(1);

/// A file kept open: its path, whether it was opened for writing, and the file.
type OpenFile = (Vec<u8>, bool, Arc<Mutex<Stream>>);

/// An open file and what was just read from it. Reading on from where the last read ended keeps
/// the requests russh-sftp has already sent ahead; every seek throws them away.
struct Stream {
    file: File,
    /// Where the next read continues, and since when; `None` after anything but a read.
    next: Option<(u64, Instant)>,
    /// Where each piece starts and when it was read, newest last.
    pieces: VecDeque<(u64, Instant, Vec<u8>)>,
}

impl Stream {
    /// The file has changed, or its position has.
    fn changed(&mut self) {
        self.next = None;
        self.pieces.clear();
    }

    /// Up to `count` bytes from `offset`; fewer only at the end of the file.
    async fn read(&mut self, offset: u64, count: usize) -> std::io::Result<Vec<u8>> {
        let mut data = Vec::with_capacity(count);
        self.pieces.retain(|(_, read, _)| read.elapsed() < FRESH);
        while data.len() < count {
            let at = offset + data.len() as u64;
            let piece = self
                .pieces
                .iter()
                .rev()
                .find(|(start, _, bytes)| (*start..start + bytes.len() as u64).contains(&at));
            if let Some((start, _, bytes)) = piece {
                let bytes = &bytes[(at - start) as usize..];
                data.extend_from_slice(&bytes[..bytes.len().min(count - data.len())]);
            } else if !self.fetch(at, (count - data.len()) as u64).await? {
                break;
            }
        }
        Ok(data)
    }

    /// Read a piece with the byte at `at` in it: a large one if that is where reading continues,
    /// else `count` bytes. `false` if the file ends before `at`.
    async fn fetch(&mut self, at: u64, count: u64) -> std::io::Result<bool> {
        let next = self.next.take();
        let (start, length) = match next {
            Some((next, since))
                if since.elapsed() < FRESH && (next..next + PIECE).contains(&at) =>
            {
                (next, PIECE)
            }
            _ => {
                self.file.seek(std::io::SeekFrom::Start(at)).await?;
                (at, count)
            }
        };
        let mut bytes = Vec::with_capacity(length as usize);
        (&mut self.file)
            .take(length)
            .read_to_end(&mut bytes)
            .await?;
        let end = start + bytes.len() as u64;
        // After the end of the file russh-sftp reads no more, even if the file has grown.
        if bytes.len() as u64 == length {
            self.next = Some((end, Instant::now()));
        }
        while self.pieces.len() >= PIECES {
            self.pieces.pop_front();
        }
        self.pieces.push_back((start, Instant::now(), bytes));
        Ok(at < end)
    }
}

pub(super) struct SftpRemote {
    sftp: SftpSession,
    symlinks: SymlinkOrder,
    /// Recently used files, newest last, opened for reading or for writing.
    open: std::sync::Mutex<VecDeque<OpenFile>>,
    /// Kept for as long as the session.
    _held: Box<dyn std::any::Any + Send + Sync>,
}

pub(super) fn status(error: Error) -> Fault {
    match error {
        Error::Status(status) => match status.status_code {
            StatusCode::NoSuchFile => Fault::NoEntry,
            StatusCode::PermissionDenied => Fault::Access,
            StatusCode::OpUnsupported => Fault::Unsupported,
            StatusCode::NoConnection | StatusCode::ConnectionLost => Fault::Lost,
            _ => Fault::Io,
        },
        Error::Timeout | Error::IO(_) => Fault::Lost,
        // What it says once the task that talks to the server has ended.
        Error::UnexpectedBehavior(_) => Fault::Lost,
        _ => Fault::Io,
    }
}

fn io_status(error: std::io::Error) -> Fault {
    if let Some(inner) = error.get_ref().and_then(|e| e.downcast_ref::<Error>()) {
        return status(inner.clone());
    }
    match error.kind() {
        std::io::ErrorKind::NotFound => Fault::NoEntry,
        std::io::ErrorKind::PermissionDenied => Fault::Access,
        std::io::ErrorKind::TimedOut => Fault::Lost,
        _ => Fault::Io,
    }
}

pub(super) fn attr(meta: &FileAttributes) -> Attr {
    Attr {
        kind: if meta.is_dir() {
            Kind::Dir
        } else if meta.is_symlink() {
            Kind::Link
        } else {
            Kind::File
        },
        size: meta.size.unwrap_or_default(),
        mode: meta.permissions.unwrap_or_default() & 0o7777,
        uid: meta.uid.unwrap_or_default(),
        gid: meta.gid.unwrap_or_default(),
        atime: meta.atime.unwrap_or_default(),
        mtime: meta.mtime.unwrap_or_default(),
    }
}

impl SftpRemote {
    pub(super) fn new(
        sftp: SftpSession,
        symlinks: SymlinkOrder,
        held: Box<dyn std::any::Any + Send + Sync>,
    ) -> Self {
        SftpRemote {
            sftp,
            symlinks,
            open: std::sync::Mutex::new(VecDeque::new()),
            _held: held,
        }
    }

    /// An open file for `path`; a writable one serves reads too.
    async fn file(&self, path: &[u8], write: bool) -> Result<Arc<Mutex<Stream>>, Fault> {
        {
            let mut open = self.open.lock().unwrap();
            if let Some(at) = open
                .iter()
                .rposition(|(p, w, _)| p[..] == path[..] && (*w || !write))
            {
                let entry = open.remove(at).unwrap();
                let file = entry.2.clone();
                open.push_back(entry);
                return Ok(file);
            }
        }
        let flags = if write {
            OpenFlags::READ | OpenFlags::WRITE
        } else {
            OpenFlags::READ
        };
        let file = self
            .sftp
            .open_with_flags(path.to_vec(), flags)
            .await
            .map_err(status)?;
        let file = Arc::new(Mutex::new(Stream {
            file,
            next: None,
            pieces: VecDeque::new(),
        }));
        let mut open = self.open.lock().unwrap();
        open.push_back((path.to_vec(), write, file.clone()));
        while open.len() > OPEN_FILES {
            open.pop_front();
        }
        Ok(file)
    }

    /// Close every open file at or under `path`, before it is renamed or removed.
    fn forget(&self, path: &[u8]) {
        self.open.lock().unwrap().retain(|(p, _, _)| {
            !(p[..] == path[..] || (p.starts_with(path) && p.get(path.len()) == Some(&b'/')))
        });
    }

    /// `path` changed: what was read from it no longer holds. A file open for writing stays open,
    /// for `sync`.
    async fn stale(&self, path: &[u8]) {
        let writable: Vec<_> = {
            let mut open = self.open.lock().unwrap();
            open.retain(|(p, write, _)| *write || p[..] != path[..]);
            let same = open.iter().filter(|(p, _, _)| p[..] == path[..]);
            same.map(|(_, _, file)| file.clone()).collect()
        };
        for file in writable {
            file.lock().await.changed();
        }
    }

    async fn exists(&self, path: &[u8]) -> Result<bool, Fault> {
        match self.sftp.symlink_metadata(path.to_vec()).await {
            Ok(_) => Ok(true),
            Err(Error::Status(s)) if s.status_code == StatusCode::NoSuchFile => Ok(false),
            Err(error) => Err(status(error)),
        }
    }
}

#[async_trait]
impl Remote for SftpRemote {
    async fn lstat(&self, path: &[u8]) -> Result<Attr, Fault> {
        let meta = self
            .sftp
            .symlink_metadata(path.to_vec())
            .await
            .map_err(status)?;
        Ok(attr(&meta))
    }

    async fn follow(&self, path: &[u8]) -> Result<Attr, Fault> {
        let meta = self.sftp.metadata(path.to_vec()).await.map_err(status)?;
        Ok(attr(&meta))
    }

    async fn list(&self, path: &[u8]) -> Result<Vec<(Vec<u8>, Attr)>, Fault> {
        let entries = self.sftp.read_dir(path.to_vec()).await.map_err(status)?;
        Ok(entries
            .map(|entry| {
                (
                    entry.file_name().as_bytes().to_vec(),
                    attr(&entry.metadata()),
                )
            })
            .collect())
    }

    async fn read(&self, path: &[u8], offset: u64, count: u32) -> Result<Vec<u8>, Fault> {
        let file = self.file(path, false).await?;
        let mut file = file.lock().await;
        file.read(offset, count as usize).await.map_err(io_status)
    }

    async fn resolve(&self, path: &[u8]) -> Result<Vec<u8>, Fault> {
        let target = self
            .sftp
            .canonicalize(path.to_vec())
            .await
            .map_err(status)?;
        Ok(target.as_bytes().to_vec())
    }

    async fn write(&self, path: &[u8], offset: u64, data: &[u8]) -> Result<(), Fault> {
        let file = self.file(path, true).await?;
        self.stale(path).await;
        let mut stream = file.lock().await;
        // Again, in case it was read meanwhile.
        stream.changed();
        let file = &mut stream.file;
        file.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(io_status)?;
        file.write_all(data).await.map_err(io_status)?;
        // The server's answer for this write, here rather than at some later close.
        file.flush().await.map_err(io_status)
    }

    async fn create(
        &self,
        path: &[u8],
        exclusive: bool,
        mode: Option<u32>,
        truncate: bool,
    ) -> Result<(), Fault> {
        let mut flags = OpenFlags::WRITE | OpenFlags::CREATE;
        if exclusive {
            flags |= OpenFlags::EXCLUDE;
        }
        if truncate {
            flags |= OpenFlags::TRUNCATE;
        }
        let attributes = FileAttributes {
            permissions: mode,
            ..FileAttributes::empty()
        };
        let opened = self
            .sftp
            .open_with_flags_and_attributes(path.to_vec(), flags, attributes)
            .await;
        self.stale(path).await;
        match opened {
            Ok(file) => file.close().await.map_err(io_status),
            // SFTP reports an existing file as a plain failure.
            Err(error) if exclusive && matches!(self.exists(path).await, Ok(true)) => {
                drop(error);
                Err(Fault::Exists)
            }
            Err(error) => Err(status(error)),
        }
    }

    async fn mkdir(&self, path: &[u8]) -> Result<(), Fault> {
        match self.sftp.create_dir(path.to_vec()).await {
            Ok(()) => Ok(()),
            Err(_) if matches!(self.exists(path).await, Ok(true)) => Err(Fault::Exists),
            Err(error) => Err(status(error)),
        }
    }

    async fn remove(&self, path: &[u8], dir: bool) -> Result<(), Fault> {
        self.forget(path);
        if dir {
            self.sftp
                .remove_dir(path.to_vec())
                .await
                .map_err(|error| match status(error) {
                    // SFTP reports a folder that isn't empty as a plain failure.
                    Fault::Io => Fault::NotEmpty,
                    other => other,
                })
        } else {
            self.sftp.remove_file(path.to_vec()).await.map_err(status)
        }
    }

    async fn rename(&self, from: &[u8], to: &[u8]) -> Result<(), Fault> {
        self.forget(from);
        self.forget(to);
        let supported = self
            .sftp
            .posix_rename(from.to_vec(), to.to_vec())
            .await
            .map_err(status)?;
        if supported {
            return Ok(());
        }
        if self.exists(to).await? {
            // Replacing in one step needs posix-rename@openssh.com.
            return Err(Fault::Unsupported);
        }
        self.sftp
            .rename(from.to_vec(), to.to_vec())
            .await
            .map_err(status)
    }

    /// SFTP's own rename, which replaces nothing.
    async fn rename_new(&self, from: &[u8], to: &[u8]) -> Result<(), Fault> {
        self.forget(from);
        match self.sftp.rename(from.to_vec(), to.to_vec()).await {
            Ok(()) => Ok(()),
            // SFTP says only that it failed.
            Err(_) if matches!(self.exists(to).await, Ok(true)) => Err(Fault::Exists),
            Err(error) => Err(status(error)),
        }
    }

    async fn symlink(&self, path: &[u8], target: &[u8]) -> Result<(), Fault> {
        if self.symlinks != SymlinkOrder::OpenSsh {
            return Err(Fault::NotPermitted);
        }
        // russh-sftp sends its arguments in draft order; swap them for OpenSSH.
        self.sftp
            .symlink(target.to_vec(), path.to_vec())
            .await
            .map_err(status)?;
        let made = self.sftp.read_link(path.to_vec()).await;
        if !made.is_ok_and(|link| link.as_bytes() == target) {
            return Err(Fault::Io);
        }
        Ok(())
    }

    async fn hard_link(&self, from: &[u8], to: &[u8]) -> Result<(), Fault> {
        let supported = self
            .sftp
            .hardlink(from.to_vec(), to.to_vec())
            .await
            .map_err(status)?;
        if supported {
            Ok(())
        } else {
            Err(Fault::Unsupported)
        }
    }

    async fn set(&self, path: &[u8], change: &Change) -> Result<(), Fault> {
        let mut attributes = FileAttributes::empty();
        attributes.size = change.size;
        attributes.permissions = change.mode;
        if let Some((uid, gid)) = change.owner {
            attributes.uid = Some(uid);
            attributes.gid = Some(gid);
        }
        if let Some((atime, mtime)) = change.times {
            attributes.atime = Some(atime);
            attributes.mtime = Some(mtime);
        }
        self.sftp
            .set_metadata(path.to_vec(), attributes)
            .await
            .map_err(status)?;
        if change.size.is_some() {
            self.stale(path).await;
        }
        Ok(())
    }

    async fn space(&self, path: &[u8]) -> Result<Option<(u64, u64)>, Fault> {
        let stat = self.sftp.fs_info(path.to_vec()).await.map_err(status)?;
        Ok(stat.map(|stat| {
            let bytes = |blocks: u64| blocks.saturating_mul(stat.fragment_size);
            (bytes(stat.blocks), bytes(stat.blocks_avail))
        }))
    }

    /// `fsync@openssh.com`; without it the data is as safe as the server's own write-back.
    async fn sync(&self, path: &[u8]) -> Result<(), Fault> {
        let file = {
            let open = self.open.lock().unwrap();
            open.iter()
                .rev()
                .find(|(p, w, _)| p[..] == path[..] && *w)
                .map(|(_, _, file)| file.clone())
        };
        let Some(file) = file else {
            return Ok(());
        };
        match file.lock().await.file.sync_all().await {
            Ok(()) => Ok(()),
            Err(Error::Status(s)) if s.status_code == StatusCode::OpUnsupported => Ok(()),
            Err(error) => Err(status(error)),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, symlink};
    use std::process::Stdio;

    use nessie_nfsserve::nfs::{
        fattr3, filename3, ftype3, nfsstat3, sattr3, set_atime, set_gid3, set_mode3, set_mtime,
        set_size3, set_uid3,
    };
    use nessie_nfsserve::vfs::NFSFileSystem;

    use super::*;
    use crate::network::nfs_bridge::{Export, Owner};

    /// OpenSSH's own SFTP server, talked to over a pipe: the real server without a login.
    fn sftp_server() -> Option<&'static str> {
        [
            "/usr/lib/ssh/sftp-server",
            "/usr/libexec/sftp-server",
            "/usr/lib/openssh/sftp-server",
        ]
        .into_iter()
        .find(|path| std::path::Path::new(path).exists())
    }

    fn name(text: &str) -> filename3 {
        text.as_bytes().into()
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

    fn is_dir(attr: &fattr3) -> bool {
        matches!(attr.ftype, ftype3::NF3DIR)
    }

    #[test]
    fn a_real_sftp_server_behind_the_bridge_keeps_the_mount_rules() {
        let Some(server) = sftp_server() else {
            eprintln!("skipped: no OpenSSH sftp-server here");
            return;
        };
        let scratch = tempfile::tempdir().unwrap();
        let share = std::fs::canonicalize(scratch.path()).unwrap().join("share");
        std::fs::create_dir(&share).unwrap();
        std::fs::write(share.join("readme.txt"), b"hello over sftp").unwrap();
        symlink("readme.txt", share.join("inside")).unwrap();
        symlink("/etc", share.join("outside")).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut child = tokio::process::Command::new(server)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let stream = tokio::io::join(child.stdout.take().unwrap(), child.stdin.take().unwrap());
            let sftp = SftpSession::new(stream).await.unwrap();
            let me = std::fs::metadata(&share).unwrap();
            let owner = Owner {
                remote: (me.uid(), me.gid()),
                local: (me.uid(), me.gid()),
            };
            let far = SftpRemote::new(sftp, SymlinkOrder::OpenSsh, Box::new(child));
            let root = share.as_os_str().as_bytes().to_vec();
            let e = Export::new(far, root, owner, [3; 16]);
            let top = e.root_dir();

            // Listing, lookup, read.
            let listing = e.readdir(top, 0, 10).await.unwrap();
            let names: Vec<_> = listing.entries.iter().map(|d| d.name.0.clone()).collect();
            assert_eq!(names, [&b"inside"[..], b"outside", b"readme.txt"]);
            let readme = e.lookup(top, &name("readme.txt")).await.unwrap();
            assert_eq!(e.getattr(readme).await.unwrap().size, 15);
            assert_eq!(
                e.read(readme, 6, 4).await.unwrap(),
                (b"over".to_vec(), false)
            );
            assert_eq!(
                e.read(readme, 11, 100).await.unwrap(),
                (b"sftp".to_vec(), true)
            );

            // Links: inside reads as written, outside is refused, neither is followed by setattr.
            let inside = e.lookup(top, &name("inside")).await.unwrap();
            assert_eq!(e.readlink(inside).await.unwrap().0, b"readme.txt");
            let outside = e.lookup(top, &name("outside")).await.unwrap();
            assert!(e.readlink(outside).await.is_err());
            let mut empty = sattr();
            empty.size = set_size3::size(0);
            assert!(e.setattr(inside, empty).await.is_err());
            assert_eq!(
                std::fs::read(share.join("readme.txt")).unwrap(),
                b"hello over sftp"
            );

            // Create, write at offsets, commit, truncate, mode.
            let (new, _) = e.create(top, &name("new.txt"), sattr()).await.unwrap();
            e.write(new, 0, b"hello world").await.unwrap();
            e.write(new, 6, b"there").await.unwrap();
            e.commit(new, 0, 0).await.unwrap();
            assert_eq!(
                std::fs::read(share.join("new.txt")).unwrap(),
                b"hello there"
            );
            let mut shrink = sattr();
            shrink.size = set_size3::size(8);
            shrink.mode = set_mode3::mode(0o640);
            let attr = e.setattr(new, shrink).await.unwrap();
            assert_eq!((attr.size, attr.mode), (8, 0o640));
            assert_eq!(std::fs::read(share.join("new.txt")).unwrap(), b"hello th");
            assert_eq!(
                std::fs::metadata(share.join("new.txt")).unwrap().mode() & 0o7777,
                0o640
            );
            assert!(matches!(
                e.create_exclusive(top, &name("new.txt")).await,
                Err(nfsstat3::NFS3ERR_EXIST)
            ));

            // Folders, renames that replace, ids that follow, a folder that isn't empty.
            let (dir, attr) = e.mkdir(top, &name("dir")).await.unwrap();
            assert!(is_dir(&attr));
            assert!(matches!(
                e.mkdir(top, &name("dir")).await,
                Err(nfsstat3::NFS3ERR_EXIST)
            ));
            std::fs::write(share.join("dir/old.txt"), b"old").unwrap();
            e.rename(top, &name("new.txt"), dir, &name("old.txt"))
                .await
                .unwrap();
            assert_eq!(
                std::fs::read(share.join("dir/old.txt")).unwrap(),
                b"hello th"
            );
            assert_eq!(e.read(new, 0, 100).await.unwrap().0, b"hello th");
            assert!(matches!(
                e.remove(top, &name("dir")).await,
                Err(nfsstat3::NFS3ERR_NOTEMPTY)
            ));

            // Links made through the bridge, then removal.
            e.symlink(
                dir,
                &name("back"),
                &"../readme.txt".as_bytes().into(),
                &sattr(),
            )
            .await
            .unwrap();
            assert_eq!(
                std::fs::read_link(share.join("dir/back"))
                    .unwrap()
                    .as_os_str()
                    .as_bytes(),
                b"../readme.txt"
            );
            e.remove(dir, &name("back")).await.unwrap();
            e.remove(dir, &name("old.txt")).await.unwrap();
            assert!(matches!(e.getattr(new).await, Err(nfsstat3::NFS3ERR_STALE)));
            e.remove(top, &name("dir")).await.unwrap();
            assert!(!share.join("dir").exists());
        });
    }

    /// The server goes away under a mounted folder (a dropped connection, a sleeping
    /// server): every call answers with an error at once, and none waits for it.
    /// Reads in and out of order, across pieces and past the end, always see the file as it is.
    #[test]
    fn reads_match_the_file_in_any_order_and_after_changes() {
        let Some(server) = sftp_server() else {
            eprintln!("skipped: no OpenSSH sftp-server here");
            return;
        };
        let scratch = tempfile::tempdir().unwrap();
        let file = scratch.path().join("data");
        let path = file.as_os_str().as_bytes();
        let mut data: Vec<u8> = (0..5_300_000_u32)
            .flat_map(|i| (i.wrapping_mul(2_654_435_761) >> 24).to_le_bytes()[..1].to_vec())
            .collect();
        std::fs::write(&file, &data).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let mut child = tokio::process::Command::new(server)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let stream = tokio::io::join(child.stdout.take().unwrap(), child.stdin.take().unwrap());
            let sftp = SftpSession::new(stream).await.unwrap();
            let far = SftpRemote::new(sftp, SymlinkOrder::OpenSsh, Box::new(child));
            const ASK: usize = 32 << 10;
            let slice = |data: &[u8], at: usize| {
                data[at.min(data.len())..(at + ASK).min(data.len())].to_vec()
            };
            let last = data.len() / ASK;
            // In order, with neighbours swapped, backwards, and jumping about.
            let mut orders = vec![(0..=last + 1).collect::<Vec<_>>()];
            orders.push((0..=last).map(|i| (i ^ 1).min(last)).collect());
            orders.push((0..=last).rev().collect());
            orders.push((0..=last).map(|i| i * 37 % (last + 1)).collect());
            for order in orders {
                for i in order {
                    let read = far.read(path, (i * ASK) as u64, ASK as u32).await.unwrap();
                    assert!(read == slice(&data, i * ASK), "piece {i}");
                }
            }

            // A write through the mount is seen at once, whatever was read ahead.
            far.read(path, 0, ASK as u32).await.unwrap();
            far.read(path, ASK as u64, ASK as u32).await.unwrap();
            far.write(path, 2 * ASK as u64, &[7; 100]).await.unwrap();
            data[2 * ASK..2 * ASK + 100].fill(7);
            for i in 0..4 {
                let read = far.read(path, (i * ASK) as u64, ASK as u32).await.unwrap();
                assert!(read == slice(&data, i * ASK), "piece {i} after the write");
            }
            // So are a file that grew after its end was read, and one that shrank.
            let end = data.len() as u64;
            assert!(far.read(path, end, 10).await.unwrap().is_empty());
            far.write(path, end, b"more").await.unwrap();
            assert_eq!(far.read(path, end, 10).await.unwrap(), b"more");
            let shorter = Change {
                size: Some(10),
                ..Change::default()
            };
            far.set(path, &shorter).await.unwrap();
            assert_eq!(far.read(path, 0, 100).await.unwrap(), data[..10]);
            // A change made on the server itself is seen once what was read is a second old.
            std::fs::write(&file, "changed there").unwrap();
            tokio::time::sleep(FRESH + Duration::from_millis(50)).await;
            assert_eq!(far.read(path, 0, 100).await.unwrap(), b"changed there");
        });
    }

    /// DL-04.4: a download into an SFTP folder, on a mount as Connect to Server makes it.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "mounts a folder of this computer over loopback SFTP"]
    fn a_download_goes_into_a_mounted_folder() {
        use std::io::{Read, Write};
        use xx_ops::downloads::*;
        let data: Vec<u8> = (0..3_000_000_u32).map(|i| (i * 7 / 3) as u8).collect();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/film.mkv", listener.local_addr().unwrap());
        let body = data.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 4096]);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&[head.as_bytes(), &body].concat());
            }
        });
        let scratch = tempfile::tempdir().unwrap();
        let share = std::fs::canonicalize(scratch.path()).unwrap().join("share");
        std::fs::create_dir(&share).unwrap();
        std::fs::write(share.join("film.mkv"), "mine").unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let export = runtime.block_on(async {
            let mut child = tokio::process::Command::new(sftp_server().unwrap())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let stream = tokio::io::join(child.stdout.take().unwrap(), child.stdin.take().unwrap());
            let sftp = SftpSession::new(stream).await.unwrap();
            let me = std::fs::metadata(&share).unwrap();
            let owner = Owner {
                remote: (me.uid(), me.gid()),
                local: (me.uid(), me.gid()),
            };
            let far = SftpRemote::new(sftp, SymlinkOrder::OpenSsh, Box::new(child));
            Export::new(far, share.as_os_str().as_bytes().to_vec(), owner, [9; 16])
        });
        let mount = crate::network::nfs_bridge::mount(
            runtime,
            export,
            "test",
            &scratch.path().join("mounts"),
        )
        .unwrap();
        for apart in [false, true] {
            let mut options = DownloadOptions::default();
            if apart {
                options.can_stage = |_| Ok(false);
            } else {
                let beside = (options.can_stage)(&mount.path().join("other"));
                eprintln!("the mount holds a partial file: {beside:?}");
            }
            let database = scratch.path().join(format!("{apart}/list.sqlite"));
            let queue = DownloadQueue::open(&database, options).unwrap();
            queue
                .add(vec![NewDownload {
                    url: parse_url(&url).unwrap(),
                    folder: mount.path().to_owned(),
                    name: None,
                    paused: false,
                    streams: None,
                    check: None,
                }])
                .unwrap();
            let started = std::time::Instant::now();
            while queue.rows()[0].state != DownloadState::Done {
                let row = &queue.rows()[0];
                assert!(!matches!(row.state, DownloadState::Failed(_)), "{row:?}");
                assert!(started.elapsed() < Duration::from_secs(30), "{row:?}");
                std::thread::sleep(Duration::from_millis(10));
            }
            queue.close(Duration::from_secs(5));
        }
        mount.disconnect().unwrap();
        let mut names: Vec<_> = std::fs::read_dir(&share)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        eprintln!("{names:?}");
        assert_eq!(std::fs::read(share.join("film.mkv")).unwrap(), b"mine");
        for name in ["film (1).mkv", "film (2).mkv"] {
            assert!(std::fs::read(share.join(name)).unwrap() == data, "{name}");
        }
        let left = |name: &std::ffi::OsString| {
            let name = name.to_string_lossy();
            name.contains(".xs-download") || name.contains(".xxpart")
        };
        assert!(!names.iter().any(left), "{names:?}");
    }

    #[test]
    fn a_server_that_goes_away_fails_calls_instead_of_hanging() {
        let Some(server) = sftp_server() else {
            eprintln!("skipped: no OpenSSH sftp-server here");
            return;
        };
        let scratch = tempfile::tempdir().unwrap();
        let share = std::fs::canonicalize(scratch.path()).unwrap();
        std::fs::write(share.join("a.txt"), b"a").unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut child = tokio::process::Command::new(server)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let pid = child.id().unwrap();
            let stream = tokio::io::join(child.stdout.take().unwrap(), child.stdin.take().unwrap());
            let sftp = SftpSession::new(stream).await.unwrap();
            let me = std::fs::metadata(&share).unwrap();
            let owner = Owner {
                remote: (me.uid(), me.gid()),
                local: (me.uid(), me.gid()),
            };
            let far = SftpRemote::new(sftp, SymlinkOrder::OpenSsh, Box::new(child));
            let e = Export::new(far, share.as_os_str().as_bytes().to_vec(), owner, [5; 16]);
            let top = e.root_dir();
            let file = e.lookup(top, &name("a.txt")).await.unwrap();
            assert_eq!(e.read(file, 0, 10).await.unwrap().0, b"a");

            let pid = rustix::process::Pid::from_raw(pid as i32).unwrap();
            rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let started = std::time::Instant::now();
            let deadline = std::time::Duration::from_secs(30);
            let read = tokio::time::timeout(deadline, e.read(file, 0, 10)).await;
            assert!(matches!(read, Ok(Err(_))), "a read fails: {read:?}");
            let listed = tokio::time::timeout(deadline, e.readdir(top, 0, 10)).await;
            assert!(matches!(listed, Ok(Err(_))), "a listing fails");
            let made = tokio::time::timeout(deadline, e.create(top, &name("b"), sattr())).await;
            assert!(matches!(made, Ok(Err(_))), "a new file fails");
            assert!(
                started.elapsed() < std::time::Duration::from_secs(2),
                "errors come at once, not after a timeout: {:?}",
                started.elapsed()
            );
        });
    }
}
