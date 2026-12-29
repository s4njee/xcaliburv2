//! File operation commands and their dialogs.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::scale::px;
use gpui::{
    AnyElement, App, Context, Entity, Focusable, Global, ParentElement, Styled, Subscription,
    Window, div, prelude::*,
};
use mkit::button::{Button, Size as ButtonSize, Variant};
use mkit::checkbox::Checkbox;
use mkit::context_menu::MenuItem;
use mkit::dialog::{Dialog, OpenChanged};
use mkit::text_field::TextField;

use super::Shell;
use super::pairs::{self, Then};
use super::typed_name::{editable_name, parse_name, replaced};
use crate::operations::Template;
use crate::operations::admin::{self, Again};
use crate::theme::Palette;
use xx_core::access::Need;
use xx_sys::feedback::Sound;

/// Key context for a form whose Enter submits it (file-operation prompts, the Extract
/// dialog's password).
pub(crate) const CONTEXT: &str = "FileOperationDialog";

gpui::actions!(xxplorer, [AcceptFileOperation]);

pub(super) fn key_bindings() -> [gpui::KeyBinding; 1] {
    [gpui::KeyBinding::new(
        "enter",
        AcceptFileOperation,
        Some(CONTEXT),
    )]
}

pub(super) struct Prompt {
    pub dialog: Entity<Dialog>,
    /// Drawn over the whole window rather than the pane.
    pub window_wide: bool,
    _dismissed: Vec<Subscription>,
}

#[derive(Clone)]
enum Intent {
    Folder(PathBuf),
    /// Paste from another computer into this folder (LAB-12).
    PasteFrom(PathBuf),
    ServerTrust {
        server: xx_sys::network::Server,
        key: Box<xx_sys::network::sftp::HostKey>,
        credentials: Option<xx_sys::network::Credentials>,
        destination: super::network::ConnectDestination,
    },
    Archive {
        action: xx_ops::archive::Action,
        directory: PathBuf,
        name: OsString,
    },
    File {
        directory: PathBuf,
        template: Option<Template>,
    },
    Rename {
        directory: PathBuf,
        path: PathBuf,
    },
    /// Point a symbolic link elsewhere (V4).
    Repoint(PathBuf),
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    BatchRename {
        directory: PathBuf,
        paths: Vec<PathBuf>,
    },
    /// Move to the Trash, when `[confirm] trash` asks first (S8),
    /// or when some of them are `locked`, which always asks.
    /// `cloud`: the provider that has some of them, so they go from every device.
    Trash {
        paths: Vec<PathBuf>,
        locked: Vec<PathBuf>,
        cloud: Option<String>,
    },
    /// `locked` counts the locked items, also those inside folders. `no_trash`: they were to be
    /// trashed, but their disk has no Trash, so this always asks.
    Delete {
        plans: Vec<xx_ops::ErasePlan>,
        locked: usize,
        no_trash: bool,
        cloud: Option<String>,
    },
    DeleteTrash {
        entries: Vec<xx_ops::TrashEntry>,
        empty: bool,
        locked: usize,
    },
    /// Dolphin's Edit… on a Places entry: its label and location (B12).
    EditPlace(xx_desktop::places::Place),
    /// Create New ▸ Link to File or Folder… (`url` false) or Link to Location (URL)… (B11).
    Link {
        directory: PathBuf,
        url: bool,
    },
    /// An alias whose original can't be found (MAC-F10).
    BrokenAlias(PathBuf),
    /// LUKS passphrase for a udisks2 block (masked; passed straight to udisks2). Windows asks for
    /// BitLocker's itself.
    #[cfg_attr(windows, allow(dead_code))]
    Unlock {
        block: String,
        label: String,
    },
    /// A disk image to make from a folder (MAC-D7).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    DiskImage {
        folder: PathBuf,
        format: xx_sys::images::Format,
    },
    /// An encrypted disk image the system didn't ask about (MAC-D2).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    UnlockImage(PathBuf),
    /// A drive's filesystem label (research.md "Rename the drive label").
    RenameDrive {
        block: String,
        label: String,
        fs: xx_sys::format::Filesystem,
        mount: Option<PathBuf>,
    },
    /// A new tag for the selected items (M7).
    NewTag(Vec<PathBuf>),
    /// Moving or trashing `paths` leaves `others` behind (MAC-Q6).
    Halves {
        paths: Vec<PathBuf>,
        others: Vec<PathBuf>,
        then: Then,
    },
    /// A folder to add to the Gallery (2026-12-03).
    GalleryFolder,
    /// Name the search on screen and keep it in the sidebar (M7).
    SaveSearch {
        folder: PathBuf,
        query: String,
    },
    /// Name a library that starts with this folder (V18).
    NewLibrary(PathBuf),
}

struct TrashChanged;
impl Global for TrashChanged {}

/// Trash's contents changed (an undo moved things in or out): Trash views reload.
pub(crate) fn trash_changed(cx: &mut App) {
    cx.set_global(TrashChanged);
    crate::trash_limits::apply(cx);
}

/// Items past Dolphin's limits are gone (S9): only the listings change.
pub(crate) fn trash_emptied_some(cx: &mut App) {
    cx.set_global(TrashChanged);
}

/// A rename finished cleanly in this folder (UI-32): the pane that started it offers Undo.
struct RenameFinished(PathBuf);
impl Global for RenameFinished {}

pub(crate) fn rename_finished(folder: PathBuf, cx: &mut App) {
    cx.set_global(RenameFinished(folder));
}

/// "Renamed “a.txt” to “b.txt”", or "Renamed 3 items".
fn renamed_words(mappings: &[(PathBuf, OsString)]) -> String {
    match mappings {
        [(path, name)] => format!(
            "Renamed “{}” to “{}”",
            path.file_name().unwrap_or_default().to_string_lossy(),
            name.to_string_lossy()
        ),
        _ => format!(
            "Renamed {} items",
            xx_core::format_count(mappings.len() as u64)
        ),
    }
}

/// What an undo did, for the status bar or a finished job's card.
pub(crate) fn undo_notice(result: &anyhow::Result<Option<usize>>) -> String {
    match result {
        Ok(Some(1)) => "Undid the last file operation".into(),
        Ok(Some(count)) => format!("Undid the last file operation for {count} items"),
        Ok(None) => "No file operation to undo".into(),
        Err(error) => format!("Could not undo · {error:#}"),
    }
}

pub(crate) fn redo_notice(result: &anyhow::Result<Option<usize>>) -> String {
    match result {
        Ok(Some(1)) => "Redid the last undone file operation".into(),
        Ok(Some(count)) => format!("Redid the last undone file operation for {count} items"),
        Ok(None) => "No undone file operation to redo".into(),
        Err(error) => format!("Could not redo · {error:#}. Nothing was changed"),
    }
}

/// "Don't ask again" was ticked (the checkbox's value comes last): turn that confirmation
/// off in config.toml (S8).
fn dont_ask_again(
    values: &[String],
    change: impl FnOnce(&mut xx_core::config::GeneralPrefs),
    cx: &mut App,
) {
    if values.last().map(String::as_str) != Some("true") {
        return;
    }
    let mut prefs = crate::settings::general(cx);
    change(&mut prefs);
    let task = crate::settings::set_general(prefs, cx);
    cx.background_spawn(async move {
        if let Err(error) = task.await {
            tracing::warn!("saving a confirmation setting: {error}");
        }
    })
    .detach();
}

const TAGS_SHOWN: &str = crate::words::on_windows(
    "Tags show in the sidebar.",
    crate::words::pick(
        "Tags show in the sidebar and in Dolphin.",
        "Tags show in the sidebar and in Finder.",
    ),
);

impl Shell {
    pub(super) fn prompt_server_trust(
        &mut self,
        server: xx_sys::network::Server,
        key: xx_sys::network::sftp::HostKey,
        credentials: Option<xx_sys::network::Credentials>,
        destination: super::network::ConnectDestination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt(
            Intent::ServerTrust {
                server,
                key: Box::new(key),
                credentials,
                destination,
            },
            window,
            cx,
        );
    }

    pub(super) fn prompt_compress(
        &mut self,
        sources: Vec<PathBuf>,
        format: xx_ops::archive::Format,
        mac: xx_ops::archive::MacMetadata,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if sources.is_empty() {
            return;
        }
        let mut name = if sources.len() == 1 {
            sources[0]
                .file_name()
                .unwrap_or(OsStr::new("Archive"))
                .to_owned()
        } else {
            OsString::from("Archive")
        };
        name.push(".");
        name.push(format.extension());
        let directory = self.folder_of(sources.iter().map(PathBuf::as_path));
        self.prompt(
            Intent::Archive {
                action: xx_ops::archive::Action::Compress {
                    sources,
                    format,
                    mac,
                },
                directory,
                name,
            },
            window,
            cx,
        );
    }

    pub(crate) fn is_trash(&self) -> bool {
        self.location == xx_desktop::places::trash_files_dir()
    }

    /// Rename through the operations panel, and say so with Undo once it's done (UI-32).
    pub(super) fn rename_with_undo(
        &mut self,
        directory: PathBuf,
        mappings: Vec<(PathBuf, OsString)>,
        cx: &mut Context<Self>,
    ) {
        if self.drafting(cx) {
            self.draft_rename(mappings, cx);
            return;
        }
        self.rename_note = Some((directory.clone(), renamed_words(&mappings)));
        crate::operations::rename(directory, mappings, cx);
    }

    pub(super) fn observe_renames(cx: &mut Context<Self>) {
        cx.observe_global::<RenameFinished>(|this, cx| {
            let folder = &cx.global::<RenameFinished>().0;
            let Some((_, text)) = this.rename_note.take_if(|(dir, _)| dir == folder) else {
                return;
            };
            let last = cx.background_spawn(async {
                xx_ops::UndoHistory::new(crate::operations::job_directory()).last_operation()
            });
            cx.spawn(async move |this, cx| {
                let last = last.await;
                let _ = this.update(cx, |this, cx| match last {
                    Ok(Some(last)) => this.status_undoable(text, last, cx),
                    _ => this.status_confirm(text, cx),
                });
            })
            .detach();
        })
        .detach();
    }

