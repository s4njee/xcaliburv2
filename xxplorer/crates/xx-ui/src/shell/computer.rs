//! My Computer (2026-12-03; research.md Part 1 "Home page" and "Pin files";
//! `design/MyComputer.dc.html`): a start page at the top of Places with pinned folders (the
//! user's places), drives, frequent folders (frecency), pinned files and recent files.
//!
//! The pane stays at `~` underneath, like the Recent views: Back, Up, search and the header
//! work as they do there. Going anywhere ends the page. Right-click a section's heading to hide
//! or show sections; the choice is kept with the pinned files (`xx_core::pinned`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, Task,
    Window, div, prelude::*,
};
use mkit::context_menu::MenuItem;
use xx_core::dates::{DateFormat, format_date};
use xx_core::format_size;
use xx_desktop::places::PlaceTarget;
use xx_desktop::recent::Recent;
use xx_sys::mounts::{Volume, VolumeKind};

use super::Shell;
use crate::scale::px;
use crate::theme::Palette;
use crate::widgets::icon;

/// Recent files shown; "Show all" opens Recent Files.
const RECENT_LIMIT: usize = 10;
const FREQUENT_LIMIT: usize = 8;

/// The page's sections, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Section {
    Folders,
    Drives,
    Frequent,
    Files,
    Recent,
}

impl Section {
    pub const ALL: [Section; 5] = [
        Section::Folders,
        Section::Drives,
        Section::Frequent,
        Section::Files,
        Section::Recent,
    ];

    /// The name kept in `pinned.toml` when the section is hidden.
    pub fn token(self) -> &'static str {
        match self {
            Section::Folders => "folders",
            Section::Drives => "drives",
            Section::Frequent => "frequent",
            Section::Files => "files",
            Section::Recent => "recent",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Section::Folders => "Pinned folders",
            Section::Drives => "Drives",
            Section::Frequent => "Frequent folders",
            Section::Files => "Pinned files",
            Section::Recent => "Recent files",
        }
    }

    fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.token() == token)
    }
}

/// The page while it's shown. Dropping it also drops the callbacks for its background reads.
#[derive(Default)]
pub(super) struct Page {
    recent: Vec<Recent>,
    loaded: bool,
    frequent: Option<Vec<PathBuf>>,
    pinned: Vec<PathBuf>,
    pinned_sizes: HashMap<PathBuf, Option<u64>>,
    recent_task: Option<Task<()>>,
    frequent_task: Option<Task<()>>,
    pinned_task: Option<Task<()>>,
}

/// A saved network place (Connect to Server's "Save in Network"), shown with the drives.
struct Server {
    title: String,
    address: String,
}

/// `~/…` inside home, else the path as is.
pub(crate) fn tilde(path: &Path) -> String {
    let home = xx_desktop::xdg::home();
    match path.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        Err(_) => path.display().to_string(),
    }
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// A drive's type in a word or two: what it is (USB stick, SD card, disk image…), else ZFS,
/// SMB, NFS, SFTP or its filesystem.
fn drive_kind(v: &Volume) -> String {
    if v.kind == VolumeKind::Local && v.media != xx_sys::mounts::Media::Disk {
        return v.media.label().into();
    }
    if v.removable {
        return "USB".into();
    }
    match v.fs_type.as_str() {
        "cifs" | "smb3" => "SMB".into(),
        "nfs" | "nfs4" => "NFS".into(),
        "fuse.sshfs" => "SFTP".into(),
        "zfs" => "ZFS".into(),
        t if t.starts_with("fuse.") => t.trim_start_matches("fuse.").into(),
        "" => "drive".into(),
        t => t.into(),
    }
}

impl Shell {
    pub(super) fn is_computer(&self) -> bool {
        self.computer.is_some()
    }

