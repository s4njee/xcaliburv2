//! Draft mode in a pane (LAB-1): the folder as the draft has it, edits that go into the draft
//! instead of to the disk, the bar that says so, and Apply.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use gpui::{AnyElement, App, Context, IntoElement, ParentElement, Styled, div, prelude::*, px};
use mkit::button::{Button, Size as ButtonSize, Variant};
use xx_core::draft::{Draft, Mark, Refused};

use super::{Shell, annotate};
use crate::Desktop;
use crate::drafts::{self, Drafting};
use crate::theme::Palette;

impl Shell {
    pub(super) fn drafting(&self, cx: &App) -> bool {
        drafts::on(cx)
    }

    /// Every pane shows the draft as it changes, and the disk again once it is gone.
    pub(super) fn observe_drafts(cx: &mut Context<Self>) {
        if !cx.has_global::<Drafting>() {
            return;
        }
        cx.observe_global::<Drafting>(|this, cx| {
            if !this.visible
                || this.is_trash()
                || this.gallery.is_some()
                || this.computer.is_some()
                || this.is_searching()
            {
                return;
            }
            let mut location = this.location.clone();
            // A folder only the draft had: the nearest one the disk has.
            if !drafts::on(cx) {
                while std::fs::symlink_metadata(&location).is_err() {
                    match location.parent() {
                        Some(parent) => location = parent.to_path_buf(),
                        None => break,
                    }
                }
            }
            let keep = if this.pending_select.is_empty() {
                this.selected_paths()
            } else {
                std::mem::take(&mut this.pending_select)
            };
            this.load(location, keep, cx);
        })
        .detach();
    }

