//! Everything that a mouse does, with the keyboard (GUI-12): controls that come
//! into view when the Tab key gets to them, lists with arrow keys, and the sheet
//! that tells of the shortcuts.

use crate::bb::{self, Button};
use crate::theme::Palette;
use crate::window::{MainWindow, row};
use blackbird::scale::px;
use gpui::{
    AnyElement, App, Context, ElementId, FocusHandle, Focusable, FontWeight, IntoElement,
    KeyDownEvent, Role, ScrollHandle, ScrollStrategy, SharedString, Stateful,
    UniformListScrollHandle, Window, canvas, div, point, prelude::*,
};
use std::cell::Cell;
use std::rc::Rc;

/// The room that is left around a control that comes into view.
const ROOM: f32 = 16.;

/// Has no look, and asks what it is in to scroll there when `focus` gets the
/// keyboard. Only then, so the mouse wheel is free to leave it.
fn beacon(focus: FocusHandle, seen: Rc<Cell<bool>>) -> impl IntoElement {
    let look = move |bounds, window: &mut Window, _: &mut App| {
        let now = focus.is_focused(window);
        if now && !seen.replace(now) && window.last_input_was_keyboard() {
            window.request_autoscroll(bounds);
        }
        seen.set(now);
    };
    canvas(look, |_, (), _, _| {}).absolute().inset_0()
}

fn ring(p: Palette) -> Vec<gpui::BoxShadow> {
    // Keep a 1 px gap so the ring is visible even around the primary fill.
    let ring = |color: gpui::Rgba, spread| gpui::BoxShadow {
        inset: false,
        color: color.into(),
        offset: Default::default(),
        blur_radius: px(0.),
        spread_radius: px(spread),
    };
    vec![ring(p.focus, 3.), ring(p.bg_panel, 1.)]
}

/// Something to click, or to reach with the Tab key and press.
#[derive(IntoElement)]
pub(crate) struct Control {
    element: Stateful<gpui::Div>,
}

impl Control {
    pub(crate) fn new(
        element: Stateful<gpui::Div>,
        p: Palette,
        action: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        let element = element
            .cursor_pointer()
            .focus_visible(move |s| s.shadow(ring(p)))
            .on_click(move |_, window, cx| action(window, cx));
        Self { element }
    }
}

impl RenderOnce for Control {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = gpui::Element::id(&self.element).expect("a control has an ID");
        let kept = window.use_keyed_state(ElementId::from((id, "keyboard")), cx, |_, cx| {
            let focus = cx.focus_handle().tab_stop(true).tab_index(0);
            (focus, Rc::new(Cell::new(false)))
        });
        let (focus, seen) = kept.read(cx).clone();
        self.element.track_focus(&focus).child(beacon(focus, seen))
    }
}

/// A field, which comes into view as a control does.
#[derive(IntoElement)]
pub(crate) struct Field {
    focus: FocusHandle,
    id: gpui::EntityId,
    field: AnyElement,
}

/// `field` is a field of mkit or something with one in it.
pub(crate) fn field<T: Focusable + Render>(field: &gpui::Entity<T>, cx: &App) -> Field {
    Field {
        focus: field.focus_handle(cx),
        id: field.entity_id(),
        field: field.clone().into_any_element(),
    }
}

impl RenderOnce for Field {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = ElementId::from(("field", self.id));
        let seen = window.use_keyed_state(id, cx, |_, _| Rc::new(Cell::new(false)));
        let seen = seen.read(cx).clone();
        div()
            .w_full()
            .child(self.field)
            .child(beacon(self.focus, seen))
    }
}

/// A part of the window that scrolls: to what gets the keyboard, and with the
/// keys for pages.
#[derive(IntoElement)]
pub(crate) struct Scroll {
    element: Stateful<gpui::Div>,
    children: Vec<AnyElement>,
    /// There is nothing in it that takes the keyboard.
    stop: bool,
}

pub(crate) fn scroll(element: Stateful<gpui::Div>) -> Scroll {
    Scroll {
        element,
        children: Vec::new(),
        stop: false,
    }
}

impl Scroll {
    pub(crate) fn stop(mut self) -> Self {
        self.stop = true;
        self
    }
}

