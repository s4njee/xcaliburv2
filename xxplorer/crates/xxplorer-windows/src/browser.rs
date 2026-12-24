//! Native Windows preview browser without dependencies on the Linux shell.

mod activation;
mod appearance;
mod bin;
mod delete;
mod input;
mod keymap;
mod open;
mod rename;
mod terminal;
mod trash;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use gpui::{
    App, AppContext, Context, FocusHandle, Focusable, MouseButton, MouseDownEvent,
    NavigationDirection, Pixels, Point, Role, ScrollStrategy, Subscription, Task,
    UniformListScrollHandle, Window, actions, div, point, prelude::*, px, uniform_list,
};
use mkit::{
    button::{self, Button, Size, Variant},
    context_menu::{self, ContextMenu, ItemSelected, MenuItem, OpenChanged},
    core::theme::Theme,
};
use xx_core::history::{History, PaneView};
use xx_core::windows_listing::{Row, enter_child, parent_folder, read_folder};
use xx_core::windows_path::{display_folder, resolve_folder_argument};
use xx_desktop::mime::MimeDb;
use xx_ops::windows::{
    Dir, PinnedDir,
    templates::{TemplateCatalog, TemplateOrigin, discover_templates},
};

use xx_sys::windows_instance::{Instance, Launch, Locations, Service};

const KEY_CONTEXT: &str = "WindowsBrowser";
actions!(
    windows_browser,
    [
        GoUp,
        GoBack,
        GoForward,
        SelectPrevious,
        SelectNext,
        OpenSelected,
        FocusPrevious,
        FocusNext,
        ShowNewMenu,
        SelectAll,
        RenameFiles,
        TrashFiles,
        UndoFileOperation,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        Reload,
        NewWindow
    ]
);

#[derive(Clone)]
enum Location {
    Argument(PathBuf),
    Folder(PathBuf),
    Child(PathBuf),
}

struct LoadedLocation {
    location: Location,
    result: io::Result<Vec<Row>>,
    pin: Option<PinnedDir>,
    remote: Option<Arc<Dir>>,
    pending: Vec<rename::PendingRename>,
}

impl Location {
    fn path(&self) -> Option<&Path> {
        match self {
            Self::Argument(path) | Self::Folder(path) | Self::Child(path) => Some(path),
        }
    }

    fn load(self) -> LoadedLocation {
        let resolved = match &self {
            Self::Argument(path) => resolve_folder_argument(path).map(Self::Folder),
            _ => Ok(self.clone()),
        };
        let location = match resolved {
            Ok(location) => location,
            Err(error) => {
                return LoadedLocation {
                    location: self,
                    result: Err(error),
                    pin: None,
                    remote: None,
                    pending: Vec::new(),
                };
            }
        };
        // The list can still be read on a location without a reliable mutation
        // handle. For writable actions remember the folder we actually had open.
        let directory = location
            .path()
            .and_then(|path| Dir::open_absolute(path).ok());
        let pin = directory
            .as_ref()
            .and_then(|directory| directory.pin().ok());
        let mut result = match &location {
            Self::Folder(path) => read_folder(path),
            Self::Child(path) => enter_child(path),
            Self::Argument(_) => unreachable!("resolved above"),
        };
        let pin = pin.filter(|directory| result.is_ok() && directory.open().is_ok());
        let remote = directory
            .filter(|dir| {
                pin.is_none() && result.is_ok() && dir.is_remote_delete_location().unwrap_or(false)
            })
            .map(Arc::new);
        let pending = match (location.path(), &pin, &mut result) {
            (Some(path), Some(folder), Ok(rows)) => rename::discover_pending(path, folder, rows),
            _ => Vec::new(),
        };
        LoadedLocation {
            location,
            result,
            pin,
            remote,
            pending,
        }
    }
}

enum Listing {
    Loading,
    Folder(Vec<Row>),
    Error(io::Error),
}

