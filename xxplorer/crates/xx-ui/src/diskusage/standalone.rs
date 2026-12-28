//! `xxdu`, Disk Usage as an app of its own (plan-ncdu.md §9.2): a window holding just a
//! [`DiskUsageView`], with its own app id (taskbar entry, window class) and the same client-side
//! frame as xxplorer's windows. "Show in file manager" and Properties go through
//! `org.freedesktop.FileManager1`, so they open whatever file manager is the default.

use std::path::PathBuf;

use gpui::{App, AppContext, Context, Entity, IntoElement, Render, Subscription, Window, size};

use super::{DiskUsageEvent, DiskUsageView, Overrides};
use crate::app_window::show;

pub const APP_ID: &str = "dev.xxplorer.DiskUsage";

/// What a window shows.
pub enum Source {
    Scan(PathBuf),
    /// An ncdu export, already read.
    Import(Box<xx_du::Tree>),
}

pub struct DiskUsageWindow {
    view: Entity<DiskUsageView>,
    title: String,
    _events: Subscription,
}

/// Open a Disk Usage window.
pub fn open_window(source: Source, overrides: Overrides, cx: &mut App) -> anyhow::Result<()> {
    let opens = size(gpui::px(1280.), gpui::px(800.));
    let options = crate::app_window::options(APP_ID, "Disk Usage", opens, cx);
    cx.open_window(options, move |window, cx| {
        crate::theme::system_appearance(window.appearance(), cx);
        let (root, imported) = match source {
            Source::Scan(path) => (path, None),
            Source::Import(tree) => (tree.plain_path(xx_du::ROOT), Some(*tree)),
        };
        let view = cx.new(|cx| {
            let mut view = DiskUsageView::with(root, overrides, imported, cx);
            view.standalone = true;
            view
        });
        let handle = gpui::Focusable::focus_handle(view.read(cx), cx);
        window.focus(&handle, cx);
        cx.new(|cx| {
            let events = cx.subscribe_in(
                &view,
                window,
                |this: &mut DiskUsageWindow, v, ev, window, cx| {
                    match ev {
                        DiskUsageEvent::Changed => {
                            let title = v.read(cx).title();
                            if title != this.title {
                                window.set_window_title(&title);
                                this.title = title;
                            }
                            // `Locations` (dev.xxplorer.DiskUsage1) lists this window's view.
                            let id = window.window_handle().window_id();
                            crate::visible_panes(id, vec![v.entity_id()], cx);
                        }
                        DiskUsageEvent::Reveal(path) => show(vec![path.clone()], false, cx),
                        DiskUsageEvent::Properties(path) => show(vec![path.clone()], true, cx),
                    }
                },
            );
            DiskUsageWindow {
                view,
                title: String::new(),
                _events: events,
            }
        })
    })?;
    Ok(())
}

impl Render for DiskUsageWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cards = crate::operations::view(cx).map(IntoElement::into_any_element);
        crate::app_window::frame(
            self.title.clone(),
            self.view.clone(),
            cards,
            |window, _| window.remove_window(),
            window,
            cx,
        )
    }
}

/// Publish `Locations` lines into `snapshot` (the Disk Usage service serves them).
pub fn serve_locations(snapshot: xx_sys::dbus::LocationsSnapshot, cx: &mut App) {
    crate::set_locations_snapshot(snapshot, cx);
}
