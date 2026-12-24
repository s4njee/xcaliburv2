//! The Windows preview's Settings dialog and interactive terminal action.

use gpui::{App, AppContext, Context, Global, Subscription, Window, div, prelude::*, px};
use mkit::{
    button::{Button, Variant},
    dialog::{Dialog, OpenChanged},
    radio_group::{self, ChangeRequested, OptionItem, RadioGroup},
};
use std::path::PathBuf;
use xx_core::{dirs, terminal::TerminalApp};

use super::Browser;

#[derive(Default)]
struct TerminalPreference {
    app: TerminalApp,
    saving: bool,
}
impl Global for TerminalPreference {}

pub(super) fn init(cx: &mut App) {
    let app = dirs::windows::config_file()
        .and_then(|path| TerminalApp::load(&path))
        .unwrap_or_else(|error| {
            eprintln!("xxplorer: could not load terminal preference: {error}");
            TerminalApp::default()
        });
    cx.set_global(TerminalPreference { app, saving: false });
    cx.bind_keys(radio_group::default_key_bindings());
}

pub(super) struct TerminalSettings {
    pub(super) dialog: gpui::Entity<Dialog>,
    _subscriptions: [Subscription; 2],
}

impl Browser {
    pub(super) fn open_terminal(
        &mut self,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_menu = None;
        self.focus.focus(window, cx);
        let app = cx.global::<TerminalPreference>().app;
        let worker = cx.background_spawn(async move { xx_sys::windows_terminal::open(&dir, app) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = worker.await {
                let _ = this.update(cx, |this, cx| {
                    this.creation_status = Some(format!("Could not open terminal: {error}"));
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn open_terminal_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() || self.editing_name() || self.mutation_busy() {
            return;
        }
        self.new_menu = None;
        let app = cx.global::<TerminalPreference>().app;
        let choices = cx.new(|_| {
            RadioGroup::controlled(
                "Terminal application",
                TerminalApp::OPTIONS
                    .iter()
                    .map(|app| OptionItem::new(app.token(), app.label()))
                    .collect(),
                Some(app.token().into()),
            )
        });
        let content = choices.clone();
        let focus = self.focus.clone();
        let owner = cx.weak_entity();
        let dialog = cx.new(|_| Dialog::with_content("Settings", move || {
            let owner = owner.clone();
            div().w(px(360.)).max_w_full().flex().flex_col().gap(px(8.))
                .child(content.clone())
                .child("Used by Open Terminal Here. System default tries Windows Terminal, then Windows PowerShell.")
                .child(div().flex().justify_end().child(
                    Button::new("Close").variant(Variant::Outline).on_activate(move |window, cx| {
                        let _ = owner.update(cx, |browser, cx| browser.close_terminal_settings(window, cx));
                    }),
                ))
        }).return_focus_to(&focus));
        let dismiss = cx.subscribe_in(
            &dialog,
            window,
            |this, _, event: &OpenChanged, window, cx| {
                if !event.0 {
                    this.close_terminal_settings(window, cx);
                }
            },
        );
        let chosen = cx.subscribe(&choices, |this, choices, event: &ChangeRequested, cx| {
            let Some(app) = TerminalApp::from_platform_token(&event.0) else {
                return;
            };
            let pref = cx.global_mut::<TerminalPreference>();
            if pref.saving || pref.app == app {
                return;
            }
            pref.saving = true;
            let worker =
                cx.background_spawn(async move { app.save(&dirs::windows::config_file()?) });
            cx.spawn(async move |browser, cx| {
                let result = worker.await;
                cx.update(|cx| {
                    let pref = cx.global_mut::<TerminalPreference>();
                    pref.saving = false;
                    if result.is_ok() {
                        pref.app = app;
                    }
                    let token = pref.app.token();
                    choices.update(cx, |choices, cx| {
                        choices.set_value(Some(token.into()));
                        cx.notify();
                    });
                    if let Err(error) = result {
                        let _ = browser.update(cx, |browser, cx| {
                            browser.creation_status =
                                Some(format!("Could not save terminal preference: {error}"));
                            cx.notify();
                        });
                    }
                });
            })
            .detach();
            this.creation_status = None;
            cx.notify();
        });
        self.settings = Some(TerminalSettings {
            dialog,
            _subscriptions: [dismiss, chosen],
        });
        cx.notify();
    }

    fn close_terminal_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        self.focus.focus(window, cx);
        cx.notify();
    }
}
