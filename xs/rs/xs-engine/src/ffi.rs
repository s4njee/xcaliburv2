//! The few system calls the standard library does not expose: XXH3-64, one-shot zstd,
//! nanosecond timestamps on symlinks, and FIFO creation, for Linux and macOS.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use xs_wire::algorithms::{Checksum64, FileDigest};

#[repr(C)]
struct Timespec {
    tv_sec: i64,
    tv_nsec: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Xxh128 {
    low64: u64,
    high64: u64,
}

#[cfg(target_os = "linux")]
const AT_FDCWD: c_int = -100;
#[cfg(target_os = "linux")]
const AT_SYMLINK_NOFOLLOW: c_int = 0x100;
#[cfg(target_os = "linux")]
const UTIME_OMIT: i64 = (1 << 30) - 2;
#[cfg(target_os = "macos")]
const AT_FDCWD: c_int = -2;
#[cfg(target_os = "macos")]
const AT_SYMLINK_NOFOLLOW: c_int = 0x20;
#[cfg(target_os = "macos")]
const UTIME_OMIT: i64 = -2;
// Linux's values are the same on x86-64 and arm64; O_EXCL with O_CREAT never follows a symlink.
const O_WRONLY: c_int = 1;
#[cfg(target_os = "linux")]
const O_CREAT: c_int = 0o100;
#[cfg(target_os = "linux")]
const O_EXCL: c_int = 0o200;
#[cfg(target_os = "linux")]
const O_CLOEXEC: c_int = 0o2000000;
#[cfg(target_os = "linux")]
const RLIMIT_NOFILE: c_int = 7;
#[cfg(target_os = "macos")]
const O_CREAT: c_int = 0x200;
#[cfg(target_os = "macos")]
const O_EXCL: c_int = 0x800;
#[cfg(target_os = "macos")]
const O_CLOEXEC: c_int = 0x0100_0000;
#[cfg(target_os = "macos")]
const RLIMIT_NOFILE: c_int = 8;
#[cfg(target_os = "linux")]
type ModeT = u32;
#[cfg(target_os = "macos")]
type ModeT = u16;

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

const POLLIN: i16 = 1;
#[cfg(target_os = "linux")]
type NfdsT = std::ffi::c_ulong;
#[cfg(target_os = "macos")]
type NfdsT = std::ffi::c_uint;

#[repr(C)]
struct Rlimit {
    current: u64,
    maximum: u64,
}

#[repr(C)]
struct Passwd {
    pw_name: *mut c_char,
    pw_passwd: *mut c_char,
    pw_uid: u32,
    pw_gid: u32,
    pw_gecos: *mut c_char,
    pw_dir: *mut c_char,
    pw_shell: *mut c_char,
}

#[repr(C)]
struct Group {
    gr_name: *mut c_char,
    gr_passwd: *mut c_char,
    gr_gid: u32,
    gr_mem: *mut *mut c_char,
}

const NO_ID: u32 = u32::MAX;

extern "C" {
    fn getpwuid(uid: u32) -> *mut Passwd;
    fn getgrgid(gid: u32) -> *mut Group;
    fn getpwnam(name: *const c_char) -> *mut Passwd;
    fn getgrnam(name: *const c_char) -> *mut Group;
    fn geteuid() -> u32;
    fn getegid() -> u32;
    fn getgroups(size: c_int, list: *mut u32) -> c_int;
    fn chown(path: *const c_char, owner: u32, group: u32) -> c_int;
    fn lchown(path: *const c_char, owner: u32, group: u32) -> c_int;
    fn fchown(fd: c_int, owner: u32, group: u32) -> c_int;
    fn dup2(oldfd: c_int, newfd: c_int) -> c_int;
    fn pipe(fds: *mut c_int) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn poll(fds: *mut PollFd, count: NfdsT, timeout: c_int) -> c_int;
    fn openat(dirfd: c_int, pathname: *const c_char, flags: c_int, ...) -> c_int;
    fn renameat(olddirfd: c_int, oldpath: *const c_char, newdirfd: c_int, newpath: *const c_char) -> c_int;
    fn unlinkat(dirfd: c_int, pathname: *const c_char, flags: c_int) -> c_int;
    fn futimens(fd: c_int, times: *const Timespec) -> c_int;
    fn umask(mask: ModeT) -> ModeT;
    fn getrlimit(resource: c_int, limit: *mut Rlimit) -> c_int;
    fn setrlimit(resource: c_int, limit: *const Rlimit) -> c_int;
    fn XXH3_64bits(input: *const c_void, length: usize) -> u64;
    fn XXH3_64bits_withSeed(input: *const c_void, length: usize, seed: u64) -> u64;
    fn XXH3_createState() -> *mut c_void;
    fn XXH3_freeState(state: *mut c_void) -> c_int;
    fn XXH3_128bits_reset(state: *mut c_void) -> c_int;
    fn XXH3_128bits_reset_withSeed(state: *mut c_void, seed: u64) -> c_int;
    fn XXH3_128bits_update(state: *mut c_void, input: *const c_void, length: usize) -> c_int;
    fn XXH3_128bits_digest(state: *const c_void) -> Xxh128;
    fn ZSTD_compressBound(src_size: usize) -> usize;
    fn ZSTD_createCCtx() -> *mut c_void;
    fn ZSTD_freeCCtx(cctx: *mut c_void) -> usize;
    fn ZSTD_compressCCtx(
        cctx: *mut c_void,
        dst: *mut c_void,
        dst_capacity: usize,
        src: *const c_void,
        src_size: usize,
        level: c_int,
    ) -> usize;
    fn ZSTD_createDCtx() -> *mut c_void;
    fn ZSTD_freeDCtx(dctx: *mut c_void) -> usize;
    fn ZSTD_getFrameContentSize(src: *const c_void, src_size: usize) -> u64;
    fn ZSTD_findFrameCompressedSize(src: *const c_void, src_size: usize) -> usize;
    fn ZSTD_decompressDCtx(
        dctx: *mut c_void,
        dst: *mut c_void,
        dst_capacity: usize,
        src: *const c_void,
        compressed_size: usize,
    ) -> usize;
    fn ZSTD_isError(code: usize) -> u32;
    fn ZSTD_minCLevel() -> c_int;
    fn ZSTD_maxCLevel() -> c_int;
    fn utimensat(dirfd: c_int, pathname: *const c_char, times: *const Timespec, flags: c_int) -> c_int;
    fn mkfifo(pathname: *const c_char, mode: u32) -> c_int;
    fn mknod(pathname: *const c_char, mode: ModeT, dev: DevT) -> c_int;
    fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm;
    fn strftime(s: *mut c_char, max: usize, format: *const c_char, tm: *const Tm) -> usize;
    fn ioctl(fd: c_int, request: std::ffi::c_ulong, ...) -> c_int;
}

#[repr(C)]
#[derive(Default)]
struct Winsize {
    ws_row: u16,
    ws_col: u16,
    ws_xpixel: u16,
    ws_ypixel: u16,
}

#[cfg(target_os = "linux")]
const TIOCGWINSZ: std::ffi::c_ulong = 0x5413;
#[cfg(not(target_os = "linux"))]
const TIOCGWINSZ: std::ffi::c_ulong = 0x4008_7468;

/// The terminal on `fd`: (columns, rows), when it is one and reports a size.
pub fn terminal_size(fd: c_int) -> Option<(u16, u16)> {
    let mut size = Winsize::default();
    // SAFETY: TIOCGWINSZ writes one winsize into `size`, which outlives the call.
    let result = unsafe { ioctl(fd, TIOCGWINSZ, &mut size as *mut Winsize) };
    (result == 0 && size.ws_col > 0 && size.ws_row > 0).then_some((size.ws_col, size.ws_row))
}

#[repr(C)]
struct Tm {
    tm_sec: c_int,
    tm_min: c_int,
    tm_hour: c_int,
    tm_mday: c_int,
    tm_mon: c_int,
    tm_year: c_int,
    tm_wday: c_int,
    tm_yday: c_int,
    tm_isdst: c_int,
    tm_gmtoff: i64,
    tm_zone: *const c_char,
}

/// Hand everything written to the filesystem of `path` to its disk. Off Linux the kernel
/// only starts on it: a file that must be there is flushed by itself too.
pub fn sync_filesystem(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let root = std::fs::File::open(path)?;
        // SAFETY: a system call on a descriptor that is open for its length.
        if unsafe { libc::syncfs(root.as_raw_fd()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        // SAFETY: a system call without arguments.
        unsafe { libc::sync() };
    }
    Ok(())
}

/// The time that `[year, month, day, hour, minute, second]` is here, if there is such a one.
pub fn from_local([year, month, day, hour, minute, second]: [i32; 6]) -> Option<i64> {
    // SAFETY: zeroed is a valid tm, and mktime changes only it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    (tm.tm_year, tm.tm_mon, tm.tm_mday) = (year.checked_sub(1900)?, month - 1, day);
    (tm.tm_hour, tm.tm_min, tm.tm_sec, tm.tm_isdst) = (hour, minute, second, -1);
    let time = unsafe { libc::mktime(&mut tm) };
    // It makes 2 March of 30 February.
    let same = (tm.tm_mon, tm.tm_mday) == (month - 1, day) && hour < 24 && minute < 60 && second < 60;
    (same && time != -1).then_some(time)
}

/// A local date and time, with `struct tm`'s year (from 1900) and month (from 0).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fields {
    pub year: i32,
    pub month: i32,
    pub day: i32,
    pub hour: i32,
    pub minute: i32,
    pub second: i32,
}

/// Local time's fields at `seconds` since 1970 (all zero if it cannot be represented).
pub fn broken_down(seconds: i64) -> Fields {
    // SAFETY: zeroed is a valid tm.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call.
    if unsafe { libc::localtime_r(&seconds, &mut tm) }.is_null() {
        return Fields::default();
    }
    Fields { year: tm.tm_year, month: tm.tm_mon, day: tm.tm_mday, hour: tm.tm_hour, minute: tm.tm_min, second: tm.tm_sec }
}

/// Seconds since 1970 at a local date and time; fields past their range carry over.
pub fn seconds_at(fields: &Fields) -> Option<i64> {
    // SAFETY: zeroed is a valid tm, and mktime changes only it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    (tm.tm_year, tm.tm_mon, tm.tm_mday) = (fields.year, fields.month, fields.day);
    (tm.tm_hour, tm.tm_min, tm.tm_sec, tm.tm_isdst) = (fields.hour, fields.minute, fields.second, -1);
    let seconds = unsafe { libc::mktime(&mut tm) };
    (seconds != -1).then_some(seconds)
}

/// `render`'s `%t`: local time as `%Y/%m/%d %H:%M:%S`, or `?` when it is not representable.
pub fn local_time(seconds: i64) -> String {
    let mut tm = Tm {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: 0,
        tm_mon: 0,
        tm_year: 0,
        tm_wday: 0,
        tm_yday: 0,
        tm_isdst: 0,
        tm_gmtoff: 0,
        tm_zone: std::ptr::null(),
    };
    let format = CString::new("%Y/%m/%d %H:%M:%S").unwrap();
    let mut buffer = [0 as c_char; 64];
    // SAFETY: the seconds pointer, tm and format are valid for the call; `localtime_r`
    // copies into our storage and returns null when the value is out of range.
    unsafe {
        if localtime_r(&seconds, &mut tm).is_null() {
            return "?".into();
        }
        let n = strftime(buffer.as_mut_ptr(), buffer.len(), format.as_ptr(), &tm);
        if n == 0 {
            "?".into()
        } else {
            let bytes: Vec<u8> = buffer[..n].iter().map(|byte| byte.to_ne_bytes()[0]).collect();
            String::from_utf8_lossy(&bytes).into_owned()
        }
    }
}

#[cfg(target_os = "linux")]
extern "C" {
    fn sync_file_range(fd: c_int, offset: i64, nbytes: i64, flags: u32) -> c_int;
}

/// Start writing `len` bytes of `fd` from `offset` out to the device, without waiting
/// (`sync_file_range` with WRITE). Linux only; elsewhere nothing.
pub fn start_writeback(fd: c_int, offset: i64, len: i64) {
    #[cfg(target_os = "linux")]
    // SAFETY: a plain syscall on a descriptor the caller holds open.
    unsafe {
        sync_file_range(fd, offset, len, 2);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (fd, offset, len);
}

/// Write `len` bytes of `fd` from `offset` out to the device and wait for them
/// (`sync_file_range` with WAIT_BEFORE | WRITE | WAIT_AFTER), reporting a write error. It
/// flushes no metadata and no drive cache: an fsync, or the destination's final check,
/// still does that. Elsewhere it does nothing, and that final step does all of it.
pub fn sync_range(fd: c_int, offset: i64, len: i64) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    loop {
        // SAFETY: a plain syscall on a descriptor the caller holds open.
        if unsafe { sync_file_range(fd, offset, len, 1 | 2 | 4) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (fd, offset, len);
        Ok(())
    }
}

pub fn xxh3_64(bytes: &[u8]) -> u64 {
    // SAFETY: the pointer and length describe a live slice for the call.
    unsafe { XXH3_64bits(bytes.as_ptr().cast(), bytes.len()) }
}

pub fn checksum64(algorithm: Checksum64, bytes: &[u8], seed: u64) -> u64 {
    match algorithm {
        Checksum64::Xxh3 => xxh3_64_seeded(bytes, seed),
    }
}

fn xxh3_64_seeded(bytes: &[u8], seed: u64) -> u64 {
    if seed == 0 {
        return xxh3_64(bytes);
    }
    // SAFETY: the pointer and length describe a live slice for the call.
    unsafe { XXH3_64bits_withSeed(bytes.as_ptr().cast(), bytes.len(), seed) }
}

pub fn file_hasher(algorithm: FileDigest, seed: u64) -> io::Result<Xxh3_128> {
    match algorithm {
        FileDigest::Xxh3_128 => Xxh3_128::with_seed(seed),
    }
}

/// Incremental XXH3-128, the hash `hash_prefix_fd` computes over a resume prefix.
pub struct Xxh3_128 {
    state: *mut c_void,
}

impl Xxh3_128 {
    pub fn new() -> io::Result<Self> {
        Self::with_seed(0)
    }

    pub fn with_seed(seed: u64) -> io::Result<Self> {
        // SAFETY: createState allocates the opaque state; we free it on drop.
        let state = unsafe { XXH3_createState() };
        if state.is_null() {
            return Err(io::Error::other("cannot allocate an XXH3-128 state"));
        }
        let hash = Self { state };
        // SAFETY: the state came from createState and is live.
        let status = unsafe {
            if seed == 0 {
                XXH3_128bits_reset(hash.state)
            } else {
                XXH3_128bits_reset_withSeed(hash.state, seed)
            }
        };
        if status != 0 {
            return Err(io::Error::other("cannot reset an XXH3-128 state"));
        }
        Ok(hash)
    }

    pub fn update(&mut self, bytes: &[u8]) -> io::Result<()> {
        // SAFETY: the state is live and the slice describes readable bytes.
        let code = unsafe { XXH3_128bits_update(self.state, bytes.as_ptr().cast(), bytes.len()) };
        if code == 0 {
            Ok(())
        } else {
            Err(io::Error::other("XXH3-128 update failed"))
        }
    }

    pub fn digest(&self) -> [u64; 2] {
        // SAFETY: digest only reads the live state.
        let hash = unsafe { XXH3_128bits_digest(self.state) };
        [hash.low64, hash.high64]
    }
}

impl Drop for Xxh3_128 {
    fn drop(&mut self) {
        // SAFETY: the state was allocated by createState and has not been freed.
        unsafe { XXH3_freeState(self.state) };
    }
}

/// The levels this libzstd accepts, `ZSTD_minCLevel` to `ZSTD_maxCLevel`.
pub fn zstd_level_bounds() -> (i32, i32) {
    // SAFETY: both are constant queries with no arguments.
    unsafe { (ZSTD_minCLevel(), ZSTD_maxCLevel()) }
}

/// One compression and one decompression context per thread, made on first use and kept.
/// `ZSTD_compress` and `ZSTD_decompress` make and free a context on every call: several MiB
/// each time on a worker that compresses 1 MiB blocks, which is churn that glibc's per-thread
/// arenas keep as fragmentation.
struct Contexts {
    compress: *mut c_void,
    decompress: *mut c_void,
}

impl Drop for Contexts {
    fn drop(&mut self) {
        // SAFETY: each pointer is null or a context this thread made and nothing else holds.
        unsafe {
            if !self.compress.is_null() {
                ZSTD_freeCCtx(self.compress);
            }
            if !self.decompress.is_null() {
                ZSTD_freeDCtx(self.decompress);
            }
        }
    }
}

thread_local! {
    static CONTEXTS: std::cell::RefCell<Contexts> =
        const { std::cell::RefCell::new(Contexts { compress: std::ptr::null_mut(), decompress: std::ptr::null_mut() }) };
}

/// Compress into `dst` (with `capacity` bytes) on this thread's context.
///
/// # Safety
/// `dst` must have `capacity` writable bytes.
unsafe fn compress_with_context(dst: *mut c_void, capacity: usize, raw: &[u8], level: i32) -> io::Result<usize> {
    CONTEXTS.with(|contexts| {
        let mut contexts = contexts.borrow_mut();
        if contexts.compress.is_null() {
            // SAFETY: a plain constructor; null is checked below.
            contexts.compress = unsafe { ZSTD_createCCtx() };
            if contexts.compress.is_null() {
                return Err(io::Error::new(io::ErrorKind::OutOfMemory, "zstd context"));
            }
        }
        // SAFETY: the context is this thread's own; the caller vouches for `dst`.
        let n = unsafe { ZSTD_compressCCtx(contexts.compress, dst, capacity, raw.as_ptr().cast(), raw.len(), level) };
        // SAFETY: a pure query on the returned code.
        if unsafe { ZSTD_isError(n) } != 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "zstd compression failed"));
        }
        Ok(n)
    })
}

