//! Text on stdout.

use std::io::{self, Write};

use crate::exit;

/// Prints `text` and returns the exit code. A reader that stops early (`| head`) is no failure;
/// `print!` panics then.
pub fn print(text: &str) -> i32 {
    let mut out = io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => exit::IO_ERR,
        _ => exit::OK,
    }
}
