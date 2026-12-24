//! `xximg`, Disk Imager as an app of its own (plan-imager.md §9): a window holding just a
//! [`FlashView`], with its own app id. Closing it during a write asks first, as the write would
//! end with it.

use std::path::{Path, PathBuf};

use gpui::{
    App, AppContext, Context, Entity, Focusable, IntoElement, ParentElement, Render, Styled,
    Subscription, Window, div, size,
};
use mkit::button::{Button, Variant};
use mkit::dialog::{Dialog, OpenChanged};

use super::{FlashEvent, FlashView, Stage, Start};
use crate::app_window;
use crate::scale::px;

pub const APP_ID: &str = "dev.xxplorer.DiskImager";

pub struct FlashWindow {
    view: Entity<FlashView>,
    title: String,
    /// "Stop writing?", over the view.
    asking: Option<(Entity<Dialog>, Subscription)>,
    /// The write was stopped to close the window, which goes once it has ended.
    leaving: bool,
    _events: Subscription,
}

/// Open a window, with `image` chosen if one is given.
pub fn open_window(image: Option<PathBuf>, cx: &mut App) -> anyhow::Result<()> {
    let opens = size(gpui::px(920.), gpui::px(460.));
    let options = app_window::options(APP_ID, "Disk Imager", opens, cx);
    cx.open_window(options, move |window, cx| {
        crate::theme::system_appearance(window.appearance(), cx);
        let start = Start { image, drive: None };
        let view = cx.new(|cx| FlashView::new(start, cx));
        cx.new(|cx| FlashWindow::new(view, window, cx))
    })?;
    Ok(())
}

impl FlashWindow {
    fn new(view: Entity<FlashView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        view.update(cx, |view, _| view.standalone = true);
        let focus = view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        let events = cx.subscribe_in(&view, window, |this, view, event, window, cx| match event {
            FlashEvent::Changed => this.changed(view.clone(), window, cx),
            FlashEvent::ShowInFolder(path) => app_window::show(vec![path.clone()], false, cx),
            // Only offered where there are tabs.
            FlashEvent::OneMore(_) => {}
        });
        // The compositor's close (Alt+F4, the task bar) asks too.
        let this = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.may_close(window, cx))
                .unwrap_or(true)
        });
        Self {
            view,
            title: "Disk Imager".into(),
            asking: None,
            leaving: false,
            _events: events,
        }
    }

    fn writing(&self, cx: &App) -> bool {
        matches!(self.view.read(cx).stage, Stage::Working { .. })
    }

    fn changed(&mut self, view: Entity<FlashView>, window: &mut Window, cx: &mut Context<Self>) {
        let title = match view.read(cx).path() {
            Some(image) => format!("{} — Disk Imager", super::image_name(image)),
            None => "Disk Imager".into(),
        };
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
        // `Locations` (dev.xxplorer.DiskImager1) lists this window's view.
        let id = window.window_handle().window_id();
        crate::visible_panes(id, vec![view.entity_id()], cx);
        if !self.writing(cx) {
            // It ended while the question was open: there is nothing left to ask.
            self.asking = None;
            if self.leaving {
                window.remove_window();
            }
        }
        cx.notify();
    }

    /// Whether the window can close now; otherwise "Stop writing?" is shown.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.writing(cx) {
            return true;
        }
        if self.leaving || self.asking.is_some() {
            return false;
        }
        let this = cx.weak_entity();
        let dialog = cx.new(|cx| {
            let mut dialog = Dialog::with_content("Stop writing?", move || {
                let (keep, stop) = (this.clone(), this.clone());
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        "The drive will be only partly written, and won't work until an image \
                         is written to it again.",
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("Keep Writing")
                                    .id(0)
                                    .variant(Variant::Outline)
                                    .on_activate(move |window, cx| {
                                        let _ = keep.update(cx, |this, cx| this.keep(window, cx));
                                    }),
                            )
                            .child(
                                Button::new("Stop and Close")
                                    .id(1)
                                    .variant(Variant::Destructive)
                                    .on_activate(move |_, cx| {
                                        let _ = stop.update(cx, |this, cx| this.stop(cx));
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
            |this, _, open: &OpenChanged, window, cx| {
                if !open.0 {
                    this.keep(window, cx);
                }
            },
        );
        let focus = dialog.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.asking = Some((dialog, closed));
        window.activate_window();
        cx.notify();
        false
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.asking = None;
        self.leaving = true;
        self.view.update(cx, |view, cx| view.cancel(cx));
        cx.notify();
    }

    fn keep(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.asking = None;
        let focus = self.view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }
}

impl Render for FlashWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let close = move |window: &mut Window, cx: &mut App| {
            let may = this.update(cx, |this, cx| this.may_close(window, cx));
            if may.unwrap_or(true) {
                window.remove_window();
            }
        };
        let over = (self.asking.as_ref())
            .map(|(dialog, _)| crate::shell::overlay(dialog.clone()).into_any_element());
        app_window::frame(
            self.title.clone(),
            self.view.clone(),
            over,
            close,
            window,
            cx,
        )
    }
}

/// An image named on the command line, as a full path.
pub fn image_path(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::super::tests::{disks, image};
    use super::super::{Event, Meter, Phase, Progress, run::End};
    use super::*;
    use gpui::TestAppContext;
    use xx_ops::JobControl;

    /// Closing the window ends the program and the write with it, so it asks; stopping waits
    /// until the write has let go of the drive.
    #[gpui::test]
    fn closing_during_a_write_asks_first(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            crate::settings::install(Default::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
        });
        let folder = tempfile::tempdir().unwrap();
        let start = Start {
            image: Some(image(folder.path())),
            drive: None,
        };
        let (this, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| FlashView::with_disks(start, Some(disks()), cx));
            FlashWindow::new(view, window, cx)
        });
        cx.run_until_parked();
        this.read_with(cx, |this, _| {
            assert_eq!(this.title, "test.img — Disk Imager")
        });
        let close = |cx: &mut gpui::VisualTestContext| {
            this.update_in(cx, |this, window, cx| this.may_close(window, cx))
        };
        assert!(close(cx), "nothing is being written");

        let control = JobControl::default();
        let view = this.read_with(cx, |this, _| this.view.clone());
        let (stage, writing) = (control.clone(), view.clone());
        cx.update(|_, cx| {
            writing.update(cx, |view, cx| {
                view.stage = Stage::Working {
                    control: stage,
                    progress: Progress {
                        phase: Phase::Writing,
                        done: 0,
                        total: None,
                    },
                    meter: Meter::default(),
                    wrote: None,
                };
                view.changed(cx);
            })
        });
        assert!(!close(cx));
        cx.run_until_parked();
        this.update_in(cx, |this, window, cx| {
            assert!(this.asking.is_some());
            this.keep(window, cx);
            assert!(this.asking.is_none());
        });
        assert!(!control.is_cancelled(), "Keep Writing keeps writing");

        assert!(!close(cx));
        this.update_in(cx, |this, _, cx| this.stop(cx));
        cx.run_until_parked();
        assert!(control.is_cancelled());
        assert_eq!(cx.windows().len(), 1, "open until the write has ended");
        assert!(!close(cx), "and it doesn't ask again");
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.heard(Event::Ended(End::Cancelled { written: 0 }), cx)
            })
        });
        cx.run_until_parked();
        assert!(cx.windows().is_empty());
    }
}
