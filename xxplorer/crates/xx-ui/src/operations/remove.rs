//! Items moved to the Trash or deleted for good, on a card (DU-JOBS). The view that asked says
//! what came of it, so the card goes as soon as it ends, unless something failed.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::App;
use xx_core::entry::format_count;
use xx_ops::{JobControl, JobOutcome, RemoveProgress, Removed};

use super::{Card, CardOperation, Message, Work, running, view};

pub(crate) struct RemoveRequest {
    pub paths: Vec<PathBuf>,
    #[cfg(windows)]
    pub checked: Vec<xx_ops::windows::delete::PreparedDiskUsageDelete>,
    /// Into the Trash, not for good.
    pub trash: bool,
    /// The user was asked about the locked items and agreed.
    pub unlock: bool,
    /// The files and folders inside the items, themselves included, where that is known.
    pub entries: u64,
}

/// Remove items as a job with its own card. What it did arrives once; a closed channel means
/// that the job never ended properly.
pub(crate) fn enqueue_remove(
    request: RemoveRequest,
    cx: &mut App,
) -> async_channel::Receiver<Removed> {
    let (done, result) = async_channel::bounded(1);
    let folder = request.paths.first().and_then(|path| path.parent());
    if let (Some(ui), Some(folder)) = (view(cx), folder) {
        let folder = folder.to_owned();
        ui.update(cx, |ui, cx| {
            let control = JobControl::default();
            let id = ui.insert(Card {
                operation: CardOperation::Remove {
                    trash: request.trash,
                },
                destination: folder,
                sources: request.paths.clone(),
                journal: None,
                cleanup: super::After::default(),
                merged: 0,
                // Stopped, or no Trash there: the view says so, not the card.
                dialog: true,
                state: running(control.clone()),
            });
            ui.spawn(id, Work::Remove(Box::new(request), done), control, cx);
        });
    }
    result
}

pub(super) fn run(
    request: RemoveRequest,
    done: async_channel::Sender<Removed>,
    root: &Path,
    control: &JobControl,
    tx: &async_channel::Sender<Message>,
) -> anyhow::Result<Option<JobOutcome>> {
    let RemoveRequest {
        paths,
        #[cfg(windows)]
        checked,
        trash,
        unlock,
        entries,
    } = request;
    let mut last = None::<Instant>;
    let mut report = |now: RemoveProgress| {
        if last.is_some_and(|last| last.elapsed() < Duration::from_millis(100)) {
            return;
        }
        last = Some(Instant::now());
        let (text, fraction) = status(trash, now, paths.len(), entries);
        let _ = tx.try_send(Message::Status(text, fraction));
    };
    #[cfg(windows)]
    let removed = if trash {
        let history = xx_ops::UndoHistory::new(root);
        let bin = xx_ops::Trash::system(&xx_desktop::xdg::data_home());
        xx_ops::trash_disk_usage(&history, &bin, &paths, checked, control, &mut report)
    } else {
        xx_ops::erase_disk_usage(checked, unlock, control, &mut report)
    };
    #[cfg(unix)]
    let removed = if trash {
        let history = xx_ops::UndoHistory::new(root);
        let mut bin = xx_ops::Trash::system(&xx_desktop::xdg::data_home());
        if unlock {
            bin = bin.unlocking();
        }
        xx_ops::trash_items(&history, &bin, &paths, control, &mut report)
    } else {
        xx_ops::erase_items(&paths, unlock, control, &mut report)
    };
    let result = outcome(trash, &removed, paths.len());
    if let Ok(Some(_)) = &result {
        let _ = tx.try_send(Message::Status(finished(trash, removed.items), None));
    }
    let _ = done.try_send(removed);
    result
}

/// `None`: the card goes with nothing said.
fn outcome(trash: bool, removed: &Removed, asked: usize) -> anyhow::Result<Option<JobOutcome>> {
    let no_trash = removed.errors.len() == asked
        && (removed.errors.iter()).all(|error| error.is::<xx_ops::NoTrash>());
    if let Some(first) = removed.errors.first().filter(|_| !no_trash) {
        anyhow::bail!(
            "{} · {} failed: {first:#}",
            finished(trash, removed.items),
            removed.errors.len()
        );
    }
    Ok((!removed.cancelled && !no_trash).then(|| JobOutcome {
        completed: removed.items,
        ..JobOutcome::default()
    }))
}

