//! The gate-1 xsfs server: read-only named exports over the draft-1 protocol.
//!
//! Each object a client is shown stays pinned, by an open descriptor, for the life of the
//! run. Its handle is its number in that table and the run's epoch, so a handle from an
//! earlier run is stale. Lookups take one name under an open directory with `O_NOFOLLOW`,
//! so no request leaves its export.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::proto::{self, dtype, op, Attr, Dirent, Handle, Header, Reader, Status, Writer};

pub struct Export {
    pub name: String,
    pub root: PathBuf,
}

pub struct Options {
    pub exports: Vec<Export>,
    /// Operations never to answer: a test hook for stalled requests.
    pub stall: Vec<u16>,
    pub max_frame: u32,
    pub max_io: u32,
    pub credits: u16,
}

impl Default for Options {
    fn default() -> Options {
        Options { exports: Vec::new(), stall: Vec::new(), max_frame: 1 << 20, max_io: 1 << 20, credits: 64 }
    }
}

struct Obj {
    fd: OwnedFd,
    export: usize,
    /// Opened for reading; otherwise an `O_PATH` descriptor.
    readable: bool,
}

#[derive(Default)]
struct Table {
    by_id: HashMap<u64, Arc<Obj>>,
    by_key: HashMap<(usize, u64, u64), u64>,
    next: u64,
}

struct Root {
    fd: OwnedFd,
    dev: u64,
}

pub struct Server {
    opts: Options,
    epoch: u64,
    roots: Vec<Root>,
    table: Mutex<Table>,
}

type Res<T> = Result<T, Status>;

fn cvt(ret: libc::c_int) -> io::Result<libc::c_int> {
    if ret < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(ret)
    }
}

fn fstat(fd: RawFd) -> io::Result<libc::stat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    cvt(unsafe { libc::fstat(fd, &mut st) })?;
    Ok(st)
}

fn open_at(dir: RawFd, name: &CStr, flags: libc::c_int) -> io::Result<OwnedFd> {
    let fd = cvt(unsafe { libc::openat(dir, name.as_ptr(), flags | libc::O_CLOEXEC) })?;
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn is_type(st: &libc::stat, kind: libc::mode_t) -> bool {
    st.st_mode & libc::S_IFMT == kind
}

fn attr_of(st: &libc::stat) -> Attr {
    let ns = |sec: i64, nsec: i64| (sec as u64).wrapping_mul(1_000_000_000).wrapping_add(nsec as u64);
    Attr {
        mode: st.st_mode,
        nlink: st.st_nlink as u32,
        uid: st.st_uid,
        gid: st.st_gid,
        rdev_major: libc::major(st.st_rdev),
        rdev_minor: libc::minor(st.st_rdev),
        size: st.st_size as u64,
        blocks: st.st_blocks as u64,
        ino: st.st_ino,
        // The backing filesystem's change time stands in for a change counter for now.
        change: ns(st.st_ctime, st.st_ctime_nsec),
        atime_sec: st.st_atime,
        atime_nsec: st.st_atime_nsec as u32,
        blksize: st.st_blksize as u32,
        mtime_sec: st.st_mtime,
        mtime_nsec: st.st_mtime_nsec as u32,
        ctime_sec: st.st_ctime,
        ctime_nsec: st.st_ctime_nsec as u32,
    }
}

fn dtype_of(d_type: u8) -> u8 {
    match d_type {
        libc::DT_REG => dtype::REG,
        libc::DT_DIR => dtype::DIR,
        libc::DT_LNK => dtype::LNK,
        libc::DT_CHR => dtype::CHR,
        libc::DT_BLK => dtype::BLK,
        libc::DT_FIFO => dtype::FIFO,
        libc::DT_SOCK => dtype::SOCK,
        _ => dtype::UNKNOWN,
    }
}

/// A name a lookup may take: one component, not `.` or `..`.
fn check_name(name: &[u8]) -> Res<CString> {
    if name.len() > proto::NAME_MAX {
        return Err(Status::NameTooLong);
    }
    if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') {
        return Err(Status::Inval);
    }
    CString::new(name).map_err(|_| Status::Inval)
}