    pub(super) fn observe_trash(cx: &mut Context<Self>) {
        cx.observe_global::<TrashChanged>(|this, cx| {
            if this.visible && this.is_trash() {
                this.load(this.location.clone(), this.selected_paths(), cx);
            }
        })
        .detach();
    }

    pub(super) fn list_trash(&mut self, generation: u64, cx: &mut Context<Self>) {
        let data = xx_desktop::xdg::data_home();
        let mime = cx.try_global::<crate::Desktop>().map(|d| d.mime.clone());
        let task = cx.background_spawn(async move {
            let trash = xx_ops::Trash::system(&data);
            let old = trash.old_items().map_or(0, |items| items.len());
            let items = match trash.entries() {
                Ok(items) => items,
                Err(error) => return (Err(error), old),
            };
            let mut folders = Vec::new();
            let mut entries = Vec::new();
            for item in items {
                let Some(mut entry) = xx_core::fs::stat_entry(&item.path) else {
                    continue;
                };
                if let Some(parent) = item.path.parent() {
                    folders.push(parent.to_owned());
                }
                super::annotate(&mut entry, mime.as_deref());
                if let Some(name) = item.original.as_deref().and_then(Path::file_name) {
                    entry.display_name = name.to_string_lossy().into_owned();
                }
                entry.trash = Some(Box::new(xx_core::entry::TrashInfo::new(
                    item.original.unwrap_or_default(),
                    &item.deletion_date,
                )));
                entries.push(entry);
            }
            let home = xx_desktop::places::trash_files_dir();
            if home.is_dir() {
                folders.push(home);
            }
            folders.sort();
            folders.dedup();
            (Ok::<_, anyhow::Error>((entries, folders)), old)
        });
        cx.spawn(async move |this, cx| {
            let (result, old) = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.listing.loading = false;
                this.old_trash = old;
                match result {
                    Ok((entries, folders)) => {
                        if let Some(watcher) = &mut this.watcher {
                            watcher.set_dirs(folders.iter().map(PathBuf::as_path));
                        }
                        this.listing.add_batch(entries);
                        this.apply_pending_select();
                    }
                    Err(error) => {
                        let location = this.location.clone();
                        let kind = if error.is::<xx_ops::TrashHidden>() {
                            xx_core::problem::Kind::TrashHidden
                        } else {
                            xx_core::problem::Kind::Failed(format!("{error:#}"))
                        };
                        this.set_problem(xx_core::problem::Problem::new(kind, location), cx)
                    }
                }
                this.pending_select.clear();
                this.publish(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn creation_menu(cx: &App) -> Vec<MenuItem> {
        let mut choices = vec![MenuItem::new("new-file", "Empty file")];
        choices.extend(
            crate::operations::templates(cx)
                .iter()
                .enumerate()
                .map(|(index, template)| {
                    MenuItem::new(format!("template:{index}"), template.label())
                }),
        );
        // Dolphin's Create New ends with links (B11).
        choices.push(MenuItem::separator());
        choices.push(MenuItem::new("new-link", "Link to file or folder…"));
        choices.push(MenuItem::new("new-url-link", "Link to location (URL)…"));
        vec![
            MenuItem::new("new-folder", "New folder…")
                .shortcut(crate::words::pick("Ctrl+Shift+N", "")),
            MenuItem::new("new-file-menu", "New file").submenu(choices),
        ]
    }

    /// Offers to move what is left in xxplorer's old Trash, once, to the system's.
    pub(super) fn render_old_trash(
        &self,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.is_trash() || self.old_trash == 0 {
            return None;
        }
        let text = match self.old_trash {
            1 => "1 item is in xxplorer's old Trash, which Finder can't see.".to_owned(),
            n => format!("{n} items are in xxplorer's old Trash, which Finder can't see."),
        };
        Some(
            div()
                .id("old-trash-bar")
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(44.))
                .px(px(12.))
                .border_b_1()
                .border_color(p.border)
                .child(div().flex_1().min_w_0().child(text))
                .child(
                    Button::new("Move to the Trash")
                        .id(1)
                        .size(ButtonSize::Small)
                        .variant(Variant::Outline)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.old_trash = 0;
                            this.run_trash(TrashCommand::AdoptOld, false, None, cx);
                        })),
                )
                .into_any_element(),
        )
    }

