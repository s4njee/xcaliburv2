//! Worker budget and the two small pools the transfer engine needs.
//!
//! `-j/--jobs` is the same integer HELLO option as the C++ engine's: zero means
//! the default budget, an explicit value above one also permits splitting one
//! large file into ranges (`fs.cpp:parallel_file_ranges`). The sender reads
//! ranges in parallel and the receiver writes them in parallel; a single file
//! stays serial unless the caller asked for `-jN` with N > 1, as the C++ does.

use std::fs::File;
use std::io;
use std::os::raw::{c_int, c_void};
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::ops::Range;
use std::collections::VecDeque;
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;

use crate::transfer::ReceivedData;

/// The port's default worker budget when `-j` was not given.
pub const DEFAULT_JOBS: usize = 4;
/// A sender's default workers when `-j` was not given: more than the CPU budget, because a sender
/// mostly waits on opening and reading files. Eight readers read many small files 3-4x faster than
/// one on both Raspberry Pis in the compression study, and sixteen no faster than eight.
pub const DEFAULT_SENDER_JOBS: usize = 8;
/// `MAX_WORKERS` in `src/progress.h`.
pub const MAX_WORKERS: usize = 64;
/// The C++ sender uses this range size for remote transfers (`remote.cpp:1562`).
pub const RANGE_SPAN: u64 = 4 << 20;
/// A file this size or larger may be split across ranges (`fs.cpp:1765`).
pub const RANGE_MIN: u64 = 32 << 20;

/// The sending side's workers: `-j` when given, else `DEFAULT_SENDER_JOBS`.
pub fn sender_jobs(jobs: i64) -> usize {
    if jobs > 0 {
        (jobs as usize).min(MAX_WORKERS)
    } else {
        DEFAULT_SENDER_JOBS
    }
}

pub fn effective_jobs(jobs: i64) -> usize {
    if jobs > 0 {
        (jobs as usize).min(MAX_WORKERS)
    } else {
        DEFAULT_JOBS
    }
}

/// Whether an explicit `-jN` asks for range splitting. The C++ checks the raw
/// `g_opt.jobs <= 1`, so the default (zero) remains file-serial for one file.
pub fn explicit_ranges(jobs: i64) -> bool {
    jobs > 1
}

extern "C" {
    fn pread(fd: c_int, buffer: *mut c_void, count: usize, offset: i64) -> isize;
    fn pwrite(fd: c_int, buffer: *const c_void, count: usize, offset: i64) -> isize;
}

const EINTR: i32 = 4;

fn read_at(file: &File, offset: u64, want: usize) -> io::Result<Vec<u8>> {
    let mut buffer = crate::buffers::take(want);
    buffer.resize(want, 0);
    let mut done = 0usize;
    while done < want {
        let count = unsafe {
            pread(
                file.as_raw_fd(),
                buffer[done..].as_mut_ptr().cast(),
                want - done,
                (offset + done as u64) as i64,
            )
        };
        if count < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(EINTR) {
                continue;
            }
            return Err(error);
        }
        if count == 0 {
            break;
        }
        done += count as usize;
    }
    buffer.truncate(done);
    Ok(buffer)
}

