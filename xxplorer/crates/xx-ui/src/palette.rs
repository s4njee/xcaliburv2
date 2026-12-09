//! The command palette (M7, research.md idea 24): Ctrl+K lists every labelled action, your
//! places and recent locations, filtered fuzzily as you type. Enter runs the action or opens
//! the folder.

use std::path::PathBuf;

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, Subscription, Window,
    actions, div, prelude::*,
};
use mkit::text_field::{InputChanged, TextField};

use crate::scale::px;
use crate::theme::palette;

actions!(
    xxplorer,
    [PaletteNext, PalettePrevious, PaletteAccept, PaletteClose]
);

const CONTEXT: &str = "CommandPalette";
/// Rows on screen; the list scrolls past this.
const ROWS: usize = 12;

pub(crate) fn key_bindings() -> Vec<KeyBinding> {
    let c = Some(CONTEXT);
    vec![
        KeyBinding::new("down", PaletteNext, c),
        KeyBinding::new("up", PalettePrevious, c),
        KeyBinding::new("enter", PaletteAccept, c),
        KeyBinding::new("escape", PaletteClose, c),
    ]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    /// An action by name, without the `xxplorer::` namespace.
    Action(String),
    Folder(PathBuf),
}

#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub label: String,
    /// The shortcut (keystroke text) or the folder's path.
    pub detail: Option<String>,
    pub choice: Choice,
}

pub(crate) enum PaletteEvent {
    Chose(Choice),
    Dismissed,
}

impl EventEmitter<PaletteEvent> for CommandPalette {}

pub(crate) struct CommandPalette {
    input: Entity<TextField>,
    items: Vec<Item>,
    /// Indices into `items`, best match first.
    shown: Vec<usize>,
    selected: usize,
    _input: Subscription,
}

impl CommandPalette {
    pub(crate) fn new(items: Vec<Item>, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextField::new(cx).with_label("Type a command or folder"));
        let sub = cx.subscribe(&input, |this, _, event: &InputChanged, cx| {
            this.filter(&event.0);
            cx.notify();
        });
        let mut palette = Self {
            input,
            items,
            shown: Vec::new(),
            selected: 0,
            _input: sub,
        };
        palette.filter("");
        palette
    }

    fn filter(&mut self, query: &str) {
        let mut scored: Vec<(i32, usize)> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let by_label = xx_core::fuzzy::score(query, &item.label);
                // Folders also match on their path.
                let by_path = match &item.choice {
                    Choice::Folder(path) => {
                        xx_core::fuzzy::score(query, &path.to_string_lossy()).map(|s| s - 200)
                    }
                    Choice::Action(_) => None,
                };
                by_label.max(by_path).map(|score| (score, i))
            })
            .collect();
        if !query.trim().is_empty() {
            scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        }
        self.shown = scored.into_iter().map(|(_, i)| i).collect();
        self.selected = 0;
    }

    fn choose(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(item) = self.shown.get(index).and_then(|&i| self.items.get(i)) {
            cx.emit(PaletteEvent::Chose(item.choice.clone()));
        }
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.shown.is_empty() {
            return;
        }
        let n = self.shown.len() as isize;
        self.selected = (self.selected as isize + by).rem_euclid(n) as usize;
        cx.notify();
    }
}

impl Focusable for CommandPalette {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

impl Render for CommandPalette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        // Keep the selected row on screen: show a window of ROWS around it.
        let start = self.selected.saturating_sub(ROWS - 1);
        let rows: Vec<_> = self
            .shown
            .iter()
            .enumerate()
            .skip(start)
            .take(ROWS)
            .map(|(row, &i)| {
                let item = &self.items[i];
                let selected = row == self.selected;
                let icon = match item.choice {
                    Choice::Action(_) => "icons/chevron-right.svg",
                    Choice::Folder(_) => "icons/folder.svg",
                };
                div()
                    .id(("palette-row", row))
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(p.muted))
                    .when(!selected, |d| d.hover(|d| d.bg(p.muted.opacity(0.5))))
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(row, cx)))
                    .child(
                        gpui::svg()
                            .path(icon)
                            .size(px(16.))
                            .flex_none()
                            .text_color(p.text_muted),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(item.label.clone()),
                    )
                    .children(item.detail.clone().map(|detail| {
                        match &item.choice {
                            Choice::Action(_) => match mkit::key_hint::KeyChord::parse(&detail) {
                                Some(chord) => {
                                    mkit::key_hint::KeyHint::new(chord).into_any_element()
                                }
                                None => div().child(detail).into_any_element(),
                            },
                            Choice::Folder(_) => div()
                                .max_w(px(240.))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(12.))
                                .text_color(p.text_muted)
                                .child(detail)
                                .into_any_element(),
                        }
                    }))
            })
            .collect();
        let empty = rows.is_empty();
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &PaletteNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &PalettePrevious, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &PaletteAccept, _, cx| {
                let selected = this.selected;
                this.choose(selected, cx)
            }))
            .on_action(cx.listener(|_, _: &PaletteClose, _, cx| cx.emit(PaletteEvent::Dismissed)))
            .w(px(560.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(self.input.clone())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .when(empty, |d| {
                        d.child(
                            div()
                                .px(px(8.))
                                .py(px(6.))
                                .text_color(p.text_muted)
                                .child("Nothing matches"),
                        )
                    })
                    .children(rows),
            )
    }
}
