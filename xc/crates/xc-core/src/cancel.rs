//! Per-job cancellation and pause.
//!
//! A [`CancelToken`] belongs to one job. The engine checks the token of the
//! job running on the current thread between bounded units of work: buffer
//! copies, archive entries, codec blocks, directory entries and helper
//! process polls. A cancelled operation fails with [`Cancelled`], which
//! [`is_cancelled`] recognizes, so a caller can report it as a cancellation
//! rather than a failure.
//!
//! Engine work runs on the thread that called it. [`scope`] makes a token
//! current for the duration of a call; work started outside any scope can
//! never be cancelled. Cancelling one token never affects work that runs
//! under another.
//!
//! A token can also be [paused](CancelToken::pause): the same checks then wait until it is resumed or
//! cancelled. Whatever the job had begun stays as it is, such as a temporary file that is half written.
//! Compression threads finish the blocks they have, and a program that xc started runs on.
//!
//! # Example
//!
//! ```
//! use xc_core::cancel::{self, CancelToken};
//!
//! let token = CancelToken::new();
//! let worker = token.clone();
//! let done = std::thread::spawn(move || {
//!     cancel::scope(&worker, || loop {
//!         // Engine work checks the current token as it goes.
//!         if let Err(error) = cancel::check() {
//!             return error;
//!         }
//!         std::thread::yield_now();
//!     })
//! });
//! token.cancel();
//! let error = done.join().unwrap();
//! assert!(cancel::is_cancelled(&error.into()));
//! ```

use std::cell::RefCell;
use std::fmt;
use std::io::{self, Read};
#[cfg(unix)]
use std::os::fd::{AsFd, AsRawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Shared flags to cancel and pause one job. Clones refer to the same flags.
///
/// # Example
///
/// ```
/// use std::time::Duration;
/// use xc_core::cancel::{self, CancelToken};
///
/// let token = CancelToken::new();
/// token.pause();
/// assert!(token.is_paused());
/// let worker = token.clone();
/// let work = std::thread::spawn(move || {
///     // Waits here until the token is resumed.
///     cancel::scope(&worker, || cancel::check())
/// });
/// std::thread::sleep(Duration::from_millis(20));
/// assert!(!work.is_finished());
/// token.resume();
/// assert!(work.join().unwrap().is_ok());
/// ```
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<Flags>);

#[derive(Debug, Default)]
struct Flags {
    cancelled: AtomicBool,
    paused: AtomicBool,
}

/// How often a paused job looks whether it may go on.
const PAUSED: Duration = Duration::from_millis(20);

impl CancelToken {
    /// A token that is not cancelled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Ask the job to stop at its next check. This only performs a
    /// lock-free atomic store, so a signal handler may call it.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Relaxed);
    }

    /// Whether [`CancelToken::cancel`] was called on this token or a clone.
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Relaxed)
    }

    /// Ask the job to wait at its next check, until [`CancelToken::resume`] or
    /// [`CancelToken::cancel`].
    pub fn pause(&self) {
        self.0.paused.store(true, Ordering::Relaxed);
    }

    /// Let a paused job go on.
    pub fn resume(&self) {
        self.0.paused.store(false, Ordering::Relaxed);
    }

    /// Whether the job is to wait.
    pub fn is_paused(&self) -> bool {
        self.0.paused.load(Ordering::Relaxed)
    }
}

thread_local! {
    static CURRENT: RefCell<Option<CancelToken>> = const { RefCell::new(None) };
}

/// Run `f` with `token` as the current thread's cancellation token. Scopes
/// nest; the previous token is restored when `f` returns or unwinds.
pub fn scope<T>(token: &CancelToken, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<CancelToken>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let previous = self.0.take();
            CURRENT.with(|current| *current.borrow_mut() = previous);
        }
    }
    let previous = CURRENT.with(|current| current.borrow_mut().replace(token.clone()));
    let _restore = Restore(previous);
    f()
}

/// The token of the job running on this thread, if any.
///
/// # Example
///
/// ```
/// use xc_core::cancel::{self, CancelToken};
///
/// assert!(cancel::current().is_none());
/// let token = CancelToken::new();
/// cancel::scope(&token, || {
///     // Hand the job's token to a thread that helps with it.
///     let token = cancel::current().unwrap();
///     std::thread::spawn(move || cancel::scope(&token, cancel::check)).join().unwrap()
/// })
/// .unwrap();
/// ```
pub fn current() -> Option<CancelToken> {
    CURRENT.with(|current| current.borrow().clone())
}

/// Fail with [`Cancelled`] if the current job was cancelled. While it is paused, wait.
pub fn check() -> io::Result<()> {
    let cancelled = CURRENT.with_borrow(|current| {
        current.as_ref().is_some_and(|token| {
            while token.is_paused() && !token.is_cancelled() {
                std::thread::sleep(PAUSED);
            }
            token.is_cancelled()
        })
    });
    if cancelled {
        // Not ErrorKind::Interrupted: std::io retries those.
        Err(io::Error::other(Cancelled))
    } else {
        Ok(())
    }
}

/// Check cancellation even while a pipe is open but not producing input.
#[doc(hidden)]
#[cfg(unix)]
pub fn read_interruptibly<R: io::Read + AsRawFd>(inner: R) -> impl io::Read {
    struct Input<R>(R);
    impl<R: io::Read + AsRawFd> io::Read for Input<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            loop {
                check()?;
                let mut fd = libc::pollfd {
                    fd: self.0.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: poll reads and updates the initialized descriptor.
                match unsafe { libc::poll(&mut fd, 1, 100) } {
                    0 => continue,
                    n if n < 0 => {
                        let error = io::Error::last_os_error();
                        if error.kind() != io::ErrorKind::Interrupted {
                            return Err(error);
                        }
                    }
                    _ => match self.0.read(buf) {
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        result => return result,
                    },
                }
            }
        }
    }
    Input(inner)
}

