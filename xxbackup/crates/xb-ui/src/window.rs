// Ported from xxtract crates/xt-ui/src/window.rs @ 2a7f19a07d; keep in step.

use crate::{
    APP_ID,
    assets::Icon,
    bb, gallery,
    theme::{self, Palette},
};
use blackbird::{csd, scale::px, widgets};
use gpui::{
    App, Bounds, Context, Div, FocusHandle, FontWeight, MouseButton, Render, Role, TitlebarOptions,
    Window, WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowOptions, div,
    prelude::*, size, svg,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Shell,
    Gallery,
}

gpui::actions!(xxbackup, [FocusNext, FocusPrevious, CloseWindow]);

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        gpui::KeyBinding::new("tab", FocusNext, Some("Xxbackup")),
        gpui::KeyBinding::new("shift-tab", FocusPrevious, Some("Xxbackup")),
        gpui::KeyBinding::new("ctrl-w", CloseWindow, Some("Xxbackup")),
    ]);
}

fn options(mode: Mode, cx: &App) -> WindowOptions {
    let title = match mode {
        Mode::Shell => "xxbackup",
        Mode::Gallery => "xxbackup — Component gallery",
    };
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1440.), px(900.)),
            cx,
        ))),
        window_min_size: Some(size(px(960.), px(600.))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some(APP_ID.into()),
        ..Default::default()
    }
}

pub fn open_window(mode: Mode, cx: &mut App) -> gpui::Result<()> {
    cx.open_window(options(mode, cx), |window, cx| {
        cx.new(|cx| MainWindow::new(mode, window, cx))
    })?;
    Ok(())
}

pub(crate) struct MainWindow {
    focus: FocusHandle,
    mode: Mode,
    section: &'static str,
    pub(crate) last_button: Option<&'static str>,
}

