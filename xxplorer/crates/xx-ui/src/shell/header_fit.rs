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
pub(super) const GAP: f32 = 8.;
const GAP_COUNT: f32 = 4.;
/// Up, Back and Forward share one width and two 2 px gaps.
const NAV_BUTTON: f32 = 32.;
const NAV_GAPS: f32 = 4.;
const ICON_BUTTON: f32 = 32.;
const SPLIT_WITH_LABEL: f32 = 76.;
/// Four 32 px segments, 2 px gaps and 2 px padding.
const SWITCHER: f32 = 138.;
/// Margin 4, border 1, padding 8, three 24 px controls with 8 px gaps.
pub(super) const WINDOW_CONTROLS: f32 = 101.;
pub(super) const SEARCH_FULL: f32 = 220.;
pub(super) const SEARCH_NARROW: f32 = 160.;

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
    /// Not in the header (UI-24); as with `Button`, the field opens over the breadcrumb.
    Hidden,
}

/// What the header is to hold besides what is always there (UI-24).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Tools {
    pub view: bool,
    pub search: bool,
    pub downloads: bool,
    /// Plain icon buttons. They go first in a narrow window, the last one before the others.
    pub extra: usize,
}

impl Search {
    pub(super) fn width(self, icon_button_width: f32) -> f32 {
        match self {
            Self::Full => SEARCH_FULL,
            Self::Narrow => SEARCH_NARROW,
            Self::Button => icon_button_width,
            Self::Hidden => 0.,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Header {
    pub search: Search,
    pub switcher: bool,
    /// The breadcrumb's width, drag space included.
    pub breadcrumb: f32,
    pub nav_button_width: f32,
    pub icon_button_width: f32,
    pub gap: f32,
    pub split_width: Option<f32>,
    /// The Downloads button is there. In the narrowest windows it is only in More.
    pub downloads: bool,
    /// How many of the plain icon buttons are there.
    pub extra: usize,
}

impl Header {
    pub(super) fn split_labeled(self) -> bool {
        self.split_width == Some(SPLIT_WITH_LABEL)
    }
}

/// Lay out a header `width` px wide. `crumbs` are the path segments' widths, current last.
pub(super) fn header(
    width: f32,
    sidebar_button: bool,
    split_button: bool,
    tools: Tools,
    crumbs: &[f32],
) -> Header {
    let downloads = usize::from(tools.downloads);
    for buttons in (1..=tools.extra + downloads).rev() {
        let with = (ICON_BUTTON + GAP) * buttons as f32;
        let fit = fit(width - with, sidebar_button, split_button, tools, crumbs);
        if fit.breadcrumb >= DRAG + CURRENT_MIN {
            // What a smaller button or gap leaves over goes to the breadcrumb.
            let taken = (fit.icon_button_width + fit.gap) * buttons as f32;
            return Header {
                downloads: tools.downloads,
                extra: buttons - downloads,
                breadcrumb: fit.breadcrumb + with - taken,
                ..fit
            };
        }
    }
    fit(width, sidebar_button, split_button, tools, crumbs)
}

/// [`header`] without the Downloads button and the plain ones.
fn fit(
    width: f32,
    sidebar_button: bool,
    split_button: bool,
    tools: Tools,
    crumbs: &[f32],
) -> Header {
    let all = row_width(crumbs);
    let current = crumbs.last().copied().unwrap_or_default();
    let wanted = DRAG + all.min(ELLIPSIS + SEPARATOR + current.min(CURRENT_WANTED));
    let base = |gap, nav, icon| {
        // Gaps between nav, breadcrumb, search, More and the window controls.
        PADDING
            + WINDOW_CONTROLS
            + nav * 3.
            + NAV_GAPS
            + icon
            + GAP_COUNT * gap
            + if sidebar_button { icon + gap } else { 0. }
    };
    let smallest = base(GAP, NAV_BUTTON, ICON_BUTTON)
        + ICON_BUTTON
        + if split_button { ICON_BUTTON + GAP } else { 0. };
    // Keep Split visible even when the toolbar is at its minimum width.
    let (gap, nav_button_width, icon_button_width) = if width - smallest >= DRAG + CURRENT_MIN {
        (GAP, NAV_BUTTON, ICON_BUTTON)
    } else if split_button {
        (4., 26., 28.)
    } else {
        (GAP, 28., ICON_BUTTON)
    };
    let base = base(gap, nav_button_width, icon_button_width);
    let searches: &[Search] = if tools.search {
        &[Search::Full, Search::Narrow, Search::Button]
    } else {
        &[Search::Hidden]
    };
    let last = searches[searches.len() - 1];
    let tiers = (searches.iter()).map(|search| (*search, tools.view));
    let mut layout = None;
    for (search, switcher) in tiers.chain([(last, false)]) {
        for labeled in [true, false] {
            if labeled && !split_button {
                continue;
            }
            let split_width = split_button.then_some(if labeled {
                SPLIT_WITH_LABEL
            } else {
                icon_button_width
            });
            let fixed = base
                + search.width(icon_button_width)
                + if switcher { SWITCHER + gap } else { 0. }
                + split_width.map_or(0., |width| width + gap);
            let candidate = Header {
                search,
                switcher,
                breadcrumb: (width - fixed).max(0.),
                nav_button_width,
                icon_button_width,
                gap,
                split_width,
                downloads: false,
                extra: 0,
            };
            if candidate.breadcrumb >= wanted {
                return candidate;
            }
            layout = Some(candidate);
        }
    }
    layout.expect("at least one tier")
}

/// Width of crumbs laid out in a row.
fn row_width(crumbs: &[f32]) -> f32 {
    row_width_with(crumbs, SEPARATOR)
}

fn row_width_with(crumbs: &[f32], separator: f32) -> f32 {
    crumbs.iter().sum::<f32>() + separator * crumbs.len().saturating_sub(1) as f32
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
    fold(widths, space, SEPARATOR, ELLIPSIS, CURRENT_MIN)
}

/// [`crumbs`] for any row of segments: `separator` is the space between two segments,
/// `ellipsis` the "…" that stands for the folded ones, and below `current_min` the current
/// segment is shown alone. The status bar's path uses it with its own sizes (UI-2).
pub(super) fn fold(
    widths: &[f32],
    space: f32,
    separator: f32,
    ellipsis: f32,
    current_min: f32,
) -> Crumbs {
    let n = widths.len();
    if n == 0 || row_width_with(widths, separator) <= space {
        return Crumbs {
            first: 0,
            ellipsis: false,
            current_max: space.max(0.),
        };
    }
    let current = widths[n - 1];
    let lead = ellipsis + separator;
    if space - lead < current_min.min(current) {
        return Crumbs {
            first: n - 1,
            ellipsis: false,
            current_max: space.max(0.),
        };
    }
    let mut used = lead + current;
    let mut first = n - 1;
    while first > 0 {
        let next = widths[first - 1] + separator;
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

    #[test]
    fn a_long_status_path_keeps_its_end() {
        // "/", "tmp", "claude-1000", "a-very-long-folder", "home", "Pictures": 6 px separators.
        let widths = [8., 24., 70., 120., 34., 52.];
        assert_eq!(fold(&widths, 400., 6., 10., 40.).first, 0);
        let fit = fold(&widths, 150., 6., 10., 40.);
        // "…", "claude-1000"'s 70 doesn't fit after "home" and "Pictures": 10+6+52+6+34 = 108.
        assert_eq!((fit.first, fit.ellipsis), (4, true));
        // Too narrow even for "… › Pictures": the current folder alone, truncated.
        let fit = fold(&widths, 40., 6., 10., 40.);
        assert_eq!((fit.first, fit.ellipsis, fit.current_max), (5, false, 40.));
    }

    const TOOLS: Tools = Tools {
        view: true,
        search: true,
        downloads: true,
        extra: 0,
    };

    fn header(width: f32, sidebar: bool, split: bool, crumbs: &[f32]) -> Header {
        super::header(width, sidebar, split, TOOLS, crumbs)
    }

    fn fit(width: f32, sidebar: bool, split: bool, crumbs: &[f32]) -> Header {
        super::fit(width, sidebar, split, TOOLS, crumbs)
    }

    /// UI-24: hidden tools give their room to the path, and extra ones go before Downloads.
    #[test]
    fn tools_come_and_go() {
        let with = |width, tools| super::header(width, false, true, tools, &PATH);
        let all = with(1324., TOOLS);
        let extra = Tools { extra: 2, ..TOOLS };
        let more = with(1324., extra);
        assert_eq!((more.extra, more.downloads), (2, true));
        assert_eq!(more.breadcrumb, all.breadcrumb - 2. * DOWNLOADS);
        let narrow = with(500., extra);
        assert!(narrow.extra < 2 && narrow.downloads, "{narrow:?}");
        assert_eq!(
            (with(420., extra).extra, with(420., extra).downloads),
            (0, false)
        );

        let bare = Tools {
            view: false,
            search: false,
            downloads: false,
            extra: 0,
        };
        let bare = with(1324., bare);
        assert_eq!((bare.search, bare.switcher), (Search::Hidden, false));
        assert_eq!(
            bare.breadcrumb,
            all.breadcrumb + SEARCH_FULL + SWITCHER + GAP + DOWNLOADS
        );
    }

    const PATH: [f32; 6] = [70., 90., 60., 50., 120., 50.];
    /// What the Downloads button takes.
    const DOWNLOADS: f32 = ICON_BUTTON + GAP;

    #[test]
    fn everything_fits_on_a_wide_header() {
        let h = header(1324. + DOWNLOADS, false, true, &PATH);
        assert_eq!((h.search, h.switcher), (Search::Full, true));
        assert!(h.split_labeled());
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
        // Header widths without the Downloads button, which takes the same from each.
        let wide = header(820. + DOWNLOADS, false, false, &PATH);
        assert_eq!(wide.search, Search::Full);
        let middle = header(620. + DOWNLOADS, false, false, &PATH);
        assert_eq!((middle.search, middle.switcher), (Search::Button, true));
        assert!(middle.breadcrumb >= DRAG + ELLIPSIS + SEPARATOR + 50.);
        let narrow = header(580. + DOWNLOADS, false, false, &PATH);
        assert_eq!((narrow.search, narrow.switcher), (Search::Button, false));
        assert_eq!(narrow.nav_button_width, NAV_BUTTON);
    }

    #[test]
    fn the_minimum_window_keeps_drag_space_and_the_current_folder() {
        // 640 px window with the 220 px sidebar, and 640 px with the Show sidebar button.
        for (width, button) in [(420., false), (640., true)] {
            let long = [70., 90., 60., 50., 120., 300.];
            let h = header(width, button, true, &long);
            assert!(h.breadcrumb >= DRAG + CURRENT_MIN, "{width}: {h:?}");
            let c = crumbs(&long, h.breadcrumb - DRAG);
            assert_eq!(c.first, long.len() - 1, "{width}: only the current folder");
            assert!(c.current_max >= CURRENT_MIN);
        }
        let narrow = header(420., false, true, &PATH);
        assert_eq!((narrow.search, narrow.switcher), (Search::Button, false));
        assert_eq!(narrow.split_width, Some(narrow.icon_button_width));
        assert!(!narrow.split_labeled());
    }

    #[test]
    fn downloads_gives_way_only_in_the_narrowest_windows() {
        assert!(header(1324., false, true, &PATH).downloads);
        assert!(header(500., false, true, &PATH).downloads);
        assert!(!header(420., false, true, &PATH).downloads);
        // Its room comes out of the breadcrumb's, to the pixel.
        let (with, without) = (
            header(1324., false, true, &PATH),
            fit(1324., false, true, &PATH),
        );
        assert_eq!(with.breadcrumb, without.breadcrumb - ICON_BUTTON - GAP);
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
