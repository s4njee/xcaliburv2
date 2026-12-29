//! Job-scoped password prompts. Only an explicitly saved, verified password
//! reaches the platform credential store.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, Context, Entity, Focusable, IntoElement, Role, Subscription, Window, div,
    prelude::*,
};
use xt_core::engine::{
    ErrorKind,
    job::{JobId, JobResult, Status},
    questions::{Answer, QuestionId, QuestionKind, Secret},
};

use crate::{
    bb::{self, Button, Dot},
    browser::Browser,
    extract_ui::display_path,
    extract_view::{button, checkbox, footer, modal_frame, title_bar},
    job_ui::JobOperation,
    keyring::{self, ArchiveKey},
    password_input::{Changed, PasswordInput, Submit},
    scale::px,
    theme::Palette,
    widgets,
};

const STORE_UNAVAILABLE: &str = if cfg!(windows) {
    "Windows Credential Manager is not available for this prompt."
} else {
    "The desktop keyring is not available for this prompt."
};

#[derive(Default)]
pub(crate) struct PasswordFlow {
    prompt: Option<Prompt>,
    batch: Option<(PathBuf, Secret)>,
    inherited_archive: Option<PathBuf>,
    skipped: bool,
    terminal_synced: bool,
    store: Vec<Save>,
    pub(crate) writing: bool,
}

struct Save {
    archive: PathBuf,
    key: ArchiveKey,
    password: Secret,
}

struct Prompt {
    id: QuestionId,
    archive: PathBuf,
    member: Option<PathBuf>,
    attempt: u32,
    field: Entity<PasswordInput>,
    batch: bool,
    save: bool,
    answered: bool,
    key: Option<ArchiveKey>,
    managing: Option<Management>,
    _subscriptions: [Subscription; 2],
}

#[derive(Clone, Copy)]
enum Management {
    Loading,
    Count(usize),
    Failed,
}

impl PasswordFlow {
    fn clear_prompt(&mut self, cx: &mut Context<Browser>) {
        if let Some(prompt) = self.prompt.take() {
            prompt.field.update(cx, |field, cx| drop(field.take(cx)));
        }
    }

    pub(crate) fn is_prompting(&self) -> bool {
        self.prompt.is_some()
    }

    pub(crate) fn was_skipped(&self, result: &JobResult) -> bool {
        self.skipped
            && result.status == Status::Failed
            && result.written.is_empty()
            && result.failed.is_empty()
            && result.error.as_ref().is_some_and(|error| {
                matches!(
                    error.kind,
                    ErrorKind::PasswordRequired | ErrorKind::WrongPassword
                )
            })
    }

    pub(crate) fn clear_before_cancel(&mut self, cx: &mut Context<Browser>) {
        self.clear_prompt(cx);
        self.batch = None;
        self.inherited_archive = None;
        self.store.clear();
    }
}

impl Browser {
    pub(crate) fn clear_keyring_choices(&mut self) {
        for card in &mut self.jobs.cards {
            let flow = &mut card.passwords;
            flow.store.clear();
            if let Some(prompt) = &mut flow.prompt {
                prompt.key = None;
                prompt.save = false;
                prompt.managing = None;
            }
        }
    }

