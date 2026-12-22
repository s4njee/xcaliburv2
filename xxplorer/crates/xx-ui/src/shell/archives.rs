//! Read-only archive browsing. Extraction starts a separate queued file operation.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use crate::scale::px;
use gpui::{
    Context, Entity, EntityId, Focusable, IntoElement, ParentElement, Render, Styled, Subscription,
    WeakEntity, Window, div, prelude::*, uniform_list,
};
use mkit::button::{Button, Size, Variant};
use mkit::context_menu::MenuItem;
use mkit::dialog::{Dialog, OpenChanged};
use xx_core::format_size;
use xx_ops::JobControl;
use xx_ops::archive::{self, Entry, EntryKind, Format, MacMetadata};

use super::Shell;
use crate::theme::palette;
use crate::widgets::icon;

pub(super) struct ArchivePrompt {
    dialog: Entity<Dialog>,
    _dismissed: Subscription,
}

/// An extraction's request, kept for Retry.
#[derive(Clone)]
pub(super) struct ExtractParams {
    pub source: PathBuf,
    pub output: PathBuf,
    pub placement: archive::Placement,
    pub options: archive::ReadOptions,
    pub trash_after: bool,
    /// Show the output in the file view when done (Extract To…'s "Open the destination").
    pub reveal: bool,
}

/// The Extract To… options dialog (plan-extract §5.4).
pub(super) struct OptionsPrompt {
    dialog: Entity<Dialog>,
    _subs: Vec<Subscription>,
}

/// What Retry runs again.
#[derive(Clone)]
pub(super) enum RetryWith {
    Extract(ExtractParams),
    Test(PathBuf, archive::ReadOptions),
}

pub(super) struct ExtractPrompt {
    dialog: Entity<Dialog>,
    view: Entity<crate::extract::ExtractDialog>,
    retry: RetryWith,
    _subs: Vec<Subscription>,
}

type Folders = BTreeMap<PathBuf, Vec<Entry>>;

struct ArchiveView {
    source: PathBuf,
    shell: WeakEntity<Shell>,
    folder: PathBuf,
    result: Option<Result<Folders, String>>,
    /// Members chosen for Extract Selected (paths in the archive, any folder).
    selected: BTreeSet<PathBuf>,
    cancel: JobControl,
}

impl ArchiveView {
    fn new(path: PathBuf, shell: WeakEntity<Shell>, cx: &mut Context<Self>) -> Self {
        let source = path.clone();
        let cancel = JobControl::default();
        let task = {
            let cancel = cancel.clone();
            cx.background_spawn(async move {
                let mut folders: Folders = BTreeMap::new();
                for entry in archive::list(&path, &cancel).map_err(|e| format!("{e:#}"))? {
                    let parent = entry.path.parent().unwrap_or(Path::new("")).to_path_buf();
                    folders.entry(parent).or_default().push(entry);
                }
                for entries in folders.values_mut() {
                    entries.sort_by_key(|entry| entry.kind != EntryKind::Directory);
                }
                Ok(folders)
            })
        };
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.result = Some(result);
                cx.notify();
            });
        })
        .detach();
        Self {
            source,
            shell,
            folder: PathBuf::new(),
            result: None,
            selected: BTreeSet::new(),
            cancel,
        }
    }

    /// A click on a member: select it (Ctrl toggles it in the selection); a double click on a
    /// folder opens it.
    fn click(
        &mut self,
        path: &Path,
        folder: bool,
        event: &gpui::ClickEvent,
        cx: &mut Context<Self>,
    ) {
        if folder && event.click_count() >= 2 {
            self.folder = path.to_path_buf();
            self.selected.clear();
        } else if event.modifiers().control {
            if !self.selected.remove(path) {
                self.selected.insert(path.to_path_buf());
            }
        } else {
            self.selected = BTreeSet::from([path.to_path_buf()]);
        }
        cx.notify();
    }
}

/// What a browser button does once the browser is closed.
type BrowserAction = fn(&mut Shell, PathBuf, Vec<PathBuf>, &mut Window, &mut Context<Shell>);

