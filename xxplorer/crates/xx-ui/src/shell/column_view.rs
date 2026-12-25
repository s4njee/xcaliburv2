//! Column view (plan §3.2): one column per folder from Home (or `/`) down to the current
//! folder, then a preview of the selection. Ancestor columns are listed in the background and
//! keep the path chain highlighted; the last column is the live, watched listing.
//!
//! Single click selects (the preview follows); Enter, double-click or → enters a folder; ←
//! goes back up with the folder selected.

use std::path::{Path, PathBuf};

use crate::scale::px;
use gpui::{
    AnyElement, ClickEvent, Context, ElementId, FontWeight, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, Role, ScrollHandle, ScrollStrategy, SharedString,
    StatefulInteractiveElement, Styled, UniformListScrollHandle, div, prelude::*, uniform_list,
};
use xx_core::fs::{list_dir, stat_entry};
use xx_core::{Entry, SortSpec};

use super::Shell;
use super::column_layout::ResizeTarget;
use super::gestures::up_and_down;
use crate::theme::Palette;
use crate::widgets::{icon, row_fill};

const PREVIEW_MIN: f32 = 280.;

pub(super) struct AncestorColumn {
    dir: PathBuf,
    entries: Vec<Entry>,
    scroll: UniformListScrollHandle,
    loaded: bool,
}

#[derive(Default)]
pub(super) struct Columns {
    chain: Vec<AncestorColumn>,
    h_scroll: ScrollHandle,
    generation: u64,
    /// The current folder itself, for the preview when nothing is selected.
    here: Option<Entry>,
}

impl Columns {
    pub fn here_entry(&self) -> Option<Entry> {
        self.here.clone()
    }

    pub fn resort(&mut self, sort: SortSpec) {
        for c in &mut self.chain {
            c.entries.sort_by(|a, b| sort.cmp(a, b));
        }
    }
}

/// Where the chain starts: the cloud folder (MAC-C4) or Home when inside it (as the design
/// shows), else where the disk begins.
fn column_base(location: &Path) -> PathBuf {
    let home = xx_desktop::xdg::home();
    if let Some(place) = xx_sys::cloud::place_of(location, &home) {
        return place.path;
    }
    if location.starts_with(&home) {
        home
    } else {
        xx_core::paths::root_of(location)
    }
}

/// Folders shown as ancestor columns for `location`: base down to its parent.
fn chain_dirs(location: &Path) -> Vec<PathBuf> {
    let base = column_base(location);
    let mut dirs = Vec::new();
    let mut cur = location.parent();
    while let Some(d) = cur {
        if !d.starts_with(&base) {
            break;
        }
        dirs.push(d.to_path_buf());
        if d == base {
            break;
        }
        cur = d.parent();
    }
    dirs.reverse();
    dirs
}

/// The child of `dir` on the way down to `location`, if `location` is below `dir`.
fn next_in_chain(dir: &Path, location: &Path) -> Option<PathBuf> {
    let rest = location.strip_prefix(dir).ok()?;
    let first = rest.components().next()?;
    Some(dir.join(first))
}

impl Columns {
    /// Whether there are more columns than fit.
    pub(super) fn scrolls_sideways(&self) -> bool {
        self.h_scroll.max_offset().x > px(1.)
    }
}

