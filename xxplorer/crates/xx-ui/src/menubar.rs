//! The Mac's menu bar and Dock menu (MAC-A3, MAC-A8). [`State`] is everything the menus show;
//! each window computes it after drawing, and the menus are rebuilt only when it changed.
//!
//! AppKit greys an item when nothing handles its action. Items that can't apply now therefore
//! get [`Unavailable`], which nothing handles.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::path::PathBuf;

use gpui::{
    Action, App, AppContext, Global, Menu, MenuItem, OsAction, SharedString, SystemMenuType,
    actions,
};
use xx_core::ViewMode;
use xx_core::group::GroupBy;
use xx_ops::{LastOperation, OperationKind};

use crate::shell::properties::ShowProperties;
use crate::{shell::*, workspace::*};

actions!(
    xxplorer,
    [
        HideApplication,
        HideOtherApplications,
        ShowAllApplications,
        MinimizeWindow,
        ZoomWindow,
        ToggleFullScreen,
        CloseAllWindows,
        DockNewWindow,
        InstallCommandLineTools,
        Unavailable,
    ]
);

/// A command of the item menu, run on the selection; `action:NAME` runs that action in the file
/// list ([`without_bare_keys`]).
#[derive(Clone, PartialEq, Action)]
#[action(namespace = xxplorer, no_json)]
pub struct MenuCommand(pub SharedString);

/// Show a folder in the window in front.
#[derive(Clone, PartialEq, Action)]
#[action(namespace = xxplorer, no_json)]
pub struct GoToFolder(pub PathBuf);

/// Show a folder in a window of its own (the Dock menu).
#[derive(Clone, PartialEq, Action)]
#[action(namespace = xxplorer, no_json)]
pub struct OpenFolderWindow(pub PathBuf);

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Selection {
    #[default]
    None,
    One {
        folder: bool,
        archive: bool,
        /// A Finder alias or a symbolic link.
        link: bool,
    },
    Many {
        archives: bool,
    },
}

/// What the files in the active pane allow.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Files {
    pub mode: ViewMode,
    pub selection: Selection,
    /// `sort:…` commands with their labels, and the one in use.
    pub sort: Vec<(String, String)>,
    pub sorted_by: String,
    pub grouped_by: Option<GroupBy>,
    /// The list and icon views can show groups.
    pub can_group: bool,
    pub thumbnails: bool,
    pub descending: bool,
    /// `None`: this order has no folders to put first.
    pub folders_first: Option<bool>,
    pub hidden: bool,
    pub inspector: bool,
    pub trash: bool,
    pub back: bool,
    pub forward: bool,
    pub up: bool,
}

/// The window in front.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Front {
    /// `None` while a disk usage tab is in front.
    pub files: Option<Files>,
    pub typing: bool,
    pub sidebar: bool,
    pub folders: bool,
    pub terminal: bool,
    pub split: bool,
    pub tabs: usize,
    /// The window has closed tabs to reopen.
    pub closed_tabs: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub front: Option<Front>,
    pub undo: Option<String>,
    /// What Redo would do again (V15), named as Undo names it.
    pub redo: Option<String>,
    pub recent: Vec<PathBuf>,
    pub favourites: Vec<(String, PathBuf)>,
    pub tags: Vec<String>,
}

fn item(name: impl Into<SharedString>, action: impl Action, enabled: bool) -> MenuItem {
    if enabled {
        MenuItem::action(name, action)
    } else {
        MenuItem::action(name, Unavailable)
    }
}

fn command(name: impl Into<SharedString>, id: impl Into<SharedString>, enabled: bool) -> MenuItem {
    item(name, MenuCommand(id.into()), enabled)
}

fn submenu(name: &'static str, items: Vec<MenuItem>, enabled: bool) -> MenuItem {
    if enabled && !items.is_empty() {
        MenuItem::submenu(Menu::new(name).items(items))
    } else {
        MenuItem::action(name, Unavailable)
    }
}

/// "Move of “Notes”", "Copy of 3 Items", as Finder names them.
pub fn undo_name(last: &LastOperation) -> String {
    let what = match last.kind {
        OperationKind::Copy => "Copy",
        OperationKind::Move => "Move",
        OperationKind::Link => "Link",
        OperationKind::Rename => "Rename",
        OperationKind::Create => "New Item",
        OperationKind::Trash => "Move to Trash",
        OperationKind::Convert => "Convert",
        OperationKind::Edit => "Change Details",
        OperationKind::Permissions => "Change Permissions",
        OperationKind::Compress => "Compress",
        OperationKind::Extract => "Extract",
    };
    if last.count > 1 {
        return format!("{what} of {} Items", last.count);
    }
    let name = last.name.to_string_lossy();
    // A menu as wide as a long filename would hide the rest of the menu bar's menus.
    let short: String = if name.chars().count() > 40 {
        let start: String = name.chars().take(38).collect();
        format!("{start}…")
    } else {
        name.into_owned()
    };
    format!("{what} of “{short}”")
}

