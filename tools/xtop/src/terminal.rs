use crossterm::{
    cursor::{Hide, Show},
    event::{DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture},
    execute,
    style::ResetColor,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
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
}

impl Session {
    pub fn enter(mouse: bool) -> io::Result<Self> {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Err(io::Error::other(
                "xtop needs an interactive terminal; run cargo run in your terminal",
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
        let setup = (|| {
            execute!(
                io::stdout(),
                EnterAlternateScreen,
                EnableBracketedPaste,
                Hide
            )?;
            if mouse {
                execute!(io::stdout(), EnableMouseCapture)?;
            }
            let terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
            Ok(Self { terminal })
        })();
        if setup.is_err() {
            let _ = restore();
        }
        setup
    }

    pub fn finish(&mut self) -> io::Result<()> {
        restore()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = restore();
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
