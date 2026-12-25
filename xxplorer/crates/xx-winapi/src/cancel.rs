//! End a file operation that another thread waits for.

use std::os::windows::io::AsRawHandle;
use std::thread::JoinHandle;

use windows_sys::Win32::System::IO::CancelSynchronousIo;

/// The operation `thread` is waiting for fails with `ERROR_OPERATION_ABORTED`. One that it starts
/// later goes on as usual.
pub fn blocked_io<T>(thread: &JoinHandle<T>) {
    // SAFETY: the handle is open for as long as `thread` is borrowed. Without a waiting operation
    // Windows only says so.
    unsafe { CancelSynchronousIo(thread.as_raw_handle()) };
}