impl Drop for ArchiveView {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Render for ArchiveView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let ready = matches!(self.result, Some(Ok(_)));
        let count = self.selected.len();
        let button =
            |label: String, id: usize, variant: Variant, enabled: bool, f: BrowserAction| {
                let this = this.clone();
                Button::new(label)
                    .id(id)
                    .variant(variant)
                    .disabled(!enabled)
                    .on_activate(move |window, cx| {
                        let Ok((shell, source, selected)) = this.read_with(cx, |v, _| {
                            (
                                v.shell.clone(),
                                v.source.clone(),
                                v.selected.iter().cloned().collect::<Vec<_>>(),
                            )
                        }) else {
                            return;
                        };
                        let _ = shell.update(cx, |shell, cx| {
                            shell.close_archive(window, cx);
                            f(shell, source, selected, window, cx);
                        });
                    })
            };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(self.members(window, cx))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.))
                    .child(button(
                        "Close".into(),
                        0,
                        Variant::Outline,
                        true,
                        |_, _, _, _, _| {},
                    ))
                    .child(button(
                        "Extract Here".into(),
                        2,
                        Variant::Outline,
                        ready,
                        |shell, source, _, window, cx| {
                            let prefs = crate::settings::archives(cx);
                            let placement =
                                if prefs.extract_here == xx_core::config::ExtractHere::Folder {
                                    archive::Placement::Unique
                                } else {
                                    archive::Placement::Smart
                                };
                            shell.extract(source, placement, prefs.trash_archive_after, window, cx)
                        },
                    ))
                    .child(button(
                        "Extract To…".into(),
                        1,
                        Variant::Outline,
                        ready,
                        |shell, source, _, window, cx| {
                            shell.prompt_extract_options(source, Vec::new(), window, cx)
                        },
                    ))
                    .child(button(
                        if count > 0 {
                            format!("Extract Selected ({count})…")
                        } else {
                            "Extract Selected…".into()
                        },
                        3,
                        Variant::Default,
                        ready && count > 0,
                        |shell, source, selected, window, cx| {
                            shell.prompt_extract_options(source, selected, window, cx)
                        },
                    )),
            )
    }
}

impl ArchiveView {
    fn members(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let p = palette(cx);
        let panel = div().w(px(510.)).max_w_full().flex().flex_col().gap(px(8.));
        let entries = match &self.result {
            Some(Ok(folders)) => folders.get(&self.folder).map_or(&[][..], Vec::as_slice),
            Some(Err(error)) => {
                return panel.child(div().text_color(p.danger).child(error.clone()));
            }
            None => return panel.child(div().text_color(p.text_muted).child("Reading archive…")),
        };
        let at_root = self.folder.as_os_str().is_empty();
        let path = if at_root {
            "/".into()
        } else {
            format!("/{}", self.folder.display())
        };
        let folder = self.folder.clone();
        let mut list_id = DefaultHasher::new();
        folder.hash(&mut list_id);
        let height = (window.viewport_size().height - px(225.))
            .clamp(px(112.), px(440.))
            .min(px(entries.len().min(16) as f32 * 28.));
        panel
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("Up")
                            .id(10)
                            .size(Size::Small)
                            .variant(Variant::Outline)
                            .disabled(at_root)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.folder.pop();
                                this.selected.clear();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_color(p.text_muted)
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(path),
                    ),
            )
            .when(entries.is_empty(), |d| {
                d.child(div().text_color(p.text_muted).child("Empty folder"))
            })
            .when(!entries.is_empty(), |d| {
                d.child(
                    uniform_list(
                        ("archive-members", list_id.finish()),
                        entries.len(),
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            let Some(Ok(folders)) = &this.result else {
                                return Vec::new();
                            };
                            let Some(entries) = folders.get(&folder) else {
                                return Vec::new();
                            };
                            range
                                .filter_map(|index| {
                                    let entry = entries.get(index)?;
                                    let name =
                                        entry.path.file_name()?.to_string_lossy().into_owned();
                                    let path = entry.path.clone();
                                    let is_folder = entry.kind == EntryKind::Directory;
                                    let selected = this.selected.contains(&path);
                                    let (image, summary) = match entry.kind {
                                        EntryKind::Directory => ("folder", "Folder".into()),
                                        EntryKind::File => ("file", format_size(entry.size)),
                                        EntryKind::Symlink | EntryKind::Hardlink => {
                                            ("link", "Link".into())
                                        }
                                        EntryKind::Special => ("file", "Special entry".into()),
                                    };
                                    Some(
                                        div()
                                            .id(("archive-member", index))
                                            .h(px(28.))
                                            .w_full()
                                            .px(px(4.))
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .rounded(p.corner(4.))
                                            .cursor_pointer()
                                            .when(selected, |d| d.bg(p.accent.opacity(0.35)))
                                            .when(!selected, |d| d.hover(|style| style.bg(p.hover)))
                                            .on_click(cx.listener(move |this, e, _, cx| {
                                                this.click(&path, is_folder, e, cx)
                                            }))
                                            .child(icon(image, 14., p.text_muted))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .child(name),
                                            )
                                            .child(div().text_color(p.text_muted).child(summary)),
                                    )
                                })
                                .collect()
                        }),
                    )
                    .h(height),
                )
            })
    }
}

