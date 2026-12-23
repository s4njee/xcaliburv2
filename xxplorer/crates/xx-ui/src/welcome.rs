//! The first-run card (backlog-ui.md UI-40): on the first plain launch, a small card in the
//! window's corner offers the three choices people most often change first — which app's
//! keyboard shortcuts, one click or two to open, and hidden files — and a way to Settings.
//! Closing it (Done or ×) is remembered in `$XDG_STATE_HOME/xxplorer/welcomed`.
//!
//! A first run is a launch with no folder or address to open, before any saved session and
//! before the card was closed. Opened on a folder by another app (a download's "Show in
//! folder"), the app just shows the folder, and greets on the next plain launch.

use std::path::PathBuf;

use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FontWeight, Global, InteractiveElement,
    IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Window,
    div,
};
use mkit::button::{Button, Size, Variant};
use mkit::switch::{ChangeRequested, Switch};
use xx_core::config::Click;
use xx_core::keymap::{Keymap, Preset};

use crate::scale::px;
use crate::theme::palette;

/// Whether the card is still to be shown, in the first window that opens.
struct Pending(bool);
impl Global for Pending {}

fn marker() -> PathBuf {
    xx_desktop::xdg::state_home().join("xxplorer/welcomed")
}

/// Decide whether this is a first run. Call before [`crate::init`] and the session store:
/// they create the database this looks for. `plain`: nothing to open was asked for.
pub fn check(plain: bool, cx: &mut App) {
    let first = plain && !crate::session::database_path().exists() && !marker().exists();
    cx.set_global(Pending(first));
}

/// The card for a window that is opening, if it is the first one of a first run.
pub(crate) fn take(cx: &mut App) -> Option<Entity<Welcome>> {
    let pending = cx.try_global::<Pending>().is_some_and(|p| p.0);
    if !pending {
        return None;
    }
    cx.set_global(Pending(false));
    Some(cx.new(Welcome::new))
}

pub(crate) enum WelcomeEvent {
    /// Closed: Done or ×.
    Done,
    /// "More in Settings": closed, and Settings opens.
    OpenSettings,
}

impl EventEmitter<WelcomeEvent> for Welcome {}

pub(crate) struct Welcome {
    hidden: Entity<Switch>,
    _hidden: Subscription,
    /// On a Mac: whether xxplorer has Full Disk Access, checked again while the card is open.
    full_disk: bool,
    _full_disk: Option<gpui::Task<()>>,
}

/// How often the card looks whether Full Disk Access was turned on.
const RECHECK: std::time::Duration = std::time::Duration::from_secs(2);

impl Welcome {
    fn new(cx: &mut Context<Self>) -> Self {
        let shown = crate::settings::get(cx).config.hidden.show;
        let hidden = cx.new(|_| Switch::controlled("Show hidden files", shown));
        let sub = cx.subscribe(&hidden, |_, switch, ev: &ChangeRequested, cx| {
            let on = ev.0;
            switch.update(cx, |switch, _| switch.set_checked(on));
            let mut prefs = crate::settings::get(cx).config.hidden.clone();
            prefs.show = on;
            saved("hidden files", crate::settings::set_hidden(prefs, cx), cx);
            cx.notify();
        });
        let full_disk = xx_core::problem::has_full_disk_access();
        // Until it is on: the user may be in System Settings turning it on now.
        let recheck = (!full_disk).then(|| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(RECHECK).await;
                    let on = cx
                        .background_spawn(async { xx_core::problem::has_full_disk_access() })
                        .await;
                    let alive = this.update(cx, |this, cx| {
                        if on {
                            this.full_disk = true;
                            cx.notify();
                        }
                    });
                    if on || alive.is_err() {
                        return;
                    }
                }
            })
        });
        Self {
            hidden,
            _hidden: sub,
            full_disk,
            _full_disk: recheck,
        }
    }

    /// What works without Full Disk Access, and the way to turn it on (MAC-P2). Mac only.
    fn full_disk_access(&self, cx: &Context<Self>) -> Option<gpui::Div> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let p = palette(cx);
        let text = if self.full_disk {
            "Full Disk Access is on: xxplorer can show every folder."
        } else {
            "Without Full Disk Access, macOS keeps Mail, Messages, Safari's data and what is in \
             the Trash from xxplorer. Everything else works; Desktop, Documents and Downloads \
             ask the first time you open them."
        };
        Some(
            div()
                .debug_selector(|| "welcome-full-disk".into())
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.text_muted)
                        .child(text),
                )
                .when(!self.full_disk, |d| {
                    d.child(
                        div().child(
                            Button::new("Allow access…")
                                .id(7)
                                .size(Size::Small)
                                .variant(Variant::Outline)
                                .on_click(cx.listener(|_, _, _, cx| {
                                    let page = xx_core::problem::Remedy::AllowFullDiskAccess;
                                    if let Some(page) = page.settings_page() {
                                        cx.open_url(page);
                                    }
                                })),
                        ),
                    )
                }),
        )
    }

    fn preset(cx: &App) -> Preset {
        cx.try_global::<crate::keymap::Current>()
            .map_or_else(Preset::default, |c| c.0.preset)
    }

    fn set_preset(&mut self, preset: Preset, cx: &mut Context<Self>) {
        let mut map = cx
            .try_global::<crate::keymap::Current>()
            .map(|c| c.0.clone())
            .unwrap_or_else(|| Keymap::load(xx_core::keymap::default_file()));
        map.preset = preset;
        if let Err(error) = map.save() {
            tracing::warn!("first-run card: saving the keyboard preset: {error}");
        }
        for problem in crate::keymap::apply(map, cx) {
            tracing::warn!("first-run card: {problem}");
        }
        cx.notify();
    }

    fn set_click(&mut self, click: Click, cx: &mut Context<Self>) {
        saved(
            "the click setting",
            crate::settings::set_click(click, cx),
            cx,
        );
        cx.notify();
    }

    fn close(&mut self, then: WelcomeEvent, cx: &mut Context<Self>) {
        let file = marker();
        cx.background_spawn(async move {
            if let Some(dir) = file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Err(error) = std::fs::write(&file, "") {
                tracing::warn!("first-run card: {}: {error}", file.display());
            }
        })
        .detach();
        cx.emit(then);
    }
}

