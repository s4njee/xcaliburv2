//! What the file context menu shows (settings backlog S34): the built-in items Settings ▸
//! Context menu can turn off, grouped as the menu shows them, and the filter that leaves them
//! out. Opening, the clipboard, Rename, Move to Trash and Properties always stay.

use std::collections::HashSet;

use gpui::App;
use mkit::context_menu::MenuItem;

/// Where an item shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    /// The menu of a selected item.
    Items,
    /// The menu of empty space in a folder.
    Space,
    /// Both menus, under Tools ▸ when there are two or more.
    Tools,
}

impl Group {
    pub(crate) const ALL: [Group; 3] = [Group::Items, Group::Space, Group::Tools];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Group::Items => "On items",
            Group::Space => "On empty space",
            Group::Tools => "Tools",
        }
    }
}

/// One switch: its key in `[menu] hide`, its label, and the menu ids it stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub key: String,
    pub label: String,
    pub ids: Vec<&'static str>,
    pub group: Group,
}

const MAC: bool = cfg!(target_os = "macos");
const LINUX: bool = cfg!(target_os = "linux");
/// Not on Windows yet.
const UNIX: bool = cfg!(unix);

/// The built-in items, on this platform, in the menu's order.
fn fixed() -> Vec<(
    bool,
    Group,
    &'static str,
    &'static str,
    &'static [&'static str],
)> {
    use Group::*;
    vec![
        (true, Items, "new-tab", "Open in new tab", &["new-tab"]),
        (
            true,
            Items,
            "open-new-window",
            "Open in new window",
            &["open-new-window"],
        ),
        (
            true,
            Items,
            "open-in-xview",
            "Open in xview",
            &["open-in-xview"],
        ),
        (true, Items, "open-with", "Open with", &["open-with"]),
        (true, Items, "terminal", "Open Terminal Here", &["terminal"]),
        (
            UNIX,
            Items,
            "extract",
            "Extract",
            &["extract-here", "archive-extract"],
        ),
        (UNIX, Items, "convert", "Convert", &["convert"]),
        (
            LINUX,
            Items,
            "set-wallpaper",
            "Set as Wallpaper",
            &["set-wallpaper"],
        ),
        (LINUX, Items, "print-file", "Print…", &["print-file"]),
        (true, Items, "copy-path", "Copy path", &["copy-path"]),
        (MAC, Items, "copy-url", "Copy as file URL", &["copy-url"]),
        (
            true,
            Items,
            "pin-file",
            "Pin to My Computer",
            &["pin-file", "unpin-file"],
        ),
        (
            true,
            Items,
            "duplicate-files",
            "Duplicate here",
            &["duplicate-files"],
        ),
        (
            true,
            Items,
            "folder-with-selection",
            "New folder with selection",
            &["folder-with-selection"],
        ),
        (
            MAC || cfg!(windows),
            Items,
            "make-alias",
            crate::shell::alias::MAKE,
            &["make-alias"],
        ),
        (
            UNIX,
            Items,
            "archive-compress",
            "Compress",
            &["archive-compress"],
        ),
        (MAC, Items, "share-files", "Share…", &["share-files"]),
        (true, Items, "send-to", "Send to", &["send-to"]),
        (
            true,
            Items,
            "copy-to",
            "Copy to and Move to",
            &["copy-to", "move-to"],
        ),
        (
            true,
            Items,
            "other-pane",
            "Copy and move to other pane",
            &["copy-other-pane", "move-other-pane"],
        ),
        (
            true,
            Items,
            "place-add",
            "Add to Places",
            &["place-add", "place-remove"],
        ),
        (true, Items, "libraries", "Libraries", &["libraries"]),
        (UNIX, Items, "tags", "Tags", &["tags"]),
        (
            UNIX,
            Space,
            "paste-from",
            "Paste from Another Computer…",
            &["paste-from"],
        ),
        (
            true,
            Space,
            "copy-path-here",
            "Copy location",
            &["copy-path-here"],
        ),
        (true, Space, "select-all", "Select all", &["select-all"]),
        (true, Space, "hidden", "Show hidden files", &["hidden"]),
        (
            MAC,
            Tools,
            "terminal-tab",
            "Open in a Terminal Tab",
            &["terminal-tab"],
        ),
        (
            true,
            Tools,
            "analyze-disk-usage",
            "Analyze disk usage",
            &["analyze-disk-usage"],
        ),
        (
            true,
            Tools,
            "gallery-add",
            "Add to Gallery",
            &["gallery-add"],
        ),
        (
            UNIX,
            Tools,
            "connect-sftp",
            "Connect via SFTP…",
            &["connect-sftp"],
        ),
    ]
}

/// Every built-in item a switch can turn off, with the assistants (Tools ▸) that exist.
pub(crate) fn choices() -> Vec<Choice> {
    let mut out: Vec<Choice> = fixed()
        .into_iter()
        .filter(|(here, ..)| *here)
        .map(|(_, group, key, label, ids)| Choice {
            key: key.to_owned(),
            label: label.to_owned(),
            ids: ids.to_vec(),
            group,
        })
        .collect();
    let at = out
        .iter()
        .position(|c| c.group == Group::Tools)
        .unwrap_or(out.len());
    let assistants = xx_desktop::assistants::Assistant::ALL.map(|a| Choice {
        key: format!("assistant:{}", a.token()),
        label: a.menu_label(),
        ids: Vec::new(),
        group: Group::Tools,
    });
    out.splice(at..at, assistants);
    out
}

