//! Small element builders in the design's style (plan §3.2).

use crate::scale::px;
use gpui::accesskit::AriaCurrent;
use gpui::{
    App, Div, ElementId, Hsla, InteractiveElement, IntoElement, MouseButton, ParentElement, Role,
    SharedString, Stateful, Styled, div, img, prelude::*,
};
use xx_core::EntryKind;
use xx_core::config::BadgeStyle;

use crate::theme::Palette;

/// The kit's colour-only builders, which every theme shares.
pub use blackbird::widgets::{icon, stop, top_bar};

/// The rounded fill of a list row in Dark ([`Palette::panels`]), its first child: 1 px short of
/// the row above and below, so that neighbours sit 2 px apart as OpenCode's do. The row is
/// `relative()` and the hover group `group`. Nothing in the other themes, whose rows paint
/// themselves edge to edge.
pub fn row_fill(selected: bool, group: &'static str, p: Palette) -> Option<Div> {
    p.panels.then(|| {
        let fill = div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(1.))
            .bottom(px(1.))
            .rounded(px(p.row_radius));
        if selected {
            fill.bg(p.selected)
        } else {
            fill.group_hover(group, |s| s.bg(p.row_hover))
        }
    })
}

pub fn section_label(
    text: impl Into<SharedString>,
    gap_above: bool,
    p: Palette,
) -> impl IntoElement {
    let text = text.into();
    div()
        .id(ElementId::Name(text.clone()))
        .role(Role::Heading)
        .aria_label(text.clone())
        .text_size(px(12.))
        .text_color(p.text_muted)
        .when(p.panels, |d| {
            d.text_size(px(p.text_size.0))
                .font_weight(gpui::FontWeight::MEDIUM)
        })
        // Finder's: small, semibold and quiet.
        .when(p.mac, |d| {
            d.text_size(px(11.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(p.text_faint)
        })
        .px(px(8.))
        .pt(px(if gap_above { 16. } else { 8. }))
        .pb(px(4.))
        .child(text)
}

/// The column a sidebar sits in, `width` wide and as high as its window or dialog: a bar beside
/// the content, a rounded box on the Mac and in the macOS themes (a larger, quieter card, as
/// Tahoe's), or the window itself in Dark.
pub fn sidebar_column(width: f32, p: Palette) -> Div {
    let boxed = sidebar_boxed(p);
    div()
        .w(px(width))
        .flex_none()
        .when(boxed, |nav| {
            nav.m(px(8.))
                .rounded(p.corner(if p.mac { 14. } else { 8. }))
                .border_1()
                .overflow_hidden()
        })
        .when(!boxed && !p.panels, |nav| nav.h_full().border_r_1())
        .when(!p.panels, |nav| nav.bg(p.surface).px(px(8.)))
        .when(p.panels, |nav| {
            nav.h_full().pl(px(11.)).pr(px(3.)).line_height(px(16.))
        })
        .border_color(if p.mac { p.subtle_border } else { p.border })
        .pb(px(12.))
        .flex()
        .flex_col()
}

/// Whether [`sidebar_column`] is a box with a margin round it, not a bar.
fn sidebar_boxed(p: Palette) -> bool {
    (crate::mac_frame::active() || p.mac) && !p.panels
}

/// The room a [`sidebar_column`] `width` wide takes, its margin included (B26's slide).
pub fn sidebar_room(width: f32, p: Palette) -> f32 {
    if sidebar_boxed(p) { width + 16. } else { width }
}

/// What stands beside [`sidebar_column`]: in Dark a rounded panel set into the window.
pub fn content_panel(p: Palette) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .when(!p.panels, |main| main.h_full())
        .when(p.panels, |main| {
            main.m(px(crate::theme::PANEL_GAP))
                .rounded(p.corner(10.))
                .border_1()
                .border_color(p.border)
                .bg(p.background)
                .overflow_hidden()
        })
        .flex()
        .flex_col()
}

pub fn sidebar_row(
    id: impl Into<ElementId>,
    ic: &str,
    label: impl Into<SharedString>,
    active: bool,
    disabled: bool,
    p: Palette,
) -> Stateful<Div> {
    let color = sidebar_icon_color(active, disabled, p);
    let size = crate::theme::sidebar_icons().0;
    sidebar_row_with(id, icon(ic, size, color), label, active, disabled, p)
}

pub fn sidebar_icon_color(active: bool, disabled: bool, p: Palette) -> Hsla {
    if p.mac && !disabled {
        // Finder tints its sidebar's icons, selected or not.
        p.place_icon
    } else if active {
        p.text
    } else if disabled {
        p.disabled
    } else {
        p.place_icon
    }
}

/// [`sidebar_row`] with a picture of its own.
pub fn sidebar_row_with(
    id: impl Into<ElementId>,
    picture: impl IntoElement,
    label: impl Into<SharedString>,
    active: bool,
    disabled: bool,
    p: Palette,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .a11y_synthetic_children(move |builder| {
            if active {
                builder
                    .parent_node()
                    .set_aria_current(AriaCurrent::Location);
            }
            if disabled {
                builder.parent_node().set_disabled();
            }
        })
        .h(px(if p.panels || p.mac { 28. } else { 32. }
            + crate::theme::sidebar_icons().1
            - if crate::theme::compact() {
                crate::theme::COMPACT_SIDEBAR
            } else {
                0.
            }))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .px(px(8.))
        .rounded(px(if p.mac { 8. } else { p.row_radius }))
        .text_color(if active { p.text } else { p.name })
        .when(!disabled, |d| d.cursor_pointer())
        .when(disabled, |d| d.text_color(p.disabled))
        .when(active, |d| {
            d.bg(p.selected)
                .font_weight(p.selected_weight())
                .shadow(p.bar())
        })
        .when(!active && !disabled, |d| d.hover(|s| s.bg(p.hover)))
        .child(picture)
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(label),
        )
}

