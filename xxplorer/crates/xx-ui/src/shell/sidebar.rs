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
use crate::widgets::{
    icon, icon_button, place_icon, section_label, sidebar_row, sidebar_row_with, tip,
};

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
            Section::Places => {
                if cfg!(target_os = "macos") {
                    "Favorites"
                } else {
                    "Places"
                }
            }
            Section::Devices => {
                if cfg!(target_os = "macos") {
                    "Locations"
                } else {
                    "Devices"
                }
            }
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
    /// A library (V18).
    Library(xx_core::libraries::Library),
    /// A tag (M7).
    Tag(String),
    /// iCloud Drive or another provider's folder (MAC-C4).
    Cloud(PathBuf),
    CloudSection,
    /// One of the "Search for" group (V13), or its heading.
    SearchFor(Option<xx_core::searches::SavedSearch>),
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    AirDrop,
    /// A computer nearby, found through Bonjour (MAC-N2, MAC-N6).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Nearby(xx_sys::nearby::Computer),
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

/// A place on its way to another spot in the list (MAC-S5).
#[derive(Clone)]
struct DragPlace(Place);

impl Shell {
    /// Drag a place to reorder the list: it goes before the one it is dropped on.
    fn reorder_target(
        &self,
        row: Stateful<Div>,
        place: &Place,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        if !cfg!(target_os = "macos") || !self.attached {
            return row;
        }
        let next = place.target.clone();
        row.on_drag(DragPlace(place.clone()), |drag, _, _, cx| {
            let label = crate::places::label(&drag.0);
            super::file_ops::DragPreview::start(label, cx)
        })
        .drag_over::<DragPlace>(move |style, _, _, _| style.border_t_2().border_color(p.text))
        .on_drop(cx.listener(move |this, drag: &DragPlace, _, cx| {
            cx.stop_propagation();
            this.reorder_place(drag.0.target.clone(), Some(next.clone()), cx);
        }))
    }

    fn reorder_place(
        &mut self,
        target: PlaceTarget,
        before: Option<PlaceTarget>,
        cx: &mut Context<Self>,
    ) {
        self.change_places(
            move |file| xx_desktop::places::move_place(file, &target, before.as_ref()),
            cx,
        );
    }

    /// One up or down among the places that are listed.
    fn nudge_place(&mut self, place: &Place, down: bool, cx: &mut Context<Self>) {
        let places = crate::places::get(cx);
        let show_all = crate::places::show_all(cx);
        let listed: Vec<&PlaceTarget> = (places.places.iter())
            .filter(|place| Section::of_place(place) == Section::Places)
            .filter(|place| place_visibility(place, &places, show_all).shown)
            .map(|place| &place.target)
            .collect();
        let Some(at) = listed.iter().position(|target| **target == place.target) else {
            return;
        };
        let before = match down {
            false if at == 0 => return,
            false => Some(listed[at - 1].clone()),
            true if at + 1 == listed.len() => return,
            true => listed.get(at + 2).map(|target| (*target).clone()),
        };
        self.reorder_place(place.target.clone(), before, cx);
    }