    /// The bar at the top of Trash (B8), as Dolphin has: what's here, Restore for the selection
    /// and Empty Trash.
    pub(super) fn render_trash_bar(
        &self,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.is_trash() || self.listing_blocked() {
            return None;
        }
        let total = self.listing.total_len();
        let selected = self.listing.selection_len();
        let summary = match (total, selected) {
            (0, _) => crate::words::bin("Trash is empty"),
            (n, 0) => crate::words::bin(format!(
                "{n} {} in Trash",
                if n == 1 { "item" } else { "items" }
            )),
            (n, s) => format!("{s} of {n} selected"),
        };
        Some(
            div()
                .id("trash-bar")
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(44.))
                .px(px(12.))
                .border_b_1()
                .border_color(p.border)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(p.text_muted)
                        .child(summary),
                )
                .child(
                    Button::new("Restore")
                        .id(1)
                        .size(ButtonSize::Small)
                        .variant(Variant::Outline)
                        .disabled(selected == 0)
                        .on_click(cx.listener(|this, _, _, cx| {
                            let targets = this.selected_paths();
                            this.restore_trash(targets, cx);
                        })),
                )
                .child(
                    Button::new(crate::words::bin("Empty Trash…"))
                        .id(2)
                        .size(ButtonSize::Small)
                        .variant(Variant::Destructive)
                        .disabled(total == 0)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.confirm_empty_trash(window, cx);
                        })),
                )
                .into_any_element(),
        )
    }

    pub(super) fn trash_menu(&self, selected: bool) -> Vec<MenuItem> {
        let mut items = Vec::new();
        if selected {
            items.push(MenuItem::new("restore-trash", "Restore"));
            items.push(MenuItem::separator());
            items.push(
                MenuItem::new("delete-permanent", "Delete permanently…")
                    .icon("icons/trash.svg")
                    .destructive(true),
            );
        }
        items.push(
            MenuItem::new("empty-trash", crate::words::bin("Empty Trash…"))
                .destructive(true)
                .disabled(self.listing.total_len() == 0),
        );
        items
    }

    /// On a read-only share (N6) or drive (MAC-E9), or where macOS lets nobody change anything (MAC-F9), say so
    /// instead of asking for a name that can't be used.
    pub(super) fn refused(
        &mut self,
        path: &Path,
        need: xx_core::access::Need,
        cx: &mut Context<Self>,
    ) -> bool {
        let reason = crate::volumes::read_only_reason(path, cx)
            .or_else(|| xx_core::access::refused_by_system(path, need));
        let refused = reason.is_some();
        if let Some(reason) = reason {
            self.status_notice(reason, cx);
        }
        refused
    }

    pub(super) fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A drafted folder may be one only the draft has: the draft checks it.
        if !self.is_trash()
            && (self.drafting(cx) || !self.refused(&self.location.clone(), Need::Create, cx))
        {
            self.prompt(Intent::Folder(self.location.clone()), window, cx);
        }
    }

    /// Finder's New Folder with Selection (⌃⌘N): the selected items move into a folder made
    /// for them here, which is then named.
    pub(super) fn folder_with_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.selected_paths();
        let here = self.folder_of(items.iter().map(PathBuf::as_path));
        if !items.is_empty() && !self.is_trash() && self.drafting(cx) {
            self.draft_folder_with_selection(items, cx);
            return;
        }
        if items.is_empty()
            || self.is_trash()
            || self.is_searching()
            || self.refused(&here, Need::Create, cx)
            || (items.iter()).any(|path| self.refused(path, Need::Remove, cx))
        {
            return;
        }
        let source = here.clone();
        let task = cx.background_spawn(async move {
            let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
            let names = std::iter::once("New Folder With Items".to_owned())
                .chain((2..100).map(|n| format!("New Folder With Items {n}")));
            for name in names {
                if std::fs::symlink_metadata(source.join(&name)).is_err() {
                    return history.make_folder_for_items(&source, OsStr::new(&name));
                }
            }
            anyhow::bail!("there are too many folders with that name")
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |shell, window, cx| match result {
                // V3: then rename it, once what was selected has moved in. A move that waits
                // behind other jobs for more than a few seconds leaves the name as it is.
                Ok(folder) => {
                    shell.move_files(items.clone(), folder.clone(), window, cx);
                    if shell.location == here {
                        shell.load(here, vec![folder.clone()], cx);
                        shell.rename_when_listed(folder, items, window, cx);
                    }
                }
                Err(error) => {
                    shell.status_notice(format!("Could not create a folder · {error:#}"), cx)
                }
            });
        })
        .detach();
    }

    pub(super) fn new_file(
        &mut self,
        template: Option<Template>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_trash() && !self.refused(&self.location.clone(), Need::Create, cx) {
            self.prompt(
                Intent::File {
                    directory: self.location.clone(),
                    template,
                },
                window,
                cx,
            );
        }
    }

    pub(super) fn rename_items(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_trash()
            || (!self.drafting(cx)
                && (paths.iter()).any(|path| self.refused(path, Need::Remove, cx)))
        {
            return;
        }
        match paths.as_slice() {
            [] => {}
            [path] => self.start_rename(path.clone(), window, cx),
            // One job renames in one folder.
            _ if self.listing.has_open()
                && !(paths.iter()).all(|p| p.parent() == paths[0].parent()) =>
            {
                self.status_notice("Rename items from one folder at a time".into(), cx)
            }
            #[cfg(target_os = "macos")]
            _ => self.prompt_batch_rename(paths, window, cx),
            #[cfg(not(target_os = "macos"))]
            _ => self.prompt(
                Intent::BatchRename {
                    directory: self.folder_of(paths.iter().map(PathBuf::as_path)),
                    paths,
                },
                window,
                cx,
            ),
        }
    }

    /// Rename one item as Settings says (S21): in the view, or in the dialog, which is also
    /// what an item that can't be edited in the view gets.
    pub(super) fn start_rename(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inline = crate::settings::general(cx).rename == xx_core::config::RenameStyle::Inline;
        if inline && self.begin_inline_rename(path.clone(), window, cx) {
            return;
        }
        self.prompt(
            Intent::Rename {
                directory: self.folder_of([path.as_path()]),
                path,
            },
            window,
            cx,
        );
    }

    pub(super) fn confirm_delete(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_trash() && self.held_by_draft("Deleting for good", cx) {
            return;
        }
        if !paths.is_empty()
            && !paths
                .iter()
                .any(|path| self.refused(path, Need::Remove, cx))
        {
            self.prepare_delete(Some(paths), self.is_trash(), false, window, cx);
        }
    }

    pub(super) fn confirm_empty_trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_delete(None, true, false, window, cx);
    }

    fn prepare_delete(
        &mut self,
        paths: Option<Vec<PathBuf>>,
        in_trash: bool,
        no_trash: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let location = self.location.clone();
        let asked = paths.clone().filter(|_| !in_trash).unwrap_or_default();
        let task = cx.background_spawn(async move {
            if in_trash {
                let trash = xx_ops::Trash::system(&xx_desktop::xdg::data_home());
                let mut entries = trash.entries()?;
                let empty = paths.is_none();
                if let Some(paths) = paths {
                    entries.retain(|entry| paths.contains(&entry.path));
                }
                anyhow::ensure!(
                    !entries.is_empty(),
                    "{}",
                    crate::words::bin("There are no matching Trash items")
                );
                let locked = trash.locked(&entries);
                Ok(Intent::DeleteTrash {
                    entries,
                    empty,
                    locked,
                })
            } else {
                let paths = xx_ops::without_companions(&paths.unwrap_or_default());
                let cloud = xx_sys::cloud::provider_of(&paths, &xx_desktop::xdg::home());
                let plans = paths
                    .iter()
                    .map(|path| xx_ops::ErasePlan::prepare(path))
                    .collect::<anyhow::Result<Vec<_>>>()?;
                let locked = plans.iter().map(xx_ops::ErasePlan::locked).sum();
                Ok::<_, anyhow::Error>(Intent::Delete {
                    plans,
                    locked,
                    no_trash,
                    cloud,
                })
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if this.location != location {
                        return;
                    }
                    match result {
                        Ok(intent) if Self::asks(&intent, cx) => this.prompt(intent, window, cx),
                        Ok(intent) => this.submit(&intent, &[], window, cx),
                        Err(error) => {
                            let notice = format!("Cannot delete items · {error:#}");
                            this.status_refused(notice, still_there(&asked, &[error]), cx)
                        }
                    }
                });
            });
        })
        .detach();
    }

    /// Move to the Trash, asking first if `[confirm] trash` says so (S8).
    pub(super) fn trash_items(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !paths.is_empty() && self.drafting(cx) {
            self.draft_trash(paths, cx);
            return;
        }
        if paths.is_empty()
            || paths
                .iter()
                .any(|path| self.refused(path, Need::Remove, cx))
        {
            return;
        }
        self.with_other_halves(paths, Then::Trash, window, cx);
    }

    pub(super) fn ask_about_halves(
        &mut self,
        paths: Vec<PathBuf>,
        others: Vec<PathBuf>,
        then: Then,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let intent = Intent::Halves {
            paths,
            others,
            then,
        };
        self.prompt(intent, window, cx);
    }

    /// [`Self::trash_items`] once it is clear what goes.
    pub(super) fn trash_whole(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only a Mac has locked items, or can tell beforehand that a disk has no Trash. Looking
        // may wait for a slow disk. The Trash of a folder that Nextcloud syncs is on this computer.
        if cfg!(target_os = "linux") && !xx_sys::cloud::can_be_online_only() {
            self.trash_checked(paths, Vec::new(), None, window, cx);
            return;
        }
        let task = cx.background_spawn(async move {
            let paths = xx_ops::without_companions(&paths);
            let locked = xx_ops::locked_items(&paths);
            let no_trash = xx_ops::without_trash(&paths).len() == paths.len();
            let cloud = xx_sys::cloud::provider_of(&paths, &xx_desktop::xdg::home());
            (paths, locked, no_trash, cloud)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (paths, locked, no_trash, cloud) = task.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if no_trash {
                        this.prepare_delete(Some(paths), false, true, window, cx);
                    } else {
                        this.trash_checked(paths, locked, cloud, window, cx);
                    }
                });
            });
        })
        .detach();
    }

    fn trash_checked(
        &mut self,
        paths: Vec<PathBuf>,
        locked: Vec<PathBuf>,
        cloud: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let intent = Intent::Trash {
            paths,
            locked,
            cloud,
        };
        if Self::asks(&intent, cx) {
            self.prompt(intent, window, cx);
        } else {
            self.submit(&intent, &[], window, cx);
        }
    }

    /// Whether `intent` asks before it runs (S8); the others run at once.
    fn asks(intent: &Intent, cx: &App) -> bool {
        let prefs = crate::settings::general(cx);
        match intent {
            Intent::Delete { no_trash: true, .. } => true,
            Intent::Delete { locked, .. }
            | Intent::DeleteTrash {
                empty: false,
                locked,
                ..
            } => prefs.confirm_delete || *locked > 0,
            Intent::DeleteTrash {
                empty: true,
                locked,
                ..
            } => prefs.confirm_empty_trash || *locked > 0,
            Intent::Trash { locked, cloud, .. } => {
                prefs.confirm_trash
                    || !locked.is_empty()
                    || (cloud.is_some() && prefs.confirm_cloud_trash)
            }
            _ => true,
        }
    }

    pub(super) fn restore_trash(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.is_trash() && !paths.is_empty() {
            self.run_trash(TrashCommand::Restore(paths), false, None, cx);
        }
    }

    fn prompt(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        let (title, description, action, fields) = match &intent {
            Intent::ServerTrust { key, .. } => (
                "Verify SSH host key",
                Some(format!(
                    "Compare this fingerprint with the SSH host key for {} before trusting it.\n\n{}",
                    key.endpoint(),
                    key.fingerprint(),
                )),
                "Trust and connect",
                Vec::new(),
            ),
            Intent::Archive { action, name, .. } => match action {
                xx_ops::archive::Action::Compress { .. } => (
                    "Compress",
                    None,
                    "Compress",
                    vec![("Archive name", editable_name(name))],
                ),
                xx_ops::archive::Action::Extract { .. } => (
                    "Extract archive",
                    None,
                    "Extract",
                    vec![("Folder name", editable_name(name))],
                ),
            },
            Intent::Folder(_) => ("New folder", None, "Create", vec![("Name", String::new())]),
            Intent::PasteFrom(_) => {
                let (first, known) = super::paste_from::suggestion(cx);
                let known = match known.as_slice() {
                    [] => String::new(),
                    names => format!("\n\nComputers you can name: {}.", names.join(", ")),
                };
                (
                    "Paste from another computer",
                    Some(format!(
                        "Asks that computer's xxplorer what is copied there, and copies it here \
                         over SFTP. Nothing is moved or deleted on it.{known}"
                    )),
                    "Paste",
                    vec![("Computer", first)],
                )
            }
            Intent::File { template, .. } => {
                let initial = template
                    .as_ref()
                    .map_or_else(String::new, |template| editable_name(&template.name()));
                ("New file", None, "Create", vec![("Name", initial)])
            }
            Intent::Rename { path, .. } => (
                "Rename",
                None,
                "Rename",
                vec![(
                    "Name",
                    editable_name(path.file_name().unwrap_or(path.as_os_str())),
                )],
            ),
            Intent::BatchRename { paths, .. } => (
                "Batch rename",
                Some(format!(
                    "Replace matching text in {} filenames.",
                    paths.len()
                )),
                "Rename",
                vec![("Find", String::new()), ("Replace with", String::new())],
            ),
            Intent::EditPlace(place) => (
                "Edit Places Entry",
                None,
                "Save",
                vec![
                    ("Label", place.title.clone()),
                    ("Location", xx_desktop::places::location_text(place)),
                ],
            ),
            Intent::BrokenAlias(path) => (
                "Original not found",
                Some(format!(
                    "What “{}” leads to was deleted, or is on a disk that isn't connected. You \
                     can choose something else for it to lead to.",
                    path.file_name().unwrap_or_default().to_string_lossy()
                )),
                "Choose…",
                Vec::new(),
            ),
            Intent::Link { url: false, .. } => (
                "Link to file or folder",
                Some("A symbolic link here that points to another file or folder.".into()),
                "Create",
                vec![("Name", String::new()), ("Target", String::new())],
            ),
            Intent::Link { url: true, .. } => (
                "Link to location",
                Some("A link to a web page or network address.".into()),
                "Create",
                vec![("Name", String::new()), ("Address", "https://".into())],
            ),
            Intent::Repoint(link) => {
                let now = leads_to(link).unwrap_or_default();
                let gone = link
                    .parent()
                    .is_none_or(|folder| std::fs::metadata(folder.join(&now)).is_err());
                (
                    if is_shortcut(link) {
                        "Change the shortcut's target"
                    } else {
                        "Repoint link"
                    },
                    Some(format!(
                        "“{}” points to {}{}. Undo puts it back as it was.",
                        link.file_name().unwrap_or_default().to_string_lossy(),
                        now.display(),
                        if gone { ", which is gone" } else { "" },
                    )),
                    if is_shortcut(link) {
                        "Change"
                    } else {
                        "Repoint"
                    },
                    vec![("Points to", editable_name(now.as_os_str()))],
                )
            }
            Intent::GalleryFolder => (
                "Add to the Gallery",
                Some(
                    "Photos and videos in this folder and its subfolders join the Gallery."
                        .to_owned(),
                ),
                "Add",
                vec![("Folder", "~/".to_owned())],
            ),
            Intent::NewTag(paths) => (
                "New tag",
                Some(if paths.len() == 1 {
                    format!("Tag the selected item. {}", TAGS_SHOWN)
                } else {
                    format!("Tag the {} selected items. {TAGS_SHOWN}", paths.len())
                }),
                "Add",
                vec![("Tag", String::new())],
            ),
            Intent::SaveSearch { folder, .. } => (
                "Save search",
                Some(format!(
                    "It reruns in “{}” from the sidebar's Searches.",
                    folder
                        .file_name()
                        .map_or_else(|| folder.to_string_lossy(), |name| name.to_string_lossy())
                )),
                "Save",
                vec![(
                    "Name",
                    match &intent {
                        Intent::SaveSearch { query, .. } => query.clone(),
                        _ => String::new(),
                    },
                )],
            ),
            Intent::NewLibrary(folder) => (
                "New library",
                Some(
                    "A library shows several folders as one, in the sidebar. This folder is its \
                     first, and where its new items go."
                        .to_owned(),
                ),
                "Create",
                vec![(
                    "Name",
                    (folder.file_name())
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )],
            ),
            Intent::RenameDrive { label, fs, .. } => (
                "Rename drive",
                Some(format!(
                    "The new name for {label} ({}).{}",
                    fs.name(),
                    crate::words::on_windows(
                        "",
                        " Where it mounts changes the next time it's plugged in."
                    )
                )),
                "Rename",
                vec![("Name", label.clone())],
            ),
            Intent::DiskImage { folder, format } => (
                "New disk image",
                Some(format!(
                    "A {} image of “{}”, saved beside it. With a password, it is encrypted \
                     (AES-256); without one, anyone can open it.",
                    format.label().to_lowercase(),
                    folder.file_name().unwrap_or_default().to_string_lossy()
                )),
                "Create",
                vec![
                    (
                        "Name",
                        format!(
                            "{}.{}",
                            folder.file_name().unwrap_or_default().to_string_lossy(),
                            format.extension()
                        ),
                    ),
                    ("Password", String::new()),
                    ("Verify password", String::new()),
                ],
            ),
            Intent::UnlockImage(image) => (
                "Open encrypted disk image",
                Some(format!(
                    "Enter the password for “{}”.",
                    image.file_name().unwrap_or_default().to_string_lossy()
                )),
                "Open",
                vec![("Password", String::new())],
            ),
            Intent::Unlock { label, .. } => (
                "Unlock encrypted volume",
                Some(format!("Enter the passphrase for {label}.")),
                "Unlock",
                vec![("Passphrase", String::new())],
            ),
            Intent::Halves {
                paths,
                others,
                then,
            } => {
                let title = match then {
                    Then::Move(_) => "Move",
                    Then::Trash => crate::words::MOVE_TO_TRASH,
                };
                (
                    title,
                    Some(pairs::question(paths, others)),
                    title,
                    Vec::new(),
                )
            }
            Intent::Trash {
                paths,
                locked,
                cloud,
            } => (
                crate::words::MOVE_TO_TRASH,
                Some(
                    trash_question(paths.len(), locked)
                        + &cloud_note(cloud.as_deref(), paths.len()),
                ),
                crate::words::MOVE_TO_TRASH,
                Vec::new(),
            ),
            Intent::Delete {
                plans,
                locked,
                no_trash,
                cloud,
            } => (
                "Delete permanently",
                Some(format!(
                    "{}Permanently delete {} selected {}?{}{}",
                    if *no_trash {
                        crate::words::on_windows(
                            "The Recycle Bin can’t take this. ",
                            "This disk has no Trash. ",
                        )
                    } else {
                        ""
                    },
                    plans.len(),
                    if plans.len() == 1 { "item" } else { "items" },
                    locked_note(*locked),
                    cloud_note(cloud.as_deref(), plans.len())
                )),
                "Delete",
                Vec::new(),
            ),
            Intent::DeleteTrash {
                entries,
                empty,
                locked,
            } => (
                if *empty {
                    crate::words::EMPTY_TRASH
                } else {
                    "Delete permanently"
                },
                Some(crate::words::bin(format!(
                    "Permanently delete {} {} from the Trash?{}",
                    entries.len(),
                    if entries.len() == 1 { "item" } else { "items" },
                    locked_note(*locked)
                ))),
                if *empty {
                    crate::words::EMPTY_TRASH
                } else {
                    "Delete"
                },
                Vec::new(),
            ),
        };
        let destructive = matches!(intent, Intent::Delete { .. } | Intent::DeleteTrash { .. });
        let requires_button = matches!(intent, Intent::ServerTrust { .. });
        // Locked items, and disks without a Trash, are always asked about, so there the promise
        // would be false.
        let halves = match &intent {
            Intent::Halves { others, .. } if others.len() == 1 => Some("Take it along"),
            Intent::Halves { .. } => Some("Take them along"),
            _ => None,
        };
        let checkbox = match &intent {
            Intent::Trash { locked, .. } => locked.is_empty(),
            Intent::Delete {
                locked, no_trash, ..
            } => *locked == 0 && !no_trash,
            Intent::DeleteTrash { locked, .. } => *locked == 0,
            _ => false,
        }
        .then_some("Don't ask again")
        .or(halves)
        // MAC-D4: as Finder's unlock dialog offers.
        .or(
            (crate::words::MAC && matches!(intent, Intent::Unlock { .. }))
                .then_some("Remember this password in my keychain"),
        )
        .map(|label| cx.new(|_| Checkbox::new(label, halves.is_some())));
        // With more than one field, each gets a visible caption (TextField's label is only
        // for screen readers).
        let captions: Vec<&'static str> = if fields.len() > 1 {
            fields.iter().map(|(label, _)| *label).collect()
        } else {
            Vec::new()
        };
        let muted = crate::theme::palette(cx).text_muted;
        // Rename selects the name without its extension, as renaming in place does (UI-31),
        // or all of it (S21).
        let whole =
            crate::settings::general(cx).rename_select == xx_core::config::RenameSelect::All;
        let stem_of = |value: &str| match &intent {
            Intent::Rename { path, .. } if !whole => Some(xx_core::rename::stem_end_utf16(
                value,
                std::fs::metadata(path).is_ok_and(|m| m.is_dir()),
            )),
            _ => None,
        };
        let fields: Vec<_> = fields
            .into_iter()
            .map(|(label, value)| {
                let secure = matches!(label, "Password" | "Verify password" | "Passphrase");
                let stem = stem_of(&value);
                let field = cx.new(|cx| TextField::new(cx).with_label(label).secure(secure));
                field.update(cx, |field, cx| {
                    field.set_value(value, cx);
                    match stem {
                        Some(end) => field.select_utf16(0..end),
                        None => field.select_all(),
                    }
                });
                field
            })
            .collect();
        let initial = fields.first().cloned();
        let editor_fields = fields.clone();
        let editor_checkbox = checkbox.clone();
        let mut stops: Vec<_> = fields
            .iter()
            .map(|field| field.read(cx).focus_handle(cx))
            .collect();
        // Checkbox handles are initialized by the first render. With a checkbox present,
        // use the dialog's normal focus traversal to include the toggle and buttons.
        if checkbox.is_some() {
            stops.clear();
        }
        let apply = cx.weak_entity();
        let close = cx.weak_entity();
        let accept = move |window: &mut Window, cx: &mut App| {
            let mut values: Vec<_> = fields
                .iter()
                .map(|field| field.read(cx).text().to_owned())
                .collect();
            if let Some(checkbox) = &checkbox {
                values.push(checkbox.read(cx).is_checked().to_string());
            }
            let _ = apply.update(cx, |shell, cx| shell.submit(&intent, &values, window, cx));
        };
        let dialog = cx.new(move |cx| {
            let mut dialog = Dialog::with_content(title, {
                let accept = accept.clone();
                move || {
                    let click = accept.clone();
                    let key = accept.clone();
                    let close = close.clone();
                    div()
                        .id("file-operation-form")
                        .key_context(CONTEXT)
                        .on_action(move |_: &AcceptFileOperation, window, cx| {
                            if !requires_button {
                                key(window, cx);
                            }
                        })
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .children(description.iter().map(|text| {
                            div()
                                .w(px(440.))
                                .max_w_full()
                                .whitespace_normal()
                                .child(crate::widgets::read_aloud("question", text.clone()))
                        }))
                        .children(editor_fields.iter().enumerate().map(|(i, field)| {
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .children(captions.get(i).map(|caption| {
                                    div().text_size(px(12.)).text_color(muted).child(*caption)
                                }))
                                .child(field.clone())
                        }))
                        .children(editor_checkbox.iter().cloned())
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.))
                                .child(
                                    Button::new("Cancel")
                                        .id(0)
                                        .variant(Variant::Outline)
                                        .on_activate(move |window, cx| {
                                            let _ = close.update(cx, |shell, cx| {
                                                shell.dismiss_prompt(window, cx)
                                            });
                                        }),
                                )
                                .child(
                                    Button::new(action)
                                        .id(1)
                                        .variant(if destructive {
                                            Variant::Destructive
                                        } else {
                                            Variant::Default
                                        })
                                        .on_activate(click),
                                ),
                        )
                }
            })
            .focus_stops(stops);
            dialog.set_open(true, cx);
            dialog
        });
        let dismissed = cx.subscribe_in(
            &dialog,
            window,
            |shell, _, event: &OpenChanged, window, cx| {
                if !event.0 {
                    shell.dismiss_prompt(window, cx);
                }
            },
        );
        self.file_prompt = Some(Prompt {
            dialog: dialog.clone(),
            window_wide: requires_button,
            _dismissed: vec![dismissed],
        });
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let focus = initial.map_or_else(
                    || dialog.read(cx).focus_handle(cx),
                    |input: Entity<TextField>| input.read(cx).focus_handle(cx),
                );
                window.focus(&focus, cx);
            })
        });
        cx.notify();
    }

    /// Open a file, or run it if it's a program and `[confirm] run_executables` says so (S24).
    pub(super) fn open_or_run(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A drafted item opens from where it really is.
        let Some(path) = crate::drafts::real_path(&path, cx) else {
            return;
        };
        let setting = crate::settings::general(cx).run_executables;
        let volumes = crate::volumes::list(cx);
        let untrusted = crate::volumes::containing(&volumes, &path)
            .is_some_and(|v| v.kind == xx_sys::mounts::VolumeKind::Network || v.removable)
            // A share needs no drive letter there.
            || cfg!(windows) && xx_core::fs::on_network_mount(&path);
        let mime = cx.try_global::<super::Desktop>().map(|d| d.mime.clone());
        let check = cx.background_spawn({
            let path = path.clone();
            async move {
                let program = xx_desktop::executables::program(&path);
                // The type, to open a program in its app: only for programs (reads the file).
                // Windows' app for a program runs it.
                let kind =
                    (program.filter(|_| !cfg!(windows)).and(mime)).map(|db| db.guess(&path, false));
                (program, kind)
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let (program, kind) = check.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |this, cx| {
                    use xx_desktop::executables::{Decision, decide};
                    // KIO (behind xdg-open on Plasma) refuses to "launch" an executable file,
                    // even to open it: a program opens in its type's default app directly.
                    let app =
                        (kind.as_deref()).and_then(|mime| crate::openers::default(&path, mime, cx));
                    match decide(setting, program, untrusted) {
                        Decision::Open if program.is_none() => super::open_file(&path, cx),
                        Decision::Open => match app {
                            Some(app) => this.open_with(&app.id, vec![path], cx),
                            None => this.prompt_run(path, untrusted, None, window, cx),
                        },
                        Decision::Run => this.run_program(path, false, cx),
                        Decision::Ask => this.prompt_run(path, untrusted, app, window, cx),
                    }
                });
            });
        })
        .detach();
    }

    #[cfg(windows)]
    fn run_program(&mut self, path: PathBuf, _terminal: bool, cx: &mut Context<Self>) {
        self.open_with("", vec![path], cx);
    }

    #[cfg(unix)]
    fn run_program(&mut self, path: PathBuf, terminal: bool, cx: &mut Context<Self>) {
        cx.background_spawn(async move {
            let token = xx_sys::activation::request_token("program");
            if let Err(e) = xx_desktop::executables::run(&path, terminal, token) {
                tracing::warn!("running {}: {e}", path.display());
            }
        })
        .detach();
    }

    /// "Run “x”?": Run, Run in terminal, or Open in `app` (the type's default app; no Open
    /// without one), with Remember (not offered for programs on removable drives and shares,
    /// which always ask).
    fn prompt_run(
        &mut self,
        path: PathBuf,
        untrusted: bool,
        app: Option<crate::openers::Opener>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut text = match &app {
            Some(app) => format!("“{name}” is a program. Run it, or open it in {}?", app.name),
            None => format!("“{name}” is a program. Run it?"),
        };
        if untrusted {
            text.push_str(" It's on a removable drive or a network share.");
        }
        let remember =
            (!untrusted).then(|| cx.new(|_| Checkbox::new("Remember for all programs", false)));
        #[derive(Clone, Copy)]
        enum Choice {
            Run,
            Terminal,
            Open,
        }
        let open_label = app.as_ref().map(|app| format!("Open in {}", app.name));
        let shell = cx.weak_entity();
        let pick = {
            let remember = remember.clone();
            move |choice: Choice, window: &mut Window, cx: &mut App| {
                if remember.as_ref().is_some_and(|r| r.read(cx).is_checked()) {
                    let setting = match choice {
                        Choice::Run => Some(xx_core::config::RunExecutables::Run),
                        Choice::Open => Some(xx_core::config::RunExecutables::Open),
                        // A terminal run isn't a setting; nothing is remembered.
                        Choice::Terminal => None,
                    };
                    if let Some(setting) = setting {
                        dont_ask_again(&["true".into()], |p| p.run_executables = setting, cx);
                    }
                }
                let path = path.clone();
                let app = app.clone();
                let _ = shell.update(cx, |shell, cx| {
                    shell.dismiss_prompt(window, cx);
                    match (choice, app) {
                        (Choice::Run, _) => shell.run_program(path, false, cx),
                        (Choice::Terminal, _) => shell.run_program(path, true, cx),
                        (Choice::Open, Some(app)) => shell.open_with(&app.id, vec![path], cx),
                        (Choice::Open, None) => {}
                    }
                });
            }
        };
        let close = cx.weak_entity();
        let dialog = cx.new(move |cx| {
            let mut dialog = Dialog::with_content(format!("Run “{name}”?"), move || {
                let button = |label: &'static str, id: usize, choice: Choice, variant| {
                    let pick = pick.clone();
                    Button::new(label)
                        .id(id)
                        .variant(variant)
                        .on_activate(move |window, cx| pick(choice, window, cx))
                };
                let close = close.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .w(px(440.))
                            .max_w_full()
                            .whitespace_normal()
                            .child(crate::widgets::read_aloud("question", text.clone())),
                    )
                    .children(remember.clone())
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("Cancel")
                                    .id(0)
                                    .variant(Variant::Outline)
                                    .on_activate(move |window, cx| {
                                        let _ = close.update(cx, |shell, cx| {
                                            shell.dismiss_prompt(window, cx)
                                        });
                                    }),
                            )
                            .children(open_label.clone().map(|label| {
                                let pick = pick.clone();
                                Button::new(label)
                                    .id(1)
                                    .variant(Variant::Outline)
                                    .on_activate(move |window, cx| pick(Choice::Open, window, cx))
                            }))
                            // A script brings its own console there.
                            .children((!cfg!(windows)).then(|| {
                                button("Run in terminal", 2, Choice::Terminal, Variant::Outline)
                            }))
                            .child(button("Run", 3, Choice::Run, Variant::Default)),
                    )
            });
            dialog.set_open(true, cx);
            dialog
        });
        let dismissed = cx.subscribe_in(
            &dialog,
            window,
            |shell, _, event: &OpenChanged, window, cx| {
                if !event.0 {
                    shell.dismiss_prompt(window, cx);
                }
            },
        );
        self.file_prompt = Some(Prompt {
            dialog: dialog.clone(),
            window_wide: false,
            _dismissed: vec![dismissed],
        });
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let focus = dialog.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            })
        });
        cx.notify();
    }

    pub(super) fn prompt_edit_place(
        &mut self,
        place: xx_desktop::places::Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt(Intent::EditPlace(place), window, cx);
    }

    pub(super) fn prompt_new_link(
        &mut self,
        url: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_trash() || self.refused(&self.location.clone(), Need::Create, cx) {
            return;
        }
        let directory = self.location.clone();
        self.prompt(Intent::Link { directory, url }, window, cx);
    }

    pub(super) fn ask_for_original(
        &mut self,
        alias: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt(Intent::BrokenAlias(alias), window, cx);
    }

    /// Open with ▸ Other Application… (B11): every installed app, to open `targets` with.
    #[cfg(unix)]
    pub(super) fn prompt_open_with_other(
        &mut self,
        targets: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() {
            return;
        }
        let options: Vec<mkit::select::OptionItem> = (crate::openers::all(cx).into_iter())
            .map(|app| mkit::select::OptionItem::new(app.id, app.name))
            .collect();
        if options.is_empty() {
            self.status_notice("No applications are installed".into(), cx);
            return;
        }
        let first = options.first().map(|o| o.id.clone());
        let select = cx.new(|_| mkit::select::Select::new("Application", options, first));
        let what = if targets.len() == 1 {
            targets[0]
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            format!("{} items", targets.len())
        };
        let open = cx.weak_entity();
        let close = cx.weak_entity();
        let chosen = select.clone();
        // As Finder's own dialog has it; only a Mac can remember an app for one file.
        let always = cfg!(target_os = "macos")
            .then(|| cx.new(|_| Checkbox::new("Always open with this app", false)));
        let dialog = cx.new(move |cx| {
            let mut dialog = Dialog::with_content("Open with", move || {
                let open = open.clone();
                let close = close.clone();
                let chosen = chosen.clone();
                let targets = targets.clone();
                let always = always.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .w(px(360.))
                    .child(format!("Choose an application to open {what}."))
                    .child(chosen.clone())
                    .children(always.clone())
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("Cancel")
                                    .id(0)
                                    .variant(Variant::Outline)
                                    .on_activate(move |window, cx| {
                                        let _ = close.update(cx, |shell, cx| {
                                            shell.dismiss_prompt(window, cx)
                                        });
                                    }),
                            )
                            .child(Button::new("Open").id(1).on_activate(move |window, cx| {
                                let app = chosen.read(cx).value().map(str::to_owned);
                                let targets = targets.clone();
                                let always =
                                    (always.as_ref()).is_some_and(|a| a.read(cx).is_checked());
                                let _ = open.update(cx, |shell, cx| {
                                    shell.dismiss_prompt(window, cx);
                                    if let Some(app) = app {
                                        if always {
                                            shell.always_open_with(&app, &targets, cx);
                                        }
                                        shell.open_with(&app, targets, cx);
                                    }
                                });
                            })),
                    )
            });
            dialog.set_open(true, cx);
            dialog
        });
        self.show_dialog(dialog, Vec::new(), window, cx);
    }

    /// Show `dialog` over this pane until it is closed.
    pub(super) fn show_dialog(
        &mut self,
        dialog: Entity<Dialog>,
        mut subscriptions: Vec<Subscription>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        subscriptions.push(cx.subscribe_in(
            &dialog,
            window,
            |shell, _, event: &OpenChanged, window, cx| {
                if !event.0 {
                    shell.dismiss_prompt(window, cx);
                }
            },
        ));
        self.file_prompt = Some(Prompt {
            dialog,
            window_wide: false,
            _dismissed: subscriptions,
        });
        cx.notify();
    }

    /// These files open with `app` from now on, in Finder too (MAC-S2).
    #[cfg(unix)]
    fn always_open_with(&mut self, app: &str, files: &[PathBuf], cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        {
            use xx_sys::openers::{Scope, set_default};
            let answers: Vec<_> = (files.iter())
                .map(|file| set_default(Path::new(app), file, Scope::File))
                .collect();
            cx.spawn(async move |this, cx| {
                for answer in answers {
                    if let Ok(Err(why)) = answer.recv().await {
                        let _ = this.update(cx, |this, cx| {
                            this.status_notice(format!("The app wasn't remembered · {why}"), cx);
                        });
                        break;
                    }
                }
            })
            .detach();
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (app, files, cx);
    }

    pub(super) fn prompt_paste_from(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_trash() && !self.held_by_draft("Pasting from another computer", cx) {
            self.prompt(Intent::PasteFrom(self.location.clone()), window, cx);
        }
    }

    /// V4: point a link elsewhere, a broken one above all.
    pub(super) fn prompt_repoint(
        &mut self,
        link: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_trash()
            && !self.held_by_draft("Repointing a link", cx)
            && !self.refused(&link, Need::Remove, cx)
        {
            self.prompt(Intent::Repoint(link), window, cx);
        }
    }

    /// The old link goes to the Trash and a new one takes its name, as one Undo step.
    fn repoint(&mut self, link: PathBuf, target: PathBuf, cx: &mut Context<Self>) {
        let job = link.clone();
        let task = cx.background_spawn(async move {
            let trash = xx_ops::Trash::system(&xx_desktop::xdg::data_home());
            let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
            history.repoint_link(&trash, &job, &target)?;
            history.last_operation()
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let name = link.file_name().unwrap_or_default().to_string_lossy();
                match result {
                    Ok(last) => {
                        if let Some(folder) = link.parent()
                            && this.location == folder
                        {
                            this.load(folder.to_path_buf(), vec![link.clone()], cx);
                        }
                        let text = if is_shortcut(&link) {
                            format!("Changed where “{name}” leads")
                        } else {
                            format!("Repointed “{name}”")
                        };
                        match last {
                            Some(last) => this.status_undoable(text, last, cx),
                            None => this.status_confirm(text, cx),
                        }
                    }
                    Err(error) => {
                        this.status_notice(format!("Couldn't repoint “{name}” · {error:#}"), cx)
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn prompt_gallery_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prompt(Intent::GalleryFolder, window, cx);
    }

    pub(super) fn prompt_new_tag(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !paths.is_empty() {
            self.prompt(Intent::NewTag(paths), window, cx);
        }
    }

    pub(super) fn prompt_new_library(
        &mut self,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt(Intent::NewLibrary(folder), window, cx);
    }

    pub(super) fn prompt_save_search(
        &mut self,
        folder: PathBuf,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt(Intent::SaveSearch { folder, query }, window, cx);
    }

    #[cfg_attr(windows, allow(dead_code))]
    pub(super) fn prompt_unlock(
        &mut self,
        block: String,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt(Intent::Unlock { block, label }, window, cx);
    }

    #[cfg(target_os = "macos")]
    pub(super) fn prompt_disk_image(
        &mut self,
        folder: PathBuf,
        format: xx_sys::images::Format,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt(Intent::DiskImage { folder, format }, window, cx);
    }

    /// The dialog's name and passwords, checked, as a job (MAC-D7).
    #[cfg(target_os = "macos")]
    fn make_disk_image(
        &mut self,
        folder: &Path,
        format: xx_sys::images::Format,
        values: &[String],
        cx: &mut Context<Self>,
    ) {
        use xx_sys::images::{Create, Encryption};
        let [name, password, verify, ..] = values else {
            return;
        };
        if password != verify {
            self.status_notice(
                "The two passwords aren't the same; nothing was made".into(),
                cx,
            );
            return;
        }
        let name = name.trim();
        if name.contains(std::path::is_separator) || name.starts_with('.') {
            self.status_notice(format!("“{name}” can't be a file name"), cx);
            return;
        }
        let extension = format!(".{}", format.extension());
        let file = if name.to_lowercase().ends_with(&extension) {
            name.to_owned()
        } else {
            format!("{name}{extension}")
        };
        let parent = folder.parent().unwrap_or(folder);
        let request = Create {
            folder: folder.to_owned(),
            output: parent.join(&file),
            volume_name: folder
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            format,
            encryption: (!password.is_empty()).then(|| (Encryption::Aes256, password.clone())),
        };
        if std::fs::symlink_metadata(&request.output).is_ok() {
            self.status_notice(format!("“{file}” already exists; nothing was made"), cx);
            return;
        }
        crate::operations::enqueue_disk_image(request, cx);
    }

    #[cfg(target_os = "macos")]
    pub(super) fn prompt_image_password(
        &mut self,
        image: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt(Intent::UnlockImage(image), window, cx);
    }

    pub(super) fn prompt_rename_drive(
        &mut self,
        v: &xx_sys::mounts::Volume,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(block), Some(fs)) = (
            v.block.clone(),
            xx_sys::format::Filesystem::for_relabel(&v.fs_type),
        ) else {
            return;
        };
        let intent = Intent::RenameDrive {
            block,
            label: v.name().to_owned(),
            fs,
            mount: v.mount_point.clone(),
        };
        self.prompt(intent, window, cx);
    }

    pub(super) fn dismiss_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_prompt = None;
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    fn submit(
        &mut self,
        intent: &Intent,
        values: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first = values.first().map_or("", String::as_str);
        if !values.is_empty() && first.is_empty() {
            return;
        }
        self.dismiss_prompt(window, cx);
        match intent {
            Intent::ServerTrust {
                server,
                key,
                credentials,
                destination,
            } => {
                self.connect_server(
                    server.clone(),
                    credentials.clone(),
                    Some((**key).clone()),
                    *destination,
                    window,
                    cx,
                );
            }
            Intent::Archive {
                action, directory, ..
            } => {
                let mut name = parse_name(first);
                let path = std::path::Path::new(&name);
                if !matches!(path.components().next(), Some(std::path::Component::Normal(part)) if part == name.as_os_str())
                {
                    self.status_notice("Enter one filename".into(), cx);
                    return;
                }
                if let xx_ops::archive::Action::Compress { format, .. } = action
                    && xx_ops::archive::Format::from_path(path) != Some(*format)
                {
                    name.push(".");
                    name.push(format.extension());
                }
                crate::operations::enqueue_archive(action.clone(), directory.join(name), cx);
            }
            Intent::EditPlace(place) => {
                let typed = values.get(1).map_or("", String::as_str);
                let Some(href) =
                    xx_desktop::places::parse_location(typed, &xx_desktop::xdg::home())
                else {
                    self.status_notice(format!("“{typed}” is not a folder path or an address"), cx);
                    return;
                };
                let target = place.target.clone();
                let title = first.trim().to_owned();
                self.change_places(
                    move |file| xx_desktop::places::edit_place(file, &target, &title, &href),
                    cx,
                );
            }
            Intent::BrokenAlias(path) => self.choose_original(path.clone(), cx),
            Intent::Halves {
                paths,
                others,
                then,
            } => {
                let mut paths = paths.clone();
                if values.last().map(String::as_str) == Some("true") {
                    paths.extend_from_slice(others);
                }
                self.go_on(paths, then.clone(), window, cx);
            }
            Intent::Link { directory, url } => {
                let name = parse_name(first);
                let target = values.get(1).cloned().unwrap_or_default();
                let (directory, url) = (directory.clone(), *url);
                let source = directory.clone();
                let task = cx.background_spawn(async move {
                    let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
                    if url {
                        history.make_url_link(&source, &name, &target)
                    } else {
                        let target = std::path::PathBuf::from(target.trim());
                        history.make_link(&source, &name, &target)
                    }
                });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    let _ = this.update(cx, |shell, cx| match result {
                        Ok(path) if shell.location == directory => {
                            shell.load(directory, vec![path], cx)
                        }
                        Ok(_) => {}
                        Err(error) => shell
                            .status_notice(format!("Could not create the link · {error:#}"), cx),
                    });
                })
                .detach();
            }
            Intent::Repoint(link) => {
                let text = first.trim();
                let target = if text.starts_with('~') || is_shortcut(link) {
                    super::expand_user_path(text, &self.location).into_os_string()
                } else {
                    parse_name(text)
                };
                if !target.is_empty() && leads_to(link).as_deref() != Some(Path::new(&target)) {
                    self.repoint(link.clone(), PathBuf::from(target), cx);
                }
            }
            Intent::GalleryFolder => {
                let folder = super::expand_user_path(first.trim(), &self.location);
                self.add_gallery_folder(folder, cx);
            }
            Intent::NewTag(paths) => {
                let tag = first.trim();
                if !tag.is_empty() {
                    self.apply_tag(paths, tag, true, cx);
                }
            }
            Intent::NewLibrary(folder) => self.add_to_library(first, folder, cx),
            Intent::SaveSearch { folder, query } => {
                let search = xx_core::searches::SavedSearch {
                    name: first.trim().to_owned(),
                    folder: folder.clone(),
                    query: query.clone(),
                };
                // On a Mac it is a Smart Folder too, which Finder opens (MAC-X3).
                #[cfg(target_os = "macos")]
                let finder = crate::searches::save_smart_folder(&search);
                #[cfg(not(target_os = "macos"))]
                let finder: Result<(), String> = Ok(());
                match crate::searches::add(search, cx) {
                    Ok(()) => {
                        let mut text = format!("Saved “{}” under Searches", first.trim());
                        if crate::words::MAC {
                            match finder {
                                Ok(()) => text.push_str(", and as a Smart Folder for Finder"),
                                Err(why) => {
                                    text.push_str(&format!("; not as a Smart Folder: {why}"))
                                }
                            }
                        }
                        self.status_notice(text, cx)
                    }
                    Err(error) => {
                        self.status_notice(format!("Couldn't save the search · {error}"), cx)
                    }
                }
            }
            Intent::Unlock { block, label } => {
                // MAC-D4: the checkbox's value comes last.
                let remember =
                    values.len() > 1 && values.last().map(String::as_str) == Some("true");
                self.unlock_volume(
                    block.clone(),
                    label.clone(),
                    first.to_string(),
                    remember,
                    cx,
                );
            }
            Intent::DiskImage { folder, format } => {
                #[cfg(target_os = "macos")]
                self.make_disk_image(folder, *format, values, cx);
                #[cfg(not(target_os = "macos"))]
                let _ = (folder, format);
            }
            Intent::UnlockImage(image) => {
                #[cfg(target_os = "macos")]
                self.open_disk_image(image.clone(), Some(first.to_string()), window, cx);
                #[cfg(not(target_os = "macos"))]
                let _ = image;
            }
            Intent::RenameDrive {
                block,
                label,
                fs,
                mount,
            } => {
                self.rename_drive(block.clone(), label.clone(), *fs, mount.clone(), first, cx);
            }
            Intent::Folder(directory) => {
                self.create_entry(directory.clone(), parse_name(first), None, true, cx);
            }
            Intent::PasteFrom(directory) => {
                self.paste_from(first.to_owned(), directory.clone(), window, cx);
            }
            Intent::File {
                directory,
                template,
            } => {
                self.create_entry(
                    directory.clone(),
                    parse_name(first),
                    template.clone(),
                    false,
                    cx,
                );
            }
            Intent::Rename { directory, path } => {
                let name = parse_name(first);
                if path.file_name() != Some(&name) {
                    // Reselect it under its new name, as renaming in the view does (S21).
                    if self.location == *directory {
                        self.pending_select = vec![directory.join(&name)];
                    }
                    self.rename_with_undo(directory.clone(), vec![(path.clone(), name)], cx);
                }
            }
            Intent::BatchRename { directory, paths } => {
                let from = parse_name(first);
                let to = parse_name(values.get(1).map_or("", String::as_str));
                let mappings = paths
                    .iter()
                    .filter_map(|path| {
                        let old = path.file_name()?;
                        let changed = replaced(old, &from, &to);
                        (old != changed).then(|| (path.clone(), changed))
                    })
                    .collect::<Vec<_>>();
                if mappings.is_empty() {
                    self.status_notice("No filenames matched".into(), cx);
                } else {
                    self.rename_with_undo(directory.clone(), mappings, cx);
                }
            }
            Intent::Trash {
                paths,
                locked,
                cloud,
            } => {
                let cloud = cloud.is_some();
                dont_ask_again(
                    values,
                    |p| {
                        p.confirm_trash = false;
                        // Only what this question was about.
                        p.confirm_cloud_trash &= !cloud;
                    },
                    cx,
                );
                {
                    let ask = Some(window.window_handle());
                    self.run_trash(
                        TrashCommand::Put(paths.clone()),
                        !locked.is_empty(),
                        ask,
                        cx,
                    )
                }
            }
            Intent::Delete { plans, locked, .. } => {
                dont_ask_again(values, |p| p.confirm_delete = false, cx);
                self.run_trash(TrashCommand::Erase(plans.clone()), *locked > 0, None, cx)
            }
            Intent::DeleteTrash {
                entries,
                empty,
                locked,
            } => {
                if *empty {
                    dont_ask_again(values, |p| p.confirm_empty_trash = false, cx);
                } else {
                    dont_ask_again(values, |p| p.confirm_delete = false, cx);
                }
                self.run_trash(TrashCommand::Delete(entries.clone()), *locked > 0, None, cx)
            }
        }
    }

    pub(super) fn create_entry(
        &mut self,
        directory: PathBuf,
        name: OsString,
        template: Option<Template>,
        folder: bool,
        cx: &mut Context<Self>,
    ) {
        if folder && self.drafting(cx) {
            self.draft_new_folder(directory, name, cx);
            return;
        }
        if self.held_by_draft("A new file", cx) {
            return;
        }
        let source = directory.clone();
        let again = folder.then(|| Again::NewFolder {
            folder: directory.clone(),
            name: name.clone(),
        });
        let task = cx.background_spawn(async move {
            let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
            if folder {
                history.make_folder(&source, &name)
            } else if let Some(template) = template {
                template.make(&history, &source, &name)
            } else {
                history.make_file(&source, &name, None)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |shell, cx| match result {
                Ok(path) if shell.location == directory => shell.load(directory, vec![path], cx),
                Ok(_) => {}
                Err(error) => {
                    let again = again.filter(|_| admin::refused(&error));
                    shell.status_refused(format!("Could not create item · {error:#}"), again, cx)
                }
            });
        })
        .detach();
    }

    /// The notice's Try as Administrator (PLAN-ADMIN). A deletion asks first: it is for good,
    /// even where the Trash was meant.
    pub(super) fn admin_from_notice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(again) = self.notice_admin.take() else {
            return;
        };
        self.notice = None;
        cx.notify();
        let Again::Delete(paths) = &again else {
            drop(admin::enqueue_admin(again, cx));
            return;
        };
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &delete_question(paths),
            Some(&crate::words::bin(
                "It is deleted for good. It doesn't go to the Trash, and Undo can't bring it back.",
            )),
            &["Delete", "Cancel"],
            cx,
        );
        cx.spawn(async move |_, cx| {
            if answer.await == Ok(0) {
                cx.update(|cx| drop(admin::enqueue_admin(again, cx)));
            }
        })
        .detach();
    }

    /// The notice's Undo (UI-32): take back the operation it reported, only if it is still the
    /// latest; otherwise say so and change nothing.
    pub(super) fn undo_from_notice(&mut self, cx: &mut Context<Self>) {
        let Some(expected) = self.notice_undo.take() else {
            return;
        };
        self.status_notice("Undoing…".into(), cx);
        let task = cx.background_spawn(async move {
            let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
            let trash = xx_ops::Trash::system(&xx_desktop::xdg::data_home());
            if history.last_operation()?.as_ref() != Some(&expected) {
                anyhow::bail!("something newer was done since; Edit ▸ Undo takes that back");
            }
            history.undo(&trash)
        });
        cx.spawn(async move |shell, cx| {
            let result = task.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.status_notice(undo_notice(&result), cx);
                trash_changed(cx);
            });
        })
        .detach();
    }

    pub(super) fn undo_file_operation(&mut self, cx: &mut Context<Self>) {
        if self.drafting(cx) {
            self.draft_undo(cx);
            return;
        }
        self.status_notice("Undoing last file operation…".into(), cx);
        let task = cx.background_spawn(async move {
            let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
            let trash = xx_ops::Trash::new(&xx_desktop::xdg::data_home());
            history.undo(&trash)
        });
        cx.spawn(async move |shell, cx| {
            let result = task.await;
            let _ = shell.update(cx, |shell, cx| {
                shell.status_notice(undo_notice(&result), cx);
                trash_changed(cx);
            });
        })
        .detach();
    }

    /// Ctrl+Shift+Z (V15): do again what the last Undo took back, if nothing it touches has
    /// changed; otherwise the notice says what did, and nothing is changed.
    pub(super) fn redo_file_operation(&mut self, cx: &mut Context<Self>) {
        if self.held_by_draft("Redo", cx) {
            return;
        }
        self.status_notice("Redoing…".into(), cx);
        let task = cx.background_spawn(async move {
            let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
            let trash = xx_ops::Trash::new(&xx_desktop::xdg::data_home());
            let result = history.redo(&trash);
            // Redone is undoable again: the notice offers it (UI-32).
            let last = matches!(result, Ok(Some(_)))
                .then(|| history.last_operation().ok().flatten())
                .flatten();
            (result, last)
        });
        cx.spawn(async move |shell, cx| {
            let (result, last) = task.await;
            let _ = shell.update(cx, |shell, cx| {
                let notice = redo_notice(&result);
                match last {
                    Some(last) => shell.status_undoable(notice, last, cx),
                    None => shell.status_notice(notice, cx),
                }
                trash_changed(cx);
            });
        })
        .detach();
    }

    /// `unlock`: the user was asked about the locked items and agreed. `ask` is the window to
    /// ask in whether what the Trash didn't take is to be deleted for good. Some of that comes out
    /// only now: a disk without a Trash on Linux, an item too large for the Recycle Bin.
    fn run_trash(
        &mut self,
        command: TrashCommand,
        unlock: bool,
        ask: Option<gpui::AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) {
        let location = self.location.clone();
        let sound = match command {
            TrashCommand::Put(_) => Some(Sound::Trashed),
            TrashCommand::Delete(_) | TrashCommand::Erase(_) => Some(Sound::Emptied),
            TrashCommand::Restore(_) | TrashCommand::AdoptOld => None,
        };
        // UI-32: Move to Trash says what went, by name for one item, and offers Undo.
        let trashed = match &command {
            TrashCommand::Put(paths) => Some(trashed_words(paths)),
            _ => None,
        };
        let put = trashed.is_some();
        // Items in the Trash itself aren't tried again.
        let asked: Vec<PathBuf> = match &command {
            TrashCommand::Put(paths) => paths.clone(),
            TrashCommand::Erase(plans) => plans.iter().map(xx_ops::ErasePlan::path).collect(),
            _ => Vec::new(),
        };
        let task = cx.background_spawn(async move {
            let result = command.run(unlock);
            let left = still_there(&asked, &result.1);
            if let Some(sound) = sound.filter(|_| result.0 > 0) {
                xx_sys::feedback::play(sound);
            }
            // What Undo would take back now: this trashing, unless recording it failed.
            let last = (put && result.0 > 0)
                .then(|| {
                    xx_ops::UndoHistory::new(crate::operations::job_directory())
                        .last_operation()
                        .ok()
                        .flatten()
                })
                .flatten();
            (result, last, left)
        });
        cx.spawn(async move |shell, cx| {
            let ((completed, mut errors), last, left) = task.await;
            let refused = not_taken(&errors);
            let _ = shell.update(cx, |shell, cx| {
                // Not about a folder that is no longer shown, or over another question.
                let ask = ask.filter(|_| {
                    !refused.is_empty() && shell.location == location && shell.file_prompt.is_none()
                });
                if let Some(window) = ask {
                    errors.retain(|error| !error.is::<xx_ops::NoTrash>());
                    // This view is in use until the update ends.
                    cx.spawn(async move |shell, cx| {
                        let _ = window.update(cx, |_, window, cx| {
                            shell.update(cx, |shell, cx| {
                                shell.prepare_delete(Some(refused), false, true, window, cx)
                            })
                        });
                    })
                    .detach();
                    if completed == 0 && errors.is_empty() {
                        return;
                    }
                }
                let done = match (&trashed, completed) {
                    (Some(words), n) if n > 0 => words(n),
                    (_, n) => format!("{n} {} finished", if n == 1 { "item" } else { "items" }),
                };
                let notice = match errors.first() {
                    Some(error) => format!("{done} · {error:#}"),
                    None => done,
                };
                match last {
                    Some(last) if left.is_none() => shell.status_undoable(notice, last, cx),
                    _ => shell.status_refused(notice, left, cx),
                }
                trash_changed(cx);
            });
        })
        .detach();
    }
}

