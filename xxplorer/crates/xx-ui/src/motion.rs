//! The window's few transitions (polish backlog B26): the sidebar sliding in and out, a view
//! switch fading in, and zoom easing between sizes. Each lasts one of mkit's motion tokens,
//! which the high-contrast theme sets to 0, scaled by the desktop's animation speed, which is 0
//! when the desktop asks for reduced motion (Plasma's "Instant", the Mac's Reduce motion).

use std::time::Duration;

use gpui::App;
use mkit::core::theme::{MotionTokens, Theme};

/// How long a transition of this kind lasts here, or None for none at all.
pub fn duration(token: fn(&MotionTokens) -> u16, cx: &App) -> Option<Duration> {
    let ms = cx
        .try_global::<Theme>()
        .map_or(0, |theme| token(&theme.motion));
    let ms = crate::plasma::animation_ms(f32::from(ms), cx);
    (ms >= 1.).then(|| Duration::from_micros((ms * 1000.).round() as u64))
}

/// Fast at first, settling at the end.
pub fn ease_out(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}

/// From `a` to `b`, a share `t` of the way.
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_starts_quick_and_lands_exactly() {
        assert_eq!(ease_out(0.), 0.);
        assert_eq!(ease_out(1.), 1.);
        assert_eq!(ease_out(2.), 1.);
        assert!(ease_out(0.25) > 0.5, "most of the way in the first quarter");
        assert_eq!(lerp(16., 32., 0.5), 24.);
    }

    #[gpui::test]
    fn the_theme_and_the_desktop_decide_how_long(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(mkit::core::theme::DARK);
            assert_eq!(
                duration(|m| m.normal_ms, cx),
                Some(Duration::from_millis(u64::from(
                    mkit::core::theme::DARK.motion.normal_ms
                )))
            );
            assert_eq!(duration(|m| m.instant_ms, cx), None);
            cx.set_global(mkit::core::theme::HIGH_CONTRAST);
            assert_eq!(
                duration(|m| m.normal_ms, cx),
                None,
                "the high-contrast theme keeps still"
            );
        });
    }
}
