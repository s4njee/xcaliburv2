//! Work on threads whose results come back in the order it was given.

use std::collections::BTreeMap;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Asks whether to go on. Long work calls it every few tens of milliseconds.
pub(crate) type Check<'a> = &'a mut dyn FnMut() -> io::Result<()>;
/// What one thread does with each piece, with the state that it keeps.
pub(crate) type Work<I, O> = Box<dyn FnMut(I, Check<'_>) -> io::Result<O> + Send>;
type Make<I, O> = Box<dyn Fn() -> io::Result<Work<I, O>> + Send>;

/// Runs work on up to a number of threads, which start when there are two pieces to work on.
pub(crate) struct Ordered<I, O> {
    make: Make<I, O>,
    threads: usize,
    here: Option<Work<I, O>>,
    pool: Option<Pool<I, O>>,
    /// Pieces given, and results taken.
    given: u64,
    taken: u64,
    /// Results that nobody took yet.
    waiting: BTreeMap<u64, io::Result<O>>,
}

struct Pool<I, O> {
    jobs: Option<SyncSender<(u64, I)>>,
    done: Receiver<(u64, io::Result<O>)>,
    /// Set when the results are no longer wanted.
    given_up: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
}

impl<I: Send + 'static, O: Send + 'static> Ordered<I, O> {
    pub(crate) fn new(
        threads: usize,
        make: impl Fn() -> io::Result<Work<I, O>> + Send + 'static,
    ) -> Self {
        Self {
            make: Box::new(make),
            threads,
            here: None,
            pool: None,
            given: 0,
            taken: 0,
            waiting: BTreeMap::new(),
        }
    }

    pub(crate) fn limit_threads(&mut self, threads: usize) {
        self.threads = self.threads.min(threads);
    }

    pub(crate) fn given(&self) -> u64 {
        self.given
    }

    /// Whether results should be taken before more is given: every thread is busy, and two pieces
    /// are ready for the next free one. This bounds the memory in use.
    pub(crate) fn is_full(&self) -> bool {
        let limit = if self.pool.is_some() {
            self.threads as u64 + 2
        } else {
            1
        };
        self.given - self.taken >= limit
    }

    /// Work on `input`: here if there is one thread, or if it is the first piece and the `last`.
    pub(crate) fn give(&mut self, input: I, last: bool) -> io::Result<()> {
        let number = self.given;
        if self.pool.is_none() && (self.threads <= 1 || (last && number == 0)) {
            if self.here.is_none() {
                self.here = Some((self.make)()?);
            }
            let work = self.here.as_mut().expect("made above");
            let result = work(input, &mut crate::check_interrupt);
            self.given += 1;
            self.waiting.insert(number, result);
            return Ok(());
        }
        if self.pool.is_none() {
            self.pool = Some(Pool::new(self.threads, &self.make)?);
        }
        let jobs = self.pool.as_ref().and_then(|pool| pool.jobs.as_ref());
        jobs.expect("open until drop")
            .send((number, input))
            .map_err(|_| stopped())?;
        self.given += 1;
        Ok(())
    }

    /// The next result, in the order of the pieces, if it is there.
    pub(crate) fn ready(&mut self) -> Option<io::Result<O>> {
        if let Some(pool) = &self.pool {
            self.waiting.extend(pool.done.try_iter());
        }
        let result = self.waiting.remove(&self.taken)?;
        self.taken += 1;
        Some(result)
    }

    /// Wait for the next result. `None` when every result is taken.
    pub(crate) fn next(&mut self) -> io::Result<Option<O>> {
        if self.taken == self.given {
            return Ok(None);
        }
        loop {
            if let Some(result) = self.ready() {
                return result.map(Some);
            }
            crate::check_interrupt()?;
            let pool = self.pool.as_ref().expect("results come at once without");
            match pool.done.recv_timeout(Duration::from_millis(20)) {
                Ok((number, result)) => {
                    self.waiting.insert(number, result);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(stopped()),
            }
        }
    }
}

fn stopped() -> io::Error {
    io::Error::other("the compression threads stopped")
}

impl<I: Send + 'static, O: Send + 'static> Pool<I, O> {
    fn new(threads: usize, make: &Make<I, O>) -> io::Result<Self> {
        let (jobs, queue) = sync_channel::<(u64, I)>(threads);
        let (finished, done) = channel();
        let queue = Arc::new(Mutex::new(queue));
        let mut pool = Self {
            jobs: Some(jobs),
            done,
            given_up: Arc::default(),
            workers: Vec::with_capacity(threads),
        };
        for _ in 0..threads {
            let queue = Arc::clone(&queue);
            let finished = finished.clone();
            let given_up = Arc::clone(&pool.given_up);
            let mut work = make()?;
            let worker = thread::Builder::new()
                .name("xc-codec".into())
                .spawn(move || {
                    loop {
                        let job = queue.lock().map(|queue| queue.recv());
                        let Ok(Ok((number, input))) = job else {
                            return;
                        };
                        let mut check = || {
                            if given_up.load(Ordering::Relaxed) {
                                return Err(io::Error::other("the result is no longer wanted"));
                            }
                            Ok(())
                        };
                        // Without an answer, whoever waits for this piece would wait forever.
                        let result = catch_unwind(AssertUnwindSafe(|| work(input, &mut check)))
                            .unwrap_or_else(|_| Err(stopped()));
                        if finished.send((number, result)).is_err() {
                            return;
                        }
                    }
                })?;
            pool.workers.push(worker);
        }
        Ok(pool)
    }
}

/// Ends the threads. What has not come back is given up.
impl<I, O> Drop for Pool<I, O> {
    fn drop(&mut self) {
        self.given_up.store(true, Ordering::Relaxed);
        self.jobs = None;
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn squares(threads: usize) -> Ordered<u64, u64> {
        Ordered::new(threads, || {
            Ok(Box::new(|n, _| {
                // Later pieces finish first.
                thread::sleep(Duration::from_millis(20 / (n + 1)));
                match n {
                    7 => Err(io::Error::other("seven")),
                    8 => panic!("eight"),
                    n => Ok(n * n),
                }
            }))
        })
    }

    #[test]
    fn results_keep_their_order_and_errors_their_place() {
        for threads in [1, 2, 5] {
            let mut work = squares(threads);
            let mut seen = Vec::new();
            for n in 0..7 {
                while work.is_full() {
                    seen.push(work.next().unwrap().unwrap());
                }
                work.give(n, n == 6).unwrap();
            }
            while let Some(result) = work.next().unwrap() {
                seen.push(result);
            }
            assert_eq!(seen, [0, 1, 4, 9, 16, 25, 36], "{threads}");
        }
        let mut work = squares(3);
        for n in [6, 7, 9] {
            work.give(n, false).unwrap();
        }
        assert_eq!(work.next().unwrap(), Some(36));
        assert_eq!(work.next().unwrap_err().to_string(), "seven");
        assert_eq!(work.next().unwrap(), Some(81));
        assert_eq!(work.next().unwrap(), None);
    }

    #[test]
    fn a_panic_is_an_error_and_not_a_wait_without_end() {
        let mut work = squares(2);
        work.give(8, false).unwrap();
        work.give(1, false).unwrap();
        assert!(work.next().is_err());
        assert_eq!(work.next().unwrap(), Some(1));
    }

    #[test]
    fn a_single_piece_starts_no_thread() {
        let mut work = squares(4);
        work.give(3, true).unwrap();
        assert!(work.pool.is_none());
        assert_eq!(work.next().unwrap(), Some(9));
    }
}
