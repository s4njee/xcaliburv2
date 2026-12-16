//! The item menu's Tags ▸ and the sidebar's Tags section (M7, plan §6.9).

use std::path::PathBuf;

use gpui::Context;
#[cfg(target_os = "macos")]
use gpui::{AnyElement, AppContext, BorrowAppContext, IntoElement, ParentElement, Styled, div, px};
use mkit::context_menu::MenuItem;

use super::Shell;

/// Reading tags for a menu stays quick: past this many items, only these are read.
const READ_LIMIT: usize = 200;

impl Shell {
    /// Tags ▸: every known tag (ticked when every item has it), tags the items carry that
    /// xxplorer doesn't know yet (set by Dolphin, say), then New tag….
    pub(super) fn tags_menu(&self, targets: &[PathBuf], cx: &Context<Self>) -> MenuItem {
        let current: Vec<Vec<String>> = targets
            .iter()
            .take(READ_LIMIT)
            .map(|path| crate::tags::of(path))
            .collect();
        let known = crate::tags::list(cx);
        let slots: std::collections::HashMap<String, usize> = known.iter().cloned().collect();
        let mut names: Vec<String> = known.into_iter().map(|(n, _)| n).collect();
        for tags in &current {
            for tag in tags {
                if !names.iter().any(|have| have.eq_ignore_ascii_case(tag)) {
                    names.push(tag.clone());
                }
            }
        }
        let mut items: Vec<MenuItem> = names
            .iter()
            .map(|name| {
                let all = !current.is_empty()
                    && current
                        .iter()
                        .all(|tags| tags.iter().any(|have| have.eq_ignore_ascii_case(name)));
                let mut item =
                    MenuItem::new(format!("tag-toggle:{name}"), name.clone()).checked(all);
                if cfg!(target_os = "macos") {
                    item.image = slots.get(name).and_then(|slot| crate::tags::picture(*slot));
                }
                item
            })
            .collect();
        if !items.is_empty() {
            items.push(MenuItem::separator());
        }
        items.push(MenuItem::new("tag-new", "New tag…").icon("icons/plus.svg"));
        MenuItem::new("tags", "Tags")
            .icon("icons/tag.svg")
            .submenu(items)
    }

    /// Tick or untick a tag from the menu: off when every item has it, else on for all.
    pub(super) fn toggle_tag(&mut self, targets: &[PathBuf], tag: &str, cx: &mut Context<Self>) {
        let all = targets.iter().all(|path| {
            crate::tags::of(path)
                .iter()
                .any(|have| have.eq_ignore_ascii_case(tag))
        });
        self.apply_tag(targets, tag, !all, cx);
    }

    pub(super) fn apply_tag(
        &mut self,
        targets: &[PathBuf],
        tag: &str,
        on: bool,
        cx: &mut Context<Self>,
    ) {
        let failed = crate::tags::apply(targets, tag, on, cx);
        if cfg!(target_os = "macos") {
            self.listing.update_entries(|entry| {
                targets.contains(&entry.path) && {
                    entry.tags = xx_core::tags::of(&entry.path);
                    true
                }
            });
        }
        let done = targets.len() - failed.len();
        let what = |n: usize| {
            if n == 1 {
                "item".to_owned()
            } else {
                format!("{n} items")
            }
        };
        let mut text = if on {
            format!("Tagged {} “{tag}”", what(done))
        } else {
            format!("Removed “{tag}” from {}", what(done))
        };
        if let Some((path, why)) = failed.first() {
            text = format!(
                "{text} · {} couldn't be changed: {} ({why})",
                failed.len(),
                path.file_name()
                    .map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy())
            );
        }
        self.status_notice(text, cx);
        cx.notify();
    }

    /// Above the files, once: what to do with tags that only an older xxplorer can read.
    #[cfg(target_os = "macos")]
    pub(super) fn render_old_tags(
        &self,
        p: crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use mkit::button::{Button, Size as ButtonSize, Variant};
        let items = cx.try_global::<crate::tags::Older>()?.0.len();
        let text = match items {
            0 => return None,
            1 => "1 item has tags that only xxplorer can see.".to_owned(),
            n => format!("{n} items have tags that only xxplorer can see."),
        };
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(44.))
                .px(px(12.))
                .border_b_1()
                .border_color(p.border)
                .child(div().flex_1().min_w_0().child(text))
                .child(
                    Button::new("Not now")
                        .id(1)
                        .size(ButtonSize::Small)
                        .variant(Variant::Ghost)
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.set_global(crate::tags::Older::default());
                            cx.refresh_windows();
                        })),
                )
                .child(
                    Button::new("Turn into Finder tags")
                        .id(2)
                        .size(ButtonSize::Small)
                        .variant(Variant::Outline)
                        .on_click(cx.listener(|this, _, _, cx| this.adopt_old_tags(cx))),
                )
                .into_any_element(),
        )
    }

    #[cfg(target_os = "macos")]
    fn adopt_old_tags(&mut self, cx: &mut Context<Self>) {
        let paths =
            cx.update_global::<crate::tags::Older, _>(|older, _| std::mem::take(&mut older.0));
        let count = paths.len();
        let task = cx.background_spawn(async move {
            let mut failed = Vec::new();
            for path in paths {
                if let Err(error) = xx_core::tags::adopt(&path) {
                    failed.push((path, error));
                }
            }
            failed
        });
        cx.spawn(async move |this, cx| {
            let failed = task.await;
            let _ = this.update(cx, |this, cx| {
                this.listing.update_entries(|entry| {
                    entry.tags = xx_core::tags::of(&entry.path);
                    true
                });
                let done = count - failed.len();
                let text = match failed.first() {
                    None => format!("Finder has the tags of {done} items now"),
                    Some((path, error)) => format!(
                        "Finder has the tags of {done} items now · {} couldn't be changed: {} ({error})",
                        failed.len(),
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ),
                };
                this.status_notice(text, cx);
                cx.refresh_windows();
            });
        })
        .detach();
    }
}
