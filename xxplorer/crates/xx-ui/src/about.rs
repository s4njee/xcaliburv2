//! About xxplorer and the keyboard shortcuts sheet (backlog B20), both opened from the More (⋯)
//! menu. The sheet is built from the live keymap, so it can't drift from the bindings: every
//! binding of an `xxplorer::` action is listed under a curated label and section, and related
//! actions (moving between items, extending the selection) share one row.

use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, img, prelude::FluentBuilder,
};
use mkit::key_hint::{KeyChord, KeyHint};

use crate::scale::px;
use crate::theme::palette;
use crate::words::pick;

/// The commit the app was built from (`build.rs`), or "unknown" outside a git checkout.
pub const COMMIT: &str = env!("XXPLORER_COMMIT");
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Section {
    Navigation,
    Selection,
    Files,
    View,
    Tabs,
    QuickLook,
    DiskUsage,
    Other,
}

impl Section {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Section::Navigation => "Navigation",
            Section::Selection => "Selection",
            Section::Files => "Files",
            Section::View => "View",
            Section::Tabs => "Tabs and windows",
            Section::QuickLook => "Quick Look",
            Section::DiskUsage => "Disk usage",
            Section::Other => "Other",
        }
    }

    /// The icon its commands show in the command palette (UI-8).
    pub(crate) fn icon(self) -> &'static str {
        match self {
            Section::Navigation => "icons/folder-tree.svg",
            Section::Selection => "icons/check.svg",
            Section::Files => "icons/file.svg",
            Section::View => "icons/columns.svg",
            Section::Tabs => "icons/maximize.svg",
            Section::QuickLook => "icons/image.svg",
            Section::DiskUsage => "icons/treemap.svg",
            Section::Other => "icons/more.svg",
        }
    }
}

use Section::*;

