//! Extract To state, asynchronous destination inspection, and preparation of
//! an engine job. Rendering is in extract_view.rs.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use gpui::{
    App, Context, Entity, Focusable, KeyBinding, PathPromptOptions, Subscription, Window,
    prelude::*,
};
use mkit::{
    select::{OptionItem, Select, ValueChanged},
    text_field::{InputChanged, TextField},
};
use xt_core::{
    browse::{ArchiveSession, NodeId, View},
    destinations::{self, DestinationRoot, Space},
    engine::{
        cancel::{self, CancelToken},
        questions::OnConflict,
    },
    extraction::{
        DestinationReservation, ExtractOptions, Members, preview_archive_folder,
        reserve_archive_folder,
    },
    fmt,
    messages::destination_error,
    state::{ExtractPreferences, SavedTab},
    stream::CompressedStream,
    trash::TrashPolicy,
};

use crate::{
    browser::{Browser, Selection},
    job_ui::{CreateStep, JobLaunch},
};

gpui::actions!(
    dialog_frame,
    [DismissModal, NextModalControl, PreviousModalControl]
);

pub(crate) fn bind_keys(cx: &mut App) {
    let modal = Some("BlackbirdDialog");
    cx.bind_keys([
        KeyBinding::new("escape", DismissModal, modal),
        KeyBinding::new("tab", NextModalControl, modal),
        KeyBinding::new("shift-tab", PreviousModalControl, modal),
    ]);
    cx.bind_keys(mkit::select::default_key_bindings());
}

pub(crate) const TRASH_CHOICES: [(TrashPolicy, &str, &str); 3] = [
    (TrashPolicy::Never, "never", "Never"),
    (TrashPolicy::Ask, "ask", "Ask"),
    (
        TrashPolicy::Always,
        "always",
        if cfg!(windows) {
            "Always (to Recycle Bin)"
        } else {
            "Always (to Trash)"
        },
    ),
];

pub(crate) struct ExtractPreparation {
    token: CancelToken,
    close_when_stopped: bool,
}

pub(crate) type Prepared<T> = (T, Option<DestinationReservation>);

#[derive(Clone)]
pub(crate) enum ExtractSource {
    Archive(Arc<ArchiveSession>),
    Stream(CompressedStream),
    Locked(PathBuf),
}

impl ExtractSource {
    fn path(&self) -> &Path {
        match self {
            Self::Archive(session) => &session.info.path,
            Self::Stream(stream) => &stream.path,
            Self::Locked(path) => path,
        }
    }

    pub(crate) fn archive(&self) -> Option<&ArchiveSession> {
        match self {
            Self::Archive(session) => Some(session),
            Self::Stream(_) | Self::Locked(_) => None,
        }
    }
}

pub(crate) struct ExtractDialog {
    pub(crate) source: ExtractSource,
    pub(crate) name: String,
    view: Arc<View>,
    selection: Selection,
    single: Option<NodeId>,
    pub(crate) selected_count: usize,
    pub(crate) selected_bytes: u64,
    pub(crate) selected: bool,
    pub(crate) single_top: bool,
    pub(crate) replace_stream_output: bool,
    pub(crate) stream_output_exists: bool,
    pub(crate) destination: PathBuf,
    pub(crate) preview: Option<PathBuf>,
    pub(crate) space: Option<Space>,
    pub(crate) inspection: u64,
    pub(crate) error: Option<String>,
    pub(crate) preferences: ExtractPreferences,
    pub(crate) trash_select: Entity<Select>,
    _trash_sub: Subscription,
    pub(crate) recent: Vec<SavedTab>,
    pub(crate) field: Entity<TextField>,
    _field_sub: Subscription,
    pub(crate) folder_field: Entity<TextField>,
    pub(crate) creating_folder: bool,
    pub(crate) roots: Vec<DestinationRoot>,
    pub(crate) quick: Vec<PathBuf>,
    pub(crate) branches: HashMap<PathBuf, Vec<PathBuf>>,
    pub(crate) expanded: HashSet<PathBuf>,
    pub(crate) listing: HashSet<PathBuf>,
    pub(crate) show_recent: bool,
    pub(crate) tree_scroll: gpui::ScrollHandle,
    pub(crate) reveal_destination: bool,
}

