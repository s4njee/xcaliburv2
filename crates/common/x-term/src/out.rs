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

/// What the macros below do.
#[doc(hidden)]
pub fn write(text: std::fmt::Arguments<'_>) {
    match io::stdout().lock().write_fmt(text) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => panic!("failed printing to stdout: {e}"),
        _ => {}
    }
}

/// `print!`, except that a reader that stops early (`| head`) causes no panic (LLM-G14). A tool
/// takes it and [`println!`](crate::println) in place of std's with
/// `#[macro_use(print, println)] extern crate x_term;` in its root.
#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {
        $crate::out::write(::std::format_args!($($arg)*))
    };
}

/// `println!`, except that a reader that stops early causes no panic. See [`print!`](crate::print).
#[macro_export]
macro_rules! println {
    () => {
        $crate::out::write(::std::format_args!("\n"))
    };
    ($($arg:tt)*) => {
        $crate::out::write(::std::format_args!("{}\n", ::std::format_args!($($arg)*)))
    };
}
