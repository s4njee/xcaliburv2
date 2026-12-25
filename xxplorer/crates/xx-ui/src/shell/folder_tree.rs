//! The Folders tree (F7; plan §5, §11 2026-12-03): Nemo's way, the whole sidebar switches
//! between Places and a tree of folders under Home and Root. The model is
//! [`xx_core::folder_tree`]; this draws it and lists folders off the UI thread.
//!
//! The tree follows the current folder: the folders on the way to it open, and its row is
//! highlighted and scrolled into view. A chevron expands or collapses a folder; clicking a row
//! opens it (Ctrl+click or a middle click in a new tab). Rows take drops and spring open, as
//! Places rows do. Each folder lists hidden subfolders as its own Ctrl+H choice says (S1).
//!
//! Keys, once the tree has focus (F7 into it, a click, or Tab): Up and Down move a cursor and
//! the view follows after [`FOLLOW`], as Explorer's navigation pane does, so holding a key
//! doesn't open every folder on the way. Right opens a folder or steps into it, Left closes it
//! or steps out, Home/End and Page Up/Down jump. Enter opens the cursor's folder at once,
//! Ctrl+Enter in a new tab; Escape goes back to the file list.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, AppContext, Context, FocusHandle, InteractiveElement, IntoElement, KeyBinding,
    MouseButton, MouseDownEvent, ParentElement, Role, ScrollStrategy, StatefulInteractiveElement,
    Styled, UniformListScrollHandle, Window, actions, div, prelude::FluentBuilder, uniform_list,
};
use xx_core::folder_tree::{
    FolderTree, Row, RowKind, SidebarMode, TreeKey, TreeMove, has_subfolders, key_move,
    list_subfolders,
};
use xx_core::fs::ListOptions;

use super::sidebar::SidebarItem;
use super::{PaneEvent, Shell};
use crate::scale::px;
use crate::theme::Palette;
use crate::widgets::{icon, row_fill};

/// Row height; denser than Places' 32, as a tree has many more rows.
const ROW: f32 = 28.;
/// Dark's, with the 2 px between its rows.
const ROW_PANELS: f32 = 30.;
/// The row whose fill follows the pointer.
const ROW_GROUP: &str = "folder-row";
/// Indent per level.
const INDENT: f32 = 14.;
/// How dim a hidden folder is, as hidden items are in the views (B10).
const HIDDEN_OPACITY: f32 = 0.55;
/// How long the cursor rests on a folder before the view opens it.
const FOLLOW: Duration = Duration::from_millis(200);
/// Rows Page Up and Page Down move.
const PAGE: usize = 10;

const TREE_CONTEXT: &str = "FolderTree";

actions!(
    folder_tree,
    [
        TreeDown,
        TreeUp,
        TreeRight,
        TreeLeft,
        TreeFirst,
        TreeLast,
        TreePageDown,
        TreePageUp,
        TreeOpen,
        TreeOpenInTab,
        TreeLeave,
    ]
);

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    let t = Some(TREE_CONTEXT);
    vec![
        KeyBinding::new("down", TreeDown, t),
        KeyBinding::new("up", TreeUp, t),
        KeyBinding::new("right", TreeRight, t),
        KeyBinding::new("left", TreeLeft, t),
        KeyBinding::new("home", TreeFirst, t),
        KeyBinding::new("end", TreeLast, t),
        KeyBinding::new("pagedown", TreePageDown, t),
        KeyBinding::new("pageup", TreePageUp, t),
        KeyBinding::new("enter", TreeOpen, t),
        KeyBinding::new("space", TreeOpen, t),
        KeyBinding::new("ctrl-enter", TreeOpenInTab, t),
        KeyBinding::new("escape", TreeLeave, t),
    ]
}

#[derive(Default)]
pub(super) struct Folders {
    /// Made the first time the tree is shown.
    tree: Option<FolderTree>,
    scroll: UniformListScrollHandle,
    /// The location the tree last opened the way to; `None` makes the next frame do it.
    revealed: Option<PathBuf>,
    /// Scroll the current folder's row into view once it's listed.
    scroll_pending: bool,
    /// Bumped when listings in flight no longer apply (the hidden rules changed).
    generation: u64,
    /// Keyboard focus for the tree; made with the first frame that shows it.
    focus: Option<FocusHandle>,
    /// The keyboard cursor while it is away from the current folder (the view follows it
    /// after [`FOLLOW`]).
    cursor: Option<PathBuf>,
    /// Bumped by every cursor move, so only the last one opens its folder.
    follow: u64,
}

