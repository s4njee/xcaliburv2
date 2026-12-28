//! Read-only snapshot mounts for xxbackup (RES-6). What is in a mount is up to
//! `xb_core::view`, and this gives it to the Linux kernel.

use std::path::Path;
use xb_core::job::{Error, Result};
use xb_core::view::View;

#[cfg(target_os = "linux")]
mod linux;

/// Ends a mount, from any thread.
pub type Unmount = Box<dyn FnMut() -> std::io::Result<()> + Send>;

/// Show `view` in the directory `target` until it is unmounted. `ready` gets
/// what does that as soon as the mount is there. Other users see nothing, or
/// with `others` what the modes of the files allow them to.
pub fn mount(
    view: View,
    target: &Path,
    others: bool,
    ready: impl FnOnce(Unmount) -> Result<()>,
) -> Result<()> {
    #[cfg(target_os = "linux")]
    return linux::mount(view, target, others, ready);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (view, target, others, ready);
        Err(Error::invalid_request(
            "mounting works on Linux only. `xxbackup browse`, `ls` and `dump` work everywhere",
        ))
    }
}

#[cfg(target_os = "linux")]
fn cannot(error: std::io::Error, target: &Path) -> Error {
    Error::io(error, "mount on", target)
}
