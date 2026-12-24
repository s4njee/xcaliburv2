//! The persistent tree index: per-directory entry lists, a Merkle hash over them, and
//! the incremental refresh that a change journal makes possible.
//!
//! An entry's leaf hash covers exactly what an `-a` quick check compares (type, permission
//! bits, size, mtime, symlink target, optionally owner and group) plus, with `-c`, a BLAKE3
//! content hash. Content hashes are reused while (inode, size, mtime, ctime) are unchanged:
//! userspace can set mtime back but not ctime, so a rewritten file always misses the cache.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::CString;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub type Hash = [u8; 32];

pub const KIND_FILE: u8 = b'f';
pub const KIND_DIR: u8 = b'd';
pub const KIND_LINK: u8 = b'l';
pub const KIND_OTHER: u8 = b'o';

/// Files whose ctime is this close to the moment they were hashed are not trusted next run:
/// a second write inside the same timestamp tick would leave ctime unchanged (racy git).
const RACY_WINDOW_S: i64 = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Opts {
    pub checksum: bool,
    pub owner: bool,
    pub group: bool,
    /// 0 = nanoseconds, 1 = microseconds, 2 = seconds.
    pub mtime_res: u8,
}

impl Opts {
    pub fn encode(&self) -> [u8; 4] {
        [
            self.checksum as u8,
            self.owner as u8,
            self.group as u8,
            self.mtime_res,
        ]
    }
    pub fn decode(b: &[u8]) -> Opts {
        Opts {
            checksum: b[0] != 0,
            owner: b[1] != 0,
            group: b[2] != 0,
            mtime_res: b[3],
        }
    }
    pub fn mtime(&self, t: (i64, u32)) -> (i64, u32) {
        match self.mtime_res {
            0 => t,
            1 => (t.0, t.1 / 1000 * 1000),
            _ => (t.0, 0),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub name: Vec<u8>,
    pub kind: u8,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub mtime: (i64, u32),
    pub ctime: (i64, u32),
    pub ino: u64,
    pub nlink: u64,
    pub target: Vec<u8>,
    pub content: Option<Hash>,
    pub racy: bool,
    /// Leaf hash; for a directory it also covers the child's contents hash.
    pub hash: Hash,
}

#[derive(Clone, Debug, Default)]
pub struct DirNode {
    /// Sorted by name (bytewise).
    pub entries: Vec<Entry>,
    pub contents: Hash,
}

impl DirNode {
    pub fn get(&self, name: &[u8]) -> Option<&Entry> {
        self.entries
            .binary_search_by(|e| e.name.as_slice().cmp(name))
            .ok()
            .map(|i| &self.entries[i])
    }
}

pub fn leaf_hash(o: &Opts, e: &Entry, contents: Option<&Hash>) -> Hash {
    let mut h = blake3::Hasher::new();
    h.update(&[e.kind]);
    h.update(&(e.name.len() as u32).to_le_bytes());
    h.update(&e.name);
    if e.kind != KIND_LINK {
        h.update(&(e.mode & 0o7777).to_le_bytes());
    }
    if o.owner {
        h.update(&e.uid.to_le_bytes());
    }
    if o.group {
        h.update(&e.gid.to_le_bytes());
    }
    match e.kind {
        KIND_FILE => {
            let t = o.mtime(e.mtime);
            h.update(&e.size.to_le_bytes());
            h.update(&t.0.to_le_bytes());
            h.update(&t.1.to_le_bytes());
            if o.checksum {
                h.update(&e.content.unwrap_or([0; 32]));
            }
        }
        KIND_LINK => {
            h.update(&e.target);
        }
        KIND_DIR => {
            let t = o.mtime(e.mtime);
            h.update(&t.0.to_le_bytes());
            h.update(&t.1.to_le_bytes());
            h.update(contents.unwrap_or(&[0; 32]));
        }
        _ => {}
    }
    *h.finalize().as_bytes()
}

fn contents_hash(entries: &[Entry]) -> Hash {
    let mut h = blake3::Hasher::new();
    h.update(&(entries.len() as u64).to_le_bytes());
    for e in entries {
        h.update(&e.hash);
    }
    *h.finalize().as_bytes()
}

pub fn join(rel: &[u8], name: &[u8]) -> Vec<u8> {
    if rel.is_empty() {
        name.to_vec()
    } else {
        let mut v = Vec::with_capacity(rel.len() + 1 + name.len());
        v.extend_from_slice(rel);
        v.push(b'/');
        v.extend_from_slice(name);
        v
    }
}

pub fn parent(rel: &[u8]) -> Option<&[u8]> {
    if rel.is_empty() {
        return None;
    }
    Some(match rel.iter().rposition(|&c| c == b'/') {
        Some(i) => &rel[..i],
        None => b"",
    })
}

fn depth(rel: &[u8]) -> usize {
    if rel.is_empty() {
        0
    } else {
        1 + rel.iter().filter(|&&c| c == b'/').count()
    }
}

fn abs(root: &Path, rel: &[u8]) -> PathBuf {
    if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(std::ffi::OsStr::from_bytes(rel))
    }
}

fn cstr(b: &[u8]) -> CString {
    CString::new(b).expect("NUL in path")
}

pub fn now_s() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[allow(clippy::unnecessary_cast)]
pub fn entry_from_stat(name: &[u8], st: &libc::stat) -> Entry {
    let fmt = (st.st_mode as u32) & (libc::S_IFMT as u32);
    let kind = if fmt == libc::S_IFREG as u32 {
        KIND_FILE
    } else if fmt == libc::S_IFDIR as u32 {
        KIND_DIR
    } else if fmt == libc::S_IFLNK as u32 {
        KIND_LINK
    } else {
        KIND_OTHER
    };
    Entry {
        name: name.to_vec(),
        kind,
        mode: st.st_mode as u32,
        uid: st.st_uid as u32,
        gid: st.st_gid as u32,
        size: if kind == KIND_FILE {
            st.st_size as u64
        } else {
            0
        },
        mtime: (st.st_mtime as i64, st.st_mtime_nsec as u32),
        ctime: (st.st_ctime as i64, st.st_ctime_nsec as u32),
        ino: st.st_ino as u64,
        nlink: st.st_nlink as u64,
        ..Default::default()
    }
}

pub fn lstat(p: &Path) -> io::Result<libc::stat> {
    let c = cstr(p.as_os_str().as_bytes());
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::lstat(c.as_ptr(), &mut st) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(st)
}

#[cfg(target_os = "macos")]
unsafe fn errno_ptr() -> *mut libc::c_int {
    libc::__error()
}
#[cfg(target_os = "linux")]
unsafe fn errno_ptr() -> *mut libc::c_int {
    libc::__errno_location()
}

fn hash_file_at(dirfd: libc::c_int, name: &CString, buf: &mut [u8]) -> io::Result<Hash> {
    let fd = unsafe {
        libc::openat(
            dirfd,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut h = blake3::Hasher::new();
    loop {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if n < 0 {
            let e = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(e);
        }
        if n == 0 {
            break;
        }
        h.update(&buf[..n as usize]);
    }
    unsafe { libc::close(fd) };
    Ok(*h.finalize().as_bytes())
}

#[derive(Default, Debug, Clone, Copy)]
pub struct WalkStats {
    pub dirs: u64,
    pub entries: u64,
    pub hashed_files: u64,
    pub hashed_bytes: u64,
    pub reused_hashes: u64,
}

impl WalkStats {
    fn add(&mut self, o: &WalkStats) {
        self.dirs += o.dirs;
        self.entries += o.entries;
        self.hashed_files += o.hashed_files;
        self.hashed_bytes += o.hashed_bytes;
        self.reused_hashes += o.reused_hashes;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ScanMode {
    /// Scan this directory and every directory below it.
    Full,
    /// Scan this directory; descend only into subdirectories the old index lacks.
    Shallow,
}

pub struct Walker<'a> {
    pub root: &'a Path,
    pub opts: Opts,
    pub old: Option<&'a HashMap<Vec<u8>, DirNode>>,
    pub threads: usize,
}

struct Queue {
    items: VecDeque<(Vec<u8>, ScanMode)>,
    active: usize,
    error: Option<io::Error>,
}

impl<'a> Walker<'a> {
    fn scan_dir(
        &self,
        rel: &[u8],
        stats: &mut WalkStats,
        buf: &mut Vec<u8>,
    ) -> io::Result<(DirNode, Vec<Vec<u8>>)> {
        let path = cstr(abs(self.root, rel).as_os_str().as_bytes());
        let fd = unsafe {
            libc::open(
                path.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let dir = unsafe { libc::fdopendir(fd) };
        if dir.is_null() {
            let e = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(e);
        }
        let old = self.old.and_then(|m| m.get(rel));
        let now = now_s();
        let mut entries = Vec::new();
        let mut subdirs = Vec::new();
        loop {
            unsafe { *errno_ptr() = 0 };
            let de = unsafe { libc::readdir(dir) };
            if de.is_null() {
                let err = unsafe { *errno_ptr() };
                if err != 0 {
                    unsafe { libc::closedir(dir) };
                    return Err(io::Error::from_raw_os_error(err));
                }
                break;
            }
            let name = unsafe { std::ffi::CStr::from_ptr((*de).d_name.as_ptr()) };
            let nb = name.to_bytes();
            if nb == b"." || nb == b".." {
                continue;
            }
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            if unsafe { libc::fstatat(fd, name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } != 0
            {
                let e = io::Error::last_os_error();
                if e.raw_os_error() == Some(libc::ENOENT) {
                    continue; // removed while listing; the journal or the next walk sees it
                }
                unsafe { libc::closedir(dir) };
                return Err(e);
            }
            let mut e = entry_from_stat(nb, &st);
            match e.kind {
                KIND_LINK => {
                    let mut t = vec![0u8; 4096];
                    let n = unsafe {
                        libc::readlinkat(
                            fd,
                            name.as_ptr(),
                            t.as_mut_ptr() as *mut libc::c_char,
                            t.len(),
                        )
                    };
                    if n >= 0 {
                        t.truncate(n as usize);
                        e.target = t;
                    }
                }
                KIND_FILE if self.opts.checksum => {
                    let prev = old.and_then(|o| o.get(nb)).filter(|p| {
                        p.kind == KIND_FILE
                            && !p.racy
                            && p.content.is_some()
                            && p.ino == e.ino
                            && p.size == e.size
                            && p.mtime == e.mtime
                            && p.ctime == e.ctime
                    });
                    if let Some(p) = prev {
                        e.content = p.content;
                        stats.reused_hashes += 1;
                    } else {
                        let c = CString::new(nb).unwrap();
                        e.content = Some(hash_file_at(fd, &c, buf)?);
                        e.racy = e.ctime.0 + RACY_WINDOW_S >= now;
                        stats.hashed_files += 1;
                        stats.hashed_bytes += e.size;
                    }
                }
                _ => {}
            }
            if e.kind == KIND_DIR {
                subdirs.push(e.name.clone());
            } else {
                e.hash = leaf_hash(&self.opts, &e, None);
            }
            entries.push(e);
        }
        unsafe { libc::closedir(dir) };
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        stats.dirs += 1;
        stats.entries += entries.len() as u64;
        Ok((
            DirNode {
                entries,
                contents: [0; 32],
            },
            subdirs,
        ))
    }

    /// Scans the given starting directories in parallel. Returns every scanned node.
    pub fn walk(
        &self,
        starts: Vec<(Vec<u8>, ScanMode)>,
    ) -> io::Result<(Vec<(Vec<u8>, DirNode)>, WalkStats)> {
        let q = Mutex::new(Queue {
            items: starts.into(),
            active: 0,
            error: None,
        });
        let cv = Condvar::new();
        let results: Mutex<Vec<(Vec<u8>, DirNode)>> = Mutex::new(Vec::new());
        let total = Mutex::new(WalkStats::default());
        std::thread::scope(|s| {
            for _ in 0..self.threads.max(1) {
                s.spawn(|| {
                    let mut local = Vec::new();
                    let mut stats = WalkStats::default();
                    let mut buf = vec![0u8; 256 * 1024];
                    loop {
                        let item = {
                            let mut g = q.lock().unwrap();
                            loop {
                                if g.error.is_some() {
                                    break None;
                                }
                                if let Some(it) = g.items.pop_front() {
                                    g.active += 1;
                                    break Some(it);
                                }
                                if g.active == 0 {
                                    break None;
                                }
                                g = cv.wait(g).unwrap();
                            }
                        };
                        let Some((rel, mode)) = item else { break };
                        match self.scan_dir(&rel, &mut stats, &mut buf) {
                            Ok((node, subdirs)) => {
                                let mut g = q.lock().unwrap();
                                for sd in subdirs {
                                    let child = join(&rel, &sd);
                                    let descend = match mode {
                                        ScanMode::Full => true,
                                        ScanMode::Shallow => {
                                            self.old.map_or(true, |o| !o.contains_key(&child))
                                        }
                                    };
                                    if descend {
                                        g.items.push_back((child, ScanMode::Full));
                                    }
                                }
                                g.active -= 1;
                                drop(g);
                                cv.notify_all();
                                local.push((rel, node));
                            }
                            Err(e) if e.raw_os_error() == Some(libc::ENOENT) && !rel.is_empty() => {
                                // The directory vanished after its parent listed it.
                                let mut g = q.lock().unwrap();
                                g.active -= 1;
                                drop(g);
                                cv.notify_all();
                                local.push((rel, DirNode::default()));
                            }
                            Err(e) => {
                                let mut g = q.lock().unwrap();
                                g.active -= 1;
                                let p = String::from_utf8_lossy(&rel).into_owned();
                                g.error.get_or_insert(io::Error::new(
                                    e.kind(),
                                    format!("{}: {}", p, e),
                                ));
                                drop(g);
                                cv.notify_all();
                            }
                        }
                    }
                    results.lock().unwrap().extend(local);
                    total.lock().unwrap().add(&stats);
                });
            }
        });
        if let Some(e) = q.into_inner().unwrap().error {
            return Err(e);
        }
        Ok((results.into_inner().unwrap(), total.into_inner().unwrap()))
    }
}

/// Recomputes directory entry hashes and contents hashes for `affected`, deepest first.
/// Every affected directory's children must already be up to date.
pub fn recompute(opts: &Opts, dirs: &mut HashMap<Vec<u8>, DirNode>, affected: &HashSet<Vec<u8>>) {
    let mut order: Vec<&Vec<u8>> = affected.iter().collect();
    order.sort_unstable_by_key(|r| std::cmp::Reverse(depth(r)));
    for rel in order {
        let Some(mut node) = dirs.remove(rel) else {
            continue;
        };
        for e in node.entries.iter_mut() {
            if e.kind == KIND_DIR {
                let child = join(rel, &e.name);
                let c = dirs.get(&child).map(|n| n.contents).unwrap_or([0; 32]);
                e.hash = leaf_hash(opts, e, Some(&c));
            }
        }
        node.contents = contents_hash(&node.entries);
        dirs.insert(rel.clone(), node);
    }
}

// ---------------------------------------------------------------------------------------
// Persistence. The head is small and is all a journal no-op reads; the body holds every
// directory and is loaded only when something changed or a diff needs it.

const HEAD_MAGIC: &[u8; 8] = b"XSV5HD01";
const BODY_MAGIC: &[u8; 8] = b"XSV5BD01";

#[derive(Clone, Debug)]
pub struct Journal {
    pub uuid: [u8; 16],
    pub last_id: u64,
}

#[derive(Clone, Debug)]
pub struct Hardlink {
    pub rel: Vec<u8>,
    pub ino: u64,
    pub size: u64,
    pub mtime: (i64, u32),
    pub ctime: (i64, u32),
}

#[derive(Clone, Debug)]
pub struct Head {
    pub opts: Opts,
    pub root: Vec<u8>,
    pub root_dev: u64,
    pub root_ino: u64,
    pub root_entry: Entry,
    pub hash: Hash,
    pub journal: Option<Journal>,
    pub hardlinks: Vec<Hardlink>,
    pub generation: u64,
    pub files: u64,
    pub dirs: u64,
}

pub struct Store {
    pub head_path: PathBuf,
    pub body_path: PathBuf,
}

impl Store {
    pub fn for_root(cache: &Path, root: &Path, opts: &Opts) -> Store {
        let mut h = blake3::Hasher::new();
        h.update(root.as_os_str().as_bytes());
        h.update(&opts.encode());
        let key = h.finalize().to_hex();
        let key = &key.as_str()[..20];
        Store {
            head_path: cache.join(format!("{key}.head")),
            body_path: cache.join(format!("{key}.body")),
        }
    }
}

struct W(Vec<u8>);
impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v)
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    fn i64(&mut self, v: i64) {
        self.0.extend_from_slice(&v.to_le_bytes())
    }
    fn bytes(&mut self, b: &[u8]) {
        self.u32(b.len() as u32);
        self.0.extend_from_slice(b)
    }
    fn raw(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b)
    }
    fn entry(&mut self, e: &Entry) {
        self.bytes(&e.name);
        self.u8(e.kind);
        self.u32(e.mode);
        self.u32(e.uid);
        self.u32(e.gid);
        self.u64(e.size);
        self.i64(e.mtime.0);
        self.u32(e.mtime.1);
        self.i64(e.ctime.0);
        self.u32(e.ctime.1);
        self.u64(e.ino);
        self.u64(e.nlink);
        self.bytes(&e.target);
        match &e.content {
            Some(c) => {
                self.u8(1);
                self.raw(c)
            }
            None => self.u8(0),
        }
        self.u8(e.racy as u8);
        self.raw(&e.hash);
    }
}

pub struct R<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> R<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        R { b, p: 0 }
    }
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.p + n > self.b.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated index",
            ));
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn i64(&mut self) -> io::Result<i64> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn bytes(&mut self) -> io::Result<Vec<u8>> {
        let n = self.u32()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    fn hash(&mut self) -> io::Result<Hash> {
        Ok(self.take(32)?.try_into().unwrap())
    }
    fn entry(&mut self) -> io::Result<Entry> {
        let name = self.bytes()?;
        let kind = self.u8()?;
        let mode = self.u32()?;
        let uid = self.u32()?;
        let gid = self.u32()?;
        let size = self.u64()?;
        let mtime = (self.i64()?, self.u32()?);
        let ctime = (self.i64()?, self.u32()?);
        let ino = self.u64()?;
        let nlink = self.u64()?;
        let target = self.bytes()?;
        let content = if self.u8()? == 1 {
            Some(self.hash()?)
        } else {
            None
        };
        let racy = self.u8()? != 0;
        let hash = self.hash()?;
        Ok(Entry {
            name,
            kind,
            mode,
            uid,
            gid,
            size,
            mtime,
            ctime,
            ino,
            nlink,
            target,
            content,
            racy,
            hash,
        })
    }
}

fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
    }
    std::fs::rename(&tmp, path)
}

