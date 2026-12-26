//! What a run can be told while it copies (FEAT-F20): hold, another rate, fewer workers. The
//! full-screen view (tui.rs) asks; the workers, the writer and the reader follow.
//!
//! All of it is this end's own doing, so the other end needs to know nothing of it. A push is
//! held and slowed where it is sent. A pull is held and slowed where it is read, which soon stops
//! the other end's sending: its `--timeout`, if it has one, would then end the copy, so such a
//! pull is left alone.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

use xs_wire::io_control::{IoControl, RateLimiter};

use crate::parallel::MAX_WORKERS;

/// What a worker is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Doing {
    Waiting,
    Listing,
    Reading,
    Writing,
    /// One of those that [`Live::allow`] leaves out.
    Held,
}

struct Connection {
    control: Arc<IoControl>,
    /// This end receives.
    pull: bool,
    /// The rate that the other end keeps to by itself; 0 for none.
    ceiling: u64,
}

pub(crate) struct Live {
    connection: OnceLock<Connection>,
    paused: AtomicBool,
    /// How many workers there are, and how many of them may work.
    workers: AtomicUsize,
    allowed: AtomicUsize,
    doing: [AtomicU8; MAX_WORKERS],
}

impl Live {
    pub fn new() -> Live {
        Live {
            connection: OnceLock::new(),
            paused: AtomicBool::new(false),
            workers: AtomicUsize::new(0),
            allowed: AtomicUsize::new(usize::MAX),
            doing: [const { AtomicU8::new(0) }; MAX_WORKERS],
        }
    }

    /// The connection that the copy goes over. `ceiling`: the `--bwlimit` that the other end of a
    /// pull keeps to.
    pub fn attach(&self, control: &Arc<IoControl>, pull: bool, ceiling: u64) {
        let _ = self.connection.set(Connection { control: control.clone(), pull, ceiling: if pull { ceiling } else { 0 } });
    }

    /// Why the rate can't change and the copy can't be held, if so.
    pub fn refusal(&self) -> Option<&'static str> {
        match self.connection.get() {
            None => Some("the two other computers copy by themselves"),
            Some(connection) if connection.pull && connection.control.timeout() != 0 => {
                Some("with --timeout, the other end would give up")
            }
            Some(_) => None,
        }
    }

    fn limiter(&self) -> Option<&RateLimiter> {
        let connection = self.connection.get().filter(|_| self.refusal().is_none())?;
        Some(if connection.pull { connection.control.reads() } else { connection.control.limiter() })
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Relaxed)
    }

    pub fn pause(&self, paused: bool) -> Result<(), &'static str> {
        let limiter = self.limiter().ok_or_else(|| self.refusal().unwrap_or_default())?;
        if self.paused.swap(paused, Relaxed) != paused {
            limiter.hold(paused);
        }
        Ok(())
    }

    /// Bytes a second, or 0 for no limit.
    pub fn rate(&self) -> u64 {
        let Some(connection) = self.connection.get() else { return 0 };
        match (self.limiter().map_or(0, RateLimiter::rate), connection.ceiling) {
            (0, ceiling) => ceiling,
            (rate, _) => rate,
        }
    }

    /// Copy at `rate` from now on: what it is then, as the other end may keep to less.
    pub fn set_rate(&self, rate: u64) -> Result<u64, &'static str> {
        self.limiter().ok_or_else(|| self.refusal().unwrap_or_default())?;
        let connection = self.connection.get().expect("a limiter has a connection");
        let over = connection.ceiling != 0 && (rate == 0 || rate >= connection.ceiling);
        let rate = if over { 0 } else { rate };
        if connection.pull {
            connection.control.reads().configure(rate);
        } else {
            connection.control.set_rate(rate);
        }
        Ok(self.rate())
    }

    pub fn set_workers(&self, count: usize) {
        self.workers.store(count, Relaxed);
    }

    /// How many workers there are, and how many may work.
    pub fn workers(&self) -> (usize, usize) {
        let all = self.workers.load(Relaxed);
        (all, self.allowed.load(Relaxed).min(all))
    }

    /// Let `count` workers work, at least one: the rest finish what they are at and wait.
    pub fn allow(&self, count: usize) {
        self.allowed.store(count.max(1), Relaxed);
    }

    /// Whether `worker` is to take nothing new now. It asks before it takes a job, so it waits
    /// with nothing in its hands that another worker could be waiting for.
    pub fn holds_back(&self, worker: usize) -> bool {
        worker >= self.allowed.load(Relaxed)
    }

    pub fn is_at(&self, worker: usize, what: Doing) {
        if let Some(doing) = self.doing.get(worker) {
            doing.store(what as u8, Relaxed);
        }
    }

    pub fn doing(&self) -> Vec<Doing> {
        const ALL: [Doing; 5] = [Doing::Waiting, Doing::Listing, Doing::Reading, Doing::Writing, Doing::Held];
        self.doing.iter().take(self.workers.load(Relaxed)).map(|doing| ALL[usize::from(doing.load(Relaxed)).min(4)]).collect()
    }

    /// The copy has ended, well or not: nothing is held back any more, or its last messages would be.
    pub fn end(&self) {
        let _ = self.pause(false);
        self.allowed.store(usize::MAX, Relaxed);
    }
}

