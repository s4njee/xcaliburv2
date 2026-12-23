//! The consuming engine sets decode limits for the current operation.

use std::cell::Cell;

#[derive(Clone, Copy)]
pub(crate) struct Limits {
    pub header_bytes: usize,
    pub decoder_kib: usize,
}

thread_local! {
    static LIMITS: Cell<Limits> = const { Cell::new(Limits {
        header_bytes: 64 << 20,
        decoder_kib: 256 << 10,
    }) };
}

pub(crate) fn current() -> Limits {
    LIMITS.get()
}

/// Run with bounded encoded and decoded headers and decoder allocation limits.
pub fn with_limits<T>(header_bytes: usize, decoder_kib: usize, run: impl FnOnce() -> T) -> T {
    struct Restore(Limits);
    impl Drop for Restore {
        fn drop(&mut self) {
            LIMITS.set(self.0);
        }
    }
    let _restore = Restore(LIMITS.replace(Limits {
        header_bytes,
        decoder_kib,
    }));
    run()
}

pub(crate) fn check_header(bytes: usize) -> Result<(), crate::Error> {
    let maximum = current().header_bytes;
    if bytes > maximum {
        return Err(crate::Error::MaxMemLimited {
            max_kb: maximum.div_ceil(1024),
            actaul_kb: bytes.div_ceil(1024),
        });
    }
    Ok(())
}
