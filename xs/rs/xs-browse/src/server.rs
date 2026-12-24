//! `xs --browse`: serves one browse session on stdin and stdout until the client hangs up.
//!
//! The reading thread takes requests in order and hands them to a few workers, so a listing of a
//! huge folder and a read of a small file proceed side by side. Each reply frame is written
//! whole, under one lock; frames of different requests may interleave.

use std::collections::HashMap;
use std::ffi::{CString, OsStr};
use std::fs::{self, File, Metadata};
use std::io::{self, BufWriter, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use xs_wire::frame::{read_frame_with_limit, write_frame_parts};
use xs_wire::{Decoder, Encoder};

use crate::{
    change, Attributes, Entry, Failure, Kind, OpenHow, Replace, Space, BATCH, BATCH_BYTES, CANCEL, CLOSE, COPIED, COPY, DATA,
    DATA_CHUNK, END, ENTRIES, ENTRY, ERROR, HARDLINK, HELLO, LIST, MAX_COPY, MAX_OPEN, MAX_READ, MAX_REQUEST, MAX_WRITE_REQUEST,
    MKDIR, OLDEST, OPEN, OPENED, READ, REMOVE, RENAME, SETATTR, SPACE, STAT, STATFS, SYMLINK, SYNC, SYNCDIR, VERSION, WRITE,
    WRITE_ENV,
};

/// Requests served at once.
const WORKERS: usize = 4;

/// Serve on this process's stdin and stdout; the exit status.
pub fn serve_stdio() -> i32 {
    let writes = std::env::var_os(WRITE_ENV).is_some();
    match serve_with(io::stdin().lock(), io::stdout(), writes) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("xs --browse: {error}");
            1
        }
    }
}

enum Request {
    Stat { path: Vec<u8>, follow: bool },
    List { path: Vec<u8> },
    Read { path: Vec<u8>, offset: u64, len: u64 },
    Statfs { path: Vec<u8> },
    Change(Change),
}

/// A request that a read-only session refuses.
enum Change {
    Open { path: Vec<u8>, how: OpenHow, mode: u32 },
    Write { handle: u64, offset: u64, data: Vec<u8> },
    Copy { path: Vec<u8>, from: u64, handle: u64, to: u64, len: u64 },
    Sync { handle: u64 },
    Close { handle: u64 },
    SyncDir { path: Vec<u8> },
    SetAttr { path: Vec<u8>, handle: u64, to: Attributes },
    MakeDir { path: Vec<u8>, mode: u32 },
    Remove { path: Vec<u8>, folder: bool },
    Rename { from: Vec<u8>, to: Vec<u8>, replace: Replace },
    Symlink { path: Vec<u8>, target: Vec<u8> },
    HardLink { from: Vec<u8>, to: Vec<u8> },
}

impl Change {
    fn get(kind: u8, d: &mut Decoder<'_>) -> io::Result<Option<Change>> {
        let bytes = |d: &mut Decoder<'_>| d.str().map(<[u8]>::to_vec).map_err(decode);
        let number = |d: &mut Decoder<'_>| d.var().map_err(decode);
        let mode = |d: &mut Decoder<'_>| number(d).map(|mode| (mode & 0o7777) as u32);
        let byte = |d: &mut Decoder<'_>| d.byte().map_err(decode);
        Ok(Some(match kind {
            OPEN => Change::Open {
                path: bytes(d)?,
                how: OpenHow::from_byte(byte(d)?).ok_or_else(|| protocol("unknown way to open a file"))?,
                mode: mode(d)?,
            },
            WRITE => Change::Write { handle: number(d)?, offset: number(d)?, data: d.rest().to_vec() },
            COPY => Change::Copy { path: bytes(d)?, from: number(d)?, handle: number(d)?, to: number(d)?, len: number(d)? },
            SYNC => Change::Sync { handle: number(d)? },
            CLOSE => Change::Close { handle: number(d)? },
            SYNCDIR => Change::SyncDir { path: bytes(d)? },
            SETATTR => Change::SetAttr { path: bytes(d)?, handle: number(d)?, to: Attributes::get(d).map_err(decode)? },
            MKDIR => Change::MakeDir { path: bytes(d)?, mode: mode(d)? },
            REMOVE => Change::Remove { path: bytes(d)?, folder: byte(d)? != 0 },
            RENAME => Change::Rename {
                from: bytes(d)?,
                to: bytes(d)?,
                replace: Replace::from_byte(byte(d)?).ok_or_else(|| protocol("unknown way to rename"))?,
            },
            SYMLINK => Change::Symlink { path: bytes(d)?, target: bytes(d)? },
            HARDLINK => Change::HardLink { from: bytes(d)?, to: bytes(d)? },
            _ => return Ok(None),
        }))
    }
}

