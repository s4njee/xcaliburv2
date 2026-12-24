//! Admission, waiting cards and explicit restart recovery for media jobs.
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::thread;

use anyhow::{Context as _, Result};
use async_channel::{Receiver, Sender};
use gpui::{AppContext, Context, IntoElement, ParentElement, Role, Styled, div, prelude::*};
use mkit::button::{Button, Size, Variant};
use xx_convert::{
    ConversionQueue, ConversionRequest, Job, QueueId, QueueRecovery, WaitingConversion,
};
use xx_ops::JobControl;

use super::{Card, CardOperation, Operations, State, Work, running};
use crate::{scale::px, theme::palette};

#[derive(Clone)]
pub(super) struct Store(Sender<Write>);

enum Write {
    Insert(Box<ConversionRequest>, Sender<Result<QueueId>>),
    Retire(Vec<QueueId>, Sender<Result<()>>),
}

impl Store {
    fn start(path: PathBuf) -> Result<(Self, QueueRecovery)> {
        let mut queue = ConversionQueue::open(&path)?;
        let recovered = queue.load().unwrap_or_else(|error| QueueRecovery {
            issues: vec![format!("Could not read waiting conversions · {error:#}")],
            ..Default::default()
        });
        let (tx, rx) = async_channel::unbounded();
        thread::Builder::new()
            .name("xxplorer-conversion-queue".into())
            .spawn(move || {
                while let Ok(request) = rx.recv_blocking() {
                    match request {
                        Write::Insert(request, reply) => {
                            let _ = reply.send_blocking(queue.enqueue(*request));
                        }
                        Write::Retire(ids, reply) => {
                            let _ = reply.send_blocking(queue.retire(&ids));
                        }
                    }
                }
            })?;
        Ok((Self(tx), recovered))
    }

    fn insert(&self, request: ConversionRequest) -> Result<Receiver<Result<QueueId>>> {
        let (reply, answer) = async_channel::bounded(1);
        self.0
            .try_send(Write::Insert(Box::new(request), reply))
            .ok()
            .context("Conversion queue storage stopped")?;
        Ok(answer)
    }

    fn retire(&self, ids: Vec<QueueId>) -> Result<Receiver<Result<()>>> {
        let (reply, answer) = async_channel::bounded(1);
        self.0
            .try_send(Write::Retire(ids, reply))
            .ok()
            .context("Conversion queue storage stopped")?;
        Ok(answer)
    }

    pub(super) fn claim(&self, id: QueueId) -> Result<()> {
        self.retire(vec![id])?
            .recv_blocking()
            .context("Conversion queue storage stopped")?
    }
}

#[derive(Default)]
enum Storage {
    #[default]
    Opening,
    Memory,
    Ready(Store),
    Unavailable(String),
}

enum Pending {
    BeforeOpen,
    Saving { cancel: bool },
    Ready(Option<QueueId>),
    Cancelling,
    CancelFailed { id: QueueId, error: String },
}

struct Queued {
    request: ConversionRequest,
    state: Pending,
}

