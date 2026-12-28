//! Details view (plan §3.2 "List view"): sortable header, configurable columns, 32 px rows.

use mkit::context_menu::MenuItem;
use std::collections::HashSet;

use crate::scale::px;
use gpui::{
    AnyElement, ClickEvent, Context, ElementId, FontWeight, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::*, uniform_list,
};
use xx_core::dates::{DateFormat, DateStyle, format_date};
use xx_core::{Column, Entry, SortKey, format_size};

use super::Shell;
use super::gestures::up_and_down;
use super::views::{LIST_PAD_X, LIST_PAD_Y, Line, Lines};
use crate::theme::Palette;
use crate::widgets::{FILE_ROWS, icon, row_fill};

/// How a row's dates are written: in the setting's style (B16), relative to `now`.
struct Dates {
    now: xx_core::dates::Zoned,
    style: DateStyle,
}

impl Dates {
    fn text(&self, t: Option<std::time::SystemTime>) -> String {
        match t {
            Some(t) => format_date(t, &self.now, DateFormat::system(), self.style),
            None => "—".into(),
        }
    }
}

fn cell_text(e: &Entry, c: Column, dates: &Dates) -> String {
    match c {
        Column::Modified => dates.text(e.modified),
        // A folder: its item count or size, as `[files] folder_size` says (S4).
        Column::Size => {
            if e.is_dir {
                e.meta()
            } else {
                format_size(e.size)
            }
        }
        Column::Kind => kind_text(e).to_owned(),
        Column::Permissions => match e.permissions() {
            none if none.is_empty() => "—".into(),
            some => some,
        },
        Column::Extension => e
            .path
            .extension()
            .map(|ext| ext.to_string_lossy().into_owned())
            .unwrap_or_default(),
        Column::Created => dates.text(e.created),
        Column::Accessed => dates.text(e.accessed),
        Column::Owner => match (&e.owner_name, e.owner) {
            (Some(name), _) if !name.is_empty() => name.to_string(),
            (_, Some(id)) => id.to_string(),
            _ => "—".into(),
        },
        Column::Group => e.group.map_or_else(|| "—".into(), |id| id.to_string()),
        Column::Path => e.path.to_string_lossy().into_owned(),
        Column::OriginalLocation => e
            .trash
            .as_ref()
            .map(|t| {
                // "~/Documents", as Dolphin shows it; full paths elsewhere.
                let folder = t.folder();
                if folder.as_os_str().is_empty() {
                    return "—".into();
                }
                match folder.strip_prefix(xx_desktop::xdg::home()) {
                    Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
                    Ok(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.to_string_lossy()),
                    Err(_) => folder.to_string_lossy().into_owned(),
                }
            })
            .unwrap_or_else(|| "—".into()),
        Column::Deleted => dates.text(e.trash.as_ref().and_then(|t| t.deleted)),
        Column::CloudStatus => e
            .cloud_state()
            .map(|state| state.label().to_owned())
            .unwrap_or_default(),
        c => media_text(e, c, dates),
    }
}

/// Quantities line up on the right, as Size does.
fn kind_text(e: &Entry) -> &str {
    (e.type_name.as_deref()).unwrap_or(if e.is_dir { "Folder" } else { "File" })
}