/// One zstd frame, whatever its size, as `ZSTD_compressCCtx` writes it for `level`.
pub fn zstd_compress_exact(raw: &[u8], level: i32) -> io::Result<Vec<u8>> {
    // SAFETY: the capacity is the library's own bound and `out` has that many bytes.
    unsafe {
        let bound = ZSTD_compressBound(raw.len());
        let mut out = vec![0u8; bound];
        let n = compress_with_context(out.as_mut_ptr().cast(), bound, raw, level)?;
        out.truncate(n);
        Ok(out)
    }
}

/// `raw` compressed as one zstd frame, appended to `out`; returns the compressed length.
pub fn zstd_compress_append(raw: &[u8], level: i32, out: &mut Vec<u8>) -> io::Result<usize> {
    // SAFETY: `out` has room for the library's bound past its length, and only the bytes the
    // library reports written are kept.
    unsafe {
        let bound = ZSTD_compressBound(raw.len());
        out.reserve(bound);
        let start = out.len();
        let n = compress_with_context(out.as_mut_ptr().add(start).cast(), bound, raw, level)?;
        out.set_len(start + n);
        Ok(n)
    }
}

pub fn zstd_decompress(src: &[u8], raw_len: usize) -> io::Result<Vec<u8>> {
    zstd_decompress_bounded(src, raw_len, 1 << 30)
}

