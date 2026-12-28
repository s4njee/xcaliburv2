//! The workspace owns tabs and panes. The browser in each pane owns its location and selection.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::scale::px;
use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, Entity, EntityId, ExternalPaths, FocusHandle,
    Focusable as _, InteractiveElement, IntoElement, KeyBinding, MouseButton, ParentElement,
    Render, Role, ScrollHandle, Styled, Subscription, Window, WindowBounds, actions, div,
    prelude::*,
};
use mkit::split_pane::{RatioChanged, SplitPane};
use xx_core::session::{Geometry, PaneView, TabState, WindowMode, WindowState};
use xx_ops::Transfer;

use crate::shell::{DragFiles, PaneEvent, Shell};
use crate::terminal_panel::{PanelEvent, TerminalPanel};
use crate::theme::{Palette, palette};
use crate::widgets::{icon_button, tip};
use mkit::context_menu::{ContextMenu, ItemSelected, MenuItem, OpenChanged};

actions!(
    xxplorer,
    [
        NewTab,
        CloseTab,
        ReopenClosedTab,
        NextTab,
        PreviousTab,
        NewWindow,
        Quit,
        ToggleSplit,
        ToggleTerminal,
        FocusTerminal,
        ShowDownloads,
        FocusOtherPane,
        CopyToOtherPane,
        MoveToOtherPane,
        SyncPanes,
        ToggleSidebar,
        ToggleFolders,
        FocusNext,
        FocusPrevious,
        TabLeft,
        TabRight,
        TabFirst,
        TabLast,
        MoveTabLeft,
        MoveTabRight,
        DuplicateTab,
        MoveTabToNewWindow,
        MergeAllWindows,
        OpenSettings,
        OpenPalette,
        ShowAbout,
        ShowShortcuts,
        CloseWindow,
    ]
);

mod windows;

const CONTEXT: &str = "Workspace";
const WORKSPACE_CONTEXT: &str = "Workspace Shell";
const TABS_CONTEXT: &str = "WorkspaceTabs";
const MIN_SPLIT: f32 = 0.2;
const MAX_SPLIT: f32 = 0.8;

/// How many closed tabs a window remembers for Reopen closed tab.
const CLOSED_TABS: usize = 10;

pub(crate) fn key_bindings() -> Vec<KeyBinding> {
    let w = Some(CONTEXT);
    let t = Some(TABS_CONTEXT);
    vec![
        KeyBinding::new("ctrl-t", NewTab, w),
        KeyBinding::new("ctrl-w", CloseTab, w),
        KeyBinding::new("ctrl-shift-t", ReopenClosedTab, w),
        KeyBinding::new("ctrl-tab", NextTab, w),
        KeyBinding::new("ctrl-shift-tab", PreviousTab, w),
        KeyBinding::new("ctrl-n", NewWindow, w),
        KeyBinding::new("ctrl-q", Quit, w),
        KeyBinding::new("f3", ToggleSplit, w),
        // Dolphin's keys for its terminal panel.
        KeyBinding::new("f4", ToggleTerminal, w),
        KeyBinding::new("ctrl-shift-f4", FocusTerminal, w),
        // Firefox's on Linux; its list of downloads, as this is.
        KeyBinding::new("ctrl-shift-y", ShowDownloads, w),
        KeyBinding::new("ctrl-f3", FocusOtherPane, w),
        KeyBinding::new("f5", CopyToOtherPane, Some("SplitPaneFiles")),
        KeyBinding::new("f6", MoveToOtherPane, Some("SplitPaneFiles")),
        KeyBinding::new("f9", ToggleSidebar, w),
        // Dolphin's Folders panel key; here the sidebar switches to the tree (plan §11).
        KeyBinding::new("f7", ToggleFolders, w),
        KeyBinding::new("tab", FocusNext, w),
        KeyBinding::new("shift-tab", FocusPrevious, w),
        KeyBinding::new("left", TabLeft, t),
        KeyBinding::new("right", TabRight, t),
        KeyBinding::new("home", TabFirst, t),
        KeyBinding::new("end", TabLast, t),
        KeyBinding::new("ctrl-shift-pageup", MoveTabLeft, w),
        KeyBinding::new("ctrl-shift-pagedown", MoveTabRight, w),
        // Ctrl+Shift+, as Dolphin binds it; with Shift held, layouts report the key as `<`.
        KeyBinding::new("ctrl-k", OpenPalette, w),
        KeyBinding::new("ctrl-shift-p", OpenPalette, w),
        KeyBinding::new("ctrl-shift-,", OpenSettings, w),
        KeyBinding::new("ctrl-<", OpenSettings, w),
        // Ctrl+?, as GNOME apps bind their shortcuts window; `?` arrives as Shift+/.
        KeyBinding::new("ctrl-?", ShowShortcuts, w),
        KeyBinding::new("ctrl-shift-/", ShowShortcuts, w),
    ]
}

struct Pane {
    browser: Entity<Shell>,
    _subscriptions: [Subscription; 3],
}

impl Pane {
    fn id(&self) -> EntityId {
        self.browser.entity_id()
    }

    fn path(&self, cx: &App) -> PathBuf {
        self.browser.read(cx).location().to_path_buf()
    }

    fn view(&self, cx: &App) -> PaneView {
        self.browser.read(cx).view_state()
    }
}

struct Split {
    right: Pane,
    divider: Entity<SplitPane>,
    _ratio: Subscription,
}

struct Tab {
    id: EntityId,
    left: Pane,
    split: Option<Split>,
    right_active: bool,
    /// A disk usage tab (plan-ncdu.md §9.1) shows this view in place of its panes. The panes
    /// stay, at the scanned folder, so the toolbar, sidebar and shortcuts keep working; going
    /// somewhere else in them turns the tab back into a file view.
    /// A Flash tab (plan-imager.md §8) is built the same way.
    page: Option<Page>,
    /// Pinned (UI-13): narrow, before the other tabs, and kept by Close other tabs.
    pinned: bool,
    /// UI-16: the panes move in step. The last (left, right) folders that matched: going
    /// somewhere in one pane takes the other to the same place relative to these.
    in_step: Option<(PathBuf, PathBuf)>,
}

/// What a tab shows in place of its panes, tied to its window.
struct Page {
    view: PageView,
    _events: Subscription,
}

/// A [`Page`]'s view, which goes along when the tab moves to another window (V5).
#[derive(Clone)]
enum PageView {
    DiskUsage(Entity<crate::diskusage::DiskUsageView>),
    Flash(Entity<crate::imager::FlashView>),
}

impl PageView {
    fn id(&self) -> EntityId {
        match self {
            PageView::DiskUsage(view) => view.entity_id(),
            PageView::Flash(view) => view.entity_id(),
        }
    }

    fn title(&self, cx: &App) -> String {
        match self {
            PageView::DiskUsage(view) => view.read(cx).title(),
            PageView::Flash(view) => view.read(cx).title(),
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            PageView::DiskUsage(view) => gpui::Focusable::focus_handle(view.read(cx), cx),
            PageView::Flash(view) => gpui::Focusable::focus_handle(view.read(cx), cx),
        }
    }

    fn element(&self) -> AnyElement {
        match self {
            PageView::DiskUsage(view) => view.clone().into_any_element(),
            PageView::Flash(view) => view.clone().into_any_element(),
        }
    }
}

impl Tab {
    fn title(&self, cx: &App) -> String {
        match &self.page {
            Some(page) => page.view.title(cx),
            None => self.active().browser.read(cx).tab_title().to_string(),
        }
    }
}

impl Tab {
    fn active(&self) -> &Pane {
        match (&self.split, self.right_active) {
            (Some(split), true) => &split.right,
            _ => &self.left,
        }
    }

    fn panes(&self) -> impl Iterator<Item = &Pane> {
        std::iter::once(&self.left).chain(self.split.as_ref().map(|split| &split.right))
    }

    fn save(&self, cx: &App) -> TabState {
        let disk_usage = match &self.page {
            Some(Page {
                view: PageView::DiskUsage(view),
                ..
            }) => Some(view.read(cx).root().to_path_buf()),
            _ => None,
        };
        TabState {
            disk_usage: disk_usage.is_some(),
            left: disk_usage.unwrap_or_else(|| self.left.path(cx)),
            right: self.split.as_ref().map(|split| split.right.path(cx)),
            right_active: self.right_active,
            split_ratio: self
                .split
                .as_ref()
                .map_or(0.5, |split| split.divider.read(cx).ratio()),
            left_view: self.left.view(cx),
            right_view: self
                .split
                .as_ref()
                .map(|split| split.right.view(cx))
                .unwrap_or_default(),
            pinned: self.pinned,
        }
    }
}

/// The sidebar sliding in (`showing`) or out (B26).
#[derive(Clone, Copy)]
struct Slide {
    serial: u64,
    showing: bool,
    duration: Duration,
    until: Instant,
}

/// The sidebar clipped to a width that grows from nothing, or shrinks to it, over the slide.
fn sliding(sidebar: AnyElement, slide: Slide, room: f32) -> AnyElement {
    use gpui::AnimationExt as _;
    let ease = |t: f32| crate::motion::ease_out(t);
    div()
        .flex_none()
        .h_full()
        .overflow_hidden()
        .child(sidebar)
        .with_animation(
            gpui::ElementId::NamedInteger("sidebar-slide".into(), slide.serial),
            gpui::Animation::new(slide.duration).with_easing(ease),
            move |column, t| {
                let shown = if slide.showing { t } else { 1. - t };
                column.w(px(room * shown))
            },
        )
        .into_any_element()
}

pub struct Workspace {
    tabs: Vec<Tab>,
    selected: usize,
    sidebar_visible: bool,
    /// B26: the sidebar sliding in or out, while it does.
    sidebar_slide: Option<Slide>,
    /// Serials for [`Slide`]s, so a toggle mid-slide starts a fresh one.
    slides: u64,
    tabs_scroll: ScrollHandle,
    tabs_focus: FocusHandle,
    /// Last title sent to the compositor; the taskbar and Alt+Tab show it (backlog B1).
    window_title: String,
    /// Holding a file drag over a tab switches to it (B9).
    tab_spring: crate::spring::Spring<EntityId>,
    /// The tab that was selected when a drag first switched tabs.
    tab_origin: Option<EntityId>,
    /// Tabs closed in this window, the last one last, with where each was (UI-10).
    closed_tabs: Vec<(usize, TabState)>,
    /// The tab being dragged, for a drop outside the window (V5).
    tab_dragged: std::rc::Rc<std::cell::Cell<Option<EntityId>>>,
    /// A tab's menu while open (UI-14): the menu, the tab it is for, and its subscriptions.
    tab_menu: Option<(Entity<ContextMenu>, EntityId, [Subscription; 2])>,
    /// The Downloads panel while open (DL-03.2).
    downloads: Option<(Entity<crate::downloads::DownloadPanel>, Subscription)>,
    /// The first-run card (UI-40), in the first window of a first run until closed.
    welcome: Option<(Entity<crate::welcome::Welcome>, Subscription)>,
    /// The tab panel's bounds in the last frame, to tell which pane a dropped tab is over.
    panel_bounds: std::rc::Rc<std::cell::Cell<gpui::Bounds<gpui::Pixels>>>,
    /// The settings pane while it is open (B27).
    settings: Option<(Entity<mkit::dialog::Dialog>, [Subscription; 2])>,
    /// About or Keyboard shortcuts while open (B20).
    info: Option<(Entity<mkit::dialog::Dialog>, Subscription)>,
    /// The command palette while open (M7).
    palette: Option<(
        Entity<mkit::dialog::Dialog>,
        Entity<crate::palette::CommandPalette>,
        [Subscription; 2],
    )>,
    /// "Close N tabs?" while asking (S8).
    /// The menu bar is brought up to date after the next frame.
    menus_due: bool,
    mac_lights: Option<gpui::Point<gpui::Pixels>>,
    mac_folder: Option<PathBuf>,
    closing: Option<(Entity<mkit::dialog::Dialog>, Subscription)>,
    /// The terminal (F4), kept while hidden, and whether it is shown.
    terminal: Option<(Entity<TerminalPanel>, Subscription)>,
    terminal_shown: bool,
}