/// What a fitted Kind width depends on: the listing (its generation and length) and the font.
pub(super) type KindFitKey = (u64, usize, u32, &'static str);

/// UI-4: Kind grows to fit its longest text up to this, when the user hasn't sized it.
const KIND_FIT_MAX: f32 = 300.;
/// The most values a header's filter menu lists (V11): more would not fit a screen.
const FACETS_MAX: usize = 24;
/// What Name keeps before Kind grows into it.
const NAME_KEEP: f32 = 260.;

/// `text` as rows set it, in design units.
fn text_width(window: &Window, text: &str, p: Palette) -> f32 {
    let run = gpui::TextRun {
        len: text.len(),
        font: gpui::font(p.font),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    crate::scale::units(
        window
            .text_system()
            .shape_line(text.to_owned().into(), px(p.text_size.0), &[run], None)
            .width,
    )
}

fn right_aligned(c: Column) -> bool {
    matches!(
        c,
        Column::Size | Column::Length | Column::Bitrate | Column::Pages
    )
}

/// A media column's cell: empty until read and when the file has no such value.
fn media_text(e: &Entry, c: Column, dates: &Dates) -> String {
    let Some(m) = e.media.as_deref() else {
        return String::new();
    };
    let text = |s: &Option<Box<str>>| s.as_deref().unwrap_or_default().to_string();
    match c {
        Column::Dimensions => m
            .dimensions
            .map(|(w, h)| format!("{w} × {h}"))
            .unwrap_or_default(),
        Column::DateTaken => match m.taken_time() {
            Some(t) => dates.text(Some(t)),
            None => String::new(),
        },
        Column::Camera => text(&m.camera),
        Column::Length => m
            .duration_ms
            .map(xx_core::media::format_duration)
            .unwrap_or_default(),
        Column::Bitrate => m.bitrate.map(|b| format!("{b} kbit/s")).unwrap_or_default(),
        Column::Artist => text(&m.artist),
        Column::Album => text(&m.album),
        Column::Track => m.track.map(|n| n.to_string()).unwrap_or_default(),
        Column::Title => text(&m.title),
        Column::Pages => m.pages.map(|p| p.to_string()).unwrap_or_default(),
        Column::Authors => text(&m.authors),
        _ => String::new(),
    }
}

/// A column header being dragged; Settings' column list (S17) drags the same.
pub(crate) struct DraggedColumn(pub(crate) Column);

impl Render for DraggedColumn {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(cx);
        div()
            .bg(p.surface)
            .text_color(p.text)
            .border_1()
            .border_color(p.border)
            .rounded(p.corner(4.))
            .px(px(8.))
            .child(self.0.label())
    }
}

/// The cloud badges' column: a badge, or the header's cloud and sort arrow.
const BADGE_COLUMN: f32 = 28.;

impl Shell {
    /// The header of the badges' column: a cloud, which sorts by status.
    fn cloud_header(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let key = SortKey::Column(Column::CloudStatus);
        let sort = self.settings.sort;
        let active = sort.key == key;
        let color = if active { p.text } else { p.text_muted };
        let cell = div()
            .id("cloud-column")
            .debug_selector(|| "cloud-column".into())
            .role(Role::ColumnHeader)
            .aria_label(key.label())
            .when(active, |d| {
                d.aria_description(if sort.descending {
                    "Sorted descending"
                } else {
                    "Sorted ascending"
                })
            })
            .w(px(BADGE_COLUMN))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .child(icon("cloud-line", 14., color))
            .when(active, |d| {
                let arrow = if sort.descending {
                    "chevron-up"
                } else {
                    "chevron-down"
                };
                d.child(icon(arrow, 12., color))
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_sort_key(key, cx)));
        div()
            .flex_none()
            .child(crate::widgets::tip(key.label(), cell))
    }

    fn header_cell(
        &self,
        key: SortKey,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let sort = self.settings.sort;
        let active = key == sort.key;
        let label = match key {
            // The folder an item is in, not its whole path (V18).
            SortKey::Column(Column::Path) if self.library_name().is_some() => "Location",
            _ => key.label(),
        };
        let facets = match key {
            SortKey::Column(c) if c.has_facets() => Some(c),
            _ => None,
        };
        // Blackbird's column headers are uppercase captions.
        let shown: SharedString = if p.dense {
            label.to_uppercase().into()
        } else {
            label.into()
        };
        div()
            .id(label)
            .debug_selector(move || format!("header-{label}"))
            .role(Role::ColumnHeader)
            .aria_label(label)
            .when(active, |d| {
                d.aria_description(if sort.descending {
                    "Sorted descending"
                } else {
                    "Sorted ascending"
                })
            })
            .flex()
            .items_center()
            .gap(px(4.))
            .when(matches!(key, SortKey::Column(c) if right_aligned(c)), |d| {
                d.justify_end()
            })
            .cursor_pointer()
            .when(active, |d| {
                d.text_color(p.text).font_weight(FontWeight::MEDIUM)
            })
            .when(p.dense, |d| d.font_weight(FontWeight::MEDIUM))
            .child(shown)
            .when(active, |d| {
                d.child(icon(
                    if sort.descending {
                        "chevron-up"
                    } else {
                        "chevron-down"
                    },
                    14.,
                    p.text,
                ))
            })
            .when_some(facets, |d, c| {
                d.group(label).child(self.facet_button(c, label, p, cx))
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_sort_key(key, cx)))
    }

    /// V11: a header's filter button, there under the pointer and while the column filters.
    fn facet_button(
        &self,
        column: Column,
        header: &'static str,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let on = self.listing.facets().iter().any(|(c, _)| *c == column);
        div()
            .id("filter")
            .debug_selector(move || format!("filter-{}", column.token()))
            .role(Role::Button)
            .aria_label(format!("Filter by {}", column.label()))
            .flex_none()
            .px(px(2.))
            .rounded(p.corner(4.))
            .hover(|s| s.bg(p.row_hover))
            .when(!on, |d| {
                d.opacity(0.).group_hover(header, |s| s.opacity(1.))
            })
            .child(icon("sliders", 12., if on { p.link } else { p.text_muted }))
            // Neither a sort nor the start of moving the column.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.open_facet_menu(column, e.position(), window, cx);
            }))
    }

    pub(super) fn open_facet_menu(
        &mut self,
        column: Column,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut values = self.listing.facet_values(column, &xx_core::dates::now());
        let more = values.len().saturating_sub(FACETS_MAX);
        if more > 0 {
            // The commonest, still in the menu's order, and whatever is picked.
            let mut counts: Vec<usize> = values.iter().map(|v| v.count).collect();
            counts.sort_unstable_by(|a, b| b.cmp(a));
            let least = counts[FACETS_MAX - 1];
            let mut room = FACETS_MAX - counts.iter().filter(|n| **n > least).count();
            values.retain(|v| {
                v.picked
                    || v.count > least
                    || (v.count == least && room > 0 && {
                        room -= 1;
                        true
                    })
            });
        }
        let mut items: Vec<MenuItem> = values
            .into_iter()
            .map(|v| {
                let id = format!("facet:{}:{}", column.token(), v.label);
                let count = xx_core::format_count(v.count as u64);
                MenuItem::new(id, format!("{} ({count})", v.label)).checked(v.picked)
            })
            .collect();
        if items.is_empty() {
            return;
        }
        if !self.listing.facets().is_empty() {
            items.push(MenuItem::separator());
            items.push(MenuItem::new("facets-clear", "Clear column filters"));
        }
        self.show_menu(items, Vec::new(), position, window, cx);
    }

    /// A pick from a header's menu: `column:value`.
    pub(super) fn pick_facet(&mut self, pick: &str, cx: &mut Context<Self>) {
        if let Some((column, value)) = pick.split_once(':')
            && let Some(column) = Column::from_token(column)
        {
            (self.listing).toggle_facet(column, value, &xx_core::dates::now());
            self.after_selection(None, cx);
        }
    }

    pub(super) fn clear_facets(&mut self, cx: &mut Context<Self>) {
        self.listing.clear_facets();
        self.after_selection(None, cx);
    }

    /// What the headers filter by, for the status bar: "Kind: PDF document, Folder".
    pub(super) fn facets_text(&self) -> Option<String> {
        let facets = self.listing.facets();
        let one = |(column, labels): &(Column, Vec<String>)| {
            format!("{}: {}", column.label(), labels.join(", "))
        };
        (!facets.is_empty()).then(|| facets.iter().map(one).collect::<Vec<_>>().join(" · "))
    }

    /// A List view column's width: the user's, else Kind fitted to its text (UI-4), else the
    /// column's default.
    pub(super) fn details_width(&self, c: Column) -> u16 {
        if c == Column::Kind
            && self.settings.chosen_column_width(c).is_none()
            && let Some(held) = self.held_kind()
        {
            return held;
        }
        if c == Column::Kind
            && self.settings.chosen_column_width(c).is_none()
            && let Some((_, fitted)) = self.kind_fit.get()
        {
            return fitted.min(self.kind_room());
        }
        self.settings.column_width(c)
    }

    /// The most Kind may take and still leave Name [`NAME_KEEP`]: the pane's width less the
    /// other columns, their gaps and the padding. Never less than Kind's default.
    fn kind_room(&self) -> u16 {
        let columns = &self.settings.columns;
        let mut others: f32 = (columns.iter())
            .filter(|c| **c != Column::Kind)
            .map(|c| f32::from(self.settings.column_width(*c)) + 12.)
            .sum();
        if self.has_cloud_column() {
            others += BADGE_COLUMN + 12.;
        }
        let room = crate::scale::units(self.view_bounds.size.width)
            - 2. * LIST_PAD_X
            - 24.
            - 12.
            - others
            - NAME_KEEP;
        room.max(f32::from(Column::Kind.default_width())).round() as u16
    }

    /// Fit Kind to the widest kind listed (UI-4): Kind clipped ("Tar archive (gzip-com…")
    /// while Name had room to give. Measured once per listing, not every frame.
    fn fit_kind(&self, p: Palette, window: &Window) {
        if !self.settings.columns.contains(&Column::Kind)
            || self.settings.chosen_column_width(Column::Kind).is_some()
        {
            return;
        }
        let key = (
            self.generation,
            self.listing.len(),
            p.text_size.0.to_bits(),
            p.font,
        );
        if self.kind_fit.get().is_some_and(|(k, _)| k == key) {
            return;
        }
        let mut seen = HashSet::new();
        let mut widest: f32 = 0.;
        for e in self.listing.entries() {
            let text = kind_text(e);
            if seen.insert(text) {
                widest = widest.max(text_width(window, text, p));
            }
        }
        let default = f32::from(Column::Kind.default_width());
        let fitted = (widest.ceil() + 2.).clamp(default, KIND_FIT_MAX) as u16;
        self.kind_fit.set(Some((key, fitted)));
    }

    pub(super) fn render_list_view(
        &self,
        p: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.fit_kind(p, window);
        let columns = &self.settings.columns;
        let mut header = div()
            .id("list-header")
            .role(Role::Row)
            .aria_row_index(0)
            .flex()
            .flex_none()
            .h(px(if p.mac {
                26.
            } else if p.dense || p.panels {
                28.
            } else {
                32.
            }))
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .mx(px(LIST_PAD_X))
            .mt(px(LIST_PAD_Y))
            .text_size(px(if p.dense || p.mac { 11. } else { 12. }))
            .text_color(p.text_faint)
            .bg(p.toolbar_fill())
            .rounded_t(p.corner(4.))
            .border_b_1()
            .border_color(p.border)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_header_menu(e.position, window, cx)
                }),
            )
            .child(self.header_cell(SortKey::Name, p, cx).flex_1().min_w_0());
        let badges = self.has_cloud_column();
        if badges {
            header = header.child(self.cloud_header(p, cx));
        }
        let mut before = None;
        for &c in columns {
            let width = self.details_width(c);
            let left = before.replace((c, width));
            header = header.child(
                self.header_cell(SortKey::Column(c), p, cx)
                    .relative()
                    .w(px(f32::from(width)))
                    .flex_none()
                    .on_drag(c, |column, _, _, cx| cx.new(|_| DraggedColumn(*column)))
                    .on_drop(cx.listener(move |this, dragged: &Column, _, cx| {
                        if *dragged != c {
                            this.settings.move_column(*dragged, c);
                            this.save_settings(cx);
                        }
                    }))
                    .child(Self::header_resize_handle(left, (c, width), 12., p, cx)),
            );
        }

        let (row_h, icon_size) = self.row_size();
        let lines = self.lines();
        let list = uniform_list(
            "files",
            lines.as_ref().map_or(self.listing.len(), Lines::len),
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let Some(lines) = &lines else {
                    this.cloud.on_screen = range.clone();
                    return range
                        .map(|ix| {
                            this.render_row(ix, row_h, icon_size, p, cx)
                                .into_any_element()
                        })
                        .collect::<Vec<_>>();
                };
                this.cloud.on_screen = lines.place_range(&range);
                range
                    .map(|line| match lines.at(line) {
                        Line::Items(row, _) => this
                            .render_row(row.start, row_h, icon_size, p, cx)
                            .into_any_element(),
                        Line::Heading(number) => this
                            .group_heading(&lines.sections[number], p)
                            .h(px(row_h))
                            .px(px(8.))
                            .into_any_element(),
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .map(up_and_down)
        .size_full()
        .px(px(LIST_PAD_X))
        .pb(px(LIST_PAD_Y));

        let mut column_width: f32 = columns
            .iter()
            .map(|c| f32::from(self.details_width(*c)) + 12.)
            .sum();
        if badges {
            column_width += BADGE_COLUMN + 12.;
        }
        let table = div()
            .id("details")
            .role(FILE_ROWS.0)
            .a11y_synthetic_children(|builder| builder.parent_node().set_multiselectable())
            .aria_label(super::folder_label(&self.location))
            .aria_column_count(columns.len() + 1 + usize::from(badges))
            .aria_row_count(self.listing.len() + 1)
            .w_full()
            .min_w(px((160. + column_width).max(620.)))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(header)
            .children(self.render_parent_row(true, p, cx))
            .child(
                div()
                    .id("list-area")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::view_mouse_down))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| this.band_end(cx)),
                    )
                    .child(list)
                    .child(self.view_overlay(p, cx)),
            );
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("details-scroll")
                    .flex()
                    .size_full()
                    .overflow_x_scroll()
                    .child(table),
            )
            // Anchor the vertical thumb to the visible viewport, not the wider table.
            .child(self.view_scrollbar(p))
            .into_any_element()
    }

    fn render_row(
        &self,
        ix: usize,
        row_h: f32,
        icon_size: f32,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let e = &self.listing.entries()[ix];
        let selected = self.listing.is_selected(&e.path);
        // In single-click mode items open on a click and show the pointing hand (B14).
        let single = crate::settings::single_click(cx);
        let glyph = self.small_icon(e, icon_size, p, cx);
        let glyph = self.selectable(ix, glyph, icon_size, p, cx);
        let e = &self.listing.entries()[ix];
        let mut row = div()
            .id(ElementId::Path(e.path.as_path().into()))
            .role(FILE_ROWS.1)
            .aria_row_index(ix + 1)
            .aria_label(SharedString::from(e.display_name.clone()))
            .aria_selected(selected)
            .when(self.listing.is_cursor(&e.path), |d| {
                d.aria_active_descendant()
            })
            .w_full()
            .h(px(row_h))
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .group(super::views::ITEM_GROUP)
            .when(single, |d| d.cursor_pointer())
            .when(!single, |d| d.cursor_default())
            // Blackbird's and Finder's striped rows; Finder's are rounded, as its selection is.
            .when((p.dense || p.mac) && !selected && ix % 2 == 1, |d| {
                d.bg(p.row_alt)
            })
            .when(p.mac, |d| d.rounded(px(p.row_radius)))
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
            .when(!selected && !p.panels, |d| d.hover(|s| s.bg(p.row_hover)))
            // UI-25: just appeared or changed; under the row's contents.
            .when_some(
                self.fresh_glow(&e.path, px(p.row_radius), p, cx),
                |d, glow| d.relative().child(glow),
            )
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
            .child(
                div()
                    .id("name")
                    .role(Role::Cell)
                    .aria_label(e.display_name.clone())
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .children(self.tree_arrow(e, selected, p, cx))
                    .child(glyph)
                    .child(
                        match self.is_renaming(&e.path) {
                            true => self.inline_rename_editor(cx),
                            false => None,
                        }
                        .unwrap_or_else(|| super::name_line(e, cx).into_any_element()),
                    )
                    .children(self.draft_mark(&e.path, p))
                    .children(crate::tags::dots(&e.tags, 11., p.background))
                    .children(self.progress_bar(e, 48., p)),
            )
            // LAB-1: going to the Trash in the draft.
            .when(self.draft_trashing(&e.path), |row| row.opacity(0.5));
        if self.has_cloud_column() {
            row = row.child(
                div()
                    .id("cloud-cell")
                    .role(Role::Cell)
                    .w(px(BADGE_COLUMN))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .children(super::cloud::badge(e, p, cx)),
            );
        }
        row = self.entry_drag(row, &e.path, e.is_dir, cx);
        if super::browsable_folder(e) {
            row = Self::folder_drop(
                Self::spring_target(row, e.path.clone(), cx),
                e.path.clone(),
                cx,
            );
        }
        let dates = Dates {
            now: xx_core::dates::now(),
            style: crate::settings::date_style(cx),
        };
        for c in &self.settings.columns {
            let mono = matches!(
                c,
                Column::Size
                    | Column::Permissions
                    | Column::Path
                    | Column::Dimensions
                    | Column::Length
                    | Column::Bitrate
                    | Column::Pages
            );
            // In search results, Path is the folder the item is in, from where the search
            // started ("docs/2026", "." for the folder itself).
            let text = match (*c, self.is_searching()) {
                (Column::Path, true) if self.library_name().is_some() => {
                    let folder = e.path.parent().unwrap_or(&e.path);
                    super::computer::tilde(folder).replace(['\n', '\r'], " ")
                }
                (Column::Path, true) => e
                    .path
                    .parent()
                    .and_then(|folder| folder.strip_prefix(&self.location).ok())
                    .map(|rest| {
                        if rest.as_os_str().is_empty() {
                            ".".to_owned()
                        } else {
                            rest.to_string_lossy().into_owned()
                        }
                    })
                    .unwrap_or_else(|| cell_text(e, *c, &dates)),
                _ => cell_text(e, *c, &dates),
            };
            // An archive found for what is in it (S35).
            let text = match self.found_inside(&e.path).filter(|_| *c == Column::Path) {
                Some(inside) => found_text(&text, inside),
                None => text,
            };
            row = row.child(
                div()
                    .id(c.token())
                    .role(Role::Cell)
                    .aria_label(text.clone())
                    .w(px(f32::from(self.details_width(*c))))
                    .flex_none()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(match p.item_selected_detail {
                        Some(detail) if selected => detail,
                        _ => p.text_faint,
                    })
                    .when(right_aligned(*c), |d| d.flex().justify_end())
                    .when(mono, |d| {
                        d.font_family(crate::theme::figures()).text_size(px(12.))
                    })
                    .child(text),
            );
        }
        row
    }
}