/// The files a session has open for changes.
#[derive(Default)]
struct Files {
    next: AtomicU64,
    open: Mutex<HashMap<u64, Arc<File>>>,
}

impl Files {
    fn get(&self, handle: u64) -> io::Result<Arc<File>> {
        self.open.lock().unwrap().get(&handle).cloned().ok_or_else(|| io::Error::from_raw_os_error(libc::EBADF))
    }

    /// Make a change. The handle when it opened a file, and how much it copied.
    fn make(&self, change: Change) -> io::Result<Option<(u8, u64)>> {
        let at =
            |bytes: &[u8]| path(bytes).map(Path::to_path_buf).map_err(|failure| io::Error::from_raw_os_error(failure.errno()));
        match change {
            Change::Open { path, how, mode } => {
                let path = at(&path)?;
                // Under the lock, so that a refused open has made no file.
                let mut open = self.open.lock().unwrap();
                if open.len() >= MAX_OPEN {
                    return Err(io::Error::from_raw_os_error(libc::EMFILE));
                }
                let file = change::open(&path, how, mode)?;
                let handle = self.next.fetch_add(1, Ordering::Relaxed) + 1;
                open.insert(handle, Arc::new(file));
                return Ok(Some((OPENED, handle)));
            }
            Change::Write { handle, offset, data } => self.get(handle)?.write_all_at(&data, offset)?,
            Change::Copy { path, from, handle, to, len } => {
                let target = self.get(handle)?;
                let source = open_regular(&at(&path)?)?;
                return Ok(Some((COPIED, change::copy_range(&source, from, &target, to, len.min(MAX_COPY))?)));
            }
            Change::Sync { handle } => self.get(handle)?.sync_all()?,
            Change::Close { handle } => {
                let file = self.open.lock().unwrap().remove(&handle);
                file.ok_or_else(|| io::Error::from_raw_os_error(libc::EBADF))?;
            }
            Change::SyncDir { path } => change::sync_dir(&at(&path)?)?,
            Change::SetAttr { path, handle, to } => {
                let file = if handle == 0 { None } else { Some(self.get(handle)?) };
                change::set_attributes(&at(&path)?, file.as_deref(), &to)?;
            }
            Change::MakeDir { path, mode } => change::make_dir(&at(&path)?, mode)?,
            Change::Remove { path, folder: true } => fs::remove_dir(at(&path)?)?,
            Change::Remove { path, folder: false } => fs::remove_file(at(&path)?)?,
            Change::Rename { from, to, replace } => change::rename(&at(&from)?, &at(&to)?, replace)?,
            Change::Symlink { path, target } => std::os::unix::fs::symlink(OsStr::from_bytes(&target), at(&path)?)?,
            Change::HardLink { from, to } => fs::hard_link(at(&from)?, at(&to)?)?,
        }
        Ok(None)
    }
}

type Out = Arc<Mutex<Box<dyn Write + Send>>>;
/// Requests in progress, and whether each was cancelled.
type Active = Arc<Mutex<HashMap<u64, bool>>>;

