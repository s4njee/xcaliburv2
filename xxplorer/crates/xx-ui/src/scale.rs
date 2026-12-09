//! The UI scale (backlog B13): Plasma's general font size relative to its 10 pt default, so
//! the whole layout grows with the text the way Qt apps' layouts do, like zooming a page.
//!
//! Sizes in xx-ui are written in design units, the pixels of `design/` at 100 %. [`px`] turns
//! them into logical pixels at the current scale, and every module imports it instead of
//! GPUI's. Where code does arithmetic on raw numbers that meet measured layout (bounds, the
//! pointer, the viewport), it works in one space: [`of`] scales a design value up, [`units`]
//! brings a measured value back to design units. `gpui::px` is used, by its full path, only
//! for values that are already logical pixels.

use std::sync::atomic::{AtomicU32, Ordering};

use gpui::Pixels;

/// The scale as f32 bits; 1.0 to start.
static SCALE: AtomicU32 = AtomicU32::new(0x3f80_0000);

/// The smallest and largest scale followed: beyond these the design no longer holds together.
pub const MIN: f32 = 0.8;
pub const MAX: f32 = 1.6;

pub fn get() -> f32 {
    f32::from_bits(SCALE.load(Ordering::Relaxed))
}

/// Set the scale; true if it changed. Callers repaint every window.
pub(crate) fn set(scale: f32) -> bool {
    let scale = scale.clamp(MIN, MAX);
    SCALE.swap(scale.to_bits(), Ordering::Relaxed) != scale.to_bits()
}

/// A design size in logical pixels at the current scale.
pub fn px(design: f32) -> Pixels {
    gpui::px(design * get())
}

/// A design size as a number of logical pixels at the current scale.
pub fn of(design: f32) -> f32 {
    design * get()
}

/// A measured length in logical pixels, back in design units.
pub fn units(measured: Pixels) -> f32 {
    f32::from(measured) / get()
}

/// A measured rectangle (a rubber band, say) in design units.
pub fn bounds_units(b: gpui::Bounds<Pixels>) -> gpui::Bounds<Pixels> {
    let s = get();
    gpui::Bounds::new(
        gpui::point(b.origin.x / s, b.origin.y / s),
        gpui::size(b.size.width / s, b.size.height / s),
    )
}

/// The scale at Plasma's default font size (the owner's choice, 2026-11-30): the design's
/// sizes read large beside Plasma's own apps at 100 %.
pub const DEFAULT: f32 = 0.9;

/// The scale for Plasma's general font size: [`DEFAULT`] at Plasma's 10 pt, growing in
/// proportion, in steps of 5 %, clamped to [`MIN`]..=[`MAX`]. None (Plasma's default font, or
/// no Plasma) is [`DEFAULT`].
pub fn for_font_points(points: Option<f32>) -> f32 {
    let points = points.unwrap_or(xx_desktop::kde::DEFAULT_FONT_POINTS);
    let scale = DEFAULT * points / xx_desktop::kde::DEFAULT_FONT_POINTS;
    ((scale * 20.).round() / 20.).clamp(MIN, MAX)
}

/// `XXPLORER_SCALE` (a percentage, `100`), which overrides the setting; the end-to-end
/// scripts use it to lay out at the design's own sizes.
pub fn from_env() -> Option<f32> {
    std::env::var("XXPLORER_SCALE")
        .ok()?
        .trim()
        .parse::<f32>()
        .ok()
        .map(|percent| (percent / 100.).clamp(MIN, MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_sizes_become_scales_in_steps() {
        // 90 % at Plasma's default 10 pt, in proportion from there.
        assert_eq!(for_font_points(None), 0.9);
        assert_eq!(for_font_points(Some(10.)), 0.9);
        assert_eq!(for_font_points(Some(11.)), 1.0);
        assert_eq!(for_font_points(Some(12.)), 1.1);
        assert_eq!(for_font_points(Some(14.)), 1.25);
        assert_eq!(for_font_points(Some(6.)), MIN);
        assert_eq!(for_font_points(Some(30.)), MAX);
    }
}
