//! Calls that may never return (share backlog N9). A call into a network mount whose server
//! has stopped answering can sit in uninterruptible sleep for minutes, deaf to signals
//! (`spikes/shares/RESULTS.md` finding 5). Such a call runs on a thread of its own; the caller
//! waits up to a deadline and then gives up on it. The thread is abandoned, never joined: it
//! ends by itself if the server comes back.

use std::sync::mpsc;
use std::time::Duration;

/// Run `work` on its own thread and wait up to `deadline` for it. `None` when it didn't finish
/// in time (or the thread couldn't start).
pub fn within<T: Send + 'static>(
    deadline: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("xxplorer-share-call".into())
        .spawn(move || {
            let _ = tx.send(work());
        })
        .ok()?;
    rx.recv_timeout(deadline).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_quick_call_answers() {
        assert_eq!(within(Duration::from_secs(5), || 6 * 7), Some(42));
    }

    #[test]
    fn a_stuck_call_is_given_up_on() {
        let started = Instant::now();
        let stuck = within(Duration::from_millis(100), || {
            std::thread::sleep(Duration::from_secs(30));
            1
        });
        assert_eq!(stuck, None);
        assert!(started.elapsed() < Duration::from_secs(5), "not joined");
    }
}