/// Serve one read-only session: `input` carries requests, `output` replies.
pub fn serve(input: impl Read, output: impl Write + Send + 'static) -> io::Result<()> {
    serve_with(input, output, false)
}

/// Serve one session, which may change files if it `writes`.
pub fn serve_with(mut input: impl Read, output: impl Write + Send + 'static, writes: bool) -> io::Result<()> {
    let out: Out = Arc::new(Mutex::new(Box::new(BufWriter::new(output))));
    let hello = read_frame_with_limit(&mut input, MAX_REQUEST)
        .map_err(|error| io::Error::other(error.to_string()))?
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "no hello"))?;
    if hello.kind != HELLO {
        return Err(protocol("the session must start with a hello"));
    }
    let mut d = Decoder::new(&hello.payload);
    let version = d.var().map_err(decode)?;
    if version < OLDEST {
        return Err(protocol(&format!("client speaks version {version}")));
    }
    let home = std::env::var_os("HOME").unwrap_or_default();
    let mut e = Encoder::new();
    e.var(VERSION).var(MAX_READ).str(home.as_bytes()).str(env!("CARGO_PKG_VERSION")).byte(u8::from(writes));
    send(&out, HELLO, &[&e.into_bytes()])?;

    let active: Active = Arc::default();
    let files: Arc<Files> = Arc::default();
    let max_request = if writes { MAX_WRITE_REQUEST } else { MAX_REQUEST };
    let (queue, work) = mpsc::channel::<(u64, Request)>();
    let work = Arc::new(Mutex::new(work));
    let workers: Vec<_> = (0..WORKERS)
        .map(|_| {
            let (work, out, active, files) = (work.clone(), out.clone(), active.clone(), files.clone());
            thread::spawn(move || loop {
                let next = work.lock().unwrap().recv();
                let Ok((id, request)) = next else { return };
                let result = answer(id, request, &out, &active, &files);
                active.lock().unwrap().remove(&id);
                if result.is_err() {
                    // The client is gone; the reading thread will see it too.
                    return;
                }
            })
        })
        .collect();

    let result = (|| -> io::Result<()> {
        while let Some(frame) =
            read_frame_with_limit(&mut input, max_request).map_err(|error| io::Error::other(error.to_string()))?
        {
            let mut d = Decoder::new(&frame.payload);
            let id = d.var().map_err(decode)?;
            let request = match frame.kind {
                STAT => Request::Stat { path: d.str().map_err(decode)?.to_vec(), follow: d.byte().map_err(decode)? != 0 },
                LIST => Request::List { path: d.str().map_err(decode)?.to_vec() },
                READ => Request::Read {
                    path: d.str().map_err(decode)?.to_vec(),
                    offset: d.var().map_err(decode)?,
                    len: d.var().map_err(decode)?,
                },
                STATFS => Request::Statfs { path: d.str().map_err(decode)?.to_vec() },
                CANCEL => {
                    if let Some(cancelled) = active.lock().unwrap().get_mut(&id) {
                        *cancelled = true;
                    }
                    continue;
                }
                kind => match Change::get(kind, &mut d)? {
                    Some(change) if writes => Request::Change(change),
                    Some(_) => {
                        let mut e = Encoder::new();
                        e.var(id).var(Failure::ReadOnly.code()).str(b"this session is read-only");
                        send(&out, ERROR, &[&e.into_bytes()])?;
                        continue;
                    }
                    None => return Err(protocol(&format!("unknown request type {kind:#x}"))),
                },
            };
            if active.lock().unwrap().insert(id, false).is_some() {
                return Err(protocol(&format!("request id {id} is already in use")));
            }
            if queue.send((id, request)).is_err() {
                return Ok(());
            }
        }
        Ok(())
    })();
    drop(queue);
    for worker in workers {
        let _ = worker.join();
    }
    result
}

fn protocol(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("protocol error: {why}"))
}

