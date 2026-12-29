//! Confirm archive changes against the revision visible in the browser.

use std::path::{Component, Path, PathBuf};

use gpui::{
    AnyElement, AppContext, Context, Entity, Focusable, IntoElement, Window, div, prelude::*,
};
use mkit::text_field::TextField;
use xt_core::{
    browse::NodeId,
    engine::job::{Edit, Renaming, SourceMapping},
};

use crate::{
    bb::Button,
    browser::{Browser, Tab},
    extract_view::{button, footer, label, modal_frame, title_bar},
    job_ui::{CreateStep, JobLaunch},
    scale::px,
    theme::Palette,
};

#[derive(Clone)]
enum Changes {
    Add {
        folder: NodeId,
        sources: Vec<PathBuf>,
    },
    Remove(Vec<NodeId>),
    Rename {
        member: NodeId,
        name: Entity<TextField>,
    },
}

impl Changes {
    fn title(&self) -> &'static str {
        match self {
            Self::Add { .. } => "Add to open archive",
            Self::Remove(_) => "Delete archive members",
            Self::Rename { .. } => "Rename archive member",
        }
    }

    fn summary(&self) -> String {
        match self {
            Self::Add { sources, .. } => format!(
                "Add {} selected items to the current folder. Matching members will be replaced.",
                sources.len()
            ),
            Self::Remove(members) => format!(
                "Delete {} selected members, including the contents of selected folders.",
                members.len()
            ),
            Self::Rename { .. } => "Enter a new name in the same folder.".into(),
        }
    }
}

pub(crate) struct EditDialog {
    tab: u64,
    revision: u64,
    changes: Changes,
    preparing: bool,
    error: Option<String>,
    task: Option<gpui::Task<()>>,
}

impl Browser {
    pub(crate) fn edit_unavailable(&self) -> Option<String> {
        let Some(session) = self.tab().and_then(Tab::session) else {
            return Some("Open an archive first.".into());
        };
        session
            .check_editable()
            .err()
            .map(|error| error.to_string())
    }

    pub(crate) fn add_to_open_archive(
        &mut self,
        sources: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.tab().filter(|_| !sources.is_empty()) {
            self.open_edit(
                Changes::Add {
                    folder: tab.dir,
                    sources,
                },
                window,
                cx,
            );
        }
    }

    pub(crate) fn delete_archive_members(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tab()
            && let Some(selected) = tab.current()
        {
            let selected = tab.selection.drag_ids(&tab.view, selected.id);
            let members = tab
                .view
                .rows
                .iter()
                .filter(|row| selected.contains(&row.id))
                .map(|row| row.id)
                .collect();
            self.open_edit(Changes::Remove(members), window, cx);
        }
    }

    pub(crate) fn rename_archive_member(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(row) = self.tab().and_then(Tab::current) {
            let member = row.id;
            let value = row.name.clone();
            let name = cx.new(|cx| {
                let mut field = TextField::new(cx).with_label("New name");
                field.set_value(value, cx);
                field
            });
            self.open_edit(Changes::Rename { member, name }, window, cx);
        }
    }

    fn open_edit(&mut self, changes: Changes, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit_dialog.is_some()
            || self.jobs.shown.is_some()
            || self.create_dialog.is_some()
            || self.convert_dialog.is_some()
            || self.extract_dialog.is_some()
            || self.extract_preparation.is_some()
            || self.info_dialog.is_some()
            || self.settings_dialog.is_some()
        {
            return;
        }
        if let Some(reason) = self.edit_unavailable() {
            self.notice = Some(reason);
            cx.notify();
            return;
        }
        let Some(tab) = self.tab() else { return };
        let focus = if let Changes::Rename { name, .. } = &changes {
            Some(name.focus_handle(cx))
        } else {
            None
        };
        self.edit_dialog = Some(EditDialog {
            tab: tab.id,
            revision: tab.archive_revision,
            changes,
            preparing: false,
            error: None,
            task: None,
        });
        self.capture_modal_focus(window, cx);
        if let Some(focus) = focus {
            focus.focus(window, cx);
        }
        cx.notify();
    }

