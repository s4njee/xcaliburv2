//! Live archive jobs and their in-window progress and question surfaces.

#[cfg(target_os = "linux")]
use crate::desktop_jobs::{self, Tracker};
use crate::{
    bb::{self, Button, Progress, ProgressStyle},
    browser::Browser,
    extract_ui::{Prepared, display_path},
    extract_view::{action, button, caption, checkbox, footer, marked_title_bar, modal_frame},
    info_ui::{InfoPage, TestTarget},
    password_ui::PasswordFlow,
    scale::px,
    theme::Palette,
    widgets,
};
use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, Role, ScrollStrategy,
    UniformListScrollHandle, Window, div, prelude::*, uniform_list,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use xt_core::{
    engine::{
        job::{JobId, Limitation, Request, Status, Test},
        questions::{
            Action, Answer, Conflict, QuestionId, QuestionKind, Resolution, Scope, Secret,
        },
    },
    extraction::DestinationReservation,
    fmt,
    job_log::Recorder,
    jobs::{JobRunner, JobView, LogLine, LogTag, XcRunner},
    messages::UserMessage,
    state::ExtractPreferences,
    trash::{
        CreatedArchive, TrashBatch, TrashPolicy, TrashSource, extracted_everything_requested,
        safe_creation, safe_verification,
    },
};

pub(crate) const TRASH_DESTINATION: &str = if cfg!(windows) {
    "the Recycle Bin"
} else {
    "Trash"
};
const MOVE_TO_TRASH: &str = if cfg!(windows) {
    "Move to Recycle Bin"
} else {
    "Move to Trash"
};

#[derive(Default)]
enum JobTrash {
    #[default]
    Off,
    Pending(TrashPolicy, TrashSource),
    Ask(TrashSource),
    Moving,
    Moved,
}

#[derive(Default)]
pub(crate) enum CreateStep {
    #[default]
    None,
    Verify(CreateVerification),
    Preparing,
    Testing(Option<VerifiedSources>),
    Verified,
    OfferTrash(VerifiedSources),
    MovingSources,
    SourcesMoved,
}

pub(crate) struct CreateVerification {
    pub(crate) originals: Option<TrashBatch>,
    pub(crate) already_verified: bool,
}

pub(crate) struct VerifiedSources {
    originals: TrashBatch,
    archive: CreatedArchive,
}

#[derive(Clone, Copy)]
pub(crate) enum JobOperation {
    Extract,
    Decompress,
    Create,
    Convert,
    Edit,
    Test,
}

impl JobOperation {
    fn for_request(request: &Request) -> Option<(Self, &Path, &Path)> {
        Some(match request {
            Request::Extract(r) => (Self::Extract, &r.archive, &r.destination),
            Request::ExtractSelected(r) => {
                (Self::Extract, &r.extract.archive, &r.extract.destination)
            }
            Request::Decompress(r) => (Self::Decompress, &r.input, &r.output),
            Request::Create(r) => (Self::Create, &r.archive, &r.archive),
            Request::CreateMapped(r) => (Self::Create, &r.archive, &r.archive),
            Request::Convert(r) => (Self::Convert, &r.archive, &r.output),
            Request::CheckedEdit(r) => (Self::Edit, &r.edit.archive, &r.edit.archive),
            Request::Test(r) => (Self::Test, &r.archive, &r.archive),
            _ => return None,
        })
    }

    pub(crate) fn verb(self) -> &'static str {
        match self {
            Self::Extract => "Extracting",
            Self::Decompress => "Decompressing",
            Self::Create => "Creating",
            Self::Convert => "Converting",
            Self::Edit => "Editing",
            Self::Test => "Testing",
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn noun(self) -> &'static str {
        match self {
            Self::Extract => "Extraction",
            Self::Decompress => "Decompression",
            Self::Create => "Archive creation",
            Self::Convert => "Conversion",
            Self::Edit => "Archive edit",
            Self::Test => "Archive test",
        }
    }

    fn bytes_label(self) -> &'static str {
        match self {
            Self::Extract => "extracted",
            Self::Decompress => "processed",
            Self::Create => "processed",
            Self::Convert => "processed",
            Self::Edit => "processed",
            Self::Test => "checked",
        }
    }

    fn progress_label(self) -> &'static str {
        match self {
            Self::Extract => "Extraction progress",
            Self::Decompress => "Decompression progress",
            Self::Create => "Archive creation progress",
            Self::Convert => "Conversion progress",
            Self::Edit => "Archive edit progress",
            Self::Test => "Archive test progress",
        }
    }
}

pub(crate) struct Jobs {
    pub(crate) runner: Box<dyn JobRunner>,
    pub(crate) cards: Vec<JobCard>,
    pub(crate) shown: Option<JobId>,
    polling: bool,
    asking_to_quit: bool,
    quit_after_cancel: bool,
    quit_after_save: bool,
    #[cfg(test)]
    pub(crate) test_records: Option<PathBuf>,
}

pub(crate) struct JobLaunch {
    pub(crate) request: Request,
    pub(crate) name: String,
    pub(crate) open_when_done: bool,
    pub(crate) estimate: Option<(u64, u64)>,
    pub(crate) preferences: Option<(ExtractPreferences, PathBuf)>,
    pub(crate) trash: Option<(TrashPolicy, TrashSource)>,
    pub(crate) create_step: CreateStep,
}

impl Default for Jobs {
    fn default() -> Self {
        Self {
            runner: Box::new(XcRunner::default()),
            cards: Vec::new(),
            shown: None,
            polling: false,
            asking_to_quit: false,
            quit_after_cancel: false,
            quit_after_save: false,
            #[cfg(test)]
            test_records: None,
        }
    }
}

pub(crate) struct JobCard {
    pub(crate) id: JobId,
    pub(crate) view: JobView,
    pub(crate) test_target: Option<TestTarget>,
    request: Arc<Request>,
    pub(crate) operation: JobOperation,
    name: String,
    target: PathBuf,
    pub(crate) folder: PathBuf,
    reservation: Option<DestinationReservation>,
    archive: PathBuf,
    start: Instant,
    open_when_done: bool,
    close_when_done: bool,
    log_visible: bool,
    log_scroll: UniformListScrollHandle,
    confirm_cancel: bool,
    stop_requested: bool,
    apply_all: Option<QuestionId>,
    pub(crate) error: Option<String>,
    log_path: Option<PathBuf>,
    recorder: Option<Recorder>,
    trash: JobTrash,
    create_step: CreateStep,
    pub(crate) passwords: PasswordFlow,
    #[cfg(target_os = "linux")]
    desktop: Option<Tracker>,
    estimate: Option<(u64, u64)>,
}

impl JobCard {
    pub(crate) fn skipped_password(&self) -> bool {
        self.view
            .result
            .as_deref()
            .is_some_and(|result| self.passwords.was_skipped(result))
    }

    fn status_label(&self, status: Status) -> &'static str {
        match status {
            Status::Succeeded => "Complete",
            Status::Partial => "Completed with errors",
            Status::Cancelled => "Cancelled",
            Status::Failed if self.skipped_password() => "Skipped",
            Status::Failed => "Failed",
        }
    }

    fn mark_cancelling(&mut self, cx: &mut Context<Browser>) {
        self.stop_requested = true;
        self.passwords.clear_before_cancel(cx);
    }

    pub(crate) fn is_cancelling(&self) -> bool {
        self.stop_requested && self.view.status().is_none()
    }

    fn active(&self) -> bool {
        self.view.status().is_none() || matches!(self.create_step, CreateStep::Preparing)
    }

    #[cfg(windows)]
    fn waiting_for_answer(&self) -> bool {
        self.view.status().is_none() && !self.stop_requested && self.view.pending_question.is_some()
    }

    fn offers_trash(&self) -> bool {
        matches!(self.trash, JobTrash::Ask(_))
            || matches!(self.create_step, CreateStep::OfferTrash(_))
    }

    fn desktop_finishing(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.desktop.as_ref().is_some_and(Tracker::finishing)
        }
        #[cfg(not(target_os = "linux"))]
        false
    }

    fn report_desktop_progress(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(desktop) = &mut self.desktop {
            desktop.progress(|| {
                let meter = &self.view.meter;
                let info = if self.stop_requested {
                    "Cancelling…"
                } else if self.view.pending_question.is_some() {
                    "Waiting for an answer in xxtract"
                } else {
                    meter.phase.label()
                };
                desktop_jobs::Progress {
                    info: info.to_owned(),
                    counts: self.view.counts(self.estimate),
                    speed: meter.rate.filter(|rate| *rate > 0.).map(|rate| rate as u64),
                }
            });
        }
    }
}