    /// Show My Computer: the pane goes to `~` (so Back returns to where it was), then the page
    /// covers the listing.
    pub(super) fn show_computer(&mut self, cx: &mut Context<Self>) {
        let home = xx_desktop::xdg::home();
        if self.location != home || self.is_searching() || self.covered() {
            self.navigate(home, cx);
        }
        self.search
            .update(cx, |field, cx| field.set_query(String::new(), cx));
        self.listing.set_filter("");
        self.listing.clear_facets();
        self.listing.clear_selection();
        self.computer = Some(Page::default());
        self.load_computer_frequent(cx);
        self.load_computer_pins(cx);
        let by_activity = crate::recents::by_activity(cx);
        let load = cx.background_spawn(async move {
            let all = crate::recents::all(by_activity);
            xx_desktop::recent::files(&crate::recents::readable(all), RECENT_LIMIT)
        });
        let task = cx.spawn(async move |this, cx| {
            let recent = load.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(page) = &mut this.computer {
                    page.recent = recent;
                    page.loaded = true;
                    this.publish(cx);
                    cx.notify();
                }
            });
        });
        if let Some(page) = &mut self.computer {
            page.recent_task = Some(task);
        }
        self.publish(cx);
        cx.notify();
    }

    pub(super) fn observe_computer(cx: &mut Context<Self>) {
        if cx.has_global::<crate::pinned::Store>() {
            cx.observe_global::<crate::pinned::Store>(Self::load_computer_pins)
                .detach();
        }
        if cx.has_global::<crate::visits::Visits>() {
            cx.observe_global::<crate::visits::Visits>(Self::load_computer_frequent)
                .detach();
        }
    }

    fn load_computer_frequent(&mut self, cx: &mut Context<Self>) {
        let Some(page) = &mut self.computer else {
            return;
        };
        let candidates: Vec<_> = crate::visits::ranked(FREQUENT_LIMIT * 2, cx)
            .into_iter()
            .map(|path| {
                let network = super::network::on_network_volume(&path, cx);
                (path, network)
            })
            .collect();
        let load = cx.background_spawn(async move {
            candidates
                .into_iter()
                .filter(|(path, network)| *network || path.is_dir())
                .map(|(path, _)| path)
                .take(FREQUENT_LIMIT)
                .collect()
        });
        page.frequent_task = Some(cx.spawn(async move |this, cx| {
            let folders = load.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(page) = &mut this.computer {
                    page.frequent = Some(folders);
                    this.publish(cx);
                    cx.notify();
                }
            });
        }));
    }

    fn load_computer_pins(&mut self, cx: &mut Context<Self>) {
        let Some(page) = &mut self.computer else {
            return;
        };
        let paths = crate::pinned::files(cx);
        if paths == page.pinned {
            return;
        }
        page.pinned = paths;
        let local = page
            .pinned
            .iter()
            .filter(|path| !super::network::on_network_volume(path, cx))
            .cloned()
            .collect::<Vec<_>>();
        let load = cx.background_spawn(async move {
            local
                .into_iter()
                .map(|path| {
                    let size = std::fs::metadata(&path).ok().map(|metadata| metadata.len());
                    (path, size)
                })
                .collect()
        });
        page.pinned_task = Some(cx.spawn(async move |this, cx| {
            let sizes = load.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(page) = &mut this.computer {
                    page.pinned_sizes = sizes;
                    cx.notify();
                }
            });
        }));
    }

    /// The `Locations` line while the page is shown: `computer:`, the number of items on it,
    /// "…" while the visible lists load.
    pub(super) fn computer_location(&self, cx: &gpui::App) -> Option<(String, usize, bool)> {
        let page = self.computer.as_ref()?;
        let shown = |s: Section| !crate::pinned::section_hidden(s.token(), cx);
        let mut n = 0;
        if shown(Section::Folders) {
            n += pinned_folders(cx).len();
        }
        if shown(Section::Drives) {
            n += visible_volumes(cx).len() + saved_servers(cx).len();
        }
        if shown(Section::Frequent) {
            n += page.frequent.as_ref().map_or(0, Vec::len);
        }
        if shown(Section::Files) {
            n += crate::pinned::files(cx).len();
        }
        if shown(Section::Recent) {
            n += page.recent.len();
        }
        let loading = shown(Section::Recent) && !page.loaded
            || shown(Section::Frequent) && page.frequent.is_none();
        Some(("computer:".into(), n, loading))
    }

    /// The status bar on the page.
    pub(super) fn computer_status(&self, cx: &gpui::App) -> Option<String> {
        let page = self.computer.as_ref()?;
        let count =
            |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        Some(
            [
                count(pinned_folders(cx).len(), "pinned folder", "pinned folders"),
                count(
                    visible_volumes(cx).len() + saved_servers(cx).len(),
                    "drive",
                    "drives",
                ),
                count(
                    crate::pinned::files(cx).len(),
                    "pinned file",
                    "pinned files",
                ),
                count(page.recent.len(), "recent file", "recent files"),
            ]
            .join(" · "),
        )
    }

    pub(super) fn render_computer(
        &self,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(page) = &self.computer else {
            return div().into_any_element();
        };
        let shown: Vec<Section> = Section::ALL
            .into_iter()
            .filter(|s| !crate::pinned::section_hidden(s.token(), cx))
            .collect();
        let mut body = div()
            .id("computer")
            .role(Role::Region)
            .aria_label("My Computer")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(20.))
            .py(px(18.))
            .gap(px(22.))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    this.open_computer_menu(e.position, window, cx)
                }),
            );
        if shown.is_empty() {
            body = body.child(
                div()
                    .text_color(p.text_muted)
                    .child("Every section is hidden. Right-click here to show them."),
            );
        }
        // Frequent folders and pinned files share a row, wrapping on a narrow window.
        let mut pair: Vec<AnyElement> = Vec::new();
        for section in shown {
            let element = match section {
                Section::Folders => self.folders_section(p, cx),
                Section::Drives => self.drives_section(p, cx),
                Section::Frequent => self.frequent_section(page, p, cx),
                Section::Files => self.files_section(page, p, cx),
                Section::Recent => self.recent_section(page, p, window, cx),
            };
            if matches!(section, Section::Frequent | Section::Files) {
                pair.push(element);
                continue;
            }
            if !pair.is_empty() {
                body = body.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(20.))
                        .children(std::mem::take(&mut pair)),
                );
            }
            body = body.child(element);
        }
        if !pair.is_empty() {
            body = body.child(div().flex().flex_wrap().gap(px(20.)).children(pair));
        }
        body.into_any_element()
    }

    /// Right-click on the page: which sections show.
    fn open_computer_menu(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut items: Vec<MenuItem> = Section::ALL
            .into_iter()
            .map(|s| {
                MenuItem::new(format!("computer-section:{}", s.token()), s.label())
                    .checked(!crate::pinned::section_hidden(s.token(), cx))
            })
            .collect();
        // Blank sticks and ZFS sticks have no sidebar entry to right-click (2026-12-03).
        // Windows can't format from here yet (WIN-H06).
        if !cfg!(windows) {
            items.push(MenuItem::separator());
            items.push(MenuItem::new("format-drive", "Format a Drive…").icon("icons/drive.svg"));
        }
        if xx_sys::imager::available() {
            items.push(MenuItem::new("flash-drive", "Flash an Image…").icon("icons/usb-stick.svg"));
        }
        self.show_menu(items, Vec::new(), position, window, cx);
    }

    /// The section menu's pick: show or hide it.
    pub(super) fn toggle_computer_section(&mut self, token: &str, cx: &mut Context<Self>) {
        let Some(section) = Section::from_token(token) else {
            return;
        };
        let hidden = crate::pinned::section_hidden(section.token(), cx);
        if let Err(e) = crate::pinned::set_section_hidden(section.token(), !hidden, cx) {
            self.status_notice(format!("Couldn't save My Computer's sections: {e}"), cx);
        }
        self.publish(cx);
        cx.notify();
    }

    fn heading(
        &self,
        section: Section,
        count: Option<usize>,
        extra: Option<AnyElement>,
        p: Palette,
    ) -> gpui::Div {
        let label = if p.dense {
            section.label().to_uppercase()
        } else {
            section.label().to_owned()
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .mb(px(8.))
            .h(px(24.))
            .child(
                div()
                    .text_size(px(if p.dense { 10.5 } else { 13. }))
                    .font_weight(if p.dense {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::SEMIBOLD
                    })
                    .text_color(if p.dense { p.text_muted } else { p.text })
                    .child(label),
            )
            .children(count.map(|n| {
                div()
                    .text_size(px(11.))
                    .text_color(p.text_muted)
                    .child(n.to_string())
            }))
            .child(div().flex_1())
            .children(extra)
    }

    fn link(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &'static str,
        p: Palette,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .px(px(8.))
            .h(px(24.))
            .flex()
            .items_center()
            .rounded(p.corner(4.))
            .text_size(px(12.))
            .text_color(p.text_muted)
            .cursor_pointer()
            .hover(|s| s.bg(p.hover).text_color(p.text))
            .child(label)
    }

    fn folders_section(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let folders = pinned_folders(cx);
        let tiles =
            folders.iter().enumerate().map(|(i, (title, path))| {
                let target = path.clone();
                div()
                    .id(("computer-folder", i))
                    .role(Role::Button)
                    .aria_label(SharedString::from(title.clone()))
                    .w(px(196.))
                    .h(px(48.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(12.))
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.border)
                    .rounded(p.corner(if p.dense { 4. } else { 8. }))
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .child(icon("folder", 20., p.folder).flex_none())
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(p.text)
                                    .truncate()
                                    .child(title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(p.text_muted)
                                    .truncate()
                                    .child(tilde(path)),
                            ),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.navigate(target.clone(), cx)
                    }))
            });
        div()
            .child(self.heading(Section::Folders, Some(folders.len()), None, p))
            .child(div().flex().flex_wrap().gap(px(8.)).children(tiles))
            .into_any_element()
    }

    fn drives_section(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let volumes = visible_volumes(cx);
        let servers = saved_servers(cx);
        let card = |id: gpui::ElementId| {
            div()
                .id(id)
                .w(px(236.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .px(px(12.))
                .py(px(10.))
                .bg(p.surface)
                .border_1()
                .border_color(p.border)
                .rounded(p.corner(if p.dense { 4. } else { 8. }))
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
        };
        let chip = |text: String| {
            div()
                .px(px(6.))
                .h(px(16.))
                .flex()
                .items_center()
                .rounded(p.corner(2.))
                .bg(p.muted)
                .text_size(px(10.5))
                .text_color(p.text_muted)
                .child(text)
        };
        let mut cards: Vec<AnyElement> = Vec::new();
        for (i, v) in volumes.into_iter().enumerate() {
            let glyph = super::devices::volume_glyph(&v);
            let removable = self.removal_label(&v, cx).is_some();
            let (open, eject) = (v.clone(), v.clone());
            let usage = v.usage.map(|(avail, total)| {
                let used = 1.0 - avail as f32 / total.max(1) as f32;
                (avail, total, used.clamp(0., 1.))
            });
            let full = usage.is_some_and(|(_, _, used)| used > 0.9);
            let line = match (&v.mount_point, usage) {
                (Some(_), Some((avail, total, _))) => format!(
                    "{} free of {}{}",
                    format_size(avail),
                    format_size(total),
                    if full { " · nearly full" } else { "" }
                ),
                (Some(_), None) => "Mounted".into(),
                (None, _) if xx_sys::drives::unreadable(&v).is_some() => {
                    super::devices::CANT_BE_READ.into()
                }
                (None, _) if v.locked => "Locked: click to unlock".into(),
                (None, _) => "Not mounted: click to mount".into(),
            };
            cards.push(
                card(("computer-drive", i).into())
                    .role(Role::Button)
                    .aria_label(SharedString::from(v.label.clone()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(icon(glyph, 16., p.text_muted).flex_none())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(p.text)
                                    .child(v.label.clone()),
                            )
                            .child(chip(drive_kind(&v)))
                            .when(removable, |d| {
                                d.child(
                                    div()
                                        .id(("computer-eject", i))
                                        .role(Role::Button)
                                        .aria_label(SharedString::from(format!(
                                            "Eject {}",
                                            v.label
                                        )))
                                        .size(px(22.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(p.corner(4.))
                                        .hover(|s| s.bg(p.border))
                                        .child(icon("eject", 14., p.text_muted))
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, window, cx| {
                                                cx.stop_propagation();
                                                this.remove_volume(eject.clone(), window, cx)
                                            },
                                        )),
                                )
                            }),
                    )
                    .when_some(usage, |d, (_, _, used)| {
                        d.child(
                            div().h(px(4.)).rounded(p.corner(2.)).bg(p.muted).child(
                                div()
                                    .h(px(4.))
                                    .rounded(p.corner(2.))
                                    .bg(if full { p.danger } else { p.text_muted })
                                    .w(gpui::relative(used)),
                            ),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(if full { p.danger } else { p.text_muted })
                            .child(line),
                    )
                    // An image dropped on a USB drive's card is flashed to it (IMG-I3).
                    .when(super::flash::takes_images(&v), |d| {
                        let (inside, outside) = (v.clone(), v.clone());
                        d.drag_over::<super::DragFiles>(move |s, _, _, _| s.bg(p.hover))
                            .drag_over::<gpui::ExternalPaths>(move |s, _, _, _| s.bg(p.hover))
                            .on_drop(cx.listener(move |this, drag: &super::DragFiles, _, cx| {
                                this.drop_image(&inside, &drag.paths(), cx)
                            }))
                            .on_drop(cx.listener(
                                move |this, paths: &gpui::ExternalPaths, _, cx| {
                                    this.drop_image(&outside, paths.paths(), cx)
                                },
                            ))
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_volume(open.clone(), window, cx)
                    }))
                    .into_any_element(),
            );
        }
        for (i, server) in servers.iter().enumerate() {
            let address = server.address.clone();
            let scheme = server
                .address
                .split("://")
                .next()
                .unwrap_or_default()
                .to_uppercase();
            cards.push(
                card(("computer-server", i).into())
                    .role(Role::Button)
                    .aria_label(SharedString::from(format!("Connect to {}", server.title)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(icon("globe", 16., p.text_muted).flex_none())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(p.text)
                                    .child(server.title.clone()),
                            )
                            .child(chip(scheme)),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(p.text_muted)
                            .child("Saved server: click to connect"),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.connect_address(&address, window, cx)
                    }))
                    .into_any_element(),
            );
        }
        let n = cards.len();
        let connect = self
            .link("computer-connect", "Connect to server…", p)
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.prompt_connect(String::new(), window, cx)
            }))
            .into_any_element();
        div()
            .child(self.heading(Section::Drives, Some(n), Some(connect), p))
            .child(div().flex().flex_wrap().gap(px(8.)).children(cards))
            .into_any_element()
    }

    fn frequent_section(&self, page: &Page, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let folders = page.frequent.as_deref().unwrap_or_default();
        let rows: Vec<AnyElement> =
            folders
                .iter()
                .enumerate()
                .map(|(i, path)| {
                    let target = path.clone();
                    let parent = path.parent().map(tilde).unwrap_or_default();
                    page_row(
                        ("computer-frequent", i).into(),
                        "folder",
                        name_of(path),
                        parent,
                        None,
                        i % 2 == 1,
                        p,
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.navigate(target.clone(), cx)
                    }))
                    .into_any_element()
                })
                .collect();
        div()
            .flex_1()
            .min_w(px(300.))
            .child(self.heading(Section::Frequent, None, None, p))
            .when(rows.is_empty(), |d| {
                d.child(div().text_size(px(12.)).text_color(p.text_muted).child(
                    if page.frequent.is_none() {
                        "Loading…"
                    } else {
                        "Folders you open often show here."
                    },
                ))
            })
            .children(rows)
            .into_any_element()
    }

    fn files_section(&self, page: &Page, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let files = crate::pinned::files(cx);
        let rows: Vec<AnyElement> = files
            .iter()
            .enumerate()
            .map(|(i, path)| {
                let size = page.pinned_sizes.get(path).copied();
                let (open, unpin) = (path.clone(), path.clone());
                let trailing = div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when_some(size, |row, size| {
                        row.child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.text_muted)
                                .child(size.map(format_size).unwrap_or_else(|| "missing".into())),
                        )
                    })
                    .child(
                        div()
                            .id(("computer-unpin", i))
                            .role(Role::Button)
                            .aria_label(SharedString::from(format!("Unpin {}", name_of(path))))
                            .size(px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(p.corner(4.))
                            .hover(|s| s.bg(p.border))
                            .child(icon("close", 12., p.text_muted))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                if let Err(e) = crate::pinned::unpin(&unpin, cx) {
                                    this.status_notice(format!("Couldn't unpin: {e}"), cx);
                                }
                                this.publish(cx);
                            })),
                    )
                    .into_any_element();
                page_row(
                    ("computer-file", i).into(),
                    "file",
                    name_of(path),
                    path.parent().map(tilde).unwrap_or_default(),
                    Some(trailing),
                    i % 2 == 1,
                    p,
                )
                .when(size == Some(None), |d| d.opacity(0.6))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.open_or_run(open.clone(), window, cx)
                }))
                .into_any_element()
            })
            .collect();
        div()
            .flex_1()
            .min_w(px(300.))
            .child(self.heading(Section::Files, Some(files.len()), None, p))
            .when(rows.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.text_muted)
                        .child("Pin a file from its menu: Pin to My Computer."),
                )
            })
            .children(rows)
            .into_any_element()
    }

    fn recent_section(
        &self,
        page: &Page,
        p: Palette,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let style = crate::settings::date_style(cx);
        let now = xx_core::dates::now();
        let rows: Vec<AnyElement> = page
            .recent
            .iter()
            .enumerate()
            .map(|(i, recent)| {
                let (open, reveal) = (recent.path.clone(), recent.path.clone());
                let when = format_date(recent.used, &now, DateFormat::system(), style);
                let trailing = div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id(("computer-reveal", i))
                            .role(Role::Button)
                            .aria_label("Open file location")
                            .text_size(px(11.5))
                            .text_color(p.link)
                            .opacity(0.)
                            .group_hover("computer-row", |s| s.opacity(1.))
                            .cursor_pointer()
                            .child("Open file location")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                if let Some(dir) = reveal.parent() {
                                    this.navigate_and_select(
                                        dir.to_path_buf(),
                                        vec![reveal.clone()],
                                        cx,
                                    );
                                }
                            })),
                    )
                    .child(
                        div()
                            .w(px(130.))
                            .text_size(px(12.))
                            .text_color(p.text_muted)
                            .child(when),
                    )
                    .child(
                        div()
                            .w(px(130.))
                            .truncate()
                            .text_size(px(12.))
                            .text_color(p.text_muted)
                            .child(recent.app.clone().unwrap_or_default()),
                    )
                    .into_any_element();
                page_row(
                    ("computer-recent", i).into(),
                    "file",
                    name_of(&recent.path),
                    recent.path.parent().map(tilde).unwrap_or_default(),
                    Some(trailing),
                    i % 2 == 1,
                    p,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.open_or_run(open.clone(), window, cx)
                }))
                .into_any_element()
            })
            .collect();
        let all = self
            .link("computer-recent-all", "Show all", p)
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.show_recent(super::search::Recents::Files, cx)
            }))
            .into_any_element();
        div()
            .child(self.heading(Section::Recent, None, Some(all), p))
            .when(!page.loaded, |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.text_muted)
                        .child("Loading…"),
                )
            })
            .when(page.loaded && rows.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.text_muted)
                        .child("Files opened in other apps show here."),
                )
            })
            .children(rows)
            .into_any_element()
    }
}

