//! Archive tabs and task ownership. The foreground never opens, scans or sorts an archive.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    create_ui::CreateDialog,
    extract_ui::ExtractDialog,
    job_ui::Jobs,
    member_ui::Members,
    password_input::{PasswordInput, Submit as SubmitPassword},
};
use gpui::{
    App, ClipboardItem, Context, Entity, FocusHandle, Focusable, PathPromptOptions, Pixels,
    ScrollStrategy, Subscription, Task, UniformListScrollHandle, Window, prelude::*,
};
use mkit::text_field::{InputChanged, TextField};
use xt_core::{
    browse::{ArchiveSession, Column, EntryRow, Folder, NodeId, Query, Sort, View},
    engine::cancel::{self, CancelToken},
    engine::questions::Secret,
    fmt,
    messages::UserMessage,
    state::{
        ArchiveViews, ExtractPreferences, Favorites, Recent, SavedState, Settings, TempLimits,
        ViewMode,
    },
    stream::{CompressedStream, OpenedSource},
};

gpui::actions!(
    archive,
    [
        OpenArchive,
        CloseTab,
        NextTab,
        PreviousTab,
        Back,
        Forward,
        ParentFolder,
        Find,
        FindAll,
        ClearFind,
        Refresh,
        CopyPath,
        CopyArchiveMembers,
        SelectAll,
        SelectNone,
        InvertSelection,
        RowUp,
        RowDown,
        RowLeft,
        RowRight,
        RowFirst,
        RowLast,
        RowPageUp,
        RowPageDown,
        ActivateRow,
        ShowEntryActions,
        RenameArchiveMember,
        DeleteArchiveMembers,
        PreviousColumn,
        NextColumn,
        SortColumn,
        NarrowColumn,
        WidenColumn,
        ShowColumns,
        ViewMember,
        TreeUp,
        TreeDown,
        TreeFirst,
        TreeLast,
        TreeLeft,
        TreeRight,
        ActivateTree,
        ToggleFolderPane,
        ToggleDetails,
        Details,
        ListMode,
        ThumbnailMode,
        ArchiveInfo,
        TestArchive,
        AddArchive,
        ExtractTo,
        ExtractSelected,
        ExtractHere,
        MenuFile,
        MenuEdit,
        MenuView,
        MenuCommands,
        MenuFavorites,
        MenuTools,
        MenuHelp,
        MenuSettings,
        KeyboardShortcuts,
        DismissMenu,
        MenuPrevious,
        MenuNext,
        MenuFirst,
        MenuLast,
        MenuLeft,
        MenuRight,
        MenuActivate,
        Quit,
    ]
);

pub(crate) fn bind_keys(cx: &mut App) {
    use gpui::KeyBinding;
    let global = Some("ArchiveBrowser");
    let list = Some("ArchiveRows");
    let header = Some("ArchiveColumnHeader");
    let tree = Some("ArchiveTree");
    let search = Some("ArchiveSearch");
    let menu = Some("ArchiveMenu");
    cx.bind_keys(mkit::text_field::default_key_bindings());
    cx.bind_keys(mkit::dropdown_menu::default_key_bindings());
    #[cfg(windows)]
    cx.bind_keys([KeyBinding::new("ctrl-c", CopyArchiveMembers, list)]);
    cx.bind_keys([
        KeyBinding::new("ctrl-o", OpenArchive, global),
        KeyBinding::new("ctrl-n", AddArchive, global),
        KeyBinding::new("ctrl-w", CloseTab, global),
        KeyBinding::new("ctrl-tab", NextTab, global),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, global),
        KeyBinding::new("ctrl-pagedown", NextTab, global),
        KeyBinding::new("ctrl-pageup", PreviousTab, global),
        KeyBinding::new("alt-left", Back, global),
        KeyBinding::new("alt-right", Forward, global),
        KeyBinding::new("alt-up", ParentFolder, global),
        KeyBinding::new("backspace", ParentFolder, list),
        KeyBinding::new("f2", RenameArchiveMember, list),
        KeyBinding::new("delete", DeleteArchiveMembers, list),
        KeyBinding::new("ctrl-f", Find, global),
        KeyBinding::new("f5", Refresh, global),
        KeyBinding::new("ctrl-shift-c", CopyPath, global),
        KeyBinding::new("f9", ToggleFolderPane, global),
        KeyBinding::new("f11", ToggleDetails, global),
        KeyBinding::new("ctrl-1", Details, global),
        KeyBinding::new("ctrl-2", ListMode, global),
        KeyBinding::new("ctrl-3", ThumbnailMode, global),
        KeyBinding::new("alt-enter", ArchiveInfo, global),
        KeyBinding::new("alt-t", TestArchive, global),
        KeyBinding::new("alt-a", AddArchive, global),
        KeyBinding::new("alt-e", ExtractTo, global),
        KeyBinding::new("alt-w", ExtractHere, global),
        KeyBinding::new("alt-f", MenuFile, global),
        KeyBinding::new("alt-d", MenuEdit, global),
        KeyBinding::new("alt-v", MenuView, global),
        KeyBinding::new("alt-c", MenuCommands, global),
        KeyBinding::new("alt-r", MenuFavorites, global),
        KeyBinding::new("alt-l", MenuTools, global),
        KeyBinding::new("alt-h", MenuHelp, global),
        KeyBinding::new("ctrl-,", MenuSettings, global),
        KeyBinding::new("f1", KeyboardShortcuts, global),
        KeyBinding::new("escape", DismissMenu, menu),
        KeyBinding::new("tab", DismissMenu, menu),
        KeyBinding::new("shift-tab", DismissMenu, menu),
        KeyBinding::new("up", MenuPrevious, menu),
        KeyBinding::new("down", MenuNext, menu),
        KeyBinding::new("home", MenuFirst, menu),
        KeyBinding::new("end", MenuLast, menu),
        KeyBinding::new("left", MenuLeft, menu),
        KeyBinding::new("right", MenuRight, menu),
        KeyBinding::new("enter", MenuActivate, menu),
        KeyBinding::new("space", MenuActivate, menu),
        KeyBinding::new("ctrl-q", Quit, global),
        KeyBinding::new("enter", FindAll, search),
        KeyBinding::new("escape", ClearFind, search),
        KeyBinding::new("ctrl-a", SelectAll, list),
        KeyBinding::new("escape", SelectNone, list),
        KeyBinding::new("up", RowUp, list),
        KeyBinding::new("down", RowDown, list),
        KeyBinding::new("left", RowLeft, list),
        KeyBinding::new("right", RowRight, list),
        KeyBinding::new("home", RowFirst, list),
        KeyBinding::new("end", RowLast, list),
        KeyBinding::new("pageup", RowPageUp, list),
        KeyBinding::new("pagedown", RowPageDown, list),
        KeyBinding::new("shift-up", RowUp, list),
        KeyBinding::new("shift-down", RowDown, list),
        KeyBinding::new("shift-left", RowLeft, list),
        KeyBinding::new("shift-right", RowRight, list),
        KeyBinding::new("shift-home", RowFirst, list),
        KeyBinding::new("shift-end", RowLast, list),
        KeyBinding::new("shift-pageup", RowPageUp, list),
        KeyBinding::new("shift-pagedown", RowPageDown, list),
        KeyBinding::new("ctrl-up", RowUp, list),
        KeyBinding::new("ctrl-down", RowDown, list),
        KeyBinding::new("ctrl-left", RowLeft, list),
        KeyBinding::new("ctrl-right", RowRight, list),
        KeyBinding::new("enter", ActivateRow, list),
        KeyBinding::new("shift-f10", ShowEntryActions, list),
        KeyBinding::new("menu", ShowEntryActions, list),
        KeyBinding::new("left", PreviousColumn, header),
        KeyBinding::new("right", NextColumn, header),
        KeyBinding::new("enter", SortColumn, header),
        KeyBinding::new("space", SortColumn, header),
        KeyBinding::new("shift-left", NarrowColumn, header),
        KeyBinding::new("shift-right", WidenColumn, header),
        KeyBinding::new("shift-f10", ShowColumns, header),
        KeyBinding::new("menu", ShowColumns, header),
        KeyBinding::new("f3", ViewMember, global),
        KeyBinding::new("up", TreeUp, tree),
        KeyBinding::new("down", TreeDown, tree),
        KeyBinding::new("home", TreeFirst, tree),
        KeyBinding::new("end", TreeLast, tree),
        KeyBinding::new("left", TreeLeft, tree),
        KeyBinding::new("right", TreeRight, tree),
        KeyBinding::new("enter", ActivateTree, tree),
    ]);
    // The Mac's own keys, beside the ones the menus name.
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-o", OpenArchive, global),
        KeyBinding::new("cmd-n", AddArchive, global),
        KeyBinding::new("cmd-w", CloseTab, global),
        KeyBinding::new("cmd-f", Find, global),
        KeyBinding::new("cmd-shift-c", CopyPath, global),
        KeyBinding::new("cmd-1", Details, global),
        KeyBinding::new("cmd-2", ListMode, global),
        KeyBinding::new("cmd-3", ThumbnailMode, global),
        KeyBinding::new("cmd-i", ArchiveInfo, global),
        KeyBinding::new("cmd-,", MenuSettings, global),
        KeyBinding::new("cmd-a", SelectAll, list),
        KeyBinding::new("cmd-up", ParentFolder, list),
        KeyBinding::new("cmd-q", Quit, None),
    ]);
}