struct Browser {
    location: Location,
    listing: Listing,
    selected: Option<usize>,
    selection: BTreeSet<usize>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    history: History,
    restored_view: Option<PaneView>,
    list_zoom: input::ListZoom,
    load_task: Option<Task<()>>,
    menu_task: Option<Task<()>>,
    new_menu: Option<NewMenu>,
    settings: Option<terminal::TerminalSettings>,
    creation_status: Option<String>,
    creating: bool,
    pending_selection: Option<OsString>,
    pending_activation: Vec<OsString>,
    location_report: activation::WindowReport,
    creation_destination: Option<PinnedDir>,
    remote_delete_parent: Option<Arc<Dir>>,
    permanent_delete: Option<delete::Confirmation>,
    run_offer: Option<open::RunOffer>,
    rename_editor: Option<rename::Editor>,
    rename_offer: Option<Task<()>>,
    renaming: bool,
    trashing: bool,
    recycle_undo: Vec<trash::UndoBatch>,
    pending_renames: Vec<rename::PendingRename>,
    bin: Option<gpui::Entity<bin::BinView>>,
    bin_visible: bool,
    integrated_chrome: bool,
}

struct NewMenu {
    menu: gpui::Entity<ContextMenu>,
    local_new: Option<(PinnedDir, TemplateCatalog)>,
    terminal_dir: Option<PathBuf>,
    _subscriptions: [Subscription; 2],
}

impl Browser {
    fn new(
        initial: activation::Destination,
        locations: Locations,
        integrated_chrome: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let activation::Destination { folder, select } = initial;
        let initial = Location::Argument(folder);
        let mut browser = Self {
            location: initial.clone(),
            listing: Listing::Loading,
            selected: None,
            selection: BTreeSet::new(),
            focus: cx.focus_handle().tab_stop(true),
            scroll: UniformListScrollHandle::new(),
            history: History::default(),
            restored_view: None,
            list_zoom: input::ListZoom::default(),
            load_task: None,
            menu_task: None,
            new_menu: None,
            settings: None,
            creation_status: None,
            creating: false,
            pending_selection: None,
            pending_activation: Vec::new(),
            location_report: activation::WindowReport::new(window, locations),
            creation_destination: None,
            remote_delete_parent: None,
            permanent_delete: None,
            run_offer: None,
            rename_editor: None,
            rename_offer: None,
            renaming: false,
            trashing: false,
            recycle_undo: Vec::new(),
            pending_renames: Vec::new(),
            bin: None,
            bin_visible: false,
            integrated_chrome,
        };
        browser.focus.focus(window, cx);
        browser.navigate(initial, cx);
        browser.pending_activation = select;
        browser
    }

    fn navigate(&mut self, location: Location, cx: &mut Context<Self>) {
        if self.location.path() != location.path()
            && let Some(visit) = self.current_visit()
        {
            self.history.leave(visit);
        }
        self.load_location(location, cx);
    }