#[derive(Default)]
pub(super) struct Scheduler {
    storage: Storage,
    waiting: BTreeMap<usize, Queued>,
    active: [Option<usize>; 2],
    recovered: Vec<WaitingConversion>,
    recovery_note: Option<String>,
    discarding: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Lane {
    Images,
    Video,
}

impl Lane {
    fn of(request: &ConversionRequest) -> Self {
        match request.job {
            Job::Image(_) => Self::Images,
            Job::Video(_) => Self::Video,
        }
    }
    fn slot(self) -> usize {
        match self {
            Self::Images => 0,
            Self::Video => 1,
        }
    }
}

impl Operations {
    pub(super) fn open_conversion_queue(&mut self, cx: &mut Context<Self>) {
        if std::env::var_os("XXPLORER_MULTI_INSTANCE").is_some() {
            self.conversions.storage = Storage::Memory;
            return;
        }
        let open = cx.background_spawn(async { Store::start(crate::session::database_path()) });
        cx.spawn(async move |this, cx| {
            let opened = open.await;
            let _ = this.update(cx, |this, cx| {
                match opened {
                    Ok((store, recovery)) => {
                        this.conversions.storage = Storage::Ready(store);
                        this.conversions.recovered = recovery.waiting;
                        if !recovery.issues.is_empty() {
                            this.conversions.recovery_note = Some(recovery.issues.join(" · "));
                        }
                    }
                    Err(error) => {
                        this.conversions.storage = Storage::Unavailable(format!("{error:#}"));
                    }
                }
                let ids: Vec<_> = this.conversions.waiting.keys().copied().collect();
                for id in ids {
                    this.save_conversion(id, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn queue_conversion(&mut self, request: ConversionRequest, cx: &mut Context<Self>) {
        if request.paths.is_empty() {
            return;
        }
        let id = self.conversion_card(&request);
        self.conversions.waiting.insert(
            id,
            Queued {
                request,
                state: Pending::BeforeOpen,
            },
        );
        self.save_conversion(id, cx);
        cx.notify();
    }

    fn conversion_card(&mut self, request: &ConversionRequest) -> usize {
        let settings = request.job.output();
        let destination = settings
            .folder
            .clone()
            .or_else(|| {
                let folder = request.paths.first()?.parent()?;
                Some(
                    settings
                        .subfolder
                        .as_ref()
                        .map_or_else(|| folder.to_owned(), |sub| folder.join(sub)),
                )
            })
            .unwrap_or_default();
        self.insert(Card {
            operation: CardOperation::Convert,
            destination,
            sources: request.paths.clone(),
            journal: None,
            cleanup: super::After::default(),
            merged: 0,
            dialog: false,
            state: State::ConversionQueued,
        })
    }

    fn save_conversion(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(item) = self.conversions.waiting.get_mut(&id) else {
            return;
        };
        let response = match &self.conversions.storage {
            Storage::Opening => return,
            Storage::Unavailable(error) => {
                self.conversion_queue_failed(
                    id,
                    format!("Could not queue conversion · {error}"),
                    cx,
                );
                return;
            }
            Storage::Memory => {
                item.state = Pending::Ready(None);
                self.start_waiting_conversions(cx);
                return;
            }
            Storage::Ready(store) => store.insert(item.request.clone()),
        };
        item.state = Pending::Saving { cancel: false };
        cx.spawn(async move |this, cx| {
            let result = match response {
                Ok(reply) => reply
                    .recv()
                    .await
                    .context("Conversion queue storage stopped")
                    .and_then(|result| result),
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(row) => {
                        let Some(item) = this.conversions.waiting.get_mut(&id) else {
                            return;
                        };
                        let cancelled = matches!(item.state, Pending::Saving { cancel: true });
                        item.state = Pending::Ready(Some(row));
                        if cancelled {
                            this.cancel_waiting_conversion(id, cx);
                        } else {
                            this.start_waiting_conversions(cx);
                        }
                    }
                    Err(error) => this.conversion_queue_failed(
                        id,
                        format!("Could not save waiting conversion · {error:#}"),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn conversion_queue_failed(&mut self, id: usize, error: String, cx: &mut Context<Self>) {
        self.conversions.waiting.remove(&id);
        if let Some(card) = self.jobs.get_mut(&id) {
            card.state = State::Complete(error);
        }
        self.start_waiting_conversions(cx);
        cx.notify();
    }

    fn start_waiting_conversions(&mut self, cx: &mut Context<Self>) {
        for lane in [Lane::Images, Lane::Video] {
            let slot = lane.slot();
            if self.conversions.active[slot].is_some() {
                continue;
            }
            let Some((id, saved)) = self.conversions.next_in(lane) else {
                continue;
            };
            let claim = match saved {
                Some(row) => match &self.conversions.storage {
                    Storage::Ready(store) => Some((store.clone(), row)),
                    _ => continue,
                },
                None => None,
            };
            let Some(item) = self.conversions.waiting.remove(&id) else {
                continue;
            };
            let Some(card) = self.jobs.get_mut(&id) else {
                continue;
            };
            let control = JobControl::default();
            card.state = running(control.clone());
            self.conversions.active[slot] = Some(id);
            self.spawn(
                id,
                Work::Convert {
                    request: item.request,
                    claim,
                },
                control,
                cx,
            );
        }
    }

    pub(super) fn conversion_finished(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some(active) = self
            .conversions
            .active
            .iter_mut()
            .find(|active| **active == Some(id))
        {
            *active = None;
            self.start_waiting_conversions(cx);
        }
    }

    pub(super) fn cancel_waiting_conversion(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(item) = self.conversions.waiting.get_mut(&id) else {
            return;
        };
        let row = match &mut item.state {
            Pending::BeforeOpen | Pending::Ready(None) => {
                self.remove_waiting_conversion(id, cx);
                return;
            }
            Pending::Saving { cancel } => {
                *cancel = true;
                cx.notify();
                return;
            }
            Pending::Cancelling => return,
            Pending::Ready(Some(row)) | Pending::CancelFailed { id: row, .. } => *row,
        };
        let Storage::Ready(store) = &self.conversions.storage else {
            return;
        };
        let response = store.retire(vec![row]);
        item.state = Pending::Cancelling;
        self.start_waiting_conversions(cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = match response {
                Ok(reply) => reply
                    .recv()
                    .await
                    .context("Conversion queue storage stopped")
                    .and_then(|result| result),
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.remove_waiting_conversion(id, cx),
                Err(error) => {
                    if let Some(item) = this.conversions.waiting.get_mut(&id) {
                        item.state = Pending::CancelFailed {
                            id: row,
                            error: format!("{error:#}"),
                        };
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn remove_waiting_conversion(&mut self, id: usize, cx: &mut Context<Self>) {
        self.conversions.waiting.remove(&id);
        self.jobs.remove(&id);
        self.start_waiting_conversions(cx);
        cx.notify();
    }

    fn restore_conversions(&mut self, cx: &mut Context<Self>) {
        if self.conversions.discarding {
            return;
        }
        for item in std::mem::take(&mut self.conversions.recovered) {
            let id = self.conversion_card(&item.request);
            self.conversions.waiting.insert(
                id,
                Queued {
                    request: item.request,
                    state: Pending::Ready(Some(item.id)),
                },
            );
        }
        self.start_waiting_conversions(cx);
        cx.notify();
    }

    fn discard_recovered_conversions(&mut self, cx: &mut Context<Self>) {
        if self.conversions.discarding || self.conversions.recovered.is_empty() {
            return;
        }
        let Storage::Ready(store) = &self.conversions.storage else {
            return;
        };
        let response = store.retire(
            self.conversions
                .recovered
                .iter()
                .map(|row| row.id)
                .collect(),
        );
        self.conversions.discarding = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = match response {
                Ok(reply) => reply
                    .recv()
                    .await
                    .context("Conversion queue storage stopped")
                    .and_then(|result| result),
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |this, cx| {
                this.conversions.discarding = false;
                match result {
                    Ok(()) => this.conversions.recovered.clear(),
                    Err(error) => {
                        this.conversions.recovery_note =
                            Some(format!("Could not discard waiting conversions · {error:#}"))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn waiting_conversion_status(&self, id: usize) -> (String, bool) {
        let Some(item) = self.conversions.waiting.get(&id) else {
            return ("Waiting for conversion".into(), false);
        };
        let source = item
            .request
            .paths
            .first()
            .and_then(|path| path.file_name())
            .unwrap_or_default()
            .to_string_lossy();
        match &item.state {
            Pending::BeforeOpen | Pending::Saving { cancel: false } => {
                (format!("Saving conversion · {source}"), true)
            }
            Pending::Saving { cancel: true } | Pending::Cancelling => {
                (format!("Cancelling queued conversion · {source}"), false)
            }
            Pending::Ready(_) => (format!("Queued · {source}"), true),
            Pending::CancelFailed { error, .. } => (
                format!("Could not cancel queued conversion · {source} · {error}"),
                true,
            ),
        }
    }

    pub(super) fn conversion_recovery_view(&self, cx: &Context<Self>) -> impl IntoElement {
        let count = self.conversions.recovered.len();
        let note = self
            .conversions
            .recovery_note
            .as_deref()
            .or(match &self.conversions.storage {
                Storage::Unavailable(error) => Some(error.as_str()),
                _ => None,
            });
        let p = palette(cx);
        div()
            .when_some(note, |d, note| {
                d.child(
                    div()
                        .px(px(12.))
                        .py(px(4.))
                        .text_size(px(12.))
                        .text_color(p.warning)
                        .child(format!("Conversion queue · {note}")),
                )
            })
            .when(count != 0, |d| {
                d.child(
                    div()
                        .id("conversion-recovery")
                        .role(Role::Status)
                        .bg(p.surface)
                        .border_t_1()
                        .border_color(p.border)
                        .px(px(12.))
                        .py(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().text_size(px(12.)).child(if count == 1 {
                            "1 conversion was waiting".into()
                        } else {
                            format!("{count} conversions were waiting")
                        }))
                        .child(
                            Button::new("Restore queue")
                                .id(1)
                                .size(Size::Small)
                                .disabled(self.conversions.discarding)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.restore_conversions(cx)),
                                ),
                        )
                        .child(
                            Button::new("Discard waiting")
                                .id(2)
                                .size(Size::Small)
                                .variant(Variant::Outline)
                                .disabled(self.conversions.discarding)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.discard_recovered_conversions(cx)
                                })),
                        ),
                )
            })
    }
}

impl Scheduler {
    fn next_in(&self, lane: Lane) -> Option<(usize, Option<QueueId>)> {
        let (&id, item) = self.waiting.iter().find(|(_, item)| {
            Lane::of(&item.request) == lane
                && matches!(
                    item.state,
                    Pending::BeforeOpen | Pending::Saving { cancel: false } | Pending::Ready(_)
                )
        })?;
        match item.state {
            Pending::Ready(row) => Some((id, row)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prior_unsaved_job_blocks_its_lane_but_not_the_other_lane() {
        let mut queue = Scheduler::default();
        let item = |job, state| Queued {
            request: ConversionRequest {
                job,
                paths: vec!["/source".into()],
            },
            state,
        };
        queue.waiting.insert(
            1,
            item(
                Job::video(Default::default()),
                Pending::Saving { cancel: false },
            ),
        );
        queue.waiting.insert(
            2,
            item(Job::video(Default::default()), Pending::Ready(None)),
        );
        queue.waiting.insert(
            3,
            item(Job::Image(Default::default()), Pending::Ready(None)),
        );
        assert_eq!(queue.next_in(Lane::Video), None);
        assert_eq!(queue.next_in(Lane::Images), Some((3, None)));
        queue.waiting.get_mut(&1).unwrap().state = Pending::Saving { cancel: true };
        assert_eq!(queue.next_in(Lane::Video), Some((2, None)));
    }
}
