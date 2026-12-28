//! The command palette (M7, research.md idea 24): Ctrl+K lists every labelled action, the
//! settings pages, your places and recent locations, filtered fuzzily as you type. Enter runs
//! the action, opens the settings page or the folder. Each command shows its section's icon
//! and name, and the ones used last come first (UI-8).

use std::path::PathBuf;

use gpui::accesskit::Live;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, Role, SharedString,
    Subscription, Window, actions, div, prelude::*,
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
/// How many commands the palette remembers as used last.
const RECENT: usize = 5;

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
    /// A page of Settings, by its token.
    Settings(&'static str),
    Folder(PathBuf),
}

impl Choice {
    /// How the recently used list names it; folders have their own history.
    fn recent_key(&self) -> Option<String> {
        match self {
            Choice::Action(name) => Some(name.clone()),
            Choice::Settings(token) => Some(format!("settings:{token}")),
            Choice::Folder(_) => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub label: String,
    /// The shortcut (keystroke text) or the folder's path.
    pub detail: Option<String>,
    pub choice: Choice,
    pub icon: SharedString,
    /// The command's section ("Navigation", "Settings"), shown muted.
    pub section: Option<&'static str>,
}

fn recent_file() -> PathBuf {
    xx_desktop::xdg::state_home().join("xxplorer/palette-recent")
}

/// The commands chosen last, the last first.
pub(crate) fn recent() -> Vec<String> {
    std::fs::read_to_string(recent_file())
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Put `choice` first among the commands used last, and save the list.
pub(crate) fn remember(choice: &Choice) {
    let Some(key) = choice.recent_key() else {
        return;
    };
    let mut list = recent();
    list.retain(|k| *k != key);
    list.insert(0, key);
    list.truncate(RECENT);
    let file = recent_file();
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(error) = std::fs::write(&file, list.join("\n") + "\n") {
        tracing::debug!("palette: can't save the recent commands: {error}");
    }
}

pub(crate) enum PaletteEvent {
    Chose(Choice),
    Dismissed,
}

impl EventEmitter<PaletteEvent> for CommandPalette {}

pub(crate) struct CommandPalette {
    input: Entity<TextField>,
    items: Vec<Item>,
    /// The commands used last, the last first (UI-8).
    recent: Vec<String>,
    /// Indices into `items`, best match first.
    shown: Vec<usize>,
    selected: usize,
    _input: Subscription,
}

impl CommandPalette {
    pub(crate) fn new(items: Vec<Item>, recent: Vec<String>, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextField::new(cx).with_label("Type a command or folder"));
        let sub = cx.subscribe(&input, |this, _, event: &InputChanged, cx| {
            this.filter(&event.0);
            cx.notify();
        });
        let mut palette = Self {
            input,
            items,
            recent,
            shown: Vec::new(),
            selected: 0,
            _input: sub,
        };
        palette.filter("");
        palette
    }

    /// Where an item is among the commands used last; others after them.
    fn recent_rank(&self, i: usize) -> usize {
        (self.items[i].choice.recent_key())
            .and_then(|key| self.recent.iter().position(|k| *k == key))
            .unwrap_or(usize::MAX)
    }

    fn is_recent(&self, i: usize) -> bool {
        self.recent_rank(i) != usize::MAX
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
                    Choice::Action(_) | Choice::Settings(_) => None,
                };
                by_label.max(by_path).map(|score| (score, i))
            })
            .collect();
        // The commands used last come first; with a query, first among equal matches.
        if query.trim().is_empty() {
            scored.sort_by_key(|&(_, i)| (self.recent_rank(i), i));
        } else {
            scored.sort_by(|a, b| {
                (b.0.cmp(&a.0))
                    .then(self.recent_rank(a.1).cmp(&self.recent_rank(b.1)))
                    .then(a.1.cmp(&b.1))
            });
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
                let section = match (item.section, self.is_recent(i)) {
                    (Some(section), true) => Some(format!("Recent · {section}")),
                    (Some(section), false) => Some(section.to_owned()),
                    (None, _) => None,
                };
                div()
                    .id(("palette-row", row))
                    .role(Role::ListBoxOption)
                    .aria_label(item.label.clone())
                    .aria_selected(selected)
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .rounded(p.corner(4.))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(p.muted))
                    .when(!selected, |d| d.hover(|d| d.bg(p.row_hover)))
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(row, cx)))
                    .child(
                        gpui::svg()
                            .path(item.icon.clone())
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
                    .children(section.map(|section| {
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .text_size(px(12.))
                            .text_color(p.text_faint)
                            .child(section)
                    }))
                    .children(item.detail.clone().map(|detail| {
                        match &item.choice {
                            Choice::Action(_) | Choice::Settings(_) => {
                                match mkit::key_hint::KeyChord::parse(&detail) {
                                    Some(chord) => {
                                        mkit::key_hint::KeyHint::new(chord).into_any_element()
                                    }
                                    None => div().child(detail).into_any_element(),
                                }
                            }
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
        // The keyboard stays in the field, so a screen reader is told of the choice.
        let chosen = (self.shown.get(self.selected))
            .map_or("Nothing matches".into(), |&i| self.items[i].label.clone());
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
                    .id("palette-chosen")
                    .role(Role::Status)
                    .aria_label(chosen)
                    .a11y_synthetic_children(|builder| {
                        builder.parent_node().set_live(Live::Polite);
                    })
                    .absolute(),
            )
            .child(
                div()
                    .id("palette-rows")
                    .role(Role::ListBox)
                    .aria_label("Results")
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

#[cfg(test)]
mod tests {
    use super::*;

    fn item(label: &str, choice: Choice) -> Item {
        Item {
            label: label.into(),
            detail: None,
            choice,
            icon: "icons/more.svg".into(),
            section: Some("Other"),
        }
    }

    /// UI-8: the commands used last come first, and first among equal matches.
    #[gpui::test]
    fn recent_commands_come_first(cx: &mut gpui::TestAppContext) {
        let items = vec![
            item("Back", Choice::Action("GoBack".into())),
            item("New tab", Choice::Action("NewTab".into())),
            item("Settings: Appearance", Choice::Settings("appearance")),
            item("Home", Choice::Folder("/home/me".into())),
        ];
        let recent = vec!["settings:appearance".to_owned(), "NewTab".to_owned()];
        let palette = cx.new(|cx| CommandPalette::new(items, recent, cx));
        palette.update(cx, |palette, _| {
            assert_eq!(palette.shown, [2, 1, 0, 3]);
            palette.filter("new");
            assert_eq!(palette.items[palette.shown[0]].label, "New tab");
        });
    }

    #[test]
    fn folders_are_not_remembered_as_commands() {
        assert_eq!(Choice::Folder("/tmp".into()).recent_key(), None);
        assert_eq!(
            Choice::Settings("view").recent_key().as_deref(),
            Some("settings:view")
        );
    }
}