/// The tree's roots on Windows, after Home (WIN-Q07).
#[cfg(windows)]
fn drives(cx: &gpui::App) -> Vec<xx_core::folder_tree::Root> {
    let volumes = cx.try_global::<crate::volumes::Volumes>();
    (volumes.iter())
        .flat_map(|volumes| &volumes.list)
        .filter_map(|volume| {
            Some(xx_core::folder_tree::Root {
                path: volume.mount_point.clone()?,
                label: volume.label.clone(),
                icon: match volume.kind {
                    xx_sys::mounts::VolumeKind::Network => "server",
                    _ => "drive",
                },
            })
        })
        .collect()
}

impl Shell {
    /// The Folders tree in the sidebar's place.
    pub(super) fn render_folder_tree(
        &mut self,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.sync_folders(cx);
        let focus = self.folder_focus(cx);
        let focused = focus.is_focused(window);
        let rows = Rc::new(
            self.folders
                .tree
                .as_ref()
                .map(|t| t.rows(&self.location))
                .unwrap_or_default(),
        );
        if self.folders.scroll_pending
            && let Some(ix) = rows
                .iter()
                .position(|r| r.kind == RowKind::Folder && r.path == self.location)
        {
            self.folders.scroll_pending = false;
            self.folders
                .scroll
                .scroll_to_item(ix, ScrollStrategy::Center);
        }
        // The cursor's row while the keyboard moves it, else the current folder's.
        let active = self
            .folders
            .cursor
            .clone()
            .or_else(|| (!self.covered()).then(|| self.location.clone()));
        let list_rows = rows.clone();
        let list = uniform_list(
            "folder-tree",
            rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|ix| {
                        let row = list_rows.get(ix)?;
                        let active = active.as_ref() == Some(&row.path);
                        Some(this.folder_row(ix, row, active, focused, p, cx))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.folders.scroll)
        .flex_1()
        .min_h_0();
        self.sidebar_frame(p, cx)
            .aria_label("Folders")
            .child(
                div()
                    .id("folder-tree-body")
                    .role(Role::Tree)
                    .aria_label("Folders")
                    .track_focus(&focus)
                    .key_context(TREE_CONTEXT)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.focus_folder_tree(window, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &TreeDown, _, cx| this.tree_key(TreeKey::Down, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &TreeUp, _, cx| this.tree_key(TreeKey::Up, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &TreeRight, _, cx| this.tree_key(TreeKey::Right, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &TreeLeft, _, cx| this.tree_key(TreeKey::Left, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &TreeFirst, _, cx| this.tree_key(TreeKey::First, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &TreeLast, _, cx| this.tree_key(TreeKey::Last, cx)),
                    )
                    .on_action(cx.listener(|this, _: &TreePageDown, _, cx| {
                        this.tree_key(TreeKey::PageDown(PAGE), cx)
                    }))
                    .on_action(cx.listener(|this, _: &TreePageUp, _, cx| {
                        this.tree_key(TreeKey::PageUp(PAGE), cx)
                    }))
                    .on_action(cx.listener(|this, _: &TreeOpen, _, cx| this.tree_open(cx)))
                    .on_action(cx.listener(|this, _: &TreeOpenInTab, _, cx| {
                        let target = this.tree_cursor();
                        if this.attached {
                            cx.emit(PaneEvent::MiddleOpen(target));
                        }
                    }))
                    .on_action(cx.listener(|this, _: &TreeLeave, window, cx| {
                        this.tree_open(cx);
                        window.focus(&this.list_focus, cx);
                    }))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(list),
            )
            .into_any_element()
    }

    fn folder_row(
        &self,
        ix: usize,
        row: &Row,
        active: bool,
        focused: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let indent = 8. + row.depth as f32 * INDENT;
        if row.kind == RowKind::Loading {
            return div()
                .id(("folder-loading", ix))
                .h(px(if p.panels { ROW_PANELS } else { ROW }))
                .w_full()
                .flex()
                .items_center()
                .pl(px(indent + 16. + 4.))
                .text_color(p.text_muted)
                .child(row.label.clone())
                .into_any_element();
        }
        let ic = match row.root_icon {
            Some(ic) => ic,
            None if row.mount_point => "drive",
            None => "folder",
        };
        let chevron_path = row.path.clone();
        let chevron = div()
            .id(("folder-chevron", ix))
            .size(px(16.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .when(row.expandable, |d| {
                d.cursor_pointer()
                    .child(icon(
                        if row.expanded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        12.,
                        p.text_muted,
                    ))
                    // The chevron only expands or collapses; the row's click doesn't follow.
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.focus_folder_tree(window, cx);
                        this.toggle_folder(chevron_path.clone(), cx);
                    }))
            });
        let path = row.path.clone();
        let middle_path = row.path.clone();
        let menu_path = row.path.clone();
        let element = div()
            .id(("folder-row", ix))
            .role(Role::TreeItem)
            .aria_label(row.label.clone())
            .h(px(if p.panels { ROW_PANELS } else { ROW }))
            .w_full()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .pl(px(indent))
            .pr(px(8.))
            .cursor_pointer()
            // Reserved so the focus outline doesn't shift the row.
            .border_1()
            .border_color(gpui::transparent_black())
            .when(active && focused, |d| d.border_color(p.focus))
            .when(p.panels, |d| {
                d.relative()
                    .group(ROW_GROUP)
                    .rounded(px(p.row_radius))
                    .text_color(if active { p.text } else { p.name })
                    .children(row_fill(active, ROW_GROUP, p))
            })
            .when(active && !p.panels, |d| {
                d.bg(p.selected)
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .shadow(p.bar())
            })
            .when(!active && !p.panels, |d| d.hover(|s| s.bg(p.hover)))
            .when(row.hidden, |d| d.opacity(HIDDEN_OPACITY))
            .child(chevron)
            .child(div().pl(px(2.)).child(crate::folder_looks::glyph(
                (ic == "folder").then_some(row.path.as_path()),
                ic,
                16.,
                if active { p.text } else { p.text_muted },
                cx,
            )))
            .child(
                div()
                    .min_w_0()
                    .pl(px(4.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(row.label.clone()),
            )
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
                    let item = SidebarItem::Folder(menu_path.clone());
                    this.open_sidebar_menu(item, e.position, window, cx);
                }),
            )
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                this.focus_folder_tree(window, cx);
                this.folders.cursor = None;
                this.folders.follow += 1;
                if e.modifiers().control && this.attached {
                    cx.emit(PaneEvent::MiddleOpen(path.clone()));
                } else {
                    this.navigate(path.clone(), cx);
                }
            }));
        let element = Self::spring_target(element, row.path.clone(), cx);
        Self::folder_drop(element, row.path.clone(), cx).into_any_element()
    }