    fn submit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.edit_dialog.as_ref().filter(|dialog| !dialog.preparing) else {
            return;
        };
        let id = dialog.tab;
        let revision = dialog.revision;
        let Some(session) = self
            .tabs
            .iter()
            .find(|tab| tab.id == id && tab.archive_revision == revision)
            .and_then(Tab::session)
            .cloned()
        else {
            self.edit_dialog.as_mut().unwrap().error =
                Some("The archive view changed. Close this dialog and try again.".into());
            cx.notify();
            return;
        };
        let changes = dialog.changes.clone();
        let new_name = if let Changes::Rename { name, .. } = &changes {
            let name = name.read(cx).text().to_owned();
            let mut components = Path::new(&name).components();
            if !matches!(components.next(), Some(Component::Normal(part)) if part == name.as_str())
                || components.next().is_some()
            {
                self.edit_dialog.as_mut().unwrap().error =
                    Some("Enter a file name without a folder path.".into());
                cx.notify();
                return;
            }
            name
        } else {
            String::new()
        };
        // Keep the GPUI field on the foreground. Only native names and row IDs go to the worker.
        let changes = match changes {
            Changes::Add { folder, sources } => EditWork::Add(folder, sources),
            Changes::Remove(members) => EditWork::Remove(members),
            Changes::Rename { member, .. } => EditWork::Rename(member, new_name),
        };
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let edit = changes.request(&session)?;
                    session.checked_edit(edit)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Err(error) => {
                        if let Some(dialog) = &mut this.edit_dialog {
                            dialog.error = Some(error.to_string());
                            dialog.preparing = false;
                        }
                    }
                    Ok(request) => {
                        this.edit_dialog = None;
                        if !this.release_index_for_edit(id, revision, cx) {
                            this.notice =
                                Some("The archive view changed. Try the edit again.".into());
                            this.restore_modal_focus(window, cx);
                            cx.notify();
                            return;
                        }
                        let xt_core::engine::job::Request::CheckedEdit(ref checked) = request
                        else {
                            unreachable!("checked archive edit")
                        };
                        let archive = checked.edit.archive.clone();
                        let name = crate::extract_ui::display_path(Path::new(
                            archive.file_name().unwrap_or(archive.as_os_str()),
                        ));
                        if let Err(error) = this.launch_job(
                            JobLaunch {
                                request,
                                name,
                                open_when_done: false,
                                estimate: None,
                                preferences: None,
                                trash: None,
                                create_step: CreateStep::None,
                            },
                            window,
                            cx,
                        ) {
                            this.notice = Some(error);
                            this.reload_edited_archive(&archive, cx);
                            this.restore_modal_focus(window, cx);
                        }
                    }
                }
                cx.notify();
            });
        });
        let dialog = self.edit_dialog.as_mut().unwrap();
        dialog.error = None;
        dialog.preparing = true;
        dialog.task = Some(task);
        cx.notify();
    }

    pub(crate) fn render_edit(&self, p: Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let dialog = self.edit_dialog.as_ref()?;
        let title = dialog.changes.title();
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .child(title_bar(
                title.into(),
                String::new(),
                button(
                    "edit-close",
                    "×",
                    Button::Ghost,
                    false,
                    p,
                    cx,
                    |this, window, cx| this.dismiss_modal(window, cx),
                ),
                p,
            ))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(16.))
                    .child(label(dialog.changes.summary(), p))
                    .when_some(
                        match &dialog.changes {
                            Changes::Rename { name, .. } => Some(name.clone()),
                            _ => None,
                        },
                        |body, field| body.child(field),
                    )
                    .when_some(dialog.error.clone(), |body, error| {
                        body.child(div().text_color(p.error_text).child(error))
                    }),
            )
            .child(
                footer(p)
                    .child(button(
                        "edit-cancel",
                        "Cancel",
                        Button::Ghost,
                        false,
                        p,
                        cx,
                        |this, window, cx| this.dismiss_modal(window, cx),
                    ))
                    .child(button(
                        "edit-submit",
                        if dialog.preparing {
                            "Preparing…"
                        } else {
                            "Apply changes"
                        },
                        if dialog.preparing {
                            Button::Disabled
                        } else {
                            Button::Primary
                        },
                        true,
                        p,
                        cx,
                        |this, window, cx| this.submit_edit(window, cx),
                    )),
            );
        Some(
            modal_frame(self, "archive-edit", title, (520., 275.), content, p, cx)
                .into_any_element(),
        )
    }
}

enum EditWork {
    Add(NodeId, Vec<PathBuf>),
    Remove(Vec<NodeId>),
    Rename(NodeId, String),
}

impl EditWork {
    fn request(self, session: &xt_core::browse::ArchiveSession) -> xt_core::engine::Result<Edit> {
        let mut edit = Edit {
            archive: session.info.path.clone(),
            add: Vec::new(),
            add_as: Vec::new(),
            remove: Vec::new(),
            rename: Vec::new(),
            comment: None,
            verify: true,
        };
        match self {
            Self::Add(folder, sources) => {
                let destination = session.edit_path(folder)?;
                for source in sources {
                    let name = source.file_name().ok_or_else(|| {
                        xt_core::engine::Error::invalid_request(
                            "Each input must have a file or folder name.",
                        )
                    })?;
                    let member = destination.join(name);
                    edit.add_as.push(SourceMapping { source, member });
                }
            }
            Self::Remove(members) => {
                edit.remove = members
                    .into_iter()
                    .map(|id| session.edit_path(id))
                    .collect::<Result<_, _>>()?;
            }
            Self::Rename(member, name) => {
                let from = session.edit_path(member)?;
                let to = from.with_file_name(name);
                if from == to {
                    return Err(xt_core::engine::Error::invalid_request(
                        "Enter a different name.",
                    ));
                }
                edit.rename.push(Renaming { from, to });
            }
        }
        Ok(edit)
    }
}
