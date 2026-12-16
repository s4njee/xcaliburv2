//! One uploader per remote worker. Its in-flight upload counts against
//! the queue limit. Ready chunks don't take a CPU slot until a lane pops one.
use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use xdis_jobs::CancelToken;

pub(super) struct Buffer<T> {
    limit: usize,
    state: Mutex<State<T>>,
    update: Condvar,
}

struct State<T> {
    ready: VecDeque<T>,
    primed: bool,
    closed: bool,
}

impl<T> Buffer<T> {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            limit,
            state: Mutex::new(State {
                ready: VecDeque::new(),
                primed: false,
                closed: false,
            }),
            update: Condvar::new(),
        }
    }

    pub(super) fn prime(&self) {
        let mut state = self.state.lock().unwrap();
        if !state.primed {
            state.primed = true;
            self.update.notify_all();
        }
    }

    pub(super) fn can_stage(&self, cancel: &CancelToken) -> bool {
        let mut state = self.state.lock().unwrap();
        while !cancel.is_cancelled() && !state.closed {
            if state.primed && state.ready.len() < self.limit {
                return true;
            }
            state = self
                .update
                .wait_timeout(state, Duration::from_millis(100))
                .unwrap()
                .0;
        }
        false
    }

    pub(super) fn push(&self, item: T) {
        let mut state = self.state.lock().unwrap();
        debug_assert!(state.ready.len() < self.limit);
        state.ready.push_back(item);
        self.update.notify_all();
    }

    pub(super) fn take(&self, cancel: &CancelToken) -> Option<T> {
        let mut state = self.state.lock().unwrap();
        while !cancel.is_cancelled() {
            if let Some(item) = state.ready.pop_front() {
                self.update.notify_all();
                return Some(item);
            }
            if state.closed {
                return None;
            }
            state = self
                .update
                .wait_timeout(state, Duration::from_millis(100))
                .unwrap()
                .0;
        }
        None
    }

    pub(super) fn close_on_drop(&self) -> Close<'_, T> {
        Close(self)
    }
}

pub(super) struct Close<'a, T>(&'a Buffer<T>);

impl<T> Drop for Close<'_, T> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().closed = true;
        self.0.update.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn backpressure_and_drain_after_producer_exits() {
        let buffer = Buffer::new(2);
        let cancel = CancelToken::new();
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let _close = buffer.close_on_drop();
                for i in 0..3 {
                    assert!(buffer.can_stage(&cancel));
                    buffer.push(i);
                    tx.send(i).unwrap();
                }
            });
            assert!(rx.try_recv().is_err());
            buffer.prime();
            assert_eq!(rx.recv().unwrap(), 0);
            assert_eq!(rx.recv().unwrap(), 1);
            assert!(rx.try_recv().is_err());
            assert_eq!(buffer.take(&cancel), Some(0));
            assert_eq!(rx.recv().unwrap(), 2);
            assert_eq!(buffer.take(&cancel), Some(1));
            assert_eq!(buffer.take(&cancel), Some(2));
            assert_eq!(buffer.take(&cancel), None);
        });
    }

    #[test]
    fn cancellation_unblocks_waiters() {
        let buffer: Buffer<()> = Buffer::new(1);
        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(!buffer.can_stage(&cancel));
        assert_eq!(buffer.take(&cancel), None);
    }
}