/// Log a settings save that failed; the change applies either way.
fn saved(what: &'static str, task: gpui::Task<std::io::Result<()>>, cx: &App) {
    cx.background_spawn(async move {
        if let Err(error) = task.await {
            tracing::warn!("first-run card: saving {what}: {error}");
        }
    })
    .detach();
}

impl Render for Welcome {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let preset = Self::preset(cx);
        let single = crate::settings::single_click(cx);
        let choice = |id: usize, label: &'static str, on: bool| {
            Button::new(label).id(id).size(Size::Small).variant(if on {
                Variant::Default
            } else {
                Variant::Outline
            })
        };
        let heading = |text: &'static str| {
            div()
                .text_size(px(12.))
                .text_color(p.text_muted)
                .child(text)
        };
        let presets = Preset::ALL.into_iter().enumerate().map(|(i, preset_)| {
            let label = match preset_ {
                Preset::Explorer => "Explorer",
                other => other.label(),
            };
            choice(i, label, preset_ == preset)
                .on_click(cx.listener(move |this, _, _, cx| this.set_preset(preset_, cx)))
        });
        div()
            .id("welcome")
            .debug_selector(|| "welcome".into())
            .occlude()
            .w(px(360.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .rounded(p.corner(8.))
            .bg(p.surface)
            .border_1()
            .border_color(p.border)
            .text_color(p.text)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Welcome to xxplorer"),
                    )
                    .child(
                        div()
                            .id("welcome-close")
                            .size(px(22.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(p.corner(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(p.row_hover))
                            .child(crate::widgets::icon("close", 14., p.text_muted))
                            .on_click(
                                cx.listener(|this, _, _, cx| this.close(WelcomeEvent::Done, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .child("Three things to set first. Everything else is in Settings."),
            )
            .child(heading("Keyboard shortcuts like"))
            .child(div().flex().gap(px(6.)).children(presets))
            .child(heading("Open items with"))
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(
                        choice(3, "Double-click", !single).on_click(
                            cx.listener(|this, _, _, cx| this.set_click(Click::Double, cx)),
                        ),
                    )
                    .child(
                        choice(4, "Single click", single).on_click(
                            cx.listener(|this, _, _, cx| this.set_click(Click::Single, cx)),
                        ),
                    ),
            )
            .child(self.hidden.clone())
            .children(self.full_disk_access(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        Button::new("More in Settings")
                            .id(5)
                            .size(Size::Small)
                            .variant(Variant::Link)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close(WelcomeEvent::OpenSettings, cx)
                            })),
                    )
                    .child(Button::new("Done").id(6).size(Size::Small).on_click(
                        cx.listener(|this, _, _, cx| this.close(WelcomeEvent::Done, cx)),
                    )),
            )
    }
}