    /// Called after each drain, before moving on to the next poll or closing
    /// the window. Lookups and writes stay off the UI thread.
    pub(crate) fn sync_password_flows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut lookups = Vec::new();
        let mut stores = Vec::new();
        for card in &mut self.jobs.cards {
            if card.is_cancelling() {
                continue;
            }
            let flow = &mut card.passwords;
            if let Some(status) = card.view.status() {
                if std::mem::replace(&mut flow.terminal_synced, true) {
                    continue;
                }
                flow.clear_prompt(cx);
                let reusable = flow.batch.take();
                let success = status == Status::Succeeded
                    && card
                        .view
                        .result
                        .as_ref()
                        .is_some_and(|r| r.skipped.is_empty());
                if let Some(batch) = &mut self.desktop_flow {
                    if success {
                        if reusable.is_some() {
                            batch.credential = reusable;
                        }
                    } else {
                        batch.credential = None;
                    }
                }
                flow.inherited_archive = None;
                let store = std::mem::take(&mut flow.store);
                if self.use_keyring
                    && keyring::UNAVAILABLE.is_none()
                    && success
                    && !store.is_empty()
                {
                    flow.writing = true;
                    stores.push((card.id, store));
                }
                continue;
            }
            let Some(question) = &card.view.pending_question else {
                flow.clear_prompt(cx);
                continue;
            };
            let QuestionKind::Password {
                archive,
                member,
                attempt,
                ..
            } = &question.kind
            else {
                flow.clear_prompt(cx);
                continue;
            };
            if flow
                .prompt
                .as_ref()
                .is_some_and(|prompt| prompt.id == question.id)
            {
                continue;
            }
            flow.clear_prompt(cx);
            flow.skipped = false;
            // A subsequent question for the same archive may be for an
            // independently encrypted member. Persist only the last
            // explicitly chosen password that survives verification.
            flow.store.retain(|candidate| &candidate.archive != archive);
            if *attempt > 1
                && flow
                    .batch
                    .as_ref()
                    .is_some_and(|(origin, _)| origin == archive)
            {
                flow.batch = None;
            }
            if *attempt > 1 && flow.inherited_archive.as_ref() == Some(archive) {
                flow.inherited_archive = None;
                if let Some(batch) = &mut self.desktop_flow {
                    batch.credential = None;
                }
            }
            let field = cx.new(PasswordInput::new);
            let job = card.id;
            let id = question.id;
            let change = cx.subscribe(&field, |this, _, _: &Changed, cx| {
                if let Some(card) = this.jobs.shown_mut() {
                    card.error = None;
                }
                cx.notify();
            });
            let submit = cx.subscribe(&field, move |this, _, _: &Submit, cx| {
                if this.jobs.shown == Some(job) {
                    this.submit_password(cx);
                }
            });
            if self.jobs.shown == Some(job) {
                window.focus(&field.read(cx).focus_handle(cx), cx);
            }
            flow.prompt = Some(Prompt {
                id,
                archive: archive.clone(),
                member: member.clone(),
                attempt: *attempt,
                field,
                batch: true,
                save: false,
                answered: false,
                key: None,
                managing: None,
                _subscriptions: [change, submit],
            });
            lookups.push((job, id, archive.clone(), *attempt == 1));
        }
        let lookup_keyring = self.use_keyring && keyring::UNAVAILABLE.is_none() && !cfg!(test);
        for (job, id, archive, try_saved) in lookups {
            cx.spawn(async move |this, cx| {
                let found = if lookup_keyring {
                    cx.background_spawn(async move { keyring::lookup(&archive, try_saved).await })
                        .await
                } else {
                    None
                };
                let _ = this.update(cx, |this, cx| {
                    this.password_lookup_ready(job, id, found, cx)
                });
            })
            .detach();
        }
        for (job, credentials) in stores {
            cx.spawn(async move |this, cx| {
                let saved = cx
                    .background_spawn(async move {
                        let mut all = true;
                        for candidate in credentials {
                            all &= keyring::store(candidate.key, candidate.password).await;
                        }
                        all
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if let Some(card) = this.jobs.cards.iter_mut().find(|card| card.id == job) {
                        card.passwords.writing = false;
                        if !saved {
                            card.error = Some(
                                if cfg!(windows) {
                                    "Could not save the password in Windows Credential Manager."
                                } else {
                                    "Could not save the password to the desktop keyring."
                                }
                                .into(),
                            );
                            this.notice = card.error.clone();
                        }
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    fn password_lookup_ready(
        &mut self,
        job: JobId,
        id: QuestionId,
        found: Option<keyring::Lookup>,
        cx: &mut Context<Self>,
    ) {
        let found = found.filter(|_| self.use_keyring && keyring::UNAVAILABLE.is_none());
        let Some(card) = self.jobs.cards.iter_mut().find(|card| card.id == job) else {
            return;
        };
        let Some(prompt) = card
            .passwords
            .prompt
            .as_mut()
            .filter(|prompt| prompt.id == id && !prompt.answered)
        else {
            return;
        };
        let mut saved = None;
        if let Some(found) = found {
            prompt.key = Some(found.key);
            saved = found.password;
        }
        if prompt.attempt == 1 && prompt.field.read(cx).is_empty() {
            let password = saved.or_else(|| {
                card.passwords
                    .batch
                    .as_ref()
                    .filter(|(origin, _)| origin != &prompt.archive)
                    .map(|(_, password)| password.clone())
            });
            let (password, inherited) = if password.is_some() {
                (password, false)
            } else {
                (
                    self.desktop_flow
                        .as_ref()
                        .and_then(|batch| batch.credential.as_ref())
                        .filter(|(origin, _)| origin != &prompt.archive)
                        .map(|(_, secret)| secret.clone()),
                    true,
                )
            };
            if let Some(password) = password {
                let result = self
                    .jobs
                    .runner
                    .answer(job, id, Answer::Password { password });
                prompt.answered = result.is_ok();
                if inherited && prompt.answered {
                    card.passwords.inherited_archive = Some(prompt.archive.clone());
                }
                if result.is_err() {
                    card.error = Some(
                        "Could not answer the password prompt. Enter the password to try again."
                            .into(),
                    );
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn focus_password(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prompt) = self
            .jobs
            .shown()
            .and_then(|card| card.passwords.prompt.as_ref())
        {
            window.focus(&prompt.field.read(cx).focus_handle(cx), cx);
        }
    }

    fn submit_password(&mut self, cx: &mut Context<Self>) {
        let Some(card) = self.jobs.shown_mut() else {
            return;
        };
        let Some(prompt) = card
            .passwords
            .prompt
            .as_mut()
            .filter(|p| !p.answered && p.managing.is_none() && !p.field.read(cx).is_empty())
        else {
            return;
        };
        let job = card.id;
        let id = prompt.id;
        let archive = prompt.archive.clone();
        let save = prompt.key.clone().filter(|_| prompt.save);
        let remember = prompt.batch;
        let password = prompt.field.update(cx, PasswordInput::take);
        // Do not retain even a transient duplicate unless the user opted in.
        let held = (remember || save.is_some()).then(|| password.clone());
        let result = self
            .jobs
            .runner
            .answer(job, id, Answer::Password { password });
        let Some(card) = self.jobs.shown_mut() else {
            return;
        };
        let flow = &mut card.passwords;
        if result.is_ok() {
            if let Some(prompt) = &mut flow.prompt {
                prompt.answered = true;
            }
            if let Some(held) = held {
                if remember {
                    flow.batch = Some((archive.clone(), held.clone()));
                }
                if let Some(key) = save {
                    flow.store.retain(|candidate| candidate.archive != archive);
                    flow.store.push(Save {
                        archive,
                        key,
                        password: held,
                    });
                }
            }
            card.error = None;
        } else {
            card.error = Some(
                "Could not answer the password prompt. Enter the password to try again.".into(),
            );
        }
        cx.notify();
    }

    fn skip_password(&mut self, cx: &mut Context<Self>) {
        let Some(card) = self.jobs.shown_mut() else {
            return;
        };
        let Some(prompt) = card
            .passwords
            .prompt
            .as_mut()
            .filter(|prompt| !prompt.answered)
        else {
            return;
        };
        let id = card.id;
        let question = prompt.id;
        card.passwords
            .store
            .retain(|candidate| candidate.archive != prompt.archive);
        prompt.field.update(cx, |field, cx| drop(field.take(cx)));
        let result = self.jobs.runner.answer(id, question, Answer::Skip);
        if let Some(card) = self.jobs.shown_mut() {
            card.passwords.skipped = result.is_ok();
            if let Some(prompt) = &mut card.passwords.prompt {
                prompt.answered = result.is_ok();
            }
            card.error = result
                .err()
                .map(|_| "Could not skip the password prompt.".into());
        }
        cx.notify();
    }

    fn manage_passwords(&mut self, remove: bool, cx: &mut Context<Self>) {
        if !self.use_keyring || keyring::UNAVAILABLE.is_some() {
            return;
        }
        let Some(card) = self.jobs.shown_mut() else {
            return;
        };
        let Some(prompt) = card.passwords.prompt.as_mut() else {
            return;
        };
        let job = card.id;
        let id = prompt.id;
        let path = prompt.archive.clone();
        prompt.managing = Some(Management::Loading);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let managed = cx
                .background_spawn(async move {
                    if remove && !keyring::forget(&path).await {
                        return Management::Failed;
                    }
                    keyring::count(&path)
                        .await
                        .map_or(Management::Failed, Management::Count)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(prompt) = this
                    .jobs
                    .cards
                    .iter_mut()
                    .find(|card| card.id == job)
                    .and_then(|card| card.passwords.prompt.as_mut())
                    .filter(|prompt| prompt.id == id && prompt.managing.is_some())
                {
                    prompt.managing = Some(managed);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn password_view(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let card = self.jobs.shown()?;
        let prompt = card.passwords.prompt.as_ref()?;
        let title = if prompt.managing.is_some() {
            "Saved passwords"
        } else {
            "Password needed"
        };
        let name = archive_label(&prompt.archive);
        let actions = div()
            .flex()
            .gap(px(6.))
            .when(self.jobs.cards.len() > 1, |d| {
                d.child(button(
                    "password-next-job",
                    "Next job",
                    Button::Ghost,
                    false,
                    p,
                    cx,
                    |this, w, cx| this.cycle_jobs(w, cx),
                ))
            })
            .child(button(
                "password-close",
                "×",
                Button::Ghost,
                false,
                p,
                cx,
                |this, w, cx| this.dismiss_modal(w, cx),
            ));
        let header = title_bar(title.into(), "", actions, p);
        let frame = div().size_full().flex().flex_col().child(header);
        let content = if let Some(managing) = prompt.managing {
            let copy = match managing {
                Management::Loading => "Checking for saved passwords…".into(),
                Management::Count(0) => "No saved passwords for this archive.".into(),
                Management::Count(1) => "One password is saved for this archive.".into(),
                Management::Count(count) => {
                    format!("{count} passwords are saved for versions of this archive.")
                }
                Management::Failed => "Could not access saved passwords for this archive.".into(),
            };
            frame.child(div().flex_1().p(px(20.)).child(copy)).child(
                footer(p)
                    .when(matches!(managing, Management::Count(1..)), |d| {
                        d.child(button(
                            "password-forget",
                            "Forget passwords for this archive",
                            Button::Danger,
                            true,
                            p,
                            cx,
                            |this, _, cx| this.manage_passwords(true, cx),
                        ))
                    })
                    .child(div().flex_1())
                    .child(button(
                        "password-manager-back",
                        "Back",
                        Button::Primary,
                        true,
                        p,
                        cx,
                        |this, w, cx| this.dismiss_modal(w, cx),
                    )),
            )
        } else {
            let action = if matches!(card.operation, JobOperation::Test) {
                "test"
            } else {
                "extract"
            };
            let message = prompt.member.as_ref().map_or_else(
                || format!("{name} is encrypted. Enter the archive password to continue."),
                |entry| {
                    format!(
                        "{name} is encrypted. Enter its password to {action} {}.",
                        archive_label(entry)
                    )
                },
            );
            let ready = !prompt.answered;
            let keyring_ready = prompt.key.is_some() && ready;
            let unavailable = (!keyring_ready).then_some(STORE_UNAVAILABLE);
            let shown = prompt.field.read(cx).revealed();
            let unlock_enabled = ready && !prompt.field.read(cx).is_empty();
            frame
                .child(
                    div()
                        .id("password-body")
                        .overflow_y_scroll()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .px(px(20.))
                        .py(px(18.))
                        .child(
                            div()
                                .flex()
                                .items_start()
                                .gap(px(12.))
                                .child(
                                    div()
                                        .size(px(36.))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(p.radius_card))
                                        .bg(p.accent_tint)
                                        .child(widgets::icon("lock", 18., p.accent)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .whitespace_normal()
                                        .text_size(px(13.))
                                        .text_color(p.text_secondary)
                                        .child(message),
                                ),
                        )
                        .child(prompt.field.clone())
                        .when(prompt.attempt > 1, |d| {
                            d.child(
                                div()
                                    .id("password-wrong")
                                    .debug_selector(|| "password-wrong".into())
                                    .role(Role::Alert)
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .text_size(px(12.))
                                    .text_color(p.error_text)
                                    .child(bb::status_dot(
                                        "password-error-dot",
                                        "Password rejected",
                                        Dot::Error,
                                        p,
                                    ))
                                    .child(
                                        "That password didn’t work. Check Caps Lock and try again.",
                                    ),
                            )
                        })
                        .when_some(card.error.as_ref(), |d, error| {
                            d.child(div().text_color(p.error_text).child(error.clone()))
                        })
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_x(px(18.))
                                .gap_y(px(10.))
                                .child(checkbox(
                                    "password-show",
                                    "Show password",
                                    shown,
                                    None,
                                    p,
                                    cx,
                                    |this, _, cx| {
                                        if let Some(prompt) = this
                                            .jobs
                                            .shown_mut()
                                            .and_then(|card| card.passwords.prompt.as_mut())
                                        {
                                            prompt.field.update(cx, PasswordInput::toggle_reveal);
                                            cx.notify();
                                        }
                                    },
                                ))
                                .child(checkbox(
                                    "password-batch",
                                    "Try it on other archives in this batch",
                                    prompt.batch,
                                    None,
                                    p,
                                    cx,
                                    |this, _, cx| {
                                        if let Some(prompt) = this
                                            .jobs
                                            .shown_mut()
                                            .and_then(|card| card.passwords.prompt.as_mut())
                                        {
                                            prompt.batch = !prompt.batch;
                                            cx.notify();
                                        }
                                    },
                                ))
                                .child(checkbox(
                                    "password-save",
                                    if cfg!(windows) {
                                        "Save this password in Windows Credential Manager"
                                    } else {
                                        "Save to keyring"
                                    },
                                    prompt.save,
                                    unavailable,
                                    p,
                                    cx,
                                    |this, _, cx| {
                                        if let Some(prompt) = this
                                            .jobs
                                            .shown_mut()
                                            .and_then(|card| card.passwords.prompt.as_mut())
                                        {
                                            prompt.save = !prompt.save;
                                            cx.notify();
                                        }
                                    },
                                )),
                        ),
                )
                .child(
                    footer(p)
                        .child(if keyring_ready {
                            button(
                                "password-saved",
                                "Saved passwords…",
                                Button::Ghost,
                                false,
                                p,
                                cx,
                                |this, _, cx| this.manage_passwords(false, cx),
                            )
                            .into_any_element()
                        } else {
                            widgets::unavailable(
                                bb::button(
                                    "password-saved",
                                    "Saved passwords…",
                                    Button::Disabled,
                                    false,
                                    p,
                                ),
                                "Saved passwords…",
                                STORE_UNAVAILABLE,
                            )
                            .into_any_element()
                        })
                        .child(div().flex_1())
                        .child(button(
                            "password-skip",
                            "Skip",
                            if ready {
                                Button::Ghost
                            } else {
                                Button::Disabled
                            },
                            false,
                            p,
                            cx,
                            |this, _, cx| this.skip_password(cx),
                        ))
                        .child(button(
                            "password-cancel",
                            "Cancel",
                            Button::Default,
                            true,
                            p,
                            cx,
                            |this, _, cx| this.cancel_job(true, cx),
                        ))
                        .child(button(
                            "password-unlock",
                            "Unlock",
                            if unlock_enabled {
                                Button::Primary
                            } else {
                                Button::Disabled
                            },
                            true,
                            p,
                            cx,
                            |this, _, cx| this.submit_password(cx),
                        )),
                )
        };
        Some(
            modal_frame(self, "password-dialog", title, (520., 360.), content, p, cx)
                .into_any_element(),
        )
    }

    pub(crate) fn dismiss_password(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(prompt) = self
            .jobs
            .shown_mut()
            .and_then(|card| card.passwords.prompt.as_mut())
        else {
            return false;
        };
        if prompt.managing.take().is_some() {
            self.focus_password(window, cx);
            cx.notify();
        } else {
            self.cancel_job(true, cx);
        }
        true
    }
}

fn archive_label(path: &Path) -> String {
    display_path(path.file_name().map(Path::new).unwrap_or(path))
}
