//! The main window, laid out after `design/Main.dc.html` (plan §3.2): sidebar | header bar,
//! content, status bar.
//!
//! M1: streaming listing with live inotify updates, places, location bar, Open / Open with /
//! Open in terminal, D-Bus requests. M2: list, icon and column views with per-folder view
//! properties, sorting, columns, zoom, rubber-band and keyboard selection, filter-as-you-type,
//! content-sniffed kinds and optional system icons.

#[cfg(target_os = "linux")]
mod activities;
pub(crate) mod alias;
pub(crate) mod archives;
mod cloud;
mod column_layout;
mod column_view;
mod conversion;
mod devices;
mod draft;
mod empty_folder;
mod file_ops;
mod file_progress;
mod flash;
mod folder_sizes;
mod folder_tree;
mod format;
mod fresh;
mod git;
mod header_fit;
mod icon_view;
mod inline_rename;
mod item_tip;
mod library;
mod look_set;
pub(crate) use file_ops::DragFiles;
pub(crate) use mutations::{AcceptFileOperation, CONTEXT as FORM_CONTEXT};
pub(crate) use mutations::{
    cloud_note, locked_note, rename_finished, trash_changed, trash_emptied_some, undo_notice,
};
pub(crate) use properties::overlay;
mod computer;
pub(crate) use computer::tilde;
pub(crate) use network::remote_folder_changed;
pub(crate) use network::{own_mounts, unmounted_share};
mod gallery;
mod gallery_view;
mod list_view;
pub(crate) use list_view::DraggedColumn;
#[cfg(target_os = "linux")]
mod media;
mod mutations;
pub(crate) mod network;
mod owners;
mod pairs;
mod parent_row;
#[cfg_attr(windows, path = "paste_from_windows.rs")]
mod paste_from;
pub(crate) mod photo_import;
mod preview;
mod xview;
pub use preview::{Slideshow, TogglePreview, ToggleQuickLook};
#[cfg(target_os = "macos")]
mod batch_rename;
mod gestures;
#[cfg(target_os = "macos")]
mod image_text;
#[cfg(target_os = "macos")]
mod mac_services;
#[cfg(target_os = "macos")]
mod native_look;
mod pictures;
mod problems;
pub(crate) mod properties;
mod rich;
mod rich_preview;
mod scrollbar;
mod search;
mod select_matching;
mod send_to;
mod server_bar;
pub(crate) mod service_menus;
mod share;
mod transfer_to;
mod typed_name;
#[cfg(target_os = "macos")]
mod uninstall;

/// Start watching for resume and the network coming back (share backlog N9, MAC-N3).
pub(crate) fn watch_wakes(cx: &mut App) {
    network::watch_wakes(cx);
    // Computers nearby, in the sidebar's Network (MAC-N2, N13).
    network::watch_nearby(cx);
    // Servers chosen to connect at login (MAC-N7, N15).
    network::login_servers_at_start(cx);
}
mod sidebar;
mod tags_ui;
mod terms;
mod tree_rows;
mod views;
#[cfg(target_os = "linux")]
mod wallpaper_print;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::keymap::hint;
use crate::scale::px;
use crate::theme::PANEL_GAP;
use crate::words::pick;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, InteractiveElement, IntoElement, KeyBinding, KeyDownEvent, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, Render, Role, ScrollStrategy,
    StatefulInteractiveElement, Styled, Subscription, UniformListScrollHandle, Window, actions,
    div, prelude::*,
};
use mkit::context_menu::{CheckedChanged, ContextMenu, ItemSelected, MenuItem, OpenChanged};
use mkit::search_field::{SearchChanged, SearchField};
use mkit::text_field::TextField;
use xx_core::config::Tool;
use xx_core::fs::{ListOptions, count_visible, hidden_entry_state, stat_changed};
use xx_core::group::GroupBy;
use xx_core::history::{History, PaneView, Visit};
use xx_core::{
    BandMode, Column, Entry, FolderType, Listing, Rows, SortKey, ViewMode, ViewSettings,
    format_size,
};
use xx_desktop::mime::MimeDb;
use xx_desktop::places::PlaceTarget;
use xx_watch::{Change, DirWatcher};

use crate::theme::{Palette, palette};
use crate::widgets::*;
use crate::{Desktop, Views, csd};

actions!(
    xxplorer,
    [
        GoBack,
        GoForward,
        GoUp,
        GoHome,
        GoCloudDrive,
        MakeAlias,
        ShowOriginal,
        OpenSelected,
        OpenInTab,
        SelectNext,
        SelectPrevious,
        SelectLeft,
        SelectRight,
        SelectFirst,
        SelectLast,
        SelectPageUp,
        SelectPageDown,
        ExtendNext,
        ExtendPrevious,
        ExtendLeft,
        ExtendRight,
        ExtendFirst,
        ExtendLast,
        ExtendPageUp,
        ExtendPageDown,
        SelectAll,
        InvertSelection,
        SelectMatching,
        ClearSelection,
        ToggleHidden,
        ShowList,
        ShowIcons,
        ShowColumns,
        ShowGalleryView,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        FocusSearch,
        SearchBelow,
        SubmitSearch,
        FocusList,
        ShowMoreOptions,
        ShowViewOptions,
        ShowItemMenu,
        EditLocation,
        ConnectToServer,
        DisconnectCurrent,
        ConfirmLocation,
        CancelLocation,
        CompleteLocation,
        CompleteSearch,
        OpenTerminalHere,
        CopyPath,
        CopyFiles,
        CutFiles,
        PasteFiles,
        MoveClipboardFiles,
        UndoFileOperation,
        RedoFileOperation,
        NewFolder,
        RenameFiles,
        TrashFiles,
        DeleteFiles,
        DuplicateFiles,
        NewFolderWithSelection,
        EmptyTrash,
        ToggleDraft,
        GoComputer,
        GoRecents,
        GoDesktop,
        GoDocuments,
        GoDownloads,
        GoApplications,
        GoUtilities,
        OpenParentInWindow,
        Reload,
        ExtractHere,
        ConvertSelection,
        ExtractTo,
        TestArchive,
        AnalyzeDiskUsage,
    ]
);

/// How long a listing waits for its folder's watch, so nothing changes unseen between the two. It
/// takes a few milliseconds, unless a server doesn't answer; the folder is then read regardless.
const WATCH_WAIT: Duration = Duration::from_millis(250);
/// Room the "Ctrl+F" hint takes at the end of the search field (12 px text, 11 px from the edge).
const SEARCH_HINT_INSET: f32 = 46.;
const SHELL_CONTEXT: &str = "Shell";
const LIST_CONTEXT: &str = "FileList";
const LOCATION_CONTEXT: &str = "LocationBar";

/// Dolphin-preset bindings (plan §7). List navigation lives in the `FileList` context so it
/// never fires while a text field has focus.
pub fn key_bindings() -> Vec<KeyBinding> {
    let s = Some(SHELL_CONTEXT);
    let l = Some(LIST_CONTEXT);
    let loc = Some(LOCATION_CONTEXT);
    let search = Some(mkit::search_field::KEY_CONTEXT);
    vec![
        KeyBinding::new("alt-left", GoBack, s),
        KeyBinding::new("alt-right", GoForward, s),
        KeyBinding::new("alt-up", GoUp, s),
        KeyBinding::new("alt-home", GoHome, s),
        #[cfg(target_os = "macos")]
        KeyBinding::new("ctrl-shift-i", GoCloudDrive, s),
        #[cfg(target_os = "macos")]
        KeyBinding::new("ctrl-cmd-a", MakeAlias, l),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-r", ShowOriginal, l),
        // V3: Finder's ⌃⌘N, with Ctrl+Alt standing for it as elsewhere on Linux.
        #[cfg(target_os = "linux")]
        KeyBinding::new("ctrl-alt-n", NewFolderWithSelection, l),
        // V4: Finder's ⌘R (a link's original; a result's own folder).
        #[cfg(target_os = "linux")]
        KeyBinding::new("ctrl-alt-r", ShowOriginal, l),
        KeyBinding::new("ctrl-h", ToggleHidden, s),
        KeyBinding::new("alt-.", ToggleHidden, s),
        KeyBinding::new("ctrl-1", ShowList, s),
        KeyBinding::new("ctrl-2", ShowIcons, s),
        KeyBinding::new("ctrl-3", ShowColumns, s),
        KeyBinding::new("ctrl-4", ShowGalleryView, s),
        KeyBinding::new("ctrl-=", ZoomIn, s),
        KeyBinding::new("ctrl-+", ZoomIn, s),
        KeyBinding::new("ctrl--", ZoomOut, s),
        KeyBinding::new("ctrl-0", ZoomReset, s),
        KeyBinding::new("ctrl-f", FocusSearch, s),
        KeyBinding::new("ctrl-shift-f", SearchBelow, s),
        KeyBinding::new("ctrl-i", FocusSearch, s),
        KeyBinding::new("f10", ShowMoreOptions, s),
        KeyBinding::new("shift-f10", ShowItemMenu, l),
        KeyBinding::new("ctrl-l", EditLocation, s),
        KeyBinding::new("ctrl-shift-k", ConnectToServer, s),
        // Finder's ⌘E; Dolphin leaves Ctrl+E free (share backlog N8).
        KeyBinding::new("ctrl-e", DisconnectCurrent, s),
        KeyBinding::new("ctrl-shift-u", AnalyzeDiskUsage, s),
        KeyBinding::new("ctrl-shift-e", ConvertSelection, l),
        KeyBinding::new("f6", EditLocation, s),
        KeyBinding::new("shift-f4", OpenTerminalHere, s),
        KeyBinding::new("f5", Reload, s),
        KeyBinding::new("backspace", GoBack, l),
        KeyBinding::new("enter", OpenSelected, l),
        KeyBinding::new("ctrl-enter", OpenInTab, l),
        KeyBinding::new("down", SelectNext, l),
        KeyBinding::new("up", SelectPrevious, l),
        KeyBinding::new("left", SelectLeft, l),
        KeyBinding::new("right", SelectRight, l),
        KeyBinding::new("home", SelectFirst, l),
        KeyBinding::new("end", SelectLast, l),
        KeyBinding::new("pageup", SelectPageUp, l),
        KeyBinding::new("pagedown", SelectPageDown, l),
        KeyBinding::new("shift-down", ExtendNext, l),
        KeyBinding::new("shift-up", ExtendPrevious, l),
        KeyBinding::new("shift-left", ExtendLeft, l),
        KeyBinding::new("shift-right", ExtendRight, l),
        KeyBinding::new("shift-home", ExtendFirst, l),
        KeyBinding::new("shift-end", ExtendLast, l),
        KeyBinding::new("shift-pageup", ExtendPageUp, l),
        KeyBinding::new("shift-pagedown", ExtendPageDown, l),
        KeyBinding::new("ctrl-a", SelectAll, l),
        KeyBinding::new("ctrl-shift-a", InvertSelection, l),
        KeyBinding::new("ctrl-s", SelectMatching, l),
        KeyBinding::new("escape", ClearSelection, l),
        KeyBinding::new("ctrl-shift-c", CopyPath, l),
        KeyBinding::new("ctrl-c", CopyFiles, l),
        KeyBinding::new("ctrl-x", CutFiles, l),
        KeyBinding::new("ctrl-v", PasteFiles, l),
        KeyBinding::new("ctrl-z", UndoFileOperation, l),
        KeyBinding::new("ctrl-shift-z", RedoFileOperation, l),
        KeyBinding::new("alt-enter", properties::ShowProperties, l),
        KeyBinding::new("ctrl-shift-n", NewFolder, l),
        KeyBinding::new("f2", RenameFiles, l),
        KeyBinding::new("delete", TrashFiles, l),
        KeyBinding::new("shift-delete", DeleteFiles, l),
        KeyBinding::new("down", FocusList, search),
        // Enter with a query searches below the folder (M7); with an empty field it goes to the
        // list, as Down does.
        KeyBinding::new("enter", SubmitSearch, search),
        KeyBinding::new("tab", CompleteSearch, search),
        KeyBinding::new("enter", ConfirmLocation, loc),
        KeyBinding::new("escape", CancelLocation, loc),
        KeyBinding::new("tab", CompleteLocation, loc),
    ]
    .into_iter()
    .chain(mutations::key_bindings())
    .chain(network::key_bindings())
    .chain(inline_rename::key_bindings())
    .chain(folder_tree::key_bindings())
    .chain(preview::key_bindings())
    .chain(cfg!(target_os = "macos").then(|| KeyBinding::new("cmd-alt-v", MoveClipboardFiles, l)))
    .collect()
}

/// Resolved watcher update, stat'ed and typed on the watcher thread.
enum Update {
    /// Boxed: an entry is far larger than the other variant.
    Entry(PathBuf, Option<Box<Entry>>),
    Rescan(PathBuf),
}

struct Menu {
    menu: Entity<ContextMenu>,
    targets: Vec<PathBuf>,
    terminal_dir: Option<PathBuf>,
    drop_destination: Option<PathBuf>,
    /// The links that were pasted, and the clipboard's text they came from (DL-04.2).
    pasted: Option<(Vec<String>, xx_sys::clipboard::Contents)>,
    /// Set when the menu belongs to a sidebar entry (B12).
    sidebar: Option<sidebar::SidebarItem>,
    _subs: [Subscription; 3],
}

/// An in-progress rubber band, in content coordinates (scroll-independent).
struct Band {
    origin: Point<Pixels>,
    current: Point<Pixels>,
    base: HashSet<PathBuf>,
    mode: BandMode,
    dragging: bool,
}

impl Band {
    fn exceeds_threshold(&self, position: Point<Pixels>) -> bool {
        let d = position - self.origin;
        d.x.abs() > px(3.) || d.y.abs() > px(3.)
    }
}

/// Keyboard movement, interpreted per view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Move {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    First,
    Last,
}

pub(crate) enum PaneEvent {
    OpenTab {
        path: PathBuf,
        foreground: bool,
    },
    /// A middle click (or Ctrl+click on a place) on a folder: a tab or window, as
    /// `[general] middle_click` says (S12).
    MiddleOpen(PathBuf),
    LocationChanged,
    /// Open a disk usage tab on this folder (plan-ncdu.md §9.1).
    AnalyzeDiskUsage(PathBuf),
    /// Open a Flash tab, to write an image to a drive (plan-imager.md §8).
    Flash(crate::imager::Start),
    /// A successful explicit SFTP connection should replace the originating tab's right pane.
    OpenSftpRight(PathBuf),
    /// Links were dropped on this folder: download them there (DL-04.1).
    DownloadLinks(Vec<String>, PathBuf),
    /// The selection or scroll changed (B19); the workspace saves it with the session.
    ViewChanged,
    /// The status bar's "In step" was clicked: let the panes go their own ways (UI-16).
    ToggleInStep,
}

impl EventEmitter<PaneEvent> for Shell {}

pub struct Shell {
    location: PathBuf,
    /// The share holding `location` and its name ("media on nas"), for the path bar and the
    /// title (share backlog N7).
    share_root: Option<(PathBuf, String)>,
    /// `location` is on a network share: its listing and free space run on threads of their
    /// own with deadlines, so a server that stops answering can't stall the window (N9).
    on_share: bool,
    /// The listing of a share. Going elsewhere gives up on it.
    share_call: Option<xx_core::worker::Call>,
    attached: bool,
    /// The page a tab shows over this pane, where it isn't a folder: the location bar says so.
    page_name: Option<&'static str>,
    visible: bool,
    pane_active: bool,
    in_split: bool,
    /// UI-16: the two panes move in step.
    in_step: bool,
    /// The item menu's Send to entries, for `send:N` picks.
    send_targets: Vec<xx_sys::send_to::Target>,
    /// The folders of Copy to and Move to, for `copy-to:N` and `move-to:N` picks.
    transfer_targets: Vec<transfer_to::Destination>,
    listing: Listing,
    /// Why the folder isn't shown as asked, in a bar above the view (B7).
    problem: Option<problems::FolderProblem>,
    /// The drive or share the folder is on, to explain it going away.
    home_volume: Option<problems::Home>,
    /// Where to return inside a share once Reconnect has mounted it again.
    reconnect_to: Option<PathBuf>,
    /// Open the file at `reconnect_to` once its share is mounted, rather than go to it (N15).
    open_after_remount: bool,
    /// A saved path on a share that isn't mounted: its server, the path inside the share, and
    /// whether it's a file to open. Connected at the next frame, where the sign-in sheet can
    /// show (N15).
    remount_first: Option<(xx_sys::network::Server, PathBuf, bool)>,
    /// Who a share's root is connected as, with Connect As… and Disconnect (N14).
    server_bar: Option<server_bar::ServerBar>,
    /// The share Connect As…'s sign-in sheet replaces once Connect is pressed (N14).
    sign_in_replaces: Option<PathBuf>,
    generation: u64,
    cancel: Arc<AtomicBool>,
    /// Stops the media-metadata job that's running (a new one replaces it).
    media_cancel: Arc<AtomicBool>,
    /// Counts the times owners were asked for: only the last one's answers count.
    owners_generation: u64,
    /// Asks how cloud items stand with their provider (MAC-C2).
    cloud: cloud::CloudWatch,
    /// Other apps' progress on items here (MAC-H3).
    file_progress: file_progress::FileProgress,
    /// B24: Git's badges for the folder shown.
    git: git::GitWatch,
    pending_select: Vec<PathBuf>,
    /// How many items are still in the Trash the Mac app had before it used the system's.
    old_trash: usize,
    /// The next search is for a tag from the sidebar, wherever its files are.
    of_tag: bool,
    /// Where searches look: the folder, or This Mac (MAC-X2).
    /// What this pane's searches look in and for, where picked; else the settings (S35).
    search_scope: Option<search::SearchScope>,
    search_picks: search::Picks,
    /// Column view: select the first item once the folder entered with → has loaded.
    select_first: bool,
    /// Back/Forward, each step with the view as it was left (B19).
    history: History,
    /// A scroll offset to put back once the folder being loaded is listed (B19).
    pending_scroll: Option<f32>,
    /// The view last reported to the workspace, which saves it with the session (B19).
    last_view: std::cell::RefCell<PaneView>,
    view_report: std::cell::RefCell<Option<gpui::Task<()>>>,
    /// Whether this folder shows hidden items: its Ctrl+H choice, or the setting (S1).
    show_hidden: bool,
    /// What counts as hidden, from the settings (S1); compared by pointer to notice changes.
    hidden_rules: Arc<xx_core::hidden::HiddenRules>,
    settings: ViewSettings,
    /// The type this folder was recognised as (V21), while it has no view of its own.
    folder_type: Option<FolderType>,
    free: Option<(u64, u64)>,
    scroll: UniformListScrollHandle,
    scrollbar: scrollbar::Scrollbar,
    /// The listing is in groups (MAC-A14).
    grouped: bool,
    swipe: gestures::Swipe,
    pinch: gestures::Pinch,
    /// The press under way has opened or closed Quick Look.
    force_clicked: bool,
    focus: FocusHandle,
    list_focus: FocusHandle,
    search: Entity<SearchField>,
    _search_sub: Subscription,
    /// A recursive search of the current folder (M7), while its results are shown.
    searching: Option<search::SearchRun>,
    /// The library this pane shows or searches (V18).
    library: Option<library::InLibrary>,
    /// The My Computer page while it covers the listing (2026-12-03).
    computer: Option<computer::Page>,
    /// The Gallery while it covers the listing (2026-12-03).
    gallery: Option<gallery::View>,
    /// Bumped on every keystroke in the field; a typed search (S20 `search`) runs only if
    /// nothing was typed since.
    typed_search: u64,
    location_bar: Option<Entity<TextField>>,
    /// The bar is there because Settings says so, not because someone is editing (S11).
    location_resident: bool,
    /// The item whose name is being edited in place (backlog B4).
    renaming: Option<inline_rename::InlineRename>,
    /// Path segments folded into the breadcrumb's "…" menu while it is open (B6).
    folded_crumbs: Vec<PathBuf>,
    /// The status bar path's width in the last frame, in design units; 0 before the first
    /// (UI-2). Leading folders fold into "…" to keep the current one in view.
    status_path_width: std::rc::Rc<std::cell::Cell<f32>>,
    /// List view's Kind column fitted to this listing's kinds (UI-4), and what it was fitted to.
    kind_fit: std::cell::Cell<Option<(list_view::KindFitKey, u16)>>,
    /// Spring-loaded folders and Places while dragging (B9).
    spring: crate::spring::Spring<PathBuf>,
    /// What an in-app drag over this pane carries, for its cursor (B18).
    dragging: Option<Vec<PathBuf>>,
    /// B18: the listing has been loading for longer than [`SLOW_LOAD`]; a busy strip shows.
    slow_load: bool,
    /// B26: view switches so far, naming each one's fade-in; 0 before the first.
    view_fades: u64,
    /// B26: a zoom easing from the sizes it started at.
    zoom_motion: Option<ZoomMotion>,
    /// The ".." row was clicked or reached with the arrows; see [`Shell::on_parent_row`].
    parent_row: bool,
    /// Where the drag that sprang folders open started (and the history depth then).
    spring_origin: Option<(PathBuf, usize)>,
    /// Whether the search field has been in a rendered frame. mkit's `SearchField` panics if
    /// asked for its focus handle before its first render.
    search_mounted: std::cell::Cell<bool>,
    /// Where a left press on draggable header space happened, until it moves far enough to
    /// become a window move or is released.
    header_press: Option<Point<Pixels>>,
    /// The last header press turned into a window move: its release isn't a click.
    header_moved: bool,
    /// macOS lets nobody add to this folder (MAC-F9).
    protected: bool,
    watcher: Option<DirWatcher>,
    watch_task: Option<gpui::Task<()>>,
    pending_updates: Vec<Update>,
    menu: Option<Menu>,
    /// How many hidden items an empty folder has (UI-20).
    hidden_count: empty_folder::HiddenCount,
    /// A menu of the header's buttons is open: their tooltips would cover its first row.
    header_menu: bool,
    file_prompt: Option<mutations::Prompt>,
    /// Connect to Server's form, sign-in sheet, share picker or Disconnect question (share
    /// backlog N2–N4, N8).
    network_dialog: Option<network::NetworkDialog>,
    properties: Option<properties::PropertiesPrompt>,
    /// Format… (2026-12-03), while its dialog is open.
    format: Option<format::FormatPrompt>,
    /// Import Photos… (MAC-E4).
    photo_import: Option<photo_import::ImportPrompt>,
    archive_prompt: Option<archives::ArchivePrompt>,
    convert_prompt: Option<conversion::Prompt>,
    /// The Extract dialog (plan-extract §4), while shown.
    /// The Extract dialogs showing, oldest first; they stack (EXT-JOBS).
    extract_prompts: Vec<archives::ExtractPrompt>,
    extract_options: Option<archives::OptionsPrompt>,
    network_connecting: bool,
    /// Counts connection attempts, so a cancelled one's late answer is told apart.
    network_attempt: u64,
    typeahead: (String, Instant),
    /// The hover tooltip on items (B15).
    item_tip: item_tip::ItemTip,
    /// The status bar's zoom slider for the current view (B17), rebuilt when the view changes,
    /// as each view has its own number of levels.
    /// The status bar's zoom slider, for this view, or for the Gallery's thumbnails (true).
    zoom_slider: Option<((ViewMode, bool), Entity<mkit::slider::Slider>, Subscription)>,
    /// Bumped by every status notice, so a confirmation's timer only clears its own.
    notice_generation: u64,
    notice: Option<String>,
    /// The notice offers Undo while this is still the latest operation (UI-32).
    notice_undo: Option<xx_ops::LastOperation>,
    /// What the notice says was refused, for its Try as Administrator (PLAN-ADMIN).
    notice_admin: Option<crate::operations::admin::Again>,
    /// The rename this pane started last and what to say when it's done (UI-32).
    rename_note: Option<(PathBuf, String)>,
    /// Items that appeared or changed while shown, glowing for a moment (UI-25).
    fresh: fresh::Fresh,
    /// Folders opened in place (PLAN-TREE), and whether they are watched.
    tree: tree_rows::Tree,
    watches_tree: bool,
    fresh_serial: u64,
    /// Set by an item on mouse-down so the view's own handler doesn't start a rubber band.
    item_pressed: bool,
    /// The active view's scroll area, measured each frame.
    view_bounds: Bounds<Pixels>,
    /// The view `view_bounds` was measured in: the gallery's strip is narrower than the rest.
    view_bounds_mode: ViewMode,
    band: Option<Band>,
    /// Touchpad Ctrl+scroll accumulates until it is worth one zoom step.
    wheel_zoom: f32,
    columns: column_view::Columns,
    preview: preview::PreviewState,
    column_resize: Option<column_layout::Resize>,
    /// The last change to the saved views that this pane has followed.
    views_seen: u64,
    /// The sidebar's Folders tree (F7), when shown.
    folders: folder_tree::Folders,
    /// LAB-1: how the draft changed each listed item, while drafting.
    draft_marks: HashMap<PathBuf, xx_core::draft::Mark>,
    /// The draft bar lists its changes.
    draft_changes_open: bool,
    /// LAB-12: a paste from another computer, waiting for its SFTP mount.
    pending_paste: Option<paste_from::PendingPaste>,
}

/// A toolbar button that is only an icon, which narrow windows drop (UI-24).
fn plain_tool(tool: Tool) -> bool {
    matches!(tool, Tool::NewFolder | Tool::Terminal)
}

impl Shell {
    pub fn new(location: PathBuf, cx: &mut Context<Self>) -> Self {
        Self::create(location, false, true, PaneView::default(), cx)
    }

    /// A workspace pane. `view` is the selection and scroll to start with: a restored tab's,
    /// or just the items to select (`--select`).
    pub(crate) fn new_pane(
        location: PathBuf,
        visible: bool,
        view: PaneView,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::create(location, true, visible, view, cx)
    }

    fn create(
        location: PathBuf,
        attached: bool,
        visible: bool,
        view: PaneView,
        cx: &mut Context<Self>,
    ) -> Self {
        let id = cx.entity_id();
        cx.on_release(move |_, cx| crate::unpublish(id, cx))
            .detach();
        // What failed to connect at the last login, said once, in the first window (MAC-N7,
        // N15: only when no notification could say it).
        network::tell_login_failures(cx);

        let (search, search_sub) = Self::make_search(&folder_label(&location), cx);
        let settings = cx
            .try_global::<Views>()
            .map(|v| folder_settings(&v.0, &location, &crate::settings::general(cx)))
            .unwrap_or_default();
        let mut shell = Self {
            location: location.clone(),
            share_root: None,
            on_share: false,
            share_call: None,
            attached,
            page_name: None,
            visible,
            pane_active: true,
            in_split: false,
            in_step: false,
            send_targets: Vec::new(),
            transfer_targets: Vec::new(),
            listing: Listing::default(),
            problem: None,
            home_volume: None,
            reconnect_to: None,
            open_after_remount: false,
            remount_first: None,
            server_bar: None,
            sign_in_replaces: None,
            generation: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            media_cancel: Arc::new(AtomicBool::new(false)),
            owners_generation: 0,
            cloud: Default::default(),
            file_progress: Default::default(),
            git: Default::default(),
            pending_select: Vec::new(),
            old_trash: 0,
            of_tag: false,
            search_scope: None,
            search_picks: Default::default(),
            select_first: false,
            history: History::default(),
            pending_scroll: None,
            last_view: Default::default(),
            view_report: Default::default(),
            show_hidden: false,
            hidden_rules: Arc::default(),
            settings,
            folder_type: None,
            free: None,
            scroll: UniformListScrollHandle::new(),
            scrollbar: scrollbar::Scrollbar::default(),
            grouped: false,
            swipe: Default::default(),
            pinch: Default::default(),
            force_clicked: false,
            focus: cx.focus_handle(),
            list_focus: cx.focus_handle().tab_stop(true),
            search,
            _search_sub: search_sub,
            searching: None,
            library: None,
            computer: None,
            gallery: None,
            typed_search: 0,
            location_bar: None,
            location_resident: false,
            renaming: None,
            folded_crumbs: Vec::new(),
            status_path_width: Default::default(),
            kind_fit: Default::default(),
            spring: Default::default(),
            dragging: None,
            slow_load: false,
            view_fades: 0,
            zoom_motion: None,
            parent_row: false,
            spring_origin: None,
            search_mounted: std::cell::Cell::new(false),
            header_press: None,
            header_moved: false,
            protected: false,
            watcher: None,
            watch_task: None,
            pending_updates: Vec::new(),
            menu: None,
            header_menu: false,
            hidden_count: None,
            file_prompt: None,
            network_dialog: None,
            properties: None,
            format: None,
            photo_import: None,
            archive_prompt: None,
            convert_prompt: None,
            extract_prompts: Vec::new(),
            extract_options: None,
            network_connecting: false,
            network_attempt: 0,
            typeahead: (String::new(), Instant::now()),
            item_tip: Default::default(),
            zoom_slider: None,
            notice_generation: 0,
            notice: None,
            notice_undo: None,
            notice_admin: None,
            rename_note: None,
            fresh: Default::default(),
            tree: Default::default(),
            watches_tree: false,
            fresh_serial: 0,
            item_pressed: false,
            view_bounds: Bounds::default(),
            view_bounds_mode: ViewMode::default(),
            band: None,
            wheel_zoom: 0.,
            columns: column_view::Columns::default(),
            preview: preview::PreviewState::default(),
            column_resize: None,
            views_seen: cx.try_global::<Views>().map_or(0, |v| v.0.pushes()),
            folders: Default::default(),
            draft_marks: HashMap::new(),
            draft_changes_open: false,
            pending_paste: None,
        };
        if cx.has_global::<Views>() {
            cx.observe_global::<Views>(Self::apply_view_settings)
                .detach();
        }
        if cx.has_global::<crate::hidden::Hidden>() {
            cx.observe_global::<crate::hidden::Hidden>(Self::hidden_changed)
                .detach();
        }
        if cx.has_global::<crate::volumes::Volumes>() {
            cx.observe_global::<crate::volumes::Volumes>(Self::volumes_changed)
                .detach();
        }
        Self::observe_computer(cx);
        Self::observe_remote_changes(cx);
        Self::observe_drafts(cx);
        Self::observe_libraries(cx);
        if attached {
            Self::observe_trash(cx);
            Self::observe_renames(cx);
            Self::observe_leaving(cx);
            Self::observe_rechecks(cx);
        }
        *shell.last_view.borrow_mut() = view.clone();
        if visible {
            shell.start_watch(cx);
            shell.load_restoring(location, view, cx);
        } else {
            shell.pending_select = view.selection;
            shell.pending_scroll = (view.scroll > 0.).then_some(view.scroll);
        }
        shell
    }

    /// The selection and scroll as they stand, or as they will be put back once the folder
    /// being loaded is listed.
    pub(crate) fn history(&self) -> &History {
        &self.history
    }

    /// A duplicated tab starts with the original's (V5).
    pub(crate) fn set_history(&mut self, history: History) {
        self.history = history;
    }

    /// Whether something here belongs to the window it was opened in, so that the pane can't go
    /// to another one (V5).
    pub(crate) fn tied_to_window(&self) -> bool {
        self.file_prompt.is_some()
            || self.network_dialog.is_some()
            || self.network_connecting
            || self.pending_paste.is_some()
            || self.properties.is_some()
            || self.format.is_some()
            || self.photo_import.is_some()
            || self.archive_prompt.is_some()
            || self.convert_prompt.is_some()
            || !self.extract_prompts.is_empty()
            || self.extract_options.is_some()
    }

    /// The pane goes to another window: what only the old one could finish is put away.
    pub(crate) fn leave_window(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        self.header_menu = false;
        self.renaming = None;
        self.location_bar = None;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn select_for_test(&mut self, path: &Path) {
        self.listing.select_path(path).expect("listed");
    }

    #[cfg(test)]
    pub(crate) fn back_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.go_back(&GoBack, window, cx);
    }

    #[cfg(test)]
    pub(crate) fn tie_for_test(&mut self) {
        self.network_connecting = true;
    }

