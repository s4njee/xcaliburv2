//! The character set libarchive converts names to, for one thread.

use std::ffi::{CStr, CString};
use std::marker::PhantomData;
use std::ptr;

unsafe extern "C" {
    /// Whether the C runtime keeps a locale for this thread alone. Returns what it was.
    fn _configthreadlocale(per_thread: libc::c_int) -> libc::c_int;
}

const ENABLE_PER_THREAD_LOCALE: libc::c_int = 1;

/// Switches the calling thread to a UTF-8 `LC_CTYPE` until dropped. The process locale (and
/// every other thread) is untouched.
pub(super) struct Utf8Locale {
    before: CString,
    per_thread: libc::c_int,
    /// It belongs to its thread.
    _thread: PhantomData<*const ()>,
}

impl Utf8Locale {
    pub(super) fn enter() -> Option<Self> {
        // SAFETY: a call without memory of ours; -1 is a failure.
        let per_thread = unsafe { _configthreadlocale(ENABLE_PER_THREAD_LOCALE) };
        if per_thread == -1 {
            return None;
        }
        // SAFETY: asks for the name, which is copied before the next call.
        let before = unsafe {
            let name = libc::setlocale(libc::LC_CTYPE, ptr::null());
            if name.is_null() {
                c"C".to_owned()
            } else {
                CStr::from_ptr(name).to_owned()
            }
        };
        let this = Utf8Locale {
            before,
            per_thread,
            _thread: PhantomData,
        };
        // SAFETY: a static NUL-terminated name. libarchive knows this ending as UTF-8.
        let set = unsafe { libc::setlocale(libc::LC_CTYPE, c".UTF-8".as_ptr()) };
        (!set.is_null()).then_some(this)
    }
}

impl Drop for Utf8Locale {
    fn drop(&mut self) {
        // SAFETY: restores the thread's previous locale, by a name the runtime gave.
        unsafe {
            libc::setlocale(libc::LC_CTYPE, self.before.as_ptr());
            _configthreadlocale(self.per_thread);
        }
    }
}
