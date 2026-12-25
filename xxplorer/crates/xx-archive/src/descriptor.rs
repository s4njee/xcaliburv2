//! A file as the C runtime knows it, which is how libarchive reads one.

use std::fs::File;
use std::os::windows::io::{FromRawHandle, IntoRawHandle};

pub(super) struct Descriptor(libc::c_int);

impl Descriptor {
    /// None when the runtime has no number left.
    pub(super) fn new(file: File) -> Option<Self> {
        let handle = file.into_raw_handle();
        // SAFETY: the handle is ours, and the descriptor owns it from here on.
        let number = unsafe { libc::open_osfhandle(handle as libc::intptr_t, libc::O_RDONLY) };
        if number == -1 {
            // SAFETY: nothing took the handle.
            drop(unsafe { File::from_raw_handle(handle) });
            return None;
        }
        Some(Descriptor(number))
    }

    pub(super) fn number(&self) -> libc::c_int {
        self.0
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: closes our descriptor and its handle, once.
        unsafe {
            libc::close(self.0);
        }
    }
}
