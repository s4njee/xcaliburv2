//! Ctrl+C, SIGTERM and closing the console on Windows all set one flag that the loops poll.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

static STOP: AtomicBool = AtomicBool::new(false);
static INSTALLED: OnceLock<()> = OnceLock::new();

/// Installs the handler (once per process).
pub fn install() {
    INSTALLED.get_or_init(|| {
        if let Err(e) = ctrlc::set_handler(|| STOP.store(true, Ordering::SeqCst)) {
            tracing::warn!("cannot catch Ctrl+C: {e}");
        }
    });
}

pub fn stopping() -> bool {
    STOP.load(Ordering::SeqCst)
}

/// Stops the process's loops as Ctrl+C would (`xv server stop`, `--once`).
pub fn request_stop() {
    STOP.store(true, Ordering::SeqCst);
}