    /// [`Self::load`] while drafting: the drafted folder, listed in one go, with its marks.
    pub(super) fn load_drafted(&mut self, draft: Draft, generation: u64, cx: &mut Context<Self>) {
        let location = self.location.clone();
        let opts = self.opts();
        let mime = cx.try_global::<Desktop>().map(|d| d.mime.clone());
        let task = cx.background_spawn(async move {
            let items = draft.list(&location, &opts)?;
            let mut marks = HashMap::new();
            let entries = (items.into_iter())
                .map(|(mut entry, mark)| {
                    annotate(&mut entry, mime.as_deref());
                    if let Some(mark) = mark {
                        marks.insert(entry.path.clone(), mark);
                    }
                    entry
                })
                .collect::<Vec<_>>();
            std::io::Result::Ok((entries, marks))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.listing.loading = false;
                match result {
                    Ok((entries, marks)) => {
                        this.listing.add_batch(entries);
                        this.draft_marks = marks;
                    }
                    Err(error) => this.listing_failed(&error, cx),
                }
                this.apply_pending_select();
                this.pending_select.clear();
                this.apply_pending_scroll();
                if std::mem::take(&mut this.select_first)
                    && this.listing.selection_len() == 0
                    && !this.listing.is_empty()
                {
                    this.listing.select_only(0);
                }
                this.publish(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Change the draft; a refusal is said in the status bar.
    fn draft_edit<R>(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Draft) -> Result<R, Refused>,
    ) -> Option<R> {
        match drafts::edit(cx, edit) {
            Ok(result) => Some(result),
            Err(message) => {
                self.status_notice(message, cx);
                None
            }
        }
    }

    /// While drafting, what a draft can't hold waits: say so. True if it is held back.
    pub(super) fn held_by_draft(&mut self, what: &str, cx: &mut Context<Self>) -> bool {
        let held = self.drafting(cx);
        if held {
            let message = format!("{what} waits for the draft: apply or discard it first");
            self.status_notice(message, cx);
        }
        held
    }

    pub(super) fn draft_move(
        &mut self,
        paths: Vec<PathBuf>,
        destination: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.draft_edit(cx, |d| d.move_into(&paths, &destination));
    }

    pub(super) fn draft_trash(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.draft_edit(cx, |d| d.trash(&paths));
    }

    pub(super) fn draft_rename(
        &mut self,
        mappings: Vec<(PathBuf, std::ffi::OsString)>,
        cx: &mut Context<Self>,
    ) {
        // All or none: the draft is changed as a copy.
        self.draft_edit(cx, |d| {
            for (path, name) in &mappings {
                d.rename(path, name)?;
            }
            Ok(())
        });
    }

    pub(super) fn draft_new_folder(
        &mut self,
        directory: PathBuf,
        name: std::ffi::OsString,
        cx: &mut Context<Self>,
    ) {
        if let Some(folder) = self.draft_edit(cx, |d| d.new_folder(&directory, &name)) {
            self.pending_select = vec![folder];
        }
    }

    /// New Folder with Selection, drafted: a folder named as Finder names it, with the items.
    pub(super) fn draft_folder_with_selection(
        &mut self,
        items: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let here = self.location.clone();
        let folder = self.draft_edit(cx, |d| {
            let name = std::iter::once("New Folder With Items".to_owned())
                .chain((2..100).map(|n| format!("New Folder With Items {n}")))
                .find(|name| d.real_of(&here.join(name)).is_none())
                .ok_or(Refused::BadName)?;
            let folder = d.new_folder(&here, OsStr::new(&name))?;
            d.move_into(&items, &folder)?;
            Ok(folder)
        });
        if let Some(folder) = folder {
            self.pending_select = vec![folder];
        }
    }

    /// Ctrl+Z while drafting takes back the draft's last step.
    pub(super) fn draft_undo(&mut self, cx: &mut Context<Self>) {
        let words = self.draft_edit(cx, |d| {
            let last = d.steps().len().checked_sub(1);
            let words = last.and_then(|last| d.describe(last));
            d.undo();
            Ok(words)
        });
        if let Some(words) = words {
            let message = match words {
                Some(words) => format!("Taken back: {words}"),
                None => "The draft has no changes".into(),
            };
            self.status_notice(message, cx);
        }
    }

    pub(super) fn toggle_draft(&mut self, cx: &mut Context<Self>) {
        match drafts::state(cx) {
            None => drafts::start(cx),
            Some(d) if d.draft.is_empty() => drafts::discard(cx),
            Some(d) => {
                let n = d.draft.steps().len();
                let message = format!(
                    "The draft has {n} {}: apply or discard {} in the bar",
                    if n == 1 { "change" } else { "changes" },
                    if n == 1 { "it" } else { "them" },
                );
                self.status_notice(message, cx);
            }
        }
    }

    /// Apply the draft's steps in order, in the background; what is left if one fails stays.
    fn apply_draft(&mut self, cx: &mut Context<Self>) {
        let Some(d) = drafts::state(cx) else { return };
        if d.applying.is_some() || d.draft.is_empty() {
            return;
        }
        let mut draft = d.draft.clone();
        let file = d.file.clone();
        let total = draft.steps().len();
        cx.update_global::<Drafting, _>(|d, _| d.applying = Some((0, total)));
        let (tx, rx) = async_channel::unbounded::<usize>();
        let task = cx.background_spawn(async move {
            let jobs = crate::operations::job_directory();
            let history = xx_ops::UndoHistory::new(jobs.clone());
            let trash = xx_ops::Trash::system(&xx_desktop::xdg::data_home());
            let applied = xx_ops::draft::apply(
                &mut draft,
                &jobs,
                &history,
                &trash,
                |draft| drafts::save(file.as_deref(), draft),
                |done, _| {
                    let _ = tx.send_blocking(done);
                    false
                },
            );
            (draft, applied)
        });
        cx.spawn(async move |this, cx| {
            while let Ok(done) = rx.recv().await {
                cx.update(|cx| {
                    cx.update_global::<Drafting, _>(|d, _| d.applying = Some((done, total)))
                });
            }
            let (draft, applied) = task.await;
            let _ = this.update(cx, |this, cx| {
                let left = draft.steps().len();
                let message = match &applied.error {
                    None => format!(
                        "Applied the draft: {} {}",
                        applied.done,
                        if applied.done == 1 { "change" } else { "changes" }
                    ),
                    Some(error) => format!(
                        "Applied {} of {total}, then stopped: {error:#}. The rest is still in the draft.",
                        applied.done
                    ),
                };
                cx.update_global::<Drafting, _>(|d, _| {
                    d.on = left > 0;
                    d.draft = draft;
                    d.applying = None;
                });
                this.status_notice(message, cx);
                super::mutations::trash_changed(cx);
            });
        })
        .detach();
    }

    /// The bar over a drafted folder: how many changes, and Apply or Discard.
    pub(super) fn render_draft_bar(
        &self,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let d = drafts::state(cx)?;
        let count = d.draft.steps().len();
        let applying = d.applying;
        let summary = match applying {
            Some((done, total)) => format!("Applying the draft… {done} of {total}"),
            None if count == 0 => "Nothing changes on disk until you apply · no changes yet".into(),
            None => format!(
                "{count} {} · nothing changes on disk until you apply",
                if count == 1 { "change" } else { "changes" }
            ),
        };
        let changes = (self.draft_changes_open && count > 0).then(|| {
            (0..count)
                .filter_map(|i| Some(div().child(format!("{}. {}", i + 1, d.draft.describe(i)?))))
                .collect::<Vec<_>>()
        });
        let buttons = applying.is_none().then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .when(count > 0, |row| {
                    row.child(
                        Button::new(if self.draft_changes_open {
                            "Hide changes"
                        } else {
                            "Show changes"
                        })
                        .id(1)
                        .size(ButtonSize::Small)
                        .variant(Variant::Ghost)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.draft_changes_open = !this.draft_changes_open;
                            cx.notify();
                        })),
                    )
                })
                .child(
                    Button::new(if count == 0 { "Stop" } else { "Discard" })
                        .id(2)
                        .size(ButtonSize::Small)
                        .variant(Variant::Outline)
                        .on_click(cx.listener(|_, _, _, cx| drafts::discard(cx))),
                )
                .child(
                    Button::new("Apply")
                        .id(3)
                        .size(ButtonSize::Small)
                        .variant(Variant::Default)
                        .disabled(count == 0)
                        .on_click(cx.listener(|this, _, _, cx| this.apply_draft(cx))),
                )
        });
        Some(
            div()
                .id("draft-bar")
                .flex_none()
                .flex()
                .flex_col()
                .border_b_1()
                .border_color(p.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .h(px(44.))
                        .px(px(12.))
                        .child(
                            div()
                                .flex_none()
                                .px(px(6.))
                                .rounded(px(4.))
                                .bg(p.accent)
                                .text_color(p.accent_text)
                                .child("Draft"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(p.text_muted)
                                .child(summary),
                        )
                        .children(buttons),
                )
                .children(changes.map(|lines| {
                    div()
                        .id("draft-changes")
                        .max_h(px(180.))
                        .overflow_y_scroll()
                        .px(px(12.))
                        .pb(px(8.))
                        .text_color(p.text_muted)
                        .children(lines)
                }))
                .into_any_element(),
        )
    }

    /// The tag after a name in List view: how the draft changed it.
    pub(super) fn draft_mark(&self, path: &Path, p: Palette) -> Option<AnyElement> {
        let mark = self.draft_marks.get(path)?;
        let name = |path: &Path| {
            path.file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned()
        };
        let (text, color) = match mark {
            Mark::Renamed(old) => (format!("was “{}”", old.to_string_lossy()), p.accent),
            Mark::MovedFrom(dir) => (format!("from “{}”", name(dir)), p.accent),
            Mark::New => ("new".to_owned(), p.accent),
            Mark::Trash => (crate::words::bin("to Trash"), p.danger),
        };
        Some(
            div()
                .flex_none()
                .px(px(6.))
                .rounded(px(4.))
                .border_1()
                .border_color(color)
                .text_color(color)
                .text_size(px(11.))
                .child(text)
                .into_any_element(),
        )
    }

    pub(super) fn draft_trashing(&self, path: &Path) -> bool {
        matches!(self.draft_marks.get(path), Some(Mark::Trash))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn names(shell: &Shell) -> Vec<(String, Option<Mark>)> {
        let mut names: Vec<_> = (shell.listing.entries().iter())
            .map(|e| {
                (
                    e.display_name.clone(),
                    shell.draft_marks.get(&e.path).cloned(),
                )
            })
            .collect();
        names.sort_by(|a, b| a.0.cmp(&b.0));
        names
    }

    #[gpui::test]
    fn edits_go_into_the_draft_and_not_to_the_disk(cx: &mut TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().canonicalize().unwrap();
        std::fs::create_dir(folder.join("sub")).unwrap();
        for file in ["a.txt", "b.txt", "keep.txt"] {
            std::fs::write(folder.join(file), file).unwrap();
        }
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
            // In memory only: never the real draft file.
            cx.set_global(Drafting {
                on: true,
                ..Drafting::default()
            });
        });
        let (shell, cx) = cx.add_window_view(|_, cx| Shell::new(folder.clone(), cx));
        cx.run_until_parked();
        let (a, b, sub) = (
            folder.join("a.txt"),
            folder.join("b.txt"),
            folder.join("sub"),
        );
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.rename_with_undo(folder.clone(), vec![(a.clone(), "c.txt".into())], cx);
                shell.trash_items(vec![b.clone()], window, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                names(shell.read(cx)),
                [
                    ("b.txt".into(), Some(Mark::Trash)),
                    ("c.txt".into(), Some(Mark::Renamed("a.txt".into()))),
                    ("keep.txt".into(), None),
                    ("sub".into(), None),
                ]
            );
        });
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.move_files(vec![folder.join("c.txt")], sub.clone(), window, cx);
                // Copies wait for the draft.
                assert!(shell.held_by_draft("Copying", cx));
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let listed: Vec<_> = names(shell.read(cx)).into_iter().map(|n| n.0).collect();
            assert_eq!(listed, ["b.txt", "keep.txt", "sub"]);
            assert_eq!(cx.global::<Drafting>().draft.steps().len(), 3);
        });
        // The disk is as it was.
        assert!(a.exists() && b.exists() && !sub.join("c.txt").exists());
        cx.update(|_, cx| shell.update(cx, |shell, cx| shell.navigate(sub.clone(), cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(
                names(shell.read(cx)),
                [("c.txt".into(), Some(Mark::MovedFrom(folder.clone())))]
            );
        });
        // Ctrl+Z takes back the move; Discard shows the disk again.
        cx.update(|_, cx| shell.update(cx, |shell, cx| shell.undo_file_operation(cx)));
        cx.run_until_parked();
        cx.update(|_, cx| assert!(shell.read(cx).listing.entries().is_empty()));
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                drafts::discard(cx);
                shell.navigate(folder.clone(), cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let listed: Vec<_> = names(shell.read(cx)).into_iter().collect();
            assert_eq!(
                listed,
                [
                    ("a.txt".into(), None),
                    ("b.txt".into(), None),
                    ("keep.txt".into(), None),
                    ("sub".into(), None),
                ]
            );
            assert!(!drafts::on(cx));
        });
    }
}
