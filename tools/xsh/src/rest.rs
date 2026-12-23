//! What a process does once a large transfer is over: it gives the memory back.
//!
//! The allocator keeps what was freed, and a few buffers are kept on purpose while data moves. A
//! daemon had 25 MiB of its own after some large transfers, and 3 before them. At rest nothing
//! here runs. Only a large transfer sets a timer, until it has gone quiet.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::sleep;

/// Less than this leaves nothing worth returning.
const LARGE: u64 = 8 << 20;
const QUIET: Duration = Duration::from_secs(3);
/// A terminal or a slow command may still say something.
const LITTLE: u64 = 64 << 10;

static PROCESS: Transfers = Transfers::new();

struct Transfers {
    moved: AtomicU64,
    large: Notify,
}

impl Transfers {
    const fn new() -> Self {
        Self {
            moved: AtomicU64::new(0),
            large: Notify::const_new(),
        }
    }

    fn moved(&self, bytes: usize) {
        let bytes = bytes as u64;
        let before = self.moved.fetch_add(bytes, Relaxed);
        if before < LARGE && before + bytes >= LARGE {
            self.large.notify_one();
        }
    }

    /// Until a large transfer has come and gone.
    async fn over(&self) {
        self.large.notified().await;
        loop {
            let before = self.moved.load(Relaxed);
            sleep(QUIET).await;
            if self.moved.load(Relaxed) - before < LITTLE {
                break;
            }
        }
        self.moved.store(0, Relaxed);
    }
}

/// Count data that passes through this process.
pub(crate) fn moved(bytes: usize) {
    PROCESS.moved(bytes);
}

/// Something large, such as a connection, is about to be freed.
pub(crate) fn soon() {
    PROCESS.large.notify_one();
}

/// Run `release` after each large transfer, then return free memory to the system.
pub(crate) async fn watch(release: impl Fn()) {
    loop {
        PROCESS.over().await;
        release();
        trim();
    }
}

/// Let all threads allocate from one place. `malloc_trim` returns the unused end of the first arena
/// only, so every other one would keep what its largest transfer took. Call it before there are
/// threads.
pub(crate) fn share_one_arena() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: it only changes a setting of the allocator.
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 1);
    }
}

pub(crate) fn trim() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: it only touches memory that the allocator has free.
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_large_transfer_is_over_once_it_is_quiet() {
        let transfers = Transfers::new();
        let over = || tokio::time::timeout(QUIET * 4, transfers.over());
        transfers.moved(LARGE as usize - 1);
        assert!(over().await.is_err(), "nothing large yet");

        let start = tokio::time::Instant::now();
        let more = async {
            for _ in 0..3 {
                transfers.moved(1 << 20);
                sleep(QUIET / 2).await;
            }
        };
        let (result, ()) = tokio::join!(over(), more);
        result.unwrap();
        assert!(start.elapsed() >= QUIET * 2, "it was still moving");

        transfers.moved(1 << 20);
        assert!(over().await.is_err(), "only once for each transfer");
    }
}