impl ParentElement for Scroll {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Scroll {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = gpui::Element::id(&self.element).expect("it has an ID");
        let kept = window.use_keyed_state(ElementId::from((id, "scroll")), cx, |_, cx| {
            (
                ScrollHandle::new(),
                cx.focus_handle().tab_stop(true).tab_index(0),
            )
        });
        let (handle, focus) = kept.read(cx).clone();
        let follow = {
            let handle = handle.clone();
            move |_, window: &mut Window, cx: &mut App| {
                let Some(target) = window.take_autoscroll() else {
                    return;
                };
                let (view, room) = (handle.bounds(), px(ROOM));
                let above = view.top() + room - target.top();
                let below = target.bottom() + room - view.bottom();
                let by = if above > px(0.) {
                    above
                } else if below > px(0.) {
                    // A control that is higher than the view shows its start.
                    -below.min(-above)
                } else {
                    return;
                };
                let offset = handle.offset();
                handle.set_offset(point(offset.x, offset.y + by));
                window.defer(cx, |window, _| window.refresh());
            }
        };
        let page = handle.clone();
        self.element
            .overflow_y_scroll()
            .track_scroll(&handle)
            .when(self.stop, |d| d.track_focus(&focus))
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                let height = page.bounds().size.height * 0.9;
                let by = match event.keystroke.key.as_str() {
                    "pageup" => height,
                    "pagedown" => -height,
                    _ => return,
                };
                let offset = page.offset();
                page.set_offset(point(offset.x, offset.y + by));
                cx.stop_propagation();
                window.refresh();
            })
            .children(self.children)
            .child(canvas(follow, |_, (), _, _| {}).absolute().size_0())
    }
}

/// Where the keyboard is in a long list, of which only some rows are drawn. The
/// list is one stop for the Tab key.
pub(crate) struct Cursor {
    pub(crate) focus: FocusHandle,
    pub(crate) at: usize,
    pub(crate) scroll: UniformListScrollHandle,
}

impl Cursor {
    pub(crate) fn new(cx: &App) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true).tab_index(0),
            at: 0,
            scroll: UniformListScrollHandle::new(),
        }
    }

    /// To the first row, for other content.
    pub(crate) fn reset(&mut self) {
        self.at = 0;
        self.scroll = UniformListScrollHandle::new();
    }

    /// Follow a key. `can` says which rows take the keyboard. Gives whether the
    /// key was one that moves.
    pub(crate) fn step(&mut self, key: &str, count: usize, can: impl Fn(usize) -> bool) -> bool {
        let last = count.saturating_sub(1);
        let (to, back) = match key {
            "up" => (self.at.saturating_sub(1), true),
            "down" => (self.at + 1, false),
            "pageup" => (self.at.saturating_sub(12), true),
            "pagedown" => (self.at + 12, false),
            "home" => (0, false),
            "end" => (last, true),
            _ => return false,
        };
        let to = to.min(last);
        // Past those that do not, and if there are none, the other way.
        let after = (to..count).find(|at| can(*at));
        let before = (0..(to + 1).min(count)).rev().find(|at| can(*at));
        let to = if back {
            before.or(after)
        } else {
            after.or(before)
        };
        if let Some(to) = to {
            self.at = to;
            self.scroll.scroll_to_item(to, ScrollStrategy::Nearest);
        }
        true
    }

    /// Never on a row that does not take the keyboard, if there is one below.
    pub(crate) fn settle(&mut self, count: usize, can: impl Fn(usize) -> bool) {
        if !can(self.at) {
            self.at = (self.at..count).find(|at| can(*at)).unwrap_or(self.at);
        }
    }

    /// Whether to show that the keyboard is on this row.
    pub(crate) fn is_on(&self, at: usize, window: &Window) -> bool {
        self.at == at && self.focus.is_focused(window) && window.last_input_was_keyboard()
    }
}