/// `docs/2026 · has q3.pdf and 2 more`: where it is in the archive shows on opening it.
fn found_text(folder: &str, inside: &xx_search::Inside) -> String {
    let first = inside.first.file_name().unwrap_or_default();
    let first = first.to_string_lossy();
    let more = match inside.more {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    match folder {
        "." => format!("has {first}{more}"),
        folder => format!("{folder} · has {first}{more}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_found_in_an_archive() {
        let inside = |more| xx_search::Inside {
            first: "a/q3.pdf".into(),
            more,
        };
        assert_eq!(found_text(".", &inside(0)), "has q3.pdf");
        assert_eq!(
            found_text("docs", &inside(2)),
            "docs · has q3.pdf and 2 more"
        );
    }

    use gpui::{Bounds, point, size};

    /// UI-4: Kind takes its fitted width while Name keeps room, never less than its default,
    /// and a width the user dragged wins.
    #[gpui::test]
    fn kind_fits_unless_name_needs_the_room_or_the_user_sized_it(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
        });
        let path = dir.path().to_path_buf();
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path, cx));
        visual.run_until_parked();
        shell.update(visual, |s, _| {
            let wide = |w: f32| Bounds::new(point(px(0.), px(0.)), size(px(w), px(600.)));
            let default = Column::Kind.default_width();
            s.kind_fit.set(Some(((0, 0, 0, ""), 230)));
            s.view_bounds = wide(1100.);
            assert_eq!(s.details_width(Column::Kind), 230);
            s.view_bounds = wide(560.);
            assert_eq!(s.details_width(Column::Kind), default);
            s.view_bounds = wide(1100.);
            s.settings.set_column_width(Column::Kind, 120);
            assert_eq!(s.details_width(Column::Kind), 120);
        });
    }

    /// The line between two headers follows the pointer, whichever two they are.
    #[gpui::test]
    fn dragging_between_headers_moves_that_line(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, MouseButton};
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("one.txt"), "1").unwrap();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
        });
        let path = dir.path().to_path_buf();
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path, cx));
        visual.simulate_resize(size(px(1300.), px(700.)));
        visual.run_until_parked();
        let columns = shell.read_with(visual, |s, _| s.settings.columns.clone());
        let label = |c: Column| SortKey::Column(c).label();
        for pair in 0..columns.len() {
            for by in [-40., 25.] {
                let right = label(columns[pair]);
                let left = pair.checked_sub(1).map_or("Name", |i| label(columns[i]));
                let at = |visual: &mut gpui::VisualTestContext, l: &str| {
                    let name: &'static str = format!("header-{l}").leak();
                    visual.debug_bounds(name).unwrap()
                };
                let (a, b) = (at(visual, left), at(visual, right));
                let from = point((a.right() + b.left()) / 2., b.center().y);
                visual.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
                let to = from + point(px(by), px(0.));
                visual.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
                visual.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
                visual.run_until_parked();
                for moved in [
                    at(visual, left).right() - a.right(),
                    at(visual, right).left() - b.left(),
                ] {
                    assert!(
                        (moved - px(by)).abs() < px(1.),
                        "{left} | {right}: {moved:?}"
                    );
                }
                // Neither a sort nor a column moved.
                shell.read_with(visual, |s, _| {
                    assert_eq!(s.settings.columns, columns);
                    assert_eq!(s.settings.sort.key, SortKey::Name);
                });
            }
        }
        // Kept for the next time.
        let widths = shell.read_with(visual, |s, _| s.settings.clone());
        visual.read(|cx| assert_eq!(cx.global::<crate::Views>().0.get(dir.path()), widths));
    }

    /// Each pane keeps its own sorting and view, also of one folder or of one that was never
    /// given a view; what is meant for all folders reaches both.
    #[gpui::test]
    fn a_pane_keeps_its_view_when_another_changes(cx: &mut gpui::TestAppContext) {
        use xx_core::ViewMode;
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
        });
        let open = |cx: &mut gpui::TestAppContext, path: &std::path::Path| {
            let path = path.to_path_buf();
            let shell = cx.add_window_view(|_, cx| Shell::new(path, cx)).0;
            cx.run_until_parked();
            shell
        };
        let left = open(cx, dir.path());
        let same = open(cx, dir.path());
        let elsewhere = open(cx, other.path());
        let view = |cx: &gpui::TestAppContext, shell: &gpui::Entity<Shell>| {
            shell.read_with(cx, |s, _| (s.settings.sort.key, s.settings.mode))
        };
        let before = view(cx, &same);
        left.update(cx, |s, cx| {
            s.set_sort_key(SortKey::Column(Column::Size), cx);
            s.settings.mode = ViewMode::Icons;
            s.save_settings(cx);
        });
        cx.run_until_parked();
        let changed = (SortKey::Column(Column::Size), ViewMode::Icons);
        assert_ne!(before, changed);
        assert_eq!(view(cx, &left), changed);
        assert_eq!(view(cx, &same), before);
        assert_eq!(view(cx, &elsewhere), before);
        // It is the folder's saved view all the same.
        let later = open(cx, dir.path());
        assert_eq!(view(cx, &later), changed);

        // "Apply to all sub-folders" reaches what is open below, and nothing else.
        let settings = left.read_with(cx, |s, _| s.settings.clone());
        cx.update(|cx| {
            cx.update_global::<crate::Views, _>(|v, _| v.0.apply_below(dir.path(), &settings))
        });
        cx.run_until_parked();
        assert_eq!(view(cx, &same), changed);
        assert_eq!(view(cx, &elsewhere), before);
        // "Use these settings for all folders" is shared, then and afterwards.
        cx.update(|cx| cx.update_global::<crate::Views, _>(|v, _| v.0.toggle_global(settings)));
        cx.run_until_parked();
        assert_eq!(view(cx, &elsewhere), changed);
        left.update(cx, |s, cx| s.set_sort_key(SortKey::Name, cx));
        cx.run_until_parked();
        assert_eq!(view(cx, &elsewhere), (SortKey::Name, ViewMode::Icons));
    }
}