pub(super) fn compress_menu() -> MenuItem {
    MenuItem::new("archive-compress", "Compress…")
        .icon("icons/archive.svg")
        .submenu(
            compress_choices()
                .into_iter()
                .map(|(choice, label)| MenuItem::new(format!("archive-compress:{choice}"), label))
                .collect(),
        )
}

/// Compress ▸'s choices as (action suffix, label). On a Mac, zip comes twice (MAC-Z2): "ZIP"
/// keeps Mac metadata as Finder's Compress does, and "ZIP for Other Systems" leaves it out,
/// with `.DS_Store` and `._` files.
pub(crate) fn compress_choices() -> Vec<(String, String)> {
    let mut choices = Vec::new();
    for format in Format::WRITABLE {
        let extension = format.extension();
        choices.push((extension.to_owned(), extension.to_uppercase()));
        if cfg!(target_os = "macos") && format == Format::Zip {
            choices.push((
                format!("{extension}-clean"),
                "ZIP for Other Systems".to_owned(),
            ));
        }
    }
    choices
}

/// The format and Mac metadata handling an action suffix from [`compress_choices`] stands for.
pub(crate) fn compress_choice(choice: &str) -> Option<(Format, MacMetadata)> {
    let (extension, clean) = match choice.strip_suffix("-clean") {
        Some(extension) => (extension, true),
        None => (choice, false),
    };
    let format = Format::WRITABLE
        .into_iter()
        .find(|format| format.extension() == extension)?;
    let mac = match (cfg!(target_os = "macos") && format == Format::Zip, clean) {
        (true, true) => MacMetadata::Clean,
        (true, false) => MacMetadata::Keep,
        (false, true) => return None,
        (false, false) => MacMetadata::Leave,
    };
    Some((format, mac))
}

/// Zip containers that people treat as documents, not archives: offered under Extract ▸ only,
/// never as the top-level Extract Here (plan-extract §2.1).
fn is_document(entry: &xx_core::Entry) -> bool {
    let ext = entry
        .path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp" | "odg" | "epub"
    ) || entry.mime.as_deref().is_some_and(|m| {
        m.starts_with("application/vnd.openxmlformats")
            || m.starts_with("application/vnd.oasis.opendocument")
            || m == "application/epub+zip"
    })
}

fn extractable(entry: &xx_core::Entry) -> bool {
    !entry.is_dir && (archive::is_extractable_name(&entry.path) || is_document(entry))
}

/// "Holiday Photos" → "Holiday Photos"; longer than `max` characters → "Holiday Pho…".
fn ellipsize(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        name.to_owned()
    } else {
        let mut s: String = name.chars().take(max - 1).collect();
        s.push('…');
        s
    }
}

/// The context menu's extract items for the selection (plan-extract §2): Extract Here at the
/// top level, the rest under Extract ▸. Empty when nothing selected is an archive.
pub(super) fn extract_menu(selected: &[&xx_core::Entry]) -> Vec<MenuItem> {
    let archives: Vec<&xx_core::Entry> = selected
        .iter()
        .copied()
        .filter(|e| extractable(e))
        .collect();
    if archives.is_empty() {
        return Vec::new();
    }
    let all_archives = archives.len() == selected.len();
    // Documents and programs (a setup .exe, an AppImage) keep Extract Here in the submenu.
    let documents = archives
        .iter()
        .all(|e| is_document(e) || archive::is_program_name(&e.path));
    let mut sub = Vec::new();
    if archives.len() == 1 {
        let name = archive::folder_name(&archives[0].path);
        sub.push(MenuItem::new(
            "extract-folder",
            format!("Extract to “{}/”", ellipsize(&name.to_string_lossy(), 40)),
        ));
        sub.push(MenuItem::new("extract-to", "Extract To…"));
    } else {
        sub.push(MenuItem::new(
            "extract-folder",
            "Extract Each to Its Own Folder",
        ));
    }
    sub.push(MenuItem::new(
        "extract-here-trash",
        "Extract Here, Then Move Archive to Trash",
    ));
    // Testing and browsing read through libarchive, which 7-Zip's formats are beyond (EXT-FMT).
    if archives.len() == 1
        && !archive::seven_zip_only(&archives[0].path)
        && !archive::is_program_name(&archives[0].path)
    {
        sub.push(MenuItem::separator());
        sub.push(MenuItem::new("archive-test", "Test Archive"));
        sub.push(MenuItem::new("archive-browse", "Open in Archive Browser"));
    }
    let mut items = Vec::new();
    if all_archives && !documents {
        items.push(MenuItem::new("extract-here", "Extract Here").icon("icons/archive.svg"));
    } else {
        sub.insert(0, MenuItem::new("extract-here", "Extract Here"));
    }
    items.push(
        MenuItem::new("archive-extract", "Extract")
            .icon("icons/archive.svg")
            .submenu(sub),
    );
    items
}

