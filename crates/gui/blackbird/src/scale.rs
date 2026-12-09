//! The UI scale (xxplorer B13): the whole layout grows with the desktop's text, the way Qt
//! apps' layouts do, like zooming a page. Each app sets it (xxplorer from Plasma's font size).
//!
//! Sizes are written in design units, the pixels of an app's `design/` at 100 %. [`px`] turns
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
pub fn set(scale: f32) -> bool {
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

/// A scale given as a percentage in the variable `name` (`150` for 150 %), clamped to
/// [`MIN`]..=[`MAX`]: for testing a layout at another scale.
pub fn from_env(name: &str) -> Option<f32> {
    from_percent(&std::env::var(name).ok()?)
}

/// A percentage (`150`) as a scale, clamped to [`MIN`]..=[`MAX`].
pub fn from_percent(text: &str) -> Option<f32> {
    let percent = text.trim().parse::<f32>().ok().filter(|p| p.is_finite())?;
    Some((percent / 100.).clamp(MIN, MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages_become_clamped_scales() {
        assert_eq!(from_percent("150"), Some(1.5));
        assert_eq!(from_percent(" 90 "), Some(0.9));
        assert_eq!(from_percent("10"), Some(MIN));
        assert_eq!(from_percent("900"), Some(MAX));
        assert_eq!(from_percent("big"), None);
        assert_eq!(from_percent("NaN"), None);
    }
}