    fn load_location(&mut self, location: Location, cx: &mut Context<Self>) {
        self.rename_editor = None;
        self.rename_offer = None;
        self.location = location.clone();
        self.new_menu = None;
        self.menu_task = None;
        self.creation_status = None;
        self.pending_selection = None;
        self.pending_activation.clear();
        self.restored_view = None;
        self.creation_destination = None;
        self.remote_delete_parent = None;
        self.drop_permanent_offer(cx);
        self.listing = Listing::Loading;
        self.selected = None;
        self.selection.clear();
        self.scroll = UniformListScrollHandle::new();
        let worker = cx.background_spawn(async move { location.load() });
        // Replacing this task drops the previous foreground continuation, so a slow
        // response cannot replace a newer folder. OS reads are not cancellable here.
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let LoadedLocation {
                location,
                result,
                pin,
                remote,
                pending,
            } = worker.await;
            let _ = this.update(cx, |this, cx| {
                this.location = location;
                this.creation_destination = pin;
                this.remote_delete_parent = remote;
                for job in pending {
                    if !this
                        .pending_renames
                        .iter()
                        .any(|entry| entry.same_job(&job))
                    {
                        this.pending_renames.push(job);
                    }
                }
                if this.creation_status.is_none() && this.pending_rename().is_some() {
                    this.creation_status = Some("A rename was interrupted in this folder".into());
                }
                this.listing = match result {
                    Ok(rows) => Listing::Folder(rows),
                    Err(error) => Listing::Error(error),
                };
                if let Some(name) = this.pending_selection.take()
                    && let Some(index) = this.rows().iter().position(|entry| entry.name == name)
                {
                    this.select_one(index);
                    this.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
                }
                this.apply_activation_selection();
                this.restore_history_selection();
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn parent(&self) -> Option<&Path> {
        match &self.location {
            Location::Folder(path) | Location::Child(path) => parent_folder(path),
            Location::Argument(_) => None,
        }
    }

    fn go_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_name() || self.mutation_busy() {
            return;
        }
        if let Some(parent) = self.parent() {
            let location = Location::Folder(parent.to_path_buf());
            self.focus.focus(window, cx);
            self.navigate(location, cx);
        }
    }

    fn rows(&self) -> &[Row] {
        match &self.listing {
            Listing::Folder(rows) => rows,
            _ => &[],
        }
    }

    fn select_one(&mut self, index: usize) {
        self.selected = Some(index);
        self.selection.clear();
        self.selection.insert(index);
    }

    fn mutation_busy(&self) -> bool {
        self.creating || self.renaming || self.trashing || self.permanent_delete.is_some()
    }

    fn editing_name(&self) -> bool {
        self.rename_editor.is_some() || self.rename_offer.is_some()
    }

    fn move_selection(&mut self, next: bool, cx: &mut Context<Self>) {
        if self.editing_name() {
            return;
        }
        let Some(last) = self.rows().len().checked_sub(1) else {
            return;
        };
        let index = match (self.selected, next) {
            (Some(index), true) => (index + 1).min(last),
            (Some(index), false) => index.saturating_sub(1),
            (None, true) => 0,
            (None, false) => last,
        };
        self.select_one(index);
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing_name() || self.run_offer.is_some() {
            return;
        }
        let Some(row) = self.selected.and_then(|index| self.rows().get(index)) else {
            return;
        };
        let path = row.path.clone();
        if row.can_enter() {
            self.navigate(Location::Child(path), cx);
        } else if !row.is_directory {
            self.open_file(path, window, cx);
        }
    }

    fn request_new_menu(
        &mut self,
        position: Point<Pixels>,
        clicked: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mutation_busy()
            || self.editing_name()
            || self.settings.is_some()
            || !matches!(self.listing, Listing::Folder(_))
        {
            return;
        }
        let terminal_dir = clicked
            .and_then(|ix| self.rows().get(ix))
            .filter(|row| row.can_enter())
            .map(|row| row.path.clone())
            .or_else(|| self.location.path().map(Path::to_path_buf));
        let Some(destination) = self.creation_destination.clone() else {
            self.show_new_menu(None, terminal_dir, position, window, cx);
            return;
        };
        self.new_menu = None;
        let work = cx.background_spawn(async move { discover_templates() });
        self.menu_task = Some(cx.spawn_in(window, async move |this, cx| {
            let catalog = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.show_new_menu(
                    Some((destination, catalog)),
                    terminal_dir,
                    position,
                    window,
                    cx,
                );
            });
        }));
        cx.notify();
    }