/// The items that are still there because there is no Trash for them.
fn not_taken(errors: &[anyhow::Error]) -> Vec<PathBuf> {
    (errors.iter())
        .filter_map(|error| error.downcast_ref::<xx_ops::NoTrash>())
        .map(|refused| refused.0.clone())
        .collect()
}

/// What a removal was refused, to try again as administrator: every error must be a refusal.
fn still_there(asked: &[PathBuf], errors: &[anyhow::Error]) -> Option<Again> {
    let left: Vec<PathBuf> = (asked.iter())
        .filter(|path| std::fs::symlink_metadata(path).is_ok())
        .cloned()
        .collect();
    (!left.is_empty() && !errors.is_empty() && errors.iter().all(admin::refused))
        .then_some(Again::Delete(left))
}

fn delete_question(paths: &[PathBuf]) -> String {
    match paths {
        [path] => format!(
            "Delete “{}” as administrator?",
            path.file_name().unwrap_or_default().to_string_lossy()
        ),
        _ => format!(
            "Delete {} items as administrator?",
            xx_core::format_count(paths.len() as u64)
        ),
    }
}

const TRASH: &str = crate::words::on_windows("Recycle Bin", "Trash");

/// "Moved “notes.txt” to the Trash" for one item, "Moved 3 items to the Trash" for more (UI-32),
/// given how many went.
fn trashed_words(paths: &[PathBuf]) -> impl Fn(usize) -> String + Send + 'static {
    let name = match paths {
        [path] => path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned()),
        _ => None,
    };
    move |count| match (&name, count) {
        (Some(name), 1) => format!("Moved “{name}” to the {TRASH}"),
        (_, 1) => format!("Moved 1 item to the {TRASH}"),
        (_, n) => format!(
            "Moved {} items to the {TRASH}",
            xx_core::format_count(n as u64)
        ),
    }
}