/// Read `total` bytes from `path` in `span`-sized ranges using up to `jobs`
/// workers, passing each completed range to `emit` on the calling thread.
/// Returns false if any range came up short; the emitted ranges are padded so
/// the peer sees a complete, well-formed attempt and the END marks failure.
///
/// At most two ranges per worker wait for `emit`. Reading usually outruns
/// compressing and sending, and with no bound a whole file came to sit in
/// memory: on csearchv3 to the Mac, a few files of 50-113 MiB read at once
/// took the sender from about 110 MiB to 344-431.
pub fn read_ranges<F>(path: &Path, total: u64, jobs: usize, span: u64, mut emit: F) -> io::Result<bool>
where
    F: FnMut(u64, Vec<u8>) -> io::Result<()>,
{
    if total == 0 {
        return Ok(true);
    }
    let ranges = total.div_ceil(span) as usize;
    let workers = jobs.clamp(1, ranges.max(1));
    let next = AtomicUsize::new(0);
    let (tx, rx) = sync_channel::<(u64, Vec<u8>, bool)>(workers * 2);
    std::thread::scope(|scope| -> io::Result<bool> {
        // Owned here, so an early return drops it before the scope joins the
        // workers: one blocked on a full queue then fails its send and stops.
        let rx = rx;
        for _ in 0..workers {
            let tx = tx.clone();
            let next = &next;
            crate::context::spawn_scoped(scope, move || {
                let file = crate::scan::open_source(path);
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= ranges {
                        break;
                    }
                    let offset = index as u64 * span;
                    let want = (total - offset).min(span) as usize;
                    let (mut bytes, complete) = match file.as_ref() {
                        Ok(file) => match read_at(file, offset, want) {
                            Ok(bytes) => {
                                let complete = bytes.len() == want;
                                (bytes, complete)
                            }
                            Err(_) => (Vec::new(), false),
                        },
                        Err(_) => (Vec::new(), false),
                    };
                    bytes.resize(want, 0);
                    if tx.send((offset, bytes, complete)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        let mut complete = true;
        for _ in 0..ranges {
            let (offset, bytes, ok) = rx.recv().map_err(|_| io::Error::other("a range worker stopped"))?;
            complete &= ok;
            emit(offset, bytes)?;
        }
        Ok(complete)
    })
}

pub struct WriteJob {
    fd: c_int,
    /// A DATA frame's records, and where in them this write's bytes are.
    records: Arc<ReceivedData>,
    bytes: Range<usize>,
    offset: i64,
    key: (u32, u32, u32),
    end: i64,
    layout: crate::sparse::Layout,
}

pub struct WriteDone {
    pub key: (u32, u32, u32),
    pub start: i64,
    pub end: i64,
    pub result: io::Result<()>,
}

fn write_all_at(fd: c_int, bytes: &[u8], offset: i64) -> io::Result<()> {
    let mut done = 0usize;
    while done < bytes.len() {
        let count = unsafe {
            pwrite(fd, bytes[done..].as_ptr().cast(), bytes.len() - done, offset + done as i64)
        };
        if count < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(EINTR) {
                continue;
            }
            return Err(error);
        }
        if count == 0 {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "pwrite wrote nothing"));
        }
        done += count as usize;
    }
    Ok(())
}

/// Range writes queued per writer before `submit` waits. Each holds a reference to its
/// DATA frame (up to 1 MiB), so this bounds the receiver's memory when the destination
/// is slower than the link, and keeps progress, which counts completed writes, close to
/// what is on disk.
const QUEUED_WRITES: usize = 8;

/// With `sync`, how many bytes one writer leaves in flight to the device before it waits
/// for the oldest: enough to keep a USB SSD busy, and a bound on how far the device is
/// behind what this writer has written (none of it is counted as done until it lands).
const SYNC_WINDOW: i64 = 8 << 20;

/// A range written with `sync` whose writeback has started: done once it is on the device.
struct InFlight {
    done: WriteDone,
    fd: c_int,
    offset: i64,
    len: i64,
}

fn land(done_tx: &Sender<WriteDone>, flight: InFlight) {
    let mut done = flight.done;
    if done.result.is_ok() {
        done.result = crate::ffi::sync_range(flight.fd, flight.offset, flight.len);
    }
    let _ = done_tx.send(done);
}

/// A pool of receiving writers. Files are only published after every queued
/// write has completed, so the event loop can keep parsing DATA frames while
/// several ranges of one file are written at once.
pub struct WritePool {
    jobs: Vec<SyncSender<WriteJob>>,
    done: Receiver<WriteDone>,
    workers: Vec<JoinHandle<()>>,
    next: usize,
}

impl WritePool {
    /// `sync`: write each range out to the device before reporting it done (`--fsync`, or a
    /// removable destination), so progress counts bytes on the device rather than in the
    /// page cache, and a write error is seen. Writeback of each range starts as soon as it
    /// is written; the writer waits for the oldest only past `SYNC_WINDOW` in flight, or
    /// when it has nothing else to do, so the device always has work queued.
    pub fn new(count: usize, sync: bool) -> Self {
        let count = count.clamp(1, MAX_WORKERS);
        // Unbounded: a writer must never wait to report, since `submit` may be waiting on it.
        let (done_tx, done) = channel();
        let mut jobs = Vec::with_capacity(count);
        let mut workers = Vec::with_capacity(count);
        for _ in 0..count {
            let (tx, rx) = sync_channel::<WriteJob>(QUEUED_WRITES);
            jobs.push(tx);
            let done_tx = done_tx.clone();
            workers.push(crate::context::spawn(move || {
                let mut flight = VecDeque::new();
                let mut in_flight = 0i64;
                loop {
                    let job = if flight.is_empty() {
                        match rx.recv() {
                            Ok(job) => job,
                            Err(_) => break,
                        }
                    } else {
                        match rx.try_recv() {
                            Ok(job) => job,
                            Err(empty_or_closed) => {
                                // Nothing queued: land what is in flight, so its file can be
                                // published and its bytes counted.
                                flight.drain(..).for_each(|f| land(&done_tx, f));
                                in_flight = 0;
                                if empty_or_closed == TryRecvError::Disconnected {
                                    break;
                                }
                                continue;
                            }
                        }
                    };
                    let bytes = &job.records[job.bytes.clone()];
                    let writing = crate::transfer::Writing::start();
                    let result = job.layout.write(job.fd, bytes, job.offset as u64, |run, at| write_all_at(job.fd, run, at as i64));
                    drop(writing);
                    let done = WriteDone { key: job.key, start: job.offset, end: job.end, result };
                    if !sync || done.result.is_err() {
                        let _ = done_tx.send(done);
                        continue;
                    }
                    let len = bytes.len() as i64;
                    crate::ffi::start_writeback(job.fd, job.offset, len);
                    flight.push_back(InFlight { done, fd: job.fd, offset: job.offset, len });
                    in_flight += len;
                    while in_flight > SYNC_WINDOW {
                        let oldest = flight.pop_front().unwrap();
                        in_flight -= oldest.len;
                        land(&done_tx, oldest);
                    }
                }
            }));
        }
        Self { jobs, done, workers, next: 0 }
    }

    /// Queue one range write. Waits while that writer already has `QUEUED_WRITES` queued,
    /// which holds back the DATA frames behind it, and so the sender.
    pub(crate) fn submit(
        &mut self, fd: c_int, records: Arc<ReceivedData>, bytes: Range<usize>, range: Range<i64>, key: (u32, u32, u32),
        layout: crate::sparse::Layout,
    ) {
        let index = self.next % self.jobs.len();
        self.next = self.next.wrapping_add(1);
        let _ = self.jobs[index].send(WriteJob { fd, records, bytes, offset: range.start, key, end: range.end, layout });
    }

    pub fn try_done(&self) -> Option<WriteDone> {
        self.done.try_recv().ok()
    }

    pub fn recv_done(&self) -> Option<WriteDone> {
        self.done.recv().ok()
    }
}

impl Drop for WritePool {
    fn drop(&mut self) {
        self.jobs.clear();
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(tag: &str, len: usize) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("xs-ranges-{tag}-{}", std::process::id()));
        let bytes: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        path
    }

    #[test]
    fn every_range_arrives_once_with_its_bytes() {
        let len = 37 * 4096 + 123;
        let path = temp_file("all", len);
        let mut seen = vec![false; len.div_ceil(4096)];
        let complete = read_ranges(&path, len as u64, 4, 4096, |offset, bytes| {
            let index = (offset / 4096) as usize;
            assert!(!seen[index], "range {index} twice");
            seen[index] = true;
            for (i, byte) in bytes.iter().enumerate() {
                assert_eq!(*byte, ((offset as usize + i) % 251) as u8);
            }
            // A slow consumer: the workers fill the bounded queue and wait.
            std::thread::sleep(std::time::Duration::from_millis(1));
            Ok(())
        })
        .unwrap();
        assert!(complete);
        assert!(seen.iter().all(|&s| s));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_failed_emit_returns_without_waiting_on_blocked_workers() {
        let len = 64 * 4096;
        let path = temp_file("fail", len);
        let result = read_ranges(&path, len as u64, 4, 4096, |_, _| Err(io::Error::other("stop")));
        assert!(result.is_err());
        let _ = std::fs::remove_file(path);
    }
}