impl Shell {
    /// Rebuild the ancestor chain for the current location, reusing columns already listed.
    pub(super) fn refresh_columns(&mut self, cx: &mut Context<Self>) {
        let dirs = chain_dirs(&self.location);
        let mut old = std::mem::take(&mut self.columns.chain);
        self.columns.chain = dirs
            .iter()
            .map(|d| match old.iter().position(|c| &c.dir == d) {
                Some(i) => old.swap_remove(i),
                None => AncestorColumn {
                    dir: d.clone(),
                    entries: Vec::new(),
                    scroll: UniformListScrollHandle::new(),
                    loaded: false,
                },
            })
            .collect();
        self.columns.here = stat_entry(&self.location);
        if let (Some(here), Some(db)) = (
            self.columns.here.as_mut(),
            cx.try_global::<crate::Desktop>().map(|d| d.mime.clone()),
        ) {
            db.annotate(here);
        }
        self.columns.generation += 1;
        let generation = self.columns.generation;
        // Each column shows hidden items as its own folder's Ctrl+H choice says (S1).
        let base = self.opts();
        let dirs: Vec<(PathBuf, xx_core::fs::ListOptions)> = dirs
            .into_iter()
            .map(|d| {
                let show_hidden = crate::hidden::shown(&d, cx).unwrap_or(base.show_hidden);
                let opts = xx_core::fs::ListOptions {
                    show_hidden,
                    ..base.clone()
                };
                (d, opts)
            })
            .collect();
        let location = self.location.clone();
        let mime = cx.try_global::<crate::Desktop>().map(|d| d.mime.clone());
        let task = cx.background_spawn(async move {
            dirs.iter()
                .map(|(d, opts)| {
                    let mut v = list_dir(d, opts).unwrap_or_default();
                    // The folder the path goes through stays in its column even when it is
                    // hidden there, so the trail to the current folder is unbroken.
                    if let Some(next) = next_in_chain(d, &location)
                        && !v.iter().any(|e| e.path == next)
                        && let Some(mut e) = stat_entry(&next)
                    {
                        e.hidden = true;
                        v.push(e);
                    }
                    if let Some(db) = &mime {
                        for e in &mut v {
                            db.annotate(e);
                        }
                    }
                    (d.clone(), v)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let listed = task.await;
            this.update(cx, |this, cx| {
                if this.columns.generation != generation {
                    return;
                }
                let n = this.columns.chain.len();
                let sort = this.settings.sort;
                let hidden_last = crate::hidden::prefs(cx).last;
                for (dir, mut entries) in listed {
                    let Some(i) = this.columns.chain.iter().position(|c| c.dir == dir) else {
                        continue;
                    };
                    // Highlighted: the next folder down the chain (or the current folder).
                    let next = this
                        .columns
                        .chain
                        .get(i + 1)
                        .map(|c| c.dir.clone())
                        .unwrap_or_else(|| this.location.clone());
                    let col = &mut this.columns.chain[i];
                    entries.sort_by(|a, b| sort.cmp_hidden(a, b, hidden_last));
                    if let Some(ix) = entries.iter().position(|e| e.path == next) {
                        col.scroll.scroll_to_item(ix, ScrollStrategy::Center);
                    }
                    col.entries = entries;
                    col.loaded = true;
                }
                // Show the newest columns and the preview.
                this.columns.h_scroll.scroll_to_item(n + 1);
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.columns
            .h_scroll
            .scroll_to_item(self.columns.chain.len() + 1);
    }

    pub(super) fn render_column_view(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let mut strip = div()
            .id("columns")
            .flex()
            .flex_1()
            .min_h_0()
            .overflow_x_scroll()
            .track_scroll(&self.columns.h_scroll);
        let n = self.columns.chain.len();
        for i in 0..n {
            strip = strip.child(self.render_ancestor_column(i, p, cx));
        }
        strip = strip.child(self.render_current_column(n == 0, p, cx));
        strip.child(self.render_preview(p, cx)).into_any_element()
    }

    fn column_shell(
        &self,
        id: (&'static str, usize),
        first: bool,
        label: String,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .role(Role::ListBox)
            .aria_label(label)
            .w(px(f32::from(self.settings.pane_width(first))))
            .relative()
            .flex_none()
            .h_full()
            .border_r_1()
            .p(px(4.))
            .flex()
            .flex_col()
    }

    fn render_ancestor_column(&self, i: usize, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let col = &self.columns.chain[i];
        let highlight = self
            .columns
            .chain
            .get(i + 1)
            .map(|c| c.dir.clone())
            .unwrap_or_else(|| self.location.clone());
        let (row_h, icon_size) = self.row_size();
        let count = col.entries.len();
        let list = uniform_list(
            ("ancestor", i),
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                range
                    .map(|ix| this.render_ancestor_row(i, ix, &highlight, row_h, icon_size, p, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&col.scroll)
        .map(up_and_down)
        .size_full();
        self.column_shell(("ancestor-col", i), i == 0, super::folder_label(&col.dir))
            .border_color(p.border)
            .when(!col.loaded, |d| {
                d.child(
                    div()
                        .p(px(8.))
                        .text_size(px(12.))
                        .text_color(p.text_muted)
                        .child("Loading…"),
                )
            })
            .child(list)
            .child(Self::column_resize_handle(
                ResizeTarget::Browser { first: i == 0 },
                self.settings.pane_width(i == 0),
                p,
                cx,
            ))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_ancestor_row(
        &self,
        col: usize,
        ix: usize,
        highlight: &Path,
        row_h: f32,
        icon_size: f32,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let column = &self.columns.chain[col];
        let e = &column.entries[ix];
        let on = e.path == highlight;
        let (path, dir) = (e.path.clone(), column.dir.clone());
        let can_browse = super::browsable_folder(e);
        let on_folder_path = on && e.is_dir;
        let middle = path.clone();
        column_row(e, row_h)
            .when(p.panels, |d| {
                d.relative()
                    .group(super::views::ITEM_GROUP)
                    .rounded(px(p.row_radius))
                    .text_color(if on { p.text } else { p.name })
                    .children(row_fill(on, super::views::ITEM_GROUP, p))
            })
            .when(on && !p.panels && !p.mac, |d| {
                d.bg(p.elevated_surface).font_weight(FontWeight::MEDIUM)
            })
            // macOS: the folders on the way are filled grey, as Finder's are.
            .when(p.mac, |d| {
                d.rounded(px(p.row_radius))
                    .when(on, |d| d.bg(p.selected).text_color(p.text))
            })
            .when(!on && !p.panels, |d| d.hover(|s| s.bg(p.row_hover)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                window.focus(&this.list_focus, cx);
                if can_browse || on_folder_path {
                    this.navigate(path.clone(), cx);
                } else {
                    this.navigate_and_select(dir.clone(), vec![path.clone()], cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, _, cx| {
                    if this.attached && can_browse {
                        cx.emit(super::PaneEvent::MiddleOpen(middle.clone()));
                    }
                }),
            )
            .child(self.column_icon(e, icon_size, p, cx))
            .child(row_name(e, cx))
            .children(crate::tags::dots(&e.tags, 10., p.background))
            .children(self.progress_bar(e, 32., p))
            .children(super::cloud::badge(e, p, cx))
            .children(row_end(e, can_browse || on_folder_path, p))
            .into_any_element()
    }

    /// Column rows use the design's two glyphs (folder, plain page) in the line style, and
    /// kind icons in the others.
    fn column_icon(&self, e: &Entry, size: f32, p: Palette, cx: &gpui::App) -> AnyElement {
        if e.is_dir
            || size >= super::views::ROW_THUMBNAIL
            || super::views::image_entry(e)
            || cx
                .try_global::<crate::IconPrefs>()
                .is_some_and(|i| i.style != xx_core::IconStyle::Line)
        {
            return self.small_icon(e, size, p, cx);
        }
        icon("file", size, p.text_muted).into_any_element()
    }

    fn render_current_column(&self, first: bool, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let (row_h, icon_size) = self.row_size();
        let shell = self
            .column_shell(
                ("current-col", 0),
                first,
                super::folder_label(&self.location),
            )
            .border_color(p.border);
        let mut content = div()
            .id("current-column-content")
            .relative()
            .flex_1()
            .min_h_0()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::view_mouse_down))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| this.band_end(cx)),
            );
        if self.listing.is_empty() {
            content = content.child(
                div()
                    .p(px(8.))
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .child(if self.listing.loading {
                        "Loading…"
                    } else if self.listing.is_filtered() {
                        "No items match the filter"
                    } else {
                        "Empty folder"
                    }),
            );
        }
        let list = uniform_list(
            "current",
            self.listing.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                this.cloud.on_screen = range.clone();
                range
                    .map(|ix| this.render_current_row(ix, row_h, icon_size, p, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .map(up_and_down)
        .size_full();
        shell
            .child(
                content
                    .when(!self.listing.is_empty(), |d| d.child(list))
                    .child(self.view_overlay(p, cx)),
            )
            .child(Self::column_resize_handle(
                ResizeTarget::Browser { first },
                self.settings.pane_width(first),
                p,
                cx,
            ))
            .into_any_element()
    }

    fn render_current_row(
        &self,
        ix: usize,
        row_h: f32,
        icon_size: f32,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Single-click mode: a click opens, with the pointing hand and a selection toggle (B14).
        let single = crate::settings::single_click(cx);
        let e = &self.listing.entries()[ix];
        let glyph = self.column_icon(e, icon_size, p, cx);
        let glyph = self.selectable(ix, glyph, icon_size, p, cx);
        let e = &self.listing.entries()[ix];
        let can_browse = super::browsable_folder(e);
        let selected = self.listing.is_selected(&e.path);
        let row = column_row(e, row_h)
            .group(super::views::ITEM_GROUP)
            .when(single, |d| d.cursor_pointer())
            .aria_selected(selected)
            .when(self.listing.is_cursor(&e.path), |d| {
                d.aria_active_descendant()
            })
            .when(p.panels, |d| {
                d.relative()
                    .rounded(px(p.row_radius))
                    .text_color(if selected { p.text } else { p.name })
                    .children(row_fill(selected, super::views::ITEM_GROUP, p))
            })
            .when(selected && !p.panels, |d| {
                d.bg(p.item_selected)
                    .font_weight(p.selected_weight())
                    .shadow(p.bar())
                    .when_some(p.item_selected_text, |d, text| d.text_color(text))
            })
            .when(p.mac, |d| d.rounded(px(p.row_radius)))
            .when(!selected && !p.panels, |d| d.hover(|s| s.bg(p.row_hover)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, _| this.item_pressed = true),
            )
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.click_item(ix, e, window, cx)
            }))
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                this.item_hovered(ix, *hovered, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, _, cx| this.middle_open(ix, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_menu(Some(ix), e.position, window, cx)
                }),
            )
            .child(glyph)
            .child(
                self.is_renaming(&e.path)
                    .then(|| self.inline_rename_editor(cx))
                    .flatten()
                    .unwrap_or_else(|| row_name(e, cx).into_any_element()),
            )
            .children(crate::tags::dots(&e.tags, 10., p.background))
            .children(self.progress_bar(e, 32., p))
            .children(super::cloud::badge(e, p, cx))
            .children(row_end(e, can_browse, p));
        let row = self.entry_drag(row, &e.path, e.is_dir, cx);
        if can_browse {
            Self::folder_drop(
                Self::spring_target(row, e.path.clone(), cx),
                e.path.clone(),
                cx,
            )
        } else {
            row
        }
        .into_any_element()
    }

    fn render_preview(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_1()
            .flex_shrink_0()
            .min_w(px(PREVIEW_MIN))
            .h_full()
            .child(self.render_inspector(p, cx))
            .into_any_element()
    }
}

fn column_row(e: &Entry, row_h: f32) -> gpui::Stateful<gpui::Div> {
    div()
        .id(ElementId::Path(e.path.as_path().into()))
        .role(Role::ListBoxOption)
        .aria_label(SharedString::from(e.display_name.clone()))
        .w_full()
        .h(px(row_h))
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(8.))
        .cursor_default()
}

/// What follows the badge: a folder's arrow, or its room, so that the badges line up.
fn row_end(e: &Entry, arrow: bool, p: Palette) -> Option<AnyElement> {
    if arrow {
        return Some(icon("chevron-right", 14., p.text_muted).into_any_element());
    }
    super::cloud::has_badge(e).then(|| div().w(px(14.)).flex_none().into_any_element())
}

fn row_name(e: &Entry, cx: &gpui::App) -> impl IntoElement {
    super::name_line(e, cx).flex_1()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_in_chain_is_the_child_on_the_way_down() {
        let next = |d: &str, l: &str| next_in_chain(Path::new(d), Path::new(l));
        assert_eq!(
            next("/h", "/h/.config/kde"),
            Some(PathBuf::from("/h/.config"))
        );
        assert_eq!(next("/h", "/h/a"), Some(PathBuf::from("/h/a")));
        assert_eq!(next("/h", "/h"), None);
        assert_eq!(next("/h", "/srv/x"), None);
    }

    #[test]
    fn chain_from_home_or_root() {
        let home = xx_desktop::xdg::home();
        assert_eq!(chain_dirs(&home), Vec::<PathBuf>::new());
        assert_eq!(chain_dirs(&home.join("Projects")), vec![home.clone()]);
        assert_eq!(
            chain_dirs(&home.join("a/b")),
            [home.clone(), home.join("a")]
        );
        assert_eq!(
            chain_dirs(Path::new("/usr/share")),
            [PathBuf::from("/"), PathBuf::from("/usr")]
        );
        assert_eq!(chain_dirs(Path::new("/")), Vec::<PathBuf>::new());
    }
}
