//! What an empty view says, and what it offers (backlog-ui.md UI-20): a folder with nothing in
//! it offers New Folder and Paste, one whose only items are hidden says how many and offers to
//! show them, and a filter or a search that leaves nothing says so instead.

use std::path::PathBuf;

use gpui::{App, Context, IntoElement, ParentElement, Styled, div, prelude::*};
use mkit::button::{Button, Size as ButtonSize, Variant};
use xx_core::fs::{ListOptions, count_visible};

use super::Shell;
use super::search::Recents;
use crate::scale::px;
use crate::theme::Palette;

/// What the empty view is about.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Empty {
    Loading,
    /// The filter left nothing.
    NoMatch(String),
    NoResults,
    NoRecent(Recents),
    Trash,
    /// Nothing, or only hidden items: how many.
    Folder {
        hidden: u32,
        can_add: bool,
    },
}

impl Empty {
    pub(super) fn headline(&self) -> String {
        match self {
            Empty::Loading => "Loading…".into(),
            Empty::NoMatch(filter) => format!("No items match “{filter}”"),
            Empty::NoResults => "Nothing found".into(),
            Empty::NoRecent(Recents::Files) => "No recent files yet".into(),
            Empty::NoRecent(Recents::Locations) => "No recent locations yet".into(),
            Empty::NoRecent(Recents::Library) => "This library is empty".into(),
            Empty::Trash => crate::words::bin("Trash is empty"),
            Empty::Folder { .. } => "This folder is empty".into(),
        }
    }

    /// The line under the headline, if any.
    pub(super) fn detail(&self) -> Option<String> {
        match self {
            Empty::Folder { hidden: 0, .. } => None,
            Empty::Folder { hidden: 1, .. } => Some("1 hidden item".into()),
            Empty::Folder { hidden, .. } => Some(format!("{hidden} hidden items")),
            _ => None,
        }
    }
}

impl Shell {
    pub(super) fn empty_kind(&self, cx: &gpui::App) -> Empty {
        if self.listing.loading {
            return Empty::Loading;
        }
        if self.listing.is_filtered() {
            let facets = self.facets_text();
            return Empty::NoMatch(facets.unwrap_or_else(|| self.listing.filter().to_owned()));
        }
        if let Some(run) = &self.searching {
            return match run.recent {
                Some(kind) => Empty::NoRecent(kind),
                None => Empty::NoResults,
            };
        }
        if self.is_trash() {
            return Empty::Trash;
        }
        let hidden = match &self.hidden_count {
            Some((dir, n)) if *dir == self.location => *n,
            _ => 0,
        };
        Empty::Folder {
            hidden,
            can_add: crate::volumes::read_only_reason(&self.location, cx).is_none(),
        }
    }