/// Every entry of a directory but `.` and `..`, sorted by name so cookies are positions.
fn list_dir(dir: &OwnedFd) -> io::Result<Vec<Dirent>> {
    // A new open file description, so listings on other connections don't share an offset.
    let fd = open_at(dir.as_raw_fd(), c".", libc::O_RDONLY | libc::O_DIRECTORY)?;
    let stream = unsafe { libc::fdopendir(fd.as_raw_fd()) };
    if stream.is_null() {
        return Err(io::Error::last_os_error());
    }
    std::mem::forget(fd); // closedir closes it
    let mut entries = Vec::new();
    let result = loop {
        unsafe { *libc::__errno_location() = 0 };
        let ent = unsafe { libc::readdir64(stream) };
        if ent.is_null() {
            let err = io::Error::last_os_error();
            break if err.raw_os_error() == Some(0) { Ok(()) } else { Err(err) };
        }
        let ent = unsafe { &*ent };
        let name = unsafe { CStr::from_ptr(ent.d_name.as_ptr()) }.to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        entries.push(Dirent { next: 0, ino: ent.d_ino, kind: dtype_of(ent.d_type), name: name.to_vec() });
    };
    unsafe { libc::closedir(stream) };
    result?;
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    for (i, e) in entries.iter_mut().enumerate() {
        e.next = i as u64 + 1;
    }
    Ok(entries)
}

/// One connection's state: the limits HELLO settled and the export it mounted.
struct Session {
    hello: bool,
    export: Option<usize>,
    max_frame: u32,
    max_io: u32,
}

