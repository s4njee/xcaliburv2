//! Keep the computer awake for as long as the returned [`Held`] lives.

#[cfg(unix)]
pub use logind::*;

/// Drop it to let the computer sleep again.
#[cfg(unix)]
pub type Held = std::os::fd::OwnedFd;
#[cfg(windows)]
pub type Held = std::os::windows::io::OwnedHandle;

#[cfg(windows)]
pub fn video_sleep() -> std::io::Result<Held> {
    xx_winapi::awake::stay_awake("Converting video")
}

/// logind's sleep inhibition, tied to the lifetime of a descriptor.
#[cfg(unix)]
mod logind {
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
}
