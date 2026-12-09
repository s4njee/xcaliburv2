//! Spike 5 (plan §9 M0): do apps xxplorer launches get keyboard focus on KWin?
//!
//! Each button launches a child the way xxplorer might, then records whether the child's window
//! became active. The child is this binary (`--child NAME`): a small GPUI window that consumes
//! `XDG_ACTIVATION_TOKEN` like any toolkit does, reports `window.is_window_active()` after 1.5 s
//! to stdout, and exits. Results are printed as `RESULT <path> child_active=<bool>`.
//!
//! Paths:
//!   no-token     spawn the child with no XDG_ACTIVATION_TOKEN
//!   side-token   token from a *separate* Wayland connection (no surface, no serial)
//!   gpui-token   GPUI's own token: `cx.open_url("xx-spike-activation://...")` is not possible for
//!                arbitrary commands, so this path uses GPUI's `open_url` on a file whose default
//!                app is Kate and records whether this window lost activation (Kate gained it).
//!   xdg-open     GPUI's `open_with_system` (xdg-open, no token) on the same file.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use gpui::{
    App, AppContext, Context, IntoElement, ParentElement, Render, Styled, Window, div, prelude::*,
    px,
};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, QueueHandle, globals::GlobalListContents};
use wayland_protocols::xdg::activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1};
use xx_ui::assets::Assets;
use xx_ui::theme::palette;

struct TokenState(Option<String>);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for TokenState {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<xdg_activation_v1::XdgActivationV1, ()> for TokenState {
    fn event(
        _: &mut Self,
        _: &xdg_activation_v1::XdgActivationV1,
        _: xdg_activation_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, ()> for TokenState {
    fn event(
        state: &mut Self,
        _: &xdg_activation_token_v1::XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            state.0 = Some(token);
        }
    }
}

/// Ask the compositor for a token on a fresh connection, without surface or serial.
fn side_connection_token(app_id: &str) -> anyhow::Result<String> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = wayland_client::globals::registry_queue_init::<TokenState>(&conn)?;
    let qh = queue.handle();
    let activation: xdg_activation_v1::XdgActivationV1 = globals.bind(&qh, 1..=1, ())?;
    let token = activation.get_activation_token(&qh, ());
    token.set_app_id(app_id.to_string());
    token.commit();
    let mut state = TokenState(None);
    while state.0.is_none() {
        queue.blocking_dispatch(&mut state)?;
    }
    Ok(state.0.unwrap())
}

struct Child(String);
impl Render for Child {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        div()
            .size_full()
            .bg(p.background)
            .text_color(p.text)
            .p(px(24.))
            .child(format!("child: {}", self.0))
    }
}

struct Parent {
    file: PathBuf,
    log: Vec<String>,
}

impl Parent {
    fn spawn_child(&mut self, name: &str, token: Option<String>, cx: &mut Context<Self>) {
        let exe = std::env::current_exe().unwrap();
        let mut cmd = Command::new(exe);
        cmd.args(["--child", name]);
        cmd.env_remove("XDG_ACTIVATION_TOKEN");
        if let Some(t) = &token {
            cmd.env("XDG_ACTIVATION_TOKEN", t);
        }
        let name = name.to_string();
        let out = cmd.output();
        let line = match out {
            Ok(o) => format!(
                "RESULT {name} token={} {}",
                token.is_some(),
                String::from_utf8_lossy(&o.stdout).trim()
            ),
            Err(e) => format!("RESULT {name} spawn failed: {e}"),
        };
        println!("{line}");
        self.log.push(line);
        cx.notify();
    }

    fn check_lost_focus(
        &mut self,
        name: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(2500))
                .await;
            this.update_in(cx, |this, window, cx| {
                let line = format!(
                    "RESULT {name} parent_still_active={}",
                    window.is_window_active()
                );
                println!("{line}");
                this.log.push(line);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

fn button(id: &'static str, label: &'static str, cx: &App) -> gpui::Stateful<gpui::Div> {
    let p = palette(cx);
    div()
        .id(id)
        .h(px(40.))
        .px(px(12.))
        .rounded(px(6.))
        .bg(p.elevated_surface)
        .flex()
        .items_center()
        .cursor_pointer()
        .child(label)
}

impl Render for Parent {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let file = self.file.clone();
        let file2 = self.file.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .bg(p.background)
            .text_color(p.text)
            .font_family(xx_ui::assets::SANS)
            .child(
                button("no-token", "spawn: no token", cx)
                    .on_click(cx.listener(|this, _, _, cx| this.spawn_child("no-token", None, cx))),
            )
            .child(
                button("side-token", "spawn: side-connection token", cx).on_click(cx.listener(
                    |this, _, _, cx| {
                        let t = side_connection_token(xx_ui::APP_ID);
                        if let Err(e) = &t {
                            println!("side token error: {e}");
                        }
                        this.spawn_child("side-token", t.ok(), cx)
                    },
                )),
            )
            .child(
                button("gpui-token", "GPUI open_url(file) → Kate", cx).on_click(cx.listener(
                    move |this, _, window, cx| {
                        cx.open_url(url::Url::from_file_path(&file).unwrap().as_ref());
                        this.check_lost_focus("gpui-open-url", window, cx);
                    },
                )),
            )
            .child(
                button("xdg-open", "GPUI open_with_system(file) → Kate", cx).on_click(cx.listener(
                    move |this, _, window, cx| {
                        cx.open_with_system(&file2);
                        this.check_lost_focus("gpui-open-with-system", window, cx);
                    },
                )),
            )
            .children(self.log.iter().map(|l| {
                div()
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .child(l.clone())
            }))
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let child = (args.first().map(String::as_str) == Some("--child")).then(|| args[1].clone());
    let file =
        (child.is_none()).then(|| PathBuf::from(args.first().expect("spike-activation FILE")));

    gpui_platform::application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            xx_ui::init(cx);
            let mut opts = xx_ui::window_options(cx);
            opts.window_decorations = None;
            let title = match &child {
                Some(n) => format!("spike-activation child {n}"),
                None => "spike-activation".into(),
            };
            opts.titlebar = Some(gpui::TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            });
            opts.window_bounds = Some(gpui::WindowBounds::Windowed(gpui::Bounds::centered(
                None,
                gpui::size(px(560.), px(420.)),
                cx,
            )));
            if let Some(name) = child {
                cx.open_window(opts, move |window, cx| {
                    xx_ui::theme::apply(
                        xx_ui::theme::ThemeChoice::ShadcnDark,
                        window.appearance(),
                        cx,
                    );
                    cx.new(|_| Child(name))
                })
                .expect("window");
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(1500))
                        .await;
                    cx.update(|cx| {
                        println!("child_active={}", cx.active_window().is_some());
                        cx.quit();
                    });
                })
                .detach();
            } else {
                let file = file.unwrap();
                cx.open_window(opts, move |window, cx| {
                    xx_ui::theme::apply(
                        xx_ui::theme::ThemeChoice::ShadcnDark,
                        window.appearance(),
                        cx,
                    );
                    cx.new(|_| Parent {
                        file,
                        log: Vec::new(),
                    })
                })
                .expect("window");
            }
            cx.activate(true);
        });
}