pub fn save_head(store: &Store, h: &Head) -> io::Result<()> {
    let mut w = W(Vec::with_capacity(512));
    w.raw(HEAD_MAGIC);
    w.raw(&h.opts.encode());
    w.bytes(&h.root);
    w.u64(h.root_dev);
    w.u64(h.root_ino);
    w.entry(&h.root_entry);
    w.raw(&h.hash);
    match &h.journal {
        Some(j) => {
            w.u8(1);
            w.raw(&j.uuid);
            w.u64(j.last_id);
        }
        None => w.u8(0),
    }
    w.u32(h.hardlinks.len() as u32);
    for l in &h.hardlinks {
        w.bytes(&l.rel);
        w.u64(l.ino);
        w.u64(l.size);
        w.i64(l.mtime.0);
        w.u32(l.mtime.1);
        w.i64(l.ctime.0);
        w.u32(l.ctime.1);
    }
    w.u64(h.generation);
    w.u64(h.files);
    w.u64(h.dirs);
    write_atomic(&store.head_path, &w.0)
}

pub fn load_head(store: &Store) -> io::Result<Head> {
    let data = std::fs::read(&store.head_path)?;
    let mut r = R::new(&data);
    if r.take(8)? != HEAD_MAGIC {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "bad head magic"));
    }
    let opts = Opts::decode(r.take(4)?);
    let root = r.bytes()?;
    let root_dev = r.u64()?;
    let root_ino = r.u64()?;
    let root_entry = r.entry()?;
    let hash = r.hash()?;
    let journal = if r.u8()? == 1 {
        let uuid: [u8; 16] = r.take(16)?.try_into().unwrap();
        Some(Journal {
            uuid,
            last_id: r.u64()?,
        })
    } else {
        None
    };
    let n = r.u32()? as usize;
    let mut hardlinks = Vec::with_capacity(n);
    for _ in 0..n {
        hardlinks.push(Hardlink {
            rel: r.bytes()?,
            ino: r.u64()?,
            size: r.u64()?,
            mtime: (r.i64()?, r.u32()?),
            ctime: (r.i64()?, r.u32()?),
        });
    }
    let generation = r.u64()?;
    let files = r.u64()?;
    let dirs = r.u64()?;
    Ok(Head {
        opts,
        root,
        root_dev,
        root_ino,
        root_entry,
        hash,
        journal,
        hardlinks,
        generation,
        files,
        dirs,
    })
}

