//! The sidebar: Places, Devices and Network (plan §3.2), with Dolphin's context menus on its
//! entries and section headers (backlog B12): Open in New Tab, Edit…, Hide, Hide Section, Show
//! All Entries and Remove. Every change is written to the `user-places.xbel` Dolphin reads, so
//! hidden and renamed entries match in both apps.

use std::path::{Path, PathBuf};

use crate::scale::px;
use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Pixels, Point, Role, Stateful, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder,
};
use mkit::context_menu::MenuItem;
use xx_core::folder_tree::SidebarMode;
use xx_desktop::places::{Group, Place, PlaceTarget, Places};
use xx_sys::mounts::{Volume, VolumeKind};

use super::{DragFiles, PaneEvent, Shell};
use crate::theme::Palette;
use crate::widgets::{icon_button, place_icon, section_label, sidebar_row, tip};

/// How dim a hidden entry is while Show All Entries lists it.
const HIDDEN_OPACITY: f32 = 0.45;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Section {
    Places,
    Devices,
    Network,
}

impl Section {
    fn label(self) -> &'static str {
        match self {
            Section::Places => "Places",
            Section::Devices => "Devices",
            Section::Network => "Network",
        }
    }

    /// Dolphin's groups shown in this section; hiding the section hides them all.
    fn groups(self) -> &'static [Group] {
        match self {
            Section::Places => &[Group::Places],
            Section::Devices => &[Group::Devices, Group::RemovableDevices],
            Section::Network => &[Group::Remote],
        }
    }

    pub(super) fn hidden(self, places: &Places) -> bool {
        self.groups()
            .iter()
            .all(|group| places.hidden_groups.contains(group))
    }

    fn of_place(place: &Place) -> Section {
        match Group::of(&place.target) {
            Group::Remote => Section::Network,
            _ => Section::Places,
        }
    }

    pub(super) fn of_volume(volume: &Volume) -> Section {
        match volume.kind {
            VolumeKind::Network => Section::Network,
            VolumeKind::Root | VolumeKind::Local => Section::Devices,
        }
    }
}

/// What a sidebar context menu was opened on.
#[derive(Clone)]
pub(super) enum SidebarItem {
    Place(Place),
    Volume(Volume),
    Section(Section),
    /// A saved search (M7).
    Search(xx_core::searches::SavedSearch),
    /// A tag (M7).
    Tag(String),
    /// A folder in the Folders tree (F7).
    Folder(PathBuf),
    /// The sidebar's empty space.
    Background,
}

/// Whether an entry is hidden in the file, and whether the sidebar lists it right now.
pub(super) struct Visibility {
    pub hidden: bool,
    pub shown: bool,
}

impl Visibility {
    fn new(hidden: bool, show_all: bool) -> Self {
        Self {
            hidden,
            shown: show_all || !hidden,
        }
    }

    /// Dim the row while Show All lists it although it is hidden.
    pub(super) fn style<E: Styled>(&self, row: E) -> E {
        if self.hidden {
            row.opacity(HIDDEN_OPACITY)
        } else {
            row
        }
    }
}

pub(super) fn place_visibility(place: &Place, places: &Places, show_all: bool) -> Visibility {
    let section = Section::of_place(place);
    let hidden = place.hidden
        || places.hidden_groups.contains(&Group::of(&place.target))
        || section.hidden(places);
    Visibility::new(hidden, show_all)
}

pub(super) fn volume_visibility(volume: &Volume, places: &Places, show_all: bool) -> Visibility {
    let section = Section::of_volume(volume);
    let group = match volume.kind {
        VolumeKind::Network => Group::Remote,
        _ if volume.removable => Group::RemovableDevices,
        _ => Group::Devices,
    };
    let hidden = volume
        .block
        .as_ref()
        .is_some_and(|udi| places.hidden_devices.contains(udi))
        || places.hidden_groups.contains(&group)
        || section.hidden(places);
    Visibility::new(hidden, show_all)
}

/// Menu groups with separators between the ones that aren't empty.
fn group_items<const N: usize>(groups: [Vec<MenuItem>; N]) -> Vec<MenuItem> {
    let mut items = Vec::new();
    for group in groups {
        if group.is_empty() {
            continue;
        }
        if !items.is_empty() {
            items.push(MenuItem::separator());
        }
        items.extend(group);
    }
    items
}