/// Check cancellation before each read.
#[doc(hidden)]
#[cfg(windows)]
pub fn read_interruptibly<R: io::Read>(inner: R) -> impl io::Read {
    struct Input<R>(R);
    impl<R: io::Read> io::Read for Input<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            check()?;
            self.0.read(buf)
        }
    }
    Input(inner)
}

/// An unbuffered stdin handle for checking cancellation before waiting.
#[doc(hidden)]
pub fn stdin() -> io::Result<impl io::Read> {
    #[cfg(unix)]
    let fd = io::stdin().as_fd().try_clone_to_owned()?;
    #[cfg(windows)]
    let fd = {
        use std::os::windows::io::AsHandle;
        io::stdin().as_handle().try_clone_to_owned()?
    };
    let ahead = std::mem::take(&mut *ahead());
    Ok(io::Cursor::new(ahead).chain(read_interruptibly(std::fs::File::from(fd))))
}

/// What [`look_at_stdin`] has read, for the next [`stdin`].
static AHEAD: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn ahead() -> MutexGuard<'static, Vec<u8>> {
    AHEAD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Let `look` read the start of stdin. The next [`stdin`] reads the same again, and so does the next
/// look; anything else that reads the descriptor misses it.
#[doc(hidden)]
pub fn look_at_stdin<T>(look: impl FnOnce(&mut dyn io::Read) -> T) -> io::Result<T> {
    let seen = std::mem::take(&mut *ahead());
    let mut input = Remembering {
        inner: stdin()?,
        seen,
        at: 0,
    };
    let result = look(&mut input);
    *ahead() = input.seen;
    Ok(result)
}

struct Remembering<R> {
    inner: R,
    seen: Vec<u8>,
    at: usize,
}

impl<R: io::Read> io::Read for Remembering<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // A pipe can give a few bytes at a time, and the first read has to tell what the input is.
        let enough = if self.at == 0 { buf.len().min(64) } else { 1 };
        while self.seen.len() - self.at < enough {
            let start = self.seen.len();
            let read = self.inner.read(buf)?;
            self.seen.extend_from_slice(&buf[..read]);
            if self.seen.len() == start {
                break;
            }
        }
        let read = buf.len().min(self.seen.len() - self.at);
        buf[..read].copy_from_slice(&self.seen[self.at..][..read]);
        self.at += read;
        Ok(read)
    }
}

/// The error an operation returns when its job was cancelled.
///
/// # Example
///
/// ```
/// use xc_core::ErrorKind;
/// use xc_core::cancel::Cancelled;
///
/// // A caller's own step in a job ends it the same way.
/// let error = xc_core::Error::from(anyhow::Error::new(Cancelled));
/// assert!(error.is_cancelled());
/// assert_eq!(*error.kind(), ErrorKind::Cancelled);
/// ```
#[derive(Debug)]
pub struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("interrupted")
    }
}

impl std::error::Error for Cancelled {}

/// Whether `error` reports a cancellation. The marker can sit directly in
/// the chain, inside an engine [`Error`](crate::Error), or inside an
/// `io::Error` passed along by a codec or libarchive.
pub fn is_cancelled(error: &anyhow::Error) -> bool {
    crate::error::causes(error).any(|cause| cause.is::<Cancelled>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_gives_back_what_it_read() {
        /// Three bytes at a time, as a pipe may.
        struct Slow<'a>(&'a [u8]);
        impl Read for Slow<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let len = buf.len().min(3);
                self.0.read(&mut buf[..len])
            }
        }
        let all: Vec<u8> = (0..200).collect();
        let mut input = Remembering {
            inner: Slow(&all),
            seen: Vec::new(),
            at: 0,
        };
        let mut first = [0; 100];
        assert!(input.read(&mut first).unwrap() >= 64);
        // The next look starts over, and reads less than is there.
        input.at = 0;
        assert_eq!(input.read(&mut first[..10]).unwrap(), 10);
        assert_eq!(first[..10], all[..10]);
        assert!(all.starts_with(&input.seen) && input.seen.len() >= 64);
        input.at = 0;
        let mut again = Vec::new();
        input.read_to_end(&mut again).unwrap();
        assert_eq!(again, all);
        assert_eq!(input.seen, all);
    }

    #[test]
    fn tokens_are_per_scope_and_restored() {
        let outer = CancelToken::new();
        let inner = CancelToken::new();
        assert!(check().is_ok());
        scope(&outer, || {
            scope(&inner, || {
                inner.cancel();
                assert!(check().is_err());
            });
            assert!(check().is_ok());
            outer.cancel();
            let error = anyhow::Error::from(check().unwrap_err());
            assert!(is_cancelled(&error));
            assert_eq!(error.to_string(), "interrupted");
        });
        assert!(check().is_ok());
    }

    #[test]
    fn a_paused_job_waits_until_it_is_resumed_or_cancelled() {
        for cancel in [false, true] {
            let token = CancelToken::new();
            token.pause();
            let job = std::thread::spawn({
                let token = token.clone();
                move || scope(&token, check)
            });
            std::thread::sleep(3 * PAUSED);
            assert!(!job.is_finished());
            if cancel {
                token.cancel();
            } else {
                token.resume();
            }
            assert_eq!(job.join().unwrap().is_err(), cancel);
        }
    }

    #[test]
    fn cancelling_one_thread_leaves_another_running() {
        let first = CancelToken::new();
        let second = CancelToken::new();
        first.cancel();
        let other = std::thread::spawn({
            let second = second.clone();
            move || scope(&second, check)
        });
        assert!(scope(&first, check).is_err());
        assert!(other.join().unwrap().is_ok());
    }
}