impl MainWindow {
    fn new(mode: Mode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            focus,
            mode,
            section: "Overview",
            last_button: None,
        }
    }

    fn sidebar(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut nav = div()
            .id("sidebar")
            .debug_selector(|| "sidebar".into())
            .role(Role::Navigation)
            .aria_label("Sections")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(220.))
            .h_full()
            .px(px(8.))
            .gap(px(2.))
            .bg(p.bg_sidebar)
            .child(
                row()
                    .h(px(60.))
                    .flex_none()
                    .px(px(8.))
                    .gap(px(10.))
                    .on_mouse_down(MouseButton::Left, drag)
                    .child(
                        div()
                            .size(px(15.))
                            .border_2()
                            .border_color(p.accent)
                            .rounded(px(4.)),
                    )
                    .child(
                        div()
                            .text_color(p.text_primary)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("xxbackup"),
                    ),
            );
        for (group, label, icon) in [
            (Some("Protect"), "Overview", Icon::Overview),
            (None, "Plans", Icon::Plans),
            (None, "Snapshots", Icon::Snapshots),
            (None, "Restore", Icon::Restore),
            (Some("Storage"), "Repositories", Icon::Repositories),
            (None, "Jobs", Icon::Jobs),
            (Some("Fleet"), "Hosts", Icon::Hosts),
            (None, "Reports", Icon::Reports),
            (None, "Settings", Icon::Settings),
        ] {
            if let Some(group) = group {
                nav = nav.child(
                    div()
                        .flex_none()
                        .px(px(8.))
                        .pb(px(4.))
                        .when(group != "Protect", |d| d.mt(px(14.)))
                        .text_color(p.text_muted)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(group),
                );
            }
            let selected = self.section == label;
            let fg = if selected {
                p.text_primary
            } else {
                p.text_muted
            };
            let item = row()
                .id(label)
                .debug_selector(|| label.into())
                .role(Role::Button)
                .aria_label(label)
                .aria_selected(selected)
                .flex_none()
                .h(px(p.h_row))
                .px(px(8.))
                .gap(px(9.))
                .rounded(px(p.radius_control))
                .text_color(fg)
                .font_weight(FontWeight::MEDIUM)
                .when(selected, |d| d.bg(theme::selected()))
                .when(!selected, |d| d.hover(|s| s.bg(theme::hover())))
                .child(svg().path(icon.path()).size(px(16.)).text_color(fg))
                .child(label);
            let view = cx.weak_entity();
            nav = nav.child(bb::activate(item, p, move |_, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.section = label;
                    cx.notify();
                });
            }));
        }
        nav.child(div().flex_1()).child(
            div()
                .mx(px(4.))
                .mb(px(14.))
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .border_1()
                .border_color(p.border_default)
                .rounded(px(p.radius_card))
                .child(
                    row()
                        .justify_between()
                        .text_color(p.text_secondary)
                        .child("3-2-1-1-0")
                        .child(div().text_color(p.text_dim).child("— / 5")),
                )
                .child(bb::progress(
                    "score",
                    "Protection score unavailable",
                    0.,
                    bb::Progress::Stopped,
                    bb::ProgressStyle {
                        thin: true,
                        show_text: false,
                    },
                    p,
                ))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.text_dim)
                        .child("Protection not assessed"),
                ),
        )
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::palette(cx);
        let shell = self.mode == Mode::Shell;
        let panel = div()
            .id("panel")
            .debug_selector(|| "panel".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .my(px(8.))
            .mr(px(8.))
            .when(!shell, |d| d.ml(px(8.)))
            .border_1()
            .border_color(p.border_default)
            .rounded(px(p.radius_panel))
            .overflow_hidden()
            .bg(p.bg_panel)
            .child(titlebar(window, self.mode, self.section, p))
            .when(shell, |d| d.child(empty(p)).child(status(p)))
            .when(!shell, |d| {
                d.child(gallery::gallery(self.last_button, p, cx))
            });
        let content = div()
            .id("main-window")
            .size_full()
            .flex()
            .bg(p.bg_canvas)
            .font_family(p.font)
            .text_size(px(theme::BODY_SIZE))
            .line_height(px(theme::BODY_LINE_HEIGHT))
            .text_color(p.text_body)
            .track_focus(&self.focus)
            .tab_group()
            .tab_stop(false)
            .key_context("Xxbackup")
            .on_action(|_: &FocusNext, w, cx| w.focus_next(cx))
            .on_action(|_: &FocusPrevious, w, cx| w.focus_prev(cx))
            .on_action(|_: &CloseWindow, w, _| w.remove_window())
            .when(shell, |d| d.child(self.sidebar(p, cx)))
            .child(panel);
        csd::decorate(content.into_any_element(), csd::Frame::of(&p), window, cx)
    }
}

fn row() -> Div {
    div().flex().items_center()
}

fn drag(event: &gpui::MouseDownEvent, window: &mut Window, _: &mut App) {
    match event.click_count {
        1 => window.start_window_move(),
        2 => window.zoom_window(),
        _ => {}
    }
}

