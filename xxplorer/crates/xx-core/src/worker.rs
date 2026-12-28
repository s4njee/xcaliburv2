//! Calls that may never return (share backlog N9). A call into a network mount whose server
//! has stopped answering can sit in uninterruptible sleep for minutes, deaf to signals
//! (`spikes/shares/RESULTS.md` finding 5). Such a call runs on a thread of its own; the caller
//! waits up to a deadline and then gives up on it. The thread is abandoned, never joined: it
//! ends by itself if the server comes back. Windows can be asked to end the call, which also lets
//! go of the share (WIN-L03).

use std::io;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

/// Run `work` on its own thread and wait up to `deadline` for it. `None` when it didn't finish
/// in time (or the thread couldn't start).
pub fn within<T: Send + 'static>(
    deadline: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = mpsc::sync_channel(1);
    let _call = start("xxplorer-share-call", move || {
        let _ = tx.send(work());
    })
    .ok()?;
    rx.recv_timeout(deadline).ok()
}

/// A call on a thread of its own. Dropping this gives up on it.
pub struct Call(#[cfg_attr(not(windows), expect(dead_code))] JoinHandle<()>);

/// Run `work` on a thread of its own, for as long as somebody keeps the [`Call`]. After that a
/// file operation it is waiting for fails on Windows; `work` should end then.
pub fn start(name: &str, work: impl FnOnce() + Send + 'static) -> io::Result<Call> {
    let thread = std::thread::Builder::new().name(name.into());
    thread.spawn(work).map(Call)
}

#[cfg(windows)]
impl Drop for Call {
    fn drop(&mut self) {
        // Nothing to do if it isn't waiting for a file, or has ended.
        xx_winapi::cancel::blocked_io(&self.0);
    }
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

    /// A pipe that nobody writes to stands in for a server that doesn't answer.
    #[cfg(windows)]
    #[test]
    fn a_blocked_read_ends_when_it_is_given_up_on() {
        use std::io::Read;
        let (mut reader, writer) = std::io::pipe().unwrap();
        let (tx, rx) = mpsc::channel();
        let call = start("blocked", move || {
            let _ = tx.send(reader.read(&mut [0]).map_err(|error| error.raw_os_error()));
        })
        .unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        drop(call);
        let ended = rx.recv_timeout(Duration::from_secs(5)).expect("it ended");
        // ERROR_OPERATION_ABORTED
        assert_eq!(ended, Err(Some(995)));
        drop(writer);
    }
}
