//! Finder aliases and their originals (MAC-F10), and links to several items on Windows (WIN-O09).

use std::path::PathBuf;

use gpui::{AppContext as _, Context, PathPromptOptions, Window};
use xx_core::access::Need;

#[cfg(not(windows))]
use super::is_package;
use super::{MakeAlias, Shell, ShowOriginal};

pub(crate) const MAKE: &str = crate::words::on_windows("Create shortcut", "Make alias");
#[cfg(not(target_os = "linux"))]
const FAILED: &str =
    crate::words::on_windows("Could not create the shortcut", "Could not make an alias");
pub(crate) const SHOW: &str = "Show original";

impl Shell {
    /// ⌃⌘A: an alias of each selected item, next to it.
    pub(super) fn make_alias(&mut self, _: &MakeAlias, _: &mut Window, cx: &mut Context<Self>) {
        let targets = self.selected_paths();
        // Search results and Recent come from many folders, and have no "next to it" on screen.
        if !self.is_trash() && !self.is_searching() && !self.covered() {
            let folder = self.folder_of(targets.iter().map(PathBuf::as_path));
            self.make_aliases(targets, folder, cx);
        }
    }

    pub(super) fn make_aliases(
        &mut self,
        targets: Vec<PathBuf>,
        folder: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let possible = !targets.is_empty() && !self.refused(&folder, Need::Create, cx);
        #[cfg(target_os = "linux")]
        let _ = possible;
        #[cfg(not(target_os = "linux"))]
        if possible {
            let parent = folder.clone();
            let task = cx.background_spawn(async move {
                xx_ops::UndoHistory::new(crate::operations::job_directory())
                    .make_aliases(&parent, &targets)
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |shell, cx| match result {
                    Ok((made, errors)) => {
                        if !made.is_empty() && shell.location == folder {
                            shell.load(folder, made, cx);
                        }
                        if let Some(error) = errors.first() {
                            shell.status_notice(format!("{FAILED} · {error:#}"), cx);
                        }
                    }
                    Err(error) => shell.status_notice(format!("{FAILED} · {error:#}"), cx),
                });
            })
            .detach();
        }
    }

    /// Open what an alias leads to: a folder here, a file in its app.
    pub(super) fn open_alias(
        &mut self,
        alias: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A shortcut to a program can hold more than its path, and Windows finds what was moved. So
        // only a folder is gone to from here.
        #[cfg(windows)]
        {
            let location = self.location.clone();
            let path = alias.clone();
            // It may be on a server.
            let task = cx.background_spawn(async move {
                xx_core::alias::resolve(&path, false)
                    .ok()
                    .filter(|to| to.is_dir())
            });
            cx.spawn_in(window, async move |this, cx| {
                let folder = task.await;
                let _ = this.update_in(cx, |shell, window, cx| {
                    if shell.location != location {
                        return; // The user has moved on.
                    }
                    match folder {
                        Some(folder) => shell.navigate(folder, cx),
                        None => shell.file_or_archive(alias, window, cx),
                    }
                });
            })
            .detach();
        }
        #[cfg(not(windows))]
        self.with_original(alias, window, cx, |shell, original, window, cx| {
            if original.is_dir() && !is_package(&original) {
                shell.navigate(original, cx);
            } else {
                shell.file_or_archive(original, window, cx);
            }
        });
    }

    /// ⌘R: go to the folder that holds the original of an alias or a link, and select it.
    pub(super) fn show_original(
        &mut self,
        _: &ShowOriginal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected = self.listing.selected_entries();
        let [entry] = selected.as_slice() else {
            return;
        };
        let path = entry.path.clone();
        if entry.is_alias {
            self.with_original(path, window, cx, |shell, original, _, cx| {
                shell.show_item(original, cx)
            });
        } else if entry.is_symlink {
            let original = std::fs::read_link(&path)
                .ok()
                .and_then(|to| Some(path.parent()?.join(to)))
                .filter(|to| std::fs::symlink_metadata(to).is_ok());
            match original {
                Some(original) => self.show_item(original, cx),
                None => self.status_notice("What this link points to is gone".into(), cx),
            }
        } else if self.is_searching() {
            // V4: in search results, Recents and Tags, Finder's ⌘R: the item in its folder.
            self.show_item(path, cx);
        }
    }

    fn show_item(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        match path.parent() {
            Some(folder) => self.navigate_and_select(folder.to_path_buf(), vec![path.clone()], cx),
            None => self.navigate(path, cx),
        }
    }

    fn with_original(
        &mut self,
        alias: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let location = self.location.clone();
        let path = alias.clone();
        // It may have to connect to a server.
        let task = cx.background_spawn(async move { xx_core::alias::resolve(&path, true) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.location != location {
                    return; // The user has moved on.
                }
                match result {
                    Ok(original) => then(shell, original, window, cx),
                    Err(_) if cfg!(windows) => {
                        shell.status_notice("What this shortcut leads to can't be found".into(), cx)
                    }
                    Err(_) => shell.ask_for_original(alias, window, cx),
                }
            });
        })
        .detach();
    }

    /// Pick what a broken alias should lead to from now on.
    pub(super) fn choose_original(&mut self, alias: PathBuf, cx: &mut Context<Self>) {
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        #[cfg(target_os = "macos")]
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = pick.await else {
                return;
            };
            let Some(original) = paths.into_iter().next() else {
                return;
            };
            let path = alias.clone();
            let result = cx
                .background_spawn(async move { xx_ops::repair_alias(&path, &original) })
                .await;
            let _ = this.update(cx, |shell, cx| match result {
                Ok(()) => shell.status_notice("The alias has a new original".into(), cx),
                Err(error) => {
                    shell.status_notice(format!("Could not repair the alias · {error:#}"), cx)
                }
            });
        })
        .detach();
        #[cfg(not(target_os = "macos"))]
        let _ = (pick, alias);
    }
}
