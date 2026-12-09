//! The item menu's Tags ▸ and the sidebar's Tags section (M7, plan §6.9).

use std::path::PathBuf;

use gpui::Context;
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
        let mut names: Vec<String> = crate::tags::list(cx).into_iter().map(|(n, _)| n).collect();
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
                MenuItem::new(format!("tag-toggle:{name}"), name.clone()).checked(all)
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
}