impl Jobs {
    fn saving(&self) -> bool {
        self.cards.iter().any(|card| {
            card.view.status().is_some() && card.recorder.is_some()
                || matches!(card.trash, JobTrash::Moving)
                || matches!(card.create_step, CreateStep::MovingSources)
                || card.passwords.writing
                || (card.view.status().is_some() && card.desktop_finishing())
        })
    }

    pub(crate) fn busy(&self) -> usize {
        self.cards.iter().filter(|card| card.active()).count()
    }

    pub(crate) fn shown(&self) -> Option<&JobCard> {
        self.cards.iter().find(|card| Some(card.id) == self.shown)
    }

    pub(crate) fn shown_mut(&mut self) -> Option<&mut JobCard> {
        self.cards
            .iter_mut()
            .find(|card| Some(card.id) == self.shown)
    }
}

impl Browser {
    pub(crate) fn launch_extraction(
        &mut self,
        launch: Prepared<JobLaunch>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(message) = self.launch_reserved_job(launch, window, cx) {
            self.extract_error(message, cx);
        }
    }

    pub(crate) fn launch_reserved_job(
        &mut self,
        (launch, reservation): Prepared<JobLaunch>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        match self.start_card(launch, None, true, window, cx) {
            Ok(id) => {
                if let Some(card) = self.jobs.cards.iter_mut().find(|card| card.id == id) {
                    card.reservation = reservation;
                }
                Ok(())
            }
            Err(error) => {
                release_reservation(reservation, cx);
                Err(error)
            }
        }
    }

    pub(crate) fn launch_job(
        &mut self,
        launch: JobLaunch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.launch_job_with_password(launch, None, window, cx)
    }

    pub(crate) fn launch_job_with_password(
        &mut self,
        launch: JobLaunch,
        password: Option<Secret>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.start_card(launch, password, true, window, cx)
            .map(|_| ())
    }

