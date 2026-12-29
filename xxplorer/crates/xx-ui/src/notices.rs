//! Job notices on a Mac and Windows (MAC-H2, WIN-S10): finished and failed jobs, shown by the
//! system while xxplorer is in the background, with Show (and Undo, for a job that can be undone).
//! A click on the notice itself also shows. Each notice remembers what its buttons act on.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{App, Global};
use xx_sys::notifications::Notice;

use crate::operations::CardOperation;

const SHOW: &str = "show";
const UNDO: &str = "undo";

/// What Undo needs once the job's card may be gone.
pub(crate) struct Undo {
    pub job: usize,
    pub journal: PathBuf,
    pub operation: CardOperation,
    pub destination: PathBuf,
}

struct Pending {
    reveal: Vec<PathBuf>,
    undo: Option<Undo>,
}

#[derive(Default)]
struct Notices {
    next: u64,
    pending: HashMap<String, Pending>,
}
impl Global for Notices {}

/// Most notices kept to act on; the oldest are forgotten first.
const KEPT: usize = 64;

pub(crate) fn init(cx: &mut App) {
    let Some(replies) = xx_sys::user_notifications::install() else {
        return;
    };
    cx.set_global(Notices::default());
    cx.spawn(async move |cx| {
        while let Ok(reply) = replies.recv().await {
            cx.update(|cx| answer(reply, cx));
        }
    })
    .detach();
}

fn answer(reply: xx_sys::user_notifications::Reply, cx: &mut App) {
    let Some(pending) = cx
        .try_global::<Notices>()
        .is_some()
        .then(|| cx.global_mut::<Notices>().pending.remove(&reply.id))
        .flatten()
    else {
        return;
    };
    match reply.action.as_deref() {
        Some(UNDO) => {
            if let Some(undo) = pending.undo {
                crate::operations::undo_from_notice(undo, cx);
            }
        }
        // Show, or the notice itself.
        _ if !pending.reveal.is_empty() => {
            let select = pending.reveal.len() > 1 || !pending.reveal[0].is_dir();
            crate::handle_request(
                xx_sys::dbus::Request::Open {
                    paths: pending.reveal,
                    select,
                    target: xx_sys::dbus::OpenTarget::Current,
                    activation_token: None,
                },
                cx,
            );
        }
        _ => {}
    }
}

/// Post a notice whose Show selects `reveal`, and which offers Undo when given one.
pub(crate) fn post(mut notice: Notice, reveal: Vec<PathBuf>, undo: Option<Undo>, cx: &mut App) {
    let Some(notices) = cx
        .try_global::<Notices>()
        .is_some()
        .then(|| cx.global_mut::<Notices>())
    else {
        return;
    };
    notices.next += 1;
    let id = format!("job-{}", notices.next);
    if !reveal.is_empty() {
        notice = notice.action(SHOW, "Show");
    }
    if undo.is_some() {
        notice = notice.action(UNDO, "Undo");
    }
    if notices.pending.len() >= KEPT {
        let oldest = notices
            .pending
            .keys()
            .min_by_key(|key| key.trim_start_matches("job-").parse::<u64>().unwrap_or(0))
            .cloned();
        if let Some(oldest) = oldest {
            notices.pending.remove(&oldest);
        }
    }
    notices.pending.insert(id.clone(), Pending { reveal, undo });
    // On Windows the call lets other events in, which the windows can't take during an update.
    cx.spawn(async move |_| xx_sys::user_notifications::post(&id, &notice))
        .detach();
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use xx_ops::{Job, Transfer, Trash};

    #[gpui::test]
    fn a_copy_notice_only_undoes_its_own_latest_job_after_the_card_is_gone(
        cx: &mut gpui::TestAppContext,
    ) {
        let root = tempfile::tempdir().unwrap();
        let root_path = xx_core::paths::canonicalize(root.path()).unwrap();
        let jobs = root_path.join("jobs");
        let source = root_path.join("copy-notice.txt");
        std::fs::write(&source, b"keep the original").unwrap();
        let copy = |folder: &str| {
            let destination = root_path.join(folder);
            std::fs::create_dir(&destination).unwrap();
            let mut job = Job::create(
                &jobs,
                std::slice::from_ref(&source),
                &destination,
                Transfer::Copy,
                |_| Ok(()),
            )
            .unwrap();
            let outcome = job.run(|_| Ok(())).unwrap();
            assert_eq!(outcome.completed, 1);
            assert!(outcome.errors.is_empty());
            let output = destination.join(source.file_name().unwrap());
            let pending = Pending {
                reveal: vec![output.clone()],
                undo: Some(Undo {
                    job: usize::MAX,
                    journal: job.path().to_owned(),
                    operation: CardOperation::Transfer(Transfer::Copy),
                    destination,
                }),
            };
            (output, pending)
        };
        let (older, older_notice) = copy("older");
        let (newer, newer_notice) = copy("newer");
        cx.update(|app| {
            crate::operations::init_in(jobs, app);
            app.set_global(Notices {
                next: 2,
                pending: HashMap::from([
                    ("job-1".into(), older_notice),
                    ("job-2".into(), newer_notice),
                ]),
            });
        });
        let undo = |cx: &mut gpui::TestAppContext, id: &str| {
            cx.update(|app| {
                answer(
                    xx_sys::user_notifications::Reply {
                        id: id.into(),
                        action: Some(UNDO.into()),
                    },
                    app,
                );
            });
            cx.run_until_parked();
        };
        undo(cx, "job-1");
        assert!(older.is_file() && newer.is_file());
        undo(cx, "job-2");
        assert!(older.is_file());
        assert!(!newer.exists());
        assert_eq!(std::fs::read(&source).unwrap(), b"keep the original");
        undo(cx, "job-2");
        assert!(older.is_file());

        // Leave only the test's own files behind for the temporary directory to remove.
        let trash = Trash::system(&root_path);
        let recycled = trash
            .entries()
            .unwrap()
            .into_iter()
            .find(|entry| entry.original.as_ref() == Some(&newer))
            .unwrap();
        assert_eq!(trash.restore(&recycled).unwrap(), newer);
    }
}
