//! How a receiver lays files out on disk: `-S`/`--sparse` (sparse.cpp), `--preallocate` and
//! `--fsync`.
//!
//! New files can skip zero runs. When overwriting an existing inode, clear the data
//! already there by punching holes or writing the zeros. Completion sets the final length.

use std::fs::File;
use std::io;
use std::os::raw::c_int;
use std::os::unix::fs::FileExt;
use std::os::unix::io::AsRawFd;
use std::sync::atomic::Ordering;

const BLOCK: u64 = 4096;

/// The receiver's `--sparse`, for the write pool, which has no options.
pub fn set_enabled(on: bool) {
    crate::context::with(|context| context.sparse.store(on, Ordering::Relaxed));
}

pub fn enabled() -> bool {
    crate::context::with(|context| context.sparse.load(Ordering::Relaxed))
}

fn zero(bytes: &[u8]) -> bool {
    bytes.iter().all(|&byte| byte == 0)
}

/// Call `write` for each run of `bytes` that is not all zeros, split at `BLOCK` boundaries
/// of the file, so whole zero blocks stay holes. A zero run shorter than a block is skipped
/// too: the file is new, so those bytes are zeros already.
pub fn write_runs(bytes: &[u8], offset: u64, mut write: impl FnMut(&[u8], u64) -> io::Result<()>) -> io::Result<()> {
    visit_runs(bytes, offset, |run, at, hole| if hole { Ok(()) } else { write(run, at) })
}

fn visit_runs(bytes: &[u8], offset: u64, mut visit: impl FnMut(&[u8], u64, bool) -> io::Result<()>) -> io::Result<()> {
    let mut position = 0usize;
    while position < bytes.len() {
        let first = ((BLOCK - (offset + position as u64) % BLOCK) as usize).min(bytes.len() - position);
        let hole = zero(&bytes[position..position + first]);
        let mut end = position + first;
        while end < bytes.len() {
            let next = (bytes.len() - end).min(BLOCK as usize);
            if zero(&bytes[end..end + next]) != hole {
                break;
            }
            end += next;
        }
        visit(&bytes[position..end], offset + position as u64, hole)?;
        position = end;
    }
    Ok(())
}

/// Write `bytes` at `offset` of a new output: sparsely under `--sparse`.
pub fn write_at(file: &File, bytes: &[u8], offset: u64) -> io::Result<()> {
    if enabled() {
        write_runs(bytes, offset, |run, at| file.write_all_at(run, at))
    } else {
        file.write_all_at(bytes, offset)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Layout {
    Plain,
    SparseNew,
    SparseExisting,
}

impl Layout {
    pub(crate) fn write(
        self,
        fd: c_int,
        bytes: &[u8],
        offset: u64,
        mut write: impl FnMut(&[u8], u64) -> io::Result<()>,
    ) -> io::Result<()> {
        match self {
            Self::Plain => write(bytes, offset),
            Self::SparseNew => write_runs(bytes, offset, write),
            Self::SparseExisting => visit_runs(bytes, offset, |run, at, hole| {
                if !hole {
                    return write(run, at);
                }
                // Some filesystems only punch whole blocks. Clear the unaligned edges
                // explicitly, and use ordinary writes when the filesystem cannot punch.
                let leading = ((BLOCK - at % BLOCK) % BLOCK).min(run.len() as u64);
                let middle = (run.len() as u64 - leading) / BLOCK * BLOCK;
                if middle == 0 || !punch(fd, at + leading, middle) {
                    return write(run, at);
                }
                if leading > 0 {
                    write(&run[..leading as usize], at)?;
                }
                let tail = (leading + middle) as usize;
                if tail < run.len() {
                    write(&run[tail..], at + tail as u64)?;
                }
                Ok(())
            }),
        }
    }
}

#[cfg(target_os = "linux")]
fn punch(fd: c_int, offset: u64, length: u64) -> bool {
    extern "C" {
        fn fallocate(fd: c_int, mode: c_int, offset: i64, length: i64) -> c_int;
    }
    const FALLOC_FL_KEEP_SIZE: c_int = 1;
    const FALLOC_FL_PUNCH_HOLE: c_int = 2;
    // SAFETY: plain integer arguments on an open descriptor.
    unsafe { fallocate(fd, FALLOC_FL_PUNCH_HOLE | FALLOC_FL_KEEP_SIZE, offset as i64, length as i64) == 0 }
}

#[cfg(target_os = "macos")]
fn punch(fd: c_int, offset: u64, length: u64) -> bool {
    #[repr(C)]
    struct PunchHole {
        flags: u32,
        reserved: u32,
        offset: i64,
        length: i64,
    }
    extern "C" {
        fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
    }
    const F_PUNCHHOLE: c_int = 99;
    let hole = PunchHole { flags: 0, reserved: 0, offset: offset as i64, length: length as i64 };
    // SAFETY: F_PUNCHHOLE reads one fpunchhole_t, which lives through the call.
    unsafe { fcntl(fd, F_PUNCHHOLE, &hole as *const PunchHole) == 0 }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn punch(_fd: c_int, _offset: u64, _length: u64) -> bool {
    false
}

/// Where the next data at or after `offset` begins and where it ends, or `None` past the
/// last; without SEEK_DATA the whole rest of the file counts as data.
fn next_extent(fd: c_int, offset: u64, size: u64) -> Option<(u64, u64)> {
    extern "C" {
        fn lseek(fd: c_int, offset: i64, whence: c_int) -> i64;
    }
    #[cfg(target_os = "macos")]
    const SEEK_DATA: c_int = 4;
    #[cfg(target_os = "macos")]
    const SEEK_HOLE: c_int = 3;
    #[cfg(not(target_os = "macos"))]
    const SEEK_DATA: c_int = 3;
    #[cfg(not(target_os = "macos"))]
    const SEEK_HOLE: c_int = 4;
    // SAFETY: plain integer arguments on an open descriptor.
    let data = unsafe { lseek(fd, offset as i64, SEEK_DATA) };
    if data < 0 {
        return (io::Error::last_os_error().raw_os_error() != Some(6)).then_some((offset, size));
        // ENXIO: no more data
    }
    // SAFETY: as above.
    let hole = unsafe { lseek(fd, data, SEEK_HOLE) };
    let end = if hole <= data { size } else { (hole as u64).min(size) };
    Some((data as u64, end))
}

/// Punch out every whole zero block still allocated: zeros a delta copied from its basis,
/// or a resume prefix restored (`sparse_compact`). Bytes read as zero need no fallback when
/// the file system cannot punch, so that is not an error.
pub fn compact(file: &File) -> io::Result<()> {
    let size = file.metadata()?.len();
    let fd = file.as_raw_fd();
    let mut buffer = vec![0u8; 1 << 16];
    let mut offset = 0u64;
    while offset < size {
        let Some((start, end)) = next_extent(fd, offset, size) else { break };
        offset = start;
        while offset < end {
            let want = buffer.len().min((end - offset) as usize);
            let got = file.read_at(&mut buffer[..want], offset)?;
            if got == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "file shrank while being made sparse"));
            }
            let mut position = ((BLOCK - offset % BLOCK) % BLOCK) as usize;
            while position + BLOCK as usize <= got {
                if !zero(&buffer[position..position + BLOCK as usize]) {
                    position += BLOCK as usize;
                    continue;
                }
                let first = position;
                while position + BLOCK as usize <= got && zero(&buffer[position..position + BLOCK as usize]) {
                    position += BLOCK as usize;
                }
                punch(fd, offset + first as u64, (position - first) as u64);
            }
            offset += got as u64;
        }
    }
    Ok(())
}

