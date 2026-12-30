//! Selection, links and find.
use gpui::{
    ClipboardItem, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, ScrollWheelEvent,
};
use xview_core::{
    document::{DocumentKind, is_picture},
    markdown::{Target, target},
};

use super::*;

gpui::actions!(
    xview_markdown_text,
    [
        Find,
        Search,
        NextMatch,
        PreviousMatch,
        CloseFind,
        CopyText,
        SelectAll,
        NextLink,
        PreviousLink,
        FollowLink
    ]
);

pub(super) fn bind(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-f", Find, Some(CONTEXT)),
        KeyBinding::new("ctrl-g", NextMatch, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-g", PreviousMatch, Some(CONTEXT)),
        KeyBinding::new("escape", CloseFind, Some(CONTEXT)),
        KeyBinding::new("ctrl-c", CopyText, Some(TEXT_CONTEXT)),
        KeyBinding::new("ctrl-a", SelectAll, Some(TEXT_CONTEXT)),
        KeyBinding::new("tab", NextLink, Some(TEXT_CONTEXT)),
        KeyBinding::new("shift-tab", PreviousLink, Some(TEXT_CONTEXT)),
        KeyBinding::new("enter", FollowLink, Some(TEXT_CONTEXT)),
    ]);
}

const MAX_MATCHES: usize = 20_000;

pub(super) struct Link {
    pub at: Position,
    pub end: usize,
    pub address: String,
}

pub(super) struct TextState {
    field: Entity<TextField>,
    pub is_visible: bool,
    query: String,
    status: String,
    /// Changes with each search.
    search: u64,
    pub matches: Vec<(Position, usize)>,
    pub active: Option<usize>,
    /// Where the selection began and where it is now.
    pub selection: Option<(Position, Position)>,
    is_dragging: bool,
    pub links: Vec<Link>,
    /// The link that the keyboard is on.
    pub link: Option<usize>,
    /// The address under the pointer.
    hovered: Option<String>,
    /// Bring this place into view once its block is drawn, in at most so many frames.
    reveal: Option<(Position, u8)>,
}

impl TextState {
    pub fn new(cx: &mut Context<MarkdownReader>) -> Self {
        Self {
            field: cx.new(|cx| TextField::new(cx).with_placeholder("Find text")),
            is_visible: false,
            query: String::new(),
            status: String::new(),
            search: 0,
            matches: Vec::new(),
            active: None,
            selection: None,
            is_dragging: false,
            links: Vec::new(),
            link: None,
            hovered: None,
            reveal: None,
        }
    }

    pub fn selected(&self) -> Option<(Position, Position)> {
        let (from, to) = self.selection?;
        (from != to).then(|| (from.min(to), from.max(to)))
    }
}

impl MarkdownReader {
    pub(super) fn document_changed(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.text;
        state.selection = None;
        state.is_dragging = false;
        state.link = None;
        state.hovered = None;
        state.reveal = None;
        state.links = self
            .document
            .blocks
            .iter()
            .enumerate()
            .flat_map(|(block, content)| {
                content.texts().enumerate().flat_map(move |(cell, text)| {
                    text.links.iter().map(move |(range, address)| Link {
                        at: Position {
                            block,
                            cell,
                            byte: range.start,
                        },
                        end: range.end,
                        address: address.clone(),
                    })
                })
            })
            .collect();
        if !state.query.is_empty() {
            self.search(false, cx);
        }
    }

    pub(super) fn bind_text(
        &self,
        root: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        root.on_action(cx.listener(|this, _: &Find, window, cx| {
            this.text.is_visible = true;
            this.text.field.read(cx).focus_handle(cx).focus(window, cx);
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &Search, _, cx| this.search(true, cx)))
        .on_action(cx.listener(|this, _: &NextMatch, _, cx| this.step_match(1, cx)))
        .on_action(cx.listener(|this, _: &PreviousMatch, _, cx| this.step_match(-1, cx)))
        .on_action(cx.listener(|this, _: &CloseFind, window, cx| this.close_find(window, cx)))
        .on_action(cx.listener(|this, _: &CopyText, _, cx| {
            if let Some((from, to)) = this.text.selected() {
                let text = this.document.copy(from, to);
                // A selection often starts after the end of the line above.
                let text = text.trim_start_matches('\n').to_owned();
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }))
        .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
            this.text.selection = Some((Position::default(), this.document.end()));
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &NextLink, _, cx| this.step_link(true, cx)))
        .on_action(cx.listener(|this, _: &PreviousLink, _, cx| this.step_link(false, cx)))
        .on_action(cx.listener(|this, _: &FollowLink, window, cx| {
            if let Some(link) = this.text.link.and_then(|link| this.text.links.get(link)) {
                let address = link.address.clone();
                this.follow(&address, window, cx);
            }
        }))
    }

