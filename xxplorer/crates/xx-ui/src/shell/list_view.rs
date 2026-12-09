//! Details view (plan §3.2 "List view"): sortable header, configurable columns, 32 px rows.

use crate::scale::px;
use gpui::{
    AnyElement, ClickEvent, Context, ElementId, FontWeight, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::*, uniform_list,
};
use xx_core::dates::{DateFormat, DateStyle, format_date};
use xx_core::{Column, Entry, SortKey, format_size};

use super::Shell;
use super::column_layout::ResizeTarget;
use super::views::{LIST_PAD_X, LIST_PAD_Y};
use crate::assets::MONO;
use crate::theme::Palette;
use crate::widgets::{icon, inset_bar};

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
        Column::Size => {
            if e.is_dir {
                "—".into()
            } else {
                format_size(e.size)
            }
        }
        Column::Kind => e
            .type_name
            .as_deref()
            .map(str::to_string)
            .unwrap_or_else(|| if e.is_dir { "Folder" } else { "File" }.into()),
        Column::Permissions => e.permissions(),
        Column::Extension => e
            .path
            .extension()
            .map(|ext| ext.to_string_lossy().into_owned())
            .unwrap_or_default(),
        Column::Created => dates.text(e.created),
        Column::Accessed => dates.text(e.accessed),
        Column::Owner => e.owner.map_or_else(|| "—".into(), |id| id.to_string()),
        Column::Group => e.group.map_or_else(|| "—".into(), |id| id.to_string()),
        Column::Path => e.path.to_string_lossy().into_owned(),
        Column::OriginalLocation => e
            .trash
            .as_ref()
            .map(|t| {
                // "~/Documents", as Dolphin shows it; full paths elsewhere.
                let folder = t.folder();
                match folder.strip_prefix(xx_desktop::xdg::home()) {
                    Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
                    Ok(rest) => format!("~/{}", rest.to_string_lossy()),
                    Err(_) => folder.to_string_lossy().into_owned(),
                }
            })
            .unwrap_or_else(|| "—".into()),
        Column::Deleted => dates.text(e.trash.as_ref().and_then(|t| t.deleted)),
        c => media_text(e, c, dates),
    }
}

/// Quantities line up on the right, as Size does.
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
        Column::Title => text(&m.title),
        Column::Pages => m.pages.map(|p| p.to_string()).unwrap_or_default(),
        Column::Authors => text(&m.authors),
        _ => String::new(),
    }
}

struct DraggedColumn(Column);

impl Render for DraggedColumn {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::content_palette(cx);
        div()
            .bg(p.surface)
            .text_color(p.text)
            .border_1()
            .border_color(p.border)
            .rounded(px(4.))
            .px(px(8.))
            .child(self.0.label())
    }
}

impl Shell {
    fn header_cell(
        &self,
        key: SortKey,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let sort = self.settings.sort;
        let active = key == sort.key;
        let label = key.label();
        // Blackbird's column headers are uppercase captions.
        let shown: SharedString = if p.dense {
            label.to_uppercase().into()
        } else {
            label.into()
        };
        div()
            .id(label)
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
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_sort_key(key, cx)))
    }

    pub(super) fn render_list_view(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let columns = &self.settings.columns;
        let mut header = div()
            .id("list-header")
            .role(Role::Row)
            .aria_row_index(0)
            .flex()
            .flex_none()
            .h(px(if p.dense { 28. } else { 32. }))
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .mx(px(LIST_PAD_X))
            .mt(px(LIST_PAD_Y))
            .text_size(px(if p.dense { 11. } else { 12. }))
            .text_color(p.text_muted)
            .bg(p.toolbar_fill())
            .rounded_t(px(4.))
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
        for &c in columns {
            let width = self.settings.column_width(c);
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
                    .child(Self::column_resize_handle(
                        ResizeTarget::Details(c),
                        width,
                        p,
                        cx,
                    )),
            );
        }

        let (row_h, icon_size) = self.row_size();
        let list = uniform_list(
            "files",
            self.listing.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                range
                    .map(|ix| this.render_row(ix, row_h, icon_size, p, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full()
        .px(px(LIST_PAD_X))
        .pb(px(LIST_PAD_Y));

        let column_width: f32 = columns
            .iter()
            .map(|c| f32::from(self.settings.column_width(*c)) + 12.)
            .sum();
        let table = div()
            .id("details")
            .role(Role::Table)
            .aria_label(super::folder_label(&self.location))
            .aria_column_count(columns.len() + 1)
            .aria_row_count(self.listing.len() + 1)
            .w_full()
            .min_w(px((160. + column_width).max(620.)))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(header)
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
            .id("details-scroll")
            .flex()
            .flex_1()
            .min_h_0()
            .overflow_x_scroll()
            .child(table)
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
            .role(Role::Row)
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
            .rounded(px(if p.dense { 0. } else { 4. }))
            .group(super::views::ITEM_GROUP)
            .when(single, |d| d.cursor_pointer())
            .when(!single, |d| d.cursor_default())
            // Blackbird's striped rows.
            .when(p.dense && !selected && ix % 2 == 1, |d| d.bg(p.row_alt))
            .when(selected, |d| {
                d.bg(p.selected)
                    .font_weight(FontWeight::MEDIUM)
                    .shadow(vec![inset_bar(p.selection)])
            })
            .when(!selected, |d| d.hover(|s| s.bg(p.muted.opacity(0.5))))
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
                    .child(glyph)
                    .child(
                        match self.is_renaming(&e.path) {
                            true => self.inline_rename_editor(cx),
                            false => None,
                        }
                        .unwrap_or_else(|| {
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(super::shown_name(e, cx))
                                .into_any_element()
                        }),
                    ),
            );
        row = self.entry_drag(row, &e.path, e.is_dir, cx);
        if e.is_dir {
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
            row = row.child(
                div()
                    .id(c.token())
                    .role(Role::Cell)
                    .aria_label(text.clone())
                    .w(px(f32::from(self.settings.column_width(*c))))
                    .flex_none()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(p.text_muted)
                    .when(right_aligned(*c), |d| d.flex().justify_end())
                    .when(mono, |d| d.font_family(MONO).text_size(px(12.)))
                    .child(text),
            );
        }
        row
    }
}