fn decode(error: xs_wire::DecodeError) -> io::Error {
    protocol(&error.to_string())
}

fn send(out: &Out, kind: u8, parts: &[&[u8]]) -> io::Result<()> {
    let mut out = out.lock().unwrap();
    write_frame_parts(&mut *out, kind, parts)?;
    out.flush()
}

/// A request's path: absolute, without NUL.
fn path(bytes: &[u8]) -> Result<&Path, Failure> {
    let path = Path::new(OsStr::from_bytes(bytes));
    if path.is_absolute() && !bytes.contains(&0) {
        Ok(path)
    } else {
        Err(Failure::InvalidRequest)
    }
}

fn cancelled(active: &Active, id: u64) -> bool {
    active.lock().unwrap().get(&id).copied().unwrap_or(false)
}

/// Serve one request. An error is the client's connection failing, not the request's.
fn answer(id: u64, request: Request, out: &Out, active: &Active, files: &Files) -> io::Result<()> {
    let mut head = Encoder::new();
    head.var(id);
    let head = head.into_bytes();
    let failed = |failure: Failure, message: &str| {
        let mut e = Encoder::new();
        e.var(id).var(failure.code()).str(message);
        send(out, ERROR, &[&e.into_bytes()])
    };
    match request {
        Request::Change(_) if cancelled(active, id) => failed(Failure::Cancelled, ""),
        Request::Change(change) => match files.make(change) {
            Ok(None) => send(out, END, &[&head]),
            Ok(Some((kind, value))) => {
                let mut e = Encoder::new();
                e.var(value);
                send(out, kind, &[&head, &e.into_bytes()])
            }
            Err(error) => failed(Failure::of(&error), &error.to_string()),
        },
        Request::Stat { path: bytes, follow } => {
            let found = path(&bytes)
                .map_err(|f| (f, String::new()))
                .and_then(|path| stat(path, follow).map_err(|error| (Failure::of(&error), error.to_string())));
            match found {
                Ok(entry) => {
                    let mut e = Encoder::new();
                    entry.put(&mut e);
                    send(out, ENTRY, &[&head, &e.into_bytes()])
                }
                Err((failure, message)) => failed(failure, &message),
            }
        }
        Request::List { path: bytes } => {
            let dir = match path(&bytes) {
                Ok(dir) => dir,
                Err(failure) => return failed(failure, ""),
            };
            let entries = match fs::read_dir(dir) {
                Ok(entries) => entries,
                Err(error) => return failed(Failure::of(&error), &error.to_string()),
            };
            let mut batch = Vec::new();
            let mut count = 0usize;
            let flush = |batch: &[u8], count: usize| {
                let mut e = Encoder::new();
                e.var(count as u64);
                send(out, ENTRIES, &[&head, &e.into_bytes(), batch])
            };
            for item in entries {
                if cancelled(active, id) {
                    return failed(Failure::Cancelled, "");
                }
                // An item removed while listing is simply not listed.
                let Ok(item) = item else { continue };
                let path = item.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                let mut e = Encoder::new();
                entry(item.file_name().as_bytes().to_vec(), &meta, &path).put(&mut e);
                batch.extend_from_slice(&e.into_bytes());
                count += 1;
                if count == BATCH || batch.len() >= BATCH_BYTES {
                    flush(&batch, count)?;
                    batch.clear();
                    count = 0;
                }
            }
            if count > 0 {
                flush(&batch, count)?;
            }
            send(out, END, &[&head])
        }
        Request::Read { path: bytes, offset, len } => {
            let file = match path(&bytes) {
                Ok(path) => open_regular(path),
                Err(failure) => return failed(failure, ""),
            };
            let file = match file {
                Ok(file) => file,
                Err(error) => return failed(Failure::of(&error), &error.to_string()),
            };
            let mut left = len.min(MAX_READ);
            let mut at = offset;
            let mut buffer = vec![0u8; DATA_CHUNK.min(left as usize)];
            while left > 0 {
                if cancelled(active, id) {
                    return failed(Failure::Cancelled, "");
                }
                let want = (left as usize).min(buffer.len());
                let got = match file.read_at(&mut buffer[..want], at) {
                    Ok(0) => break,
                    Ok(got) => got,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return failed(Failure::of(&error), &error.to_string()),
                };
                let mut e = Encoder::new();
                e.var(at);
                send(out, DATA, &[&head, &e.into_bytes(), &buffer[..got]])?;
                at += got as u64;
                left -= got as u64;
            }
            send(out, END, &[&head])
        }
        Request::Statfs { path: bytes } => {
            let found = path(&bytes)
                .map_err(|f| (f, String::new()))
                .and_then(|path| statfs(path).map_err(|e| (Failure::of(&e), e.to_string())));
            match found {
                Ok(space) => {
                    let mut e = Encoder::new();
                    space.put(&mut e);
                    send(out, SPACE, &[&head, &e.into_bytes()])
                }
                Err((failure, message)) => failed(failure, &message),
            }
        }
    }
}

