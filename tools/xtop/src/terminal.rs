use crossterm::{
    cursor::{Hide, Show},
    event::{DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture},
    execute,
    style::ResetColor,
    terminal::{
        Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
        enable_raw_mode,
    },
};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::{
    io::{self, IsTerminal, Write},
    sync::{
        Once,
        atomic::{AtomicBool, Ordering},
    },
};

static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Whether there was ever a screen.
static ENTERED: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK: Once = Once::new();
thread_local! {
    static CAPTURED_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Sampler panics are caught and surfaced as UI errors. They must not restore
/// the main thread's terminal or print diagnostics into its alternate screen.
pub(crate) fn capture_worker_panics() {
    CAPTURED_WORKER.with(|value| value.set(true));
}

pub struct Session {
    pub terminal: Terminal<CrosstermBackend<io::Stdout>>,
    mouse: bool,
}

impl Session {
    pub fn enter(mouse: bool) -> io::Result<Self> {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Err(io::Error::other(
                "a terminal is needed for the screen, so input and output cannot be a pipe or a file; xtop --diagnose works without one",
            ));
        }
        PANIC_HOOK.call_once(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                if CAPTURED_WORKER.with(std::cell::Cell::get) {
                    return;
                }
                let _ = restore();
                previous(info);
            }));
        });
        enable_raw_mode()?;
        ACTIVE.store(true, Ordering::SeqCst);
        ENTERED.store(true, Ordering::Relaxed);
        let setup = (|| {
            modes(mouse)?;
            let terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
            Ok(Self { terminal, mouse })
        })();
        if setup.is_err() {
            let _ = restore();
        }
        setup
    }

    pub fn finish(&mut self) -> io::Result<()> {
        restore()
    }

    /// Give the terminal back to the shell and stop, as Ctrl+Z does to any program. Returns once
    /// the job is in the foreground again, with the screen ready to be drawn anew.
    #[cfg(unix)]
    pub fn suspend(&mut self) -> io::Result<()> {
        restore()?;
        stop_job()?;
        self.resume()
    }

    /// Take the terminal again after something else may have used it.
    #[cfg(unix)]
    pub fn resume(&mut self) -> io::Result<()> {
        // Forget the old modes: the shell may have set others for the time after xtop.
        restore()?;
        enable_raw_mode()?;
        ACTIVE.store(true, Ordering::SeqCst);
        modes(self.mouse)?;
        // A new one draws everything, at the size the terminal has now. `Terminal::clear` would
        // ask the terminal for its cursor, and fail where the answer takes long.
        execute!(io::stdout(), Clear(ClearType::All))?;
        self.terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = restore();
        // ratatui's terminal complains on stderr when it cannot show the cursor, and panics if
        // that fails too. With the terminal gone there is nobody to read it.
        #[cfg(unix)]
        if gone()
            && same_device(libc::STDIN_FILENO, libc::STDERR_FILENO)
            && let Ok(null) = std::fs::File::options().write(true).open("/dev/null")
        {
            use std::os::fd::AsRawFd;
            // SAFETY: both descriptors are open; stderr keeps being one.
            unsafe { libc::dup2(null.as_raw_fd(), libc::STDERR_FILENO) };
        }
    }
}

/// Whether two descriptors are the same terminal. One that hung up no longer says it is one.
#[cfg(unix)]
fn same_device(a: libc::c_int, b: libc::c_int) -> bool {
    let device = |fd| {
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: fstat fills the structure when it returns 0.
        (unsafe { libc::fstat(fd, stat.as_mut_ptr()) } == 0)
            .then(|| unsafe { stat.assume_init() }.st_rdev)
    };
    device(a).is_some_and(|a| a != 0 && Some(a) == device(b))
}

fn modes(mouse: bool) -> io::Result<()> {
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        EnableBracketedPaste,
        Hide
    )?;
    if mouse {
        execute!(io::stdout(), EnableMouseCapture)?;
    }
    Ok(())
}

/// Stop this job until the shell continues it. SIGTSTP rather than SIGSTOP: where no shell could
/// continue it, as in `ssh -t host xtop`, the kernel drops it and xtop just goes on.
#[cfg(unix)]
fn stop_job() -> io::Result<()> {
    // SAFETY: sigaction gets valid, initialized structures; kill(0) signals this job only.
    unsafe {
        let mut default: libc::sigaction = std::mem::zeroed();
        default.sa_sigaction = libc::SIG_DFL;
        let mut before: libc::sigaction = std::mem::zeroed();
        if libc::sigaction(libc::SIGTSTP, &default, &mut before) != 0 {
            return Err(io::Error::last_os_error());
        }
        let sent = libc::kill(0, libc::SIGTSTP);
        let error = io::Error::last_os_error();
        // Another thread may be the one that takes the signal, a moment later.
        std::thread::sleep(std::time::Duration::from_millis(50));
        libc::sigaction(libc::SIGTSTP, &before, std::ptr::null_mut());
        if sent != 0 {
            return Err(error);
        }
    }
    Ok(())
}

/// Whether the terminal went away: its window closed, or the connection it came over dropped.
/// Without a screen on it, there is none to lose.
pub(crate) fn gone() -> bool {
    if !ENTERED.load(Ordering::Relaxed) {
        return false;
    }
    #[cfg(unix)]
    {
        let mut modes = std::mem::MaybeUninit::<libc::termios>::uninit();
        // Linux fails the first of these for a terminal that hung up, macOS answers the second.
        let mut input = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: both calls write only the structure they are given.
        unsafe {
            libc::tcgetattr(libc::STDIN_FILENO, modes.as_mut_ptr()) != 0
                || (libc::poll(&mut input, 1, 0) == 1 && input.revents & libc::POLLHUP != 0)
        }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Attempt every restoration step even if one fails. Safe to call from both panic hook and Drop.
fn restore() -> io::Result<()> {
    if !ACTIVE.swap(false, Ordering::SeqCst) {
        return Ok(());
    }
    let raw = disable_raw_mode();
    let screen = execute!(
        io::stdout(),
        ResetColor,
        Show,
        DisableMouseCapture,
        DisableBracketedPaste,
        LeaveAlternateScreen
    );
    let flush = io::stdout().flush();
    raw.and(screen).and(flush)
}