    pub(crate) fn view_state(&self) -> PaneView {
        let selection = if self.pending_select.is_empty() {
            self.selected_paths()
        } else {
            self.pending_select.clone()
        };
        PaneView {
            selection,
            scroll: self.pending_scroll.unwrap_or_else(|| self.scrolled_by()),
        }
    }

    fn scrolled_by(&self) -> f32 {
        (-f32::from(self.scroll.0.borrow().base_handle.offset().y)).max(0.)
    }

    fn visit(&self) -> Visit {
        Visit {
            path: self.location.clone(),
            view: self.view_state(),
            library: self.library_name().map(str::to_owned),
        }
    }

    /// Tell the workspace, which saves it with the session, when the view has changed; at
    /// most every 400 ms, as scrolling changes it every frame.
    fn note_view(&self, cx: &mut Context<Self>) {
        let view = self.view_state();
        if view == *self.last_view.borrow() {
            return;
        }
        *self.last_view.borrow_mut() = view;
        *self.view_report.borrow_mut() = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(400))
                .await;
            let _ = this.update(cx, |_, cx| cx.emit(PaneEvent::ViewChanged));
        }));
    }

    /// Load `location` and put `view` back once it's listed: its selection, and its scroll
    /// offset instead of revealing the selection (B19).
    fn load_restoring(&mut self, location: PathBuf, view: PaneView, cx: &mut Context<Self>) {
        self.load(location, view.selection, cx);
        self.pending_scroll = (view.scroll > 0.).then_some(view.scroll);
    }

    /// A step in the history: the folder as it was left, or the library.
    fn load_visit(&mut self, visit: Visit, cx: &mut Context<Self>) {
        self.library = None;
        let library = (visit.library.as_deref()).and_then(|name| crate::libraries::get(name, cx));
        let Some(library) = library else {
            self.load_restoring(visit.path, visit.view, cx);
            return;
        };
        self.load(library.save_to.clone(), Vec::new(), cx);
        self.open_library(library, visit.view.selection, cx);
        self.pending_scroll = (visit.view.scroll > 0.).then_some(visit.view.scroll);
    }

    fn apply_pending_scroll(&mut self) {
        if let Some(y) = self.pending_scroll.take() {
            let mut state = self.scroll.0.borrow_mut();
            // The listing's own "back to the top" (from `load`) must not undo this.
            state.deferred_scroll_to_item = None;
            state
                .base_handle
                .set_offset(gpui::point(gpui::px(0.), gpui::px(-y)));
        }
    }

    fn start_watch(&mut self, cx: &mut Context<Self>) {
        // Changes arrive on the watcher's own thread, outside GPUI’s deterministic test
        // scheduler, which aborts the test run. xx-watch tests the real backend separately.
        if cfg!(test) {
            return;
        }
        let watch_mime = cx.try_global::<Desktop>().map(|d| d.mime.clone());
        // Watcher → foreground: stat (and type) on the watcher thread, apply here.
        let (tx, rx) = async_channel::unbounded::<Vec<Update>>();
        let watcher = DirWatcher::new(move |changes| {
            let updates = changes
                .into_iter()
                .flat_map(|c| match c {
                    Change::Path(p) => (stat_changed(p).into_iter())
                        .map(|(p, mut e)| {
                            if let Some(e) = e.as_mut() {
                                annotate(e, watch_mime.as_deref());
                            }
                            Update::Entry(p, e.map(Box::new))
                        })
                        .collect(),
                    Change::Rescan(d) => vec![Update::Rescan(d)],
                })
                .collect();
            let _ = tx.send_blocking(updates);
        })
        .map_err(|e| tracing::warn!("directory watching unavailable: {e}"))
        .ok();
        self.watcher = watcher;
        if self.watcher.is_none() {
            return;
        }
        self.watch_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(updates) = rx.recv().await {
                if this
                    .update(cx, |this, cx| this.apply_updates(updates, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    pub(crate) fn status_notice(&mut self, message: String, cx: &mut Context<Self>) {
        self.notice = Some(message);
        self.notice_undo = None;
        self.notice_admin = None;
        self.notice_generation += 1;
        cx.notify();
    }

    /// A notice that something was refused, which offers to try `again` as administrator where
    /// that can be done.
    pub(crate) fn status_refused(
        &mut self,
        message: String,
        again: Option<crate::operations::admin::Again>,
        cx: &mut Context<Self>,
    ) {
        self.status_notice(message, cx);
        self.notice_admin = again.filter(|_| crate::operations::admin::available());
        if self.notice_admin.is_none() {
            return;
        }
        let generation = self.notice_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REFUSED_NOTICE).await;
            let _ = this.update(cx, |this, cx| {
                if this.notice_generation == generation && this.notice.take().is_some() {
                    this.notice_admin = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A notice with an Undo link for a few seconds (UI-32), for what Ctrl+Z would take back
    /// now: `last`. The link undoes it only while nothing newer was done.
    pub(crate) fn status_undoable(
        &mut self,
        message: String,
        last: xx_ops::LastOperation,
        cx: &mut Context<Self>,
    ) {
        self.status_notice(message, cx);
        self.notice_undo = Some(last);
        let generation = self.notice_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO_NOTICE).await;
            let _ = this.update(cx, |this, cx| {
                if this.notice_generation == generation && this.notice.take().is_some() {
                    this.notice_undo = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// A short confirmation ("Copied 3 to clipboard", B17) that clears itself.
    pub(crate) fn status_confirm(&mut self, message: String, cx: &mut Context<Self>) {
        self.status_notice(message, cx);
        let generation = self.notice_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CONFIRMATION).await;
            let _ = this.update(cx, |this, cx| {
                if this.notice_generation == generation && this.notice.take().is_some() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Keep the status bar's zoom slider in step with the view (B17): a new one when the view
    /// (and so its number of levels) changes, the level when Ctrl+= or the wheel moved it.
    fn sync_zoom_slider(&mut self, cx: &mut Context<Self>) {
        // Over the Gallery it sizes the Gallery's thumbnails, not the listing it covers.
        let mode = (self.settings.mode, self.is_gallery());
        let (level, max) = self
            .gallery_zoom()
            .unwrap_or_else(|| self.settings.zoom_level());
        if self.zoom_slider.as_ref().is_none_or(|(m, _, _)| *m != mode) {
            let slider = cx.new(|_| {
                mkit::slider::Slider::new("Zoom", f64::from(level), 0., f64::from(max), 1.)
            });
            let sub = cx.subscribe(
                &slider,
                |this, _, ev: &mkit::slider::ChangeRequested, cx| {
                    let Some(&value) = ev.0.first() else {
                        return;
                    };
                    if this.is_gallery() {
                        this.set_gallery_zoom(value.round() as usize, cx);
                        return;
                    }
                    let was = this.zoom_sizes();
                    if this.settings.set_zoom_level(value.round() as u8) {
                        this.ease_zoom_from(was, cx);
                        let cursor = this.listing.cursor_index();
                        this.save_settings(cx);
                        this.after_selection(cursor, cx);
                    }
                },
            );
            self.zoom_slider = Some((mode, slider, sub));
            return;
        }
        if let Some((_, slider, _)) = &self.zoom_slider {
            slider.update(cx, |slider, cx| {
                if slider.values().first() != Some(&f64::from(level)) {
                    slider.set_value(vec![f64::from(level)], cx);
                }
            });
        }
    }

    pub(crate) fn pane_focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub(crate) fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible {
            self.start_watch(cx);
            // A tab coming back keeps its selection and scroll (B19).
            let view = self.view_state();
            self.load_restoring(self.location.clone(), view, cx);
        } else {
            self.menu = None;
            self.band = None;
            self.column_resize = None;
            self.watcher = None;
            self.watch_task = None;
            self.forget_cloud();
            self.forget_git();
            #[cfg(target_os = "linux")]
            self.stop_media();
        }
    }

    /// Set by the workspace, which also clears it when the pane goes anywhere.
    pub(crate) fn set_page_name(&mut self, name: Option<&'static str>) {
        self.page_name = name;
    }

    pub(crate) fn tab_title(&self) -> String {
        if self.is_computer() {
            return crate::volumes::computer_label();
        }
        if let Some(crumbs) = self.gallery_crumbs() {
            return crumbs
                .last()
                .map(|(_, label, _)| label.clone())
                .unwrap_or_default();
        }
        if let Some(name) = self.library_name() {
            return name.to_owned();
        }
        if let Some((root, label)) = &self.share_root
            && *root == self.location
        {
            return label.clone();
        }
        folder_label(&self.location)
    }

    pub(crate) fn focus_listing(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.list_focus, cx);
    }

    /// The header's search field filters the current folder as you type (plan §5 "Search").
    fn make_search(name: &str, cx: &mut Context<Self>) -> (Entity<SearchField>, Subscription) {
        // The trailing inset keeps a long placeholder clear of the "Ctrl+F" hint that
        // `render_search` draws over the field's end.
        let search = cx.new(|_| {
            SearchField::new(format!("Search {name}"))
                .placeholder(format!("Search {name}"))
                .trailing_inset(SEARCH_HINT_INSET)
        });
        let sub = cx.subscribe(&search, |this, _, ev: &SearchChanged, cx| {
            // While results are shown, typing edits the next query (Enter runs it); clearing
            // the field (Escape) goes back to the folder.
            if this.field_searches() {
                if ev.query.is_empty() {
                    this.end_search(cx);
                }
                // The chips follow what is typed.
                cx.notify();
                return;
            }
            this.listing.set_filter(&ev.query);
            this.schedule_typed_search(ev.query.clone(), cx);
            this.scroll.scroll_to_item(0, ScrollStrategy::Top);
            this.publish(cx);
            cx.notify();
        });
        (search, sub)
    }

    pub fn location(&self) -> &Path {
        &self.location
    }

    pub fn entries(&self) -> &[Entry] {
        self.listing.entries()
    }

    pub fn is_loading(&self) -> bool {
        self.listing.loading
    }

    pub fn list_focus(&self) -> FocusHandle {
        self.list_focus.clone()
    }

    pub fn view_mode(&self) -> ViewMode {
        self.settings.mode
    }

    /// Replace the listing wholesale (benchmarks and tests).
    pub fn set_entries(&mut self, entries: Vec<Entry>, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.generation += 1;
        self.listing.clear();
        self.listing.loading = false;
        self.listing.add_batch(entries);
        self.clear_problem();
        cx.notify();
    }

    /// Merge entries in at their sorted positions (watch batches, plan §4.4).
    pub fn insert_entries(&mut self, new: Vec<Entry>, cx: &mut Context<Self>) {
        self.listing.add_batch(new);
        cx.notify();
    }

    pub fn scroll_to(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.scroll.scroll_to_item(ix, ScrollStrategy::Top);
        cx.notify();
    }

    /// Switch view (benchmarks, tests, D-Bus).
    pub fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if self.is_trash() && mode == ViewMode::Columns {
            return;
        }
        if self.settings.mode == mode {
            return;
        }
        self.settings.mode = mode;
        self.view_fades += 1;
        self.scrollbar.cancel();
        self.band = None;
        self.column_resize = None;
        if mode == ViewMode::Columns {
            self.refresh_columns(cx);
        }
        if mode == ViewMode::Gallery {
            self.select_gallery_first();
        }
        let cursor = self.listing.cursor_index();
        self.save_settings(cx);
        self.after_selection(cursor, cx);
        self.load_media(cx);
    }

    /// The selected thumbnail and the preview describe the same item on entry to Gallery view.
    fn select_gallery_first(&mut self) {
        if self.listing.selection_len() == 0 && !self.listing.is_empty() {
            self.listing.select_only(0);
        }
    }

    fn opts(&self) -> ListOptions {
        ListOptions {
            show_hidden: self.show_hidden,
            rules: self.hidden_rules.clone(),
        }
    }

    /// The hidden-item settings or a folder's Ctrl+H choice changed (S1): relist if what this
    /// pane shows changed.
    fn hidden_changed(&mut self, cx: &mut Context<Self>) {
        self.folders_hidden_changed(cx);
        let Some(shown) = crate::hidden::shown(&self.location, cx) else {
            return;
        };
        let rules = crate::hidden::rules(cx);
        self.listing.set_hidden_last(crate::hidden::prefs(cx).last);
        if shown != self.show_hidden || !Arc::ptr_eq(&rules, &self.hidden_rules) {
            let keep = self.selected_paths();
            self.load(self.location.clone(), keep, cx);
        } else {
            cx.notify();
        }
    }

    /// Start streaming `location`. `select` is applied as soon as those items arrive.
    fn load(&mut self, location: PathBuf, select: Vec<PathBuf>, cx: &mut Context<Self>) {
        // The folder a library sits in is the library's, until the pane goes to it by itself.
        if let Some(library) = self.library.take().filter(|_| location == self.location) {
            if (self.searching.as_ref())
                .is_some_and(|run| run.recent == Some(search::Recents::Library))
            {
                self.library = Some(library);
                let unlisted = |path: &PathBuf| self.listing.find(path).is_none();
                self.pending_select = select.into_iter().filter(unlisted).collect();
                self.read_library(cx);
                return;
            }
            let library = library.library;
            if library.save_to != location {
                self.load(library.save_to.clone(), Vec::new(), cx);
            }
            self.open_library(library, select, cx);
            return;
        }
        self.cancel.store(true, Ordering::Relaxed);
        self.scrollbar.cancel();
        self.parent_row = false;
        // Going anywhere (or back to `~` itself) leaves My Computer.
        self.computer = None;
        self.gallery = None;
        // Leaving a search (or going anywhere from it) restores the folder's own view.
        let was_searching = self
            .searching
            .take()
            .map(|run| run.cancel.store(true, Ordering::Relaxed))
            .is_some();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        self.share_call = None;
        self.generation += 1;
        let generation = self.generation;
        let same_place = location == self.location && self.generation > 1;
        crate::thumbnails::forget_pending(cx);
        let open = self.tree_to_keep();
        self.tree.again = if same_place { open } else { Vec::new() };
        self.watches_tree = false;
        self.listing.clear();
        self.draft_marks.clear();
        self.forget_cloud();
        if !same_place {
            self.forget_git();
        }
        self.pending_updates.clear();
        self.listing.loading = true;
        self.slow_load = false;
        // B18: GPUI has no busy cursor shape, so a slow folder gets a busy strip instead.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SLOW_LOAD).await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation && this.listing.loading {
                    this.slow_load = true;
                    cx.notify();
                }
            });
        })
        .detach();
        self.clear_problem();
        self.server_bar = None;
        self.location = location.clone();
        self.share_root = network::share_root(&location, cx);
        self.on_share = self.share_root.is_some() || network::on_network_volume(&location, cx);
        self.pending_select = select;
        self.pending_scroll = None;
        self.renaming = None;
        self.free = None;
        self.refresh_free(cx);
        self.menu = None;
        self.file_prompt = None;
        self.network_dialog = None;
        self.sign_in_replaces = None;
        self.band = None;
        self.column_resize = None;
        self.typeahead.0.clear();
        // Frecency for the command palette's jump-to-folder (not the Trash).
        if !same_place && location != xx_desktop::places::trash_files_dir() {
            crate::visits::visit(&location, cx);
        }
        if !same_place {
            self.folder_type = None;
        }
        if !same_place || was_searching {
            // A new folder, or the end of a search: its own view properties, no filter.
            if let Some(v) = cx.try_global::<Views>() {
                let settings = folder_settings(&v.0, &location, &crate::settings::general(cx));
                self.settings = self.typed(settings, &v.0);
            }
            self.listing.set_filter("");
            self.listing.clear_facets();
        }
        // A new folder gets a new field (its placeholder names the folder). After a search in
        // the same folder the field stays, so it keeps the keyboard.
        if !same_place {
            let (search, sub) = Self::make_search(&folder_label(&location), cx);
            self.search = search;
            self.search_mounted.set(false);
            self._search_sub = sub;
        }
        self.listing.set_sort(self.settings.sort);
        // This folder's Ctrl+H choice and the hidden-item rules (S1).
        if let Some(shown) = crate::hidden::shown(&location, cx) {
            self.show_hidden = shown;
        }
        self.hidden_rules = crate::hidden::rules(cx);
        self.listing.set_hidden_last(crate::hidden::prefs(cx).last);
        if self.is_trash() {
            if self.settings.mode == ViewMode::Columns {
                self.settings.mode = ViewMode::List;
            }
            if let Some(watcher) = &mut self.watcher {
                watcher.set_dirs(std::iter::empty());
            }
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.list_trash(generation, cx);
            self.publish(cx);
            if !same_place {
                cx.emit(PaneEvent::LocationChanged);
            }
            cx.notify();
            return;
        }
        // While drafting, the folder the drafted one really is (a new one has none).
        let watched = crate::drafts::real_path(&location, cx);
        if let Some(w) = self.watcher.as_mut()
            && self.visible
        {
            w.set_dirs(watched.as_deref());
        }
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        if self.settings.mode == ViewMode::Columns {
            self.refresh_columns(cx);
        }
        if let Some(draft) = crate::drafts::active(cx) {
            self.load_drafted(draft, generation, cx);
            self.publish(cx);
            if !same_place {
                cx.emit(PaneEvent::LocationChanged);
            }
            cx.notify();
            return;
        }

        let (tx, rx) = async_channel::unbounded::<Vec<Entry>>();
        let opts = self.opts();
        let mime = cx.try_global::<Desktop>().map(|d| d.mime.clone());
        let list_cancel = cancel.clone();
        let (done_tx, done_rx) = async_channel::bounded::<std::io::Result<()>>(1);
        let listed_at = location.clone();
        let watching = self.watcher.as_ref().map(DirWatcher::placed);
        let work = move || {
            if let Some(watching) = watching {
                watching.wait(WATCH_WAIT);
            }
            let result = xx_core::fs::list_dir_streaming(&listed_at, &opts, |mut batch| {
                if list_cancel.load(Ordering::Relaxed) {
                    return false;
                }
                // Typing (and sniffing names no glob knows) happens here, off the UI thread.
                for e in &mut batch {
                    annotate(e, mime.as_deref());
                }
                tx.send_blocking(batch).is_ok()
            });
            let _ = done_tx.send_blocking(result);
        };
        if self.on_share {
            // A thread of its own, never joined: a hung server keeps it, not the shared pool
            // (N9). After a while the bar says the server isn't responding. Tests list on the
            // executor instead: gpui's test scheduler fails a test that a thread of its own
            // wakes, and their shares are temporary folders that answer at once.
            if cfg!(test) {
                cx.background_spawn(async move { work() }).detach();
            } else {
                self.share_call = xx_core::worker::start("xxplorer-share-listing", work).ok();
            }
            self.watch_for_silence(generation, cx);
        } else {
            cx.background_spawn(async move { work() }).detach();
        }
        cx.spawn(async move |this, cx| {
            while let Ok(batch) = rx.recv().await {
                let current = this
                    .update(cx, |this, cx| {
                        if this.generation != generation {
                            return false;
                        }
                        crate::tags::see(&batch, cx);
                        let first = this.listing.is_empty();
                        this.listing.add_batch(batch);
                        this.apply_pending_select();
                        if first {
                            this.publish(cx);
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !current {
                    return;
                }
            }
            let result = done_rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(std::io::Error::other("The listing stopped")));
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.listing.loading = false;
                this.server_answered(cx);
                match result {
                    Ok(()) => {
                        this.note_volume(cx);
                        this.note_server(cx);
                        this.match_contents(cx);
                    }
                    Err(e) => this.listing_failed(&e, cx),
                }
                this.apply_pending_select();
                if !this.open_again(cx) {
                    this.pending_select.clear();
                }
                this.apply_pending_scroll();
                let updates = std::mem::take(&mut this.pending_updates);
                this.apply_updates(updates, cx);
                if this.generation != generation {
                    return;
                }
                if std::mem::take(&mut this.select_first)
                    && this.listing.selection_len() == 0
                    && !this.listing.is_empty()
                {
                    this.listing.select_only(0);
                }
                if this.settings.mode == ViewMode::Gallery {
                    this.select_gallery_first();
                }
                this.measure_children(cx);
                this.count_hidden(cx);
                this.load_media(cx);
                this.follow_cloud(cx);
                this.follow_file_progress(cx);
                this.follow_git(cx);
                this.publish(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.publish(cx);
        if !same_place {
            cx.emit(PaneEvent::LocationChanged);
        }
        cx.notify();
    }

    /// Count each folder's items in the background for "14 items" (plan §3.2 icon view; the
    /// Size column too, S4). `folder_sizes.rs` decides when.
    fn count_directories(&self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        if dirs.is_empty() {
            return;
        }
        let generation = self.generation;
        let cancel = self.cancel.clone();
        let opts = self.opts();
        let (tx, rx) = async_channel::unbounded::<Vec<(PathBuf, u32)>>();
        cx.background_spawn(async move {
            let mut out = Vec::new();
            let mut last = Instant::now();
            for d in dirs {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(n) = count_visible(&d, &opts) {
                    out.push((d, n));
                }
                if last.elapsed() > Duration::from_millis(100) {
                    last = Instant::now();
                    if tx.send_blocking(std::mem::take(&mut out)).is_err() {
                        return;
                    }
                }
            }
            let _ = tx.send_blocking(out);
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Ok(counts) = rx.recv().await {
                let counts: HashMap<PathBuf, u32> = counts.into_iter().collect();
                let alive = this
                    .update(cx, |this, cx| {
                        if this.generation != generation {
                            return false;
                        }
                        if this.settings.sort.folder_size != xx_core::config::FolderSize::Items {
                            return false;
                        }
                        // Sorting by size sorts folders by what they show (S4).
                        let by_size = this.settings.sort.key == SortKey::Column(Column::Size);
                        this.listing.update_entries(|e| match counts.get(&e.path) {
                            Some(&n) => {
                                e.child_count = Some(n);
                                by_size
                            }
                            None => false,
                        });
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !alive {
                    return;
                }
            }
        })
        .detach();
    }

    /// Whether a shown column, or the sort, needs media and document metadata.
    fn wants_media(&self) -> bool {
        matches!(self.settings.sort.key, SortKey::Column(c) if c.is_media())
            || (self.settings.mode == ViewMode::List
                && self.settings.columns.iter().any(|c| c.is_media()))
    }

    /// Read media and document metadata (`xx-meta`) for the files that don't have it yet, in
    /// the background, only while a media column is shown or sorted on. Shown items go
    /// first, in display order; results arrive every 100 ms and re-sort a media sort.
    fn load_media(&mut self, cx: &mut Context<Self>) {
        self.load_owners(cx);
        if !self.wants_media() || self.listing.loading {
            return;
        }
        let job = |e: &Entry| -> Option<(PathBuf, xx_meta::Format)> {
            if e.is_dir || e.media.is_some() {
                return None;
            }
            xx_meta::format(&e.display_name, e.mime.as_deref()).map(|f| (e.path.clone(), f))
        };
        let mut todo: Vec<(PathBuf, xx_meta::Format)> =
            self.listing.entries().iter().filter_map(job).collect();
        let shown: HashSet<PathBuf> = todo.iter().map(|(p, _)| p.clone()).collect();
        self.listing.update_entries(|e| {
            if !shown.contains(&e.path)
                && let Some(t) = job(e)
            {
                todo.push(t);
            }
            false
        });
        if todo.is_empty() {
            return;
        }
        self.media_cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        self.media_cancel = cancel.clone();
        let pane_cancel = self.cancel.clone();
        let generation = self.generation;
        let (tx, rx) = async_channel::unbounded::<Vec<(PathBuf, Arc<xx_core::Media>)>>();
        cx.background_spawn(async move {
            // Video and big PDFs wait on helper programs: a few readers at once.
            const WORKERS: usize = 4;
            let next = std::sync::atomic::AtomicUsize::new(0);
            let out = std::sync::Mutex::new((Vec::new(), Instant::now()));
            let stop = || cancel.load(Ordering::Relaxed) || pane_cancel.load(Ordering::Relaxed);
            std::thread::scope(|s| {
                for _ in 0..WORKERS.min(todo.len()) {
                    s.spawn(|| {
                        while !stop() {
                            let Some((path, format)) =
                                todo.get(next.fetch_add(1, Ordering::Relaxed))
                            else {
                                return;
                            };
                            // A file gone or unreadable counts as read: nothing to show.
                            let media = xx_meta::Cache::global()
                                .get(path, *format)
                                .unwrap_or_default();
                            let mut out = out.lock().unwrap_or_else(|e| e.into_inner());
                            out.0.push((path.clone(), media));
                            if out.1.elapsed() > Duration::from_millis(100) {
                                out.1 = Instant::now();
                                let batch = std::mem::take(&mut out.0);
                                drop(out);
                                if tx.send_blocking(batch).is_err() {
                                    cancel.store(true, Ordering::Relaxed);
                                }
                            }
                        }
                    });
                }
            });
            let rest = std::mem::take(&mut out.lock().unwrap_or_else(|e| e.into_inner()).0);
            if !rest.is_empty() {
                let _ = tx.send_blocking(rest);
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Ok(batch) = rx.recv().await {
                let found: HashMap<PathBuf, Arc<xx_core::Media>> = batch.into_iter().collect();
                let alive = this
                    .update(cx, |this, cx| {
                        if this.generation != generation {
                            return false;
                        }
                        let by_media = matches!(
                            this.listing.sort().key,
                            SortKey::Column(c) if c.is_media()
                        );
                        this.listing.update_entries(|e| match found.get(&e.path) {
                            Some(m) if e.media.is_none() => {
                                e.media = Some(m.clone());
                                by_media
                            }
                            _ => false,
                        });
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !alive {
                    return;
                }
            }
        })
        .detach();
    }

    fn apply_pending_select(&mut self) {
        if self.pending_select.is_empty() {
            return;
        }
        let mut first = None;
        let mut any = false;
        for p in &self.pending_select {
            if let Some(ix) = self.listing.find(p) {
                if !any {
                    self.listing.clear_selection();
                    any = true;
                }
                let found = &self.listing.entries()[ix].path;
                if !self.listing.is_selected(found) {
                    self.listing.toggle(ix);
                }
                first = first.or(Some(ix));
            }
        }
        // A restored view brings back its scroll offset instead (B19).
        if let Some(ix) = first
            && self.pending_scroll.is_none()
        {
            self.scroll
                .scroll_to_item(self.scroll_row(ix), ScrollStrategy::Center);
        }
    }

    fn apply_updates(&mut self, updates: Vec<Update>, cx: &mut Context<Self>) {
        // A drafted folder is listed again whole: the disk's paths aren't the draft's.
        if self.is_trash() || self.drafting(cx) {
            if !updates.is_empty() && !self.listing.loading {
                self.load(self.location.clone(), self.selected_paths(), cx);
            }
            return;
        }
        if self.listing.loading {
            // Replay after the stream so an older batch can't reinsert or duplicate a path.
            self.pending_updates.extend(updates);
            return;
        }
        let mut folders_moved = false;
        let mut dirs = Vec::new();
        // By folder: the one on show first, then those open in place.
        let mut changes: BTreeMap<PathBuf, Vec<(PathBuf, Option<Entry>)>> = BTreeMap::new();
        for u in updates {
            match u {
                Update::Rescan(dir) if self.library_lists(&dir) => {
                    self.read_library_folder(dir, cx);
                }
                Update::Rescan(dir) if dir == self.location => {
                    let keep = self.selected_paths();
                    self.load(self.location.clone(), keep, cx);
                    return;
                }
                Update::Rescan(dir) => {
                    if self.listing.is_open(&dir) || self.changed_while_listing(&dir) {
                        self.open_in_place(dir, cx);
                    }
                }
                Update::Entry(path, None) if self.library_lists(&path) => {
                    self.read_library_folder(path, cx);
                }
                Update::Entry(path, entry) => {
                    if path == self.location && entry.is_none() {
                        // The folder we show was deleted, moved away or unmounted.
                        self.location_gone(cx);
                        return;
                    }
                    let Some(folder) = path.parent().map(Path::to_owned) else {
                        continue;
                    };
                    if self.changed_while_listing(&folder) || !self.lists_folder(&folder) {
                        continue;
                    }
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    // A folder added, renamed or removed here changes the Folders tree.
                    folders_moved |= entry.as_ref().is_none_or(|e| e.is_dir);
                    self.cloud_item_changed(&path);
                    self.git_item_changed();
                    let shown = entry.and_then(|mut e| {
                        let (hidden, shown) =
                            hidden_entry_state(&folder, &name, e.is_dir, e.hidden, &self.opts());
                        // Shown hidden items are drawn translucent (B10): dotfiles are
                        // marked already, `.hidden` names and patterns here.
                        e.hidden = hidden;
                        shown.then_some(*e)
                    });
                    if let Some(e) = &shown
                        && e.is_dir
                    {
                        dirs.push(e.path.clone());
                    }
                    changes.entry(folder).or_default().push((path, shown));
                }
            }
        }
        if !changes.is_empty() {
            // UI-25: a new or changed item glows, once it is listed at all. When very many
            // change at once it would point at nothing.
            let count = changes.values().map(Vec::len).sum::<usize>();
            let glow = self.visible && count <= fresh::MOST;
            let mut glowing = Vec::new();
            for (folder, changes) in changes {
                // Its own folder's news can have closed it.
                if !self.lists_folder(&folder) {
                    continue;
                }
                if folder != self.location {
                    // Its row says how much is in it.
                    dirs.push(folder.clone());
                }
                self.listing.apply(&folder, changes, |e, old| {
                    // Keep the badge until it has been asked about again.
                    if let Some(old) = old {
                        e.cloud = old.cloud.clone();
                    }
                    let before = old.map(|old| (old.modified, old.size));
                    if glow && let Some(new) = fresh::news(before, (e.modified, e.size)) {
                        glowing.push((e.path.clone(), new));
                    }
                });
            }
            for (path, new) in glowing {
                self.mark_fresh(path, new, cx);
            }
            if folders_moved {
                self.folders_changed(cx);
            }
            self.drop_rename_if_gone(cx);
            // An item renamed here comes back under its new name: select it again.
            if !self.pending_select.is_empty()
                && self
                    .pending_select
                    .iter()
                    .any(|p| self.listing.find(p).is_some())
            {
                self.apply_pending_select();
                self.pending_select.clear();
            }
            self.measure_folders(dirs, cx);
            self.load_media(cx);
            self.refresh_free(cx);
            self.publish(cx);
            cx.notify();
        }
    }

    pub(crate) fn selected_paths(&self) -> Vec<PathBuf> {
        // On My Computer and the Gallery `~`'s listing is hidden: nothing in it can be acted
        // on by keys.
        if self.covered() {
            return Vec::new();
        }
        self.outermost_selected()
    }

    /// Publish this window's location and selection for the D-Bus `Locations` call.
    fn publish(&self, cx: &mut Context<Self>) {
        // Format (D-Bus `Locations`): location, item count ("…" suffix while loading), then the
        // selected paths, tab-separated.
        // While searching, the location is `search:FOLDER?QUERY`.
        // On My Computer: `computer:`, the items on the page.
        let location = match &self.searching {
            Some(run) if run.recent.is_some() => run.text.clone(),
            // `#baloo` or `#plocate` when an index answered.
            Some(run) => format!(
                "search:{}?{}{}",
                self.location.display(),
                run.text,
                match &run.source {
                    search::Source::Index { backend, .. } => format!("#{}", backend.token()),
                    _ => String::new(),
                }
            ),
            None => self.location.display().to_string(),
        };
        let mut line = match self
            .gallery_location(cx)
            .or_else(|| self.computer_location(cx))
        {
            Some((location, n, loading)) => {
                format!("{location}\t{n}{}", if loading { "…" } else { "" })
            }
            None => format!(
                "{location}\t{}{}",
                self.listing.len(),
                if self.listing.loading { "…" } else { "" }
            ),
        };
        for p in self.selected_paths() {
            line.push('\t');
            line.push_str(&p.display().to_string());
        }
        crate::publish(cx.entity_id(), line, cx);
        self.note_view(cx);
    }

    // --- view properties -------------------------------------------------------------------

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        // Search results have a view of their own (a list with paths) that isn't the folder's.
        if self.is_searching() {
            cx.notify();
            return;
        }
        let (dir, settings) = (self.location.clone(), self.settings.clone());
        if cx.has_global::<Views>() {
            cx.update_global::<Views, _>(|v, _| {
                v.0.set(&dir, settings);
                if let Err(e) = v.0.save() {
                    tracing::warn!("saving view properties: {e}");
                }
            });
        }
        cx.notify();
    }

    fn apply_view_settings(&mut self, cx: &mut Context<Self>) {
        let views = &cx.global::<Views>().0;
        let seen = std::mem::replace(&mut self.views_seen, views.pushes());
        // Search results keep their own view, and so does each pane: another one's changes to
        // this folder's saved view wait until it is opened again. Only the sorting rules, which
        // are settings, always reach them.
        if self.is_searching() || !views.reaches(&self.location, seen) {
            let rules = crate::settings::general(cx);
            let mut sort = xx_core::SortSpec {
                natural: rules.natural_sort,
                case_sensitive: rules.case_sensitive,
                folder_size: rules.folder_size,
                ..self.settings.sort
            };
            if !self.is_searching() && !views.has_own(&self.location) {
                sort.folders_first = rules.folders_first;
            }
            if sort != self.settings.sort {
                let sizes_changed = sort.folder_size != self.settings.sort.folder_size;
                self.settings.sort = sort;
                self.listing.set_sort(sort);
                self.columns.resort(sort);
                if sizes_changed {
                    self.folder_size_changed(cx);
                }
                cx.notify();
            }
            return;
        }
        let settings = folder_settings(views, &self.location, &crate::settings::general(cx));
        let settings = self.typed(settings, views);
        if self.settings == settings {
            return;
        }
        let mode_changed = self.settings.mode != settings.mode;
        let sizes_changed = self.settings.sort.folder_size != settings.sort.folder_size;
        self.settings = settings;
        if sizes_changed {
            self.folder_size_changed(cx);
        }
        self.column_resize = None;
        self.band = None;
        self.listing.set_sort(self.settings.sort);
        if mode_changed && self.settings.mode == ViewMode::Columns {
            self.refresh_columns(cx);
        } else {
            self.columns.resort(self.settings.sort);
        }
        if mode_changed && self.settings.mode == ViewMode::Gallery {
            self.select_gallery_first();
        }
        self.after_selection(self.listing.cursor_index(), cx);
    }

    /// `settings` with the type this folder was recognised as (V21), while it still opens in
    /// the view for new folders.
    fn typed(&self, mut settings: ViewSettings, views: &xx_core::ViewStore) -> ViewSettings {
        if let Some(folder_type) = self.folder_type
            && views.is_new(&self.location)
            && !self.is_trash()
        {
            folder_type.apply(&mut settings);
        }
        settings
    }

    /// V21: a folder with no view of its own that is mostly pictures, music or videos opens
    /// in that type's view, when Settings ▸ View ▸ New folders allows it. Not saved: the
    /// folder keeps following its contents until its view is changed.
    fn match_contents(&mut self, cx: &mut Context<Self>) {
        if !crate::settings::general(cx).match_contents
            || self.folder_type.is_some()
            || self.is_searching()
            || self.is_trash()
            || self.covered()
            || !cx
                .try_global::<Views>()
                .is_some_and(|v| v.0.is_new(&self.location))
        {
            return;
        }
        let files = self
            .listing
            .entries()
            .iter()
            .filter(|e| !e.is_dir && !FolderType::is_sidecar(&e.display_name))
            .map(
                |e| match xx_meta::format(&e.display_name, e.mime.as_deref()) {
                    Some(xx_meta::Format::Image) => Some(FolderType::Pictures),
                    Some(xx_meta::Format::Audio) => Some(FolderType::Music),
                    Some(xx_meta::Format::Video) => Some(FolderType::Videos),
                    _ => None,
                },
            );
        let Some(folder_type) = FolderType::detect(files) else {
            return;
        };
        self.folder_type = Some(folder_type);
        let mut settings = self.settings.clone();
        folder_type.apply(&mut settings);
        self.show_settings(settings, false, cx);
    }

    /// Optimise this folder for `folder_type` (V21): its view, columns and sort, saved as
    /// the folder's own.
    fn set_folder_type(&mut self, folder_type: FolderType, cx: &mut Context<Self>) {
        let mut settings = self.settings.clone();
        folder_type.apply(&mut settings);
        self.folder_type = None;
        self.show_settings(settings, true, cx);
    }

    /// Show the folder in `settings`, saved as its own or not.
    fn show_settings(&mut self, settings: ViewSettings, save: bool, cx: &mut Context<Self>) {
        let mode_changed = self.settings.mode != settings.mode;
        self.settings = settings;
        if mode_changed {
            self.view_fades += 1;
            self.scrollbar.cancel();
        }
        self.band = None;
        self.column_resize = None;
        self.listing.set_sort(self.settings.sort);
        if mode_changed && self.settings.mode == ViewMode::Columns {
            self.refresh_columns(cx);
        } else {
            self.columns.resort(self.settings.sort);
        }
        if mode_changed && self.settings.mode == ViewMode::Gallery {
            self.select_gallery_first();
        }
        let cursor = self.listing.cursor_index();
        if save {
            self.save_settings(cx);
        } else {
            cx.notify();
        }
        self.after_selection(cursor, cx);
        self.load_media(cx);
    }

    fn set_sort_key(&mut self, key: SortKey, cx: &mut Context<Self>) {
        self.settings.sort = self.settings.sort.clicked(key);
        self.apply_sort(cx);
    }

    fn apply_sort(&mut self, cx: &mut Context<Self>) {
        self.listing.set_sort(self.settings.sort);
        self.columns.resort(self.settings.sort);
        let cursor = self.listing.cursor_index();
        self.save_settings(cx);
        self.after_selection(cursor, cx);
        self.load_media(cx);
    }

    /// The Mac's trackpad gestures (MAC-A7).
    fn trackpad(&self, pane: gpui::Div, p: Palette, cx: &Context<Self>) -> gpui::Div {
        let turning = self.swipe.turning().filter(|(turn, _)| match turn {
            gestures::Turn::Back => self.history.can_go_back(),
            gestures::Turn::Forward => self.history.can_go_forward(),
        });
        pane.relative()
            .on_scroll_wheel(cx.listener(|this, e: &gpui::ScrollWheelEvent, window, cx| {
                if !crate::plasma::mac(cx).swipe_pages || cx.has_active_drag() {
                    return;
                }
                let before = this.swipe;
                let sideways = this.settings.mode == ViewMode::Columns
                    && this.columns.scrolls_sideways()
                    || this.settings.mode == ViewMode::Gallery;
                let delta = e.delta.pixel_delta(window.line_height());
                let turn = this.swipe.scroll(e.touch_phase, delta, sideways);
                match turn {
                    Some(gestures::Turn::Back) => this.go_back(&GoBack, window, cx),
                    Some(gestures::Turn::Forward) => this.go_forward(&GoForward, window, cx),
                    None => {}
                }
                if before.turning() != this.swipe.turning() {
                    cx.notify();
                }
            }))
            .on_pinch(cx.listener(|this, e: &gpui::PinchEvent, _, cx| {
                let levels = this.pinch.levels(e.phase, e.delta);
                if levels != 0 {
                    this.zoom(levels, cx);
                }
            }))
            .on_mouse_pressure(
                cx.listener(|this, e: &gpui::MousePressureEvent, window, cx| {
                    let force = e.stage == gpui::PressureStage::Force;
                    if force
                        && !this.force_clicked
                        && this.listing.selection_len() > 0
                        && !cx.has_active_drag()
                    {
                        this.toggle_quick_look(window, cx);
                    }
                    this.force_clicked = force;
                }),
            )
            .when_some(turning, |pane, (turn, far)| {
                let far = far.min(1.);
                let arrow = div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .opacity(far)
                    .child(
                        div()
                            .size(px(44.))
                            .rounded_full()
                            .border_1()
                            .border_color(p.border)
                            .bg(if far >= 1. {
                                p.accent
                            } else {
                                p.elevated_surface
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(
                                match turn {
                                    gestures::Turn::Back => "chevron-left",
                                    gestures::Turn::Forward => "chevron-right",
                                },
                                20.,
                                if far >= 1. { p.accent_text } else { p.text },
                            )),
                    );
                let edge = px(-44. + 60. * far);
                pane.child(gpui::deferred(match turn {
                    gestures::Turn::Back => arrow.left(edge),
                    gestures::Turn::Forward => arrow.right(edge),
                }))
            })
    }

    fn zoom(&mut self, delta: i32, cx: &mut Context<Self>) {
        if let Some((level, _)) = self.gallery_zoom() {
            let level = (i32::from(level) + delta).max(0) as usize;
            self.set_gallery_zoom(level, cx);
            return;
        }
        let was = self.zoom_sizes();
        if self.settings.zoom(delta) {
            self.ease_zoom_from(was, cx);
            let cursor = self.listing.cursor_index();
            self.save_settings(cx);
            self.after_selection(cursor, cx);
        }
    }

    fn reset_view_zoom(&mut self, cx: &mut Context<Self>) {
        if !self.reset_gallery_zoom(cx) {
            let was = self.zoom_sizes();
            self.settings.reset_zoom();
            self.ease_zoom_from(was, cx);
            self.save_settings(cx);
        }
    }

    fn toggle_column(&mut self, c: Column, cx: &mut Context<Self>) {
        self.settings.toggle_column(c);
        self.save_settings(cx);
        self.load_media(cx);
    }

    // --- navigation ----------------------------------------------------------------------

    pub fn navigate(&mut self, to: PathBuf, cx: &mut Context<Self>) {
        self.navigate_and_select(to, Vec::new(), cx);
    }

    /// Go to `dir` and select `items` once they're listed (Show in folder, `--select`).
    pub fn navigate_and_select(
        &mut self,
        dir: PathBuf,
        items: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        // Home, from a page that covers it.
        if dir == self.location && self.page_name.is_some() {
            cx.emit(PaneEvent::LocationChanged);
        }
        // Going to the folder a search or Recent view sits in shows the folder itself.
        if dir == self.location && (self.is_searching() || self.covered()) {
            if self.library.is_some() {
                self.history.leave(self.visit());
                self.library = None;
            }
            self.load(dir, items, cx);
            return;
        }
        // A saved path (a bookmark, a restored tab, Recent) on a share that isn't mounted:
        // mount it first (N15).
        if dir != self.location
            && let Some((server, inside)) = network::unmounted_share(&dir)
        {
            self.remount_first = Some((server, inside, false));
            cx.notify();
            return;
        }
        if dir == self.location {
            if !items.is_empty() {
                self.pending_select = items;
                self.apply_pending_select();
                // An item that isn't listed yet (just published; the watcher hasn't reported
                // it) is selected when it arrives.
                let listed = self
                    .pending_select
                    .iter()
                    .all(|p| self.listing.find(p).is_some());
                if !self.listing.loading && listed {
                    self.pending_select.clear();
                }
                self.publish(cx);
                cx.notify();
            }
            return;
        }
        self.history.leave(self.visit());
        self.load(dir, items, cx);
    }

    /// Back to the previous folder with its selection and scroll as they were left (B19).
    /// Whether a page (My Computer, the Gallery, Flash) covers `~`'s listing.
    fn covered(&self) -> bool {
        self.is_computer() || self.is_gallery() || self.page_name.is_some()
    }

    fn go_back(&mut self, _: &GoBack, _: &mut Window, cx: &mut Context<Self>) {
        // Inside a Gallery album, Back goes up to the album that holds it.
        if self.gallery_up(cx) {
            return;
        }
        let came_from = self.location.clone();
        if let Some(mut prev) = self.history.back(self.visit()) {
            if prev.view.selection.is_empty() {
                // Nothing was selected there: select the folder we came out of, as Dolphin
                // does.
                prev.view.selection = vec![came_from];
            }
            self.load_visit(prev, cx);
        }
    }

    /// Right-click on Back or Forward (UI-11): the folders that way, the nearest first.
    fn open_history_menu(
        &mut self,
        back: bool,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (visits, libraries): (Vec<PathBuf>, Vec<Option<String>>) = if back {
            (self.history.back_visits())
                .map(|v| (v.path.clone(), v.library.clone()))
                .unzip()
        } else {
            (self.history.forward_visits())
                .map(|v| (v.path.clone(), v.library.clone()))
                .unzip()
        };
        if visits.is_empty() {
            return;
        }
        let prefix = if back {
            "history-back"
        } else {
            "history-forward"
        };
        let items = history_labels(&visits, &xx_desktop::xdg::home())
            .into_iter()
            .zip(libraries)
            .take(HISTORY_MENU)
            .enumerate()
            .map(|(i, (folder, library))| {
                let (label, icon) = match library {
                    Some(name) => (name, "icons/folder-tree.svg"),
                    None => (folder, "icons/folder.svg"),
                };
                MenuItem::new(format!("{prefix}:{}", i + 1), label).icon(icon)
            })
            .collect();
        self.show_menu(items, Vec::new(), position, window, cx);
        self.header_menu = true;
    }

    /// `steps` Back or Forward steps at once, from the history menu.
    fn jump_history(&mut self, back: bool, steps: usize, cx: &mut Context<Self>) {
        let came_from = self.location.clone();
        let visit = self.visit();
        let to = if back {
            self.history.jump_back(visit, steps)
        } else {
            self.history.jump_forward(visit, steps)
        };
        if let Some(mut to) = to {
            if back && to.view.selection.is_empty() && came_from.parent() == Some(&to.path) {
                // As Back does: select the folder we came out of.
                to.view.selection = vec![came_from];
            }
            self.load_visit(to, cx);
        }
    }

    fn go_forward(&mut self, _: &GoForward, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(next) = self.history.forward(self.visit()) {
            self.load_visit(next, cx);
        }
    }

    fn go_up(&mut self, _: &GoUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.can_go_up() && !self.gallery_up(cx) {
            self.go_up_selecting(cx);
        }
    }

    fn can_go_up(&self) -> bool {
        if self.is_gallery() {
            self.can_go_up_in_gallery()
        } else {
            !self.is_computer()
                && !self.is_trash()
                && self.library.is_none()
                && self.location.parent().is_some()
        }
    }

    fn go_up_selecting(&mut self, cx: &mut Context<Self>) {
        if let Some(parent) = self.location.parent().map(Path::to_path_buf) {
            let child = self.location.clone();
            self.navigate_and_select(parent, vec![child], cx);
        }
    }

    fn toggle_hidden(&mut self, _: &ToggleHidden, _: &mut Window, cx: &mut Context<Self>) {
        self.set_show_hidden(!self.show_hidden, cx);
    }

    /// Ctrl+H: remembered for this folder (or every folder) and saved; every pane it affects
    /// relists through [`Shell::hidden_changed`]. Without the global (tests), this pane only.
    fn set_show_hidden(&mut self, on: bool, cx: &mut Context<Self>) {
        if crate::hidden::set_shown(&self.location.clone(), on, cx) {
            return;
        }
        self.show_hidden = on;
        let keep = self.selected_paths();
        self.load(self.location.clone(), keep, cx);
    }

    fn reload(&mut self, _: &Reload, _: &mut Window, cx: &mut Context<Self>) {
        let keep = self.selected_paths();
        // Sizes inside are measured again (S4): a file deep down may have grown.
        xx_core::folder_size::cache().forget_within(&self.location);
        crate::places::set(xx_desktop::places::read(), cx);
        self.load(self.location.clone(), keep, cx);
    }

    // --- opening ---------------------------------------------------------------------------

    fn open_entry(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.listing.entries().get(ix).cloned() else {
            return;
        };
        if browsable_folder(&entry) {
            self.navigate(entry.path, cx);
        } else if entry.is_alias {
            self.open_alias(entry.path, window, cx);
        } else {
            self.file_or_archive(entry.path, window, cx);
        }
    }

    fn alias_at(&self, path: &Path) -> bool {
        (self.listing.entries().iter()).any(|entry| entry.is_alias && entry.path == path)
    }

    fn open_selected(&mut self, _: &OpenSelected, window: &mut Window, cx: &mut Context<Self>) {
        if self.on_parent_row() {
            self.go_up_selecting(cx);
            return;
        }
        let selected = self.listing.selected_entries();
        let mut folders = selected
            .iter()
            .filter(|e| browsable_folder(e))
            .map(|e| e.path.clone());
        if let Some(dir) = folders.next() {
            if self.attached {
                for path in folders {
                    cx.emit(PaneEvent::OpenTab {
                        path,
                        foreground: false,
                    });
                }
            }
            self.select_first = self.settings.mode == ViewMode::Columns;
            self.navigate(dir, cx);
            return;
        }
        if let [entry] = selected.as_slice()
            && entry.is_alias
        {
            let alias = entry.path.clone();
            self.open_alias(alias, window, cx);
            return;
        }
        // Several aliases go to their apps as they are: the system follows them.
        let files: Vec<PathBuf> = selected.iter().map(|e| e.path.clone()).collect();
        if files.len() == 1 {
            self.file_or_archive(files.into_iter().next().unwrap(), window, cx);
        } else {
            for path in files {
                open_file(&path, cx);
            }
        }
    }

    fn open_selection_in_tab(&mut self, _: &OpenInTab, _: &mut Window, cx: &mut Context<Self>) {
        if !self.attached {
            return;
        }
        let mut foreground = true;
        for entry in self
            .listing
            .selected_entries()
            .into_iter()
            .filter(|e| browsable_folder(e))
        {
            cx.emit(PaneEvent::OpenTab {
                path: entry.path.clone(),
                foreground,
            });
            foreground = false;
        }
    }

    fn middle_open(&self, ix: usize, cx: &mut Context<Self>) {
        if self.attached
            && let Some(entry) = self.listing.entries().get(ix)
            && browsable_folder(entry)
        {
            cx.stop_propagation();
            cx.emit(PaneEvent::MiddleOpen(entry.path.clone()));
        }
    }

    fn open_with(&mut self, app_id: &str, files: Vec<PathBuf>, cx: &mut Context<Self>) {
        let shell = cx.weak_entity();
        crate::openers::open(
            app_id,
            files,
            Some(self.location.clone()),
            cx,
            move |why, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.status_notice(format!("Could not open · {why}"), cx);
                });
            },
        );
    }

    fn launch_entry(
        &mut self,
        entry: xx_desktop::apps::DesktopEntry,
        files: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let cwd = Some(self.location.clone());
        cx.background_spawn(async move {
            let token = xx_sys::activation::request_token(&entry.id);
            let opts = xx_desktop::launch::Launch {
                cwd,
                activation_token: token,
                app_id: entry.id.clone(),
            };
            if let Err(e) = xx_desktop::launch::launch(&entry, &files, &opts) {
                tracing::warn!("launching {}: {e}", entry.id);
            }
        })
        .detach();
    }

    /// "Open Claude Here" and "Open ChatGPT Here", for the apps that are installed.
    fn assistant_items(cx: &App) -> Vec<MenuItem> {
        let Some(desktop) = cx.try_global::<crate::Desktop>() else {
            return Vec::new();
        };
        xx_desktop::assistants::Assistant::ALL
            .into_iter()
            .filter(|a| xx_desktop::assistants::installed(&desktop.apps, *a))
            .map(|a| {
                let item = MenuItem::new(format!("assistant:{}", a.token()), a.menu_label());
                match crate::openers::assistant_picture(a, cx) {
                    Some(picture) => item.image(picture),
                    None => item,
                }
            })
            .collect()
    }

    /// Start Claude or ChatGPT on `dir` (a new Code session, or a new task in that project).
    fn open_assistant(
        &mut self,
        assistant: xx_desktop::assistants::Assistant,
        dir: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let Some(apps) = cx.try_global::<crate::Desktop>().map(|d| d.apps.clone()) else {
            return;
        };
        let task = cx.background_spawn(async move {
            let token = xx_sys::activation::request_token(assistant.token());
            xx_desktop::assistants::open(&apps, assistant, &dir, token)
        });
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                let _ = this.update(cx, |this, cx| {
                    this.status_notice(
                        format!("Could not open {} · {error}", assistant.name()),
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    fn open_terminal(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let terminal = crate::settings::terminal(cx);
        let task = cx.background_spawn(async move {
            let token = xx_sys::activation::request_token("terminal");
            crate::openers::open_terminal(&dir, terminal, token)
        });
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                let _ = this.update(cx, |this, cx| {
                    this.status_notice(format!("Could not open terminal · {error}"), cx);
                });
            }
        })
        .detach();
    }

    fn copy_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let text = paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    }

    // --- selection -----------------------------------------------------------------------

    /// Row of the scroll list that shows item `ix` (icon view rows hold several items).
    fn scroll_row(&self, ix: usize) -> usize {
        if let Some(lines) = self.lines() {
            return self.line_to_show(&lines, ix);
        }
        match self.settings.mode {
            ViewMode::Icons => ix / self.grid().cols.max(1),
            ViewMode::List | ViewMode::Columns | ViewMode::Gallery => ix,
        }
    }

    fn after_selection(&mut self, ix: Option<usize>, cx: &mut Context<Self>) {
        self.parent_row = false;
        self.sync_groups(cx);
        if let Some(ix) = ix {
            self.scroll
                .scroll_to_item(self.scroll_row(ix), ScrollStrategy::Nearest);
        }
        self.publish(cx);
        #[cfg(target_os = "macos")]
        self.follow_in_panel(cx);
        cx.notify();
    }

    fn click_item(
        &mut self,
        ix: usize,
        e: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.list_focus, cx);
        let m = e.modifiers();
        // A click in the gallery's strip shows the item; a double click opens it.
        let single = self.settings.mode != ViewMode::Gallery && crate::settings::single_click(cx);
        // In single-click mode the second click of a habitual double-click is ignored: the
        // first already opened the item, and the second would land in the new folder (B14).
        if single && e.click_count() > 1 {
            return;
        }
        if m.control {
            self.listing.toggle(ix);
        } else if m.shift {
            self.listing.select_range_to(ix);
        } else if !(e.click_count() == 2 && self.listing.selection_len() > 1) {
            self.listing.select_only(ix);
        }
        let opens = if single {
            e.click_count() == 1
        } else {
            e.click_count() == 2
        };
        if opens && !m.control && !m.shift {
            self.open_entry(ix, window, cx);
        }
        self.after_selection(None, cx);
    }

    /// The selection toggle on an item's icon (single-click mode, B14): select or deselect it
    /// without opening it, as Ctrl+click does.
    pub(super) fn toggle_item(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.list_focus, cx);
        self.listing.toggle(ix);
        self.after_selection(None, cx);
    }

    /// The list and column views' row height and icon size at this zoom, in this theme; on
    /// the way there while a zoom eases (B26).
    fn row_size(&self) -> (f32, f32) {
        let (row, icon) = self.settings.row_size_for(if crate::theme::mac() {
            Rows::Mac
        } else if crate::theme::panels() {
            Rows::Panels
        } else if crate::theme::dense() {
            Rows::Dense
        } else {
            Rows::Normal
        });
        // S31: compact density shortens every theme's rows.
        let row = if crate::theme::compact() {
            crate::theme::compact_row(row, icon)
        } else {
            row
        };
        match self.zooming() {
            Some((t, from)) => (
                crate::motion::lerp(from.row.0, row, t),
                crate::motion::lerp(from.row.1, icon, t),
            ),
            None => (row, icon),
        }
    }

    /// The icon view's icon size, on the way there while a zoom eases (B26).
    pub(super) fn icon_size(&self) -> f32 {
        let icon = self.settings.icon_size();
        match self.zooming() {
            Some((t, from)) => crate::motion::lerp(from.icon, icon, t),
            None => icon,
        }
    }

    /// The sizes the views show now, for a zoom about to change them.
    fn zoom_sizes(&self) -> ZoomSizes {
        ZoomSizes {
            row: self.row_size(),
            icon: self.icon_size(),
        }
    }

    /// Ease from `was` to the zoom just set (B26), unless motion is off.
    fn ease_zoom_from(&mut self, was: ZoomSizes, cx: &mut Context<Self>) {
        self.zoom_motion =
            crate::motion::duration(|m| m.normal_ms, cx).map(|duration| ZoomMotion {
                from: was,
                duration,
                start: Instant::now(),
            });
    }

    /// How far a zoom has eased (0 to 1) and where it started, while it does.
    fn zooming(&self) -> Option<(f32, ZoomSizes)> {
        let motion = self.zoom_motion.as_ref()?;
        let t = motion.start.elapsed().as_secs_f32() / motion.duration.as_secs_f32();
        (t < 1.).then(|| (crate::motion::ease_out(t), motion.from))
    }

    /// Visible rows in the active view (PageUp/PageDown).
    fn page_rows(&self) -> usize {
        let h = crate::scale::units(self.view_bounds.size.height);
        let row = match self.settings.mode {
            ViewMode::Icons => self.grid().row_h,
            ViewMode::Gallery => self.gallery_grid().row_h,
            ViewMode::List | ViewMode::Columns => self.row_size().0,
        };
        ((h / row).floor() as usize).saturating_sub(1).max(1)
    }

    fn move_cursor(&mut self, m: Move, extend: bool, cx: &mut Context<Self>) {
        let n = self.listing.len();
        let mode = self.settings.mode;
        let cols = if mode == ViewMode::Icons {
            self.grid().cols.max(1) as isize
        } else {
            1
        };
        if !extend && self.move_over_parent_row(m, cols as usize, cx) {
            return;
        }
        if n == 0 {
            return;
        }
        let page = self.page_rows() as isize * cols;
        if let Some(lines) = self.lines() {
            let rows = match m {
                Move::Up => Some(-1),
                Move::Down => Some(1),
                Move::PageUp => Some(-(self.page_rows() as isize)),
                Move::PageDown => Some(self.page_rows() as isize),
                _ => None,
            };
            if let Some(rows) = rows {
                let ix = self.row_from_cursor(&lines, rows);
                self.listing.go_to(ix, extend);
                self.after_selection(Some(ix), cx);
                return;
            }
        }
        let ix = match (m, mode) {
            (Move::Left, ViewMode::Columns) => {
                if !extend {
                    self.go_up_selecting(cx);
                }
                return;
            }
            (Move::Right, ViewMode::Columns) => {
                if !extend
                    && let [e] = self.listing.selected_entries().as_slice()
                    && browsable_folder(e)
                {
                    let dir = e.path.clone();
                    self.select_first = true;
                    self.navigate(dir, cx);
                }
                return;
            }
            (Move::Left | Move::Right, ViewMode::List) => {
                if !extend {
                    self.tree_row_key(matches!(m, Move::Right), cx);
                }
                return;
            }
            (Move::Left, _) => self.listing.step(-1, extend),
            (Move::Right, _) => self.listing.step(1, extend),
            (Move::Up, _) => self.listing.step(-cols, extend),
            (Move::Down, _) => self.listing.step(cols, extend),
            (Move::PageUp, _) => self.listing.step(-page, extend),
            (Move::PageDown, _) => self.listing.step(page, extend),
            (Move::First, _) => {
                self.listing.go_to(0, extend);
                Some(0)
            }
            (Move::Last, _) => {
                self.listing.go_to(n - 1, extend);
                Some(n - 1)
            }
        };
        self.after_selection(ix, cx);
    }

    fn on_list_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.covered() {
            return;
        }
        self.hide_item_tip(cx);
        if self.renaming.is_some() {
            // Typing goes to the name being edited, not to type-ahead.
            return;
        }
        let ks = &e.keystroke;
        if ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform {
            return;
        }
        let Some(ch) = ks
            .key_char
            .as_deref()
            .filter(|c| !c.chars().any(char::is_control))
        else {
            return;
        };
        if self.typeahead.1.elapsed() > Duration::from_millis(1000) {
            self.typeahead.0.clear();
        }
        if ch == " " && self.typeahead.0.is_empty() {
            self.toggle_quick_look(window, cx);
            cx.stop_propagation();
            return;
        }
        // S20: typing can go to the header field (filter), and on to a search.
        if crate::settings::general(cx).typing != xx_core::config::Typing::Select
            && !self.field_searches()
        {
            let text = format!("{}{ch}", self.search.read(cx).query());
            self.search
                .update(cx, |field, cx| field.set_query(text.clone(), cx));
            self.listing.set_filter(&text);
            self.publish(cx);
            self.focus_search(window, cx);
            self.schedule_typed_search(text, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        self.typeahead.0.push_str(ch);
        self.typeahead.1 = Instant::now();
        if let Some(ix) = self.listing.find_prefix(&self.typeahead.0) {
            self.listing.select_only(ix);
            self.after_selection(Some(ix), cx);
        }
        cx.stop_propagation();
    }

    /// Esc: the selection goes first, then the filter, as in Dolphin (B21).
    fn clear_selection_or_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.listing.selection_len() > 0 || !self.listing.is_filtered() {
            self.listing.clear_selection();
        } else {
            self.listing.clear_facets();
            self.listing.set_filter("");
            self.search.update(cx, |s, cx| s.set_query("", cx));
        }
        window.focus(&self.list_focus, cx);
        self.after_selection(None, cx);
    }

    // --- context menus ---------------------------------------------------------------------

    fn sort_menu(&self) -> MenuItem {
        let s = self.settings.sort;
        let mut items: Vec<MenuItem> = std::iter::once(SortKey::Name)
            .chain(self.settings.columns.iter().copied().map(SortKey::Column))
            .map(|k| MenuItem::new(sort_id(k), k.label()).checked(s.key == k))
            .collect();
        items.push(MenuItem::new("sort:desc", "Descending").checked(s.descending));
        let folders_first_allowed = s.key.allows_folders_first();
        items.push(
            MenuItem::new("sort:folders-first", "Folders first")
                .checked(folders_first_allowed && s.folders_first)
                .disabled(!folders_first_allowed),
        );
        MenuItem::new("sort", "Sort by").submenu(items)
    }

    fn group_menu(&self) -> MenuItem {
        let grouped = self.settings.group;
        let shows = matches!(self.settings.mode, ViewMode::List | ViewMode::Icons);
        let mut items = vec![MenuItem::new("group:none", "None").checked(grouped.is_none())];
        items.extend(GroupBy::offered().map(|by| {
            MenuItem::new(format!("group:{}", by.token()), by.label()).checked(grouped == Some(by))
        }));
        MenuItem::new("group", "Group by")
            .submenu(items)
            .disabled(!shows)
    }

    fn view_menu(&self, cx: &App) -> MenuItem {
        let m = self.settings.mode;
        let global = cx.try_global::<Views>().is_some_and(|v| v.0.is_global());
        let style = cx
            .try_global::<crate::IconPrefs>()
            .map(|p| p.style)
            .unwrap_or_default();
        MenuItem::new("view", "View").submenu(vec![
            MenuItem::new("view:list", "List")
                .shortcut(pick("Ctrl+1", ""))
                .checked(m == ViewMode::List),
            MenuItem::new("view:icons", "Icons")
                .shortcut(pick("Ctrl+2", ""))
                .checked(m == ViewMode::Icons),
            MenuItem::new("view:columns", "Columns")
                .shortcut(pick("Ctrl+3", ""))
                .checked(m == ViewMode::Columns),
            MenuItem::new("view:gallery", "Gallery")
                .shortcut(pick("Ctrl+4", ""))
                .checked(m == ViewMode::Gallery),
            MenuItem::new("view:thumbnails", "Thumbnails")
                .checked(self.shows_thumbnails())
                .disabled(m == ViewMode::Gallery),
            MenuItem::new("zoom-in", "Zoom in").shortcut(pick("Ctrl+=", "")),
            MenuItem::new("zoom-out", "Zoom out").shortcut(pick("Ctrl+−", "")),
            MenuItem::new("zoom-reset", "Reset zoom").shortcut(pick("Ctrl+0", "")),
            MenuItem::new("icons", "Icon style").submenu(
                xx_core::IconStyle::ALL
                    .iter()
                    .map(|s| {
                        MenuItem::new(format!("icons:{}", s.token()), s.label())
                            .checked(*s == style)
                    })
                    .collect(),
            ),
            self.folder_type_menu(),
            MenuItem::new("view:global", "Use these settings for all folders").checked(global),
            // S15: Dolphin's "Apply to all sub-folders"; nothing to do while one view is used
            // for all folders, or for search results.
            MenuItem::new("view:below", "Apply to all sub-folders")
                .disabled(global || self.is_searching() || self.covered()),
            // S16: Finder's "Use as Defaults".
            MenuItem::new("view:as-default", "Use as default for new folders")
                .disabled(self.is_searching() || self.covered() || self.is_trash()),
        ])
    }

    /// V21: Explorer's "Optimise this folder for", checked when the view is a type's.
    fn folder_type_menu(&self) -> MenuItem {
        let current = FolderType::of(&self.settings);
        MenuItem::new("folder-type", "Optimise for")
            .submenu(
                FolderType::ALL
                    .iter()
                    .map(|t| {
                        MenuItem::new(format!("folder-type:{}", t.token()), t.label())
                            .checked(current == Some(*t))
                    })
                    .collect(),
            )
            .disabled(self.is_searching() || self.covered() || self.is_trash())
    }

    /// What most people seldom use, one level down (UI-6): the assistants, Analyze disk
    /// usage, Connect via SFTP, Add to Gallery. A lone one stays at the top level.
    fn tools_menu(items: Vec<MenuItem>) -> Vec<MenuItem> {
        if items.len() < 2 {
            return items;
        }
        vec![
            MenuItem::new("tools", "Tools")
                .icon("icons/sliders.svg")
                .submenu(items),
        ]
    }

    /// On the Mac too, through the loopback NFS bridge (MAC-N5).
    fn sftp_menu_item() -> Option<MenuItem> {
        Some(MenuItem::new("connect-sftp", "Connect via SFTP…").icon("icons/globe.svg"))
    }

    fn columns_menu(&self) -> MenuItem {
        let item = |c: &Column| {
            MenuItem::new(col_id(*c), c.label()).checked(self.settings.columns.contains(c))
        };
        // Settings' list for new folders (S17) offers the same.
        let mut items: Vec<MenuItem> = Column::choosable(self.is_trash())
            .iter()
            .map(item)
            .collect();
        // Read from inside the files, in the background, only while shown.
        items.push(
            MenuItem::new("columns:media", "Media and documents")
                .submenu(Column::MEDIA.iter().map(item).collect()),
        );
        MenuItem::new("columns", "Columns").submenu(items)
    }

    /// The "More options" (⋯) menu in the header.
    fn open_more_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let toolbar = MenuItem::new("toolbar", "Toolbar").submenu(self.toolbar_menu(None, cx));
        let mut items = vec![
            self.view_menu(cx),
            self.sort_menu(),
            self.group_menu(),
            toolbar,
        ];
        if self.field_searches() {
            items.insert(
                0,
                MenuItem::new("save-search", "Save search…")
                    .icon("icons/search.svg")
                    // A saved search looks in one folder.
                    .disabled(self.searches_library(cx)),
            );
            let options = self.search_options_menu(cx);
            items.insert(
                1,
                MenuItem::new("search-options", "Search options").submenu(options),
            );
        }
        if self.attached {
            let split = if self.in_split {
                "Close split view"
            } else {
                "Split view"
            };
            items.push(MenuItem::new("split-view", split).shortcut("F3"));
            if self.in_split {
                items.push(MenuItem::new("in-step", "Keep panes in step").checked(self.in_step));
            }
            items.push(MenuItem::new("new-window", "New window").shortcut(pick("Ctrl+N", "")));
            items.push(
                MenuItem::new("downloads", "Downloads")
                    .icon("icons/download.svg")
                    .shortcut(pick("Ctrl+Shift+Y", "")),
            );
            items.push(
                MenuItem::new("analyze-disk-usage", "Analyze disk usage")
                    .icon("icons/treemap.svg")
                    .shortcut(pick("Ctrl+Shift+U", "")),
            );
            items.extend(Self::sftp_menu_item());
        }
        if self.settings.mode == ViewMode::List {
            items.push(self.columns_menu());
        }
        items.push(
            MenuItem::new("hidden", "Show hidden files")
                .shortcut(pick("Ctrl+H", ""))
                .checked(self.show_hidden),
        );
        items.push(MenuItem::new("select-all", "Select all").shortcut(pick("Ctrl+A", "")));
        items.push(
            MenuItem::new("invert-selection", "Invert selection")
                .shortcut(pick("Ctrl+Shift+A", "")),
        );
        items.push(
            MenuItem::new("select-matching", "Select matching…").shortcut(pick("Ctrl+S", "")),
        );
        if self.attached {
            items.push(MenuItem::separator());
            items.push(MenuItem::new("settings", "Settings…").shortcut(pick("Ctrl+Shift+,", "")));
            items.push(
                MenuItem::new("shortcuts", "Keyboard shortcuts").shortcut(pick("Ctrl+?", "")),
            );
            items.push(MenuItem::new("about", "About xxplorer"));
        }
        self.show_menu(items, Vec::new(), position, window, cx);
    }

    fn open_keyboard_item_menu(
        &mut self,
        _: &ShowItemMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected = self
            .listing
            .cursor_index()
            .filter(|&ix| self.listing.is_selected(&self.listing.entries()[ix].path))
            .or_else(|| {
                self.listing
                    .selected_entries()
                    .first()
                    .and_then(|e| self.listing.index_of(&e.path))
            });
        let anchor = selected
            .and_then(|ix| self.item_anchor(ix))
            .unwrap_or_else(|| self.view_bounds.center());
        self.open_menu(selected, anchor, window, cx);
    }

    /// List header right-click: choose columns (Dolphin parity).
    fn open_header_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = match self.columns_menu().children {
            c if !c.is_empty() => c,
            _ => return,
        };
        self.show_menu(items, Vec::new(), position, window, cx);
    }

    fn open_menu(
        &mut self,
        ix: Option<usize>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.list_focus, cx);
        let terminal_dir = ix
            .and_then(|ix| self.listing.entries().get(ix))
            .filter(|entry| entry.is_dir)
            .map(|entry| entry.path.clone())
            .unwrap_or_else(|| self.location.clone());
        if let Some(ix) = ix {
            let path = self.listing.entries()[ix].path.clone();
            if !self.listing.is_selected(&path) {
                self.listing.select_only(ix);
            }
        } else {
            self.listing.clear_selection();
        }
        let targets = self.selected_paths();
        if self.is_trash() {
            self.show_menu(
                self.trash_menu(!targets.is_empty()),
                targets,
                position,
                window,
                cx,
            );
            return;
        }
        let desktop = cx.global::<Desktop>().clone();
        let mut items = Vec::new();
        if targets.is_empty() {
            items.extend(Self::creation_menu(cx));
            items.push(
                MenuItem::new("paste-files", "Paste")
                    .icon("icons/copy.svg")
                    .shortcut(pick("Ctrl+V", "")),
            );
            // LAB-12, an experiment.
            #[cfg(unix)]
            items.push(MenuItem::new("paste-from", "Paste from Another Computer…"));
            items.push(MenuItem::separator());
            items.push(
                MenuItem::new("terminal", "Open Terminal Here")
                    .icon("icons/terminal.svg")
                    .shortcut("Shift+F4"),
            );
            let mut tools = Self::assistant_items(cx);
            #[cfg(target_os = "macos")]
            if crate::settings::terminal(cx).tab_service().is_some() {
                tools.push(MenuItem::new("terminal-tab", "Open in a Terminal Tab"));
            }
            tools.push(
                MenuItem::new("analyze-disk-usage", "Analyze disk usage")
                    .icon("icons/treemap.svg")
                    .shortcut(pick("Ctrl+Shift+U", "")),
            );
            if self.attached {
                tools.extend(Self::sftp_menu_item());
            }
            items.extend(Self::tools_menu(tools));
            items.push(MenuItem::new("copy-path-here", "Copy location").icon("icons/link.svg"));
            items.push(MenuItem::new("select-all", "Select all").shortcut(pick("Ctrl+A", "")));
            items.push(MenuItem::separator());
            items.push(self.sort_menu());
            items.push(self.group_menu());
            items.push(self.view_menu(cx));
            items.push(
                MenuItem::new("hidden", "Show hidden files")
                    .shortcut(pick("Ctrl+H", ""))
                    .checked(self.show_hidden),
            );
        } else {
            // Groups and icons follow design/ContextMenu.dc.html: open, clipboard and naming,
            // organising, then Move to Trash on its own in the danger colour.
            items.push(
                MenuItem::new("open", "Open")
                    .icon("icons/file.svg")
                    .shortcut("Enter"),
            );
            // V4: a link's original; an item's own folder in a result list (search, Recents,
            // Tags); a link pointed elsewhere, a broken one above all.
            if let [entry] = self.listing.selected_entries().as_slice() {
                if entry.is_alias || entry.is_symlink {
                    items.push(
                        MenuItem::new("show-original", alias::SHOW)
                            .icon("icons/search.svg")
                            .shortcut(pick("Ctrl+Alt+R", "")),
                    );
                } else if self.is_searching() {
                    items.push(
                        MenuItem::new(
                            "show-original",
                            pick("Open file location", "Show in Enclosing Folder"),
                        )
                        .icon("icons/folder.svg")
                        .shortcut(pick("Ctrl+Alt+R", "")),
                    );
                }
                let shortcut = cfg!(windows) && entry.is_alias;
                if (entry.is_symlink || shortcut) && !self.is_trash() {
                    items.push(
                        MenuItem::new(
                            "repoint-link",
                            if shortcut {
                                "Change target…"
                            } else {
                                "Repoint link…"
                            },
                        )
                        .icon("icons/link.svg"),
                    );
                }
            }
            if package_contents_target(&targets).is_some() {
                items.push(MenuItem::new(
                    "show-package-contents",
                    "Show Package Contents",
                ));
            }
            if self.attached
                && self
                    .listing
                    .selected_entries()
                    .iter()
                    .any(|e| browsable_folder(e))
            {
                items.push(
                    MenuItem::new("new-tab", "Open in new tab")
                        .icon("icons/plus.svg")
                        .shortcut(pick("Ctrl+Enter", "")),
                );
                items.push(
                    MenuItem::new("open-new-window", "Open in new window")
                        .icon("icons/maximize.svg"),
                );
            }
            if xview::eligible(&self.listing.selected_entries(), cx) {
                items.push(MenuItem::new(xview::MENU_ID, xview::LABEL).icon("icons/image.svg"));
            }
            // Open with: apps for the first target's type (shared by all targets).
            let mut apps = (self.listing.selected_entries().first()).map_or_else(Vec::new, |e| {
                let mime = (e.mime.as_deref().map(str::to_owned))
                    .unwrap_or_else(|| desktop.mime.guess(&e.path, e.is_dir));
                crate::openers::menu_items(&e.path, &mime, cx)
            });
            // Any installed app, as Dolphin's "Other Application…" offers (B11).
            if !apps.is_empty() {
                apps.push(MenuItem::separator());
            }
            apps.push(MenuItem::new("open-with-other", "Other application…"));
            items.push(
                MenuItem::new("open-with", "Open with")
                    .icon("icons/grid.svg")
                    .submenu(apps),
            );
            items.extend(self.mount_menu(&targets));
            items.extend(self.flash_menu(&targets, cx));
            items.push(MenuItem::new("terminal", "Open Terminal Here").icon("icons/terminal.svg"));
            let mut tools = Self::assistant_items(cx);
            #[cfg(target_os = "macos")]
            if crate::settings::terminal(cx).tab_service().is_some() {
                tools.push(MenuItem::new("terminal-tab", "Open in a Terminal Tab"));
            }
            // Connect via SFTP isn't here: it asks for a server and has nothing to do with the
            // folder clicked. The empty space's menu has it.
            if targets.len() == 1 && targets[0].is_dir() {
                tools.push(
                    MenuItem::new("analyze-disk-usage", "Analyze disk usage")
                        .icon("icons/treemap.svg"),
                );
                if !crate::gallery::roots(cx).contains(&targets[0]) {
                    tools.push(
                        MenuItem::new("gallery-add", "Add to Gallery").icon("icons/image.svg"),
                    );
                }
            }
            items.extend(Self::tools_menu(tools));
            // Extract Here and Extract ▸ next to the other ways in (plan-extract §2.1).
            items.extend(archives::extract_menu(&self.listing.selected_entries()));
            items.extend(conversion::menu(&self.listing.selected_entries(), cx));
            // A Mac has it in Quick Actions.
            #[cfg(not(target_os = "macos"))]
            if !self.is_trash()
                && self
                    .listing
                    .selected_entries()
                    .iter()
                    .all(|e| !e.online_only)
            {
                items.extend(pictures::menu(&targets));
            }
            #[cfg(target_os = "linux")]
            items.extend(self.wallpaper_print_items(&targets, cx));
            items.push(MenuItem::separator());
            items.push(
                MenuItem::new("cut-files", "Cut")
                    .icon("icons/scissors.svg")
                    .shortcut(pick("Ctrl+X", "")),
            );
            items.push(
                MenuItem::new("copy-files", "Copy")
                    .icon("icons/copy.svg")
                    .shortcut(pick("Ctrl+C", "")),
            );
            items.push(
                MenuItem::new("copy-path", "Copy path")
                    .icon("icons/link.svg")
                    .shortcut(pick("Shift+Ctrl+C", "")),
            );
            if cfg!(target_os = "macos") {
                items.push(MenuItem::new("copy-url", "Copy as file URL").icon("icons/link.svg"));
            }
            // Files go on My Computer's Pinned files (folders are pinned as places).
            if let [file] = targets.as_slice()
                && !file.is_dir()
            {
                items.push(if crate::pinned::is_pinned(file, cx) {
                    MenuItem::new("unpin-file", "Unpin from My Computer").icon("icons/monitor.svg")
                } else {
                    MenuItem::new("pin-file", "Pin to My Computer").icon("icons/monitor.svg")
                });
            }
            items.push(
                MenuItem::new("rename-files", "Rename…")
                    .icon("icons/pencil.svg")
                    .shortcut("F2"),
            );
            items.push(MenuItem::new("duplicate-files", "Duplicate here").icon("icons/copy.svg"));
            if !self.is_trash() && !self.is_searching() && !self.covered() {
                items.push(
                    MenuItem::new("folder-with-selection", "New folder with selection")
                        .icon("icons/folder.svg")
                        .shortcut(pick("Ctrl+Alt+N", "")),
                );
            }
            if cfg!(any(target_os = "macos", windows)) && !self.is_searching() && !self.covered() {
                items.push(
                    MenuItem::new("make-alias", alias::MAKE)
                        .icon("icons/link.svg")
                        .shortcut(""),
                );
            }
            items.push(archives::compress_menu());
            // MAC-D10: the item in each Time Machine backup, or, for an item in a backup, put
            // it back. Only when a backup disk is connected.
            #[cfg(target_os = "macos")]
            if let [entry] = self.listing.selected_entries().as_slice() {
                let (backups, data) = crate::volumes::time_machine();
                if let Some((from, _)) =
                    xx_sys::timemachine::original_of(&backups, &entry.path, &data)
                {
                    items.push(
                        MenuItem::new("tm-restore", format!("Restore from {}", from.label()))
                            .icon("icons/clock.svg"),
                    );
                } else {
                    let versions =
                        xx_sys::timemachine::versions(&backups, &entry.path, &data, |p| {
                            std::fs::symlink_metadata(p).is_ok()
                        });
                    if !versions.is_empty() {
                        items.push(
                            MenuItem::new("tm-versions", "Older Versions")
                                .icon("icons/clock.svg")
                                .submenu(
                                    versions
                                        .iter()
                                        .take(24)
                                        .map(|(backup, _)| {
                                            MenuItem::new(
                                                format!("tm-open:{}", backup.date),
                                                backup.label(),
                                            )
                                        })
                                        .collect(),
                                ),
                        );
                    }
                }
            }
            // MAC-E4: a copied card, or one a phone shows as a folder.
            if let [entry] = self.listing.selected_entries().as_slice()
                && browsable_folder(entry)
                && photo_import::card_of(&entry.path).is_some()
            {
                items
                    .push(MenuItem::new("import-photos", "Import Photos…").icon("icons/image.svg"));
            }
            // MAC-D7: a disk image of one folder, as Disk Utility's New Image from Folder.
            #[cfg(target_os = "macos")]
            if let [entry] = self.listing.selected_entries().as_slice()
                && browsable_folder(entry)
            {
                items.push(
                    MenuItem::new("disk-image", "New Disk Image…")
                        .icon("icons/drive.svg")
                        .submenu(
                            xx_sys::images::Format::ALL
                                .into_iter()
                                .map(|format| {
                                    MenuItem::new(
                                        format!("disk-image:{}", format.token()),
                                        format.label(),
                                    )
                                })
                                .collect(),
                        ),
                );
            }
            if cfg!(target_os = "macos")
                && !(self.listing.selected_entries().iter())
                    .any(|e| e.cloud.as_ref().is_some_and(|cloud| cloud.shared))
            {
                items.push(MenuItem::new("share-files", "Share…").icon("icons/share.svg"));
            }
            if let Some(send) = self.send_to_menu(cx) {
                items.push(send);
            }
            let mut organise = self.transfer_menus(&targets, cx);
            if targets.len() == 1 && targets[0].is_dir() {
                let placed = crate::places::get(cx)
                    .places
                    .iter()
                    .any(|p| p.target == PlaceTarget::Path(targets[0].clone()));
                organise.push(if placed {
                    MenuItem::new("place-remove", "Remove from Places").icon("icons/folder.svg")
                } else {
                    MenuItem::new("place-add", "Add to Places").icon("icons/folder.svg")
                });
                if !self.is_trash() {
                    organise.push(Self::libraries_menu(&targets[0], cx));
                }
            }
            organise.push(self.tags_menu(&targets, cx));
            #[cfg(target_os = "linux")]
            organise.extend(self.activities_menu(&targets));
            if !organise.is_empty() {
                items.push(MenuItem::separator());
                items.extend(organise);
            }
            let cloud = self.cloud_menu();
            if !cloud.is_empty() {
                items.push(MenuItem::separator());
                items.extend(cloud);
            }
            #[cfg(target_os = "macos")]
            {
                let actions = self.quick_actions(&targets, cx);
                if !actions.is_empty() {
                    items.push(MenuItem::separator());
                    items.extend(actions);
                }
            }
            let services = self.service_items(&targets, cx);
            if !services.is_empty() {
                items.push(MenuItem::separator());
                items.extend(services);
            }
            items.push(MenuItem::separator());
            #[cfg(target_os = "macos")]
            if let [app] = targets.as_slice()
                && uninstall::can_uninstall(app)
            {
                items.push(MenuItem::new("uninstall", "Uninstall…"));
            }
            items.push(
                MenuItem::new("trash-files", crate::words::MOVE_TO_TRASH)
                    .icon("icons/trash.svg")
                    .shortcut("Delete")
                    .destructive(true),
            );
            // S34: Delete beside it, when chosen (Dolphin's "Delete" item).
            if crate::settings::general(cx).show_delete {
                items.push(
                    MenuItem::new("delete-permanent", "Delete permanently")
                        .icon("icons/trash.svg")
                        .shortcut("Shift+Delete")
                        .destructive(true),
                );
            }
            // Several items get one summary with their combined size.
            items.push(MenuItem::separator());
            items.push(
                MenuItem::new("properties", crate::words::PROPERTIES)
                    .shortcut(pick("Alt+Enter", "")),
            );
        }
        // S34: what Settings ▸ Context menu turned off.
        crate::menu_choices::leave_out(&mut items, &crate::menu_choices::hidden_now(cx));
        self.disable_refused(&mut items, &targets);
        self.show_menu(items, targets, position, window, cx);
        if let Some(menu) = &mut self.menu {
            menu.terminal_dir = Some(terminal_dir);
        }
    }

    /// Grey out what macOS would refuse whatever the permissions say (MAC-F9).
    fn disable_refused(&self, items: &mut [MenuItem], targets: &[PathBuf]) {
        use xx_core::access::{Need, refused_by_system};
        let adds: &[&str] = &[
            "new-folder",
            "new-file-menu",
            "paste-files",
            "duplicate-files",
            "make-alias",
            "folder-with-selection",
        ];
        let removes: &[&str] = &["cut-files", "rename-files", "trash-files", "move-to"];
        // One is enough, and a huge selection needn't be looked through.
        let no_removing =
            (targets.iter().take(500)).any(|path| refused_by_system(path, Need::Remove).is_some());
        for item in items {
            let id = item.id.as_str();
            if self.protected && adds.contains(&id) || no_removing && removes.contains(&id) {
                item.disabled = true;
            }
        }
    }

    fn show_menu(
        &mut self,
        items: Vec<MenuItem>,
        targets: Vec<PathBuf>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = crate::keymap::mac_menu(items, cx);
        let menu = cx.new(|_| {
            ContextMenu::controlled(items, true)
                .min_width(260.)
                .anchor_at(position)
                .return_focus_to(&self.list_focus)
        });
        let picked = cx.subscribe_in(&menu, window, |this, _, ev: &ItemSelected, window, cx| {
            this.activate_menu_item(&ev.0, window, cx);
        });
        // mkit emits CheckedChanged instead of ItemSelected for checkable items.
        let checked = cx.subscribe_in(&menu, window, |this, _, ev: &CheckedChanged, window, cx| {
            this.activate_menu_item(&ev.0, window, cx);
        });
        let closed = cx.subscribe_in(&menu, window, |this, _, ev: &OpenChanged, window, cx| {
            if !ev.0 {
                this.close_menu(window, cx);
            }
        });
        // mkit's `ContextMenu::focus_handle` returns a detached handle until the menu has
        // rendered once (upstream bug), so ask for it on the next frame.
        let for_focus = menu.clone();
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let handle = for_focus.focus_handle(cx);
                window.focus(&handle, cx);
                tracing::debug!("context menu focused: {}", handle.is_focused(window));
            });
        });
        self.menu = Some(Menu {
            menu,
            targets,
            terminal_dir: None,
            drop_destination: None,
            pasted: None,
            sidebar: None,
            _subs: [picked, checked, closed],
        });
        self.publish(cx);
        cx.notify();
    }

    fn activate_menu_item(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.run_menu_item(id, window, cx);
        self.close_menu(window, cx);
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.header_menu = false;
        // "Rename…" has just focused the inline editor; taking focus back would commit it.
        if self.renaming.is_none() {
            window.focus(&self.list_focus, cx);
        }
        cx.notify();
    }

    /// Extract ▸ items, from the menu or their actions (bindable; no default keys, as in
    /// Dolphin): `targets` are the chosen archives.
    fn run_archive_item(
        &mut self,
        id: &str,
        targets: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match id {
            "extract-to" => {
                if let Some(source) = targets.into_iter().next() {
                    let charset = crate::settings::archives(cx).zip_encoding;
                    self.prompt_extract_options(source, Vec::new(), charset, window, cx);
                }
            }
            "extract-here" | "extract-here-trash" | "extract-folder" => {
                let prefs = crate::settings::archives(cx);
                let placement = if id == "extract-folder" {
                    Some(xx_ops::archive::Placement::Unique)
                } else {
                    archives::extract_here(prefs.extract_here)
                };
                // `trash_archive_after` makes plain Extract Here move the archive too.
                let trash = id == "extract-here-trash"
                    || (id == "extract-here" && prefs.trash_archive_after);
                for source in targets
                    .into_iter()
                    .filter(|p| xx_ops::archive::is_extractable_name(p))
                {
                    self.extract(source, placement, trash, window, cx);
                }
            }
            "archive-test" => {
                if let Some(source) = targets.into_iter().next() {
                    self.test_archive(source, crate::extract::read_options(cx), window, cx);
                }
            }
            "archive-browse" => {
                if let Some(source) = targets.into_iter().next() {
                    self.browse_archive(source, window, cx);
                }
            }
            _ => {}
        }
    }

    /// The selected archives, for the archive actions.
    fn selected_archives(&self) -> Vec<PathBuf> {
        self.selected_paths()
            .into_iter()
            .filter(|p| xx_ops::archive::is_extractable_name(p))
            .collect()
    }

    fn extract_here_action(
        &mut self,
        _: &ExtractHere,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let targets = self.selected_archives();
        self.run_archive_item("extract-here", targets, window, cx);
    }

    fn extract_to_action(&mut self, _: &ExtractTo, window: &mut Window, cx: &mut Context<Self>) {
        let targets = self.selected_archives();
        self.run_archive_item("extract-to", targets, window, cx);
    }

    fn test_archive_action(
        &mut self,
        _: &TestArchive,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let targets = self.selected_archives();
        self.run_archive_item("archive-test", targets, window, cx);
    }

    /// What the menu bar's Services menu would work on (MAC-S7): called after every frame too,
    /// so a huge selection is left to the context menu.
    #[cfg(target_os = "macos")]
    pub(crate) fn offer_to_services(&self) {
        let none = self.is_trash() || self.covered() || self.listing.selection_len() > 1_000;
        let selected = match none {
            true => Vec::new(),
            false => self.listing.selected_unordered().collect(),
        };
        xx_sys::services::offer(&selected);
    }

    /// What the Mac's menu bar shows for this pane (MAC-A3). Called after every frame, so
    /// nothing here may walk the folder.
    pub(crate) fn menu_state(&self) -> crate::menubar::Files {
        use crate::menubar::Selection;
        let archive = xx_ops::archive::is_extractable_name;
        let selection = match self.listing.selection_len() {
            0 => Selection::None,
            1 => {
                // Nearly always the item under the cursor, which needs no looking for.
                let entry = (self.listing.selected_unordered().next())
                    .and_then(|path| {
                        (self.listing.cursor_index())
                            .filter(|&ix| self.listing.entries()[ix].path == path)
                            .or_else(|| self.listing.index_of(path))
                    })
                    .map(|ix| &self.listing.entries()[ix]);
                Selection::One {
                    folder: entry.is_some_and(|e| e.is_dir && !is_package(&e.path)),
                    archive: entry.is_some_and(|e| !e.is_dir && archive(&e.path)),
                    link: entry.is_some_and(|e| e.is_alias || e.is_symlink),
                }
            }
            _ => Selection::Many {
                archives: self.listing.selected_unordered().any(archive),
            },
        };
        let sort = self.settings.sort;
        crate::menubar::Files {
            mode: self.settings.mode,
            selection,
            sort: std::iter::once(SortKey::Name)
                .chain(self.settings.columns.iter().copied().map(SortKey::Column))
                .map(|key| (sort_id(key), key.label().to_string()))
                .collect(),
            sorted_by: sort_id(sort.key),
            grouped_by: self.settings.group,
            can_group: matches!(self.settings.mode, ViewMode::List | ViewMode::Icons),
            thumbnails: self.shows_thumbnails(),
            descending: sort.descending,
            folders_first: (sort.key.allows_folders_first()).then_some(sort.folders_first),
            hidden: self.show_hidden,
            inspector: self.inspector_shown(),
            trash: self.is_trash(),
            back: self.history.can_go_back(),
            forward: self.history.can_go_forward(),
            up: self.can_go_up(),
        }
    }

    /// A command from the Mac's menu bar, on the selection as it is now.
    fn run_menu_command(
        &mut self,
        command: &crate::menubar::MenuCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(name) = command.0.strip_prefix("action:") {
            if let Ok(action) = cx.build_action(&format!("xxplorer::{name}"), None) {
                window.focus(&self.list_focus, cx);
                window.dispatch_action(action, cx);
            }
            return;
        }
        let targets = self.selected_paths();
        self.run_item(&command.0, targets, window, cx);
    }

    fn run_menu_item(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let targets = self
            .menu
            .as_ref()
            .map(|m| m.targets.clone())
            .unwrap_or_default();
        self.run_item(id, targets, window, cx);
    }

    fn run_item(
        &mut self,
        id: &str,
        targets: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(action) = id.strip_prefix("convert:") {
            self.convert_action(action, &targets, window, cx);
            return;
        }
        if id.starts_with("sb-") {
            if let Some(item) = self.menu.as_ref().and_then(|m| m.sidebar.clone()) {
                self.run_sidebar_item(id, item, window, cx);
            }
            return;
        }
        if let Some(pick) = id.strip_prefix("search-option:") {
            self.pick_search_option(pick, cx);
            return;
        }
        if let Some(pick) = id.strip_prefix("tool:") {
            self.pick_tool(pick, cx);
            return;
        }
        if let Some(pick) = id.strip_prefix("facet:") {
            self.pick_facet(pick, cx);
            return;
        }
        if id == "facets-clear" {
            self.clear_facets(cx);
            return;
        }
        #[cfg(target_os = "macos")]
        if let Some(pick) = id.strip_prefix("search-token:") {
            self.pick_search_token(pick, cx);
            return;
        }
        #[cfg(target_os = "macos")]
        if self.run_mac_service(id, &targets, cx) {
            return;
        }
        if self.run_gallery_item(id, &targets, window, cx) {
            return;
        }
        if id == "gallery-add" {
            if let Some(folder) = targets.first() {
                self.add_gallery_folder(folder.clone(), cx);
            }
            return;
        }
        if let Some(drive) = id.strip_prefix("flash-to:") {
            cx.emit(PaneEvent::Flash(crate::imager::Start {
                image: targets.first().cloned(),
                drive: (!drive.is_empty()).then(|| drive.to_owned()),
            }));
            return;
        }
        if id == "mount-image" {
            if let Some(image) = targets.first() {
                self.open_disk_image(image.clone(), None, window, cx);
            }
            return;
        }
        if id == "flash-drive" {
            cx.emit(PaneEvent::Flash(crate::imager::Start::default()));
            return;
        }
        if id == "format-drive" {
            self.prompt_format(None, window, cx);
            return;
        }
        if let Some(token) = id.strip_prefix("computer-section:") {
            self.toggle_computer_section(token, cx);
            return;
        }
        for (prefix, back) in [("history-back:", true), ("history-forward:", false)] {
            if let Some(steps) = id.strip_prefix(prefix).and_then(|n| n.parse().ok()) {
                self.jump_history(back, steps, cx);
                return;
            }
        }
        if let Some(path) = id
            .strip_prefix("crumb:")
            .and_then(|i| i.parse::<usize>().ok())
            .and_then(|i| self.folded_crumbs.get(i).cloned())
        {
            self.folded_crumbs.clear();
            self.navigate(path, cx);
            return;
        }
        if let Some(library) = id.strip_prefix("library:") {
            if let Some(folder) = targets.first().cloned() {
                match library.parse() {
                    Ok(ix) => self.toggle_in_library(ix, &folder, cx),
                    Err(_) => self.prompt_new_library(folder, window, cx),
                }
            }
            return;
        }
        if let Some(folder_type) = id
            .strip_prefix("folder-type:")
            .and_then(FolderType::from_token)
        {
            if !self.is_searching() && !self.covered() && !self.is_trash() {
                self.set_folder_type(folder_type, cx);
            }
            return;
        }
        if let Some(token) = id.strip_prefix("group:") {
            self.settings.group = GroupBy::from_token(token);
            let cursor = self.listing.cursor_index();
            self.save_settings(cx);
            self.sync_groups(cx);
            self.after_selection(cursor.and(self.listing.cursor_index()), cx);
            return;
        }
        if let Some(k) = id.strip_prefix("sort:").and_then(|token| match token {
            "name" => Some(SortKey::Name),
            _ => Column::from_token(token).map(SortKey::Column),
        }) {
            self.settings.sort.key = k;
            self.apply_sort(cx);
            return;
        }
        if let Some(c) = Column::ALL.iter().find(|c| col_id(**c) == id) {
            self.toggle_column(*c, cx);
            return;
        }
        if let Some(index) = id
            .strip_prefix("template:")
            .and_then(|i| i.parse::<usize>().ok())
        {
            if let Some(template) = crate::operations::templates(cx).get(index) {
                self.new_file(Some(template.clone()), window, cx);
            }
            return;
        }
        if let Some(index) = id
            .strip_prefix("send:")
            .and_then(|i| i.parse::<usize>().ok())
        {
            self.run_send_to(index, targets, window, cx);
            return;
        }
        if self.run_transfer_item(id, &targets, window, cx) {
            return;
        }
        if let Some(tag) = id.strip_prefix("tag-toggle:") {
            self.toggle_tag(&targets, tag, cx);
            return;
        }
        match id {
            "tag-new" => self.prompt_new_tag(targets, window, cx),
            "new-folder" => self.new_folder(window, cx),
            "new-file" => self.new_file(None, window, cx),
            "rename-files" => self.rename_items(targets, window, cx),
            "trash-files" => self.trash_items(targets, window, cx),
            "restore-trash" => self.restore_trash(targets, cx),
            "empty-trash" => self.confirm_empty_trash(window, cx),
            "delete-permanent" => self.confirm_delete(targets, window, cx),
            "extract-to" | "extract-here" | "extract-here-trash" | "extract-folder"
            | "archive-test" | "archive-browse" => self.run_archive_item(id, targets, window, cx),
            "properties" => self.show_properties_for(targets, window, cx),
            #[cfg(target_os = "linux")]
            "set-wallpaper" => self.set_wallpaper(targets, cx),
            #[cfg(target_os = "linux")]
            "print-file" => self.print_file(targets, cx),
            "open" if targets.len() == 1 && self.alias_at(&targets[0]) => {
                self.open_alias(targets.into_iter().next().unwrap(), window, cx)
            }
            _ if id.starts_with("cloud-") => self.run_cloud_item(id, cx),
            #[cfg(target_os = "linux")]
            _ if id.starts_with("activity-") => {
                self.run_activity_item(&id["activity-".len()..], targets, cx)
            }
            "share-files" => self.share_files(targets, window.mouse_position(), window, cx),
            "make-alias" => self.make_aliases(targets, self.location.clone(), cx),
            "folder-with-selection" => self.folder_with_selection(window, cx),
            "show-original" => self.show_original(&ShowOriginal, window, cx),
            "repoint-link" => {
                if let [link] = targets.as_slice() {
                    self.prompt_repoint(link.clone(), window, cx);
                }
            }
            "drop-alias" => {
                if let Some(to) = self.menu.as_ref().and_then(|m| m.drop_destination.clone())
                    && !self.held_by_draft("Making an alias", cx)
                {
                    self.make_aliases(targets, to, cx);
                }
            }
            "open" => {
                if let Some(t) = targets.iter().find(|t| !is_package(t) && t.is_dir()) {
                    self.navigate(t.clone(), cx);
                } else if targets.len() == 1 {
                    self.file_or_archive(targets.into_iter().next().unwrap(), window, cx);
                } else {
                    for t in &targets {
                        open_file(t, cx);
                    }
                }
            }
            "show-package-contents" => {
                if let Some(path) = package_contents_target(&targets) {
                    self.navigate(path.to_path_buf(), cx);
                }
            }
            "new-tab" => self.open_selection_in_tab(&OpenInTab, window, cx),
            "open-new-window" => {
                for dir in targets.iter().filter(|t| !is_package(t) && t.is_dir()) {
                    if let Err(error) = crate::open_window(dir.clone(), cx) {
                        self.status_notice(format!("Could not open a window · {error:#}"), cx);
                    }
                }
            }
            xview::MENU_ID => self.launch_xview(targets, cx),
            #[cfg(unix)]
            "open-with-other" => self.prompt_open_with_other(targets, window, cx),
            #[cfg(windows)]
            "open-with-other" => {
                let shell = cx.weak_entity();
                if let Some(file) = targets.into_iter().next() {
                    crate::openers::choose(file, cx, move |why, cx| {
                        let _ = shell.update(cx, |this, cx| {
                            this.status_notice(format!("Couldn't open it · {why}"), cx)
                        });
                    });
                }
            }
            "new-link" => self.prompt_new_link(false, window, cx),
            "new-url-link" => self.prompt_new_link(true, window, cx),
            "copy-other-pane" => {
                window.dispatch_action(Box::new(crate::workspace::CopyToOtherPane), cx)
            }
            "move-other-pane" => {
                window.dispatch_action(Box::new(crate::workspace::MoveToOtherPane), cx)
            }
            "downloads" => window.dispatch_action(Box::new(crate::workspace::ShowDownloads), cx),
            "split-view" => window.dispatch_action(Box::new(crate::workspace::ToggleSplit), cx),
            "in-step" => window.dispatch_action(Box::new(crate::workspace::SyncPanes), cx),
            "new-window" => window.dispatch_action(Box::new(crate::workspace::NewWindow), cx),
            "settings" => window.dispatch_action(Box::new(crate::workspace::OpenSettings), cx),
            "shortcuts" => window.dispatch_action(Box::new(crate::workspace::ShowShortcuts), cx),
            "about" => window.dispatch_action(Box::new(crate::workspace::ShowAbout), cx),
            #[cfg(target_os = "macos")]
            "uninstall" => {
                if let Some(app) = targets.into_iter().next() {
                    self.prompt_uninstall(app, window, cx);
                }
            }
            _ if id.starts_with("picture:") => {
                self.run_picture_item(&id["picture:".len()..], &targets, cx)
            }
            #[cfg(target_os = "macos")]
            "terminal-tab" => {
                let dir = (self.menu.as_ref())
                    .and_then(|menu| menu.terminal_dir.clone())
                    .unwrap_or_else(|| self.location.clone());
                let Some(service) = crate::settings::terminal(cx).tab_service() else {
                    return;
                };
                cx.spawn(async move |this, cx| {
                    if !xx_sys::services::run_named(service, std::slice::from_ref(&dir)) {
                        // Without its service, a window is better than nothing.
                        let _ = this.update(cx, |this, cx| this.open_terminal(dir, cx));
                    }
                })
                .detach();
            }
            "terminal" => {
                let dir = self
                    .menu
                    .as_ref()
                    .and_then(|menu| menu.terminal_dir.clone())
                    .unwrap_or_else(|| self.location.clone());
                self.open_terminal(dir, cx);
            }
            other
                if let Some(assistant) = other
                    .strip_prefix("assistant:")
                    .and_then(xx_desktop::assistants::Assistant::from_token) =>
            {
                let dir = self
                    .menu
                    .as_ref()
                    .and_then(|menu| menu.terminal_dir.clone())
                    .unwrap_or_else(|| self.location.clone());
                self.open_assistant(assistant, dir, cx);
            }
            "analyze-disk-usage" => {
                let dir = match targets.first() {
                    Some(t) if t.is_dir() => t.clone(),
                    _ => self.location.clone(),
                };
                cx.emit(PaneEvent::AnalyzeDiskUsage(dir));
            }
            "connect-sftp" if self.attached => self.prompt_sftp(window, cx),
            "copy-files" => self.clipboard_copy(targets, false, cx),
            "cut-files" => self.clipboard_copy(targets, true, cx),
            "paste-files" => self.clipboard_paste(window, cx),
            "download-here" => self.paste_choice(true, window, cx),
            "paste-as-text" => self.paste_choice(false, window, cx),
            "paste-from" => self.prompt_paste_from(window, cx),
            "duplicate-files" if !self.held_by_draft("Duplicate", cx) => {
                crate::operations::duplicate(targets, self.location.clone(), cx)
            }
            "duplicate-files" => {}
            "drop-copy" | "drop-move" | "drop-link" => {
                if let Some(destination) =
                    self.menu.as_ref().and_then(|m| m.drop_destination.clone())
                {
                    let operation = match id {
                        "drop-move" => xx_ops::Transfer::Move,
                        "drop-link" => xx_ops::Transfer::Link,
                        _ => xx_ops::Transfer::Copy,
                    };
                    if operation == xx_ops::Transfer::Move {
                        self.move_files(targets, destination, window, cx);
                    } else if !self.held_by_draft("Copying and linking", cx) {
                        self.copy_or_link(targets, destination, operation, cx);
                    }
                }
            }
            "copy-path" => self.copy_paths(&targets, cx),
            "copy-url" => {
                let urls: Vec<String> = (targets.iter())
                    .filter_map(|path| url::Url::from_file_path(path).ok())
                    .map(String::from)
                    .collect();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(urls.join("\n")));
            }
            "pin-file" | "unpin-file" => {
                for path in &targets {
                    let result = if id == "pin-file" {
                        crate::pinned::pin(path, cx)
                    } else {
                        crate::pinned::unpin(path, cx)
                    };
                    match result {
                        Ok(true) => {}
                        Ok(false) => {
                            self.status_notice("Can't pin a file whose name isn't UTF-8".into(), cx)
                        }
                        Err(e) => {
                            self.status_notice(format!("Couldn't save pinned files: {e}"), cx)
                        }
                    }
                }
            }
            "copy-path-here" => {
                let here = vec![self.location.clone()];
                self.copy_paths(&here, cx);
            }
            "place-add" | "place-remove" => {
                let Some(dir) = targets.first().cloned() else {
                    return;
                };
                let add = id == "place-add";
                self.change_places(
                    move |file| {
                        if add {
                            let title = dir
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "/".into());
                            xx_desktop::places::add_to_file(file, &title, &dir)
                        } else {
                            xx_desktop::places::remove_from_file(file, &dir)
                        }
                    },
                    cx,
                );
            }
            "hidden" => self.set_show_hidden(!self.show_hidden, cx),
            "save-search" => {
                if let Some(run) = &self.searching {
                    let query = run.text.clone();
                    let folder = self.saved_search_folder(cx);
                    self.prompt_save_search(folder, query, window, cx);
                }
            }
            "select-none" => {
                self.listing.clear_selection();
                self.after_selection(None, cx);
            }
            "go-computer" => self.show_computer(cx),
            "go-gallery" => self.show_gallery(cx),
            "select-all" => {
                self.listing.select_all();
                self.after_selection(None, cx);
            }
            "select-matching" => self.prompt_select_matching(window, cx),
            "invert-selection" => {
                self.listing.invert_selection();
                self.after_selection(None, cx);
            }
            "sort:desc" => {
                self.settings.sort.descending = !self.settings.sort.descending;
                self.apply_sort(cx);
            }
            "sort:folders-first" if self.settings.sort.key.allows_folders_first() => {
                self.settings.sort.folders_first = !self.settings.sort.folders_first;
                self.apply_sort(cx);
            }
            "view:list" => self.set_view_mode(ViewMode::List, cx),
            "view:icons" => self.set_view_mode(ViewMode::Icons, cx),
            "view:columns" => self.set_view_mode(ViewMode::Columns, cx),
            "view:gallery" => self.set_view_mode(ViewMode::Gallery, cx),
            "view:thumbnails" if self.settings.mode != ViewMode::Gallery => {
                self.settings.thumbnails ^= true;
                if !self.settings.thumbnails {
                    // Those not made yet aren't needed.
                    crate::thumbnails::forget_pending(cx);
                }
                self.save_settings(cx);
            }
            "view:global" => {
                if cx.has_global::<Views>() {
                    let current = self.settings.clone();
                    cx.update_global::<Views, _>(|v, _| {
                        v.0.toggle_global(current);
                        if let Err(e) = v.0.save() {
                            tracing::warn!("saving view properties: {e}");
                        }
                    });
                    self.apply_view_settings(cx);
                }
            }
            "view:below" if !self.is_searching() && !self.covered() => {
                if cx.has_global::<Views>() {
                    let (here, current) = (self.location.clone(), self.settings.clone());
                    let below = cx.update_global::<Views, _>(|v, _| {
                        let below = v.0.apply_below(&here, &current);
                        if let Err(e) = v.0.save() {
                            tracing::warn!("saving view properties: {e}");
                        }
                        below
                    });
                    self.status_notice(
                        match below {
                            0 => "Sub-folders without a view of their own use this one".into(),
                            1 => "This view now applies to 1 sub-folder too".into(),
                            n => format!("This view now applies to {n} sub-folders too"),
                        },
                        cx,
                    );
                }
            }
            "view:as-default" if !self.is_searching() && !self.covered() && !self.is_trash() => {
                let view = &self.settings;
                let mut prefs = crate::settings::general(cx);
                prefs.default_mode = Some(view.mode);
                prefs.default_icon_zoom = view.icon_zoom;
                prefs.default_list_zoom = view.list_zoom;
                prefs.default_columns = view.columns.clone();
                let task = crate::settings::set_general(prefs, cx);
                cx.spawn(async move |_, _| {
                    if let Err(e) = task.await {
                        tracing::warn!("saving the view for new folders: {e}");
                    }
                })
                .detach();
                self.status_notice("New folders will open in this view".into(), cx);
            }
            "zoom-in" => self.zoom(1, cx),
            "zoom-out" => self.zoom(-1, cx),
            "zoom-reset" => self.reset_view_zoom(cx),
            other => {
                if let Some(style) = other
                    .strip_prefix("icons:")
                    .and_then(xx_core::IconStyle::from_token)
                {
                    crate::choose_icon_style(style, cx);
                } else if let Some(app) = other.strip_prefix("with:") {
                    let app = app.to_string();
                    self.open_with(&app, targets, cx);
                } else if let Some(action) = other.strip_prefix("service:") {
                    self.launch_service(action, targets, cx);
                } else if let Some(date) = other.strip_prefix("tm-open:")
                    && let [item] = targets.as_slice()
                {
                    // The item's copy in that backup, selected in its folder (MAC-D10).
                    #[cfg(target_os = "macos")]
                    {
                        let (backups, data) = crate::volumes::time_machine();
                        if let Some(backup) = backups.iter().find(|b| b.date == date) {
                            let copy = xx_sys::timemachine::in_backup(backup, item, &data);
                            if let Some(parent) = copy.parent() {
                                self.navigate_and_select(parent.to_path_buf(), vec![copy], cx);
                            }
                        }
                    }
                    #[cfg(not(target_os = "macos"))]
                    let _ = (date, item);
                } else if other == "tm-restore"
                    && let [item] = targets.as_slice()
                {
                    #[cfg(target_os = "macos")]
                    self.restore_from_backup(item.clone(), cx);
                    #[cfg(not(target_os = "macos"))]
                    let _ = item;
                } else if let Some(format) = other
                    .strip_prefix("disk-image:")
                    .and_then(xx_sys::images::Format::from_token)
                    && let [folder] = targets.as_slice()
                {
                    #[cfg(target_os = "macos")]
                    self.prompt_disk_image(folder.clone(), format, window, cx);
                    #[cfg(not(target_os = "macos"))]
                    let _ = (folder, format);
                } else if other == "import-photos"
                    && let [folder] = targets.as_slice()
                    && let Some(card) = photo_import::card_of(folder)
                {
                    self.prompt_photo_import(photo_import::folder_volume(card), window, cx);
                } else if let Some(choice) = other.strip_prefix("archive-compress:")
                    && let Some((format, mac)) = archives::compress_choice(choice)
                {
                    self.prompt_compress(targets, format, mac, window, cx);
                }
            }
        }
        let _ = window;
    }

    // --- location bar ----------------------------------------------------------------------

    fn edit_location(&mut self, _: &EditLocation, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.location.display().to_string();
        let field = cx.new(|cx| {
            let mut f = TextField::new(cx);
            f.set_value(text, cx);
            f.select_all();
            f
        });
        window.focus(&field.focus_handle(cx), cx);
        self.location_bar = Some(field);
        cx.notify();
    }

    /// S11: with the location bar always editable, it is a field from the start, and shows the
    /// folder in view whenever it isn't being typed in.
    fn sync_location_bar(&mut self, window: &Window, cx: &mut Context<Self>) {
        let always = crate::settings::general(cx).location_editable && self.pane_active;
        let typing = (self.location_bar.as_ref())
            .is_some_and(|field| field.focus_handle(cx).is_focused(window));
        if typing {
            return;
        }
        if !always {
            if std::mem::take(&mut self.location_resident) {
                self.location_bar = None;
            }
            return;
        }
        self.location_resident = true;
        let text = self.location.display().to_string();
        let field = self
            .location_bar
            .get_or_insert_with(|| cx.new(TextField::new))
            .clone();
        if field.read(cx).text() != text {
            field.update(cx, |field, cx| field.set_value(text, cx));
        }
    }

    fn cancel_location(&mut self, _: &CancelLocation, window: &mut Window, cx: &mut Context<Self>) {
        self.location_bar = None;
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    fn confirm_location(
        &mut self,
        _: &ConfirmLocation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(field) = &self.location_bar else {
            return;
        };
        let typed = field.read(cx).text().trim().to_string();
        if ["smb://", "sftp://", "nfs://"]
            .iter()
            .any(|scheme| typed.starts_with(scheme))
        {
            self.location_bar = None;
            window.focus(&self.list_focus, cx);
            self.connect_address(&typed, window, cx);
            return;
        }
        let home = xx_desktop::xdg::home();
        if let Some(Err(name)) = xx_desktop::address::resolve_xdg(&typed, &home, None) {
            self.status_notice(
                format!("Unknown name xdg:{name} (try xdg:downloads, xdg:config, …)"),
                cx,
            );
            return;
        }
        #[cfg(windows)]
        if let Some(Err(error)) = xx_desktop::address::resolve_shell(&typed) {
            self.status_notice(format!("{typed} · {error}"), cx);
            return;
        }
        // Spelled as on disk: "/users" on a disk that ignores case is the folder "/Users".
        let path = xx_core::names::on_disk(&expand_user_path(&typed, &self.location));
        // A real file or folder of the same name wins over a command word.
        if !path.exists()
            && let Some(command) = xx_desktop::address::Command::parse(&typed)
        {
            self.location_bar = None;
            window.focus(&self.list_focus, cx);
            self.run_address_command(command, cx);
            return;
        }
        if path.is_dir() {
            self.location_bar = None;
            window.focus(&self.list_focus, cx);
            self.navigate(path, cx);
        } else if path.exists() {
            self.location_bar = None;
            window.focus(&self.list_focus, cx);
            let parent = path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| "/".into());
            self.navigate_and_select(parent, vec![path], cx);
        } else {
            self.notice = Some(format!("No such folder: {}", path.display()));
            cx.notify();
        }
    }

    /// A command word typed into the location bar (`xx_desktop::address`), run in this
    /// folder. A program that isn't installed says so in the status bar.
    fn run_address_command(
        &mut self,
        command: xx_desktop::address::Command,
        cx: &mut Context<Self>,
    ) {
        use xx_desktop::address::{self, Command};
        let dir = self.location.clone();
        if command == Command::Terminal {
            self.open_terminal(dir, cx);
            return;
        }
        let Some(argv) = command.argv(&dir, address::installed) else {
            self.status_notice(format!("{} isn't installed", command.label()), cx);
            return;
        };
        cx.background_spawn(async move {
            let app_id = command.words()[0].replace(' ', "-");
            let token = xx_sys::activation::request_token(&app_id);
            let opts = xx_desktop::launch::Launch {
                cwd: Some(dir),
                activation_token: token,
                app_id,
            };
            let started = xx_desktop::launch::command(&argv, &opts)
                .ok_or_else(|| std::io::Error::other("empty command"))
                .and_then(xx_desktop::launch::spawn_detached);
            if let Err(e) = started {
                tracing::warn!("running {}: {e}", command.label());
            }
        })
        .detach();
    }

    fn complete_location(&mut self, _: &CompleteLocation, _: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.location_bar.clone() else {
            return;
        };
        let typed = field.read(cx).text().to_string();
        let done = xx_desktop::address::complete_xdg(&typed)
            .or_else(|| complete_path(&typed, &self.location));
        if let Some(done) = done {
            field.update(cx, |f, cx| {
                f.set_value(done, cx);
                f.move_cursor_by_utf16(isize::MAX / 2);
            });
        }
    }

    // --- rendering -----------------------------------------------------------------------

    /// `sidebar_hidden` adds the Show sidebar button: with the sidebar gone, its own Hide
    /// button goes with it, and F9 alone isn't discoverable. `split_open` is `None` in a
    /// standalone pane or on a tab that does not show a folder view.
    pub(crate) fn render_header(
        &self,
        p: Palette,
        sidebar_hidden: bool,
        split_open: Option<bool>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let can_back = self.history.can_go_back();
        let can_forward = self.history.can_go_forward();
        let can_up = self.can_go_up();
        let maximized = window.is_maximized();
        // The header spans the window beside the sidebar (it is shared by split panes).
        // In design units, as header_fit's sizes are.
        let width = crate::scale::units(window.viewport_size().width)
            - if sidebar_hidden {
                0.
            } else {
                crate::theme::sidebar_width()
            }
            - if p.panels { 2. * PANEL_GAP } else { 0. };
        let crumbs = self.crumbs(window);
        let widths: Vec<f32> = crumbs.iter().map(|c| c.width).collect();
        let mac = crate::mac_frame::active();
        // Without a sidebar the Mac's window buttons are over the header (MAC-A2).
        let left = if mac && sidebar_hidden {
            let panel = if p.panels { PANEL_GAP } else { 0. };
            (crate::mac_frame::inset(window) - panel).max(12.)
        } else {
            12.
        };
        // It has no window controls of its own there; the rest of the fit is the same.
        let controls = if mac {
            // Share is there instead (MAC-S6).
            header_fit::WINDOW_CONTROLS - 32.
        } else if crate::SYSTEM_TITLE_BAR {
            header_fit::WINDOW_CONTROLS
        } else {
            0.
        };
        // Which of the rest is there, and in what order, is the user's choice (UI-24).
        let toolbar = crate::settings::general(cx).toolbar;
        let split_open = split_open.filter(|_| toolbar.contains(&Tool::Split));
        let fit = header_fit::header(
            width - (left - 12.) + controls,
            sidebar_hidden,
            split_open.is_some(),
            header_fit::Tools {
                view: toolbar.contains(&Tool::View),
                search: toolbar.contains(&Tool::Search),
                downloads: crate::settings::downloads(cx).toolbar_button,
                extra: toolbar.iter().filter(|tool| plain_tool(**tool)).count(),
            },
            &widths,
        );
        if !fit.downloads
            && let Some(downloads) = crate::downloads::view(cx)
        {
            (downloads.read(cx)).no_button(window.window_handle().window_id());
        }
        // A nav button's own width: in Dark it has a 2 px margin on each side.
        let nav = |width: f32| px(width - if p.panels { 4. } else { 0. });
        // The field is in every frame (hidden while collapsed), so after the first one its
        // focus handle exists.
        let mounted = self.search_mounted.replace(true);
        let focused = mounted && {
            let handle = self.search.focus_handle(cx);
            handle.is_focused(window) || handle.contains_focused(window, cx)
        };
        // A collapsed search field opens in the breadcrumb's place while it's in use.
        let searching = matches!(
            fit.search,
            header_fit::Search::Button | header_fit::Search::Hidden
        ) && (focused || !self.search.read(cx).query().is_empty());
        // The field is mounted but hidden while it isn't drawn; Ctrl+F or the button focuses
        // it, and it opens.
        let unseen = |field: &Entity<SearchField>| {
            div()
                .w(px(0.))
                .h(px(0.))
                .overflow_hidden()
                .child(field.clone())
        };
        let mut plain_left = fit.extra;
        let mut tools: Vec<AnyElement> = Vec::new();
        for tool in toolbar.iter().copied() {
            let shown = match tool {
                Tool::View => {
                    (fit.switcher).then(|| self.render_view_switcher(p, cx).into_any_element())
                }
                Tool::Search if searching => None,
                Tool::Search if fit.search == header_fit::Search::Button => Some(
                    div()
                        .flex()
                        .child(unseen(&self.search))
                        .child(
                            tip(
                                hint("Search", "FocusSearch", pick("Ctrl+F", ""), cx),
                                icon_button("search-button", "search", 32., p.text, p)
                                    .w(px(fit.icon_button_width))
                                    .aria_label("Search")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.focus_search(window, cx)
                                    })),
                            )
                            .disabled(self.header_menu),
                        )
                        .into_any_element(),
                ),
                Tool::Search => Some(
                    self.render_search(fit.search == header_fit::Search::Full, focused, p, cx)
                        .w(px(fit.search.width(fit.icon_button_width)))
                        .into_any_element(),
                ),
                Tool::Split => split_open.zip(fit.split_width).map(|(open, width)| {
                    let (caption, label, glyph, help) = if open {
                        (
                            "Close",
                            "Close split view",
                            "split-close",
                            hint("Close split view", "ToggleSplit", "F3", cx),
                        )
                    } else {
                        (
                            "Split",
                            "Split view",
                            "split-open",
                            hint("Split view", "ToggleSplit", "F3", cx),
                        )
                    };
                    tip(
                        help,
                        nav_button("split-toggle", glyph, true, p)
                            .flex_none()
                            .w(nav(width))
                            .gap(px(6.))
                            .role(Role::Button)
                            .aria_label(label)
                            .when(fit.split_labeled(), |button| button.child(caption))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(crate::workspace::ToggleSplit), cx);
                            }),
                    )
                    .disabled(self.header_menu)
                    .into_any_element()
                }),
                Tool::NewFolder | Tool::Terminal => (plain_left > 0).then(|| {
                    plain_left -= 1;
                    self.plain_tool_button(tool, p, cx)
                        .w(px(fit.icon_button_width))
                        .into_any_element()
                }),
            };
            if let Some(shown) = shown {
                tools.push(
                    div()
                        .flex()
                        .flex_none()
                        .debug_selector(move || format!("tool-{}", tool.token()))
                        .child(shown)
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.open_toolbar_menu(Some(tool), e.position, window, cx);
                            }),
                        )
                        .into_any_element(),
                );
            }
        }
        if fit.search == header_fit::Search::Hidden && !searching {
            tools.push(unseen(&self.search).into_any_element());
        }
        div()
            .id("header")
            .role(Role::Toolbar)
            .min_h(px(48.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(fit.gap))
            .pl(px(left))
            .pr(px(8.))
            .py(px(6.))
            .bg(p.toolbar_fill())
            .border_b_1()
            .border_color(p.chrome_edge)
            // The header bar is the window's drag area (plan §3.2).
            .map(|header| Self::moves_window(header, cx))
            .when(sidebar_hidden, |d| {
                d.child(tip(
                    hint("Show sidebar", "ToggleSidebar", "F9", cx),
                    nav_button("show-sidebar", "sidebar", true, p)
                        .w(nav(fit.icon_button_width))
                        .aria_label("Show sidebar")
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(crate::workspace::ToggleSidebar), cx);
                        }),
                ))
            })
            .child(
                crate::widgets::capsule(p)
                    .child(tip(
                        hint("Up one folder", "GoUp", pick("Alt+Up", ""), cx),
                        nav_button("up", "arrow-up", can_up, p)
                            .w(nav(fit.nav_button_width))
                            .role(Role::Button)
                            .aria_label("Up one folder")
                            .when(!can_up, |d| {
                                d.a11y_synthetic_children(|a11y| {
                                    a11y.parent_node().set_disabled();
                                })
                            })
                            .on_click(cx.listener(|this, _, w, cx| this.go_up(&GoUp, w, cx))),
                    ))
                    .child(
                        tip(
                            hint("Back", "GoBack", pick("Alt+Left", ""), cx),
                            nav_button("back", "chevron-left", can_back, p)
                                .w(nav(fit.nav_button_width))
                                .aria_label("Back")
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.go_back(&GoBack, w, cx)),
                                )
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(|this, e: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        this.open_history_menu(true, e.position, window, cx);
                                    }),
                                ),
                        )
                        .disabled(self.header_menu),
                    )
                    .child(
                        tip(
                            hint("Forward", "GoForward", pick("Alt+Right", ""), cx),
                            nav_button("forward", "chevron-right", can_forward, p)
                                .w(nav(fit.nav_button_width))
                                .aria_label("Forward")
                                .on_click(
                                    cx.listener(|this, _, w, cx| {
                                        this.go_forward(&GoForward, w, cx)
                                    }),
                                )
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(|this, e: &MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        this.open_history_menu(false, e.position, window, cx);
                                    }),
                                ),
                        )
                        .disabled(self.header_menu),
                    ),
            )
            .child(match &self.location_bar {
                Some(field) => div()
                    .id("location-bar")
                    .key_context(LOCATION_CONTEXT)
                    .on_action(cx.listener(Self::confirm_location))
                    .on_action(cx.listener(Self::cancel_location))
                    .on_action(cx.listener(Self::complete_location))
                    .on_mouse_down(MouseButton::Left, stop)
                    .flex_1()
                    .min_w_0()
                    .font_family(crate::theme::figures())
                    .child(field.clone())
                    .into_any_element(),
                None if searching => div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    // The rest of the slot stays free for dragging the window.
                    .child(
                        self.render_search(true, focused, p, cx)
                            .flex_1()
                            // The search button isn't drawn meanwhile; its slot goes to the field.
                            .max_w(px(fit.breadcrumb
                                + fit.search.width(fit.icon_button_width)
                                + fit.gap
                                - header_fit::DRAG)),
                    )
                    .into_any_element(),
                None => self
                    .render_breadcrumb(crumbs, fit.breadcrumb - header_fit::DRAG, p, cx)
                    .into_any_element(),
            })
            .children(tools)
            .map(|header| {
                let downloads = fit
                    .downloads
                    .then(|| crate::downloads::button(fit.icon_button_width, p, window, cx))
                    .flatten()
                    .map(|button| {
                        // A link dropped on it goes to the folder in view.
                        div()
                            .id("downloads-drop")
                            .child(button.disabled(self.header_menu))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    this.open_toolbar_menu(None, e.position, window, cx);
                                }),
                            )
                            .on_drop(cx.listener(
                                |this, paths: &gpui::ExternalPaths, window, cx| {
                                    if xx_sys::link_dnd::from_paths(paths.paths()).is_some() {
                                        let folder = this.location.clone();
                                        this.drop_files(
                                            paths.paths().to_vec(),
                                            folder,
                                            true,
                                            window,
                                            cx,
                                        );
                                    }
                                },
                            ))
                    });
                let more = tip(
                    "More options",
                    icon_button("more", "more", 32., p.text, p)
                        .w(px(fit.icon_button_width))
                        .when(p.mac, |d| d.h(px(30.)).rounded(p.corner(15.)))
                        .aria_label("More options")
                        .on_click(cx.listener(|this, e: &ClickEvent, window, cx| {
                            let pos = e.position();
                            this.open_more_menu(pos, window, cx)
                        })),
                );
                let share = mac.then(|| self.share_button(fit.icon_button_width, p, cx));
                // macOS: Share and More share a capsule, as Finder's action buttons do.
                if p.mac {
                    header.child(
                        crate::widgets::capsule(p)
                            .children(downloads)
                            .children(share)
                            .child(more),
                    )
                } else {
                    header.children(downloads).children(share).child(more)
                }
            })
            .when(!mac && !crate::SYSTEM_TITLE_BAR, |header| {
                header.child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .pl(px(8.))
                        .ml(px(4.))
                        .border_l_1()
                        .border_color(p.border)
                        .child(tip(
                            "Minimize",
                            window_control("minimize", "minimize", p)
                                .aria_label("Minimize")
                                .on_click(|_, window, _| window.minimize_window()),
                        ))
                        .child(tip(
                            if maximized { "Restore" } else { "Maximize" },
                            window_control(
                                if maximized { "restore" } else { "maximize" },
                                "maximize",
                                p,
                            )
                            .aria_label(if maximized { "Restore" } else { "Maximize" })
                            .on_click(|_, window, _| window.zoom_window()),
                        ))
                        .child(tip(
                            "Close window",
                            window_control("close", "close", p)
                                .aria_label("Close")
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(
                                        Box::new(crate::workspace::CloseWindow),
                                        cx,
                                    )
                                }),
                        )),
                )
            })
            .into_any_element()
    }

    /// A toolbar button that is only an icon (UI-24).
    fn plain_tool_button(
        &self,
        tool: Tool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (id, glyph, help) = match tool {
            Tool::Terminal => (
                "tool-terminal",
                "terminal",
                hint("Open Terminal Here", "OpenTerminalHere", "Shift+F4", cx),
            ),
            _ => (
                "tool-new-folder",
                "folder-plus",
                hint("New folder", "NewFolder", pick("Ctrl+Shift+N", ""), cx),
            ),
        };
        let enabled = !self.covered() && !self.is_searching() && !self.is_trash();
        div().id((id, 0_usize)).child(
            tip(
                help,
                nav_button(id, glyph, enabled, p)
                    .role(Role::Button)
                    .aria_label(tool.label())
                    .when(enabled, |d| {
                        d.on_click(cx.listener(
                            move |this, _: &ClickEvent, window, cx| match tool {
                                Tool::Terminal => this.open_terminal(this.location.clone(), cx),
                                _ => this.new_folder(window, cx),
                            },
                        ))
                    }),
            )
            .disabled(self.header_menu),
        )
    }

    fn open_toolbar_menu(
        &mut self,
        on: Option<Tool>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.toolbar_menu(on, cx);
        self.show_menu(items, Vec::new(), position, window, cx);
        self.header_menu = true;
    }

    /// UI-24: what the toolbar holds, and with `on`, the button under the pointer, its place.
    fn toolbar_menu(&self, on: Option<Tool>, cx: &App) -> Vec<MenuItem> {
        let shown = crate::settings::general(cx).toolbar;
        let mut items: Vec<MenuItem> = (Tool::ALL.iter())
            .map(|tool| {
                MenuItem::new(format!("tool:show:{}", tool.token()), tool.label())
                    .checked(shown.contains(tool))
            })
            .collect();
        items.push(
            MenuItem::new("tool:downloads", "Downloads")
                .checked(crate::settings::downloads(cx).toolbar_button),
        );
        if let Some(at) = on.and_then(|on| shown.iter().position(|tool| *tool == on)) {
            let id = |way: &str| format!("tool:{way}:{}", shown[at].token());
            items.push(MenuItem::separator());
            items.push(MenuItem::new(id("left"), "Move left").disabled(at == 0));
            items.push(MenuItem::new(id("right"), "Move right").disabled(at + 1 == shown.len()));
        }
        items.push(MenuItem::separator());
        items.push(MenuItem::new("tool:reset", "Reset toolbar").disabled(shown == Tool::DEFAULT));
        items
    }

    fn pick_tool(&mut self, pick: &str, cx: &mut Context<Self>) {
        let mut prefs = crate::settings::general(cx);
        match pick
            .split_once(':')
            .map(|(way, tool)| (way, Tool::from_token(tool)))
        {
            Some(("show", Some(tool))) => tool.toggle(&mut prefs.toolbar),
            Some((way, Some(tool))) => tool.shift(&mut prefs.toolbar, way == "right"),
            _ if pick == "downloads" => {
                let mut downloads = crate::settings::downloads(cx);
                downloads.toolbar_button = !downloads.toolbar_button;
                crate::settings::set_downloads(downloads, cx).detach();
            }
            _ => prefs.toolbar = Tool::DEFAULT.to_vec(),
        }
        crate::settings::set_general(prefs, cx).detach();
        cx.refresh_windows();
    }

    /// What paths start at instead of Home or `/`, with its name and icon: the share (N7) or
    /// cloud folder (MAC-C4) this is in.
    fn named_root(&self) -> Option<(PathBuf, String, &'static str)> {
        // On Windows it stands for no folder that could be shown or opened.
        if cfg!(windows) && self.is_trash() {
            return Some((self.location.clone(), crate::words::bin("Trash"), "trash"));
        }
        if let Some((root, label)) = &self.share_root
            && self.location.starts_with(root)
        {
            return Some((root.clone(), label.clone(), "globe"));
        }
        let place = xx_sys::cloud::place_of(&self.location, &xx_desktop::xdg::home())?;
        Some((place.path, place.name, "cloud-line"))
    }

    fn go_home_folder(&mut self, name: &str, cx: &mut Context<Self>) {
        self.navigate(
            xx_desktop::places::own_folder(&xx_desktop::xdg::home(), name),
            cx,
        );
    }

    /// Dragging `bar` moves the window, and double-clicking it does what a title bar does.
    pub(super) fn moves_window(
        bar: gpui::Stateful<gpui::Div>,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        bar.on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, e: &MouseDownEvent, window, _| {
                this.header_moved = false;
                if e.click_count == 2 {
                    this.header_press = None;
                    if cfg!(target_os = "macos") {
                        // Zoom, minimise or nothing, as System Settings says.
                        window.titlebar_double_click();
                    } else {
                        window.zoom_window();
                    }
                } else {
                    this.header_press = Some(e.position);
                }
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, _| this.header_press = None),
        )
        .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, window, _| {
            // A few pixels of slack so a click on empty breadcrumb space (edit the path)
            // isn't taken for a drag.
            if let Some(start) = this.header_press
                && e.pressed_button == Some(MouseButton::Left)
                && (e.position - start).magnitude() > 4.
            {
                this.header_press = None;
                this.header_moved = true;
                window.start_window_move();
            } else if e.pressed_button != Some(MouseButton::Left) {
                this.header_press = None;
            }
        }))
        .when(!crate::mac_frame::active(), |bar| {
            bar.on_mouse_down(MouseButton::Right, |e: &MouseDownEvent, window, _| {
                window.show_window_menu(e.position)
            })
        })
    }

    /// The path as breadcrumb segments, from `~` inside home (as the design shows), else from
    /// `/`, each with its rendered width.
    fn crumbs(&self, window: &Window) -> Vec<Crumb> {
        let home = xx_desktop::xdg::home();
        if let Some(name) = self.page_name {
            let width = text_width(window, name, FontWeight::SEMIBOLD) + 16. + 20.;
            return vec![Crumb {
                path: home,
                label: name.into(),
                icon: Some("eject"),
                width,
            }];
        }
        if let Some(crumbs) = self.gallery_crumbs() {
            let last = crumbs.len() - 1;
            return crumbs
                .into_iter()
                .enumerate()
                .map(|(i, (path, label, icon))| {
                    let weight = if i == last {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::default()
                    };
                    let width = text_width(window, &label, weight)
                        + 16.
                        + if icon.is_some() { 20. } else { 0. };
                    Crumb {
                        path,
                        label,
                        icon,
                        width,
                    }
                })
                .collect();
        }
        if self.is_computer() {
            let label = crate::volumes::computer_label();
            let width = text_width(window, &label, FontWeight::SEMIBOLD) + 16. + 20.;
            return vec![Crumb {
                path: home,
                label,
                icon: Some("monitor"),
                width,
            }];
        }
        if let Some(name) = self.library_name() {
            let width = text_width(window, name, FontWeight::SEMIBOLD) + 16. + 20.;
            return vec![Crumb {
                path: self.location.clone(),
                label: name.to_owned(),
                icon: Some("folder-tree"),
                width,
            }];
        }
        let (base, base_label, base_icon) = if let Some((root, label, icon)) = self.named_root() {
            (root, label, Some(icon))
        } else if self.location.starts_with(&home) {
            (home.clone(), "Home".to_string(), Some("home"))
        } else {
            let root = xx_core::paths::root_of(&self.location);
            (root, xx_core::paths::root_name(&self.location), None)
        };
        let mut crumbs = vec![(base.clone(), base_label, base_icon)];
        if let Ok(rest) = self.location.strip_prefix(&base) {
            let mut acc = base.clone();
            for part in rest.components() {
                acc.push(part);
                crumbs.push((
                    acc.clone(),
                    // Shown text only; line breaks in a name would break the single line.
                    xx_core::localized::shown_folder_name(&acc)
                        .unwrap_or_else(|| part.as_os_str().to_string_lossy().into_owned())
                        .replace(['\n', '\r'], " "),
                    None,
                ));
            }
        }
        let last = crumbs.len() - 1;
        if crate::mac_frame::active() {
            // The title bar's folder icon, which can be dragged (MAC-A9).
            crumbs[last].2.get_or_insert("folder");
        }
        crumbs
            .into_iter()
            .enumerate()
            .map(|(i, (path, label, icon))| {
                let weight = if i == last {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::default()
                };
                // 8 px padding each side, plus the icon and its gap.
                let width = text_width(window, &label, weight)
                    + 16.
                    + if icon.is_some() { 20. } else { 0. };
                Crumb {
                    path,
                    label,
                    icon,
                    width,
                }
            })
            .collect()
    }

    /// The breadcrumb, fitted to `space` px (B6): leading segments fold into a "…" menu, and
    /// the current folder is always shown, truncated if it must be.
    fn render_breadcrumb(
        &self,
        crumbs: Vec<Crumb>,
        space: f32,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let widths: Vec<f32> = crumbs.iter().map(|c| c.width).collect();
        let fit = header_fit::crumbs(&widths, space);
        let last = crumbs.len() - 1;
        let folded: Vec<PathBuf> = crumbs[..fit.first].iter().map(|c| c.path.clone()).collect();
        let mut row = div()
            .id("breadcrumb")
            .role(Role::Navigation)
            .aria_label("Breadcrumb")
            .flex()
            .items_center()
            .gap(px(2.))
            .min_w_0()
            .flex_1()
            .h(px(32.))
            .overflow_hidden()
            // Empty breadcrumb space is title bar: a press there reaches the header and can move
            // the window; a plain click edits the path, as in Dolphin.
            .on_click(cx.listener(|this, _, w, cx| {
                if !this.header_moved {
                    this.edit_location(&EditLocation, w, cx)
                }
            }));
        if fit.ellipsis {
            row = row
                .child(tip(
                    "Parent folders",
                    div()
                        .id("crumb-folded")
                        .role(Role::Button)
                        .aria_label("Parent folders")
                        .h(px(28.))
                        .w(px(header_fit::ELLIPSIS))
                        .rounded(p.corner(4.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(p.hover))
                        .on_mouse_down(MouseButton::Left, stop)
                        .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_folded_crumbs(folded.clone(), e.position(), window, cx);
                        }))
                        .child(icon("more", 16., p.text_muted)),
                ))
                .child(crumb_separator(p));
        }
        // Dark's separator is a slash, which the root folder's own "/" already draws.
        let every: Vec<PathBuf> = crumbs.iter().map(|c| c.path.clone()).collect();
        let title = crate::mac_frame::active()
            && !self.is_gallery()
            && !self.is_computer()
            && !self.is_trash();
        let slash_drawn = p.panels && crumbs.first().is_some_and(|root| &root.label[..] == "/");
        // Crumbs that are folders: not the Gallery's albums, My Computer or the Trash.
        let folder_crumbs = !self.is_gallery() && !self.is_computer() && !self.is_trash();
        for (i, crumb) in crumbs.into_iter().enumerate().skip(fit.first) {
            if i > fit.first && !(i == 1 && slash_drawn) {
                row = row.child(crumb_separator(p));
            }
            let current = i == last;
            let Crumb {
                path,
                label,
                icon: ic,
                ..
            } = crumb;
            // The real one, where the label is in the user's language (MAC-F11).
            let real = xx_core::localized::shown_folder_name(&path)
                .is_some()
                .then(|| path.display().to_string());
            let folders = (current && title).then(|| every.clone());
            let target = folder_crumbs.then(|| path.clone());
            let crumb = div()
                .id(("crumb", i))
                .role(Role::Link)
                .aria_label(label.clone())
                .h(px(28.))
                .px(px(8.))
                .rounded(p.corner(4.))
                .flex()
                .items_center()
                .gap(px(6.))
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
                .text_color(if current { p.text } else { p.text_muted })
                .map(|d| {
                    if current {
                        // The current folder truncates rather than leave the row.
                        d.font_weight(p.title_weight())
                            .min_w_0()
                            .flex_shrink(1.)
                            .max_w(px(fit.current_max.max(0.)))
                    } else {
                        d.flex_none()
                    }
                })
                .on_mouse_down(MouseButton::Left, stop)
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if let Some(folders) = &folders
                        && e.modifiers().platform
                    {
                        this.open_folded_crumbs(folders.clone(), e.position(), window, cx);
                        return;
                    }
                    // On the Gallery the crumbs are albums, not folders to list.
                    if this.is_gallery() {
                        let scope =
                            (path.as_os_str() != gallery::GALLERY_CRUMB).then(|| path.clone());
                        this.gallery_scope(scope, cx);
                    } else if this.library.is_none() {
                        this.navigate(path.clone(), cx)
                    } else if !this.showing_library() {
                        this.end_search(cx);
                    }
                }))
                .when_some(ic, |d, ic| d.child(icon(ic, 14., p.text_muted)))
                .child(div().min_w_0().truncate().child(label))
                // A Mac's window title: ⌘-click or right-click for the folders above (MAC-A9).
                .when(current && title, |d| {
                    let every = every.clone();
                    d.on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_folded_crumbs(every.clone(), e.position, window, cx);
                        }),
                    )
                });
            // V1: a crumb drags its folder (to other apps, the sidebar or another folder), takes
            // drops, and a drag held over it opens it, as Dolphin's, Finder's and Explorer's.
            let crumb = match target {
                Some(target) => {
                    let crumb = self.entry_drag(crumb, &target, true, cx);
                    let crumb = if current {
                        crumb
                    } else {
                        Self::spring_target(crumb, target.clone(), cx)
                    };
                    Self::folder_drop(crumb, target, cx)
                }
                None => crumb,
            };
            row = match real {
                Some(real) => row.child(tip(real, crumb)),
                None => row.child(crumb),
            };
        }
        row
    }

    /// The "…" menu: folded path segments, the nearest parent first (as Dolphin lists them).
    fn open_folded_crumbs(
        &mut self,
        folded: Vec<PathBuf>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let home = xx_desktop::xdg::home();
        let items = folded
            .iter()
            .enumerate()
            .rev()
            .map(|(i, path)| {
                let label = if *path == home {
                    "Home".to_string()
                } else {
                    xx_core::localized::shown_folder_name(path)
                        .or_else(|| Some(path.file_name()?.to_string_lossy().into_owned()))
                        .unwrap_or_else(|| "/".into())
                };
                MenuItem::new(format!("crumb:{i}"), label).icon("icons/folder.svg")
            })
            .collect();
        self.folded_crumbs = folded;
        self.show_menu(items, Vec::new(), position, window, cx);
    }

    /// Focus the search field; a collapsed one then opens in the breadcrumb's place. Just after
    /// navigating the field is new and has no focus handle until it renders, so wait a frame.
    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_mounted.get() {
            self.search.focus_handle(cx).focus(window, cx);
        } else {
            let search = self.search.clone();
            window.on_next_frame(move |window, cx| search.focus_handle(cx).focus(window, cx));
        }
        cx.notify();
    }

    /// The search field with its trailing key hint (`SEARCH_HINT_INSET` keeps text clear of it).
    /// `hint`: room for the "Ctrl+F" hint beside the placeholder (the narrow field has none).
    fn render_search(
        &self,
        hint: bool,
        focused: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let completions = focused.then(|| self.render_completions(p, cx)).flatten();
        let field = self.render_search_field(hint, p, cx);
        div()
            .min_w_0()
            .relative()
            .child(field)
            // Outside the field, whose round ends would cut it off.
            .children(completions)
    }

    fn render_search_field(&self, hint: bool, p: Palette, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .min_w_0()
            // macOS: Finder's round-ended field.
            .when(p.mac, |d| d.rounded(p.corner(17.)).overflow_hidden())
            .on_mouse_down(MouseButton::Left, stop)
            .on_action(cx.listener(Self::complete_search))
            .on_action(cx.listener(|this, _: &SubmitSearch, window, cx| {
                let text = this.search.read(cx).query().to_owned();
                if text.trim().is_empty() {
                    window.dispatch_action(Box::new(FocusList), cx);
                } else {
                    this.start_search(&text, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusList, window, cx| {
                window.focus(&this.list_focus, cx);
                if this.listing.selection_len() == 0 && !this.listing.is_empty() {
                    this.listing.select_only(0);
                }
                this.after_selection(Some(0), cx);
            }))
            .relative()
            .child(self.search.clone())
            // The design's trailing key hint; mkit's SearchField has no slot for one yet
            // (spikes/mkit-components/RESULTS.md). Hidden once there's a query.
            .when(hint && self.search.read(cx).query().is_empty(), |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(11.))
                        .flex()
                        .items_center()
                        .text_size(px(12.))
                        .text_color(p.text_muted)
                        .child(crate::keymap::name_of(
                            "FocusSearch",
                            pick("Ctrl+F", ""),
                            cx,
                        )),
                )
            })
    }

    fn render_view_switcher(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        // Icon-only segmented control: mkit's SegmentedControl has text labels only at the
        // pinned rev (spikes/mkit-components/RESULTS.md), so this follows the design directly.
        let view = self.settings.mode;
        let seg = |id: &'static str, ic: &'static str, label: &'static str, mode: ViewMode| {
            let on = mode == view;
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .aria_toggled(if on {
                    gpui::Toggled::True
                } else {
                    gpui::Toggled::False
                })
                .w(px(if p.mac { 36. } else { 32. }))
                .h(px(if p.panels { 24. } else { 28. }))
                .rounded(p.corner(if p.mac { 14. } else { 4. }))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(on && !p.mac, |d| d.bg(p.background).shadow_sm())
                .when(on && p.mac, |d| d.bg(p.capsule_on))
                .when(!on && p.mac, |d| d.hover(|s| s.bg(p.hover)))
                .on_mouse_down(MouseButton::Left, stop)
                .child(icon(ic, 16., if on { p.text } else { p.text_muted }))
        };
        let set = |mode: ViewMode| {
            cx.listener(
                move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                    this.set_view_mode(mode, cx)
                },
            )
        };
        div()
            .id("view-switcher")
            .role(Role::Group)
            .aria_label("View")
            .flex()
            .flex_none()
            .gap(px(2.))
            .p(px(2.))
            .bg(if p.panels { p.surface } else { p.muted })
            .rounded(p.corner(6.))
            .when(p.mac, |d| {
                d.h(px(34.))
                    .items_center()
                    .px(px(3.))
                    .rounded(p.corner(17.))
                    .bg(p.capsule)
                    .shadow(crate::widgets::capsule_edge(p))
            })
            .children({
                let list = tip(
                    hint("List view", "ShowList", pick("Ctrl+1", ""), cx),
                    seg("view-list", "list", "List view", ViewMode::List)
                        .on_click(set(ViewMode::List)),
                );
                let icons = tip(
                    hint("Icon view", "ShowIcons", pick("Ctrl+2", ""), cx),
                    seg("view-icons", "grid", "Icon view", ViewMode::Icons)
                        .on_click(set(ViewMode::Icons)),
                );
                // Finder's order, which is also that of its keys.
                if crate::words::MAC {
                    [icons, list]
                } else {
                    [list, icons]
                }
            })
            .child(tip(
                hint("Column view", "ShowColumns", pick("Ctrl+3", ""), cx),
                seg("view-columns", "columns", "Column view", ViewMode::Columns)
                    .on_click(set(ViewMode::Columns)),
            ))
            .child(tip(
                hint("Gallery view", "ShowGalleryView", pick("Ctrl+4", ""), cx),
                seg(
                    "view-gallery",
                    "gallery-view",
                    "Gallery view",
                    ViewMode::Gallery,
                )
                .on_click(set(ViewMode::Gallery)),
            ))
    }

    /// The content area: the active view, with list keyboard handling around it.
    fn render_content(
        &self,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // My Computer covers the listing (`~`, underneath) and its inspector and bars.
        if self.is_computer() {
            return self.render_computer(p, window, cx);
        }
        if self.is_gallery() {
            return self.render_gallery(p, window, cx);
        }
        let body: AnyElement = if self.listing_blocked() {
            // The bar above says why; nothing to list.
            div().flex_1().into_any_element()
        } else if self.listing.is_empty() && self.settings.mode != ViewMode::Columns {
            let empty = self.render_empty(p, cx);
            self.below_parent_row(empty, p, cx)
        } else {
            match self.settings.mode {
                ViewMode::List => self.render_list_view(p, window, cx),
                ViewMode::Icons => {
                    let icons = self.render_icon_view(p, window, cx);
                    self.below_parent_row(icons, p, cx)
                }
                ViewMode::Columns => self.render_column_view(p, cx),
                ViewMode::Gallery => self.render_gallery_view(p, cx),
            }
        };
        // B26: a view just switched to fades in from faint.
        let body = match crate::motion::duration(|m| m.normal_ms, cx) {
            Some(duration) if self.view_fades > 0 => view_fade(body, self.view_fades, duration),
            _ => body,
        };
        // F11: the inspector beside the view. Columns has one, and Gallery its picture (V7).
        let body = if self.preview.inspector && self.settings.mode != ViewMode::Columns {
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(div().flex().flex_col().flex_1().min_w_0().child(body))
                .child(self.render_inspector_pane(p, cx))
                .into_any_element()
        } else {
            body
        };
        // B8: Trash has its own bar with Restore and Empty Trash.
        #[cfg(target_os = "macos")]
        let old_tags = self.render_old_tags(p, cx);
        #[cfg(not(target_os = "macos"))]
        let old_tags = None::<AnyElement>;
        let old_trash = self.render_old_trash(p, cx).or(old_tags);
        let trash_bar = self.render_trash_bar(p, cx);
        // MAC-X2: where a search looks, and its kind, tag and date.
        #[cfg(target_os = "macos")]
        let trash_bar = trash_bar.or_else(|| self.render_search_bar(p, cx));
        let trash_bar = self.render_draft_bar(p, cx).or(trash_bar);
        // V12: the terms of what is typed or searched for.
        let terms = self.render_terms(p, cx);
        let body = if old_trash.is_some() || trash_bar.is_some() || terms.is_some() {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .children(old_trash)
                .children(trash_bar)
                .children(terms)
                .child(div().flex().flex_col().flex_1().min_h_0().child(body))
                .into_any_element()
        } else {
            body
        };
        // B18: a folder that takes longer than SLOW_LOAD to list shows a busy strip on top.
        let body = if self.listing.loading && self.slow_load {
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(body)
                .child(loading_strip(self.generation, cx))
                .into_any_element()
        } else {
            body
        };
        // N14: the server bar at a share's root, under any message bar.
        let body = match self.render_server_bar(cx) {
            Some(bar) => div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(bar)
                .child(div().flex().flex_col().flex_1().min_h_0().child(body))
                .into_any_element(),
            None => body,
        };
        // B7: the message bar sits above the view.
        let body = match self.render_problem() {
            Some(bar) => div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(bar)
                .child(div().flex().flex_col().flex_1().min_h_0().child(body))
                .into_any_element(),
            None => body,
        };
        let mv = |m: Move, extend: bool| {
            move |this: &mut Self, cx: &mut Context<Self>| this.move_cursor(m, extend, cx)
        };
        macro_rules! on_move {
            ($el:expr, $action:ty, $m:expr, $ext:expr) => {
                $el.on_action(cx.listener(move |this, _: &$action, _, cx| mv($m, $ext)(this, cx)))
            };
        }
        let mut el = div()
            .id("file-view")
            .key_context(if self.in_split {
                "FileList SplitPaneFiles"
            } else {
                LIST_CONTEXT
            })
            .track_focus(&self.list_focus)
            .role(Role::Group)
            .aria_label("Files")
            .on_action(cx.listener(Self::open_keyboard_item_menu))
            .on_action(
                cx.listener(|this, _: &preview::TogglePreview, _, cx| this.toggle_inspector(cx)),
            )
            .on_action(
                cx.listener(|this, _: &Slideshow, window, cx| this.start_slideshow(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleQuickLook, window, cx| {
                this.toggle_quick_look(window, cx)
            }))
            .on_action(cx.listener(Self::open_selected))
            .on_action(cx.listener(Self::open_selection_in_tab));
        el = on_move!(el, SelectNext, Move::Down, false);
        el = on_move!(el, SelectPrevious, Move::Up, false);
        el = on_move!(el, SelectLeft, Move::Left, false);
        el = on_move!(el, SelectRight, Move::Right, false);
        el = on_move!(el, SelectFirst, Move::First, false);
        el = on_move!(el, SelectLast, Move::Last, false);
        el = on_move!(el, SelectPageUp, Move::PageUp, false);
        el = on_move!(el, SelectPageDown, Move::PageDown, false);
        el = on_move!(el, ExtendNext, Move::Down, true);
        el = on_move!(el, ExtendPrevious, Move::Up, true);
        el = on_move!(el, ExtendLeft, Move::Left, true);
        el = on_move!(el, ExtendRight, Move::Right, true);
        el = on_move!(el, ExtendFirst, Move::First, true);
        el = on_move!(el, ExtendLast, Move::Last, true);
        el = on_move!(el, ExtendPageUp, Move::PageUp, true);
        el = on_move!(el, ExtendPageDown, Move::PageDown, true);
        let el = Self::folder_drop(el, self.location.clone(), cx);
        el.on_action(cx.listener(|this, _: &NewFolder, window, cx| this.new_folder(window, cx)))
            .on_action(cx.listener(|this, _: &RenameFiles, window, cx| {
                this.rename_items(this.selected_paths(), window, cx)
            }))
            .on_action(cx.listener(|this, _: &TrashFiles, window, cx| {
                if this.is_trash() {
                    this.confirm_delete(this.selected_paths(), window, cx);
                } else {
                    this.trash_items(this.selected_paths(), window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DeleteFiles, window, cx| {
                this.confirm_delete(this.selected_paths(), window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewFolderWithSelection, window, cx| {
                this.folder_with_selection(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleDraft, _, cx| this.toggle_draft(cx)))
            .on_action(cx.listener(|this, _: &DuplicateFiles, _, cx| {
                if !this.is_trash() && !this.held_by_draft("Duplicate", cx) {
                    let paths = this.selected_paths();
                    let here = this.folder_of(paths.iter().map(PathBuf::as_path));
                    crate::operations::duplicate(paths, here, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &CopyFiles, _, cx| {
                this.clipboard_copy(this.selected_paths(), false, cx)
            }))
            .on_action(cx.listener(|this, _: &CutFiles, _, cx| {
                this.clipboard_copy(this.selected_paths(), true, cx)
            }))
            .on_action(
                cx.listener(|this, _: &PasteFiles, window, cx| this.clipboard_paste(window, cx)),
            )
            .on_action(cx.listener(|this, _: &MoveClipboardFiles, window, cx| {
                this.paste_files(true, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &properties::ShowProperties, window, cx| {
                    this.properties_for_selection(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &UndoFileOperation, _, cx| this.undo_file_operation(cx)),
            )
            .on_action(
                cx.listener(|this, _: &RedoFileOperation, _, cx| this.redo_file_operation(cx)),
            )
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.listing.select_all();
                this.after_selection(None, cx)
            }))
            .on_action(cx.listener(|this, _: &InvertSelection, _, cx| {
                this.listing.invert_selection();
                this.after_selection(None, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectMatching, window, cx| {
                this.prompt_select_matching(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ClearSelection, window, cx| {
                this.clear_selection_or_filter(window, cx)
            }))
            .on_action(cx.listener(|this, _: &CopyPath, _, cx| {
                let paths = this.selected_paths();
                this.copy_paths(&paths, cx)
            }))
            .on_key_down(cx.listener(Self::on_list_key))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    this.open_menu(None, e.position, window, cx)
                }),
            )
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .relative()
            .bg(p.background)
            .text_color(p.text)
            .child(body)
            .child(self.column_resize_events(cx))
            .into_any_element()
    }

    fn status_text(&self) -> String {
        if let Some(n) = &self.notice {
            return n.clone();
        }
        if let Some(mut s) = self.search_status() {
            let sel = self.listing.selected_entries();
            if let Some(summary) = selection_summary(&sel, self.listing.selected_bytes()) {
                s.push_str(" · ");
                s.push_str(&summary);
            }
            return s;
        }
        let n = self.listing.len();
        let total = self.listing.total_len();
        let count = |n: usize| xx_core::format_count(n as u64);
        let sel = self.listing.selected_entries();
        // UI-5: with everything selected, say so once instead of repeating the count.
        let all = sel.len() > 1 && sel.len() == n && !self.listing.loading;
        let mut s = match (all, !self.listing.is_filtered()) {
            (true, true) => format!("All {} items selected", count(n)),
            (true, false) => format!("{} of {} items, all selected", count(n), count(total)),
            (false, true) => format!("{} item{}", count(n), if n == 1 { "" } else { "s" }),
            (false, false) => format!("{} of {} items", count(n), count(total)),
        };
        if self.listing.loading {
            // UI-22: a big or slow folder counts up as its items arrive.
            s = format!("Loading… {s}{}", if n > 0 { " so far" } else { "" });
        }
        let bytes = self.listing.selected_bytes();
        let summary = if all {
            selection_details(&sel, bytes)
        } else {
            selection_summary(&sel, bytes)
        };
        if let Some(summary) = summary {
            s.push_str(" · ");
            s.push_str(&summary);
        }
        s
    }

    /// DU-LINKS: scan the disk this folder is on, from the top of its filesystem.
    fn analyze_this_disk(&mut self, cx: &mut Context<Self>) {
        let root = xx_du::mounts::MountTable::current().top_of_path(&self.location);
        cx.emit(PaneEvent::AnalyzeDiskUsage(root));
    }

    /// "12 GB free", and whether that is low (B17); None until measured, and with a notice.
    fn free_text(&self) -> Option<(String, bool)> {
        if self.notice.is_some() {
            return None;
        }
        self.free.map(|(avail, total)| {
            (
                format!("{} free", format_size(avail)),
                low_space(avail, total),
            )
        })
    }

    /// Whether the status bar shows (S33): unless hidden in Settings, and then still while it
    /// has a notice to give, as a compact bar.
    fn shows_status(&self, cx: &App) -> bool {
        crate::settings::general(cx).status_bar != xx_core::config::StatusBar::Hidden
            || self.notice.is_some()
    }

    /// The selection as the hidden status bar would say it, for the window's title (S33).
    /// The folder's whole path for the window's title (S11); a view that isn't a folder keeps
    /// its name.
    pub(crate) fn title_path(&self) -> String {
        let named = self.is_computer()
            || self.gallery_crumbs().is_some()
            || self.location == xx_desktop::places::trash_files_dir();
        if self.location.is_absolute() && !named {
            self.location.display().to_string()
        } else {
            self.tab_title().to_string()
        }
    }

    pub(crate) fn title_selection(&self, cx: &App) -> Option<String> {
        if crate::settings::general(cx).status_bar != xx_core::config::StatusBar::Hidden {
            return None;
        }
        let sel = self.listing.selected_entries();
        selection_summary(&sel, self.listing.selected_bytes())
    }

    fn render_status(
        &self,
        p: Palette,
        active: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // S33: the compact bar has no path or zoom slider; a hidden one shows that way too
        // while it has a notice.
        let (compact, zoom_on, free_on) = {
            let prefs = crate::settings::general(cx);
            (
                prefs.status_bar != xx_core::config::StatusBar::Full,
                prefs.status_zoom,
                prefs.status_free_space,
            )
        };
        // Takes the width the status text leaves; measured each frame so the path can fold.
        let measured = self.status_path_width.clone();
        let shell = cx.entity_id();
        let mut crumbs = div()
            .id("path-bar")
            .role(Role::Navigation)
            .aria_label("Path")
            .relative()
            .flex_1()
            .flex()
            .items_center()
            .gap(px(STATUS_GAP))
            .font_family(crate::theme::figures())
            .min_w_0()
            .overflow_hidden()
            .child(
                gpui::canvas(
                    move |bounds, window, _| {
                        let width = crate::scale::units(bounds.size.width);
                        if (measured.get() - width).abs() > 0.5 {
                            measured.set(width);
                            // Lay the path out again for the new width.
                            window.on_next_frame(move |_, cx| cx.notify(shell));
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        // Copy path still copies the real path.
        let (mut acc, first, skip) = match self.named_root() {
            Some((root, label, _)) => {
                let skip = root.components().count();
                (root, label, skip)
            }
            None => {
                let root = xx_core::paths::root_of(&self.location);
                let skip = root.components().count();
                (root, xx_core::paths::root_name(&self.location), skip)
            }
        };
        // Every segment, the root first: where it goes and what it says.
        let mut segments = vec![(acc.clone(), first)];
        for part in self.location.components().skip(skip) {
            acc.push(part);
            segments.push((acc.clone(), part.as_os_str().to_string_lossy().into_owned()));
        }
        let n = segments.len();
        let fit = match self.status_path_width.get() {
            space if space > 0. => {
                let width = |text: &str| status_text_width(window, text);
                let widths: Vec<f32> = segments.iter().map(|(_, label)| width(label)).collect();
                header_fit::fold(
                    &widths,
                    space,
                    width("›") + 2. * STATUS_GAP,
                    width("…"),
                    STATUS_CURRENT_MIN,
                )
            }
            // The first frame, before there is a width: everything, clipped.
            _ => header_fit::fold(&[], 0., 0., 0., 0.),
        };
        let folded: Vec<PathBuf> = segments[..fit.first]
            .iter()
            .map(|(path, _)| path.clone())
            .collect();
        if fit.ellipsis {
            crumbs = crumbs
                .child(
                    div()
                        .id("status-folded")
                        .debug_selector(|| "status-folded".into())
                        .role(Role::Button)
                        .aria_label("Parent folders")
                        .flex_none()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                            this.open_folded_crumbs(folded.clone(), e.position(), window, cx);
                        }))
                        .child("…"),
                )
                .child(div().flex_none().child("›"));
        }
        for (i, (target, label)) in segments.into_iter().enumerate().skip(fit.first) {
            let current = i + 1 == n;
            if i > fit.first {
                crumbs = crumbs.child(div().flex_none().child("›"));
            }
            let crumb = if i == 0 {
                div()
                    .id("status-root")
                    .debug_selector(|| "status-root".into())
                    .when(skip > 1 && current, |d| d.text_color(p.text))
            } else {
                div()
                    .id(("status-crumb", i - 1))
                    .debug_selector(move || format!("status-crumb-{}", i - 1))
                    .when(current, |d| d.text_color(p.text))
            };
            crumbs = crumbs.child(
                crumb
                    .cursor_pointer()
                    .whitespace_nowrap()
                    // Only the current folder gives way, and only when it alone doesn't fit.
                    .when(current, |d| d.min_w_0().text_ellipsis_middle())
                    .when(!current, |d| d.flex_none())
                    .on_click(cx.listener(move |this, _, _, cx| this.navigate(target.clone(), cx)))
                    .child(label),
            );
        }
        div()
            .id("status-bar")
            .debug_selector(|| "status-bar".into())
            .min_h(px(if compact { 22. } else { 28. }))
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .px(px(if compact { 10. } else { 12. }))
            .border_t_1()
            .border_color(if active && self.in_split {
                p.focus
            } else if active {
                p.border
            } else {
                p.subtle_border
            })
            .when(active, |d| d.bg(p.chrome_fill()))
            .when(!active, |d| d.bg(p.background))
            .text_size(px(if compact { 11. } else { 12. }))
            .line_height(px(if compact { 14. } else { 16. }))
            .text_color(p.text_muted)
            .when(!compact, |d| d.child(crumbs))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    // Finder's lock: an NFS share through GVfs is browse-and-copy-off (N6), and
                    // so is a drive mounted read-only (MAC-E9).
                    .when_some(
                        crate::volumes::read_only_reason(&self.location, cx),
                        |d, why| {
                            d.child(
                                div()
                                    .id("read-only")
                                    .debug_selector(|| "read-only".into())
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .aria_label(why)
                                    .child(crate::widgets::icon("lock", 12., p.text_muted))
                                    .child("Read-only"),
                            )
                            .child("·")
                        },
                    )
                    // UI-16: says so, and a click lets the panes go their own ways.
                    .when(self.in_split && self.in_step, |d| {
                        d.child(
                            div()
                                .id("in-step")
                                .debug_selector(|| "in-step".into())
                                .role(Role::Button)
                                .aria_label("Panes in step. Click to let them move on their own")
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .cursor_pointer()
                                .child(crate::widgets::icon("link", 12., p.text_muted))
                                .child("In step")
                                // Not the pane's: clearing the notice there would lengthen
                                // the path and move this from under the pointer.
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                                    cx.emit(PaneEvent::ToggleInStep)
                                })),
                        )
                        .child("·")
                    })
                    .when(self.protected, |d| {
                        d.child(
                            div()
                                .id("protected")
                                .debug_selector(|| "protected".into())
                                .role(Role::Button)
                                .aria_label("Protected by macOS. Why?")
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .cursor_pointer()
                                .child(crate::widgets::icon("lock", 12., p.text_muted))
                                .child("Protected by macOS")
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    crate::doctor::diagnose_and_open(
                                        vec![(
                                            this.location.clone(),
                                            xx_core::access::Need::Create,
                                        )],
                                        Vec::new(),
                                        std::rc::Rc::new(|_, _| {}),
                                        window,
                                        cx,
                                    );
                                })),
                        )
                        .child("·")
                    })
                    .child(
                        self.gallery_status(cx)
                            .or_else(|| self.computer_status(cx))
                            .unwrap_or_else(|| self.status_text()),
                    )
                    // V11: what the column headers filter by; a click stops it.
                    .when_some(self.facets_text(), |d, text| {
                        d.child("·").child(
                            div()
                                .id("facets")
                                .debug_selector(|| "facets".into())
                                .role(Role::Button)
                                .aria_label(format!("Clear column filters: {text}"))
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .max_w(px(280.))
                                .text_color(p.link)
                                .cursor_pointer()
                                .child(div().min_w_0().truncate().child(text))
                                .child(crate::widgets::icon("close", 12., p.link))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.clear_facets(cx)
                                    }),
                                ),
                        )
                    })
                    // UI-32: take back what the notice reports, as Ctrl+Z would.
                    .when(self.notice.is_some() && self.notice_undo.is_some(), |d| {
                        d.child("·").child(
                            div()
                                .id("notice-undo")
                                .debug_selector(|| "notice-undo".into())
                                .role(Role::Button)
                                .aria_label("Undo")
                                .text_color(p.link)
                                .cursor_pointer()
                                .child("Undo")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.undo_from_notice(cx)
                                })),
                        )
                    })
                    .when(self.notice.is_some() && self.notice_admin.is_some(), |d| {
                        d.child("·").child(
                            div()
                                .id("notice-admin")
                                .debug_selector(|| "notice-admin".into())
                                .role(Role::Button)
                                .aria_label("Try as Administrator")
                                .text_color(p.link)
                                .cursor_pointer()
                                .child("Try as Administrator")
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    this.admin_from_notice(window, cx)
                                })),
                        )
                    })
                    // A server slow to answer: stop waiting for it.
                    .when(self.notice.is_some() && self.network_connecting, |d| {
                        d.child("·").child(
                            div()
                                .id("notice-cancel-connect")
                                .debug_selector(|| "notice-cancel-connect".into())
                                .role(Role::Button)
                                .aria_label("Cancel")
                                .text_color(p.link)
                                .cursor_pointer()
                                .child("Cancel")
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.cancel_connecting(cx)
                                })),
                        )
                    })
                    // An index answered: one click walks the folder instead (plan §6.8).
                    .when(self.notice.is_none() && self.search_from_index(cx), |d| {
                        d.child("·").child(
                            div()
                                .id("search-live")
                                .debug_selector(|| "search-live".into())
                                .role(Role::Button)
                                .aria_label("Search live: walk the folder instead of the index")
                                .text_color(p.link)
                                .cursor_pointer()
                                .child("Search live")
                                .on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| this.search_live(cx)),
                                ),
                        )
                    })
                    .when_some(self.free_text().filter(|_| free_on), |d, (free, low)| {
                        let text = div()
                            .id("free-space")
                            .debug_selector(|| "free-space".into())
                            // DU-LINKS: low, it leads to a scan of the disk.
                            .when(low, |d| {
                                d.text_color(p.warning)
                                    .font_weight(FontWeight::MEDIUM)
                                    .role(Role::Link)
                                    .aria_label(format!(
                                        "Low disk space: {free}. Analyze disk usage"
                                    ))
                                    .cursor_pointer()
                                    .hover(|d| d.underline())
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.analyze_this_disk(cx)
                                    }))
                            })
                            .child(free);
                        d.child("·").child(if low {
                            crate::widgets::tip("Analyze disk usage", text).into_any_element()
                        } else {
                            text.into_any_element()
                        })
                    })
                    .children(
                        self.zoom_slider
                            .as_ref()
                            .filter(|_| !compact && zoom_on)
                            .map(|(_, slider, _)| {
                                // UI-7: the size the slider sets, beside it and in its tooltip. It
                                // moves in whole zoom steps, as Ctrl+= and Ctrl+− do.
                                let (what, size) = match self.gallery_tile_size() {
                                    Some(size) => ("Thumbnail size", size),
                                    None => ("Icon size", self.settings.zoom_icon_size()),
                                };
                                let size = format!("{size} px");
                                let tip_text = format!(
                                    "{what}: {size} · {}",
                                    crate::words::pick(
                                        "Ctrl+= and Ctrl+− zoom, Ctrl+0 resets",
                                        "⌘= and ⌘− zoom, ⌘0 resets"
                                    )
                                );
                                // The gap clears the thumb, which overhangs the track's ends.
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(14.))
                                    .ml(px(6.))
                                    .child(
                                        div()
                                            .id("zoom-size")
                                            .debug_selector(|| "zoom-size".into())
                                            .text_size(px(11.))
                                            .text_color(p.text_faint)
                                            .whitespace_nowrap()
                                            .child(size),
                                    )
                                    .child(tip(
                                        tip_text,
                                        div()
                                            .id("zoom-slider")
                                            .debug_selector(|| "zoom-slider".into())
                                            .w(px(96.))
                                            .child(slider.clone()),
                                    ))
                            }),
                    ),
            )
    }
}

