//! The pieces of the `xv` command shared by its subcommands and tests.

pub mod addr;
pub mod cli;
pub mod config;
pub mod doctor;
pub mod exit;
pub mod hosts;
pub mod iface;
pub mod list;
pub mod logging;
pub mod perms;
pub mod reconnect;
pub mod route;
pub mod serve;
pub mod signal;
pub mod ssh;
pub mod view;

/// This computer's name, as viewers and servers show it.
pub fn this_computer() -> String {
    let name = gethostname::gethostname()
        .to_string_lossy()
        .trim()
        .to_string();
    if name.is_empty() { "xv".into() } else { name }
}