enum TrashCommand {
    Put(Vec<PathBuf>),
    Restore(Vec<PathBuf>),
    Delete(Vec<xx_ops::TrashEntry>),
    Erase(Vec<xx_ops::ErasePlan>),
    AdoptOld,
}

impl TrashCommand {
    fn run(self, unlock: bool) -> (usize, Vec<anyhow::Error>) {
        let mut trash = xx_ops::Trash::system(&xx_desktop::xdg::data_home());
        if unlock {
            trash = trash.unlocking();
        }
        let mut errors = Vec::new();
        let mut completed = 0;
        let mut track = |result: anyhow::Result<()>| match result {
            Ok(()) => completed += 1,
            Err(error) => errors.push(error),
        };
        match self {
            Self::Put(paths) => {
                let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
                return history.trash(&trash, &paths);
            }
            Self::AdoptOld => return trash.adopt_old_items(),
            Self::Erase(plans) => {
                for plan in plans {
                    track(if unlock { plan.unlocking() } else { plan }.run());
                }
            }
            Self::Delete(entries) => {
                for entry in entries {
                    track(trash.delete(&entry));
                }
            }
            Self::Restore(paths) => match trash.entries() {
                Ok(entries) => {
                    for entry in entries.iter().filter(|entry| paths.contains(&entry.path)) {
                        track(trash.restore(entry).map(|_| ()));
                    }
                }
                Err(error) => track(Err(error)),
            },
        }
        (completed, errors)
    }
}