pub(crate) struct Browser {
    pub(crate) focus: FocusHandle,
    pub(crate) list_focus: FocusHandle,
    pub(crate) tree_focus: FocusHandle,
    pub(crate) search: Entity<TextField>,
    _search_sub: Subscription,
    pub(crate) tabs: Vec<Tab>,
    pub(crate) tab_scroll: gpui::ScrollHandle,
    pub(crate) reveal_unlaid_tab: bool,
    pub(crate) active: Option<u64>,
    next_id: u64,
    pub(crate) folder_width: f32,
    pub(crate) details_width: f32,
    pub(crate) show_folders: bool,
    pub(crate) show_details: bool,
    pub(crate) col_widths: [f32; 9],
    pub(crate) col_hidden: [bool; 9],
    pub(crate) column_focus: FocusHandle,
    pub(crate) column_cursor: usize,
    pub(crate) column_scroll: gpui::ScrollHandle,
    _column_focus_subscriptions: [Subscription; 2],
    pub(crate) location_width: gpui::Pixels,
    pub(crate) menu_focus: FocusHandle,
    pub(crate) menu_return: Option<gpui::WeakFocusHandle>,
    pub(crate) menu: Option<Menu>,
    pub(crate) menu_row: Option<usize>,
    pub(crate) menu_scroll: gpui::ScrollHandle,
    pub(crate) menu_point: Option<gpui::Point<gpui::Pixels>>,
    pub(crate) dropdown: Option<ColumnMenu>,
    pub(crate) notice: Option<String>,
    pub(crate) recent: Recent,
    pub(crate) favorites: Favorites,
    pub(crate) reopen: bool,
    pub(crate) default_view: ViewMode,
    pub(crate) archive_views: ArchiveViews,
    pub(crate) thumbnails: crate::thumbnail::Thumbnails,
    pub(crate) state_writer: Option<std::sync::mpsc::Sender<SavedState>>,
    pub(crate) save_task: Option<Task<()>>,
    pub(crate) managing_favorites: bool,
    pub(crate) create_dialog: Option<CreateDialog>,
    pub(crate) edit_dialog: Option<crate::edit_ui::EditDialog>,
    #[cfg(test)]
    pub(crate) test_profiles: Option<PathBuf>,
    pub(crate) convert_dialog: Option<crate::convert_ui::ConvertDialog>,
    pub(crate) info_dialog: Option<crate::info_ui::InfoDialog>,
    pub(crate) extract_dialog: Option<ExtractDialog>,
    pub(crate) extract_preferences: ExtractPreferences,
    pub(crate) settings_dialog: Option<Settings>,
    #[cfg(windows)]
    pub(crate) explorer_settings: Option<crate::settings_ui::ExplorerSettings>,
    #[cfg(windows)]
    pub(crate) explorer_setup: crate::settings_ui::ExplorerSetup,
    pub(crate) temp_limits: TempLimits,
    pub(crate) use_keyring: bool,
    pub(crate) extract_preparation: Option<crate::extract_ui::ExtractPreparation>,
    pub(crate) jobs: Jobs,
    pub(crate) desktop_flow: Option<crate::desktop_flow::DesktopFlow>,
    #[cfg(windows)]
    pub(crate) checksum_dialog: Option<crate::checksum_ui::ChecksumDialog>,
    pub(crate) overlay: Entity<super::browser_view::BrowserOverlay>,
    pub(crate) members: Members,
    pub(crate) member_drag: crate::member_drag_ui::MemberDrag,
    pub(crate) modal_focus: FocusHandle,
    pub(crate) modal_return: Option<gpui::WeakFocusHandle>,
}