pub fn save_body(
    store: &Store,
    generation: u64,
    dirs: &HashMap<Vec<u8>, DirNode>,
) -> io::Result<()> {
    let n: usize = dirs.values().map(|d| d.entries.len()).sum();
    let mut w = W(Vec::with_capacity(64 + dirs.len() * 48 + n * 120));
    w.raw(BODY_MAGIC);
    w.u64(generation);
    w.u64(dirs.len() as u64);
    for (rel, node) in dirs {
        w.bytes(rel);
        w.raw(&node.contents);
        w.u32(node.entries.len() as u32);
        for e in &node.entries {
            w.entry(e);
        }
    }
    write_atomic(&store.body_path, &w.0)
}

pub fn load_body(store: &Store, generation: u64) -> io::Result<HashMap<Vec<u8>, DirNode>> {
    let mut f = std::fs::File::open(&store.body_path)?;
    let mut data = Vec::new();
    f.read_to_end(&mut data)?;
    let mut r = R::new(&data);
    if r.take(8)? != BODY_MAGIC || r.u64()? != generation {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "body does not match head",
        ));
    }
    let n = r.u64()? as usize;
    let mut dirs = HashMap::with_capacity(n);
    for _ in 0..n {
        let rel = r.bytes()?;
        let contents = r.hash()?;
        let k = r.u32()? as usize;
        let mut entries = Vec::with_capacity(k);
        for _ in 0..k {
            entries.push(r.entry()?);
        }
        dirs.insert(rel, DirNode { entries, contents });
    }
    Ok(dirs)
}