    /// A folder that listed nothing: count what Ctrl+H would show, off the UI thread, so the
    /// empty view can say "3 hidden items".
    pub(super) fn count_hidden(&mut self, cx: &mut Context<Self>) {
        self.hidden_count = None;
        if self.show_hidden
            || self.listing.total_len() > 0
            || self.is_searching()
            || self.is_trash()
            || self.covered()
        {
            return;
        }
        let dir = self.location.clone();
        let opts = ListOptions {
            show_hidden: true,
            rules: self.hidden_rules.clone(),
        };
        let generation = self.generation;
        let count = cx.background_spawn({
            let dir = dir.clone();
            async move { count_visible(&dir, &opts) }
        });
        cx.spawn(async move |this, cx| {
            let n = count.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.hidden_count = n.filter(|n| *n > 0).map(|n| (dir, n));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A button here goes away with the empty view: keys must go back to the list, or
    /// they'd go nowhere (Ctrl+H after Show hidden items did nothing).
    fn focus_list_from_empty(&self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        window.focus(&self.list_focus, cx);
    }

    pub(super) fn render_empty(&self, p: Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let kind = self.empty_kind(cx);
        // UI-22: a folder that lists quickly shows no "Loading…" on its way; one that takes
        // longer than the busy strip's delay says so under the strip.
        if kind == Empty::Loading && !self.slow_load {
            return div().flex_1().into_any_element();
        }
        let button = |id: usize, label: &str| {
            Button::new(label)
                .id(id)
                .size(ButtonSize::Small)
                .variant(Variant::Secondary)
        };
        let mut actions = div().flex().items_center().gap(px(8.)).mt(px(12.));
        match &kind {
            Empty::NoMatch(_) => {
                actions = actions.child(button(0, "Clear filter").on_click(cx.listener(
                    // As Esc does with nothing selected: it also tells the bus and the
                    // status bar.
                    |this, _, window, cx| this.clear_selection_or_filter(window, cx),
                )));
            }
            Empty::Folder { hidden, can_add } => {
                if *hidden > 0 {
                    actions = actions.child(button(1, "Show hidden items").on_click(cx.listener(
                        |this, _, window, cx| {
                            this.focus_list_from_empty(window, cx);
                            this.set_show_hidden(true, cx)
                        },
                    )));
                }
                if *can_add {
                    actions = actions
                        .child(button(2, "New Folder").on_click(cx.listener(
                            |this, _, window, cx| {
                                // The new folder's name editor takes the focus from there.
                                this.focus_list_from_empty(window, cx);
                                this.new_folder(window, cx)
                            },
                        )))
                        .child(
                            button(3, "Paste").on_click(cx.listener(|this, _, window, cx| {
                                this.focus_list_from_empty(window, cx);
                                this.paste_files(false, window, cx)
                            })),
                        );
                }
            }
            _ => {}
        }
        div()
            .id("empty-view")
            .debug_selector(|| "empty-view".into())
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .text_color(p.text_muted)
            .child(kind.headline())
            .children(
                kind.detail()
                    .map(|detail| div().mt(px(2.)).text_size(px(12.)).child(detail)),
            )
            .child(actions)
            .when_some(
                matches!(kind, Empty::Folder { .. })
                    .then(|| tip(&self.location, cx))
                    .flatten(),
                |d, tip| {
                    d.child(
                        div()
                            .id("empty-tip")
                            .debug_selector(|| "empty-tip".into())
                            .mt(px(28.))
                            .text_size(px(12.))
                            .child(format!("Tip: {tip}")),
                    )
                },
            )
            .into_any_element()
    }
}

/// UI-41: tips for an empty folder, each with the command whose key it names. A tip whose
/// command has no key in the current keymap is left out.
const TIPS: &[(&str, &str)] = &[
    ("OpenPalette", "{} runs any command by name"),
    ("ToggleSplit", "{} splits the window into two panes"),
    ("ReopenClosedTab", "{} brings back the tab you closed last"),
    ("ShowShortcuts", "{} lists every keyboard shortcut"),
    ("EditLocation", "{} lets you type a path"),
    ("ToggleHidden", "{} shows or hides hidden files"),
    ("NewTab", "{} opens a new tab"),
    (
        "UndoFileOperation",
        "{} undoes the last move, copy, rename or trash",
    ),
];

/// Which tip an empty folder shows: the same while you stay, another folder or another day
/// gives another one. `seed` comes from the folder; `count` tips are on offer.
fn tip_index(seed: u64, day: u64, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    Some((seed.wrapping_add(day) % count as u64) as usize)
}

/// The tip line for `folder`, if tips are on and a tip has keys.
fn tip(folder: &std::path::Path, cx: &App) -> Option<String> {
    if !crate::settings::tips(cx) {
        return None;
    }
    let tips: Vec<String> = TIPS
        .iter()
        .filter_map(|(action, text)| {
            crate::keymap::shown(action, cx).map(|keys| text.replacen("{}", &keys, 1))
        })
        .collect();
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    folder.hash(&mut hasher);
    let day = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400);
    let i = tip_index(hasher.finish(), day, tips.len())?;
    tips.into_iter().nth(i)
}

/// The folder a count was made for, and the count.
pub(super) type HiddenCount = Option<(PathBuf, u32)>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tips_stay_put_in_a_folder_and_change_with_the_day() {
        assert_eq!(tip_index(7, 100, 0), None, "no tip without keys");
        assert_eq!(tip_index(7, 100, 5), tip_index(7, 100, 5));
        assert_ne!(tip_index(7, 100, 5), tip_index(7, 101, 5));
        assert!((0..50).all(|day| tip_index(u64::MAX, day, 3).unwrap() < 3));
    }

    #[test]
    fn empty_views_say_why() {
        let folder = |hidden| Empty::Folder {
            hidden,
            can_add: true,
        };
        assert_eq!(folder(0).headline(), "This folder is empty");
        assert_eq!(folder(0).detail(), None);
        assert_eq!(folder(1).detail().as_deref(), Some("1 hidden item"));
        assert_eq!(folder(3).detail().as_deref(), Some("3 hidden items"));
        assert_eq!(
            Empty::NoMatch("tax".into()).headline(),
            "No items match “tax”"
        );
        assert_eq!(
            Empty::NoRecent(Recents::Files).headline(),
            "No recent files yet"
        );
        assert_eq!(Empty::Trash.detail(), None);
    }
}