/// Archives a double-click opens in the archive browser (plan-extract §12.5); other
/// extractable files (ISO images, packages, single compressed files) open in their apps.
fn browsable(path: &std::path::Path) -> bool {
    Format::from_path(path).is_some()
        || path.extension().is_some_and(|e| {
            matches!(
                e.to_string_lossy().to_ascii_lowercase().as_str(),
                "rar" | "cbr" | "cbz" | "cb7"
            )
        })
}

impl Shell {
    /// Extract `source` next to itself as `placement` says (Extract Here, Extract to
    /// “name/”), optionally moving the archive to the Trash afterwards, with the Extract
    /// dialog showing progress and the console.
    pub(super) fn extract(
        &mut self,
        source: PathBuf,
        placement: archive::Placement,
        trash_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(folder) = source.parent() else {
            return;
        };
        let output = folder.join(archive::folder_name(&source));
        self.extract_with(
            ExtractParams {
                source,
                output,
                placement,
                options: crate::extract::read_options(cx),
                trash_after,
                reveal: false,
            },
            window,
            cx,
        );
    }

    pub(super) fn extract_with(
        &mut self,
        params: ExtractParams,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (tx, rx) = async_channel::unbounded();
        let log = crate::extract::log_path(&params.source);
        let Some((job, control)) = crate::operations::enqueue_extract(
            crate::operations::ExtractRequest {
                source: params.source.clone(),
                output: params.output.clone(),
                placement: params.placement,
                options: params.options.clone(),
                trash_after: params.trash_after,
                events: Some(tx),
                log: Some(log.clone()),
            },
            cx,
        ) else {
            return;
        };
        let purpose = crate::extract::Purpose::Extract {
            output: params.output.clone(),
        };
        let reveal = params.reveal;
        let view = cx.new(|cx| {
            let mut d = crate::extract::ExtractDialog::new(
                &params.source,
                purpose,
                rx,
                Some(control),
                log,
                cx,
            );
            d.reveal_when_done(reveal);
            d
        });
        let retry = RetryWith::Extract(params);
        // EXT-JOBS: the job's card shows the dialog again, in the pane in front of the window
        // it was clicked in.
        let (again, again_retry) = (view.clone(), retry.clone());
        crate::operations::set_reopen(
            job,
            std::rc::Rc::new(move |window, cx| {
                let Some(Some(workspace)) = window.root::<crate::workspace::Workspace>() else {
                    return;
                };
                let shell = workspace.read(cx).active_browser();
                shell.update(cx, |shell, cx| {
                    shell.show_extract_dialog(again.clone(), again_retry.clone(), window, cx)
                });
            }),
            cx,
        );
        self.show_extract_dialog(view, retry, window, cx);
    }

    /// Test Archive: decode everything, write nothing; the dialog shows each member.
    pub(super) fn test_archive(
        &mut self,
        source: PathBuf,
        options: archive::ReadOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (tx, rx) = async_channel::unbounded();
        let log = crate::extract::log_path(&source);
        let control = JobControl::default();
        let (path, job_control, log_file) = (source.clone(), control.clone(), log.clone());
        let read = options.clone();
        cx.background_spawn(async move {
            let mut writer = crate::extract::LogWriter::open(Some(&log_file));
            let result = archive::test(&path, &read, &job_control, |e| {
                writer.write(&e);
                let _ = tx.send_blocking(e);
                Ok(())
            });
            if let Err(e) = result {
                if let Some(ask) = archive::Progress::for_password(&e) {
                    let _ = tx.send_blocking(ask);
                }
                let note = archive::Progress::Note(format!("error: {e:#}"));
                writer.write(&note);
                let _ = tx.send_blocking(note);
            }
        })
        .detach();
        let view = cx.new(|cx| {
            crate::extract::ExtractDialog::new(
                &source,
                crate::extract::Purpose::Test,
                rx,
                Some(control),
                log,
                cx,
            )
        });
        self.show_extract_dialog(view, RetryWith::Test(source, options), window, cx);
    }

