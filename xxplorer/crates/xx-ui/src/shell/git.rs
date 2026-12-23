//! Git badges on the items of a folder in a work tree (polish backlog B24). Git is asked off
//! the UI thread when the folder is shown, and again when something in it changes, when the
//! index or HEAD changes (a commit or `git add` in a terminal), or now and then for changes
//! deeper down. Outside a work tree, after one look for `.git`, nothing runs.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{AppContext as _, Context, Task};
use xx_core::Entry;
use xx_sys::git::{Folder, GitStatus, Repo};

use super::Shell;

/// How often to look at the index, HEAD and the folder's own changes.
const TICK: Duration = Duration::from_secs(2);
/// Ticks between asking anyway, for changes in folders further down.
const ANYWAY: u32 = 5;

#[derive(Default)]
pub(super) struct GitWatch {
    task: Option<Task<()>>,
    /// The folder asked about; its badges stay while it is read again.
    dir: PathBuf,
    folder: Folder,
    /// Changes the folder's watcher saw; Git is asked again after one.
    changes: u64,
}

impl Shell {
    /// Ask Git about the folder shown, and keep asking while it is shown.
    pub(super) fn follow_git(&mut self, cx: &mut Context<Self>) {
        let mut was = std::mem::take(&mut self.git);
        if was.dir == self.location {
            self.git.folder = std::mem::take(&mut was.folder);
        }
        self.git.dir = self.location.clone();
        if !crate::settings::general(cx).git_status
            || !self.visible
            || self.is_searching()
            || self.is_trash()
            || xx_core::fs::on_network_mount(&self.location)
        {
            self.git = GitWatch::default();
            return;
        }
        let dir = self.location.clone();
        self.git.task = Some(cx.spawn(async move |this, cx| {
            let found = {
                let dir = dir.clone();
                cx.background_spawn(async move { Repo::of(&dir) }).await
            };
            let Some(repo) = found else {
                let _ = this.update(cx, |this, cx| {
                    if this.git.folder != Folder::default() {
                        this.git.folder = Folder::default();
                        cx.notify();
                    }
                });
                return;
            };
            let mut last = None;
            let mut ticks = 0;
            loop {
                let Ok((on, changes)) = this.update(cx, |this, cx| {
                    (crate::settings::general(cx).git_status, this.git.changes)
                }) else {
                    return;
                };
                let stamp = (repo.stamp(), changes);
                if on && (last.as_ref() != Some(&stamp) || ticks >= ANYWAY) {
                    last = Some(stamp);
                    ticks = 0;
                    let (repo, dir) = (repo.clone(), dir.clone());
                    let folder = cx
                        .background_spawn(async move { repo.status(&dir) })
                        .await
                        .unwrap_or_default();
                    let still = this.update(cx, |this, cx| {
                        if this.git.folder != folder {
                            this.git.folder = folder;
                            cx.notify();
                        }
                    });
                    if still.is_err() {
                        return;
                    }
                }
                ticks += 1;
                cx.background_executor().timer(TICK).await;
            }
        }));
    }

    /// Stop asking, and forget the badges.
    pub(super) fn forget_git(&mut self) {
        self.git = GitWatch::default();
    }

    /// The watcher saw an item of the folder change.
    pub(super) fn git_item_changed(&mut self) {
        self.git.changes += 1;
    }

    /// The badge for `e`, an item of the folder shown.
    pub(super) fn git_status(&self, e: &Entry, cx: &gpui::App) -> Option<GitStatus> {
        if self.git.dir != self.location
            || e.path.parent() != Some(self.location.as_path())
            || !crate::settings::general(cx).git_status
        {
            return None;
        }
        let name: OsString = e.path.file_name()?.to_owned();
        match self.git.folder.items.get(&name) {
            Some(&status) => Some(status),
            None => self.git.folder.untracked.then_some(GitStatus::Untracked),
        }
    }
}
