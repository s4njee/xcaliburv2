//! The pieces of the `xv` command shared by its subcommands and tests.

pub mod addr;
pub mod agent;
mod bandwidth;
pub mod bench;
pub mod cli;
pub mod config;
mod desk;
pub mod doctor;
pub mod exit;
pub mod files;
pub mod hosts;
pub mod iface;
mod invites;
// Only Linux can capture the screen edge so far.
pub mod audit;
pub mod hooks;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod kvm;
pub mod launcher;
pub mod list;
pub mod logging;
pub mod perms;
pub mod reconnect;
pub mod remote;
pub mod route;
pub mod serve;
pub mod session_pipe;
pub mod sessions;
pub mod settings;
pub mod sharing;
pub mod signal;
pub mod ssh;
pub mod thumbnails;
pub mod view;
pub mod wake;

/// This computer's name, as viewers and servers show it.
pub fn this_computer() -> String {
    let name = gethostname::gethostname()
        .to_string_lossy()
        .trim()
        .to_string();
    if name.is_empty() { "xv".into() } else { name }
}
