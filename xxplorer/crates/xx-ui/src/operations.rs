//! Window-independent operation progress and recovery. Worker threads own file I/O.

pub(crate) mod admin;
mod after;
mod cloud_fetch;
mod compare;
mod conversion_notice;
mod conversion_queue;
mod conversion_sleep;
#[cfg(windows)]
mod dismissed;
mod remove;
mod speed;
mod system;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::scale::px;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Global, IntoElement,
    ParentElement, Render, Role, Styled, Subscription, Window, WindowId, div, prelude::*,
};
use mkit::button::{Button, Size, Variant};
use mkit::checkbox::Checkbox;
use mkit::dialog::{Dialog, OpenChanged};
use mkit::progress::Progress;
pub(crate) use remove::{RemoveRequest, enqueue_remove};
use xx_core::format_size;
use xx_core::fs::format_modified;
use xx_ops::archive::{self, Action as ArchiveAction, ArchiveJob, PendingArchive};
use xx_ops::{
    EntryDetails, Job, JobControl, JobError, JobOutcome, JobProgress, MergeRequest,
    OverwritePermit, PendingJob, Transfer, UnlockPermit,
};
use xx_sys::jobview::Outcome;
#[cfg(unix)]
use xx_sys::jobview::{self, JobState, Report, Request, Tracker};
use xx_sys::notifications::Notice;

use after::{After, way_name};
pub(crate) use after::{Existing, Into};

use crate::theme::{Palette, palette};
use crate::widgets::{icon, tip};

pub(crate) use cloud_fetch::CloudAction;

pub(crate) struct JobUi(Entity<Operations>);
impl Global for JobUi {}

pub(crate) fn job_directory() -> PathBuf {
    #[cfg(windows)]
    if std::env::var("XXPLORER_WINDOWS_TEST_PIPE").is_ok_and(|key| key.parse::<u64>().is_ok())
        && let Some(path) = std::env::var_os("XXPLORER_WINDOWS_TEST_JOBS").map(PathBuf::from)
        && path.is_absolute()
    {
        return path;
    }
    xx_desktop::xdg::state_home().join("xxplorer/jobs")
}

/// Jobs that keep their journals in `dir`, for tests.
#[cfg(test)]
pub(crate) fn init_in(dir: PathBuf, cx: &mut App) {
    let operations = cx.new(|_| Operations {
        dir,
        jobs: BTreeMap::new(),
        next_id: 0,
        undoable: None,
        templates: Vec::new(),
        conflict: None,
        conversions: conversion_queue::Scheduler::default(),
        system: system::System::default(),
        expanded: BTreeSet::new(),
        expand_new: false,
        reopen: BTreeMap::new(),
        #[cfg(windows)]
        dismissed: dismissed::Dismissed::default(),
    });
    cx.set_global(JobUi(operations));
}

pub(crate) fn init(cx: &mut App) {
    let dir = job_directory();
    let operations = cx.new(|cx| {
        let root = dir.clone();
        let task = cx.background_spawn(async move {
            (
                pending_transfers(&root),
                archive::pending_archives(&root),
                xx_ops::pending_attribute_jobs(&root),
                load_templates(),
            )
        });
        cx.spawn(async move |this, cx| {
            let (pending, archives, attributes, templates) = task.await;
            let _ = this.update(cx, |this: &mut Operations, cx| {
                this.templates = templates;
                for (job, hidden) in pending {
                    let id = this.recover(job);
                    #[cfg(windows)]
                    if let Some(id) = id.filter(|_| hidden) {
                        this.dismissed.hidden.insert(id);
                    }
                    #[cfg(unix)]
                    let _ = (id, hidden);
                }
                for job in archives {
                    this.recover_archive(job);
                }
                for job in attributes {
                    this.recover_attributes(job);
                }
                cx.notify();
            });
        })
        .detach();
        let mut operations = Operations {
            dir,
            jobs: BTreeMap::new(),
            next_id: 0,
            undoable: None,
            templates: Vec::new(),
            conflict: None,
            conversions: conversion_queue::Scheduler::default(),
            system: system::System::default(),
            expanded: BTreeSet::new(),
            expand_new: false,
            reopen: BTreeMap::new(),
            #[cfg(windows)]
            dismissed: dismissed::Dismissed::default(),
        };
        operations.open_conversion_queue(cx);
        operations
    });
    cx.set_global(JobUi(operations));
}

fn pending_transfers(root: &Path) -> Vec<(PendingJob, bool)> {
    xx_ops::pending_jobs(root)
        .into_iter()
        .map(|job| {
            #[cfg(windows)]
            let hidden = dismissed::marker(&job.journal).is_file();
            #[cfg(unix)]
            let hidden = false;
            (job, hidden)
        })
        .collect()
}

/// How long a cleanly finished transfer's card stays, with its Undo (B17).
const FINISHED_CARD: std::time::Duration = std::time::Duration::from_secs(8);

pub(crate) fn view(cx: &App) -> Option<Entity<Operations>> {
    cx.try_global::<JobUi>().map(|ui| ui.0.clone())
}

/// Downloads started, moved on or ended: the Dock, sleep and quitting count them too.
pub(crate) fn sync_system(cx: &mut App) {
    if let Some(operations) = view(cx) {
        let downloads = crate::downloads::activity(cx);
        operations.update(cx, |this, _| {
            this.system.downloads = downloads;
            this.system.sync(&this.jobs);
        });
        #[cfg(target_os = "macos")]
        crate::menu_bar_item::refresh(cx);
    }
}

/// Undo the job a notice was about (MAC-H2).
#[cfg(any(target_os = "macos", windows))]
pub(crate) fn undo_from_notice(undo: crate::notices::Undo, cx: &mut App) {
    if let Some(ui) = view(cx) {
        ui.update(cx, |ui, cx| ui.undo_noticed(undo, cx));
    }
}

/// What each running job does and how far it is, and how far all are, for the Mac's menu bar
/// (MAC-H10). Downloads count as one.
#[cfg(target_os = "macos")]
pub(crate) fn menu_bar_jobs(cx: &App) -> (Vec<(String, Option<f64>)>, Option<f64>) {
    let Some(ui) = view(cx) else {
        return Default::default();
    };
    let ui = ui.read(cx);
    let mut jobs: Vec<_> = (ui.jobs.values())
        .filter_map(|card| {
            let State::Running {
                progress, paused, ..
            } = &card.state
            else {
                return None;
            };
            let mut text = card.operation.running().to_owned();
            if matches!(card.operation, CardOperation::Transfer(_))
                && let Some(folder) = card.destination.file_name()
            {
                text = format!("{text} to “{}”", folder.to_string_lossy());
            }
            if *paused {
                text.push_str(" (paused)");
            }
            Some((text, progress.fraction().map(f64::from)))
        })
        .collect();
    let (downloads, done) = ui.system.downloads;
    if downloads > 0 {
        let files = if downloads == 1 { "file" } else { "files" };
        jobs.push((format!("Downloading {downloads} {files}"), done));
    }
    let all = system::summary(&ui.jobs, ui.system.downloads).fraction;
    (jobs, all)
}

/// How many jobs are running or paused (MAC-H5).
pub(crate) fn running_jobs(cx: &App) -> usize {
    view(cx).map_or(0, |ui| {
        ui.read(cx)
            .jobs
            .values()
            .filter(|card| matches!(card.state, State::Running { .. }))
            .count()
    })
}

/// How many running jobs read from or write to something inside `root` (a share about to be
/// disconnected, share backlog N8).
pub(crate) fn running_on(roots: &[PathBuf], cx: &App) -> usize {
    view(cx).map_or(0, |ui| {
        ui.read(cx)
            .jobs
            .values()
            .filter(|card| {
                matches!(card.state, State::Running { .. })
                    && roots.iter().any(|root| card.touches(root))
            })
            .count()
    })
}

/// Cancel every running job on `roots` (they stop at their next check and keep their journals,
/// so each can be retried later).
pub(crate) fn cancel_on(roots: &[PathBuf], cx: &App) {
    if let Some(ui) = view(cx) {
        for card in ui.read(cx).jobs.values() {
            if let State::Running { control, .. } = &card.state
                && roots.iter().any(|root| card.touches(root))
            {
                control.cancel();
            }
        }
    }
}

pub(crate) fn conflict_dialog(window: &Window, cx: &App) -> Option<Entity<Dialog>> {
    let operations = view(cx)?;
    let prompt = operations.read(cx).conflict.as_ref()?;
    (prompt.window == window.window_handle().window_id()).then(|| prompt.dialog.clone())
}

pub(crate) fn enqueue(
    paths: Vec<PathBuf>,
    destination: PathBuf,
    operation: Transfer,
    cx: &mut App,
) {
    if !paths.is_empty()
        && let Some(ui) = view(cx)
    {
        ui.update(cx, |ui, cx| {
            ui.start(paths, destination, operation, false, cx)
        });
    }
}

pub(crate) fn duplicate(paths: Vec<PathBuf>, destination: PathBuf, cx: &mut App) {
    if !paths.is_empty()
        && let Some(ui) = view(cx)
    {
        ui.update(cx, |ui, cx| {
            ui.start(paths, destination, Transfer::Copy, true, cx)
        });
    }
}

pub(crate) fn rename(directory: PathBuf, mappings: Vec<(PathBuf, OsString)>, cx: &mut App) {
    if !mappings.is_empty()
        && let Some(ui) = view(cx)
    {
        ui.update(cx, |ui, cx| {
            let control = JobControl::default();
            let id = ui.insert(Card {
                operation: CardOperation::Rename,
                destination: directory.clone(),
                sources: Vec::new(),
                journal: None,
                state: running(control.clone()),
                cleanup: After::default(),
                merged: 0,
                dialog: false,
            });
            ui.spawn(
                id,
                Work::Rename {
                    directory,
                    mappings,
                },
                control,
                cx,
            );
        });
    }
}

pub(crate) fn enqueue_conversion(job: xx_convert::Job, paths: Vec<PathBuf>, cx: &mut App) {
    if let Some(ui) = view(cx) {
        ui.update(cx, |ui, cx| {
            ui.queue_conversion(xx_convert::ConversionRequest { job, paths }, cx);
        });
    }
}

pub(crate) fn enqueue_archive(action: ArchiveAction, output: PathBuf, cx: &mut App) {
    if let Some(ui) = view(cx) {
        ui.update(cx, |ui, cx| {
            let control = JobControl::default();
            let id = ui.insert(Card {
                operation: CardOperation::Archive(action.completed()),
                destination: output.clone(),
                sources: match &action {
                    ArchiveAction::Compress { sources, .. } => sources.clone(),
                    ArchiveAction::Extract { source, .. } => vec![source.clone()],
                },
                journal: None,
                cleanup: After::default(),
                merged: 0,
                dialog: false,
                state: running(control.clone()),
            });
            ui.spawn(
                id,
                Work::Archive {
                    action,
                    output,
                    into: None,
                    options: archive::ReadOptions::default(),
                    trash_after: false,
                    events: None,
                    log: None,
                },
                control,
                cx,
            );
        });
    }
}

/// An extraction to start (plan-extract §2, §5).
pub(crate) struct ExtractRequest {
    pub source: PathBuf,
    /// The requested output path: the folder name next to the archive, usually.
    pub output: PathBuf,
    pub placement: archive::Placement,
    /// Put the contents straight into the folder `output` is in, with the files there.
    pub into: Option<Into>,
    pub options: archive::ReadOptions,
    pub trash_after: bool,
    /// Receives every event, for the Extract dialog.
    pub events: Option<async_channel::Sender<archive::Progress>>,
    /// Where the worker writes the full log.
    pub log: Option<PathBuf>,
}

/// Start an extraction as a journaled job with an operations card; returns its control, so
/// a dialog can pause or cancel it.
/// EXT-JOBS: clicking job `id`'s card calls `reopen`.
pub(crate) fn set_reopen(id: usize, reopen: Reopen, cx: &mut App) {
    if let Some(ui) = view(cx) {
        ui.update(cx, |ui, cx| {
            if ui.jobs.contains_key(&id) {
                ui.reopen.insert(id, reopen);
                cx.notify();
            }
        });
    }
}

/// Queue an extraction; its card's id and its control, for the Extract dialog.
pub(crate) fn enqueue_extract(
    request: ExtractRequest,
    cx: &mut App,
) -> Option<(usize, JobControl)> {
    let ui = view(cx)?;
    Some(ui.update(cx, |ui, cx| {
        let control = JobControl::default();
        let action = ArchiveAction::Extract {
            source: request.source,
            placement: request.placement,
            only: request.options.only.clone(),
        };
        let id = ui.insert(Card {
            operation: CardOperation::Archive(action.completed()),
            destination: match request.into {
                Some(_) => request
                    .output
                    .parent()
                    .unwrap_or(&request.output)
                    .to_owned(),
                None => request.output.clone(),
            },
            sources: match &action {
                ArchiveAction::Extract { source, .. } => vec![source.clone()],
                ArchiveAction::Compress { sources, .. } => sources.clone(),
            },
            journal: None,
            cleanup: After::default(),
            merged: 0,
            dialog: request.events.is_some(),
            state: running(control.clone()),
        });
        ui.spawn(
            id,
            Work::Archive {
                action,
                output: request.output,
                into: request.into,
                options: request.options,
                trash_after: request.trash_after,
                events: request.events,
                log: request.log,
            },
            control.clone(),
            cx,
        );
        (id, control)
    }))
}

/// Change permissions or ownership of a folder and everything in it as a journaled job:
/// progress on a card, per-item Retry/Skip, and recovery after a restart.
pub(crate) fn enqueue_attributes(
    root: PathBuf,
    expected: xx_ops::EntryAttributes,
    edit: xx_ops::AttributeChange,
    cx: &mut App,
) {
    if let Some(ui) = view(cx) {
        ui.update(cx, |ui, cx| {
            let control = JobControl::default();
            let id = ui.insert(Card {
                operation: CardOperation::Attributes,
                destination: root.clone(),
                sources: Vec::new(),
                journal: None,
                cleanup: After::default(),
                merged: 0,
                dialog: false,
                state: running(control.clone()),
            });
            ui.spawn(
                id,
                Work::Attributes {
                    root,
                    expected,
                    edit,
                },
                control,
                cx,
            );
        });
    }
}

