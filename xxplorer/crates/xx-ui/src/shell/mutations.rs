//! File operation commands and their dialogs.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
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
use crate::theme::Palette;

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
    _dismissed: Subscription,
}

#[derive(Clone)]
enum Intent {
    Folder(PathBuf),
    ServerTrust {
        server: xx_sys::network::Server,
        key: xx_sys::network::sftp::HostKey,
    },
    Archive {
        action: xx_ops::archive::Action,
        directory: PathBuf,
        name: OsString,
    },
    File {
        directory: PathBuf,
        template: Option<PathBuf>,
    },
    Rename {
        directory: PathBuf,
        path: PathBuf,
    },
    BatchRename {
        directory: PathBuf,
        paths: Vec<PathBuf>,
    },
    /// Move to the Trash, when `[confirm] trash` asks first (S8).
    Trash(Vec<PathBuf>),
    Delete(Vec<xx_ops::ErasePlan>),
    DeleteTrash {
        entries: Vec<xx_ops::TrashEntry>,
        empty: bool,
    },
    /// Dolphin's Edit… on a Places entry: its label and location (B12).
    EditPlace(xx_desktop::places::Place),
    /// Create New ▸ Link to File or Folder… (`url` false) or Link to Location (URL)… (B11).
    Link {
        directory: PathBuf,
        url: bool,
    },
    /// LUKS passphrase for a udisks2 block (masked; passed straight to udisks2).
    Unlock {
        block: String,
        label: String,
    },
    /// A drive's filesystem label (research.md "Rename the drive label").
    RenameDrive {
        block: String,
        label: String,
        fs: xx_sys::format::Filesystem,
        mount: Option<PathBuf>,
    },
    /// A new tag for the selected items (M7).
    NewTag(Vec<PathBuf>),
    /// A folder to add to the Gallery (2026-12-03).
    GalleryFolder,
    /// Name the search on screen and keep it in the sidebar (M7).
    SaveSearch {
        folder: PathBuf,
        query: String,
    },
}

struct TrashChanged;
impl Global for TrashChanged {}

