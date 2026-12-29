//! Clipboard and drag-and-drop entry points shared by all file listings.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use crate::scale::px;
use gpui::{
    Context, CursorStyle, ExternalDragPayload, ExternalPaths, FileDragPaths, IntoElement,
    ParentElement, Render, Stateful, Styled, Window, div, prelude::*,
};
use mkit::context_menu::MenuItem;
use xx_core::config::DropAction;
use xx_ops::Transfer;
use xx_sys::clipboard::{self, FileClipboard};

use super::Shell;
use crate::theme::palette;

#[derive(Clone)]
pub(crate) struct DragFiles {
    members: Arc<OnceLock<Vec<(PathBuf, bool)>>>,
}

impl DragFiles {
    pub(crate) fn paths(&self) -> Vec<PathBuf> {
        self.members
            .get()
            .into_iter()
            .flatten()
            .map(|(path, _)| path.clone())
            .collect()
    }
}

/// How files on disk were dropped.
struct DroppedBy {
    keys: gpui::Modifiers,
    /// From another program: with no key held they are copied, since they may still be its own.
    external: bool,
    /// With the right button: a menu asks.
    ask: bool,
}

pub(super) struct DragPreview(pub(super) String);

impl DragPreview {
    /// A new drag's preview, with no drop hint until it is over a pane.
    pub(super) fn start(label: String, cx: &mut gpui::App) -> gpui::Entity<Self> {
        cx.set_global(DropHint::default());
        cx.new(|_| DragPreview(label))
    }
}

/// What dropping the dragged files where the pointer is would do (UI-21), under the drag's
/// label: "Copy to Documents". Set by the pane under the pointer, cleared when it leaves.
/// The pane that set it goes with it, so another pane the pointer left doesn't clear it.
#[derive(Default)]
pub(super) struct DropHint(pub(super) Option<(gpui::EntityId, String)>);

impl gpui::Global for DropHint {}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let hint = (cx.try_global::<DropHint>())
            .and_then(|hint| hint.0.as_ref().map(|(_, text)| text.clone()));
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(p.corner(4.))
            .border_1()
            .border_color(p.border)
            .text_color(p.text)
            .bg(p.surface)
            .child(self.0.clone())
            .children(hint.map(|hint| {
                div()
                    .debug_selector(|| "drop-hint".into())
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .child(hint)
            }))
    }
}

/// The words for [`drop_cursor`]'s cases, which [`Shell::drop_files`] carries out.
pub(super) fn drop_hint(
    paths: &[PathBuf],
    target: &Path,
    keys: gpui::Modifiers,
    drop: DropAction,
) -> String {
    if target == xx_desktop::places::trash_files_dir() {
        return crate::words::MOVE_TO_TRASH.into();
    }
    let name = folder_name(target);
    if makes_alias(keys) {
        return format!("Make alias in {name}");
    }
    if paths
        .iter()
        .any(|p| p == target || p.parent() == Some(target) || target.starts_with(p))
    {
        return if paths.iter().any(|p| p.parent() == Some(target)) {
            format!("Already in {name}")
        } else {
            "Can't move a folder into itself".into()
        };
    }
    if xx_core::shares::read_only_share(target) {
        return format!("{name} is read-only");
    }
    match (keys.control, keys.shift) {
        (true, true) => format!("Link in {name}"),
        (true, false) => format!("Copy to {name}"),
        (false, true) => format!("Move to {name}"),
        (false, false) if installs_apps(paths, target) => format!("Copy to {name}"),
        (false, false) if drop == DropAction::Move => format!("Move to {name}"),
        (false, false) => format!(
            "Into {name} · {}",
            crate::words::pick("Ctrl copies, Shift moves", "⌃ copies, ⇧ moves")
        ),
    }
}

/// A folder as a drop hint names it.
fn folder_name(path: &Path) -> String {
    if path == xx_desktop::xdg::home() {
        return "Home".into();
    }
    xx_core::localized::shown_folder_name(path)
        .or_else(|| Some(path.file_name()?.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "/".into())
}

enum ClipboardRequest {
    Write(FileClipboard, async_channel::Sender<anyhow::Result<()>>),
    Read(async_channel::Sender<anyhow::Result<FileClipboard>>),
}

static CLIPBOARD: OnceLock<Option<async_channel::Sender<ClipboardRequest>>> = OnceLock::new();

fn clipboard_worker() -> Option<&'static async_channel::Sender<ClipboardRequest>> {
    CLIPBOARD
        .get_or_init(|| {
            let (tx, rx) = async_channel::unbounded();
            std::thread::Builder::new()
                .name("xxplorer-clipboard".into())
                .spawn(move || {
                    while let Ok(request) = rx.recv_blocking() {
                        match request {
                            ClipboardRequest::Write(selection, reply) => {
                                let _ = reply.try_send(clipboard::publish(&selection));
                            }
                            ClipboardRequest::Read(reply) => {
                                let _ = reply.try_send(clipboard::read());
                            }
                        }
                    }
                })
                .ok()
                .map(|_| tx)
        })
        .as_ref()
}