/// Download, remove or keep cloud items, on a card (MAC-C3).
pub(crate) fn enqueue_cloud(action: CloudAction, paths: Vec<PathBuf>, cx: &mut App) {
    let Some(folder) = paths.first().and_then(|path| path.parent()) else {
        return;
    };
    let folder = folder.to_owned();
    if let Some(ui) = view(cx) {
        ui.update(cx, |ui, cx| {
            let control = JobControl::default();
            let id = ui.insert(Card {
                operation: CardOperation::Cloud(action),
                destination: folder,
                sources: paths.clone(),
                journal: None,
                cleanup: After::default(),
                merged: 0,
                dialog: false,
                state: running(control.clone()),
            });
            ui.spawn(id, Work::Cloud { action, paths }, control, cx);
        });
    }
}

/// Make a disk image from a folder (MAC-D7), as a job with its own card.
#[cfg(target_os = "macos")]
pub(crate) fn enqueue_disk_image(request: xx_sys::images::Create, cx: &mut App) {
    if let Some(ui) = view(cx) {
        ui.update(cx, |ui, cx| {
            let control = JobControl::default();
            let id = ui.insert(Card {
                operation: CardOperation::DiskImage,
                destination: request.output.clone(),
                sources: vec![request.folder.clone()],
                journal: None,
                cleanup: After::default(),
                merged: 0,
                dialog: false,
                state: running(control.clone()),
            });
            ui.spawn(id, Work::DiskImage(Box::new(request)), control, cx);
        });
    }
}

/// An image to write to a drive (IMG-I3), as the user confirmed it.
pub(crate) struct FlashRequest {
    pub job: xx_sys::imager::Job,
    /// The drive's name, for the card.
    pub name: String,
    /// Its whole-disk device: what the card counts as the job's destination, so a second write
    /// or a format of the same drive can be refused.
    pub device: PathBuf,
    /// The same as the system's disk service names it, for ejecting.
    pub object: String,
    /// Eject the drive once it is written.
    pub eject: bool,
    /// Progress and the result, for the Flash view.
    pub events: async_channel::Sender<crate::imager::Event>,
}

/// Write an image to a drive, as a job with its own card. Its id and control, for the view.
pub(crate) fn enqueue_flash(request: FlashRequest, cx: &mut App) -> Option<(usize, JobControl)> {
    let ui = view(cx)?;
    Some(ui.update(cx, |ui, cx| {
        let control = JobControl::default();
        let id = ui.insert(Card {
            operation: CardOperation::Flash,
            destination: request.device.clone(),
            sources: vec![request.job.image.path.clone()],
            journal: None,
            cleanup: After::default(),
            merged: 0,
            dialog: false,
            state: running(control.clone()),
        });
        ui.spawn(id, Work::Flash(Box::new(request)), control.clone(), cx);
        (id, control)
    }))
}

/// Save a drive as an image, as a job with its own card (IMG-I5). The drive counts as its
/// source, so nothing is written to it or erased meanwhile.
pub(crate) fn enqueue_save_drive(request: crate::imager::save::SaveRequest, cx: &mut App) {
    if let Some(ui) = view(cx) {
        ui.update(cx, |ui, cx| {
            let control = JobControl::default();
            let id = ui.insert(Card {
                operation: CardOperation::SaveDrive,
                destination: request.output.clone(),
                sources: vec![request.drive.block.device.clone()],
                journal: None,
                cleanup: After::default(),
                merged: 0,
                dialog: false,
                state: running(control.clone()),
            });
            ui.spawn(id, Work::SaveDrive(Box::new(request)), control, cx);
        });
    }
}

/// What the New file menu makes a file from.
#[derive(Clone)]
pub(crate) enum Template {
    #[cfg_attr(
        windows,
        expect(dead_code, reason = "Windows' own list has the folder's too")
    )]
    File(PathBuf),
    #[cfg(windows)]
    Windows(Box<xx_ops::windows::templates::NewTemplate>),
}

impl Template {
    pub fn label(&self) -> String {
        match self {
            Self::File(_) => self.name().to_string_lossy().into_owned(),
            #[cfg(windows)]
            Self::Windows(template) => template.label().to_owned(),
        }
    }

    /// The name to start with.
    pub fn name(&self) -> OsString {
        match self {
            Self::File(file) => file.file_name().unwrap_or(file.as_os_str()).to_owned(),
            #[cfg(windows)]
            Self::Windows(template) => template.suggested_name().to_owned(),
        }
    }

    pub fn make(
        &self,
        history: &xx_ops::UndoHistory,
        folder: &Path,
        name: &OsStr,
    ) -> anyhow::Result<PathBuf> {
        match self {
            Self::File(file) => history.make_file(folder, name, Some(file)),
            #[cfg(windows)]
            Self::Windows(template) => history.make_from_template(folder, name, template),
        }
    }
}

pub(crate) fn templates(cx: &App) -> Vec<Template> {
    view(cx).map_or_else(Vec::new, |ui| ui.read(cx).templates.clone())
}

/// Those that Explorer would make itself, through a program, are left out.
#[cfg(windows)]
fn load_templates() -> Vec<Template> {
    (xx_ops::windows::templates::discover_templates().entries)
        .into_iter()
        .filter(|template| !template.requires_explorer())
        .map(|template| Template::Windows(Box::new(template)))
        .collect()
}