/// The folder a place opens, if it is one xxplorer can browse.
fn place_path(place: &Place) -> Option<PathBuf> {
    match &place.target {
        PlaceTarget::Path(path) => Some(path.clone()),
        PlaceTarget::Trash => Some(xx_desktop::places::trash_files_dir()),
        _ => None,
    }
}

impl Shell {
    /// The sidebar: Places, or the Folders tree when F7 switched to it.
    pub(crate) fn render_sidebar(
        &mut self,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if crate::sidebar_mode::get(cx) == SidebarMode::Folders {
            return self.render_folder_tree(p, window, cx);
        }
        self.folders_hidden();
        self.render_places(p, cx)
    }

    /// The sidebar's column and its top bar, for either mode.
    pub(super) fn sidebar_frame(&self, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("sidebar")
            .role(Role::Navigation)
            .w(px(220.))
            .flex_none()
            .h_full()
            .bg(p.surface)
            .border_r_1()
            .border_color(p.border)
            .px(px(8.))
            .pb(px(12.))
            .flex()
            .flex_col()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    this.open_sidebar_menu(SidebarItem::Background, e.position, window, cx);
                }),
            )
            .child(self.render_sidebar_top(p, cx))
    }

    fn render_places(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let places = crate::places::get(cx);
        let show_all = crate::places::show_all(cx);
        let mut nav = self
            .sidebar_frame(p, cx)
            .aria_label("Places")
            .overflow_y_scroll()
            .on_drop(cx.listener(|this, drag: &DragFiles, _, cx| {
                this.add_dragged_places(drag.paths(), cx);
            }))
            .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                this.add_dragged_places(paths.0.iter().cloned().collect(), cx);
            }));

        let mut network = Vec::new();
        let mut rows = Vec::new();
        for (i, place) in places.places.iter().enumerate() {
            let seen = place_visibility(place, &places, show_all);
            if !seen.shown {
                continue;
            }
            if Section::of_place(place) == Section::Network {
                network.push((i, place, seen));
            } else {
                rows.push(self.place_row(i, place, &seen, p, cx));
            }
        }
        let places_seen = Visibility::new(Section::Places.hidden(&places), show_all);
        if places_seen.shown {
            // My Computer (2026-12-03): the start page, first in Places.
            let computer = sidebar_row(
                "my-computer",
                "monitor",
                "My Computer",
                self.is_computer(),
                false,
                p,
            )
            .on_click(cx.listener(|this, _, _, cx| this.show_computer(cx)));
            // The Gallery (2026-12-03): every photo and video by date taken.
            let gallery = sidebar_row("gallery", "image", "Gallery", self.is_gallery(), false, p)
                .on_click(cx.listener(|this, _, _, cx| this.show_gallery(cx)));
            nav = nav
                .child(self.section_header(Section::Places, &places_seen, false, p, cx))
                .child(computer)
                .child(gallery)
                .children(rows);
        }

        // Recent (plan §5 "Recents", M7), as Dolphin's group: files and locations desktop apps
        // recorded (recently-used.xbel and KDE's activity database).
        nav = nav.child(section_label("Recent", true, p));
        for (id, icon, label, kind) in [
            (
                "recent-files",
                "clock",
                "Recent Files",
                super::search::Recents::Files,
            ),
            (
                "recent-locations",
                "folder",
                "Recent Locations",
                super::search::Recents::Locations,
            ),
        ] {
            let active = self
                .searching
                .as_ref()
                .is_some_and(|run| run.recent == Some(kind));
            nav = nav.child(
                sidebar_row(id, icon, label, active, false, p)
                    .on_click(cx.listener(move |this, _, _, cx| this.show_recent(kind, cx))),
            );
        }
        // Saved searches (M7, plan §6.8), after Places like Dolphin's "Search For": click
        // reruns one in its folder.
        let searches = crate::searches::list(cx);
        if !searches.is_empty() {
            nav = nav.child(section_label("Searches", true, p));
            for (i, search) in searches.into_iter().enumerate() {
                let active = self
                    .searching
                    .as_ref()
                    .is_some_and(|run| run.text == search.query && self.location == search.folder);
                let menu_item = search.clone();
                nav = nav.child(
                    sidebar_row(
                        ("saved-search", i),
                        "search",
                        search.name.clone(),
                        active,
                        false,
                        p,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_saved_search(&search, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let item = SidebarItem::Search(menu_item.clone());
                            this.open_sidebar_menu(item, e.position, window, cx);
                        }),
                    ),
                );
            }
        }
        // Tags (M7, plan §6.9): a dot in each tag's colour; click shows its files.
        let tags = crate::tags::list(cx);
        if !tags.is_empty() {
            nav = nav.child(section_label("Tags", true, p));
            for (i, (name, slot)) in tags.into_iter().enumerate() {
                let active = self.searching.as_ref().is_some_and(|run| {
                    run.text.eq_ignore_ascii_case(&format!("tag:{name}"))
                        || run.text.eq_ignore_ascii_case(&format!("tag:\"{name}\""))
                });
                let menu_name = name.clone();
                nav = nav.child(
                    div()
                        .id(("tag-row", i))
                        .h(px(28.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(8.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .when(active, |row| row.bg(p.muted))
                        .when(!active, |row| row.hover(|row| row.bg(p.muted.opacity(0.5))))
                        .child(
                            div()
                                .size(px(10.))
                                .ml(px(3.))
                                .mr(px(3.))
                                .rounded_full()
                                .bg(crate::tags::colour(slot)),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                        .on_click(cx.listener(move |this, _, _, cx| this.show_tag(&name, cx)))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                let item = SidebarItem::Tag(menu_name.clone());
                                this.open_sidebar_menu(item, e.position, window, cx);
                            }),
                        ),
                );
            }
        }
        // Devices and Network come from the background volume watcher (mountinfo + udisks2).
        let (devices, mounts) = self.device_rows(&places, show_all, p, cx);
        let devices_seen = Visibility::new(Section::Devices.hidden(&places), show_all);
        if devices_seen.shown {
            nav = nav
                .child(self.section_header(Section::Devices, &devices_seen, true, p, cx))
                .children(devices);
        }
        let network_seen = Visibility::new(Section::Network.hidden(&places), show_all);
        if network_seen.shown {
            nav = nav
                .child(self.section_header(Section::Network, &network_seen, true, p, cx))
                .child(
                    network_seen.style(
                        sidebar_row(
                            "connect-server",
                            "globe",
                            "Connect to Server…",
                            false,
                            false,
                            p,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.prompt_connect(String::new(), window, cx);
                        })),
                    ),
                )
                .children(mounts);
            for (i, place, seen) in network {
                nav = nav.child(self.network_place_row(i, place, &seen, p, cx));
            }
        }
        nav.into_any_element()
    }

    fn render_sidebar_top(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let folders = crate::sidebar_mode::get(cx) == SidebarMode::Folders;
        div()
            .h(px(48.))
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .px(px(4.))
            // Metal light: the toolbar runs across the sidebar too, edge to edge.
            .when(p.unified_toolbar, |d| {
                d.mx(px(-8.))
                    .px(px(12.))
                    .bg(p.toolbar_fill())
                    .border_b_1()
                    .border_color(p.chrome_edge)
                    .mb(px(4.))
            })
            .child(
                div()
                    .pl(px(4.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(if folders { "Folders" } else { "Files" }),
            )
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .child(tip(
                        if folders {
                            "Show Places (F7)"
                        } else {
                            "Show the folder tree (F7)"
                        },
                        icon_button(
                            "sidebar-mode",
                            "folder-tree",
                            28.,
                            if folders { p.text } else { p.text_muted },
                            p,
                        )
                        .aria_label(if folders {
                            "Show Places"
                        } else {
                            "Show folders"
                        })
                        .on_click(cx.listener(|_, _, _, cx| Self::toggle_sidebar_mode(cx))),
                    ))
                    .child(tip(
                        "New tab (Ctrl+T)",
                        icon_button("new-tab", "plus", 28., p.text_muted, p)
                            .aria_label("New tab")
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.emit(PaneEvent::OpenTab {
                                    path: this.location.clone(),
                                    foreground: true,
                                });
                            })),
                    ))
                    .child(tip(
                        "Hide sidebar (F9)",
                        icon_button("hide-sidebar", "sidebar", 28., p.text_muted, p)
                            .aria_label("Hide sidebar")
                            .on_click(|_, window, cx| {
                                window
                                    .dispatch_action(Box::new(crate::workspace::ToggleSidebar), cx);
                            }),
                    )),
            )
    }

    fn section_header(
        &self,
        section: Section,
        seen: &Visibility,
        gap_above: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        seen.style(
            div()
                .id(("section", section as usize))
                .child(section_label(section.label(), gap_above, p))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_sidebar_menu(
                            SidebarItem::Section(section),
                            e.position,
                            window,
                            cx,
                        );
                    }),
                ),
        )
        .into_any_element()
    }

    fn place_row(
        &self,
        i: usize,
        place: &Place,
        seen: &Visibility,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let path = place_path(place);
        let active = path.as_deref() == Some(self.location.as_path()) && !self.covered();
        let middle_path = path.clone();
        let spring_path = path.clone();
        let drop_path = path.clone().filter(|_| place.target != PlaceTarget::Trash);
        let menu_place = place.clone();
        let row = sidebar_row(
            ("place", i),
            place_icon(&place.icon),
            place.title.clone(),
            active,
            path.is_none(),
            p,
        )
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |this, _, _, cx| {
                if this.attached
                    && let Some(path) = &middle_path
                {
                    cx.emit(PaneEvent::MiddleOpen(path.clone()));
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.open_sidebar_menu(
                    SidebarItem::Place(menu_place.clone()),
                    e.position,
                    window,
                    cx,
                );
            }),
        )
        .on_click(cx.listener(move |this, e: &gpui::ClickEvent, _, cx| {
            let Some(t) = path.clone() else {
                return;
            };
            // Ctrl+click opens the place in a new tab, as a middle click does (B21).
            if e.modifiers().control && this.attached {
                cx.emit(PaneEvent::MiddleOpen(t));
            } else {
                this.navigate(t, cx);
            }
        }));
        let row = seen.style(row);
        let row = match spring_path {
            Some(path) => Self::spring_target(row, path, cx),
            None => row,
        };
        match drop_path {
            Some(path) => Self::folder_drop(row, path, cx),
            None if place.target == PlaceTarget::Trash => row
                .on_drop(cx.listener(|this, drag: &DragFiles, window, cx| {
                    cx.stop_propagation();
                    crate::spring::mark_dropped(cx);
                    this.trash_items(drag.paths(), window, cx);
                }))
                .on_drop(
                    cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                        cx.stop_propagation();
                        crate::spring::mark_dropped(cx);
                        if xx_sys::ark_dnd::is_ark_marker(paths.paths()) {
                            return;
                        }
                        this.trash_items(paths.0.iter().cloned().collect(), window, cx);
                    }),
                ),
            None => row,
        }
        .into_any_element()
    }

    fn network_place_row(
        &self,
        i: usize,
        place: &Place,
        seen: &Visibility,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let address = match &place.target {
            PlaceTarget::Other(address) if xx_sys::network::Server::parse(address).is_ok() => {
                Some(address.clone())
            }
            _ => None,
        };
        let menu_place = place.clone();
        seen.style(
            sidebar_row(
                ("net", i),
                place_icon(&place.icon),
                place.title.clone(),
                false,
                address.is_none(),
                p,
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_sidebar_menu(
                        SidebarItem::Place(menu_place.clone()),
                        e.position,
                        window,
                        cx,
                    );
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(address) = &address {
                    this.connect_address(address, window, cx);
                }
            })),
        )
        .into_any_element()
    }

    /// The context menu for a sidebar entry, a section header or the sidebar's empty space.
    pub(super) fn open_sidebar_menu(
        &mut self,
        item: SidebarItem,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.sidebar_menu(&item, cx);
        if items.is_empty() {
            return;
        }
        self.show_menu(items, Vec::new(), position, window, cx);
        if let Some(menu) = &mut self.menu {
            menu.sidebar = Some(item);
        }
    }

    fn sidebar_menu(&self, item: &SidebarItem, cx: &Context<Self>) -> Vec<MenuItem> {
        let places = crate::places::get(cx);
        let show_all = crate::places::show_all(cx);
        let mut top = Vec::new();
        let mut hide = Vec::new();
        let mut bottom = Vec::new();
        let section = match item {
            SidebarItem::Place(place) => {
                if self.attached && place_path(place).is_some() {
                    top.push(
                        MenuItem::new("sb-open-tab", "Open in New Tab").icon("icons/plus.svg"),
                    );
                }
                if place.target == PlaceTarget::Trash {
                    top.push(
                        MenuItem::new("sb-empty-trash", "Empty Trash")
                            .icon("icons/trash.svg")
                            .destructive(true),
                    );
                }
                top.push(MenuItem::new("sb-edit", "Edit…").icon("icons/pencil.svg"));
                hide.push(MenuItem::new("sb-hide", "Hide").checked(place.hidden));
                bottom.push(MenuItem::new("sb-remove", "Remove").icon("icons/close.svg"));
                Some(Section::of_place(place))
            }
            SidebarItem::Volume(volume) => {
                if self.attached && volume.mount_point.is_some() {
                    top.push(
                        MenuItem::new("sb-open-tab", "Open in New Tab").icon("icons/plus.svg"),
                    );
                }
                if self.attached && volume.mount_point.is_some() {
                    top.push(MenuItem::new("sb-analyze", "Analyze").icon("icons/treemap.svg"));
                }
                if let Some(label) = self.removal_label(volume, cx) {
                    top.push(MenuItem::new("sb-eject", label).icon("icons/eject.svg"));
                }
                // Drive tools live in Properties' Drive tab (research.md "Drive tools").
                if volume.mount_point.is_some() && volume.kind != VolumeKind::Network {
                    bottom.push(MenuItem::new("sb-volume-properties", "Properties"));
                }
                if volume.block.is_some()
                    && !volume.locked
                    && volume.pool.is_none()
                    && xx_sys::format::Filesystem::for_relabel(&volume.fs_type).is_some()
                {
                    bottom.push(MenuItem::new("sb-rename", "Rename…").icon("icons/pencil.svg"));
                }
                // Format… (2026-12-03): removable drives udisks2 knows; the dialog says why
                // when one can't be formatted after all.
                if self.attached && volume.block.is_some() && (volume.removable || volume.can_eject)
                {
                    bottom.push(MenuItem::new("sb-format", "Format…").icon("icons/drive.svg"));
                }
                if let Some(udi) = &volume.block {
                    hide.push(
                        MenuItem::new("sb-hide", "Hide")
                            .checked(places.hidden_devices.contains(udi)),
                    );
                }
                Some(Section::of_volume(volume))
            }
            SidebarItem::Section(section) => Some(*section),
            SidebarItem::Tag(_) => {
                top.push(MenuItem::new("sb-show-tag", "Show tagged files").icon("icons/tag.svg"));
                bottom.push(
                    MenuItem::new("sb-forget-tag", "Remove from sidebar").icon("icons/close.svg"),
                );
                None
            }
            SidebarItem::Search(_) => {
                top.push(MenuItem::new("sb-run-search", "Run").icon("icons/search.svg"));
                bottom.push(MenuItem::new("sb-remove-search", "Remove").icon("icons/close.svg"));
                None
            }
            SidebarItem::Folder(path) => {
                if self.attached {
                    top.push(
                        MenuItem::new("sb-open-tab", "Open in New Tab").icon("icons/plus.svg"),
                    );
                }
                let placed = places
                    .places
                    .iter()
                    .any(|place| place_path(place).as_deref() == Some(path.as_path()));
                if !placed {
                    top.push(
                        MenuItem::new("sb-add-place", "Add to Places").icon("icons/folder.svg"),
                    );
                }
                top.push(MenuItem::new("sb-properties", "Properties"));
                bottom.push(
                    MenuItem::new("sb-show-places", "Show Places").icon("icons/folder-tree.svg"),
                );
                return group_items([top, bottom]);
            }
            SidebarItem::Background => {
                let label = match crate::sidebar_mode::get(cx) {
                    SidebarMode::Places => "Show Folders",
                    SidebarMode::Folders => "Show Places",
                };
                bottom.push(MenuItem::new("sb-show-folders", label).icon("icons/folder-tree.svg"));
                None
            }
        };
        if let Some(section) = section {
            hide.push(
                MenuItem::new("sb-hide-section", "Hide Section").checked(section.hidden(&places)),
            );
        }
        if places.any_hidden() || show_all {
            hide.push(MenuItem::new("sb-show-all", "Show All Entries").checked(show_all));
        }
        group_items([top, hide, bottom])
    }

    pub(super) fn run_sidebar_item(
        &mut self,
        id: &str,
        item: SidebarItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let places = crate::places::get(cx);
        match (id, item) {
            ("sb-show-tag", SidebarItem::Tag(tag)) => self.show_tag(&tag, cx),
            ("sb-forget-tag", SidebarItem::Tag(tag)) => crate::tags::forget(&tag, cx),
            ("sb-run-search", SidebarItem::Search(search)) => self.run_saved_search(&search, cx),
            ("sb-remove-search", SidebarItem::Search(search)) => {
                if let Err(error) = crate::searches::remove(&search.name, cx) {
                    self.status_notice(format!("Couldn't remove the search · {error}"), cx);
                }
            }
            ("sb-show-all", _) => {
                crate::places::set_show_all(!crate::places::show_all(cx), cx);
            }
            ("sb-hide-section", SidebarItem::Place(place)) => {
                self.toggle_section(Section::of_place(&place), &places, cx)
            }
            ("sb-hide-section", SidebarItem::Volume(volume)) => {
                self.toggle_section(Section::of_volume(&volume), &places, cx)
            }
            ("sb-hide-section", SidebarItem::Section(section)) => {
                self.toggle_section(section, &places, cx)
            }
            ("sb-open-tab", SidebarItem::Place(place)) => {
                if let Some(path) = place_path(&place) {
                    cx.emit(PaneEvent::OpenTab {
                        path,
                        foreground: false,
                    });
                }
            }
            ("sb-open-tab", SidebarItem::Volume(volume)) => {
                if let Some(path) = volume.mount_point {
                    cx.emit(PaneEvent::OpenTab {
                        path,
                        foreground: false,
                    });
                }
            }
            // Disk usage of the whole drive (plan-ncdu.md §9.1).
            ("sb-analyze", SidebarItem::Volume(volume)) => {
                if let Some(path) = volume.mount_point {
                    cx.emit(PaneEvent::AnalyzeDiskUsage(path));
                }
            }
            ("sb-open-tab", SidebarItem::Folder(path)) => {
                cx.emit(PaneEvent::OpenTab {
                    path,
                    foreground: false,
                });
            }
            ("sb-add-place", SidebarItem::Folder(path)) => {
                let title = xx_core::folder_tree::display_name(&path);
                self.change_places(
                    move |file| xx_desktop::places::add_to_file(file, &title, &path),
                    cx,
                );
            }
            ("sb-properties", SidebarItem::Folder(path)) => {
                self.show_properties_for(vec![path], window, cx)
            }
            ("sb-volume-properties", SidebarItem::Volume(volume)) => {
                if let Some(mount) = volume.mount_point {
                    self.show_drive_properties(mount, window, cx)
                }
            }
            ("sb-show-places" | "sb-show-folders", _) => Self::toggle_sidebar_mode(cx),
            ("sb-empty-trash", _) => self.confirm_empty_trash(window, cx),
            ("sb-edit", SidebarItem::Place(place)) => self.prompt_edit_place(place, window, cx),
            ("sb-hide", SidebarItem::Place(place)) => {
                let hidden = !place.hidden;
                self.change_places(
                    move |file| xx_desktop::places::set_place_hidden(file, &place.target, hidden),
                    cx,
                );
            }
            ("sb-hide", SidebarItem::Volume(volume)) => {
                if let Some(udi) = volume.block {
                    let hidden = !places.hidden_devices.contains(&udi);
                    self.change_places(
                        move |file| xx_desktop::places::set_device_hidden(file, &udi, hidden),
                        cx,
                    );
                }
            }
            ("sb-remove", SidebarItem::Place(place)) => {
                self.change_places(
                    move |file| xx_desktop::places::remove_place(file, &place.target),
                    cx,
                );
            }
            ("sb-eject", SidebarItem::Volume(volume)) => self.remove_volume(volume, window, cx),
            ("sb-rename", SidebarItem::Volume(volume)) => {
                self.prompt_rename_drive(&volume, window, cx)
            }
            ("sb-format", SidebarItem::Volume(volume)) => {
                self.prompt_format(volume.block, window, cx)
            }
            _ => {}
        }
    }

    fn toggle_section(&mut self, section: Section, places: &Places, cx: &mut Context<Self>) {
        let hidden = !section.hidden(places);
        self.change_places(
            move |file| {
                let mut changed = false;
                for group in section.groups() {
                    changed |= xx_desktop::places::set_group_hidden(file, *group, hidden)?;
                }
                Ok(changed)
            },
            cx,
        );
    }

    /// Change `user-places.xbel` off the UI thread; every window shows the result.
    pub(super) fn change_places(
        &mut self,
        edit: impl FnOnce(&Path) -> std::io::Result<bool> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let task = crate::places::change(edit, cx);
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                let _ = this.update(cx, |this, cx| {
                    this.status_notice(format!("Couldn't update Places · {error}"), cx)
                });
            }
        })
        .detach();
    }
}