/// How many folders Back's and Forward's menus list.
const HISTORY_MENU: usize = 15;

/// What the history menu calls each folder: its name, with where it is when two share one.
fn history_labels(paths: &[PathBuf], home: &Path) -> Vec<String> {
    let name = |path: &Path| {
        if path == home {
            "Home".to_owned()
        } else {
            xx_core::localized::shown_folder_name(path)
                .or_else(|| Some(path.file_name()?.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "/".into())
        }
    };
    let names: Vec<String> = paths.iter().map(|path| name(path)).collect();
    (paths.iter().zip(&names))
        .map(|(path, label)| {
            let shared = names.iter().filter(|n| *n == label).count() > 1;
            match path.parent() {
                Some(parent) if shared => {
                    let parent = match parent.strip_prefix(home) {
                        Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
                        Ok(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
                        Err(_) => parent.display().to_string(),
                    };
                    format!("{label} — {parent}")
                }
                _ => label.clone(),
            }
        })
        .collect()
}

/// The gap between the status bar path's segments and separators.
const STATUS_GAP: f32 = 4.;
/// Below this, the status bar shows the current folder alone, truncated (UI-2).
const STATUS_CURRENT_MIN: f32 = 48.;

/// Width of `text` in the status bar's 12 px figures font, in design units.
fn status_text_width(window: &Window, text: &str) -> f32 {
    let run = gpui::TextRun {
        len: text.len(),
        font: gpui::font(crate::theme::figures()),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    crate::scale::units(
        window
            .text_system()
            .shape_line(text.to_owned().into(), px(12.), &[run], None)
            .width,
    )
}

/// How long a status bar confirmation stays (B17).
const CONFIRMATION: Duration = Duration::from_secs(4);
/// How long a notice offers Undo (UI-32); Ctrl+Z works after that too.
const UNDO_NOTICE: Duration = Duration::from_secs(8);
/// The same for one that offers to try again as administrator, which takes longer to read.
const REFUSED_NOTICE: Duration = Duration::from_secs(20);
/// B18: how long a folder may take to list before the busy strip shows.
const SLOW_LOAD: Duration = Duration::from_millis(300);

/// The sizes the views show at one zoom: row height and icon size, and the icon view's icon.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ZoomSizes {
    row: (f32, f32),
    icon: f32,
}

/// B26: a zoom easing from the sizes it started at to the new zoom's.
struct ZoomMotion {
    from: ZoomSizes,
    duration: Duration,
    start: Instant,
}
/// How long the loading strip takes to creep to [`creep`]'s end, at Plasma's normal speed.
const LOADING_CREEP: Duration = Duration::from_secs(20);

/// B18: the strip over a folder that is slow to list, 2 px along the view's top edge. A listing
/// has no known total, so it fills from the left fast at first, then ever slower, and never
/// reaches the end; it goes when the listing does. With animations off it is a still 30%.
fn loading_strip(generation: u64, cx: &App) -> AnyElement {
    use gpui::AnimationExt as _;
    let p = crate::theme::palette(cx);
    let strip = div()
        .id("loading-strip")
        .role(Role::ProgressIndicator)
        .aria_label("Loading folder")
        .aria_description("In progress")
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(2.));
    let fill = div().h_full().bg(p.accent);
    let ms = crate::plasma::animation_ms(LOADING_CREEP.as_millis() as f32, cx);
    if ms <= 0. {
        return strip.child(fill.w(gpui::relative(0.3))).into_any_element();
    }
    strip
        .child(fill.with_animation(
            gpui::ElementId::NamedInteger("loading-strip".into(), generation),
            gpui::Animation::new(Duration::from_millis(ms as u64)),
            |fill, t| fill.w(gpui::relative(creep(t))),
        ))
        .into_any_element()
}

/// B26: the view, fading in from faint over `duration`; `serial` names the switch.
fn view_fade(view: AnyElement, serial: u64, duration: Duration) -> AnyElement {
    use gpui::AnimationExt as _;
    let ease = |t: f32| crate::motion::ease_out(t);
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .child(view)
        .with_animation(
            gpui::ElementId::NamedInteger("view-fade".into(), serial),
            gpui::Animation::new(duration).with_easing(ease),
            |view, t| view.opacity(crate::motion::lerp(0.25, 1., t)),
        )
        .into_any_element()
}

/// The loading strip's fill for a share `t` of [`LOADING_CREEP`]: about a sixth after 1 s, two
/// fifths after 3 s, four fifths after 10 s, and short of nine tenths at the end.
fn creep(t: f32) -> f32 {
    0.9 * (1. - (-4. * t.clamp(0., 1.)).exp())
}

/// The status bar's selection part (B17): "1 selected · notes.txt · 2 KB" for one item (no
/// size for a folder). Several of one kind say it once (UI-5): "3 files selected · 4.3 KB",
/// "2 folders selected"; a mix breaks it down: "3 selected · 2 folders, 1 file · 4.3 KB",
/// with the files' total size. None with nothing selected.
pub(crate) fn selection_summary(selected: &[&Entry], file_bytes: u64) -> Option<String> {
    match selected {
        [] => None,
        [one] if one.is_dir => Some(format!("1 selected · {}", one.display_name)),
        [one] => Some(format!(
            "1 selected · {} · {}",
            one.display_name,
            format_size(one.size)
        )),
        many => {
            let n = xx_core::format_count(many.len() as u64);
            let folders = many.iter().filter(|e| e.is_dir).count();
            Some(match (folders, many.len() - folders) {
                (_, 0) => format!("{n} folders selected"),
                (0, _) => format!("{n} files selected · {}", format_size(file_bytes)),
                _ => format!(
                    "{n} selected · {}",
                    selection_details(many, file_bytes).unwrap_or_default()
                ),
            })
        }
    }
}

/// What a selection is made of, when the count is said elsewhere ("All 400 items selected"):
/// "2 folders, 1 file · 4.3 KB" for a mix, the size alone for files, nothing for folders.
pub(crate) fn selection_details(selected: &[&Entry], file_bytes: u64) -> Option<String> {
    let plural = |n: usize, one: &str, many: &str| {
        format!(
            "{} {}",
            xx_core::format_count(n as u64),
            if n == 1 { one } else { many }
        )
    };
    let folders = selected.iter().filter(|e| e.is_dir).count();
    let files = selected.len() - folders;
    match (folders, files) {
        (_, 0) => None,
        (0, _) => Some(format_size(file_bytes)),
        _ => Some(format!(
            "{}, {} · {}",
            plural(folders, "folder", "folders"),
            plural(files, "file", "files"),
            format_size(file_bytes)
        )),
    }
}

/// Free space worth a warning (B17): under 5 % of the filesystem or under 1 GiB.
pub(crate) fn low_space(avail: u64, total: u64) -> bool {
    const GIB: u64 = 1 << 30;
    avail < GIB || (total > 0 && avail.saturating_mul(20) < total)
}

/// Type an entry off the UI thread: MIME (globs, then content), description, kind; folders
/// get no count here (that runs after listing, see `count_children`).
fn annotate(e: &mut Entry, mime: Option<&MimeDb>) {
    if let Some(db) = mime {
        db.annotate(e);
    }
}

/// Packages are directories for file operations and opaque for ordinary browsing.
fn browsable_folder(entry: &Entry) -> bool {
    entry.is_dir && !is_package(&entry.path)
}

fn package_contents_target(paths: &[PathBuf]) -> Option<&Path> {
    match paths {
        [path] if is_package(path) && path.is_dir() => Some(path),
        _ => None,
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn is_package(_: &Path) -> bool {
    false
}

#[cfg(target_os = "macos")]
pub(crate) fn is_package(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return false;
    };
    let extension = extension.to_ascii_lowercase();
    // Not called packages by the system, but only their app makes sense of them.
    ["framework", "plugin"].contains(&&*extension) || xx_desktop::uti::is_package(&extension)
}

/// `open_url` carries an xdg-activation token tied to the last click; GPUI's
/// `open_with_system` runs xdg-open without one (spikes/activation/RESULTS.md).
pub(crate) fn open_file(path: &Path, cx: &mut App) {
    #[cfg(all(target_os = "macos", not(test)))]
    if crate::settings::general(cx).record_recent {
        xx_sys::activation::note_recent(path);
    }
    #[cfg(windows)]
    return crate::openers::open("", vec![path.to_owned()], None, cx, |_, _| {});
    #[cfg(unix)]
    match url::Url::from_file_path(path) {
        Ok(u) => cx.open_url(u.as_str()),
        Err(()) => cx.open_with_system(path),
    }
}

/// An item's name as drawn, without its extension if `[files] extensions` says so (S2). Screen
/// readers, rename, type-ahead and the filter keep the whole name.
pub(super) fn shown_name(e: &Entry, cx: &App) -> gpui::SharedString {
    let extensions = crate::settings::extensions(cx);
    // Finder has the same setting, and it wins over the mark on an item.
    let hides = e.hides_extension && !crate::plasma::mac(cx).every_extension;
    if extensions == xx_core::config::Extensions::Show && !hides {
        return gpui::SharedString::from(e.display_name.clone());
    }
    let shown = xx_core::entry::shown_name(e, extensions, |mime| {
        // A Mac has an app for every type in our table.
        cfg!(target_os = "macos")
            || cx
                .try_global::<Desktop>()
                .is_some_and(|d| d.apps.default_for(&d.mime, mime).is_some())
    });
    gpui::SharedString::from(shown.to_owned())
}

/// An item's shown name on one line, cut in the middle when it doesn't fit (UI-3): names often
/// differ only at the end.
pub(super) fn name_line(e: &Entry, cx: &App) -> gpui::Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis_middle()
        .child(shown_name(e, cx))
}

/// [`name_line`] for a centered label, such as a tile's. The extension is drawn apart so it is
/// never cut and the "…" never runs into its dot ("IMG_202…trip.jpg", not "IMG_20….jpg"). The
/// stem is right-aligned against it: a cut stem can be a little narrower than its box, and
/// the slack then goes to the outside instead of before the extension.
pub(super) fn centered_name_line(e: &Entry, cx: &App) -> gpui::Div {
    let name = shown_name(e, cx);
    let (stem, extension) = split_extension(&name, e.is_dir);
    if extension.is_empty() {
        return name_line(e, cx);
    }
    div()
        .flex()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_right()
                .text_ellipsis_middle()
                .child(gpui::SharedString::from(stem.to_owned())),
        )
        .child(
            div()
                .flex_none()
                .child(gpui::SharedString::from(extension.to_owned())),
        )
}