/// The menu ids `hidden` (keys of [`choices`]) leaves out.
pub(crate) fn hidden_ids(hidden: &[String]) -> HashSet<String> {
    let choices = choices();
    let mut ids = HashSet::new();
    for key in hidden {
        match choices.iter().find(|c| &c.key == key) {
            Some(choice) if !choice.ids.is_empty() => {
                ids.extend(choice.ids.iter().map(|id| (*id).to_owned()))
            }
            // The assistants' keys are their ids.
            Some(_) => {
                ids.insert(key.clone());
            }
            None => {}
        }
    }
    ids
}

/// Leave out what Settings turned off, through submenus. A submenu left empty goes, Tools ▸
/// with one item left gives way to it, and no separators are left doubled or at an end.
pub(crate) fn leave_out(items: &mut Vec<MenuItem>, hidden: &HashSet<String>) {
    if hidden.is_empty() {
        return;
    }
    items.retain(|item| item.separator || !hidden.contains(&item.id));
    for item in items.iter_mut() {
        if !item.children.is_empty() {
            leave_out(&mut item.children, hidden);
        }
    }
    // A submenu emptied by this goes; Tools with one item left shows it at the top level.
    let mut out = Vec::with_capacity(items.len());
    for mut item in items.drain(..) {
        let had_children = !item.separator && item.children.iter().any(|c| !c.separator);
        if !item.separator && emptied(&item) {
            continue;
        }
        if item.id == "tools" && had_children {
            let left: Vec<_> = item.children.iter().filter(|c| !c.separator).collect();
            if left.len() == 1 {
                item = left[0].clone();
            }
        }
        out.push(item);
    }
    *items = tidy_separators(out);
}

/// No separator first, last or next to another.
fn tidy_separators(items: Vec<MenuItem>) -> Vec<MenuItem> {
    let mut out: Vec<MenuItem> = Vec::with_capacity(items.len());
    for item in items {
        if item.separator && out.last().is_none_or(|last| last.separator) {
            continue;
        }
        out.push(item);
    }
    while out.last().is_some_and(|last| last.separator) {
        out.pop();
    }
    out
}

/// A submenu whose items have all been left out. A plain item has no children to lose, so
/// only [`SUBMENUS`], the ids that are always submenus, can be emptied.
fn emptied(item: &MenuItem) -> bool {
    SUBMENUS.contains(&item.id.as_str()) && item.children.iter().all(|c| c.separator)
}

/// The menu's submenus, which go when nothing is left in them.
const SUBMENUS: &[&str] = &[
    "tools",
    "open-with",
    "archive-extract",
    "archive-compress",
    "convert",
    "send-to",
    "tags",
    "service-menu",
];

/// The `[menu] hide` ids for the menu now, and on Windows those of what isn't there yet.
pub(crate) fn hidden_now(cx: &App) -> HashSet<String> {
    let mut hidden = hidden_ids(&crate::settings::general(cx).menu_hidden);
    if cfg!(windows) {
        let missing = fixed().into_iter().filter(|(here, ..)| !here);
        hidden.extend(missing.flat_map(|(.., ids)| ids.iter().map(|id| (*id).to_owned())));
    }
    hidden
}

/// Service menu actions turned off: here (`[menu] servicemenus_disabled`) or in Dolphin.
pub(crate) fn services_off(cx: &App) -> HashSet<String> {
    let mut off = xx_desktop::servicemenus::hidden_by_dolphin();
    off.extend(crate::settings::general(cx).services_disabled);
    off
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(items: &[MenuItem]) -> Vec<String> {
        items
            .iter()
            .map(|i| {
                if i.separator {
                    "|".into()
                } else {
                    i.id.clone()
                }
            })
            .collect()
    }

    #[test]
    fn hidden_items_leave_and_take_their_empty_groups_with_them() {
        let mut items = vec![
            MenuItem::new("open", "Open"),
            MenuItem::new("tools", "Tools").submenu(vec![
                MenuItem::new("assistant:claude", "Open Claude Here"),
                MenuItem::new("analyze-disk-usage", "Analyze disk usage"),
            ]),
            MenuItem::separator(),
            MenuItem::new("copy-path", "Copy path"),
            MenuItem::separator(),
            MenuItem::new("send-to", "Send to").submenu(vec![MenuItem::new("send:0", "x")]),
            MenuItem::new("place-add", "Add to Places"),
            MenuItem::separator(),
            MenuItem::new("trash-files", "Move to Trash"),
        ];
        let hidden = hidden_ids(&[
            "assistant:claude".into(),
            "copy-path".into(),
            "place-add".into(),
            "unknown-later".into(),
        ]);
        assert!(
            hidden.contains("place-remove"),
            "one switch for both labels"
        );
        leave_out(&mut items, &hidden);
        assert_eq!(
            ids(&items),
            [
                "open",
                "analyze-disk-usage",
                "|",
                "send-to",
                "|",
                "trash-files"
            ]
        );

        let mut tools = vec![
            MenuItem::new("tools", "Tools").submenu(vec![MenuItem::new(
                "analyze-disk-usage",
                "Analyze disk usage",
            )]),
            MenuItem::separator(),
            MenuItem::new("select-all", "Select all"),
        ];
        leave_out(
            &mut tools,
            &hidden_ids(&["analyze-disk-usage".into(), "select-all".into()]),
        );
        assert!(tools.is_empty(), "{:?}", ids(&tools));
    }

    #[test]
    fn every_choice_has_its_own_key_and_the_essentials_have_none() {
        let choices = choices();
        let keys: HashSet<_> = choices.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys.len(), choices.len());
        let all = hidden_ids(&choices.iter().map(|c| c.key.clone()).collect::<Vec<_>>());
        for essential in [
            "open",
            "cut-files",
            "copy-files",
            "paste-files",
            "rename-files",
            "trash-files",
            "properties",
        ] {
            assert!(!all.contains(essential), "{essential}");
        }
        assert!(choices.iter().any(|c| c.key == "assistant:claude"));
    }
}