impl Shell {
    /// Go to a saved search's folder and run it there.
    fn run_saved_search(
        &mut self,
        search: &xx_core::searches::SavedSearch,
        cx: &mut Context<Self>,
    ) {
        if !search.folder.is_dir() {
            self.status_notice(
                format!(
                    "“{}” is gone; the search can't run",
                    search.folder.display()
                ),
                cx,
            );
            return;
        }
        if self.location != search.folder {
            self.navigate(search.folder.clone(), cx);
        }
        // The field shows the query, so Escape (clear) ends it as for a typed search.
        self.search
            .update(cx, |field, cx| field.set_query(search.query.clone(), cx));
        self.start_search(&search.query, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn place(target: PlaceTarget, hidden: bool) -> Place {
        Place {
            title: "x".into(),
            target,
            href: String::new(),
            icon: String::new(),
            hidden,
        }
    }

    #[test]
    fn hidden_entries_and_sections_show_only_with_show_all() {
        let docs = place(PlaceTarget::Path("/home/u/Documents".into()), false);
        let old = place(PlaceTarget::Path("/mnt/old".into()), true);
        let server = place(PlaceTarget::Other("sftp://mars/".into()), false);
        let mut places = Places {
            places: vec![docs.clone(), old.clone(), server.clone()],
            ..Places::default()
        };
        assert!(place_visibility(&docs, &places, false).shown);
        let seen = place_visibility(&old, &places, false);
        assert!(seen.hidden && !seen.shown);
        assert!(place_visibility(&old, &places, true).shown);

        places.hidden_groups = BTreeSet::from([Group::Remote]);
        assert!(Section::Network.hidden(&places));
        assert!(!Section::Places.hidden(&places));
        assert!(!place_visibility(&server, &places, false).shown);
        assert!(place_visibility(&docs, &places, false).shown);
        // Devices is two of Dolphin's groups: one hidden is not the whole section.
        places.hidden_groups.insert(Group::Devices);
        assert!(!Section::Devices.hidden(&places));
        places.hidden_groups.insert(Group::RemovableDevices);
        assert!(Section::Devices.hidden(&places));
    }

    #[test]
    fn hidden_devices_match_by_udi_and_group() {
        let volume = |block: &str, removable: bool| Volume {
            id: block.into(),
            label: block.into(),
            kind: VolumeKind::Local,
            mount_point: None,
            fs_type: String::new(),
            source: String::new(),
            usage: None,
            block: Some(block.into()),
            removable,
            can_unmount: false,
            can_eject: removable,
            locked: false,
            pool: None,
        };
        let stick = volume("/org/freedesktop/UDisks2/block_devices/sdb1", true);
        let disk = volume("/org/freedesktop/UDisks2/block_devices/nvme0n1p2", false);
        let mut places = Places::default();
        places.hidden_devices.insert(disk.block.clone().unwrap());
        assert!(!volume_visibility(&disk, &places, false).shown);
        assert!(volume_visibility(&stick, &places, false).shown);
        places.hidden_groups.insert(Group::RemovableDevices);
        assert!(!volume_visibility(&stick, &places, false).shown);
        assert!(volume_visibility(&stick, &places, true).hidden);
    }
}
