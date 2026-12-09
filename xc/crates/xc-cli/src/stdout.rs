//! Standard output for archive data and listings, and the interrupt handler.

use std::io::{self, Write};
use std::os::fd::AsFd;
use std::sync::OnceLock;
use xc_core::cancel::CancelToken;
use xc_core::error::Context;
use xc_core::job;
use xc_core::{Error, Result};

/// Marks an `io::Error` raised because the reader of standard output went
/// away, as in `xc list archive | head`. Only writes through [`Stdout`] carry
/// it, so a broken pipe to a helper process stays an ordinary error.
#[derive(Debug)]
pub struct StdoutClosed;

impl std::fmt::Display for StdoutClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("standard output was closed by its reader")
    }
}

impl std::error::Error for StdoutClosed {}

/// Standard output that reports a closed pipe as [`StdoutClosed`].
pub struct Stdout(io::StdoutLock<'static>);

/// Lock standard output for writing archive data or listings.
pub fn stdout() -> Stdout {
    Stdout(io::stdout().lock())
}

fn mark_closed(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::BrokenPipe {
        io::Error::new(io::ErrorKind::BrokenPipe, StdoutClosed)
    } else {
        error
    }
}

impl Write for Stdout {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf).map_err(mark_closed)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush().map_err(mark_closed)
    }
}

/// Whether `error` comes from standard output's reader closing the pipe.
/// The marker can sit inside an `io::Error` that encoders and libarchive
/// pass along unchanged, so each cause is checked for both forms.
pub fn is_stdout_closed(error: &Error) -> bool {
    error.is::<StdoutClosed>()
}

/// Run `f` with standard output as a job sees it.
pub fn with_stdout<T>(f: impl FnOnce(&mut job::Stdout<'_>) -> T) -> T {
    let file = xc_core::file_identity(io::stdout().as_fd());
    let mut writer = stdout();
    f(&mut job::Stdout {
        writer: &mut writer,
        file,
    })
}

/// The token of the one job the CLI runs. SIGINT cancels it.
static JOB: OnceLock<CancelToken> = OnceLock::new();

extern "C" fn interrupt(_signal: libc::c_int) {
    // Record delivery synchronously. An asynchronous worker can observe
    // SIGINT after the main thread has already published its output.
    if let Some(job) = JOB.get() {
        if job.is_cancelled() {
            const SHOW_CURSOR: &[u8] = b"\x1b[?25h\n";
            // SAFETY: write and _exit are async-signal-safe. A second
            // interrupt is the explicit request to stop without waiting for
            // cleanup; the live region's hidden cursor comes back first.
            unsafe {
                if x_term::live::cursor_hidden() {
                    libc::write(2, SHOW_CURSOR.as_ptr().cast(), SHOW_CURSOR.len());
                }
                libc::_exit(128 + libc::SIGINT)
            }
        }
        job.cancel();
    }
}

/// Make SIGINT cancel `job`, the CLI's single job.
pub fn install_interrupt_handler(job: &CancelToken) -> Result<()> {
    let _ = JOB.set(job.clone());
    // SAFETY: sigaction copies a live structure. JOB is set before the
    // handler is installed, so the handler only loads an initialized
    // OnceLock and performs a lock-free atomic store; no I/O or locks.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = interrupt as *const () as _;
        action.sa_flags = 0;
        libc::sigemptyset(&mut action.sa_mask);
        if libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut()) != 0 {
            return Err(io::Error::last_os_error()).context("installing interrupt handler");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn second_sigint_exits_with_130() {
        const CHILD: &str = "XC_TEST_SECOND_INTERRUPT";
        if std::env::var_os(CHILD).is_some() {
            let token = CancelToken::new();
            install_interrupt_handler(&token).unwrap();
            // SAFETY: raise delivers the signal to this test process only.
            assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0);
            assert!(token.is_cancelled());
            // SAFETY: the second signal should take the fast exit path.
            unsafe { libc::raise(libc::SIGINT) };
            panic!("second SIGINT returned to interrupted work");
        }
        let output = Command::new(std::env::current_exe().unwrap())
            .env(CHILD, "1")
            .args(["--exact", "stdout::tests::second_sigint_exits_with_130"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(130), "{output:?}");
    }
}