    /// AirDrop, as in Finder's sidebar: a click shows who is near, files dropped on it are sent.
    #[cfg(target_os = "macos")]
    fn airdrop_row(&self, p: Palette, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if !crate::settings::general(cx).airdrop {
            return None;
        }
        let muted = p.muted;
        let row = sidebar_row("airdrop", "airdrop", "AirDrop", false, false, p)
            .on_click(cx.listener(|this, _, _, cx| {
                if !xx_sys::share_sheet::open_airdrop() {
                    this.status_notice("Couldn't open AirDrop".into(), cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_sidebar_menu(SidebarItem::AirDrop, e.position, window, cx);
                }),
            )
            .drag_over::<DragFiles>(move |style, _, _, _| style.bg(muted))
            .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.bg(muted))
            .on_drop(cx.listener(|this, drag: &DragFiles, _, cx| {
                cx.stop_propagation();
                crate::spring::mark_dropped(cx);
                this.airdrop(drag.paths(), cx);
            }))
            .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                cx.stop_propagation();
                crate::spring::mark_dropped(cx);
                if xx_sys::link_dnd::from_paths(paths.paths()).is_none() {
                    this.airdrop(paths.0.iter().cloned().collect(), cx);
                }
            }));
        Some(row)
    }

    #[cfg(not(target_os = "macos"))]
    fn airdrop_row(&self, _: Palette, _: &mut Context<Self>) -> Option<Stateful<Div>> {
        None
    }

    /// The computers nearby, as Finder lists them under Network (MAC-N2, N13): a click connects
    /// as Connect to Server does, which lists the server's shares, or for a Mac that shares only
    /// its screen opens Screen Sharing (MAC-N6); the menu offers both.
    pub(super) fn nearby_rows(&self, p: Palette, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        use xx_sys::nearby::Kind;
        let Some(nearby) = cx.try_global::<super::network::Nearby>() else {
            return Vec::new();
        };
        (nearby.0.iter())
            .filter(|computer| computer.shares())
            .map(|computer| {
                let icon = match computer.kind {
                    Kind::Laptop => "laptop",
                    Kind::Desktop => "monitor",
                    Kind::Server => "server",
                };
                let clicked = computer.clone();
                let menu = computer.clone();
                sidebar_row(
                    gpui::SharedString::from(format!("nearby-{}", computer.name)),
                    icon,
                    computer.name.clone(),
                    false,
                    false,
                    p,
                )
                .on_click(
                    cx.listener(move |this, _, window, cx| match &clicked.address {
                        Some(address) => this.connect_address(address, window, cx),
                        #[cfg(target_os = "macos")]
                        None => this.share_screen_of(clicked.name.clone(), cx),
                        // Linux and Windows list only machines with an address.
                        #[cfg(not(target_os = "macos"))]
                        None => {}
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let item = SidebarItem::Nearby(menu.clone());
                        this.open_sidebar_menu(item, e.position, window, cx);
                    }),
                )
            })
            .collect()
    }

    /// Connect at Login (MAC-N7, N15), for a saved server or a mounted share that can: ticked
    /// when it will.
    fn login_item(&self, item: &SidebarItem) -> Option<MenuItem> {
        let server = super::network::login_server(item)?;
        Some(
            MenuItem::new("sb-login", "Connect at Login")
                .checked(super::network::connects_at_login(&server)),
        )
    }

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
        crate::widgets::sidebar_column(crate::theme::sidebar_width(), p)
            .id("sidebar")
            .role(Role::Navigation)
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
        // On the Mac the window's buttons are over the top bar, so that stays put while the
        // rows scroll.
        let (frame, nav) = if crate::mac_frame::active() {
            let rows = div()
                .id("sidebar-places")
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col();
            (Some(self.sidebar_frame(p, cx)), rows)
        } else {
            (None, self.sidebar_frame(p, cx))
        };
        let mut nav = nav
            .aria_label("Places")
            .when(p.panels, |nav| nav.gap(px(2.)))
            .overflow_y_scroll()
            .on_drop(cx.listener(|this, drag: &DragFiles, _, cx| {
                this.add_dragged_places(drag.paths(), cx);
            }))
            .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                this.add_dragged_places(paths.0.iter().cloned().collect(), cx);
            }))
            .on_drop(cx.listener(|this, drag: &DragPlace, _, cx| {
                this.reorder_place(drag.0.target.clone(), None, cx);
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
            // My Computer (2026-12-03): the start page, first in Places. On a Mac it is under
            // Locations by the computer's name, as in Finder (MAC-D3).
            let computer = (!crate::words::MAC).then(|| {
                sidebar_row(
                    "my-computer",
                    "monitor",
                    "My Computer",
                    self.is_computer(),
                    false,
                    p,
                )
                .on_click(cx.listener(|this, _, _, cx| this.show_computer(cx)))
            });
            // The Gallery (2026-12-03): every photo and video by date taken.
            let gallery = sidebar_row("gallery", "image", "Gallery", self.is_gallery(), false, p)
                .on_click(cx.listener(|this, _, _, cx| this.show_gallery(cx)));
            nav = nav
                .child(self.section_header(Section::Places, &places_seen, false, p, cx))
                .children(computer)
                .child(gallery)
                .children(self.airdrop_row(p, cx))
                .children(rows);
        }

        // iCloud Drive and the other providers' folders (MAC-C4), only where there are any.
        let prefs = crate::settings::general(cx);
        let cloud = crate::volumes::cloud_places(cx);
        if !cloud.is_empty() && prefs.cloud_section {
            let label = div()
                .id("cloud-section")
                .child(section_label("Cloud", true, p))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, e: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_sidebar_menu(SidebarItem::CloudSection, e.position, window, cx);
                    }),
                );
            nav = nav.child(label);
            let mut i = 0;
            for place in cloud {
                let apps = (place.name == xx_sys::cloud::ICLOUD_DRIVE).then_some(prefs.cloud_apps);
                nav = nav.child(self.cloud_row(i, place, apps, false, p, cx));
                i += 1;
                if apps == Some(true) {
                    for app in crate::volumes::cloud_apps(cx) {
                        nav = nav.child(self.cloud_row(i, app, None, true, p, cx));
                        i += 1;
                    }
                }
            }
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
        // Libraries (V18): several folders shown as one.
        let libraries = crate::libraries::list(cx);
        if !libraries.is_empty() {
            nav = nav.child(section_label("Libraries", true, p));
            for (i, library) in libraries.into_iter().enumerate() {
                let active = !self.covered() && self.library_name() == Some(&library.name);
                let (name, item) = (library.name.clone(), SidebarItem::Library(library));
                nav = nav.child(
                    sidebar_row(
                        ("library", i),
                        "folder-tree",
                        name.clone(),
                        active,
                        false,
                        p,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.show_library(&name, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_sidebar_menu(item.clone(), e.position, window, cx);
                        }),
                    ),
                );
            }
        }
        // The kinds of file people look for most, anywhere in Home (V13).
        if prefs.search_for {
            let menu = |item: SidebarItem| {
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_sidebar_menu(item.clone(), e.position, window, cx);
                })
            };
            let label = div()
                .id("search-for-section")
                .child(section_label("Search for", true, p))
                .on_mouse_down(MouseButton::Right, menu(SidebarItem::SearchFor(None)));
            nav = nav.child(label);
            let home = xx_desktop::xdg::home();
            for (i, (icon, search)) in
                (xx_core::searches::search_for(&home).into_iter()).enumerate()
            {
                let active = self
                    .searching
                    .as_ref()
                    .is_some_and(|run| run.text == search.query && self.location == search.folder);
                let item = SidebarItem::SearchFor(Some(search.clone()));
                nav = nav.child(
                    sidebar_row(
                        ("search-for", i),
                        icon,
                        search.name.clone(),
                        active,
                        false,
                        p,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.run_saved_search(&search, cx);
                    }))
                    .on_mouse_down(MouseButton::Right, menu(item)),
                );
            }
        }
        // Saved searches (M7, plan §6.8), after Places like Dolphin's "Search For": click
        // reruns one in its folder.
        let searches = crate::searches::list(cx);
        #[cfg(target_os = "macos")]
        let have_searches = !searches.is_empty();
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
        // Finder's Smart Folders (MAC-X3), after ours.
        #[cfg(target_os = "macos")]
        {
            let finder = crate::searches::finder_folders(cx);
            if !finder.is_empty() && !have_searches {
                nav = nav.child(section_label("Searches", true, p));
            }
            for (i, folder) in finder.into_iter().enumerate() {
                let active = self
                    .searching
                    .as_ref()
                    .and_then(|run| run.smart.as_ref())
                    .is_some_and(|smart| smart.name == folder.name);
                let file = folder.file.clone();
                nav = nav.child(
                    sidebar_row(("smart-folder", i), "search", folder.name, active, false, p)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_smart_folder(&file, cx);
                        })),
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
                        .role(gpui::Role::Button)
                        .aria_label(name.clone())
                        .aria_selected(active)
                        .h(px(28.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(8.))
                        .rounded(p.corner(if p.panels { p.row_radius } else { 4. }))
                        .text_color(if active { p.text } else { p.name })
                        .cursor_pointer()
                        .when(active, |row| row.bg(p.muted))
                        .when(!active, |row| row.hover(|row| row.bg(p.row_hover)))
                        .child(
                            crate::tags::dot(slot, 10., p.text_muted)
                                .ml(px(3.))
                                .mr(px(3.)),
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
            // MAC-D3: the computer first, by its name, as in Finder.
            let computer = (crate::words::MAC && crate::settings::general(cx).locations_computer)
                .then(|| {
                    sidebar_row(
                        "my-computer",
                        "monitor",
                        crate::volumes::computer_label(),
                        self.is_computer(),
                        false,
                        p,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.show_computer(cx)))
                });
            nav = nav
                .child(self.section_header(Section::Devices, &devices_seen, true, p, cx))
                .children(computer)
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
            for row in self.nearby_rows(p, cx) {
                nav = nav.child(network_seen.style(row));
            }
        }
        match frame {
            Some(frame) => frame.child(nav).into_any_element(),
            None => nav.into_any_element(),
        }
    }

    fn render_sidebar_top(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let folders = crate::sidebar_mode::get(cx) == SidebarMode::Folders;
        let mac = crate::mac_frame::active();
        let (top, height) = if mac {
            crate::mac_frame::sidebar_bar(p.panels)
        } else {
            (0., 48.)
        };
        div()
            .id("sidebar-top")
            .mt(px(top))
            .h(px(height))
            // The window's buttons are at its left (MAC-A2), and it moves the window.
            .when(mac, |d| Self::moves_window(d, cx))
            .when(mac && !p.panels, |d| d.pb(px(9.)))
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
                    .font_weight(p.title_weight())
                    // No room beside the Mac's window buttons, and no need: the section
                    // titles below say which it is.
                    .when(!mac, |d| d.child(if folders { "Folders" } else { "Files" })),
            )
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .child(tip(
                        if folders {
                            crate::keymap::hint("Show Places", "ToggleFolders", "F7", cx)
                        } else {
                            crate::keymap::hint("Show the folder tree", "ToggleFolders", "F7", cx)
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
                        crate::keymap::hint(
                            "New tab",
                            "NewTab",
                            crate::words::pick("Ctrl+T", ""),
                            cx,
                        ),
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
                        crate::keymap::hint("Hide sidebar", "ToggleSidebar", "F9", cx),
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
        let picture = crate::folder_looks::glyph(
            path.as_deref(),
            place_icon(&place.icon),
            crate::theme::sidebar_icons().0,
            crate::widgets::sidebar_icon_color(active, path.is_none(), p),
            cx,
        );
        let row = sidebar_row_with(
            ("place", i),
            picture,
            crate::places::label(place),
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
        let row = self.reorder_target(seen.style(row), place, p, cx);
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
                        if xx_sys::ark_dnd::is_ark_marker(paths.paths())
                            || xx_sys::link_dnd::from_paths(paths.paths()).is_some()
                            || xx_sys::dropped::is_offer(paths.paths())
                        {
                            return;
                        }
                        this.trash_items(paths.0.iter().cloned().collect(), window, cx);
                    }),
                ),
            None => row,
        }
        .into_any_element()
    }

    /// `apps`: iCloud Drive, and whether the folders of apps are listed under it. `inside`: one
    /// of those.
    fn cloud_row(
        &self,
        i: usize,
        place: xx_sys::cloud::CloudPlace,
        apps: Option<bool>,
        inside: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let path = place.path;
        let active = path == self.location && !self.covered();
        let (menu_path, middle_path) = (path.clone(), path.clone());
        let target = path.clone();
        let color = crate::widgets::sidebar_icon_color(active, false, p);
        let picture = match crate::volumes::cloud_icon(&path, cx) {
            Some(file) => gpui::img(file).size(px(16.)).flex_none().into_any_element(),
            None => {
                let name = if inside { "folder" } else { "cloud-line" };
                icon(name, crate::theme::sidebar_icons().0, color).into_any_element()
            }
        };
        let row = sidebar_row_with(("cloud", i), picture, place.name, active, false, p)
            .when(inside, |row| row.pl(px(28.)))
            .when_some(apps, |row, open| {
                row.child(div().flex_1()).child(
                    div()
                        .id("cloud-apps")
                        .debug_selector(|| "cloud-apps".into())
                        .role(Role::Button)
                        .aria_label(if open {
                            "Hide the folders of apps"
                        } else {
                            "Show the folders of apps"
                        })
                        .size(px(20.))
                        .flex_none()
                        .rounded(p.corner(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(p.border))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.list_cloud_apps(!open, cx);
                        }))
                        .child(icon(
                            if open {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            },
                            14.,
                            p.text_muted,
                        )),
                )
            })
            .debug_selector(move || format!("cloud-place-{i}"))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, _, cx| {
                    if this.attached {
                        cx.emit(PaneEvent::MiddleOpen(middle_path.clone()));
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let item = SidebarItem::Cloud(menu_path.clone());
                    this.open_sidebar_menu(item, e.position, window, cx);
                }),
            )
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, _, cx| {
                if e.modifiers().control && this.attached {
                    cx.emit(PaneEvent::MiddleOpen(target.clone()));
                } else {
                    this.navigate(target.clone(), cx);
                }
            }));
        Self::folder_drop(Self::spring_target(row, path.clone(), cx), path, cx).into_any_element()
    }

    /// Show or hide the folders that apps keep in iCloud Drive (MAC-C4).
    fn list_cloud_apps(&mut self, on: bool, cx: &mut Context<Self>) {
        let mut prefs = crate::settings::general(cx);
        prefs.cloud_apps = on;
        crate::settings::set_general(prefs, cx).detach();
        cx.refresh_windows();
        let read = crate::volumes::read_cloud_apps(cx);
        cx.spawn(async move |this, cx| {
            if let Err(error) = read.await {
                let _ = this.update(cx, |this, cx| {
                    this.list_cloud_apps(false, cx);
                    this.status_notice(format!("Couldn't list the folders of apps · {error}"), cx);
                });
            }
        })
        .detach();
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
                crate::places::label(place),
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
                        MenuItem::new("sb-empty-trash", crate::words::EMPTY_TRASH)
                            .icon("icons/trash.svg")
                            .destructive(true),
                    );
                }
                if cfg!(target_os = "macos") && self.attached {
                    top.push(MenuItem::new("sb-up", "Move Up").icon("icons/chevron-up.svg"));
                    top.push(MenuItem::new("sb-down", "Move Down").icon("icons/chevron-down.svg"));
                }
                top.push(MenuItem::new("sb-edit", "Edit…").icon("icons/pencil.svg"));
                top.extend(self.login_item(item));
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
                top.extend(self.login_item(item));
                // MAC-E4: a camera's card.
                if self.attached && super::photo_import::has_photos(volume) {
                    top.push(
                        MenuItem::new("sb-import-photos", "Import Photos…").icon("icons/image.svg"),
                    );
                }
                // MAC-E8: what plugging this device in does. Import only for a camera's card.
                if let Some(now) = crate::plugged::choice(volume, cx) {
                    use xx_core::plugged::OnPlug;
                    let card = super::photo_import::has_photos(volume);
                    let options = (OnPlug::ALL.into_iter())
                        .filter(|on| *on != OnPlug::Import || card || now == OnPlug::Import)
                        .map(|on| {
                            MenuItem::new(format!("sb-plugged-{}", on.token()), on.label())
                                .checked(on == now)
                        })
                        .collect();
                    top.push(MenuItem::new("sb-plugged", "When Plugged In").submenu(options));
                }
                if let Some(label) = self.removal_label(volume, cx) {
                    top.push(MenuItem::new("sb-eject", label).icon("icons/eject.svg"));
                }
                // Drive tools live in Properties' Drive tab (research.md "Drive tools").
                if volume.mount_point.is_some() && volume.kind != VolumeKind::Network {
                    bottom.push(MenuItem::new(
                        "sb-volume-properties",
                        crate::words::PROPERTIES,
                    ));
                }
                if volume.block.is_some()
                    && !volume.locked
                    && volume.pool.is_none()
                    && xx_sys::format::Filesystem::for_relabel(&volume.fs_type).is_some()
                {
                    bottom.push(MenuItem::new("sb-rename", "Rename…").icon("icons/pencil.svg"));
                }
                // Format… (2026-12-03): removable drives udisks2 knows (diskutil on a Mac,
                // MAC-D5); the dialog says why when one can't be formatted after all.
                // Windows brings its own dialog, also for a drive that it can't read (WIN-H06).
                if self.attached
                    && (cfg!(not(windows))
                        // Only one with a letter, `E:`.
                        || !volume.image
                            && volume.media != xx_sys::mounts::Media::Disc
                            && volume.block.as_ref().is_some_and(|block| block.len() == 2))
                    && volume.block.is_some()
                    && (volume.removable || volume.can_eject)
                    && (!volume.image || xx_sys::imager::allowed_loop_folder().is_some())
                {
                    bottom.push(MenuItem::new("sb-format", "Format…").icon("icons/drive.svg"));
                }
                if self.attached && super::flash::takes_images(volume) {
                    bottom.push(
                        MenuItem::new("sb-flash", "Flash Image…").icon("icons/usb-stick.svg"),
                    );
                    bottom.push(
                        MenuItem::new("sb-save-image", "Create Image…")
                            .icon("icons/disk-image.svg"),
                    );
                }
                // The Mac gives a hidden drive's name to the next one that is plugged in.
                if cfg!(target_os = "linux")
                    && let Some(udi) = &volume.block
                {
                    hide.push(
                        MenuItem::new("sb-hide", "Hide")
                            .checked(places.hidden_devices.contains(udi)),
                    );
                }
                Some(Section::of_volume(volume))
            }
            SidebarItem::Section(section) => {
                if cfg!(target_os = "macos") && *section == Section::Places {
                    top.push(MenuItem::new("sb-finder", "Add Finder's Favorites"));
                }
                if cfg!(windows) && *section == Section::Places {
                    top.push(MenuItem::new(
                        "sb-explorer",
                        "Add Explorer's pinned folders",
                    ));
                }
                Some(*section)
            }
            SidebarItem::AirDrop => {
                bottom.push(MenuItem::new("sb-hide-airdrop", "Hide"));
                return group_items([top, bottom]);
            }
            SidebarItem::Nearby(computer) => {
                if computer.address.is_some() {
                    top.push(MenuItem::new("sb-connect", "Connect").icon("icons/globe.svg"));
                }
                if computer.screen {
                    top.push(
                        MenuItem::new("sb-share-screen", "Share Screen…").icon("icons/monitor.svg"),
                    );
                }
                return group_items([top, bottom]);
            }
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
            SidebarItem::Library(library) => {
                top.push(MenuItem::new("sb-show-library", "Open").icon("icons/folder-tree.svg"));
                let folders = |id: &str, checked: bool| {
                    (library.folders.iter().enumerate())
                        .map(|(i, folder)| {
                            MenuItem::new(format!("{id}:{i}"), super::computer::tilde(folder))
                                .checked(checked && *folder == library.save_to)
                        })
                        .collect()
                };
                top.push(
                    MenuItem::new("sb-library-save", "New items go to")
                        .submenu(folders("sb-library-save", true)),
                );
                top.push(
                    MenuItem::new("sb-library-out", "Take out a folder")
                        .submenu(folders("sb-library-out", false)),
                );
                bottom.push(
                    MenuItem::new("sb-remove-library", "Remove library").icon("icons/close.svg"),
                );
                None
            }
            SidebarItem::SearchFor(search) => {
                if search.is_some() {
                    top.push(MenuItem::new("sb-run-search", "Run").icon("icons/search.svg"));
                }
                bottom.push(MenuItem::new("sb-hide-search-for", "Hide Section"));
                return group_items([top, bottom]);
            }
            SidebarItem::CloudSection => {
                bottom.push(MenuItem::new("sb-hide-cloud", "Hide Section"));
                return group_items([top, bottom]);
            }
            SidebarItem::Cloud(_) => {
                if self.attached {
                    top.push(
                        MenuItem::new("sb-open-tab", "Open in New Tab").icon("icons/plus.svg"),
                    );
                }
                bottom.push(MenuItem::new("sb-properties", crate::words::PROPERTIES));
                return group_items([top, bottom]);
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
                top.push(MenuItem::new("sb-properties", crate::words::PROPERTIES));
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
            ("sb-show-library", SidebarItem::Library(library)) => {
                self.show_library(&library.name, cx)
            }
            ("sb-remove-library", SidebarItem::Library(library)) => {
                if (self.change_libraries(cx, |all| all.remove(&library.name))).is_some() {
                    let text = format!("Removed “{}”. Its folders are still there", library.name);
                    self.status_notice(text, cx);
                }
            }
            (id, SidebarItem::Library(library)) => {
                let folder = |id: &str| {
                    let ix = id.rsplit_once(':')?.1.parse::<usize>().ok()?;
                    library.folders.get(ix)
                };
                if let Some(folder) = folder(id) {
                    self.change_libraries(cx, |all| {
                        if id.starts_with("sb-library-save") {
                            all.save_to(&library.name, folder)
                        } else {
                            all.take_out(&library.name, folder)
                        }
                    });
                }
            }
            ("sb-run-search", SidebarItem::Search(search)) => self.run_saved_search(&search, cx),
            ("sb-run-search", SidebarItem::SearchFor(Some(search))) => {
                self.run_saved_search(&search, cx)
            }
            ("sb-hide-search-for", _) => {
                let mut prefs = crate::settings::general(cx);
                prefs.search_for = false;
                crate::settings::set_general(prefs, cx).detach();
                cx.refresh_windows();
                let text = "Settings → View shows Search for again";
                self.status_notice(text.into(), cx);
            }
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
            ("sb-open-tab", SidebarItem::Folder(path) | SidebarItem::Cloud(path)) => {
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
            ("sb-properties", SidebarItem::Folder(path) | SidebarItem::Cloud(path)) => {
                self.show_properties_for(vec![path], window, cx)
            }
            ("sb-volume-properties", SidebarItem::Volume(volume)) => {
                if let Some(mount) = volume.mount_point {
                    self.show_drive_properties(mount, window, cx)
                }
            }
            ("sb-hide-cloud", _) => {
                let mut prefs = crate::settings::general(cx);
                prefs.cloud_section = false;
                crate::settings::set_general(prefs, cx).detach();
                cx.refresh_windows();
                let text = "Settings → View shows the cloud folders again";
                self.status_notice(text.into(), cx);
            }
            ("sb-login", item) => {
                if let Some(server) = super::network::login_server(&item) {
                    self.toggle_login_server(server, cx);
                }
            }
            ("sb-connect", SidebarItem::Nearby(computer)) => {
                if let Some(address) = computer.address {
                    self.connect_address(&address, window, cx);
                }
            }
            #[cfg(target_os = "macos")]
            ("sb-share-screen", SidebarItem::Nearby(computer)) => {
                self.share_screen_of(computer.name, cx)
            }
            ("sb-hide-airdrop", _) => {
                let mut prefs = crate::settings::general(cx);
                prefs.airdrop = false;
                crate::settings::set_general(prefs, cx).detach();
                cx.refresh_windows();
                let text = "Settings → View shows AirDrop again";
                self.status_notice(text.into(), cx);
            }
            #[cfg(target_os = "macos")]
            ("sb-finder", _) => {
                self.change_places(|file| Ok(crate::places::import_finder(file)? > 0), cx)
            }
            #[cfg(windows)]
            ("sb-explorer", _) => {
                self.change_places(|file| Ok(crate::places::import_explorer(file)? > 0), cx)
            }
            ("sb-up", SidebarItem::Place(place)) => self.nudge_place(&place, false, cx),
            ("sb-down", SidebarItem::Place(place)) => self.nudge_place(&place, true, cx),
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
            ("sb-flash", SidebarItem::Volume(volume)) => self.flash_volume(&volume, None, cx),
            ("sb-save-image", SidebarItem::Volume(volume)) => self.save_drive(&volume, window, cx),
            ("sb-format", SidebarItem::Volume(volume)) => {
                #[cfg(windows)]
                self.format_in_windows(volume, cx);
                #[cfg(not(windows))]
                self.prompt_format(volume.block, window, cx)
            }
            ("sb-import-photos", SidebarItem::Volume(volume)) => {
                self.prompt_photo_import(volume, window, cx)
            }
            (id, SidebarItem::Volume(volume)) if id.starts_with("sb-plugged-") => {
                let token = id.trim_start_matches("sb-plugged-");
                if let (Some(on), Some(device)) = (
                    xx_core::plugged::OnPlug::from_token(token),
                    crate::plugged::device_id(&volume),
                ) {
                    crate::plugged::choose(device, &volume.label, on, cx);
                }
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
        // A search of `/` on a Mac is one of This Mac (MAC-X2).
        let folder = if crate::words::MAC && search.folder == Path::new("/") {
            self.search_scope = Some(super::search::SearchScope::Mac);
            xx_desktop::xdg::home()
        } else {
            self.search_scope = Some(super::search::SearchScope::Folder);
            search.folder.clone()
        };
        if self.location != folder {
            self.navigate(folder, cx);
        }
        self.library = None;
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
            drive: None,
            image: false,
            media: xx_sys::mounts::Media::Disk,
            read_only: false,
            uuid: None,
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

    /// V13: each search is one the search field takes, and hiding the group is remembered.
    #[gpui::test]
    fn search_for_runs_ordinary_searches_and_hides(cx: &mut gpui::TestAppContext) {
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
        let searches = xx_core::searches::search_for(&path);
        for (_, search) in &searches {
            xx_search::query::Query::parse(&search.query, &jiff::Zoned::now()).unwrap();
        }
        let first = searches[0].1.clone();
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path.clone(), cx));
        visual.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                let item = SidebarItem::SearchFor(Some(first.clone()));
                shell.run_sidebar_item("sb-run-search", item, window, cx);
                assert_eq!(shell.location, path);
                assert!((shell.searching.as_ref()).is_some_and(|run| run.text == first.query));
                assert!(crate::settings::general(cx).search_for);
                let item = SidebarItem::SearchFor(None);
                shell.run_sidebar_item("sb-hide-search-for", item, window, cx);
                assert!(!crate::settings::general(cx).search_for);
            });
        });
    }
}