    /// Open the way to the current folder and list what the tree now shows.
    fn sync_folders(&mut self, cx: &mut Context<Self>) {
        let tree = self
            .folders
            .tree
            .get_or_insert_with(|| FolderTree::new(xx_desktop::xdg::home()));
        #[cfg(windows)]
        if tree.set_drives(drives(cx)) {
            self.folders.revealed = None;
        }
        if self.folders.revealed.as_ref() == Some(&self.location) {
            return;
        }
        // Gone somewhere other than where the cursor waits: the cursor's move is dropped.
        if self.folders.cursor.as_ref() != Some(&self.location) {
            self.folders.follow += 1;
        }
        self.folders.cursor = None;
        if self.folders.revealed.is_none() {
            // Shown again after Places (or for the first time): list everything afresh.
            tree.invalidate_all();
        }
        tree.reveal(&self.location);
        self.folders.revealed = Some(self.location.clone());
        self.folders.scroll_pending = true;
        self.load_folders(cx);
    }

    fn folder_focus(&mut self, cx: &mut Context<Self>) -> FocusHandle {
        self.folders
            .focus
            .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    /// Give the tree keyboard focus (F7 into it, a click on it).
    pub(crate) fn focus_folder_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.folder_focus(cx);
        window.focus(&focus, cx);
    }

    /// The folder the keyboard cursor is on.
    fn tree_cursor(&self) -> PathBuf {
        self.folders
            .cursor
            .clone()
            .unwrap_or_else(|| self.location.clone())
    }

