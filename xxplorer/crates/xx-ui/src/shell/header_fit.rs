//! Fitting the header to narrow windows (polish backlog B6). Dolphin keeps the current folder
//! visible by folding leading path segments into a menu; xxplorer does the same and, below
//! that, narrows the search field, turns it into a button, then drops the view switcher (its
//! modes stay in More ▸ View). At every width at least [`DRAG`] px of the breadcrumb stays
//! empty, so the window can always be moved by its header.
//!
//! The widths are the header's own fixed sizes (`render_header`); keep them in step.

/// Empty breadcrumb space kept free for dragging the window.
pub(super) const DRAG: f32 = 48.;
/// Header padding, left 12 + right 8.
const PADDING: f32 = 20.;
const GAP: f32 = 8.;
/// Back and Forward, 32 each with a 2 px gap.
const NAV: f32 = 66.;
const SIDEBAR_BUTTON: f32 = 32.;
/// Three 32 px segments, 2 px gaps and 2 px padding.
const SWITCHER: f32 = 104.;
const MORE: f32 = 32.;
/// Margin 4, border 1, padding 8, three 24 px controls with 8 px gaps.
const WINDOW_CONTROLS: f32 = 101.;
pub(super) const SEARCH_FULL: f32 = 220.;
pub(super) const SEARCH_NARROW: f32 = 160.;
pub(super) const SEARCH_BUTTON: f32 = 32.;

/// Chevron (14) with the row's 2 px gap on each side.
pub(super) const SEPARATOR: f32 = 18.;
/// The "…" button that holds folded segments.
pub(super) const ELLIPSIS: f32 = 30.;
/// Below this, the current folder alone is shown (truncated) and no "…" button.
const CURRENT_MIN: f32 = 64.;
/// Space the current folder may ask for before the search field gives way.
const CURRENT_WANTED: f32 = 160.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Search {
    Full,
    Narrow,
    /// An icon button; the field takes the breadcrumb's place while it's in use.
    Button,
}