    fn start_card(
        &mut self,
        launch: JobLaunch,
        password: Option<Secret>,
        show: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<JobId, String> {
        let (operation, archive, target) =
            JobOperation::for_request(&launch.request).ok_or("Unsupported archive job")?;
        let first_volume = match &launch.request {
            Request::CreateMapped(create) if create.encoding.volume_size.is_some() => {
                Some(xt_core::engine::browse::volumes::piece_name(archive, 1))
            }
            _ => None,
        };
        let archive = first_volume.as_deref().unwrap_or(archive);
        let target = first_volume.as_deref().unwrap_or(target);
        let id = match password {
            Some(password) => self
                .jobs
                .runner
                .start_with_password(launch.request.clone(), password),
            None => self.jobs.runner.start(launch.request.clone()),
        }
        .map_err(|error| UserMessage::for_error(archive, &error).body)?;
        if matches!(operation, JobOperation::Extract) {
            tracing::trace!(target: "xxtract::progress", job = id.0, "extraction started");
        }
        let folder = if matches!(operation, JobOperation::Extract) {
            target.to_owned()
        } else {
            target
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(Path::new("."))
                .to_owned()
        };
        let archive = archive.to_owned();
        let target = target.to_owned();
        let standalone_preferences = self.desktop_flow.as_ref().and(launch.preferences.clone());
        if let Some((preferences, base)) = launch.preferences {
            self.recent.remember_destination(base);
            self.extract_preferences = preferences;
            self.write_state();
        }
        let start = Instant::now();
        let mut view = JobView::new(start);
        #[cfg(test)]
        let records = self.jobs.test_records.clone();
        #[cfg(not(test))]
        let records = xt_core::state::Store::discover().map(|store| store.jobs_dir());
        let (log_path, recorder) = records.map_or((None, None), |directory| {
            let (path, output, recorder) = xt_core::job_log::record(&directory, id.0);
            view.record_log(output);
            (Some(path), Some(recorder))
        });
        #[cfg(target_os = "linux")]
        let desktop = (!cfg!(test)).then(|| {
            let (tracker, events) = Tracker::spawn(
                operation,
                launch.name.clone(),
                folder.clone(),
                cx.background_executor(),
            );
            cx.spawn(async move |this, cx| {
                while let Ok(action) = events.recv().await {
                    match action {
                        desktop_jobs::Action::Cancel => {
                            let _ = this.update(cx, |this, cx| this.cancel_job_by_id(id, cx));
                        }
                        desktop_jobs::Action::OpenFolder(path) => {
                            cx.update(|app| open_directory(&path, app));
                        }
                    }
                }
            })
            .detach();
            tracker
        });
        self.jobs.cards.retain(|card| {
            card.active()
                || card.recorder.is_some()
                || card.offers_trash()
                || matches!(card.trash, JobTrash::Moving)
                || matches!(card.create_step, CreateStep::MovingSources)
                || card.passwords.writing
                || card.desktop_finishing()
        });
        self.jobs.cards.push(JobCard {
            id,
            view,
            test_target: None,
            request: Arc::new(launch.request),
            operation,
            name: launch.name,
            target,
            folder,
            reservation: None,
            archive,
            start,
            open_when_done: launch.open_when_done,
            close_when_done: false,
            log_visible: true,
            log_scroll: UniformListScrollHandle::new(),
            confirm_cancel: false,
            stop_requested: false,
            apply_all: None,
            error: None,
            log_path,
            recorder,
            trash: launch.trash.map_or(JobTrash::Off, |(policy, source)| {
                JobTrash::Pending(policy, source)
            }),
            create_step: launch.create_step,
            passwords: PasswordFlow::default(),
            #[cfg(target_os = "linux")]
            desktop,
            estimate: launch.estimate,
        });
        if show {
            self.extract_dialog = None;
            self.notice = None;
            self.jobs.shown = Some(id);
            self.capture_modal_focus(window, cx);
            self.standalone_job_started(standalone_preferences, window);
        }
        self.start_job_poll(window, cx);
        cx.notify();
        Ok(id)
    }

    fn start_job_poll(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.jobs.polling {
            return;
        }
        self.jobs.polling = true;
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(busy) = this.update_in(cx, |this, window, cx| this.drain_jobs(window, cx))
                else {
                    break;
                };
                if !busy {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
            }
        })
        .detach();
    }

    pub(crate) fn drain_jobs(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut overlay_updated = false;
        let mut browser_updated = false;
        let mut hide = false;
        let mut trash = Vec::new();
        let mut verify = Vec::new();
        let mut test_reports = Vec::new();
        let mut edited_archives = Vec::new();
        #[cfg(windows)]
        let standalone_batch = self.standalone_has_summary();
        for card in &mut self.jobs.cards {
            if card.view.status().is_some() {
                #[cfg(target_os = "linux")]
                if card
                    .desktop
                    .as_ref()
                    .is_some_and(|desktop| !desktop.finishing())
                {
                    card.desktop = None;
                }
                if let Some(saved) = card.recorder.as_ref().and_then(Recorder::poll) {
                    card.recorder = None;
                    if let Err(error) = saved {
                        tracing::warn!(%error, "could not save archive job records");
                        card.error = Some(format!("Could not save the job files: {error}"));
                        self.notice = card.error.clone();
                        browser_updated = true;
                    }
                }
                continue;
            }
            let updates = self.jobs.runner.drain(card.id);
            if updates.is_empty() {
                card.report_desktop_progress();
                continue;
            }
            let follow_log = {
                let scroll = card.log_scroll.0.borrow();
                scroll.base_handle.max_offset().y + scroll.base_handle.offset().y <= px(18.)
            };
            #[cfg(windows)]
            let was_waiting = card.waiting_for_answer();
            card.view.apply(updates, Instant::now());
            #[cfg(windows)]
            {
                // Offscreen job overlays still need to update the browser's attention control.
                browser_updated |= was_waiting != card.waiting_for_answer();
            }
            if follow_log && !card.view.log().is_empty() {
                card.log_scroll
                    .scroll_to_item(card.view.log().len() - 1, ScrollStrategy::Bottom);
            }
            overlay_updated |= Some(card.id) == self.jobs.shown;
            if let Some(result) = &card.view.result {
                // Terminal jobs change the archive browser's notice and active count.
                browser_updated = true;
                let status = result.status;
                if matches!(card.operation, JobOperation::Edit) {
                    edited_archives.push(card.archive.clone());
                }
                if status != Status::Succeeded {
                    release_reservation(card.reservation.take(), cx);
                } else {
                    card.reservation = None;
                }
                let followup = std::mem::take(&mut card.create_step);
                // The result can already be in flight when the user asks to stop.
                let continue_job = !card.stop_requested && !self.jobs.quit_after_cancel;
                #[cfg(any(target_os = "linux", windows))]
                let will_verify = matches!(&followup, CreateStep::Verify(verification) if !verification.already_verified)
                    && status == Status::Succeeded
                    && continue_job;
                if matches!(card.operation, JobOperation::Extract) {
                    tracing::trace!(target: "xxtract::progress", job = card.id.0, ?status, "extraction finished");
                }
                #[cfg(target_os = "linux")]
                if let Some(desktop) = &card.desktop {
                    desktop.finish(match status {
                        Status::Succeeded if will_verify => desktop_jobs::Outcome::Continued,
                        Status::Succeeded => desktop_jobs::Outcome::Done,
                        Status::Partial => desktop_jobs::Outcome::Partial,
                        Status::Cancelled => desktop_jobs::Outcome::Cancelled,
                        Status::Failed => desktop_jobs::Outcome::Failed,
                    });
                }
                #[cfg(windows)]
                if continue_job && !will_verify && !standalone_batch {
                    use crate::desktop_jobs_windows::{self, ResultLocation};
                    let location = if matches!(card.operation, JobOperation::Extract) {
                        ResultLocation::Folder(card.folder.clone())
                    } else {
                        ResultLocation::Item(card.target.clone())
                    };
                    let operation = if matches!(&followup, CreateStep::Testing(_)) {
                        JobOperation::Create
                    } else {
                        card.operation
                    };
                    desktop_jobs_windows::completed(operation.noun(), status, location, cx);
                }
                if let Some(recorder) = &mut card.recorder {
                    recorder.finish(card.request.clone(), result.clone());
                }
                if let Some(target) = &card.test_target {
                    test_reports.push((
                        card.id,
                        target.clone(),
                        result.clone(),
                        card.view.test_interrupted_member().map(Path::to_owned),
                    ));
                }
                card.confirm_cancel = false;
                self.notice = Some(format!("{} · {}", card.name, card.status_label(status)));
                match followup {
                    CreateStep::Verify(verification)
                        if status == Status::Succeeded && continue_job =>
                    {
                        let (originals, note) = if verification.originals.is_some()
                            && !safe_creation(result)
                        {
                            (None, Some("The originals were kept because creation reported warnings or skipped entries.".into()))
                        } else {
                            (verification.originals, None)
                        };
                        if verification.already_verified && originals.is_none() {
                            card.create_step = CreateStep::Verified;
                            card.error = note;
                        } else {
                            card.create_step = CreateStep::Preparing;
                            self.notice = Some(format!("{} · Verifying", card.name));
                            let verification = CreateVerification {
                                originals,
                                ..verification
                            };
                            verify.push((card.id, card.archive.clone(), verification, note));
                            continue;
                        }
                    }
                    CreateStep::Testing(originals) => {
                        if safe_verification(result) {
                            self.notice = Some(format!("{} · Archive verified", card.name));
                            if let Some(originals) = originals.filter(|_| continue_job) {
                                card.create_step = CreateStep::OfferTrash(originals);
                            } else {
                                card.create_step = CreateStep::Verified;
                            }
                        } else {
                            card.error = Some("The archive was created, but verification did not pass. The originals were kept.".into());
                            self.notice = card.error.clone();
                        }
                    }
                    _ => {}
                }
                if let JobTrash::Pending(policy, source) = std::mem::take(&mut card.trash)
                    && continue_job
                {
                    if extracted_everything_requested(result) {
                        match policy {
                            TrashPolicy::Ask => card.trash = JobTrash::Ask(source),
                            TrashPolicy::Always => trash.push((card.id, source)),
                            TrashPolicy::Never => {}
                        }
                    } else if status == Status::Succeeded {
                        card.error =
                            Some("The archive was kept because some entries were skipped.".into());
                        self.notice = card.error.clone();
                    }
                }
                if status == Status::Succeeded
                    && continue_job
                    && card.open_when_done
                    && self.desktop_flow.is_none()
                    && !cfg!(test)
                {
                    open_directory(&card.folder, cx);
                }
                if Some(card.id) == self.jobs.shown
                    && continue_job
                    && card.close_when_done
                    && status == Status::Succeeded
                    && !card.offers_trash()
                {
                    hide = true;
                }
            } else {
                card.report_desktop_progress();
            }
        }
        for (id, source) in trash {
            self.move_job_archive(id, source, window, cx);
        }
        for (id, archive, verification, note) in verify {
            self.prepare_create_test(id, archive, verification, note, window, cx);
        }
        for (id, target, result, interrupted) in test_reports {
            self.record_archive_test(id, target, result, interrupted, cx);
        }
        for archive in edited_archives {
            self.reload_edited_archive(&archive, cx);
        }
        self.sync_password_flows(window, cx);
        if hide {
            self.jobs.shown = None;
            self.restore_modal_focus(window, cx);
        }
        if browser_updated {
            cx.notify();
        } else if overlay_updated {
            self.overlay.update(cx, |_, cx| cx.notify());
        }
        let busy = self.jobs.busy() != 0 || self.jobs.saving();
        #[cfg(windows)]
        crate::desktop_jobs_windows::progress(window, self.taskbar_progress(), cx);
        if !busy {
            self.jobs.polling = false;
            if (self.jobs.quit_after_cancel || self.jobs.quit_after_save)
                && !self.defer_close_for_member(window, cx)
            {
                window.remove_window();
            } else if !self.jobs.quit_after_cancel
                && !self.jobs.quit_after_save
                && let Some(card) = self.jobs.shown().filter(|card| !card.offers_trash())
                && let Some(status) = card.view.status()
            {
                self.standalone_job_done(
                    status,
                    card.error.is_some(),
                    card.stop_requested,
                    window,
                    cx,
                );
            }
        }
        busy
    }

    #[cfg(windows)]
    pub(crate) fn taskbar_progress(&self) -> xx_winapi::taskbar::Progress {
        use xx_winapi::taskbar::Progress;

        let fraction = |card: &JobCard| {
            card.view
                .counts(card.estimate)
                .percent()
                .map(|value| f64::from(value) / 100.0)
        };
        if let Some(card) = self
            .jobs
            .cards
            .iter()
            .find(|card| card.waiting_for_answer())
        {
            return Progress::Paused(fraction(card).filter(|part| *part > 0.0));
        }
        let mut active = self.jobs.cards.iter().filter(|card| card.active());
        match (active.next(), active.next()) {
            (None, _) => Progress::None,
            (Some(card), None) if card.view.status().is_none() => {
                fraction(card).map_or(Progress::Unknown, Progress::Part)
            }
            _ => Progress::Unknown,
        }
    }

    fn prepare_create_test(
        &mut self,
        id: JobId,
        archive: PathBuf,
        verification: CreateVerification,
        mut note: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let guarded = if let Some(originals) = verification.originals {
                let path = archive.clone();
                match cx.background_spawn(async move { CreatedArchive::capture(&path) }).await {
                    Ok(archive) => Some(VerifiedSources { originals, archive }),
                    Err(error) => {
                        note = Some(format!("The originals were kept because the created archive could not be checked. {error}"));
                        None
                    }
                }
            } else {
                None
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(parent) = this.jobs.cards.iter_mut().find(|card| card.id == id
                    && matches!(card.create_step, CreateStep::Preparing)) else { return };
                if verification.already_verified {
                    parent.create_step = guarded.map_or(CreateStep::Verified, CreateStep::OfferTrash);
                    parent.error = note;
                    cx.notify();
                    return;
                }
                parent.create_step = CreateStep::None;
                let show = Some(id) == this.jobs.shown;
                let close_when_done = parent.close_when_done;
                let launch = JobLaunch {
                    request: Request::Test(Test { archive }),
                    name: parent.name.clone(),
                    open_when_done: parent.open_when_done,
                    estimate: parent.estimate.map(|(entries, _)| (entries, 0)),
                    preferences: None,
                    trash: None,
                    create_step: CreateStep::Testing(guarded),
                };
                match this.start_card(launch, None, show, window, cx) {
                    Ok(test_id) => {
                        if let Some(test) = this.jobs.cards.iter_mut().find(|card| card.id == test_id) {
                            test.close_when_done = close_when_done;
                            test.error = note;
                        }
                    }
                    Err(error) => {
                        let message = format!("Could not start verification. The originals were kept. {error}");
                        if let Some(card) = this.jobs.cards.iter_mut().find(|card| card.id == id) {
                            card.error = Some(message.clone());
                        }
                        this.notice = Some(message);
                    }
                }
                cx.notify();
            });
        }).detach();
    }

    fn answer_source_trash(&mut self, yes: bool, window: &Window, cx: &mut Context<Self>) {
        let Some(card) = self.jobs.shown_mut() else {
            return;
        };
        if !matches!(card.create_step, CreateStep::OfferTrash(_)) {
            return;
        }
        let CreateStep::OfferTrash(guarded) = std::mem::take(&mut card.create_step) else {
            unreachable!()
        };
        if !yes {
            card.create_step = CreateStep::Verified;
            self.notice = Some("Archive verified. The originals were kept.".into());
            cx.notify();
            return;
        }
        let id = card.id;
        card.create_step = CreateStep::MovingSources;
        self.start_job_poll(window, cx);
        cx.spawn(async move |this, cx| {
            let (moved, outcome) = cx
                .background_spawn(async move {
                    let originals = &guarded.originals;
                    originals.move_checked(&guarded.archive, |path| {
                        #[cfg(windows)]
                        {
                            recycle_checked(path, originals.checked_root(path)?)
                        }
                        #[cfg(not(windows))]
                        trash_original(path)
                    })
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(card) = this.jobs.cards.iter_mut().find(|card| card.id == id) else {
                    return;
                };
                let any_moved = !moved.is_empty();
                for path in &moved {
                    this.recent.remove(path);
                }
                match outcome {
                    Ok(()) => {
                        card.create_step = CreateStep::SourcesMoved;
                        this.notice = Some(format!(
                            "Archive verified. Originals moved to {TRASH_DESTINATION}."
                        ));
                    }
                    Err(error) => {
                        card.create_step = CreateStep::None;
                        let lead = if any_moved {
                            format!(
                                "Moved {} original item(s) to {TRASH_DESTINATION} before stopping.",
                                moved.len()
                            )
                        } else {
                            "The originals were kept.".into()
                        };
                        let message = format!("{lead} {error}");
                        card.error = Some(message.clone());
                        this.notice = Some(message);
                    }
                }
                if any_moved {
                    this.write_state();
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn answer_trash(&mut self, yes: bool, window: &Window, cx: &mut Context<Self>) {
        let Some(card) = self.jobs.shown_mut() else {
            return;
        };
        if !matches!(card.trash, JobTrash::Ask(_)) {
            return;
        }
        let JobTrash::Ask(source) = std::mem::take(&mut card.trash) else {
            unreachable!("matched the Trash prompt");
        };
        let id = card.id;
        if yes {
            self.move_job_archive(id, source, window, cx);
        } else {
            self.notice = Some(format!("{} · Original archive kept", card.name));
        }
        cx.notify();
    }

    fn move_job_archive(
        &mut self,
        id: JobId,
        source: TrashSource,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(card) = self.jobs.cards.iter_mut().find(|card| card.id == id) else {
            return;
        };
        card.trash = JobTrash::Moving;
        self.start_job_poll(window, cx);
        cx.spawn(async move |this, cx| {
            let path = source.path().to_owned();
            let moved = cx
                .background_spawn(async move {
                    let file = source.checked_file().map_err(|error| error.to_string())?;
                    // macOS takes a path, not the verified descriptor.
                    #[cfg(target_os = "macos")]
                    let moved = {
                        drop(file);
                        crate::mac::trash(source.path())
                    };
                    #[cfg(target_os = "linux")]
                    let moved = ashpd::desktop::trash::trash_file(&file).await;
                    #[cfg(windows)]
                    let moved = recycle_checked(source.path(), file);
                    moved.map_err(|error| error.to_string())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(card) = this.jobs.cards.iter_mut().find(|card| card.id == id) else {
                    return;
                };
                match moved {
                    Ok(()) => {
                        card.trash = JobTrash::Moved;
                        this.notice = Some(format!("{} · Moved to {TRASH_DESTINATION}", card.name));
                        this.recent.remove(&path);
                        this.write_state();
                    }
                    Err(error) => {
                        card.trash = JobTrash::Off;
                        card.error = Some(format!(
                            "Could not move the archive to {TRASH_DESTINATION}. {error}"
                        ));
                        this.notice = card.error.clone();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn can_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.cancel_extraction_preparation(true, cx) {
            return false;
        }
        if self.jobs.busy() == 0 {
            if self.jobs.saving() {
                self.jobs.quit_after_save = true;
                return false;
            }
            return !self.defer_close_for_member(window, cx);
        }
        if self.jobs.asking_to_quit || self.jobs.quit_after_cancel {
            return false;
        }
        self.jobs.asking_to_quit = true;
        let prompt = window.prompt(
            gpui::PromptLevel::Warning,
            "Archive jobs are still running",
            Some("Stop the running jobs and quit xxtract?"),
            &["Keep running", "Stop jobs and quit"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let quit = prompt.await.is_ok_and(|answer| answer == 1);
            let _ = this.update_in(cx, |this, window, cx| {
                this.jobs.asking_to_quit = false;
                if !quit {
                    return;
                }
                if this.jobs.busy() == 0 {
                    if this.jobs.saving() {
                        this.jobs.quit_after_save = true;
                        return;
                    }
                    if !this.defer_close_for_member(window, cx) {
                        window.remove_window();
                    }
                    return;
                }
                this.jobs.quit_after_cancel = true;
                let active: Vec<_> = this
                    .jobs
                    .cards
                    .iter()
                    .filter(|card| card.active())
                    .map(|card| card.id)
                    .collect();
                for id in active {
                    this.cancel_job_by_id(id, cx);
                }
                cx.notify();
            });
        })
        .detach();
        false
    }

    pub(crate) fn cycle_jobs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self
            .jobs
            .cards
            .iter()
            .position(|card| Some(card.id) == self.jobs.shown)
        {
            self.jobs.shown = Some(self.jobs.cards[(index + 1) % self.jobs.cards.len()].id);
            self.capture_modal_focus(window, cx);
            self.focus_password(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn dismiss_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if self.dismiss_explorer_setup(window, cx) {
            return;
        }
        #[cfg(windows)]
        if self.checksum_dialog.take().is_some() {
            window.remove_window();
            return;
        }
        if self.edit_dialog.take().is_some() {
            self.restore_modal_focus(window, cx);
            cx.notify();
            return;
        }
        if self.close_settings(false, window, cx) {
            return;
        }
        if self.close_info_dialog(window, cx) {
            return;
        }
        if self.close_create_dialog(window, cx) {
            if self.desktop_flow.is_some() && self.create_dialog.is_none() {
                self.end_desktop(window, cx);
            }
            return;
        }
        if self.dismiss_convert(window, cx) {
            return;
        }
        if self.cancel_extraction_preparation(false, cx) {
            return;
        }
        if let Some(d) = self.extract_dialog.as_mut().filter(|d| d.creating_folder) {
            d.creating_folder = false;
            cx.notify();
            return;
        }
        if self.dismiss_password(window, cx) {
            return;
        }
        if self.desktop_flow.is_some() {
            self.end_desktop(window, cx);
            return;
        }
        self.extract_dialog = None;
        self.jobs.shown = None;
        self.restore_modal_focus(window, cx);
        cx.notify();
    }

    pub(crate) fn show_jobs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.jobs.shown = self
            .jobs
            .cards
            .iter()
            .find(|card| !card.stop_requested && card.view.pending_question.is_some())
            .or_else(|| self.jobs.cards.iter().rev().find(|card| card.active()))
            .or_else(|| {
                self.jobs
                    .cards
                    .iter()
                    .rev()
                    .find(|card| card.offers_trash())
            })
            .or_else(|| self.jobs.cards.last())
            .map(|card| card.id);
        if self.jobs.shown.is_some() {
            self.capture_modal_focus(window, cx);
            self.focus_password(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn cancel_job(&mut self, confirmed: bool, cx: &mut Context<Self>) {
        let Some(card) = self
            .jobs
            .shown_mut()
            .filter(|card| card.active() && !card.stop_requested)
        else {
            return;
        };
        if !confirmed && card.start.elapsed() >= Duration::from_secs(5) {
            card.confirm_cancel = true;
            cx.notify();
            return;
        }
        card.confirm_cancel = false;
        let id = card.id;
        self.cancel_job_by_id(id, cx);
    }

    fn cancel_job_by_id(&mut self, id: JobId, cx: &mut Context<Self>) {
        let Some(card) = self.jobs.cards.iter_mut().find(|card| card.id == id) else {
            return;
        };
        if matches!(card.create_step, CreateStep::Preparing) {
            card.create_step = CreateStep::None;
            card.confirm_cancel = false;
            card.error = Some("Verification cancelled. The originals were kept.".into());
            cx.notify();
            return;
        }
        if card.view.status().is_some() || card.stop_requested {
            return;
        }
        card.confirm_cancel = false;
        match self.jobs.runner.cancel(id) {
            Ok(()) => {
                card.mark_cancelling(cx);
                card.error = None;
            }
            Err(error) => card.error = Some(error.to_string()),
        }
        cx.notify();
    }

    fn answer_job(&mut self, answer: Answer, cx: &mut Context<Self>) {
        let Some(card) = self.jobs.shown().filter(|card| !card.stop_requested) else {
            return;
        };
        let Some(question) = &card.view.pending_question else {
            return;
        };
        let stopping = matches!(
            answer,
            Answer::Conflict {
                resolution: Resolution::Cancel,
                ..
            }
        );
        let result = self.jobs.runner.answer(card.id, question.id, answer);
        if let Some(card) = self.jobs.shown_mut() {
            if stopping && result.is_ok() {
                card.mark_cancelling(cx);
            }
            card.error = result.err().map(|e| e.to_string());
        }
        cx.notify();
    }

    fn resolve_conflict(&mut self, resolution: Resolution, cx: &mut Context<Self>) {
        let Some(card) = self.jobs.shown() else {
            return;
        };
        let scope = if card.apply_all.is_some_and(|id| {
            card.view
                .pending_question
                .as_ref()
                .is_some_and(|q| q.id == id)
        }) && resolution != Resolution::Cancel
        {
            Scope::Job
        } else {
            Scope::Item
        };
        self.answer_job(Answer::Conflict { resolution, scope }, cx);
    }

    pub(crate) fn render_job(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let card = self.jobs.shown()?;
        if card.is_cancelling() {
            return Some(self.progress_view(card, p, cx).into_any_element());
        }
        if let CreateStep::OfferTrash(sources) = &card.create_step {
            let count = sources.originals.paths().len();
            let body = div()
                .size_full()
                .flex()
                .flex_col()
                .p(px(16.))
                .gap(px(12.))
                .child(format!(
                    "The archive passed verification. Move {} original {} to {TRASH_DESTINATION}?",
                    fmt::count(count as u64),
                    if count == 1 { "item" } else { "items" }
                ))
                .child(
                    div()
                        .id("trash-source-list")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .font_family(p.mono)
                        .text_color(p.text_secondary)
                        .children(
                            sources
                                .originals
                                .paths()
                                .take(100)
                                .map(|path| div().child(display_path(path))),
                        )
                        .when(count > 100, |list| {
                            list.child(format!("… and {} more", fmt::count(count as u64 - 100)))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(button(
                            "trash-keep-originals",
                            "Keep originals",
                            Button::Default,
                            true,
                            p,
                            cx,
                            |this, w, cx| this.answer_source_trash(false, w, cx),
                        ))
                        .child(button(
                            "trash-move-originals",
                            MOVE_TO_TRASH,
                            Button::Danger,
                            true,
                            p,
                            cx,
                            |this, w, cx| this.answer_source_trash(true, w, cx),
                        )),
                );
            return Some(
                modal_frame(
                    self,
                    "trash-after-verification",
                    format!("Move verified originals to {TRASH_DESTINATION}?"),
                    (580., 255.),
                    body,
                    p,
                    cx,
                )
                .into_any_element(),
            );
        }
        if let JobTrash::Ask(source) = &card.trash {
            let body = div()
                .size_full()
                .p(px(16.))
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(format!(
                    "Extraction finished. Move the original archive to {TRASH_DESTINATION}?"
                ))
                .child(
                    div()
                        .text_color(p.text_secondary)
                        .child(display_path(source.path())),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(button(
                            "trash-keep",
                            "Keep archive",
                            Button::Default,
                            true,
                            p,
                            cx,
                            |this, w, cx| this.answer_trash(false, w, cx),
                        ))
                        .child(button(
                            "trash-confirm",
                            MOVE_TO_TRASH,
                            Button::Danger,
                            true,
                            p,
                            cx,
                            |this, w, cx| this.answer_trash(true, w, cx),
                        )),
                );
            return Some(
                modal_frame(
                    self,
                    "trash-after-extraction",
                    format!("Move archive to {TRASH_DESTINATION}?"),
                    (500., 220.),
                    body,
                    p,
                    cx,
                )
                .into_any_element(),
            );
        }
        if card.confirm_cancel {
            let (question, detail) = match card.operation {
                JobOperation::Extract => (
                    "Stop extracting?",
                    "Files already extracted are removed again where the disk allows it.",
                ),
                JobOperation::Decompress => ("Stop decompressing?", "The original will be kept."),
                JobOperation::Create => {
                    ("Stop creating the archive?", "The originals will be kept.")
                }
                JobOperation::Convert => (
                    "Stop converting the archive?",
                    "The original archive will be kept.",
                ),
                JobOperation::Edit => (
                    "Stop editing the archive?",
                    "The original archive will be kept.",
                ),
                JobOperation::Test => (
                    "Stop testing the archive?",
                    "The archive and originals will be kept.",
                ),
            };
            return Some(
                modal_frame(
                    self,
                    "cancel-extraction",
                    question,
                    (460., 180.),
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .p(px(16.))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(question))
                        .child(detail)
                        .child(div().flex_1())
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.))
                                .child(button(
                                    "continue-extract",
                                    "Continue",
                                    Button::Default,
                                    true,
                                    p,
                                    cx,
                                    |this, _, cx| {
                                        if let Some(card) = this.jobs.shown_mut() {
                                            card.confirm_cancel = false;
                                            cx.notify();
                                        }
                                    },
                                ))
                                .child(button(
                                    "stop-extract",
                                    "Stop extracting",
                                    Button::Danger,
                                    true,
                                    p,
                                    cx,
                                    |this, _, cx| this.cancel_job(true, cx),
                                )),
                        ),
                    p,
                    cx,
                )
                .into_any_element(),
            );
        }
        if let Some(question) = &card.view.pending_question {
            if matches!(question.kind, QuestionKind::Password { .. })
                && card.passwords.is_prompting()
            {
                return self.password_view(p, cx);
            }
            return Some(match &question.kind {
                QuestionKind::Conflict(conflict) => self
                    .conflict_view(card, question.id, conflict, p, cx)
                    .into_any_element(),
                QuestionKind::Confirmation {
                    action: kind,
                    path,
                    message,
                } => modal_frame(
                    self,
                    "engine-confirmation",
                    "Confirm operation",
                    (500., 220.),
                    div()
                        .size_full()
                        .p(px(16.))
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(message.clone())
                        .child(display_path(path))
                        .child(div().flex_1())
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.))
                                .child(button(
                                    "question-decline",
                                    if matches!(kind, Action::ReplaceArchive) {
                                        "Keep existing"
                                    } else {
                                        "Skip"
                                    },
                                    Button::Default,
                                    true,
                                    p,
                                    cx,
                                    |this, _, cx| {
                                        this.answer_job(Answer::Confirm { yes: false }, cx)
                                    },
                                ))
                                .child(button(
                                    "question-accept",
                                    if matches!(kind, Action::ReplaceArchive) {
                                        "Replace"
                                    } else {
                                        "Continue"
                                    },
                                    Button::Primary,
                                    true,
                                    p,
                                    cx,
                                    |this, _, cx| {
                                        this.answer_job(Answer::Confirm { yes: true }, cx)
                                    },
                                )),
                        ),
                    p,
                    cx,
                )
                .into_any_element(),
                _ => modal_frame(
                    self,
                    "unsupported-question",
                    "Unsupported engine question",
                    (500., 202.),
                    div()
                        .size_full()
                        .p(px(16.))
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child("This engine question is not supported by xxtract.")
                        .child(div().flex_1())
                        .child(div().flex().justify_end().gap(px(8.)).child(button(
                            "question-cancel",
                            "Cancel job",
                            Button::Danger,
                            true,
                            p,
                            cx,
                            |this, _, cx| this.cancel_job(true, cx),
                        ))),
                    p,
                    cx,
                )
                .into_any_element(),
            });
        }
        Some(self.progress_view(card, p, cx).into_any_element())
    }

    fn progress_view(&self, card: &JobCard, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let preparing_verification = matches!(card.create_step, CreateStep::Preparing);
        let skipped_password = card.skipped_password();
        let status = if preparing_verification {
            None
        } else {
            card.view.status()
        };
        let meter = &card.view.meter;
        let counts = card.view.counts(card.estimate);
        let bytes = fmt::size(counts.bytes_done);
        let progress_amount =
            if matches!(card.operation, JobOperation::Test) && counts.bytes_total.is_none() {
                format!(
                    "{} checked",
                    xt_core::integrity::item_count(counts.entries_done)
                )
            } else {
                counts.bytes_total.map_or_else(
                    || format!("{bytes} {}", card.operation.bytes_label()),
                    |total| format!("{bytes} of {}", fmt::size(total)),
                )
            };
        let phase = if card.is_cancelling() {
            "Cancelling…"
        } else if preparing_verification {
            "Preparing archive verification…"
        } else if matches!(
            card.create_step,
            CreateStep::Verified | CreateStep::MovingSources | CreateStep::SourcesMoved
        ) {
            "Archive verified"
        } else {
            status.map_or_else(|| meter.phase.label(), |status| card.status_label(status))
        };
        let phase_text: gpui::SharedString =
            if status == Some(Status::Succeeded) && card.test_target.is_some() {
                format!(
                    "All {} items OK",
                    fmt::count(card.view.result.as_ref().map_or(0, |result| result.entries))
                )
                .into()
            } else {
                phase.into()
            };
        let percent = if status == Some(Status::Succeeded) {
            Some(100)
        } else {
            counts.percent()
        };
        let progress = match status {
            Some(Status::Succeeded) => Progress::Complete,
            Some(Status::Failed) if skipped_password => Progress::Stopped,
            Some(Status::Failed | Status::Partial) => Progress::Error,
            Some(Status::Cancelled) => Progress::Stopped,
            None => Progress::Active,
        };
        let total = counts
            .entries_total
            .map(fmt::count)
            .unwrap_or_else(|| fmt::UNKNOWN.to_owned());
        let elapsed = card
            .view
            .result
            .as_ref()
            .map_or_else(|| card.start.elapsed(), |r| r.duration);
        let rate = meter
            .rate
            .filter(|rate| *rate > 0.)
            .map(|rate| format!("{}/s", fmt::size(rate as u64)))
            .unwrap_or_else(|| fmt::UNKNOWN.into());
        let title = format!("{} “{}”", card.operation.verb(), card.name);
        let location = if matches!(card.operation, JobOperation::Test) {
            display_path(&card.target)
        } else {
            format!("to {}", display_path(&card.target))
        };
        let limits = card
            .view
            .result
            .as_ref()
            .filter(|_| matches!(card.operation, JobOperation::Convert))
            .map(|r| {
                r.limitations
                    .iter()
                    .filter_map(|limit| match limit {
                        Limitation::NotStored { attribute, .. } => Some(attribute.label()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|limits| !limits.is_empty());
        let body = div()
            .id("extract-progress-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .id("extract-job-phase")
                    .role(Role::Status)
                    .aria_label(phase_text.clone())
                    .text_size(px(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(phase_text),
            )
            .child(div().text_color(p.text_secondary).child(location))
            .when_some(limits, |d, limits| {
                d.child(
                    div()
                        .id("convert-job-limitations")
                        .debug_selector(|| "convert-job-limitations".into())
                        .role(Role::Status)
                        .text_color(p.status_warn)
                        .child(format!(
                            "The output format cannot store {}.",
                            limits.join(", ")
                        )),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(progress_amount)
                    .child(rate),
            )
            .child(bb::progress(
                "extract-job-progress",
                card.operation.progress_label(),
                percent.unwrap_or(0) as f32 / 100.,
                progress,
                ProgressStyle {
                    thin: false,
                    show_text: percent.is_some(),
                },
                p,
            ))
            .child(
                div()
                    .flex()
                    .gap(px(1.))
                    .rounded(px(p.radius_card))
                    .overflow_hidden()
                    .bg(p.border_default)
                    .border_1()
                    .border_color(p.border_default)
                    .child(stat("Elapsed", duration(elapsed), p))
                    .child(stat(
                        "Remaining",
                        meter
                            .eta()
                            .map(duration)
                            .unwrap_or_else(|| fmt::UNKNOWN.into()),
                        p,
                    ))
                    .child(stat(
                        "Items",
                        format!("{} / {total}", fmt::count(meter.entries_done)),
                        p,
                    ))
                    .child(stat(
                        "Problems",
                        format!("{} · {}", card.view.problems(), card.view.warnings().len()),
                        p,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .font_family(p.mono)
                            .text_color(p.text_secondary)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .children(card.view.current_entry().map(display_path).map(|path| {
                                div()
                                    .id("extract-current-entry")
                                    .debug_selector(|| "extract-current-entry".into())
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(format!("Now  {path}"))
                            })),
                    )
                    .when(self.jobs.cards.len() > 1, |d| {
                        d.child(button(
                            "job-next",
                            "Next job",
                            Button::Ghost,
                            false,
                            p,
                            cx,
                            |this, w, cx| this.cycle_jobs(w, cx),
                        ))
                    })
                    .child(button(
                        "extract-log-toggle",
                        if card.log_visible {
                            "Hide log"
                        } else {
                            "Show log"
                        },
                        Button::Ghost,
                        false,
                        p,
                        cx,
                        |this, _, cx| {
                            if let Some(card) = this.jobs.shown_mut() {
                                card.log_visible = !card.log_visible;
                                cx.notify();
                            }
                        },
                    )),
            )
            .when(card.log_visible, |d| {
                let id = card.id;
                d.child(
                    div()
                        .id("extract-job-log")
                        .debug_selector(|| "extract-job-log".into())
                        .min_h(px(70.))
                        .flex_1()
                        .flex()
                        .flex_col()
                        .border_1()
                        .border_color(p.border_subtle)
                        .rounded(px(p.radius_card))
                        .p(px(10.))
                        .bg(p.bg_canvas)
                        .font_family(p.mono)
                        .text_size(px(11.5))
                        .child(
                            uniform_list(
                                "extract-job-log-lines",
                                card.view.log().len(),
                                cx.processor(move |this, range: std::ops::Range<usize>, _, _| {
                                    this.jobs
                                        .cards
                                        .iter()
                                        .find(|card| card.id == id)
                                        .map_or_else(Vec::new, |card| {
                                            range
                                                .filter_map(|i| card.view.log().get(i))
                                                .map(|line| log_row(line, p))
                                                .collect()
                                        })
                                }),
                            )
                            .track_scroll(&card.log_scroll)
                            .size_full(),
                        ),
                )
                .when_some(card.log_path.as_ref(), |d, path| {
                    let path = path.clone();
                    d.child(button(
                        "extract-full-log",
                        "Open full log",
                        Button::Ghost,
                        false,
                        p,
                        cx,
                        move |_, _, cx| {
                            open_path(&path, cx);
                        },
                    ))
                })
            })
            .when_some(
                card.view
                    .result
                    .as_ref()
                    .filter(|_| !skipped_password)
                    .and_then(|r| r.error.as_ref()),
                |d, error| {
                    let message = UserMessage::for_report(&card.archive, error);
                    let explanation = format!("{} {}", message.body, message.action);
                    d.child(
                        div()
                            .id("extract-result-error")
                            .debug_selector(|| "extract-result-error".into())
                            .text_color(p.error_text)
                            .child(message.body)
                            .when(status == Some(Status::Failed), |d| {
                                d.role(gpui::Role::Alert)
                                    .aria_label(explanation)
                                    .child(div().text_color(p.text_secondary).child(message.action))
                            }),
                    )
                },
            )
            .when(skipped_password, |d| d.child("Password entry skipped."))
            .when_some(card.error.as_ref(), |d, error| {
                d.child(div().text_color(p.error_text).child(error.clone()))
            })
            .when(
                status == Some(Status::Succeeded) && card.stop_requested,
                |d| {
                    d.child(
                        div()
                            .id("job-finished-before-stop")
                            .debug_selector(|| "job-finished-before-stop".into())
                            .role(Role::Status)
                            .text_color(p.text_secondary)
                            .child("This job finished before it could stop."),
                    )
                },
            )
            .when(matches!(card.trash, JobTrash::Moving), |d| {
                d.child(format!(
                    "Moving the original archive to {TRASH_DESTINATION}…"
                ))
            })
            .when(matches!(card.trash, JobTrash::Moved), |d| {
                d.child(format!("Original archive moved to {TRASH_DESTINATION}."))
            })
            .when(matches!(card.create_step, CreateStep::MovingSources), |d| {
                d.child(format!("Moving the originals to {TRASH_DESTINATION}…"))
            })
            .when(matches!(card.create_step, CreateStep::SourcesMoved), |d| {
                d.child(format!("Originals moved to {TRASH_DESTINATION}."))
            });
        let footer_view = if status.is_some() {
            footer(p)
                .child(div().flex_1())
                .when_some(
                    card.test_target
                        .as_ref()
                        .map(|target| target.tab)
                        .filter(|id| {
                            self.tabs
                                .iter()
                                .any(|tab| tab.id == *id && tab.session().is_some())
                        }),
                    |d, id| {
                        d.child(button(
                            "job-test-results",
                            "Test results…",
                            Button::Default,
                            true,
                            p,
                            cx,
                            move |this, window, cx| this.show_info(id, InfoPage::Test, window, cx),
                        ))
                    },
                )
                .when(
                    status == Some(Status::Partial)
                        && matches!(card.operation, JobOperation::Extract),
                    |d| {
                        d.child(button(
                            "extract-retry",
                            "Retry failed",
                            Button::Default,
                            true,
                            p,
                            cx,
                            |this, w, cx| {
                                if let Some(card) = this.jobs.shown()
                                    && let Some(request) = card
                                        .view
                                        .result
                                        .as_ref()
                                        .and_then(|r| r.retry(&card.request))
                                {
                                    this.launch_extraction(
                                        (
                                            JobLaunch {
                                                request,
                                                name: card.name.clone(),
                                                open_when_done: card.open_when_done,
                                                estimate: None,
                                                preferences: None,
                                                trash: None,
                                                create_step: CreateStep::None,
                                            },
                                            None,
                                        ),
                                        w,
                                        cx,
                                    );
                                }
                            },
                        ))
                    },
                )
                .when(self.standalone_has_next(), |d| {
                    d.child(button(
                        "desktop-next-job",
                        "Continue batch",
                        Button::Primary,
                        true,
                        p,
                        cx,
                        |this, w, cx| this.continue_standalone(w, cx),
                    ))
                })
                .when(self.standalone_has_summary(), |d| {
                    d.child(button(
                        "desktop-job-summary",
                        "Batch results",
                        Button::Default,
                        true,
                        p,
                        cx,
                        |this, window, cx| this.show_standalone_summary(window, cx),
                    ))
                })
                .when(
                    status == Some(Status::Succeeded)
                        && matches!(card.operation, JobOperation::Convert),
                    |d| {
                        let output = card.target.clone();
                        d.child(button(
                            "job-open-converted",
                            "Open archive",
                            Button::Default,
                            true,
                            p,
                            cx,
                            move |this, w, cx| {
                                this.dismiss_modal(w, cx);
                                let was_open = this.tabs.iter().any(|tab| tab.path == output);
                                this.open(output.clone(), cx);
                                if was_open {
                                    this.refresh(cx);
                                }
                            },
                        ))
                    },
                )
                .child(button(
                    "extract-result-folder",
                    "Open folder",
                    Button::Default,
                    true,
                    p,
                    cx,
                    |this, _, cx| {
                        if let Some(card) = this.jobs.shown() {
                            open_directory(&card.folder, cx);
                        }
                    },
                ))
                .child(button(
                    "extract-result-close",
                    "Close",
                    Button::Primary,
                    true,
                    p,
                    cx,
                    |this, w, cx| this.dismiss_modal(w, cx),
                ))
        } else {
            footer(p)
                .child(widgets::unavailable(
                    bb::button("extract-priority", "Priority ▾", Button::Disabled, false, p),
                    "Priority",
                    "xc does not support changing job priority.",
                ))
                .when(self.desktop_flow.is_none(), |d| {
                    d.child(checkbox(
                        "extract-close-when-done",
                        "Close when done",
                        card.close_when_done,
                        None,
                        p,
                        cx,
                        |this, _, cx| {
                            if let Some(card) = this.jobs.shown_mut() {
                                card.close_when_done = !card.close_when_done;
                                cx.notify();
                            }
                        },
                    ))
                })
                .child(div().flex_1())
                .when(self.desktop_flow.is_none(), |d| {
                    d.child(button(
                        "extract-background",
                        "Background",
                        Button::Default,
                        false,
                        p,
                        cx,
                        |this, w, cx| this.dismiss_modal(w, cx),
                    ))
                })
                .child(widgets::unavailable(
                    bb::button("extract-pause", "Pause", Button::Disabled, false, p),
                    "Pause",
                    "xc does not support pausing jobs.",
                ))
                .when_else(
                    card.is_cancelling(),
                    |d| {
                        d.child(widgets::unavailable(
                            bb::button("extract-job-cancel", "Cancel", Button::Disabled, false, p),
                            "Cancel",
                            "This job is already stopping.",
                        ))
                    },
                    |d| {
                        d.child(button(
                            "extract-job-cancel",
                            "Cancel",
                            Button::Danger,
                            false,
                            p,
                            cx,
                            |this, _, cx| this.cancel_job(false, cx),
                        ))
                    },
                )
        };
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .child(marked_title_bar(
                title.clone(),
                self.standalone_step().unwrap_or_default(),
                button(
                    "progress-close",
                    "×",
                    Button::Ghost,
                    false,
                    p,
                    cx,
                    |this, w, cx| this.dismiss_modal(w, cx),
                ),
                Some(if skipped_password {
                    p.status_warn
                } else {
                    progress_color(status, p)
                }),
                p,
            ))
            .child(body)
            .child(footer_view);
        modal_frame(
            self,
            "extract-progress-dialog",
            title,
            (720., 580.),
            content,
            p,
            cx,
        )
    }

    fn conflict_view(
        &self,
        card: &JobCard,
        id: QuestionId,
        conflict: &Conflict,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let scope = card.apply_all == Some(id);
        let file_name = conflict
            .path
            .file_name()
            .map(std::path::Path::new)
            .unwrap_or(&conflict.path);
        let keep_name = conflict
            .keep_both_name
            .file_name()
            .map(std::path::Path::new)
            .unwrap_or(&conflict.keep_both_name);
        let question = format!(
            "The folder already has {}. Which one do you want to keep?",
            display_path(file_name)
        );
        let keep_both = format!("Keep both saves the new one as {}", display_path(keep_name));
        let title_actions = div()
            .flex()
            .gap(px(6.))
            .when(self.jobs.cards.len() > 1, |d| {
                d.child(button(
                    "conflict-next-job",
                    "Next job",
                    Button::Ghost,
                    false,
                    p,
                    cx,
                    |this, w, cx| this.cycle_jobs(w, cx),
                ))
            })
            .child(button(
                "conflict-close",
                "×",
                Button::Ghost,
                false,
                p,
                cx,
                |this, w, cx| this.dismiss_modal(w, cx),
            ));
        let choices = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .child(button(
                "conflict-replace",
                "Replace",
                Button::Primary,
                true,
                p,
                cx,
                |this, _, cx| this.resolve_conflict(Resolution::Replace, cx),
            ))
            .child(button(
                "conflict-skip",
                "Skip",
                Button::Default,
                true,
                p,
                cx,
                |this, _, cx| this.resolve_conflict(Resolution::Skip, cx),
            ))
            .child(button(
                "conflict-keep-both",
                "Keep both",
                Button::Default,
                true,
                p,
                cx,
                |this, _, cx| this.resolve_conflict(Resolution::KeepBoth, cx),
            ))
            .child(button(
                "conflict-newer",
                "Replace if newer",
                Button::Default,
                true,
                p,
                cx,
                |this, _, cx| this.resolve_conflict(Resolution::ReplaceIfNewer, cx),
            ))
            .child(div().flex_1())
            .child(button(
                "conflict-stop",
                "Stop extracting",
                Button::Danger,
                true,
                p,
                cx,
                |this, _, cx| this.resolve_conflict(Resolution::Cancel, cx),
            ));
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .child(marked_title_bar(
                "Replace file?".into(),
                "Conflict",
                title_actions,
                Some(p.status_warn),
                p,
            ))
            .child(
                div()
                    .id("extract-conflict-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .px(px(20.))
                    .py(px(18.))
                    .gap(px(14.))
                    .child(
                        div()
                            .id("conflict-question")
                            .role(Role::Status)
                            .aria_label(question.clone())
                            .text_size(px(13.))
                            .text_color(p.text_secondary)
                            .child(question),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .child(file_card(conflict, &card.target, false, p))
                            .child(file_card(conflict, &card.target, true, p)),
                    )
                    .child(checkbox(
                        "extract-conflict-all",
                        "Do this for the other conflicts",
                        scope,
                        None,
                        p,
                        cx,
                        move |this, _, cx| {
                            if let Some(card) = this.jobs.shown_mut() {
                                card.apply_all = if scope { None } else { Some(id) };
                                cx.notify();
                            }
                        },
                    ))
                    .when_some(card.error.as_ref(), |d, error| {
                        d.child(div().text_color(p.error_text).child(error.clone()))
                    })
                    .child(div().flex_1())
                    .child(choices)
                    .child(
                        div()
                            .id("conflict-keep-both-name")
                            .role(Role::Status)
                            .aria_label(keep_both.clone())
                            .text_size(px(11.))
                            .text_color(p.text_dim)
                            .child(keep_both),
                    ),
            );
        modal_frame(
            self,
            "extract-conflict-dialog",
            "Replace file?",
            (640., 420.),
            content,
            p,
            cx,
        )
    }

    pub(crate) fn jobs_status(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        if self.jobs.cards.is_empty() {
            return None;
        }
        let active = self.jobs.busy();
        #[cfg(windows)]
        let waiting = self.jobs.cards.iter().any(JobCard::waiting_for_answer);
        #[cfg(not(windows))]
        let waiting = false;
        let (label, accessible_label) = if waiting {
            ("Needs attention".into(), "Archive jobs need attention")
        } else if active == 0 {
            ("Jobs".into(), "Archive jobs")
        } else {
            (format!("{active} running"), "Archive jobs")
        };
        Some(
            widgets::focusable_button(
                div()
                    .id("archive-jobs")
                    .debug_selector(move || {
                        if waiting {
                            "archive-jobs-attention"
                        } else {
                            "archive-jobs"
                        }
                        .into()
                    })
                    .h(px(18.))
                    .px(px(5.))
                    .flex()
                    .items_center()
                    .rounded(px(p.radius_control))
                    .bg(p.bg_control)
                    .child(label),
                accessible_label,
                p,
                action(cx, |this, w, cx| this.show_jobs(w, cx)),
            )
            .into_any_element(),
        )
    }
}

#[cfg(target_os = "macos")]
fn trash_original(path: &Path) -> std::io::Result<()> {
    crate::mac::trash(path).map_err(|error| {
        std::io::Error::other(format!(
            "Could not move {} to the Trash. {error}",
            display_path(path)
        ))
    })
}

#[cfg(target_os = "linux")]
fn trash_original(path: &Path) -> std::io::Result<()> {
    // GIO implements the Freedesktop Trash layout for files and directories.
    // Pass the path as a native argument and never fall back to deletion.
    let output = std::process::Command::new("gio")
        .arg("trash")
        .arg("--")
        .arg(path)
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "Could not move {} to the desktop Trash. {}",
            display_path(path),
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

#[cfg(windows)]
fn recycle_checked(path: &Path, checked: std::fs::File) -> std::io::Result<()> {
    use std::{fs, io};
    use xx_winapi::directory::{Directory, content::stamp_of};

    let proof = stamp_of(&checked)?;
    drop(checked);
    let (parent, leaf) = path
        .parent()
        .zip(path.file_name())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Expected a filesystem item"))?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let directory = Directory::open_verbatim(&fs::canonicalize(parent)?)?;
    directory.recycle_checked(leaf, proof)?;
    Ok(())
}

fn log_row(line: &LogLine, p: Palette) -> Div {
    let (tag, color) = match line.tag {
        LogTag::Ok => ("ok", p.progress_complete),
        LogTag::Error => ("error", p.error_text),
        LogTag::Warn => ("warn", p.status_warn),
        LogTag::Skip => ("skip", p.status_warn),
        LogTag::Info => ("info", p.text_muted),
        LogTag::Volume => ("vol", p.rate_up),
    };
    // Shape the tag and message as one monospaced line. The seven-column
    // prefix keeps the existing alignment without a second layout per row.
    let text = gpui::StyledText::new(format!("{tag:<7}{}", line.text)).with_highlights([(
        0..tag.len(),
        gpui::HighlightStyle {
            color: Some(color.into()),
            ..Default::default()
        },
    )]);
    div()
        .h(px(18.))
        .flex()
        .items_center()
        .child(div().min_w_0().flex_1().truncate().child(text))
}

fn file_card(
    conflict: &Conflict,
    target: &std::path::Path,
    incoming: bool,
    p: Palette,
) -> impl IntoElement {
    let state = if incoming {
        conflict.incoming
    } else {
        conflict.existing
    };
    let ext = conflict
        .path
        .extension()
        .filter(|name| !name.is_empty())
        .map(|name| {
            fmt::label(&name.to_string_lossy())
                .chars()
                .take(5)
                .collect::<String>()
                .to_uppercase()
        })
        .unwrap_or_else(|| "FILE".into());
    let size_comparison = match state.size.cmp(&conflict.existing.size) {
        std::cmp::Ordering::Greater => " · larger",
        std::cmp::Ordering::Less => " · smaller",
        std::cmp::Ordering::Equal => "",
    };
    let same_time = incoming
        && state.modified.is_some()
        && state.modified == conflict.existing.modified
        && state.size != conflict.existing.size;
    let location = if incoming {
        "From the archive"
    } else {
        "In the folder"
    };
    let size = fmt::size(state.size);
    let modified = state
        .modified
        .and_then(fmt::date)
        .unwrap_or_else(|| fmt::UNKNOWN.into());
    let accessible = format!(
        "{location}, {size}{size_comparison}. Modified {modified}.{}",
        if same_time {
            " Same date, different size."
        } else {
            ""
        }
    );
    let existing_path = (!incoming).then(|| display_path(&target.join(&conflict.path)));
    div()
        .id(("conflict-file", usize::from(incoming)))
        .role(Role::Group)
        .aria_label(accessible)
        .when_some(existing_path.as_ref(), |d, path| {
            d.aria_description(path.clone())
        })
        .flex_1()
        .min_w_0()
        .flex()
        .items_start()
        .gap(px(12.))
        .p(px(12.))
        .bg(if incoming { p.accent_tint } else { p.bg_chrome })
        .border_1()
        .border_color(if incoming {
            p.accent.opacity(0.35)
        } else {
            p.border_default
        })
        .rounded(px(p.radius_card))
        .child(
            div()
                .w(px(40.))
                .h(px(48.))
                .flex_none()
                .flex()
                .items_end()
                .justify_center()
                .pb(px(6.))
                .font_family(p.mono)
                .text_size(px(9.))
                .text_color(if incoming { p.accent_text } else { p.text_dim })
                .bg(p.bg_panel)
                .border_1()
                .border_color(if incoming {
                    p.accent.opacity(0.5)
                } else {
                    p.border_strong
                })
                .rounded(px(p.radius_control))
                .child(ext),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(caption(location, p).when(incoming, |d| d.text_color(p.accent_text)))
                .child(
                    div()
                        .flex()
                        .child(size)
                        .child(div().text_color(p.text_dim).child(size_comparison)),
                )
                .child(
                    div()
                        .text_color(p.text_muted)
                        .child(format!("Modified {modified}")),
                )
                .when_some(existing_path, |d, path| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .font_family(p.mono)
                            .text_color(p.text_dim)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(path),
                    )
                })
                .when(same_time, |d| {
                    d.child(div().flex().child(bb::chip(
                        "same-date",
                        "same date, different size",
                        bb::Tone::Cyan,
                        false,
                        p,
                    )))
                }),
        )
}

fn stat(label: &'static str, value: String, p: Palette) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(4.))
        .px(px(12.))
        .py(px(9.))
        .bg(p.bg_chrome)
        .child(crate::extract_view::label(label, p))
        .child(
            div()
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(value),
        )
}

fn progress_color(status: Option<Status>, p: Palette) -> gpui::Rgba {
    match status {
        Some(Status::Succeeded) => p.progress_complete,
        Some(Status::Failed | Status::Partial) => p.status_error,
        Some(Status::Cancelled) => p.status_warn,
        None => p.progress_active,
    }
}

fn duration(value: Duration) -> String {
    let seconds = value.as_secs();
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

pub(crate) fn open_directory(path: &std::path::Path, cx: &mut gpui::App) {
    #[cfg(windows)]
    open_windows_path(path, cx);
    #[cfg(not(windows))]
    if let Ok(url) = url::Url::from_directory_path(path) {
        cx.open_url(url.as_str());
    }
}

fn release_reservation(reservation: Option<DestinationReservation>, cx: &gpui::App) {
    if let Some(reservation) = reservation {
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = reservation.release() {
                    tracing::warn!(%error, "could not release an unused extraction folder");
                }
            })
            .detach();
    }
}

pub(crate) fn open_path(path: &Path, cx: &mut gpui::App) -> bool {
    #[cfg(all(windows, not(test)))]
    {
        open_windows_path(path, cx);
        true
    }
    #[cfg(any(not(windows), test))]
    if let Ok(url) = url::Url::from_file_path(path) {
        cx.open_url(url.as_str());
        true
    } else {
        false
    }
}

#[cfg(windows)]
fn open_windows_path(path: &Path, cx: &mut gpui::App) {
    let path = path.to_owned();
    cx.background_executor()
        .spawn(async move {
            if let Err(error) =
                std::path::absolute(&path).and_then(|path| xx_winapi::shell_item::open(&path))
            {
                tracing::debug!(%error, "could not open path in the Windows shell");
            }
        })
        .detach();
}
