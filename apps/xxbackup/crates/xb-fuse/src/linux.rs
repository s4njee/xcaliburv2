use crate::{Unmount, cannot};
use fuser::{
    Config, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, Generation, INodeNo,
    InitFlags, KernelConfig, LockOwner, MountOption, OpenFlags, ReplyAttr, ReplyData,
    ReplyDirectory, ReplyDirectoryPlus, ReplyEmpty, ReplyEntry, ReplyOpen, ReplyStatfs, ReplyXattr,
    Request, Session, SessionACL,
};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use xb_core::job::{Error, ErrorKind, Result};
use xb_core::view::{Node, Opened, ROOT, View};
use xb_format::snapshot::EntryType;

/// Nothing in a mount ever changes.
const TTL: Duration = Duration::from_secs(24 * 60 * 60);
const BLOCK: u32 = 4096;
const THREADS: usize = 8;
/// Errors that are told before it gets boring.
const MOST_ERRORS: u64 = 100;

struct Mounted {
    view: View,
    open: Mutex<HashMap<u64, Arc<Opened>>>,
    next: AtomicU64,
    errors: AtomicU64,
}

pub fn mount(
    view: View,
    target: &Path,
    others: bool,
    ready: impl FnOnce(Unmount) -> Result<()>,
) -> Result<()> {
    let mut config = Config::default();
    config.mount_options = vec![
        MountOption::RO,
        MountOption::NoSuid,
        MountOption::NoDev,
        MountOption::NoAtime,
        MountOption::FSName("xxbackup".into()),
        MountOption::Subtype("xxbackup".into()),
    ];
    if others {
        // Without this everybody could read what only root could.
        config.mount_options.push(MountOption::DefaultPermissions);
        config.acl = SessionACL::All;
    }
    config.n_threads = Some(THREADS);
    config.clone_fd = true;
    let mounted = Mounted {
        view,
        open: Mutex::default(),
        next: AtomicU64::new(1),
        errors: AtomicU64::new(0),
    };
    let mut session = Session::new(mounted, target, &config).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound && target.is_dir() {
            return Error::invalid_request(
                "mounting needs FUSE: the program fusermount3 and the device /dev/fuse",
            );
        }
        cannot(error, target)
    })?;
    let mut unmount = session.unmount_callable();
    ready(Box::new(move || unmount.unmount()))?;
    session.run().map_err(|error| cannot(error, target))
}

fn attributes(node: &Node) -> FileAttr {
    let time = |nanos: i64| -> SystemTime {
        let distance = Duration::from_nanos(nanos.unsigned_abs());
        if nanos < 0 {
            UNIX_EPOCH - distance
        } else {
            UNIX_EPOCH + distance
        }
    };
    let time = time(node.mtime_ns);
    FileAttr {
        ino: INodeNo(node.ino),
        size: node.size,
        blocks: node.size.div_ceil(512),
        atime: time,
        mtime: time,
        ctime: time,
        crtime: time,
        kind: kind(node.kind),
        perm: node.mode as u16,
        nlink: node.links,
        uid: node.uid,
        gid: node.gid,
        rdev: device(node.device),
        blksize: BLOCK,
        flags: 0,
    }
}

/// As the kernel's `new_encode_dev`.
fn device((major, minor): (u32, u32)) -> u32 {
    (minor & 0xff) | ((major & 0xfff) << 8) | ((minor & !0xff) << 12)
}

fn kind(kind: EntryType) -> FileType {
    match kind {
        EntryType::File | EntryType::Hardlink => FileType::RegularFile,
        EntryType::Dir => FileType::Directory,
        EntryType::Symlink => FileType::Symlink,
        EntryType::Fifo => FileType::NamedPipe,
        EntryType::Char => FileType::CharDevice,
        EntryType::Block => FileType::BlockDevice,
    }
}

impl Mounted {
    fn failed(&self, error: &Error) -> Errno {
        if *error.kind() == ErrorKind::InvalidRequest {
            return Errno::EINVAL;
        }
        // The program that reads only gets a number.
        match self.errors.fetch_add(1, Ordering::Relaxed) {
            n if n < MOST_ERRORS => eprintln!("error: {error}"),
            MOST_ERRORS => eprintln!("There are more errors, which are not shown"),
            _ => {}
        }
        Errno::EIO
    }
}

/// Answer with the value, or with the error.
macro_rules! or_fail {
    ($self:ident, $reply:ident, $result:expr) => {
        match $result {
            Ok(value) => value,
            Err(error) => return $reply.error($self.failed(&error)),
        }
    };
}

impl Filesystem for Mounted {
    fn init(&mut self, _: &Request, config: &mut KernelConfig) -> io::Result<()> {
        // Old kernels do without.
        for wanted in [
            InitFlags::FUSE_DO_READDIRPLUS,
            InitFlags::FUSE_READDIRPLUS_AUTO,
            InitFlags::FUSE_PARALLEL_DIROPS,
            InitFlags::FUSE_CACHE_SYMLINKS,
            InitFlags::FUSE_ASYNC_READ,
        ] {
            let _ = config.add_capabilities(wanted);
        }
        Ok(())
    }