    /// A key in the tree: move the cursor (the view follows shortly), or open or close a
    /// folder.
    fn tree_key(&mut self, key: TreeKey, cx: &mut Context<Self>) {
        let Some(tree) = &self.folders.tree else {
            return;
        };
        let rows = tree.rows(&self.location);
        match key_move(&rows, &self.tree_cursor(), key) {
            TreeMove::To(path) => {
                if let Some(ix) = rows
                    .iter()
                    .position(|r| r.kind == RowKind::Folder && r.path == path)
                {
                    self.folders
                        .scroll
                        .scroll_to_item(ix, ScrollStrategy::Nearest);
                }
                self.folders.cursor = Some(path);
                self.folders.follow += 1;
                let follow = self.folders.follow;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(FOLLOW).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.folders.follow == follow {
                            this.tree_open(cx);
                        }
                    });
                })
                .detach();
                cx.notify();
            }
            TreeMove::Expand(path) | TreeMove::Collapse(path) => {
                self.folders.cursor = Some(path.clone()).filter(|p| *p != self.location);
                self.toggle_folder(path, cx);
            }
            TreeMove::Stay => {}
        }
    }

    /// Open the folder the cursor is on, now.
    fn tree_open(&mut self, cx: &mut Context<Self>) {
        self.folders.follow += 1;
        if let Some(path) = self.folders.cursor.take()
            && path != self.location
        {
            self.navigate(path, cx);
        }
        cx.notify();
    }

    /// The sidebar shows Places: the tree catches up when it's shown again.
    pub(super) fn folders_hidden(&mut self) {
        self.folders.revealed = None;
    }

    pub(super) fn toggle_folder(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if let Some(tree) = &mut self.folders.tree {
            tree.toggle(&dir);
        }
        self.load_folders(cx);
        cx.notify();
    }

    /// Folders were added, removed or renamed in the current folder (a watch event).
    pub(super) fn folders_changed(&mut self, cx: &mut Context<Self>) {
        if crate::sidebar_mode::get(cx) != SidebarMode::Folders {
            return;
        }
        if let Some(tree) = &mut self.folders.tree {
            tree.invalidate(&self.location);
            self.load_folders(cx);
        }
    }

    /// The hidden-item rules or a Ctrl+H choice changed: list every folder again.
    pub(super) fn folders_hidden_changed(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = &mut self.folders.tree else {
            return;
        };
        self.folders.generation += 1;
        tree.forget_loading();
        tree.invalidate_all();
        if crate::sidebar_mode::get(cx) == SidebarMode::Folders {
            self.load_folders(cx);
        }
    }

    /// How the tree lists `dir`: its own Ctrl+H choice, under the current rules.
    fn folder_opts(&self, dir: &std::path::Path, cx: &Context<Self>) -> ListOptions {
        ListOptions {
            show_hidden: crate::hidden::shown(dir, cx).unwrap_or(self.show_hidden),
            rules: crate::hidden::rules(cx),
        }
    }

    /// List the expanded folders the tree is waiting for, then probe their subfolders for
    /// chevrons (not on network mounts, where it would read every folder over the wire).
    fn load_folders(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = &mut self.folders.tree else {
            return;
        };
        let loads = tree.take_loads(&self.location);
        let generation = self.folders.generation;
        for dir in loads {
            let opts = self.folder_opts(&dir, cx);
            cx.spawn(async move |this, cx| {
                let listing = {
                    let dir = dir.clone();
                    cx.background_spawn(async move { list_subfolders(&dir, &opts) })
                        .await
                };
                let Ok(Some(probes)) = this.update(cx, |this, cx| {
                    if this.folders.generation != generation {
                        return None;
                    }
                    let tree = this.folders.tree.as_mut()?;
                    tree.set_listed(&dir, listing);
                    let unprobed = tree.unprobed(&dir);
                    let probes: Vec<_> = unprobed
                        .into_iter()
                        .map(|p| {
                            let opts = this.folder_opts(&p, cx);
                            (p, opts)
                        })
                        .collect();
                    // A folder on the way down may have just appeared.
                    this.load_folders(cx);
                    cx.notify();
                    Some(probes)
                }) else {
                    return;
                };
                if probes.is_empty() {
                    return;
                }
                let probed = {
                    let dir = dir.clone();
                    cx.background_spawn(async move {
                        if xx_core::fs::on_network_mount(&dir) {
                            return Vec::new();
                        }
                        probes
                            .into_iter()
                            .map(|(p, opts)| {
                                let has = has_subfolders(&p, &opts);
                                (p, has)
                            })
                            .collect::<Vec<_>>()
                    })
                    .await
                };
                let _ = this.update(cx, |this, cx| {
                    if this.folders.generation != generation {
                        return;
                    }
                    if let Some(tree) = &mut this.folders.tree {
                        tree.set_probed(&dir, &probed);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    /// F7 and the sidebar's switch: Places ↔ Folders, in every window.
    pub(super) fn toggle_sidebar_mode(cx: &mut Context<Self>) {
        let mode = crate::sidebar_mode::get(cx).toggled();
        crate::sidebar_mode::set(mode, cx);
        cx.notify();
    }

    /// Root the tree's Home somewhere else (tests).
    #[cfg(test)]
    pub(crate) fn set_folder_home(&mut self, home: PathBuf) {
        self.folders.tree = Some(FolderTree::new(home));
        self.folders.revealed = None;
    }

    /// Paths the Folders tree shows right now, depth-indented (tests).
    #[cfg(test)]
    pub(crate) fn folder_rows(&self) -> Vec<String> {
        self.folders
            .tree
            .as_ref()
            .map(|t| t.rows(&self.location))
            .unwrap_or_default()
            .iter()
            .map(|r| format!("{}{}", "  ".repeat(r.depth), r.label))
            .collect()
    }
}
