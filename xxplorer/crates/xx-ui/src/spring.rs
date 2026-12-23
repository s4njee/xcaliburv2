//! Spring-loaded targets while dragging files (polish backlog B9), as in Dolphin: hold a drag
//! over a folder, a Places entry or a tab for [`delay`] and it opens, so files can be dropped
//! deep inside without letting go. If the drag then ends without a drop (Escape, or released
//! where nothing accepts it), whatever sprang open goes back to where it was.
//!
//! Works for drags from xxplorer itself ([`crate::shell::DragFiles`]) and from other apps
//! (GPUI's `ExternalPaths`, which Wayland drags arrive as): both raise drag-move events.

use std::time::Duration;

use gpui::{App, AsyncApp, Bounds, Global, Pixels, Point};

/// How long to hold; `None` when it is turned off (S22).
pub fn delay(cx: &App) -> Option<Duration> {
    crate::settings::general(cx).spring_loading.delay()
}
/// How often to look whether the drag that sprang something has ended.
const WATCH: Duration = Duration::from_millis(100);

/// The hover state for one set of targets (a pane's folders and Places, or the tab strip).
pub struct Spring<T> {
    target: Option<(T, Bounds<Pixels>)>,
    /// Bumped on every change, so a timer that fires late knows it is stale.
    generation: u64,
}

impl<T> Default for Spring<T> {
    fn default() -> Self {
        Self {
            target: None,
            generation: 0,
        }
    }
}

impl<T: PartialEq + Clone> Spring<T> {
    /// A drag moved; `bounds` are `target`'s. Returns the generation to arm a timer for when
    /// the pointer has just entered `target`.
    pub fn moved(
        &mut self,
        target: T,
        bounds: Bounds<Pixels>,
        pointer: Point<Pixels>,
    ) -> Option<u64> {
        let inside = bounds.contains(&pointer);
        // The same folder can be a target twice (a Places entry and a listing row): its
        // bounds tell the elements apart.
        let current = self
            .target
            .as_ref()
            .is_some_and(|(t, b)| *t == target && *b == bounds);
        match (inside, current) {
            (true, false) => {
                self.target = Some((target, bounds));
                self.generation += 1;
                xx_sys::feedback::tap();
                Some(self.generation)
            }
            (false, true) => {
                self.target = None;
                self.generation += 1;
                None
            }
            _ => None,
        }
    }

    /// The timer armed at `generation` fired: the target to open, if the pointer stayed on it
    /// (checked again here: a row that scrolled away never reports the pointer leaving).
    pub fn fire(&mut self, generation: u64, pointer: Point<Pixels>) -> Option<T> {
        if generation != self.generation {
            return None;
        }
        self.generation += 1;
        self.target
            .take()
            .filter(|(_, bounds)| bounds.contains(&pointer))
            .map(|(target, _)| target)
    }

    /// The target the pointer is on now, if any (B18's drag cursor).
    pub fn current(&self) -> Option<&T> {
        self.target.as_ref().map(|(target, _)| target)
    }

    pub fn clear(&mut self) {
        self.target = None;
        self.generation += 1;
    }
}

/// Whether the current drag has been dropped somewhere in xxplorer.
#[derive(Default)]
pub struct DragSession {
    dropped: bool,
}
impl Global for DragSession {}

/// A drop target accepted files: spring-opened places stay open.
pub fn mark_dropped(cx: &mut App) {
    cx.default_global::<DragSession>().dropped = true;
}

/// Something sprang open: forget earlier drops, so this drag's end is judged on its own.
pub fn start_session(cx: &mut App) {
    cx.default_global::<DragSession>().dropped = false;
}

/// Wait until the drag is over; true when it ended in a drop.
pub async fn drag_ended(cx: &mut AsyncApp) -> bool {
    loop {
        cx.background_executor().timer(WATCH).await;
        let over = cx.update(|cx| (!cx.has_active_drag()).then(|| dropped(cx)));
        if let Some(dropped) = over {
            return dropped;
        }
    }
}

fn dropped(cx: &App) -> bool {
    cx.try_global::<DragSession>().is_some_and(|s| s.dropped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    fn row(y: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(0.), px(y)), size(px(100.), px(32.)))
    }

    #[test]
    fn entering_arms_and_staying_fires() {
        let mut spring = Spring::default();
        let armed = spring.moved("a", row(0.), point(px(5.), px(5.))).unwrap();
        // More moves inside the same row don't re-arm.
        assert_eq!(spring.moved("a", row(0.), point(px(9.), px(9.))), None);
        // Other rows, pointer not on them: no effect.
        assert_eq!(spring.moved("b", row(32.), point(px(9.), px(9.))), None);
        assert_eq!(spring.fire(armed, point(px(9.), px(9.))), Some("a"));
        assert_eq!(
            spring.fire(armed, point(px(9.), px(9.))),
            None,
            "fires once"
        );
        // The row moved away under a still pointer (scrolling): nothing opens.
        let moved = spring.moved("c", row(64.), point(px(5.), px(70.))).unwrap();
        assert_eq!(spring.fire(moved, point(px(5.), px(10.))), None);
    }

    #[test]
    fn the_same_folder_in_two_places_does_not_cancel_itself() {
        let mut spring = Spring::default();
        let place = Bounds::new(point(px(8.), px(112.)), size(px(203.), px(32.)));
        let armed = spring
            .moved("docs", place, point(px(77.), px(128.)))
            .unwrap();
        // The listing's row for the same folder sees the pointer outside it.
        assert_eq!(
            spring.moved("docs", row(132.), point(px(77.), px(128.))),
            None
        );
        assert_eq!(spring.fire(armed, point(px(77.), px(128.))), Some("docs"));
    }

    #[test]
    fn leaving_or_moving_on_cancels_the_timer() {
        let mut spring = Spring::default();
        let first = spring.moved("a", row(0.), point(px(5.), px(5.))).unwrap();
        assert_eq!(spring.moved("a", row(0.), point(px(5.), px(40.))), None);
        assert_eq!(
            spring.fire(first, point(px(5.), px(5.))),
            None,
            "left the row"
        );
        let again = spring.moved("a", row(0.), point(px(5.), px(5.))).unwrap();
        let next = spring.moved("b", row(32.), point(px(5.), px(40.))).unwrap();
        // "a" never saw the pointer leave (b's event came first), but b took over.
        assert_eq!(spring.fire(again, point(px(5.), px(40.))), None);
        assert_eq!(spring.fire(next, point(px(5.), px(40.))), Some("b"));
    }
}
