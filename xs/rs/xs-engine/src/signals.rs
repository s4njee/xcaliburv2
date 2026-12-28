//! SIGINT, SIGTERM and SIGHUP: rsync's exit 20, without leaving temporary files behind.
//!
//! The signals are blocked before any thread starts, so every thread inherits the mask,
//! and one thread waits for them with `sigwait`. That thread runs ordinary code: it asks
//! the temp-file registry to clean up (keeping a `--partial` prefix, as C++'s
//! `cleanup_open_outputs` does) and exits. Spawned children (ssh, the local peer) start
//! with an empty mask, which std's `Command` always sets.

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

/// rsync's `RERR_SIGNAL`.
pub const EXIT_SIGNAL: i32 = 20;
/// rsync's `RERR_TIMEOUT`, which `--stop-at` ends with.
const EXIT_STOPPED: i32 = 30;

const SIGHUP: i32 = 1;
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
#[cfg(target_os = "linux")]
const SIG_BLOCK: i32 = 0;
#[cfg(target_os = "macos")]
const SIG_BLOCK: i32 = 1;

/// Larger than any platform's `sigset_t` (glibc's is 128 bytes, macOS's 4).
#[repr(C)]
#[derive(Clone, Copy)]
struct SigSet([u64; 16]);

extern "C" {
    fn sigemptyset(set: *mut SigSet) -> i32;
    fn sigaddset(set: *mut SigSet, signal: i32) -> i32;
    fn pthread_sigmask(how: i32, set: *const SigSet, old: *mut SigSet) -> i32;
    fn sigwait(set: *const SigSet, signal: *mut i32) -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn _exit(code: i32) -> !;
}

static SERVER: AtomicBool = AtomicBool::new(false);
static COOPERATIVE_IO: AtomicBool = AtomicBool::new(false);
pub static IO_CANCELLED: AtomicBool = AtomicBool::new(false);
/// It was SIGINT, which a terminal's Ctrl-C sends to the programs that this one started too.
pub static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Downloads and device imaging cooperate so they can save a prefix or clean up a backup.
pub fn cooperative_io() {
    COOPERATIVE_IO.store(true, Ordering::Release);
}
/// `--watch`: stopping between runs is how a watch ends, and is no error.
static WATCHING: AtomicBool = AtomicBool::new(false);
static WATCH_QUIET: AtomicBool = AtomicBool::new(false);
/// `--reconnect`: stopped between runs, the copy is not finished.
static RECONNECTING: AtomicBool = AtomicBool::new(false);
/// The run a watch has going, if any (its pid), to stop with it.
static WATCH_CHILD: AtomicI32 = AtomicI32::new(0);

/// This process watches (watch.rs): a signal stops the run it has going, then it exits, 0
/// when it was waiting between runs.
pub fn watching(quiet: bool) {
    WATCH_QUIET.store(quiet, Ordering::Relaxed);
    WATCHING.store(true, Ordering::Relaxed);
}

/// This process runs a copy until it is through (reconnect.rs): a signal stops the run it has
/// going, then it exits as an interrupted copy does.
pub fn reconnecting() {
    RECONNECTING.store(true, Ordering::Relaxed);
    watching(true);
}

/// This process's own copy comes next, after the runs it started ([`reconnecting`]).
pub fn copying() {
    RECONNECTING.store(false, Ordering::Relaxed);
    WATCHING.store(false, Ordering::Relaxed);
}

/// The run a watch started (`Some(pid)`), or none now.
pub fn watch_child(pid: Option<u32>) {
    WATCH_CHILD.store(pid.map_or(0, |pid| pid as i32), Ordering::Relaxed);
}

fn stop_set() -> SigSet {
    let mut set = SigSet([0; 16]);
    // SAFETY: `set` is a writable buffer at least as large as sigset_t.
    unsafe {
        sigemptyset(&mut set);
        for signal in [SIGHUP, SIGINT, SIGTERM] {
            sigaddset(&mut set, signal);
        }
    }
    set
}