pub(crate) struct ColumnMenu {
    pub(crate) view: Entity<mkit::dropdown_menu::DropdownMenu>,
    pub(crate) focus_pending: bool,
    pub(crate) _subscriptions: [Subscription; 2],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Menu {
    File,
    Edit,
    View,
    Commands,
    Favorites,
    Tools,
    Help,
    Shortcuts,
    About,
    Ancestors(usize),
    Recent,
    Entry,
    Sort,
}

pub(crate) struct Tab {
    pub(crate) id: u64,
    pub(crate) path: PathBuf,
    pub(crate) state: TabState,
    pub(crate) nested: Option<NestedArchive>,
    editing: bool,
    pub(crate) mode: ViewMode,
    pub(crate) archive_revision: u64,
    pub(crate) visual_columns: usize,
    mode_anchor: Option<usize>,
    pub(crate) test_job: Option<xt_core::engine::job::JobId>,
    pub(crate) test_report: Option<Arc<xt_core::integrity::TestReport>>,
    archive_work: CancelToken,
    task: Option<Task<()>>,
    view_task: Option<ViewTask>,
    pub(crate) view_epoch: u64,
    pub(crate) view: Arc<View>,
    pub(crate) dir: NodeId,
    history: Vec<NodeId>,
    pub(crate) history_pos: usize,
    pub(crate) sort: Sort,
    pub(crate) query: Query,
    pub(crate) scroll: UniformListScrollHandle,
    pub(crate) selection: Selection,
    pub(crate) expanded: HashSet<NodeId>,
    pub(crate) folders: HashMap<NodeId, Vec<Folder>>,
    pub(crate) tree_cursor: Option<NodeId>,
    pub(crate) tree_scroll: UniformListScrollHandle,
    typeahead: String,
    typed_at: Option<Instant>,
}

#[derive(Clone)]
pub(crate) struct NestedArchive {
    pub(crate) depth: u32,
    pub(crate) destination: PathBuf,
}

pub(crate) enum TabState {
    Loading,
    Failed(UserMessage),
    Locked(LockedArchive),
    Ready(Arc<ArchiveSession>),
    Stream(CompressedStream),
}

pub(crate) struct LockedArchive {
    pub(crate) remember: bool,
    pub(crate) message: UserMessage,
    pub(crate) field: Entity<PasswordInput>,
    _subscription: Subscription,
}

impl Drop for Tab {
    fn drop(&mut self) {
        self.archive_work.cancel();
    }
}

struct ViewTask {
    token: CancelToken,
    _task: Task<()>,
}

impl Drop for ViewTask {
    fn drop(&mut self) {
        self.token.cancel();
    }
}

impl Tab {
    fn new(id: u64, path: PathBuf) -> Self {
        Self {
            id,
            path,
            state: TabState::Loading,
            nested: None,
            editing: false,
            mode: ViewMode::Details,
            archive_revision: 0,
            visual_columns: 1,
            mode_anchor: None,
            test_job: None,
            test_report: None,
            archive_work: CancelToken::new(),
            task: None,
            view_task: None,
            view_epoch: 0,
            view: Arc::default(),
            dir: NodeId(0),
            history: Vec::new(),
            history_pos: 0,
            sort: Sort::default(),
            query: Query::All,
            scroll: UniformListScrollHandle::new(),
            selection: Selection::default(),
            expanded: HashSet::new(),
            folders: HashMap::new(),
            tree_cursor: None,
            tree_scroll: UniformListScrollHandle::new(),
            typeahead: String::new(),
            typed_at: None,
        }
    }

    pub(crate) fn session(&self) -> Option<&Arc<ArchiveSession>> {
        if let TabState::Ready(session) = &self.state {
            Some(session)
        } else {
            None
        }
    }

    pub(crate) fn stream(&self) -> Option<&CompressedStream> {
        if let TabState::Stream(stream) = &self.state {
            Some(stream)
        } else {
            None
        }
    }

    pub(crate) fn measured_line_height(&self) -> Option<Pixels> {
        let lines = self.view.rows.len().div_ceil(self.visual_columns);
        let size = self.scroll.0.borrow().last_item_size?;
        // UniformList stores the viewport in item and the total row height in contents.
        (lines > 0 && size.contents.height > gpui::px(0.))
            .then(|| size.contents.height / lines as f32)
    }

    fn position_anchor(&self) -> usize {
        self.current()
            .and_then(|row| self.view.positions.get(&row.id).copied())
            .unwrap_or_else(|| {
                self.measured_line_height().map_or(0, |height| {
                    let offset = self.scroll.0.borrow().base_handle.offset().y;
                    let first = (-offset / height) as usize;
                    first.saturating_mul(self.visual_columns)
                })
            })
            .min(self.view.rows.len().saturating_sub(1))
    }

    fn change_mode(&mut self, mode: ViewMode) {
        self.mode_anchor = Some(self.position_anchor());
        self.mode = mode;
        self.scroll = UniformListScrollHandle::new();
    }

    pub(crate) fn set_columns(&mut self, columns: usize) {
        if self.visual_columns != columns || self.mode_anchor.is_some() {
            let anchor = self
                .mode_anchor
                .take()
                .unwrap_or_else(|| self.position_anchor());
            self.visual_columns = columns;
            self.scroll
                .scroll_to_item_strict(anchor / columns, ScrollStrategy::Top);
        }
    }

