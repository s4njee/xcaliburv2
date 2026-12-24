//! The frame of a window that is one view and an app of its own: Disk Usage (`xxdu`) and Disk
//! Imager (`xximg`). A slim header where the window draws its own, and the view under it.

use gpui::{
    AnyElement, App, Bounds, IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Size,
    Styled, TitlebarOptions, Window, WindowBounds, WindowDecorations, WindowOptions, div,
    prelude::*, size,
};

use crate::scale::px;
use crate::theme::palette;
use crate::widgets::{tip, window_control};
use crate::workspace::{CloseTab, CloseWindow, Quit};

pub(crate) fn options(
    app_id: &str,
    title: &'static str,
    opens: Size<Pixels>,
    cx: &App,
) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, opens, cx))),
        window_min_size: Some(size(px(640.), px(400.))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        window_decorations: Some(if cfg!(target_os = "macos") {
            WindowDecorations::Server
        } else {
            WindowDecorations::Client
        }),
        app_id: Some(app_id.into()),
        ..Default::default()
    }
}

/// `body` under the header, in the window's frame. `close` is the header's Close button.
pub(crate) fn frame(
    title: String,
    body: impl IntoElement,
    over: Option<AnyElement>,
    close: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let p = palette(cx);
    let close = std::rc::Rc::new(close);
    let (tab_key, window_key, quit_key) = (close.clone(), close.clone(), close.clone());
    let maximized = window.is_maximized();
    // A slim header: the drag area and the window's buttons (the view has its own toolbar).
    let header = div()
        .id("app-window-header")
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
                .child(title),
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
                .on_click(move |_, window, cx| close(window, cx)),
        ));
    let content = div()
        .size_full()
        // The file windows' keys for closing work here too: no menu bar has them.
        .key_context("Workspace")
        .on_action(move |_: &CloseTab, window, cx| tab_key(window, cx))
        .on_action(move |_: &CloseWindow, window, cx| window_key(window, cx))
        .on_action(move |_: &Quit, window, cx| {
            if crate::operations::running_jobs(cx) == 0 {
                cx.quit();
            } else {
                quit_key(window, cx);
            }
        })
        .flex()
        .flex_col()
        .bg(p.background)
        .text_color(p.text)
        .font_family(p.font)
        .text_size(px(p.text_size.0))
        .line_height(px(p.text_size.1))
        .when(!cfg!(target_os = "macos"), |root| root.child(header))
        .child(div().flex_1().min_h_0().child(body))
        .children(over)
        .into_any_element();
    crate::csd::decorate(content, crate::theme::frame(p.chrome_edge), window, cx).into_any_element()
}

/// Ask the default file manager to show items or their properties.
pub(crate) fn show(paths: Vec<std::path::PathBuf>, properties: bool, cx: &mut App) {
    cx.background_executor()
        .spawn(async move {
            if let Err(e) = xx_sys::dbus::file_manager_show(&paths, properties) {
                tracing::warn!("asking the file manager to show {paths:?}: {e:#}");
            }
        })
        .detach();
}
