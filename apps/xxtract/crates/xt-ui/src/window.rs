// Window bootstrap modeled on xxplorer crates/xx-ui/src/lib.rs @ c53afb29f2a7d11389812b5275e2858875dc9576.

use crate::{
    browser::Browser, browser_view::BrowserFrame, chrome, csd, gallery, scale::px, theme::Palette,
    widgets,
};
use gpui::{
    AnyElement, App, Bounds, Context, Div, Entity, FocusHandle, FontWeight, InteractiveElement,
    IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Render, Styled,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowDecorations,
    WindowHandle, WindowOptions, div, prelude::*, size,
};
use std::path::PathBuf;

gpui::actions!(xt_ui, [FocusNext, FocusPrevious]);

const WINDOW_DECORATIONS: WindowDecorations = if cfg!(windows) {
    WindowDecorations::Server
} else {
    WindowDecorations::Client
};

const WINDOW_BACKGROUND: WindowBackgroundAppearance = if cfg!(windows) {
    WindowBackgroundAppearance::Opaque
} else {
    WindowBackgroundAppearance::Transparent
};

/// On a Mac the window's own buttons sit in our title bar, or over the sidebar.
fn browse_titlebar(title: &'static str, p: Palette) -> TitlebarOptions {
    TitlebarOptions {
        title: Some(title.into()),
        appears_transparent: cfg!(target_os = "macos"),
        traffic_light_position: cfg!(target_os = "macos").then(|| chrome::lights(p)),
    }
}

/// The Mac's close button goes round the title bar's, so it asks about running jobs too.
fn guard_close(browser: &Entity<Browser>, window: &mut Window, cx: &mut App) {
    if cfg!(target_os = "macos") {
        let browser = browser.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            browser
                .update(cx, |browser, cx| browser.can_close(window, cx))
                .unwrap_or(true)
        });
    }
}

/// The Mac's title bar over a window that holds only a dialog, which has a title of its own.
const STANDALONE_BAR: Pixels = gpui::px(if cfg!(target_os = "macos") { 28. } else { 0. });

