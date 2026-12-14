//! Short turns on the processor.
//!
//! Each packet wakes these programs for a moment's work. On a machine where every core is busy
//! they would wait a full turn of something else each time. Linux gives a thread that asks for
//! short turns its next one sooner. Its share of the processor stays the same, so this takes
//! nothing from the other programs.

/// Asks for the calling thread. Threads and programs it starts get the default again, so a build
/// in an xsh session is scheduled like any other, and each thread has to ask for itself.
pub(crate) fn shorten() {
    #[cfg(target_os = "linux")]
    linux::shorten();
}

#[cfg(target_os = "linux")]
mod linux {
    use std::mem::{size_of, zeroed};

    /// Nanoseconds. The kernel accepts 0.1 to 100 ms, and its own default is about 3 ms.
    const TURN: u64 = 100_000;

    /// Kernels before 6.12 ignore the request, and so does this when it is refused.
    pub(super) fn shorten() {
        let turn = std::env::var("XSH_TURN_US")
            .ok()
            .and_then(|text| text.parse::<u64>().ok())
            .map_or(TURN, |turn| turn * 1000);
        if turn == 0 {
            return;
        }
        if let Some(mut now) = attributes()
            && (now.sched_policy == libc::SCHED_OTHER as u32
                || now.sched_policy == libc::SCHED_BATCH as u32)
        {
            now.sched_flags |= libc::SCHED_FLAG_RESET_ON_FORK as u64;
            now.sched_runtime = turn;
            // SAFETY: the structure is initialized and outlives the call, which only reads it.
            unsafe { libc::syscall(libc::SYS_sched_setattr, 0, &now, 0) };
        }
    }

    pub(super) fn attributes() -> Option<libc::sched_attr> {
        let size = size_of::<libc::sched_attr>();
        // SAFETY: zero is a valid value for every field, and the kernel writes at most `size`.
        unsafe {
            let mut attributes: libc::sched_attr = zeroed();
            (libc::syscall(libc::SYS_sched_getattr, 0, &mut attributes, size, 0) == 0)
                .then_some(attributes)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_the_thread_that_asks_gets_short_turns() {
            std::thread::spawn(|| {
                let before = attributes().unwrap();
                shorten();
                let after = attributes().unwrap();
                assert_eq!(
                    (after.sched_policy, after.sched_nice),
                    (before.sched_policy, before.sched_nice)
                );
                // Kernels before 6.12 report no turn at all, and a test may run in another class.
                if after.sched_runtime != 0 && after.sched_policy == libc::SCHED_OTHER as u32 {
                    assert_eq!(after.sched_runtime, TURN);
                }
                let child = std::thread::spawn(|| attributes().unwrap()).join().unwrap();
                assert_eq!(child.sched_runtime, before.sched_runtime);
                // What a thread starts also loses a raised priority.
                assert_eq!(child.sched_nice, before.sched_nice.max(0));
            })
            .join()
            .unwrap();
        }
    }
}
