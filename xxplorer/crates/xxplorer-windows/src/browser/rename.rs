//! The Windows preview's checked inline and batch rename controls.

use super::{Browser, Location};
use gpui::{
    AnyElement, App, AppContext, Context, Entity, Focusable, IntoElement, KeyBinding, NoAction,
    Subscription, Window, actions, div, prelude::*, px,
};
use mkit::{
    button::{Button, Size, Variant},
    core::theme::Theme,
    dialog::{self, Dialog, OpenChanged},
    text_field::{self, TextField},
};
use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
use xx_core::{
    rename::{editable, stem_end_utf16},
    windows_listing::Row,
    windows_path::validate_new_name,
};
use xx_ops::windows::{
    Dir, PinnedDir,
    rename::{RenameChoice, RenameJob, RenameOutcome, RenameStamp, replace_name},
};

const INLINE: &str = "WindowsInlineRename";
const BATCH: &str = "WindowsBatchRename";
actions!(windows_rename, [AcceptRename, CancelRename]);

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys(text_field::default_key_bindings());
    cx.bind_keys(dialog::default_key_bindings());
    cx.bind_keys([
        KeyBinding::new("enter", AcceptRename, Some(INLINE)),
        KeyBinding::new("enter", AcceptRename, Some(BATCH)),
        KeyBinding::new("escape", CancelRename, Some(INLINE)),
        KeyBinding::new("escape", CancelRename, Some(BATCH)),
    ]);
    cx.bind_keys(
        [
            "alt-up",
            "f2",
            "shift-f10",
            "up",
            "down",
            "shift-up",
            "shift-down",
            "delete",
        ]
        .into_iter()
        .flat_map(|key| {
            [INLINE, BATCH].map(move |scope| KeyBinding::new(key, NoAction, Some(scope)))
        }),
    );
}

pub(super) enum Editor {
    Inline(Offer, Entity<TextField>),
    Batch(
        Vec<Offer>,
        [Entity<TextField>; 2],
        Entity<Dialog>,
        Subscription,
    ),
}

impl Editor {
    fn has_preedit(&self, cx: &App) -> bool {
        let marked = |field: &Entity<TextField>| field.read(cx).marked_utf16().is_some();
        match self {
            Self::Inline(_, field) => marked(field),
            Self::Batch(_, fields, _, _) => fields.iter().any(marked),
        }
    }
}

pub(super) struct Offer {
    index: usize,
    name: OsString,
    is_dir: bool,
    observed: RenameStamp,
}

#[derive(Clone)]
pub(super) struct PendingRename {
    path: PathBuf,
    jobs: PinnedDir,
    id: String,
    selection: Option<OsString>,
}

enum RunResult {
    Done(RenameOutcome, PendingRename),
    Preflight(io::Error),
    Pending(PendingRename, io::Error),
}

impl Browser {
    pub(super) fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mutation_busy() || self.editing_name() || self.selection.is_empty() {
            return;
        }
        if self.pending_rename().is_some() {
            self.creation_status = Some("Retry the pending rename before starting another".into());
            cx.notify();
            return;
        }
        let Some(folder) = self.creation_destination.clone() else {
            self.creation_status = Some("Rename needs a checked local folder".into());
            cx.notify();
            return;
        };
        if self.selection.len() > 512 {
            self.creation_status = Some("Select at most 512 items to rename".into());
            cx.notify();
            return;
        }
        let rows: Vec<_> = self
            .selection
            .iter()
            .filter_map(|&index| {
                self.rows()
                    .get(index)
                    .map(|row| (index, row.name.clone(), row.is_directory))
            })
            .collect();
        self.creation_status = Some("Checking selected names…".into());
        let work = cx.background_spawn(async move {
            let dir = folder.open()?;
            rows.into_iter()
                .map(|(index, name, is_dir)| {
                    let observed = dir.inspect_rename(&name)?;
                    Ok(Offer {
                        index,
                        name,
                        is_dir,
                        observed,
                    })
                })
                .collect::<io::Result<Vec<_>>>()
        });
        self.rename_offer = Some(cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.rename_offer = None;
                match result {
                    Ok(mut offers) if offers.len() == 1 => {
                        this.show_inline(offers.pop().unwrap(), window, cx)
                    }
                    Ok(offers) if !offers.is_empty() => this.show_batch(offers, window, cx),
                    Ok(_) => this.creation_status = None,
                    Err(error) => {
                        this.rename_problem(format!("Could not check selected names. {error}"), cx)
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn show_inline(&mut self, offer: Offer, window: &mut Window, cx: &mut Context<Self>) {
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx)
                .with_label("New name")
                .with_placeholder("New name");
            if let Some(name) = editable(&offer.name) {
                field.set_value(name, cx);
                field.select_utf16(0..stem_end_utf16(name, offer.is_dir));
            }
            field
        });
        self.creation_status = Some("Enter to rename · Esc to cancel".into());
        self.scroll
            .scroll_to_item(offer.index, gpui::ScrollStrategy::Nearest);
        focus_field(field.clone(), window);
        self.rename_editor = Some(Editor::Inline(offer, field));
    }