// ---------------------------------------------------------------------------------------
// The in-memory index and its refresh.

pub struct Index {
    pub head: Head,
    pub dirs: Option<HashMap<Vec<u8>, DirNode>>,
    pub store: Store,
}

#[derive(Default, Debug, Clone)]
pub struct Report {
    pub mode: &'static str,
    pub reason: String,
    pub journal_events: usize,
    pub rescanned_dirs: usize,
    pub walk: WalkStats,
    pub t_head_ms: f64,
    pub t_journal_ms: f64,
    pub t_body_ms: f64,
    pub t_walk_ms: f64,
    pub t_merkle_ms: f64,
    pub t_save_ms: f64,
    pub t_total_ms: f64,
}

impl Report {
    pub fn summary(&self) -> String {
        let mut s = format!(
            "mode={} total={:.1}ms head={:.1} journal={:.1} body={:.1} walk={:.1} merkle={:.1} save={:.1} events={} rescanned={} dirs={} entries={}",
            self.mode,
            self.t_total_ms,
            self.t_head_ms,
            self.t_journal_ms,
            self.t_body_ms,
            self.t_walk_ms,
            self.t_merkle_ms,
            self.t_save_ms,
            self.journal_events,
            self.rescanned_dirs,
            self.walk.dirs,
            self.walk.entries
        );
        if self.walk.hashed_files + self.walk.reused_hashes > 0 {
            s += &format!(
                " hashed={} ({} MB) reused={}",
                self.walk.hashed_files,
                self.walk.hashed_bytes / 1_000_000,
                self.walk.reused_hashes
            );
        }
        if !self.reason.is_empty() {
            s += &format!(" reason=\"{}\"", self.reason);
        }
        s
    }
}

