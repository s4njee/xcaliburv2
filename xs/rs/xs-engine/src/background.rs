//! `--nice` (OPT-D2): this process makes way for others, at the processor and at the disks.
//! It only ever lowers a priority, so what the user set with nice or ionice stays.

/// What nice(1) adds by itself.
const NICE: libc::c_int = 10;

/// For the calling thread and those it starts on Linux; for the whole process elsewhere. What
/// it starts inherits it: a remote shell, or a local copy's other end. A system that refuses
/// leaves the copy as it was.
pub fn enter() {
    // SAFETY: plain system calls on this process, without pointers.
    unsafe {
        if libc::getpriority(libc::PRIO_PROCESS, 0) < NICE {
            libc::setpriority(libc::PRIO_PROCESS, 0, NICE);
        }
    }
    disks();
}

/// The lowest best-effort level. The idle class would leave a copy standing still for as long
/// as anything else reads or writes.
#[cfg(target_os = "linux")]
fn disks() {
    const PROCESS: libc::c_int = 1;
    const CLASS_SHIFT: libc::c_long = 13;
    const BEST_EFFORT: libc::c_long = 2;
    const LOWEST: libc::c_long = BEST_EFFORT << CLASS_SHIFT | 7;
    // SAFETY: as above; both take plain numbers.
    unsafe {
        let now = libc::syscall(libc::SYS_ioprio_get, PROCESS, 0);
        // Class 0 is none set, and 3 is idle, which is lower.
        if now >= 0 && now >> CLASS_SHIFT <= BEST_EFFORT {
            libc::syscall(libc::SYS_ioprio_set, PROCESS, 0, LOWEST);
        }
    }
}

/// Below what the user works with, above Time Machine's.
#[cfg(target_os = "macos")]
fn disks() {
    // From <sys/resource.h>. A policy that is neither of the first two was chosen, and gives way.
    const DISK: libc::c_int = 0;
    const PROCESS: libc::c_int = 0;
    const DEFAULT: libc::c_int = 0;
    const IMPORTANT: libc::c_int = 1;
    const UTILITY: libc::c_int = 4;
    extern "C" {
        fn getiopolicy_np(kind: libc::c_int, scope: libc::c_int) -> libc::c_int;
        fn setiopolicy_np(kind: libc::c_int, scope: libc::c_int, policy: libc::c_int) -> libc::c_int;
    }
    // SAFETY: as above; both take plain numbers.
    unsafe {
        if matches!(getiopolicy_np(DISK, PROCESS), DEFAULT | IMPORTANT) {
            setiopolicy_np(DISK, PROCESS, UTILITY);
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn disks() {}
