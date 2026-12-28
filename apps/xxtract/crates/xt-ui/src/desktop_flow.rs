//! Standalone file-manager actions. An extraction batch enters one archive
//! at a time, using the same job, conflict, and password UI as the browser.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

use gpui::{AnyElement, Context, IntoElement, Role, Window, div, prelude::*};
use xt_core::{
    caps::unavailable_reason,
    engine::{
        cancel,
        job::Status,
        questions::{OnConflict, Secret},
    },
    extraction::{ExtractOptions, Members},
    messages::UserMessage,
    state::{ExtractPreferences, Store},
    stream::OpenedSource,
    trash::TrashPolicy,
};

use crate::{
    bb::Button,
    browser::Browser,
    extract_ui::{
        Prepared as PreparedExtraction, archive_parent, display_path, prepare_stream_job,
    },
    extract_view::{button, footer, modal_frame, title_bar},
    job_ui::{CreateStep, JobLaunch, open_directory},
    scale::px,
    theme::Palette,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DesktopAction {
    ExtractHere,
    ExtractTo,
    Compress,
}

impl DesktopAction {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::ExtractHere => "Extract here",
            Self::ExtractTo => "Extract to",
            Self::Compress => "Add to archive",
        }
    }

    pub(crate) fn window_size(self) -> (f32, f32) {
        match self {
            Self::ExtractHere => (760., 620.),
            Self::ExtractTo => (920., 700.),
            Self::Compress => (920., 760.),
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
    phase: Phase,
    choices: Option<Choices>,
    open_here_result: Option<PathBuf>,
    pub(crate) credential: Option<(PathBuf, Secret)>,
}

enum Prepared {
    NeedsOptions(OpenedSource, String, Option<PathBuf>),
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
        let total = if action == DesktopAction::Compress {
            1
        } else {
            paths.len()
        };
        self.desktop_flow = Some(DesktopFlow {
            action,
            remaining: if action == DesktopAction::Compress {
                VecDeque::new()
            } else {
                paths.clone().into()
            },
            total,
            current: 0,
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
        cx.spawn_in(window, async move |this, cx| {
            let settings = if cfg!(test) {
                None
            } else {
                cx.background_spawn(async { Store::discover().map(|store| store.load().0) })
                    .await
            };
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(saved) = settings {
                    this.extract_preferences = saved.settings.extract;
                    this.use_keyring = saved.settings.use_keyring;
                    this.recent = saved.recent;
                    this.favorites = saved.favorites;
                }
                this.advance_desktop(window, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn advance_desktop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(flow) = &mut self.desktop_flow else {
            return;
        };
        self.jobs.shown = None;
        let Some(path) = flow.remaining.pop_front() else {
            self.end_desktop(window, cx);
            return;
        };
        flow.current += 1;
        flow.phase = Phase::Preparing;
        let action = flow.action;
        let choices = flow.choices.clone();
        let conflicts = self.extract_preferences.conflicts;
        self.prepare_extraction(
            window,
            cx,
            move || prepare(path, action, choices, conflicts),
            |this, window, cx, result| match result {
                Ok(Prepared::NeedsOptions(source, name, destination)) => {
                    if let Some(flow) = &mut this.desktop_flow {
                        flow.phase = Phase::Configuring;
                        window.resize(crate::window::standalone_size(920., 700.));
                    }
                    this.open_unselected_extract_options(source, name, destination, window, cx);
                }
                Ok(Prepared::Job(launch)) => {
                    if let Err(error) = this.launch_job(*launch, window, cx) {
                        this.desktop_preparation_failed(error);
                    }
                }
                Err(error) => this.desktop_preparation_failed(error),
            },
        );
    }

    pub(crate) fn cancel_desktop_preparation(&mut self) -> bool {
        let Some(flow) = self.desktop_flow.as_mut() else {
            return false;
        };
        flow.remaining.clear();
        flow.credential = None;
        flow.phase = Phase::PreparationCancelled;
        true
    }

    fn desktop_preparation_failed(&mut self, error: String) {
        if let Some(flow) = &mut self.desktop_flow {
            flow.credential = None;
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
        if status != Status::Succeeded || has_error || stop_requested {
            flow.credential = None;
            if status == Status::Cancelled || stop_requested {
                flow.remaining.clear();
            }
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

    pub(crate) fn standalone_destination_locked(&self) -> bool {
        self.desktop_flow
            .as_ref()
            .is_some_and(|flow| flow.choices.is_some())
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
                    .role(Role::Status)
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
    let source =
        OpenedSource::open(&path).map_err(|err| UserMessage::for_error(&path, &err).body)?;
    let session = match source {
        OpenedSource::Archive(session) => session,
        OpenedSource::Stream(stream) => {
            if action == DesktopAction::ExtractTo && choices.is_none() {
                return Ok((
                    Prepared::NeedsOptions(OpenedSource::Stream(stream), name, None),
                    None,
                ));
            }
            let destination =
                choices.map_or_else(|| archive_parent(&path).to_owned(), |c| c.destination);
            if stream
                .output_exists(&stream.output_in(&destination))
                .map_err(|err| err.to_string())?
            {
                return Ok((
                    Prepared::NeedsOptions(OpenedSource::Stream(stream), name, Some(destination)),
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
            Prepared::NeedsOptions(OpenedSource::Archive(session), name, None),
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
