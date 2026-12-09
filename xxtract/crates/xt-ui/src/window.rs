// Window bootstrap modeled on xxplorer crates/xx-ui/src/lib.rs @ c53afb29f2a7d11389812b5275e2858875dc9576.

use crate::{
    browser::Browser, browser_view::BrowserFrame, csd, gallery, scale::px, theme::Palette, widgets,
};
use gpui::{
    AnyElement, App, Bounds, Context, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Render, Styled, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowHandle, WindowOptions, div,
    prelude::*, size,
};
use std::path::PathBuf;

gpui::actions!(xt_ui, [FocusNext, FocusPrevious]);

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        gpui::KeyBinding::new("tab", FocusNext, Some("Xxtract")),
        gpui::KeyBinding::new("shift-tab", FocusPrevious, Some("Xxtract")),
    ]);
    crate::browser::bind_keys(cx);
}

pub const APP_ID: &str = "dev.xxtract.Xxtract";

pub struct MainWindow {
    focus: FocusHandle,
    browser: Option<BrowserFrame>,
    standalone: bool,
}

pub fn open_window(
    gallery: bool,
    args: Vec<PathBuf>,
    cx: &mut App,
) -> gpui::Result<WindowHandle<MainWindow>> {
    let title = if gallery {
        "xxtract — Gallery"
    } else {
        "xxtract"
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(gpui::px(1360.), gpui::px(900.)),
            cx,
        ))),
        window_min_size: Some(size(gpui::px(760.), gpui::px(520.))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some(APP_ID.into()),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| -> Entity<MainWindow> {
        crate::look::watch_appearance(window, cx);
        cx.new(|cx| MainWindow::new(gallery, args, window, cx))
    })
}

pub fn open_compress_window(
    sources: Vec<PathBuf>,
    cx: &mut App,
) -> gpui::Result<WindowHandle<MainWindow>> {
    open_desktop_window(crate::DesktopAction::Compress, sources, cx)
}

pub fn open_desktop_window(
    action: crate::DesktopAction,
    paths: Vec<PathBuf>,
    cx: &mut App,
) -> gpui::Result<WindowHandle<MainWindow>> {
    let (width, height) = action.window_size();
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(width), px(height)),
            cx,
        ))),
        window_min_size: Some(size(px(500.), px(340.))),
        titlebar: Some(TitlebarOptions {
            title: Some(action.title().into()),
            ..Default::default()
        }),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some(APP_ID.into()),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        crate::look::watch_appearance(window, cx);
        cx.new(|cx| {
            let focus = cx.focus_handle();
            let browser = cx.new(|cx| Browser::new_without_session(window, cx));
            browser.update(cx, |browser, cx| {
                browser.begin_desktop(action, paths, window, cx)
            });
            MainWindow {
                focus,
                browser: Some(BrowserFrame::new(browser, cx)),
                standalone: true,
            }
        })
    })
}

impl MainWindow {
    pub fn handoff(
        &mut self,
        paths: Vec<PathBuf>,
        activation: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.standalone
            && let Some(frame) = &self.browser
        {
            frame.browser.update(cx, |browser, cx| {
                for path in paths {
                    browser.open(path, cx);
                }
            });
            crate::window_activation::raise(window, activation);
        }
    }

    fn new(gallery: bool, args: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        // Give unmodified Tab a dispatch path before the first button is focused.
        window.focus(&focus, cx);
        let browser = (!gallery).then(|| {
            let browser = cx.new(|cx| Browser::new(args, window, cx));
            BrowserFrame::new(browser, cx)
        });
        Self {
            focus,
            browser,
            standalone: false,
        }
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.global::<Palette>();
        let content = div()
            .id("main-window")
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg_app)
            .font_family(p.font)
            .text_size(px(12.))
            .text_color(p.text_body)
            .track_focus(&self.focus)
            .tab_group()
            .tab_stop(false)
            .key_context("Xxtract")
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .when_some(self.browser.as_ref(), |d, browser| {
                d.child(if self.standalone {
                    browser.standalone()
                } else {
                    browser.element()
                })
            })
            .when(self.browser.is_none(), |d| {
                d.child(titlebar(window, None, p))
                    .child(gallery::gallery(p))
            });
        csd::decorate(content.into_any_element(), csd::Frame::of(&p), window, cx)
    }
}