    fn show_batch(&mut self, offers: Vec<Offer>, window: &mut Window, cx: &mut Context<Self>) {
        let theme = *cx.global::<Theme>();
        let gap = px(theme.spacing.small);
        let count = offers.len();
        let labels = ["Find", "Replace with"];
        let fields = labels.map(|label| cx.new(|cx| TextField::new(cx).with_label(label)));
        let field_gap = px(theme.spacing.xsmall);
        let initial = fields[0].clone();
        let stops = fields
            .iter()
            .map(|field| field.read(cx).focus_handle(cx))
            .collect();
        let apply = cx.weak_entity();
        let cancel = apply.clone();
        let shown = fields.clone();
        let dialog = cx.new(move |cx| {
            let mut dialog = Dialog::with_content(format!("Rename {count} items"), move || {
                let apply_button = apply.clone();
                let close_button = cancel.clone();
                let apply_key = apply.clone();
                let cancel_key = cancel.clone();
                div()
                    .id("windows-batch-rename-form")
                    .key_context(BATCH)
                    .on_action(move |_: &AcceptRename, window, cx| {
                        let _ = apply_key.update(cx, |view, cx| view.submit_rename(window, cx));
                    })
                    .on_action(move |_: &CancelRename, window, cx| {
                        let _ =
                            cancel_key.update(cx, |view, cx| view.cancel_rename_key(window, cx));
                    })
                    .flex()
                    .flex_col()
                    .gap(gap)
                    .children(labels.into_iter().zip(shown.iter().cloned()).map(
                        |(label, field)| {
                            div()
                                .flex()
                                .flex_col()
                                .gap(field_gap)
                                .child(super::appearance::Hint(label.into(), true))
                                .child(field)
                        },
                    ))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(gap)
                            .child(
                                Button::new("Cancel")
                                    .id(0)
                                    .variant(Variant::Outline)
                                    .on_activate(move |window, cx| {
                                        let _ = close_button
                                            .update(cx, |view, cx| view.close_rename(window, cx));
                                    }),
                            )
                            .child(Button::new("Rename").id(1).on_activate(move |window, cx| {
                                let _ = apply_button
                                    .update(cx, |view, cx| view.submit_rename(window, cx));
                            })),
                    )
            })
            .focus_stops(stops);
            dialog.set_open(true, cx);
            dialog
        });
        let closed = cx.subscribe_in(
            &dialog,
            window,
            |view, _, state: &OpenChanged, window, cx| {
                if !state.0 {
                    view.close_rename(window, cx);
                }
            },
        );
        self.creation_status = None;
        self.rename_editor = Some(Editor::Batch(offers, fields, dialog, closed));
        focus_field(initial, window);
    }

    pub(super) fn inline_editor(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Editor::Inline(offer, field)) = &self.rename_editor else {
            return None;
        };
        (offer.index == index).then(|| {
            div()
                .id("windows-inline-rename")
                .key_context(INLINE)
                .min_w_0()
                .flex_1()
                .on_action(
                    cx.listener(|view, _: &AcceptRename, window, cx| {
                        view.submit_rename(window, cx)
                    }),
                )
                .on_action(cx.listener(|view, _: &CancelRename, window, cx| {
                    view.cancel_rename_key(window, cx)
                }))
                .child(field.clone())
                .into_any_element()
        })
    }

    pub(super) fn batch_editor(&self) -> Option<Entity<Dialog>> {
        match &self.rename_editor {
            Some(Editor::Batch(_, _, dialog, _closed)) => Some(dialog.clone()),
            _ => None,
        }
    }

    fn cancel_rename_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .rename_editor
            .as_ref()
            .is_some_and(|editor| editor.has_preedit(cx))
        {
            // The OS gets first say on Escape while a candidate is being edited.
            cx.propagate();
        } else {
            self.close_rename(window, cx);
        }
    }

    fn close_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.renaming {
            self.rename_editor = None;
            self.creation_status = None;
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    fn rename_problem(&mut self, message: String, cx: &mut Context<Self>) {
        if let Some(Editor::Batch(_, [_, replacement], _, _)) = &self.rename_editor {
            replacement.update(cx, |field, cx| {
                field.set_validation_message(Some(message.clone()));
                cx.notify();
            });
        }
        self.creation_status = Some(message);
        cx.notify();
    }

    fn submit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming {
            return;
        }
        let Some(editor) = &self.rename_editor else {
            return;
        };
        if editor.has_preedit(cx) {
            // Never send a marked (uncommitted) name to the checked rename engine.
            // Leave Enter available to the native IME.
            cx.propagate();
            return;
        }
        let choices = match editor {
            Editor::Inline(offer, field) => {
                let target = field.read(cx).text();
                if OsStr::new(target) == offer.name {
                    self.close_rename(window, cx);
                    return;
                }
                vec![offer.choice(target.into())]
            }
            Editor::Batch(offers, [find, replace], _, _) => {
                let find = find.read(cx).text();
                if find.is_empty() {
                    self.rename_problem("Enter text to find".into(), cx);
                    return;
                }
                let replacement = replace.read(cx).text();
                offers
                    .iter()
                    .filter_map(|offer| {
                        replace_name(&offer.name, find, replacement)
                            .map(|target| offer.choice(target))
                    })
                    .collect()
            }
        };
        if choices.is_empty() {
            self.rename_problem("No filenames would change".into(), cx);
            return;
        }
        if let Some(error) = choices
            .iter()
            .find_map(|choice| validate_new_name(&choice.target).err())
        {
            self.rename_problem(format!("Invalid new name. {error}"), cx);
            return;
        }
        let Some(destination) = self.creation_destination.clone() else {
            return;
        };
        let Some(path) = self.location.path().map(std::path::Path::to_path_buf) else {
            return;
        };
        let start = path.clone();
        self.renaming = true;
        self.creation_status = Some("Renaming…".into());
        let work = cx.background_spawn(async move {
            let prepare = || -> io::Result<_> {
                let jobs = jobs_folder(true)?;
                let pending = PendingRename {
                    path,
                    jobs: jobs.pin()?,
                    id: next_id()?,
                    selection: choices.first().map(|choice| choice.target.clone()),
                };
                let job = RenameJob::begin(&jobs, &pending.id, &destination.open()?, &choices)?;
                Ok((pending, job))
            };
            match prepare() {
                Ok((pending, mut job)) => complete(pending, job.resume(|_| Ok(()))),
                Err(error) => RunResult::Preflight(error),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.renamed(result, start, window, cx)
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn pending_rename(&self) -> Option<&PendingRename> {
        self.pending_renames
            .iter()
            .find(|entry| Some(entry.path.as_path()) == self.location.path())
    }

    pub(super) fn rename_retry_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        self.pending_rename()?;
        let view = cx.weak_entity();
        Some(
            Button::new("Retry rename")
                .id(3)
                .size(Size::Small)
                .variant(Variant::Outline)
                .disabled(self.renaming)
                .on_activate(move |window, cx| {
                    let _ = view.update(cx, |view, cx| view.retry_rename(window, cx));
                }),
        )
    }

    fn retry_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mutation_busy() {
            return;
        }
        let Some(pending) = self.pending_rename().cloned() else {
            return;
        };
        let start = pending.path.clone();
        self.renaming = true;
        self.creation_status = Some("Retrying rename…".into());
        let work = cx.background_spawn(async move {
            let result = pending
                .jobs
                .open()
                .and_then(|jobs| RenameJob::open(&jobs, &pending.id))
                .and_then(|mut job| job.resume(|_| Ok(())));
            complete(pending, result)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.renamed(result, start, window, cx)
            });
        })
        .detach();
        cx.notify();
    }

    fn renamed(
        &mut self,
        result: RunResult,
        start: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.renaming = false;
        let here = self.location.path() == Some(start.as_path());
        match result {
            RunResult::Preflight(error) if here => {
                self.rename_problem(format!("Could not rename. {error}"), cx)
            }
            RunResult::Preflight(_) => (),
            RunResult::Done(outcome, job) => {
                self.pending_renames.retain(|entry| !entry.same_job(&job));
                if here {
                    self.close_rename(window, cx);
                    self.navigate(Location::Folder(start), cx);
                    self.pending_selection = job.selection;
                    let what = if outcome.renamed == 1 {
                        "1 item".into()
                    } else {
                        format!("{} items", outcome.renamed)
                    };
                    self.creation_status = Some(match outcome.cleanup_error {
                        Some(error) => format!(
                            "Renamed {what}. Could not clean up the staging folder. {error}"
                        ),
                        None => format!("Renamed {what}"),
                    });
                }
            }
            RunResult::Pending(pending, error) => {
                self.pending_renames
                    .retain(|entry| !entry.same_job(&pending));
                self.pending_renames.push(pending);
                if here {
                    self.close_rename(window, cx);
                    self.navigate(Location::Folder(start), cx);
                    self.creation_status = Some(format!("Rename paused. {error}"));
                }
            }
        }
        cx.notify();
    }
}

