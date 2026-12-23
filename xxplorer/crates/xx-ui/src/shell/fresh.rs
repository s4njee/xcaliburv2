//! Items that appear or change while you watch glow briefly (backlog-ui.md UI-25), so a
//! finished download, a pasted file or an item another app wrote shows where it landed.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{
    Animation, AnimationExt, AnyElement, App, Context, ElementId, IntoElement, Pixels, Styled, div,
};

use super::Shell;
use crate::theme::Palette;

/// How long the glow takes to fade.
pub(super) const GLOW: Duration = Duration::from_millis(1600);
/// A file that keeps changing (a log, a download in progress) glows once in this long.
const AGAIN: Duration = Duration::from_secs(10);

/// More items than this changing at once don't glow: that would point at nothing, and each glow
/// has a timer of its own.
pub(super) const MOST: usize = 200;

/// Glowing and recently glowed items: path → (serial, when).
pub(super) type Fresh = std::collections::HashMap<PathBuf, (u64, Instant)>;

/// What the watcher's news about one item means for the glow: `Some(true)` it appeared,
/// `Some(false)` it changed, `None` nothing to show. `before` and `after` are the listed
/// (modified, size) of the item, if it was listed.
pub(super) fn news<T: PartialEq>(before: Option<T>, after: T) -> Option<bool> {
    match before {
        None => Some(true),
        Some(before) if before != after => Some(false),
        Some(_) => None,
    }
}

impl Shell {
    /// Glow `path`: it appeared (`new`), or changed and hasn't glowed in the last few seconds.
    pub(super) fn mark_fresh(&mut self, path: PathBuf, new: bool, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.fresh
            .retain(|_, (_, at)| now.duration_since(*at) < AGAIN);
        if !new && self.fresh.contains_key(&path) {
            return;
        }
        self.fresh_serial += 1;
        self.fresh.insert(path, (self.fresh_serial, now));
        // Once more when it's over, to drop the layer.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(GLOW).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// The glow over `path`'s row or tile, under its contents: the accent, fading out (or
    /// steady, then gone, with animations off).
    pub(super) fn fresh_glow(
        &self,
        path: &Path,
        radius: Pixels,
        p: Palette,
        cx: &App,
    ) -> Option<AnyElement> {
        let (serial, at) = self.fresh.get(path)?;
        if at.elapsed() >= GLOW {
            return None;
        }
        let layer = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .rounded(radius)
            .bg(p.accent.opacity(0.3));
        let ms = crate::plasma::animation_ms(GLOW.as_millis() as f32, cx);
        if ms <= 0. {
            return Some(layer.into_any_element());
        }
        let fade = Animation::new(Duration::from_millis(ms as u64)).with_easing(gpui::ease_in_out);
        Some(
            layer
                .with_animation(
                    ElementId::NamedInteger("fresh".into(), *serial),
                    fade,
                    |layer, t| layer.opacity(1. - t),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn new_and_changed_items_glow_but_untouched_ones_do_not() {
        assert_eq!(super::news(None, (1, 10)), Some(true));
        assert_eq!(super::news(Some((1, 10)), (2, 10)), Some(false));
        assert_eq!(super::news(Some((1, 10)), (1, 12)), Some(false));
        assert_eq!(super::news(Some((1, 10)), (1, 10)), None);
    }
}