/// A shown name's stem and its extension ("photo", ".jpg"). Folders, dotfiles and names whose
/// last dot starts something long ("notes.2026-12-15 draft") have no extension.
fn split_extension(name: &str, is_dir: bool) -> (&str, &str) {
    const LONGEST: usize = 8;
    match name.rfind('.') {
        Some(dot)
            if !is_dir
                && dot > 0
                && (2..=LONGEST + 1).contains(&(name.len() - dot))
                && !name[dot + 1..].contains(char::is_whitespace) =>
        {
            name.split_at(dot)
        }
        _ => (name, ""),
    }
}

fn folder_label(p: &Path) -> String {
    if p == xx_desktop::places::trash_files_dir() {
        return crate::words::bin("Trash");
    }
    if p == xx_desktop::xdg::home() {
        return "Home".into();
    }
    if let Some((root, label)) = xx_sys::mounts::gvfs_share_root(p)
        && root == p
    {
        return label;
    }
    if let Some(place) = xx_sys::cloud::place_of(p, &xx_desktop::xdg::home())
        && place.path == p
    {
        return place.name;
    }
    if let Some(name) = xx_core::localized::shown_folder_name(p) {
        return name;
    }
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| xx_core::paths::root_name(p))
}

fn sort_id(k: SortKey) -> String {
    match k {
        SortKey::Name => "sort:name".into(),
        SortKey::Column(c) => format!("sort:{}", c.token()),
    }
}