    /// Show `view` in a dialog of its own, over any already showing. Shown already, it comes
    /// to the top.
    fn show_extract_dialog(
        &mut self,
        view: Entity<crate::extract::ExtractDialog>,
        retry: RetryWith,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.extract_prompts.iter().position(|p| p.view == view) {
            let prompt = self.extract_prompts.remove(ix);
            self.extract_prompts.push(prompt);
            cx.notify();
            return;
        }
        let id = view.entity_id();
        let title = view.read(cx).title();
        let content = view.clone();
        let dialog = cx.new(move |cx| {
            let mut dialog = Dialog::with_content(title, move || div().child(content.clone()));
            dialog.set_open(true, cx);
            dialog
        });
        let events = cx.subscribe_in(
            &view,
            window,
            move |shell, _, event: &crate::extract::DialogEvent, window, cx| match event {
                crate::extract::DialogEvent::Close => shell.close_extract_dialog(id, window, cx),
                crate::extract::DialogEvent::Reveal(path) => {
                    let path = path.clone();
                    shell.close_extract_dialog(id, window, cx);
                    if let Some(parent) = path.parent() {
                        shell.navigate_and_select(parent.to_path_buf(), vec![path.clone()], cx);
                    }
                }
                crate::extract::DialogEvent::Retry(password) => {
                    let Some(retry) = (shell.extract_prompts.iter())
                        .find(|p| p.view.entity_id() == id)
                        .map(|p| p.retry.clone())
                    else {
                        return;
                    };
                    shell.close_extract_dialog(id, window, cx);
                    match retry {
                        RetryWith::Extract(mut params) => {
                            if let Some(pw) = password {
                                params.options.password = Some(pw.clone());
                            }
                            shell.extract_with(params, window, cx);
                        }
                        RetryWith::Test(source, mut options) => {
                            if let Some(pw) = password {
                                options.password = Some(pw.clone());
                            }
                            shell.test_archive(source, options, window, cx);
                        }
                    }
                }
            },
        );
        let dismissed = cx.subscribe_in(
            &dialog,
            window,
            move |shell, _, change: &OpenChanged, window, cx| {
                if !change.0 {
                    // Escape or the close button: the job keeps running in the background.
                    shell.close_extract_dialog(id, window, cx);
                }
            },
        );
        self.extract_prompts.push(ExtractPrompt {
            dialog,
            view,
            retry,
            _subs: vec![events, dismissed],
        });
        cx.notify();
    }

    /// Hide the Extract dialog of the view `id`; its job goes on, and its card shows it again.
    fn close_extract_dialog(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.extract_prompts.len();
        self.extract_prompts.retain(|p| p.view.entity_id() != id);
        if self.extract_prompts.len() == before {
            return;
        }
        // The dialog under it, if any, takes the keyboard.
        match self.extract_prompts.last() {
            Some(below) => below.dialog.focus_handle(cx).focus(window, cx),
            None => window.focus(&self.list_focus, cx),
        }
        cx.notify();
    }

    /// The Extract dialogs to draw, bottom first: those showing jobs, then Extract To…'s.
    pub(crate) fn extract_dialogs(&self) -> Vec<Entity<Dialog>> {
        (self.extract_prompts.iter().map(|p| p.dialog.clone()))
            .chain(self.extract_options.as_ref().map(|p| p.dialog.clone()))
            .collect()
    }