impl Workspace {
    /// Ctrl+K: actions, places and recent locations, filtered as you type (M7).
    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.is_some() {
            return;
        }
        use crate::palette::{Choice, CommandPalette, Item, PaletteEvent};
        let mut items: Vec<Item> = crate::about::palette_actions(cx)
            .into_iter()
            .map(|(name, label, keys, section)| Item {
                label: label.to_owned(),
                detail: keys,
                choice: Choice::Action(name.to_owned()),
                icon: section.icon().into(),
                section: Some(section.title()),
            })
            .collect();
        // Each page of Settings, so "theme" or "zip" finds where it is set (UI-8).
        items.extend(
            crate::settings_pane::SettingsPane::sections()
                .into_iter()
                .map(|(token, label, icon)| Item {
                    label: format!("Settings: {label}"),
                    detail: None,
                    choice: Choice::Settings(token),
                    icon: icon.into(),
                    section: Some("Settings"),
                }),
        );
        let home = xx_desktop::xdg::home();
        let mut folders: Vec<PathBuf> = crate::places::get(cx)
            .places
            .iter()
            .filter_map(|place| match &place.target {
                xx_desktop::places::PlaceTarget::Path(path) => Some(path.clone()),
                _ => None,
            })
            .collect();
        // Frecent folders (most used, most recent) first after Places, then recent locations.
        for folder in crate::visits::top(40, cx) {
            if !folders.contains(&folder) {
                folders.push(folder);
            }
        }
        let recent = crate::recents::quick(cx);
        for folder in xx_desktop::recent::folders(&recent, &home, 40) {
            if !folders.contains(&folder.path) {
                folders.push(folder.path);
            }
        }
        items.extend(folders.into_iter().map(|path| {
            let label = path
                .file_name()
                .map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy())
                .into_owned();
            let detail = match path.strip_prefix(&home) {
                Ok(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.to_string_lossy()),
                Err(_) => path.to_string_lossy().into_owned(),
            };
            Item {
                label,
                detail: Some(detail),
                choice: Choice::Folder(path),
                icon: "icons/folder.svg".into(),
                section: None,
            }
        }));
        let recent = crate::palette::recent();
        let palette = cx.new(|cx| CommandPalette::new(items, recent, cx));
        let body = palette.clone();
        let dialog = cx.new(move |cx| {
            let mut dialog =
                mkit::dialog::Dialog::with_content("Command palette", move || body.clone());
            dialog.set_open(true, cx);
            dialog
        });
        let closed = cx.subscribe_in(
            &dialog,
            window,
            |this, _, event: &mkit::dialog::OpenChanged, window, cx| {
                if !event.0 {
                    this.close_palette(window, cx);
                }
            },
        );
        let chosen = cx.subscribe_in(
            &palette,
            window,
            |this, _, event: &PaletteEvent, window, cx| match event {
                PaletteEvent::Dismissed => this.close_palette(window, cx),
                PaletteEvent::Chose(choice) => {
                    let choice = choice.clone();
                    this.close_palette(window, cx);
                    crate::palette::remember(&choice);
                    match choice {
                        Choice::Settings(token) => this.open_settings_at(Some(token), window, cx),
                        Choice::Folder(path) => {
                            this.active()
                                .browser
                                .update(cx, |pane, cx| pane.navigate(path, cx));
                        }
                        // With the pane focused again, the action goes where its key would.
                        Choice::Action(name) => {
                            match cx.build_action(&format!("xxplorer::{name}"), None) {
                                Ok(action) => window.dispatch_action(action, cx),
                                Err(error) => tracing::warn!("palette action {name}: {error}"),
                            }
                        }
                    }
                }
            },
        );
        self.palette = Some((dialog, palette.clone(), [closed, chosen]));
        // Two frames, as the file prompts do: the dialog takes focus on its first one.
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let focus = gpui::Focusable::focus_handle(palette.read(cx), cx);
                window.focus(&focus, cx);
            })
        });
        cx.notify();
    }

    fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.take().is_some() {
            self.focus_pane(window, cx);
            cx.notify();
        }
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_at(None, window, cx);
    }

    /// Settings, on the page `section` names (from the command palette) or the first.
    fn open_settings_at(
        &mut self,
        section: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.is_some() {
            return;
        }
        let pane = cx.new(crate::settings_pane::SettingsPane::new);
        let searched = pane.clone();
        if let Some(section) = section {
            pane.update(cx, |pane, cx| pane.show(section, cx));
        }
        let close = cx.subscribe_in(
            &pane,
            window,
            |this, _, _: &crate::settings_pane::Close, window, cx| this.close_settings(window, cx),
        );
        let dialog = cx.new(move |cx| {
            let mut dialog = mkit::dialog::Dialog::with_content("Settings", move || pane.clone());
            dialog.set_open(true, cx);
            dialog
        });
        let closed = cx.subscribe_in(
            &dialog,
            window,
            |this, _, ev: &mkit::dialog::OpenChanged, window, cx| {
                if !ev.0 {
                    this.close_settings(window, cx);
                }
            },
        );
        // Into the pane's search (S29), so that typing finds a setting at once.
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let handle = searched.read(cx).search_focus(cx);
                window.focus(&handle, cx);
            })
        });
        self.settings = Some((dialog, [closed, close]));
        cx.notify();
    }

    /// About or Keyboard shortcuts (B20): a dialog with `content` and a Close button.
    fn open_info(
        &mut self,
        title: &str,
        content: fn(&App) -> gpui::AnyElement,
        extra: Option<(&'static str, InfoButton)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.is_some() {
            return;
        }
        let close = cx.weak_entity();
        let body = cx.new(|_| InfoBody(content));
        let dialog = cx.new(move |cx| {
            let mut dialog = mkit::dialog::Dialog::with_content(title.to_owned(), move || {
                let button = |id: usize, label: &'static str, run: InfoButton| {
                    let workspace = close.clone();
                    mkit::button::Button::new(label)
                        .id(id)
                        .variant(mkit::button::Variant::Outline)
                        .on_activate(move |window, cx| {
                            let _ = workspace.update(cx, |this, cx| run(this, window, cx));
                        })
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(body.clone())
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .children(extra.map(|(label, run)| button(1, label, run)))
                            .child(button(0, "Close", Self::close_info)),
                    )
            });
            dialog.set_open(true, cx);
            dialog
        });
        let closed = cx.subscribe_in(
            &dialog,
            window,
            |this, _, ev: &mkit::dialog::OpenChanged, window, cx| {
                if !ev.0 {
                    this.close_info(window, cx);
                }
            },
        );
        let focus = dialog.clone();
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let handle = gpui::Focusable::focus_handle(focus.read(cx), cx);
                window.focus(&handle, cx);
            })
        });
        self.info = Some((dialog, closed));
        cx.notify();
    }

    /// Close the window, asking first when it has several tabs and `[confirm] close_tabs` says
    /// so (S8).
    fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_close(window, cx) {
            window.remove_window();
        }
    }

    /// Whether the window can close now; otherwise "Close N tabs?" is shown.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let busy =
            (self.terminal.as_ref()).is_some_and(|(terminal, _)| terminal.read(cx).is_busy());
        if busy {
            let answer = window.prompt(
                gpui::PromptLevel::Warning,
                "A program is still running in the terminal. Close the window anyway?",
                Some("It ends when the window closes."),
                &["Close", "Cancel"],
                cx,
            );
            cx.spawn_in(window, async move |_, cx| {
                if answer.await == Ok(0) {
                    let _ = cx.update(|window, _| window.remove_window());
                }
            })
            .detach();
            return false;
        }
        let tabs = self.tabs.len();
        if tabs < 2 || !crate::settings::general(cx).confirm_close_tabs {
            return true;
        }
        if self.closing.is_some() {
            return false;
        }
        let again = cx.new(|_| mkit::checkbox::Checkbox::new("Don't ask again", false));
        let (cancel, close) = (cx.weak_entity(), cx.weak_entity());
        let dialog = cx.new(move |cx| {
            let mut dialog = mkit::dialog::Dialog::with_content("Close window", move || {
                let (cancel, close, again) = (cancel.clone(), close.clone(), again.clone());
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(crate::widgets::read_aloud(
                        "question",
                        format!("This window has {tabs} tabs open. Close them all?"),
                    ))
                    .child(again.clone())
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                mkit::button::Button::new("Cancel")
                                    .id(0)
                                    .variant(mkit::button::Variant::Outline)
                                    .on_activate(move |window, cx| {
                                        let _ = cancel.update(cx, |this, cx| {
                                            this.closing = None;
                                            this.focus_pane(window, cx);
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                mkit::button::Button::new(format!("Close {tabs} tabs"))
                                    .id(1)
                                    .on_activate(move |window, cx| {
                                        if again.read(cx).is_checked() {
                                            let mut prefs = crate::settings::general(cx);
                                            prefs.confirm_close_tabs = false;
                                            crate::settings::set_general(prefs, cx).detach();
                                        }
                                        let _ = close.update(cx, |this, _| this.closing = None);
                                        window.remove_window();
                                    }),
                            ),
                    )
            });
            dialog.set_open(true, cx);
            dialog
        });
        let closed = cx.subscribe_in(
            &dialog,
            window,
            |this, _, ev: &mkit::dialog::OpenChanged, window, cx| {
                if !ev.0 {
                    this.closing = None;
                    this.focus_pane(window, cx);
                    cx.notify();
                }
            },
        );
        let focus = dialog.clone();
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let handle = gpui::Focusable::focus_handle(focus.read(cx), cx);
                window.focus(&handle, cx);
            })
        });
        self.closing = Some((dialog, closed));
        window.activate_window();
        cx.notify();
        false
    }

    /// The log file and crash reports, in a tab.
    fn open_logs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_info(window, cx);
        let folder = xx_core::logs::folder();
        // Nothing may have been logged yet.
        if let Err(error) = xx_core::logs::make_folder(&folder) {
            tracing::warn!("making the logs folder: {error}");
        }
        self.add_tab(folder, Vec::new(), true, window, cx);
    }

    fn close_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.info.take().is_some() {
            self.focus_pane(window, cx);
            cx.notify();
        }
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.take().is_some() {
            self.focus_pane(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn show_properties(
        &self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active().browser.update(cx, |pane, cx| {
            pane.show_properties(path, window, cx);
        });
    }

    pub(crate) fn new(
        state: WindowState,
        selection: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let tabs = state
            .tabs
            .into_iter()
            .enumerate()
            .map(|(i, tab)| {
                let visible = i == state.active_tab;
                let selection = if visible {
                    selection.clone()
                } else {
                    Vec::new()
                };
                Self::make_tab(tab, visible, selection, window, cx)
            })
            .collect();
        Self::with_tabs(tabs, state.active_tab, state.sidebar_visible, window, cx)
    }

    fn with_tabs(
        tabs: Vec<Tab>,
        selected: usize,
        sidebar_visible: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut workspace = Self {
            tabs,
            selected,
            sidebar_visible,
            sidebar_slide: None,
            slides: 0,
            tabs_scroll: ScrollHandle::new(),
            tabs_focus: cx.focus_handle().tab_stop(true),
            window_title: String::new(),
            tab_spring: Default::default(),
            tab_origin: None,
            closed_tabs: Vec::new(),
            tab_dragged: Default::default(),
            tab_menu: None,
            downloads: None,
            welcome: None,
            panel_bounds: Default::default(),
            settings: None,
            info: None,
            palette: None,
            menus_due: false,
            mac_lights: None,
            mac_folder: None,
            closing: None,
            terminal: None,
            terminal_shown: false,
        };
        // The compositor's close (Alt+F4, the task bar) asks too.
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        });
        cx.observe_window_bounds(window, |this, window, cx| this.publish(window, cx))
            .detach();
        cx.observe_window_activation(window, |_, window, cx| {
            #[cfg(windows)]
            if window.is_window_active() {
                crate::plasma::look_again(cx);
            }
            if window.is_window_active() {
                crate::remember_window(window.window_handle(), cx);
            }
        })
        .detach();
        if let Some(operations) = crate::operations::view(cx) {
            let window_id = window.window_handle().window_id();
            cx.subscribe(
                &operations,
                move |_, _, change: &crate::operations::ConflictDialogChanged, cx| {
                    if change.0 == window_id {
                        cx.notify();
                    }
                },
            )
            .detach();
        }
        if let Some(downloads) = crate::downloads::view(cx) {
            // The toolbar's button. Drawing the window for every byte would be a waste.
            let mut shown = downloads.read(cx).badge();
            cx.observe(&downloads, move |_, downloads, cx| {
                let badge = downloads.read(cx).badge();
                if badge != shown {
                    shown = badge;
                    cx.notify();
                }
            })
            .detach();
        }
        if let Some(card) = crate::welcome::take(cx) {
            let closed = cx.subscribe_in(
                &card,
                window,
                |this, _, event: &crate::welcome::WelcomeEvent, window, cx| {
                    this.welcome = None;
                    if matches!(event, crate::welcome::WelcomeEvent::OpenSettings) {
                        this.open_settings(window, cx);
                    } else {
                        this.focus_pane(window, cx);
                    }
                    cx.notify();
                },
            );
            workspace.welcome = Some((card, closed));
        }
        workspace.sync(window, cx);
        workspace.focus_pane(window, cx);
        workspace
    }

    fn make_tab(
        state: TabState,
        visible: bool,
        selection: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let right_active = state.right.is_some() && state.right_active;
        let (mut left_view, mut right_view) = (state.left_view, state.right_view);
        // Items named on the command line win over the selection the tab was saved with.
        if !selection.is_empty() {
            let view = if right_active {
                &mut right_view
            } else {
                &mut left_view
            };
            *view = PaneView {
                selection,
                scroll: 0.,
            };
        }
        let page = state.disk_usage.then(|| {
            let root = state.left.clone();
            let view = cx.new(|cx| crate::diskusage::DiskUsageView::restored(root, cx));
            Self::watch_page(PageView::DiskUsage(view), window, cx)
        });
        let left = Self::make_pane(state.left, visible, left_view, window, cx);
        let split = state.right.map(|path| {
            let right = Self::make_pane(path, visible, right_view, window, cx);
            Self::make_split(&left, right, state.split_ratio, window, cx)
        });
        Tab {
            id: left.id(),
            left,
            split,
            right_active,
            page,
            pinned: state.pinned,
            in_step: None,
        }
    }

    fn make_pane(
        path: PathBuf,
        visible: bool,
        view: PaneView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Pane {
        let browser = cx.new(|cx| Shell::new_pane(path, visible, view, cx));
        Self::adopt_pane(browser, window, cx)
    }

    /// Tie a pane to this window: a new one, or one from another window (V5).
    fn adopt_pane(browser: Entity<Shell>, window: &mut Window, cx: &mut Context<Self>) -> Pane {
        let id = browser.entity_id();
        let handle = browser.read(cx).pane_focus();
        let focused = cx.on_focus_in(&handle, window, move |this, window, cx| {
            this.pane_focused(id, window, cx);
        });
        let events = cx.subscribe_in(
            &browser,
            window,
            move |this, _, event, window, cx| match event {
                PaneEvent::OpenTab { path, foreground } => {
                    this.add_tab(path.clone(), Vec::new(), *foreground, window, cx)
                }
                PaneEvent::MiddleOpen(path) => {
                    use xx_core::config::MiddleClick;
                    match crate::settings::general(cx).middle_click {
                        MiddleClick::BackgroundTab => {
                            this.add_tab(path.clone(), Vec::new(), false, window, cx)
                        }
                        MiddleClick::ForegroundTab => {
                            this.add_tab(path.clone(), Vec::new(), true, window, cx)
                        }
                        MiddleClick::Window => {
                            if let Err(err) = crate::open_window(path.clone(), cx) {
                                tracing::warn!("opening a window: {err}");
                            }
                        }
                    }
                }
                PaneEvent::AnalyzeDiskUsage(path) => {
                    this.add_disk_usage_tab(path.clone(), window, cx)
                }
                PaneEvent::Flash(start) => this.add_flash_tab(start.clone(), window, cx),
                PaneEvent::OpenSftpRight(path) => {
                    this.replace_right_pane(id, path.clone(), window, cx)
                }
                PaneEvent::DownloadLinks(links, folder) => {
                    this.download_links(links.clone(), folder.clone(), window, cx)
                }
                PaneEvent::LocationChanged => {
                    this.left_page(id, cx);
                    this.follow_in_step(id, window, cx);
                    this.terminal_follows(cx);
                    this.publish(window, cx)
                }
                PaneEvent::ViewChanged => this.publish(window, cx),
                PaneEvent::ToggleInStep => this.toggle_in_step(window, cx),
            },
        );
        let changed = cx.observe(&browser, |this, pane, cx| {
            if this.active().browser == pane {
                // The shared toolbar displays this pane's search, breadcrumb and view controls.
                cx.notify();
            }
        });
        Pane {
            browser,
            _subscriptions: [focused, events, changed],
        }
    }

    fn make_split(
        left: &Pane,
        right: Pane,
        ratio: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Split {
        let ratio = if ratio.is_finite() { ratio } else { 0.5 };
        let divider = cx.new(|_| {
            SplitPane::new(left.browser.clone(), right.browser.clone(), ratio)
                .bounds(MIN_SPLIT, MAX_SPLIT)
        });
        let subscription =
            cx.subscribe_in(&divider, window, |this, _, _: &RatioChanged, window, cx| {
                this.publish(window, cx);
            });
        Split {
            right,
            divider,
            _ratio: subscription,
        }
    }

    fn active(&self) -> &Pane {
        self.tabs[self.selected].active()
    }

    /// The file view in front: the active tab's active pane.
    pub(crate) fn active_browser(&self) -> Entity<crate::shell::Shell> {
        self.active().browser.clone()
    }

    /// Show `problem` in the active pane's message bar.
    pub(crate) fn note_problem(
        &mut self,
        problem: xx_core::problem::Problem,
        cx: &mut Context<Self>,
    ) {
        self.active()
            .browser
            .update(cx, |shell, cx| shell.note_problem(problem, cx));
    }

    /// Connect to Server with `address`, from the active pane (N10).
    pub(crate) fn connect(&mut self, address: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.active()
            .browser
            .update(cx, |pane, cx| pane.connect_to(address, window, cx));
    }

    pub(crate) fn reveal(
        &mut self,
        path: PathBuf,
        selection: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active().browser.update(cx, |pane, cx| {
            pane.navigate_and_select(path, selection, cx);
            pane.focus_listing(window, cx);
        });
        window.activate_window();
    }

    pub(crate) fn open_tabs(
        &mut self,
        groups: Vec<(PathBuf, Vec<PathBuf>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut groups = groups.into_iter();
        let (path, selection) = groups
            .next()
            .unwrap_or_else(|| (self.active().path(cx), Vec::new()));
        self.add_tab(path, selection, true, window, cx);
        self.add_background_tabs(groups, window, cx);
    }

    pub(crate) fn add_background_tabs(
        &mut self,
        groups: impl IntoIterator<Item = (PathBuf, Vec<PathBuf>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (path, selection) in groups {
            self.add_tab(path, selection, false, window, cx);
        }
    }

    /// Whether a pane is at `root` or inside it.
    pub(crate) fn shows(&self, root: &Path, cx: &App) -> bool {
        let at = |pane: &Pane| pane.browser.read(cx).location().starts_with(root);
        self.tabs
            .iter()
            .any(|tab| at(&tab.left) || tab.split.as_ref().is_some_and(|split| at(&split.right)))
    }

    /// A device just plugged in (MAC-E8): open it in a tab, and start Import Photos… on it if
    /// `import`.
    pub(crate) fn open_plugged(
        &mut self,
        volume: xx_sys::mounts::Volume,
        import: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = volume.mount_point.clone() else {
            return;
        };
        self.add_tab(at, Vec::new(), true, window, cx);
        if import {
            self.active()
                .browser
                .update(cx, |shell, cx| shell.import_plugged(volume, window, cx));
        }
        window.activate_window();
    }

    fn add_tab(
        &mut self,
        path: PathBuf,
        selection: Vec<PathBuf>,
        foreground: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = Self::make_tab(TabState::single(path), foreground, selection, window, cx);
        self.tabs.push(tab);
        if foreground {
            self.activate(self.tabs.len() - 1, true, window, cx);
        } else {
            self.sync(window, cx);
        }
    }

    /// A disk usage tab for `root`, in front.
    fn add_disk_usage_tab(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let mut tab = Self::make_tab(TabState::single(root.clone()), true, Vec::new(), window, cx);
        let view = cx.new(|cx| crate::diskusage::DiskUsageView::new(root, cx));
        tab.page = Some(Self::watch_page(PageView::DiskUsage(view), window, cx));
        self.tabs.push(tab);
        self.activate(self.tabs.len() - 1, true, window, cx);
    }

    /// A Flash tab (IMG-I3), in front.
    fn add_flash_tab(
        &mut self,
        start: crate::imager::Start,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| crate::imager::FlashView::new(start, cx));
        self.show_flash(view, window, cx);
    }

    /// The tab that shows `view`, else a new one: a write's card outlives its tab.
    pub(crate) fn show_flash(
        &mut self,
        view: Entity<crate::imager::FlashView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = view.entity_id();
        if let Some(ix) = (self.tabs.iter())
            .position(|tab| tab.page.as_ref().is_some_and(|page| page.view.id() == id))
        {
            self.activate(ix, true, window, cx);
            return;
        }
        let home = xx_desktop::xdg::home();
        let mut tab = Self::make_tab(TabState::single(home), true, Vec::new(), window, cx);
        tab.left
            .browser
            .update(cx, |pane, _| pane.set_page_name(Some("Flash")));
        tab.page = Some(Self::watch_page(PageView::Flash(view), window, cx));
        self.tabs.push(tab);
        self.activate(self.tabs.len() - 1, true, window, cx);
    }

    fn watch_page(view: PageView, window: &mut Window, cx: &mut Context<Self>) -> Page {
        let events = match &view {
            PageView::DiskUsage(view) => Self::watch_disk_usage(view, window, cx),
            PageView::Flash(view) => {
                use crate::imager::FlashEvent;
                cx.subscribe_in(view, window, |this, _, event, window, cx| match event {
                    FlashEvent::Changed => cx.notify(),
                    FlashEvent::ShowInFolder(path) => {
                        let folder = path
                            .parent()
                            .map_or(path.clone(), std::path::Path::to_path_buf);
                        this.add_tab(folder, vec![path.clone()], true, window, cx);
                    }
                    FlashEvent::OneMore(image) => {
                        let start = crate::imager::Start {
                            image: Some(image.clone()),
                            drive: None,
                        };
                        this.add_flash_tab(start, window, cx);
                    }
                })
            }
        };
        Page {
            view,
            _events: events,
        }
    }

    fn watch_disk_usage(
        view: &Entity<crate::diskusage::DiskUsageView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(view, window, |this, _, event, window, cx| match event {
            crate::diskusage::DiskUsageEvent::Changed => {
                this.publish(window, cx);
                cx.notify();
            }
            crate::diskusage::DiskUsageEvent::Reveal(path) => {
                let folder = path
                    .parent()
                    .map_or(path.clone(), std::path::Path::to_path_buf);
                this.add_tab(folder, vec![path.clone()], true, window, cx);
            }
            crate::diskusage::DiskUsageEvent::Properties(path) => {
                this.show_properties(path.clone(), window, cx);
            }
        })
    }

    /// A pane of a tab with a page went to another folder: the tab is a file view again.
    fn left_page(&mut self, pane: EntityId, cx: &mut Context<Self>) {
        for tab in &mut self.tabs {
            let left = match &tab.page {
                None => continue,
                Some(page) => match &page.view {
                    PageView::DiskUsage(du) => tab.active().path(cx) != du.read(cx).root(),
                    // It is at no folder: going anywhere leaves it.
                    PageView::Flash(_) => true,
                },
            };
            if left && tab.panes().any(|p| p.id() == pane) {
                tab.page = None;
                tab.left
                    .browser
                    .update(cx, |pane, _| pane.set_page_name(None));
                cx.notify();
            }
        }
    }

    fn activate(
        &mut self,
        ix: usize,
        focus_pane: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected != ix {
            self.selected = ix;
            self.sync(window, cx);
        }
        self.tabs_scroll.scroll_to_item(ix);
        if focus_pane {
            self.focus_pane(window, cx);
        }
        cx.notify();
    }

    fn relative_tab(&self, delta: isize) -> usize {
        (self.selected as isize + delta).rem_euclid(self.tabs.len() as isize) as usize
    }

    fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() == 1 {
            self.close_window(window, cx);
            return;
        }
        let was_active = ix == self.selected;
        let closed = self.tabs.remove(ix);
        self.closed_tabs.push((ix, closed.save(cx)));
        if self.closed_tabs.len() > CLOSED_TABS {
            self.closed_tabs.remove(0);
        }
        if ix < self.selected {
            self.selected -= 1;
        } else if was_active {
            self.selected = ix.min(self.tabs.len() - 1);
        }
        self.sync(window, cx);
        self.tabs_scroll.scroll_to_item(self.selected);
        if was_active {
            self.focus_pane(window, cx);
        }
    }

    /// Ctrl+Shift+T: the last closed tab, where it was, with its panes and their views.
    fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ix, state)) = self.closed_tabs.pop() else {
            return;
        };
        let pinned = self.pinned_count();
        let ix = if state.pinned {
            ix.min(pinned)
        } else {
            ix.clamp(pinned, self.tabs.len())
        };
        let tab = Self::make_tab(state, true, Vec::new(), window, cx);
        self.tabs.insert(ix, tab);
        // The tab in front moved along; keep pointing at it so the switch is seen as one.
        if ix <= self.selected {
            self.selected += 1;
        }
        self.activate(ix, true, window, cx);
    }

    fn move_tab(&mut self, from: usize, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Pinned tabs stay before the others, and the others after them (UI-13).
        let pinned = self.pinned_count();
        let to = if self.tabs[from].pinned {
            to.min(pinned - 1)
        } else {
            to.max(pinned)
        };
        if from == to {
            return;
        }
        self.reorder(from, to);
        self.sync(window, cx);
    }

    /// Move a tab, keeping the one in front in front.
    fn reorder(&mut self, from: usize, to: usize) {
        let selected = self.tabs[self.selected].id;
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.selected = self.tabs.iter().position(|tab| tab.id == selected).unwrap();
    }

    /// How many tabs are pinned: they are the first ones.
    fn pinned_count(&self) -> usize {
        self.tabs.iter().take_while(|tab| tab.pinned).count()
    }

    /// Pin a tab, which moves it after the pinned ones, or unpin it, which moves it to the
    /// first place after them (UI-13).
    fn set_pinned(&mut self, ix: usize, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs[ix].pinned == on {
            return;
        }
        let pinned = self.pinned_count();
        self.tabs[ix].pinned = on;
        self.reorder(ix, if on { pinned } else { pinned - 1 });
        self.sync(window, cx);
        cx.notify();
    }

    /// Close other tabs, or tabs to the right of `anchor` (UI-14). Pinned tabs stay. Each
    /// closed tab can be reopened with Ctrl+Shift+T, the nearest first.
    fn close_tabs_but(
        &mut self,
        anchor: usize,
        to_the_right: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kept_id = self.tabs[anchor].id;
        let front = self.tabs[self.selected].id;
        let closes =
            |ix: usize, tab: &Tab| !tab.pinned && ix != anchor && (!to_the_right || ix > anchor);
        // From the right, so each index is the tab's place when it is reopened.
        for ix in (0..self.tabs.len()).rev() {
            if closes(ix, &self.tabs[ix]) {
                let closed = self.tabs.remove(ix);
                self.closed_tabs.push((ix, closed.save(cx)));
            }
        }
        let excess = self.closed_tabs.len().saturating_sub(CLOSED_TABS);
        self.closed_tabs.drain(..excess);
        let front_kept = self.tabs.iter().position(|tab| tab.id == front);
        let ix = front_kept
            .or_else(|| self.tabs.iter().position(|tab| tab.id == kept_id))
            .unwrap_or(0);
        self.selected = ix;
        self.sync(window, cx);
        self.tabs_scroll.scroll_to_item(ix);
        if front_kept.is_none() {
            self.focus_pane(window, cx);
        }
    }

    /// What Close other tabs and Close tabs to the right would close from `ix`.
    fn closable_besides(&self, ix: usize) -> (usize, usize) {
        let others = (self.tabs.iter().enumerate())
            .filter(|(i, tab)| *i != ix && !tab.pinned)
            .count();
        let right = (self.tabs.iter().skip(ix + 1))
            .filter(|tab| !tab.pinned)
            .count();
        (others, right)
    }

    /// Links for `folder`, dropped or pasted there or from the command line: the panel opens and
    /// takes them.
    pub(crate) fn download_links(
        &mut self,
        links: Vec<String>,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.downloads.is_none() {
            self.show_downloads(window, cx);
        }
        if let Some((panel, _)) = &self.downloads {
            panel.update(cx, |panel, cx| panel.take(links, folder, cx));
        }
    }

    /// Opens the Downloads panel, or closes it.
    fn show_downloads(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_downloads(window, cx) {
            return;
        }
        let Some(downloads) = crate::downloads::view(cx) else {
            return;
        };
        let folder = self.active().path(cx);
        let panel =
            cx.new(|cx| crate::downloads::DownloadPanel::new(downloads, folder, window, cx));
        let events = cx.subscribe_in(
            &panel,
            window,
            |this, _, event: &crate::downloads::PanelEvent, window, cx| match event {
                crate::downloads::PanelEvent::Close => {
                    this.close_downloads(window, cx);
                }
                crate::downloads::PanelEvent::Show(file) => {
                    if let Some(folder) = file.parent() {
                        this.reveal(folder.to_path_buf(), vec![file.clone()], window, cx);
                    }
                }
            },
        );
        self.downloads = Some((panel, events));
        cx.notify();
    }

    fn close_downloads(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let open = self.downloads.take().is_some();
        if open {
            self.focus_pane(window, cx);
            cx.notify();
        }
        open
    }

    /// Right-click on a tab (UI-14).
    fn open_tab_menu(
        &mut self,
        id: EntityId,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        let (others, right) = self.closable_besides(ix);
        let pinned = self.tabs[ix].pinned;
        let several_windows = crate::workspace_windows(cx) > 1;
        let items = vec![
            MenuItem::new("tab:pin", if pinned { "Unpin tab" } else { "Pin tab" }),
            MenuItem::new("tab:duplicate", "Duplicate tab"),
            MenuItem::new("tab:copy-path", "Copy path"),
            MenuItem::separator(),
            MenuItem::new("tab:new-window", "Move to new window").disabled(self.tabs.len() < 2),
            MenuItem::new("tab:merge", "Merge all windows").disabled(!several_windows),
            MenuItem::separator(),
            MenuItem::new("tab:close", "Close tab").shortcut(crate::words::pick("Ctrl+W", "⌘W")),
            MenuItem::new("tab:close-others", "Close other tabs").disabled(others == 0),
            MenuItem::new("tab:close-right", "Close tabs to the right").disabled(right == 0),
            MenuItem::separator(),
            MenuItem::new("tab:reopen", "Reopen closed tab")
                .shortcut(crate::words::pick("Ctrl+Shift+T", "⇧⌘T"))
                .disabled(self.closed_tabs.is_empty()),
        ];
        let items = crate::keymap::mac_menu(items, cx);
        let focus = self.tabs[self.selected]
            .active()
            .browser
            .read(cx)
            .pane_focus();
        let menu = cx.new(|_| {
            ContextMenu::controlled(items, true)
                .min_width(220.)
                .anchor_at(position)
                .return_focus_to(&focus)
        });
        let picked = cx.subscribe_in(&menu, window, |this, _, ev: &ItemSelected, window, cx| {
            this.tab_menu_item(&ev.0, window, cx);
        });
        let closed = cx.subscribe_in(&menu, window, |this, _, ev: &OpenChanged, window, cx| {
            if !ev.0 && this.tab_menu.take().is_some() {
                // Keys go back to the pane: the menu took them, and goes away.
                this.focus_pane(window, cx);
                cx.notify();
            }
        });
        // As the pane's menus do: mkit's focus handle is live after the first frame.
        let for_focus = menu.clone();
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let handle = gpui::Focusable::focus_handle(for_focus.read(cx), cx);
                window.focus(&handle, cx);
            });
        });
        self.tab_menu = Some((menu, id, [picked, closed]));
        cx.notify();
    }

    fn tab_menu_item(&mut self, item: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, id, _)) = self.tab_menu.take() else {
            return;
        };
        // Keys go back to the pane, as when the menu is dismissed; closing tabs may move
        // them again.
        self.focus_pane(window, cx);
        cx.notify();
        let Some(ix) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        match item {
            "tab:pin" => self.set_pinned(ix, !self.tabs[ix].pinned, window, cx),
            "tab:copy-path" => {
                let path = self.tabs[ix].active().path(cx);
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.display().to_string()));
            }
            "tab:duplicate" => self.duplicate_tab(ix, window, cx),
            "tab:new-window" => self.tab_to_new_window(ix, None, window, cx),
            "tab:merge" => self.merge_windows(window, cx),
            "tab:close" => self.close_tab(ix, window, cx),
            "tab:close-others" => self.close_tabs_but(ix, false, window, cx),
            "tab:close-right" => self.close_tabs_but(ix, true, window, cx),
            "tab:reopen" => self.reopen_closed_tab(window, cx),
            _ => {}
        }
    }

    fn tab_spring_moved(
        &mut self,
        id: EntityId,
        bounds: gpui::Bounds<gpui::Pixels>,
        pointer: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.get(self.selected).is_some_and(|tab| tab.id == id) {
            return;
        }
        let Some(generation) = self.tab_spring.moved(id, bounds, pointer) else {
            return;
        };
        let Some(delay) = crate::spring::delay(cx) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update_in(cx, |this, window, cx| {
                let pointer = window.mouse_position();
                if let Some(id) = this.tab_spring.fire(generation, pointer)
                    && cx.has_active_drag()
                    && let Some(ix) = this.tabs.iter().position(|tab| tab.id == id)
                {
                    this.spring_tab(ix, window, cx);
                }
            });
        })
        .detach();
    }

    /// Switch to a spring-loaded tab; a cancelled drag switches back.
    fn spring_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab_origin.is_none() {
            crate::spring::start_session(cx);
            self.tab_origin = self.tabs.get(self.selected).map(|tab| tab.id);
            cx.spawn_in(window, async move |this, cx| {
                let dropped = crate::spring::drag_ended(cx).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.tab_spring.clear();
                    if let Some(origin) = this.tab_origin.take()
                        && !dropped
                        && let Some(ix) = this.tabs.iter().position(|tab| tab.id == origin)
                    {
                        this.activate(ix, true, window, cx);
                    }
                });
            })
            .detach();
        }
        self.activate(ix, false, window, cx);
    }

    fn drop_into_tab(
        &mut self,
        id: EntityId,
        paths: Vec<PathBuf>,
        external: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.tabs.iter().position(|tab| tab.id == id) {
            self.activate(ix, true, window, cx);
            let pane = self.active().browser.clone();
            let destination = self.active().path(cx);
            pane.update(cx, |pane, cx| {
                pane.drop_files(paths, destination, external, window, cx)
            });
        }
    }

    fn drop_tab(
        &mut self,
        drag: &TabDrag,
        target: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = self.tabs.iter().position(|tab| tab.id == drag.id);
        let to = self.tabs.iter().position(|tab| tab.id == target);
        if let (Some(from), Some(to)) = (from, to) {
            self.move_tab(from, to, window, cx);
        }
    }

    /// A tab dropped on the file view (UI-12) opens its folder in the pane under the pointer,
    /// or, with one pane, beside it in split view. The dragged tab stays.
    fn drop_tab_on_panes(&mut self, drag: &TabDrag, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self.tabs.iter().position(|tab| tab.id == drag.id) else {
            return;
        };
        let path = self.tabs[source].active().path(cx);
        let tab = &mut self.tabs[self.selected];
        if tab.page.is_some() {
            return;
        }
        match &tab.split {
            Some(split) => {
                let bounds = self.panel_bounds.get();
                let ratio = split.divider.read(cx).ratio();
                let edge = bounds.left() + bounds.size.width * ratio;
                let right = window.mouse_position().x >= edge;
                let pane = if right { &split.right } else { &tab.left };
                pane.browser
                    .update(cx, |shell, cx| shell.navigate(path, cx));
                tab.right_active = right;
            }
            None if source == self.selected => return,
            None => {
                let right = Self::make_pane(path, true, PaneView::default(), window, cx);
                tab.split = Some(Self::make_split(&tab.left, right, 0.5, window, cx));
                tab.right_active = true;
            }
        }
        self.sync(window, cx);
        self.focus_pane(window, cx);
    }

    fn replace_right_pane(
        &mut self,
        origin: EntityId,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A connection can finish after the user switches tabs. Replace the right pane of
        // the tab that started it, leaving the tab the user is currently using in place.
        let Some(ix) = self
            .tabs
            .iter()
            .position(|tab| tab.panes().any(|p| p.id() == origin))
        else {
            return;
        };
        let visible = ix == self.selected;
        let tab = &mut self.tabs[ix];
        let ratio = tab
            .split
            .as_ref()
            .map_or(0.5, |split| split.divider.read(cx).ratio());
        let right = Self::make_pane(path, visible, PaneView::default(), window, cx);
        tab.split = Some(Self::make_split(&tab.left, right, ratio, window, cx));
        tab.in_step = None;
        tab.page = None;
        tab.right_active = true;
        self.sync(window, cx);
        if visible {
            self.focus_pane(window, cx);
        }
    }

    pub(crate) fn toggle_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[self.selected];
        tab.in_step = None;
        if let Some(split) = tab.split.take() {
            // The inactive pane goes (or the active one, as `[general] split_close` says).
            let keep_right = match crate::settings::general(cx).split_close {
                xx_core::config::SplitClose::Inactive => tab.right_active,
                xx_core::config::SplitClose::Active => !tab.right_active,
            };
            if keep_right {
                tab.left = split.right;
            }
            tab.right_active = false;
        } else {
            let right = Self::make_pane(tab.left.path(cx), true, PaneView::default(), window, cx);
            tab.split = Some(Self::make_split(&tab.left, right, 0.5, window, cx));
            tab.right_active = false;
        }
        self.sync(window, cx);
        self.focus_pane(window, cx);
    }

    /// UI-16: keep the panes in step, or let them go their own ways. Opens the split first.
    pub(crate) fn toggle_in_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs[self.selected].split.is_none() {
            self.toggle_split(window, cx);
        }
        let tab = &mut self.tabs[self.selected];
        let Some(split) = &tab.split else {
            return;
        };
        let on = tab.in_step.is_none();
        tab.in_step = on.then(|| (tab.left.path(cx), split.right.path(cx)));
        let message = if on {
            "The panes move in step"
        } else {
            "The panes move on their own"
        };
        self.active()
            .browser
            .update(cx, |shell, cx| shell.status_notice(message.into(), cx));
        self.sync(window, cx);
    }

    /// UI-16: a pane of a tab in step went somewhere; take the other to the same place.
    fn follow_in_step(&mut self, moved: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self
            .tabs
            .iter()
            .find(|t| t.panes().any(|p| p.id() == moved))
        else {
            return;
        };
        let (Some(split), Some((left_was, right_was))) = (&tab.split, &tab.in_step) else {
            return;
        };
        let left_moved = tab.left.id() == moved;
        let (from, other_was, mover, other) = if left_moved {
            (left_was, right_was, &tab.left, &split.right)
        } else {
            (right_was, left_was, &split.right, &tab.left)
        };
        let to = mover.path(cx);
        let (mover, other, tab_id) = (mover.browser.clone(), other.browser.clone(), tab.id);
        let Some(target) = in_step_target(from, &to, other_was) else {
            mover.update(cx, |shell, cx| {
                shell.status_notice("The other pane can't go there".into(), cx)
            });
            return;
        };
        // The other pane following: nothing more to do.
        if other.read(cx).location() == target {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let probe = target.clone();
            let there = cx.background_spawn(async move { probe.is_dir() }).await;
            let _ = this.update_in(cx, |this, _, cx| {
                // Gone on since, or out of step now: a later move decides.
                if mover.read(cx).location() != to {
                    return;
                }
                let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    return;
                };
                if tab.in_step.is_none() {
                    return;
                }
                if !there {
                    let name = target.file_name().unwrap_or(target.as_os_str());
                    let message = format!("The other pane has no “{}”", name.to_string_lossy());
                    mover.update(cx, |shell, cx| shell.status_notice(message, cx));
                    return;
                }
                // Recorded first, so the other pane's move finds them in step.
                tab.in_step = Some(if left_moved {
                    (to.clone(), target.clone())
                } else {
                    (target.clone(), to.clone())
                });
                other.update(cx, |shell, cx| shell.navigate(target, cx));
            });
        })
        .detach();
    }

    fn focus_other(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[self.selected];
        if tab.split.is_some() {
            tab.right_active = !tab.right_active;
            self.sync(window, cx);
            self.focus_pane(window, cx);
        }
    }

    fn transfer(&mut self, operation: Transfer, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &self.tabs[self.selected];
        let Some(split) = &tab.split else {
            return;
        };
        let active = tab.active().browser.clone();
        let sources = active.read(cx).selected_paths();
        if sources.is_empty() {
            active.update(cx, |pane, cx| {
                pane.status_notice("Select items to transfer".into(), cx)
            });
            return;
        }
        let destination = if tab.right_active {
            tab.left.path(cx)
        } else {
            split.right.path(cx)
        };
        if active.read(cx).is_trash() || destination == xx_desktop::places::trash_files_dir() {
            active.update(cx, |pane, cx| {
                pane.status_notice(
                    crate::words::bin("Use Move to Trash or Restore for items in the Trash"),
                    cx,
                )
            });
            return;
        }
        if operation == Transfer::Move {
            active.update(cx, |pane, cx| {
                pane.move_files(sources, destination, window, cx)
            });
        } else {
            crate::operations::enqueue(sources, destination, operation, cx);
        }
    }

    fn pane_focused(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let tab = &mut self.tabs[self.selected];
        let right = tab
            .split
            .as_ref()
            .is_some_and(|split| split.right.id() == id);
        if (right || tab.left.id() == id) && tab.right_active != right {
            tab.right_active = right;
            self.sync(window, cx);
        }
    }

    fn focus_pane(&self, window: &mut Window, cx: &mut App) {
        if let Some(page) = &self.tabs[self.selected].page {
            page.view.focus_handle(cx).focus(window, cx);
            return;
        }
        self.active()
            .browser
            .read(cx)
            .list_focus()
            .focus(window, cx);
    }

    fn sync(&self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.active().id();
        for (ix, tab) in self.tabs.iter().enumerate() {
            for pane in tab.panes() {
                pane.browser.update(cx, |browser, cx| {
                    browser.set_visible(ix == self.selected, cx);
                    browser.set_pane_context(
                        pane.id() == active,
                        tab.split.is_some(),
                        tab.in_step.is_some(),
                        cx,
                    );
                });
            }
        }
        if let Some((panel, _)) = &self.downloads {
            let folder = self.active().path(cx);
            panel.update(cx, |panel, cx| panel.follow(folder, cx));
        }
        self.terminal_follows(cx);
        self.publish(window, cx);
        cx.notify();
    }

    fn terminal_follows(&self, cx: &mut Context<Self>) {
        if let Some((terminal, _)) = &self.terminal {
            let folder = self.active().path(cx);
            terminal.update(cx, |terminal, _| terminal.follow(&folder));
        }
    }

    /// F4: show the terminal, starting its shell the first time, or hide it.
    fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_shown = !self.terminal_shown;
        if !self.terminal_shown {
            self.focus_pane(window, cx);
            cx.notify();
            return;
        }
        if self.terminal.is_none() {
            let folder = self.active().path(cx);
            let panel = cx.new(|cx| TerminalPanel::new(folder, cx));
            let ended = cx.subscribe_in(&panel, window, |this, _, _: &PanelEvent, window, cx| {
                this.terminal = None;
                if std::mem::take(&mut this.terminal_shown) {
                    this.focus_pane(window, cx);
                }
                cx.notify();
            });
            self.terminal = Some((panel, ended));
        }
        self.focus_terminal(window, cx);
        cx.notify();
    }

    fn focus_terminal(&self, window: &mut Window, cx: &mut App) {
        if let Some((terminal, _)) = &self.terminal {
            window.focus(&terminal.read(cx).focus_handle(cx), cx);
        }
    }

    /// Between the terminal and the files, showing the terminal if it is hidden.
    fn move_to_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let inside = (self.terminal.as_ref())
            .is_some_and(|(terminal, _)| terminal.read(cx).focus_handle(cx).is_focused(window));
        match (self.terminal_shown, inside) {
            (false, _) => self.toggle_terminal(window, cx),
            (true, false) => self.focus_terminal(window, cx),
            (true, true) => self.focus_pane(window, cx),
        }
    }

    /// Keep the system's window buttons level with the toolbar, whose height follows the scale
    /// and the theme, and tell the window which folder it shows: VoiceOver and scripts read it.
    fn follow_mac_frame(&mut self, p: crate::theme::Palette, window: &Window, cx: &App) {
        let lights = crate::mac_frame::lights(p.panels);
        if self.mac_lights != Some(lights) {
            #[cfg(target_os = "macos")]
            window.set_traffic_light_position(lights);
            self.mac_lights = Some(lights);
        }
        let folder = self.tabs[self.selected]
            .page
            .is_none()
            .then(|| self.active().path(cx));
        if self.mac_folder != folder {
            window.set_document_path(folder.as_deref());
            self.mac_folder = folder;
        }
    }

    /// The Mac's menus follow the window in front (MAC-A3). Which commands apply depends on the
    /// focus, so this waits until the frame that shows it is there.
    fn menus_after_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !cfg!(target_os = "macos") || self.menus_due || !window.is_window_active() {
            return;
        }
        self.menus_due = true;
        cx.on_next_frame(window, |this, window, cx| {
            this.menus_due = false;
            if window.is_window_active() {
                let front = this.menu_state(window, cx);
                #[cfg(target_os = "macos")]
                if front.files.is_some() && !front.typing {
                    this.active().browser.read(cx).offer_to_services();
                } else {
                    xx_sys::services::offer(&[]);
                }
                #[cfg(target_os = "macos")]
                xx_sys::scripting::set_folder(this.mac_folder.as_ref());
                crate::menubar::update(Some(front), cx);
            }
        });
    }

    pub(crate) fn menu_state(&self, window: &Window, cx: &App) -> crate::menubar::Front {
        let tab = &self.tabs[self.selected];
        crate::menubar::Front {
            files: tab
                .page
                .is_none()
                .then(|| self.active().browser.read(cx).menu_state()),
            typing: window.is_action_available(&mkit::text_field::Paste, cx),
            sidebar: self.sidebar_visible,
            terminal: self.terminal_shown,
            folders: self.sidebar_visible
                && crate::sidebar_mode::get(cx) == xx_core::folder_tree::SidebarMode::Folders,
            split: tab.split.is_some(),
            tabs: self.tabs.len(),
            closed_tabs: !self.closed_tabs.is_empty(),
        }
    }

    fn publish(&self, window: &Window, cx: &mut Context<Self>) {
        let tab = &self.tabs[self.selected];
        let active = self.active().id();
        // A page publishes its own line: `du` (plan-ncdu.md §9.1), `flash`.
        let panes = match &tab.page {
            Some(page) => vec![page.view.id()],
            None => std::iter::once(active)
                .chain(tab.panes().map(Pane::id).filter(|id| *id != active))
                .collect(),
        };
        let id = window.window_handle().window_id();
        crate::visible_panes(id, panes, cx);
        cx.set_global(crate::LastWindowSize(
            window.window_bounds().get_bounds().size,
        ));
        let state = WindowState {
            tabs: self.tabs.iter().map(|tab| tab.save(cx)).collect(),
            active_tab: self.selected,
            sidebar_visible: self.sidebar_visible,
            native: None,
            geometry: Some(Self::geometry(window, cx)),
        };
        crate::session::update(id, state, cx);
    }

    fn geometry(window: &Window, cx: &App) -> Geometry {
        let bounds = window.window_bounds();
        let geometry = bounds.get_bounds();
        Geometry {
            x: f32::from(geometry.origin.x).round() as i32,
            y: f32::from(geometry.origin.y).round() as i32,
            width: f32::from(geometry.size.width).round() as u32,
            height: f32::from(geometry.size.height).round() as u32,
            mode: match bounds {
                WindowBounds::Windowed(_) => WindowMode::Normal,
                WindowBounds::Maximized(_) => WindowMode::Maximized,
                WindowBounds::Fullscreen(_) => WindowMode::Fullscreen,
            },
            display: (window.display(cx))
                .filter(|_| cfg!(target_os = "macos"))
                .and_then(|display| Some(display.uuid().ok()?.as_u128())),
        }
    }

    /// Start the sidebar sliding in or out (B26), unless motion is off; when the slide ends, a
    /// sidebar that slid out stops being drawn.
    fn slide_sidebar(&mut self, showing: bool, cx: &mut Context<Self>) {
        let Some(duration) = crate::motion::duration(|m| m.normal_ms, cx) else {
            self.sidebar_slide = None;
            return;
        };
        self.slides += 1;
        let serial = self.slides;
        self.sidebar_slide = Some(Slide {
            serial,
            showing,
            duration,
            until: Instant::now() + duration,
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .sidebar_slide
                    .is_some_and(|slide| slide.serial == serial)
                {
                    this.sidebar_slide = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn render_tabs(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("workspace-tabs")
            .role(Role::TabList)
            .aria_label("Folder tabs")
            .track_focus(&self.tabs_focus)
            .key_context(TABS_CONTEXT)
            .on_action(cx.listener(|this, _: &TabLeft, window, cx| {
                this.activate(this.relative_tab(-1), false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &TabRight, window, cx| {
                this.activate(this.relative_tab(1), false, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &TabFirst, window, cx| this.activate(0, false, window, cx)),
            )
            .on_action(cx.listener(|this, _: &TabLast, window, cx| {
                this.activate(this.tabs.len() - 1, false, window, cx);
            }))
            .track_scroll(&self.tabs_scroll)
            .overflow_x_scroll()
            .flex()
            .flex_none()
            .gap(px(2.))
            .px(px(8.))
            .py(px(if p.panels { 10. } else { 2. }))
            .bg(p.chrome_fill())
            .border_b_1()
            .border_color(p.border)
            // macOS: Tahoe's tab bar, a rounded tray of equal tabs.
            .when(p.mac, |d| {
                d.gap(px(4.))
                    .p(px(3.))
                    .mx(px(8.))
                    .mt(px(2.))
                    .mb(px(6.))
                    .rounded(p.corner(10.))
                    .bg(p.row_alt)
                    .border_0()
            })
            .children(
                self.tabs
                    .iter()
                    .enumerate()
                    .map(|(ix, tab)| self.render_tab(ix, tab, p, cx)),
            )
            // The empty space after the tabs: a double click opens a new tab (B21).
            .child(
                div()
                    .id("tab-bar-space")
                    .flex_1()
                    .min_w(px(32.))
                    .h(px(28.))
                    .when(p.mac, |d| d.flex_none().w(px(28.)).h(px(24.)))
                    .on_click(cx.listener(|this, e: &gpui::ClickEvent, window, cx| {
                        if e.click_count() == 2 {
                            this.add_tab(this.active().path(cx), Vec::new(), true, window, cx);
                        }
                    }))
                    // A tab dropped after the last one moves to the end (UI-12).
                    .on_drop(cx.listener(|this, drag: &TabDrag, window, cx| {
                        if let Some(from) = this.tabs.iter().position(|tab| tab.id == drag.id) {
                            this.move_tab(from, this.tabs.len() - 1, window, cx);
                        }
                    })),
            )
    }

    fn render_tab(
        &self,
        ix: usize,
        tab: &Tab,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = tab.id;
        let title = tab.title(cx);
        let description = if let Some(split) = &tab.split {
            format!(
                "{} and {}",
                tab.left.path(cx).display(),
                split.right.path(cx).display()
            )
        } else {
            tab.left.path(cx).display().to_string()
        };
        let selected = ix == self.selected;
        let pinned = tab.pinned;
        div()
            .id(("folder-tab", id))
            .role(Role::Tab)
            .aria_label(title.clone())
            .aria_description(description)
            .aria_selected(selected)
            .when(selected, |d| {
                d.aria_active_descendant()
                    .bg(if p.panels {
                        p.selected
                    } else if p.mac {
                        p.capsule_on
                    } else {
                        p.background
                    })
                    .text_color(p.text)
                    .when(p.mac && !p.dark, |d| d.shadow_xs())
                    // Blackbird marks the active tab with an accent line along its top.
                    .when(p.dense, |d| {
                        d.shadow(vec![crate::widgets::top_bar(p.accent)])
                    })
            })
            .when(!selected, |d| {
                d.text_color(p.text_muted).hover(|s| s.bg(p.hover))
            })
            .h(px(28.))
            .w(px(if pinned { PINNED_TAB } else { 176. }))
            .flex_none()
            .when(p.mac, |d| {
                d.h(px(24.))
                    .text_size(px(12.))
                    .when(!pinned, |d| d.flex_1().min_w(px(100.)))
            })
            .flex()
            .items_center()
            .gap(px(4.))
            .pl(px(8.))
            .pr(px(2.))
            .rounded(p.corner(if p.dense {
                0.
            } else if p.panels {
                p.row_radius
            } else if p.mac {
                7.
            } else {
                4.
            }))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| this.activate(ix, true, window, cx)))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| {
                    this.close_tab(ix, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_tab_menu(id, e.position, window, cx);
                }),
            )
            .on_drag(
                TabDrag {
                    id,
                    title: title.clone(),
                },
                {
                    let dragged = self.tab_dragged.clone();
                    move |drag, _, _, cx| {
                        dragged.set(Some(drag.id));
                        cx.new(|_| drag.clone())
                    }
                },
            )
            .on_drop(cx.listener(move |this, drop: &TabDrag, window, cx| {
                this.drop_tab(drop, id, window, cx)
            }))
            .on_drop(cx.listener(move |this, drag: &DragFiles, window, cx| {
                this.drop_into_tab(id, drag.paths(), false, window, cx);
            }))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                this.drop_into_tab(id, paths.0.iter().cloned().collect(), true, window, cx);
            }))
            .drag_over::<DragFiles>(move |s, _, _, _| s.bg(p.muted))
            .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(p.muted))
            .drag_over::<TabDrag>(move |s, _, _, _| s.bg(p.muted))
            .on_drag_move::<DragFiles>(cx.listener(
                move |this, e: &gpui::DragMoveEvent<DragFiles>, window, cx| {
                    this.tab_spring_moved(id, e.bounds, e.event.position, window, cx)
                },
            ))
            .on_drag_move::<ExternalPaths>(cx.listener(
                move |this, e: &gpui::DragMoveEvent<ExternalPaths>, window, cx| {
                    this.tab_spring_moved(id, e.bounds, e.event.position, window, cx)
                },
            ))
            // A pinned tab is marked by a folder and has no close button: it is narrow, and
            // isn't closed by accident (Ctrl+W, the middle button and its menu still close it).
            .when(pinned, |d| {
                d.child(
                    gpui::svg()
                        .path("icons/folder.svg")
                        .flex_none()
                        .size(px(14.))
                        .text_color(if selected { p.accent } else { p.text_muted }),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(title),
            )
            .when(!pinned, |d| {
                d.child(tip(
                    crate::keymap::hint(
                        "Close tab",
                        "CloseTab",
                        crate::words::pick("Ctrl+W", ""),
                        cx,
                    ),
                    icon_button("close-tab", "close", 24., p.text_muted, p)
                        .aria_label("Close tab")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(ix, window, cx);
                        })),
                ))
            })
    }
}