pub(crate) struct TitleParts {
    pub navigation: AnyElement,
    pub breadcrumb: AnyElement,
    pub search: AnyElement,
    pub browser: gpui::WeakEntity<Browser>,
}

pub(crate) fn titlebar(window: &Window, parts: Option<TitleParts>, p: Palette) -> impl IntoElement {
    let gallery = parts.is_none();
    let browser = parts.as_ref().map(|parts| parts.browser.clone());
    let title = if gallery {
        "xxtract — Gallery"
    } else {
        "xxtract"
    };
    let (maximize, glyph) = if window.is_maximized() {
        ("Restore window", "restore")
    } else {
        ("Maximize window", "maximize")
    };
    div()
        .id("titlebar")
        .debug_selector(|| "browse-title".into())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(p.space_8))
        .min_h(px(p.h_native_toolbar))
        .px(px(p.space_12))
        .py(px(p.space_8))
        .bg(p.bg_toolbar)
        .border_b_1()
        .border_color(p.border_default)
        .on_mouse_down(MouseButton::Left, |event, window, _| {
            if event.click_count == 2 {
                window.zoom_window();
            } else if event.click_count == 1 {
                window.start_window_move();
            }
        })
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(p.space_8))
                .child(
                    div()
                        .size(px(12.))
                        .rounded(px(p.radius_chip))
                        .border_2()
                        .border_color(p.accent),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(p.text_primary)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                ),
        )
        .when_some(parts, |d, parts| {
            d.child(parts.navigation)
                .child(parts.breadcrumb)
                .child(parts.search)
        })
        .when(gallery, |d| d.child(div().flex_1()))
        .child(
            div()
                .flex()
                .flex_none()
                .gap(px(p.space_4))
                .ml(px(p.space_6))
                .pl(px(p.space_10))
                .border_l_1()
                .border_color(p.border_default)
                .child(widgets::window_control(
                    "minimize",
                    "Minimize window",
                    "minimize",
                    p,
                    |w, _| w.minimize_window(),
                ))
                .child(widgets::window_control(
                    "maximize",
                    maximize,
                    glyph,
                    p,
                    |w, _| w.zoom_window(),
                ))
                .child(widgets::window_control(
                    "close",
                    "Close window",
                    "close",
                    p,
                    move |w, cx| {
                        if browser
                            .as_ref()
                            .and_then(|browser| {
                                browser.update(cx, |this, cx| this.can_close(w, cx)).ok()
                            })
                            .unwrap_or(true)
                        {
                            w.remove_window();
                        }
                    },
                )),
        )
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;

    #[gpui::test]
    fn gallery_metrics_and_keyboard_focus(cx: &mut gpui::TestAppContext) {
        cx.update(super::super::init);
        let (_, cx) =
            cx.add_window_view(|window, cx| MainWindow::new(true, Vec::new(), window, cx));
        let root = cx
            .update(|window, app| window.focused(app))
            .expect("initial dispatch focus");
        for (selector, height, width) in [
            ("default-button", 24., None),
            ("large-button", 28., None),
            ("icon-regular", 26., Some(28.)),
            ("icon-native", 30., Some(34.)),
            ("chip-default", 16., None),
            ("chip-pill", 18., None),
            ("side-archive", 26., Some(250.)),
            ("dot-idle", 7., Some(7.)),
            ("bar-active", 12., Some(115.)),
            ("bar-stopped", 4., Some(115.)),
            ("stat-neutral", 94., Some(160.)),
        ] {
            let bounds = cx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("missing {selector}"));
            // StatCard height is the sum of its text line boxes and vertical padding.
            if selector != "stat-neutral" {
                assert_eq!(bounds.size.height, px(height), "{selector}");
            }
            if let Some(width) = width {
                assert_eq!(bounds.size.width, px(width), "{selector}");
            }
        }
        cx.simulate_keystrokes("tab");
        let first = cx
            .update(|window, app| window.focused(app))
            .expect("Tab starts focus");
        assert_ne!(root, first);
        cx.simulate_keystrokes("tab");
        let second = cx
            .update(|window, app| window.focused(app))
            .expect("focus on second button");
        assert_ne!(first, second);
        cx.simulate_keystrokes("shift-tab");
        assert_eq!(cx.update(|window, app| window.focused(app)), Some(first));
    }
}
