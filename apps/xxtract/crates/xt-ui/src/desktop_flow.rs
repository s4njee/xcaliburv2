//! Standalone file-manager actions. An extraction batch enters one archive
//! at a time, using the same job, conflict, and password UI as the browser.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

use gpui::{AnyElement, ClipboardItem, Context, IntoElement, Role, Window, div, prelude::*};
use xt_core::{
    archive_output::{quick_archive_path, verified_quick_create},
    caps::unavailable_reason,
    engine::{
        archive::Format,
        browse::volumes::group_selection,
        cancel,
        diagnostics::Warning,
        job::{Request, Status, Test},
        questions::{OnConflict, Secret},
    },
    extraction::{ExtractOptions, Members},
    jobs::warning_text,
    messages::UserMessage,
    state::{ExtractPreferences, Store},
    stream::OpenedSource,
    trash::TrashPolicy,
};

use crate::{
    bb::Button,
    browser::Browser,
    extract_ui::{
        ExtractSource, Prepared as PreparedExtraction, archive_parent, display_path,
        prepare_locked_archive, prepare_stream_in_archive_folder, prepare_stream_job,
    },
    extract_view::{button, footer, modal_frame, title_bar},
    job_ui::{CreateStep, JobLaunch, open_directory},
    scale::px,
    theme::Palette,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DesktopAction {
    ExtractHere,
    ExtractToFolder,
    ExtractTo,
    Compress,
    CompressZip,
    CompressSevenZip,
    Test,
    #[cfg(windows)]
    Checksums,
}

impl DesktopAction {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::ExtractHere => "Extract here",
            Self::ExtractToFolder => "Extract to archive folder",
            Self::ExtractTo => "Extract to",
            Self::Compress | Self::CompressZip | Self::CompressSevenZip => "Add to archive",
            Self::Test => "Test archive",
            #[cfg(windows)]
            Self::Checksums => "SHA-256 checksums",
        }
    }

    pub(crate) fn window_size(self) -> (f32, f32) {
        match self {
            Self::ExtractHere
            | Self::ExtractToFolder
            | Self::Test
            | Self::CompressZip
            | Self::CompressSevenZip => (760., 620.),
            Self::ExtractTo => (920., 700.),
            Self::Compress => (920., 760.),
            #[cfg(windows)]
            Self::Checksums => (820., 580.),
        }
    }

    fn quick_format(self) -> Option<Format> {
        match self {
            Self::CompressZip => Some(Format::Zip),
            Self::CompressSevenZip => Some(Format::SevenZip),
            _ => None,
        }
    }
}

enum Phase {
    Preparing,
    Configuring,
    Working,
    PreparationFailed(String),
    PreparationCancelled,
    Result,
    BatchResult,
}

#[derive(Clone)]
struct Choices {
    preferences: ExtractPreferences,
    destination: PathBuf,
}

pub(crate) struct DesktopFlow {
    action: DesktopAction,
    remaining: VecDeque<PathBuf>,
    total: usize,
    current: usize,
    current_path: Option<PathBuf>,
    results: Vec<BatchEntry>,
    phase: Phase,
    choices: Option<Choices>,
    open_here_result: Option<PathBuf>,
    pub(crate) credential: Option<(PathBuf, Secret)>,
}

struct BatchEntry {
    path: PathBuf,
    destination: Option<PathBuf>,
    outcome: String,
    #[cfg(windows)]
    status: Status,
}

impl DesktopFlow {
    fn keeps_summary(&self) -> bool {
        self.total > 1
            && (cfg!(windows)
                || matches!(
                    self.action,
                    DesktopAction::ExtractToFolder | DesktopAction::Test
                ))
    }

    fn record(
        &mut self,
        #[cfg_attr(not(windows), allow(unused_variables))] status: Status,
        outcome: String,
        destination: Option<PathBuf>,
    ) {
        if self.keeps_summary()
            && let Some(path) = self.current_path.take()
        {
            self.results.push(BatchEntry {
                path,
                destination,
                outcome,
                #[cfg(windows)]
                status,
            });
        }
    }

