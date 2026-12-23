//! Diagnostics go to stderr through `tracing`; stdout is for results (XV-003).
//!
//! `XV_LOG` takes a full filter (`XV_LOG=debug`, `XV_LOG=streetlight_client_core=trace`) and wins
//! over `-v`. Without it: warnings only, `-v` info, `-vv` debug, `-vvv` trace; `-q` errors only.

use std::io::IsTerminal;

use tracing_subscriber::EnvFilter;

pub fn init(verbose: u8, quiet: bool) {
    let level = match (quiet, verbose) {
        (true, _) => "error",
        (false, 0) => "warn",
        (false, 1) => "info",
        (false, 2) => "debug",
        _ => "trace",
    };
    let filter = EnvFilter::try_from_env("XV_LOG").unwrap_or_else(|_| EnvFilter::new(level));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .with_target(verbose >= 2)
        .try_init();
}
