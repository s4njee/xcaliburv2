//! Cooperative pause and cancel, plus process-wide reservations for filesystems in use.

use std::collections::HashSet;
use std::io;
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum State {
    #[default]
    Running,
    Paused,
    Cancelled,
}

#[derive(Clone, Default)]
pub struct JobControl(Arc<(Mutex<State>, Condvar)>);

impl JobControl {
    pub fn pause(&self) {
        let mut state = self.0.0.lock().unwrap();
        if *state == State::Running {
            *state = State::Paused;
        }
    }

    pub fn resume(&self) {
        let mut state = self.0.0.lock().unwrap();
        if *state == State::Paused {
            *state = State::Running;
            self.0.1.notify_all();
        }
    }

    pub fn cancel(&self) {
        *self.0.0.lock().unwrap() = State::Cancelled;
        self.0.1.notify_all();
    }

    pub fn is_paused(&self) -> bool {
        *self.0.0.lock().unwrap() == State::Paused
    }

    pub fn is_cancelled(&self) -> bool {
        *self.0.0.lock().unwrap() == State::Cancelled
    }

    pub fn check(&self) -> io::Result<()> {
        let state = self.0.0.lock().unwrap();
        let state = self
            .0
            .1
            .wait_while(state, |state| *state == State::Paused)
            .unwrap();
        if *state == State::Cancelled {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "File operation cancelled",
            ))
        } else {
            Ok(())
        }
    }
}

static DEVICES: LazyLock<(Mutex<HashSet<u64>>, Condvar)> = LazyLock::new(Default::default);

pub(crate) struct Reservation(HashSet<u64>);

impl Reservation {
    pub fn acquire(
        devices: HashSet<u64>,
        mut wait: impl FnMut() -> io::Result<()>,
    ) -> io::Result<Self> {
        loop {
            let mut active = DEVICES.0.lock().unwrap();
            if active.is_disjoint(&devices) {
                active.extend(&devices);
                return Ok(Self(devices));
            }
            // The report callback may pause or cancel. Do not hold the global lock across it.
            let _ = DEVICES
                .1
                .wait_timeout(active, Duration::from_millis(50))
                .unwrap();
            wait()?;
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut active = DEVICES.0.lock().unwrap();
        active.retain(|device| !self.0.contains(device));
        DEVICES.1.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_releases_a_paused_check() {
        let control = JobControl::default();
        control.pause();
        let worker = control.clone();
        let task = std::thread::spawn(move || worker.check());
        control.cancel();
        assert!(control.is_cancelled());
        assert_eq!(
            task.join().unwrap().unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn overlapping_devices_wait_while_unrelated_devices_can_run() {
        let one =
            Reservation::acquire(HashSet::from([1001]), || panic!("unexpected queue")).unwrap();
        let two =
            Reservation::acquire(HashSet::from([1002]), || panic!("unexpected queue")).unwrap();
        let blocked = Reservation::acquire(HashSet::from([1001, 1003]), || {
            Err(io::ErrorKind::Interrupted.into())
        });
        assert!(matches!(blocked, Err(err) if err.kind() == io::ErrorKind::Interrupted));
        drop(one);
        drop(two);
        let _free =
            Reservation::acquire(HashSet::from([1001, 1002]), || panic!("unexpected queue"))
                .unwrap();
    }
}
