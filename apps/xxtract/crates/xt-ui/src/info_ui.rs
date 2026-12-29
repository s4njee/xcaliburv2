//! Archive Info navigation and the lifetime of standalone integrity jobs.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

use gpui::{Context, Entity, Subscription, Window, prelude::*};
use mkit::text_field::{InputChanged, TextField};
use xt_core::{
    browse::ArchiveSession,
    caps::unavailable_reason,
    checksums::{Algorithm, Checksums, load_reference},
    engine::{
        cancel::CancelToken,
        job::{JobId, JobResult, Request, Test},
    },
    integrity::TestReport,
};

use crate::{
    browser::{Browser, Tab},
    job_ui::{CreateStep, JobLaunch},
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum InfoPage {
    #[default]
    Summary,
    Test,
    Checksums,
}

pub(crate) struct InfoDialog {
    pub(crate) tab: u64,
    pub(crate) page: InfoPage,
    pub(crate) problems_only: bool,
    pub(crate) hashes: HashState,
    pub(crate) reference: Entity<TextField>,
    pub(crate) reference_value: String,
    pub(crate) reference_kind: Option<Algorithm>,
    pub(crate) reference_error: Option<String>,
    #[cfg(windows)]
    pub(crate) credential_note: Option<&'static str>,
    reference_epoch: u64,
    _reference_sub: Subscription,
}

impl Drop for InfoDialog {
    fn drop(&mut self) {
        if let HashState::Reading { cancel, .. } = &self.hashes {
            cancel.cancel();
        }
    }
}

#[derive(Default)]
pub(crate) struct HashProgress {
    read: AtomicU64,
    total: AtomicU64,
}

impl HashProgress {
    pub(crate) fn counts(&self) -> (u64, u64) {
        (
            self.read.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
        )
    }
}

#[derive(Default)]
pub(crate) enum HashState {
    #[default]
    Idle,
    Reading {
        cancel: CancelToken,
        progress: Arc<HashProgress>,
    },
    Ready(Checksums),
    Failed(String),
}

#[derive(Clone)]
pub(crate) struct TestTarget {
    pub(crate) tab: u64,
    pub(crate) session: Arc<ArchiveSession>,
}

impl Tab {
    pub(crate) fn cannot_test(&self) -> Option<String> {
        let Some(session) = self.session() else {
            return Some("Open an archive first.".into());
        };
        if self.test_job.is_some() {
            return Some("This archive is already being tested.".into());
        }
        unavailable_reason(&session.support.test)
    }
}

impl Browser {
    pub(crate) fn open_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self
            .tab()
            .filter(|tab| tab.session().is_some())
            .map(|tab| tab.id)
        {
            self.show_info(id, InfoPage::Summary, window, cx);
        }
    }

    pub(crate) fn show_info(
        &mut self,
        id: u64,
        page: InfoPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .tabs
            .iter()
            .any(|tab| tab.id == id && tab.session().is_some())
        {
            return;
        }
        let reference = cx.new(|cx| {
            TextField::new(cx)
                .with_label("Compare with")
                .with_placeholder("Paste a hash, or drop a .sha256 or .b3 file")
        });
        let reference_sub = cx.subscribe(&reference, |this, _, edit: &InputChanged, cx| {
            if let Some(dialog) = &mut this.info_dialog {
                dialog.reference_epoch += 1;
                dialog.reference_value.clone_from(&edit.0);
                dialog.reference_kind = None;
                dialog.reference_error = None;
                cx.notify();
            }
        });
        self.info_dialog = Some(InfoDialog {
            tab: id,
            page,
            problems_only: false,
            hashes: HashState::Idle,
            reference,
            reference_value: String::new(),
            reference_kind: None,
            reference_error: None,
            #[cfg(windows)]
            credential_note: None,
            reference_epoch: 0,
            _reference_sub: reference_sub,
        });
        self.jobs.shown = None;
        self.capture_modal_focus(window, cx);
        cx.notify();
    }

    pub(crate) fn set_info_page(&mut self, page: InfoPage, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.info_dialog {
            dialog.page = page;
            if page == InfoPage::Checksums && matches!(dialog.hashes, HashState::Idle) {
                self.compute_info_checksums(cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn compute_info_checksums(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.info_dialog else {
            return;
        };
        let Some(path) = self
            .tabs
            .iter()
            .find(|tab| tab.id == dialog.tab)
            .and_then(Tab::session)
            .map(|session| session.info.path.clone())
        else {
            return;
        };
        if matches!(dialog.hashes, HashState::Reading { .. }) {
            return;
        }
        let cancel = CancelToken::new();
        let progress = Arc::new(HashProgress::default());
        let field = dialog.reference.clone();
        let progress_worker = progress.clone();
        let progress_ui = progress.clone();
        let cancel_worker = cancel.clone();
        dialog.hashes = HashState::Reading {
            cancel: cancel.clone(),
            progress,
        };
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    Checksums::compute(&path, &cancel_worker, |read, total| {
                        progress_worker.total.store(total, Ordering::Relaxed);
                        progress_worker.read.store(read, Ordering::Relaxed);
                    })
                })
                .await;
            if !cancel.is_cancelled() {
                let _ = this.update(cx, |this, cx| {
                    if let Some(dialog) = this
                        .info_dialog
                        .as_mut()
                        .filter(|dialog| dialog.reference == field)
                    {
                        dialog.hashes = match result {
                            Ok(hashes) => HashState::Ready(hashes),
                            Err(error) => HashState::Failed(error.to_string()),
                        };
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let mut previous = (0, 0);
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(85))
                    .await;
                let Ok(active) = this.update(cx, |this, cx| {
                    let Some(dialog) = this.info_dialog.as_ref() else {
                        return false;
                    };
                    let HashState::Reading { progress, .. } = &dialog.hashes else {
                        return false;
                    };
                    if !Arc::ptr_eq(progress, &progress_ui) {
                        return false;
                    }
                    let counts = progress.counts();
                    if dialog.page == InfoPage::Checksums && counts != previous {
                        previous = counts;
                        cx.notify();
                    }
                    true
                }) else {
                    break;
                };
                if !active {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn drop_checksum_reference(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.info_dialog else {
            return;
        };
        dialog.reference_epoch += 1;
        let [path] = paths else {
            dialog.reference_error = Some("Drop one .sha256 or .b3 checksum file.".into());
            cx.notify();
            return;
        };
        let field = dialog.reference.clone();
        let epoch = dialog.reference_epoch;
        let path = path.clone();
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_spawn(async move { load_reference(&path) })
                .await;
            let _ =
                this.update(cx, |this, cx| {
                    let Some(dialog) = this.info_dialog.as_mut().filter(|dialog| {
                        dialog.reference == field && dialog.reference_epoch == epoch
                    }) else {
                        return;
                    };
                    match loaded {
                        Ok((kind, value)) => {
                            dialog.reference_kind = Some(kind);
                            dialog.reference_value.clone_from(&value);
                            dialog.reference_error = None;
                            field.update(cx, |field, cx| field.set_value(value, cx));
                        }
                        Err(error) => dialog.reference_error = Some(error.to_string()),
                    }
                    cx.notify();
                });
        })
        .detach();
    }

    pub(crate) fn close_info_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.info_dialog.take().is_some() {
            self.restore_modal_focus(window, cx);
            cx.notify();
            true
        } else {
            false
        }
    }

    pub(crate) fn test_archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.info_dialog.as_ref().map(|d| d.tab).or(self.active);
        let Some(tab) = self.tabs.iter().find(|tab| Some(tab.id) == id) else {
            return;
        };
        if let Some(reason) = tab.cannot_test() {
            self.notice = Some(reason);
            cx.notify();
            return;
        }
        let Some(session) = tab.session().cloned() else {
            return;
        };
        let target = TestTarget {
            tab: tab.id,
            session,
        };
        let launch = JobLaunch {
            request: Request::Test(Test {
                archive: target.session.info.path.clone(),
            }),
            name: tab.name(),
            open_when_done: false,
            estimate: Some((target.session.info.entries, 0)),
            preferences: None,
            trash: None,
            create_step: CreateStep::None,
        };
        match self.launch_job(launch, window, cx) {
            Ok(()) => {
                self.info_dialog = None;
                if let Some(card) = self.jobs.shown_mut() {
                    if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == target.tab) {
                        tab.test_job = Some(card.id);
                    }
                    card.test_target = Some(target);
                }
            }
            Err(message) => {
                self.notice = Some(message);
                cx.notify();
            }
        }
    }

    pub(crate) fn record_archive_test(
        &mut self,
        id: JobId,
        target: TestTarget,
        result: Arc<JobResult>,
        interrupted: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let session = target.session.clone();
        let finished_at = SystemTime::now();
        cx.spawn(async move |this, cx| {
            let report = cx
                .background_spawn(async move {
                    Arc::new(TestReport::build(
                        &session,
                        &result,
                        interrupted.as_deref(),
                        finished_at,
                    ))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(tab) = this.tabs.iter_mut().find(|tab| tab.id == target.tab)
                    && tab.test_job == Some(id)
                    && tab
                        .session()
                        .is_some_and(|session| Arc::ptr_eq(session, &target.session))
                {
                    tab.test_job = None;
                    tab.test_report = Some(report);
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