pub fn menus(state: &State) -> Vec<Menu> {
    let front = state.front.as_ref();
    let files = front.and_then(|front| front.files.as_ref());
    let window = front.is_some();
    let typing = front.is_some_and(|front| front.typing);
    // Commands for files do nothing while a name or a search is being typed.
    let browsing = files.filter(|_| !typing);
    let here = browsing.is_some_and(|files| !files.trash);
    let in_trash = browsing.is_some_and(|files| files.trash);
    let selection = browsing.map_or(&Selection::None, |files| &files.selection);
    let some = *selection != Selection::None;
    let some_here = some && here;
    let folder = matches!(selection, Selection::One { folder: true, .. });
    let archives = matches!(
        selection,
        Selection::One { archive: true, .. } | Selection::Many { archives: true }
    );
    let one_archive = matches!(selection, Selection::One { archive: true, .. });
    let link = matches!(selection, Selection::One { link: true, .. });
    let mode = |mode: ViewMode| files.is_some_and(|files| files.mode == mode);

    let app = Menu::new("xxplorer").items([
        item("About xxplorer", ShowAbout, window),
        MenuItem::separator(),
        item("Settings…", OpenSettings, window),
        item("Install Command-Line Tools…", InstallCommandLineTools, true),
        MenuItem::separator(),
        MenuItem::os_submenu("Services", SystemMenuType::Services),
        MenuItem::separator(),
        item("Hide xxplorer", HideApplication, true),
        item("Hide Others", HideOtherApplications, true),
        item("Show All", ShowAllApplications, true),
        MenuItem::separator(),
        item("Quit xxplorer", Quit, true),
    ]);

    let compress = crate::shell::archives::compress_choices()
        .into_iter()
        .map(|(choice, label)| command(label, format!("archive-compress:{choice}"), true))
        .collect();
    let mut tags: Vec<MenuItem> = (state.tags.iter())
        .map(|tag| command(tag.clone(), format!("tag-toggle:{tag}"), true))
        .collect();
    if !tags.is_empty() {
        tags.push(MenuItem::separator());
    }
    tags.push(command("New Tag…", "tag-new", true));
    let mut file = vec![
        item("New Window", NewWindow, true),
        item("New Tab", NewTab, window),
        item("New Folder", NewFolder, here),
        item(
            "New Folder with Selection",
            NewFolderWithSelection,
            some_here,
        ),
        command("New File", "new-file", here),
        // LAB-1, an experiment: moves, renames and trash that wait for Apply.
        item("Start or Stop Draft (Experimental)", ToggleDraft, here),
        MenuItem::separator(),
        item("Open", OpenSelected, some),
        item("Open in New Tab", OpenInTab, some_here),
        command("Open in New Window", "open-new-window", folder),
        command("Open With Other…", "open-with-other", some_here),
        item("Open Terminal Here", OpenTerminalHere, here),
        MenuItem::separator(),
        item("Close Tab", CloseTab, window),
        item(
            "Reopen Closed Tab",
            ReopenClosedTab,
            front.is_some_and(|front| front.closed_tabs),
        ),
        item("Close Window", CloseWindow, window),
        item("Close All", CloseAllWindows, window),
        MenuItem::separator(),
        item("Get Info", ShowProperties, some),
        item("Rename", RenameFiles, some_here),
        submenu("Compress", compress, some_here),
        item("Extract Here", ExtractHere, archives && here),
        item("Extract To…", ExtractTo, one_archive && here),
        item("Test Archive", TestArchive, one_archive && here),
        item("Convert…", ConvertSelection, some_here),
        item("Duplicate", DuplicateFiles, some_here),
        item("Make Alias", MakeAlias, some_here),
        item("Show Original", ShowOriginal, link),
        item("Quick Look", ToggleQuickLook, some),
        item("Slideshow", Slideshow, files.is_some()),
        command("Share…", "share-files", some_here),
        MenuItem::separator(),
    ];
    if in_trash {
        file.push(command("Put Back", "restore-trash", some));
        file.push(command("Delete Immediately…", "delete-permanent", some));
    } else {
        file.push(item("Move to Trash", TrashFiles, some_here));
        file.push(item("Delete Immediately…", DeleteFiles, some_here));
    }
    file.push(item("Empty Trash…", EmptyTrash, browsing.is_some()));
    file.extend([
        item("Eject", DisconnectCurrent, here),
        MenuItem::separator(),
        submenu("Tags", tags, some_here),
    ]);

    use mkit::text_field as text;
    let edit = if typing {
        vec![
            MenuItem::os_action("Undo", text::Undo, OsAction::Undo),
            MenuItem::os_action("Redo", text::Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", text::Cut, OsAction::Cut),
            MenuItem::os_action("Copy", text::Copy, OsAction::Copy),
            MenuItem::os_action("Paste", text::Paste, OsAction::Paste),
            MenuItem::os_action("Select All", text::SelectAll, OsAction::SelectAll),
        ]
    } else {
        let copy = match selection {
            Selection::Many { .. } => "Copy Items",
            _ => "Copy",
        };
        vec![
            match &state.undo {
                Some(name) => item(
                    format!("Undo {name}").trim_end().to_owned(),
                    UndoFileOperation,
                    files.is_some(),
                ),
                None => item("Undo", UndoFileOperation, false),
            },
            match &state.redo {
                Some(name) => item(
                    format!("Redo {name}").trim_end().to_owned(),
                    RedoFileOperation,
                    files.is_some(),
                ),
                None => item("Redo", RedoFileOperation, false),
            },
            MenuItem::separator(),
            item("Cut", CutFiles, some_here),
            item(copy, CopyFiles, some_here),
            item("Paste", PasteFiles, here),
            item("Move Items Here", MoveClipboardFiles, here),
            item("Copy Path", CopyPath, some),
            command("Copy as File URL", "copy-url", some),
            MenuItem::separator(),
            item("Select All", SelectAll, browsing.is_some()),
            item("Invert Selection", InvertSelection, browsing.is_some()),
            item("Select Matching…", SelectMatching, browsing.is_some()),
            item("Deselect All", ClearSelection, some),
            MenuItem::separator(),
            item("Filter This Folder", FocusSearch, files.is_some()),
            item("Search Below This Folder", SearchBelow, files.is_some()),
        ]
    };

    let grouped = files.and_then(|files| files.grouped_by);
    let groups = std::iter::once(command("None", "group:none", true).checked(grouped.is_none()))
        .chain(GroupBy::offered().map(|by| {
            command(by.label(), format!("group:{}", by.token()), true).checked(grouped == Some(by))
        }))
        .collect();
    let sort = files.map_or_else(Vec::new, |files| {
        let mut items: Vec<MenuItem> = (files.sort.iter())
            .map(|(id, label)| {
                command(label.clone(), id.clone(), true).checked(*id == files.sorted_by)
            })
            .collect();
        items.push(MenuItem::separator());
        items.push(command("Descending", "sort:desc", true).checked(files.descending));
        items.push(
            command(
                "Folders First",
                "sort:folders-first",
                files.folders_first.is_some(),
            )
            .checked(files.folders_first == Some(true)),
        );
        items
    });
    let any = files.is_some();
    let on = |shown: bool, show: &'static str, hide: &'static str| if shown { hide } else { show };
    let view = vec![
        item("as Icons", ShowIcons, any).checked(mode(ViewMode::Icons)),
        item("as List", ShowList, any).checked(mode(ViewMode::List)),
        item("as Columns", ShowColumns, any).checked(mode(ViewMode::Columns)),
        item("as Gallery", ShowGalleryView, any).checked(mode(ViewMode::Gallery)),
        MenuItem::separator(),
        submenu("Sort By", sort, any),
        submenu(
            "Group By",
            groups,
            files.is_some_and(|files| files.can_group),
        ),
        submenu(
            "Optimise For",
            xx_core::FolderType::ALL
                .iter()
                .map(|t| command(t.label(), format!("folder-type:{}", t.token()), true))
                .collect(),
            any,
        ),
        command("Use These Settings for All Folders", "view:global", any),
        command("Apply to All Subfolders", "view:below", any),
        command("Use as Defaults", "view:as-default", any),
        MenuItem::separator(),
        item(
            on(
                front.is_some_and(|front| front.sidebar),
                "Show Sidebar",
                "Hide Sidebar",
            ),
            ToggleSidebar,
            window,
        ),
        item(
            on(
                front.is_some_and(|front| front.terminal),
                "Show Terminal",
                "Hide Terminal",
            ),
            ToggleTerminal,
            window,
        ),
        item("Folder Tree in Sidebar", ToggleFolders, window)
            .checked(front.is_some_and(|front| front.folders)),
        item(
            on(
                files.is_some_and(|files| files.inspector),
                "Show Inspector",
                "Hide Inspector",
            ),
            TogglePreview,
            browsing.is_some(),
        ),
        item(
            on(
                front.is_some_and(|front| front.split),
                "Split View",
                "Close Split View",
            ),
            ToggleSplit,
            any,
        ),
        item("Show Downloads", ShowDownloads, any),
        command(
            "Show Thumbnails",
            "view:thumbnails",
            files.is_some_and(|files| files.mode != ViewMode::Gallery),
        )
        .checked(files.is_some_and(|files| files.thumbnails)),
        item("Show Hidden Files", ToggleHidden, any)
            .checked(files.is_some_and(|files| files.hidden)),
        MenuItem::separator(),
        item("Zoom In", ZoomIn, any),
        item("Zoom Out", ZoomOut, any),
        item("Actual Size", ZoomReset, any),
        MenuItem::separator(),
        item("Reload", Reload, any),
        item("Analyze Disk Usage", AnalyzeDiskUsage, any),
        item("Show View Options", ShowViewOptions, any),
        item("More Options", ShowMoreOptions, any),
        MenuItem::separator(),
        item("Enter or Leave Full Screen", ToggleFullScreen, window),
    ];

    let folder_item =
        |(name, path): &(String, PathBuf)| item(name.clone(), GoToFolder(path.clone()), true);
    let any_up = files.is_some_and(|files| files.up);
    let mut go = vec![
        item("Back", GoBack, files.is_some_and(|files| files.back)),
        item(
            "Forward",
            GoForward,
            files.is_some_and(|files| files.forward),
        ),
        item("Enclosing Folder", GoUp, any_up),
        item("Enclosing Folder in New Window", OpenParentInWindow, any_up),
        MenuItem::separator(),
        item("Home", GoHome, any),
        item("iCloud Drive", GoCloudDrive, any),
        item("My Computer", GoComputer, any),
        item("Recents", GoRecents, any),
        command("Photo Gallery", "go-gallery", any),
    ];
    go.extend([
        item("Desktop", GoDesktop, any),
        item("Documents", GoDocuments, any),
        item("Downloads", GoDownloads, any),
        item("Applications", GoApplications, any),
        item("Utilities", GoUtilities, any),
        item(
            "Trash",
            GoToFolder(xx_desktop::places::trash_files_dir()),
            any,
        ),
    ]);
    go.push(MenuItem::separator());
    let favourites = state.favourites.iter().map(folder_item).collect();
    go.push(submenu("Favourites", favourites, true));
    let recent = named(&state.recent).iter().map(folder_item).collect();
    go.push(submenu("Recent Folders", recent, true));
    go.extend([
        MenuItem::separator(),
        item("Go to Folder…", EditLocation, any),
        item("Connect to Server…", ConnectToServer, any),
    ]);

    let several = front.is_some_and(|front| front.tabs > 1);
    let split = front.is_some_and(|front| front.split);
    let windows = vec![
        item("Minimize", MinimizeWindow, window),
        item("Zoom", ZoomWindow, window),
        MenuItem::separator(),
        item("Show Previous Tab", PreviousTab, several),
        item("Show Next Tab", NextTab, several),
        item("Move Tab Left", MoveTabLeft, several),
        item("Move Tab Right", MoveTabRight, several),
        item("Duplicate Tab", DuplicateTab, window),
        item("Move Tab to New Window", MoveTabToNewWindow, several),
        item("Merge All Windows", MergeAllWindows, window),
        MenuItem::separator(),
        item("Switch to Other Pane", FocusOtherPane, split),
        item("Keep Panes in Step", SyncPanes, any),
        item("Copy to Other Pane", CopyToOtherPane, split && some),
        item("Move to Other Pane", MoveToOtherPane, split && some_here),
    ];

    vec![
        app,
        Menu::new("File").items(file),
        Menu::new("Edit").items(edit),
        Menu::new("View").items(view),
        Menu::new("Go").items(go),
        // AppKit adds the open windows to the menu of this name, and a search field to Help.
        Menu::new("Window").items(windows),
        Menu::new("Help").items([
            item("Keyboard Shortcuts", ShowShortcuts, window),
            item("Command Palette…", OpenPalette, window),
        ]),
    ]
}

/// Folders by name, with the parent's name where two are called the same.
pub(crate) fn named(paths: &[PathBuf]) -> Vec<(String, PathBuf)> {
    let name = |path: &PathBuf| {
        path.file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned()
    };
    paths
        .iter()
        .map(|path| {
            let own = name(path);
            let twin = paths.iter().any(|p| p != path && name(p) == own);
            let label = match path.parent() {
                Some(parent) if twin => format!("{own} — {}", name(&parent.to_path_buf())),
                _ => own,
            };
            (label, path.clone())
        })
        .collect()
}

/// New Window, the favourites and the recent folders. AppKit adds the open windows and Quit.
pub fn dock(state: &State) -> Vec<MenuItem> {
    let mut items = vec![MenuItem::action("New Window", DockNewWindow)];
    let home = ("Home".to_owned(), xx_desktop::xdg::home());
    let favourites: Vec<_> = std::iter::once(home)
        .chain(state.favourites.iter().cloned())
        .take(8)
        .collect();
    let mut seen: Vec<PathBuf> = favourites.iter().map(|(_, path)| path.clone()).collect();
    let recent: Vec<_> = named(&state.recent)
        .into_iter()
        .filter(|(_, path)| {
            let new = !seen.contains(path);
            seen.push(path.clone());
            new
        })
        .take(8)
        .collect();
    for group in [favourites, recent] {
        if !group.is_empty() {
            items.push(MenuItem::separator());
            items.extend(
                (group.into_iter())
                    .map(|(name, path)| MenuItem::action(name, OpenFolderWindow(path))),
            );
        }
    }
    items
}

struct Shown {
    state: State,
    undo: Option<gpui::Task<()>>,
}
impl Global for Shown {}

/// Register the app-wide commands and show the menus. Only the Mac has a menu bar to fill.
pub fn init(cx: &mut App) {
    cx.on_action(|_: &HideApplication, cx| cx.hide());
    cx.on_action(|_: &HideOtherApplications, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAllApplications, cx| cx.unhide_other_apps());
    cx.on_action(|_: &MinimizeWindow, cx| in_front(cx, |window| window.minimize_window()));
    cx.on_action(|_: &ZoomWindow, cx| in_front(cx, |window| window.zoom_window()));
    cx.on_action(|_: &ToggleFullScreen, cx| in_front(cx, |window| window.toggle_fullscreen()));
    cx.on_action(|_: &CloseAllWindows, cx| {
        for window in cx.windows() {
            // Each may still ask about its tabs.
            let _ = window.update(cx, |_, window, cx| {
                window.dispatch_action(Box::new(CloseWindow), cx)
            });
        }
    });
    cx.on_action(|_: &Quit, cx| crate::quit::request(cx));
    #[cfg(target_os = "macos")]
    cx.on_action(|_: &InstallCommandLineTools, cx| crate::cli_tools::run(cx));
    // With no window in front (none open, or all minimised) nothing else handles these.
    cx.on_action(|_: &NewWindow, cx| open(xx_desktop::xdg::home(), cx));
    cx.on_action(|folder: &GoToFolder, cx| open(folder.0.clone(), cx));
    // From the Dock, while another app may be in front.
    cx.on_action(|_: &DockNewWindow, cx| open(xx_desktop::xdg::home(), cx));
    cx.on_action(|folder: &OpenFolderWindow, cx| open(folder.0.clone(), cx));

    cx.set_global(Shown {
        state: State::default(),
        undo: None,
    });
    show(&State::default(), cx);
    changed(cx);
    cx.observe_global::<crate::places::SharedPlaces>(changed)
        .detach();
    cx.observe_global::<crate::visits::Visits>(changed).detach();
    watch_undo(cx);
}

fn in_front(cx: &mut App, act: impl FnOnce(&mut gpui::Window)) {
    if let Some(window) = cx.active_window() {
        let _ = window.update(cx, |_, window, _| act(window));
    }
}

pub(crate) fn open(folder: PathBuf, cx: &mut App) {
    match crate::open_window(folder, cx) {
        Ok(_) => cx.activate(true),
        Err(error) => tracing::warn!("opening a window: {error}"),
    }
}

/// The window in front changed, or what it shows.
pub(crate) fn update(front: Option<Front>, cx: &mut App) {
    set(cx, |state| state.front = front);
}

pub(crate) fn window_closed(cx: &mut App) {
    if cx.windows().is_empty() {
        update(None, cx);
    }
}

/// The favourites, recent folders or tags changed.
fn changed(cx: &mut App) {
    use xx_desktop::places::PlaceTarget;
    let favourites = (crate::places::get(cx).places.iter())
        .filter(|place| !place.hidden)
        .filter_map(|place| match &place.target {
            PlaceTarget::Path(path) if *path != xx_desktop::xdg::home() => {
                Some((crate::places::label(place), path.clone()))
            }
            _ => None,
        })
        .collect();
    let recent = crate::visits::latest(10, cx);
    let tags = (crate::tags::list(cx).into_iter())
        .map(|(tag, _)| tag)
        .collect();
    set(cx, |state| {
        state.favourites = favourites;
        state.recent = recent;
        state.tags = tags;
    });
}

fn set(cx: &mut App, change: impl FnOnce(&mut State)) {
    let Some(shown) = cx.try_global::<Shown>() else {
        return;
    };
    let mut state = shown.state.clone();
    change(&mut state);
    if state != shown.state {
        show(&state, cx);
        cx.global_mut::<Shown>().state = state;
    }
}

/// A menu item's key works whatever has the focus, so Escape, Return or a plain letter there
/// would be taken from every text field. Those items run their action in the file list without
/// claiming the key, whichever keys the user has chosen.
fn without_bare_keys(menus: Vec<Menu>, cx: &App) -> Vec<Menu> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let bare = |action: &dyn Action| {
        // The one AppKit would show.
        let mut keys = keymap.bindings_for_action(action);
        keys.next()
            .and_then(|binding| binding.keystrokes().first())
            .is_some_and(|key| {
                let held = key.modifiers();
                let name = key.key();
                let function = name.len() > 1 && name.starts_with('f') && name != "function";
                !(held.platform || held.control || held.alt || function)
            })
    };
    fn walk(items: Vec<MenuItem>, bare: &dyn Fn(&dyn Action) -> bool) -> Vec<MenuItem> {
        (items.into_iter())
            .map(|item| match item {
                MenuItem::Submenu(mut menu) => {
                    menu.items = walk(menu.items, bare);
                    MenuItem::Submenu(menu)
                }
                MenuItem::Action {
                    name,
                    action,
                    checked,
                    os_action: None,
                    disabled,
                } if bare(action.as_ref()) => {
                    let short = action.name().rsplit("::").next().unwrap_or_default();
                    MenuItem::Action {
                        name,
                        action: Box::new(MenuCommand(format!("action:{short}").into())),
                        checked,
                        os_action: None,
                        disabled,
                    }
                }
                other => other,
            })
            .collect()
    }
    (menus.into_iter())
        .map(|mut menu| {
            menu.items = walk(menu.items, &bare);
            menu
        })
        .collect()
}