fn col_id(c: Column) -> String {
    format!("col:{}", c.label())
}

/// `~`, `~/x`, relative paths (against `base`), `file://` URIs and `xdg:` names
/// (`xx_desktop::address`) typed into the location bar.
pub fn expand_user_path(typed: &str, base: &Path) -> PathBuf {
    if typed
        .get(..4)
        .is_some_and(|head| head.eq_ignore_ascii_case("xdg:"))
    {
        let home = xx_desktop::xdg::home();
        let user_dirs =
            std::fs::read_to_string(xx_desktop::xdg::config_home().join("user-dirs.dirs")).ok();
        if let Some(Ok(p)) = xx_desktop::address::resolve_xdg(typed, &home, user_dirs.as_deref()) {
            return normalize(&p);
        }
    }
    #[cfg(windows)]
    if let Some(Ok(path)) = xx_desktop::address::resolve_shell(typed) {
        return path;
    }
    if let Ok(u) = url::Url::parse(typed)
        && u.scheme() == "file"
        && let Some(p) = xx_core::paths::from_file_url(&u)
    {
        return p;
    }
    let home = xx_desktop::xdg::home();
    let p = if typed == "~" {
        home
    } else if let Some(rest) = typed
        .strip_prefix('~')
        .and_then(|rest| rest.strip_prefix(std::path::is_separator))
    {
        home.join(rest)
    } else if typed.is_empty() {
        base.to_path_buf()
    } else {
        base.join(typed)
    };
    normalize(&p)
}

