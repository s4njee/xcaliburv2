//! Memory for secrets: kept out of swap and core files where the system allows it, and wiped.

use std::ptr::NonNull;

/// Bytes on pages of their own, so that locking and unlocking them touches nothing else.
pub(crate) struct Locked {
    start: NonNull<u8>,
    len: usize,
    mapped: usize,
}

// SAFETY: the mapping is owned by this value alone and changed only through `&mut`.
unsafe impl Send for Locked {}
// SAFETY: shared references only read it.
unsafe impl Sync for Locked {}

impl Locked {
    /// A copy of `parts`, one after another.
    pub(crate) fn new(parts: &[&[u8]]) -> Self {
        let len: usize = parts.iter().map(|part| part.len()).sum();
        // SAFETY: sysconf has no memory requirements.
        let page = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(4096);
        let mapped = len.max(1).next_multiple_of(page);
        // SAFETY: a new private anonymous mapping at an address the system picks.
        let start = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                mapped,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        let start = if start == libc::MAP_FAILED {
            None
        } else {
            NonNull::new(start.cast::<u8>())
        };
        let Some(start) = start else {
            // As for any other allocation that fails.
            let layout = std::alloc::Layout::array::<u8>(mapped).expect("a secret's size");
            std::alloc::handle_alloc_error(layout)
        };
        // Both may be refused, by a limit on locked memory for one. The secret still works.
        // SAFETY: the range is the mapping just made.
        unsafe {
            libc::mlock(start.as_ptr().cast(), mapped);
            #[cfg(target_os = "linux")]
            libc::madvise(start.as_ptr().cast(), mapped, libc::MADV_DONTDUMP);
        }
        let mut at = 0;
        for part in parts {
            // SAFETY: `len`, the sum of the parts, fits in the mapping, and they do not overlap it.
            unsafe {
                std::ptr::copy_nonoverlapping(part.as_ptr(), start.as_ptr().add(at), part.len());
            }
            at += part.len();
        }
        Self { start, len, mapped }
    }
}

impl std::ops::Deref for Locked {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        // SAFETY: the first `len` bytes of the mapping are initialized and live as long as it.
        unsafe { std::slice::from_raw_parts(self.start.as_ptr(), self.len) }
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        // SAFETY: the mapping is owned here and unused afterwards. Unmapping also unlocks it.
        unsafe {
            std::slice::from_raw_parts_mut(self.start.as_ptr(), self.len).zeroize();
            libc::munmap(self.start.as_ptr().cast(), self.mapped);
        }
    }
}

/// Stop this process from leaving a core file, which would hold its keys. A program calls it when
/// it takes a password or a key; it lasts until the process ends.
pub fn no_core_dumps() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: neither call has memory requirements beyond the limit read here.
        unsafe {
            // A handler that core_pattern names ignores the size limit, but not this.
            #[cfg(target_os = "linux")]
            libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
            let none = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            libc::setrlimit(libc::RLIMIT_CORE, &none);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locked_bytes_hold_what_they_were_given() {
        assert_eq!(&*Locked::new(&[b"pass", b"word", b"\0"]), b"password\0");
        assert_eq!(&*Locked::new(&[]), b"");
        let long = vec![7u8; 100_000];
        assert_eq!(&*Locked::new(&[&long]), &long[..]);
    }
}