/// Action name (without the `xxplorer::` namespace) → section and label. `None` hides
/// bindings that only make sense inside another control (the location field, the tab bar).
const ACTIONS: &[(&str, Option<(Section, &str)>)] = &[
    ("GoBack", Some((Navigation, "Back"))),
    ("GoForward", Some((Navigation, "Forward"))),
    ("GoUp", Some((Navigation, "Up to the parent folder"))),
    ("GoHome", Some((Navigation, "Home folder"))),
    ("MakeAlias", Some((Files, crate::shell::alias::MAKE))),
    ("ShowOriginal", Some((Files, crate::shell::alias::SHOW))),
    ("GoCloudDrive", Some((Navigation, "iCloud Drive"))),
    ("OpenSelected", Some((Navigation, "Open"))),
    ("OpenInTab", Some((Navigation, "Open in a new tab"))),
    ("EditLocation", Some((Navigation, "Type a location"))),
    ("FocusSearch", Some((Navigation, "Filter this folder"))),
    (
        "SearchBelow",
        Some((Navigation, "Search everything below this folder")),
    ),
    ("ConnectToServer", Some((Navigation, "Connect to a server"))),
    (
        "DisconnectCurrent",
        Some((Navigation, "Eject or disconnect this drive or share")),
    ),
    ("NextServer", None),
    ("PreviousServer", None),
    (
        "OpenTerminalHere",
        Some((Navigation, "Open a terminal here")),
    ),
    ("Reload", Some((Navigation, "Reload"))),
    // No default keys (Dolphin has none); labelled for when they're bound.
    ("ConvertSelection", Some((Files, "Convert selection…"))),
    ("ExtractHere", Some((Files, "Extract here"))),
    ("ExtractTo", Some((Files, "Extract to…"))),
    ("TestArchive", Some((Files, "Test archive"))),
    ("AnalyzeDiskUsage", Some((View, "Analyze disk usage"))),
    // The disk usage tab's ncdu keys (plan-ncdu.md §6.1).
    ("DiskUsageNext", Some((DiskUsage, "Next item"))),
    ("DiskUsagePrevious", Some((DiskUsage, "Previous item"))),
    ("DiskUsageZoomIn", Some((DiskUsage, "Zoom into the folder"))),
    ("DiskUsageZoomOut", Some((DiskUsage, "Zoom out"))),
    (
        "DiskUsageExpand",
        Some((DiskUsage, "Expand or collapse the folder")),
    ),
    (
        "DiskUsageToggleSize",
        Some((DiskUsage, "Size on disk or apparent size")),
    ),
    ("DiskUsageRescan", Some((DiskUsage, "Rescan"))),
    (
        "DiskUsageTrash",
        Some((DiskUsage, crate::words::MOVE_TO_TRASH)),
    ),
    ("DiskUsageDelete", Some((DiskUsage, "Delete permanently"))),
    ("DiskUsageReveal", Some((DiskUsage, "Show in its folder"))),
    ("DiskUsageUndo", Some((DiskUsage, "Undo"))),
    ("DiskUsageMenu", Some((DiskUsage, "Item menu"))),
    ("DiskUsageSortSize", Some((DiskUsage, "Sort by size"))),
    ("DiskUsageSortName", Some((DiskUsage, "Sort by name"))),
    ("DiskUsageSortItems", Some((DiskUsage, "Sort by items"))),
    (
        "DiskUsageSortModified",
        Some((DiskUsage, "Sort by date modified")),
    ),
    (
        "DiskUsageRescanItem",
        Some((DiskUsage, "Rescan the selected folder")),
    ),
    (
        "DiskUsageToggleHidden",
        Some((DiskUsage, "Hidden items in the list")),
    ),
    ("DiskUsageDetails", Some((DiskUsage, "Properties"))),
    (
        "DiskUsageCycleShare",
        Some((DiskUsage, "Bar, percentage or both")),
    ),
    ("DiskUsageTileLeft", Some((DiskUsage, "Move on the map"))),
    ("DiskUsageTileRight", Some((DiskUsage, "Move on the map"))),
    ("DiskUsageTileUp", Some((DiskUsage, "Move on the map"))),
    ("DiskUsageTileDown", Some((DiskUsage, "Move on the map"))),
    (
        "DiskUsageTypeNext",
        Some((DiskUsage, "Move between file types")),
    ),
    (
        "DiskUsageTypePrevious",
        Some((DiskUsage, "Move between file types")),
    ),
    (
        "DiskUsageTypeOnly",
        Some((DiskUsage, "Show only this file type")),
    ),
    (
        "DiskUsageTypeExpand",
        Some((DiskUsage, "List the type’s extensions")),
    ),
    ("SelectNext", Some((Selection, "Move between items"))),
    ("SelectPrevious", Some((Selection, "Move between items"))),
    ("SelectLeft", Some((Selection, "Move between items"))),
    ("SelectRight", Some((Selection, "Move between items"))),
    ("SelectFirst", Some((Selection, "First or last item"))),
    ("SelectLast", Some((Selection, "First or last item"))),
    ("SelectPageUp", Some((Selection, "Page up or down"))),
    ("SelectPageDown", Some((Selection, "Page up or down"))),
    ("ExtendNext", Some((Selection, "Extend the selection"))),
    ("ExtendPrevious", Some((Selection, "Extend the selection"))),
    ("ExtendLeft", Some((Selection, "Extend the selection"))),
    ("ExtendRight", Some((Selection, "Extend the selection"))),
    ("ExtendFirst", Some((Selection, "Extend the selection"))),
    ("ExtendLast", Some((Selection, "Extend the selection"))),
    ("ExtendPageUp", Some((Selection, "Extend the selection"))),
    ("ExtendPageDown", Some((Selection, "Extend the selection"))),
    ("SelectAll", Some((Selection, "Select all"))),
    ("InvertSelection", Some((Selection, "Invert the selection"))),
    (
        "SelectMatching",
        Some((Selection, "Select names that match")),
    ),
    (
        "ClearSelection",
        Some((Selection, "Clear the selection, then the filter")),
    ),
    ("CopyFiles", Some((Files, "Copy"))),
    ("CutFiles", Some((Files, "Cut"))),
    ("PasteFiles", Some((Files, "Paste"))),
    (
        "MoveClipboardFiles",
        Some((Files, "Move copied files here")),
    ),
    ("CopyPath", Some((Files, "Copy the path"))),
    (
        "UndoFileOperation",
        Some((Files, "Undo the last file operation")),
    ),
    (
        "RedoFileOperation",
        Some((Files, "Redo the last undone file operation")),
    ),
    ("NewFolder", Some((Files, "New folder"))),
    ("RenameFiles", Some((Files, "Rename"))),
    ("TrashFiles", Some((Files, crate::words::MOVE_TO_TRASH))),
    ("DeleteFiles", Some((Files, "Delete permanently"))),
    ("DuplicateFiles", Some((Files, "Duplicate here"))),
    (
        "NewFolderWithSelection",
        Some((Files, "New folder with the selection")),
    ),
    ("EmptyTrash", Some((Files, crate::words::EMPTY_TRASH))),
    (
        "ToggleDraft",
        Some((Files, "Start or stop a draft (experimental)")),
    ),
    ("GoComputer", Some((Navigation, "My Computer"))),
    ("GoRecents", Some((Navigation, "Recent files"))),
    ("GoDesktop", Some((Navigation, "Desktop"))),
    ("GoDocuments", Some((Navigation, "Documents"))),
    ("GoDownloads", Some((Navigation, "Downloads"))),
    ("GoApplications", Some((Navigation, "Applications"))),
    ("GoUtilities", Some((Navigation, "Utilities"))),
    (
        "OpenParentInWindow",
        Some((Navigation, "Parent folder in a new window")),
    ),
    ("CloseWindow", Some((Tabs, "Close window"))),
    ("CloseAllWindows", Some((Tabs, "Close all windows"))),
    ("ShowProperties", Some((Files, crate::words::PROPERTIES))),
    ("ShowItemMenu", Some((Files, "Item menu"))),
    ("ShowList", Some((View, "List view"))),
    ("ShowIcons", Some((View, "Icon view"))),
    ("ShowColumns", Some((View, "Column view"))),
    ("ShowGalleryView", Some((View, "Gallery view"))),
    ("ZoomIn", Some((View, "Zoom in"))),
    ("ZoomOut", Some((View, "Zoom out"))),
    ("ZoomReset", Some((View, "Reset zoom"))),
    ("ToggleHidden", Some((View, "Show or hide hidden files"))),
    ("TogglePreview", Some((View, "Show or hide the inspector"))),
    ("ToggleQuickLook", Some((View, "Quick Look"))),
    ("Slideshow", Some((View, "Slideshow"))),
    ("ToggleSidebar", Some((View, "Show or hide the sidebar"))),
    (
        "ToggleFolders",
        Some((View, "Switch the sidebar between Places and Folders")),
    ),
    ("ToggleTerminal", Some((View, "Show or hide the terminal"))),
    (
        "FocusTerminal",
        Some((View, "Move between the terminal and the files")),
    ),
    ("ShowMoreOptions", Some((View, "More options"))),
    ("ShowViewOptions", Some((View, "View options"))),
    ("OpenSettings", Some((View, "Settings"))),
    ("ShowShortcuts", Some((View, "Keyboard shortcuts"))),
    ("NewTab", Some((Tabs, "New tab"))),
    ("CloseTab", Some((Tabs, "Close tab"))),
    ("ReopenClosedTab", Some((Tabs, "Reopen closed tab"))),
    ("NextTab", Some((Tabs, "Next tab"))),
    ("PreviousTab", Some((Tabs, "Previous tab"))),
    ("MoveTabLeft", Some((Tabs, "Move the tab left"))),
    ("MoveTabRight", Some((Tabs, "Move the tab right"))),
    ("DuplicateTab", Some((Tabs, "Duplicate tab"))),
    (
        "MoveTabToNewWindow",
        Some((Tabs, "Move the tab to a new window")),
    ),
    ("MergeAllWindows", Some((Tabs, "Merge all windows"))),
    ("NewWindow", Some((Tabs, "New window"))),
    ("Quit", Some((Tabs, "Quit"))),
    ("ToggleSplit", Some((Tabs, "Split view"))),
    ("ShowDownloads", Some((View, "Show or hide downloads"))),
    ("FocusOtherPane", Some((Tabs, "Switch to the other pane"))),
    ("CopyToOtherPane", Some((Tabs, "Copy to the other pane"))),
    ("MoveToOtherPane", Some((Tabs, "Move to the other pane"))),
    ("SyncPanes", Some((Tabs, "Keep the panes in step"))),
    ("CloseQuickLook", Some((QuickLook, "Close"))),
    (
        "QuickLookPlay",
        Some((QuickLook, "Close, or play a slideshow in full screen")),
    ),
    (
        "QuickLookGrid",
        Some((QuickLook, "Show several items as a grid")),
    ),
    (
        "QuickLookPause",
        Some((QuickLook, "Play or pause a song or video")),
    ),
    ("QuickLookFullScreen", Some((QuickLook, "Full screen"))),
    ("QuickLookTurnRight", Some((QuickLook, "Rotate right"))),
    ("QuickLookTurnLeft", Some((QuickLook, "Rotate left"))),
    ("QuickLookZoomIn", Some((QuickLook, "Zoom in"))),
    ("QuickLookZoomOut", Some((QuickLook, "Zoom out"))),
    ("QuickLookZoomFit", Some((QuickLook, "Zoom to fit"))),
    // Inside other controls: the list's Down/Enter from search, the location field's own
    // keys, Tab/Shift+Tab focus moves and arrow keys on the focused tab bar.
    ("FocusList", None),
    // Enter in the search field: listed with the field, not as a shortcut of its own.
    ("SubmitSearch", None),
    ("ConfirmLocation", None),
    ("CancelLocation", None),
    ("CompleteLocation", None),
    ("CompleteSearch", None),
    ("FocusNext", None),
    ("FocusPrevious", None),
    ("TabLeft", None),
    ("TabRight", None),
    ("TabFirst", None),
    ("TabLast", None),
    ("AcceptFileOperation", None),
    // Keys inside the command palette.
    ("PaletteNext", None),
    ("PalettePrevious", None),
    ("PaletteAccept", None),
    ("PaletteClose", None),
    // Keys inside the Downloads panel.
    ("AddDownloads", None),
    ("CloseDownloads", None),
    ("OpenPalette", Some((Other, "Command palette"))),
];

