//! The character set libarchive converts names to, for one thread.

use std::ptr;

/// Switches the calling thread to a UTF-8 `LC_CTYPE` until dropped. The process locale (and
/// every other thread) is untouched.
pub(super) struct Utf8Locale(libc::locale_t);

impl Utf8Locale {
    pub(super) fn enter() -> Option<Self> {
        static LOCALE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        let loc = *LOCALE.get_or_init(|| {
            for name in [c"C.UTF-8", c"en_US.UTF-8"] {
                // SAFETY: a static NUL-terminated name; the locale object is kept for the
                // process's life.
                let l =
                    unsafe { libc::newlocale(libc::LC_CTYPE_MASK, name.as_ptr(), ptr::null_mut()) };
                if !l.is_null() {
                    return l as usize;
                }
            }
            0
        });
        if loc == 0 {
            return None;
        }
        // SAFETY: `loc` is a valid locale object for the process's life.
        let old = unsafe { libc::uselocale(loc as libc::locale_t) };
        Some(Utf8Locale(old))
    }
}

impl Drop for Utf8Locale {
    fn drop(&mut self) {
        // SAFETY: restores the thread's previous locale.
        unsafe {
            libc::uselocale(self.0);
        }
    }
}