/// Open a regular file for reading. Without `O_NONBLOCK` opening a FIFO would wait for a writer
/// and hold a worker forever; devices, sockets and pipes are refused, folders say so.
fn open_regular(path: &Path) -> io::Result<File> {
    let file = fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path)?;
    let kind = file.metadata()?.file_type();
    if kind.is_file() {
        Ok(file)
    } else if kind.is_dir() {
        Err(io::Error::from_raw_os_error(libc::EISDIR))
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidInput, "only regular files can be read"))
    }
}

/// The entry for `path`, following a final symlink when `follow` is set.
pub fn stat(path: &Path, follow: bool) -> io::Result<Entry> {
    let meta = if follow { fs::metadata(path)? } else { fs::symlink_metadata(path)? };
    let name = match path.file_name() {
        Some(name) => name.as_bytes().to_vec(),
        None => path.as_os_str().as_bytes().to_vec(),
    };
    Ok(entry(name, &meta, path))
}

fn entry(name: Vec<u8>, meta: &Metadata, path: &Path) -> Entry {
    let file_type = meta.file_type();
    let kind = if file_type.is_symlink() {
        Kind::Symlink
    } else if file_type.is_dir() {
        Kind::Dir
    } else if file_type.is_file() {
        Kind::File
    } else {
        // Devices, sockets and pipes are shown, never read.
        debug_assert!(file_type.is_block_device() || file_type.is_char_device() || file_type.is_fifo() || file_type.is_socket());
        Kind::Other
    };
    let link = if kind == Kind::Symlink {
        fs::read_link(path).map(|target| target.into_os_string().into_vec()).unwrap_or_default()
    } else {
        Vec::new()
    };
    Entry {
        name,
        kind,
        mode: meta.mode(),
        size: meta.size(),
        blocks: meta.blocks(),
        mtime: meta.mtime(),
        mtime_nsec: meta.mtime_nsec().clamp(0, 999_999_999) as u32,
        ctime: meta.ctime(),
        ino: meta.ino(),
        nlink: meta.nlink(),
        uid: meta.uid(),
        gid: meta.gid(),
        link,
    }
}

/// `statvfs` of the filesystem holding `path`.
#[allow(clippy::unnecessary_cast)] // the field types differ between Linux and macOS
pub fn statfs(path: &Path) -> io::Result<Space> {
    let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut buf: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-terminated path and a buffer of the right type.
    if unsafe { libc::statvfs(path.as_ptr(), &mut buf) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Space {
        block_size: buf.f_frsize as u64,
        blocks: buf.f_blocks as u64,
        free: buf.f_bfree as u64,
        available: buf.f_bavail as u64,
        files: buf.f_files as u64,
        files_free: buf.f_ffree as u64,
        name_max: buf.f_namemax as u64,
    })
}