/// A row of a list with a [`Cursor`].
pub(crate) fn pick(
    element: Stateful<gpui::Div>,
    on: bool,
    p: Palette,
    action: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<gpui::Div> {
    element
        .cursor_pointer()
        // Inside, since the list cuts off what is around its rows.
        .when(on, |d| d.border_2().border_color(p.focus))
        .on_click(move |_, window, cx| action(window, cx))
}

/// What the sheet says: the keys, and what they do.
const SHORTCUTS: [(&str, &[(&str, &str)]); 3] = [
    (
        "Everywhere",
        &[
            ("Tab, Shift+Tab", "To the next control, or the one before"),
            ("Enter, Space", "Press the control"),
            ("Ctrl+1 … Ctrl+7", "Open a section of the sidebar"),
            ("Ctrl+F", "Search all snapshots"),
            ("Ctrl+B", "Back up now"),
            ("Page Up, Page Down", "Scroll"),
            ("Escape", "Close a dialog"),
            ("Ctrl+W", "Close the window. Backups go on"),
            ("F1", "This sheet"),
        ],
    ),
    (
        "In lists",
        &[
            ("Up, Down, Home, End", "Go through the rows"),
            ("Enter", "Open the row"),
        ],
    ),
    (
        "Files",
        &[
            ("Space", "Choose a file for a restore"),
            ("Backspace", "To the folder above"),
            ("R", "Restore what the search found"),
        ],
    ),
];

impl MainWindow {
    pub(crate) fn sheet_dialog(&self, p: Palette, cx: &Context<Self>) -> Option<impl IntoElement> {
        if !self.sheet {
            return None;
        }
        let groups = SHORTCUTS.iter().map(|(title, keys)| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text_primary)
                        .child(*title),
                )
                .children(keys.iter().map(|(keys, what)| {
                    row()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_none()
                                .w(px(170.))
                                .font_family(p.mono)
                                .text_size(px(12.))
                                .text_color(p.text_secondary)
                                .child(*keys),
                        )
                        .child(div().flex_1().min_w_0().child(*what))
                }))
        });
        let close = Self::act(cx, |this, _, cx| {
            this.sheet = false;
            this.refocus = true;
            cx.notify();
        });
        let body = div()
            .id("sheet-body")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .p(px(20.))
            .gap(px(18.));
        let button = bb::button("close-sheet", "Close", Button::Primary, true, p);
        Some(
            self.over(
                div()
                    .id("sheet")
                    .debug_selector(|| "sheet".into())
                    .role(Role::Dialog)
                    .aria_label("Keyboard shortcuts")
                    .occlude()
                    .flex()
                    .flex_col()
                    .w(px(560.))
                    .max_w_full()
                    .max_h_full()
                    .bg(p.bg_app)
                    .border_1()
                    .border_color(p.border_window)
                    .rounded(px(p.radius_panel))
                    .overflow_hidden()
                    .child(
                        row()
                            .flex_none()
                            .h(px(42.))
                            .px(px(20.))
                            .bg(p.bg_chrome)
                            .border_b_1()
                            .border_color(p.border_default)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text_primary)
                            .child(SharedString::from("Keyboard shortcuts")),
                    )
                    .child(scroll(body).children(groups))
                    .child(
                        row()
                            .flex_none()
                            .justify_end()
                            .h(px(56.))
                            .px(px(16.))
                            .bg(p.bg_chrome)
                            .border_t_1()
                            .border_color(p.border_default)
                            .child(Control::new(button, p, close)),
                    ),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn keys_move_through_a_list(cx: &mut gpui::TestAppContext) {
        let mut cursor = cx.update(|cx| Cursor::new(cx));
        // Every tenth is a heading.
        let can = |at: usize| !at.is_multiple_of(10);
        for (key, at) in [
            ("home", 1),
            ("up", 1),
            ("down", 2),
            ("pagedown", 14),
            ("end", 30),
            ("down", 30),
            ("pageup", 18),
        ] {
            assert!(cursor.step(key, 31, |at| can(at) || at == 30));
            assert_eq!(cursor.at, at, "{key}");
        }
        cursor.at = 0;
        cursor.settle(31, can);
        assert_eq!(cursor.at, 1);
        cursor.at = 18;
        assert!(!cursor.step("a", 31, can));
        assert!(cursor.step("down", 0, can));
        assert_eq!(cursor.at, 18);
    }
}