/// The volumes the sidebar shows: the ones the user hid there stay off the page too.
fn visible_volumes(cx: &gpui::App) -> Vec<Volume> {
    let places = crate::places::get(cx);
    let show_all = crate::places::show_all(cx);
    crate::volumes::listed(cx)
        .into_iter()
        .filter(|v| super::sidebar::volume_visibility(v, &places, show_all).shown)
        .collect()
}

/// The user's places that are folders (not Trash, not hidden), as (title, path).
fn pinned_folders(cx: &gpui::App) -> Vec<(String, PathBuf)> {
    crate::places::get(cx)
        .places
        .iter()
        .filter(|place| !place.hidden)
        .filter_map(|place| match &place.target {
            PlaceTarget::Path(path) => Some((crate::places::label(place), path.clone())),
            _ => None,
        })
        .collect()
}

/// Saved network places with a server address (Connect to Server's "Save in Network").
fn saved_servers(cx: &gpui::App) -> Vec<Server> {
    crate::places::get(cx)
        .places
        .iter()
        .filter(|place| !place.hidden)
        .filter_map(|place| match &place.target {
            PlaceTarget::Other(address) if xx_sys::network::Server::parse(address).is_ok() => {
                Some(Server {
                    title: crate::places::label(place),
                    address: address.clone(),
                })
            }
            _ => None,
        })
        .collect()
}