/// Commands of Finder's that the Linux app hasn't. The palette and the shortcut editor leave
/// them out elsewhere (UI-1). Show Original isn't one: on Linux it follows symbolic links.
const ONLY_ON_MAC: &[&str] = &[
    "MakeAlias",
    "GoCloudDrive",
    "EmptyTrash",
    "GoComputer",
    "GoRecents",
    "GoDesktop",
    "GoDocuments",
    "GoDownloads",
    "GoApplications",
    "GoUtilities",
    "ShowViewOptions",
    "OpenParentInWindow",
    "CloseWindow",
    "CloseAllWindows",
];

/// The Mac's own Quick Look view plays there.
const ONLY_ON_LINUX: &[&str] = &["QuickLookPause"];

/// Every labelled action, for the shortcut editor: name and label, in the sheet's order.
pub(crate) fn labelled_actions() -> Vec<(&'static str, &'static str)> {
    ACTIONS
        .iter()
        .filter(|(name, _)| match crate::words::MAC {
            true => !ONLY_ON_LINUX.contains(name),
            false => !ONLY_ON_MAC.contains(name),
        })
        .filter_map(|(name, labelled)| labelled.as_ref().map(|(_, label)| (*name, *label)))
        .collect()
}

/// Every labelled action and its section.
#[cfg(test)]
pub(crate) fn sections() -> impl Iterator<Item = (&'static str, Section)> {
    (ACTIONS.iter()).filter_map(|(name, labelled)| Some((*name, labelled.as_ref()?.0)))
}