    fn show_new_menu(
        &mut self,
        local_new: Option<(PinnedDir, TemplateCatalog)>,
        terminal_dir: Option<PathBuf>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut items = local_new
            .as_ref()
            .map(|(_, catalog)| template_menu(catalog))
            .unwrap_or_default();
        if local_new.is_some() && !self.selection.is_empty() {
            items.push(MenuItem::new(
                "rename-row",
                if self.selection.len() == 1 {
                    "Rename"
                } else {
                    "Rename items"
                },
            ));
        }
        if !self.selection.is_empty()
            && (local_new.is_some() || self.remote_delete_parent.is_some())
        {
            items.push(MenuItem::new(
                "recycle-row",
                if local_new.is_some() {
                    "Move to Recycle Bin"
                } else {
                    "Delete…"
                },
            ));
        }
        if !items.is_empty() {
            items.push(MenuItem::separator());
        }
        if terminal_dir.is_some() {
            items.push(MenuItem::new("open-terminal", "Open Terminal Here"));
        }
        items.push(MenuItem::new("terminal-settings", "Settings…"));
        let menu = cx.new(|_| {
            ContextMenu::controlled(items, true)
                .anchor_at(position)
                .return_focus_to(&self.focus)
        });
        let chosen = cx.subscribe_in(
            &menu,
            window,
            |this, _, event: &ItemSelected, window, cx| {
                this.create_from_menu(&event.0, window, cx);
            },
        );
        let closed = cx.subscribe_in(&menu, window, |this, _, event: &OpenChanged, window, cx| {
            if !event.0 {
                this.new_menu = None;
                window.focus(&this.focus, cx);
                cx.notify();
            }
        });
        let for_focus = menu.clone();
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let handle = for_focus.focus_handle(cx);
                window.focus(&handle, cx);
            });
        });
        self.new_menu = Some(NewMenu {
            menu,
            local_new,
            terminal_dir,
            _subscriptions: [chosen, closed],
        });
        cx.notify();
    }

    fn create_from_menu(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if id == "open-terminal" {
            if let Some(dir) = self
                .new_menu
                .as_ref()
                .and_then(|menu| menu.terminal_dir.clone())
            {
                self.open_terminal(dir, window, cx);
            }
            return;
        }
        if id == "terminal-settings" {
            self.open_terminal_settings(window, cx);
            return;
        }
        if id == "recycle-row" {
            self.new_menu = None;
            self.move_to_recycle_bin(window, cx);
            return;
        }
        if id == "rename-row" {
            self.new_menu = None;
            self.start_rename(window, cx);
            return;
        }
        let Some(index) = id
            .strip_prefix("template-")
            .and_then(|value| value.parse::<usize>().ok())
        else {
            return;
        };
        let Some(menu) = self.new_menu.take() else {
            return;
        };
        let Some((destination, catalog)) = menu.local_new else {
            return;
        };
        let Some(template) = catalog.entries.into_iter().nth(index) else {
            return;
        };
        if template.requires_explorer() {
            return;
        }
        let start = self.location.path().map(Path::to_path_buf);
        self.creating = true;
        self.creation_status = Some("Creating file…".into());
        window.focus(&self.focus, cx);
        let work =
            cx.background_spawn(async move { destination.open()?.create_from_template(&template) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.creating = false;
                match result {
                    Ok(created) => {
                        let details = created.metadata_error.is_some()
                            || created.cleanup_error.is_some()
                            || !created.metadata_differences.is_empty();
                        let status = if details {
                            format!(
                                "Created {} with metadata or cleanup differences",
                                created.name.to_string_lossy()
                            )
                        } else {
                            format!("Created {}", created.name.to_string_lossy())
                        };
                        if this.location.path() == start.as_deref() {
                            this.navigate(this.location.clone(), cx);
                            this.pending_selection = Some(created.name);
                            this.creation_status = Some(status);
                        }
                    }
                    Err(error) if this.location.path() == start.as_deref() => {
                        this.creation_status = Some(format!("Could not create file: {error}"));
                    }
                    Err(_) => (),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn render_row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let row = &self.rows()[index];
        let theme = *cx.global::<Theme>();
        let selected = self.selection.contains(&index);
        let palette = appearance::RowColors::new(&theme, selected);
        let name = row.name.to_string_lossy().into_owned();
        let kind = if row.is_link_or_reparse_point {
            "Link or reparse point".into()
        } else {
            kind_of(row)
        };
        let editing = self.inline_editor(index, cx);
        let list_height = theme.controls.small * self.list_zoom.factor();
        let row_height = if matches!(self.rename_editor, Some(rename::Editor::Inline(..))) {
            theme.controls.medium.max(list_height)
        } else {
            list_height
        };
        div()
            .id(index)
            .role(Role::ListBoxOption)
            .aria_label(format!("{name}, {kind}"))
            .aria_selected(selected)
            .bg(palette.surface)
            .text_color(palette.text)
            .border_l_2()
            .border_color(palette.marker)
            .when(self.selected == Some(index), |row| {
                row.aria_active_descendant()
            })
            .w_full()
            .h(px(row_height))
            .rounded(px(theme.radii.small))
            .px(px(theme.spacing.medium))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(theme.spacing.medium))
            .hover(move |style| style.bg(palette.hover).border_color(palette.hover_marker))
            .child(
                editing
                    .unwrap_or_else(|| div().min_w_0().truncate().child(name).into_any_element()),
            )
            .child(div().flex_none().text_color(palette.muted).child(kind))
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    if this.editing_name() || this.rows().get(index).is_none() {
                        return;
                    }
                    this.focus.focus(window, cx);
                    let modifiers = event.modifiers();
                    if modifiers.shift {
                        let anchor = *this.selected.get_or_insert(index);
                        this.selection = (anchor.min(index)..=anchor.max(index)).collect();
                    } else if modifiers.control {
                        if !this.selection.remove(&index) {
                            this.selection.insert(index);
                            this.selected = Some(index);
                        } else if this.selected == Some(index) {
                            this.selected = this.selection.first().copied();
                        }
                    } else {
                        this.select_one(index);
                        if event.click_count() == 2 {
                            this.open_selected(window, cx);
                        }
                    }
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if !this.editing_name()
                        && this.rows().get(index).is_some()
                        && !this.selection.contains(&index)
                    {
                        this.select_one(index);
                        cx.notify();
                    }
                    this.request_new_menu(event.position, Some(index), window, cx);
                }),
            )
    }
}