    #[cfg(windows)]
    fn notify_batch_results(&self, window: &Window, cx: &mut Context<Browser>) {
        use crate::desktop_jobs_windows::{self, ResultLocation};

        let status = if self.results.len() == self.total
            && self
                .results
                .iter()
                .all(|entry| entry.status == Status::Succeeded)
        {
            Status::Succeeded
        } else if self
            .results
            .iter()
            .any(|entry| matches!(entry.status, Status::Succeeded | Status::Partial))
        {
            Status::Partial
        } else {
            return;
        };
        desktop_jobs_windows::completed(
            self.action.title(),
            status,
            ResultLocation::Batch(window.window_handle()),
            cx,
        );
    }
}

enum Prepared {
    NeedsOptions(ExtractSource, String, Option<PathBuf>),
    Job(Box<JobLaunch>),
}

impl Browser {
    pub(crate) fn begin_desktop(
        &mut self,
        action: DesktopAction,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(windows)]
        if action == DesktopAction::Checksums {
            self.begin_checksums(paths, window, cx);
            return;
        }
        let creating = action == DesktopAction::Compress || action.quick_format().is_some();
        let total = if creating { 1 } else { paths.len() };
        self.desktop_flow = Some(DesktopFlow {
            action,
            remaining: if creating {
                VecDeque::new()
            } else {
                paths.clone().into()
            },
            total,
            current: 0,
            current_path: None,
            results: Vec::new(),
            phase: Phase::Preparing,
            choices: None,
            open_here_result: None,
            credential: None,
        });
        self.capture_modal_focus(window, cx);
        if action == DesktopAction::Compress {
            if let Some(flow) = &mut self.desktop_flow {
                flow.phase = Phase::Configuring;
                flow.current = 1;
            }
            self.open_create_dialog(paths, window, cx);
            return;
        }
        if let Some(format) = action.quick_format() {
            if let Some(flow) = &mut self.desktop_flow {
                flow.current = 1;
            }
            let inputs = paths.clone();
            self.prepare_extraction(
                window,
                cx,
                move || prepare_quick_create(inputs, format).map(|job| (job, None)),
                move |this, window, cx, result| match result {
                    Ok((Some(job), _)) => {
                        if let Err(error) = this.launch_job(job, window, cx) {
                            this.desktop_preparation_failed(error);
                        }
                    }
                    Ok((None, _)) => {
                        if let Some(flow) = &mut this.desktop_flow {
                            flow.phase = Phase::Configuring;
                            window.resize(crate::window::standalone_size(920., 760.));
                        }
                        this.open_create_in_format(paths, format, true, window, cx);
                        this.browse_create_output(cx);
                    }
                    Err(error) => this.desktop_preparation_failed(error),
                },
            );
            return;
        }
        self.prepare_extraction(
            window,
            cx,
            move || {
                let paths = group_selection(paths).map_err(|error| error.to_string())?;
                let settings = if cfg!(test) {
                    None
                } else {
                    Store::discover().map(|store| store.load().0)
                };
                Ok(((paths, settings), None))
            },
            |this, window, cx, result| {
                let (paths, settings) = match result {
                    Ok(((paths, settings), _)) => (paths, settings),
                    Err(error) => {
                        this.desktop_preparation_failed(error);
                        return;
                    }
                };
                if let Some(flow) = &mut this.desktop_flow {
                    flow.total = paths.len();
                    flow.remaining = paths.into();
                }
                if let Some(saved) = settings {
                    this.extract_preferences = saved.settings.extract;
                    this.use_keyring = saved.settings.use_keyring;
                    this.recent = saved.recent;
                    this.favorites = saved.favorites;
                }
                this.advance_desktop(window, cx);
            },
        );
    }

    fn advance_desktop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(flow) = &mut self.desktop_flow else {
            return;
        };
        self.jobs.shown = None;
        let Some(path) = flow.remaining.pop_front() else {
            if flow.keeps_summary() {
                #[cfg(windows)]
                flow.notify_batch_results(window, cx);
                self.show_standalone_summary(window, cx);
                return;
            }
            self.end_desktop(window, cx);
            return;
        };
        flow.current += 1;
        flow.current_path = Some(path.clone());
        flow.phase = Phase::Preparing;
        let action = flow.action;
        let choices = flow.choices.clone();
        let conflicts = if cfg!(windows) {
            OnConflict::Ask
        } else {
            self.extract_preferences.conflicts
        };
        self.prepare_extraction(
            window,
            cx,
            move || prepare(path, action, choices, conflicts),
            move |this, window, cx, result| match result {
                Ok((Prepared::NeedsOptions(source, name, destination), _)) => {
                    if let Some(flow) = &mut this.desktop_flow {
                        flow.phase = Phase::Configuring;
                        window.resize(crate::window::standalone_size(920., 700.));
                    }
                    this.open_unselected_extract_options(source, name, destination, window, cx);
                }
                Ok((Prepared::Job(launch), reservation)) => {
                    if let Err(error) = this.launch_reserved_job((*launch, reservation), window, cx)
                    {
                        this.desktop_preparation_failed(error);
                    }
                }
                Err(error) => {
                    this.desktop_preparation_failed(error);
                    if action == DesktopAction::Test {
                        this.advance_desktop(window, cx);
                    }
                }
            },
        );
    }

    pub(crate) fn cancel_desktop_preparation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(flow) = self.desktop_flow.as_mut() else {
            return false;
        };
        flow.record(
            Status::Cancelled,
            "Cancelled during preparation".into(),
            None,
        );
        if flow.keeps_summary() {
            self.show_standalone_summary(window, cx);
        } else {
            flow.remaining.clear();
            flow.credential = None;
            flow.phase = Phase::PreparationCancelled;
        }
        true
    }

    fn desktop_preparation_failed(&mut self, error: String) {
        if let Some(flow) = &mut self.desktop_flow {
            flow.credential = None;
            flow.record(Status::Failed, format!("Failed · {error}"), None);
            flow.phase = Phase::PreparationFailed(error);
        }
    }

    pub(crate) fn standalone_job_started(
        &mut self,
        preferences: Option<(ExtractPreferences, PathBuf)>,
        window: &mut Window,
    ) {
        let Some(flow) = &mut self.desktop_flow else {
            return;
        };
        if let Some((preferences, destination)) = preferences {
            if flow.choices.is_none() && flow.action == DesktopAction::ExtractTo {
                flow.choices = Some(Choices {
                    preferences,
                    destination,
                });
            } else if flow.action == DesktopAction::ExtractHere && preferences.open_when_done {
                flow.open_here_result = Some(destination);
            }
        }
        // An Extract Here window already starts at the progress size.
        // Switch sizes when leaving an options form.
        if matches!(flow.phase, Phase::Configuring) {
            window.resize(crate::window::standalone_size(760., 620.));
        }
        flow.phase = Phase::Working;
    }

    /// Called only when the current job, verification, Trash handoff, and all
    /// terminal writes have finished. Never advance while a question is open.
    pub(crate) fn standalone_job_done(
        &mut self,
        status: Status,
        has_error: bool,
        stop_requested: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(flow) = self
            .desktop_flow
            .as_mut()
            .filter(|flow| matches!(flow.phase, Phase::Working))
        else {
            return;
        };
        let skipped_password = self
            .jobs
            .shown()
            .is_some_and(|card| card.skipped_password());
        if flow.keeps_summary()
            && let Some(card) = self.jobs.shown()
        {
            let result = card.view.result.as_deref();
            let warnings = result.map_or(card.view.warnings(), |result| result.warnings.as_slice());
            let skipped = result.is_some_and(|result| !result.skipped.is_empty());
            let prefix = match status {
                Status::Cancelled => "Cancelled",
                Status::Failed if skipped_password => "Skipped · Password entry declined",
                Status::Failed => "Failed",
                Status::Partial => "Partial result",
                Status::Succeeded if has_error => "Completed with an error",
                Status::Succeeded if stop_requested => "Completed before it could stop",
                Status::Succeeded if skipped => "Completed with skipped entries",
                Status::Succeeded if !warnings.is_empty() => "Completed with warnings",
                Status::Succeeded => "Completed",
            };
            let mut outcome = prefix.to_owned();
            let report = result
                .filter(|_| !skipped_password)
                .and_then(|result| result.error.as_ref());
            if let Some(error) = card
                .error
                .as_deref()
                .or_else(|| report.map(|error| error.message.as_str()))
            {
                outcome.push_str(" · ");
                outcome.push_str(&xt_core::fmt::label(error));
            }
            if let Some(member) = report
                .and_then(|error| error.member.as_deref())
                .or_else(|| card.view.test_interrupted_member())
            {
                outcome.push_str(" · Member ");
                outcome.push_str(&display_path(member));
            }
            if let Some(warning) = warnings
                .iter()
                .find(|warning| matches!(warning, Warning::AttributeNotStored { name, .. } if name == "Zone.Identifier"))
                .or_else(|| warnings.first())
            {
                outcome.push_str(" · ");
                outcome.push_str(&xt_core::fmt::label(&warning_text(warning)));
                if warnings.len() > 1 {
                    outcome.push_str(&format!(" ({} more)", warnings.len() - 1));
                }
            }
            let destination = (flow.action != DesktopAction::Test
                && matches!(status, Status::Succeeded | Status::Partial))
            .then(|| card.folder.clone());
            let summary_status =
                if status == Status::Succeeded && (has_error || skipped || !warnings.is_empty()) {
                    Status::Partial
                } else {
                    status
                };
            flow.record(summary_status, outcome, destination);
        }
        if status != Status::Succeeded || has_error || stop_requested {
            flow.credential = None;
            if status == Status::Cancelled || stop_requested {
                if flow.keeps_summary() {
                    flow.phase = Phase::BatchResult;
                    self.capture_modal_focus(window, cx);
                    cx.notify();
                    return;
                }
                flow.remaining.clear();
            } else if flow.keeps_summary()
                && (skipped_password || flow.action == DesktopAction::Test)
            {
                self.advance_desktop(window, cx);
                return;
            }
            flow.phase = Phase::Result;
            cx.notify();
            return;
        }
        if !flow.keeps_summary()
            && flow.remaining.is_empty()
            && matches!(
                flow.action,
                DesktopAction::ExtractToFolder | DesktopAction::Test
            )
        {
            flow.phase = Phase::Result;
            cx.notify();
            return;
        }
        if flow.remaining.is_empty()
            && let Some(destination) = flow
                .choices
                .as_ref()
                .filter(|choices| choices.preferences.open_when_done)
                .map(|choices| &choices.destination)
                .or(flow.open_here_result.as_ref())
            && !cfg!(test)
        {
            open_directory(destination, cx);
        }
        self.advance_desktop(window, cx);
    }

    pub(crate) fn standalone_has_next(&self) -> bool {
        self.desktop_flow.as_ref().is_some_and(|f| {
            !f.remaining.is_empty()
                && matches!(f.phase, Phase::PreparationFailed(_) | Phase::Result)
        })
    }

    pub(crate) fn standalone_has_summary(&self) -> bool {
        self.desktop_flow
            .as_ref()
            .is_some_and(DesktopFlow::keeps_summary)
    }

    #[cfg(test)]
    pub(crate) fn standalone_summary_visible(&self) -> bool {
        self.desktop_flow
            .as_ref()
            .is_some_and(|flow| matches!(flow.phase, Phase::BatchResult))
    }

    pub(crate) fn show_standalone_summary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(flow) = self.desktop_flow.as_mut() {
            flow.phase = Phase::BatchResult;
            flow.credential = None;
            self.jobs.shown = None;
            self.capture_modal_focus(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn standalone_destination_locked(&self) -> bool {
        self.desktop_flow
            .as_ref()
            .is_some_and(|flow| flow.choices.is_some())
    }

    pub(crate) fn standalone_can_choose_stream_folder(&self) -> bool {
        self.desktop_flow.as_ref().is_some_and(|flow| {
            flow.action == DesktopAction::ExtractTo && flow.total > 1 && flow.choices.is_none()
        })
    }

    pub(crate) fn standalone_step(&self) -> Option<String> {
        self.desktop_flow
            .as_ref()
            .filter(|f| f.total > 1)
            .map(|f| format!("Archive {} of {}", f.current, f.total))
    }

    pub(crate) fn continue_standalone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.standalone_has_next() {
            self.advance_desktop(window, cx);
        }
    }

    pub(crate) fn end_desktop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_close(window, cx) {
            self.desktop_flow = None;
            window.remove_window();
        }
    }

    pub(crate) fn render_desktop_flow(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let flow = self.desktop_flow.as_ref()?;
        if matches!(flow.phase, Phase::BatchResult) {
            let rows = flow
                .results
                .iter()
                .map(|row| {
                    (
                        row.path.as_path(),
                        row.outcome.as_str(),
                        row.destination.as_deref(),
                    )
                })
                .chain(
                    flow.remaining
                        .iter()
                        .map(|path| (path.as_path(), "Unstarted", None)),
                );
            let copy = rows
                .clone()
                .map(|(path, outcome, destination)| {
                    format!(
                        "{outcome}\t{}\t{}",
                        display_path(path),
                        destination.map(display_path).unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let list = div()
                .id("desktop-batch-results")
                .role(Role::List)
                .aria_label("Archive results")
                .flex_1()
                .overflow_y_scroll()
                .p(px(12.))
                .children(
                    rows.enumerate()
                        .map(|(index, (path, outcome, destination))| {
                            let archive = display_path(path);
                            let output = destination.map(display_path);
                            let result_label = match &output {
                                Some(folder) => {
                                    format!("{archive}. {outcome}. Output folder {folder}.")
                                }
                                None => format!("{archive}. {outcome}."),
                            };
                            div()
                                .id(("desktop-batch-row", index))
                                .role(Role::ListItem)
                                .aria_label(result_label)
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .py(px(4.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(archive.clone())
                                        .child(
                                            div()
                                                .text_color(p.text_secondary)
                                                .child(outcome.to_owned()),
                                        )
                                        .when_some(output, |row, folder| {
                                            row.child(
                                                div().text_color(p.text_secondary).child(folder),
                                            )
                                        }),
                                )
                                .when_some(destination.map(Path::to_owned), |row, path| {
                                    row.child(
                                        button(
                                            "desktop-batch-folder",
                                            "Open folder",
                                            Button::Default,
                                            true,
                                            p,
                                            cx,
                                            move |_, _, cx| open_directory(&path, cx),
                                        )
                                        .aria_label(format!("Open output folder for {archive}")),
                                    )
                                })
                        }),
                );
            let panel = div()
                .size_full()
                .flex()
                .flex_col()
                .child(title_bar(
                    "Batch results".into(),
                    "",
                    button(
                        "desktop-close-results-title",
                        "×",
                        Button::Ghost,
                        false,
                        p,
                        cx,
                        |this, window, cx| this.end_desktop(window, cx),
                    ),
                    p,
                ))
                .child(list)
                .child(
                    footer(p)
                        .child(button(
                            "desktop-copy-results",
                            "Copy details",
                            Button::Default,
                            true,
                            p,
                            cx,
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                            },
                        ))
                        .child(div().flex_1())
                        .child(button(
                            "desktop-close-results",
                            "Close",
                            Button::Primary,
                            true,
                            p,
                            cx,
                            |this, window, cx| this.end_desktop(window, cx),
                        )),
                );
            return Some(
                modal_frame(
                    self,
                    "desktop-batch",
                    "Batch results",
                    (663., 484.),
                    panel,
                    p,
                    cx,
                )
                .into_any_element(),
            );
        }
        let failure = match &flow.phase {
            Phase::PreparationFailed(error) => Some(error),
            _ => None,
        };
        let message = failure.cloned().unwrap_or_else(|| {
            if self.stopping_extraction_preparation() {
                "Cancelling preparation…".into()
            } else if matches!(flow.phase, Phase::PreparationCancelled) {
                "Extraction preparation cancelled.".into()
            } else {
                "Reading archive information…".into()
            }
        });
        let title = flow.action.title();
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .child(title_bar(
                title.into(),
                self.standalone_step().unwrap_or_default(),
                button(
                    "desktop-close-title",
                    "×",
                    Button::Ghost,
                    false,
                    p,
                    cx,
                    |this, w, cx| this.end_desktop(w, cx),
                ),
                p,
            ))
            .child(
                div()
                    .id("desktop-status")
                    .role(if failure.is_some() {
                        Role::Alert
                    } else {
                        Role::Status
                    })
                    .aria_label(message.clone())
                    .flex_1()
                    .p(px(18.))
                    .text_color(if failure.is_some() {
                        p.error_text
                    } else {
                        p.text_secondary
                    })
                    .child(message),
            )
            .child(
                footer(p)
                    .child(div().flex_1())
                    .when(failure.is_some() && self.standalone_has_summary(), |d| {
                        d.child(button(
                            "desktop-preparation-summary",
                            "Batch results",
                            Button::Default,
                            true,
                            p,
                            cx,
                            |this, window, cx| this.show_standalone_summary(window, cx),
                        ))
                    })
                    .child(button(
                        "desktop-close",
                        "Close",
                        Button::Default,
                        true,
                        p,
                        cx,
                        |this, w, cx| this.end_desktop(w, cx),
                    ))
                    .when(self.standalone_has_next(), |d| {
                        d.child(button(
                            "desktop-continue",
                            "Continue batch",
                            Button::Primary,
                            true,
                            p,
                            cx,
                            |this, w, cx| this.continue_standalone(w, cx),
                        ))
                    }),
            );
        Some(
            modal_frame(self, "desktop-flow", title, (520., 242.), content, p, cx)
                .into_any_element(),
        )
    }
}

fn prepare_quick_create(paths: Vec<PathBuf>, format: Format) -> Result<Option<JobLaunch>, String> {
    cancel::check().map_err(|err| err.to_string())?;
    let Some(output) = quick_archive_path(&paths, format).map_err(|err| err.to_string())? else {
        return Ok(None);
    };
    let name = display_path(output.file_name().map(Path::new).unwrap_or(&output));
    let request = verified_quick_create(paths, output, format).map_err(|err| err.to_string())?;
    Ok(Some(JobLaunch {
        request,
        name,
        open_when_done: false,
        estimate: None,
        preferences: None,
        trash: None,
        create_step: CreateStep::None,
    }))
}

fn prepare(
    path: PathBuf,
    action: DesktopAction,
    choices: Option<Choices>,
    conflicts: OnConflict,
) -> Result<PreparedExtraction<Prepared>, String> {
    cancel::check().map_err(|e| e.to_string())?;
    // "Here" means beside the entry the user selected in the file manager,
    // even when that entry is a symlink to an archive elsewhere.
    let path = std::path::absolute(&path).unwrap_or(path);
    let name = display_path(path.file_name().map(Path::new).unwrap_or(&path));
    if action == DesktopAction::Test {
        return Ok((
            Prepared::Job(Box::new(JobLaunch {
                request: Request::Test(Test { archive: path }),
                name,
                open_when_done: false,
                estimate: None,
                preferences: None,
                trash: None,
                create_step: CreateStep::None,
            })),
            None,
        ));
    }
    let source = match OpenedSource::open(&path) {
        Ok(source) => source,
        Err(error) if matches!(error.kind(), xt_core::engine::ErrorKind::PasswordRequired) => {
            if action == DesktopAction::ExtractTo && choices.is_none() {
                return Ok((
                    Prepared::NeedsOptions(ExtractSource::Locked(path), name, None),
                    None,
                ));
            }
            // The engine asks for the header password before writing entries.
            // A fresh wrapper keeps a blind Extract Here confined even without a listing.
            let (destination, conflicts, archive_folder) = choices.map_or_else(
                || (archive_parent(&path).to_owned(), OnConflict::Ask, true),
                |choices| {
                    (
                        choices.destination,
                        choices.preferences.conflicts,
                        choices.preferences.archive_folder,
                    )
                },
            );
            let options = ExtractOptions {
                destination,
                conflicts,
                archive_folder,
                members: Members::All,
                strip_top_directory: false,
            };
            return prepare_locked_archive(&path, name, options, None)
                .map(|(job, reservation)| (Prepared::Job(Box::new(job)), reservation));
        }
        Err(error) => return Err(UserMessage::for_error(&path, &error).body),
    };
    let session = match source {
        OpenedSource::Archive(session) => session,
        OpenedSource::Stream(stream) => {
            if action == DesktopAction::ExtractToFolder {
                return prepare_stream_in_archive_folder(stream, name, archive_parent(&path), None)
                    .map(|(job, reservation)| (Prepared::Job(Box::new(job)), reservation));
            }
            if action == DesktopAction::ExtractTo && choices.is_none() {
                return Ok((
                    Prepared::NeedsOptions(ExtractSource::Stream(stream), name, None),
                    None,
                ));
            }
            if let Some(choices) = &choices
                && choices.preferences.archive_folder
            {
                return prepare_stream_in_archive_folder(stream, name, &choices.destination, None)
                    .map(|(job, reservation)| (Prepared::Job(Box::new(job)), reservation));
            }
            let destination =
                choices.map_or_else(|| archive_parent(&path).to_owned(), |c| c.destination);
            if stream
                .output_exists(&stream.output_in(&destination))
                .map_err(|err| err.to_string())?
            {
                return Ok((
                    Prepared::NeedsOptions(ExtractSource::Stream(stream), name, Some(destination)),
                    None,
                ));
            }
            return prepare_stream_job(stream, name, destination, false, None)
                .map(|job| (Prepared::Job(Box::new(job)), None));
        }
    };
    if let Some(reason) = unavailable_reason(&session.support.extract) {
        return Err(format!("{name} · {reason}"));
    }
    if action == DesktopAction::ExtractTo && choices.is_none() {
        return Ok((
            Prepared::NeedsOptions(ExtractSource::Archive(session), name, None),
            None,
        ));
    }
    let (options, trash) = if let Some(choices) = choices {
        let p = choices.preferences;
        let trash = (p.trash != TrashPolicy::Never)
            .then(|| session.trash_source().map(|source| (p.trash, source)))
            .flatten();
        (
            ExtractOptions {
                destination: choices.destination,
                conflicts: p.conflicts,
                members: Members::All,
                archive_folder: p.archive_folder,
                strip_top_directory: p.strip_top_directory && session.has_single_top_directory(),
            },
            trash,
        )
    } else if action == DesktopAction::ExtractToFolder {
        (ExtractOptions::beside_in_archive_folder(&session), None)
    } else {
        let mut options = ExtractOptions::here(&session);
        options.conflicts = conflicts;
        (options, None)
    };
    let (request, reservation) = options
        .plan(&session)
        .map_err(|err| err.to_string())?
        .prepare_reserved()
        .map_err(|err| format!("{name} · {err}"))?;
    Ok((
        Prepared::Job(Box::new(JobLaunch {
            request,
            name,
            open_when_done: false,
            estimate: Some((session.info.entries, session.info.unpacked_size)),
            preferences: None,
            trash,
            create_step: CreateStep::None,
        })),
        reservation,
    ))
}
