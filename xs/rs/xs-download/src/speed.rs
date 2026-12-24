//! One speed limit over every stream that shares it.
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::{Control, Failure};

/// How often a stream waiting for its turn looks whether its download was paused or cancelled.
const LOOK: Duration = Duration::from_millis(100);
/// Time not used is lost after this long, so a pause isn't followed by a burst.
const SAVED: Duration = Duration::from_millis(100);

/// The most bytes per second for all the downloads that have it in their
/// [`Settings::speed`](crate::Settings::speed), together. It can change while they run.
#[derive(Debug, Default)]
pub struct SpeedLimit {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct State {
    /// Bytes per second; none is no limit.
    rate: Option<u64>,
    /// When what was read so far is paid for.
    paid: Option<Instant>,
}

impl State {
    /// How long before the next read.
    fn left(&self, now: Instant) -> Option<Duration> {
        self.rate?;
        self.paid?.checked_duration_since(now).filter(|left| !left.is_zero())
    }

    fn charge(&mut self, bytes: usize, now: Instant) {
        let Some(rate) = self.rate else { return };
        let earliest = now.checked_sub(SAVED).unwrap_or(now);
        let from = self.paid.map_or(earliest, |paid| paid.max(earliest));
        self.paid = Some(from + Duration::from_secs_f64(bytes as f64 / rate as f64));
    }
}

impl SpeedLimit {
    /// `None` and 0 are no limit.
    pub fn new(bytes_per_second: Option<u64>) -> Self {
        let limit = Self::default();
        limit.set(bytes_per_second);
        limit
    }

    /// Applies to running downloads at once.
    pub fn set(&self, bytes_per_second: Option<u64>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let rate = bytes_per_second.filter(|&rate| rate > 0);
        if state.rate != rate {
            *state = State { rate, paid: None };
            self.changed.notify_all();
        }
    }

    /// Waits for this stream's turn, and says how much it may read: little enough that a slow
    /// limit still lets every stream read often. Pause and cancel end the wait, before anything
    /// was read.
    pub(crate) fn turn(&self, control: &Control, most: usize) -> Result<usize, Failure> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(left) = state.left(Instant::now()) {
            state = self.changed.wait_timeout(state, left.min(LOOK)).unwrap_or_else(|e| e.into_inner()).0;
            control.check()?;
        }
        Ok(state.rate.map_or(most, |rate| most.min((rate / 20).clamp(4 << 10, 1 << 20) as usize)))
    }

    pub(crate) fn charge(&self, bytes: usize) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).charge(bytes, Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 16 streams that read whenever they may, over ten seconds of a clock of its own.
    #[test]
    fn the_average_holds_over_ten_seconds() {
        for rate in [50_000u64, 1_000_000, 80_000_000] {
            let mut state = State { rate: Some(rate), paid: None };
            let chunk = (rate / 20).clamp(4 << 10, 128 << 10) as usize;
            let start = Instant::now();
            let (mut now, mut read) = (start, 0u64);
            while now - start < Duration::from_secs(10) {
                match state.left(now) {
                    Some(left) => now += left,
                    None => {
                        for _ in 0..16 {
                            state.charge(chunk, now);
                            read += chunk as u64;
                        }
                    }
                }
            }
            let average = read as f64 / (now - start).as_secs_f64();
            assert!((average / rate as f64 - 1.).abs() < 0.05, "{average} for {rate}");
        }
    }

    #[test]
    fn an_idle_time_is_not_made_up_for() {
        let mut state = State { rate: Some(1000), paid: None };
        let start = Instant::now();
        state.charge(1000, start);
        let later = start + Duration::from_secs(60);
        assert_eq!(state.left(later), None);
        state.charge(1000, later);
        assert_eq!(state.left(later), Some(Duration::from_millis(900)));
    }

    #[test]
    fn a_wait_ends_when_the_limit_goes_or_the_download_is_paused() {
        let limit = SpeedLimit::new(Some(1));
        limit.charge(1000);
        let control = Control::new();
        std::thread::scope(|s| {
            let waiter = s.spawn(|| limit.turn(&control, 9000).unwrap());
            std::thread::sleep(Duration::from_millis(30));
            assert!(!waiter.is_finished());
            limit.set(None);
            assert_eq!(waiter.join().unwrap(), 9000);
            limit.set(Some(1));
            limit.charge(1000);
            control.pause();
            assert!(matches!(limit.turn(&control, 9000), Err(Failure::Paused)));
        });
    }
}
