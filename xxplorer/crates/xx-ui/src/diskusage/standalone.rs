//! `xxdu`, Disk Usage as an app of its own (plan-ncdu.md §9.2): a window holding just a
//! [`DiskUsageView`], with its own app id (taskbar entry, window class) and the same client-side
//! frame as xxplorer's windows. "Show in file manager" and Properties go through
//! `org.freedesktop.FileManager1`, so they open whatever file manager is the default.

use std::path::PathBuf;

use crate::scale::px;
use gpui::{
    App, AppContext, Bounds, Context, Entity, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Render, Styled, Subscription, TitlebarOptions, Window, WindowBounds,
    WindowDecorations, WindowOptions, div, prelude::*, size,
};

use super::{DiskUsageEvent, DiskUsageView, Overrides};
use crate::theme::palette;
use crate::widgets::{tip, window_control};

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
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(gpui::px(1280.), gpui::px(800.)),
            cx,
        ))),
        window_min_size: Some(size(px(640.), px(400.))),
        titlebar: Some(TitlebarOptions {
            title: Some("Disk Usage".into()),
            ..Default::default()
        }),
        window_decorations: Some(if cfg!(target_os = "macos") {
            WindowDecorations::Server
        } else {
            WindowDecorations::Client
        }),
        app_id: Some(APP_ID.into()),
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        crate::theme::system_appearance(window.appearance(), cx);
        let (root, imported) = match source {
            Source::Scan(path) => (path, None),
            Source::Import(tree) => (tree.info.root.clone(), Some(*tree)),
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

/// Ask the default file manager to show items or their properties.
fn show(paths: Vec<PathBuf>, properties: bool, cx: &mut App) {
    cx.background_spawn(async move {
        if let Err(e) = xx_sys::dbus::file_manager_show(&paths, properties) {
            tracing::warn!("asking the file manager to show {paths:?}: {e:#}");
        }
    })
    .detach();
}

impl Render for DiskUsageWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let maximized = window.is_maximized();
        // A slim header: the drag area and the window's buttons (the view has its own toolbar).
        let header = div()
            .id("du-window-header")
            .h(px(36.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(14.))
            .pr(px(8.))
            .bg(p.toolbar_fill())
            .border_b_1()
            .border_color(p.chrome_edge)
            .on_mouse_down(MouseButton::Left, |e: &MouseDownEvent, window, _| {
                if e.click_count == 2 {
                    window.zoom_window();
                } else {
                    window.start_window_move();
                }
            })
            .on_mouse_down(MouseButton::Right, |e: &MouseDownEvent, window, _| {
                window.show_window_menu(e.position)
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.title.clone()),
            )
            .child(tip(
                "Minimize",
                window_control("minimize", "minimize", p)
                    .aria_label("Minimize")
                    .on_click(|_, window, _| window.minimize_window()),
            ))
            .child(tip(
                if maximized { "Restore" } else { "Maximize" },
                window_control(
                    if maximized { "restore" } else { "maximize" },
                    "maximize",
                    p,
                )
                .aria_label(if maximized { "Restore" } else { "Maximize" })
                .on_click(|_, window, _| window.zoom_window()),
            ))
            .child(tip(
                "Close window",
                window_control("close", "close", p)
                    .aria_label("Close")
                    .on_click(|_, window, _| window.remove_window()),
            ));
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.background)
            .text_color(p.text)
            .font_family(p.font)
            .text_size(px(p.text_size.0))
            .line_height(px(p.text_size.1))
            .when(!cfg!(target_os = "macos"), |root| root.child(header))
            .child(div().flex_1().min_h_0().child(self.view.clone()))
            .children(crate::operations::view(cx))
            .into_any_element();
        crate::csd::decorate(content, crate::theme::frame(p.chrome_edge), window, cx)
    }
}

/// Publish `Locations` lines into `snapshot` (the Disk Usage service serves them).
pub fn serve_locations(snapshot: xx_sys::dbus::LocationsSnapshot, cx: &mut App) {
    crate::set_locations_snapshot(snapshot, cx);
}