pub struct Config {
    pub cache: PathBuf,
    pub threads: usize,
    pub full: bool,
    pub no_journal: bool,
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

fn hardlinks_of(dirs: &HashMap<Vec<u8>, DirNode>) -> Vec<Hardlink> {
    let mut v = Vec::new();
    for (rel, node) in dirs {
        for e in &node.entries {
            if e.kind == KIND_FILE && e.nlink > 1 {
                v.push(Hardlink {
                    rel: join(rel, &e.name),
                    ino: e.ino,
                    size: e.size,
                    mtime: e.mtime,
                    ctime: e.ctime,
                });
            }
        }
    }
    v
}

impl Index {
    pub fn ensure_body(&mut self) -> io::Result<&HashMap<Vec<u8>, DirNode>> {
        if self.dirs.is_none() {
            self.dirs = Some(load_body(&self.store, self.head.generation)?);
        }
        Ok(self.dirs.as_ref().unwrap())
    }

    /// Brings the index for `root` up to date and returns it with a timing report.
    pub fn refresh(root: &Path, opts: Opts, cfg: &Config) -> io::Result<(Index, Report)> {
        let t0 = Instant::now();
        let mut rep = Report::default();
        let root = std::fs::canonicalize(root)?;
        std::fs::create_dir_all(&cfg.cache)?;
        let cache = std::fs::canonicalize(&cfg.cache)?;
        if cache.starts_with(&root) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "index cache lies inside the tree",
            ));
        }
        let store = Store::for_root(&cache, &root, &opts);
        let rst = lstat(&root)?;
        let root_dev = rst.st_dev as u64;
        let root_ino = rst.st_ino as u64;

        let th = Instant::now();
        let prev = if cfg.full {
            None
        } else {
            load_head(&store).ok().filter(|h| {
                h.opts == opts
                    && h.root == root.as_os_str().as_bytes()
                    && h.root_dev == root_dev
                    && h.root_ino == root_ino
            })
        };
        rep.t_head_ms = ms(th);

        let uuid = if cfg.no_journal {
            None
        } else {
            crate::journal::volume_uuid(&root, rst.st_dev as i64)
        };

        if let (Some(uuid), Some(head)) = (uuid, prev.as_ref()) {
            if let Some(j) = head.journal.as_ref().filter(|j| j.uuid == uuid) {
                match Self::journal_refresh(
                    &root,
                    &cache,
                    &store,
                    head.clone(),
                    j.last_id,
                    uuid,
                    cfg,
                    &mut rep,
                )? {
                    Some(idx) => {
                        rep.t_total_ms = ms(t0);
                        return Ok((idx, rep));
                    }
                    None => {} // fall through to a full walk; rep.reason says why
                }
            } else {
                rep.reason = "journal state missing or volume UUID changed".into();
            }
        } else if uuid.is_some() && prev.is_none() {
            rep.reason = "no usable index".into();
        }

        // Full walk. With a journal, take the fence first so changes during the walk replay
        // next time.
        let fence_id = match uuid {
            Some(_) => {
                let tj = Instant::now();
                let r = crate::journal::replay(&root, &cache, None)?;
                rep.t_journal_ms += ms(tj);
                Some(r.fence_id)
            }
            None => None,
        };
        let old_body = match (&prev, opts.checksum) {
            (Some(h), true) => {
                let tb = Instant::now();
                let b = load_body(&store, h.generation).ok();
                rep.t_body_ms += ms(tb);
                b
            }
            _ => None,
        };
        let tw = Instant::now();
        let walker = Walker {
            root: &root,
            opts,
            old: old_body.as_ref(),
            threads: cfg.threads,
        };
        let (nodes, ws) = walker.walk(vec![(Vec::new(), ScanMode::Full)])?;
        rep.t_walk_ms = ms(tw);
        rep.walk = ws;
        drop(old_body);
        let tm = Instant::now();
        let mut dirs: HashMap<Vec<u8>, DirNode> = nodes.into_iter().collect();
        let all: HashSet<Vec<u8>> = dirs.keys().cloned().collect();
        recompute(&opts, &mut dirs, &all);
        let mut root_entry = entry_from_stat(b"", &rst);
        root_entry.hash = leaf_hash(&opts, &root_entry, Some(&dirs[&Vec::new()].contents));
        rep.t_merkle_ms = ms(tm);
        let files = dirs
            .values()
            .map(|d| d.entries.iter().filter(|e| e.kind != KIND_DIR).count() as u64)
            .sum();
        let head = Head {
            opts,
            root: root.as_os_str().as_bytes().to_vec(),
            root_dev,
            root_ino,
            hash: root_entry.hash,
            root_entry,
            journal: match (uuid, fence_id) {
                (Some(u), Some(id)) => Some(Journal {
                    uuid: u,
                    last_id: id,
                }),
                _ => None,
            },
            hardlinks: hardlinks_of(&dirs),
            generation: rand_u64(),
            files,
            dirs: dirs.len() as u64,
        };
        rep.mode = if uuid.is_some() {
            "full-walk+journal-init"
        } else {
            "walk"
        };
        let idx = Index {
            head,
            dirs: Some(dirs),
            store,
        };
        // A plain walk with no content cache gains nothing from persisting.
        if uuid.is_some() || opts.checksum {
            let ts = Instant::now();
            idx.save()?;
            rep.t_save_ms = ms(ts);
        }
        rep.t_total_ms = ms(t0);
        Ok((idx, rep))
    }

    pub fn save(&self) -> io::Result<()> {
        if let Some(d) = &self.dirs {
            save_body(&self.store, self.head.generation, d)?;
        }
        save_head(&self.store, &self.head)
    }

    /// Returns None when the journal cannot be trusted and a full walk is needed.
    #[allow(clippy::too_many_arguments)]
    fn journal_refresh(
        root: &Path,
        cache: &Path,
        store: &Store,
        mut head: Head,
        since: u64,
        uuid: [u8; 16],
        cfg: &Config,
        rep: &mut Report,
    ) -> io::Result<Option<Index>> {
        let tj = Instant::now();
        let replay = match crate::journal::replay(root, cache, Some(since)) {
            Ok(r) => r,
            Err(e) => {
                rep.t_journal_ms = ms(tj);
                rep.reason = format!("journal replay failed: {e}");
                return Ok(None);
            }
        };
        rep.t_journal_ms = ms(tj);
        rep.journal_events = replay.events.len();
        if let Some(why) = replay.must_rebuild {
            rep.reason = why;
            return Ok(None);
        }
        let rootb = root.as_os_str().as_bytes();
        if std::env::var_os("XSV5_DEBUG").is_some() {
            for ev in &replay.events {
                eprintln!(
                    "event {} scan={}",
                    String::from_utf8_lossy(&ev.path),
                    ev.must_scan_subdirs
                );
            }
        }
        let mut dirty: HashSet<Vec<u8>> = HashSet::new();
        let mut subtree: HashSet<Vec<u8>> = HashSet::new();
        for ev in &replay.events {
            let Some(rel) = crate::journal::relative(rootb, &ev.path) else {
                continue;
            };
            if ev.must_scan_subdirs {
                subtree.insert(rel);
                continue;
            }
            if let Some(p) = parent(&rel) {
                dirty.insert(p.to_vec());
            }
            dirty.insert(rel);
        }
        // Hardlinked files can change through a path outside the tree, which the journal
        // reports under that other path. Re-stat each one.
        for l in &head.hardlinks {
            let changed = match lstat(&abs(root, &l.rel)) {
                Ok(st) => {
                    let e = entry_from_stat(b"", &st);
                    e.ino != l.ino || e.size != l.size || e.mtime != l.mtime || e.ctime != l.ctime
                }
                Err(_) => true,
            };
            if changed {
                if let Some(p) = parent(&l.rel) {
                    dirty.insert(p.to_vec());
                }
            }
        }
        if dirty.is_empty() && subtree.is_empty() {
            head.journal = Some(Journal {
                uuid,
                last_id: replay.fence_id,
            });
            let ts = Instant::now();
            save_head(store, &head)?;
            rep.t_save_ms = ms(ts);
            rep.mode = "journal-noop";
            return Ok(Some(Index {
                head,
                dirs: None,
                store: Store {
                    head_path: store.head_path.clone(),
                    body_path: store.body_path.clone(),
                },
            }));
        }

        let tb = Instant::now();
        let mut dirs = match load_body(store, head.generation) {
            Ok(d) => d,
            Err(e) => {
                rep.reason = format!("index body unusable: {e}");
                return Ok(None);
            }
        };
        rep.t_body_ms = ms(tb);

        // Each dirty path becomes its nearest indexed ancestor that still exists: a new
        // directory is found by scanning its parent, a removed one by scanning what holds it.
        let normalize = |p: &[u8], dirs: &HashMap<Vec<u8>, DirNode>| -> Vec<u8> {
            let mut cur = p.to_vec();
            loop {
                if dirs.contains_key(&cur)
                    && lstat(&abs(root, &cur))
                        .map(|st| (st.st_mode as u32 & libc::S_IFMT as u32) == libc::S_IFDIR as u32)
                        .unwrap_or(false)
                {
                    return cur;
                }
                match parent(&cur) {
                    Some(q) => cur = q.to_vec(),
                    None => return Vec::new(),
                }
            }
        };
        let mut starts: HashMap<Vec<u8>, ScanMode> = HashMap::new();
        for p in &subtree {
            let n = normalize(p, &dirs);
            starts.insert(n, ScanMode::Full);
        }
        for p in &dirty {
            // Only directories are scanned; a dirty file path normalizes to its directory.
            let n = normalize(p, &dirs);
            starts.entry(n).or_insert(ScanMode::Shallow);
        }
        let tw = Instant::now();
        let (nodes, ws) = {
            let walker = Walker {
                root,
                opts: head.opts,
                old: Some(&dirs),
                threads: cfg.threads.min(starts.len().max(1)),
            };
            walker.walk(starts.into_iter().collect())?
        };
        rep.t_walk_ms = ms(tw);
        rep.walk = ws;
        rep.rescanned_dirs = nodes.len();

        let tm = Instant::now();
        // Remove subtrees whose directory disappeared from a rescanned parent.
        let mut gone: Vec<Vec<u8>> = Vec::new();
        for (rel, node) in &nodes {
            if let Some(old) = dirs.get(rel) {
                for e in &old.entries {
                    if e.kind == KIND_DIR && node.get(&e.name).map_or(true, |n| n.kind != KIND_DIR)
                    {
                        gone.push(join(rel, &e.name));
                    }
                }
            }
        }
        if !gone.is_empty() {
            dirs.retain(|k, _| {
                !gone.iter().any(|g| {
                    k == g || (k.len() > g.len() && k.starts_with(g) && k[g.len()] == b'/')
                })
            });
        }
        // A rescanned directory's own mode and mtime live in its parent's listing; when that
        // parent was not rescanned too, re-stat the directory there. (Adding or removing an
        // entry changes the directory's mtime but the journal names only the entry.)
        let scanned: HashSet<Vec<u8>> = nodes.iter().map(|(r, _)| r.clone()).collect();
        for rel in &scanned {
            let Some(p) = parent(rel) else { continue };
            if scanned.contains(p) {
                continue;
            }
            let name = &rel[p.len() + usize::from(!p.is_empty())..];
            let st = lstat(&abs(root, rel));
            if let Some(pn) = dirs.get_mut(p) {
                if let Ok(i) = pn.entries.binary_search_by(|e| e.name.as_slice().cmp(name)) {
                    match st {
                        Ok(st) => {
                            let fresh = entry_from_stat(name, &st);
                            if fresh.kind == KIND_DIR {
                                pn.entries[i] = fresh;
                            }
                        }
                        Err(_) => {} // removed meanwhile; the next replay rescans the parent
                    }
                }
            }
        }
        let mut affected: HashSet<Vec<u8>> = HashSet::new();
        for (rel, node) in nodes {
            let mut cur: Option<&[u8]> = Some(&rel);
            while let Some(c) = cur {
                if !affected.insert(c.to_vec()) {
                    break;
                }
                cur = parent(c);
            }
            dirs.insert(rel, node);
        }
        recompute(&head.opts, &mut dirs, &affected);
        let rst = lstat(root)?;
        let mut root_entry = entry_from_stat(b"", &rst);
        root_entry.hash = leaf_hash(&head.opts, &root_entry, Some(&dirs[&Vec::new()].contents));
        rep.t_merkle_ms = ms(tm);

        head.hash = root_entry.hash;
        head.root_entry = root_entry;
        head.journal = Some(Journal {
            uuid,
            last_id: replay.fence_id,
        });
        head.hardlinks = hardlinks_of(&dirs);
        head.generation = rand_u64();
        head.dirs = dirs.len() as u64;
        head.files = dirs
            .values()
            .map(|d| d.entries.iter().filter(|e| e.kind != KIND_DIR).count() as u64)
            .sum();
        let idx = Index {
            head,
            dirs: Some(dirs),
            store: Store {
                head_path: store.head_path.clone(),
                body_path: store.body_path.clone(),
            },
        };
        let ts = Instant::now();
        idx.save()?;
        rep.t_save_ms = ms(ts);
        rep.mode = "journal-incremental";
        Ok(Some(idx))
    }
}

pub fn rand_u64() -> u64 {
    let mut h = blake3::Hasher::new();
    h.update(&std::process::id().to_le_bytes());
    h.update(
        &SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .to_le_bytes(),
    );
    u64::from_le_bytes(h.finalize().as_bytes()[..8].try_into().unwrap())
}
