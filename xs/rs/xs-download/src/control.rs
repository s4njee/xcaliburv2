//! One download's pause, resume and cancel, shared by its streams and whoever started it.
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::Failure;

/// Pauses, resumes and cancels one download. Clones control the same download; another
/// download, even in the same process, has its own and never notices.
#[derive(Clone, Default)]
pub struct Control(Arc<Inner>);

#[derive(Default)]
struct Inner {
    paused: AtomicBool,
    cancelled: AtomicBool,
    /// Held only to wait on `changed`; the flags themselves are atomics.
    lock: Mutex<()>,
    changed: Condvar,
}

impl Control {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stops the streams, also those waiting for the server. Their connections close; what they received stays,
    /// and they pick up from there on [`resume`](Self::resume).
    pub fn pause(&self) {
        self.set(&self.0.paused, true);
    }

    pub fn resume(&self) {
        self.set(&self.0.paused, false);
    }

    /// Ends the download with [`Error::Cancelled`](crate::Error::Cancelled). A paused download
    /// ends too. What was received stays staged for the next run, as after Ctrl-C.
    pub fn cancel(&self) {
        self.set(&self.0.cancelled, true);
    }

    pub fn is_paused(&self) -> bool {
        self.0.paused.load(Relaxed)
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Relaxed)
    }

    fn set(&self, flag: &AtomicBool, value: bool) {
        let _guard = self.0.lock.lock().unwrap_or_else(|e| e.into_inner());
        flag.store(value, Relaxed);
        self.0.changed.notify_all();
    }

    /// For a stream between reads: a pause ends its request, to be made again on resume.
    pub(crate) fn check(&self) -> Result<(), Failure> {
        if self.is_cancelled() {
            Err(Failure::Interrupted)
        } else if self.is_paused() {
            Err(Failure::Paused)
        } else {
            Ok(())
        }
    }

    /// For local work, and before a request: waits out a pause.
    pub(crate) fn wait(&self) -> Result<(), Failure> {
        let mut guard = self.0.lock.lock().unwrap_or_else(|e| e.into_inner());
        while self.is_paused() && !self.is_cancelled() {
            guard = self.0.changed.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
        drop(guard);
        if self.is_cancelled() {
            Err(Failure::Interrupted)
        } else {
            Ok(())
        }
    }

    /// Sleeps for `delay`, or less if the download is cancelled. A pause during the sleep is
    /// waited out after it.
    pub(crate) fn sleep(&self, delay: Duration) -> Result<(), Failure> {
        let until = Instant::now() + delay;
        let mut guard = self.0.lock.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            if self.is_cancelled() {
                break;
            }
            guard = self.0.changed.wait_timeout(guard, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        drop(guard);
        self.wait()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pause_holds_until_resumed_and_cancel_ends_it() {
        let control = Control::new();
        assert!(control.check().is_ok());
        control.pause();
        assert!(matches!(control.check(), Err(Failure::Paused)));
        let waiter = {
            let control = control.clone();
            std::thread::spawn(move || control.wait().is_ok())
        };
        std::thread::sleep(Duration::from_millis(30));
        assert!(!waiter.is_finished(), "wait returned during the pause");
        control.resume();
        assert!(waiter.join().unwrap());

        control.pause();
        let waiter = {
            let control = control.clone();
            std::thread::spawn(move || matches!(control.wait(), Err(Failure::Interrupted)))
        };
        control.cancel();
        assert!(waiter.join().unwrap());
        assert!(matches!(control.check(), Err(Failure::Interrupted)));
    }

    #[test]
    fn controls_are_separate() {
        let (one, two) = (Control::new(), Control::new());
        one.cancel();
        two.pause();
        assert!(one.is_cancelled() && !one.is_paused());
        assert!(two.is_paused() && !two.is_cancelled());
    }

    #[test]
    fn cancel_cuts_a_sleep_short() {
        let control = Control::new();
        let other = control.clone();
        let started = Instant::now();
        let sleeper = std::thread::spawn(move || other.sleep(Duration::from_secs(30)));
        std::thread::sleep(Duration::from_millis(20));
        control.cancel();
        assert!(matches!(sleeper.join().unwrap(), Err(Failure::Interrupted)));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