/// RFC 8878 section 3.1.1.4.1. Call after libzstd validates the frame header.
fn zstd_window_size(src: &[u8], content_size: u64) -> io::Result<u64> {
    let flags = src.get(4).ok_or_else(|| crate::protocol::io_err("zstd frame header"))?;
    if flags & (1 << 5) != 0 {
        return Ok(content_size);
    }
    let descriptor = src.get(5).ok_or_else(|| crate::protocol::io_err("zstd window descriptor"))?;
    let base = 1u64 << (10 + (descriptor >> 3));
    Ok(base + (base / 8) * u64::from(descriptor & 7))
}

pub fn zstd_decompress_bounded(src: &[u8], raw_len: usize, limit: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    zstd_decompress_into(src, raw_len, limit, &mut out)?;
    Ok(out)
}

/// Decompress `src` into `out`, which is cleared first and grown only if it is too small. Its
/// spare capacity is written directly, so a reused buffer costs neither clearing nor new pages.
pub fn zstd_decompress_into(src: &[u8], raw_len: usize, limit: usize, out: &mut Vec<u8>) -> io::Result<()> {
    // The one-shot decoder uses the output for history. Check the declared window too,
    // since ZSTD_d_windowLogMax applies only to the streaming decoder.
    const MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
    // SAFETY: libzstd reads at most the supplied slice length.
    let size = unsafe { ZSTD_getFrameContentSize(src.as_ptr().cast(), src.len()) };
    if raw_len > limit || size == u64::MAX - 1 || (size != u64::MAX && size != raw_len as u64) || !src.starts_with(&MAGIC) {
        return crate::protocol::bad("protocol error: invalid zstd frame size");
    }
    if zstd_window_size(src, size)? > limit as u64 {
        return crate::protocol::bad("protocol error: oversized zstd window");
    }
    // SAFETY: the call reads the framing within the supplied slice.
    if unsafe { ZSTD_findFrameCompressedSize(src.as_ptr().cast(), src.len()) } != src.len() {
        return crate::protocol::bad("protocol error: expected one complete zstd frame");
    }
    out.clear();
    out.try_reserve_exact(raw_len).map_err(|error| io::Error::new(io::ErrorKind::OutOfMemory, error))?;
    let n = CONTEXTS.with(|contexts| {
        let mut contexts = contexts.borrow_mut();
        if contexts.decompress.is_null() {
            // SAFETY: a plain constructor; null is checked below.
            contexts.decompress = unsafe { ZSTD_createDCtx() };
        }
        if contexts.decompress.is_null() {
            return usize::MAX;
        }
        // SAFETY: `out` has room for `raw_len` bytes, which is the advertised size; zstd
        // writes at most that many.
        unsafe { ZSTD_decompressDCtx(contexts.decompress, out.as_mut_ptr().cast(), raw_len, src.as_ptr().cast(), src.len()) }
    });
    if n == raw_len && unsafe { ZSTD_isError(n) } == 0 {
        // SAFETY: zstd wrote all `raw_len` bytes.
        unsafe { out.set_len(raw_len) };
        Ok(())
    } else {
        crate::protocol::bad("protocol error: zstd frame did not decompress to its advertised size")
    }
}

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))
}