/// Every labelled action with its first shortcut (keystroke text), for the command palette.
pub(crate) fn palette_actions(
    cx: &App,
) -> Vec<(&'static str, &'static str, Option<String>, Section)> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let first_keys = |name: &str| {
        let full = format!("xxplorer::{name}");
        keymap
            .bindings()
            .find(|b| b.action().name() == full)
            .map(|b| {
                b.keystrokes()
                    .iter()
                    .map(|k| k.inner().unparse())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
    };
    ACTIONS
        .iter()
        .filter_map(|(name, labelled)| {
            let (section, label) = labelled.as_ref()?;
            // The palette opening itself is no use inside it.
            (*name != "OpenPalette" && (crate::words::MAC || !ONLY_ON_MAC.contains(name)))
                .then(|| (*name, *label, first_keys(name), *section))
        })
        .collect()
}

#[derive(Debug, PartialEq)]
pub(crate) struct Row {
    pub label: String,
    /// GPUI keystroke text (`ctrl-shift-a`), in keymap order without repeats.
    pub keys: Vec<String>,
}

/// Group `bindings` (action name, keystroke text) into sections in a fixed order, rows in the
/// order their first binding appears.
pub(crate) fn sheet<'a>(
    bindings: impl IntoIterator<Item = (&'a str, String)>,
) -> Vec<(Section, Vec<Row>)> {
    let mut sections: Vec<(Section, Vec<Row>)> = Vec::new();
    for (action, keys) in bindings {
        let Some(name) = action.strip_prefix("xxplorer::") else {
            continue;
        };
        let (section, label) = match ACTIONS.iter().find(|(n, _)| *n == name) {
            Some((_, Some((section, label)))) => (*section, (*label).to_owned()),
            Some((_, None)) => continue,
            None => (Other, humanize(name)),
        };
        let at = match sections.iter().position(|(s, _)| *s == section) {
            Some(at) => at,
            None => {
                sections.push((section, Vec::new()));
                sections.len() - 1
            }
        };
        let rows = &mut sections[at].1;
        match rows.iter_mut().find(|r| r.label == label) {
            Some(row) if !row.keys.contains(&keys) => row.keys.push(keys),
            Some(_) => {}
            None => rows.push(Row {
                label,
                keys: vec![keys],
            }),
        }
    }
    sections.sort_by_key(|(s, _)| *s);
    sections
}

/// `MoveTabLeft` → "Move tab left", for actions the table doesn't know yet.
fn humanize(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// The sheet for the keymap as it is now.
pub(crate) fn live_sheet(cx: &App) -> Vec<(Section, Vec<Row>)> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    sheet(keymap.bindings().map(|b| {
        let keys = b
            .keystrokes()
            .iter()
            .map(|k| k.inner().unparse())
            .collect::<Vec<_>>()
            .join(" ");
        (b.action().name(), keys)
    }))
}

/// The About dialog's body.
pub(crate) fn about_content(cx: &App) -> AnyElement {
    let p = palette(cx);
    let line = |text: String| {
        div()
            .text_size(px(13.))
            .text_color(p.text_muted)
            .child(text)
    };
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.))
        .min_w(px(320.))
        .child(img("app-icon.png").size(px(96.)).mb(px(8.)))
        .child(
            div()
                .text_size(px(20.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(p.text)
                .child("xxplorer"),
        )
        .child(line(format!("Version {VERSION} · commit {COMMIT}")))
        .child(line(
            crate::words::on_windows(
                "A file manager for Windows",
                pick(
                    "A file manager for KDE Plasma",
                    "A file manager for the Mac",
                ),
            )
            .into(),
        ))
        .child(line("Licensed under the Apache License 2.0".into()))
        .child(
            div()
                .text_size(px(12.))
                .text_color(p.text_muted)
                .child(format!(
                    "Built with GPUI, mkit and SQLite {}",
                    xx_core::sqlite_version()
                )),
        )
        // Its licence asks for this where a program uses it (WIN-N06).
        .when(cfg!(windows), |about| {
            about.child(
                div()
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .child(WINFSP),
            )
        })
        .into_any_element()
}

const WINFSP: &str = "SFTP folders use WinFsp - Windows File System Proxy, Copyright (C) Bill \
     Zissimopoulos, https://github.com/winfsp/winfsp";

/// The keyboard shortcuts sheet's body: two columns of sections, scrolling when tall.
pub(crate) fn shortcuts_content(cx: &App) -> AnyElement {
    let p = palette(cx);
    let sections = live_sheet(cx);
    let section = |(section, rows): (Section, Vec<Row>)| {
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p.text_muted)
                    .pb(px(2.))
                    .child(SharedString::from(section.title())),
            )
            .children(rows.into_iter().map(|row| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .min_h(px(26.))
                    .child(div().text_size(px(13.)).text_color(p.text).child(row.label))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_end()
                            .gap(px(4.))
                            .children(row.keys.into_iter().enumerate().flat_map(|(i, k)| {
                                // Alternatives are told apart from a chord's own keys.
                                let or = (i > 0).then(|| {
                                    div()
                                        .text_size(px(11.))
                                        .text_color(p.text_muted)
                                        .px(px(2.))
                                        .child("or")
                                        .into_any_element()
                                });
                                let key = match KeyChord::parse(&k) {
                                    Some(chord) => KeyHint::new(chord).into_any_element(),
                                    None => div()
                                        .text_size(px(12.))
                                        .text_color(p.text_muted)
                                        .child(k)
                                        .into_any_element(),
                                };
                                or.into_iter().chain(std::iter::once(key))
                            })),
                    )
            }))
    };
    let (left, right): (Vec<_>, Vec<_>) = sections
        .into_iter()
        .partition(|(s, _)| matches!(s, Navigation | Selection | Files));
    let column = |items: Vec<(Section, Vec<Row>)>| {
        div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .flex_1()
            .min_w_0()
            .children(items.into_iter().map(section))
    };
    div()
        .id("shortcuts-sheet")
        .w(px(900.))
        .max_w_full()
        .max_h(px(520.))
        .overflow_y_scroll()
        .pr(px(8.))
        .child(
            div()
                .flex()
                .gap(px(28.))
                .child(column(left))
                .child(column(right)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_only_commands_are_left_out_elsewhere() {
        let names: Vec<_> = labelled_actions()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        for name in ["MakeAlias", "GoCloudDrive"] {
            assert_eq!(names.contains(&name), crate::words::MAC, "{name}");
        }
        // Links have originals everywhere.
        assert!(names.contains(&"ShowOriginal"));
        // Every listed name is a labelled action, so a typo can't hide nothing.
        for name in ONLY_ON_MAC {
            assert!(
                ACTIONS
                    .iter()
                    .any(|(n, labelled)| n == name && labelled.is_some()),
                "{name}"
            );
        }
    }

    #[test]
    fn groups_merges_and_hides() {
        let sheet = sheet([
            ("xxplorer::GoBack", "alt-left".to_owned()),
            ("xxplorer::GoBack", "backspace".to_owned()),
            ("xxplorer::SelectNext", "down".to_owned()),
            ("xxplorer::SelectPrevious", "up".to_owned()),
            // Quick Look binds the same keys again: listed once.
            ("xxplorer::SelectNext", "down".to_owned()),
            ("xxplorer::NewTab", "ctrl-t".to_owned()),
            ("xxplorer::FocusList", "enter".to_owned()),
            ("text_field::Backspace", "backspace".to_owned()),
            ("xxplorer::SomethingNew", "ctrl-k".to_owned()),
        ]);
        assert_eq!(
            sheet,
            vec![
                (
                    Navigation,
                    vec![Row {
                        label: "Back".into(),
                        keys: vec!["alt-left".into(), "backspace".into()],
                    }]
                ),
                (
                    Selection,
                    vec![Row {
                        label: "Move between items".into(),
                        keys: vec!["down".into(), "up".into()],
                    }]
                ),
                (
                    Tabs,
                    vec![Row {
                        label: "New tab".into(),
                        keys: vec!["ctrl-t".into()],
                    }]
                ),
                (
                    Other,
                    vec![Row {
                        label: "Something new".into(),
                        keys: vec!["ctrl-k".into()],
                    }]
                ),
            ]
        );
    }

    #[test]
    fn every_bound_action_has_a_label() {
        // Bindings the app registers: none should fall through to "Other".
        let bindings: Vec<gpui::KeyBinding> = crate::shell::key_bindings()
            .into_iter()
            .chain(crate::workspace::key_bindings())
            .chain(crate::diskusage::key_bindings())
            .collect();
        let names: Vec<(&str, String)> = bindings
            .iter()
            .map(|b| (b.action().name(), String::new()))
            .collect();
        let other: Vec<&str> = names
            .iter()
            .filter(|(n, _)| {
                n.starts_with("xxplorer::")
                    && !ACTIONS
                        .iter()
                        .any(|(a, _)| Some(*a) == n.strip_prefix("xxplorer::"))
            })
            .map(|(n, _)| *n)
            .collect();
        assert!(other.is_empty(), "add these to ACTIONS: {other:?}");
    }
}