/// `--preallocate`: reserve `size` bytes for a new output without changing its length, as
/// rsync's `do_fallocate` does. Best effort: a file system that cannot is written normally.
pub fn preallocate(file: &File, size: u64) {
    if size == 0 {
        return;
    }
    #[cfg(target_os = "linux")]
    {
        extern "C" {
            fn fallocate(fd: c_int, mode: c_int, offset: i64, length: i64) -> c_int;
        }
        const FALLOC_FL_KEEP_SIZE: c_int = 1;
        // SAFETY: plain integer arguments on an open descriptor.
        unsafe {
            fallocate(file.as_raw_fd(), FALLOC_FL_KEEP_SIZE, 0, size as i64);
        }
    }
    #[cfg(target_os = "macos")]
    {
        #[repr(C)]
        struct FStore {
            flags: u32,
            posmode: c_int,
            offset: i64,
            length: i64,
            bytesalloc: i64,
        }
        extern "C" {
            fn fcntl(fd: c_int, command: c_int, ...) -> c_int;
        }
        const F_PREALLOCATE: c_int = 42;
        const F_ALLOCATEALL: u32 = 4;
        const F_PEOFPOSMODE: c_int = 3;
        let mut store = FStore { flags: F_ALLOCATEALL, posmode: F_PEOFPOSMODE, offset: 0, length: size as i64, bytesalloc: 0 };
        // SAFETY: F_PREALLOCATE reads and updates one fstore_t, which lives through the call.
        unsafe {
            fcntl(file.as_raw_fd(), F_PREALLOCATE, &mut store as *mut FStore);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(bytes: &[u8], offset: u64) -> Vec<(u64, usize)> {
        let mut seen = Vec::new();
        write_runs(bytes, offset, |run, at| {
            seen.push((at, run.len()));
            Ok(())
        })
        .unwrap();
        seen
    }

    #[test]
    fn zero_blocks_are_skipped_and_data_is_written_once() {
        let mut bytes = vec![0u8; 5 * 4096];
        bytes[10] = 1;
        bytes[3 * 4096 + 5] = 2;
        // Block 0 has data; blocks 1-2 are holes; block 3 has data; block 4 is a hole.
        assert_eq!(runs(&bytes, 0), vec![(0, 4096), (3 * 4096, 4096)]);
        // Unaligned: the first piece runs to the next block boundary of the file.
        assert_eq!(runs(&bytes[..4096], 100), vec![(100, 3996)]);
        assert!(runs(&vec![0u8; 9000], 7).is_empty());
        assert_eq!(runs(b"abc", 4095), vec![(4095, 3)]);
    }

    #[test]
    fn compact_leaves_the_contents_and_frees_zero_blocks() {
        let dir = std::env::temp_dir().join(format!("xs-sparse-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("f");
        let mut bytes = vec![0u8; 64 * 4096];
        bytes[0] = 1;
        *bytes.last_mut().unwrap() = 2;
        std::fs::write(&path, &bytes).unwrap();
        let file = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
        compact(&file).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        use std::os::unix::fs::MetadataExt;
        // Not every file system punches holes (tmpfs and ext4 do); when it can, most of the
        // 256 KiB is gone.
        let blocks = std::fs::metadata(&path).unwrap().blocks();
        assert!(blocks <= 64 * 8, "{blocks}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