/// An icon-only control's tooltip: its name and, where it has one, its shortcut
/// (backlog B2). mkit's Tooltip owns the delay and styling.
pub fn tip(label: impl Into<String>, child: impl IntoElement) -> mkit::tooltip::Tooltip {
    mkit::tooltip::Tooltip::new(label, child)
}

/// One of the cloud or lock badges in the style picked in Settings, in its own colours. `dark`:
/// what it is drawn on. The files are drawn at twice their own size, so a badge is sharpest at
/// that size: 18 × 14 for the clouds, 20 × 20 for the lock.
pub fn badge_icon(name: &str, width: f32, height: f32, dark: bool, cx: &App) -> impl IntoElement {
    img(SharedString::from(match crate::settings::badges(cx) {
        BadgeStyle::Blue => format!("icons/{name}.svg"),
        BadgeStyle::Metal if dark => format!("icons/metal/{name}-dark.svg"),
        BadgeStyle::Metal => format!("icons/metal/{name}-light.svg"),
    }))
    .w(px(width))
    .h(px(height))
    .flex_none()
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
        .rounded(p.corner(6.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(p.hover))
        // Callers name it.
        .role(Role::Button)
        .on_mouse_down(MouseButton::Left, stop)
        .child(icon(ic, 16., color))
}

pub fn nav_button(id: &'static str, ic: &'static str, enabled: bool, p: Palette) -> Stateful<Div> {
    let d = div()
        .id(id)
        .size(px(32.))
        .when(p.panels, |d| d.size(px(28.)).m(px(2.)))
        // In a capsule ([`capsule`]): Finder's 30 px high, with round ends.
        .when(p.mac, |d| d.h(px(30.)).rounded(p.corner(15.)))
        .rounded(p.corner(6.))
        .flex()
        .items_center()
        .justify_center()
        .role(Role::Button)
        .a11y_synthetic_children(move |builder| {
            if !enabled {
                builder.parent_node().set_disabled();
            }
        })
        .on_mouse_down(MouseButton::Left, stop)
        .child(icon(ic, 16., if enabled { p.text } else { p.disabled }));
    if enabled {
        d.cursor_pointer().hover(|s| s.bg(p.hover))
    } else {
        d
    }
}

/// A group of toolbar buttons in the macOS themes: Tahoe's capsule, a light fill with a
/// hairline inside its edge, 34 px high. Elsewhere a plain row, as the buttons always were.
pub fn capsule(p: Palette) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .when(p.mac, |d| {
            d.h(px(34.))
                .px(px(2.))
                .rounded(p.corner(17.))
                .bg(p.capsule)
                .shadow(capsule_edge(p))
        })
}

/// A capsule's hairline, half a pixel inside its edge.
pub fn capsule_edge(p: Palette) -> Vec<gpui::BoxShadow> {
    vec![gpui::BoxShadow {
        color: p.capsule_edge,
        offset: gpui::point(gpui::px(0.), gpui::px(0.)),
        blur_radius: gpui::px(0.),
        spread_radius: px(0.5),
        inset: true,
    }]
}

/// What a row of the files is to a screen reader, and what holds the rows. Windows is only told
/// which rows are selected when they are options of a list, as Explorer's are.
pub const FILE_ROWS: (Role, Role) = if cfg!(windows) {
    (Role::ListBox, Role::ListBoxOption)
} else {
    (Role::Table, Role::Row)
};

/// Text that a screen reader reads too, such as what a dialog asks. `id` must be the only one of
/// its kind in what holds it.
pub fn read_aloud(id: &'static str, text: impl Into<SharedString>) -> gpui::Text {
    gpui::Text::new(id.into(), text.into())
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
        .role(Role::Button)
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
        EntryKind::Code => ("file-code", p.icon),
        EntryKind::Document => ("file-text", p.icon),
        EntryKind::Image => ("image", p.icon),
        EntryKind::Video => ("video", p.icon),
        EntryKind::Audio => ("file-audio", p.icon),
        EntryKind::Archive => ("archive", p.icon),
        EntryKind::Other => ("file", p.icon),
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
        "applications-other" => "grid",
        "folder-network" | "network-workgroup" => "globe",
        "document-open-recent" | "folder-open-recent" => "clock",
        "drive-harddisk" | "drive-removable-media" => "drive",
        _ => "folder",
    }
}