fn titlebar(window: &Window, mode: Mode, section: &'static str, p: Palette) -> impl IntoElement {
    let compact = window.viewport_size().width < px(1120.);
    let (maximize, glyph) = if window.is_maximized() {
        ("Restore window", "restore-window")
    } else {
        ("Maximize window", "maximize")
    };
    row()
        .id("titlebar")
        .debug_selector(|| "titlebar".into())
        .h(px(p.h_native_toolbar))
        .flex_none()
        .gap(px(10.))
        .px(px(12.))
        .border_b_1()
        .border_color(p.border_default)
        .bg(p.bg_toolbar)
        .on_mouse_down(MouseButton::Left, drag)
        .when(mode == Mode::Gallery, |d| {
            d.child(div().font_weight(FontWeight::SEMIBOLD).child("xxbackup"))
                .child(div().text_color(p.text_dim).child("/"))
                .child("Component gallery")
                .child(div().flex_1())
        })
        .when(mode == Mode::Shell, |d| {
            d.child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(section),
            )
            .child(
                row()
                    .flex_none()
                    .gap(px(6.))
                    .px(px(10.))
                    .h(px(26.))
                    .rounded(px(p.radius_native))
                    .bg(p.bg_control)
                    .border_1()
                    .border_color(p.border_control)
                    .text_color(p.text_muted)
                    .child(bb::status_dot(
                        "daemon-dot",
                        "Disconnected",
                        bb::Dot::Stopped,
                        p,
                    ))
                    .child(if compact {
                        "Offline"
                    } else {
                        "xxbackupd · offline"
                    }),
            )
            .child(
                row()
                    .id("search")
                    .debug_selector(|| "search".into())
                    .role(Role::TextInput)
                    .aria_label("Search all snapshots")
                    .a11y_synthetic_children(|b| b.parent_node().set_disabled())
                    .on_mouse_down(MouseButton::Left, widgets::stop)
                    .flex_1()
                    .flex_basis(px(300.))
                    .min_w(px(80.))
                    .max_w(px(560.))
                    .h(px(26.))
                    .gap(px(8.))
                    .px(px(10.))
                    .border_1()
                    .border_color(p.border_control)
                    .rounded(px(p.radius_control))
                    .bg(p.bg_control)
                    .text_color(p.text_dim)
                    .overflow_hidden()
                    .child(
                        svg()
                            .path(Icon::Search.path())
                            .flex_none()
                            .size(px(16.))
                            .text_color(p.text_muted),
                    )
                    .child(div().truncate().child(if compact {
                        "Search snapshots…"
                    } else {
                        "Search all snapshots — name, path or BLAKE3…"
                    })),
            )
            .child(div().min_w(px(8.)).flex_grow_1())
            .child(widgets::unavailable(
                bb::button("backup", "Back up now", bb::Button::Disabled, true, p)
                    .text_color(p.text_dim),
                "Back up now",
                "Requires a connected daemon",
            ))
            .child(widgets::unavailable(
                bb::button("restore", "Restore…", bb::Button::Disabled, true, p)
                    .text_color(p.text_dim),
                "Restore",
                "Requires a connected daemon",
            ))
        })
        .child(
            row()
                .gap(px(4.))
                .flex_none()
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
                    |w, _| w.remove_window(),
                )),
        )
}

