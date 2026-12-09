//! Small element builders in the design's style (plan §3.2).

use crate::scale::px;
use gpui::{
    App, BoxShadow, Div, ElementId, Hsla, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, SharedString, Stateful, Styled, Svg, Window, div, point,
    prelude::*, svg,
};
use xx_core::EntryKind;

use crate::theme::Palette;

/// Mouse-down handler that keeps the click from reaching the header's window-drag handler.
pub fn stop(_: &MouseDownEvent, _: &mut Window, cx: &mut App) {
    cx.stop_propagation();
}

pub fn icon(name: &str, size: f32, color: Hsla) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

/// The design's 2 px selection bar on the left edge of active rows.
/// A 2px line along an element's top edge (Blackbird's active tab).
pub fn top_bar(color: Hsla) -> BoxShadow {
    BoxShadow {
        color,
        offset: point(px(0.), px(2.)),
        blur_radius: px(0.),
        spread_radius: px(0.),
        inset: true,
    }
}

pub fn inset_bar(color: Hsla) -> BoxShadow {
    BoxShadow {
        color,
        offset: point(px(2.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(0.),
        inset: true,
    }
}

pub fn section_label(
    text: impl Into<SharedString>,
    gap_above: bool,
    p: Palette,
) -> impl IntoElement {
    div()
        .text_size(px(12.))
        .text_color(p.text_muted)
        .px(px(8.))
        .pt(px(if gap_above { 16. } else { 8. }))
        .pb(px(4.))
        .child(text.into())
}

pub fn sidebar_row(
    id: impl Into<ElementId>,
    ic: &str,
    label: impl Into<SharedString>,
    active: bool,
    disabled: bool,
    p: Palette,
) -> Stateful<Div> {
    let icon_color = if active {
        p.text
    } else if disabled {
        p.disabled
    } else {
        p.text_muted
    };
    div()
        .id(id)
        .h(px(32.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .px(px(8.))
        .rounded(px(4.))
        .when(!disabled, |d| d.cursor_pointer())
        .when(disabled, |d| d.text_color(p.disabled))
        .when(active, |d| {
            d.bg(p.selected)
                .font_weight(gpui::FontWeight::MEDIUM)
                .shadow(vec![inset_bar(p.selection)])
        })
        .when(!active && !disabled, |d| d.hover(|s| s.bg(p.muted)))
        .child(icon(ic, 16., icon_color))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(label.into()),
        )
}

/// An icon-only control's tooltip: its name and, where it has one, its shortcut
/// (backlog B2). mkit's Tooltip owns the delay and styling.
pub fn tip(label: impl Into<String>, child: impl IntoElement) -> mkit::tooltip::Tooltip {
    mkit::tooltip::Tooltip::new(label, child)
}

pub fn icon_button(
    id: &'static str,
    ic: &'static str,
    size: f32,
    color: Hsla,
    p: Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(size))
        .flex_none()
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(p.muted))
        .on_mouse_down(MouseButton::Left, stop)
        .child(icon(ic, 16., color))
}

pub fn nav_button(id: &'static str, ic: &'static str, enabled: bool, p: Palette) -> Stateful<Div> {
    let d = div()
        .id(id)
        .size(px(32.))
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, stop)
        .child(icon(ic, 16., if enabled { p.text } else { p.disabled }));
    if enabled {
        d.cursor_pointer().hover(|s| s.bg(p.muted))
    } else {
        d
    }
}

pub fn window_control(id: &'static str, ic: &'static str, p: Palette) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(24.))
        .rounded_full()
        .bg(p.muted)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(p.border))
        .on_mouse_down(MouseButton::Left, stop)
        .child(icon(ic, 14., p.text))
}

pub fn empty_state(text: impl Into<SharedString>, p: Palette) -> impl IntoElement {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .text_color(p.text_muted)
        .child(text.into())
}

pub fn kind_icon(kind: EntryKind, p: Palette) -> (&'static str, Hsla) {
    match kind {
        EntryKind::Folder => ("folder", p.folder),
        EntryKind::Code => ("file-code", p.text_muted),
        EntryKind::Document => ("file-text", p.text_muted),
        EntryKind::Image => ("image", p.text_muted),
        EntryKind::Video => ("video", p.text_muted),
        EntryKind::Audio => ("file-audio", p.text_muted),
        EntryKind::Archive => ("archive", p.text_muted),
        EntryKind::Other => ("file", p.text_muted),
    }
}

/// Our icon for a freedesktop place icon name from `user-places.xbel`.
pub fn place_icon(freedesktop: &str) -> &'static str {
    match freedesktop {
        "user-home" => "home",
        "user-desktop" | "network-server" | "computer" => "monitor",
        "folder-documents" => "file-text",
        "folder-download" | "folder-downloads" => "download",
        "folder-pictures" => "image",
        "folder-videos" => "video",
        "folder-music" => "music",
        "user-trash" | "user-trash-full" => "trash",
        "folder-network" | "network-workgroup" => "globe",
        "document-open-recent" | "folder-open-recent" => "clock",
        "drive-harddisk" | "drive-removable-media" => "drive",
        _ => "folder",
    }
}