impl ExtractDialog {
    pub(crate) fn needed(&self) -> Option<u64> {
        self.source.archive().map(|session| {
            if self.selected {
                self.selected_bytes
            } else {
                session.info.unpacked_size
            }
        })
    }

    fn options(&self) -> ExtractOptions {
        ExtractOptions {
            destination: self.destination.clone(),
            members: Members::All,
            conflicts: self.preferences.conflicts,
            archive_folder: self.preferences.archive_folder,
            strip_top_directory: self.single_top && self.preferences.strip_top_directory,
        }
    }
}

impl Browser {
    /// A cancelled worker can never hand off a new job. Keep its slot until
    /// the worker stops and releases any unused destination on a worker.
    pub(crate) fn prepare_extraction<T: Send + 'static>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> Result<Prepared<T>, String> + Send + 'static,
        apply: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>, Result<Prepared<T>, String>)
        + 'static,
    ) {
        debug_assert!(self.extract_preparation.is_none());
        let token = CancelToken::new();
        self.extract_preparation = Some(ExtractPreparation {
            token: token.clone(),
            close_when_stopped: false,
        });
        self.capture_modal_focus(window, cx);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let worker = token.clone();
            let mut result = Some(
                cx.background_spawn(async move { cancel::scope(&worker, work) })
                    .await,
            );
            let _ = this.update_in(cx, |this, window, cx| {
                if token.is_cancelled() {
                    return;
                }
                this.extract_preparation = None;
                let result = result.take().expect("one preparation result");
                apply(this, window, cx, result);
                if this.extract_dialog.is_none()
                    && this.jobs.shown.is_none()
                    && this.desktop_flow.is_none()
                {
                    this.restore_modal_focus(window, cx);
                }
                cx.notify();
            });
            if let Some(Ok((_, Some(reservation)))) = result {
                cx.background_spawn(async move {
                    if let Err(error) = reservation.release() {
                        tracing::warn!(%error, "could not release an unused extraction folder");
                    }
                })
                .await;
            }
            if token.is_cancelled() {
                let _ = this.update_in(cx, |this, window, cx| {
                    let Some(preparation) = this.extract_preparation.take() else {
                        return;
                    };
                    this.extract_dialog = None;
                    this.notice = Some("Extraction preparation cancelled.".into());
                    if !this.cancel_desktop_preparation(window, cx) {
                        this.restore_modal_focus(window, cx);
                    }
                    cx.notify();
                    if preparation.close_when_stopped && this.can_close(window, cx) {
                        this.desktop_flow = None;
                        window.remove_window();
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn cancel_extraction_preparation(
        &mut self,
        close: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(preparation) = self.extract_preparation.as_mut() else {
            return false;
        };
        preparation.close_when_stopped |= close;
        preparation.token.cancel();
        cx.notify();
        true
    }

    pub(crate) fn stopping_extraction_preparation(&self) -> bool {
        self.extract_preparation
            .as_ref()
            .is_some_and(|work| work.token.is_cancelled())
    }

    pub(crate) fn capture_modal_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_return.is_none() {
            self.modal_return = window.focused(cx).map(|handle| handle.downgrade());
        }
        self.modal_focus.focus(window, cx);
    }

    pub(crate) fn restore_modal_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.modal_return
            .take()
            .and_then(|f| f.upgrade())
            .unwrap_or_else(|| self.list_focus.clone())
            .focus(window, cx);
    }

    pub(crate) fn cycle_modal_focus(
        &self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = window.focused(cx);
        loop {
            if forward {
                window.focus_next(cx);
            } else {
                window.focus_prev(cx);
            }
            if window.focused(cx) == start || self.modal_focus.contains_focused(window, cx) {
                break;
            }
        }
    }

    pub(crate) fn cannot_extract(&self) -> Option<String> {
        match self.tab() {
            Some(tab) if tab.stream().is_some() => None,
            Some(tab) if let Some(session) = tab.session() => {
                xt_core::caps::unavailable_reason(&session.support.extract)
            }
            _ => Some("Open an archive first.".into()),
        }
    }

    pub(crate) fn open_extract_dialog(
        &mut self,
        selected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.extract_preparation.is_some()
            || self.extract_dialog.is_some()
            || self.cannot_extract().is_some()
        {
            return;
        }
        let Some(tab) = self.tab() else { return };
        if let Some(stream) = tab.stream() {
            self.open_unselected_extract_options(
                ExtractSource::Stream(stream.clone()),
                tab.name(),
                None,
                window,
                cx,
            );
            return;
        }
        let Some(session) = tab.session().cloned() else {
            return;
        };
        let name = tab.name();
        let view = tab.view.clone();
        let selection = tab.selection.clone();
        let single = if selected && selection.count == 0 {
            tab.current().map(|row| row.id)
        } else {
            None
        };
        let selected_bytes = single
            .and_then(|_| tab.current())
            .map_or(selection.size, |row| row.size);
        self.show_extract_options(
            ExtractSource::Archive(session),
            name,
            tab.nested.as_ref().map(|nested| nested.destination.clone()),
            view,
            selection,
            single,
            selected_bytes,
            window,
            cx,
        );
    }

    pub(crate) fn open_unselected_extract_options(
        &mut self,
        source: ExtractSource,
        name: String,
        destination: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_extract_options(
            source,
            name,
            destination,
            Arc::default(),
            Selection::default(),
            None,
            0,
            window,
            cx,
        );
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "bind an archive and its browse selection to the extraction form"
    )]
    fn show_extract_options(
        &mut self,
        source: ExtractSource,
        name: String,
        destination: Option<PathBuf>,
        view: Arc<View>,
        selection: Selection,
        single: Option<NodeId>,
        selected_bytes: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected_count = selection.count + usize::from(single.is_some());
        let destination = destination.unwrap_or_else(|| {
            self.recent
                .destinations
                .first()
                .map(|entry| entry.path.clone())
                .unwrap_or_else(|| archive_parent(source.path()).to_owned())
        });
        let text = display_path(&destination);
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx)
                .with_label("Destination folder")
                .with_placeholder("Destination folder");
            field.set_value(text, cx);
            field
        });
        let field_sub = cx.subscribe(&field, |this, _, event: &InputChanged, cx| {
            let Some(dialog) = this.extract_dialog.as_mut() else {
                return;
            };
            dialog.destination = parse_destination(&event.0, archive_parent(dialog.source.path()));
            dialog.replace_stream_output = false;
            dialog.error = None;
            this.inspect_destination(true, cx);
        });
        let folder_field = cx.new(|cx| {
            TextField::new(cx)
                .with_label("New folder name")
                .with_placeholder("New folder name")
        });
        let favorites = self
            .favorites
            .folders
            .iter()
            .map(|item| item.path.clone())
            .collect();
        let single_top = source
            .archive()
            .is_some_and(ArchiveSession::has_single_top_directory);
        let value = TRASH_CHOICES
            .iter()
            .find(|(policy, _, _)| *policy == self.extract_preferences.trash)
            .map(|(_, key, _)| (*key).to_string());
        let trash_select = cx.new(|_| {
            Select::new(
                "Delete archive afterwards",
                TRASH_CHOICES
                    .iter()
                    .map(|(_, id, label)| OptionItem::new(*id, *label))
                    .collect(),
                value,
            )
        });
        let trash_sub = cx.subscribe(&trash_select, |this, _, event: &ValueChanged, cx| {
            if let Some(dialog) = &mut this.extract_dialog
                && let Some((policy, _, _)) = TRASH_CHOICES
                    .iter()
                    .find(|(_, key, _)| Some(*key) == event.0.as_deref())
            {
                dialog.preferences.trash = *policy;
                cx.notify();
            }
        });
        self.extract_dialog = Some(ExtractDialog {
            source,
            name,
            view,
            selection,
            single,
            selected_count,
            selected_bytes,
            selected: selected_count > 0,
            single_top,
            replace_stream_output: false,
            stream_output_exists: false,
            destination: destination.clone(),
            preview: None,
            space: None,
            inspection: 0,
            error: None,
            preferences: self.extract_preferences.clone(),
            trash_select,
            _trash_sub: trash_sub,
            recent: self.recent.destinations.clone(),
            field: field.clone(),
            _field_sub: field_sub,
            folder_field,
            creating_folder: false,
            roots: Vec::new(),
            quick: favorites,
            branches: HashMap::new(),
            expanded: HashSet::new(),
            listing: HashSet::new(),
            show_recent: false,
            tree_scroll: gpui::ScrollHandle::new(),
            reveal_destination: true,
        });
        self.capture_modal_focus(window, cx);
        if !self.standalone_destination_locked() {
            field.focus_handle(cx).focus(window, cx);
            self.initialize_destinations(destination, cx);
        }
        self.inspect_destination(false, cx);
        cx.notify();
    }

    pub(crate) fn set_destination(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.standalone_destination_locked() {
            return;
        }
        let Some(dialog) = self.extract_dialog.as_mut() else {
            return;
        };
        dialog.destination = path;
        dialog.replace_stream_output = false;
        dialog.reveal_destination = true;
        let location = dialog.destination.clone();
        dialog.show_recent = false;
        dialog.error = None;
        dialog.field.update(cx, |field, cx| {
            field.set_value(display_path(&dialog.destination), cx)
        });
        self.inspect_destination(false, cx);
        self.initialize_destinations(location, cx);
    }

    pub(crate) fn choose_destination(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.extract_dialog.as_ref() else {
            return;
        };
        #[cfg(all(any(target_os = "linux", windows), not(test)))]
        let folder = dialog.destination.clone();
        let dialog_id = dialog.field.entity_id();
        cx.spawn(async move |this, cx| {
            #[cfg(all(target_os = "linux", not(test)))]
            let native = cx
                .background_spawn(async move { crate::chooser::destination_at(Some(folder)).await })
                .await
                .ok();
            #[cfg(all(windows, not(test)))]
            let native = crate::chooser::destination_at(&folder)
                .inspect_err(
                    |error| tracing::debug!(%error, "extraction folder chooser unavailable"),
                )
                .ok();
            #[cfg(any(not(any(target_os = "linux", windows)), test))]
            let native = None;
            let picked = if let Some(result) = native {
                result
            } else if cfg!(all(windows, not(test))) {
                let _ = this.update(cx, |this, cx| {
                    if let Some(dialog) = this.extract_dialog.as_mut()
                        && dialog.field.entity_id() == dialog_id
                    {
                        dialog.error = Some("Could not open the system folder chooser.".into());
                        cx.notify();
                    }
                });
                return;
            } else {
                let prompt = cx.update(|cx| {
                    cx.prompt_for_paths(PathPromptOptions {
                        files: false,
                        directories: true,
                        multiple: false,
                        prompt: Some("Choose extraction folder".into()),
                    })
                });
                let Ok(Ok(Some(paths))) = prompt.await else {
                    return;
                };
                paths.into_iter().next()
            };
            if let Some(path) = picked {
                let _ = this.update(cx, |this, cx| {
                    if this
                        .extract_dialog
                        .as_ref()
                        .is_some_and(|d| d.field.entity_id() == dialog_id)
                    {
                        this.set_destination(path, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn new_destination_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.extract_dialog.as_mut() else {
            return;
        };
        dialog.creating_folder = true;
        dialog
            .folder_field
            .update(cx, |field, cx| field.set_value("", cx));
        dialog.folder_field.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    pub(crate) fn create_destination_folder(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.extract_dialog.as_ref() else {
            return;
        };
        let name = dialog.folder_field.read(cx).text().to_owned();
        let parent = dialog.destination.clone();
        let dialog_id = dialog.field.entity_id();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { destinations::new_folder(&parent, &name) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(dialog) = this
                    .extract_dialog
                    .as_mut()
                    .filter(|d| d.field.entity_id() == dialog_id)
                else {
                    return;
                };
                match result {
                    Ok(path) => {
                        dialog.creating_folder = false;
                        this.set_destination(path, cx);
                    }
                    Err(error) => {
                        dialog.error = Some(format!("Could not create the folder. {error}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(crate) fn inspect_destination(&mut self, debounce: bool, cx: &mut Context<Self>) {
        let can_choose_stream_folder = self.standalone_can_choose_stream_folder();
        let Some(dialog) = self.extract_dialog.as_mut() else {
            return;
        };
        dialog.inspection += 1;
        let version = dialog.inspection;
        let identity = dialog.field.entity_id();
        let source = dialog.source.clone();
        let options = dialog.options();
        let stream_folder = can_choose_stream_folder && options.archive_folder;
        dialog.preview = None;
        dialog.space = None;
        dialog.stream_output_exists = false;
        cx.notify();
        cx.spawn(async move |this, cx| {
            if debounce {
                cx.background_executor()
                    .timer(Duration::from_millis(130))
                    .await;
            }
            let (preview, space, stream_output_exists) = cx
                .background_spawn(async move {
                    let preview = match &source {
                        ExtractSource::Archive(session) => options
                            .plan(session)
                            .ok()
                            .and_then(|p| p.preview_destination().ok()),
                        ExtractSource::Locked(archive) => options
                            .plan_locked(archive)
                            .ok()
                            .and_then(|p| p.preview_destination().ok()),
                        ExtractSource::Stream(_) if options.destination.as_os_str().is_empty() => {
                            None
                        }
                        ExtractSource::Stream(stream) if stream_folder => {
                            preview_archive_folder(&options.destination, &stream.path)
                                .ok()
                                .map(|folder| stream.output_in(&folder))
                        }
                        ExtractSource::Stream(stream) => {
                            Some(stream.output_in(&options.destination))
                        }
                    };
                    let space = preview.as_deref().and_then(destinations::space_for);
                    let stream_output_exists = !stream_folder
                        && matches!(source, ExtractSource::Stream(_))
                        && preview
                            .as_ref()
                            .is_some_and(|output| fs::symlink_metadata(output).is_ok());
                    (preview, space, stream_output_exists)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(dialog) = this
                    .extract_dialog
                    .as_mut()
                    .filter(|d| d.field.entity_id() == identity && d.inspection == version)
                {
                    dialog.preview = preview;
                    dialog.space = space;
                    dialog.stream_output_exists = stream_output_exists;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn initialize_destinations(&mut self, location: PathBuf, cx: &mut Context<Self>) {
        let Some(dialog) = self.extract_dialog.as_ref() else {
            return;
        };
        let identity = dialog.field.entity_id();
        cx.spawn(async move |this, cx| {
            let (roots, branches) = cx
                .background_spawn(async move {
                    let roots = destinations::local_roots();
                    let base = roots
                        .iter()
                        .map(|root| &root.path)
                        .filter(|root| location.starts_with(root))
                        .max_by_key(|root| root.components().count());
                    let mut branches = HashMap::new();
                    if let Some(base) = base {
                        for path in location
                            .ancestors()
                            .take_while(|path| path.starts_with(base))
                        {
                            if let Ok(children) = destinations::children(path) {
                                branches.insert(path.to_owned(), children);
                            }
                        }
                    }
                    (roots, branches)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(dialog) = this
                    .extract_dialog
                    .as_mut()
                    .filter(|d| d.field.entity_id() == identity)
                {
                    dialog.roots = roots;
                    dialog.reveal_destination = true;
                    dialog.expanded.extend(branches.keys().cloned());
                    dialog.branches.extend(branches);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn toggle_destination(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(dialog) = self.extract_dialog.as_mut() else {
            return;
        };
        if !dialog.expanded.remove(&path)
            && dialog.expanded.insert(path.clone())
            && !dialog.branches.contains_key(&path)
            && dialog.listing.insert(path.clone())
        {
            let identity = dialog.field.entity_id();
            cx.spawn(async move |this, cx| {
                let source = path.clone();
                let result = cx
                    .background_spawn(async move { destinations::children(&source) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(dialog) = this
                        .extract_dialog
                        .as_mut()
                        .filter(|d| d.field.entity_id() == identity)
                    {
                        dialog.listing.remove(&path);
                        match result {
                            Ok(children) => {
                                dialog.branches.insert(path, children);
                            }
                            Err(error) => {
                                dialog.expanded.remove(&path);
                                dialog.error = Some(format!("Could not list the folder. {error}"));
                            }
                        }
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub(crate) fn submit_extraction(
        &mut self,
        here: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.extract_preparation.is_some() {
            return;
        }
        if here
            && let Some(tab) = self.tab()
            && let Some(stream) = tab.stream()
        {
            let name = tab.name();
            let stream = stream.clone();
            let destination = archive_parent(&stream.path).to_owned();
            let work_stream = stream.clone();
            let work_destination = destination.clone();
            let work_name = name.clone();
            self.prepare_extraction(
                window,
                cx,
                move || {
                    cancel::check().map_err(|e| e.to_string())?;
                    let output = work_stream.output_in(&work_destination);
                    if work_stream
                        .output_exists(&output)
                        .map_err(|e| e.to_string())?
                    {
                        Ok((None, None))
                    } else {
                        prepare_stream_job(work_stream, work_name, work_destination, false, None)
                            .map(|job| (Some(job), None))
                    }
                },
                move |this, window, cx, result| match result {
                    Ok((Some(launch), reservation)) => {
                        this.launch_extraction((launch, reservation), window, cx)
                    }
                    Ok((None, _)) => this.open_unselected_extract_options(
                        ExtractSource::Stream(stream),
                        name,
                        Some(destination),
                        window,
                        cx,
                    ),
                    Err(error) => this.extract_error(error, cx),
                },
            );
            return;
        }
        if !here
            && let Some(dialog) = &self.extract_dialog
            && let ExtractSource::Stream(stream) = &dialog.source
        {
            let stream = stream.clone();
            let name = dialog.name.clone();
            let destination = dialog.destination.clone();
            let overwrite = dialog.replace_stream_output;
            let preferences = dialog.preferences.clone();
            let stream_folder =
                self.standalone_can_choose_stream_folder() && preferences.archive_folder;
            self.prepare_extraction(
                window,
                cx,
                move || {
                    cancel::check().map_err(|e| e.to_string())?;
                    if stream_folder {
                        prepare_stream_in_archive_folder(
                            stream,
                            name,
                            &destination,
                            Some(preferences),
                        )
                    } else {
                        prepare_stream_job(stream, name, destination, overwrite, Some(preferences))
                            .map(|job| (job, None))
                    }
                },
                |this, window, cx, result| match result {
                    Ok(launch) => this.launch_extraction(launch, window, cx),
                    Err(error) => this.extract_error(error, cx),
                },
            );
            return;
        }
        if !here
            && let Some(dialog) = &self.extract_dialog
            && let ExtractSource::Locked(archive) = &dialog.source
        {
            let archive = archive.clone();
            let name = dialog.name.clone();
            let options = dialog.options();
            let preferences = Some((dialog.preferences.clone(), dialog.destination.clone()));
            self.prepare_extraction(
                window,
                cx,
                move || prepare_locked_archive(&archive, name, options, preferences),
                |this, window, cx, result| match result {
                    Ok(launch) => this.launch_extraction(launch, window, cx),
                    Err(error) => this.extract_error(error, cx),
                },
            );
            return;
        }
        let (session, name, options, scope, preferences, estimated_bytes) = if here {
            if self.cannot_extract().is_some() {
                return;
            }
            let Some(tab) = self.tab() else {
                return;
            };
            let Some(session) = tab.session().cloned() else {
                return;
            };
            let mut options = ExtractOptions::here(&session);
            if let Some(nested) = &tab.nested {
                options.destination = nested.destination.clone();
            }
            options.conflicts = self.extract_preferences.conflicts;
            let needed = session.info.unpacked_size;
            (session, tab.name(), options, None, None, needed)
        } else {
            let Some(dialog) = self.extract_dialog.as_ref() else {
                return;
            };
            let ExtractSource::Archive(session) = &dialog.source else {
                return;
            };
            let scope = dialog
                .selected
                .then(|| (dialog.view.clone(), dialog.selection.clone(), dialog.single));
            (
                session.clone(),
                dialog.name.clone(),
                dialog.options(),
                scope,
                Some((dialog.preferences.clone(), dialog.destination.clone())),
                dialog.needed().unwrap_or_default(),
            )
        };
        let open_when_done = preferences.as_ref().is_some_and(|(p, _)| p.open_when_done);
        let trash = preferences.as_ref().and_then(|(preferences, _)| {
            (preferences.trash != TrashPolicy::Never)
                .then(|| {
                    session
                        .trash_source()
                        .map(|source| (preferences.trash, source))
                })
                .flatten()
        });
        self.prepare_extraction(
            window,
            cx,
            move || {
                let mut options = options;
                let mut estimated_entries = session.info.entries;
                if let Some((view, selection, single)) = scope {
                    let mut ids = HashSet::new();
                    for row in view.rows.iter() {
                        cancel::check().map_err(|e| e.to_string())?;
                        if selection.contains(row.id) || single == Some(row.id) {
                            ids.insert(row.id);
                        }
                    }
                    let members = session
                        .extraction_members(&ids)
                        .map_err(|e| e.to_string())?;
                    estimated_entries = members.len() as u64;
                    options.members = Members::Selected(members);
                }
                let (request, reservation) = options
                    .plan(&session)
                    .map_err(|e| e.to_string())?
                    .prepare_reserved()
                    .map_err(|e| e.to_string())?;
                Ok((
                    JobLaunch {
                        request,
                        name,
                        open_when_done,
                        estimate: Some((estimated_entries, estimated_bytes)),
                        preferences,
                        trash,
                        create_step: CreateStep::None,
                    },
                    reservation,
                ))
            },
            |this, window, cx, result| match result {
                Ok(launch) => this.launch_extraction(launch, window, cx),
                Err(error) => this.extract_error(error, cx),
            },
        );
    }

    pub(crate) fn extract_error(&mut self, error: String, cx: &mut Context<Self>) {
        if let Some(dialog) = self.extract_dialog.as_mut() {
            dialog.error = Some(error);
        } else {
            self.notice = Some(error);
        }
        cx.notify();
    }
}

pub(crate) fn prepare_locked_archive(
    archive: &Path,
    name: String,
    options: ExtractOptions,
    preferences: Option<(ExtractPreferences, PathBuf)>,
) -> Result<Prepared<JobLaunch>, String> {
    let (request, reservation) = options
        .plan_locked(archive)
        .map_err(|error| error.to_string())?
        .prepare_reserved()
        .map_err(|error| format!("{name} · {error}"))?;
    Ok((
        JobLaunch {
            request,
            name,
            open_when_done: preferences.as_ref().is_some_and(|(p, _)| p.open_when_done),
            estimate: None,
            preferences,
            trash: None,
            create_step: CreateStep::None,
        },
        reservation,
    ))
}

pub(crate) fn prepare_stream_in_archive_folder(
    stream: CompressedStream,
    name: String,
    base: &Path,
    preferences: Option<ExtractPreferences>,
) -> Result<Prepared<JobLaunch>, String> {
    if base.as_os_str().is_empty() {
        return Err("Choose a destination folder.".into());
    }
    let (destination, reservation) =
        reserve_archive_folder(base, &stream.path).map_err(|error| format!("{name} · {error}"))?;
    match prepare_stream_job(stream, name, destination, false, preferences) {
        Ok(mut job) => {
            if let Some((_, saved_destination)) = &mut job.preferences {
                // Subsequent inputs use the chosen base, with their own fresh folders.
                *saved_destination = base.to_owned();
            }
            Ok((job, reservation))
        }
        Err(error) => {
            if let Some(reservation) = reservation {
                let _ = reservation.release();
            }
            Err(error)
        }
    }
}

pub(crate) fn prepare_stream_job(
    stream: CompressedStream,
    name: String,
    destination: PathBuf,
    overwrite: bool,
    preferences: Option<ExtractPreferences>,
) -> Result<JobLaunch, String> {
    if destination.as_os_str().is_empty() {
        return Err("Choose a destination folder.".into());
    }
    let output = stream.output_in(&destination);
    let exists = stream
        .output_exists(&output)
        .map_err(|err| err.to_string())?;
    if exists && !overwrite {
        return Err(
            "The output already exists. Choose another folder or enable Replace the existing file."
                .into(),
        );
    }
    let request = stream
        .request(output, exists && overwrite)
        .map_err(|err| err.to_string())?;
    fs::create_dir_all(&destination)
        .map_err(|error| destination_error(&destination, error).to_string())?;
    let open_when_done = preferences.as_ref().is_some_and(|p| p.open_when_done);
    Ok(JobLaunch {
        request,
        name,
        open_when_done,
        estimate: Some((1, stream.packed_size)),
        preferences: preferences.map(|p| (p, destination)),
        trash: None,
        create_step: CreateStep::None,
    })
}

pub(crate) fn archive_parent(archive: &Path) -> &Path {
    archive
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn parse_destination(input: &str, base: &Path) -> PathBuf {
    if input.is_empty() {
        return PathBuf::new();
    }
    let path = Path::new(input);
    if let Ok(rest) = path.strip_prefix("~")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    base.join(path)
}

pub(crate) fn display_path(path: &Path) -> String {
    fmt::label(&path.to_string_lossy())
}

pub(crate) const POLICIES: [(&str, OnConflict); 5] = [
    ("Ask me", OnConflict::Ask),
    ("Replace", OnConflict::Replace),
    ("Replace if newer", OnConflict::ReplaceIfNewer),
    ("Skip", OnConflict::Skip),
    ("Keep both (rename new)", OnConflict::KeepBoth),
];