fn trash_question(count: usize, locked: &[PathBuf]) -> String {
    let items = if count == 1 { "item" } else { "items" };
    match locked {
        [] => format!("Move {count} selected {items} to the {TRASH}?"),
        [path] => {
            let name = path.file_name().unwrap_or(path.as_os_str());
            let rest = if count == 1 {
                format!("Move it to the {TRASH} anyway?")
            } else {
                format!("Move all {count} selected items to the {TRASH} anyway?")
            };
            format!("“{}” is locked. {rest}", name.to_string_lossy())
        }
        locked if locked.len() == count => {
            format!("All {count} selected items are locked. Move them to the {TRASH} anyway?")
        }
        locked => format!(
            "{} of the {count} selected items are locked. Move all of them to the {TRASH} anyway?",
            locked.len()
        ),
    }
}

/// Added to the question before deleting for good.
pub(crate) fn locked_note(locked: usize) -> String {
    const LOCKED: &str = crate::words::on_windows("read-only", "locked");
    match locked {
        0 => String::new(),
        1 => format!(" This includes 1 {LOCKED} item."),
        count => format!(" This includes {count} {LOCKED} items."),
    }
}

/// Added to the question when the items are in a cloud folder (MAC-C5).
pub(crate) fn cloud_note(provider: Option<&str>, count: usize) -> String {
    provider.map_or_else(String::new, |provider| {
        let them = if count == 1 { "it" } else { "them" };
        format!(" This also removes {them} from {provider} on your other devices.")
    })
}