    fn lookup(&self, _: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        match or_fail!(self, reply, self.view.lookup(parent.0, name)) {
            Some(node) => reply.entry(&TTL, &attributes(&node), Generation(0)),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn getattr(&self, _: &Request, ino: INodeNo, _: Option<FileHandle>, reply: ReplyAttr) {
        match or_fail!(self, reply, self.view.node(ino.0)) {
            Some(node) => reply.attr(&TTL, &attributes(&node)),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn readlink(&self, _: &Request, ino: INodeNo, reply: ReplyData) {
        let to = or_fail!(self, reply, self.view.link(ino.0));
        reply.data(to.as_os_str().as_bytes());
    }

    fn open(&self, _: &Request, ino: INodeNo, _: OpenFlags, _: bool, reply: ReplyOpen) {
        let opened = or_fail!(self, reply, self.view.open(ino.0));
        let handle = self.next.fetch_add(1, Ordering::Relaxed);
        self.open.lock().unwrap().insert(handle, Arc::new(opened));
        reply.opened(FileHandle(handle), FopenFlags::FOPEN_KEEP_CACHE);
    }

    fn read(
        &self,
        _: &Request,
        _: INodeNo,
        handle: FileHandle,
        offset: u64,
        size: u32,
        _: OpenFlags,
        _: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let opened = self.open.lock().unwrap().get(&handle.0).cloned();
        let Some(opened) = opened else {
            return reply.error(Errno::EBADF);
        };
        let data = or_fail!(self, reply, self.view.read(&opened, offset, size as usize));
        reply.data(&data);
    }

    fn release(
        &self,
        _: &Request,
        _: INodeNo,
        handle: FileHandle,
        _: OpenFlags,
        _: Option<LockOwner>,
        _: bool,
        reply: ReplyEmpty,
    ) {
        self.open.lock().unwrap().remove(&handle.0);
        reply.ok();
    }

    fn opendir(&self, _: &Request, _: INodeNo, _: OpenFlags, reply: ReplyOpen) {
        let flags = FopenFlags::FOPEN_KEEP_CACHE | FopenFlags::FOPEN_CACHE_DIR;
        reply.opened(FileHandle(0), flags);
    }

    fn readdir(
        &self,
        _: &Request,
        ino: INodeNo,
        _: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        for (at, name) in [(0, "."), (1, "..")] {
            // The kernel does not look at the number of the one above.
            if offset <= at && reply.add(ino, at + 1, FileType::Directory, name) {
                return reply.ok();
            }
        }
        let listed = self
            .view
            .list(ino.0, offset.saturating_sub(DOTS), &mut |entry| {
                let number = INodeNo(entry.node.ino);
                !reply.add(number, entry.next + DOTS, kind(entry.node.kind), entry.name)
            });
        or_fail!(self, reply, listed);
        reply.ok();
    }

    fn readdirplus(
        &self,
        _: &Request,
        ino: INodeNo,
        _: FileHandle,
        offset: u64,
        mut reply: ReplyDirectoryPlus,
    ) {
        let own = or_fail!(self, reply, self.view.node(ino.0));
        if let Some(own) = own {
            let own = attributes(&own);
            for (at, name) in [(0, "."), (1, "..")] {
                if offset <= at && reply.add(ino, at + 1, name, &TTL, &own, Generation(0)) {
                    return reply.ok();
                }
            }
        }
        let listed = self
            .view
            .list(ino.0, offset.saturating_sub(DOTS), &mut |entry| {
                let node = attributes(&entry.node);
                let next = entry.next + DOTS;
                !reply.add(node.ino, next, entry.name, &TTL, &node, Generation(0))
            });
        or_fail!(self, reply, listed);
        reply.ok();
    }

    fn getxattr(&self, _: &Request, ino: INodeNo, name: &OsStr, size: u32, reply: ReplyXattr) {
        let all = or_fail!(self, reply, self.view.attributes(ino.0));
        match all.get(name) {
            Some(value) => sized(value, size, reply),
            None => reply.error(Errno::NO_XATTR),
        }
    }

    fn listxattr(&self, _: &Request, ino: INodeNo, size: u32, reply: ReplyXattr) {
        let mut names = Vec::new();
        for name in or_fail!(self, reply, self.view.attributes(ino.0)).keys() {
            names.extend_from_slice(name.as_bytes());
            names.push(0);
        }
        sized(&names, size, reply);
    }

    fn statfs(&self, _: &Request, _: INodeNo, reply: ReplyStatfs) {
        let blocks = self.view.bytes().div_ceil(BLOCK.into());
        reply.statfs(blocks, 0, 0, 0, 0, BLOCK, 255, BLOCK);
    }
}

/// `.` and `..` come before all others.
const DOTS: u64 = 2;
const _: () = assert!(ROOT == 1, "the kernel wants this number");

fn sized(value: &[u8], size: u32, reply: ReplyXattr) {
    if size == 0 {
        reply.size(value.len() as u32);
    } else if value.len() > size as usize {
        reply.error(Errno::ERANGE);
    } else {
        reply.data(value);
    }
}