#[cfg(not(windows))]
fn load_templates() -> Vec<Template> {
    let home = xx_desktop::xdg::home();
    let configured =
        std::fs::read_to_string(xx_desktop::xdg::config_home().join("user-dirs.dirs")).ok();
    let directory = configured
        .as_deref()
        .and_then(|contents| {
            let value = contents
                .lines()
                .find_map(|line| line.strip_prefix("XDG_TEMPLATES_DIR="))?;
            let value = value.trim_matches('"');
            if value == "$HOME" {
                return Some(home.clone());
            }
            if let Some(relative) = value.strip_prefix("$HOME/") {
                return Some(home.join(relative));
            }
            let path = PathBuf::from(value);
            path.is_absolute().then_some(path)
        })
        .unwrap_or_else(|| home.join("Templates"));
    if directory == home {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut templates: Vec<_> = entries
        .flatten()
        .filter(|entry| {
            entry.file_type().is_ok_and(|ty| ty.is_file())
                && !entry.file_name().as_encoded_bytes().starts_with(b".")
        })
        .map(|entry| entry.path())
        .collect();
    templates.sort();
    templates.into_iter().map(Template::File).collect()
}

struct Card {
    operation: CardOperation,
    destination: PathBuf,
    /// What the job reads from, where known, so Disconnect can find jobs on a share (N8).
    sources: Vec<PathBuf>,
    journal: Option<PathBuf>,
    state: State,
    /// What it does once it has finished.
    cleanup: After,
    /// Folder conflicts resolved by merging; the job counts them as skipped.
    merged: usize,
    /// The Extract dialog shows this job: when it stops without output (cancelled there, or
    /// for a password), the dialog says so and the card goes.
    dialog: bool,
}

impl Card {
    fn touches(&self, root: &Path) -> bool {
        self.destination.starts_with(root) || self.sources.iter().any(|s| s.starts_with(root))
    }
}

#[derive(Clone, Copy)]
pub(crate) enum CardOperation {
    Transfer(Transfer),
    Archive(&'static str),
    Convert,
    Cloud(CloudAction),
    /// Recursive permission or ownership change (journaled, per-item retry).
    Attributes,
    /// A disk image made from a folder (MAC-D7).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    DiskImage,
    /// An image written to a drive (IMG-I3).
    Flash,
    /// A drive saved as an image (IMG-I5).
    SaveDrive,
    /// A refused operation tried again as administrator (PLAN-ADMIN).
    Admin,
    /// Items moved to the Trash, or deleted for good (DU-JOBS).
    Remove {
        trash: bool,
    },
    /// A rename (a same-folder move job). A clean finish removes its card at once, as Dolphin
    /// shows nothing for one; conflicts and errors keep it.
    Rename,
}

enum State {
    ConversionQueued,
    Running {
        control: JobControl,
        paused: bool,
        status: String,
        /// Boxed: with its speed history (V22) it is most of the card.
        progress: Box<TransferProgress>,
        /// Plasma's tray entry for the job (B5); set once the worker thread is up.
        #[cfg(unix)]
        tracker: Option<Tracker>,
        /// Published outputs from a successful conversion, in source selection order.
        converted: Vec<PathBuf>,
    },
    Recoverable {
        status: String,
        errors: Vec<JobError>,
    },
    Complete(String),
}

#[derive(Default)]
struct TransferProgress {
    resolved: usize,
    items: usize,
    convert_fraction: Option<f32>,
    planned_bytes: u64,
    finished_bytes: u64,
    current_bytes: u64,
    samples: VecDeque<(Instant, u64)>,
    /// Bytes per second over the last few seconds, once there is enough to measure.
    speed: Option<u64>,
    /// The speed over the job's whole life, for the details' graph (V22).
    history: speed::History,
    /// The file being worked on, where the job says: from the copied item's name down.
    current: Option<String>,
    /// Every file and folder inside the items, as the job's plan counted them, and how many
    /// the copy has reached. Zero when the job never said (a job picked up again).
    planned_entries: u64,
    entered: u64,
}

impl TransferProgress {
    fn copying(&mut self, bytes: u64, now: Instant) -> String {
        self.current_bytes = bytes;
        let done = self.finished_bytes.saturating_add(bytes);
        self.planned_bytes = self.planned_bytes.max(done);
        self.history.record(now, done);
        if self
            .samples
            .back()
            .is_some_and(|&(_, previous)| previous > done)
        {
            self.samples.clear();
        }
        self.samples.push_back((now, done));
        let cutoff = now.checked_sub(Duration::from_secs(3)).unwrap_or(now);
        while self.samples.get(1).is_some_and(|&(time, _)| time <= cutoff) {
            self.samples.pop_front();
        }
        let (first_time, first_bytes) = self.samples[0];
        let elapsed = now.duration_since(first_time);
        if elapsed < Duration::from_millis(300) || done <= first_bytes {
            self.speed = None;
            return format!(
                "{} / {}",
                format_size(done),
                format_size(self.planned_bytes)
            );
        }
        let speed = (done - first_bytes) as f64 / elapsed.as_secs_f64();
        self.speed = Some(speed as u64);
        let remaining = self.planned_bytes.saturating_sub(done);
        let eta = short_duration(Duration::from_secs((remaining as f64 / speed).ceil() as u64));
        format!(
            "{} / {} · {}/s · {eta} remaining",
            format_size(done),
            format_size(self.planned_bytes),
            format_size(speed as u64),
        )
    }

    fn finished(&mut self, bytes: u64, resolved: usize) {
        self.finished_bytes = self
            .finished_bytes
            .saturating_add(bytes.max(self.current_bytes));
        self.current_bytes = 0;
        self.resolved = resolved;
    }

    /// What is left, for a card's details (V22): "1,204 items and 3.2 GB left", with whichever
    /// of the two the job counts.
    fn left(&self) -> Option<String> {
        // What is inside the items where the plan counted it, else the items themselves.
        let items = if self.planned_entries > 0 {
            Some(self.planned_entries.saturating_sub(self.entered) as usize)
        } else {
            (self.items > 0).then(|| self.items.saturating_sub(self.resolved))
        };
        let bytes = self.bytes().map(|(done, planned)| planned - done);
        let count = |n: usize| match n {
            1 => "1 item".to_owned(),
            n => format!("{} items", xx_core::entry::format_count(n as u64)),
        };
        match (items, bytes) {
            (Some(items), Some(bytes)) => {
                Some(format!("{} and {} left", count(items), format_size(bytes)))
            }
            (Some(items), None) => Some(format!("{} left", count(items))),
            (None, Some(bytes)) => Some(format!("{} left", format_size(bytes))),
            (None, None) => None,
        }
    }

    fn bytes(&self) -> Option<(u64, u64)> {
        (self.planned_bytes > 0).then(|| {
            let done = self.finished_bytes.saturating_add(self.current_bytes);
            (done.min(self.planned_bytes), self.planned_bytes)
        })
    }

    fn fraction(&self) -> Option<f32> {
        if self.convert_fraction.is_some() {
            self.convert_fraction
        } else if self.planned_bytes > 0 {
            let done = self.finished_bytes.saturating_add(self.current_bytes);
            Some((done as f32 / self.planned_bytes as f32).min(1.0))
        } else if self.items > 0 {
            Some(self.resolved as f32 / self.items as f32)
        } else {
            None
        }
    }
}

enum Work {
    Convert {
        request: xx_convert::ConversionRequest,
        claim: Option<(conversion_queue::Store, xx_convert::QueueId)>,
    },
    New {
        paths: Vec<PathBuf>,
        destination: PathBuf,
        operation: Transfer,
        duplicate: bool,
        cleanup: After,
    },
    Rename {
        directory: PathBuf,
        mappings: Vec<(PathBuf, OsString)>,
    },
    Existing {
        journal: PathBuf,
        resolution: Resolution,
        cleanup: After,
    },
    Archive {
        action: ArchiveAction,
        output: PathBuf,
        into: Option<Into>,
        /// Password and zip charset (in memory only).
        options: archive::ReadOptions,
        /// Move the source archive to the Trash once the output is published.
        trash_after: bool,
        /// Every event, unthrottled, for the Extract dialog's console.
        events: Option<async_channel::Sender<archive::Progress>>,
        log: Option<PathBuf>,
    },
    ExistingArchive {
        journal: PathBuf,
        discard: bool,
    },
    Cloud {
        action: CloudAction,
        paths: Vec<PathBuf>,
    },
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    DiskImage(Box<xx_sys::images::Create>),
    Flash(Box<FlashRequest>),
    SaveDrive(Box<crate::imager::save::SaveRequest>),
    /// And where to say that all of it was done.
    Admin(Box<admin::Again>, async_channel::Sender<bool>),
    /// And where to send what it did.
    Remove(Box<RemoveRequest>, async_channel::Sender<xx_ops::Removed>),
    Attributes {
        root: PathBuf,
        expected: xx_ops::EntryAttributes,
        edit: xx_ops::AttributeChange,
    },
    ExistingAttributes {
        journal: PathBuf,
        resolution: Resolution,
    },
    /// A copy onto or off an xs mount, or the SFTP mount of a server with xs, as an xs transfer.
    Xs(xx_sys::network::xs::copy::Plan),
    /// A transfer that can't run, and why: the card says so.
    Refused(String),
}

enum Resolution {
    Retry,
    Duplicate,
    Conflicts(Vec<ConflictChoice>),
    Discard,
}

#[derive(Clone)]
enum ConflictChoice {
    KeepBoth(usize),
    Skip(usize),
    Overwrite(OverwritePermit),
    Merge(usize),
    /// Put the package that is there in the Trash, then go on: half of one app inside another
    /// would be neither (MAC-S8).
    ReplacePackage(PathBuf),
    /// Go ahead with a locked item.
    Unlock(UnlockPermit),
}

enum Message {
    Opened(PathBuf),
    /// A folder's contents to put into another, and what the job they come from does after.
    Merge(MergeRequest, After),
    Progress(JobProgress),
    /// Where a transfer's walk is (V22), as running totals: the worker counts every entry,
    /// while only some of its progress events are passed on.
    Walked {
        /// Entries the plan counted, and how many the copy has reached.
        planned: u64,
        entered: u64,
        /// The file reached last, from the copied item's name down.
        current: Option<String>,
    },
    /// Downloading before the job itself. None: everything is here.
    Cloud(Option<xx_sys::downloads::Progress>),
    ArchiveProgress(archive::Progress),
    ConvertProgress(xx_convert::Progress),
    /// How far a disk image is, in percent (MAC-D7).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    ImageProgress(f32),
    /// The card's text, and how far the job is where that is known: writing a drive, removing
    /// items. The last text stays on the finished card.
    Status(String, Option<f32>),
    XsProgress(xx_sys::network::xs::copy::Progress),
    Converted(Vec<PathBuf>),
    Finished(anyhow::Result<Option<JobOutcome>>),
}

pub(crate) struct Operations {
    dir: PathBuf,
    jobs: BTreeMap<usize, Card>,
    next_id: usize,
    /// The newest cleanly finished transfer, whose card offers Undo (B17).
    undoable: Option<usize>,
    templates: Vec<Template>,
    conflict: Option<ConflictPrompt>,
    conversions: conversion_queue::Scheduler,
    /// The Mac's Dock, sleep and Finder progress for running jobs (MAC-H3, H4).
    system: system::System,
    /// The cards showing their details (V22), and whether a new job's card starts that way:
    /// as the user last left one, until xxplorer quits.
    expanded: BTreeSet<usize>,
    expand_new: bool,
    /// EXT-JOBS: what clicking a card does to show its job's dialog again; it holds the dialog,
    /// so the dialog's console keeps up while it is closed. Dropped with the card.
    reopen: BTreeMap<usize, Reopen>,
    #[cfg(windows)]
    dismissed: dismissed::Dismissed,
}

/// Shows a job's dialog again, in the window the card was clicked in.
pub(crate) type Reopen = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

pub(crate) struct ConflictDialogChanged(pub WindowId);
impl EventEmitter<ConflictDialogChanged> for Operations {}

struct ConflictPrompt {
    window: WindowId,
    dialog: Entity<Dialog>,
    focus: Option<FocusHandle>,
    _dismissed: Subscription,
}

impl Operations {
    /// What the cards say, for tests.
    #[cfg(test)]
    pub(crate) fn cards(&self) -> Vec<String> {
        (self.jobs.values())
            .map(|card| match &card.state {
                State::Running { status, .. } | State::Recoverable { status, .. } => status.clone(),
                State::Complete(status) => status.clone(),
                State::ConversionQueued => String::new(),
            })
            .collect()
    }

    fn insert(&mut self, card: Card) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        self.jobs.insert(id, card);
        if self.expand_new {
            self.expanded.insert(id);
        }
        id
    }

    /// Show or hide a card's details (V22); the next job's card starts the same way.
    fn toggle_details(&mut self, id: usize, cx: &mut Context<Self>) {
        self.expand_new = !self.expanded.remove(&id);
        if self.expand_new {
            self.expanded.insert(id);
        }
        cx.notify();
    }

    fn recover(&mut self, job: PendingJob) -> Option<usize> {
        if self
            .jobs
            .values()
            .any(|card| card.journal.as_ref() == Some(&job.journal))
        {
            return None;
        }
        Some(self.insert(Card {
            operation: CardOperation::Transfer(job.operation),
            destination: job.destination,
            sources: Vec::new(),
            journal: Some(job.journal),
            cleanup: After::default(),
            merged: 0,
            dialog: false,
            state: State::Recoverable {
                status: format!(
                    "Interrupted transfer · {} of {} items finished",
                    job.completed, job.items
                ),
                errors: Vec::new(),
            },
        }))
    }

    fn recover_attributes(&mut self, job: xx_ops::PendingAttributeJob) {
        if self
            .jobs
            .values()
            .any(|card| card.journal.as_ref() == Some(&job.journal))
        {
            return;
        }
        self.insert(Card {
            operation: CardOperation::Attributes,
            destination: job.root,
            sources: Vec::new(),
            journal: Some(job.journal),
            cleanup: After::default(),
            merged: 0,
            dialog: false,
            state: State::Recoverable {
                status: format!(
                    "Interrupted {} change · {} of {} items done",
                    crate::words::on_windows("attribute", "permission"),
                    job.done,
                    job.items
                ),
                errors: Vec::new(),
            },
        });
    }

    fn recover_archive(&mut self, job: PendingArchive) {
        if self
            .jobs
            .values()
            .any(|card| card.journal.as_ref() == Some(&job.journal))
        {
            return;
        }
        self.insert(Card {
            operation: CardOperation::Archive(job.completed),
            destination: job.output,
            sources: Vec::new(),
            journal: Some(job.journal),
            cleanup: After::default(),
            merged: 0,
            dialog: false,
            state: State::Recoverable {
                status: "Interrupted archive job".into(),
                errors: Vec::new(),
            },
        });
    }

    fn start(
        &mut self,
        paths: Vec<PathBuf>,
        destination: PathBuf,
        operation: Transfer,
        duplicate: bool,
        cx: &mut Context<Self>,
    ) {
        self.start_with_cleanup(
            paths,
            destination,
            operation,
            duplicate,
            After::default(),
            cx,
        );
    }

    fn start_with_cleanup(
        &mut self,
        paths: Vec<PathBuf>,
        destination: PathBuf,
        operation: Transfer,
        duplicate: bool,
        cleanup: After,
        cx: &mut Context<Self>,
    ) {
        let control = JobControl::default();
        let id = self.insert(Card {
            operation: CardOperation::Transfer(operation),
            destination: destination.clone(),
            sources: paths.clone(),
            journal: None,
            state: running(control.clone()),
            cleanup: cleanup.clone(),
            merged: 0,
            dialog: false,
        });
        // MAC-E9: onto a read-only drive, or a move off one, is refused before it starts.
        let volumes = crate::volumes::list(cx);
        let read_only = crate::volumes::read_only_drive(&volumes, &destination)
            .map(crate::volumes::read_only_text)
            .or_else(|| {
                let source = (operation == Transfer::Move)
                    .then(|| {
                        (paths.iter()).find_map(|p| crate::volumes::read_only_drive(&volumes, p))
                    })
                    .flatten()?;
                Some(format!(
                    "{} Copy instead of moving.",
                    crate::volumes::read_only_text(source)
                ))
            });
        if let Some(why) = read_only {
            self.spawn(id, Work::Refused(why), control, cx);
            return;
        }
        // Plain copies onto and off xs and SFTP folders run as xs transfers where they can. The
        // job engine does the rest, unless the folder takes no changes.
        use xx_sys::network::xs::copy;
        let work = if operation == Transfer::Copy && !duplicate {
            copy::plan(&paths, &destination).map(|plan| match plan {
                Ok(plan) => Work::Xs(plan),
                Err(why) => Work::Refused(why),
            })
        } else {
            copy::refused(&paths, &destination, operation == Transfer::Move)
                .map(|why| Work::Refused(why.into()))
        };
        if let Some(work) = work {
            self.spawn(id, work, control, cx);
            return;
        }
        self.spawn(
            id,
            Work::New {
                paths,
                destination,
                operation,
                duplicate,
                cleanup,
            },
            control,
            cx,
        );
    }

    /// A merged folder conflict continues as its own job: the incoming folder's contents into
    /// the existing folder, with their own conflicts, progress and undo.
    fn start_merge(&mut self, request: MergeRequest, mut after: After, cx: &mut Context<Self>) {
        if let Some(folder) = request.emptied_source {
            after.emptied.insert(0, folder);
        }
        if request.sources.is_empty() {
            // Nothing inside: only the empty incoming folder is left to remove.
            after.finish(&[], &self.dir);
            return;
        }
        self.start_with_cleanup(
            request.sources,
            request.destination,
            request.operation,
            false,
            after,
            cx,
        );
    }

    fn resume(&mut self, id: usize, resolution: Resolution, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if self.dismissed.hidden.contains(&id) || self.dismissed.saving.contains(&id) {
            return;
        }
        let Some(card) = self.jobs.get_mut(&id) else {
            return;
        };
        let Some(journal) = card.journal.clone() else {
            return;
        };
        if !matches!(card.state, State::Recoverable { .. }) {
            return;
        }
        let control = JobControl::default();
        card.state = running(control.clone());
        let work = match card.operation {
            CardOperation::Convert
            | CardOperation::Cloud(_)
            | CardOperation::DiskImage
            | CardOperation::Remove { .. }
            | CardOperation::SaveDrive
            | CardOperation::Admin
            | CardOperation::Flash => return,
            CardOperation::Attributes => Work::ExistingAttributes {
                journal,
                resolution,
            },
            CardOperation::Archive(_) => Work::ExistingArchive {
                journal,
                discard: matches!(resolution, Resolution::Discard),
            },
            CardOperation::Transfer(_) | CardOperation::Rename => Work::Existing {
                journal,
                resolution,
                cleanup: card.cleanup.clone(),
            },
        };
        self.spawn(id, work, control, cx);
    }

    /// V14: every conflict of a job in one list.
    fn show_compare(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Card {
            state: State::Recoverable { errors, .. },
            ..
        }) = self.jobs.get(&id)
        else {
            return;
        };
        let operations = cx.weak_entity();
        let compare = cx.new(|cx| compare::Compare::new(operations, id, errors, cx));
        let dialog = cx.new(|cx| {
            let mut dialog = Dialog::with_content("Compare conflicts", move || compare.clone());
            dialog.set_open(true, cx);
            dialog
        });
        self.open_question(dialog, window, cx);
    }

    fn show_conflict(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Card {
            state: State::Recoverable { errors, .. },
            ..
        }) = self.jobs.get(&id)
        else {
            return;
        };
        let Some(first) = errors.first().filter(|error| error.conflict) else {
            return;
        };
        let source = first.source.clone();
        let destination = first.destination.clone();
        let details = first.conflict_details;
        let indexes: Vec<_> = errors
            .iter()
            .filter(|error| error.conflict)
            .map(|error| error.index)
            .collect();
        let overwrites: Vec<_> = errors
            .iter()
            .filter_map(|error| error.conflict_details.and_then(|details| details.overwrite))
            .collect();
        let text_muted = palette(cx).text_muted;
        let apply_all = (indexes.len() > 1)
            .then(|| cx.new(|_| Checkbox::new("Apply to all compatible conflicts", false)));
        let entity = cx.weak_entity();
        let apply_all_value = apply_all.clone();
        let choose = move |choices: Vec<ConflictChoice>| {
            let entity = entity.clone();
            let apply_all = apply_all_value.clone();
            move |window: &mut Window, cx: &mut App| {
                let all = apply_all
                    .as_ref()
                    .is_some_and(|checkbox| checkbox.read(cx).is_checked());
                let chosen = if all { &choices[..] } else { &choices[..1] };
                let _ = entity.update(cx, |this, cx| {
                    this.close_conflict(window, cx);
                    this.resume(id, Resolution::Conflicts(chosen.to_vec()), cx);
                });
            }
        };
        let keep_both = choose(
            indexes
                .iter()
                .copied()
                .map(ConflictChoice::KeepBoth)
                .collect(),
        );
        let skip = choose(indexes.iter().copied().map(ConflictChoice::Skip).collect());
        let both_folders = |details: Option<xx_ops::Conflict>| {
            details.is_some_and(|d| d.source.size.is_none() && d.destination.size.is_none())
        };
        // Apps and documents that are folders underneath are replaced whole, or not at all.
        let packages = both_folders(details)
            && crate::shell::is_package(&source)
            && crate::shell::is_package(&destination);
        let in_use = packages && open_now(&destination);
        let replace = (packages && !in_use).then(|| {
            choose(
                errors
                    .iter()
                    .filter(|error| error.conflict && both_folders(error.conflict_details))
                    .filter(|error| {
                        crate::shell::is_package(&error.destination)
                            && !open_now(&error.destination)
                    })
                    .map(|error| ConflictChoice::ReplacePackage(error.destination.clone()))
                    .collect(),
            )
        });
        let merge = (both_folders(details) && !packages).then(|| {
            choose(
                errors
                    .iter()
                    .filter(|error| error.conflict && both_folders(error.conflict_details))
                    .filter(|error| !crate::shell::is_package(&error.destination))
                    .map(|error| ConflictChoice::Merge(error.index))
                    .collect(),
            )
        });
        let overwrite = details.and_then(|details| details.overwrite).map(|_| {
            choose(
                overwrites
                    .into_iter()
                    .map(ConflictChoice::Overwrite)
                    .collect(),
            )
        });
        let close = cx.weak_entity();
        let compares = indexes.len() >= compare::FROM;
        let dialog = cx.new(move |cx| {
            let mut dialog = Dialog::with_content("File conflict", move || {
                let close = close.clone();
                let compare = close.clone();
                let keep_both = keep_both.clone();
                let skip = skip.clone();
                div()
                    .w(px(480.))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(conflict_entry(
                        "Incoming",
                        &source,
                        details.map(|value| value.source),
                        text_muted,
                    ))
                    .child(conflict_entry(
                        "Existing",
                        &destination,
                        details.map(|value| value.destination),
                        text_muted,
                    ))
                    .when(merge.is_some(), |d| {
                        d.child(div().text_color(text_muted).child(
                            "Merge adds the incoming folder's contents to the existing folder. \
                             Items with the same name are asked about separately.",
                        ))
                    })
                    .when(packages, |d| {
                        d.child(div().text_color(text_muted).child(if in_use {
                            "The existing one is open. Quit it to replace it."
                        } else {
                            crate::words::on_windows(
                                "Replace moves the existing one to the Recycle Bin.",
                                "Replace moves the existing one to the Trash.",
                            )
                        }))
                    })
                    .when(overwrite.is_some(), |d| {
                        d.child(
                            div()
                                .text_color(text_muted)
                                .child("Overwriting permanently replaces the existing item."),
                        )
                    })
                    .children(apply_all.iter().cloned())
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .gap(px(8.))
                            .when(compares, |d| {
                                d.child(
                                    Button::new("Compare…")
                                        .id(6)
                                        .size(Size::Small)
                                        .variant(Variant::Outline)
                                        .on_activate(move |window, cx| {
                                            let _ = compare.update(cx, |this, cx| {
                                                this.close_conflict(window, cx);
                                                this.show_compare(id, window, cx);
                                            });
                                        }),
                                )
                            })
                            .child(
                                Button::new("Cancel")
                                    .id(0)
                                    .size(Size::Small)
                                    .variant(Variant::Outline)
                                    .on_activate(move |window, cx| {
                                        let _ = close
                                            .update(cx, |this, cx| this.close_conflict(window, cx));
                                    }),
                            )
                            .child(
                                Button::new("Skip")
                                    .id(1)
                                    .size(Size::Small)
                                    .variant(Variant::Outline)
                                    .on_activate(skip),
                            )
                            .child(
                                Button::new("Keep both")
                                    .id(2)
                                    .size(Size::Small)
                                    .variant(Variant::Outline)
                                    .on_activate(keep_both),
                            )
                            .when_some(replace.clone(), |d, replace| {
                                d.child(
                                    Button::new("Replace")
                                        .id(5)
                                        .size(Size::Small)
                                        .variant(Variant::Default)
                                        .on_activate(replace),
                                )
                            })
                            .when_some(merge.clone(), |d, merge| {
                                d.child(
                                    Button::new("Merge")
                                        .id(4)
                                        .size(Size::Small)
                                        .variant(Variant::Default)
                                        .on_activate(merge),
                                )
                            })
                            .when_some(overwrite.clone(), |d, overwrite| {
                                d.child(
                                    Button::new("Overwrite")
                                        .id(3)
                                        .size(Size::Small)
                                        .variant(Variant::Destructive)
                                        .on_activate(overwrite),
                                )
                            }),
                    )
            });
            dialog.set_open(true, cx);
            dialog
        });
        self.open_question(dialog, window, cx);
    }

    /// A job stopped at a locked item: ask at once in the window being used, as Finder does.
    /// Otherwise the job's card has a button that asks.
    fn ask_about_lock(&self, id: usize, cx: &mut Context<Self>) {
        let locked = matches!(
            self.jobs.get(&id).map(|card| &card.state),
            Some(State::Recoverable { errors, .. })
                if errors.first().is_some_and(|error| error.unlock.is_some())
        );
        let Some(window) = cx.active_window().filter(|window| {
            window.downcast::<crate::workspace::Workspace>().is_some() && self.conflict.is_none()
        }) else {
            return;
        };
        if locked {
            let this = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.show_locked(id, window, cx));
                });
            });
        }
    }

    fn show_locked(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Card {
            operation,
            state: State::Recoverable { errors, .. },
            ..
        }) = self.jobs.get(&id)
        else {
            return;
        };
        let Some((first, permit)) = errors
            .first()
            .and_then(|error| error.unlock.map(|permit| (error, permit)))
        else {
            return;
        };
        let question = lock_question(*operation, first, permit);
        // The first one is what the text is about. "All" covers only those like it: agreeing
        // to move locked items isn't agreeing to replace others.
        let alike: Vec<_> = errors
            .iter()
            .filter_map(|error| error.unlock.map(|permit| (error.index, permit)))
            .filter(|(_, other)| other.replaced() == permit.replaced())
            .collect();
        let text_muted = palette(cx).text_muted;
        let apply_all = (alike.len() > 1).then(|| {
            let label = format!("Apply to all {} locked items like this", alike.len());
            cx.new(|_| Checkbox::new(label, false))
        });
        let entity = cx.weak_entity();
        let apply_all_value = apply_all.clone();
        let choose = move |choices: Vec<ConflictChoice>| {
            let entity = entity.clone();
            let apply_all = apply_all_value.clone();
            move |window: &mut Window, cx: &mut App| {
                let all = apply_all
                    .as_ref()
                    .is_some_and(|checkbox| checkbox.read(cx).is_checked());
                let chosen = if all { &choices[..] } else { &choices[..1] };
                let _ = entity.update(cx, |this, cx| {
                    this.close_conflict(window, cx);
                    this.resume(id, Resolution::Conflicts(chosen.to_vec()), cx);
                });
            }
        };
        let skip = choose(
            alike
                .iter()
                .map(|(index, _)| ConflictChoice::Skip(*index))
                .collect(),
        );
        let unlock = choose(
            alike
                .iter()
                .map(|(_, permit)| ConflictChoice::Unlock(*permit))
                .collect(),
        );
        let close = cx.weak_entity();
        let replaces = permit.replaced();
        let dialog = cx.new(move |cx| {
            let mut dialog = Dialog::with_content("Locked item", move || {
                let close = close.clone();
                div()
                    .w(px(440.))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(div().whitespace_normal().child(crate::widgets::read_aloud(
                        "question",
                        question.text.clone(),
                    )))
                    .child(
                        div()
                            .whitespace_normal()
                            .text_color(text_muted)
                            .child(question.after),
                    )
                    .children(apply_all.iter().cloned())
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("Cancel")
                                    .id(0)
                                    .size(Size::Small)
                                    .variant(Variant::Outline)
                                    .on_activate(move |window, cx| {
                                        let _ = close
                                            .update(cx, |this, cx| this.close_conflict(window, cx));
                                    }),
                            )
                            .child(
                                Button::new("Skip")
                                    .id(1)
                                    .size(Size::Small)
                                    .variant(Variant::Outline)
                                    .on_activate(skip.clone()),
                            )
                            .child(
                                Button::new(question.action)
                                    .id(2)
                                    .size(Size::Small)
                                    .variant(if replaces {
                                        Variant::Destructive
                                    } else {
                                        Variant::Default
                                    })
                                    .on_activate(unlock.clone()),
                            ),
                    )
            });
            dialog.set_open(true, cx);
            dialog
        });
        self.open_question(dialog, window, cx);
    }

    fn open_question(
        &mut self,
        dialog: Entity<Dialog>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dismissed = cx.subscribe_in(
            &dialog,
            window,
            |this, _, event: &OpenChanged, window, cx| {
                if !event.0 {
                    this.close_conflict(window, cx);
                }
            },
        );
        let window_id = window.window_handle().window_id();
        let previous = self.conflict.replace(ConflictPrompt {
            window: window_id,
            dialog,
            focus: window.focused(cx),
            _dismissed: dismissed,
        });
        if let Some(previous) = previous.filter(|previous| previous.window != window_id) {
            cx.emit(ConflictDialogChanged(previous.window));
        }
        cx.emit(ConflictDialogChanged(window_id));
    }

    fn close_conflict(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prompt) = self.conflict.take() {
            if let Some(focus) = prompt.focus {
                window.focus(&focus, cx);
            }
            cx.emit(ConflictDialogChanged(prompt.window));
        }
    }

    fn spawn(&mut self, id: usize, work: Work, control: JobControl, cx: &mut Context<Self>) {
        let root = self.dir.clone();
        let companions = crate::settings::general(cx).companion_files;
        let (tx, rx) = async_channel::unbounded();
        // GPUI's test scheduler refuses other threads: the job runs here.
        if cfg!(test) {
            let result = run(work, &root, companions, &control, &tx);
            self.message(id, Message::Finished(result), cx);
            return;
        }
        let thread = std::thread::Builder::new()
            .name("xxplorer-operation".into())
            .spawn(move || {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    run(work, &root, companions, &control, &tx)
                }))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("File operation stopped unexpectedly")));
                let _ = tx.try_send(Message::Finished(result));
            });
        if let Err(err) = thread {
            self.message(id, Message::Finished(Err(err.into())), cx);
            return;
        }
        #[cfg(unix)]
        {
            let (requests, tray) = async_channel::unbounded();
            if let Some(Card {
                state: State::Running { tracker, .. },
                ..
            }) = self.jobs.get_mut(&id)
            {
                *tracker = Some(Tracker::spawn(
                    xx_sys::session_bus,
                    jobview::DELAY,
                    requests,
                ));
            }
            // Closes when the tracker thread ends with the job.
            cx.spawn(async move |this, cx| {
                while let Ok(request) = tray.recv().await {
                    if this
                        .update(cx, |this, cx| this.tray_request(id, request, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.spawn(async move |this, cx| {
            while let Ok(message) = rx.recv().await {
                if this
                    .update(cx, |this, cx| this.message(id, message, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn message(&mut self, id: usize, message: Message, cx: &mut Context<Self>) {
        // A transfer that finished cleanly: its card offers Undo and goes away by itself.
        let mut finished_cleanly = false;
        let mut leaves = false;
        let mut goes = false;
        let mut trashed = false;
        #[cfg(any(target_os = "macos", windows))]
        let mut system_notice = None;
        let Some(card) = self.jobs.get_mut(&id) else {
            return;
        };
        let conversion_done = matches!(card.operation, CardOperation::Convert)
            && matches!(message, Message::Finished(_));
        // A copy onto an xs folder wrote on the far side: panes showing it list it again.
        let remote_folder = (matches!(card.operation, CardOperation::Transfer(_))
            && matches!(message, Message::Finished(_))
            && xx_sys::network::xs::remote_of(&card.destination).is_some())
        .then(|| card.destination.clone());
        match message {
            Message::Opened(path) => card.journal = Some(path),
            Message::Converted(outputs) => {
                if let State::Running { converted, .. } = &mut card.state {
                    *converted = outputs;
                }
            }
            Message::Merge(request, after) => {
                card.merged += 1;
                self.start_merge(request, after, cx);
                return;
            }
            Message::Progress(progress) => {
                let State::Running {
                    status,
                    progress: meter,
                    ..
                } = &mut card.state
                else {
                    return;
                };
                *status = match progress {
                    JobProgress::Queued => "Waiting for filesystem".into(),
                    JobProgress::WaitingForApps => "Waiting for another app to let go".into(),
                    JobProgress::Planning { entries, bytes } => {
                        format!("Preparing · {entries} entries · {}", format_size(bytes))
                    }
                    JobProgress::Started {
                        items,
                        bytes,
                        resolved,
                    } => {
                        meter.items = items;
                        meter.planned_bytes = bytes;
                        meter.resolved = resolved;
                        "Starting transfer".into()
                    }
                    // The worker counts these and sends `Walked`.
                    JobProgress::Entering { .. } => return,
                    JobProgress::Copying { index, bytes } => {
                        let label = format!("Transferring item {} of {}", index + 1, meter.items);
                        if meter.planned_bytes > 0 {
                            format!("{label} · {}", meter.copying(bytes, Instant::now()))
                        } else {
                            label
                        }
                    }
                    JobProgress::Ready { .. } => "Publishing staged copy".into(),
                    JobProgress::Published { .. } => "Copy published".into(),
                    JobProgress::SourceQuarantined { .. } => "Verifying move".into(),
                    JobProgress::SourcePurgeStarted { .. } => "Finishing move".into(),
                    JobProgress::FinishedItem {
                        bytes, resolved, ..
                    } => {
                        meter.finished(bytes, resolved);
                        format!("{} of {} items finished", meter.resolved, meter.items)
                    }
                };
            }
            Message::Walked {
                planned,
                entered,
                current,
            } => {
                let State::Running { progress, .. } = &mut card.state else {
                    return;
                };
                progress.planned_entries = planned;
                progress.entered = entered;
                if current.is_some() {
                    progress.current = current;
                }
            }
            Message::Cloud(progress) => {
                let State::Running {
                    status,
                    progress: meter,
                    ..
                } = &mut card.state
                else {
                    return;
                };
                *status = match &progress {
                    Some(progress) => cloud_fetch::text(progress, meter),
                    None => {
                        **meter = TransferProgress::default();
                        "Everything is downloaded".into()
                    }
                };
            }
            Message::ArchiveProgress(event) => {
                let State::Running {
                    status, progress, ..
                } = &mut card.state
                else {
                    return;
                };
                *status = match event {
                    archive::Progress::Waiting => "Waiting for filesystem".into(),
                    archive::Progress::Opened {
                        format, filters, ..
                    } => {
                        let mut f = format;
                        for filter in filters {
                            f.push_str(" + ");
                            f.push_str(&filter);
                        }
                        format!("Reading {f}")
                    }
                    archive::Progress::Reading {
                        packed,
                        packed_total,
                        unpacked,
                    } => {
                        progress.planned_bytes = packed_total;
                        format!(
                            "Extracting · {} written · {}",
                            format_size(unpacked),
                            progress.copying(packed, Instant::now())
                        )
                    }
                    // Per-member lines are for the Extract dialog's console and the details.
                    archive::Progress::Member { path, .. } => {
                        let name = path.to_string_lossy().replace(['\n', '\r'], " ");
                        progress.current = Some(name);
                        return;
                    }
                    // Notes are for the Extract dialog's console.
                    archive::Progress::Note(_) | archive::Progress::NeedsPassword { .. } => return,
                    archive::Progress::Published { name } => {
                        format!("Published as {}", name.to_string_lossy())
                    }
                    archive::Progress::Planning { items, bytes } => {
                        format!(
                            "Preparing archive job · {items} entries · {}",
                            format_size(bytes)
                        )
                    }
                    archive::Progress::Transferring { done, total } => {
                        progress.planned_bytes = total;
                        format!(
                            "Processing archive · {}",
                            progress.copying(done, Instant::now())
                        )
                    }
                    archive::Progress::Publishing => "Publishing archive output".into(),
                };
            }
            Message::XsProgress(now) => {
                let State::Running {
                    status, progress, ..
                } = &mut card.state
                else {
                    return;
                };
                progress.items = now.files_total as usize;
                progress.resolved = now.files as usize;
                progress.planned_bytes = now.bytes_total;
                *status = if now.scanning && now.bytes_total == 0 {
                    "Finding what to copy".into()
                } else if now.bytes_total > 0 {
                    format!(
                        "Transferring {} of {} files · {}",
                        now.files,
                        now.files_total,
                        progress.copying(now.bytes, Instant::now())
                    )
                } else {
                    format!("Transferring {} of {} files", now.files, now.files_total)
                };
            }
            Message::ImageProgress(percent) => {
                let State::Running {
                    status, progress, ..
                } = &mut card.state
                else {
                    return;
                };
                progress.convert_fraction = Some(percent / 100.);
                *status = format!("Making disk image · {percent:.0}%");
            }
            Message::Status(text, fraction) => {
                let State::Running {
                    status, progress, ..
                } = &mut card.state
                else {
                    return;
                };
                progress.convert_fraction = fraction;
                *status = text;
            }
            Message::ConvertProgress(event) => {
                let State::Running {
                    status, progress, ..
                } = &mut card.state
                else {
                    return;
                };
                *status = match event {
                    xx_convert::Progress::Waiting => "Waiting for conversion slot".into(),
                    xx_convert::Progress::Started { total } => {
                        progress.items = total;
                        "Preparing conversion".into()
                    }
                    xx_convert::Progress::Encoding {
                        source,
                        done,
                        total,
                        elapsed_ms,
                        duration_ms,
                        fps,
                        eta,
                        pass,
                    } => {
                        progress.convert_fraction = duration_ms
                            .filter(|&n| n > 0)
                            .map(|duration| (elapsed_ms as f32 / duration as f32).min(0.99));
                        let mut status = format!(
                            "Converting {} · {} of {total}",
                            source.file_name().unwrap_or_default().to_string_lossy(),
                            done + 1
                        );
                        if let Some(pass) = pass.number() {
                            status.push_str(if pass == 1 {
                                " · Analyzing pass 1 of 2"
                            } else {
                                " · Encoding pass 2 of 2"
                            });
                        }
                        if let Some(fps) = fps {
                            status.push_str(&format!(" · {fps:.1} fps"));
                        }
                        conversion_eta(&mut status, eta);
                        status
                    }
                    xx_convert::Progress::Images {
                        source,
                        active,
                        done,
                        total,
                        images_per_second,
                        eta,
                    } => {
                        progress.resolved = done;
                        let mut status = format!("{done} of {total} processed");
                        if let Some(source) = source {
                            status.push_str(&format!(
                                " · Converting {}",
                                source.file_name().unwrap_or_default().to_string_lossy()
                            ));
                        }
                        if active > 1 {
                            status.push_str(&format!(" +{}", active - 1));
                        }
                        if let Some(rate) = images_per_second {
                            status.push_str(&format!(" · {rate:.1} images/s"));
                        }
                        conversion_eta(&mut status, eta);
                        status
                    }
                    xx_convert::Progress::Resolved { done, total } => {
                        progress.convert_fraction = None;
                        progress.resolved = done;
                        format!("{done} of {total} processed")
                    }
                };
            }
            Message::Finished(result) => {
                let last = match &card.state {
                    State::Running { status, .. } => status.clone(),
                    _ => String::new(),
                };
                #[cfg(unix)]
                let tracker = match &mut card.state {
                    State::Running { tracker, .. } => tracker.take(),
                    _ => None,
                };
                let (cancelled, outputs) = match &mut card.state {
                    State::Running {
                        control, converted, ..
                    } => (control.is_cancelled(), std::mem::take(converted)),
                    _ => (false, Vec::new()),
                };
                let failed = match &result {
                    Ok(Some(report)) => !report.errors.is_empty(),
                    Ok(None) => false,
                    Err(_) => true,
                };
                finished_cleanly = matches!(
                    card.operation,
                    CardOperation::Transfer(_) | CardOperation::Convert
                ) && card.journal.is_some()
                    && !cancelled
                    && matches!(&result, Ok(Some(r)) if r.errors.is_empty() && r.completed > 0);
                // A cloud command leaves nothing to undo, only a card that can go.
                leaves = matches!(card.operation, CardOperation::Cloud(_)) && result.is_ok();
                goes = matches!(card.operation, CardOperation::Remove { .. }) && result.is_ok();
                trashed = matches!(card.operation, CardOperation::Remove { trash: true });
                if matches!(card.operation, CardOperation::Rename)
                    && let Ok(Some(report)) = &result
                    && report.errors.is_empty()
                    && report.skipped == 0
                {
                    #[cfg(unix)]
                    if let Some(tracker) = tracker {
                        tracker.report(Report::Finished {
                            outcome: Outcome::Done,
                            notice: None,
                        });
                    }
                    // No card; the pane that asked says so, with Undo (UI-32).
                    let folder = card.destination.clone();
                    self.jobs.remove(&id);
                    self.system.sync(&self.jobs);
                    crate::shell::rename_finished(folder, cx);
                    cx.notify();
                    return;
                }
                if card.dialog && matches!(result, Ok(None)) {
                    #[cfg(unix)]
                    if let Some(tracker) = tracker {
                        tracker.report(Report::Finished {
                            outcome: Outcome::Cancelled,
                            notice: None,
                        });
                    }
                    self.jobs.remove(&id);
                    self.system.sync(&self.jobs);
                    if trashed {
                        crate::shell::trash_changed(cx);
                    }
                    cx.notify();
                    return;
                }
                card.state = match result {
                    Ok(None) => State::Complete("Partial files discarded".into()),
                    Ok(Some(_))
                        if matches!(
                            card.operation,
                            CardOperation::Flash
                                | CardOperation::SaveDrive
                                | CardOperation::Admin
                                | CardOperation::Remove { .. }
                        ) =>
                    {
                        State::Complete(last)
                    }
                    Ok(Some(_)) if matches!(card.operation, CardOperation::DiskImage) => {
                        let name = card.destination.file_name().unwrap_or_default();
                        State::Complete(format!("Made “{}”", name.to_string_lossy()))
                    }
                    Ok(Some(_)) if matches!(card.operation, CardOperation::Archive(_)) => {
                        let CardOperation::Archive(action) = card.operation else {
                            unreachable!()
                        };
                        State::Complete(format!("{action} · {}", card.destination.display()))
                    }
                    Ok(Some(report)) if matches!(card.operation, CardOperation::Cloud(_)) => {
                        let CardOperation::Cloud(action) = card.operation else {
                            unreachable!()
                        };
                        State::Complete(action.done(report.completed))
                    }
                    Ok(Some(report)) if report.errors.is_empty() => {
                        let count = report.completed;
                        let merged = card.merged.min(report.skipped);
                        let skipped = report.skipped - merged;
                        let mut text = if count == 0 && merged > 0 {
                            String::new()
                        } else {
                            format!(
                                "{} {count} {}",
                                match card.operation {
                                    CardOperation::Transfer(transfer) => transfer.completed(),
                                    CardOperation::Attributes => "Changed",
                                    CardOperation::Rename => "Renamed",
                                    CardOperation::Convert => "Converted",
                                    CardOperation::Archive(_)
                                    | CardOperation::Cloud(_)
                                    | CardOperation::DiskImage
                                    | CardOperation::Remove { .. }
                                    | CardOperation::SaveDrive
                                    | CardOperation::Admin
                                    | CardOperation::Flash => unreachable!(),
                                },
                                if count == 1 { "item" } else { "items" },
                            )
                        };
                        if merged > 0 {
                            if !text.is_empty() {
                                text.push_str(" · ");
                            }
                            text.push_str(&format!(
                                "Merging {merged} {}",
                                if merged == 1 { "folder" } else { "folders" }
                            ));
                        }
                        if skipped > 0 {
                            text.push_str(&format!(" · {skipped} skipped"));
                        }
                        // A share without permission bits (GVfs SMB): the data copied.
                        if report.permissions_dropped {
                            text.push_str(" · permissions not kept");
                        }
                        if !report.metadata_dropped.is_empty() {
                            text.push_str(&format!(
                                " · {} not kept",
                                report.metadata_dropped.join(", ")
                            ));
                        }
                        // GVfs shares can't flush: the server has it, maybe only in memory.
                        if report.cached_writes {
                            // On Windows it may be a stick.
                            text.push_str(if cfg!(windows) {
                                " · Windows can't confirm it's on disk"
                            } else {
                                " · the share can't confirm it's on disk"
                            });
                        }
                        State::Complete(text)
                    }
                    Ok(Some(report)) => State::Recoverable {
                        status: format!(
                            "{} finished · {} need attention",
                            report.completed,
                            report.errors.len()
                        ),
                        errors: report.errors,
                    },
                    Err(error) => {
                        let status = format!("{error:#}");
                        if card.journal.is_some() {
                            State::Recoverable {
                                status,
                                errors: Vec::new(),
                            }
                        } else {
                            State::Complete(status)
                        }
                    }
                };
                let outcome = match &card.state {
                    _ if cancelled => Outcome::Cancelled,
                    State::Recoverable { status, .. } => Outcome::Failed(status.clone()),
                    State::Complete(status) if failed => Outcome::Failed(status.clone()),
                    _ => Outcome::Done,
                };
                let is_conversion = matches!(card.operation, CardOperation::Convert);
                if is_conversion && outcome != Outcome::Cancelled {
                    let status = match &card.state {
                        State::Complete(status) => status.as_str(),
                        _ => "Conversion finished",
                    };
                    conversion_notice::finish(&outcome, status, &card.destination, outputs, cx);
                }
                // A Mac and Windows have no Plasma tray: the system's notices say it (MAC-H2, WIN-S10).
                #[cfg(any(target_os = "macos", windows))]
                if !is_conversion && outcome != Outcome::Cancelled && cx.active_window().is_none() {
                    system_notice = Some((
                        finished_notice(card, &outcome),
                        written_items(card),
                        (outcome == Outcome::Done && card.journal.is_some()).then(|| {
                            (
                                card.journal.clone(),
                                card.operation,
                                card.destination.clone(),
                            )
                        }),
                    ));
                }
                #[cfg(unix)]
                if let Some(tracker) = tracker {
                    // Conversion notices have actions, even when Plasma also has a progress view.
                    // Other file operations keep the existing unfocused fallback.
                    let notice = (!is_conversion
                        && cx.active_window().is_none()
                        && outcome != Outcome::Cancelled)
                        .then(|| finished_notice(card, &outcome));
                    tracker.report(Report::Finished { outcome, notice });
                }
            }
        }
        if finished_cleanly {
            self.undoable = Some(id);
        }
        #[cfg(any(target_os = "macos", windows))]
        if let Some((notice, reveal, undo)) = system_notice {
            let undo =
                undo.filter(|_| finished_cleanly)
                    .and_then(|(journal, operation, destination)| {
                        Some(crate::notices::Undo {
                            job: id,
                            journal: journal?,
                            operation,
                            destination,
                        })
                    });
            crate::notices::post(notice, reveal, undo, cx);
        }
        if finished_cleanly || leaves {
            self.dismiss_later(id, cx);
        }
        cx.notify();
        self.report(id);
        self.ask_about_lock(id, cx);
        if goes {
            self.jobs.remove(&id);
        }
        if trashed {
            crate::shell::trash_changed(cx);
        }
        if conversion_done {
            self.conversion_finished(id, cx);
        }
        if let Some(folder) = remote_folder {
            crate::shell::remote_folder_changed(folder, cx);
        }
    }

    /// Remove a finished card after a while, unless it changed meanwhile (B17).
    fn dismiss_later(&self, id: usize, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FINISHED_CARD).await;
            let _ = this.update(cx, |this, cx| {
                if matches!(
                    this.jobs.get(&id).map(|c| &c.state),
                    Some(State::Complete(_))
                ) {
                    this.jobs.remove(&id);
                    if this.undoable == Some(id) {
                        this.undoable = None;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Undo from a notice (MAC-H2): the job's card, or a new one if it was cleared meanwhile.
    #[cfg(any(target_os = "macos", windows))]
    fn undo_noticed(&mut self, undo: crate::notices::Undo, cx: &mut Context<Self>) {
        let id = if self
            .jobs
            .get(&undo.job)
            .is_some_and(|c| c.journal.as_ref() == Some(&undo.journal))
        {
            undo.job
        } else {
            self.insert(Card {
                operation: undo.operation,
                destination: undo.destination,
                sources: Vec::new(),
                journal: Some(undo.journal),
                state: State::Complete(String::new()),
                cleanup: After::default(),
                merged: 0,
                dialog: false,
            })
        };
        self.undo_card(id, cx);
    }

    /// The finished card's Undo: undo that job, only if nothing newer was done since.
    fn undo_card(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(journal) = self.jobs.get(&id).and_then(|c| c.journal.clone()) else {
            return;
        };
        self.undoable = None;
        if let Some(card) = self.jobs.get_mut(&id) {
            card.state = State::Complete("Undoing…".into());
        }
        cx.notify();
        let directory = self.dir.clone();
        let task = cx.background_spawn(async move {
            let history = xx_ops::UndoHistory::new(directory);
            let trash = xx_ops::Trash::system(&xx_desktop::xdg::data_home());
            history.undo_if_latest(&trash, &journal)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let text = crate::shell::undo_notice(&result);
                if let Some(card) = this.jobs.get_mut(&id) {
                    card.state = State::Complete(text);
                }
                crate::shell::trash_changed(cx);
                this.dismiss_later(id, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Send the job's state to its tray entry.
    fn report(&mut self, id: usize) {
        self.system.sync(&self.jobs);
        #[cfg(windows)]
        let _ = id;
        #[cfg(unix)]
        if let Some(card) = self.jobs.get(&id)
            && let State::Running {
                tracker: Some(tracker),
                ..
            } = &card.state
            && let Some(state) = job_state(card)
        {
            tracker.report(Report::Progress(state));
        }
    }

    fn set_paused(&mut self, id: usize, pause: bool, cx: &mut Context<Self>) {
        if let Some(Card {
            state:
                State::Running {
                    control,
                    paused,
                    progress,
                    ..
                },
            ..
        }) = self.jobs.get_mut(&id)
            && *paused != pause
        {
            if pause {
                control.pause();
            } else {
                control.resume();
            }
            progress.samples.clear();
            progress.speed = None;
            *paused = pause;
            self.report(id);
            cx.notify();
        }
    }

    /// Pause, resume or cancel from the job's entry in Plasma's tray.
    #[cfg(unix)]
    fn tray_request(&mut self, id: usize, request: Request, cx: &mut Context<Self>) {
        match request {
            Request::Cancel => {
                if let Some(Card {
                    state: State::Running { control, .. },
                    ..
                }) = self.jobs.get(&id)
                {
                    control.cancel();
                }
            }
            Request::Suspend => self.set_paused(id, true, cx),
            Request::Resume => self.set_paused(id, false, cx),
        }
    }
}

fn short_duration(duration: Duration) -> String {
    let seconds = duration
        .as_secs()
        .saturating_add(u64::from(duration.subsec_nanos() > 0));
    if seconds >= 60 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

fn conversion_eta(status: &mut String, eta: Option<Duration>) {
    if let Some(eta) = eta.filter(|eta| !eta.is_zero()) {
        status.push_str(&format!(" · {} left", short_duration(eta)));
    }
}

/// What the tray shows while a job runs ("Copying", its status, progress and speed).
#[cfg(unix)]
fn job_state(card: &Card) -> Option<JobState> {
    let State::Running {
        paused,
        status,
        progress,
        ..
    } = &card.state
    else {
        return None;
    };
    Some(JobState {
        title: card.operation.running().into(),
        info: if *paused {
            "Paused".into()
        } else {
            status.clone()
        },
        destination: Some(card.destination.clone()),
        percent: progress.fraction().map(|f| (f * 100.).round() as u32),
        bytes: progress.bytes(),
        items: (progress.items > 0).then_some((progress.resolved as u64, progress.items as u64)),
        speed: progress.speed.filter(|_| !paused),
        suspended: *paused,
    })
}

/// The items a finished copy or move wrote, to select in Show; the destination otherwise.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn written_items(card: &Card) -> Vec<PathBuf> {
    match card.operation {
        CardOperation::Transfer(Transfer::Copy | Transfer::Move) if !card.sources.is_empty() => {
            card.sources
                .iter()
                .filter_map(|source| Some(card.destination.join(source.file_name()?)))
                .collect()
        }
        CardOperation::Flash => Vec::new(),
        _ => vec![card.destination.clone()],
    }
}

fn finished_notice(card: &Card, outcome: &Outcome) -> Notice {
    // A drive's device name says nothing; the card's own text names the drive.
    let place = match card.operation {
        CardOperation::Flash => String::new(),
        _ => card.destination.display().to_string(),
    };
    match (outcome, &card.state) {
        (Outcome::Failed(status), _) => Notice::new(
            format!("{} needs attention", card.operation.running()),
            status.clone(),
        )
        .icon("dialog-warning"),
        (_, State::Complete(text)) if !text.is_empty() => Notice::new(text.clone(), place),
        _ => Notice::new("File operation finished", place),
    }
}

impl CardOperation {
    /// The tray's title for a running job.
    fn running(self) -> &'static str {
        match self {
            Self::Transfer(Transfer::Copy) => "Copying",
            Self::Transfer(Transfer::Move) => "Moving",
            Self::Transfer(Transfer::Link) => "Creating links",
            // Archive cards keep the action's completion label.
            Self::Archive("Created archive") => "Creating archive",
            Self::Archive(_) => "Extracting archive",
            Self::Convert => "Converting",
            Self::Cloud(action) => action.running(),
            Self::Attributes => {
                crate::words::on_windows("Changing attributes", "Changing permissions")
            }
            Self::Rename => "Renaming",
            Self::DiskImage => "Making disk image",
            Self::Flash => "Writing to a drive",
            Self::SaveDrive => "Saving a drive",
            Self::Admin => "Working as administrator",
            Self::Remove { trash: true } => {
                crate::words::on_windows("Moving to the Recycle Bin", "Moving to the Trash")
            }
            Self::Remove { trash: false } => "Deleting",
        }
    }
}

fn running(control: JobControl) -> State {
    State::Running {
        control,
        paused: false,
        status: "Preparing…".into(),
        progress: Box::default(),
        #[cfg(unix)]
        tracker: None,
        converted: Vec::new(),
    }
}

struct ArchiveRun<'a> {
    options: &'a archive::ReadOptions,
    /// Whether the contents go straight into the folder, and a single file's name there.
    into: Option<(Into, &'a OsStr)>,
    events: Option<&'a async_channel::Sender<archive::Progress>>,
    log: Option<&'a std::path::Path>,
    /// The archive to move to the Trash after a successful extraction.
    trash_after: Option<PathBuf>,
}

fn run_archive(
    mut job: ArchiveJob,
    discard: bool,
    control: &JobControl,
    tx: &async_channel::Sender<Message>,
    extra: ArchiveRun,
) -> anyhow::Result<Option<JobOutcome>> {
    let _ = tx.try_send(Message::Opened(job.path().to_owned()));
    let completed = if discard {
        job.discard()?
    } else {
        let mut last = None::<Instant>;
        let mut log = crate::extract::LogWriter::open(extra.log);
        let result = job.run_with(extra.options, control, |event| {
            control.check()?;
            log.write(&event);
            if let Some(events) = extra.events {
                let _ = events.send_blocking(event.clone());
            }
            let now = Instant::now();
            if matches!(event, archive::Progress::Publishing)
                || last.is_none_or(|last| now.duration_since(last) >= Duration::from_millis(75))
            {
                let _ = tx.try_send(Message::ArchiveProgress(event));
                last = Some(now);
            }
            Ok(())
        });
        if let Err(e) = result {
            if control.is_cancelled() && extra.events.is_some() {
                // Cancel in the Extract dialog: nothing is kept, and nothing is left to resume
                // (plan-extract §4.1).
                let _ = job.discard();
                let note = archive::Progress::Note("cancelled; nothing was published".into());
                log.write(&note);
                if let Some(events) = extra.events {
                    let _ = events.send_blocking(note);
                }
                return Ok(None);
            }
            if let Some(events) = extra.events
                && let Some(ask) = archive::Progress::for_password(&e)
            {
                // The dialog asks for the password and starts a new job: this one is done.
                let _ = job.discard();
                let note = archive::Progress::Note(format!("error: {e:#}"));
                log.write(&note);
                let _ = events.send_blocking(ask);
                let _ = events.send_blocking(note);
                return Ok(None);
            }
            let note = archive::Progress::Note(format!("error: {e:#}"));
            log.write(&note);
            if let Some(events) = extra.events {
                let _ = events.send_blocking(note);
            }
            return Err(e);
        }
        if let Some((into, name)) = extra.into {
            let (note, placed) = match after::into_place(&mut job, name) {
                Ok(request) => {
                    let place = request.destination.display().to_string();
                    let after = After {
                        extracted: Some(into.existing),
                        ..After::default()
                    };
                    let _ = tx.try_send(Message::Merge(request, after));
                    (format!("putting the contents into {place}"), Ok(()))
                }
                Err(e) => (
                    format!(
                        "error: the contents stay in {}: {e:#}",
                        job.output_path().display()
                    ),
                    Err(e),
                ),
            };
            let note = archive::Progress::Note(note);
            log.write(&note);
            if let Some(events) = extra.events {
                let _ = events.send_blocking(note);
            }
            placed?;
        }
        if let Some(source) = extra.trash_after {
            let trash = xx_ops::Trash::system(&xx_desktop::xdg::data_home());
            let history = xx_ops::UndoHistory::new(job_directory());
            let (_, errors) = history.trash(&trash, &[source]);
            if let Some(events) = extra.events {
                let note = match errors.first() {
                    None => crate::words::bin("Moved the archive to the Trash"),
                    Some(e) => format!(
                        "warning: {}: {e:#}",
                        crate::words::bin("the archive wasn't moved to the Trash")
                    ),
                };
                let _ = events.send_blocking(archive::Progress::Note(note));
            }
        }
        true
    };
    Ok(completed.then(|| JobOutcome {
        completed: 1,
        ..JobOutcome::default()
    }))
}

fn run(
    work: Work,
    root: &std::path::Path,
    companions: bool,
    control: &JobControl,
    tx: &async_channel::Sender<Message>,
) -> anyhow::Result<Option<JobOutcome>> {
    let mut last = None::<Instant>;
    // V22: every entry the plan counts and the copy reaches is counted here, since most
    // events are not passed on; the totals go with the events that are.
    let (mut planned, mut entered, mut current) = (0_u64, 0_u64, None::<PathBuf>);
    let mut report = |event: JobProgress| {
        control.check()?;
        match event {
            JobProgress::Entering { path, file, .. } => {
                entered += 1;
                if file {
                    current = Some(path);
                }
                return Ok(());
            }
            JobProgress::Planning { entries, .. } => planned = entries,
            _ => {}
        }
        let now = Instant::now();
        let force = matches!(
            event,
            JobProgress::Started { .. } | JobProgress::FinishedItem { .. }
        );
        if force || last.is_none_or(|last| now.duration_since(last) >= Duration::from_millis(75)) {
            if planned > 0 || entered > 0 {
                let _ = tx.try_send(Message::Walked {
                    planned,
                    entered,
                    // Shown text only; a line break in a name would break the line.
                    current: current
                        .as_ref()
                        .map(|path| path.to_string_lossy().replace(['\n', '\r'], " ")),
                });
            }
            let _ = tx.try_send(Message::Progress(event));
            last = Some(now);
        }
        Ok(())
    };
    // A queued conversion claims its place in the queue before it waits for anything.
    let online = cloud_fetch::sources(&work);
    if !matches!(work, Work::Convert { .. }) {
        cloud_fetch::first(&online, control, tx)?;
    }
    let work = match work {
        Work::Xs(plan) => match copy_with_xs(&plan, control, tx) {
            Ok(outcome) => return Ok(outcome),
            Err(error) if plan.leave_to_engine() => {
                tracing::info!("{error:#}; copying through the mount");
                Work::New {
                    paths: plan.paths,
                    destination: plan.folder,
                    operation: Transfer::Copy,
                    duplicate: false,
                    cleanup: After::default(),
                }
            }
            Err(error) => return Err(error),
        },
        work => work,
    };
    let (mut job, resolution, cleanup) = match work {
        Work::Cloud { action, paths } => {
            return cloud_fetch::run(action, &paths, control, tx);
        }
        Work::Xs(_) => unreachable!("run above"),
        Work::Refused(why) => anyhow::bail!(why),
        Work::Remove(request, done) => return remove::run(*request, done, root, control, tx),
        Work::Admin(again, done) => return admin::run(&again, &done, control, tx),
        Work::Flash(request) => {
            return crate::imager::run(*request, control, |text, fraction| {
                let _ = tx.try_send(Message::Status(text, fraction));
            })
            .map(|()| {
                Some(JobOutcome {
                    completed: 1,
                    ..JobOutcome::default()
                })
            });
        }
        Work::SaveDrive(request) => {
            return crate::imager::save::run(*request, control, |text, fraction| {
                let _ = tx.try_send(Message::Status(text, fraction));
            })
            .map(|()| {
                Some(JobOutcome {
                    completed: 1,
                    ..JobOutcome::default()
                })
            });
        }
        Work::DiskImage(request) => {
            #[cfg(target_os = "macos")]
            {
                let made = xx_sys::images::create(
                    &request,
                    &mut |percent| {
                        let _ = tx.try_send(Message::ImageProgress(percent));
                    },
                    &|| control.is_cancelled(),
                )?;
                return Ok(made.then(|| JobOutcome {
                    completed: 1,
                    ..JobOutcome::default()
                }));
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = request;
                anyhow::bail!("Disk images are made on a Mac");
            }
        }
        Work::Convert { request, claim } => {
            // Commit the handoff before any encode, destination change or Undo
            // journal. Cancellation during startup also retires the row.
            if let Some((store, id)) = claim {
                store.claim(id)?;
            }
            control.check()?;
            cloud_fetch::first(&online, control, tx)?;
            let xx_convert::ConversionRequest { job, paths } = request;
            let trash_originals =
                matches!(&job, xx_convert::Job::Image(image) if image.trash_originals);
            let needs_undo =
                trash_originals || job.output().existing == xx_convert::Existing::Overwrite;
            let mut undo = needs_undo
                .then(|| {
                    xx_ops::UndoHistory::new(root)
                        .begin_conversion(xx_ops::Trash::system(&xx_desktop::xdg::data_home()))
                })
                .transpose()?;
            let snapshots = if trash_originals {
                paths
                    .iter()
                    .map(|path| {
                        xx_core::shares::refuse_writes(path)?;
                        xx_ops::TrashSnapshot::file(path)
                    })
                    .collect::<anyhow::Result<Vec<_>>>()?
            } else {
                Vec::new()
            };
            let video = matches!(&job, xx_convert::Job::Video(_));
            let mut awake = None;
            let progress = |event| {
                if video
                    && awake.is_none()
                    && matches!(event, xx_convert::Progress::Encoding { .. })
                {
                    awake = Some(conversion_sleep::VideoSleep::watch(control.clone()));
                }
                let _ = tx.try_send(Message::ConvertProgress(event));
            };
            let tools = xx_convert::Tools::cached();
            let result = match &mut undo {
                Some(undo) => {
                    xx_convert::execute_with_undo(tools, &job, &paths, control, undo, progress)
                }
                None => xx_convert::execute(tools, &job, &paths, control, progress),
            };
            drop(awake);
            return match result {
                Ok(result) => {
                    if trash_originals && result.outputs.len() == paths.len() {
                        control.check()?;
                        undo.as_mut()
                            .expect("checked Undo context")
                            .trash_originals(&snapshots)
                            .map_err(|err| err.context("Outputs were saved"))?;
                    }
                    let journal = undo
                        .as_ref()
                        .and_then(xx_ops::ConversionUndo::journal)
                        .map(Path::to_owned);
                    // Closes the journal.
                    drop(undo);
                    if let Some(journal) = journal {
                        let _ = tx.try_send(Message::Opened(journal));
                    }
                    let completed = result.outputs.len();
                    let _ = tx.try_send(Message::Converted(result.outputs));
                    Ok(Some(JobOutcome {
                        completed,
                        skipped: result.skipped,
                        ..JobOutcome::default()
                    }))
                }
                Err(_) if control.is_cancelled() => Err(anyhow::anyhow!(
                    "Conversion cancelled · completed outputs kept"
                )),
                Err(err) => Err(err),
            };
        }
        Work::New {
            paths,
            destination,
            operation,
            duplicate,
            cleanup,
        } => (
            Job::create(root, &paths, &destination, operation, &mut report)?,
            if duplicate {
                Resolution::Duplicate
            } else {
                Resolution::Retry
            },
            cleanup,
        ),
        Work::Rename {
            directory,
            mappings,
        } => (
            Job::rename(root, &directory, &mappings, &mut report)?,
            Resolution::Retry,
            After::default(),
        ),
        Work::Existing {
            journal,
            resolution,
            cleanup,
        } => (Job::open(&journal)?, resolution, cleanup),
        Work::Archive {
            action,
            output,
            into,
            options,
            trash_after,
            events,
            log,
        } => {
            let trash_after = match (&action, trash_after) {
                (ArchiveAction::Extract { source, .. }, true) => Some(source.clone()),
                _ => None,
            };
            let destination = match (into, output.file_name()) {
                (Some(_), Some(name)) => output.with_file_name(way_name(name)),
                _ => output.clone(),
            };
            let job = ArchiveJob::create(root, &action, &destination).inspect_err(|error| {
                let note = archive::Progress::Note(format!("error: {error:#}"));
                crate::extract::LogWriter::open(log.as_deref()).write(&note);
                if let Some(events) = &events {
                    let _ = events.send_blocking(note);
                }
            })?;
            return run_archive(
                job,
                false,
                control,
                tx,
                ArchiveRun {
                    options: &options,
                    into: into.zip(output.file_name()),
                    events: events.as_ref(),
                    log: log.as_deref(),
                    trash_after,
                },
            );
        }
        Work::ExistingArchive { journal, discard } => {
            return run_archive(
                ArchiveJob::open(&journal)?,
                discard,
                control,
                tx,
                ArchiveRun {
                    options: &archive::ReadOptions::default(),
                    into: None,
                    events: None,
                    log: None,
                    trash_after: None,
                },
            );
        }
        Work::Attributes {
            root: folder,
            expected,
            edit,
        } => {
            let job = xx_ops::AttributeJob::create(root, &folder, expected, edit)?;
            return run_attributes(job, Resolution::Retry, false, control, tx);
        }
        Work::ExistingAttributes {
            journal,
            resolution,
        } => {
            return run_attributes(
                xx_ops::AttributeJob::open(&journal)?,
                resolution,
                true,
                control,
                tx,
            );
        }
    };
    #[cfg(unix)]
    job.leave_no_companions(!companions);
    // Windows puts no files of its own beside others.
    #[cfg(windows)]
    let _ = companions;
    let (mut merges, mut skipped) = (Vec::new(), Vec::new());
    let _ = tx.try_send(Message::Opened(job.path().to_owned()));
    match resolution {
        Resolution::Retry => {}
        Resolution::Duplicate => {
            for index in 0..job.item_count() {
                job.keep_both(index)?;
            }
        }
        Resolution::Conflicts(choices) => {
            after::resolve(&mut job, root, choices, &mut merges, &mut skipped)?;
        }
        Resolution::Discard => {
            job.discard()?;
            return Ok(None);
        }
    }
    report(JobProgress::Queued)?;
    let outcome = after::run_answering(&mut job, root, &cleanup, &mut merges, &mut skipped, report);
    for request in merges {
        let _ = tx.try_send(Message::Merge(request, cleanup.clone()));
    }
    let outcome = outcome?;
    cleanup.finish(&skipped, root);
    Ok(Some(outcome))
}

/// A copy as an xs transfer. `None`: it was cancelled.
fn copy_with_xs(
    plan: &xx_sys::network::xs::copy::Plan,
    control: &JobControl,
    tx: &async_channel::Sender<Message>,
) -> anyhow::Result<Option<JobOutcome>> {
    use xx_sys::network::xs::copy;
    let program = copy::program().ok_or_else(|| anyhow::anyhow!("xs isn't installed here"))?;
    let copied = copy::run(plan, &program, &|| control.is_cancelled(), &mut |now| {
        let _ = tx.try_send(Message::XsProgress(now));
    })?;
    Ok(copied.map(|_| JobOutcome {
        completed: plan.names.len(),
        ..JobOutcome::default()
    }))
}

/// Whether `path` is an app that is open, which nobody should swap for another.
fn open_now(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    return xx_sys::openers::is_open(path);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        false
    }
}

/// Whether the doctor can explain a job error (the card then offers Why?).
fn refused(error: &JobError) -> bool {
    (error.error.chain())
        .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
        .any(xx_core::access::can_explain)
}

/// What the doctor checks for a failed item, most likely cause first: writing where it goes,
/// then removing it from where it was (a move), then reading it.
fn doctor_checks(
    operation: CardOperation,
    error: &JobError,
) -> Vec<(PathBuf, xx_core::access::Need)> {
    use xx_core::access::Need;
    let mut checks = Vec::new();
    if let Some(parent) = error.destination.parent() {
        checks.push((parent.to_path_buf(), Need::Create));
    }
    if matches!(
        operation,
        CardOperation::Transfer(Transfer::Move) | CardOperation::Rename
    ) {
        checks.push((error.source.clone(), Need::Remove));
    }
    checks.push((error.source.clone(), Need::Read));
    checks
}

struct LockQuestion {
    text: String,
    /// What happens afterwards.
    after: &'static str,
    action: &'static str,
}

fn lock_question(operation: CardOperation, error: &JobError, permit: UnlockPermit) -> LockQuestion {
    let name = |path: &Path| {
        path.file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned()
    };
    let renames = matches!(operation, CardOperation::Rename);
    let (source, target) = (name(&error.source), name(&error.destination));
    if permit.replaced() {
        return LockQuestion {
            text: if permit.source() {
                format!(
                    "“{source}” and the “{target}” it would replace are locked. Replace it anyway?"
                )
            } else {
                format!("The existing “{target}” is locked. Replace it anyway?")
            },
            after: "The existing item is permanently replaced.",
            action: "Replace",
        };
    }
    LockQuestion {
        text: format!(
            "“{source}” is locked. {} it anyway?",
            if renames { "Rename" } else { "Move" }
        ),
        after: "It stays locked afterwards.",
        action: if renames { "Rename" } else { "Move" },
    }
}

/// Run a journaled attribute job. On a resume, Retry re-reads every failed entry (the user
/// chose to go ahead), Skip leaves one as it is, Discard stops with what's done.
fn run_attributes(
    mut job: xx_ops::AttributeJob,
    resolution: Resolution,
    resumed: bool,
    control: &JobControl,
    tx: &async_channel::Sender<Message>,
) -> anyhow::Result<Option<JobOutcome>> {
    let _ = tx.try_send(Message::Opened(job.path().to_owned()));
    match resolution {
        Resolution::Retry if resumed => {
            for index in job.failed_indexes() {
                job.retry(index)?;
            }
        }
        Resolution::Retry | Resolution::Duplicate => {}
        Resolution::Conflicts(choices) => {
            for choice in choices {
                if let ConflictChoice::Skip(index) = choice {
                    job.skip(index)?;
                }
            }
        }
        Resolution::Discard => {
            job.discard()?;
            return Ok(None);
        }
    }
    let items = job.item_count();
    let _ = tx.try_send(Message::Progress(JobProgress::Started {
        items,
        bytes: 0,
        resolved: 0,
    }));
    let mut last = Instant::now();
    let outcome = job.run(|done, _| {
        control.check()?;
        if last.elapsed() >= Duration::from_millis(75) {
            last = Instant::now();
            let _ = tx.try_send(Message::Progress(JobProgress::FinishedItem {
                index: done,
                bytes: 0,
                resolved: done,
            }));
        }
        Ok(())
    })?;
    Ok(Some(JobOutcome {
        completed: outcome.updated,
        skipped: outcome.skipped,
        errors: outcome
            .failed
            .into_iter()
            .map(|f| JobError {
                index: f.index,
                source: f.path.clone(),
                destination: f.path,
                conflict: false,
                conflict_details: None,
                unlock: None,
                error: anyhow::anyhow!(f.error),
            })
            .collect(),
        ..JobOutcome::default()
    }))
}

fn button(
    id: usize,
    label: &str,
    action: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    Button::new(label)
        .id(id)
        .size(Size::Small)
        .variant(Variant::Outline)
        .on_click(action)
}

/// A running card's details (V22): the speed over the job's life as a graph in the theme's
/// accent, then the speeds, the file being worked on, and what is left.
fn details_panel(id: usize, progress: &TransferProgress, paused: bool, p: Palette) -> gpui::Div {
    const WIDTH: f32 = 240.;
    const HEIGHT: f32 = 36.;
    let speeds = progress.history.speeds();
    let top = speeds.iter().copied().fold(0., f64::max);
    let per_second = |speed: u64| format!("{}/s", format_size(speed));
    let mut rates = Vec::new();
    if let Some(now) = progress.speed.filter(|_| !paused) {
        rates.push(format!("{} now", per_second(now)));
    }
    if let Some(peak) = progress.history.peak() {
        rates.push(format!("peak {}", per_second(peak)));
    }
    if let Some(average) = progress.history.average() {
        rates.push(format!("average {}", per_second(average)));
    }
    let line = |text: String| {
        div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .child(text)
    };
    let lines: Vec<gpui::Div> = [
        (!rates.is_empty()).then(|| rates.join(" · ")),
        progress.current.clone(),
        progress.left(),
    ]
    .into_iter()
    .flatten()
    .map(line)
    .collect();
    let graph = div()
        .id(("operation-speed", id))
        .role(Role::Image)
        .aria_label(match progress.history.peak() {
            Some(peak) => format!("Speed over the job so far, peak {}", per_second(peak)),
            None => "Speed over the job so far".to_owned(),
        })
        .flex_none()
        .w(px(WIDTH))
        .h(px(HEIGHT))
        .rounded(p.corner(4.))
        .bg(p.background)
        .border_1()
        .border_color(p.subtle_border)
        .overflow_hidden()
        .flex()
        .items_end()
        .children(speeds.iter().map(|&speed| {
            // A bar for anything moved at all, so a slow stretch isn't drawn as a stall.
            let height = if speed > 0. && top > 0. {
                ((speed / top) as f32 * (HEIGHT - 4.)).max(1.)
            } else {
                0.
            };
            // The bars share the width: the graph is the job so far, however young it is.
            div().flex_1().h(px(height)).bg(p.accent)
        }));
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .pl(px(36.))
        .pr(px(12.))
        .pb(px(6.))
        .text_size(px(12.))
        .text_color(p.text_muted)
        .when(!progress.history.is_empty(), |d| d.child(graph))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .when(lines.is_empty(), |d| {
                    d.child("Nothing to show for this job yet")
                })
                .children(lines),
        )
}

fn conflict_entry(
    label: &str,
    path: &std::path::Path,
    details: Option<EntryDetails>,
    muted: gpui::Hsla,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(div().text_color(muted).child(label.to_owned()))
        // The name first (it's what differs between conflicts), then where it lives.
        .child(
            div()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(
                    path.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.to_string_lossy().into_owned()),
                ),
        )
        .child(
            div()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_color(muted)
                .text_size(px(12.))
                .child(format!(
                    "in {}",
                    path.parent()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default()
                )),
        )
        .when_some(details, |d, details| {
            d.child(div().text_color(muted).text_size(px(12.)).child(format!(
                "{} · Modified {}",
                details.size.map_or_else(|| "Folder".into(), format_size),
                format_modified(details.modified),
            )))
        })
}

impl Render for Operations {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        // A card that went takes its dialog with it.
        let jobs = &self.jobs;
        self.reopen.retain(|id, _| jobs.contains_key(id));
        #[cfg(windows)]
        let dismissed = self.dismissed.toggle(cx);
        #[cfg(unix)]
        let dismissed = None::<Button>;
        div()
            .id("file-operations")
            .max_h(px(244.))
            .overflow_y_scroll()
            .flex_none()
            .child(self.conversion_recovery_view(cx))
            .children(dismissed)
            .children(
                self.jobs
                    .iter()
                    .filter(|&(id, _)| {
                        #[cfg(windows)]
                        {
                            self.dismissed.show || !self.dismissed.hidden.contains(id)
                        }
                        #[cfg(unix)]
                        {
                            let _ = id;
                            true
                        }
                    })
                    .map(|(&id, card)| {
                        let (status, controls) = match &card.state {
                            State::ConversionQueued => {
                                let (status, can_cancel) = self.waiting_conversion_status(id);
                                (
                                    status,
                                    div().child(
                                        Button::new("Cancel queued")
                                            .id(0)
                                            .size(Size::Small)
                                            .variant(Variant::Outline)
                                            .disabled(!can_cancel)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.cancel_waiting_conversion(id, cx)
                                            })),
                                    ),
                                )
                            }
                            State::Running {
                                control,
                                paused,
                                status,
                                progress,
                                ..
                            } => {
                                let control = control.clone();
                                let fraction = progress.fraction();
                                let progress = Progress::new(
                                    "Transfer progress",
                                    fraction.unwrap_or_default(),
                                )
                                .range(0., 1.);
                                let is_paused = *paused;
                                let controls = div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(div().w(px(94.)).child(if fraction.is_none() {
                                        progress.indeterminate()
                                    } else {
                                        progress
                                    }))
                                    .when(!matches!(card.operation, CardOperation::Admin), |d| {
                                        d.child(button(
                                            0,
                                            if is_paused { "Continue" } else { "Pause" },
                                            cx.listener(move |this, _, _, cx| {
                                                this.set_paused(id, !is_paused, cx)
                                            }),
                                        ))
                                    })
                                    .child(button(1, "Cancel", move |_, _, _| control.cancel()));
                                (
                                    if is_paused {
                                        "Paused".to_owned()
                                    } else {
                                        status.clone()
                                    },
                                    controls,
                                )
                            }
                            #[cfg(windows)]
                            State::Recoverable { status, .. }
                                if self.dismissed.hidden.contains(&id) =>
                            {
                                (
                                    status.clone(),
                                    div().child(self.dismissed_button(id, false, cx)),
                                )
                            }
                            State::Recoverable { status, errors } => {
                                let first = errors.first();
                                let controls = div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .when(first.is_some_and(|err| err.conflict), |d| {
                                        d.child(button(
                                            2,
                                            "Review conflict",
                                            cx.listener(move |this, _, window, cx| {
                                                this.show_conflict(id, window, cx);
                                            }),
                                        ))
                                    })
                                    .when(first.is_some_and(|err| err.unlock.is_some()), |d| {
                                        d.child(button(
                                            9,
                                            "Review locked item",
                                            cx.listener(move |this, _, window, cx| {
                                                this.show_locked(id, window, cx);
                                            }),
                                        ))
                                    })
                                    .when_some(first.filter(|err| !err.conflict), |d, err| {
                                        let alike: Vec<usize> = errors
                                            .iter()
                                            .filter(|e| !e.conflict && e.is_like(err))
                                            .map(|e| e.index)
                                            .collect();
                                        d.when(alike.len() > 1, |d| {
                                            let count = alike.len();
                                            d.child(button(
                                                7,
                                                &format!("Skip all {count} like this"),
                                                cx.listener(move |this, _, _, cx| {
                                                    this.resume(
                                                        id,
                                                        Resolution::Conflicts(
                                                            alike
                                                                .iter()
                                                                .copied()
                                                                .map(ConflictChoice::Skip)
                                                                .collect(),
                                                        ),
                                                        cx,
                                                    );
                                                }),
                                            ))
                                        })
                                    })
                                    .when(
                                        admin::Again::of(card.operation, errors).is_some()
                                            && admin::available(),
                                        |d| {
                                            d.child(button(
                                                10,
                                                "Try as Administrator",
                                                cx.listener(move |this, _, _, cx| {
                                                    this.card_as_admin(id, cx)
                                                }),
                                            ))
                                        },
                                    )
                                    .when_some(
                                        first.filter(|err| {
                                            !err.conflict
                                                && refused(err)
                                                && matches!(
                                                    card.operation,
                                                    CardOperation::Transfer(_)
                                                        | CardOperation::Rename
                                                )
                                        }),
                                        |d, err| {
                                            let checks = doctor_checks(card.operation, err);
                                            d.child(button(
                                                8,
                                                "Why?",
                                                cx.listener(move |_, _, window, cx| {
                                                    let entity = cx.weak_entity();
                                                    let retry = std::rc::Rc::new(
                                                        move |_: &mut Window, cx: &mut App| {
                                                            let _ =
                                                                entity.update(cx, |this, cx| {
                                                                    this.resume(
                                                                        id,
                                                                        Resolution::Retry,
                                                                        cx,
                                                                    )
                                                                });
                                                        },
                                                    );
                                                    crate::doctor::diagnose_and_open(
                                                        checks.clone(),
                                                        Vec::new(),
                                                        retry,
                                                        window,
                                                        cx,
                                                    );
                                                }),
                                            ))
                                        },
                                    )
                                    .when_some(first.filter(|err| !err.conflict), |d, err| {
                                        let index = err.index;
                                        d.child(button(
                                            3,
                                            "Skip",
                                            cx.listener(move |this, _, _, cx| {
                                                this.resume(
                                                    id,
                                                    Resolution::Conflicts(vec![
                                                        ConflictChoice::Skip(index),
                                                    ]),
                                                    cx,
                                                );
                                            }),
                                        ))
                                    })
                                    .child(button(
                                        4,
                                        if errors.is_empty() { "Resume" } else { "Retry" },
                                        cx.listener(move |this, _, _, cx| {
                                            this.resume(id, Resolution::Retry, cx);
                                        }),
                                    ))
                                    .child(button(
                                        5,
                                        "Discard partial files",
                                        cx.listener(move |this, _, _, cx| {
                                            this.resume(id, Resolution::Discard, cx);
                                        }),
                                    ));
                                #[cfg(windows)]
                                let controls = controls.children(
                                    (matches!(card.operation, CardOperation::Transfer(_))
                                        && card.journal.is_some())
                                    .then(|| self.dismissed_button(id, true, cx)),
                                );
                                // MAC-E2: a drive pulled out says so, not "No such file".
                                let gone = std::iter::once(&card.destination)
                                    .chain(&card.sources)
                                    .find_map(|path| crate::volumes::unplugged(path, cx));
                                let status = match (gone, first) {
                                    (Some(drive), _) => format!(
                                        "“{drive}” was unplugged. Plug it back in, then Retry."
                                    ),
                                    (None, None) => status.clone(),
                                    (None, Some(err)) => format!(
                                        "{status} · {} · {:#}",
                                        err.destination.display(),
                                        err.error
                                    ),
                                };
                                (status, controls)
                            }
                            State::Complete(status) => (
                                status.clone(),
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .when(self.undoable == Some(id), |d| {
                                        d.child(button(
                                            7,
                                            "Undo",
                                            cx.listener(move |this, _, _, cx| {
                                                this.undo_card(id, cx)
                                            }),
                                        ))
                                    })
                                    .child(button(
                                        6,
                                        "Dismiss",
                                        cx.listener(move |this, _, _, cx| {
                                            this.jobs.remove(&id);
                                            if this.undoable == Some(id) {
                                                this.undoable = None;
                                            }
                                            cx.notify();
                                        }),
                                    )),
                            ),
                        };
                        // V22: a running job's card opens to its details.
                        let expanded = self.expanded.contains(&id);
                        let running = match &card.state {
                            State::Running {
                                progress, paused, ..
                            } => Some((progress, *paused)),
                            _ => None,
                        };
                        let toggle = running.is_some().then(|| {
                            let label = if expanded {
                                "Hide details"
                            } else {
                                "Show details"
                            };
                            tip(
                                label,
                                div()
                                    .id(("operation-details", id))
                                    .role(Role::Button)
                                    .aria_label(label)
                                    .flex_none()
                                    .size(px(20.))
                                    .rounded(p.corner(4.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(p.hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_details(id, cx)
                                    }))
                                    .child(icon(
                                        if expanded {
                                            "chevron-down"
                                        } else {
                                            "chevron-right"
                                        },
                                        14.,
                                        p.text_muted,
                                    )),
                            )
                        });
                        let details = running
                            .filter(|_| expanded)
                            .map(|(progress, paused)| details_panel(id, progress, paused, p));
                        let row = div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .pl(px(if toggle.is_some() { 8. } else { 12. }))
                            .pr(px(12.))
                            .py(px(4.))
                            .children(toggle)
                            .child({
                                let text = div()
                                    .id(("operation-status", id))
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.))
                                    .text_color(p.text_muted)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(status.clone());
                                // EXT-JOBS: an extraction's card opens its dialog again.
                                let show = match card.operation {
                                    CardOperation::Flash => "Show the Flash tab",
                                    _ => "Show the Extract dialog",
                                };
                                match self.reopen.get(&id).cloned() {
                                    Some(reopen) => tip(
                                        show,
                                        text.role(Role::Button)
                                            .aria_label(format!("{status}. {show}"))
                                            .cursor_pointer()
                                            .hover(|s| s.text_color(p.text).underline())
                                            .on_click(move |_, window, cx| reopen(window, cx)),
                                    )
                                    .into_any_element(),
                                    None => text.into_any_element(),
                                }
                            })
                            .child(controls.flex_none());
                        div()
                            .id(("operation", id))
                            .role(Role::Status)
                            .aria_label(format!("{} · {}", card.destination.display(), status))
                            .bg(p.pane)
                            .border_t_1()
                            .border_color(p.border)
                            .child(row)
                            .children(details)
                    })
                    .collect::<Vec<_>>(),
            )
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    struct Host;
    impl Render for Host {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().children(conflict_dialog(window, cx))
        }
    }

    #[gpui::test]
    fn a_locked_item_is_asked_about_then_renamed(cx: &mut gpui::TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().canonicalize().unwrap();
        let file = folder.join("report");
        std::fs::write(&file, "x").unwrap();
        let flag = |flag: &str, path: &Path| {
            let mut chflags = std::process::Command::new("chflags");
            assert!(chflags.arg(flag).arg(path).status().unwrap().success());
        };
        flag("uchg", &file);
        let jobs = folder.join("jobs");
        let mappings = [(file.clone(), OsString::from("final"))];
        let mut job = Job::rename(&jobs, &folder, &mappings, |_| Ok(())).unwrap();
        let outcome = job.run(|_| Ok(())).unwrap();
        let journal = job.path().to_owned();
        drop(job);

        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            init_in(jobs.clone(), cx);
        });
        let (_, visual) = cx.add_window_view(|_, _| Host);
        let ui = visual.update(|_, cx| view(cx).unwrap());
        let permit = visual.update(|window, cx| {
            ui.update(cx, |ui, cx| {
                let id = ui.insert(Card {
                    operation: CardOperation::Rename,
                    destination: folder.clone(),
                    sources: Vec::new(),
                    journal: Some(journal.clone()),
                    state: running(JobControl::default()),
                    cleanup: After::default(),
                    merged: 0,
                    dialog: false,
                });
                ui.message(id, Message::Finished(Ok(Some(outcome))), cx);
                let State::Recoverable { errors, .. } = &ui.jobs[&id].state else {
                    panic!("the rename should wait for an answer");
                };
                let permit = errors[0].unlock.unwrap();
                let question = lock_question(CardOperation::Rename, &errors[0], permit);
                assert_eq!(question.text, "“report” is locked. Rename it anyway?");
                assert_eq!(question.action, "Rename");
                ui.show_locked(id, window, cx);
                permit
            })
        });
        assert!(visual.update(|window, cx| conflict_dialog(window, cx).is_some()));
        visual.update(|window, _| window.refresh());
        visual.run_until_parked();

        let (tx, _rx) = async_channel::unbounded();
        let work = Work::Existing {
            journal,
            resolution: Resolution::Conflicts(vec![ConflictChoice::Unlock(permit)]),
            cleanup: After::default(),
        };
        let outcome = run(work, &jobs, true, &JobControl::default(), &tx)
            .unwrap()
            .unwrap();
        assert!(outcome.errors.is_empty() && outcome.completed == 1);
        let renamed = folder.join("final");
        assert!(!file.exists());
        assert_eq!(
            xx_ops::locked_items(std::slice::from_ref(&renamed)),
            vec![renamed.clone()]
        );
        flag("nouchg", &renamed);
    }
}

#[cfg(test)]
mod details_tests {
    use super::*;

    /// V22: what a card's details say is left, with whichever counts the job has.
    #[test]
    fn what_is_left_names_items_and_bytes() {
        let mut progress = TransferProgress::default();
        assert_eq!(progress.left(), None, "nothing is counted yet");
        progress.items = 1500;
        progress.resolved = 296;
        assert_eq!(progress.left().as_deref(), Some("1,204 items left"));
        // What is inside counts, where the job's plan said how much that is.
        progress.planned_entries = 90_000;
        progress.entered = 12_345;
        assert_eq!(progress.left().as_deref(), Some("77,655 items left"));
        progress.planned_entries = 0;
        progress.planned_bytes = 5_000_000_000;
        progress.finished_bytes = 1_500_000_000;
        progress.current_bytes = 300_000_000;
        if cfg!(not(target_os = "macos")) {
            assert_eq!(
                progress.left().as_deref(),
                Some("1,204 items and 3.2 GB left")
            );
        }
        progress.resolved = 1499;
        assert!(progress.left().unwrap().starts_with("1 item and "));
        // An extraction counts bytes only.
        progress.items = 0;
        assert!(progress.left().unwrap().ends_with(" left"));
        assert!(!progress.left().unwrap().contains("item"));
    }

    /// The graph fills from the job's progress reports, and a new phase keeps it.
    #[test]
    fn progress_reports_fill_the_speed_history() {
        let start = Instant::now();
        let mut progress = TransferProgress {
            planned_bytes: 100_000_000,
            ..Default::default()
        };
        for step in 0..=20_u64 {
            progress.copying(step * 1_000_000, start + Duration::from_millis(step * 100));
        }
        assert_eq!(progress.history.peak(), Some(10_000_000));
        assert_eq!(progress.history.average(), Some(10_000_000));
        assert_eq!(progress.speed, Some(10_000_000));
    }
}