/// Lexically resolve `.` and `..` (no symlink resolution, like a shell's `cd -L`).
fn normalize(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            // `C:` alone means the drive, not the folder some terminal was last in there.
            Component::Prefix(prefix) => {
                out.push(prefix.as_os_str());
                out.push(std::path::MAIN_SEPARATOR_STR);
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        "/".into()
    } else {
        out
    }
}

/// Tab completion in the location field: the folders under the typed parent that start with
/// the typed name, completed as far as they agree; a unique match gets a trailing separator. Hidden folders only once the name starts
/// with ".", whether or not the view shows hidden files, as in Dolphin (B21).
pub fn complete_path(typed: &str, base: &Path) -> Option<String> {
    let (dir_part, prefix) = match typed.rfind(std::path::is_separator) {
        Some(i) => (&typed[..=i], &typed[i + 1..]),
        None => ("", typed),
    };
    let dir = expand_user_path(if dir_part.is_empty() { "." } else { dir_part }, base);
    // Where the disk ignores case, so does completion, and the name found replaces the typed one.
    let rules = xx_core::names::Rules::of(&dir);
    let key = |name: &str| rules.key(std::ffi::OsStr::new(name));
    let wanted = key(prefix);
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| key(n).starts_with(&wanted) && (!n.starts_with('.') || prefix.starts_with('.')))
        .collect();
    names.sort();
    let first = names.first()?;
    let mut common = first.clone();
    for n in &names[1..] {
        while !key(n).starts_with(&key(&common)) {
            common.pop();
        }
    }
    // Two folders can agree on less than was typed only in how it is spelled.
    if key(&common).len() < wanted.len() {
        common = prefix.to_owned();
    }
    let mut out = format!("{dir_part}{common}");
    if names.len() == 1 {
        out.push(std::path::MAIN_SEPARATOR);
    }
    (out != typed).then_some(out)
}