impl Search {
    pub(super) fn width(self) -> f32 {
        match self {
            Self::Full => SEARCH_FULL,
            Self::Narrow => SEARCH_NARROW,
            Self::Button => SEARCH_BUTTON,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Header {
    pub search: Search,
    pub switcher: bool,
    /// The breadcrumb's width, drag space included.
    pub breadcrumb: f32,
}

/// Lay out a header `width` px wide. `crumbs` are the path segments' widths, current last.
pub(super) fn header(width: f32, sidebar_button: bool, crumbs: &[f32]) -> Header {
    let all = row_width(crumbs);
    let current = crumbs.last().copied().unwrap_or_default();
    let wanted = DRAG + all.min(ELLIPSIS + SEPARATOR + current.min(CURRENT_WANTED));
    let tiers = [
        (Search::Full, true),
        (Search::Narrow, true),
        (Search::Button, true),
        (Search::Button, false),
    ];
    let mut layout = None;
    for (search, switcher) in tiers {
        let mut fixed = PADDING + NAV + search.width() + MORE + WINDOW_CONTROLS;
        // Gaps between nav, breadcrumb, search, More and the window controls.
        let mut children = 5.;
        if sidebar_button {
            fixed += SIDEBAR_BUTTON;
            children += 1.;
        }
        if switcher {
            fixed += SWITCHER;
            children += 1.;
        }
        fixed += GAP * (children - 1.);
        let candidate = Header {
            search,
            switcher,
            breadcrumb: (width - fixed).max(0.),
        };
        layout = Some(candidate);
        if candidate.breadcrumb >= wanted {
            break;
        }
    }
    layout.expect("at least one tier")
}

/// Width of crumbs laid out in a row.
fn row_width(crumbs: &[f32]) -> f32 {
    crumbs.iter().sum::<f32>() + SEPARATOR * crumbs.len().saturating_sub(1) as f32
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Crumbs {
    /// Index of the first segment shown; those before it are in the "…" menu.
    pub first: usize,
    /// Whether the "…" button is shown. False with `first > 0` when there's only room for the
    /// current folder.
    pub ellipsis: bool,
    /// The most the current folder may take; it truncates beyond this.
    pub current_max: f32,
}

/// Which segments fit in `space` px (drag space already taken off). The current folder is
/// always shown; leading segments fold into the "…" menu, nearest-to-current kept longest.
pub(super) fn crumbs(widths: &[f32], space: f32) -> Crumbs {
    let n = widths.len();
    if n == 0 || row_width(widths) <= space {
        return Crumbs {
            first: 0,
            ellipsis: false,
            current_max: space.max(0.),
        };
    }
    let current = widths[n - 1];
    let lead = ELLIPSIS + SEPARATOR;
    if space - lead < CURRENT_MIN.min(current) {
        return Crumbs {
            first: n - 1,
            ellipsis: false,
            current_max: space.max(0.),
        };
    }
    let mut used = lead + current;
    let mut first = n - 1;
    while first > 0 {
        let next = widths[first - 1] + SEPARATOR;
        if used + next > space {
            break;
        }
        used += next;
        first -= 1;
    }
    Crumbs {
        first,
        ellipsis: first > 0,
        current_max: space - lead,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATH: [f32; 6] = [70., 90., 60., 50., 120., 50.];

    #[test]
    fn everything_fits_on_a_wide_header() {
        let h = header(1200., false, &PATH);
        assert_eq!((h.search, h.switcher), (Search::Full, true));
        let c = crumbs(&PATH, h.breadcrumb - DRAG);
        assert_eq!((c.first, c.ellipsis), (0, false));
        assert!(h.breadcrumb - DRAG >= row_width(&PATH));
    }

    #[test]
    fn leading_segments_fold_first_keeping_the_nearest() {
        // Room for "…", the last two segments and their separators, not the third.
        let space = ELLIPSIS + SEPARATOR + 120. + SEPARATOR + 50. + 10.;
        let c = crumbs(&PATH, space);
        assert_eq!((c.first, c.ellipsis), (4, true));
        assert!(c.current_max >= 50.);
    }

    #[test]
    fn the_search_field_gives_way_before_the_current_folder() {
        // 1000 px window minus the 220 px sidebar.
        let wide = header(780., false, &PATH);
        assert_eq!(wide.search, Search::Full);
        let middle = header(580., false, &PATH);
        assert_eq!((middle.search, middle.switcher), (Search::Button, true));
        assert!(middle.breadcrumb >= DRAG + ELLIPSIS + SEPARATOR + 50.);
    }

    #[test]
    fn the_minimum_window_keeps_drag_space_and_the_current_folder() {
        // 640 px window with the 220 px sidebar, and 640 px with the Show sidebar button.
        for (width, button) in [(420., false), (640., true)] {
            let long = [70., 90., 60., 50., 120., 300.];
            let h = header(width, button, &long);
            assert!(h.breadcrumb >= DRAG + CURRENT_MIN, "{width}: {h:?}");
            let c = crumbs(&long, h.breadcrumb - DRAG);
            assert_eq!(c.first, long.len() - 1, "{width}: only the current folder");
            assert!(c.current_max >= CURRENT_MIN);
        }
        let narrow = header(420., false, &PATH);
        assert_eq!((narrow.search, narrow.switcher), (Search::Button, false));
    }

    #[test]
    fn a_short_current_folder_keeps_the_menu_in_little_space() {
        let c = crumbs(&PATH, ELLIPSIS + SEPARATOR + 50.);
        assert_eq!((c.first, c.ellipsis), (5, true));
        let tight = crumbs(&PATH, 60.);
        assert_eq!((tight.first, tight.ellipsis), (5, false));
        assert_eq!(tight.current_max, 60.);
    }
}