/// Set the modification time (and leave the access time alone), optionally without
/// following a final symlink, with nanoseconds.
pub fn set_mtime(path: &Path, sec: i64, nsec: i64, nofollow: bool) -> io::Result<()> {
    set_times(path, None, Some((sec, nsec)), nofollow)
}

fn timespecs(atime: Option<i64>, mtime: Option<(i64, i64)>) -> [Timespec; 2] {
    [
        match atime {
            Some(sec) => Timespec { tv_sec: sec, tv_nsec: 0 },
            None => Timespec { tv_sec: 0, tv_nsec: UTIME_OMIT },
        },
        match mtime {
            Some((sec, nsec)) => Timespec { tv_sec: sec, tv_nsec: nsec.clamp(0, 999_999_999) },
            None => Timespec { tv_sec: 0, tv_nsec: UTIME_OMIT },
        },
    ]
}

/// Set the access time (whole seconds, as `-U` sends it) and/or the modification time;
/// `None` leaves that one alone.
pub fn set_times(path: &Path, atime: Option<i64>, mtime: Option<(i64, i64)>, nofollow: bool) -> io::Result<()> {
    let path = c_path(path)?;
    let times = timespecs(atime, mtime);
    let flags = if nofollow { AT_SYMLINK_NOFOLLOW } else { 0 };
    // SAFETY: both pointers are valid for the duration of the call.
    let rc = unsafe { utimensat(AT_FDCWD, path.as_ptr(), times.as_ptr(), flags) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
type DevT = u64;
#[cfg(not(target_os = "linux"))]
type DevT = i32;

/// A device's number the same on every system, its major times 2^32 plus its minor: a `dev_t`
/// (`raw`) lays the two out differently on Linux and macOS.
#[allow(clippy::unnecessary_cast)] // major and minor are signed on macOS
pub fn device_number(raw: u64) -> u64 {
    let raw = raw as libc::dev_t;
    u64::from(libc::major(raw) as u32) << 32 | u64::from(libc::minor(raw) as u32)
}

/// This system's `dev_t` for a [`device_number`], with the bits it has no room for lost.
pub fn raw_device(number: u64) -> libc::dev_t {
    libc::makedev((number >> 32) as _, number as u32 as _)
}

/// A device node (`kind` is `T_CHR` or `T_BLK`) or socket at `path`, as rsync's
/// `do_mknod`. A socket is bound where mknod cannot make one (macOS); a device needs root.
pub fn make_node(path: &Path, kind: u8, mode: u32, rdev: u64) -> io::Result<()> {
    use crate::protocol::{T_BLK, T_CHR, T_SOCK};
    let format = match kind {
        T_CHR => 0o020000,
        T_BLK => 0o060000,
        T_SOCK => 0o140000,
        _ => return Err(io::Error::from(io::ErrorKind::InvalidInput)),
    };
    if kind == T_SOCK && !cfg!(target_os = "linux") {
        drop(std::os::unix::net::UnixListener::bind(path)?);
        return std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode & 0o7777));
    }
    let raw = raw_device(rdev);
    if kind != T_SOCK && device_number(raw as u64) != rdev {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let c = c_path(path)?;
    // SAFETY: the C string is NUL terminated and lives through the call.
    let rc = unsafe { mknod(c.as_ptr(), (format | (mode & 0o7777)) as ModeT, raw as DevT) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn make_fifo(path: &Path, mode: u32) -> io::Result<()> {
    let path = c_path(path)?;
    // SAFETY: the C string is NUL terminated and lives through the call.
    let rc = unsafe { mkfifo(path.as_ptr(), mode & 0o7777) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn name_ptr(ptr: *mut c_char) -> Option<Vec<u8>> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: libc returned a NUL-terminated string that lives until the next lookup.
    Some(unsafe { CStr::from_ptr(ptr) }.to_bytes().to_vec())
}

/// `getpwuid`: the name the sender puts in an `F_IDMAP` record.
pub fn user_name(id: u32) -> Option<Vec<u8>> {
    // SAFETY: getpwuid returns either null or a pointer to static passwd storage.
    let entry = unsafe { getpwuid(id) };
    if entry.is_null() {
        None
    } else {
        // SAFETY: the pointer is non-null and owned by libc.
        name_ptr(unsafe { (*entry).pw_name })
    }
}

/// `getgrgid`: the group name the sender puts in an `F_IDMAP` record.
pub fn group_name(id: u32) -> Option<Vec<u8>> {
    // SAFETY: getgrgid returns either null or a pointer to static group storage.
    let entry = unsafe { getgrgid(id) };
    if entry.is_null() {
        None
    } else {
        // SAFETY: the pointer is non-null and owned by libc.
        name_ptr(unsafe { (*entry).gr_name })
    }
}

/// `getpwnam`: the local id the receiver learns from a name.
pub fn user_id(name: &[u8]) -> Option<u32> {
    let name = CString::new(name).ok()?;
    // SAFETY: the name is NUL terminated and lives for the call; the result is static.
    let entry = unsafe { getpwnam(name.as_ptr()) };
    if entry.is_null() {
        None
    } else {
        // SAFETY: the pointer is non-null and owned by libc.
        Some(unsafe { (*entry).pw_uid })
    }
}

/// `getgrnam`: the local id the receiver learns from a name.
pub fn group_id(name: &[u8]) -> Option<u32> {
    let name = CString::new(name).ok()?;
    // SAFETY: the name is NUL terminated and lives for the call; the result is static.
    let entry = unsafe { getgrnam(name.as_ptr()) };
    if entry.is_null() {
        None
    } else {
        // SAFETY: the pointer is non-null and owned by libc.
        Some(unsafe { (*entry).gr_gid })
    }
}

/// This process's ids and groups, looked up once, as `init_ids` in fs.cpp.
struct Ids {
    uid: u32,
    gid: u32,
    groups: Vec<u32>,
}

fn ids() -> &'static Ids {
    static IDS: std::sync::OnceLock<Ids> = std::sync::OnceLock::new();
    IDS.get_or_init(|| {
        // SAFETY: geteuid, getegid and getgroups are simple process queries.
        unsafe {
            let mut groups = Vec::new();
            let count = getgroups(0, std::ptr::null_mut());
            if count > 0 {
                groups.resize(count as usize, 0);
                let got = getgroups(count, groups.as_mut_ptr());
                groups.truncate(got.max(0) as usize);
            }
            Ids { uid: geteuid(), gid: getegid(), groups }
        }
    })
}

/// This process's effective user and group ids.
pub fn current_ids() -> (u32, u32) {
    let ids = ids();
    (ids.uid, ids.gid)
}

/// Whether `fd` has something to read (or has closed) within `milliseconds`.
pub fn readable_within(fd: c_int, milliseconds: c_int) -> io::Result<bool> {
    let mut entry = PollFd { fd, events: POLLIN, revents: 0 };
    // SAFETY: one valid pollfd for the duration of the call.
    let count = unsafe { poll(&mut entry, 1, milliseconds) };
    if count < 0 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::Interrupted { Ok(false) } else { Err(error) };
    }
    Ok(count > 0)
}

/// What a receiver's input pipe is widened to: a 1 MiB DATA frame then arrives in one read
/// rather than sixteen (a 64 KiB pipe of 4 KiB pages), and the writer blocks less often.
/// Unprivileged processes may go up to `/proc/sys/fs/pipe-max-size`, 1 MiB by default.
pub const PIPE_SIZE: c_int = 1 << 20;

/// Widen `fd` to [`PIPE_SIZE`] if it is a pipe (Linux only). Failure changes nothing: a pipe
/// whose user is over `pipe-user-pages-soft`, or a socket, keeps the size it has.
pub fn widen_pipe(fd: c_int) {
    #[cfg(target_os = "linux")]
    {
        const F_SETPIPE_SZ: c_int = 1031;
        const F_GETPIPE_SZ: c_int = 1032;
        // SAFETY: fcntl on a descriptor this process owns; F_GETPIPE_SZ fails on anything
        // but a pipe and changes nothing.
        let size = unsafe { fcntl(fd, F_GETPIPE_SZ) };
        if size > 0 && size < PIPE_SIZE {
            // SAFETY: as above.
            unsafe { fcntl(fd, F_SETPIPE_SZ, PIPE_SIZE) };
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = fd;
}

/// Point `to` at what `from` refers to (dup2).
pub fn redirect(from: c_int, to: c_int) -> io::Result<()> {
    // SAFETY: dup2 only manipulates the descriptor table.
    if unsafe { dup2(from, to) } < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// A pipe, (read end, write end), both closed on exec until `inheritable` says otherwise.
pub fn make_pipe() -> io::Result<(std::fs::File, std::fs::File)> {
    use std::os::unix::io::FromRawFd;
    let mut fds = [0 as c_int; 2];
    // SAFETY: pipe writes two descriptors into the array it is given.
    if unsafe { pipe(fds.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both descriptors are new and owned by nothing else.
    let ends = unsafe { (std::fs::File::from_raw_fd(fds[0]), std::fs::File::from_raw_fd(fds[1])) };
    inheritable(fds[0], false)?;
    inheritable(fds[1], false)?;
    Ok(ends)
}

/// Whether a child started by exec keeps this descriptor (FD_CLOEXEC cleared) or not.
pub fn inheritable(fd: c_int, keep: bool) -> io::Result<()> {
    const F_SETFD: c_int = 2;
    const FD_CLOEXEC: c_int = 1;
    // SAFETY: fcntl(F_SETFD) only changes the descriptor's flags.
    if unsafe { fcntl(fd, F_SETFD, if keep { 0 } else { FD_CLOEXEC }) } < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub fn is_root() -> bool {
    ids().uid == 0
}

pub fn effective_uid() -> u32 {
    ids().uid
}

pub fn effective_gid() -> u32 {
    ids().gid
}

/// Whether this process may switch a file to `gid`, as `can_set_gid` in fs.cpp.
pub fn can_set_gid(gid: u32) -> bool {
    is_root() || in_group(gid)
}

pub fn in_group(gid: u32) -> bool {
    let ids = ids();
    gid == ids.gid || ids.groups.contains(&gid)
}

/// The process umask, read once. Reading it means setting it, so `main` calls this before
/// any thread starts.
pub fn current_umask() -> u32 {
    static UMASK: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *UMASK.get_or_init(|| {
        // Linux says it without changing it, which matters in a library caller's process: its
        // other threads may be creating files (XS-LIB).
        if let Some(mask) = std::fs::read_to_string("/proc/self/status").ok().and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("Umask:"))
                .and_then(|value| u32::from_str_radix(value.trim(), 8).ok())
        }) {
            return mask & 0o777;
        }
        // SAFETY: umask cannot fail; the old mask is put straight back.
        unsafe {
            let old = umask(0o077);
            umask(old);
            #[allow(clippy::useless_conversion)] // mode_t is u16 on macOS
            let old = u32::from(old);
            old & 0o777
        }
    })
}

/// Raise the open-file limit toward its hard limit and return the limit now in force,
/// so destination directories can stay open while their files are written.
pub fn raise_open_files() -> u64 {
    let mut limit = Rlimit { current: 0, maximum: 0 };
    // SAFETY: the struct is valid for writing.
    if unsafe { getrlimit(RLIMIT_NOFILE, &mut limit) } != 0 {
        return 256;
    }
    // macOS refuses a soft limit above kern.maxfilesperproc: halve until one is taken.
    let mut want = limit.maximum.min(1 << 20);
    while want > limit.current {
        let next = Rlimit { current: want, maximum: limit.maximum };
        // SAFETY: the struct is valid for reading.
        if unsafe { setrlimit(RLIMIT_NOFILE, &next) } == 0 {
            return want;
        }
        want /= 2;
    }
    limit.current
}

fn c_name(name: &[u8]) -> io::Result<CString> {
    CString::new(name).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "name contains NUL"))
}

/// Create `name` in the directory `dir` for writing; it must not exist (a symlink counts).
pub fn create_at(dir: &std::fs::File, name: &[u8], mode: u32) -> io::Result<std::fs::File> {
    use std::os::unix::io::{AsRawFd, FromRawFd};
    let name = c_name(name)?;
    // SAFETY: the name is NUL terminated; the mode goes through the variadic slot as an unsigned int.
    let fd = unsafe {
        openat(dir.as_raw_fd(), name.as_ptr(), O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, (mode & 0o7777) as std::ffi::c_uint)
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new descriptor that nothing else owns.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// Open an existing output relative to its directory without following a symlink.
pub fn open_output_at(dir: &std::fs::File, name: &[u8], read: bool) -> io::Result<std::fs::File> {
    use std::os::unix::io::{AsRawFd, FromRawFd};
    let name = c_name(name)?;
    let access = if read { libc::O_RDWR } else { libc::O_WRONLY };
    let flags = access | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
    // SAFETY: the NUL-terminated name and directory descriptor live through the call.
    let fd = unsafe { openat(dir.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new descriptor that nothing else owns.
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// Rename within one directory.
pub fn rename_at(dir: &std::fs::File, from: &[u8], to: &[u8]) -> io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let (from, to) = (c_name(from)?, c_name(to)?);
    // SAFETY: both names are NUL terminated and live through the call.
    if unsafe { renameat(dir.as_raw_fd(), from.as_ptr(), dir.as_raw_fd(), to.as_ptr()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Rename `from` to `to`, which must not exist.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let (old, new) = (c_path(from)?, c_path(to)?);
    // SAFETY: both paths are NUL terminated and live through the call.
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, old.as_ptr(), libc::AT_FDCWD, new.as_ptr(), libc::RENAME_NOREPLACE)
    };
    // SAFETY: as above.
    #[cfg(target_os = "macos")]
    let result = unsafe { libc::renamex_np(old.as_ptr(), new.as_ptr(), libc::RENAME_EXCL) };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if !matches!(error.raw_os_error(), Some(libc::ENOSYS | libc::EINVAL | libc::ENOTSUP)) {
        return Err(error);
    }
    // A filesystem without that call.
    let meta = std::fs::symlink_metadata(from)?;
    if to.symlink_metadata().is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    if meta.is_dir() {
        // Made meanwhile, only an empty folder would be replaced.
        return std::fs::rename(from, to);
    }
    std::fs::hard_link(from, to)?;
    std::fs::remove_file(from)
}

pub fn unlink_at(dir: &std::fs::File, name: &[u8]) -> io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let name = c_name(name)?;
    // SAFETY: the name is NUL terminated and lives through the call.
    if unsafe { unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Set an open file's access and/or modification time; `None` leaves that one alone.
pub fn set_file_times(file: &std::fs::File, atime: Option<i64>, mtime: Option<(i64, i64)>) -> io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let times = timespecs(atime, mtime);
    // SAFETY: the descriptor is live and the array holds two timespecs.
    if unsafe { futimens(file.as_raw_fd(), times.as_ptr()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Change the owner or group of an open file, leaving the other one alone.
pub fn fchown_fd(fd: c_int, uid: Option<u32>, gid: Option<u32>) -> io::Result<()> {
    // SAFETY: fd is a live descriptor; -1 (NO_ID) tells the kernel to leave that id alone.
    let rc = unsafe { fchown(fd, uid.unwrap_or(NO_ID), gid.unwrap_or(NO_ID)) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Change the owner or group of a path, optionally without following a symlink.
pub fn chown_path(path: &Path, uid: Option<u32>, gid: Option<u32>, nofollow: bool) -> io::Result<()> {
    let path = c_path(path)?;
    // SAFETY: the C string is NUL terminated and lives through the call.
    let rc = unsafe {
        let owner = uid.unwrap_or(NO_ID);
        let group = gid.unwrap_or(NO_ID);
        if nofollow {
            lchown(path.as_ptr(), owner, group)
        } else {
            chown(path.as_ptr(), owner, group)
        }
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Whether files here have a creation time that can be set.
pub const HAS_CRTIMES: bool = cfg!(target_os = "macos");

/// Whether files here have a Mac's flags (`chflags`).
pub const HAS_FILE_FLAGS: bool = cfg!(target_os = "macos");

/// The flags `--fileflags` keeps: a user's `nodump`, `uchg`, `uappnd`, `opaque` and `hidden`, and
/// root's `arch`, `schg`, `sappnd` and `sunlnk`. The others tell how the system keeps a file here
/// (compressed, not downloaded, protected), which is no property of a copy.
pub const KEPT_FILE_FLAGS: u32 = 0x0017_800f;

/// The flags of a file that `--fileflags` keeps; 0 where there are none.
#[cfg(target_os = "macos")]
pub fn file_flags(metadata: &std::fs::Metadata) -> u32 {
    std::os::macos::fs::MetadataExt::st_flags(metadata) & KEPT_FILE_FLAGS
}

#[cfg(not(target_os = "macos"))]
pub fn file_flags(_metadata: &std::fs::Metadata) -> u32 {
    0
}

/// Give `path` itself these of the flags that are kept, and leave its others.
#[cfg(target_os = "macos")]
pub fn set_file_flags(path: &Path, flags: u32) -> io::Result<()> {
    use std::os::macos::fs::MetadataExt;
    let others = std::fs::symlink_metadata(path)?.st_flags() & !KEPT_FILE_FLAGS;
    let name = c_path(path)?;
    // SAFETY: a NUL-terminated path.
    if unsafe { libc::lchflags(name.as_ptr(), others | flags & KEPT_FILE_FLAGS) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // Some file systems take flags they cannot keep, and say nothing.
    if file_flags(&std::fs::symlink_metadata(path)?) != flags & KEPT_FILE_FLAGS {
        return Err(io::Error::from_raw_os_error(libc::ENOTSUP));
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
pub fn set_file_flags(_path: &Path, _flags: u32) -> io::Result<()> {
    Err(io::Error::from_raw_os_error(libc::ENOTSUP))
}

/// When a file was made, to the second; 0 where that cannot be kept.
#[cfg(target_os = "macos")]
pub fn crtime(metadata: &std::fs::Metadata) -> i64 {
    std::os::macos::fs::MetadataExt::st_birthtime(metadata)
}

#[cfg(not(target_os = "macos"))]
pub fn crtime(_metadata: &std::fs::Metadata) -> i64 {
    0
}

/// Set when `path` itself was made.
#[cfg(target_os = "macos")]
pub fn set_crtime(path: &Path, seconds: i64) -> io::Result<()> {
    let path = c_path(path)?;
    // SAFETY: zeroed is a valid value, and every pointer lasts for the call.
    let rc = unsafe {
        let mut wanted: libc::attrlist = std::mem::zeroed();
        wanted.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        wanted.commonattr = libc::ATTR_CMN_CRTIME;
        let mut time = libc::timespec { tv_sec: seconds, tv_nsec: 0 };
        libc::setattrlist(
            path.as_ptr(),
            (&mut wanted as *mut libc::attrlist).cast(),
            (&mut time as *mut libc::timespec).cast(),
            std::mem::size_of::<libc::timespec>(),
            libc::FSOPT_NOFOLLOW,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(target_os = "macos"))]
pub fn set_crtime(_path: &Path, _seconds: i64) -> io::Result<()> {
    Err(io::Error::from_raw_os_error(libc::ENOTSUP))
}

/// Whether a symlink has permissions of its own that can be changed.
pub const LINK_MODES: bool = cfg!(target_os = "macos");

/// Set a symlink's own permissions.
pub fn set_link_mode(path: &Path, mode: u32) -> io::Result<()> {
    let path = c_path(path)?;
    // SAFETY: a NUL-terminated path.
    if unsafe { libc::fchmodat(libc::AT_FDCWD, path.as_ptr(), mode as libc::mode_t, libc::AT_SYMLINK_NOFOLLOW) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_number_is_the_same_on_every_system() {
        // Major 8, minor 17, as Linux and macOS each write it.
        let raw = if cfg!(target_os = "linux") { 0x811 } else { 0x0800_0011 };
        assert_eq!(device_number(raw), 8 << 32 | 17);
        assert_eq!(raw_device(8 << 32 | 17) as u64, raw);
        // One this system has no number for is refused, not made as another device.
        let too_large = u64::from(u32::MAX) << 32 | 1;
        if device_number(raw_device(too_large) as u64) != too_large {
            let error = make_node(Path::new("/nonexistent/node"), crate::protocol::T_CHR, 0o600, too_large).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(libc::EINVAL));
        }
    }

    #[test]
    fn the_zstd_frame_is_the_one_the_cpp_reference_writes() {
        // Hex from ZSTD_compressCCtx on the parent's libzstd, level 3, for this input.
        let raw = b"xs zstd compressor test\n".repeat(20);
        let expected = [
            0x28, 0xb5, 0x2f, 0xfd, 0x60, 0xe0, 0x00, 0xfd, 0x00, 0x00, 0xc0, 0x78, 0x73, 0x20, 0x7a, 0x73, 0x74, 0x64, 0x20,
            0x63, 0x6f, 0x6d, 0x70, 0x72, 0x65, 0x73, 0x73, 0x6f, 0x72, 0x20, 0x74, 0x65, 0x73, 0x74, 0x0a, 0x01, 0x00, 0x14,
            0xaf, 0x3a, 0xc7,
        ];
        assert_eq!(zstd_compress_exact(&raw, 3).unwrap(), expected);
        assert_eq!(zstd_decompress(&expected, raw.len()).unwrap(), raw);
    }

    #[test]
    fn zstd_window_uses_the_segment_size_or_the_window_descriptor() {
        assert_eq!(zstd_window_size(&[0, 0, 0, 0, 1 << 5], 13).unwrap(), 13);
        assert_eq!(zstd_window_size(&[0, 0, 0, 0, 0, 4], 13).unwrap(), 1536);
        assert!(zstd_window_size(&[0, 0, 0, 0, 0], 13).is_err());
    }

    #[test]
    fn a_small_frame_with_an_explicit_window_obeys_the_window_limit() {
        let raw = b"test zstd window".repeat(4);
        let mut encoded = zstd_compress_exact(&raw, 3).unwrap();
        assert_eq!(encoded[4..6], [1 << 5, raw.len() as u8]);
        // Use the smallest explicit window (1 KiB) and omit the optional content size.
        encoded[4..6].copy_from_slice(&[0, 0]);
        assert_eq!(zstd_decompress_bounded(&encoded, raw.len(), 1024).unwrap(), raw);
        let error = zstd_decompress_bounded(&encoded, raw.len(), 1023).unwrap_err();
        assert_eq!(error.to_string(), "protocol error: oversized zstd window");
    }

    #[test]
    fn decompressing_into_a_used_buffer_leaves_only_the_frame() {
        let raw = b"reused buffer ".repeat(1000);
        let encoded = zstd_compress_exact(&raw, 3).unwrap();
        // Longer and shorter than the result, with stale bytes in both.
        for mut out in [vec![0xAA; 20_000], vec![0x55; 10]] {
            zstd_decompress_into(&encoded, raw.len(), 1 << 20, &mut out).unwrap();
            assert_eq!(out, raw);
        }
        assert!(zstd_decompress_into(&encoded, raw.len() + 1, 1 << 20, &mut Vec::new()).is_err());
    }

    #[test]
    fn the_resume_hash_is_xxh3_128_as_the_cpp_computes_it() {
        let mut hash = Xxh3_128::new().unwrap();
        assert_eq!(hash.digest(), [0x6001_c324_468d_497f, 0x99aa_06d3_0147_98d8]);
        hash.update(b"a").unwrap();
        hash.update(b"bc").unwrap();
        assert_eq!(hash.digest(), [0x78af_5f94_892f_3950, 0x06b0_5ab6_733a_6185]);
    }

    #[test]
    fn the_level_bounds_come_from_the_library() {
        let (minimum, maximum) = zstd_level_bounds();
        assert!(minimum <= -5 && maximum >= 22);
    }
}

/// One entry of a macOS bulk directory listing (`list_dir_fd`, fs.cpp). `complete` is false
/// when an attribute the receiver needs did not come back; such an entry is stat'ed instead.
#[cfg(target_os = "macos")]
pub struct BulkEntry {
    pub name: Vec<u8>,
    /// `st_mode`: the type bits from the object type, and the permission bits.
    pub mode: u32,
    pub size: u64,
    pub mtime: i64,
    pub mtime_nsec: i64,
    pub uid: u32,
    pub gid: u32,
    pub dev: u64,
    pub ino: u64,
    pub ctime: i64,
    pub ctime_nsec: i64,
    pub atime: i64,
    pub crtime: i64,
    /// Those that `--fileflags` keeps.
    pub flags: u32,
    /// Files only: directories do not report a link count.
    pub nlink: Option<u64>,
    pub complete: bool,
}

#[cfg(target_os = "macos")]
mod bulk {
    use super::*;

    #[repr(C)]
    struct AttrList {
        bitmapcount: u16,
        reserved: u16,
        commonattr: u32,
        volattr: u32,
        dirattr: u32,
        fileattr: u32,
        forkattr: u32,
    }

    extern "C" {
        fn getattrlistbulk(dirfd: c_int, attrs: *mut AttrList, buffer: *mut c_void, size: usize, options: u64) -> c_int;
    }

    // sys/attr.h; vtype from sys/vnode.h.
    const ATTR_BIT_MAP_COUNT: u16 = 5;
    const ATTR_CMN_NAME: u32 = 0x0000_0001;
    const ATTR_CMN_DEVID: u32 = 0x0000_0002;
    const ATTR_CMN_OBJTYPE: u32 = 0x0000_0008;
    const ATTR_CMN_CRTIME: u32 = 0x0000_0200;
    const ATTR_CMN_MODTIME: u32 = 0x0000_0400;
    const ATTR_CMN_CHGTIME: u32 = 0x0000_0800;
    const ATTR_CMN_ACCTIME: u32 = 0x0000_1000;
    const ATTR_CMN_OWNERID: u32 = 0x0000_8000;
    const ATTR_CMN_GRPID: u32 = 0x0001_0000;
    const ATTR_CMN_ACCESSMASK: u32 = 0x0002_0000;
    const ATTR_CMN_FLAGS: u32 = 0x0004_0000;
    const ATTR_CMN_FILEID: u32 = 0x0200_0000;
    const ATTR_CMN_ERROR: u32 = 0x2000_0000;
    const ATTR_CMN_RETURNED_ATTRS: u32 = 0x8000_0000;
    const ATTR_FILE_LINKCOUNT: u32 = 0x0000_0001;
    const ATTR_FILE_DATALENGTH: u32 = 0x0000_0200;
    const VREG: u32 = 1;
    const VDIR: u32 = 2;
    const VBLK: u32 = 3;
    const VCHR: u32 = 4;
    const VLNK: u32 = 5;
    const VSOCK: u32 = 6;
    const VFIFO: u32 = 7;
    const EINTR: i32 = 4;
    const EINVAL: i32 = 22;
    const ENOTSUP: i32 = 45;

    fn u32_at(buffer: &[u8], at: usize) -> u32 {
        u32::from_ne_bytes(buffer[at..at + 4].try_into().unwrap())
    }

    fn u64_at(buffer: &[u8], at: usize) -> u64 {
        u64::from_ne_bytes(buffer[at..at + 8].try_into().unwrap())
    }

    /// List `dir` with getattrlistbulk into a 128 KiB buffer, several hundred entries a call.
    /// `Ok(false)`: the file system does not support it, and nothing was listed.
    pub fn list(dir: &std::fs::File, out: &mut Vec<BulkEntry>) -> io::Result<bool> {
        use std::os::unix::io::AsRawFd;
        thread_local! {
            static BUFFER: std::cell::RefCell<Vec<u8>> = std::cell::RefCell::new(vec![0u8; 128 * 1024]);
        }
        let want = ATTR_CMN_OBJTYPE
            | ATTR_CMN_MODTIME
            | ATTR_CMN_OWNERID
            | ATTR_CMN_GRPID
            | ATTR_CMN_ACCESSMASK
            | ATTR_CMN_FLAGS
            | ATTR_CMN_DEVID
            | ATTR_CMN_FILEID;
        let mut attrs = AttrList {
            bitmapcount: ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: ATTR_CMN_RETURNED_ATTRS
                | ATTR_CMN_ERROR
                | ATTR_CMN_NAME
                | want
                | ATTR_CMN_CRTIME
                | ATTR_CMN_CHGTIME
                | ATTR_CMN_ACCTIME,
            volattr: 0,
            dirattr: 0,
            fileattr: ATTR_FILE_LINKCOUNT | ATTR_FILE_DATALENGTH,
            forkattr: 0,
        };
        let first = out.len();
        BUFFER.with(|buffer| {
            let mut buffer = buffer.borrow_mut();
            loop {
                // SAFETY: the descriptor is live, and the buffer is valid for its whole length.
                let count = unsafe { getattrlistbulk(dir.as_raw_fd(), &mut attrs, buffer.as_mut_ptr().cast(), buffer.len(), 0) };
                if count < 0 {
                    let error = io::Error::last_os_error();
                    match error.raw_os_error() {
                        Some(EINTR) => continue,
                        Some(ENOTSUP) | Some(EINVAL) if out.len() == first => return Ok(false),
                        _ => return Err(error),
                    }
                }
                if count == 0 {
                    return Ok(true);
                }
                let mut at = 0usize;
                for _ in 0..count {
                    let length = u32_at(&buffer, at) as usize;
                    let mut field = at + 4;
                    let common = u32_at(&buffer, field);
                    let file = u32_at(&buffer, field + 12);
                    field += 20;
                    let mut failed = 0;
                    if common & ATTR_CMN_ERROR != 0 {
                        failed = u32_at(&buffer, field);
                        field += 4;
                    }
                    let mut name: Option<Vec<u8>> = None;
                    if common & ATTR_CMN_NAME != 0 {
                        let offset = u32_at(&buffer, field) as i32;
                        let size = u32_at(&buffer, field + 4) as usize;
                        let start = (field as isize + offset as isize) as usize;
                        name = Some(buffer[start..start + size.saturating_sub(1)].to_vec());
                        field += 8;
                    }
                    let mut entry = BulkEntry {
                        name: Vec::new(),
                        mode: 0,
                        size: 0,
                        mtime: 0,
                        mtime_nsec: 0,
                        uid: 0,
                        gid: 0,
                        dev: 0,
                        ino: 0,
                        ctime: 0,
                        ctime_nsec: 0,
                        atime: 0,
                        crtime: 0,
                        flags: 0,
                        nlink: None,
                        complete: false,
                    };
                    let mut kind = 0;
                    if common & ATTR_CMN_DEVID != 0 {
                        entry.dev = u64::from(u32_at(&buffer, field));
                        field += 4;
                    }
                    if common & ATTR_CMN_OBJTYPE != 0 {
                        kind = u32_at(&buffer, field);
                        field += 4;
                    }
                    if common & ATTR_CMN_CRTIME != 0 {
                        entry.crtime = u64_at(&buffer, field) as i64;
                        field += 16;
                    }
                    if common & ATTR_CMN_MODTIME != 0 {
                        entry.mtime = u64_at(&buffer, field) as i64;
                        entry.mtime_nsec = u64_at(&buffer, field + 8) as i64;
                        field += 16;
                    }
                    if common & ATTR_CMN_CHGTIME != 0 {
                        entry.ctime = u64_at(&buffer, field) as i64;
                        entry.ctime_nsec = u64_at(&buffer, field + 8) as i64;
                        field += 16;
                    }
                    if common & ATTR_CMN_ACCTIME != 0 {
                        entry.atime = u64_at(&buffer, field) as i64;
                        field += 16;
                    }
                    if common & ATTR_CMN_OWNERID != 0 {
                        entry.uid = u32_at(&buffer, field);
                        field += 4;
                    }
                    if common & ATTR_CMN_GRPID != 0 {
                        entry.gid = u32_at(&buffer, field);
                        field += 4;
                    }
                    if common & ATTR_CMN_ACCESSMASK != 0 {
                        entry.mode = u32_at(&buffer, field) & 0o7777;
                        field += 4;
                    }
                    if common & ATTR_CMN_FLAGS != 0 {
                        entry.flags = u32_at(&buffer, field) & super::KEPT_FILE_FLAGS;
                        field += 4;
                    }
                    if common & ATTR_CMN_FILEID != 0 {
                        entry.ino = u64_at(&buffer, field);
                        field += 8;
                    }
                    if file & ATTR_FILE_LINKCOUNT != 0 {
                        entry.nlink = Some(u64::from(u32_at(&buffer, field)));
                        field += 4;
                    }
                    if file & ATTR_FILE_DATALENGTH != 0 {
                        entry.size = u64_at(&buffer, field);
                    }
                    at += length;
                    let Some(name) = name else { continue };
                    let type_bits = match kind {
                        VREG => 0o100000,
                        VDIR => 0o040000,
                        VLNK => 0o120000,
                        VFIFO => 0o010000,
                        VSOCK => 0o140000,
                        VCHR => 0o020000,
                        VBLK => 0o060000,
                        _ => 0,
                    };
                    entry.mode |= type_bits;
                    if kind != VREG {
                        entry.size = 0;
                    }
                    entry.complete = failed == 0
                        && common & want == want
                        && type_bits != 0
                        && (kind != VREG || file & ATTR_FILE_DATALENGTH != 0);
                    entry.name = name;
                    out.push(entry);
                }
            }
        })
    }
}

#[cfg(target_os = "macos")]
pub use bulk::list as list_bulk;