/// One row of a folder or file list on the page.
fn page_row(
    id: gpui::ElementId,
    glyph: &'static str,
    name: String,
    detail: String,
    trailing: Option<AnyElement>,
    selected_bg: bool,
    p: Palette,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Row)
        .aria_label(SharedString::from(name.clone()))
        .h(px(28.))
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .when(p.dense && selected_bg, |d| d.bg(p.row_alt))
        .rounded(p.corner(if p.dense { 0. } else { 4. }))
        .cursor_pointer()
        .hover(|s| s.bg(p.hover))
        .group("computer-row")
        .child(icon(glyph, 16., p.folder).flex_none())
        .child(
            div()
                .flex_none()
                .max_w(px(260.))
                .truncate()
                .text_color(p.text)
                .child(name),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .text_color(p.text_muted)
                .child(detail),
        )
        .children(trailing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_tokens_round_trip() {
        for s in Section::ALL {
            assert_eq!(Section::from_token(s.token()), Some(s));
        }
        assert_eq!(Section::from_token("gallery"), None);
    }

    #[test]
    fn drives_are_named_by_kind() {
        let volume = |fs: &str, removable: bool| Volume {
            id: "x".into(),
            label: "x".into(),
            kind: VolumeKind::Local,
            mount_point: None,
            fs_type: fs.into(),
            source: String::new(),
            usage: None,
            block: None,
            removable,
            can_unmount: false,
            can_eject: false,
            locked: false,
            drive: None,
            image: false,
            media: xx_sys::mounts::Media::Disk,
            read_only: false,
            uuid: None,
            pool: None,
        };
        assert_eq!(drive_kind(&volume("vfat", true)), "USB");
        assert_eq!(drive_kind(&volume("zfs", false)), "ZFS");
        assert_eq!(drive_kind(&volume("cifs", false)), "SMB");
        assert_eq!(drive_kind(&volume("fuse.sshfs", false)), "SFTP");
        assert_eq!(drive_kind(&volume("fuse.rclone", false)), "rclone");
        assert_eq!(drive_kind(&volume("ext4", false)), "ext4");
    }

    #[test]
    fn paths_show_from_home() {
        let home = xx_desktop::xdg::home();
        assert_eq!(tilde(&home), "~");
        let tax = Path::new("Documents").join("tax");
        let shown = Path::new("~").join(&tax).display().to_string();
        assert_eq!(tilde(&home.join(&tax)), shown);
        assert_eq!(tilde(Path::new("/mnt/raid6")), "/mnt/raid6");
    }
}