impl Render for Browser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.restore_history_scroll();
        self.publish_activation_location();
        let theme = *cx.global::<Theme>();
        let c = theme.colors;
        if self.bin_visible
            && let Some(bin) = &self.bin
        {
            let integrated = self.integrated_chrome;
            return div()
                .size_full()
                .flex()
                .flex_col()
                .bg(c.background)
                .text_color(c.text)
                .text_size(px(theme.typography.body))
                .children(integrated.then(|| {
                    crate::shell_chrome::header_bar(c.surface.into(), c.border.into())
                        .child(crate::shell_chrome::drag_caption(
                            "Recycle Bin".into(),
                            true,
                        ))
                        .child(crate::shell_chrome::caption_buttons(
                            window.is_maximized(),
                            &theme,
                        ))
                }))
                .child(div().flex_1().min_h_0().child(bin.clone()))
                .into_any_element();
        }
        let pad = px(theme.spacing.medium);
        let path = self
            .location
            .path()
            .map_or_else(|| "Home".into(), display_folder);
        let view = cx.entity().downgrade();
        let up = Button::new("Up")
            .id(1)
            .size(Size::Small)
            .variant(Variant::Ghost)
            .disabled(self.parent().is_none() || self.editing_name() || self.mutation_busy())
            .on_activate(move |window, cx| {
                let _ = view.update(cx, |this, cx| this.go_up(window, cx));
            });
        let open_bin = cx.weak_entity();
        let recycle = Button::new("Recycle Bin")
            .id(4)
            .size(Size::Small)
            .variant(Variant::Ghost)
            .disabled(self.mutation_busy() || self.editing_name())
            .on_activate(move |window, cx| {
                let _ = open_bin.update(cx, |this, cx| this.open_recycle_view(window, cx));
            });
        let content = match &self.listing {
            Listing::Loading => div().p(pad).child("Reading folder…").into_any_element(),
            Listing::Error(error) => {
                let view = cx.entity().downgrade();
                div()
                    .p(pad)
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(pad)
                    .child(
                        div()
                            .text_color(if appearance::is_contrast(&theme) {
                                c.text
                            } else {
                                c.danger
                            })
                            .child(format!("Could not read this folder: {error}")),
                    )
                    .child(Button::new("Retry").id(2).size(Size::Small).on_activate(
                        move |window, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.focus.focus(window, cx);
                                this.navigate(this.location.clone(), cx);
                            });
                        },
                    ))
                    .into_any_element()
            }
            Listing::Folder(rows) if rows.is_empty() => div()
                .p(pad)
                .text_color(c.text_muted)
                .child("This folder is empty")
                .into_any_element(),
            Listing::Folder(rows) => div()
                .flex()
                .flex_col()
                .min_h_0()
                .flex_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .h(px(theme.controls.small * self.list_zoom.factor()))
                        .text_size(px(theme.typography.body * self.list_zoom.factor()))
                        .px(pad)
                        .border_b_1()
                        .border_color(c.border)
                        .text_color(c.text_muted)
                        .child("Name")
                        .child("Kind"),
                )
                .child(
                    div()
                        .id("windows-folder-contents")
                        .role(Role::ListBox)
                        .aria_label("Folder contents")
                        .text_size(px(theme.typography.body * self.list_zoom.factor()))
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .on_pinch(cx.listener(|this, event: &gpui::PinchEvent, _, cx| {
                            if !this.editing_name() {
                                cx.stop_propagation();
                                if this.list_zoom.pinch(event.phase, event.delta) {
                                    cx.notify();
                                }
                            }
                        }))
                        .child(
                            uniform_list(
                                "windows-folder-list",
                                rows.len(),
                                cx.processor(|this, range: Range<usize>, _, cx| {
                                    range.map(|index| this.render_row(index, cx)).collect()
                                }),
                            )
                            .track_scroll(&self.scroll)
                            .flex_1()
                            .min_h_0(),
                        ),
                )
                .into_any_element(),
        };
        let status = match &self.listing {
            Listing::Loading => "Reading folder…".into(),
            Listing::Error(_) => "Folder unavailable".into(),
            Listing::Folder(rows) if rows.len() == 1 => "1 item".into(),
            Listing::Folder(rows) => format!("{} items", rows.len()),
        };
        let retry_rename = self.rename_retry_button(cx);
        let batch_rename = self.batch_editor();
        let message = self
            .creation_status
            .clone()
            .unwrap_or_else(|| "Windows preview".into());

        div()
            .id("windows-browser")
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &GoUp, window, cx| this.go_up(window, cx)))
            .on_action(cx.listener(|this, _: &GoBack, window, cx| {
                this.go_history(NavigationDirection::Back, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoForward, window, cx| {
                this.go_history(NavigationDirection::Forward, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.go_history(NavigationDirection::Back, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.go_history(NavigationDirection::Forward, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom_list(1.1, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom_list(1. / 1.1, cx)))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.reset_list_zoom(cx)))
            .on_action(cx.listener(|this, _: &Reload, _, cx| this.reload_visit(cx)))
            .on_action(cx.listener(|this, _: &NewWindow, _, cx| this.open_duplicate_window(cx)))
            .on_action(
                cx.listener(|this, _: &SelectPrevious, _, cx| this.move_selection(false, cx)),
            )
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_selection(true, cx)))
            .on_action(
                cx.listener(|this, _: &OpenSelected, window, cx| this.open_selected(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ShowNewMenu, window, cx| {
                let control_height = cx.global::<Theme>().controls.small;
                this.request_new_menu(
                    point(px(24.), px(control_height + 36.)),
                    this.selected,
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                if !this.editing_name() && !this.rows().is_empty() {
                    this.selected = this.selected.or(Some(0));
                    this.selection = (0..this.rows().len()).collect();
                    cx.notify();
                }
            }))
            .on_action(
                cx.listener(|this, _: &RenameFiles, window, cx| this.start_rename(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &TrashFiles, window, cx| {
                    this.move_to_recycle_bin(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &UndoFileOperation, window, cx| {
                    this.undo_recycle(window, cx)
                }),
            )
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .size_full()
            .flex()
            .flex_col()
            .bg(c.background)
            .text_color(c.text)
            .text_size(px(theme.typography.body))
            .child(
                crate::shell_chrome::header_bar(c.surface.into(), c.border.into())
                    .child(div().flex_none().child(up))
                    .child(crate::shell_chrome::drag_caption(
                        path,
                        self.integrated_chrome,
                    ))
                    .child(div().flex_none().child(recycle))
                    .children(self.integrated_chrome.then(|| {
                        crate::shell_chrome::caption_buttons(window.is_maximized(), &theme)
                    })),
            )
            .child(
                div()
                    .id("windows-content")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(content)
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            this.request_new_menu(event.position, None, window, cx);
                        }),
                    ),
            )
            .child(
                div()
                    .id("windows-status")
                    .role(Role::Status)
                    .flex()
                    .justify_between()
                    .gap(pad)
                    .px(pad)
                    .py(px(theme.spacing.xsmall))
                    .bg(c.surface)
                    .border_t_1()
                    .border_color(c.border)
                    .text_size(px(theme.typography.caption))
                    .text_color(c.text_muted)
                    .child(div().flex_none().child(status))
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .items_center()
                            .gap(pad)
                            .child(div().min_w_0().truncate().child(message))
                            .children(retry_rename),
                    ),
            )
            .children(self.new_menu.as_ref().map(|entry| entry.menu.clone()))
            .children(
                self.settings
                    .as_ref()
                    .map(|settings| settings.dialog.clone()),
            )
            .children(batch_rename)
            .children(
                self.permanent_delete
                    .as_ref()
                    .map(|prompt| prompt.dialog.clone()),
            )
            .children(self.run_offer.as_ref().map(|offer| offer.dialog.clone()))
            .into_any_element()
    }
}

/// What the item is, by its name alone: nothing is read.
fn kind_of(row: &Row) -> String {
    static TYPES: LazyLock<MimeDb> = LazyLock::new(MimeDb::load);
    let mime = TYPES.guess(&row.path, row.is_directory);
    TYPES.describe(&mime, &row.name.to_string_lossy())
}

fn template_menu(catalog: &TemplateCatalog) -> Vec<MenuItem> {
    fn group(items: Vec<MenuItem>, key: &str) -> Vec<MenuItem> {
        const PAGE: usize = 16;
        if items.len() <= PAGE {
            return items;
        }
        let mut pages = Vec::with_capacity(items.len().div_ceil(PAGE));
        let mut items = items.into_iter();
        let mut start = 1;
        loop {
            let page: Vec<_> = items.by_ref().take(PAGE).collect();
            if page.is_empty() {
                break;
            }
            pages.push(
                MenuItem::new(
                    format!("{key}-{start}"),
                    format!("{}–{}", start, start + page.len() - 1),
                )
                .submenu(page),
            );
            start += PAGE;
        }
        group(pages, &format!("{key}-group"))
    }

    let mut windows = Vec::new();
    let mut personal = Vec::new();
    for (index, template) in catalog.entries.iter().enumerate() {
        let disabled = template.requires_explorer();
        let label = if disabled {
            format!("{} — use Explorer", template.label())
        } else {
            template.label().to_owned()
        };
        let item = MenuItem::new(format!("template-{index}"), label).disabled(disabled);
        match template.origin() {
            TemplateOrigin::Windows | TemplateOrigin::BuiltIn => windows.push(item),
            TemplateOrigin::TemplatesFolder => personal.push(item),
        }
    }
    let mut items = group(windows, "windows-templates");
    if !personal.is_empty() {
        items.push(
            MenuItem::new("personal-templates", "Templates folder")
                .submenu(group(personal, "personal-page")),
        );
    }
    if items.is_empty() {
        items.push(MenuItem::new("no-templates", "No Windows templates found").disabled(true));
    } else if catalog.incomplete {
        items.push(
            MenuItem::new("unavailable-templates", "Some templates are unavailable").disabled(true),
        );
    }
    vec![MenuItem::new("new-menu", "New").submenu(items)]
}

pub fn run() -> io::Result<()> {
    let instance = if let Some(key) = std::env::var_os("XXPLORER_WINDOWS_TEST_PIPE") {
        let key: u64 = key.to_string_lossy().parse().map_err(io::Error::other)?;
        Instance::isolated(Service::Browser, key)?
    } else {
        Instance::current(Service::Browser)?
    };
    let Some(initial) = activation::arguments()? else {
        for location in instance.locations()? {
            let count = if location.loading {
                "loading".into()
            } else {
                location.items.to_string()
            };
            print!("{}\t{count}", location.folder.display());
            for selected in location.selected {
                print!("\t{}", selected.display());
            }
            println!();
        }
        return Ok(());
    };
    let Launch::Primary(primary) = instance.launch(&initial)? else {
        return Ok(());
    };
    let locations = primary.locations();
    let requests = primary.requests();
    gpui_platform::application().run(move |cx: &mut App| {
        appearance::install(cx);
        terminal::init(cx);
        cx.bind_keys(button::default_key_bindings());
        cx.bind_keys(context_menu::default_key_bindings());
        rename::bind_keys(cx);
        bin::bind_keys(cx);
        keymap::init(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        activation::open(initial, &locations, cx);
        if cx.windows().is_empty() {
            cx.quit();
            return;
        }
        cx.spawn(async move |cx| {
            while let Ok(request) = requests.recv().await {
                cx.update(|cx| activation::open(request, &locations, cx));
            }
        })
        .detach();
        cx.activate(true);
    });
    drop(primary);
    Ok(())
}