/// Call first in `main`, before any thread exists. `server` silences the exit message,
/// which only the client prints.
pub fn install(server: bool) {
    SERVER.store(server, Ordering::Relaxed);
    let set = stop_set();
    // SAFETY: `set` was initialised by sigemptyset/sigaddset.
    if unsafe { pthread_sigmask(SIG_BLOCK, &set, std::ptr::null_mut()) } != 0 {
        return;
    }
    let spawned = std::thread::Builder::new().name("signals".into()).spawn(move || {
        let mut signal = 0;
        // SAFETY: `set` is initialised and `signal` is writable.
        if unsafe { sigwait(&set, &mut signal) } != 0 {
            return;
        }
        if WATCHING.load(Ordering::Relaxed) {
            stop_watching();
        }
        if COOPERATIVE_IO.load(Ordering::Acquire) {
            INTERRUPTED.store(signal == SIGINT, Ordering::Relaxed);
            IO_CANCELLED.store(true, Ordering::Release);
            // A second signal can still end a stuck I/O operation immediately.
            if unsafe { sigwait(&set, &mut signal) } != 0 {
                return;
            }
        }
        crate::transfer::abandon_temps();
        crate::progress::restore_cursor();
        if !SERVER.load(Ordering::Relaxed) {
            // `--progress=json` ends with its `done` event, a signal's included (XDO-02).
            crate::progress::complete(EXIT_SIGNAL);
            let mut stderr = std::io::stderr().lock();
            let _ = writeln!(stderr, "\nxs: received SIGINT, SIGTERM, or SIGHUP (code {EXIT_SIGNAL})");
            let _ = stderr.flush();
        }
        // SAFETY: _exit ends the process at once, without running other threads' code.
        unsafe { _exit(EXIT_SIGNAL) }
    });
    if spawned.is_err() {
        // Without the waiting thread, the signals keep their default action.
        let mut old = SigSet([0; 16]);
        // SAFETY: as above; SIG_UNBLOCK is SIG_BLOCK + 1 on both platforms.
        unsafe { pthread_sigmask(SIG_BLOCK + 1, &set, &mut old) };
    }
}

/// `--stop-at` and `--stop-after`: at `when` (seconds since 1970) this run stops as a signal
/// stops it, with rsync's words and its time-out exit code.
pub fn stop_at(when: i64) {
    let wait = move || {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |now| now.as_secs() as i64);
        u64::try_from(when - now).unwrap_or(0)
    };
    let _ = std::thread::Builder::new().name("stop-at".into()).spawn(move || {
        // In steps, so that a clock set forward or a suspended machine is noticed.
        while wait() > 0 {
            std::thread::sleep(std::time::Duration::from_secs(wait().min(30)));
        }
        end_child();
        crate::transfer::abandon_temps();
        crate::progress::restore_cursor();
        crate::progress::complete(EXIT_STOPPED);
        let mut stderr = std::io::stderr().lock();
        let _ = writeln!(stderr, "xs: stopping at requested limit");
        let _ = stderr.flush();
        // SAFETY: as in `install`.
        unsafe { _exit(EXIT_STOPPED) }
    });
}

/// Stop the run that `--watch` or `--reconnect` has going, if any, and wait for it: its pid.
fn end_child() -> i32 {
    let pid = WATCH_CHILD.load(Ordering::Relaxed);
    if pid > 0 {
        let mut status = 0;
        // SAFETY: plain system calls on a child this process started; waitpid fails
        // harmlessly if the main thread has already reaped it.
        unsafe {
            kill(pid, SIGTERM);
            waitpid(pid, &mut status, 0);
        }
    }
    pid
}

/// A watch's exit: its run (which a terminal's Ctrl-C reached too) is told to stop and
/// waited for, so that it leaves no temporary files; then the watch ends.
fn stop_watching() -> ! {
    let pid = end_child();
    if !WATCH_QUIET.load(Ordering::Relaxed) {
        let mut stderr = std::io::stderr().lock();
        let _ = writeln!(stderr, "xs: stopped watching");
        let _ = stderr.flush();
    }
    // SAFETY: as in `install`.
    unsafe { _exit(if pid > 0 || RECONNECTING.load(Ordering::Relaxed) { EXIT_SIGNAL } else { 0 }) }
}
