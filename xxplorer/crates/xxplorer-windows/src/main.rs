//! xxplorer's first window on Windows (WIN-B07). It has no code in common with the Linux and Mac
//! shell (`xx-ui`) yet: that one needs desktop services Windows doesn't have.

// Opened from Explorer, it brings no console along.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod browser;
#[cfg(windows)]
mod keymap_bindings;
#[cfg(windows)]
mod shell_chrome;

#[cfg(windows)]
fn main() {
    if let Err(error) = browser::run() {
        eprintln!("xxplorer: {error}");
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This is xxplorer's Windows app. Here it is `xxplorer`.");
    std::process::exit(1);
}
