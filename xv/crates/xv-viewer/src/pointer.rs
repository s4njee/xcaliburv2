//! Cursor confinement and raw relative input for play sessions.

use std::time::{Duration, Instant};

use winit::window::{CursorGrabMode, Window};

#[derive(Default)]
pub(crate) struct Pointer {
    pub wanted: bool,
    pub grabbed: bool,
    attempted: bool,
    remainder: (f64, f64),
    pending: (i32, i32),
    pub deadline: Option<Instant>,
    pub escape_since: Option<Instant>,
}

impl Pointer {
    pub(crate) fn sync(&mut self, window: &Window, allowed: bool) {
        let want = self.wanted && allowed;
        if want == self.attempted {
            return;
        }
        self.attempted = want;
        if want {
            match window
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|_| window.set_cursor_grab(CursorGrabMode::Confined))
            {
                Ok(()) => {
                    window.set_cursor_visible(false);
                    self.grabbed = true;
                    tracing::debug!("pointer captured for relative input");
                }
                Err(error) => tracing::warn!(%error, "could not capture the pointer"),
            }
        } else {
            self.release(window);
        }
    }

    pub(crate) fn release(&mut self, window: &Window) {
        if self.grabbed {
            let _ = window.set_cursor_grab(CursorGrabMode::None);
            window.set_cursor_visible(true);
            tracing::debug!("pointer released");
        }
        self.grabbed = false;
        self.attempted = false;
        self.escape_since = None;
        self.remainder = (0.0, 0.0);
        self.pending = (0, 0);
        self.deadline = None;
    }

    // Return the previous batch early if adding this event would overflow a wire count.
    pub(crate) fn motion(&mut self, (dx, dy): (f64, f64), now: Instant) -> Option<(i32, i32)> {
        fn axis(remainder: &mut f64, delta: f64) -> i32 {
            if !delta.is_finite() {
                return 0;
            }
            let total = (*remainder + delta).clamp(f64::from(i32::MIN), f64::from(i32::MAX));
            let counts = total as i32;
            *remainder = total - f64::from(counts);
            counts
        }
        let dx = axis(&mut self.remainder.0, dx);
        let dy = axis(&mut self.remainder.1, dy);
        if (dx, dy) == (0, 0) {
            return None;
        }
        let mut overflow = None;
        if let (Some(x), Some(y)) = (
            self.pending.0.checked_add(dx),
            self.pending.1.checked_add(dy),
        ) {
            self.pending = (x, y);
        } else {
            overflow = self.take_motion();
            self.pending = (dx, dy);
        }
        self.deadline.get_or_insert(now + Duration::from_millis(1));
        overflow
    }

    pub(crate) fn take_motion(&mut self) -> Option<(i32, i32)> {
        self.deadline = None;
        let batch = std::mem::take(&mut self.pending);
        (batch != (0, 0)).then_some(batch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_ten_thousand_counts_through_fractional_samples() {
        let mut pointer = Pointer::default();
        let now = Instant::now();
        let mut total = (0, 0);
        for i in 0..10_000 {
            for _ in 0..4 {
                assert_eq!(pointer.motion((0.25, -0.25), now), None);
            }
            assert_eq!(pointer.deadline, Some(now + Duration::from_millis(1)));
            if i % 16 == 15 {
                let (x, y) = pointer.take_motion().unwrap();
                total.0 += x;
                total.1 += y;
            }
        }
        assert_eq!(total, (10_000, -10_000));
    }
}
