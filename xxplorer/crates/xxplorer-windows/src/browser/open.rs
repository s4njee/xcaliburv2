//! Opening files (WIN-S03, WIN-S06): each with its app, and what would run only after a question.
use super::Browser;
use gpui::{AppContext, Context, Entity, Focusable, Subscription, Window, div, prelude::*, px};
use mkit::{
    button::{Button, Variant},
    core::theme::Theme,
    dialog::{Dialog, OpenChanged},
};
use std::path::PathBuf;
use xx_core::windows_path::display_folder;
use xx_desktop::executables::program;

pub(super) struct RunOffer {
    pub(super) dialog: Entity<Dialog>,
    _closed: Subscription,
    path: PathBuf,
}

impl Browser {
    /// Open a file that isn't a folder. What it is gets looked up away from the window's thread:
    /// a share can take its time.
    pub(super) fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let work = cx.background_spawn(async move {
            let runs = program(&path).is_some();
            (path, runs)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (path, runs) = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !runs {
                    this.hand_over(path, cx);
                } else if this.run_offer.is_none()
                    && !this.mutation_busy()
                    && !this.editing_name()
                    && this.rows().iter().any(|row| row.path == path)
                {
                    this.ask_to_run(path, window, cx);
                }
            });
        })
        .detach();
    }

    fn hand_over(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let name = display_name(&path);
        let work = cx.background_spawn(async move { xx_winapi::shell_item::open(&path) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = work.await {
                let _ = this.update(cx, |this, cx| {
                    this.creation_status = Some(format!("Could not open {name}: {error}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn ask_to_run(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let theme = *cx.global::<Theme>();
        let gap = px(theme.spacing.small);
        let name = display_name(&path);
        let folder = path.parent().map(display_folder).unwrap_or_default();
        let weak = cx.weak_entity();
        let dialog = cx.new(|cx| {
            let mut dialog = Dialog::with_content("Run this program?", move || {
                let (cancel, run) = (weak.clone(), weak.clone());
                div()
                    .w(px(390.))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap(gap)
                    // Whole, since the end of the name is what says it's a program.
                    .child(name.clone())
                    .child("It can change your files and settings. Run it only if you trust it.")
                    .child(super::appearance::Hint(folder.clone(), false))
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
                                            view.close_run_offer(window, cx);
                                        });
                                    }),
                            )
                            .child(Button::new("Run").id(1).on_activate(move |window, cx| {
                                let _ = run.update(cx, |view, cx| {
                                    if let Some(path) = view.close_run_offer(window, cx) {
                                        view.hand_over(path, cx);
                                    }
                                });
                            })),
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
                    view.close_run_offer(window, cx);
                }
            },
        );
        self.run_offer = Some(RunOffer {
            dialog: dialog.clone(),
            _closed: closed,
            path,
        });
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let focus = dialog.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            })
        });
        cx.notify();
    }

    fn close_run_offer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<PathBuf> {
        let offer = self.run_offer.take()?;
        window.focus(&self.focus, cx);
        cx.notify();
        Some(offer.path)
    }
}

/// Without the characters that turn text around, so `gpj.exe` can't pass for `exe.jpg`.
fn display_name(path: &std::path::Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    (name.to_string_lossy().chars())
        .map(|c| match c {
            '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {
                '\u{fffd}'
            }
            c if c.is_control() => '\u{fffd}',
            c => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_cannot_hide_its_ending() {
        let path = PathBuf::from("C:\\a\\photo\u{202e}gpj.exe");
        assert_eq!(display_name(&path), "photo\u{fffd}gpj.exe");
        assert_eq!(display_name(&PathBuf::from("C:\\a\\é b.txt")), "é b.txt");
    }
}