    pub(super) fn text_pane(
        &self,
        rows: impl IntoElement,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("markdown-text")
            .key_context(TEXT_CONTEXT)
            .track_focus(&self.focus)
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .cursor(if self.text.hovered.is_some() {
                gpui::CursorStyle::PointingHand
            } else {
                gpui::CursorStyle::IBeam
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    this.begin_selection(event, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.move_pointer(event, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseUpEvent, window, cx| {
                    let was_click = std::mem::take(&mut this.text.is_dragging)
                        && event.click_count == 1
                        && this.text.selected().is_none();
                    if was_click && let Some(address) = this.link_at(event.position) {
                        this.follow(&address, window, cx);
                    }
                }),
            )
            // The pointer is over other text after a scroll.
            .on_scroll_wheel(cx.listener(|this, _: &ScrollWheelEvent, _, cx| {
                this.text.hovered = None;
                cx.notify();
            }))
            .child(rows)
            .child(self.scroll_thumb(palette))
            .children(self.text.hovered.clone().map(|address| {
                div()
                    .absolute()
                    .left_2()
                    .bottom_2()
                    .max_w(gpui::relative(0.9))
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(palette.bg_elevated)
                    .border_1()
                    .border_color(palette.border_default)
                    .text_xs()
                    .text_color(palette.text_secondary)
                    .truncate()
                    .child(address)
            }))
            .into_any_element()
    }

    /// Shows how far down the document the view is.
    fn scroll_thumb(&self, palette: Palette) -> AnyElement {
        let height = f32::from(self.list.viewport_bounds().size.height);
        let hidden = f32::from(self.list.max_offset_for_scrollbar().y);
        if height < 1. || hidden < 1. {
            return div().into_any_element();
        }
        let offset = -f32::from(self.list.scroll_px_offset_for_scrollbar().y);
        let thumb = (height * height / (height + hidden)).max(28.);
        div()
            .absolute()
            .right(px(3.))
            .top(px((height - thumb) * (offset / hidden).clamp(0., 1.)))
            .w(px(5.))
            .h(px(thumb))
            .rounded_full()
            .bg(palette.border_strong)
            .into_any_element()
    }

    /// The nearest text to the pointer, and whether the pointer is on it.
    fn hit(&self, position: Point<Pixels>) -> Option<(Position, bool)> {
        let layouts = self.layouts.borrow();
        let distance = |layout: &TextLayout| {
            let bounds = layout.bounds();
            let apart = |at: Pixels, low: Pixels, high: Pixels| {
                f32::from((low - at).max(at - high)).max(0.)
            };
            // The line matters more than the column, except between a table's cells.
            apart(position.y, bounds.top(), bounds.bottom()) * 1000.
                + apart(position.x, bounds.left(), bounds.right())
        };
        let (&(block, cell), layout) = layouts
            .iter()
            .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)))?;
        let (byte, is_on) = match layout.index_for_position(position) {
            Ok(byte) => (byte, layout.bounds().contains(&position)),
            Err(byte) => (byte, false),
        };
        let text = &self.document.blocks.get(block)?.text(cell)?.text;
        let byte = text.floor_char_boundary(byte);
        Some((Position { block, cell, byte }, is_on))
    }

    fn link_at(&self, position: Point<Pixels>) -> Option<String> {
        let (at, is_on) = self.hit(position)?;
        let text = self.document.blocks[at.block].text(at.cell)?;
        let link = text
            .links
            .iter()
            .find(|(range, _)| range.contains(&at.byte));
        link.filter(|_| is_on).map(|(_, address)| address.clone())
    }

    fn begin_selection(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some((at, _)) = self.hit(event.position) else {
            return;
        };
        self.text.link = None;
        self.text.is_dragging = event.click_count == 1;
        let start = match self.text.selection {
            Some((start, _)) if event.modifiers.shift => start,
            _ => at,
        };
        self.text.selection = Some((start, at));
        if event.click_count > 1
            && let Some(text) = self.document.blocks[at.block].text(at.cell)
        {
            let range = if event.click_count == 2 {
                word(&text.text, at.byte)
            } else {
                0..text.text.len()
            };
            let place = |byte| Position { byte, ..at };
            self.text.selection = Some((place(range.start), place(range.end)));
        }
        cx.notify();
    }

    fn move_pointer(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.text.is_dragging = false;
            let hovered = self.link_at(event.position);
            if hovered != self.text.hovered {
                self.text.hovered = hovered;
                cx.notify();
            }
            return;
        }
        if !self.text.is_dragging {
            return;
        }
        if let Some((at, _)) = self.hit(event.position)
            && let Some((_, end)) = &mut self.text.selection
        {
            *end = at;
        }
        let view = self.list.viewport_bounds();
        let y = event.position.y;
        let edge = px(24.);
        if y < view.top() + edge {
            self.list.scroll_by(y - view.top() - edge);
        } else if y > view.bottom() - edge {
            self.list.scroll_by(y - view.bottom() + edge);
        }
        cx.notify();
    }

    fn step_link(&mut self, is_next: bool, cx: &mut Context<Self>) {
        let top = self.list.logical_scroll_top().item_ix;
        let first = self.text.links.partition_point(|link| link.at.block < top);
        let next = match (self.text.link, is_next) {
            (None, true) => Some(first),
            (None, false) => first.checked_sub(1),
            (Some(link), true) => Some(link + 1),
            (Some(link), false) => link.checked_sub(1),
        };
        self.text.link = next.filter(|link| *link < self.text.links.len());
        match self.text.link {
            Some(link) => self.reveal(self.text.links[link].at),
            // Past the last link, Tab goes on to the other controls.
            None => cx.propagate(),
        }
        cx.notify();
    }

    pub(super) fn follow(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.message = None;
        cx.notify();
        let folder = self.source.parent().unwrap_or(&self.source);
        let (path, anchor) = match target(folder, address) {
            Target::Anchor(anchor) => return self.go_to_anchor(&anchor, cx),
            Target::Web(address) => return cx.open_url(&address),
            Target::Unsupported => {
                self.message = Some("xview does not open this kind of link".into());
                return;
            }
            Target::File(path, anchor) => (path, anchor),
        };
        if path == self.source {
            return self.go_to_anchor(&anchor.unwrap_or_default(), cx);
        }
        let file = path.clone();
        let kind = cx.background_spawn(async move { std::fs::metadata(file).map(|m| m.is_dir()) });
        cx.spawn_in(window, async move |this, cx| {
            let kind = kind.await;
            let _ = this.update_in(cx, |reader, window, cx| match kind {
                Err(error) => {
                    let name = path.file_name().unwrap_or(path.as_os_str());
                    let name = name.to_string_lossy();
                    reader.message = Some(match error.kind() {
                        std::io::ErrorKind::NotFound => format!("{name} does not exist"),
                        _ => format!("Could not open {name}: {error}"),
                    });
                    cx.notify();
                }
                Ok(true) => desktop::open_folder(path, window, cx),
                Ok(false) if DocumentKind::from_path(&path).is_some() || is_picture(&path) => {
                    cx.emit(OpenFile(path, anchor));
                }
                // The person chooses the app, so a document cannot start a program.
                Ok(false) => desktop::open_with(path, window, cx),
            });
        })
        .detach();
    }

    /// Bring a place in the text into view, wherever it is in its block.
    fn reveal(&mut self, at: Position) {
        if !self.layouts.borrow().contains_key(&(at.block, at.cell)) {
            self.list.scroll_to(ListOffset {
                item_ix: at.block,
                offset_in_item: px(0.),
            });
        }
        self.text.reveal = Some((at, 4));
    }

    /// Runs before the text of the last frame is forgotten.
    pub(super) fn finish_reveal(&mut self, window: &mut Window) {
        let Some((at, frames)) = self.text.reveal.take() else {
            return;
        };
        let layouts = self.layouts.borrow();
        let Some(layout) = layouts.get(&(at.block, at.cell)) else {
            if frames > 0 {
                self.text.reveal = Some((at, frames - 1));
                window.request_animation_frame();
            }
            return;
        };
        let view = self.list.viewport_bounds();
        if let Some(place) = layout.position_for_index(at.byte)
            && (place.y < view.top() || place.y + layout.line_height() > view.bottom())
        {
            let goal = view.top() + view.size.height * 0.3;
            self.list.scroll_by(place.y - goal);
        }
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_plain = !self.text.is_visible && self.text.link.is_none();
        if is_plain && self.text.selection.take().is_none_or(|(a, b)| a == b) {
            if window.is_fullscreen() {
                window.toggle_fullscreen();
            }
            return;
        }
        self.text.is_visible = false;
        self.text.link = None;
        self.text.search += 1;
        self.text.matches.clear();
        self.text.active = None;
        self.text.query.clear();
        self.text.status.clear();
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Search the whole document. `is_new` moves to the first match after the top of the view.
    fn search(&mut self, is_new: bool, cx: &mut Context<Self>) {
        let state = &mut self.text;
        if is_new {
            let query = state.field.read(cx).text().trim().to_owned();
            if query == state.query && !state.matches.is_empty() {
                self.step_match(1, cx);
                return;
            }
            state.query = query;
        }
        state.search += 1;
        state.matches.clear();
        state.active = None;
        state.status.clear();
        cx.notify();
        if state.query.is_empty() {
            return;
        }
        let search = state.search;
        let query = state.query.clone();
        let document = self.document.clone();
        let work = cx.background_spawn(async move { document.find(&query, MAX_MATCHES) });
        cx.spawn(async move |this, cx| {
            let matches = work.await;
            let _ = this.update(cx, |reader, cx| {
                if search != reader.text.search {
                    return;
                }
                reader.text.status = match matches.len() {
                    0 => "No matches".into(),
                    MAX_MATCHES => "Match limit reached".into(),
                    _ => String::new(),
                };
                reader.text.matches = matches;
                if is_new {
                    reader.step_match(1, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn step_match(&mut self, step: isize, cx: &mut Context<Self>) {
        let state = &mut self.text;
        let count = state.matches.len();
        if count == 0 {
            return;
        }
        let top = self.list.logical_scroll_top().item_ix;
        let first = state.matches.partition_point(|(at, _)| at.block < top);
        let index = match state.active {
            Some(active) => (active as isize + step).rem_euclid(count as isize) as usize,
            None if step > 0 => first % count,
            None => (first + count - 1) % count,
        };
        state.active = Some(index);
        let (at, _) = state.matches[index];
        self.reveal(at);
        cx.notify();
    }

    pub(super) fn find_bar(&self, palette: Palette, cx: &mut Context<Self>) -> AnyElement {
        let count = self.text.active.map_or_else(String::new, |active| {
            format!("{} of {}", active + 1, self.text.matches.len())
        });
        div()
            .id("markdown-find")
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .h(px(BAR))
            .flex_shrink_0()
            .bg(palette.bg_panel)
            .border_b_1()
            .border_color(palette.border_subtle)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .max_w(px(220.))
                    .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                        if event.keystroke.key == "enter" {
                            if event.keystroke.modifiers.shift {
                                this.step_match(-1, cx);
                            } else {
                                this.search(true, cx);
                            }
                            cx.stop_propagation();
                        }
                    }))
                    .child(self.text.field.clone()),
            )
            .child(button("Find", Search, palette))
            .child(button("Previous", PreviousMatch, palette))
            .child(button("Next", NextMatch, palette))
            .child(div().flex_1().truncate().child(count))
            .child(div().truncate().child(self.text.status.clone()))
            .child(button("Close Find", CloseFind, palette))
            .into_any_element()
    }
}

/// The word, or the run of other characters, around a byte.
fn word(text: &str, at: usize) -> std::ops::Range<usize> {
    let class = |c: char| (c.is_alphanumeric() || c == '_', c.is_whitespace());
    let Some(wanted) = text[at..].chars().next().or(text.chars().last()).map(class) else {
        return 0..0;
    };
    let before = text[..at].chars().rev().take_while(|&c| class(c) == wanted);
    let after = text[at..].chars().take_while(|&c| class(c) == wanted);
    let start = at - before.map(char::len_utf8).sum::<usize>();
    start..at + after.map(char::len_utf8).sum::<usize>()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_double_click_takes_a_word() {
        let word = |at| super::word("naïve foo_bar, x", at);
        assert_eq!((word(0), word(4)), (0..6, 0..6));
        assert_eq!(word(9), 7..14);
        assert_eq!(word(14), 14..15);
        assert_eq!(word(17), 16..17);
        assert_eq!(super::word("", 0), 0..0);
    }
}