/// The rates that the keys step through, in bytes a second.
const STEPS: [u64; 15] = [
    50_000,
    100_000,
    200_000,
    500_000,
    1_000_000,
    2_000_000,
    5_000_000,
    10_000_000,
    20_000_000,
    50_000_000,
    100_000_000,
    200_000_000,
    500_000_000,
    1_000_000_000,
    2_000_000_000,
];

/// The step below `rate`; from no limit (0), the one below `now`, the speed of the copy.
pub(crate) fn slower(rate: u64, now: f64) -> u64 {
    let from = if rate == 0 { now as u64 } else { rate };
    STEPS.iter().rev().find(|&&step| step < from).copied().unwrap_or(STEPS[0])
}

/// The step above `rate`, or 0, no limit, above the last.
pub(crate) fn faster(rate: u64) -> u64 {
    if rate == 0 {
        return 0;
    }
    STEPS.iter().find(|&&step| step > rate).copied().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rate_goes_down_from_the_speed_of_now_and_up_to_no_limit() {
        assert_eq!(slower(0, 30e6), 20_000_000);
        assert_eq!(slower(0, 0.0), 50_000);
        assert_eq!(slower(20_000_000, 0.0), 10_000_000);
        assert_eq!(slower(3 << 20, 0.0), 2_000_000);
        assert_eq!(slower(50_000, 0.0), 50_000);
        assert_eq!(faster(0), 0);
        assert_eq!(faster(10 << 20), 20_000_000);
        assert_eq!(faster(2_000_000_000), 0);
    }

    #[test]
    fn a_push_is_slowed_where_it_is_sent_and_a_pull_where_it_is_read() {
        let (push, pull) = (Arc::new(IoControl::new()), Arc::new(IoControl::new()));
        let live = Live::new();
        assert!(live.pause(true).is_err() && live.set_rate(5).is_err());
        live.attach(&push, false, 0);
        assert_eq!(live.set_rate(1 << 20), Ok(1 << 20));
        assert_eq!((push.rate_limit(), push.reads().rate()), (1 << 20, 0));
        live.pause(true).unwrap();
        assert!(live.paused() && push.limiter().held() && !push.reads().held());
        live.end();
        assert!(!live.paused() && !push.limiter().held());

        let live = Live::new();
        live.attach(&pull, true, 5 << 20);
        assert_eq!(live.rate(), 5 << 20);
        assert_eq!(live.set_rate(1 << 20), Ok(1 << 20));
        assert_eq!((pull.rate_limit(), pull.reads().rate()), (0, 1 << 20));
        // The other end keeps to its own limit.
        assert_eq!(live.set_rate(0), Ok(5 << 20));
        assert_eq!(live.set_rate(50 << 20), Ok(5 << 20));
        pull.configure(0, 30, true);
        assert!(live.pause(true).is_err() && live.set_rate(1).is_err());
    }

    #[test]
    fn one_worker_always_works() {
        let live = Live::new();
        live.set_workers(4);
        assert_eq!(live.workers(), (4, 4));
        live.allow(0);
        assert_eq!(live.workers(), (4, 1));
        assert!(!live.holds_back(0) && live.holds_back(1));
        live.is_at(2, Doing::Writing);
        assert_eq!(live.doing(), [Doing::Waiting, Doing::Waiting, Doing::Writing, Doing::Waiting]);
    }
}
