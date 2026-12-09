//! System integration (plan §6.1): the session-bus service that makes xxplorer single-instance
//! and the system file manager, plus xdg-activation tokens for apps we launch (§6.2).

pub mod activation;
pub mod ark_dnd;
pub mod clipboard;
pub mod dbus;
pub mod drive_tools;
pub mod format;
pub mod inhibit;
pub mod jobview;
pub mod mounts;
pub mod network;
pub mod nfs;
pub mod notifications;
pub mod send_to;
pub mod udisks;
pub mod wake;
pub mod zfs;

/// The session bus for outgoing calls (job views, notifications), connected on first use and
/// shared. `None` without a session bus.
pub fn session_bus() -> Option<zbus::blocking::Connection> {
    static BUS: std::sync::LazyLock<Option<zbus::blocking::Connection>> =
        std::sync::LazyLock::new(|| zbus::blocking::Connection::session().ok());
    BUS.clone()
}