impl Focusable for Shell {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.list_focus.clone()
    }
}

impl Shell {
    /// Mouse thumb buttons go back and forward (backlog B3). On a pane they act on that pane
    /// and stop there; on the workspace root they catch presses over the shared toolbar and
    /// sidebar, which belong to the focused pane.
    pub(crate) fn history_buttons<E: InteractiveElement>(d: E, cx: &Context<Self>) -> E {
        d.on_mouse_down(
            MouseButton::Navigate(gpui::NavigationDirection::Back),
            cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.go_back(&GoBack, window, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Navigate(gpui::NavigationDirection::Forward),
            cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.go_forward(&GoForward, window, cx);
            }),
        )
    }

    pub(crate) fn shell_actions(
        d: gpui::Stateful<gpui::Div>,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        Self::history_buttons(d, cx)
            .on_action(cx.listener(Self::go_back))
            .on_action(cx.listener(Self::go_forward))
            .on_action(cx.listener(Self::go_up))
            .on_action(
                cx.listener(|this, _: &GoHome, _, cx| this.navigate(xx_desktop::xdg::home(), cx)),
            )
            .on_action(cx.listener(|this, _: &GoComputer, _, cx| this.show_computer(cx)))
            .on_action(cx.listener(|this, _: &GoRecents, _, cx| {
                this.show_recent(search::Recents::Files, cx)
            }))
            .on_action(cx.listener(|this, _: &GoDesktop, _, cx| this.go_home_folder("Desktop", cx)))
            .on_action(
                cx.listener(|this, _: &GoDocuments, _, cx| this.go_home_folder("Documents", cx)),
            )
            .on_action(
                cx.listener(|this, _: &GoDownloads, _, cx| this.go_home_folder("Downloads", cx)),
            )
            .on_action(cx.listener(|this, _: &GoApplications, _, cx| {
                this.navigate("/Applications".into(), cx)
            }))
            .on_action(cx.listener(|this, _: &GoUtilities, _, cx| {
                this.navigate("/Applications/Utilities".into(), cx)
            }))
            .on_action(cx.listener(|this, _: &OpenParentInWindow, _, cx| {
                if this.can_go_up()
                    && let Some(parent) = this.location.parent()
                {
                    let here = vec![this.location.clone()];
                    if let Err(error) = crate::open_window_selecting(parent.to_owned(), here, cx) {
                        tracing::warn!("opening a window: {error}");
                    }
                }
            }))
            .on_action(
                cx.listener(|this, _: &EmptyTrash, window, cx| {
                    this.confirm_empty_trash(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &GoCloudDrive, _, cx| this.go_cloud_drive(cx)))
            .on_action(cx.listener(Self::make_alias))
            .on_action(cx.listener(Self::run_menu_command))
            .on_action(
                cx.listener(|this, folder: &crate::menubar::GoToFolder, window, cx| {
                    window.focus(&this.list_focus, cx);
                    this.navigate(folder.0.clone(), cx);
                }),
            )
            .on_action(cx.listener(Self::show_original))
            .on_action(cx.listener(Self::toggle_hidden))
            .on_action(cx.listener(Self::reload))
            .on_action(cx.listener(|this, _: &AnalyzeDiskUsage, _, cx| {
                // The selected folder, else the one shown (§9.1).
                let dir = this
                    .listing
                    .selected_entries()
                    .into_iter()
                    .find(|e| e.is_dir)
                    .map(|e| e.path.clone())
                    .unwrap_or_else(|| this.location.clone());
                cx.emit(PaneEvent::AnalyzeDiskUsage(dir));
            }))
            .on_action(cx.listener(Self::convert_selection))
            .on_action(cx.listener(Self::extract_here_action))
            .on_action(cx.listener(Self::extract_to_action))
            .on_action(cx.listener(Self::test_archive_action))
            .on_action(cx.listener(Self::edit_location))
            .on_action(cx.listener(|this, _: &ConnectToServer, window, cx| {
                this.prompt_connect(String::new(), window, cx);
            }))
            .on_action(cx.listener(|this, _: &DisconnectCurrent, window, cx| {
                this.disconnect_current(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenTerminalHere, _, cx| {
                let here = this.location.clone();
                this.open_terminal(here, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ShowList, _, cx| this.set_view_mode(ViewMode::List, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ShowIcons, _, cx| this.set_view_mode(ViewMode::Icons, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ShowColumns, _, cx| {
                    this.set_view_mode(ViewMode::Columns, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ShowGalleryView, _, cx| {
                this.set_view_mode(ViewMode::Gallery, cx)
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom(1, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom(-1, cx)))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.reset_view_zoom(cx)))
            .on_action(
                cx.listener(|this, _: &FocusSearch, window, cx| this.focus_search(window, cx)),
            )
            .on_action(
                // Ctrl+Shift+F: search below this folder for what's in the field, or put the
                // cursor there to type a query.
                cx.listener(|this, _: &SearchBelow, window, cx| {
                    let text = this.search.read(cx).query().to_owned();
                    this.focus_search(window, cx);
                    if !text.trim().is_empty() {
                        this.start_search(&text, cx);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &ShowMoreOptions, window, cx| {
                let anchor = gpui::point(window.viewport_size().width - px(144.), px(48.));
                this.open_more_menu(anchor, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowViewOptions, window, cx| {
                let anchor = gpui::point(window.viewport_size().width - px(400.), px(48.));
                let items = vec![
                    this.view_menu(cx),
                    this.sort_menu(),
                    this.group_menu(),
                    this.columns_menu(),
                ];
                let items = items
                    .into_iter()
                    .flat_map(|menu| menu.children.into_iter().chain([MenuItem::separator()]))
                    .collect();
                this.show_menu(items, Vec::new(), anchor, window, cx);
            }))
    }

    pub(crate) fn set_pane_context(
        &mut self,
        active: bool,
        split: bool,
        in_step: bool,
        cx: &mut Context<Self>,
    ) {
        if self.pane_active != active || self.in_split != split || self.in_step != in_step {
            self.pane_active = active;
            self.in_split = split;
            self.in_step = in_step;
            if !active {
                self.menu = None;
                self.location_bar = None;
            }
            cx.notify();
        }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_groups(cx);
        self.sync_location_bar(window, cx);
        if let Some((server, inside, open)) = self.remount_first.take() {
            cx.defer_in(window, move |this, window, cx| {
                this.remount_then(server, inside, open, window, cx)
            });
        }
        // B26: a zoom easing draws every frame, keeping the cursor in view as rows grow or
        // shrink, and once more at the end.
        if let Some(motion) = &self.zoom_motion {
            if motion.start.elapsed() < motion.duration {
                window.request_animation_frame();
            } else {
                self.zoom_motion = None;
            }
            if let Some(ix) = self.listing.cursor_index() {
                self.scroll
                    .scroll_to_item(self.scroll_row(ix), ScrollStrategy::Nearest);
            }
        }
        let p = palette(cx);
        // The file views' own palette: light inside dark chrome (theme "dark-chrome").
        let content = crate::theme::palette(cx);
        // Scrolling doesn't go through `publish`; notice it here (B19).
        if self.visible
            && !self.listing.loading
            && (self.scrolled_by() - self.last_view.borrow().scroll).abs() >= 1.
        {
            self.note_view(cx);
        }
        self.sync_preview(cx);
        #[cfg(target_os = "macos")]
        self.sync_image_text(cx);
        #[cfg(target_os = "linux")]
        self.sync_media(cx);
        self.sync_rich(window, cx);
        self.sync_zoom_slider(cx);
        self.prepare_problem_alert(window, cx);
        let quick_look = self.render_quick_look(p, window, cx);
        let item_tip = self.render_item_tip(p, cx);
        let pane = div()
            .flex_1()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.hide_item_tip(cx);
                    if !this.focus.contains_focused(window, cx) {
                        this.focus_listing(window, cx);
                    }
                    // A notice that offers Undo stays for its few seconds (UI-32): clearing it
                    // here would move the link from under the pointer before the click lands.
                    if this.notice_undo.is_none()
                        && this.notice_admin.is_none()
                        && this.notice.take().is_some()
                    {
                        cx.notify();
                    }
                }),
            )
            .on_scroll_wheel(
                cx.listener(|this, _: &gpui::ScrollWheelEvent, _, cx| this.hide_item_tip(cx)),
            )
            .when(crate::words::MAC, |pane| self.trackpad(pane, p, cx))
            // The drag cursor follows the drop under the pointer and the modifier keys (B18).
            .on_drag_move(
                cx.listener(|this, e: &gpui::DragMoveEvent<DragFiles>, window, cx| {
                    if e.bounds.contains(&e.event.position) {
                        this.dragging = Some(e.drag(cx).paths());
                        this.update_drag_cursor(window, cx);
                    } else {
                        this.leave_drag(window, cx);
                        #[cfg(windows)]
                        this.drag_out(e, window, cx);
                    }
                }),
            )
            .on_modifiers_changed(cx.listener(|this, _, window, cx| {
                if cx.has_active_drag() {
                    this.update_drag_cursor(window, cx);
                }
            }))
            .child(self.render_content(content, window, cx))
            .when(self.shows_status(cx), |d| {
                d.child(self.render_status(p, self.pane_active, window, cx))
            });
        let pane = Self::history_buttons(pane, cx);
        let root = div()
            .id("shell")
            .track_focus(&self.focus)
            .when(!self.attached, |d| {
                Self::shell_actions(d.key_context(SHELL_CONTEXT), cx)
            })
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .when(self.attached, |d| d.child(pane))
            .when(!self.attached, |d| {
                d.bg(p.background)
                    .text_color(p.text)
                    .font_family(p.font)
                    .text_size(px(p.text_size.0))
                    .line_height(px(p.text_size.1))
                    .child(self.render_sidebar(p, window, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(self.render_header(p, false, None, window, cx))
                            .child(self.render_content(content, window, cx))
                            .when(self.shows_status(cx), |d| {
                                d.child(self.render_status(p, true, window, cx))
                            }),
                    )
            })
            .children(item_tip)
            .when_some(self.menu.as_ref(), |d, m| {
                // mkit's menu doesn't occlude the rows beneath it. The backdrop covers the
                // whole window: in a workspace the sidebar is drawn beside this pane, and a
                // sidebar entry's menu sits over it (B12).
                let viewport = window.viewport_size();
                d.child(
                    gpui::deferred(
                        gpui::anchored()
                            .position_mode(gpui::AnchoredPositionMode::Window)
                            .position(Point::default())
                            .child(
                                div()
                                    .id("menu-backdrop")
                                    .w(viewport.width)
                                    .h(viewport.height)
                                    .occlude(),
                            ),
                    )
                    .with_priority(mkit::core::overlay::layer::POPOVER - 1),
                )
                .child(m.menu.clone())
            })
            .when_some(
                self.file_prompt
                    .as_ref()
                    .filter(|prompt| !prompt.window_wide),
                // Through the overlay, so a Select's list paints above the dialog.
                |d, prompt| d.child(properties::overlay(prompt.dialog.clone())),
            )
            .when_some(
                (!self.attached).then(|| self.connection_dialog()).flatten(),
                |d, dialog| d.child(properties::overlay(dialog)),
            )
            .when_some(
                (!self.attached).then(|| self.properties_dialog()).flatten(),
                |d, dialog| d.child(properties::overlay(dialog)),
            )
            .when_some(
                (!self.attached).then(|| self.format_dialog()).flatten(),
                |d, dialog| d.child(properties::overlay(dialog)),
            )
            .when_some(
                (!self.attached)
                    .then(|| self.photo_import_dialog())
                    .flatten(),
                |d, dialog| d.child(properties::overlay(dialog)),
            )
            .when_some(
                (!self.attached).then(|| self.archive_dialog()).flatten(),
                |d, dialog| d.child(properties::overlay(dialog)),
            )
            .when(!self.attached, |d| {
                d.children(
                    (self.extract_dialogs().into_iter().enumerate())
                        .map(|(step, dialog)| properties::overlay_at(dialog, step)),
                )
            })
            .when_some(
                (!self.attached).then(|| self.convert_dialog()).flatten(),
                |d, dialog| d.child(properties::overlay(dialog)),
            )
            .children(quick_look)
            .into_any_element();
        // Every image this window draws (thumbnails, theme icons) goes through the shared,
        // byte-bounded cache.
        let root = crate::image_lru::within(cx)
            .size_full()
            .child(root)
            .into_any_element();
        if self.attached {
            root
        } else {
            csd::decorate(root, crate::theme::frame(p.border), window, cx)
        }
    }
}

/// View settings for a folder. Trash (B8) starts with Original location and Deletion time,
/// newest first, until it has settings of its own, and has no column view; other folders
/// never show the Trash-only columns.
fn folder_settings(
    views: &xx_core::ViewStore,
    location: &Path,
    rules: &xx_core::config::GeneralPrefs,
) -> ViewSettings {
    let mut settings = views.get(location);
    // Sorting rules are settings (S3), not view properties; folders first is a default for
    // folders that haven't chosen.
    settings.sort.natural = rules.natural_sort;
    settings.sort.case_sensitive = rules.case_sensitive;
    settings.sort.folder_size = rules.folder_size;
    if !views.has_own(location) {
        settings.sort.folders_first = rules.folders_first;
    }
    if location == xx_desktop::places::trash_files_dir() {
        if !views.has_own(location) {
            settings.columns = Column::TRASH.to_vec();
            settings.sort = xx_core::SortSpec {
                key: SortKey::Column(Column::Deleted),
                descending: true,
                ..settings.sort
            };
        }
        if settings.mode == ViewMode::Columns {
            settings.mode = ViewMode::List;
        }
    } else {
        // New folders take the last-used settings, which may have been Trash's.
        settings.columns.retain(|c| !c.trash_only());
        if matches!(settings.sort.key, SortKey::Column(c) if c.trash_only()) {
            settings.sort = xx_core::SortSpec {
                key: SortKey::Name,
                descending: false,
                ..settings.sort
            };
        }
    }
    settings
}

/// What stands between two crumbs, 14 px wide: an arrow, or OpenCode's slash in Dark.
fn crumb_separator(p: Palette) -> AnyElement {
    if !p.panels {
        return icon("chevron-right", 14., p.disabled).into_any_element();
    }
    div()
        .w(px(14.))
        .flex()
        .flex_none()
        .justify_center()
        .text_color(p.text_faint)
        .child("/")
        .into_any_element()
}

/// One breadcrumb segment and the width it takes in the header.
struct Crumb {
    path: PathBuf,
    label: String,
    icon: Option<&'static str>,
    width: f32,
}

/// Width of `text` in the header's UI font, in design units.
fn text_width(window: &Window, text: &str, weight: FontWeight) -> f32 {
    let (family, size) = if crate::theme::panels() {
        (blackbird::fonts::INTER, 13.)
    } else {
        (crate::assets::SANS, 14.)
    };
    let mut font = gpui::font(family);
    font.weight = weight;
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    crate::scale::units(
        window
            .text_system()
            .shape_line(text.to_owned().into(), px(size), &[run], None)
            .width,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_loading_strip_fills_from_the_left_and_never_finishes() {
        let steps: Vec<f32> = (0..=20).map(|i| super::creep(i as f32 / 20.)).collect();
        assert_eq!(steps[0], 0.);
        assert!(steps.windows(2).all(|w| w[1] > w[0]), "{steps:?}");
        assert!(steps[1] > 0.15, "it moves at once: {steps:?}");
        assert!(steps[20] < 0.9, "it never claims to be done: {steps:?}");
        assert_eq!(super::creep(3.), steps[20]);
    }

    #[test]
    fn history_menus_name_folders_and_tell_twins_apart() {
        let home = Path::new("/home/me");
        let paths: Vec<PathBuf> = ["/home/me", "/home/me/a/src", "/srv/b/src", "/", "/tmp"]
            .iter()
            .map(PathBuf::from)
            .collect();
        assert_eq!(
            history_labels(&paths, home),
            [
                "Home",
                &format!("src — ~{}a", std::path::MAIN_SEPARATOR),
                "src — /srv/b",
                "/",
                "tmp"
            ]
        );
    }

    #[test]
    fn names_keep_their_extension_apart() {
        assert_eq!(split_extension("IMG_1.jpg", false), ("IMG_1", ".jpg"));
        assert_eq!(
            split_extension("backup.tar.gz", false),
            ("backup.tar", ".gz")
        );
        // Not extensions: a dotfile, a folder, a trailing dot, something long or with spaces.
        assert_eq!(split_extension(".bashrc", false), (".bashrc", ""));
        assert_eq!(split_extension("Taxes.2026", true), ("Taxes.2026", ""));
        assert_eq!(split_extension("draft.", false), ("draft.", ""));
        assert_eq!(
            split_extension("a.verylongextension", false),
            ("a.verylongextension", "")
        );
        assert_eq!(split_extension("v1.2 final", false), ("v1.2 final", ""));
        assert_eq!(split_extension("Ünïcödé.päf", false), ("Ünïcödé", ".päf"));
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn packages_only_browse_when_show_contents_is_chosen(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("Example.APP");
        let contents = package.join("Contents");
        let ordinary_file = dir.path().join("ordinary.app");
        std::fs::create_dir_all(&contents).unwrap();
        std::fs::write(&ordinary_file, b"regular file").unwrap();
        assert_eq!(
            package_contents_target(std::slice::from_ref(&package)),
            Some(package.as_path())
        );
        assert!(package_contents_target(std::slice::from_ref(&ordinary_file)).is_none());
        assert!(package_contents_target(&[package.clone(), ordinary_file]).is_none());

        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(Desktop {
                mime: Default::default(),
                apps: xx_desktop::apps::AppIndex::load_from(&[], &[], "C").into(),
            });
        });
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(dir.path().to_owned(), cx));
        visual.run_until_parked();
        visual.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                let index = shell.listing.index_of(&package).unwrap();
                shell.open_menu(Some(index), window.bounds().center(), window, cx);
                shell.settings.mode = ViewMode::Columns;
                shell.move_cursor(Move::Right, false, cx);
                assert_eq!(shell.location, dir.path());
                shell.run_menu_item("open", window, cx);
                assert_eq!(shell.location, dir.path());
                shell.run_menu_item("show-package-contents", window, cx);
                assert_eq!(shell.location, package);
            });
        });
        visual.run_until_parked();
        visual.update(|_, cx| assert!(shell.read(cx).listing.index_of(&contents).is_some()));
    }

    #[test]
    fn the_status_bar_summarises_the_selection() {
        let file = |name: &str, size| Entry::new(PathBuf::from(name), false, size, None);
        let folder = |name: &str| Entry::new(PathBuf::from(name), true, 0, None);
        let (a, b, docs) = (
            file("/n/a.txt", 2_300_000),
            file("/n/b.bin", 1000),
            folder("/n/docs"),
        );
        assert_eq!(selection_summary(&[], 0), None);
        assert_eq!(
            selection_summary(&[&a], 2_300_000).as_deref(),
            Some("1 selected · a.txt · 2.3 MB")
        );
        assert_eq!(
            selection_summary(&[&docs], 0).as_deref(),
            Some("1 selected · docs")
        );
        assert_eq!(
            selection_summary(&[&a, &b, &docs], 2_400_000).as_deref(),
            Some("3 selected · 1 folder, 2 files · 2.4 MB")
        );
        assert_eq!(
            selection_summary(&[&docs, &docs], 0).as_deref(),
            Some("2 folders selected")
        );
        // UI-5: one kind says the count once.
        assert_eq!(
            selection_summary(&[&a, &b], 2_301_000).as_deref(),
            Some("2 files selected · 2.3 MB")
        );
        // With everything selected the count is in the headline.
        assert_eq!(
            selection_details(&[&a, &b], 2_301_000).as_deref(),
            Some("2.3 MB")
        );
        assert_eq!(selection_details(&[&docs, &docs], 0), None);
        assert_eq!(
            selection_details(&[&a, &docs], 2_300_000).as_deref(),
            Some("1 folder, 1 file · 2.3 MB")
        );
    }

    #[test]
    fn low_space_is_under_five_percent_or_a_gibibyte() {
        const GIB: u64 = 1 << 30;
        assert!(low_space(GIB - 1, 100 * GIB), "under 1 GiB");
        assert!(low_space(4 * GIB, 100 * GIB), "under 5 %");
        assert!(!low_space(5 * GIB, 100 * GIB));
        assert!(!low_space(2 * GIB, 4 * GIB), "a small disk with room");
        assert!(low_space(0, 0));
    }

    #[gpui::test]
    fn the_folder_tree_follows_the_current_folder(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        for d in ["Docs/Work", "Music", "empty", ".config/kde/x"] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        std::fs::write(home.join("notes.txt"), b"x").unwrap();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(Views(xx_core::ViewStore::default()));
            crate::sidebar_mode::set(xx_core::folder_tree::SidebarMode::Folders, cx);
            cx.set_global(crate::volumes::first());
        });
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(home.join("Docs"), cx));
        visual.update(|_, cx| shell.update(cx, |s, _| s.set_folder_home(home.clone())));
        visual.run_until_parked();
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        let rows = |visual: &mut gpui::VisualTestContext| {
            visual.update(|_, cx| shell.read(cx).folder_rows())
        };
        assert_eq!(
            rows(visual),
            ["Home", "  Docs", "  empty", "  Music", "Root"]
        );

        // Into a hidden folder: the way down shows although ~ hides dot-folders.
        visual.update(|_, cx| shell.update(cx, |s, cx| s.navigate(home.join(".config/kde"), cx)));
        visual.run_until_parked();
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        assert_eq!(
            rows(visual),
            [
                "Home",
                "  .config",
                "    kde",
                "  Docs",
                "  empty",
                "  Music",
                "Root"
            ]
        );

        // Collapsing a branch from its chevron keeps the current folder where it is.
        visual.update(|_, cx| shell.update(cx, |s, cx| s.toggle_folder(home.join(".config"), cx)));
        assert_eq!(
            rows(visual),
            ["Home", "  .config", "  Docs", "  empty", "  Music", "Root"]
        );

        // Back to Places, and F7's toggle brings the tree back.
        visual.update(|_, cx| {
            shell.update(cx, |_, cx| Shell::toggle_sidebar_mode(cx));
            assert_eq!(
                crate::sidebar_mode::get(cx),
                xx_core::folder_tree::SidebarMode::Places
            );
        });
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        visual.update(|_, cx| shell.update(cx, |_, cx| Shell::toggle_sidebar_mode(cx)));
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();
        assert_eq!(
            rows(visual),
            [
                "Home",
                "  .config",
                "    kde",
                "  Docs",
                "  empty",
                "  Music",
                "Root"
            ],
            "shown again, the tree opens the way to the current folder"
        );
    }

    #[gpui::test]
    fn arrow_keys_move_through_the_folder_tree(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        for d in ["Docs/Work", "Music", "empty"] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(Views(xx_core::ViewStore::default()));
            cx.bind_keys(key_bindings());
            crate::sidebar_mode::set(xx_core::folder_tree::SidebarMode::Folders, cx);
            cx.set_global(crate::volumes::first());
        });
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(home.join("Docs"), cx));
        visual.update(|_, cx| shell.update(cx, |s, _| s.set_folder_home(home.clone())));
        let settle = |visual: &mut gpui::VisualTestContext| {
            visual.run_until_parked();
            visual.update(|window, _| window.refresh());
            visual.run_until_parked();
        };
        settle(visual);
        visual.update(|window, cx| shell.update(cx, |s, cx| s.focus_folder_tree(window, cx)));
        let location = |visual: &mut gpui::VisualTestContext| {
            visual.update(|_, cx| shell.read(cx).location.clone())
        };
        let rows = |visual: &mut gpui::VisualTestContext| {
            visual.update(|_, cx| shell.read(cx).folder_rows())
        };
        assert_eq!(
            rows(visual),
            ["Home", "  Docs", "  empty", "  Music", "Root"]
        );

        // Down twice: the cursor moves at once, the view follows only once it rests.
        visual.simulate_keystrokes("down down");
        assert_eq!(location(visual), home.join("Docs"), "not yet");
        visual
            .executor()
            .advance_clock(std::time::Duration::from_millis(250));
        settle(visual);
        assert_eq!(location(visual), home.join("Music"));

        // Up to Docs, Right opens it (no navigation), Right again steps into Work, Enter opens
        // it at once.
        visual.simulate_keystrokes("up up right");
        settle(visual);
        assert_eq!(
            rows(visual),
            ["Home", "  Docs", "    Work", "  empty", "  Music", "Root"]
        );
        visual.simulate_keystrokes("right enter");
        settle(visual);
        assert_eq!(location(visual), home.join("Docs/Work"));

        // Left steps out to Docs; Left again closes it; Home goes to the top.
        visual.simulate_keystrokes("left left");
        settle(visual);
        assert_eq!(
            rows(visual),
            ["Home", "  Docs", "  empty", "  Music", "Root"]
        );
        visual.simulate_keystrokes("home enter");
        settle(visual);
        assert_eq!(location(visual), home);
    }

    #[gpui::test]
    fn media_columns_load_in_the_background_and_sort(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        image::RgbImage::new(20, 10)
            .save(path.join("big.png"))
            .unwrap();
        image::RgbImage::new(2, 2)
            .save(path.join("small.png"))
            .unwrap();
        std::fs::write(path.join("notes.txt"), b"x").unwrap();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(Views(xx_core::ViewStore::default()));
        });
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path.clone(), cx));
        visual.run_until_parked();
        visual.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(!shell.listing.loading);
            assert!(
                shell.listing.entries().iter().all(|e| e.media.is_none()),
                "nothing is read while no media column is shown"
            );
        });

        visual.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.toggle_column(Column::Dimensions, cx);
                shell.set_sort_key(SortKey::Column(Column::Dimensions), cx);
            })
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            let shell = shell.read(cx);
            let names: Vec<&str> = shell
                .listing
                .entries()
                .iter()
                .map(|e| e.display_name.as_str())
                .collect();
            assert_eq!(names, ["big.png", "small.png", "notes.txt"]);
            let dims = |name: &str| {
                shell
                    .listing
                    .entries()
                    .iter()
                    .find(|e| e.display_name == name)
                    .and_then(|e| e.media.as_ref())
                    .and_then(|m| m.dimensions)
            };
            assert_eq!(dims("big.png"), Some((20, 10)));
            assert_eq!(dims("small.png"), Some((2, 2)));
            assert_eq!(dims("notes.txt"), None, "text files aren't read");
        });
    }

    /// WIN-P04, with stand-ins for the names.
    #[gpui::test]
    fn owners_load_once_their_column_is_shown(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        for name in ["a.txt", "b.txt"] {
            std::fs::write(path.join(name), b"x").unwrap();
        }
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(Views(xx_core::ViewStore::default()));
        });
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path.clone(), cx));
        visual.run_until_parked();
        let owners = |visual: &mut gpui::VisualTestContext| -> Vec<Option<Arc<str>>> {
            visual.read_entity(&shell, |shell, _| {
                (shell.listing.entries().iter())
                    .map(|e| e.owner_name.clone())
                    .collect()
            })
        };
        assert_eq!(owners(visual), [None, None], "not asked for unseen");
        shell.update(visual, |shell, cx| shell.toggle_column(Column::Owner, cx));
        visual.run_until_parked();
        let owner = xx_sys::owner::name(&path.join("a.txt"));
        assert!(!owner.is_empty());
        assert_eq!(owners(visual), [Some(owner.clone()), Some(owner)]);
    }

    /// DL-04.2: pasted links can be downloaded or kept as text; other text asks nothing.
    #[gpui::test]
    fn pasted_links_ask_whether_to_download(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(Views(xx_core::ViewStore::default()));
        });
        let start = path.clone();
        let (shell, cx) = cx.add_window_view(|_, cx| Shell::new(start, cx));
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let heard = asked.clone();
        let _events = cx.update(|_, cx| {
            cx.subscribe(&shell, move |_, event: &PaneEvent, _| {
                if let PaneEvent::DownloadLinks(links, folder) = event {
                    heard.borrow_mut().push((links.clone(), folder.clone()));
                }
            })
        });
        let text = "https://example.org/a.iso\nhttps://example.org/b.iso\n";
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                let contents = xx_sys::clipboard::Contents {
                    bytes: text.into(),
                    extension: "txt",
                };
                shell.paste_or_download(contents, window, cx);
                assert!(shell.menu.is_some());
                shell.activate_menu_item("download-here", window, cx);
                assert!(shell.menu.is_none());
            })
        });
        let links = text.split_whitespace().map(str::to_owned).collect();
        assert_eq!(*asked.borrow(), [(links, path)]);
        for other in ["see https://example.org/a.iso", "example.org/a.iso", ""] {
            assert_eq!(crate::downloads::only_links(other), None, "{other}");
        }
    }

    /// S11: a location bar that is always a field follows the folder, and typing is kept.
    #[gpui::test]
    fn an_always_editable_location_bar_follows_the_folder(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("inner");
        std::fs::create_dir(&inner).unwrap();
        let path = dir.path().to_path_buf();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(Views(xx_core::ViewStore::default()));
            crate::settings::install(Default::default(), cx);
        });
        let set = |on: bool, cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| {
                let mut prefs = crate::settings::general(cx);
                prefs.location_editable = on;
                crate::settings::set_general(prefs, cx).detach();
            });
            cx.run_until_parked();
        };
        let start = path.clone();
        let (shell, cx) = cx.add_window_view(|_, cx| Shell::new(start, cx));
        let shown = |cx: &mut gpui::VisualTestContext| {
            shell.read_with(cx, |shell, cx| {
                (shell.location_bar.as_ref()).map(|field| field.read(cx).text().to_string())
            })
        };
        cx.run_until_parked();
        assert_eq!(shown(cx), None);
        assert_eq!(
            shell.read_with(cx, |shell, _| shell.title_path()),
            path.display().to_string()
        );
        set(true, cx);
        assert_eq!(shown(cx), Some(path.display().to_string()));
        shell.update(cx, |shell, cx| shell.navigate(inner.clone(), cx));
        cx.run_until_parked();
        assert_eq!(shown(cx), Some(inner.display().to_string()));
        // What is being typed stays, until it is cancelled.
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.edit_location(&EditLocation, window, cx);
                let field = shell.location_bar.clone().unwrap();
                field.update(cx, |field, cx| field.set_value("/typed", cx));
            })
        });
        cx.run_until_parked();
        assert_eq!(shown(cx), Some("/typed".into()));
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.cancel_location(&CancelLocation, window, cx)
            })
        });
        cx.run_until_parked();
        assert_eq!(shown(cx), Some(inner.display().to_string()));
        set(false, cx);
        assert_eq!(shown(cx), None);
    }

    /// V11: a header's values filter the folder, survive a refresh and end with the folder.
    #[gpui::test]
    fn a_header_filters_the_folder_until_it_is_left(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(Views(xx_core::ViewStore::default()));
        });
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path.clone(), cx));
        visual.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                let files = ["a.txt", "b.txt", "c.pdf"]
                    .map(|name| Entry::new(path.join(name), false, 5, None));
                shell.listing.clear();
                shell.listing.add_batch(files.to_vec());
                shell.open_facet_menu(Column::Extension, gpui::point(px(9.), px(9.)), window, cx);
                assert!(shell.menu.is_some());
                let txt = format!("facet:{}:txt", Column::Extension.token());
                shell.activate_menu_item(&txt, window, cx);
                assert_eq!(shell.listing.len(), 2);
                assert!(shell.status_text().starts_with("2 of 3 items"));
                assert_eq!(shell.facets_text().unwrap(), "Extension: txt");
                // Refresh, then a folder of its own.
                shell.navigate(path.clone(), cx);
                assert_eq!(shell.listing.facets().len(), 1);
                shell.navigate(path.parent().unwrap().to_path_buf(), cx);
                assert!(shell.listing.facets().is_empty());
            });
        });
    }

    /// UI-24: the toolbar's menu shows, hides and moves its buttons, in every window.
    #[gpui::test]
    fn the_toolbar_menu_changes_the_toolbar(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            crate::settings::install(Default::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
        });
        let path = dir.path().to_path_buf();
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path, cx));
        visual.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                for pick in [
                    "show:new-folder",
                    "left:new-folder",
                    "show:view",
                    "downloads",
                ] {
                    shell.activate_menu_item(&format!("tool:{pick}"), window, cx);
                }
                let tools = crate::settings::general(cx).toolbar;
                assert_eq!(tools, [Tool::Search, Tool::NewFolder, Tool::Split]);
                assert!(!crate::settings::downloads(cx).toolbar_button);
                shell.activate_menu_item("tool:show:search", window, cx);
                let _ = shell.render_header(palette(cx), false, Some(false), window, cx);
                shell.activate_menu_item("tool:reset", window, cx);
                assert_eq!(crate::settings::general(cx).toolbar, Tool::DEFAULT);
            });
        });
    }

    #[gpui::test]
    fn checked_column_item_updates_layout_and_restores_focus(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(Views(xx_core::ViewStore::default()));
        });
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path, cx));
        let menu = visual.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_header_menu(gpui::point(px(50.), px(50.)), window, cx);
                shell.menu.as_ref().unwrap().menu.clone()
            })
        });
        visual.update(|_, cx| {
            menu.update(cx, |_, cx| {
                cx.emit(CheckedChanged(col_id(Column::Permissions), true));
            });
        });

        visual.update(|window, cx| {
            let shell = shell.read(cx);
            assert!(shell.settings.columns.contains(&Column::Permissions));
            assert!(shell.menu.is_none());
            assert!(shell.list_focus.is_focused(window));
        });
    }

    #[test]
    fn trash_starts_with_its_own_columns_and_other_folders_never_show_them() {
        let trash = xx_desktop::places::trash_files_dir();
        let mut store = xx_core::ViewStore::default();
        let fresh = folder_settings(&store, &trash, &xx_core::config::GeneralPrefs::default());
        assert_eq!(fresh.columns, Column::TRASH.to_vec());
        assert_eq!(fresh.sort.key, SortKey::Column(Column::Deleted));
        assert!(fresh.sort.descending, "newest first");
        // Trash's settings, once saved, seed new folders; those drop the Trash-only parts.
        store.set(&trash, fresh);
        let other = folder_settings(
            &store,
            Path::new("/srv/new-folder"),
            &xx_core::config::GeneralPrefs::default(),
        );
        assert!(other.columns.iter().all(|c| !c.trash_only()));
        assert_eq!(other.sort.key, SortKey::Name);
        // Trash keeps what the user chose for it.
        let mut chosen = folder_settings(&store, &trash, &xx_core::config::GeneralPrefs::default());
        chosen.columns = vec![Column::Deleted];
        store.set(&trash, chosen);
        assert_eq!(
            folder_settings(&store, &trash, &xx_core::config::GeneralPrefs::default()).columns,
            vec![Column::Deleted]
        );
    }

    #[cfg(windows)]
    #[test]
    fn typed_windows_paths_go_where_they_say() {
        let home = xx_desktop::xdg::home();
        let go = |typed: &str| {
            expand_user_path(typed, Path::new(r"C:\Users\me"))
                .display()
                .to_string()
        };
        assert_eq!(go(r"~\Music"), home.join("Music").display().to_string());
        assert_eq!(go(r"..\you"), r"C:\Users\you");
        assert_eq!(go("D:"), r"D:\");
        assert_eq!(go("d:/films/x"), r"d:\films\x");
        assert_eq!(go(r"C:\.."), r"C:\");
        assert_eq!(go(r"\Windows"), r"C:\Windows");
        assert_eq!(go(r"\\nas\media\films"), r"\\nas\media\films");
        assert_eq!(go("file:///C:/a%20b"), r"C:\a b");
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Films")).unwrap();
        assert_eq!(
            complete_path("fi", dir.path()).as_deref(),
            Some(r"Films\"),
            "Windows ignores case, and the name is spelled as on the disk"
        );
    }

    #[test]
    fn sorting_rules_come_from_settings_and_folders_first_only_by_default() {
        let rules = xx_core::config::GeneralPrefs {
            natural_sort: false,
            case_sensitive: true,
            folders_first: false,
            ..Default::default()
        };
        let mut store = xx_core::ViewStore::default();
        let fresh = folder_settings(&store, Path::new("/srv/a"), &rules);
        assert!(!fresh.sort.natural && fresh.sort.case_sensitive);
        assert!(!fresh.sort.folders_first, "the default follows the setting");
        // A folder that chose folders-first keeps it.
        let mut own = fresh;
        own.sort.folders_first = true;
        store.set(Path::new("/srv/a"), own);
        assert!(
            folder_settings(&store, Path::new("/srv/a"), &rules)
                .sort
                .folders_first
        );
    }

    #[cfg(unix)]
    #[test]
    fn location_expansion() {
        let home = xx_desktop::xdg::home();
        let base = Path::new("/usr/share");
        assert_eq!(expand_user_path("~", base), home);
        assert_eq!(expand_user_path("~/x/../y", base), home.join("y"));
        assert_eq!(expand_user_path("../lib", base), PathBuf::from("/usr/lib"));
        assert_eq!(expand_user_path("/etc/./x", base), PathBuf::from("/etc/x"));
        assert_eq!(
            expand_user_path("file:///tmp/a%20b", base),
            PathBuf::from("/tmp/a b")
        );
        assert_eq!(expand_user_path("/..", base), PathBuf::from("/"));
        assert_eq!(expand_user_path("xdg:home", base), home);
        assert_eq!(expand_user_path("XDG:home/a/../b", base), home.join("b"));
        assert_eq!(
            expand_user_path("xdg:config", base),
            xx_desktop::xdg::config_home()
        );
        // Unknown names are left as a relative path, which won't exist.
        assert_eq!(
            expand_user_path("xdg:nope", base),
            PathBuf::from("/usr/share/xdg:nope")
        );
        // Multi-byte text where the prefix would be doesn't panic.
        assert_eq!(
            expand_user_path("xdé", base),
            PathBuf::from("/usr/share/xdé")
        );
    }

    #[test]
    fn tab_completion() {
        let d = tempfile::tempdir().unwrap();
        for n in ["alpha", "alpine", "beta", ".hidden"] {
            std::fs::create_dir(d.path().join(n)).unwrap();
        }
        std::fs::write(d.path().join("alfile"), b"").unwrap();
        let base = d.path();
        let complete_path = |typed: &str, base: &Path| {
            let sep = std::path::MAIN_SEPARATOR_STR;
            complete_path(&typed.replace('/', sep), base).map(|done| done.replace(sep, "/"))
        };
        assert_eq!(complete_path("al", base).as_deref(), Some("alp"));
        assert_eq!(complete_path("b", base).as_deref(), Some("beta/"));
        // Case counts where the disk says so.
        let ignored = !xx_core::names::Rules::of(base).case_sensitive;
        for (typed, whole) in [("B", "beta/"), ("AL", "alp"), ("ALPH", "alpha/")] {
            assert_eq!(
                complete_path(typed, base).as_deref(),
                ignored.then_some(whole),
                "{typed}"
            );
        }
        assert_eq!(complete_path("beta/", base), None);
        assert_eq!(complete_path(".h", base).as_deref(), Some(".hidden/"));
        let shown = base.display().to_string().replace('\\', "/");
        let abs = format!("{shown}/alph");
        assert_eq!(complete_path(&abs, base), Some(format!("{shown}/alpha/")));
        // B21: hidden folders wait for a leading ".".
        let home = d.path().join("beta");
        for n in [".config", "docs"] {
            std::fs::create_dir(home.join(n)).unwrap();
        }
        // ".config" isn't offered, so the one visible folder completes at once.
        assert_eq!(complete_path("beta/", base).as_deref(), Some("beta/docs/"));
        assert_eq!(
            complete_path("beta/.", base).as_deref(),
            Some("beta/.config/")
        );
    }
}
