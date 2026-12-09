//! Temporary logind sleep inhibition, tied to the lifetime of the returned descriptor.

use std::os::fd::OwnedFd;
use std::time::Duration;

use zbus::blocking::{Connection, connection::Builder};

pub const SERVICE: &str = "org.freedesktop.login1";
pub const PATH: &str = "/org/freedesktop/login1";
pub const MANAGER: &str = "org.freedesktop.login1.Manager";

/// Request a non-interactive, sleep-only lock. Keeping the descriptor open, not
/// the bus connection, holds the lock. No privileges are requested on failure.
pub fn video_sleep() -> zbus::Result<OwnedFd> {
    let bus = Builder::system()?
        .method_timeout(Duration::from_secs(3))
        .build()?;
    video_sleep_on(&bus)
}

pub fn video_sleep_on(bus: &Connection) -> zbus::Result<OwnedFd> {
    let reply = bus.call_method(
        Some(SERVICE),
        PATH,
        Some(MANAGER),
        "Inhibit",
        &("sleep", "xxplorer", "Converting video", "block"),
    )?;
    let fd: zbus::zvariant::OwnedFd = reply.body().deserialize()?;
    Ok(fd.into())
}