/// How wide a pinned tab is (UI-13): room for a folder mark and a few letters.
const PINNED_TAB: f32 = 92.;

#[derive(Clone)]
struct TabDrag {
    id: EntityId,
    title: String,
}

impl Render for TabDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(p.corner(4.))
            .border_1()
            .border_color(p.border)
            .text_color(p.text)
            .bg(p.surface)
            .child(self.title.clone())
    }
}

fn window_title(folder: &str) -> String {
    format!("{folder} — xxplorer")
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        self.menus_after_frame(window, cx);
        // The focused pane's folder, as Dolphin titles its windows; with the status bar hidden,
        // the selection too (S33).
        let tab = &self.tabs[self.selected];
        let mut folder = match &tab.page {
            // S11: the whole path, as Dolphin's "Show full path inside title bar".
            None if crate::settings::general(cx).title_full_path => {
                tab.active().browser.read(cx).title_path()
            }
            _ => tab.title(cx),
        };
        if tab.page.is_none()
            && let Some(selection) = tab.active().browser.read(cx).title_selection(cx)
        {
            folder = format!("{folder} — {selection}");
        }
        let title = window_title(&folder);
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
        if crate::mac_frame::active() {
            self.follow_mac_frame(p, window, cx);
        }
        let root = div()
            .id("workspace")
            .key_context(WORKSPACE_CONTEXT)
            .on_action(cx.listener(|this, _: &NewTab, window, cx| {
                this.add_tab(this.active().path(cx), Vec::new(), true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                this.close_tab(this.selected, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ReopenClosedTab, window, cx| {
                this.reopen_closed_tab(window, cx)
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| {
                this.activate(this.relative_tab(1), true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
                this.activate(this.relative_tab(-1), true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewWindow, _, cx| {
                if let Err(err) = crate::open_window(this.active().path(cx), cx) {
                    tracing::warn!("opening another window: {err}");
                }
            }))
            .on_action(|_: &Quit, _, cx| crate::quit::request(cx))
            .on_action(
                cx.listener(|this, _: &CloseWindow, window, cx| this.close_window(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &OpenSettings, window, cx| this.open_settings(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &OpenPalette, window, cx| this.open_palette(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ShowAbout, window, cx| {
                this.open_info(
                    "About xxplorer",
                    crate::about::about_content,
                    Some(("Open logs folder", Self::open_logs)),
                    window,
                    cx,
                )
            }))
            .on_action(cx.listener(|this, _: &ShowShortcuts, window, cx| {
                this.open_info(
                    "Keyboard shortcuts",
                    crate::about::shortcuts_content,
                    None,
                    window,
                    cx,
                )
            }))
            .on_action(
                cx.listener(|this, _: &ToggleSplit, window, cx| this.toggle_split(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ShowDownloads, window, cx| this.show_downloads(window, cx)),
            )
            .on_action(cx.listener(|this, _: &CopyToOtherPane, window, cx| {
                this.transfer(Transfer::Copy, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveToOtherPane, window, cx| {
                this.transfer(Transfer::Move, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &FocusOtherPane, window, cx| this.focus_other(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &SyncPanes, window, cx| this.toggle_in_step(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ToggleTerminal, window, cx| {
                    this.toggle_terminal(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &FocusTerminal, window, cx| {
                    this.move_to_terminal(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                this.sidebar_visible = !this.sidebar_visible;
                this.slide_sidebar(this.sidebar_visible, cx);
                this.sync(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleFolders, window, cx| {
                // A hidden sidebar comes back showing the tree; a shown one switches.
                let mode = if this.sidebar_visible {
                    crate::sidebar_mode::get(cx).toggled()
                } else {
                    xx_core::folder_tree::SidebarMode::Folders
                };
                if !this.sidebar_visible {
                    this.slide_sidebar(true, cx);
                }
                this.sidebar_visible = true;
                crate::sidebar_mode::set(mode, cx);
                // The keyboard goes with it: into the tree, or back to the files.
                this.active()
                    .browser
                    .clone()
                    .update(cx, |pane, cx| match mode {
                        xx_core::folder_tree::SidebarMode::Folders => {
                            pane.focus_folder_tree(window, cx)
                        }
                        xx_core::folder_tree::SidebarMode::Places => {
                            window.focus(&pane.list_focus(), cx)
                        }
                    });
                this.sync(window, cx);
            }))
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .on_action(cx.listener(|this, _: &MoveTabLeft, window, cx| {
                this.move_tab(this.selected, this.selected.saturating_sub(1), window, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveTabRight, window, cx| {
                this.move_tab(
                    this.selected,
                    (this.selected + 1).min(this.tabs.len() - 1),
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &DuplicateTab, window, cx| {
                this.duplicate_tab(this.selected, window, cx)
            }))
            .on_action(cx.listener(|this, _: &MoveTabToNewWindow, window, cx| {
                this.tab_to_new_window(this.selected, None, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &MergeAllWindows, window, cx| this.merge_windows(window, cx)),
            )
            .size_full()
            .flex()
            .bg(p.window)
            .text_color(p.text)
            .font_family(p.font)
            .text_size(px(p.text_size.0))
            .line_height(px(p.text_size.1));

        let tab = &self.tabs[self.selected];
        let split_open = tab.page.is_none().then_some(tab.split.is_some());
        let active = tab.active().browser.clone();
        // B26: a sidebar sliding out is still drawn until it is gone.
        let slide = self
            .sidebar_slide
            .filter(|slide| Instant::now() < slide.until);
        let drawn = self.sidebar_visible || slide.is_some_and(|slide| !slide.showing);
        let (root, sidebar, toolbar) = active.update(cx, |pane, cx| {
            (
                Shell::shell_actions(root, cx),
                drawn.then(|| pane.render_sidebar(p, window, cx).into_any_element()),
                pane.render_header(p, !self.sidebar_visible, split_open, window, cx),
            )
        });
        let room = crate::widgets::sidebar_room(crate::theme::sidebar_width(), p);
        let sidebar = match slide {
            Some(slide) => sidebar.map(|sidebar| sliding(sidebar, slide, room)),
            None => sidebar,
        };
        let browser = match (&tab.page, &tab.split) {
            (Some(page), _) => page.view.element(),
            (None, Some(split)) => split.divider.clone().into_any_element(),
            (None, None) => tab.left.browser.clone().into_any_element(),
        };
        let main = crate::widgets::content_panel(p)
            .child(toolbar)
            .when(
                self.tabs.len() > 1
                    || crate::settings::general(cx).tab_bar == xx_core::config::TabBar::Always,
                |d| d.child(self.render_tabs(p, cx)),
            )
            .child(
                div()
                    .id(("browser-tab", tab.id))
                    .role(Role::TabPanel)
                    .aria_label(tab.title(cx))
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(browser)
                    .child({
                        let measured = self.panel_bounds.clone();
                        gpui::canvas(move |bounds, _, _| measured.set(bounds), |_, _, _, _| {})
                            .absolute()
                            .size_full()
                    })
                    .on_drop(cx.listener(|this, drag: &TabDrag, window, cx| {
                        this.drop_tab_on_panes(drag, window, cx)
                    })),
            )
            .children(
                (self.terminal.as_ref())
                    .filter(|_| self.terminal_shown)
                    .map(|(terminal, _)| terminal.clone()),
            )
            .children(crate::operations::view(cx));
        let dialog = crate::operations::conflict_dialog(window, cx);
        let doctor = crate::doctor::dialog(window, cx);
        let properties = active.read(cx).properties_dialog();
        let format = active.read(cx).format_dialog();
        let photo_import = active.read(cx).photo_import_dialog();
        let archive = active.read(cx).archive_dialog();
        let extract = active.read(cx).extract_dialogs();
        let convert = active.read(cx).convert_dialog();
        let network = active.read(cx).connection_dialog();
        crate::csd::decorate(
            root.children(sidebar)
                .child(main)
                .child(self.watch_tab_drag(cx))
                .when(crate::mac_frame::pretending(), |root| {
                    root.relative().child(crate::mac_frame::stand_ins(p.panels))
                })
                // A tab's menu (UI-14), over a backdrop as the pane's menus are: mkit's menu
                // doesn't stop clicks reaching what is under it.
                .when_some(self.tab_menu.as_ref(), |root, (menu, _, _)| {
                    let viewport = window.viewport_size();
                    root.child(
                        gpui::deferred(
                            gpui::anchored()
                                .position_mode(gpui::AnchoredPositionMode::Window)
                                .position(gpui::Point::default())
                                .child(
                                    div()
                                        .id("tab-menu-backdrop")
                                        .w(viewport.width)
                                        .h(viewport.height)
                                        .occlude(),
                                ),
                        )
                        .with_priority(mkit::core::overlay::layer::POPOVER - 1),
                    )
                    .child(menu.clone())
                })
                // The Downloads panel, under its button and under dialogs and menus.
                .when_some(self.downloads.as_ref(), |root, (panel, _)| {
                    let viewport = window.viewport_size();
                    let button = crate::downloads::view(cx)
                        .and_then(|view| view.read(cx).anchor(window.window_handle().window_id()));
                    // Its right edge under the button's, or in the corner while there is none.
                    let right = button.map_or(viewport.width - px(8.), |b| b.right());
                    let top = button.map_or(px(48.), |b| b.bottom());
                    root.child(
                        gpui::deferred(
                            gpui::anchored()
                                .position_mode(gpui::AnchoredPositionMode::Window)
                                .anchor(gpui::Anchor::TopRight)
                                .position(gpui::point(right, top + px(8.)))
                                .snap_to_window_with_margin(px(8.))
                                .child(panel.clone()),
                        )
                        .with_priority(2),
                    )
                })
                // The first-run card (UI-40), in the corner above the status bar, under
                // dialogs and menus.
                .when_some(self.welcome.as_ref(), |root, (card, _)| {
                    let viewport = window.viewport_size();
                    root.child(
                        gpui::deferred(
                            gpui::anchored()
                                .position_mode(gpui::AnchoredPositionMode::Window)
                                .position(gpui::point(
                                    viewport.width - crate::scale::px(380.),
                                    viewport.height - crate::scale::px(360.),
                                ))
                                .child(card.clone()),
                        )
                        .with_priority(1),
                    )
                })
                .when_some(properties, |root, dialog| {
                    root.child(crate::shell::properties::overlay(dialog))
                })
                .when_some(archive, |root, dialog| {
                    root.child(crate::shell::properties::overlay(dialog))
                })
                .when_some(format, |root, dialog| {
                    root.child(crate::shell::properties::overlay(dialog))
                })
                .when_some(photo_import, |root, dialog| {
                    root.child(crate::shell::properties::overlay(dialog))
                })
                .when_some(convert, |root, dialog| {
                    root.child(crate::shell::properties::overlay(dialog))
                })
                .children(
                    (extract.into_iter().enumerate())
                        .map(|(step, dialog)| crate::shell::properties::overlay_at(dialog, step)),
                )
                .when_some(network, |root, dialog| {
                    root.child(crate::shell::properties::overlay(dialog))
                })
                .when_some(self.settings.as_ref(), |root, (dialog, _)| {
                    root.child(crate::shell::properties::overlay(dialog.clone()))
                })
                .when_some(self.info.as_ref(), |root, (dialog, _)| {
                    root.child(crate::shell::properties::overlay(dialog.clone()))
                })
                .when_some(self.palette.as_ref(), |root, (dialog, _, _)| {
                    root.child(crate::shell::properties::overlay(dialog.clone()))
                })
                .when_some(self.closing.as_ref(), |root, (dialog, _)| {
                    root.child(crate::shell::properties::overlay(dialog.clone()))
                })
                .when_some(doctor, |root, dialog| {
                    root.child(crate::shell::properties::overlay(dialog))
                })
                .when_some(dialog, |root, dialog| {
                    root.child(
                        div().absolute().inset_0().child(
                            gpui::deferred(div().size_full().child(dialog))
                                .with_priority(mkit::core::overlay::layer::MODAL),
                        ),
                    )
                })
                .into_any_element(),
            crate::theme::frame(p.border),
            window,
            cx,
        )
    }
}

/// What a button of such a dialog does.
type InfoButton = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);

/// The body of an About or Keyboard shortcuts dialog, rebuilt each frame so it follows the
/// theme.
struct InfoBody(fn(&App) -> gpui::AnyElement);

impl gpui::Render for InfoBody {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        (self.0)(cx)
    }
}

/// UI-16: where the other pane goes when one in step moves `from` → `to`, the other having
/// been at `other`: up as many levels, then down the same names. `None` above its root.
fn in_step_target(from: &Path, to: &Path, other: &Path) -> Option<PathBuf> {
    let common = (from.components())
        .zip(to.components())
        .take_while(|(a, b)| a == b)
        .count();
    let ups = from.components().count() - common;
    let mut target = other.ancestors().nth(ups)?.to_path_buf();
    target.extend(to.components().skip(common));
    Some(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panes_in_step_go_to_the_same_relative_place() {
        let go = |from: &str, to: &str, other: &str| {
            in_step_target(Path::new(from), Path::new(to), Path::new(other))
        };
        let p = |s: &str| Some(PathBuf::from(s));
        assert_eq!(go("/a/b", "/a/b/c", "/x/y"), p("/x/y/c"));
        assert_eq!(go("/a/b", "/a", "/x/y"), p("/x"));
        assert_eq!(go("/a/b", "/a/d/e", "/x/y"), p("/x/d/e"));
        assert_eq!(go("/a/b", "/", "/x/y"), p("/"));
        assert_eq!(
            go("/a/b/c", "/", "/x"),
            None,
            "the other pane is nearer the root"
        );
        assert_eq!(go("/a", "/a", "/x"), p("/x"));
    }

    /// F4 (plan §6.11): the terminal opens in the folder shown, takes the keys while it has the
    /// focus, goes along, and keeps its shell while hidden.
    #[cfg(unix)]
    #[gpui::test]
    fn the_terminal_goes_along_and_takes_the_keys(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let (a, b) = (dir.join("a"), dir.join("b's"));
        for folder in [&a, &b] {
            std::fs::create_dir(folder).unwrap();
        }
        cx.update(|cx| {
            crate::settings::install(Default::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
            cx.bind_keys(key_bindings());
        });
        let mut state = WindowState::single(a.clone());
        state.tabs.push(TabState::single(b.clone()));
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(state, Vec::new(), window, cx));
        cx.run_until_parked();
        workspace.update_in(cx, |w, window, cx| w.focus_pane(window, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("f4");
        let panel = workspace.read_with(cx, |w, _| w.terminal.as_ref().unwrap().0.clone());
        let until = |what: &str,
                     cx: &mut gpui::VisualTestContext,
                     done: &dyn Fn(&TerminalPanel) -> bool| {
            let end = Instant::now() + Duration::from_secs(20);
            loop {
                cx.run_until_parked();
                if panel.read_with(cx, |panel, _| done(panel)) {
                    return;
                }
                assert!(
                    Instant::now() < end,
                    "waited for {what}: {}",
                    panel.read_with(cx, |panel, _| panel.shown())
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        until("the shell", cx, &|t| t.shell().is_idle());
        until("its folder", cx, &|t| t.shell().folder() == Some(a.clone()));

        // Typed text, and Ctrl+W to the shell rather than to the tabs.
        cx.simulate_input("echo $((40+2)) wrong");
        cx.simulate_keystrokes("ctrl-w enter");
        until("the answer", cx, &|t| {
            t.shown().lines().any(|line| line.trim_end() == "42")
        });
        workspace.update_in(cx, |w, window, cx| {
            assert_eq!(w.tabs.len(), 2);
            w.activate(1, true, window, cx);
        });
        until("the other folder", cx, &|t| {
            t.shell().folder() == Some(b.clone())
        });

        // Its upper edge drags.
        let (height, edge) = panel.read_with(cx, |panel, _| panel.edge());
        let none = gpui::Modifiers::default();
        cx.simulate_mouse_down(edge, MouseButton::Left, none);
        for up in [10., 60.] {
            let to = edge - gpui::point(px(0.), px(up));
            cx.simulate_mouse_move(to, MouseButton::Left, none);
        }
        cx.simulate_mouse_up(edge - gpui::point(px(0.), px(60.)), MouseButton::Left, none);
        cx.run_until_parked();
        let taller = panel.read_with(cx, |panel, _| panel.edge().0);
        assert!((taller - height - 60.).abs() < 4., "{height} to {taller}");

        // Hidden, it stays; closing the window with something running asks.
        workspace.update_in(cx, |w, window, cx| w.toggle_terminal(window, cx));
        cx.run_until_parked();
        workspace.read_with(cx, |w, _| {
            assert!(!w.terminal_shown && w.terminal.is_some())
        });
        cx.simulate_keystrokes("f4");
        cx.run_until_parked();
        // It says when it runs: before that, Ctrl+C may reach only the shell's copy of itself.
        cx.simulate_input("sh -c 'echo $((40+3)); exec sleep 60'");
        cx.simulate_keystrokes("enter");
        until("the program", cx, &|t| {
            t.is_busy() && t.shown().lines().any(|line| line.trim_end() == "43")
        });
        workspace.update_in(cx, |w, window, cx| assert!(!w.may_close(window, cx)));
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer("Cancel");
        cx.simulate_keystrokes("ctrl-c");
        until("its end", cx, &|t| t.shell().is_idle());
        cx.simulate_input("exit");
        cx.simulate_keystrokes("enter");
        let end = Instant::now() + Duration::from_secs(20);
        while workspace.read_with(cx, |w, _| w.terminal.is_some()) {
            assert!(Instant::now() < end, "waited for the panel to close");
            std::thread::sleep(Duration::from_millis(20));
            cx.run_until_parked();
        }
    }

    /// UI-13 and UI-14: pinned tabs stay first through pinning, dragging and reopening, and
    /// the bulk closes leave them open.
    #[gpui::test]
    fn pinned_tabs_stay_first_and_survive_bulk_closes(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let names = ["a", "b", "c", "d"];
        for name in names {
            std::fs::create_dir(dir.path().join(name)).unwrap();
        }
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
        });
        let mut state = WindowState::single(dir.path().join("a"));
        for name in &names[1..] {
            state.tabs.push(TabState::single(dir.path().join(name)));
        }
        let (workspace, visual) =
            cx.add_window_view(|window, cx| Workspace::new(state, Vec::new(), window, cx));
        visual.run_until_parked();
        workspace.update_in(visual, |w, window, cx| {
            let order = |w: &Workspace, cx: &App| -> Vec<(PathBuf, bool)> {
                (w.tabs.iter())
                    .map(|tab| (tab.left.path(cx), tab.pinned))
                    .collect()
            };
            let at = |name: &str| dir.path().join(name);
            // Pinning c moves it first; pinning d puts it after c.
            w.set_pinned(2, true, window, cx);
            w.set_pinned(3, true, window, cx);
            assert_eq!(
                order(w, cx),
                [
                    (at("c"), true),
                    (at("d"), true),
                    (at("a"), false),
                    (at("b"), false)
                ]
            );
            // A pinned tab can't be dragged among the others, nor the others among them.
            w.move_tab(0, 3, window, cx);
            assert_eq!(order(w, cx)[1], (at("c"), true));
            w.move_tab(3, 0, window, cx);
            assert_eq!(order(w, cx)[2], (at("b"), false));
            // Close other tabs from b keeps the pinned ones.
            w.close_tabs_but(2, false, window, cx);
            assert_eq!(
                order(w, cx),
                [(at("d"), true), (at("c"), true), (at("b"), false)]
            );
            // Reopened, a goes back after the pinned tabs.
            w.reopen_closed_tab(window, cx);
            assert_eq!(
                order(w, cx),
                [
                    (at("d"), true),
                    (at("c"), true),
                    (at("b"), false),
                    (at("a"), false)
                ]
            );
            // To the right of b: a closes.
            w.close_tabs_but(2, true, window, cx);
            assert_eq!(order(w, cx).len(), 3);
            assert_eq!(w.closable_besides(0), (1, 1));
            // Unpinning d moves it to the first unpinned place, after c.
            w.set_pinned(0, false, window, cx);
            assert_eq!(
                order(w, cx),
                [(at("c"), true), (at("d"), false), (at("b"), false)]
            );
            // Saved, pinned goes with the tab.
            assert!(w.tabs[0].save(cx).pinned);
            assert!(!w.tabs[1].save(cx).pinned);
        });
    }
}
