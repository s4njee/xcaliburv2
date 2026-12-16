//! Removing an app with what it leaves behind (MAC-S15). Everything is listed first, and all of
//! it goes to the Trash in one step that Undo takes back.

use std::path::{Path, PathBuf};

use gpui::{
    AppContext, Context, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement,
    Render, StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder,
};
use mkit::button::{Button, Variant};
use mkit::checkbox::{ChangeRequested, Checkbox};
use mkit::dialog::Dialog;
use xx_core::entry::format_size;
use xx_sys::app_info;

use super::Shell;
use crate::scale::px;
use crate::theme::palette;

pub(super) struct Uninstall {
    name: String,
    items: Vec<(PathBuf, u64, Entity<Checkbox>)>,
    _subs: Vec<Subscription>,
}

/// What goes to the Trash; `None`: cancelled.
pub(super) struct Done(Option<Vec<PathBuf>>);
impl EventEmitter<Done> for Uninstall {}

/// Apps that came with the Mac stay, as does what isn't installed.
pub(super) fn can_uninstall(app: &Path) -> bool {
    app_info::is_app(app) && !app.starts_with("/System") && !app.starts_with("/Volumes")
}

impl Uninstall {
    fn new(name: String, found: Vec<(PathBuf, u64)>, cx: &mut Context<Self>) -> Self {
        let home = xx_desktop::xdg::home();
        let mut subs = Vec::new();
        let items = (found.into_iter())
            .map(|(path, size)| {
                let label = match path.strip_prefix(&home) {
                    Ok(rest) => format!("~/{}", rest.to_string_lossy()),
                    Err(_) => path.to_string_lossy().into_owned(),
                };
                let checkbox = cx.new(|_| Checkbox::new(label, true));
                subs.push(
                    cx.subscribe(&checkbox, |_, checkbox, event: &ChangeRequested, cx| {
                        let on = event.0;
                        checkbox.update(cx, |checkbox, cx| checkbox.set_checked(on, cx));
                        cx.notify();
                    }),
                );
                (path, size, checkbox)
            })
            .collect();
        Self {
            name,
            items,
            _subs: subs,
        }
    }

    fn chosen(&self, cx: &Context<Self>) -> (Vec<PathBuf>, u64) {
        let chosen = self
            .items
            .iter()
            .filter(|(_, _, c)| c.read(cx).is_checked());
        chosen.fold((Vec::new(), 0), |(mut paths, total), (path, size, _)| {
            paths.push(path.clone());
            (paths, total + size)
        })
    }
}

impl Render for Uninstall {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let (chosen, total) = self.chosen(cx);
        let (none, close, accept) = (chosen.is_empty(), cx.weak_entity(), cx.weak_entity());
        let rows = self.items.iter().map(|(_, size, checkbox)| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(div().flex_1().min_w_0().truncate().child(checkbox.clone()))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(p.text_muted)
                        .child(format_size(*size)),
                )
        });
        div()
            .w(px(520.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().whitespace_normal().child(format!(
                "These belong to “{}”. What is ticked goes to the Trash, and Undo brings it back.",
                self.name
            )))
            .child(
                div()
                    .id("uninstall-items")
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .max_h(px(280.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .when(self.items.len() == 1, |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.text_muted)
                        .child("Nothing else in your Library has its name."),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(p.text_muted)
                            .child(format_size(total)),
                    )
                    .child(
                        Button::new("Cancel")
                            .id(0)
                            .variant(Variant::Outline)
                            .on_activate(move |_, cx| {
                                let _ = close.update(cx, |_, cx| cx.emit(Done(None)));
                            }),
                    )
                    .child(
                        Button::new("Move to Trash")
                            .id(1)
                            .variant(Variant::Destructive)
                            .disabled(none)
                            .on_activate(move |_, cx| {
                                let _ = accept.update(cx, |this, cx| {
                                    let (chosen, _) = this.chosen(cx);
                                    cx.emit(Done(Some(chosen)));
                                });
                            }),
                    ),
            )
    }
}

impl Shell {
    pub(super) fn prompt_uninstall(
        &mut self,
        app: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(info) = app_info::read(&app).filter(|_| can_uninstall(&app)) else {
            return;
        };
        if xx_sys::openers::is_open(&app) {
            self.status_notice(format!("“{}” is open. Quit it first.", info.name), cx);
            return;
        }
        let name = info.name.clone();
        let task = cx.background_spawn(async move {
            let library = xx_desktop::xdg::home().join("Library");
            let mut found = vec![app];
            found.extend(app_info::leftovers(&info, &library));
            let sizes = found.into_iter().map(|path| {
                let size = app_info::size(&path);
                (path, size)
            });
            sizes.collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let found = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.show_uninstall(name, found, window, cx)
            });
        })
        .detach();
    }

    pub(super) fn show_uninstall(
        &mut self,
        name: String,
        found: Vec<(PathBuf, u64)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = format!("Uninstall “{name}”");
        let form = cx.new(|cx| Uninstall::new(name.clone(), found, cx));
        let done = cx.subscribe_in(&form, window, move |shell, _, event: &Done, window, cx| {
            shell.dismiss_prompt(window, cx);
            if let Some(paths) = event.0.clone() {
                shell.uninstall(name.clone(), paths, cx);
            }
        });
        let dialog = cx.new(move |cx| {
            let mut dialog = Dialog::with_content(title, move || form.clone());
            dialog.set_open(true, cx);
            dialog
        });
        self.show_dialog(dialog, vec![done], window, cx);
    }

    fn uninstall(&mut self, name: String, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let count = paths.len();
        let task = cx.background_spawn(async move {
            let trash = xx_ops::Trash::system(&xx_desktop::xdg::data_home());
            xx_ops::UndoHistory::new(crate::operations::job_directory()).trash(&trash, &paths)
        });
        cx.spawn(async move |this, cx| {
            let (moved, errors) = task.await;
            let _ = this.update(cx, |this, cx| {
                let text = match errors.first() {
                    None => format!("“{name}” is in the Trash · Undo brings it back"),
                    Some(error) => format!("{moved} of {count} are in the Trash · {error:#}"),
                };
                this.status_notice(text, cx);
            });
        })
        .detach();
    }
}