/// Trash's contents changed (an undo moved things in or out): Trash views reload.
pub(crate) fn trash_changed(cx: &mut App) {
    cx.set_global(TrashChanged);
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

impl Shell {
    pub(super) fn prompt_server_trust(
        &mut self,
        server: xx_sys::network::Server,
        key: xx_sys::network::sftp::HostKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt(Intent::ServerTrust { server, key }, window, cx);
    }

    pub(super) fn prompt_compress(
        &mut self,
        sources: Vec<PathBuf>,
        format: xx_ops::archive::Format,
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
        self.prompt(
            Intent::Archive {
                action: xx_ops::archive::Action::Compress { sources, format },
                directory: self.location.clone(),
                name,
            },
            window,
            cx,
        );
    }

    pub(crate) fn is_trash(&self) -> bool {
        self.location == xx_desktop::places::trash_files_dir()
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
            let trash = xx_ops::Trash::new(&data);
            let mut folders = Vec::new();
            let mut entries = Vec::new();
            for item in trash.entries()? {
                let Some(mut entry) = xx_core::fs::stat_entry(&item.path) else {
                    continue;
                };
                if let Some(parent) = item.path.parent() {
                    folders.push(parent.to_owned());
                }
                super::annotate(&mut entry, mime.as_deref());
                if let Some(name) = item.original.file_name() {
                    entry.display_name = name.to_string_lossy().into_owned();
                }
                entry.trash = Some(Box::new(xx_core::entry::TrashInfo::new(
                    item.original.clone(),
                    &item.deletion_date,
                )));
                entries.push(entry);
            }
            let home = data.join("Trash/files");
            if home.is_dir() {
                folders.push(home);
            }
            folders.sort();
            folders.dedup();
            Ok::<_, anyhow::Error>((entries, folders))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.listing.loading = false;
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
                        this.set_problem(
                            xx_core::problem::Problem::new(
                                xx_core::problem::Kind::Failed(format!("{error:#}")),
                                location,
                            ),
                            cx,
                        )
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
                .map(|(index, file)| {
                    MenuItem::new(
                        format!("template:{index}"),
                        file.file_name()
                            .unwrap_or(file.as_os_str())
                            .to_string_lossy(),
                    )
                }),
        );
        // Dolphin's Create New ends with links (B11).
        choices.push(MenuItem::separator());
        choices.push(MenuItem::new("new-link", "Link to file or folder…"));
        choices.push(MenuItem::new("new-url-link", "Link to location (URL)…"));
        vec![
            MenuItem::new("new-folder", "New folder…").shortcut("Ctrl+Shift+N"),
            MenuItem::new("new-file-menu", "New file").submenu(choices),
        ]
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
            (0, _) => "Trash is empty".to_string(),
            (n, 0) => format!("{n} {} in Trash", if n == 1 { "item" } else { "items" }),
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
                    Button::new("Empty Trash…")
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
            MenuItem::new("empty-trash", "Empty Trash…")
                .destructive(true)
                .disabled(self.listing.total_len() == 0),
        );
        items
    }

    /// On a read-only share (N6), say so instead of asking for a name that can't be used.
    fn refused_read_only(&mut self, path: &Path, cx: &mut Context<Self>) -> bool {
        let refused = xx_core::shares::read_only_share(path);
        if refused {
            self.status_notice(xx_core::shares::ReadOnlyShare.to_string(), cx);
        }
        refused
    }

    pub(super) fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_trash() && !self.refused_read_only(&self.location.clone(), cx) {
            self.prompt(Intent::Folder(self.location.clone()), window, cx);
        }
    }

    pub(super) fn new_file(
        &mut self,
        template: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_trash() && !self.refused_read_only(&self.location.clone(), cx) {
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
        if self.is_trash() || paths.iter().any(|path| self.refused_read_only(path, cx)) {
            return;
        }
        match paths.as_slice() {
            [] => {}
            [path] if self.begin_inline_rename(path.clone(), window, cx) => {}
            [path] => self.prompt(
                Intent::Rename {
                    directory: self.location.clone(),
                    path: path.clone(),
                },
                window,
                cx,
            ),
            _ => self.prompt(
                Intent::BatchRename {
                    directory: self.location.clone(),
                    paths,
                },
                window,
                cx,
            ),
        }
    }

    pub(super) fn confirm_delete(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !paths.is_empty() {
            self.prepare_delete(Some(paths), self.is_trash(), window, cx);
        }
    }

    pub(super) fn confirm_empty_trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_delete(None, true, window, cx);
    }

    fn prepare_delete(
        &mut self,
        paths: Option<Vec<PathBuf>>,
        in_trash: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let location = self.location.clone();
        let task = cx.background_spawn(async move {
            if in_trash {
                let trash = xx_ops::Trash::new(&xx_desktop::xdg::data_home());
                let mut entries = trash.entries()?;
                let empty = paths.is_none();
                if let Some(paths) = paths {
                    entries.retain(|entry| paths.contains(&entry.path));
                }
                anyhow::ensure!(!entries.is_empty(), "There are no matching Trash items");
                Ok(Intent::DeleteTrash { entries, empty })
            } else {
                let plans = paths
                    .unwrap_or_default()
                    .iter()
                    .map(|path| xx_ops::ErasePlan::prepare(path))
                    .collect::<anyhow::Result<Vec<_>>>()?;
                Ok::<_, anyhow::Error>(Intent::Delete(plans))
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
                            this.status_notice(format!("Cannot delete items · {error:#}"), cx)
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
        if paths.is_empty() {
            return;
        }
        if crate::settings::general(cx).confirm_trash {
            self.prompt(Intent::Trash(paths), window, cx);
        } else {
            self.run_trash(TrashCommand::Put(paths), cx);
        }
    }

    /// Whether `intent` asks before it runs (S8); the others run at once.
    fn asks(intent: &Intent, cx: &App) -> bool {
        let prefs = crate::settings::general(cx);
        match intent {
            Intent::Delete(_) | Intent::DeleteTrash { empty: false, .. } => prefs.confirm_delete,
            Intent::DeleteTrash { empty: true, .. } => prefs.confirm_empty_trash,
            Intent::Trash(_) => prefs.confirm_trash,
            _ => true,
        }
    }

    pub(super) fn restore_trash(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.is_trash() && !paths.is_empty() {
            self.run_trash(TrashCommand::Restore(paths), cx);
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
            Intent::File { template, .. } => {
                let initial = template
                    .as_ref()
                    .and_then(|file| file.file_name())
                    .map_or_else(String::new, editable_name);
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
                    "Tag the selected item. Tags show in the sidebar and in Dolphin.".to_owned()
                } else {
                    format!(
                        "Tag the {} selected items. Tags show in the sidebar and in Dolphin.",
                        paths.len()
                    )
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
            Intent::RenameDrive { label, fs, .. } => (
                "Rename drive",
                Some(format!(
                    "The new name for {label} ({}). Where it mounts changes the next time it's \
                     plugged in.",
                    fs.name()
                )),
                "Rename",
                vec![("Name", label.clone())],
            ),
            Intent::Unlock { label, .. } => (
                "Unlock encrypted volume",
                Some(format!("Enter the passphrase for {label}.")),
                "Unlock",
                vec![("Passphrase", String::new())],
            ),
            Intent::Trash(paths) => (
                "Move to Trash",
                Some(format!(
                    "Move {} selected {} to the Trash?",
                    paths.len(),
                    if paths.len() == 1 { "item" } else { "items" }
                )),
                "Move to Trash",
                Vec::new(),
            ),
            Intent::Delete(paths) => (
                "Delete permanently",
                Some(format!(
                    "Permanently delete {} selected {}?",
                    paths.len(),
                    if paths.len() == 1 { "item" } else { "items" }
                )),
                "Delete",
                Vec::new(),
            ),
            Intent::DeleteTrash { entries, empty } => (
                if *empty {
                    "Empty Trash"
                } else {
                    "Delete permanently"
                },
                Some(format!(
                    "Permanently delete {} {} from the Trash?",
                    entries.len(),
                    if entries.len() == 1 { "item" } else { "items" }
                )),
                if *empty { "Empty Trash" } else { "Delete" },
                Vec::new(),
            ),
        };
        let destructive = matches!(intent, Intent::Delete(_) | Intent::DeleteTrash { .. });
        let requires_button = matches!(intent, Intent::ServerTrust { .. });
        let checkbox = match &intent {
            Intent::Trash(_) | Intent::Delete(_) | Intent::DeleteTrash { .. } => {
                Some("Don't ask again")
            }
            _ => None,
        }
        .map(|label| cx.new(|_| Checkbox::new(label, false)));
        // With more than one field, each gets a visible caption (TextField's label is only
        // for screen readers).
        let captions: Vec<&'static str> = if fields.len() > 1 {
            fields.iter().map(|(label, _)| *label).collect()
        } else {
            Vec::new()
        };
        let muted = crate::theme::palette(cx).text_muted;
        let fields: Vec<_> = fields
            .into_iter()
            .map(|(label, value)| {
                let secure = matches!(label, "Password" | "Passphrase");
                let field = cx.new(|cx| TextField::new(cx).with_label(label).secure(secure));
                field.update(cx, |field, cx| {
                    field.set_value(value, cx);
                    field.select_all();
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
                                .child(text.clone())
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
            _dismissed: dismissed,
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
        let setting = crate::settings::general(cx).run_executables;
        let volumes = crate::volumes::list(cx);
        let untrusted = crate::volumes::containing(&volumes, &path)
            .is_some_and(|v| v.kind == xx_sys::mounts::VolumeKind::Network || v.removable);
        let mime = cx.try_global::<super::Desktop>().map(|d| d.mime.clone());
        let check = cx.background_spawn({
            let path = path.clone();
            async move {
                let program = xx_desktop::executables::program(&path);
                // The type, to open a program in its app: only for programs (reads the file).
                let kind = program.and(mime).map(|db| db.guess(&path, false));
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
                    let app = kind.as_deref().and_then(|mime| {
                        let d = cx.try_global::<super::Desktop>()?;
                        d.apps.default_for(&d.mime, mime).cloned()
                    });
                    match decide(setting, program, untrusted) {
                        Decision::Open if program.is_none() => super::open_file(&path, cx),
                        Decision::Open => match app {
                            Some(app) => this.launch_entry(app, vec![path], cx),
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
        app: Option<xx_desktop::apps::DesktopEntry>,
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
                        (Choice::Open, Some(app)) => shell.launch_entry(app, vec![path], cx),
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
                            .child(text.clone()),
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
                            .child(button(
                                "Run in terminal",
                                2,
                                Choice::Terminal,
                                Variant::Outline,
                            ))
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
            _dismissed: dismissed,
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
        if self.is_trash() || self.refused_read_only(&self.location.clone(), cx) {
            return;
        }
        let directory = self.location.clone();
        self.prompt(Intent::Link { directory, url }, window, cx);
    }

    /// Open with ▸ Other Application… (B11): every installed app, to open `targets` with.
    pub(super) fn prompt_open_with_other(
        &mut self,
        targets: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() {
            return;
        }
        let options: Vec<mkit::select::OptionItem> = cx
            .global::<crate::Desktop>()
            .apps
            .all()
            .into_iter()
            .map(|a| mkit::select::OptionItem::new(a.id.clone(), a.name.clone()))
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
        let dialog = cx.new(move |cx| {
            let mut dialog = Dialog::with_content("Open with", move || {
                let open = open.clone();
                let close = close.clone();
                let chosen = chosen.clone();
                let targets = targets.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .w(px(360.))
                    .child(format!("Choose an application to open {what}."))
                    .child(chosen.clone())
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
                                let _ = open.update(cx, |shell, cx| {
                                    shell.dismiss_prompt(window, cx);
                                    if let Some(app) = app {
                                        shell.open_with(&app, targets, cx);
                                    }
                                });
                            })),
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
            dialog,
            _dismissed: dismissed,
        });
        cx.notify();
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

    pub(super) fn prompt_save_search(
        &mut self,
        folder: PathBuf,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt(Intent::SaveSearch { folder, query }, window, cx);
    }

    pub(super) fn prompt_unlock(
        &mut self,
        block: String,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt(Intent::Unlock { block, label }, window, cx);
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
            label: v.label.clone(),
            fs,
            mount: v.mount_point.clone(),
        };
        self.prompt(intent, window, cx);
    }

    fn dismiss_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            Intent::ServerTrust { server, key } => {
                self.connect_server(server.clone(), None, Some(key.clone()), window, cx);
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
            Intent::SaveSearch { folder, query } => {
                let search = xx_core::searches::SavedSearch {
                    name: first.trim().to_owned(),
                    folder: folder.clone(),
                    query: query.clone(),
                };
                match crate::searches::add(search, cx) {
                    Ok(()) => {
                        self.status_notice(format!("Saved “{}” under Searches", first.trim()), cx)
                    }
                    Err(error) => {
                        self.status_notice(format!("Couldn't save the search · {error}"), cx)
                    }
                }
            }
            Intent::Unlock { block, label } => {
                self.unlock_volume(block.clone(), label.clone(), first.to_string(), cx);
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
                    crate::operations::rename(directory.clone(), vec![(path.clone(), name)], cx);
                }
            }
            Intent::BatchRename { directory, paths } => {
                let from = parse_name(first);
                let to = parse_name(values.get(1).map_or("", String::as_str));
                let mappings = paths
                    .iter()
                    .filter_map(|path| {
                        let old = path.file_name()?.as_bytes();
                        let changed = replace_bytes(old, from.as_bytes(), to.as_bytes());
                        (old != changed).then(|| (path.clone(), OsString::from_vec(changed)))
                    })
                    .collect::<Vec<_>>();
                if mappings.is_empty() {
                    self.status_notice("No filenames matched".into(), cx);
                } else {
                    crate::operations::rename(directory.clone(), mappings, cx);
                }
            }
            Intent::Trash(paths) => {
                dont_ask_again(values, |p| p.confirm_trash = false, cx);
                self.run_trash(TrashCommand::Put(paths.clone()), cx)
            }
            Intent::Delete(plans) => {
                dont_ask_again(values, |p| p.confirm_delete = false, cx);
                self.run_trash(TrashCommand::Erase(plans.clone()), cx)
            }
            Intent::DeleteTrash { entries, empty } => {
                if *empty {
                    dont_ask_again(values, |p| p.confirm_empty_trash = false, cx);
                } else {
                    dont_ask_again(values, |p| p.confirm_delete = false, cx);
                }
                self.run_trash(TrashCommand::Delete(entries.clone()), cx)
            }
        }
    }

    fn create_entry(
        &mut self,
        directory: PathBuf,
        name: OsString,
        template: Option<PathBuf>,
        folder: bool,
        cx: &mut Context<Self>,
    ) {
        let source = directory.clone();
        let task = cx.background_spawn(async move {
            let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
            if folder {
                history.make_folder(&source, &name)
            } else {
                history.make_file(&source, &name, template.as_deref())
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |shell, cx| match result {
                Ok(path) if shell.location == directory => shell.load(directory, vec![path], cx),
                Ok(_) => {}
                Err(error) => shell.status_notice(format!("Could not create item · {error:#}"), cx),
            });
        })
        .detach();
    }

    pub(super) fn undo_file_operation(&mut self, cx: &mut Context<Self>) {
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

    fn run_trash(&mut self, command: TrashCommand, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async move { command.run() });
        cx.spawn(async move |shell, cx| {
            let (completed, errors) = task.await;
            let _ = shell.update(cx, |shell, cx| {
                let notice = if let Some(error) = errors.first() {
                    format!("{completed} finished · {error:#}")
                } else {
                    format!(
                        "{completed} {} finished",
                        if completed == 1 { "item" } else { "items" }
                    )
                };
                shell.status_notice(notice, cx);
                cx.set_global(TrashChanged);
            });
        })
        .detach();
    }
}

enum TrashCommand {
    Put(Vec<PathBuf>),
    Restore(Vec<PathBuf>),
    Delete(Vec<xx_ops::TrashEntry>),
    Erase(Vec<xx_ops::ErasePlan>),
}

impl TrashCommand {
    fn run(self) -> (usize, Vec<anyhow::Error>) {
        let trash = xx_ops::Trash::new(&xx_desktop::xdg::data_home());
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
            Self::Erase(plans) => {
                for plan in plans {
                    track(plan.run());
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

fn editable_name(name: &OsStr) -> String {
    let bytes = name.as_bytes();
    if let Ok(text) = std::str::from_utf8(bytes)
        && !text.contains(|ch: char| ch.is_control())
    {
        return text.replace('\\', "\\\\");
    }
    use std::fmt::Write;
    let mut result = String::new();
    for &b in bytes {
        if b == b'\\' {
            result.push_str("\\\\");
        } else if b.is_ascii_graphic() || b == b' ' {
            result.push(char::from(b));
        } else {
            let _ = write!(result, "\\x{b:02X}");
        }
    }
    result
}

fn parse_name(input: &str) -> OsString {
    let mut rest = input.as_bytes();
    let mut out = Vec::new();
    while let Some((&byte, tail)) = rest.split_first() {
        if let [b'\\', b'\\', ..] = rest {
            out.push(byte);
            rest = &rest[2..];
        } else if let [b'\\', b'x', a, b, ..] = rest
            && let (Some(a), Some(b)) = (char::from(*a).to_digit(16), char::from(*b).to_digit(16))
        {
            out.push((a * 16 + b) as u8);
            rest = &rest[4..];
        } else {
            out.push(byte);
            rest = tail;
        }
    }
    OsString::from_vec(out)
}

fn replace_bytes(mut name: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let mut result = Vec::new();
    while let Some(index) = name.windows(from.len()).position(|bytes| bytes == from) {
        result.extend_from_slice(&name[..index]);
        result.extend_from_slice(to);
        name = &name[index + from.len()..];
    }
    result.extend_from_slice(name);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaped_name_round_trips_byte_names_and_backslashes() {
        let name = OsStr::from_bytes(b"a-\xff\n\\xFF");
        assert_eq!(parse_name(&editable_name(name)), name);
        assert_eq!(
            replace_bytes(name.as_bytes(), b"a-", b"new-"),
            b"new-\xff\n\\xFF"
        );
    }
}
