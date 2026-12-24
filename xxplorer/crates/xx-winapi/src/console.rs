//! The terminal an app was started from.

use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};

/// An app with windows has no console. Take the starting terminal's, if there is one, so that
/// what is printed for `--help` or a wrong argument is seen.
pub fn attach_to_parent() {
    // SAFETY: no pointers; refused when there is no such console or this process has one.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}
