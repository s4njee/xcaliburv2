//! The keyboard on the map and the legend, and ncdu's keys for the list (§6.1, DU-KEYS).

use super::model::{Direction, ListSort, SortBy};
use super::*;

/// The map's own keys, inside [`KEY_CONTEXT`].
const MAP_CONTEXT: &str = "DiskUsageMap";
const LEGEND_CONTEXT: &str = "DiskUsageLegend";

actions!(
    xxplorer,
    [
        DiskUsageSortSize,
        DiskUsageSortName,
        DiskUsageSortItems,
        DiskUsageSortModified,
        DiskUsageRescanItem,
        DiskUsageToggleHidden,
        DiskUsageDetails,
        DiskUsageCycleShare,
        DiskUsageTileLeft,
        DiskUsageTileRight,
        DiskUsageTileUp,
        DiskUsageTileDown,
        DiskUsageTypeNext,
        DiskUsageTypePrevious,
        DiskUsageTypeOnly,
        DiskUsageTypeExpand,
    ]
);

pub(super) fn bindings() -> Vec<KeyBinding> {
    let c = Some(KEY_CONTEXT);
    let map = Some(MAP_CONTEXT);
    let legend = Some(LEGEND_CONTEXT);
    vec![
        KeyBinding::new("s", DiskUsageSortSize, c),
        KeyBinding::new("n", DiskUsageSortName, c),
        KeyBinding::new("shift-c", DiskUsageSortItems, c),
        KeyBinding::new("shift-m", DiskUsageSortModified, c),
        KeyBinding::new("d", DiskUsageDelete, c),
        KeyBinding::new("r", DiskUsageRescanItem, c),
        KeyBinding::new("e", DiskUsageToggleHidden, c),
        KeyBinding::new("i", DiskUsageDetails, c),
        KeyBinding::new("g", DiskUsageCycleShare, c),
        KeyBinding::new("left", DiskUsageTileLeft, map),
        KeyBinding::new("right", DiskUsageTileRight, map),
        KeyBinding::new("up", DiskUsageTileUp, map),
        KeyBinding::new("down", DiskUsageTileDown, map),
        KeyBinding::new("down", DiskUsageTypeNext, legend),
        KeyBinding::new("up", DiskUsageTypePrevious, legend),
        KeyBinding::new("enter", DiskUsageTypeOnly, legend),
        KeyBinding::new("space", DiskUsageTypeOnly, legend),
        KeyBinding::new("right", DiskUsageTypeExpand, legend),
        KeyBinding::new("left", DiskUsageTypeExpand, legend),
    ]
}

/// What a row shows of its share of the folder (ncdu's `g`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Share {
    #[default]
    Both,
    Bar,
    Percent,
}

impl Share {
    fn next(self) -> Self {
        match self {
            Self::Both => Self::Bar,
            Self::Bar => Self::Percent,
            Self::Percent => Self::Both,
        }
    }
}

type Div = gpui::Stateful<gpui::Div>;

impl DiskUsageView {
    /// The view's own keys, wherever in it the focus is.
    pub(super) fn list_keys(&self, view: Div, cx: &mut Context<Self>) -> Div {
        view.on_action(cx.listener(|v, _: &DiskUsageSortSize, _, cx| v.sort_list(SortBy::Size, cx)))
            .on_action(cx.listener(|v, _: &DiskUsageSortName, _, cx| v.sort_list(SortBy::Name, cx)))
            .on_action(
                cx.listener(|v, _: &DiskUsageSortItems, _, cx| v.sort_list(SortBy::Items, cx)),
            )
            .on_action(
                cx.listener(|v, _: &DiskUsageSortModified, _, cx| {
                    v.sort_list(SortBy::Modified, cx)
                }),
            )
            .on_action(cx.listener(|v, _: &DiskUsageRescanItem, _, cx| {
                // A file is scanned with its folder.
                let folder = match (&v.selected, &v.tree) {
                    (Some(path), Some(tree))
                        if tree.find(path).is_some_and(|id| tree.is_dir(id)) =>
                    {
                        path.clone()
                    }
                    (Some(path), _) => path.parent().unwrap_or(path).to_owned(),
                    (None, _) => v.zoom(),
                };
                v.rescan_folder(folder, cx);
            }))
            .on_action(cx.listener(|v, _: &DiskUsageToggleHidden, _, cx| {
                v.want(|r| r.no_hidden ^= true, cx);
                let hides = v.request.lock().unwrap().no_hidden;
                v.notice(
                if hides {
                    "Hidden items are left out of the list; the map and the sizes still count them"
                } else {
                    "The list shows hidden items"
                }
                .into(),
                cx,
            );
            }))
            .on_action(cx.listener(|v, _: &DiskUsageDetails, _, cx| {
                if let Some(path) = v.selected.clone() {
                    cx.emit(DiskUsageEvent::Properties(path));
                }
            }))
            .on_action(cx.listener(|v, _: &DiskUsageCycleShare, _, cx| {
                v.share_shown = v.share_shown.next();
                cx.notify();
            }))
    }