    pub(crate) fn cursor_page(&self) -> isize {
        let lines = self.measured_line_height().map_or(1, |height| {
            let viewport = self.scroll.0.borrow().base_handle.bounds();
            ((viewport.size.height / height) as usize).max(1)
        });
        lines.saturating_mul(self.visual_columns) as isize
    }

    pub(crate) fn name(&self) -> String {
        fmt::label(
            &self
                .path
                .file_name()
                .unwrap_or(self.path.as_os_str())
                .to_string_lossy(),
        )
    }

    pub(crate) fn has_history(&self, forward: bool) -> bool {
        if forward {
            self.history_pos + 1 < self.history.len()
        } else {
            self.history_pos > 0
        }
    }

    pub(crate) fn query_text(&self) -> &str {
        match &self.query {
            Query::All => "",
            Query::Folder(text) | Query::Archive(text) => text,
        }
    }

    pub(crate) fn current(&self) -> Option<&EntryRow> {
        self.selection
            .cursor
            .and_then(|id| self.view.positions.get(&id))
            .and_then(|i| self.view.rows.get(*i))
    }

    pub(crate) fn tree_rows(&self) -> Vec<(usize, &Folder)> {
        let mut rows = Vec::new();
        let Some(session) = self.session() else {
            return rows;
        };
        let mut stack = Vec::new();
        if self.expanded.contains(&session.root())
            && let Some(children) = self.folders.get(&session.root())
        {
            stack.extend(children.iter().rev().map(|node| (1, node)));
        }
        while let Some((depth, node)) = stack.pop() {
            rows.push((depth, node));
            if self.expanded.contains(&node.id)
                && let Some(children) = self.folders.get(&node.id)
            {
                stack.extend(children.iter().rev().map(|child| (depth + 1, child)));
            }
        }
        rows
    }
}

#[derive(Clone, Default)]
pub(crate) struct Selection {
    ids: HashSet<NodeId>,
    all: bool,
    pub(crate) cursor: Option<NodeId>,
    anchor: Option<NodeId>,
    pub(crate) count: usize,
    pub(crate) size: u64,
}

impl Selection {
    pub(crate) fn contains(&self, id: NodeId) -> bool {
        self.all != self.ids.contains(&id)
    }

    pub(crate) fn drag_ids(&self, view: &View, origin: NodeId) -> HashSet<NodeId> {
        if !self.contains(origin) {
            return HashSet::from([origin]);
        }
        if self.all {
            view.rows
                .iter()
                .filter_map(|row| self.contains(row.id).then_some(row.id))
                .collect()
        } else {
            self.ids.clone()
        }
    }

    fn select(&mut self, view: &View, id: NodeId, extend: bool, toggle: bool) {
        let Some(&index) = view.positions.get(&id) else {
            return;
        };
        if extend && let Some(&anchor) = self.anchor.and_then(|id| view.positions.get(&id)) {
            if !toggle {
                self.ids.clear();
                self.all = false;
            }
            for row in &view.rows[anchor.min(index)..=anchor.max(index)] {
                if self.all {
                    self.ids.remove(&row.id);
                } else {
                    self.ids.insert(row.id);
                }
            }
            self.cursor = Some(id);
            self.recount(view);
            return;
        }
        if toggle {
            let was_selected = self.contains(id);
            if !self.ids.remove(&id) {
                self.ids.insert(id);
            }
            if was_selected {
                self.count = self.count.saturating_sub(1);
                self.size = self.size.saturating_sub(view.rows[index].size);
            } else {
                self.count += 1;
                self.size = self.size.saturating_add(view.rows[index].size);
            }
        } else {
            self.ids.clear();
            self.all = false;
            self.ids.insert(id);
            self.count = 1;
            self.size = view.rows[index].size;
        }
        self.cursor = Some(id);
        self.anchor = Some(id);
    }

    fn recount(&mut self, view: &View) {
        self.ids.retain(|id| view.positions.contains_key(id));
        let listed = self
            .ids
            .iter()
            .filter_map(|id| view.positions.get(id))
            .fold(0_u64, |sum, &i| sum.saturating_add(view.rows[i].size));
        if self.all {
            self.count = view.rows.len().saturating_sub(self.ids.len());
            self.size = view.size.saturating_sub(listed);
        } else {
            self.count = self.ids.len();
            self.size = listed;
        }
        self.cursor = self.cursor.filter(|id| view.positions.contains_key(id));
        self.anchor = self.anchor.filter(|id| view.positions.contains_key(id));
    }
}

impl Browser {
    pub(crate) fn new(args: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut browser = Self::new_without_session(window, cx);
        browser.restore_state(args, cx);
        browser
    }

