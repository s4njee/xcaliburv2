//! xxplorer's UI scale (backlog B13): the Blackbird kit's scale, set from Plasma's general
//! font size relative to its 10 pt default, or the percentage set with the slider.

pub use blackbird::scale::*;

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
    blackbird::scale::from_env("XXPLORER_SCALE")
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