impl Offer {
    fn choice(&self, target: OsString) -> RenameChoice {
        RenameChoice {
            source: self.name.clone(),
            target,
            observed: self.observed,
        }
    }
}

fn complete(pending: PendingRename, result: io::Result<RenameOutcome>) -> RunResult {
    match result {
        Ok(outcome) => RunResult::Done(outcome, pending),
        Err(error) => RunResult::Pending(pending, error),
    }
}

fn focus_field(field: Entity<TextField>, window: &mut Window) {
    window.on_next_frame(move |window, _| {
        window.on_next_frame(move |window, cx| window.focus(&field.read(cx).focus_handle(cx), cx));
    });
}

fn jobs_folder(create: bool) -> io::Result<Dir> {
    let jobs = xx_core::dirs::windows::jobs_dir()?;
    let app = jobs.parent().expect("jobs has an application directory");
    let base = Dir::open_absolute(app.parent().expect("application has a Known Folder parent"))?;
    let child = |dir: &Dir, name: &OsStr| {
        if !create {
            return dir.open_dir(name);
        }
        match dir.claim_folder(name) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => dir.open_dir(name),
            result => result,
        }
    };
    let app = child(&base, app.file_name().expect("literal application name"))?;
    child(&app, jobs.file_name().expect("literal jobs name"))
}