    /// Extract To…: the options dialog, then the Extract dialog.
    pub(super) fn prompt_extract_options(
        &mut self,
        source: PathBuf,
        only: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::extract::options::{ExtractOptions, OptionsEvent};
        let view = cx.new(|cx| ExtractOptions::new(&source, only, cx));
        let title = format!(
            "Extract “{}”",
            source
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        );
        let content = view.clone();
        let dialog = cx.new(move |cx| {
            let mut dialog = Dialog::with_content(title, move || div().child(content.clone()));
            dialog.set_open(true, cx);
            dialog
        });
        let events = cx.subscribe_in(
            &view,
            window,
            move |shell, _, event: &OptionsEvent, window, cx| match event {
                OptionsEvent::Cancel => shell.close_extract_options(window, cx),
                OptionsEvent::Extract(choice) => {
                    shell.extract_options = None;
                    let name = choice
                        .subfolder
                        .clone()
                        .unwrap_or_else(|| archive::folder_name(&source));
                    shell.extract_with(
                        ExtractParams {
                            source: source.clone(),
                            output: choice.destination.join(name),
                            placement: if choice.subfolder.is_some() {
                                archive::Placement::Unique
                            } else {
                                archive::Placement::Smart
                            },
                            options: archive::ReadOptions {
                                password: choice.password.clone(),
                                zip_charset: choice.zip_charset.clone(),
                                only: choice.only.clone(),
                                ..crate::extract::read_options(cx)
                            },
                            trash_after: choice.trash_after,
                            reveal: choice.open_after,
                        },
                        window,
                        cx,
                    );
                }
            },
        );
        let dismissed = cx.subscribe_in(
            &dialog,
            window,
            |shell, _, change: &OpenChanged, window, cx| {
                if !change.0 {
                    shell.close_extract_options(window, cx);
                }
            },
        );
        self.extract_options = Some(OptionsPrompt {
            dialog,
            _subs: vec![events, dismissed],
        });
        cx.notify();
    }

    fn close_extract_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.extract_options = None;
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    pub(crate) fn archive_dialog(&self) -> Option<Entity<Dialog>> {
        self.archive_prompt
            .as_ref()
            .map(|prompt| prompt.dialog.clone())
    }

    pub(super) fn file_or_archive(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A file on a share that isn't mounted (from Recent): mount it, then open it (N15).
        if let Some((server, inside)) = super::network::unmounted_share(&path) {
            self.remount_then(server, inside, true, window, cx);
            return;
        }
        // A Smart Folder (MAC-X3) opens here, as in Finder.
        #[cfg(target_os = "macos")]
        if path.extension().is_some_and(|ext| ext == "savedSearch") {
            self.open_smart_folder(&path, cx);
            return;
        }
        // A disk image mounts, as in Finder (MAC-D2), rather than opening as an archive.
        #[cfg(target_os = "macos")]
        if xx_sys::images::is_image(&path) && !self.is_trash() {
            self.open_disk_image(path, None, window, cx);
            return;
        }
        let browse = crate::settings::archives(cx).open == xx_core::config::OpenArchives::Browse;
        if browse && !self.is_trash() && browsable(&path) {
            self.browse_archive(path, window, cx);
        } else {
            self.open_or_run(path, window, cx);
        }
    }

    pub(super) fn browse_archive(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let shell = cx.weak_entity();
        let archive = cx.new(|cx| ArchiveView::new(path.clone(), shell, cx));
        let dialog = cx.new(move |cx| {
            let mut dialog = Dialog::with_content(title, move || div().child(archive.clone()));
            dialog.set_open(true, cx);
            dialog
        });
        let dismissed = cx.subscribe_in(
            &dialog,
            window,
            |shell, _, change: &OpenChanged, window, cx| {
                if !change.0 {
                    shell.close_archive(window, cx);
                }
            },
        );
        self.archive_prompt = Some(ArchivePrompt {
            dialog,
            _dismissed: dismissed,
        });
        cx.notify();
    }

    pub(super) fn close_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.archive_prompt = None;
        window.focus(&self.list_focus, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MAC-Z2: every Compress choice maps back to its format; on a Mac zip comes twice, as
    /// Finder's (keeping Mac metadata) and for other systems.
    #[test]
    fn compress_choices_round_trip() {
        let choices = compress_choices();
        for (choice, _) in &choices {
            assert!(compress_choice(choice).is_some(), "{choice}");
        }
        let zip = compress_choice("zip").unwrap();
        if cfg!(target_os = "macos") {
            assert_eq!(choices.len(), Format::WRITABLE.len() + 1);
            assert_eq!(zip, (Format::Zip, MacMetadata::Keep));
            assert_eq!(
                compress_choice("zip-clean"),
                Some((Format::Zip, MacMetadata::Clean))
            );
        } else {
            assert_eq!(choices.len(), Format::WRITABLE.len());
            assert_eq!(zip, (Format::Zip, MacMetadata::Leave));
            assert_eq!(compress_choice("zip-clean"), None);
        }
        assert_eq!(compress_choice("tar-clean"), None);
        assert_eq!(compress_choice("nope"), None);
    }
}