    pub(crate) fn new_without_session(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, app| {
            weak.update(app, |browser, cx| browser.can_close(window, cx))
                .unwrap_or(true)
        });
        let search = cx.new(|cx| {
            TextField::new(cx)
                .with_leading_inset(17.)
                .with_label("Find in archive")
                .with_placeholder("Find in archive")
        });
        let search_sub = cx.subscribe(&search, |this: &mut Self, _, event: &InputChanged, cx| {
            this.search_query(event.0.clone(), false, cx);
        });
        let column_focus = cx.focus_handle().tab_stop(true);
        let column_focus_subscriptions = [
            cx.on_focus(&column_focus, window, |this, window, cx| {
                if window.last_input_was_keyboard() {
                    this.reveal_column(this.focused_column());
                }
                cx.notify();
            }),
            cx.on_blur(&column_focus, window, |_, _, cx| cx.notify()),
        ];
        let browser_handle = cx.weak_entity();
        Self {
            focus,
            list_focus: cx.focus_handle().tab_stop(true),
            tree_focus: cx.focus_handle().tab_stop(true),
            search,
            _search_sub: search_sub,
            tabs: Vec::new(),
            tab_scroll: gpui::ScrollHandle::new(),
            reveal_unlaid_tab: false,
            active: None,
            next_id: 0,
            folder_width: 220.,
            details_width: 280.,
            show_folders: true,
            show_details: true,
            col_widths: [18., 200., 84., 84., 52., 126., 36., 78., 92.],
            col_hidden: [false; 9],
            column_focus,
            column_cursor: Column::ALL
                .iter()
                .position(|col| *col == Column::Name)
                .unwrap(),
            column_scroll: gpui::ScrollHandle::new(),
            _column_focus_subscriptions: column_focus_subscriptions,
            location_width: gpui::px(0.),
            menu_focus: cx.focus_handle(),
            menu_return: None,
            menu: None,
            menu_row: None,
            menu_scroll: gpui::ScrollHandle::new(),
            menu_point: None,
            dropdown: None,
            notice: None,
            recent: Recent::default(),
            favorites: Favorites::default(),
            reopen: false,
            default_view: ViewMode::Details,
            archive_views: ArchiveViews::default(),
            thumbnails: crate::thumbnail::Thumbnails::default(),
            state_writer: None,
            save_task: None,
            managing_favorites: false,
            create_dialog: None,
            edit_dialog: None,
            #[cfg(test)]
            test_profiles: None,
            convert_dialog: None,
            info_dialog: None,
            extract_dialog: None,
            extract_preferences: ExtractPreferences::default(),
            settings_dialog: None,
            #[cfg(windows)]
            explorer_settings: None,
            #[cfg(windows)]
            explorer_setup: crate::settings_ui::ExplorerSetup::default(),
            temp_limits: TempLimits::default(),
            use_keyring: xt_core::state::Settings::default().use_keyring,
            extract_preparation: None,
            jobs: Jobs::default(),
            desktop_flow: None,
            #[cfg(windows)]
            checksum_dialog: None,
            overlay: cx.new(|_| super::browser_view::BrowserOverlay(browser_handle)),
            members: Members::new(cx),
            member_drag: crate::member_drag_ui::MemberDrag::default(),
            modal_focus: cx.focus_handle(),
            modal_return: None,
        }
    }

    pub(crate) fn tab(&self) -> Option<&Tab> {
        self.tabs.iter().find(|tab| Some(tab.id) == self.active)
    }