fn empty(p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .text_color(p.text_muted)
        .child(
            svg()
                .path(Icon::Repositories.path())
                .size(px(36.))
                .mb(px(6.))
                .text_color(p.text_faint),
        )
        .child(
            div()
                .text_size(px(17.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_primary)
                .child("No daemon connection"),
        )
        .child("Connect to xxbackupd to view and manage backups.")
}

fn status(p: Palette) -> impl IntoElement {
    row()
        .id("statusbar")
        .debug_selector(|| "statusbar".into())
        .role(Role::Status)
        .aria_label("Backup daemon offline")
        .h(px(28.))
        .flex_none()
        .px(px(14.))
        .gap(px(14.))
        .border_t_1()
        .border_color(p.accent)
        .text_size(px(11.5))
        .text_color(p.text_dim)
        .child("Local daemon offline")
        .child("Next run  —")
        .child(div().flex_1())
        .child("↑  — MB/s")
        .child("↓  — MB/s")
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    fn measure(
        cx: &mut VisualTestContext,
        selector: &'static str,
        width: Option<f32>,
        height: f32,
    ) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        let near = |actual: gpui::Pixels, expected: f32| {
            assert!(
                (f32::from(actual) - expected).abs() <= 1.,
                "{selector}: {actual:?} vs {expected}"
            );
        };
        near(bounds.size.height, height);
        if let Some(width) = width {
            near(bounds.size.width, width);
        }
    }

    #[gpui::test]
    fn shell_frame_and_navigation(cx: &mut TestAppContext) {
        cx.update(|app| {
            crate::init(app).unwrap();
            let options = options(Mode::Shell, app);
            assert_eq!(options.app_id.as_deref(), Some(APP_ID));
            assert!(matches!(
                options.window_decorations,
                Some(WindowDecorations::Client)
            ));
            assert_eq!(
                options.window_bounds.unwrap().get_bounds().size,
                size(px(1440.), px(900.))
            );
            assert_eq!(options.window_min_size, Some(size(px(960.), px(600.))));
        });
        let (view, cx) = cx.add_window_view(|w, cx| MainWindow::new(Mode::Shell, w, cx));
        for (width, height) in [(1440., 900.), (960., 600.)] {
            cx.simulate_resize(size(px(width), px(height)));
            measure(cx, "titlebar", None, 52.);
            measure(cx, "statusbar", None, 28.);
            measure(cx, "Overview", Some(204.), 28.);
            for selector in ["minimize", "maximize", "close"] {
                measure(cx, selector, Some(28.), 26.);
            }
            let panel = cx.debug_bounds("panel").unwrap();
            let search = cx.debug_bounds("search").unwrap();
            let close = cx.debug_bounds("close").unwrap();
            assert!(search.size.width >= px(80.));
            assert!(close.right() < panel.right());
            assert!(cx.debug_bounds("Settings").unwrap().bottom() < panel.bottom());
            assert!(cx.debug_bounds("stat-protected").is_none());
        }
        let plans = cx.debug_bounds("Plans").unwrap();
        cx.simulate_click(plans.center(), Modifiers::default());
        assert_eq!(view.read_with(cx, |view, _| view.section), "Plans");
    }

    #[gpui::test]
    fn gallery_matches_artboard_metrics(cx: &mut TestAppContext) {
        cx.update(|app| crate::init(app).unwrap());
        let (_, cx) = cx.add_window_view(|w, cx| MainWindow::new(Mode::Gallery, w, cx));
        cx.simulate_resize(size(px(1440.), px(900.)));
        for scale in [1., 1.5] {
            cx.simulate_scale_factor_change(scale);
            for (id, width, height) in [
                ("default-button", None, 24.),
                ("large-button", None, 28.),
                ("chip-default", None, 16.),
                ("chip-pill", None, 18.),
                ("dot-idle", Some(7.), 7.),
                ("stat-protected", None, 100.2),
                ("bar-active", Some(160.), 12.),
                ("bar-thin", Some(160.), 4.),
                ("spark-up", Some(264.), 70.),
                ("spark-both", Some(176.), 32.),
            ] {
                measure(cx, id, width, height);
            }
            assert!(cx.debug_bounds("stat-protected").unwrap().size.width >= px(160.));
            assert!(cx.debug_bounds("sidebar").is_none());
        }
    }

    #[gpui::test]
    fn sample_buttons_support_mouse_and_keyboard(cx: &mut TestAppContext) {
        cx.update(|app| crate::init(app).unwrap());
        let (view, cx) = cx.add_window_view(|w, cx| MainWindow::new(Mode::Gallery, w, cx));
        cx.simulate_resize(size(px(1440.), px(900.)));
        let last = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.last_button);
        let click = |cx: &mut VisualTestContext, id| {
            let bounds = cx.debug_bounds(id).unwrap();
            cx.simulate_click(bounds.center(), Modifiers::default());
        };
        // GPUI activates on key release. simulate_keystrokes alone sends key-downs.
        let press = |cx: &mut VisualTestContext, key: &str| {
            cx.simulate_keystrokes(key);
            cx.simulate_event(gpui::KeyUpEvent {
                keystroke: gpui::Keystroke::parse(key).unwrap(),
            });
        };
        // Window controls precede the gallery in the focus order.
        cx.simulate_keystrokes("tab tab tab tab");
        press(cx, "enter");
        assert_eq!(last(cx), Some("Default"));
        cx.simulate_keystrokes("tab");
        press(cx, "space");
        assert_eq!(last(cx), Some("Primary"));
        cx.simulate_keystrokes("shift-tab");
        press(cx, "enter");
        assert_eq!(last(cx), Some("Default"));
        click(cx, "large-button");
        assert_eq!(last(cx), Some("Large"));
        click(cx, "disabled-button");
        assert_eq!(last(cx), Some("Large"));
    }
}