impl PendingRename {
    pub(super) fn same_job(&self, other: &Self) -> bool {
        self.jobs == other.jobs && self.id == other.id && self.path == other.path
    }
}

/// Probe only stage-shaped rows in the actual browsed folder. Unrecognized or
/// inaccessible stages stay visible instead of hiding anything on a naming convention alone.
pub(super) fn discover_pending(
    path: &Path,
    folder: &PinnedDir,
    rows: &mut Vec<Row>,
) -> Vec<PendingRename> {
    if !rows
        .iter()
        .any(|row| row.can_enter() && RenameJob::candidate_id(&row.name).is_some())
    {
        return Vec::new();
    }
    let Ok(jobs) = jobs_folder(false) else {
        return Vec::new();
    };
    let Ok(pin) = jobs.pin() else {
        return Vec::new();
    };
    let mut pending = Vec::new();
    rows.retain(|row| {
        let Some(id) = RenameJob::candidate_id(&row.name).filter(|_| row.can_enter()) else {
            return true;
        };
        let selection = RenameJob::open(&jobs, id).and_then(|job| job.pending_selection(folder));
        let Ok(Some(selection)) = selection else {
            return true;
        };
        pending.push(PendingRename {
            path: path.to_owned(),
            jobs: pin.clone(),
            id: id.to_owned(),
            selection: Some(selection),
        });
        false
    });
    pending
}

fn next_id() -> io::Result<String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_millis();
    let pid = std::process::id();
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    Ok(format!("{pid:x}-{millis:x}-{counter:x}"))
}
