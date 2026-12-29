//! What the disk usage view does to items (plan-ncdu.md §8): the context menu, and trash,
//! delete, undo, rescan and skip. Nothing is trashed or deleted until a fresh `lstat` agrees
//! with the scan (`xx_du::verify`); trash goes through `xx-ops`' undo history, so Ctrl+Z puts
//! it back; the tree loses only the items that really went.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::scale::px;
use crate::shell::{cloud_note, locked_note};
use gpui::{
    AppContext, Context, Focusable, InteractiveElement, IntoElement, ParentElement, Pixels, Point,
    Styled, Window, div, prelude::FluentBuilder,
};
use mkit::button::{Button, Variant};
use mkit::context_menu::{CheckedChanged, ContextMenu, ItemSelected, MenuItem, OpenChanged};
use mkit::dialog::Dialog;
use xx_core::format_size;
use xx_du::{NodeId, SizeMode, Tree};

use super::{DiskUsageEvent, DiskUsageView};

#[derive(Clone)]
pub(super) struct CheckedSelection {
    ids: Vec<NodeId>,
    #[cfg(windows)]
    prepared: Vec<xx_ops::windows::delete::PreparedDiskUsageDelete>,
}

/// A folder itself, not a link to one.
fn is_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

impl DiskUsageView {
    /// The context menu for `paths` (a tile or a row) at `position`.
    pub(super) fn open_menu(
        &mut self,
        paths: Vec<PathBuf>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(first) = paths.first().cloned() else {
            return;
        };
        let is_dir = first.is_dir();
        let mut items = vec![MenuItem::new("open", "Open").icon("icons/file.svg")];
        if let Some(desktop) = cx.try_global::<crate::Desktop>().cloned() {
            let mime = desktop.mime.guess(&first, is_dir);
            let apps = crate::openers::menu_items(&first, &mime, cx);
            if !apps.is_empty() {
                items.push(
                    MenuItem::new("open-with", "Open with")
                        .icon("icons/grid.svg")
                        .submenu(apps),
                );
            }
        }
        items.extend([
            MenuItem::new(
                "reveal",
                if self.standalone {
                    "Show in file manager"
                } else {
                    "Show in xxplorer"
                },
            )
            .icon("icons/folder.svg")
            .shortcut(crate::words::pick("Ctrl+Alt+R", "")),
            MenuItem::new("terminal", "Open Terminal Here").icon("icons/terminal.svg"),
            MenuItem::new("copy-path", "Copy path").icon("icons/link.svg"),
            MenuItem::new("properties", crate::words::PROPERTIES),
            MenuItem::separator(),
            MenuItem::new(
                "rescan",
                if is_dir {
                    "Rescan this folder"
                } else {
                    "Rescan its folder"
                },
            ),
            MenuItem::new("exclude", "Skip in this session's scans"),
            MenuItem::separator(),
        ]);
        // A Clean up row whose project has a clean command installed.
        if let Some(command) = self
            .cleanup_row(&first)
            .filter(|c| c.folders == paths)
            .and_then(|c| c.command.as_ref())
        {
            items.push(
                MenuItem::new("clean-command", format!("Run “{}”…", command.label))
                    .icon("icons/terminal.svg"),
            );
        }
        items.extend(self.removal_items(&paths));
        let items = crate::keymap::mac_menu(items, cx);
        let menu = cx.new(|_| {
            ContextMenu::controlled(items, true)
                .min_width(240.)
                .anchor_at(position)
                .return_focus_to(&self.focus)
        });
        let picked = cx.subscribe_in(&menu, window, |v, _, ev: &ItemSelected, window, cx| {
            v.menu_picked(&ev.0, window, cx);
        });
        let checked = cx.subscribe_in(&menu, window, |v, _, ev: &CheckedChanged, window, cx| {
            v.menu_picked(&ev.0, window, cx);
        });
        let closed = cx.subscribe_in(&menu, window, |v, _, ev: &OpenChanged, window, cx| {
            if !ev.0 {
                v.close_menu(window, cx);
            }
        });
        let for_focus = menu.clone();
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let handle = for_focus.focus_handle(cx);
                window.focus(&handle, cx);
            });
        });
        self.menu = Some((menu, paths, [picked, checked, closed]));
        self.hover = None;
        cx.notify();
    }

    pub(super) fn removal_items(&self, paths: &[PathBuf]) -> [MenuItem; 2] {
        #[cfg(windows)]
        let disabled = !paths.iter().all(|path| {
            self.tree.as_ref().is_some_and(|tree| {
                tree.find(path)
                    .is_some_and(|id| xx_du::verify::check_displayed(tree, id).is_ok())
            })
        });
        #[cfg(unix)]
        let disabled = {
            let _ = paths;
            false
        };
        [
            MenuItem::new("trash", crate::words::MOVE_TO_TRASH)
                .icon("icons/trash.svg")
                .shortcut("Delete")
                .disabled(disabled),
            MenuItem::new("delete", "Delete permanently…")
                .shortcut("Shift+Delete")
                .disabled(disabled),
        ]
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn menu_picked(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self
            .menu
            .as_ref()
            .map(|(_, p, _)| p.clone())
            .unwrap_or_default();
        self.close_menu(window, cx);
        let Some(first) = paths.first().cloned() else {
            return;
        };
        match id {
            "open" => {
                if first.is_dir() {
                    self.zoom_in(first, cx);
                } else {
                    crate::shell::open_file(&first, cx);
                }
            }
            "reveal" => cx.emit(DiskUsageEvent::Reveal(first)),
            "properties" => cx.emit(DiskUsageEvent::Properties(first)),
            "terminal" => {
                let dir = if first.is_dir() {
                    first
                } else {
                    first.parent().map_or(first.clone(), Path::to_path_buf)
                };
                let terminal = crate::settings::terminal(cx);
                let task = cx.background_spawn(async move {
                    let token = xx_sys::activation::request_token("terminal");
                    crate::openers::open_terminal(&dir, terminal, token)
                });
                cx.spawn(async move |this, cx| {
                    if let Err(error) = task.await {
                        let _ = this.update(cx, |this, cx| {
                            this.notice(format!("Could not open terminal · {error}"), cx);
                        });
                    }
                })
                .detach();
            }
            "copy-path" => {
                let text = paths
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join("\n");
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                self.notice("Copied the path".into(), cx);
            }
            "rescan" => {
                let dir = if first.is_dir() {
                    first
                } else {
                    first.parent().map_or(first.clone(), Path::to_path_buf)
                };
                self.rescan_folder(dir, cx);
            }
            "exclude" => self.exclude(paths, cx),
            "trash" => self.trash(paths, window, cx),
            "delete" => self.confirm_delete(paths, window, cx),
            "clean-command" => self.confirm_command(paths, window, cx),
            other => {
                if let Some(app) = other.strip_prefix("with:") {
                    let cwd = first.parent().map(Path::to_path_buf);
                    crate::openers::open(app, paths, cwd, cx, |why, _| {
                        tracing::warn!("opening with an app: {why}");
                    });
                }
            }
        }
    }

    pub(super) fn notice(&mut self, text: String, cx: &mut Context<Self>) {
        self.notice = Some(text);
        cx.notify();
    }

    /// Each path's node, after checking it still is what the scan saw. On the first that
    /// isn't, says why and offers its folder for a rescan (§8).
    pub(super) fn checked(
        &mut self,
        paths: &[PathBuf],
        cx: &mut Context<Self>,
    ) -> Option<CheckedSelection> {
        let Some(tree) = self.tree.clone() else {
            self.notice("Wait for the scan to finish first".into(), cx);
            return None;
        };
        let mut selection = CheckedSelection {
            ids: Vec::with_capacity(paths.len()),
            #[cfg(windows)]
            prepared: Vec::with_capacity(paths.len()),
        };
        for p in paths {
            // The Mac's own folders (MAC-D8): refused before anything is asked.
            #[cfg(unix)]
            if cfg!(target_os = "macos") {
                let home = std::env::var_os("HOME").map(PathBuf::from);
                let bsd_flags = bsd_flags(p);
                if let Some(why) = xx_du::protect::protected(p, home.as_deref(), bsd_flags) {
                    let name = p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| p.display().to_string());
                    self.notice(format!("Nothing was changed: “{name}”: {why}."), cx);
                    return None;
                }
            }
            let found = tree.find(p);
            let problem = match found {
                None => Some("isn't in the scan".to_owned()),
                Some(id) => {
                    #[cfg(windows)]
                    let check = xx_du::verify::prepare_delete(&tree, id)
                        .map(|prepared| selection.prepared.push(prepared));
                    #[cfg(unix)]
                    let check = xx_du::verify::check(&tree, id);
                    check.err().map(|e| e.to_string())
                }
            };
            if let Some(why) = problem {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.stale = p.parent().map(Path::to_path_buf);
                self.notice(
                    format!("Nothing was changed: “{name}” {why}. Rescan its folder first."),
                    cx,
                );
                return None;
            }
            selection.ids.extend(found);
        }
        Some(selection)
    }

    /// Move `paths` to the Trash through `xx-ops` (undoable with Ctrl+Z), then drop from the
    /// tree what really went.
    pub(super) fn trash(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let Some(selection) = self.checked(&paths, cx) else {
            return;
        };
        let always = crate::settings::general(cx).confirm_trash;
        if cfg!(target_os = "linux") && !always {
            self.trash_checked(paths, selection, false, window, cx);
            return;
        }
        let task = cx.background_spawn(async move {
            let locked = xx_ops::locked_items(&paths).len();
            let no_trash = xx_ops::without_trash(&paths).len() == paths.len();
            let cloud = xx_sys::cloud::provider_of(&paths, &xx_desktop::xdg::home());
            (paths, locked, no_trash, cloud)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (paths, locked, no_trash, cloud) = task.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |v, cx| {
                    if no_trash {
                        v.notice(crate::words::bin("This disk has no Trash"), cx);
                        return v.confirm_delete(paths, window, cx);
                    }
                    let ask = crate::settings::general(cx).confirm_cloud_trash;
                    let cloud = cloud.filter(|_| ask);
                    if !always && locked == 0 && cloud.is_none() {
                        return v.trash_checked(paths, selection, false, window, cx);
                    }
                    v.confirm(
                        crate::words::bin(format!("Move {} to the Trash?", count(paths.len()))),
                        (locked_note(locked) + &cloud_note(cloud.as_deref(), paths.len()))
                            .trim_start()
                            .to_owned(),
                        crate::words::MOVE_TO_TRASH.into(),
                        window,
                        cx,
                        move |v, window, cx| {
                            v.trash_checked(
                                paths.clone(),
                                selection.clone(),
                                locked > 0,
                                window,
                                cx,
                            )
                        },
                    );
                });
            });
        })
        .detach();
    }

    /// `unlock`: the user was asked about the locked items and agreed.
    fn trash_checked(
        &mut self,
        paths: Vec<PathBuf>,
        selection: CheckedSelection,
        unlock: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cleanup = self.cleanup_row(&paths[0]).is_some();
        let Some(task) = self.remove(&paths, selection, true, unlock, cx) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let Ok(removed) = task.recv().await else {
                return;
            };
            let errors = removed.errors;
            let _ = this.update_in(cx, |v, window, cx| {
                // Linux says so only once it is tried; a Mac was asked before.
                if errors.len() == paths.len() && errors.iter().all(|e| e.is::<xx_ops::NoTrash>()) {
                    v.notice(crate::words::bin("This disk has no Trash"), cx);
                    return v.confirm_delete(paths, window, cx);
                }
                let (gone, bytes) = v.remove_gone(&paths);
                v.last_trashed = gone.clone();
                let undo =
                    crate::keymap::name_of("DiskUsageUndo", crate::words::pick("Ctrl+Z", ""), cx);
                let mut text = if removed.cancelled {
                    "Stopped · ".to_owned()
                } else {
                    String::new()
                };
                text.push_str(&crate::words::bin(format!(
                    "Moved {} to the Trash ({}) · {undo} puts {} back",
                    count(gone.len()),
                    format_size(bytes),
                    if gone.len() == 1 { "it" } else { "them" }
                )));
                if cleanup && !gone.is_empty() {
                    text.push_str(&crate::words::bin(
                        " · the space comes back when the Trash is emptied",
                    ));
                }
                if let Some(e) = errors.first() {
                    text.push_str(&format!(" · {} failed: {e:#}", errors.len()));
                }
                v.notice(text, cx);
                v.tree_changed(cx);
            });
        })
        .detach();
    }

    pub(super) fn confirm_delete(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(selection) = self.checked(&paths, cx) else {
            return;
        };
        let tree = self.tree.clone().expect("checked() needs the tree");
        let bytes: u64 = selection
            .ids
            .iter()
            .map(|&id| tree.size(id, SizeMode::Allocated))
            .sum();
        let items: u64 = selection.ids.iter().map(|&id| tree.items(id) + 1).sum();
        let title = format!("Delete {} permanently?", count(paths.len()));
        let text = format!(
            "{} in {} will be gone for good: this can't be undone.",
            format_size(bytes),
            if items == 1 {
                "1 item".to_owned()
            } else {
                format!("{items} items")
            }
        );
        if cfg!(target_os = "linux") {
            self.confirm(title, text, "Delete".into(), window, cx, move |v, _, cx| {
                v.delete(paths.clone(), selection.clone(), false, cx)
            });
            return;
        }
        let task = cx.background_spawn(async move {
            // What can't be read is reported when deleting it fails.
            let locked: usize = paths
                .iter()
                .filter_map(|path| xx_ops::ErasePlan::prepare(path).ok())
                .map(|plan| plan.locked())
                .sum();
            let cloud = xx_sys::cloud::provider_of(&paths, &xx_desktop::xdg::home());
            (paths, locked, cloud)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (paths, locked, cloud) = task.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |v, cx| {
                    let text =
                        text + &locked_note(locked) + &cloud_note(cloud.as_deref(), paths.len());
                    v.confirm(title, text, "Delete".into(), window, cx, move |v, _, cx| {
                        v.delete(paths.clone(), selection.clone(), locked > 0, cx)
                    });
                });
            });
        })
        .detach();
    }

    /// Ask before running a Clean up row's clean command: like a permanent delete, it can't
    /// be undone.
    fn confirm_command(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(command) = self.cleanup_row(&paths[0]).and_then(|c| c.command.clone()) else {
            return;
        };
        let Some(selection) = self.checked(&paths, cx) else {
            return;
        };
        let tree = self.tree.clone().expect("checked() needs the tree");
        let bytes: u64 = selection
            .ids
            .iter()
            .map(|&id| tree.size(id, SizeMode::Allocated))
            .sum();
        let title = format!("Run “{}”?", command.label);
        let text = crate::words::bin(format!(
            "It deletes what’s in {} ({}) for good: this can't be undone. \
             Move to Trash keeps it until the Trash is emptied.",
            crate::shell::tilde(&paths[0]),
            format_size(bytes),
        ));
        self.confirm(
            title,
            text,
            format!("Run {}", command.label),
            window,
            cx,
            move |v, _, cx| v.run_command(paths.clone(), cx),
        );
    }

    /// A dialog with `text`, Cancel and a destructive `action` button that calls `on_yes`.
    fn confirm(
        &mut self,
        title: String,
        text: String,
        action: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_yes: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let on_yes = std::rc::Rc::new(on_yes);
        let this = cx.weak_entity();
        let dialog = cx.new(move |cx| {
            let mut d = Dialog::with_content(title, move || {
                let (yes, no) = (this.clone(), this.clone());
                let on_yes = on_yes.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .w(px(420.))
                    .child(crate::widgets::read_aloud("question", text.clone()))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("Cancel")
                                    .id(0)
                                    .variant(Variant::Outline)
                                    .on_activate(move |_, cx| {
                                        let _ = no.update(cx, |v, cx| {
                                            v.confirm = None;
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new(action.clone())
                                    .id(1)
                                    .variant(Variant::Destructive)
                                    .on_activate(move |window, cx| {
                                        let on_yes = on_yes.clone();
                                        let _ = yes.update(cx, |v, cx| {
                                            v.confirm = None;
                                            on_yes(v, window, cx);
                                        });
                                    }),
                            ),
                    )
            });
            d.set_open(true, cx);
            d
        });
        let closed = cx.subscribe_in(
            &dialog,
            window,
            |v, _, ev: &mkit::dialog::OpenChanged, _, cx| {
                if !ev.0 {
                    v.confirm = None;
                    cx.notify();
                }
            },
        );
        self.confirm = Some((dialog, closed));
        cx.notify();
    }

    /// Run a Clean up row's clean command, then rescan the folder above it to show what went.
    fn run_command(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(command) = self.cleanup_row(&paths[0]).and_then(|c| c.command.clone()) else {
            return;
        };
        // Checked again: time passed while the dialog was open.
        if self.checked(&paths, cx).is_none() {
            return;
        }
        let Some(dir) = paths[0].parent().map(Path::to_path_buf) else {
            return;
        };
        self.notice(format!("Running {}…", command.label), cx);
        let label = command.label;
        let task = cx.background_spawn(async move { command.run() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| match result {
                Ok(()) => v.rescan_folder_then(dir, Some(format!("Ran {label}")), true, cx),
                Err(e) => {
                    v.notice(format!("{label} failed: {e}"), cx);
                    // It may have deleted part of it.
                    v.rescan_folder_then(dir, None, false, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn delete(
        &mut self,
        paths: Vec<PathBuf>,
        selection: CheckedSelection,
        unlock: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(task) = self.remove(&paths, selection, false, unlock, cx) else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let Ok(removed) = task.recv().await else {
                return;
            };
            let errors = removed.errors;
            let _ = this.update(cx, |v, cx| {
                let (gone, bytes) = v.remove_gone(&paths);
                let mut text = format!("Deleted {} ({})", count(gone.len()), format_size(bytes));
                if removed.cancelled {
                    // Folders are counted as they are entered, so it can be a few less.
                    text = match removed.entries {
                        0 => "Stopped · nothing was deleted".into(),
                        n => format!(
                            "Stopped · about {} files and folders are gone for good",
                            xx_core::entry::format_count(n)
                        ),
                    };
                }
                if let Some(e) = errors.first() {
                    text.push_str(&format!(" · {} failed: {e:#}", errors.len()));
                }
                v.notice(text, cx);
                v.tree_changed(cx);
                // Part of a folder that is still there may have gone.
                if removed.cancelled || !errors.is_empty() {
                    for folder in paths
                        .into_iter()
                        .filter(|p| !gone.contains(p) && is_folder(p))
                    {
                        v.rescan_folder_then(folder, None, false, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Start the job that removes `paths`; its card shows how far it is.
    fn remove(
        &mut self,
        paths: &[PathBuf],
        selection: CheckedSelection,
        trash: bool,
        unlock: bool,
        cx: &mut Context<Self>,
    ) -> Option<async_channel::Receiver<xx_ops::Removed>> {
        // Windows keeps the original stamps and rechecks them at the point of removal.
        #[cfg(unix)]
        {
            drop(selection);
            self.checked(paths, cx)?;
        }
        let entries = self.tree.as_ref().map_or(0, |tree| {
            paths
                .iter()
                .filter_map(|path| tree.find(path))
                .map(|id| tree.items(id) + 1)
                .sum()
        });
        self.notice = None;
        Some(crate::operations::enqueue_remove(
            crate::operations::RemoveRequest {
                paths: paths.to_vec(),
                #[cfg(windows)]
                checked: selection.prepared,
                trash,
                unlock,
                entries,
            },
            cx,
        ))
    }

    /// Ctrl+Z: undo the last file operation (here, a trash), then rescan where it came back.
    pub(super) fn undo(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async move {
            let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
            let trash = xx_ops::Trash::system(&xx_desktop::xdg::data_home());
            history.undo(&trash)
        });
        let folders: Vec<PathBuf> = std::mem::take(&mut self.last_trashed)
            .iter()
            .filter_map(|p| p.parent().map(Path::to_path_buf))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| {
                v.notice(crate::shell::undo_notice(&result), cx);
                crate::shell::trash_changed(cx);
                for f in folders {
                    v.rescan_folder(f, cx);
                }
            });
        })
        .detach();
    }

    /// Scan `dir` again and put the result in place of its old contents (§3.4).
    pub(super) fn rescan_folder(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.rescan_folder_then(dir, Some("Rescanned".into()), false, cx);
    }

    /// [`rescan_folder`](Self::rescan_folder), then say `done` (`None`: leave the notice as it
    /// is), with how much space `dir` lost if `show_freed`.
    pub(super) fn rescan_folder_then(
        &mut self,
        dir: PathBuf,
        done: Option<String>,
        show_freed: bool,
        cx: &mut Context<Self>,
    ) {
        #[cfg(unix)]
        self.rescan_part(dir, done, show_freed, cx);
        // A folder put into a scan made earlier would count its hard links a second time.
        #[cfg(windows)]
        {
            let _ = (dir, show_freed);
            self.rescan(cx);
            if let Some(done) = done {
                self.notice(done, cx);
            }
        }
    }

    #[cfg(unix)]
    fn rescan_part(
        &mut self,
        dir: PathBuf,
        done: Option<String>,
        show_freed: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(tree) = self.tree.clone() else {
            return;
        };
        let Some(id) = tree.find(&dir).filter(|&id| tree.is_dir(id)) else {
            // Gone, or never scanned: the whole tree is the only honest answer.
            self.rescan(cx);
            return;
        };
        let opts = self.scan_options(cx);
        let before = tree.size(id, SizeMode::Allocated);
        if done.is_some() {
            self.notice(format!("Rescanning {}…", dir.display()), cx);
        }
        let task = cx.background_spawn(async move {
            let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
            xx_du::scan_path(&dir, &opts, &cancel, |_, _| {})
        });
        cx.spawn(async move |this, cx| {
            let sub = task.await;
            let _ = this.update(cx, |v, cx| {
                if let Some(tree) = v.tree.as_mut() {
                    Arc::make_mut(tree).graft(id, &sub);
                }
                v.stale = None;
                if let Some(done) = done {
                    let after = sub.size(xx_du::ROOT, SizeMode::Allocated);
                    let text = match before.checked_sub(after).filter(|&b| b > 0) {
                        Some(freed) if show_freed => {
                            format!("{done} · freed {}", format_size(freed))
                        }
                        _ => done,
                    };
                    v.notice(text, cx);
                }
                v.tree_changed(cx);
            });
        })
        .detach();
    }

    /// Skip `paths` in this session's scans (a path glob each), and take them out of the map
    /// now.
    pub(super) fn exclude(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.as_mut() else {
            return;
        };
        let t = Arc::make_mut(tree);
        for p in &paths {
            self.session_excludes.push(glob_escape(p));
            if let Some(id) = t.find(p) {
                t.remove(id);
            }
        }
        self.notice(
            format!("Skipping {} until xxplorer restarts", count(paths.len())),
            cx,
        );
        self.tree_changed(cx);
    }

    /// Take out of the tree every path that's really gone; their count and size.
    fn remove_gone(&mut self, paths: &[PathBuf]) -> (Vec<PathBuf>, u64) {
        let Some(tree) = self.tree.as_mut() else {
            return (Vec::new(), 0);
        };
        let gone: Vec<PathBuf> = paths
            .iter()
            .filter(|p| std::fs::symlink_metadata(p).is_err())
            .cloned()
            .collect();
        let t: &mut Tree = Arc::make_mut(tree);
        let mut bytes = 0;
        for p in &gone {
            if let Some(id) = t.find(p) {
                bytes += t.size(id, SizeMode::Allocated);
                t.remove(id);
            }
        }
        if self
            .selected
            .as_ref()
            .is_some_and(|s| gone.iter().any(|g| s.starts_with(g)))
        {
            self.selected = None;
        }
        (gone, bytes)
    }

    /// The tree changed under the view: totals, free space, the map and `Locations`.
    pub(super) fn tree_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(tree) = &self.tree {
            self.progress.allocated = tree.size(xx_du::ROOT, SizeMode::Allocated);
            self.progress.apparent = tree.size(xx_du::ROOT, SizeMode::Apparent);
            self.progress.items = tree.items(xx_du::ROOT);
        }
        self.free = free_space(&self.root);
        self.watch_shown(cx);
        self.rebuild(cx);
        self.publish(cx);
        cx.notify();
    }

    pub(super) fn render_overlays(&self, window: &Window) -> impl IntoElement + use<> {
        let viewport = window.viewport_size();
        // Over the view: a dialog is centred in what holds it, and in the column this has no height.
        div()
            .absolute()
            .inset_0()
            // mkit's menu doesn't occlude what's beneath it: without this, a click on an item
            // would also land on the tile under it (as the shell's menus do it, B12).
            .when(self.menu.is_some(), |d| {
                d.child(
                    gpui::deferred(
                        gpui::anchored()
                            .position_mode(gpui::AnchoredPositionMode::Window)
                            .position(Point::default())
                            .child(
                                div()
                                    .id("du-menu-backdrop")
                                    .w(viewport.width)
                                    .h(viewport.height)
                                    .occlude(),
                            ),
                    )
                    .with_priority(mkit::core::overlay::layer::POPOVER - 1),
                )
            })
            .children(self.menu.as_ref().map(|(m, _, _)| m.clone()))
            .children(
                self.confirm
                    .as_ref()
                    .map(|(d, _)| crate::shell::properties::overlay(d.clone())),
            )
    }
}

fn count(n: usize) -> String {
    if n == 1 {
        "1 item".into()
    } else {
        format!("{n} items")
    }
}

/// A path as a glob that matches only itself.
pub(super) fn glob_escape(p: &Path) -> String {
    let mut out = String::new();
    for ch in p.to_string_lossy().chars() {
        if matches!(ch, '*' | '?' | '[' | ']') {
            out.push('[');
            out.push(ch);
            out.push(']');
        } else {
            out.push(ch);
        }
    }
    out
}

/// A path's BSD flags (`st_flags`), without following a symlink; 0 off macOS.
#[cfg(unix)]
fn bsd_flags(path: &Path) -> u32 {
    #[cfg(target_os = "macos")]
    {
        use std::os::darwin::fs::MetadataExt;
        std::fs::symlink_metadata(path).map_or(0, |m| m.st_flags())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        0
    }
}

/// Free bytes on the filesystem holding `path`.
pub(super) fn free_space(path: &Path) -> Option<u64> {
    xx_core::fs::free_space(path).ok().map(|(free, _)| free)
}