/// The cursor for an in-app drag of `paths` over `target` (B18), matching what
/// [`Shell::drop_files`] does there: Ctrl copies, Shift moves, both link, and no modifier asks
/// with a menu. Onto one of the dragged folders, or into the folder they are already in, a drop
/// does nothing: not allowed. Trash takes anything, by moving it there.
/// ⌥⌘ while dropping, as in Finder (MAC-F10).
fn makes_alias(keys: gpui::Modifiers) -> bool {
    cfg!(target_os = "macos") && keys.platform && keys.alt
}

pub(super) fn drop_cursor(paths: &[PathBuf], target: &Path, keys: gpui::Modifiers) -> CursorStyle {
    if target == xx_desktop::places::trash_files_dir() {
        return CursorStyle::Arrow;
    }
    // An alias may go next to its original.
    if makes_alias(keys) {
        return CursorStyle::DragLink;
    }
    if paths
        .iter()
        .any(|p| p == target || p.parent() == Some(target) || target.starts_with(p))
    {
        return CursorStyle::OperationNotAllowed;
    }
    match (keys.control, keys.shift) {
        (true, true) => CursorStyle::DragLink,
        (true, false) => CursorStyle::DragCopy,
        (false, true) => CursorStyle::Arrow,
        (false, false) => CursorStyle::ContextualMenu,
    }
}

/// Apps brought from a disk image or another disk into an Applications folder: there is only one
/// thing that can mean (MAC-S8).
fn on_one_disk(paths: &[PathBuf], destination: &Path) -> bool {
    #[cfg(unix)]
    let disk = |meta: std::io::Result<std::fs::Metadata>| {
        use std::os::unix::fs::MetadataExt;
        meta.ok().map(|meta| meta.dev())
    };
    #[cfg(unix)]
    let (to, of) = (disk(destination.metadata()), |path: &PathBuf| {
        disk(path.symlink_metadata())
    });
    // The drive or share the item's own folder is on, whatever leads there. A drive can be
    // mounted in a folder of another.
    #[cfg(windows)]
    let disk = |folder: &Path| xx_sys::mounts::root_of(folder).ok();
    #[cfg(windows)]
    let (to, of) = (disk(destination), |path: &PathBuf| {
        path.symlink_metadata().ok()?;
        disk(path.parent()?)
    });
    // An item that is a link moves as the link.
    to.is_some() && paths.iter().all(|path| of(path) == to)
}

#[cfg(windows)]
fn installs_apps(_: &[PathBuf], _: &Path) -> bool {
    false
}

#[cfg(unix)]
fn installs_apps(paths: &[PathBuf], destination: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let device = |path: &Path| path.metadata().map(|meta| meta.dev()).ok();
    cfg!(target_os = "macos")
        && (destination == Path::new("/Applications")
            || destination == xx_desktop::xdg::home().join("Applications"))
        && paths.iter().all(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
                && device(path) != device(destination)
        })
}

impl Shell {
    pub(super) fn clipboard_copy(
        &mut self,
        paths: Vec<PathBuf>,
        cut: bool,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() || (cut && self.is_trash()) {
            return;
        }
        let count = paths.len();
        let (tx, rx) = async_channel::bounded(1);
        if !clipboard_worker().is_some_and(|worker| {
            worker
                .try_send(ClipboardRequest::Write(FileClipboard { paths, cut }, tx))
                .is_ok()
        }) {
            self.status_notice("File clipboard is unavailable".into(), cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = rx.recv().await;
            let _ = this.update(cx, |this, cx| match result {
                // A confirmation that clears itself (B17); problems stay until dismissed.
                Ok(Ok(())) => this.status_confirm(
                    format!(
                        "{} {count} {} to clipboard",
                        if cut { "Cut" } else { "Copied" },
                        if count == 1 { "item" } else { "items" }
                    ),
                    cx,
                ),
                Ok(Err(error)) => {
                    this.status_notice(format!("File clipboard unavailable · {error:#}"), cx)
                }
                Err(_) => this.status_notice("File clipboard stopped".into(), cx),
            });
        })
        .detach();
    }

