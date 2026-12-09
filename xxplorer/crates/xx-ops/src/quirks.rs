//! What network shares do differently (`spikes/shares/RESULTS.md`), injected in tests so the
//! fallbacks run on any filesystem. Release builds compile every check to `false`.

/// `renameat2(RENAME_NOREPLACE)` onto a free name gives EINVAL (kernel NFS).
pub(crate) const NO_REPLACE_INVAL: u32 = 1;
/// `RENAME_EXCHANGE` gives EINVAL (every share tested).
pub(crate) const EXCHANGE_INVAL: u32 = 1 << 1;
/// chmod gives ENOTSUP (GVfs SMB).
pub(crate) const NO_CHMOD: u32 = 1 << 2;
/// chmod succeeds and changes nothing (kernel CIFS without Unix extensions).
pub(crate) const CHMOD_IGNORED: u32 = 1 << 4;
/// symlink gives ENOTSUP (GVfs SMB, CIFS without `mfsymlinks`).
pub(crate) const NO_SYMLINK: u32 = 1 << 3;
/// Hard links give EPERM (GVfs).
pub(crate) const NO_HARDLINK: u32 = 1 << 5;
/// One-shot: fail as if the process died right after a fallback publish linked the new name.
pub(crate) const CRASH_AFTER_LINK: u32 = 1 << 6;
/// One-shot: fail right after a fallback publish claimed the name.
pub(crate) const CRASH_AFTER_CLAIM: u32 = 1 << 7;
/// One-shot: fail right after an overwrite moved the old item aside.
pub(crate) const CRASH_AFTER_DISPLACE: u32 = 1 << 8;

#[cfg(not(test))]
mod imp {
    #[inline(always)]
    pub(crate) fn has(_: u32) -> bool {
        false
    }

    #[inline(always)]
    pub(crate) fn take(_: u32) -> bool {
        false
    }
}

pub(crate) use imp::*;

/// The error an injected crash point returns.
pub(crate) fn crashed() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Interrupted, "injected crash")
}

#[cfg(test)]
mod imp {
    use std::cell::Cell;

    thread_local! {
        static ON: Cell<u32> = const { Cell::new(0) };
    }

    pub(crate) fn set(quirks: u32) {
        ON.with(|on| on.set(quirks));
    }

    pub(crate) fn has(quirk: u32) -> bool {
        ON.with(|on| on.get() & quirk != 0)
    }

    /// A one-shot quirk: true once, then cleared.
    pub(crate) fn take(quirk: u32) -> bool {
        ON.with(|on| {
            let hit = on.get() & quirk != 0;
            on.set(on.get() & !quirk);
            hit
        })
    }
}
