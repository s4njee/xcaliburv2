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
/// One-shot: fail right after a copy of a read-only folder got its name, before it is made
/// read-only again.
pub(crate) const CRASH_BEFORE_TIGHTEN: u32 = 1 << 22;
/// One-shot: fail before an edited copy takes the place of its file, or right after.
pub(crate) const CRASH_BEFORE_SWAP: u32 = 1 << 23;
pub(crate) const CRASH_AFTER_SWAP: u32 = 1 << 24;
/// One-shot: fail after the first item of a change to access lists (V20).
pub(crate) const CRASH_DURING_ACCESS: u32 = 1 << 25;
/// One-shot: the date of a file about to go to the Trash moves, though nobody writes to it
/// (macOS 15 on exFAT, now and then).
pub(crate) const DATE_MOVES: u32 = 1 << 26;
/// No access lists, flags, settable creation dates or extended attributes (macOS writing to
/// FAT, NFS and some SMB servers).
#[cfg(target_os = "macos")]
pub(crate) const NO_ACL: u32 = 1 << 9;
#[cfg(target_os = "macos")]
pub(crate) const NO_FLAGS: u32 = 1 << 10;
#[cfg(target_os = "macos")]
pub(crate) const NO_CREATED: u32 = 1 << 11;
#[cfg(target_os = "macos")]
pub(crate) const NO_XATTR: u32 = 1 << 12;
/// One-shot: fail after a published item got its access list, before it is locked.
#[cfg(target_os = "macos")]
pub(crate) const CRASH_DURING_SEAL: u32 = 1 << 13;
/// One-shot: fail right after a published item is locked, before the job records it.
#[cfg(target_os = "macos")]
pub(crate) const CRASH_AFTER_SEAL: u32 = 1 << 14;
/// One-shot: fail after Undo unlocked a copy, before it reaches the Trash.
pub(crate) const CRASH_AFTER_UNSEAL: u32 = 1 << 15;
/// The volume can't clone files (macOS on anything but APFS).
#[cfg(target_os = "macos")]
pub(crate) const NO_CLONE: u32 = 1 << 16;
/// One-shot: fail right after a file is cloned, while it still has its source's lock.
#[cfg(target_os = "macos")]
pub(crate) const CRASH_AFTER_CLONE: u32 = 1 << 17;
/// One-shot: fail right after an item the user agreed to unlock was unlocked.
#[cfg(target_os = "macos")]
pub(crate) const CRASH_AFTER_UNLOCK: u32 = 1 << 18;
/// One-shot: fail when the item has been moved, before it is locked again.
#[cfg(target_os = "macos")]
pub(crate) const CRASH_BEFORE_RELOCK: u32 = 1 << 19;
/// One-shot: fail right after macOS moved an item to its Trash, before anything records where.
#[cfg(target_os = "macos")]
pub(crate) const CRASH_AFTER_TRASH: u32 = 1 << 20;
/// Every folder belongs to a cloud provider, so other apps are asked to make way.
#[cfg(target_os = "macos")]
pub(crate) const CLOUD: u32 = 1 << 21;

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

/// Whether `result` is that error: a program that died tidies nothing up.
pub(crate) fn is_crash<T>(result: &std::io::Result<T>) -> bool {
    cfg!(test) && matches!(result, Err(e) if e.to_string() == crashed().to_string())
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