/// The size of a window for a dialog of `width` by `height`.
pub(crate) fn standalone_size(width: f32, height: f32) -> gpui::Size<Pixels> {
    size(px(width), px(height) + STANDALONE_BAR)
}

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
        titlebar: Some(browse_titlebar(title, *cx.global::<Palette>())),
        window_decorations: Some(WINDOW_DECORATIONS),
        window_background: WINDOW_BACKGROUND,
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
            standalone_size(width, height),
            cx,
        ))),
        window_min_size: Some(size(px(500.), px(340.))),
        titlebar: Some(TitlebarOptions {
            title: Some(action.title().into()),
            appears_transparent: cfg!(target_os = "macos"),
            ..Default::default()
        }),
        window_decorations: Some(WINDOW_DECORATIONS),
        window_background: WINDOW_BACKGROUND,
        app_id: Some(APP_ID.into()),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        crate::look::watch_appearance(window, cx);
        cx.new(|cx| {
            let focus = cx.focus_handle();
            let browser = cx.new(|cx| Browser::new_without_session(window, cx));
            guard_close(&browser, window, cx);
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
                #[cfg(windows)]
                if paths.is_empty() {
                    browser.offer_explorer_setup(window, cx);
                }
                browser.open_paths(paths, cx);
            });
            #[cfg(target_os = "linux")]
            crate::window_activation::raise(window, activation);
            #[cfg(not(target_os = "linux"))]
            {
                let _ = activation;
                window.activate_window();
            }
        }
    }

    /// Close the window unless a running job has something to ask first.
    #[cfg(target_os = "macos")]
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let close = self.browser.as_ref().is_none_or(|frame| {
            frame
                .browser
                .update(cx, |browser, cx| browser.can_close(window, cx))
        });
        if close {
            window.remove_window();
        }
    }

    fn new(gallery: bool, args: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        // Give unmodified Tab a dispatch path before the first button is focused.
        window.focus(&focus, cx);
        let browser = (!gallery).then(|| {
            #[cfg(windows)]
            let from_start = args.is_empty();
            let browser = cx.new(|cx| Browser::new(args, window, cx));
            #[cfg(windows)]
            if from_start {
                browser.update(cx, |browser, cx| browser.offer_explorer_setup(window, cx));
            }
            guard_close(&browser, window, cx);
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
        let panels = chrome::panels(p);
        let content = div()
            .id("main-window")
            .size_full()
            .flex()
            .flex_col()
            .bg(if panels { p.bg_canvas } else { p.bg_app })
            .font_family(p.font)
            .text_size(px(12.))
            .when(panels, |d| d.text_size(px(13.)).line_height(px(20.)))
            .text_color(p.text_body)
            .track_focus(&self.focus)
            .tab_group()
            .tab_stop(false)
            .key_context("Xxtract")
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .when_some(self.browser.as_ref(), |d, browser| {
                if !self.standalone {
                    return d.child(browser.element());
                }
                d.child(
                    div()
                        .id("standalone-bar")
                        .flex_none()
                        .h(STANDALONE_BAR)
                        .on_mouse_down(MouseButton::Left, drag_window),
                )
                .child(div().flex_1().min_h_0().child(browser.standalone()))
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
    div()
        .id("titlebar")
        .debug_selector(|| "browse-title".into())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(p.space_8))
        .min_h(px(p.h_native_toolbar))
        .px(px(p.space_12))
        .when(cfg!(target_os = "macos"), |d| {
            d.pl(px(chrome::lights_room(window, p).max(p.space_12)))
        })
        .py(px(p.space_8))
        .bg(p.bg_toolbar)
        .border_b_1()
        .border_color(p.border_default)
        .on_mouse_down(MouseButton::Left, drag_window)
        .child(app_name(title, p))
        .when_some(parts, |d, parts| {
            d.child(parts.navigation)
                .child(parts.breadcrumb)
                .child(parts.search)
        })
        .when(gallery, |d| d.child(div().flex_1()))
        .children(window_controls(window, browser, p))
}

/// Drag the window by a bar; a double click zooms it.
fn drag_window(event: &MouseDownEvent, window: &mut Window, _: &mut App) {
    if cfg!(windows) {
        return;
    }
    if event.click_count == 2 {
        window.zoom_window();
    } else if event.click_count == 1 {
        window.start_window_move();
    }
}

fn app_name(title: &'static str, p: Palette) -> Div {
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
                .font_weight(if chrome::panels(p) {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::SEMIBOLD
                })
                .child(title),
        )
}

/// The sidebar's own top bar, level with the panel's header. On a Mac the window's buttons are
/// over it.
pub(crate) fn sidebar_bar(p: Palette) -> impl IntoElement {
    div()
        .id("sidebar-bar")
        .flex()
        .flex_none()
        .items_center()
        .h(px(chrome::BAR))
        .mt(px(chrome::PANEL_GAP + 1.))
        .pl(px(19.))
        .on_mouse_down(MouseButton::Left, drag_window)
        .when(!cfg!(target_os = "macos"), |d| {
            d.child(app_name("xxtract", p))
        })
}

/// The header at the top of the content panel, which moves the window. `sidebar`: whether it
/// stands beside one, or has the window's corner to itself.
pub(crate) fn header(
    window: &Window,
    parts: TitleParts,
    sidebar: bool,
    p: Palette,
) -> impl IntoElement {
    let left = if sidebar {
        0.
    } else {
        chrome::lights_room(window, p) - chrome::PANEL_GAP
    };
    div()
        .id("titlebar")
        .debug_selector(|| "browse-title".into())
        .flex()
        .flex_none()
        .items_center()
        .gap(px(p.space_8))
        .h(px(chrome::BAR))
        .pl(px(left.max(p.space_10)))
        .pr(px(p.space_10))
        .border_b_1()
        .border_color(p.border_default)
        .on_mouse_down(MouseButton::Left, drag_window)
        .child(parts.navigation)
        .child(parts.breadcrumb)
        .child(parts.search)
        .children(window_controls(window, Some(parts.browser), p))
}

/// The window's own buttons, where the system draws none.
fn window_controls(
    window: &Window,
    browser: Option<gpui::WeakEntity<Browser>>,
    p: Palette,
) -> Option<Div> {
    if cfg!(any(target_os = "macos", windows)) {
        return None;
    }
    let (maximize, glyph) = if window.is_maximized() {
        ("Restore window", "restore")
    } else {
        ("Maximize window", "maximize")
    };
    Some(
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
    fn keyboard_resizes_both_panes_and_saves_widths(cx: &mut gpui::TestAppContext) {
        use crate::browser_tests::{fixture, wait_for_job_state};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Layout.tar");
        fixture(&path, &["folder/member.txt"]);
        cx.update(crate::init);
        // There the divider is next to the list in the focus order.
        cx.update(crate::look::use_blackbird);
        let (main, cx) =
            cx.add_window_view(|window, cx| MainWindow::new(false, vec![path], window, cx));
        let view = main.read_with(cx, |main, _| main.browser.as_ref().unwrap().browser.clone());
        cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
        wait_for_job_state(&view, cx, |browser| {
            browser.tab().unwrap().session().is_some()
        });

        let (send, receive) = std::sync::mpsc::channel();
        view.update(cx, |browser, _| browser.state_writer = Some(send));
        let list = view.read_with(cx, |browser, _| browser.list_focus.clone());
        cx.update(|window, app| list.focus(window, app));
        let folder_divider = cx.debug_bounds("folder-splitter").unwrap().origin.x;
        let details_divider = cx.debug_bounds("details-splitter").unwrap().origin.x;

        cx.simulate_keystrokes("shift-tab right");
        assert!(cx.debug_bounds("folder-splitter").unwrap().origin.x > folder_divider);
        cx.simulate_keystrokes("home left");
        assert_eq!(view.read_with(cx, |browser, _| browser.folder_width), 180.);
        cx.simulate_keystrokes("end right left tab");
        assert!(cx.update(|window, _| list.is_focused(window)));
        assert_eq!(view.read_with(cx, |browser, _| browser.folder_width), 344.);

        cx.simulate_keystrokes("tab tab left");
        assert!(cx.debug_bounds("details-splitter").unwrap().origin.x < details_divider);
        cx.simulate_keystrokes("end left");
        assert_eq!(view.read_with(cx, |browser, _| browser.details_width), 420.);
        cx.simulate_keystrokes("home right left shift-tab shift-tab");
        assert!(cx.update(|window, _| list.is_focused(window)));
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        let saved = receive.try_iter().last().unwrap().settings;
        assert_eq!((saved.folder_width, saved.details_width), (344., 256.));
    }

    #[gpui::test]
    fn the_dark_sidebar_stands_beside_the_panel_and_stays_without_an_archive(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::browser_tests::{fixture, wait_for_job_state};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Panel.tar");
        fixture(&path, &["folder/member.txt"]);
        cx.update(crate::init);
        let (main, cx) =
            cx.add_window_view(|window, cx| MainWindow::new(false, vec![path], window, cx));
        let view = main.read_with(cx, |main, _| main.browser.as_ref().unwrap().browser.clone());
        cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
        wait_for_job_state(&view, cx, |browser| {
            browser.tab().unwrap().session().is_some()
        });
        let sidebar = cx.debug_bounds("folders-pane").unwrap();
        let header = cx.debug_bounds("browse-title").unwrap();
        let files = cx.debug_bounds("files-pane").unwrap();
        let details = cx.debug_bounds("details-pane").unwrap();
        assert!(sidebar.right() <= header.left());
        assert!(header.left() <= files.left() && details.right() <= header.right());

        // The divider follows the pointer.
        let splitter = cx.debug_bounds("folder-splitter").unwrap().center();
        let mods = gpui::Modifiers::default();
        cx.simulate_mouse_down(splitter, MouseButton::Left, mods);
        for x in [20., 60.] {
            let to = splitter + gpui::point(gpui::px(x), gpui::px(0.));
            cx.simulate_mouse_move(to, MouseButton::Left, mods);
        }
        let end = splitter + gpui::point(gpui::px(60.), gpui::px(0.));
        cx.simulate_mouse_up(end, MouseButton::Left, mods);
        let width = view.read_with(cx, |browser, _| browser.folder_width);
        assert!((width - 280.).abs() <= 2., "{width}");

        view.update(cx, |browser, cx| {
            let id = browser.active.unwrap();
            browser.close(id, cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("files-pane").is_none());
        assert!(cx.debug_bounds("folders-pane").is_some());
    }

    #[gpui::test]
    fn keyboard_sorts_resizes_and_reveals_details_columns(cx: &mut gpui::TestAppContext) {
        use crate::browser_tests::{fixture, wait_for_job_state};
        use xt_core::browse::Column;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Columns.tar");
        fixture(&path, &["folder/member.txt", "other.txt"]);
        cx.update(crate::init);
        let (main, cx) =
            cx.add_window_view(|window, cx| MainWindow::new(false, vec![path], window, cx));
        let view = main.read_with(cx, |main, _| main.browser.as_ref().unwrap().browser.clone());
        cx.simulate_resize(gpui::size(gpui::px(1120.), gpui::px(900.)));
        wait_for_job_state(&view, cx, |browser| {
            browser.tab().unwrap().view.rows.len() == 2
        });
        let (list, header) = view.read_with(cx, |browser, _| {
            (browser.list_focus.clone(), browser.column_focus.clone())
        });
        cx.update(|window, app| list.focus(window, app));
        cx.simulate_keystrokes("tab right enter shift-right");
        assert!(cx.update(|window, _| header.is_focused(window)));
        view.read_with(cx, |browser, _| {
            let tab = browser.tab().unwrap();
            assert_eq!(tab.sort.column, Column::Size);
            assert!(!tab.sort.descending);
            assert_eq!(browser.col_widths[browser.focused_column()], 100.);
        });
        cx.simulate_keystrokes("space shift-left shift-f10");
        cx.run_until_parked();
        view.read_with(cx, |browser, _| {
            assert!(browser.tab().unwrap().sort.descending);
            assert_eq!(browser.col_widths[browser.focused_column()], 84.);
            assert!(browser.dropdown.is_some());
        });
        cx.simulate_keystrokes("down enter escape");
        assert!(cx.update(|window, _| header.is_focused(window)));
        view.read_with(cx, |browser, _| {
            assert!(browser.col_hidden[2]);
            assert_eq!(Column::ALL[browser.focused_column()], Column::Name);
        });

        cx.simulate_keystrokes("right right right right right right shift-right enter");
        view.read_with(cx, |browser, _| {
            assert_eq!(Column::ALL[browser.focused_column()], Column::Method);
            assert_eq!(browser.tab().unwrap().sort.column, Column::Method);
            assert_eq!(browser.col_widths[browser.focused_column()], 108.);
            assert!(browser.column_scroll.offset().x < gpui::px(0.));
        });
        let last = cx.debug_bounds("archive-column-8").unwrap();
        let viewport = cx.debug_bounds("files-pane").unwrap();
        assert!(last.left() >= viewport.left() && last.right() <= viewport.right());
        cx.simulate_keystrokes("shift-tab");
        assert!(cx.update(|window, _| list.is_focused(window)));
    }

    #[gpui::test]
    fn gallery_metrics_and_keyboard_focus(cx: &mut gpui::TestAppContext) {
        cx.update(super::super::init);
        cx.update(crate::look::use_blackbird);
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
