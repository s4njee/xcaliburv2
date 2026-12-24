//! WIN-T03. The only UI path that consumes a no-recycle permanent-delete offer.
use super::{Browser, Location};
use gpui::{AppContext, Context, Entity, Focusable, Subscription, Window, div, prelude::*, px};
use mkit::{
    button::{Button, Variant},
    core::theme::Theme,
    dialog::{Dialog, OpenChanged},
};
use std::path::PathBuf;
use xx_core::windows_path::display_folder;
use xx_ops::windows::trash::delete_route::PermanentOffer;

pub(super) struct Confirmation {
    pub(super) dialog: Entity<Dialog>,
    _closed: Subscription,
    folder: PathBuf,
    items: Vec<PermanentOffer>,
}

impl Browser {
    pub(super) fn ask_permanent_delete(
        &mut self,
        folder: PathBuf,
        items: Vec<PermanentOffer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = items.len();
        let mut reasons: Vec<_> = items.iter().map(|offer| offer.reason.to_string()).collect();
        reasons.sort_unstable();
        reasons.dedup();
        let explanation = reasons.join(". ") + ".";
        let folder_label = display_folder(&folder);
        let mut names: Vec<_> = items
            .iter()
            .take(5)
            .map(|offer| offer.name().to_string_lossy().into_owned())
            .collect();
        if count > names.len() {
            names.push(format!("and {} more", count - names.len()));
        }
        let description = if count == 1 {
            "This will permanently delete one item and cannot be undone.".into()
        } else {
            format!("This will permanently delete {count} items and cannot be undone.")
        };
        let theme = *cx.global::<Theme>();
        let gap = px(theme.spacing.small);
        let weak = cx.weak_entity();
        let dialog = cx.new(|cx| {
            let mut dialog = Dialog::with_content("Delete permanently?", move || {
                let cancel = weak.clone();
                let confirm = weak.clone();
                div()
                    .w(px(390.))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap(gap)
                    .child(explanation.clone())
                    .child(description.clone())
                    .child(super::appearance::Hint(folder_label.clone(), false))
                    .children(
                        names
                            .iter()
                            .map(|name| div().truncate().child(name.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(gap)
                            .child(
                                Button::new("Cancel")
                                    .id(0)
                                    .variant(Variant::Outline)
                                    .on_activate(move |window, cx| {
                                        let _ = cancel.update(cx, |view, cx| {
                                            view.cancel_permanent_delete(window, cx)
                                        });
                                    }),
                            )
                            .child(
                                Button::new("Delete permanently")
                                    .id(1)
                                    .variant(Variant::Destructive)
                                    .on_activate(move |window, cx| {
                                        let _ = confirm.update(cx, |view, cx| {
                                            view.confirm_permanent_delete(window, cx)
                                        });
                                    }),
                            ),
                    )
            });
            dialog.set_open(true, cx);
            dialog
        });
        let closed = cx.subscribe_in(
            &dialog,
            window,
            |view, _, event: &OpenChanged, window, cx| {
                if !event.0 {
                    view.cancel_permanent_delete(window, cx);
                }
            },
        );
        self.permanent_delete = Some(Confirmation {
            dialog: dialog.clone(),
            _closed: closed,
            folder,
            items,
        });
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let focus = dialog.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            })
        });
        cx.notify();
    }

    pub(super) fn drop_permanent_offer(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(Confirmation { items, .. }) = self.permanent_delete.take() {
            // Even releasing a disconnected SMB handle must not block input.
            cx.background_spawn(async move { drop(items) }).detach();
            true
        } else {
            false
        }
    }

    fn cancel_permanent_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.drop_permanent_offer(cx) {
            window.focus(&self.focus, cx);
            if self.creation_status.is_none() {
                self.creation_status = Some("Permanent deletion canceled".into());
            }
            cx.notify();
        }
    }

    fn confirm_permanent_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Confirmation { folder, items, .. }) = self.permanent_delete.take() else {
            return;
        };
        self.trashing = true;
        self.creation_status = Some("Deleting the confirmed items permanently…".into());
        window.focus(&self.focus, cx);
        let work = cx.background_spawn(async move {
            let mut removed = 0;
            let mut partial = None;
            for offer in items {
                match offer.confirm(|_, _| Ok(())) {
                    Ok(_) => removed += 1,
                    Err(error) => {
                        partial = Some(error);
                        break;
                    }
                }
            }
            (folder, removed, partial)
        });
        cx.spawn(async move |weak, cx| {
            let (folder, removed, failed) = work.await;
            let _ = weak.update(cx, |view, cx| {
                view.trashing = false;
                if view.location.path() == Some(folder.as_path()) {
                    view.navigate(Location::Folder(folder), cx);
                    view.creation_status = Some(match failed {
                        Some(error) => {
                            format!("Permanently deleted {removed} selected items. {error}")
                        }
                        None => format!(
                            "Permanently deleted {removed} {}",
                            if removed == 1 { "item" } else { "items" }
                        ),
                    });
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