    pub(super) fn clipboard_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.paste_files(false, window, cx);
    }

    pub(super) fn paste_files(
        &mut self,
        move_items: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_trash() {
            return;
        }
        let destination = self.location.clone();
        let (tx, rx) = async_channel::bounded(1);
        if !clipboard_worker()
            .is_some_and(|worker| worker.try_send(ClipboardRequest::Read(tx)).is_ok())
        {
            self.status_notice("File clipboard is unavailable".into(), cx);
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.recv().await;
            // Files that aren't on disk yet are written there first, then copied (WIN-D02).
            #[cfg(windows)]
            if matches!(result, Ok(Err(_))) && clipboard::offers_files() {
                let _ = this.update(cx, |this, cx| {
                    if !this.held_by_draft("Pasting a copy", cx) {
                        this.copy_received("paste", clipboard::receive_files, destination, cx);
                    }
                });
                return;
            }
            // No files: a picture or text becomes one (MAC-S12, UI-30).
            if !move_items && matches!(result, Ok(Err(_))) {
                let contents = cx.background_spawn(async { clipboard::read_contents() });
                if let Some(contents) = contents.await {
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.paste_or_download(contents, window, cx)
                    });
                    return;
                }
            }
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(selection)) if selection.cut || move_items => {
                    this.move_files(selection.paths, destination, window, cx)
                }
                Ok(Ok(_)) if this.held_by_draft("Pasting a copy", cx) => {}
                Ok(Ok(selection)) => {
                    crate::operations::enqueue(selection.paths, destination, Transfer::Copy, cx)
                }
                Ok(Err(error)) => this.status_notice(format!("Cannot paste files · {error:#}"), cx),
                Err(_) => this.status_notice("File clipboard stopped".into(), cx),
            });
        })
        .detach();
    }

    /// Copy files to `destination` that `receive` gets from another program, which may take long.
    fn copy_received(
        &mut self,
        what: &str,
        receive: impl FnOnce() -> anyhow::Result<Vec<PathBuf>> + Send + 'static,
        destination: PathBuf,
        cx: &mut Context<Self>,
    ) {
        const GETTING: &str = "Getting the files from their program…";
        self.status_notice(GETTING.into(), cx);
        let what = what.to_owned();
        let received = cx.background_spawn(async move { receive() });
        cx.spawn(async move |this, cx| {
            let received = received.await;
            let _ = this.update(cx, |this, cx| {
                if this.notice.as_deref() == Some(GETTING) {
                    this.notice = None;
                    cx.notify();
                }
                match received {
                    Ok(files) => crate::operations::enqueue(files, destination, Transfer::Copy, cx),
                    Err(error) => {
                        this.status_notice(format!("Cannot {what} files · {error:#}"), cx)
                    }
                }
            });
        })
        .detach();
    }

    /// Only links were copied: ask whether to download them here (DL-04.2). Anything else is
    /// pasted as a file.
    pub(super) fn paste_or_download(
        &mut self,
        contents: clipboard::Contents,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let links = std::str::from_utf8(&contents.bytes)
            .ok()
            .filter(|_| contents.is_text())
            .and_then(crate::downloads::only_links);
        let Some(links) = links else {
            return self.paste_contents(contents, window, cx);
        };
        window.focus(&self.list_focus, cx);
        let choices = vec![
            MenuItem::new("download-here", "Download Here"),
            MenuItem::new("paste-as-text", "Paste as a Text File"),
        ];
        // At the pointer, unless it is elsewhere and the paste came from the keyboard.
        let pointer = window.mouse_position();
        let at = if self.view_bounds.contains(&pointer) {
            pointer
        } else {
            self.view_bounds.center()
        };
        self.show_menu(choices, Vec::new(), at, window, cx);
        if let Some(menu) = &mut self.menu {
            menu.pasted = Some((links, contents));
        }
    }

    /// Runs a choice of [`paste_or_download`](Self::paste_or_download)'s menu.
    pub(super) fn paste_choice(
        &mut self,
        download: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((links, contents)) = self.menu.as_mut().and_then(|menu| menu.pasted.take()) else {
            return;
        };
        if download {
            cx.emit(super::PaneEvent::DownloadLinks(
                links,
                self.location.clone(),
            ));
        } else {
            self.paste_contents(contents, window, cx);
        }
    }

    /// What was copied, as a new file in this folder with a name for now, which you then
    /// type over: "Pasted image 2026-12-15 14.02.png" (on the Mac "Picture 2026-…").
    fn paste_contents(
        &mut self,
        contents: clipboard::Contents,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let here = self.location.clone();
        let folder = here.clone();
        let task = cx.background_spawn(async move {
            let now = xx_core::dates::file_stamp(std::time::SystemTime::now());
            let what = if contents.is_text() {
                crate::words::pick("Pasted text", "Text")
            } else {
                crate::words::pick("Pasted image", "Picture")
            };
            let template = PasteTemplate::write(&contents.bytes)?;
            let history = xx_ops::UndoHistory::new(crate::operations::job_directory());
            let mut name = format!("{what} {now}.{}", contents.extension);
            for number in 2.. {
                if std::fs::symlink_metadata(folder.join(&name)).is_err() {
                    break;
                }
                name = format!("{what} {now} {number}.{}", contents.extension);
            }
            history.make_file(&folder, name.as_ref(), Some(&template.0))
        });
        cx.spawn_in(window, async move |this, cx| {
            let made = task.await;
            let _ = this.update_in(cx, |this, window, cx| match made {
                Ok(file) if this.location == here => {
                    this.load(here, vec![file.clone()], cx);
                    this.rename_when_listed(file, Vec::new(), window, cx);
                }
                Ok(_) => {}
                Err(error) => this.status_notice(format!("Couldn't paste · {error:#}"), cx),
            });
        })
        .detach();
    }

    /// Start renaming `file` once the folder's listing shows it (UI-30), and no longer shows
    /// `gone` (moved into it); give up after a few seconds, or if you went elsewhere meanwhile.
    pub(super) fn rename_when_listed(
        &mut self,
        file: PathBuf,
        gone: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let here = self.location.clone();
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..100 {
                let done = this.update_in(cx, |this, window, cx| {
                    if this.location != here || this.renaming.is_some() {
                        return true;
                    }
                    if this.listing.loading
                        || this.listing.index_of(&file).is_none()
                        || gone
                            .iter()
                            .any(|path| this.listing.index_of(path).is_some())
                    {
                        return false;
                    }
                    this.start_rename(file.clone(), window, cx);
                    true
                });
                if done.unwrap_or(true) {
                    return;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
            }
        })
        .detach();
    }

    pub(super) fn entry_drag(
        &self,
        row: Stateful<gpui::Div>,
        path: &Path,
        is_dir: bool,
        cx: &Context<Self>,
    ) -> Stateful<gpui::Div> {
        if !self.attached || self.is_trash() {
            return row;
        }
        let browser = cx.weak_entity();
        let path = path.to_owned();
        row.on_drag(
            DragFiles {
                members: Arc::new(OnceLock::new()),
            },
            move |drag, _, _, cx| {
                let entries = drag.members.get_or_init(|| {
                    if let Some(entity) = browser.upgrade() {
                        let pane = entity.read(cx);
                        if pane.listing.is_selected(&path) {
                            let outer: std::collections::HashSet<PathBuf> =
                                pane.outermost_selected().into_iter().collect();
                            return (pane.listing.selected_entries().into_iter())
                                .filter(|e| outer.contains(&e.path))
                                .map(|e| (e.path.clone(), e.is_dir))
                                .collect();
                        }
                    }
                    vec![(path.clone(), is_dir)]
                });
                let label = if entries.len() == 1 {
                    path.file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy()
                        .into_owned()
                } else {
                    format!("{} items", entries.len())
                };
                DragPreview::start(label, cx)
            },
        )
        .external_drag_payload(|drag: &DragFiles, _, _| {
            let members = drag.members.get()?;
            Some(ExternalDragPayload::Files(FileDragPaths::new(
                members.iter().cloned(),
            )))
        })
    }

    /// Spring-load `path` (B9): holding a drag over it opens it.
    pub(super) fn spring_target(
        row: Stateful<gpui::Div>,
        path: PathBuf,
        cx: &Context<Self>,
    ) -> Stateful<gpui::Div> {
        let external = path.clone();
        row.on_drag_move::<DragFiles>(cx.listener(
            move |this, e: &gpui::DragMoveEvent<DragFiles>, window, cx| {
                this.spring_moved(path.clone(), e.bounds, e.event.position, window, cx)
            },
        ))
        .on_drag_move::<ExternalPaths>(cx.listener(
            move |this, e: &gpui::DragMoveEvent<ExternalPaths>, window, cx| {
                this.spring_moved(external.clone(), e.bounds, e.event.position, window, cx)
            },
        ))
    }

    fn spring_moved(
        &mut self,
        path: PathBuf,
        bounds: gpui::Bounds<gpui::Pixels>,
        pointer: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.attached || path == self.location {
            return;
        }
        let Some(generation) = self.spring.moved(path, bounds, pointer) else {
            return;
        };
        let Some(delay) = crate::spring::delay(cx) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update_in(cx, |this, window, cx| {
                let pointer = window.mouse_position();
                if let Some(path) = this.spring.fire(generation, pointer)
                    && cx.has_active_drag()
                {
                    this.spring_open(path, cx);
                }
            });
        })
        .detach();
    }

    /// Open a spring-loaded folder, remembering where the drag started so a cancelled drag
    /// can come back.
    fn spring_open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.spring_origin.is_none() {
            crate::spring::start_session(cx);
            self.spring_origin = Some((self.location.clone(), self.history.depth()));
            cx.spawn(async move |this, cx| {
                let dropped = crate::spring::drag_ended(cx).await;
                let _ = this.update(cx, |this, cx| this.spring_settled(dropped, cx));
            })
            .detach();
        }
        self.navigate(path, cx);
    }

    /// The drag that sprang folders open is over. Dropped: stay. Cancelled: go back to where
    /// it started, as if the spring-opened folders had never been visited.
    fn spring_settled(&mut self, dropped: bool, cx: &mut Context<Self>) {
        self.spring.clear();
        let Some((origin, depth)) = self.spring_origin.take() else {
            return;
        };
        if dropped || origin == self.location {
            return;
        }
        self.history.truncate(depth);
        self.load(origin, Vec::new(), cx);
    }

    pub(super) fn folder_drop(
        row: Stateful<gpui::Div>,
        path: PathBuf,
        cx: &Context<Self>,
    ) -> Stateful<gpui::Div> {
        let external = path.clone();
        let muted = palette(cx).muted;
        row.drag_over::<DragFiles>(move |style, _, _, _| style.bg(muted))
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(muted))
            .on_drop(cx.listener(move |this, drag: &DragFiles, window, cx| {
                this.drop_files(drag.paths(), path.clone(), false, window, cx);
            }))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                this.drop_files(
                    paths.0.iter().cloned().collect(),
                    external.clone(),
                    true,
                    window,
                    cx,
                );
            }))
    }

    pub(super) fn add_dragged_places(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if !self.attached || paths.is_empty() {
            return;
        }
        cx.stop_propagation();
        crate::spring::mark_dropped(cx);
        self.change_places(
            move |file| {
                for path in paths.into_iter().filter(|path| path.is_dir()) {
                    let title = path
                        .file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy();
                    xx_desktop::places::add_to_file(file, &title, &path)?;
                }
                Ok(true)
            },
            cx,
        );
    }

    /// Keep the drag cursor in step with what a drop here would do (B18): called as an
    /// in-app drag moves and when the modifier keys change during it.
    pub(super) fn update_drag_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(paths) = self.dragging.clone() else {
            return;
        };
        let target = self
            .spring
            .current()
            .cloned()
            .unwrap_or_else(|| self.location.clone());
        let keys = window.modifiers();
        let cursor = drop_cursor(&paths, &target, keys);
        if cx.active_drag_cursor_style() != Some(cursor) {
            cx.set_active_drag_cursor_style(cursor, window);
        }
        // MAC-E9: a read-only drive says so before the drop, as a read-only share does.
        let hint = match crate::volumes::read_only_drive(&crate::volumes::list(cx), &target) {
            Some(_) => format!("{} is read-only", folder_name(&target)),
            None => drop_hint(&paths, &target, keys, crate::settings::general(cx).drop),
        };
        let hint = Some((cx.entity_id(), hint));
        if cx.try_global::<DropHint>().map(|h| &h.0) != Some(&hint) {
            cx.set_global(DropHint(hint));
            window.refresh();
        }
    }

    /// The pointer left the window during a drag: Windows takes it from here, to other programs or
    /// back (WIN-D04). GPUI does this itself on the other systems.
    #[cfg(windows)]
    pub(super) fn drag_out(
        &mut self,
        e: &gpui::DragMoveEvent<DragFiles>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inside = gpui::Bounds::new(gpui::Point::default(), window.viewport_size());
        if inside.contains(&e.event.position) {
            return;
        }
        let paths: Vec<_> = (e.drag(cx).paths().into_iter())
            .map(xx_core::windows_path::ordinary)
            .collect();
        if paths.is_empty() {
            return;
        }
        cx.stop_active_drag(window);
        // It returns only when the button is let go, and the windows go on meanwhile. So it
        // can't run while one of them is being updated, as here.
        cx.spawn(async move |this, cx| {
            use xx_sys::drag_out::End;
            let text = match xx_sys::drag_out::drag(&paths) {
                Ok(End::Taken(effect)) => {
                    tracing::debug!(effect = effect.0, "Windows Shell reported a file drop effect");
                    return;
                }
                Ok(End::Nowhere) => return,
                Ok(End::MoreRights(program)) => format!(
                    "{program} has more rights than xxplorer, so Windows doesn't let files be dropped on it"
                ),
                Err(error) => format!("Couldn't drag it out of the window · {error}"),
            };
            let _ = this.update(cx, |this, cx| this.status_notice(text, cx));
        })
        .detach();
    }

    /// The pointer left this pane during a drag: its hint no longer applies.
    pub(super) fn leave_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let me = cx.entity_id();
        if self.dragging.take().is_some()
            && cx
                .try_global::<DropHint>()
                .is_some_and(|hint| hint.0.as_ref().is_some_and(|(owner, _)| *owner == me))
        {
            cx.set_global(DropHint::default());
            window.refresh();
        }
    }

    pub(crate) fn drop_files(
        &mut self,
        paths: Vec<PathBuf>,
        destination: PathBuf,
        external: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() || !self.attached {
            return;
        }
        cx.stop_propagation();
        crate::spring::mark_dropped(cx);
        if xx_sys::ark_dnd::is_ark_marker(&paths) {
            #[cfg(unix)]
            self.extract_from_ark(&paths, destination, cx);
            return;
        }
        if let Some(links) = xx_sys::link_dnd::from_paths(&paths) {
            if destination != xx_desktop::places::trash_files_dir() {
                cx.emit(super::PaneEvent::DownloadLinks(links, destination));
            }
            return;
        }
        let offered = xx_sys::dropped::is_offer(&paths);
        if destination == xx_desktop::places::trash_files_dir() {
            if !offered {
                self.trash_items(paths, window, cx);
            }
            return;
        }
        if let Some(reason) =
            xx_core::access::refused_by_system(&destination, xx_core::access::Need::Create)
        {
            self.status_notice(reason, cx);
            return;
        }
        // Not on disk yet, so there is only copying (WIN-D02).
        if offered {
            if !self.held_by_draft("Copying and linking", cx)
                && let Some(files) = xx_sys::dropped::take(&paths)
            {
                self.copy_received("copy the dropped", move || files.wait(), destination, cx);
            }
            return;
        }
        // Windows tells which keys are held during its drags, and GPUI knows of none (WIN-D03).
        #[cfg(windows)]
        if external && let Some(held) = xx_sys::dropped::held() {
            use xx_sys::dropped::Held;
            // Dragged out of a window and back into the same folder: it stays.
            if held == Held::Nothing && paths.iter().all(|p| p.parent() == Some(&destination)) {
                return;
            }
            let by = DroppedBy {
                keys: gpui::Modifiers {
                    control: matches!(held, Held::Copy | Held::Link),
                    shift: matches!(held, Held::Move | Held::Link),
                    ..Default::default()
                },
                external: held == Held::Nothing,
                ask: held == Held::Menu,
            };
            // The other program waits until this returns.
            cx.spawn_in(window, async move |this, cx| {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.drop_on_disk(paths, destination, by, window, cx)
                });
            })
            .detach();
            return;
        }
        let by = DroppedBy {
            keys: window.modifiers(),
            external,
            ask: false,
        };
        self.drop_on_disk(paths, destination, by, window, cx);
    }

    fn drop_on_disk(
        &mut self,
        paths: Vec<PathBuf>,
        destination: PathBuf,
        by: DroppedBy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let DroppedBy {
            keys,
            external,
            ask,
        } = by;
        if makes_alias(keys) {
            if !self.held_by_draft("Making an alias", cx) {
                self.make_aliases(paths, destination, cx);
            }
            return;
        }
        // As the drop hint says: a folder can't go into itself, and items dropped where they
        // already are stay (a crumb of their own folder, or the view they came from), unless
        // copied or linked there.
        if paths.iter().any(|p| destination.starts_with(p)) {
            self.status_notice("Can't move a folder into itself".into(), cx);
            return;
        }
        if !external && !keys.control && paths.iter().all(|p| p.parent() == Some(&destination)) {
            return;
        }
        let operation = match (keys.control, keys.shift) {
            _ if ask => None,
            (true, true) => Some(Transfer::Link),
            (true, false) => Some(Transfer::Copy),
            (false, true) => Some(Transfer::Move),
            (false, false) if external || installs_apps(&paths, &destination) => {
                Some(Transfer::Copy)
            }
            (false, false) => match crate::settings::general(cx).drop {
                DropAction::Menu => None,
                DropAction::Move => Some(Transfer::Move),
                DropAction::Auto => {
                    self.drop_by_disk(paths, destination, window, cx);
                    return;
                }
            },
        };
        if let Some(operation) = operation {
            if operation == Transfer::Move {
                self.move_files(paths, destination, window, cx);
            } else if !self.held_by_draft("Copying and linking", cx) {
                self.copy_or_link(paths, destination, operation, cx);
            }
            return;
        }
        self.show_drop_menu(paths, destination, window, cx);
    }

    fn show_drop_menu(
        &mut self,
        paths: Vec<PathBuf>,
        destination: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.list_focus, cx);
        let mut choices = vec![
            MenuItem::new("drop-copy", "Copy here"),
            MenuItem::new("drop-move", "Move here"),
            MenuItem::new("drop-link", "Link here"),
        ];
        if cfg!(target_os = "macos") {
            choices.push(MenuItem::new("drop-alias", "Make alias here"));
        }
        choices.push(MenuItem::new("cancel-drop", "Cancel"));
        self.show_menu(choices, paths, window.mouse_position(), window, cx);
        if let Some(menu) = &mut self.menu {
            menu.drop_destination = Some(destination);
        }
    }

    pub(super) fn copy_or_link(
        &mut self,
        paths: Vec<PathBuf>,
        destination: PathBuf,
        operation: Transfer,
        cx: &mut Context<Self>,
    ) {
        // Links aren't a job on Windows, where some of them turn out shortcuts.
        if cfg!(windows) && operation == Transfer::Link {
            self.make_aliases(paths, destination, cx);
        } else {
            crate::operations::enqueue(paths, destination, operation, cx);
        }
    }

    /// Explorer's rule (S22): move on the same disk, copy to another. Disks are compared off
    /// the UI thread, because a share can take its time; what can't be told is copied.
    fn drop_by_disk(
        &mut self,
        paths: Vec<PathBuf>,
        destination: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (from, to) = (paths.clone(), destination.clone());
        let same = cx.background_spawn(async move { on_one_disk(&from, &to) });
        cx.spawn_in(window, async move |this, cx| {
            let same = same.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if same {
                    this.move_files(paths, destination, window, cx);
                } else if !this.held_by_draft("Copying and linking", cx) {
                    crate::operations::enqueue(paths, destination, Transfer::Copy, cx);
                }
            });
        })
        .detach();
    }

    /// A drag out of Ark dropped on `destination`: ask Ark to extract there, as Dolphin
    /// does (`xx_sys::ark_dnd`). Ark shows its own progress and overwrite prompts; the
    /// folder's watcher shows the files as they arrive.
    #[cfg(unix)]
    fn extract_from_ark(
        &mut self,
        paths: &[PathBuf],
        destination: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = xx_sys::ark_dnd::from_paths(paths) else {
            self.status_notice("Couldn't read the drag from Ark".into(), cx);
            return;
        };
        if destination == xx_desktop::places::trash_files_dir() {
            self.status_notice(
                crate::words::bin("Drop files from Ark into a folder, not the Trash"),
                cx,
            );
            return;
        }
        if let Some(reason) = crate::volumes::read_only_reason(&destination, cx) {
            self.status_notice(reason, cx);
            return;
        }
        let task = cx.background_spawn(async move { drag.extract_to(&destination) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                tracing::warn!("extracting a drag from Ark: {error}");
                let _ = this.update(cx, |this, cx| this.status_notice(error.to_string(), cx));
            }
        })
        .detach();
    }
}

