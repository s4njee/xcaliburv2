//! Archive tabs and task ownership. The foreground never opens, scans or sorts an archive.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{create_ui::CreateDialog, extract_ui::ExtractDialog, job_ui::Jobs, member_ui::Members};
use gpui::{
    App, ClipboardItem, Context, Entity, FocusHandle, Focusable, PathPromptOptions, ScrollStrategy,
    Subscription, Task, UniformListScrollHandle, Window, prelude::*,
};
use mkit::text_field::{InputChanged, TextField};
use xt_core::{
    browse::{ArchiveSession, Column, EntryRow, Folder, NodeId, Query, Sort, View},
    engine::cancel::{self, CancelToken},
    fmt,
    messages::UserMessage,
    state::{ArchiveViews, ExtractPreferences, Favorites, Recent, SavedState, ViewMode},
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
    let tree = Some("ArchiveTree");
    let search = Some("ArchiveSearch");
    let menu = Some("ArchiveMenu");
    cx.bind_keys(mkit::text_field::default_key_bindings());
    cx.bind_keys(mkit::dropdown_menu::default_key_bindings());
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
        KeyBinding::new("f3", ViewMember, global),
        KeyBinding::new("up", TreeUp, tree),
        KeyBinding::new("down", TreeDown, tree),
        KeyBinding::new("home", TreeFirst, tree),
        KeyBinding::new("end", TreeLast, tree),
        KeyBinding::new("left", TreeLeft, tree),
        KeyBinding::new("right", TreeRight, tree),
        KeyBinding::new("enter", ActivateTree, tree),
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
    #[cfg(test)]
    pub(crate) test_profiles: Option<PathBuf>,
    pub(crate) convert_dialog: Option<crate::convert_ui::ConvertDialog>,
    pub(crate) info_dialog: Option<crate::info_ui::InfoDialog>,
    pub(crate) extract_dialog: Option<ExtractDialog>,
    pub(crate) extract_preferences: ExtractPreferences,
    pub(crate) preparing_extract: bool,
    pub(crate) jobs: Jobs,
    pub(crate) desktop_flow: Option<crate::desktop_flow::DesktopFlow>,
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
    Settings,
    Entry,
    Sort,
}

pub(crate) struct Tab {
    pub(crate) id: u64,
    pub(crate) path: PathBuf,
    pub(crate) state: TabState,
    pub(crate) mode: ViewMode,
    pub(crate) archive_revision: u64,
    pub(crate) visual_columns: usize,
    mode_anchor: Option<usize>,
    pub(crate) test_job: Option<xt_core::engine::job::JobId>,
    pub(crate) test_report: Option<Arc<xt_core::integrity::TestReport>>,
    opening: Option<CancelToken>,
    task: Option<Task<()>>,
    view_task: Option<Task<()>>,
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

pub(crate) enum TabState {
    Loading,
    Failed(UserMessage),
    Ready(Arc<ArchiveSession>),
    Stream(CompressedStream),
}

impl Drop for Tab {
    fn drop(&mut self) {
        if let Some(token) = &self.opening {
            token.cancel();
        }
    }
}

impl Tab {
    fn new(id: u64, path: PathBuf) -> Self {
        Self {
            id,
            path,
            state: TabState::Loading,
            mode: ViewMode::Details,
            archive_revision: 0,
            visual_columns: 1,
            mode_anchor: None,
            test_job: None,
            test_report: None,
            opening: None,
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

    fn position_anchor(&self) -> usize {
        self.current()
            .and_then(|row| self.view.positions.get(&row.id).copied())
            .unwrap_or_else(|| {
                let state = self.scroll.0.borrow();
                let height = state
                    .last_item_size
                    .map_or(1., |s| f32::from(s.item.height))
                    .max(1.);
                let first = (-f32::from(state.base_handle.offset().y) / height).max(0.) as usize;
                first.saturating_mul(self.visual_columns)
            })
            .min(self.view.rows.len().saturating_sub(1))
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
        if self.mode == ViewMode::Details {
            return 20;
        }
        let state = self.scroll.0.borrow();
        let rows = state
            .last_item_size
            .map_or(1, |s| {
                (f32::from(state.base_handle.bounds().size.height)
                    / f32::from(s.item.height).max(1.)) as usize
            })
            .max(1);
        rows.saturating_mul(self.visual_columns) as isize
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
            #[cfg(test)]
            test_profiles: None,
            convert_dialog: None,
            info_dialog: None,
            extract_dialog: None,
            extract_preferences: ExtractPreferences::default(),
            preparing_extract: false,
            jobs: Jobs::default(),
            desktop_flow: None,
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
            let chosen = if cfg!(test) {
                None
            } else {
                match crate::chooser::open_at(folder).await {
                    Ok(paths) => Some(paths),
                    Err(error) => {
                        tracing::debug!(%error,"filtered archive chooser unavailable");
                        None
                    }
                }
            };
            let chosen = match chosen {
                Some(paths) => Some(paths),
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
                    for path in paths {
                        this.open(path, cx);
                    }
                } else {
                    this.notice = Some("Could not open the system file chooser.".into());
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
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
        self.next_id += 1;
        let id = self.next_id;
        self.tabs.push(Tab::new(id, path));
        self.set_active(id, cx);
        self.spawn_open(id, cx);
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.active {
            self.spawn_open(id, cx);
        }
    }

    fn spawn_open(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.active == Some(id) {
            self.thumbnails.clear_demand();
        }
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        let path = tab.path.clone();
        if let Some(token) = tab.opening.take() {
            token.cancel();
        }
        let token = CancelToken::new();
        tab.opening = Some(token.clone());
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
            let result = cx
                .background_spawn(async move {
                    cancel::scope(&token, || {
                        let path = std::path::absolute(&path).unwrap_or(path);
                        let archive_path = path.canonicalize().unwrap_or_else(|_| path.clone());
                        OpenedSource::open_with_archive_path(&path, &archive_path)
                            .map(|source| {
                                if let OpenedSource::Archive(session) = &source {
                                    let view =
                                        session.view(session.root(), &Query::All, Sort::default());
                                    (archive_path, source, view)
                                } else {
                                    (path.clone(), source, Arc::default())
                                }
                            })
                            .map_err(|error| UserMessage::for_error(&path, &error))
                    })
                })
                .await;
            let _ = this.update(cx, |this, cx| this.opened(id, result, cx));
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
        tab.opening = None;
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
                self.recent
                    .touch(tab.path.clone(), session.info.archive_size);
                tab.state = TabState::Ready(session);
            }
            Ok((path, OpenedSource::Stream(stream), _)) => {
                tab.path = path;
                self.recent.touch(tab.path.clone(), stream.packed_size);
                tab.state = TabState::Stream(stream);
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
            tab.mode_anchor = Some(tab.position_anchor());
            tab.mode = mode;
            tab.scroll = UniformListScrollHandle::new();
            self.thumbnails.clear_demand();
        }
        self.archive_views.set(path, mode);
        self.write_state();
        self.list_focus.focus(window, cx);
        cx.notify();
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
        tab.view_task = Some(cx.spawn(async move |this, cx| {
            if debounce {
                cx.background_executor()
                    .timer(Duration::from_millis(85))
                    .await;
            }
            let view = cx
                .background_spawn(async move { session.view(dir, &query, sort) })
                .await;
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
        }));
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
            self.open_current_member(cx);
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
            cx.spawn(async move |this, cx| {
                let folders = cx
                    .background_spawn(async move { session.folder_children(id) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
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