/// Show the keys of a changed key map.
pub(crate) fn keys_changed(cx: &mut App) {
    if let Some(shown) = cx.try_global::<Shown>() {
        let state = shown.state.clone();
        show(&state, cx);
    }
}

fn show(state: &State, cx: &mut App) {
    cx.set_menus(without_bare_keys(menus(state), cx));
    cx.set_dock_menu(dock(state));
}

/// Keep "Undo …" naming the operation it would take back. Every one of them, in whichever
/// window, ends up as a journal in one folder.
fn watch_undo(cx: &mut App) {
    let directory = crate::operations::job_directory();
    let (tx, rx) = async_channel::unbounded::<()>();
    let watcher = xx_watch::DirWatcher::new(move |_| {
        let _ = tx.send_blocking(());
    });
    let watcher = match (std::fs::create_dir_all(&directory), watcher) {
        (Ok(()), Ok(mut watcher)) => {
            watcher.set_dirs([directory.as_path()]);
            Some(watcher)
        }
        _ => {
            tracing::warn!("the Undo menu item won't name the last operation");
            return;
        }
    };
    let task = cx.spawn(async move |cx| {
        let _watcher = watcher;
        loop {
            let directory = directory.clone();
            let (last, again) = cx
                .background_spawn(async move {
                    let history = xx_ops::UndoHistory::new(directory);
                    (history.last_operation(), history.redo_operation())
                })
                .await;
            // Busy or unreadable: say just "Undo" rather than something that may be wrong.
            let named = |operation: anyhow::Result<Option<xx_ops::LastOperation>>| match operation {
                Ok(Some(last)) => Some(undo_name(&last)),
                Ok(None) => None,
                Err(_) => Some(String::new()),
            };
            let (undo, redo) = (named(last), named(again));
            cx.update(|cx| {
                set(cx, |state| {
                    state.undo = undo;
                    state.redo = redo;
                })
            });
            if rx.recv().await.is_err() {
                return;
            }
            // A running job writes to its journal all the time.
            cx.background_executor()
                .timer(std::time::Duration::from_millis(700))
                .await;
            while rx.try_recv().is_ok() {}
        }
    });
    cx.global_mut::<Shown>().undo = Some(task);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files() -> Files {
        Files {
            mode: ViewMode::List,
            selection: Selection::One {
                folder: true,
                archive: true,
                link: true,
            },
            sort: vec![
                ("sort:name".into(), "Name".into()),
                ("sort:size".into(), "Size".into()),
            ],
            sorted_by: "sort:size".into(),
            grouped_by: None,
            can_group: true,
            thumbnails: true,
            descending: true,
            folders_first: None,
            hidden: true,
            inspector: false,
            trash: false,
            back: true,
            forward: true,
            up: true,
        }
    }

    /// Everything possible at once.
    fn full() -> State {
        State {
            front: Some(Front {
                files: Some(files()),
                typing: false,
                sidebar: true,
                folders: false,
                terminal: false,
                split: true,
                tabs: 2,
                closed_tabs: true,
            }),
            undo: Some("Rename of “a”".into()),
            redo: Some("Move of “b”".into()),
            recent: vec!["/a/src".into(), "/b/src".into(), "/b/docs".into()],
            favourites: vec![("Music".into(), "/home/me/Music".into())],
            tags: vec!["Red".into()],
        }
    }

    fn with(change: impl FnOnce(&mut Front)) -> State {
        let mut state = full();
        change(state.front.as_mut().unwrap());
        state
    }

    #[derive(Debug)]
    struct Row {
        /// `File/Compress/ZIP`
        path: String,
        /// The command behind it, `None` when greyed.
        action: Option<String>,
        checked: bool,
    }

    fn rows(state: &State) -> Vec<Row> {
        fn walk(prefix: &str, items: Vec<MenuItem>, out: &mut Vec<Row>) {
            for item in items {
                match item {
                    MenuItem::Separator => {}
                    MenuItem::Submenu(menu) => {
                        walk(&format!("{prefix}/{}", menu.name), menu.items, out)
                    }
                    MenuItem::SystemMenu(menu) => out.push(Row {
                        path: format!("{prefix}/{}", menu.name),
                        action: Some("system".into()),
                        checked: false,
                    }),
                    MenuItem::Action {
                        name,
                        action,
                        checked,
                        ..
                    } => {
                        let command = match action.as_any().downcast_ref::<MenuCommand>() {
                            Some(command) => command.0.to_string(),
                            None => (action.name().rsplit("::").next().unwrap()).to_owned(),
                        };
                        out.push(Row {
                            path: format!("{prefix}/{name}"),
                            action: (command != "Unavailable").then_some(command),
                            checked,
                        })
                    }
                }
            }
        }
        let mut out = Vec::new();
        for menu in menus(state) {
            walk(&menu.name.clone(), menu.items, &mut out);
        }
        out
    }

    #[track_caller]
    fn row(state: &State, path: &str) -> Row {
        let mut rows = rows(state);
        match rows.iter().position(|row| row.path == path) {
            Some(at) => rows.swap_remove(at),
            None => panic!(
                "no {path} in {:#?}",
                rows.iter().map(|r| &r.path).collect::<Vec<_>>()
            ),
        }
    }

    #[test]
    fn every_command_is_in_a_menu() {
        use crate::about::Section;
        let have: Vec<String> = rows(&full())
            .into_iter()
            .chain(rows(&with(|front| {
                front.files.as_mut().unwrap().trash = true
            })))
            .filter_map(|row| row.action)
            .map(|action| action.trim_start_matches("action:").to_owned())
            .collect();
        let keyboard_only = [
            // Enter or Space on an item, and the pointer's own menu.
            "ShowItemMenu",
            // A click in the terminal or the files.
            "FocusTerminal",
        ];
        let missing: Vec<_> = crate::about::sections()
            .filter(|(name, section)| {
                !matches!(
                    section,
                    Section::Selection | Section::QuickLook | Section::DiskUsage
                ) && !have.iter().any(|h| h == name)
                    && !keyboard_only.contains(name)
            })
            .map(|(name, _)| name)
            .collect();
        assert!(missing.is_empty(), "not in any menu: {missing:?}");
    }

    #[test]
    fn items_that_cannot_apply_are_greyed() {
        let greyed = |state: &State, path: &str| row(state, path).action.is_none();
        let full = full();
        let idle = with(|front| front.files.as_mut().unwrap().selection = Selection::None);
        let none = State::default();
        for path in [
            "File/Open",
            "File/Get Info",
            "File/Rename",
            "File/Duplicate",
            "File/Move to Trash",
            "File/Compress",
            "File/Tags",
            "Edit/Copy",
        ] {
            assert!(greyed(&idle, path) && greyed(&none, path), "{path}");
        }
        assert!(!greyed(&full, "File/Move to Trash"));
        assert!(!greyed(&idle, "File/New Folder") && greyed(&none, "File/New Folder"));
        assert!(!greyed(&none, "File/New Window") && greyed(&none, "Go/Downloads"));
        assert!(greyed(&none, "Window/Minimize") && greyed(&none, "Edit/Undo"));

        // A disk usage tab has no files to act on, but it can be closed.
        let usage = with(|front| front.files = None);
        assert!(greyed(&usage, "File/Move to Trash") && greyed(&usage, "View/as List"));
        assert!(!greyed(&usage, "File/Close Tab"));

        let trash = with(|front| front.files.as_mut().unwrap().trash = true);
        assert!(greyed(&trash, "File/New Folder") && greyed(&trash, "File/Rename"));
        assert_eq!(
            row(&trash, "File/Put Back").action.as_deref(),
            Some("restore-trash")
        );

        let many = with(|front| {
            front.files.as_mut().unwrap().selection = Selection::Many { archives: true }
        });
        assert!(!greyed(&many, "File/Extract Here") && greyed(&many, "File/Extract To…"));
        assert!(greyed(&many, "File/Show Original"));
        assert!(!greyed(&many, "Edit/Copy Items"));
    }

    #[test]
    fn the_current_view_is_ticked() {
        let state = full();
        assert!(row(&state, "View/as List").checked && !row(&state, "View/as Icons").checked);
        assert!(row(&state, "View/Sort By/Size").checked);
        assert!(!row(&state, "View/Sort By/Name").checked);
        assert!(row(&state, "View/Sort By/Descending").checked);
        assert!(row(&state, "View/Sort By/Folders First").action.is_none());
        assert!(row(&state, "View/Show Hidden Files").checked);
        row(&state, "View/Hide Sidebar");
        row(&state, "View/Show Inspector");
        row(&state, "View/Close Split View");
    }

    #[test]
    fn typing_turns_the_edit_menu_to_text() {
        let state = with(|front| front.typing = true);
        assert_eq!(row(&state, "Edit/Copy").action.as_deref(), Some("Copy"));
        assert_eq!(row(&state, "Edit/Undo").action.as_deref(), Some("Undo"));
        assert!(row(&state, "File/Move to Trash").action.is_none());
        assert_eq!(
            row(&full(), "Edit/Copy").action.as_deref(),
            Some("CopyFiles")
        );
    }

    #[test]
    fn undo_names_what_it_takes_back() {
        let last = |kind, count, name: &str| {
            undo_name(&LastOperation {
                kind,
                count,
                name: name.into(),
            })
        };
        assert_eq!(last(OperationKind::Move, 1, "Notes"), "Move of “Notes”");
        assert_eq!(last(OperationKind::Copy, 3, "x"), "Copy of 3 Items");
        let long = last(OperationKind::Rename, 1, &"é".repeat(200));
        assert!(long.chars().count() < 60 && long.ends_with("…”"), "{long}");
        assert_eq!(
            row(&full(), "Edit/Undo Rename of “a”").action.as_deref(),
            Some("UndoFileOperation")
        );
        assert_eq!(
            row(&full(), "Edit/Redo Move of “b”").action.as_deref(),
            Some("RedoFileOperation")
        );
        // The last operation couldn't be read: Undo still works, unnamed.
        let mut state = full();
        state.undo = Some(String::new());
        assert!(row(&state, "Edit/Undo").action.is_some());
    }

    #[test]
    fn the_dock_lists_folders_once_and_tells_twins_apart() {
        let mut state = full();
        state.recent.push("/home/me/Music".into());
        let names: Vec<String> = dock(&state)
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::Action { name, action, .. } => {
                    assert!(
                        ["xxplorer::DockNewWindow", "xxplorer::OpenFolderWindow"]
                            .contains(&action.name())
                    );
                    Some(name.to_string())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            names,
            ["New Window", "Home", "Music", "src — a", "src — b", "docs"]
        );
    }

    /// A menu item's key works whatever has the focus, so one without ⌘, ⌃ or ⌥ would be taken
    /// from text fields.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn no_menu_item_claims_a_bare_key(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            crate::keymap::apply(xx_core::keymap::Keymap::load("/nonexistent".into()), cx);
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            let mut taken: Vec<(String, String)> = Vec::new();
            for menu in without_bare_keys(menus(&full()), cx) {
                for item in menu.items {
                    let MenuItem::Action { name, action, .. } = item else {
                        continue;
                    };
                    let Some(binding) = keymap.bindings_for_action(action.as_ref()).next() else {
                        continue;
                    };
                    let [key] = binding.keystrokes() else {
                        continue;
                    };
                    let held = key.modifiers();
                    let text = key.inner().unparse();
                    let function = text.trim_start_matches("shift-").starts_with('f')
                        && text.trim_start_matches("shift-").len() > 1;
                    assert!(
                        held.platform || held.control || held.alt || function,
                        "{name} claims {text}"
                    );
                    if let Some((_, other)) = taken.iter().find(|(k, _)| *k == text) {
                        panic!("{name} and {other} both show {text}");
                    }
                    taken.push((text, name.to_string()));
                }
            }
        });
    }
}