fn status(trash: bool, now: RemoveProgress, items: usize, entries: u64) -> (String, Option<f32>) {
    if trash {
        return match items {
            1 => (crate::words::bin("Moving to the Trash…"), None),
            _ => (
                crate::words::bin(format!("Moving to the Trash · {} of {items}", now.items)),
                Some(now.items as f32 / items as f32),
            ),
        };
    }
    if now.entries == 0 {
        // It is read through first, in case it changed.
        return ("Preparing to delete…".into(), None);
    }
    // The count is the scan's: more may have been written since.
    let of = entries.max(now.entries);
    if of <= 1 {
        return ("Deleting…".into(), None);
    }
    (
        format!(
            "Deleting · {} of {}",
            format_count(now.entries),
            format_count(of)
        ),
        Some(now.entries as f32 / of as f32),
    )
}

fn finished(trash: bool, items: usize) -> String {
    let items = match items {
        1 => "1 item".to_owned(),
        n => format!("{} items", format_count(n as u64)),
    };
    if trash {
        crate::words::bin(format!("Moved {items} to the Trash"))
    } else {
        format!("Deleted {items}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn a_failure_stays_on_the_card(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::write(root.join("a"), b"1234").unwrap();
        let paths = vec![root.join("a"), root.join("missing")];
        #[cfg(windows)]
        let checked = {
            std::fs::write(&paths[1], b"second file").unwrap();
            let checked = paths
                .iter()
                .map(|path| xx_ops::windows::Dir::prepare_disk_usage_path(path).unwrap())
                .collect();
            std::fs::rename(&paths[1], root.join("original")).unwrap();
            std::fs::write(&paths[1], b"replacement").unwrap();
            checked
        };
        let result = cx.update(|cx| {
            let config = xx_core::config::Config::default();
            crate::settings::install(config, cx);
            super::super::init_in(root.join("jobs"), cx);
            enqueue_remove(
                RemoveRequest {
                    paths,
                    #[cfg(windows)]
                    checked,
                    trash: false,
                    unlock: false,
                    entries: 2,
                },
                cx,
            )
        });
        cx.run_until_parked();
        let removed = result.try_recv().unwrap();
        assert_eq!((removed.items, removed.errors.len()), (1, 1));
        #[cfg(windows)]
        assert_eq!(std::fs::read(root.join("missing")).unwrap(), b"replacement");
        let cards = cx.update(|cx| view(cx).unwrap().read(cx).cards());
        assert_eq!(cards.len(), 1);
        assert!(
            cards[0].starts_with("Deleted 1 item · 1 failed: "),
            "{cards:?}"
        );
    }

    #[test]
    fn a_card_counts_what_it_can_and_says_what_failed() {
        let at = |items, entries| RemoveProgress { items, entries };
        assert_eq!(status(true, at(0, 0), 1, 500).1, None, "moved whole");
        assert_eq!(status(true, at(1, 0), 4, 500).1, Some(0.25));
        let (text, fraction) = status(false, at(0, 1200), 1, 4800);
        assert_eq!(
            (text.as_str(), fraction),
            ("Deleting · 1,200 of 4,800", Some(0.25))
        );
        // Files written since the scan.
        assert_eq!(status(false, at(0, 20), 1, 10).1, Some(1.));

        let removed = |errors: Vec<anyhow::Error>, cancelled| Removed {
            items: 2,
            entries: 0,
            errors,
            cancelled,
        };
        assert!(
            outcome(false, &removed(vec![], false), 2)
                .unwrap()
                .is_some()
        );
        assert!(outcome(false, &removed(vec![], true), 3).unwrap().is_none());
        let failed = outcome(true, &removed(vec![anyhow::anyhow!("busy")], false), 3);
        assert_eq!(
            failed.unwrap_err().to_string(),
            crate::words::bin("Moved 2 items to the Trash · 1 failed: busy")
        );
    }
}