    pub(crate) fn tab_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| Some(tab.id) == self.active)
    }

    pub(crate) fn set_active(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.tabs.iter().any(|tab| tab.id == id) {
            if self.active != Some(id) {
                self.thumbnails.clear_demand();
            }
            self.active = Some(id);
            if let Some(position) = self.tabs.iter().position(|tab| tab.id == id) {
                if self.tab_scroll.bounds().size.width == gpui::px(0.) {
                    self.reveal_unlaid_tab = true;
                } else {
                    self.tab_scroll.scroll_to_item(position);
                }
            }
            self.notice = None;
            self.sync_search(cx);
            if let Some((path, size)) = self
                .tab()
                .and_then(|tab| Some((tab.path.clone(), tab.session()?.info.archive_size)))
            {
                self.recent.touch(path, size);
                self.write_state();
            }
            self.finish_initial_view(cx);
            cx.notify();
        }
    }

    fn sync_search(&self, cx: &mut Context<Self>) {
        let text = self.tab().map_or("", Tab::query_text).to_owned();
        self.search
            .update(cx, |field, cx| field.set_value(text, cx));
    }

    pub(crate) fn move_tab(&mut self, id: u64, before: u64, cx: &mut Context<Self>) {
        if id == before {
            return;
        }
        let a = self.tabs.iter().position(|tab| tab.id == id);
        let b = self.tabs.iter().position(|tab| tab.id == before);
        if let (Some(a), Some(b)) = (a, b) {
            let tab = self.tabs.remove(a);
            self.tabs.insert(b, tab);
            self.write_state();
            cx.notify();
        }
    }

    pub(crate) fn close(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(i) = self.tabs.iter().position(|tab| tab.id == id) {
            self.tabs.remove(i);
            if self.active == Some(id) {
                self.thumbnails.clear_demand();
                self.active = self
                    .tabs
                    .get(i.min(self.tabs.len().saturating_sub(1)))
                    .map(|tab| tab.id);
                self.notice = None;
                self.sync_search(cx);
            }
            self.write_state();
            cx.notify();
        }
    }

    pub(crate) fn cycle(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(pos) = self.tabs.iter().position(|tab| Some(tab.id) == self.active) {
            let len = self.tabs.len();
            let next = if forward {
                (pos + 1) % len
            } else {
                (pos + len - 1) % len
            };
            self.set_active(self.tabs[next].id, cx);
        }
    }

    pub(crate) fn choose_archive(&mut self, cx: &mut Context<Self>) {
        self.choose_archive_at(None, cx);
    }

    pub(crate) fn choose_archive_at(&mut self, folder: Option<PathBuf>, cx: &mut Context<Self>) {
        self.menu = None;
        cx.spawn(async move |this, cx| {
            #[cfg(all(target_os = "linux", not(test)))]
            let native = crate::chooser::open_at(folder).await;
            #[cfg(all(windows, not(test)))]
            let native = crate::chooser::open_at(folder.as_deref());
            #[cfg(all(any(target_os = "linux", windows), not(test)))]
            let chosen = native
                .inspect_err(
                    |error| tracing::debug!(%error, "filtered archive chooser unavailable"),
                )
                .ok();
            #[cfg(any(not(any(target_os = "linux", windows)), test))]
            let chosen = {
                let _ = folder;
                None
            };
            let chosen = match chosen {
                Some(paths) => Some(paths),
                None if cfg!(all(windows, not(test))) => None,
                None => {
                    let pick = cx.update(|cx| {
                        cx.prompt_for_paths(PathPromptOptions {
                            files: true,
                            directories: false,
                            multiple: true,
                            prompt: Some("Open archive".into()),
                        })
                    });
                    match pick.await {
                        Ok(Ok(Some(paths))) => Some(paths),
                        Ok(Ok(None)) => Some(Vec::new()),
                        _ => None,
                    }
                }
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(paths) = chosen {
                    this.open_paths(paths, cx);
                } else {
                    this.notice = Some("Could not open the system file chooser.".into());
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn open_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        use xt_core::engine::browse::volumes::{group_selection, whole_name};

        if paths.len() < 2 || paths.iter().all(|path| whole_name(path).is_none()) {
            for path in paths {
                self.open(path, cx);
            }
            return;
        }
        cx.spawn(async move |this, cx| {
            let grouped = cx
                .background_spawn(async move { group_selection(paths) })
                .await;
            let _ = this.update(cx, |this, cx| match grouped {
                Ok(paths) => {
                    for path in paths {
                        this.open(path, cx);
                    }
                }
                Err(error) => {
                    this.notice = Some(error.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(id) = self
            .tabs
            .iter()
            .find(|tab| tab.path == path)
            .map(|tab| tab.id)
        {
            self.set_active(id, cx);
            return;
        }
        self.add_archive_tab(path, None, cx);
    }

    pub(crate) fn add_archive_tab(
        &mut self,
        path: PathBuf,
        nested: Option<NestedArchive>,
        cx: &mut Context<Self>,
    ) {
        self.next_id += 1;
        let id = self.next_id;
        let mut tab = Tab::new(id, path);
        tab.nested = nested;
        self.tabs.push(tab);
        self.set_active(id, cx);
        self.spawn_open(id, None, cx);
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.active {
            self.spawn_open(id, None, cx);
        }
    }

    pub(crate) fn release_index_for_edit(
        &mut self,
        id: u64,
        revision: u64,
        cx: &Context<Self>,
    ) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|tab| {
            tab.id == id && tab.archive_revision == revision && tab.session().is_some()
        }) else {
            return false;
        };
        if let Some(session) = tab.session() {
            self.member_drag.release_index(session, cx);
        }
        tab.editing = true;
        tab.archive_work.cancel();
        tab.task = None;
        tab.view_task = None;
        tab.state = TabState::Loading;
        self.thumbnails.clear_demand();
        true
    }

    pub(crate) fn reload_edited_archive(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        if let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|tab| tab.editing && tab.path == path)
        {
            tab.editing = false;
            let id = tab.id;
            self.spawn_open(id, None, cx);
        }
    }

    pub(crate) fn unlock_archive(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(locked) = self
            .tab()
            .filter(|tab| tab.id == id)
            .and_then(|tab| match &tab.state {
                TabState::Locked(locked) => Some(locked),
                _ => None,
            })
        else {
            return;
        };
        let field = locked.field.clone();
        if !field.read(cx).is_empty() {
            let password = field.update(cx, |field, cx| field.take(cx));
            self.spawn_open(id, Some((password, locked.remember)), cx);
        }
    }

    fn spawn_open(&mut self, id: u64, unlock: Option<(Secret, bool)>, cx: &mut Context<Self>) {
        if self.active == Some(id) {
            self.thumbnails.clear_demand();
        }
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id && !t.editing) else {
            return;
        };
        let path = tab.path.clone();
        let temporary = tab.nested.is_some();
        let keyring = cfg!(windows) && !cfg!(test) && self.use_keyring && !temporary;
        tab.archive_work.cancel();
        let token = CancelToken::new();
        tab.archive_work = token.clone();
        tab.state = TabState::Loading;
        tab.archive_revision += 1;
        tab.test_job = None;
        tab.test_report = None;
        tab.view_task = None;
        tab.view_epoch += 1;
        tab.query = Query::All;
        tab.view = Arc::default();
        tab.selection = Selection::default();
        tab.history.clear();
        tab.history_pos = 0;
        tab.task = Some(cx.spawn(async move |this, cx| {
            let (result, saved) = cx
                .background_spawn(async move {
                    let path = std::path::absolute(&path).unwrap_or(path);
                    let open = |password| {
                        cancel::scope(&token, || {
                            let open = || -> xt_core::engine::Result<_> {
                                cancel::check()?;
                                let archive_path =
                                    path.canonicalize().unwrap_or_else(|_| path.clone());
                                let source = match password {
                                    password if temporary => OpenedSource::Archive(
                                        ArchiveSession::open_temporary(&archive_path, password)?,
                                    ),
                                    Some(password) => {
                                        OpenedSource::Archive(ArchiveSession::open_with_password(
                                            &archive_path,
                                            password,
                                        )?)
                                    }
                                    None => {
                                        OpenedSource::open_with_archive_path(&path, &archive_path)?
                                    }
                                };
                                if let OpenedSource::Archive(session) = &source {
                                    let view = session.view(
                                        session.root(),
                                        &Query::All,
                                        Sort::default(),
                                    )?;
                                    Ok((archive_path, source, view))
                                } else {
                                    Ok((path.clone(), source, Arc::default()))
                                }
                            };
                            open().map_err(|error| UserMessage::for_error(&path, &error))
                        })
                    };
                    let (password, remember) = unlock.unzip();
                    let try_saved = keyring && password.is_none();
                    let candidate = if keyring && remember == Some(true) {
                        crate::keyring::lookup(&path, false)
                            .await
                            .zip(password.clone())
                    } else {
                        None
                    };
                    let mut result = open(password);
                    if try_saved
                        && result
                            .as_ref()
                            .is_err_and(|err| err.code == "password_required")
                        && let Some(saved) = crate::keyring::lookup(&path, true).await
                        && let Some(secret) = saved.password
                    {
                        result = open(Some(secret));
                    }
                    let saved = if result.is_ok() && !token.is_cancelled() {
                        if let Some((candidate, secret)) = candidate {
                            Some(crate::keyring::store(candidate.key, secret).await)
                        } else if keyring && remember == Some(true) {
                            Some(false)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    (result, saved)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.opened(id, result, cx);
                if saved == Some(false) {
                    this.notice =
                        Some("Could not save the password in Windows Credential Manager.".into());
                    cx.notify();
                }
            });
        }));
        self.sync_search(cx);
        cx.notify();
    }

    fn opened(
        &mut self,
        id: u64,
        result: Result<(PathBuf, OpenedSource, Arc<View>), UserMessage>,
        cx: &mut Context<Self>,
    ) {
        if let Ok((canonical, _, _)) = &result
            && let Some(other) = self
                .tabs
                .iter()
                .find(|tab| {
                    tab.id != id
                        && tab.path == *canonical
                        && (tab.session().is_some() || tab.stream().is_some())
                })
                .map(|t| t.id)
        {
            let active = self.active == Some(id);
            self.close(id, cx);
            if active {
                self.set_active(other, cx);
            }
            return;
        }
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return;
        };
        match result {
            Ok((path, OpenedSource::Archive(session), view)) => {
                let root = session.root();
                tab.mode = self.archive_views.get(&path).unwrap_or(self.default_view);
                tab.mode_anchor = Some(0);
                tab.path = path;
                tab.dir = root;
                tab.history = vec![root];
                tab.history_pos = 0;
                tab.expanded = HashSet::from([root]);
                tab.folders = HashMap::from([(root, view.folders.clone())]);
                tab.tree_cursor = Some(root);
                tab.sort = Sort::default();
                tab.view = view;
                if tab.nested.is_none() {
                    self.recent
                        .touch(tab.path.clone(), session.info.archive_size);
                }
                tab.state = TabState::Ready(session);
            }
            Ok((path, OpenedSource::Stream(stream), _)) => {
                tab.path = path;
                self.recent.touch(tab.path.clone(), stream.packed_size);
                tab.state = TabState::Stream(stream);
            }
            Err(error) if matches!(error.code, "password_required" | "wrong_password") => {
                let field = cx.new(PasswordInput::new);
                let subscription = cx.subscribe(&field, move |this, _, _: &SubmitPassword, cx| {
                    this.unlock_archive(id, cx);
                });
                tab.state = TabState::Locked(LockedArchive {
                    remember: false,
                    message: error,
                    field,
                    _subscription: subscription,
                });
            }
            Err(error) => tab.state = TabState::Failed(error),
        }
        self.write_state();
        if self.active == Some(id) {
            self.finish_initial_view(cx);
        }
        cx.notify();
    }

    pub(crate) fn set_view_mode(
        &mut self,
        mode: ViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tab_mut().filter(|tab| tab.session().is_some()) else {
            return;
        };
        let path = tab.path.clone();
        if tab.mode != mode {
            tab.change_mode(mode);
            self.thumbnails.clear_demand();
        }
        self.archive_views.set(path, mode);
        self.write_state();
        self.list_focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn use_default_view(&mut self, mode: ViewMode) {
        for tab in &mut self.tabs {
            if tab.session().is_some() && self.archive_views.get(&tab.path).is_none() {
                tab.change_mode(mode);
            }
        }
        self.thumbnails.clear_demand();
    }

    fn finish_initial_view(&mut self, cx: &mut Context<Self>) {
        if self.tab().is_some_and(|tab| {
            tab.session().is_some()
                && matches!(tab.query, Query::All)
                && tab.view.rows.len() < tab.view.within
        }) {
            self.queue_view(false, false, cx);
        }
    }

    fn queue_view(&mut self, debounce: bool, reset_scroll: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tab_mut() else { return };
        let Some(session) = tab.session().cloned() else {
            return;
        };
        let (id, dir, query, sort) = (tab.id, tab.dir, tab.query.clone(), tab.sort);
        tab.view_epoch += 1;
        let epoch = tab.view_epoch;
        let token = CancelToken::new();
        let worker = token.clone();
        let task = cx.spawn(async move |this, cx| {
            if debounce {
                cx.background_executor()
                    .timer(Duration::from_millis(85))
                    .await;
            }
            let view = cx
                .background_spawn(async move {
                    cancel::scope(&worker, || session.view(dir, &query, sort))
                })
                .await;
            let Ok(view) = view else { return };
            let _ = this.update(cx, |this, cx| {
                let Some(tab) = this
                    .tabs
                    .iter_mut()
                    .find(|tab| tab.id == id && tab.view_epoch == epoch)
                else {
                    return;
                };
                tab.folders.insert(dir, view.folders.clone());
                tab.selection.recount(&view);
                tab.view = view;
                if Some(id) == this.active && tab.view.rows.is_empty() {
                    this.thumbnails.clear_demand();
                }
                if reset_scroll && !tab.view.rows.is_empty() {
                    tab.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
                }
                cx.notify();
            });
        });
        tab.view_task = Some(ViewTask { token, _task: task });
        cx.notify();
    }

    pub(crate) fn navigate(&mut self, dir: NodeId, cx: &mut Context<Self>) {
        let Some(tab) = self.tab_mut() else { return };
        if tab.session().is_none() {
            return;
        }
        if tab.dir != dir {
            tab.history.truncate(tab.history_pos + 1);
            tab.history.push(dir);
            tab.history_pos = tab.history.len() - 1;
        }
        self.set_dir(dir, cx);
    }

    fn set_dir(&mut self, dir: NodeId, cx: &mut Context<Self>) {
        let Some(tab) = self.tab_mut() else { return };
        let Some(session) = tab.session().cloned() else {
            return;
        };
        let mut at = Some(dir);
        while let Some(node) = at {
            tab.expanded.insert(node);
            at = session.parent(node);
        }
        tab.dir = dir;
        tab.tree_cursor = Some(dir);
        tab.query = Query::All;
        tab.selection = Selection::default();
        self.sync_search(cx);
        self.queue_view(false, true, cx);
    }

    pub(crate) fn history(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tab_mut() else { return };
        if !tab.has_history(forward) {
            return;
        }
        if forward {
            tab.history_pos += 1;
        } else {
            tab.history_pos -= 1;
        }
        let dir = tab.history[tab.history_pos];
        self.set_dir(dir, cx);
    }

    pub(crate) fn up(&mut self, cx: &mut Context<Self>) {
        if let Some(dir) = self.tab().and_then(|tab| tab.session()?.parent(tab.dir)) {
            self.navigate(dir, cx);
        }
    }

    pub(crate) fn set_sort(&mut self, column: Column, cx: &mut Context<Self>) {
        let Some(tab) = self.tab_mut() else { return };
        tab.sort = Sort {
            column,
            descending: tab.sort.column == column && !tab.sort.descending,
        };
        self.queue_view(false, false, cx);
    }

    pub(crate) fn search_query(&mut self, text: String, archive: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tab_mut() else { return };
        tab.query = if text.is_empty() {
            Query::All
        } else if archive {
            Query::Archive(text)
        } else {
            Query::Folder(text)
        };
        tab.selection = Selection::default();
        self.queue_view(!archive, true, cx);
    }

    pub(crate) fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab().and_then(Tab::session).is_some() {
            self.search.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    pub(crate) fn activate_row(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.tab().and_then(Tab::current) else {
            return;
        };
        if row.folder {
            self.navigate(row.id, cx);
        } else {
            self.open_member_or_nested_archive(cx);
        }
    }

    pub(crate) fn select_row(&mut self, id: NodeId, mods: gpui::Modifiers, cx: &mut Context<Self>) {
        if let Some(tab) = self.tab_mut() {
            tab.selection
                .select(&tab.view, id, mods.shift, mods.control || mods.platform);
            cx.notify();
        }
    }

    pub(crate) fn select_all(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tab_mut() {
            tab.selection.all = true;
            tab.selection.ids.clear();
            tab.selection.count = tab.view.rows.len();
            tab.selection.size = tab.view.size;
            tab.selection.cursor = tab
                .selection
                .cursor
                .or_else(|| tab.view.rows.first().map(|r| r.id));
            cx.notify();
        }
    }

    pub(crate) fn clear_selection(&mut self, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if self.member_drag.cancel_copy() {
            cx.notify();
            return;
        }
        if let Some(tab) = self.tab_mut() {
            tab.selection = Selection::default();
            cx.notify();
        }
    }

    pub(crate) fn invert_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tab_mut() {
            tab.selection.all = !tab.selection.all;
            tab.selection.count = tab.view.rows.len().saturating_sub(tab.selection.count);
            tab.selection.size = tab.view.size.saturating_sub(tab.selection.size);
            cx.notify();
        }
    }

    pub(crate) fn move_cursor(
        &mut self,
        offset: isize,
        mods: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) {
        if let Some(t) = self.tab_mut() {
            let Some(last) = t.view.rows.len().checked_sub(1) else {
                return;
            };
            let current = t
                .selection
                .cursor
                .and_then(|id| t.view.positions.get(&id).copied());
            let at = current
                .map_or(
                    match offset {
                        isize::MIN => 0,
                        isize::MAX => last,
                        step if step < 0 => last,
                        _ => 0,
                    },
                    |i| i.saturating_add_signed(offset),
                )
                .min(last);
            let id = t.view.rows[at].id;
            if mods.control && !mods.shift {
                t.selection.cursor = Some(id);
            } else {
                t.selection.select(&t.view, id, mods.shift, false);
            }
            t.scroll
                .scroll_to_item(at / t.visual_columns, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    pub(crate) fn type_ahead(&mut self, ch: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tab_mut() else { return };
        if !ch.chars().all(|c| !c.is_control()) || ch.is_empty() {
            return;
        }
        let now = Instant::now();
        if tab
            .typed_at
            .is_none_or(|previous| now.duration_since(previous) > Duration::from_millis(750))
        {
            tab.typeahead.clear();
        }
        tab.typed_at = Some(now);
        tab.typeahead.push_str(&ch.to_lowercase());
        if let Some(i) = tab.view.find_prefix(&tab.typeahead) {
            tab.selection
                .select(&tab.view, tab.view.rows[i].id, false, false);
            tab.scroll
                .scroll_to_item(i / tab.visual_columns, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    pub(crate) fn copy_path(&self, cx: &mut Context<Self>) {
        if let Some(row) = self.tab().and_then(Tab::current) {
            cx.write_to_clipboard(ClipboardItem::new_string(row.path.clone()));
        }
    }

    pub(crate) fn activate_tree(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.tab().and_then(|tab| tab.tree_cursor) {
            self.navigate(id, cx);
        }
    }

    pub(crate) fn move_tree(&mut self, step: isize, cx: &mut Context<Self>) {
        if let Some(tab) = self.tab_mut() {
            let ids: Vec<_> = tab
                .session()
                .map(|a| a.root())
                .into_iter()
                .chain(tab.tree_rows().into_iter().map(|(_, f)| f.id))
                .collect();
            let Some(last) = ids.len().checked_sub(1) else {
                return;
            };
            let at = ids
                .iter()
                .position(|id| Some(*id) == tab.tree_cursor)
                .unwrap_or(0);
            let next = at.saturating_add_signed(step).min(last);
            tab.tree_cursor = Some(ids[next]);
            tab.tree_scroll
                .scroll_to_item(next, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    pub(crate) fn tree_horizontal(&mut self, right: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.tab_mut() else { return };
        let Some(id) = tab.tree_cursor else { return };
        if right == tab.expanded.contains(&id) {
            let next = if right {
                tab.folders
                    .get(&id)
                    .and_then(|nodes| nodes.first())
                    .map(|folder| folder.id)
            } else {
                tab.session().and_then(|s| s.parent(id))
            };
            if let Some(next) = next {
                tab.tree_cursor = Some(next);
                cx.notify();
            }
        } else {
            self.toggle_tree(id, cx);
        }
    }

    pub(crate) fn toggle_tree(&mut self, id: NodeId, cx: &mut Context<Self>) {
        let Some(tab) = self.tab_mut() else { return };
        if tab.expanded.remove(&id) {
            cx.notify();
            return;
        }
        tab.expanded.insert(id);
        if !tab.folders.contains_key(&id)
            && let Some(session) = tab.session().cloned()
        {
            let tab_id = tab.id;
            let archive_revision = tab.archive_revision;
            let worker = tab.archive_work.clone();
            cx.spawn(async move |this, cx| {
                let folders = cx
                    .background_spawn(async move {
                        cancel::scope(&worker, || session.folder_children(id))
                    })
                    .await;
                let Ok(folders) = folders else { return };
                let _ =
                    this.update(cx, |this, cx| {
                        if let Some(tab) = this.tabs.iter_mut().find(|tab| {
                            tab.id == tab_id && tab.archive_revision == archive_revision
                        }) {
                            tab.folders.insert(id, folders);
                            cx.notify();
                        }
                    });
            })
            .detach();
        }
        cx.notify();
    }

    pub(crate) fn set_tree_cursor(&mut self, id: NodeId, cx: &mut Context<Self>) {
        if let Some(tab) = self.tab_mut() {
            tab.tree_cursor = Some(id);
            cx.notify();
        }
    }
}