    pub(super) fn sort_list(&mut self, by: SortBy, cx: &mut Context<Self>) {
        self.want(|r| r.sort = r.sort.clicked(by), cx);
    }

    /// The map as a stop for Tab, where the arrows go from tile to tile.
    pub(super) fn map_keys(&self, map: Div, cx: &mut Context<Self>) -> Div {
        map.key_context(MAP_CONTEXT)
            .track_focus(&self.map_focus)
            .on_action(
                cx.listener(|v, _: &DiskUsageTileLeft, _, cx| v.step_tile(Direction::Left, cx)),
            )
            .on_action(
                cx.listener(|v, _: &DiskUsageTileRight, _, cx| v.step_tile(Direction::Right, cx)),
            )
            .on_action(cx.listener(|v, _: &DiskUsageTileUp, _, cx| v.step_tile(Direction::Up, cx)))
            .on_action(
                cx.listener(|v, _: &DiskUsageTileDown, _, cx| v.step_tile(Direction::Down, cx)),
            )
    }

    pub(super) fn step_tile(&mut self, to: Direction, cx: &mut Context<Self>) {
        let Some(path) = self.snapshot.as_ref().and_then(|s| {
            let next = s.tile_towards(self.selected_tile, to)?;
            Some(s.tile_path(next))
        }) else {
            return;
        };
        self.select(path, cx);
    }

    /// The legend as a stop for Tab: the arrows light up a type, Enter keeps only it lit.
    pub(super) fn legend_keys(
        &self,
        legend: Div,
        p: crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        legend
            .key_context(LEGEND_CONTEXT)
            .track_focus(&self.legend_focus)
            .focus_visible(move |d| d.shadow(vec![ring(p)]))
            .on_action(cx.listener(|v, _: &DiskUsageTypeNext, _, cx| v.step_type(1, cx)))
            .on_action(cx.listener(|v, _: &DiskUsageTypePrevious, _, cx| v.step_type(-1, cx)))
            .on_action(cx.listener(|v, _: &DiskUsageTypeOnly, _, cx| {
                if let Some(class) = v.legend_at {
                    v.filter_type(class, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &DiskUsageTypeExpand, _, cx| {
                if let Some(class) = v.legend_at {
                    v.expand_type(class, cx);
                }
            }))
    }

    pub(super) fn step_type(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(rows) = self.snapshot.as_ref().map(|s| &s.legend) else {
            return;
        };
        let at = (self.legend_at).and_then(|class| rows.iter().position(|r| r.class == class));
        let next = at.map_or(0, |at| at.saturating_add_signed(delta));
        let Some(row) = rows.get(next.min(rows.len().saturating_sub(1))) else {
            return;
        };
        let class = row.class;
        self.legend_at = Some(class);
        // As the pointer over the row does.
        self.want(|r| r.highlight = Some(class), cx);
        cx.notify();
    }

    /// The keyboard left the legend: nothing is lit for it any more.
    pub(super) fn leave_legend(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.legend_at.is_some() && !self.legend_focus.is_focused(window) {
            cx.defer_in(window, |v, window, cx| {
                if !v.legend_focus.is_focused(window) && v.legend_at.take().is_some() {
                    v.want(|r| r.highlight = None, cx);
                }
            });
        }
    }

    /// Keep only `class` lit on the map, or all again.
    pub(super) fn filter_type(&mut self, class: Class, cx: &mut Context<Self>) {
        self.want(
            |r| {
                r.filter = if r.filter == Some(class) {
                    None
                } else {
                    Some(class)
                }
            },
            cx,
        );
    }

    /// List the largest extensions of `class`, or no longer.
    pub(super) fn expand_type(&mut self, class: Class, cx: &mut Context<Self>) {
        self.want(
            |r| {
                r.legend_open = if r.legend_open == Some(class) {
                    None
                } else {
                    Some(class)
                }
            },
            cx,
        );
    }

    /// A column's heading: a click sorts by it, and the arrow says which way.
    pub(super) fn heading(
        &self,
        label: &'static str,
        by: SortBy,
        sort: ListSort,
        cx: &mut Context<Self>,
    ) -> Div {
        let arrow = match sort.by == by {
            true if sort.descending => " ↓",
            true => " ↑",
            false => "",
        };
        div()
            .id(label)
            .cursor_pointer()
            .role(Role::ColumnHeader)
            .child(format!("{label}{arrow}"))
            .on_click(cx.listener(move |v, _, _, cx| v.sort_list(by, cx)))
    }
}

/// The keyboard is here. Inside the edge: what is around the legend cuts it off.
fn ring(p: crate::theme::Palette) -> gpui::BoxShadow {
    gpui::BoxShadow {
        color: p.focus,
        offset: point(gpui::px(0.), gpui::px(0.)),
        blur_radius: gpui::px(0.),
        spread_radius: gpui::px(2.),
        inset: true,
    }
}