/// The pasted bytes in a temporary file, for `make_file` to copy in; removed when dropped.
struct PasteTemplate(PathBuf);

impl PasteTemplate {
    fn write(bytes: &[u8]) -> std::io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("xxplorer-paste-{}-{n}", std::process::id()));
        let template = Self(path);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&template.0)?;
        std::io::Write::write_all(&mut file, bytes)?;
        // Written for its owner only; the new file is for everyone to read, as any new file.
        #[cfg(unix)]
        std::fs::set_permissions(&template.0, std::fs::Permissions::from_mode(0o644))?;
        Ok(template)
    }
}

impl Drop for PasteTemplate {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod drag_cursor_tests {
    use super::*;

    #[test]
    fn drop_hints_say_what_a_drop_does_there() {
        let docs = Path::new("/srv/xx-hint/Documents");
        let file = vec![PathBuf::from("/srv/xx-hint/Downloads/a.txt")];
        assert_eq!(
            drop_hint(&file, docs, keys(true, false), DropAction::Menu),
            "Copy to Documents"
        );
        assert_eq!(
            drop_hint(&file, docs, keys(false, true), DropAction::Menu),
            "Move to Documents"
        );
        assert_eq!(
            drop_hint(&file, docs, keys(true, true), DropAction::Menu),
            "Link in Documents"
        );
        assert!(
            drop_hint(&file, docs, keys(false, false), DropAction::Menu)
                .starts_with("Into Documents · ")
        );
        assert_eq!(
            drop_hint(&file, docs, keys(false, false), DropAction::Move),
            "Move to Documents"
        );
        // Where it is already, or into itself: nothing happens.
        let downloads = Path::new("/srv/xx-hint/Downloads");
        assert_eq!(
            drop_hint(&file, downloads, keys(true, false), DropAction::Menu),
            "Already in Downloads"
        );
        let folder = vec![PathBuf::from("/srv/xx-hint/Documents")];
        assert_eq!(
            drop_hint(
                &folder,
                &docs.join("inner"),
                keys(false, true),
                DropAction::Menu
            ),
            "Can't move a folder into itself"
        );
        assert_eq!(
            drop_hint(
                &file,
                &xx_desktop::places::trash_files_dir(),
                keys(false, false),
                DropAction::Menu
            ),
            crate::words::MOVE_TO_TRASH
        );
    }

