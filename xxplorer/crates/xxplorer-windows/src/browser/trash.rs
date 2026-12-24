//! Recycle Bin commands in the Windows preview. Persistent undo is a separate story.
use super::{Browser, Location};
use gpui::{AppContext, Context, Window};
use std::{ffi::OsString, path::PathBuf};
use xx_ops::{
    Trash,
    windows::trash::{Receipt, delete_route::DeleteRoute},
};

pub(super) struct UndoBatch {
    folder: PathBuf,
    entries: Vec<Receipt>,
}

impl Browser {
    pub(super) fn bin_origins(&self) -> Vec<Receipt> {
        self.recycle_undo
            .iter()
            .flat_map(|batch| batch.entries.iter().cloned())
            .collect()
    }

    pub(super) fn forget_bin_undo(&mut self, mut removed: impl FnMut(&Receipt) -> bool) {
        for batch in &mut self.recycle_undo {
            batch.entries.retain(|entry| !removed(entry));
        }
        self.recycle_undo.retain(|batch| !batch.entries.is_empty());
    }

    pub(super) fn move_to_recycle_bin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mutation_busy() || self.editing_name() || self.selection.is_empty() {
            return;
        }
        let local = self.creation_destination.clone();
        let remote = self.remote_delete_parent.clone();
        if local.is_none() && remote.is_none() {
            self.creation_status = Some("Delete needs a checked Windows folder".into());
            cx.notify();
            return;
        }
        let Some(folder) = self.location.path().map(std::path::Path::to_path_buf) else {
            return;
        };
        let names: Vec<_> = self
            .selection
            .iter()
            .filter_map(|&index| self.rows().get(index))
            .map(|row| row.name.clone())
            .collect();
        self.trashing = true;
        self.creation_status = Some("Checking how to delete the selection…".into());
        window.focus(&self.focus, cx);
        let at = folder.clone();
        let task = cx.background_spawn(async move {
            let run = || -> std::io::Result<_> {
                let local = local.map(|pin| pin.open()).transpose()?;
                let directory = local.as_ref().or(remote.as_deref()).ok_or_else(|| {
                    std::io::Error::other("The checked Windows folder is unavailable")
                })?;
                let mut entries = Vec::new();
                let mut permanent = Vec::new();
                let mut error = None;
                for name in names {
                    match directory.route_delete(&name) {
                        Ok(DeleteRoute::Recycled(entry)) => entries.push(*entry),
                        Ok(DeleteRoute::Ask(offer)) => permanent.push(offer),
                        Err(failure) => {
                            error = Some(format!(
                                "Could not delete {}. {failure}",
                                name.to_string_lossy()
                            ));
                            break;
                        }
                    }
                }
                Ok((UndoBatch { folder, entries }, permanent, error))
            };
            run()
        });
        cx.spawn_in(window, async move |this, cx| {
            let outcome = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.trashing = false;
                let here = this.location.path() == Some(at.as_path());
                match outcome {
                    Err(error) if here => {
                        this.creation_status = Some(format!("Could not delete. {error}"))
                    }
                    Err(_) => (),
                    Ok((undo, permanent, error)) => {
                        let count = undo.entries.len();
                        if count > 0 {
                            this.recycle_undo.push(undo);
                        }
                        if here {
                            // Refresh after a possible Shell transaction, including partial results.
                            this.navigate(Location::Folder(at.clone()), cx);
                            this.creation_status = match (count, error) {
                                (0, error) => error,
                                (count, Some(error)) => {
                                    Some(format!("Recycled {}. {error}", count_items(count)))
                                }
                                (count, None) => Some(format!(
                                    "Recycled {} · Ctrl+Z to undo",
                                    count_items(count)
                                )),
                            };
                            if !permanent.is_empty() {
                                this.ask_permanent_delete(at, permanent, window, cx);
                            }
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn undo_recycle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mutation_busy() || self.editing_name() {
            return;
        }
        let Some(mut batch) = self.recycle_undo.pop() else {
            self.creation_status = Some("No Recycle Bin action to undo".into());
            cx.notify();
            return;
        };
        self.trashing = true;
        self.creation_status = Some("Restoring from the Recycle Bin…".into());
        window.focus(&self.focus, cx);
        let task = cx.background_spawn(async move {
            let mut count = 0;
            let mut last_name: Option<OsString> = None;
            let mut detail = None;
            let mut failure = None;
            while let Some(entry) = batch.entries.last_mut() {
                match Trash.undo_recycle(entry) {
                    Ok(restored) => {
                        count += 1;
                        last_name = Some(entry.name().to_owned());
                        detail = detail
                            .or(restored.metadata_error)
                            .or(restored.cleanup_error);
                        batch.entries.pop();
                    }
                    Err(error) => {
                        failure = Some(error.to_string());
                        break;
                    }
                }
            }
            (batch, count, last_name, detail, failure)
        });
        cx.spawn(async move |this, cx| {
            let (batch, count, last_name, detail, failure) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.trashing = false;
                if this.location.path() == Some(batch.folder.as_path()) {
                    this.navigate(Location::Folder(batch.folder.clone()), cx);
                    this.pending_selection = last_name;
                }
                if !batch.entries.is_empty() {
                    this.recycle_undo.push(batch);
                }
                this.creation_status = Some(match (count, failure, detail) {
                    (0, Some(error), _) => {
                        format!("Could not restore from the Recycle Bin. {error}")
                    }
                    (count, Some(error), _) => format!("Restored {}. {error}", count_items(count)),
                    (count, None, Some(error)) => format!(
                        "Restored {} with a metadata or cleanup difference. {error}",
                        count_items(count)
                    ),
                    (count, None, None) => format!("Restored {}", count_items(count)),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

fn count_items(count: usize) -> String {
    if count == 1 {
        "1 item".into()
    } else {
        format!("{count} items")
    }
}
