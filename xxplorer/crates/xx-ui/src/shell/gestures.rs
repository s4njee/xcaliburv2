//! Trackpad gestures (MAC-A7): two fingers sideways go back and forward, a pinch zooms, and a
//! force click opens Quick Look.

use gpui::{Pixels, Point, Styled, TouchPhase, point, px};

/// Fingers must travel this far sideways for the page to turn.
const TURN: f32 = 110.;
/// And be this far along before the arrow shows, so that plain scrolling never flashes it.
const SHOW: f32 = 24.;
/// How much a pinch grows or shrinks things before the next zoom level.
const STEP: f32 = 0.16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Turn {
    Back,
    Forward,
}

/// One scroll of two fingers, from touching down to lifting.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Swipe {
    /// `None` outside a touch (a mouse wheel, or the list coasting after one).
    travel: Option<Point<Pixels>>,
    /// Settled by the first movement: this one scrolls, however it goes on.
    scrolls: bool,
}

impl Swipe {
    /// Returns the page to turn, if this ended a swipe. `blocked`: what is under the pointer
    /// can itself scroll sideways.
    pub(super) fn scroll(
        &mut self,
        phase: TouchPhase,
        delta: Point<Pixels>,
        blocked: bool,
    ) -> Option<Turn> {
        match phase {
            TouchPhase::Started => {
                *self = Swipe {
                    travel: Some(delta),
                    scrolls: blocked,
                };
                None
            }
            TouchPhase::Moved => {
                let travel = self.travel.as_mut()?;
                *travel = point(travel.x + delta.x, travel.y + delta.y);
                let (x, y) = (travel.x.abs(), travel.y.abs());
                if y > px(SHOW) && y * 1.5 > x {
                    self.scrolls = true;
                }
                None
            }
            TouchPhase::Ended => {
                let turn = self.turning().filter(|(_, far)| *far >= 1.);
                *self = Swipe::default();
                turn.map(|(turn, _)| turn)
            }
            TouchPhase::Cancelled => {
                *self = Swipe::default();
                None
            }
        }
    }

    /// Where the fingers are heading and how much of the way they are: 1 is enough.
    pub(super) fn turning(&self) -> Option<(Turn, f32)> {
        let travel = self.travel.filter(|_| !self.scrolls)?;
        if travel.x.abs() < px(SHOW) {
            return None;
        }
        let turn = if travel.x > px(0.) {
            Turn::Back
        } else {
            Turn::Forward
        };
        Some((turn, travel.x.abs() / px(TURN)))
    }
}

/// How far a pinch has gone since the last zoom level.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Pinch(f32);

impl Pinch {
    /// The zoom levels this movement is worth.
    pub(super) fn levels(&mut self, phase: TouchPhase, delta: f32) -> i32 {
        if phase == TouchPhase::Started {
            self.0 = 0.;
        }
        self.0 += delta;
        let levels = (self.0 / STEP).trunc();
        self.0 -= levels * STEP;
        levels as i32
    }
}

/// On the Mac a list scrolls up and down only with fingers moving up and down; GPUI otherwise
/// turns a purely sideways movement, a swipe, into scrolling.
pub(super) fn up_and_down(mut list: gpui::UniformList) -> gpui::UniformList {
    if crate::words::MAC {
        list.style().restrict_scroll_to_axis = Some(true);
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(steps: &[(f32, f32)], blocked: bool) -> Option<Turn> {
        let mut swipe = Swipe::default();
        assert_eq!(
            swipe.scroll(TouchPhase::Started, Point::default(), blocked),
            None
        );
        for (x, y) in steps {
            let turned = swipe.scroll(TouchPhase::Moved, point(px(*x), px(*y)), false);
            assert_eq!(turned, None, "only lifting the fingers turns the page");
        }
        let turn = swipe.scroll(TouchPhase::Ended, Point::default(), false);
        // Coasting afterwards is no touch.
        swipe.scroll(TouchPhase::Moved, point(px(500.), px(0.)), false);
        assert_eq!(swipe.turning(), None);
        turn
    }

    #[test]
    fn sideways_turns_the_page() {
        assert_eq!(run(&[(60., 4.), (70., 3.)], false), Some(Turn::Back));
        assert_eq!(run(&[(-60., 4.), (-70., 3.)], false), Some(Turn::Forward));
    }

    #[test]
    fn a_short_swipe_or_a_change_of_mind_does_not() {
        assert_eq!(run(&[(50., 0.)], false), None);
        assert_eq!(run(&[(150., 0.), (-100., 0.)], false), None);
    }

    #[test]
    fn scrolling_never_does() {
        assert_eq!(run(&[(20., 60.), (200., 0.)], false), None);
        assert_eq!(run(&[(0., 300.)], false), None);
        assert_eq!(run(&[(300., 0.)], true), None, "columns scroll sideways");
        // A mouse wheel has no beginning.
        let mut wheel = Swipe::default();
        wheel.scroll(TouchPhase::Moved, point(px(900.), px(0.)), false);
        assert_eq!(wheel, Swipe::default());
    }

    #[test]
    fn a_pinch_zooms_in_steps_and_back() {
        let mut pinch = Pinch::default();
        let spread: i32 = (0..10).map(|_| pinch.levels(TouchPhase::Moved, 0.05)).sum();
        assert_eq!(spread, 3);
        assert_eq!(pinch.levels(TouchPhase::Started, -0.5), -3);
    }
}