    #[test]
    fn items_on_the_same_disk_move_and_what_cannot_be_told_is_copied() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        std::fs::write(&file, "a").unwrap();
        let gone = dir.path().join("gone");
        assert!(on_one_disk(std::slice::from_ref(&file), dir.path()));
        assert!(!on_one_disk(&[file.clone(), gone.clone()], dir.path()));
        assert!(!on_one_disk(std::slice::from_ref(&file), &gone));
        assert!(!on_one_disk(&[file], Path::new("/dev")));
    }

    fn keys(control: bool, shift: bool) -> gpui::Modifiers {
        gpui::Modifiers {
            control,
            shift,
            ..Default::default()
        }
    }

    #[test]
    fn the_cursor_says_what_a_drop_would_do() {
        let paths = [PathBuf::from("/h/src/a.txt"), PathBuf::from("/h/src/docs")];
        let to = Path::new("/h/dst");
        assert_eq!(
            drop_cursor(&paths, to, keys(false, false)),
            CursorStyle::ContextualMenu
        );
        assert_eq!(
            drop_cursor(&paths, to, keys(true, false)),
            CursorStyle::DragCopy
        );
        assert_eq!(
            drop_cursor(&paths, to, keys(false, true)),
            CursorStyle::Arrow
        );
        assert_eq!(
            drop_cursor(&paths, to, keys(true, true)),
            CursorStyle::DragLink
        );
        // Into the folder they came from, onto a dragged folder, or inside one: nothing to do.
        for nowhere in ["/h/src", "/h/src/docs", "/h/src/docs/inner"] {
            assert_eq!(
                drop_cursor(&paths, Path::new(nowhere), keys(true, false)),
                CursorStyle::OperationNotAllowed,
                "{nowhere}"
            );
        }
        assert_eq!(
            drop_cursor(
                &paths,
                &xx_desktop::places::trash_files_dir(),
                keys(false, false)
            ),
            CursorStyle::Arrow,
            "Trash takes anything, moving it"
        );
    }
}