impl Server {
    pub fn new(opts: Options) -> io::Result<Server> {
        let mut roots = Vec::new();
        for export in &opts.exports {
            let path = CString::new(export.root.as_os_str().as_encoded_bytes())
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
            let fd = open_at(libc::AT_FDCWD, &path, libc::O_RDONLY | libc::O_DIRECTORY)
                .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", export.root.display())))?;
            let dev = fstat(fd.as_raw_fd())?.st_dev;
            roots.push(Root { fd, dev });
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let epoch = (now.as_nanos() as u64) ^ (u64::from(std::process::id()) << 32) | 1;
        Ok(Server { opts, epoch, roots, table: Mutex::new(Table::default()) })
    }

    fn handle_of(&self, id: u64) -> Handle {
        let mut h = [0; proto::HANDLE_LEN];
        h[..8].copy_from_slice(&id.to_le_bytes());
        h[8..].copy_from_slice(&self.epoch.to_le_bytes());
        h
    }

    /// Pins an object, or finds the one already pinned for the same file.
    fn pin(&self, export: usize, fd: OwnedFd, st: &libc::stat, readable: bool) -> u64 {
        let mut t = self.table.lock().unwrap();
        let key = (export, st.st_dev, st.st_ino);
        if let Some(&id) = t.by_key.get(&key) {
            return id;
        }
        t.next += 1;
        let id = t.next;
        t.by_key.insert(key, id);
        t.by_id.insert(id, Arc::new(Obj { fd, export, readable }));
        id
    }

    fn resolve(&self, handle: &Handle, export: usize) -> Res<Arc<Obj>> {
        let id = u64::from_le_bytes(handle[..8].try_into().unwrap());
        let epoch = u64::from_le_bytes(handle[8..].try_into().unwrap());
        if epoch != self.epoch {
            return Err(Status::Stale);
        }
        let t = self.table.lock().unwrap();
        match t.by_id.get(&id) {
            Some(obj) if obj.export == export => Ok(obj.clone()),
            _ => Err(Status::Stale),
        }
    }

    fn mount(&self, name: &[u8]) -> Res<(usize, Handle, Attr)> {
        let name = name.strip_prefix(b"/").unwrap_or(name);
        let export = self.opts.exports.iter().position(|e| e.name.as_bytes() == name).ok_or(Status::NoEnt)?;
        let fd = open_at(self.roots[export].fd.as_raw_fd(), c".", libc::O_RDONLY | libc::O_DIRECTORY)
            .map_err(|e| Status::from_io(&e))?;
        let st = fstat(fd.as_raw_fd()).map_err(|e| Status::from_io(&e))?;
        let id = self.pin(export, fd, &st, true);
        Ok((export, self.handle_of(id), attr_of(&st)))
    }

    fn lookup(&self, export: usize, dir: &Obj, name: &[u8]) -> Res<(Handle, Attr)> {
        let cname = check_name(name)?;
        let dirfd = dir.fd.as_raw_fd();
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        cvt(unsafe { libc::fstatat(dirfd, cname.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) })
            .map_err(|e| Status::from_io(&e))?;
        if st.st_dev != self.roots[export].dev {
            return Err(Status::XDev);
        }
        let flags = if is_type(&st, libc::S_IFDIR) {
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW
        } else if is_type(&st, libc::S_IFREG) {
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY
        } else {
            libc::O_PATH | libc::O_NOFOLLOW
        };
        // A file this server may not read is still shown, through an O_PATH descriptor.
        let (fd, readable) = match open_at(dirfd, &cname, flags) {
            Ok(fd) => (fd, flags & libc::O_PATH == 0),
            Err(e) if e.raw_os_error() == Some(libc::EACCES) => {
                (open_at(dirfd, &cname, libc::O_PATH | libc::O_NOFOLLOW).map_err(|e| Status::from_io(&e))?, false)
            }
            Err(e) => return Err(Status::from_io(&e)),
        };
        let now = fstat(fd.as_raw_fd()).map_err(|e| Status::from_io(&e))?;
        if (now.st_dev, now.st_ino) != (st.st_dev, st.st_ino) {
            return Err(Status::Stale); // replaced between the stat and the open
        }
        let id = self.pin(export, fd, &now, readable);
        Ok((self.handle_of(id), attr_of(&now)))
    }

    fn readdir(&self, obj: &Obj, cookie: u64, verifier: u64, max_bytes: usize, w: &mut Writer) -> Res<()> {
        let st = fstat(obj.fd.as_raw_fd()).map_err(|e| Status::from_io(&e))?;
        if !is_type(&st, libc::S_IFDIR) {
            return Err(Status::NotDir);
        }
        let now = attr_of(&st);
        let current = (now.mtime_sec as u64).wrapping_mul(1_000_000_000).wrapping_add(u64::from(now.mtime_nsec)) | 1;
        if cookie != 0 && verifier != current {
            return Err(Status::BadCookie);
        }
        let entries = list_dir(&obj.fd).map_err(|e| Status::from_io(&e))?;
        let start = usize::try_from(cookie).map_err(|_| Status::BadCookie)?;
        if start > entries.len() {
            return Err(Status::BadCookie);
        }
        let mut page = Vec::new();
        let mut used = 0;
        for e in &entries[start..] {
            let size = proto::DIRENT_FIXED + e.name.len();
            if used + size > max_bytes {
                break;
            }
            used += size;
            page.push(e);
        }
        if page.is_empty() && start < entries.len() {
            return Err(Status::Inval); // not even one entry fits
        }
        let eof = start + page.len() == entries.len();
        w.u64(current).u32(page.len() as u32).u8(u8::from(eof)).zeros(3);
        for e in page {
            w.dirent(e);
        }
        Ok(())
    }

    fn read(&self, obj: &Obj, offset: u64, count: u32, w: &mut Writer) -> Res<()> {
        let st = fstat(obj.fd.as_raw_fd()).map_err(|e| Status::from_io(&e))?;
        if is_type(&st, libc::S_IFDIR) {
            return Err(Status::IsDir);
        }
        if !obj.readable || !is_type(&st, libc::S_IFREG) {
            return Err(Status::Acces);
        }
        let offset = i64::try_from(offset).map_err(|_| Status::Inval)?;
        let mut data = vec![0u8; count as usize];
        let n = loop {
            let n = unsafe { libc::pread(obj.fd.as_raw_fd(), data.as_mut_ptr().cast(), data.len(), offset) };
            if n >= 0 {
                break n as usize;
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(Status::from_io(&err));
            }
        };
        let eof = offset as u64 + n as u64 >= st.st_size as u64;
        w.u32(n as u32).u8(u8::from(eof)).zeros(3).bytes(&data[..n]);
        Ok(())
    }

    fn statfs(&self, obj: &Obj) -> Res<proto::Statfs> {
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        cvt(unsafe { libc::fstatvfs(obj.fd.as_raw_fd(), &mut s) }).map_err(|e| Status::from_io(&e))?;
        Ok(proto::Statfs {
            blocks: s.f_blocks,
            bfree: s.f_bfree,
            bavail: s.f_bavail,
            files: s.f_files,
            ffree: s.f_ffree,
            bsize: s.f_frsize as u32,
            namemax: s.f_namemax as u32,
        })
    }

    /// One request's reply body, written after its header.
    fn dispatch(&self, sess: &mut Session, h: &Header, body: &[u8], w: &mut Writer) -> Res<()> {
        let mut r = Reader::new(body);
        let short = |_| Status::Proto;
        if h.opcode == op::HELLO {
            let hello = r.hello().map_err(short)?;
            if sess.hello || hello.magic != proto::MAGIC_HELLO {
                return Err(Status::Proto);
            }
            if !(hello.min_version..=hello.max_version).contains(&proto::VERSION) {
                return Err(Status::Proto);
            }
            let max_frame = hello.max_frame.min(self.opts.max_frame);
            if max_frame < proto::MIN_FRAME {
                return Err(Status::Proto);
            }
            // A READ reply's data must fit in a frame with its header and fixed fields.
            let room = max_frame - (proto::HDR_LEN as u32 + 8);
            let max_io = hello.max_io.min(self.opts.max_io).min(room).max(1);
            let credits = hello.credits.min(self.opts.credits).max(1);
            sess.hello = true;
            sess.max_frame = max_frame;
            sess.max_io = max_io;
            w.hello_reply(&proto::HelloReply { version: proto::VERSION, credits, max_frame, max_io, caps: 0, epoch: self.epoch });
            return Ok(());
        }
        if !sess.hello {
            return Err(Status::Proto);
        }
        if h.opcode == op::MOUNT {
            let (export, handle, attr) = self.mount(r.string().map_err(short)?)?;
            sess.export = Some(export);
            w.bytes(&self.export_uuid(export)).bytes(&handle).attr(&attr);
            return Ok(());
        }
        let export = sess.export.ok_or(Status::Proto)?;
        let obj = self.resolve(&r.handle().map_err(short)?, export)?;
        match h.opcode {
            op::GETATTR => {
                let st = fstat(obj.fd.as_raw_fd()).map_err(|e| Status::from_io(&e))?;
                w.attr(&attr_of(&st));
            }
            op::LOOKUP => {
                let (handle, attr) = self.lookup(export, &obj, r.string().map_err(short)?)?;
                w.bytes(&handle).attr(&attr);
            }
            op::READDIR => {
                let cookie = r.u64().map_err(short)?;
                let verifier = r.u64().map_err(short)?;
                let max_bytes = r.u32().map_err(short)?;
                // The page must fit in a frame after the header and the reply's fixed fields.
                let room = sess.max_frame as usize - proto::HDR_LEN - 16;
                self.readdir(&obj, cookie, verifier, (max_bytes as usize).min(room), w)?;
            }
            op::READ => {
                let offset = r.u64().map_err(short)?;
                let count = r.u32().map_err(short)?.min(sess.max_io);
                self.read(&obj, offset, count, w)?;
            }
            op::STATFS => {
                w.statfs(&self.statfs(&obj)?);
            }
            _ => return Err(Status::NotSupp),
        }
        Ok(())
    }

    /// The export's UUID: stable for its name and backing filesystem.
    fn export_uuid(&self, export: usize) -> [u8; 16] {
        // FNV-1a over the name, then the device; enough to tell exports apart in a test.
        let mut a: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in self.opts.exports[export].name.as_bytes() {
            a = (a ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
        }
        let b = self.roots[export].dev.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut uuid = [0; 16];
        uuid[..8].copy_from_slice(&a.to_le_bytes());
        uuid[8..].copy_from_slice(&b.to_le_bytes());
        uuid
    }

    /// Serves one connection until the client closes it or breaks the protocol.
    pub fn serve<S: Read + Write>(&self, stream: &mut S) -> io::Result<()> {
        let mut sess = Session { hello: false, export: None, max_frame: proto::MIN_FRAME, max_io: 0 };
        let mut head = [0u8; proto::HDR_LEN];
        loop {
            match stream.read_exact(&mut head) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
                Err(e) => return Err(e),
            }
            let h = Reader::new(&head).header().expect("a whole header");
            if (h.length as usize) < proto::HDR_LEN || h.length > sess.max_frame || h.flags != 0 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, format!("bad frame header {h:?}")));
            }
            let mut body = vec![0u8; h.length as usize - proto::HDR_LEN];
            stream.read_exact(&mut body)?;
            if self.opts.stall.contains(&h.opcode) {
                continue;
            }
            let reply = Header { flags: proto::FLAG_REPLY, ..h };
            let mut w = Writer::new(&reply);
            let status = match self.dispatch(&mut sess, &h, &body, &mut w) {
                Ok(()) => Status::Ok,
                Err(status) => {
                    w = Writer::new(&Header { status: status.code(), ..reply });
                    status
                }
            };
            stream.write_all(&w.finish())?;
            stream.flush()?;
            if status == Status::Proto {
                return Err(io::Error::new(io::ErrorKind::InvalidData, format!("protocol error in {h:?}")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::thread;

    struct Client {
        s: UnixStream,
        next: u64,
    }

    impl Client {
        fn call(&mut self, opcode: u16, body: impl FnOnce(&mut Writer)) -> (Header, Vec<u8>) {
            self.next += 1;
            let mut w = Writer::new(&Header { opcode, id: self.next, ..Header::default() });
            body(&mut w);
            self.s.write_all(&w.finish()).unwrap();
            let mut head = [0u8; proto::HDR_LEN];
            self.s.read_exact(&mut head).unwrap();
            let h = Reader::new(&head).header().unwrap();
            assert_eq!((h.opcode, h.id, h.flags), (opcode, self.next, proto::FLAG_REPLY));
            let mut rest = vec![0; h.length as usize - proto::HDR_LEN];
            self.s.read_exact(&mut rest).unwrap();
            (h, rest)
        }

        fn ok(&mut self, opcode: u16, body: impl FnOnce(&mut Writer)) -> Vec<u8> {
            let (h, rest) = self.call(opcode, body);
            assert_eq!(h.status, 0, "status of op {opcode}");
            rest
        }

        fn status(&mut self, opcode: u16, body: impl FnOnce(&mut Writer)) -> u32 {
            let (h, rest) = self.call(opcode, body);
            assert!(h.status == 0 || rest.is_empty());
            h.status
        }

        fn hello(&mut self, max_frame: u32) -> proto::HelloReply {
            let hello = proto::Hello {
                magic: proto::MAGIC_HELLO,
                min_version: 1,
                max_version: 1,
                max_frame,
                max_io: 1 << 20,
                credits: 8,
                caps: 0,
            };
            Reader::new(&self.ok(op::HELLO, |w| {
                w.hello(&hello);
            }))
            .hello_reply()
            .unwrap()
        }

        fn mount(&mut self, name: &[u8]) -> Handle {
            let body = self.ok(op::MOUNT, |w| {
                w.string(name);
            });
            let mut r = Reader::new(&body);
            r.take(16).unwrap();
            r.handle().unwrap()
        }

        fn lookup(&mut self, dir: &Handle, name: &[u8]) -> Result<(Handle, Attr), u32> {
            let (h, body) = self.call(op::LOOKUP, |w| {
                w.bytes(dir).string(name);
            });
            if h.status != 0 {
                return Err(h.status);
            }
            let mut r = Reader::new(&body);
            Ok((r.handle().unwrap(), r.attr().unwrap()))
        }
    }

    fn tree() -> (PathBuf, Arc<Server>, Client) {
        let dir = std::env::temp_dir().join(format!("xsfs-server-test-{}-{:?}", std::process::id(), thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("export/sub")).unwrap();
        std::fs::write(dir.join("export/hello.txt"), b"hello, xsfs\n").unwrap();
        std::fs::write(dir.join("outside.txt"), b"secret").unwrap();
        std::os::unix::fs::symlink("../outside.txt", dir.join("export/escape")).unwrap();
        for i in 0..50 {
            std::fs::write(dir.join(format!("export/sub/f{i:02}")), b"").unwrap();
        }
        let opts = Options { exports: vec![Export { name: "media".into(), root: dir.join("export") }], ..Options::default() };
        let server = Arc::new(Server::new(opts).unwrap());
        let (a, b) = UnixStream::pair().unwrap();
        let srv = server.clone();
        thread::spawn(move || {
            let mut b = b;
            let _ = srv.serve(&mut b);
        });
        (dir, server, Client { s: a, next: 0 })
    }

    #[test]
    fn hello_settles_limits_and_must_come_first() {
        let (dir, _server, mut c) = tree();
        assert_eq!(
            c.status(op::MOUNT, |w| {
                w.string(b"media");
            }),
            Status::Proto.code()
        );
        let (dir2, _server2, mut c) = tree();
        let reply = c.hello(64 * 1024);
        assert_eq!(reply.version, 1);
        assert_eq!(reply.max_frame, 64 * 1024);
        assert!(reply.max_io <= 64 * 1024 - 32);
        assert_eq!(reply.credits, 8);
        std::fs::remove_dir_all(dir).unwrap();
        let _ = std::fs::remove_dir_all(dir2);
    }

    #[test]
    fn lookup_read_and_the_export_boundary() {
        let (dir, _server, mut c) = tree();
        c.hello(1 << 20);
        assert_eq!(
            c.status(op::MOUNT, |w| {
                w.string(b"nope");
            }),
            Status::NoEnt.code()
        );
        let root = c.mount(b"/media");
        let (file, attr) = c.lookup(&root, b"hello.txt").unwrap();
        assert_eq!(attr.size, 12);
        assert_eq!(attr.mode & libc::S_IFMT, libc::S_IFREG);
        // The same file gets the same handle.
        assert_eq!(c.lookup(&root, b"hello.txt").unwrap().0, file);
        let body = c.ok(op::READ, |w| {
            w.bytes(&file).u64(7).u32(100).u32(0);
        });
        let mut r = Reader::new(&body);
        assert_eq!(r.u32().unwrap(), 5);
        assert_eq!(r.u8().unwrap(), 1);
        r.take(3).unwrap();
        assert_eq!(r.take(5).unwrap(), b"xsfs\n");

        assert_eq!(c.lookup(&root, b"missing"), Err(Status::NoEnt.code()));
        assert_eq!(c.lookup(&root, b".."), Err(Status::Inval.code()));
        assert_eq!(c.lookup(&root, b"sub/f00"), Err(Status::Inval.code()));
        // A symlink is an object of its own, not followed out of the export.
        let (link, attr) = c.lookup(&root, b"escape").unwrap();
        assert_eq!(attr.mode & libc::S_IFMT, libc::S_IFLNK);
        assert_eq!(
            c.status(op::READ, |w| {
                w.bytes(&link).u64(0).u32(10).u32(0);
            }),
            Status::Acces.code()
        );
        // A handle from another run is stale.
        let mut old = file;
        old[8] ^= 0xff;
        assert_eq!(
            c.status(op::GETATTR, |w| {
                w.bytes(&old);
            }),
            Status::Stale.code()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn readdir_pages_resume_and_detect_changes() {
        let (dir, _server, mut c) = tree();
        c.hello(1 << 20);
        let root = c.mount(b"media");
        let (sub, _) = c.lookup(&root, b"sub").unwrap();
        let mut names = Vec::new();
        let (mut cookie, mut verifier) = (0, 0);
        loop {
            let body = c.ok(op::READDIR, |w| {
                w.bytes(&sub).u64(cookie).u64(verifier).u32(100).u32(0);
            });
            let mut r = Reader::new(&body);
            verifier = r.u64().unwrap();
            let count = r.u32().unwrap();
            let eof = r.u8().unwrap() == 1;
            r.take(3).unwrap();
            assert!((1..=4).contains(&count), "100 bytes hold 4 entries of 23 bytes");
            for _ in 0..count {
                let e = r.dirent().unwrap();
                cookie = e.next;
                names.push(String::from_utf8(e.name).unwrap());
            }
            if eof {
                break;
            }
        }
        let want: Vec<String> = (0..50).map(|i| format!("f{i:02}")).collect();
        assert_eq!(names, want);

        // A change to the directory invalidates an old cookie.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.join("export/sub/new"), b"").unwrap();
        assert_eq!(
            c.status(op::READDIR, |w| {
                w.bytes(&sub).u64(3).u64(verifier).u32(100).u32(0);
            }),
            Status::BadCookie.code()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