/// Whether `link` is one of Windows' shortcuts, not a link of the file system.
fn is_shortcut(link: &Path) -> bool {
    #[cfg(windows)]
    let shortcut = xx_core::alias::is_shortcut(link)
        && std::fs::symlink_metadata(link).is_ok_and(|meta| meta.is_file());
    #[cfg(not(windows))]
    let shortcut = {
        let _ = link;
        false
    };
    shortcut
}

/// Where a link says it leads.
fn leads_to(link: &Path) -> Option<PathBuf> {
    if is_shortcut(link) {
        xx_core::alias::resolve(link, false).ok()
    } else {
        std::fs::read_link(link).ok()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn renaming_says_what_changed() {
        let one = [("/a/old.txt".into(), "new.txt".into())];
        assert_eq!(super::renamed_words(&one), "Renamed “old.txt” to “new.txt”");
        let two = [("/a/x".into(), "y".into()), ("/a/p".into(), "q".into())];
        assert_eq!(super::renamed_words(&two), "Renamed 2 items");
    }

    #[test]
    fn trashing_says_what_went() {
        let one = super::trashed_words(&["/home/me/notes.txt".into()]);
        assert_eq!(one(1), crate::words::bin("Moved “notes.txt” to the Trash"));
        let many = super::trashed_words(&["/a".into(), "/b".into(), "/c".into()]);
        assert_eq!(many(3), crate::words::bin("Moved 3 items to the Trash"));
        assert_eq!(many(1), crate::words::bin("Moved 1 item to the Trash"));
        assert_eq!(
            super::trashed_words(&[])(1_200),
            crate::words::bin("Moved 1,200 items to the Trash")
        );
    }

    use super::*;

    #[test]
    fn only_what_the_trash_did_not_take_is_asked_about() {
        let large = PathBuf::from("/films/large.mkv");
        let errors = [
            anyhow::anyhow!("Access denied"),
            anyhow::anyhow!("Too large").context(xx_ops::NoTrash(large.clone())),
        ];
        assert_eq!(not_taken(&errors), [large]);
        assert!(not_taken(&errors[..1]).is_empty());
    }

    #[test]
    fn locked_items_are_named_in_the_question() {
        let paths = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
        for (count, locked, text) in [
            (1, &[][..], "Move 1 selected item to the Trash?"),
            (1, &["/a/x"], "“x” is locked. Move it to the Trash anyway?"),
            (
                3,
                &["/a/x"],
                "“x” is locked. Move all 3 selected items to the Trash anyway?",
            ),
            (
                2,
                &["/a/x", "/a/y"],
                "All 2 selected items are locked. Move them to the Trash anyway?",
            ),
            (
                5,
                &["/a/x", "/a/y"],
                "2 of the 5 selected items are locked. Move all of them to the Trash anyway?",
            ),
        ] {
            assert_eq!(
                trash_question(count, &paths(locked)),
                crate::words::bin(text)
            );
        }
        assert_eq!(locked_note(0), "");
    }
}
