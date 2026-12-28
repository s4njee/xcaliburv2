use std::borrow::Cow;
use std::path::PathBuf;

use crate::launcher::{Launcher, Startup};
use crate::settings::{Page, Settings};

use blackbird::{Accent, Palette, bb, csd, fonts, scale::px, theme, widgets};
use gpui::{
    App, AppContext, AssetSource, Bounds, Context, Entity, FocusHandle, FontWeight, KeyBinding,
    Menu, MenuItem, Render, Role, SharedString, Subscription, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowOptions, div, prelude::*,
    size,
};
use mkit::select::{OptionItem, Select, ValueChanged};
use xxv_core::{APP_ID, Appearance, BackgroundTint, Choice, machines::Layout};

gpui::actions!(
    xxv,
    [
        OpenSettings,
        OpenSharing,
        CloseSettings,
        FocusNext,
        FocusPrevious,
        Quit
    ]
);

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = xxv, no_json)]
pub struct OpenMachineSettings {
    pub name: String,
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = xxv, no_json)]
struct OpenRecent(String);

impl OpenRecent {
    fn startup(&self) -> Startup {
        Startup {
            host: self.0.clone(),
            invited: false,
            codec: None,
        }
    }
}

pub fn run(settings: Option<Page>, sharing: bool, invite_guest: bool, startup: Option<Startup>) {
    let app = gpui_platform::application().with_assets(Icons);
    app.on_reopen(|cx| {
        if cx.windows().is_empty() {
            open_window(None, false, false, None, cx);
        }
    });
    app.run(move |cx| {
        if let Err(err) = fonts::load(cx) {
            eprintln!("xxv: could not load fonts: {err}");
        }
        bind_keys(cx);
        if !cfg!(target_os = "macos") {
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
        }
        open_window(settings, sharing, invite_guest, startup, cx);
    });
}

fn open_window(
    settings: Option<Page>,
    sharing: bool,
    invite_guest: bool,
    startup: Option<Startup>,
    cx: &mut App,
) {
    let native =
        cfg!(any(target_os = "macos", target_os = "windows")) || cx.compositor_name() == "X11";
    let layout = Appearance::config_path()
        .and_then(|path| Layout::load(&path).ok())
        .unwrap_or_default();
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("xxv".into()),
            ..Default::default()
        }),
        app_id: Some(APP_ID.into()),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(layout.width), px(layout.height)),
            cx,
        ))),
        window_min_size: Some(size(px(640.), px(400.))),
        window_decorations: Some(if native {
            WindowDecorations::Server
        } else {
            WindowDecorations::Client
        }),
        window_background: if native {
            WindowBackgroundAppearance::Opaque
        } else {
            WindowBackgroundAppearance::Transparent
        },
        ..Default::default()
    };
    match cx.open_window(options, |window, cx| {
        cx.new(|cx| Shell::new(settings, sharing, invite_guest, startup, layout, window, cx))
    }) {
        Ok(_) => cx.activate(true),
        Err(err) => {
            eprintln!("xxv: could not open window: {err}");
            if cx.windows().is_empty() {
                cx.quit();
            }
        }
    }
}

pub fn update_dock(
    previous: &[xxv_core::machines::Saved],
    next: &[xxv_core::machines::Saved],
    cx: &App,
) {
    if !cfg!(target_os = "macos") {
        return;
    }
    fn recents(hosts: &[xxv_core::machines::Saved]) -> Vec<&str> {
        let mut recent: Vec<_> = hosts.iter().filter(|host| host.last_used != 0).collect();
        recent.sort_by(|a, b| {
            b.last_used
                .cmp(&a.last_used)
                .then_with(|| a.name.cmp(&b.name))
        });
        recent
            .into_iter()
            .take(8)
            .map(|host| host.name.as_str())
            .collect()
    }
    let names = recents(next);
    if names == recents(previous) {
        return;
    }
    let mut items = names
        .iter()
        .map(|&name| MenuItem::action(name.to_owned(), OpenRecent(name.into())))
        .collect::<Vec<_>>();
    if !items.is_empty() {
        items.push(MenuItem::separator());
    }
    items.push(MenuItem::action("Sharing…", OpenSharing));
    cx.set_dock_menu(items);
}

fn bind_keys(cx: &mut App) {
    let mac = cfg!(target_os = "macos");
    cx.bind_keys(mkit::select::default_key_bindings());
    cx.bind_keys(mkit::text_field::default_key_bindings());
    cx.bind_keys(mkit::segmented_control::default_key_bindings());
    cx.bind_keys(mkit::switch::default_key_bindings());
    crate::launcher::bind_keys(cx);
    cx.bind_keys([
        KeyBinding::new(
            if mac { "cmd-," } else { "ctrl-," },
            OpenSettings,
            Some("Xxv"),
        ),
        KeyBinding::new(if mac { "cmd-q" } else { "ctrl-q" }, Quit, None),
        KeyBinding::new("escape", CloseSettings, Some("Xxv")),
        KeyBinding::new("tab", FocusNext, Some("Xxv")),
        KeyBinding::new("shift-tab", FocusPrevious, Some("Xxv")),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    if mac {
        cx.set_dock_menu(vec![MenuItem::action("Sharing…", OpenSharing)]);
        cx.on_action(|_: &OpenSharing, cx| {
            if !with_launcher(cx, |this, window, cx| this.open_sharing(window, cx)) {
                open_window(None, true, false, None, cx);
            }
        });
        cx.on_action(|_: &OpenSettings, cx| {
            if !with_launcher(cx, |this, window, cx| {
                this.show_settings(Page::Sessions, None, window, cx)
            }) {
                open_window(Some(Page::Sessions), false, false, None, cx);
            }
        });
        cx.on_action(|recent: &OpenRecent, cx| {
            if !with_launcher(cx, |this, window, cx| this.open_recent(recent, window, cx)) {
                open_window(None, false, false, Some(recent.startup()), cx);
            }
        });
    }
    cx.set_menus(vec![Menu {
        name: "xxv".into(),
        disabled: false,
        items: vec![
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::action("Sharing…", OpenSharing),
            MenuItem::separator(),
            MenuItem::action("Quit xxv", Quit),
        ],
    }]);
}

fn with_launcher(
    cx: &mut App,
    run: impl FnOnce(&mut Shell, &mut Window, &mut Context<Shell>),
) -> bool {
    let Some(window) = cx
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<Shell>())
    else {
        return false;
    };
    cx.activate(true);
    window
        .update(cx, |shell, window, cx| {
            window.activate_window();
            run(shell, window, cx);
        })
        .is_ok()
}

struct Shell {
    appearance: Appearance,
    config: Option<PathBuf>,
    settings: Option<Entity<Settings>>,
    focus: FocusHandle,
    modal_focus: FocusHandle,
    return_focus: Option<FocusHandle>,
    launcher: Entity<Launcher>,
    theme: Entity<Select>,
    background: Entity<Select>,
    error: Option<String>,
    _subscriptions: [Subscription; 5],
}

impl Shell {
    fn new(
        settings: Option<Page>,
        sharing: bool,
        invite_guest: bool,
        startup: Option<Startup>,
        layout: Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = Appearance::config_path();
        let loaded = config.as_deref().map(Appearance::load).transpose();
        let error = loaded
            .as_ref()
            .err()
            .map(|err| format!("Could not load settings: {err}"));
        let appearance = loaded.ok().flatten().unwrap_or_default();
        apply(appearance, window, cx);
        let launcher = cx.new(|cx| Launcher::new(appearance, layout, config.clone(), cx));
        window.defer(cx, {
            let launcher = launcher.clone();
            move |window, cx| {
                launcher.update(cx, |this, cx| {
                    this.start_updates(window, cx);
                    if settings.is_none() {
                        this.focus(window, cx);
                    }
                    if sharing {
                        this.open_sharing(invite_guest, window, cx);
                    }
                    if let Some(startup) = startup {
                        this.start(startup, window, cx);
                    }
                })
            }
        });
        let focus = cx.focus_handle();
        let modal_focus = cx.focus_handle();
        window.focus(
            if settings.is_some() {
                &modal_focus
            } else {
                &focus
            },
            cx,
        );
        let theme = cx.new(|_| {
            Select::new(
                "Theme",
                Choice::ALL
                    .iter()
                    .map(|choice| OptionItem::new(choice.token(), choice.label()))
                    .collect(),
                Some(appearance.theme.token().into()),
            )
        });
        let background = cx.new(|_| {
            Select::new(
                "Background",
                BackgroundTint::ALL
                    .iter()
                    .map(|tint| OptionItem::new(tint.token(), tint.label()))
                    .collect(),
                Some(appearance.background.token().into()),
            )
        });
        let settings = settings.map(|page| cx.new(|cx| Settings::new(page, None, Vec::new(), cx)));
        cx.spawn_in(window, async move |owner, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let Ok(config) = owner.read_with(cx, |this, _| {
                    this.settings.as_ref().and(this.config.clone())
                }) else {
                    break;
                };
                let Some(config) = config else { continue };
                let result = cx
                    .background_executor()
                    .spawn(async move { Appearance::load(&config) })
                    .await;
                if cx
                    .update(|window, cx| {
                        owner
                            .update(cx, |this, cx| {
                                if let Ok(value) = result
                                    && value != this.appearance
                                {
                                    this.appearance = value;
                                    this.theme.update(cx, |select, cx| {
                                        select.set_value(Some(value.theme.token().into()), cx)
                                    });
                                    this.background.update(cx, |select, cx| {
                                        select.set_value(Some(value.background.token().into()), cx)
                                    });
                                    this.launcher
                                        .update(cx, |launcher, _| launcher.set_appearance(value));
                                    apply(value, window, cx);
                                    cx.notify();
                                }
                            })
                            .is_ok()
                    })
                    .ok()
                    != Some(true)
                {
                    break;
                }
            }
        })
        .detach();
        let subscriptions = [
            cx.observe(&launcher, |this, launcher, cx| {
                if let Some(settings) = &this.settings {
                    let hosts = launcher
                        .read(cx)
                        .saved_machines()
                        .iter()
                        .map(|host| host.name.clone())
                        .collect();
                    settings.update(cx, |settings, cx| settings.update_hosts(hosts, cx));
                }
            }),
            cx.subscribe_in(
                &theme,
                window,
                |this, _, event: &ValueChanged, window, cx| {
                    if let Some(theme) = event.0.as_deref().and_then(Choice::from_token) {
                        this.appearance.theme = theme;
                        this.changed(Some(theme), None, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &background,
                window,
                |this, _, event: &ValueChanged, window, cx| {
                    if let Some(tint) = event.0.as_deref().and_then(BackgroundTint::from_token) {
                        this.appearance.background = tint;
                        this.changed(None, Some(tint), window, cx);
                    }
                },
            ),
            cx.observe_window_appearance(window, |this, window, cx| {
                apply(this.appearance, window, cx);
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                if !window.is_maximized() && !window.is_fullscreen() {
                    let bounds = window.viewport_size();
                    this.launcher.update(cx, |launcher, cx| {
                        launcher.resize(f32::from(bounds.width), f32::from(bounds.height), cx);
                    });
                }
            }),
        ];
        Self {
            appearance,
            config,
            settings,
            launcher,
            focus,
            modal_focus,
            return_focus: None,
            theme,
            background,
            error,
            _subscriptions: subscriptions,
        }
    }

    fn changed(
        &mut self,
        choice: Option<Choice>,
        tint: Option<BackgroundTint>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = self
            .config
            .as_deref()
            .ok_or_else(|| std::io::Error::other("no config directory"))
            .and_then(|path| Appearance::save(path, choice, tint));
        self.error = result
            .err()
            .map(|err| format!("Could not save settings: {err}"));
        self.launcher
            .update(cx, |launcher, _| launcher.set_appearance(self.appearance));
        apply(self.appearance, window, cx);
    }

    fn show_settings(
        &mut self,
        page: Page,
        host: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut hosts: Vec<_> = self
            .launcher
            .read(cx)
            .saved_machines()
            .iter()
            .map(|host| host.name.clone())
            .collect();
        if let Some(name) = &host
            && !hosts.contains(name)
        {
            hosts.push(name.clone());
        }
        if self.settings.is_none() {
            self.return_focus = window.focused(cx);
        }
        self.settings = Some(cx.new(|cx| Settings::new(page, host, hosts, cx)));
        window.focus(&self.modal_focus, cx);
        cx.notify();
    }

    fn open_sharing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(window, cx);
        self.launcher
            .update(cx, |launcher, cx| launcher.open_sharing(false, window, cx));
    }

    fn open_recent(&mut self, recent: &OpenRecent, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(window, cx);
        self.launcher.update(cx, |launcher, cx| {
            launcher.start(recent.startup(), window, cx)
        });
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.take().is_some() {
            if let Some(focus) = self.return_focus.take() {
                window.focus(&focus, cx);
            } else {
                self.launcher
                    .update(cx, |launcher, cx| launcher.focus(window, cx));
            }
            cx.notify();
        }
    }
    fn tab(&self, forwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        let modal = if self.settings.is_some() {
            Some(self.modal_focus.clone())
        } else {
            self.launcher.read(cx).dialog_focus()
        };
        let start = window.focused(cx);
        let mut first = None;
        loop {
            if forwards {
                window.focus_next(cx);
            } else {
                window.focus_prev(cx);
            }
            let Some(modal) = &modal else { break };
            if modal.contains_focused(window, cx) {
                break;
            }
            let focus = window.focused(cx);
            if focus.is_none() || focus == start || focus == first {
                window.focus(modal, cx);
                break;
            }
            if first.is_none() {
                first = focus;
            }
        }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if crate::measure::list_pending()
            && let Some(count) = self.launcher.read(cx).saved_inventory_count()
        {
            window.on_next_frame(move |_, _| crate::measure::machine_list(count));
        }
        let p = theme::palette(cx);
        let mut body = div().relative().size_full().child(self.launcher.clone());
        if let Some(settings) = &self.settings {
            let current = settings.read(cx).page;
            let appearance = div()
                .flex()
                .flex_col()
                .gap(px(p.space_16))
                .p(px(p.space_20))
                .child(appearance_row("Theme", self.theme.clone(), p))
                .child(appearance_row("Background", self.background.clone(), p))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(p.space_12))
                        .child("Save last session picture")
                        .child(
                            bb::button(
                                "save-picture",
                                if self.launcher.read(cx).saves_pictures() {
                                    "On"
                                } else {
                                    "Off"
                                },
                                bb::Button::Default,
                                false,
                                p,
                            )
                            .focusable()
                            .tab_index(0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.launcher
                                    .update(cx, |launcher, cx| launcher.toggle_pictures(cx));
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(p.space_12))
                        .child("Show fullscreen keyboard capture indicator")
                        .child(
                            bb::button(
                                "capture-indicator",
                                if self.launcher.read(cx).shows_capture_indicator() {
                                    "On"
                                } else {
                                    "Off"
                                },
                                bb::Button::Default,
                                false,
                                p,
                            )
                            .focusable()
                            .tab_index(0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.launcher.update(cx, |launcher, cx| {
                                    launcher.toggle_capture_indicator(cx)
                                });
                                cx.notify();
                            })),
                        ),
                )
                .when_some(self.error.clone(), |d, err| {
                    d.child(div().text_color(p.error_text).child(err))
                });
            let panel = div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .m(px(p.space_8))
                .p(px(p.space_16))
                .bg(p.bg_app)
                .border_1()
                .border_color(p.border_default)
                .rounded(px(p.radius_panel))
                .gap(px(p.space_12))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(p.body_size() + p.space_4))
                                .child(current.title()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(p.space_8))
                                .when(current != Page::Appearance, |d| {
                                    d.child("For").child(settings.read(cx).scope.clone())
                                })
                                .child(
                                    widgets::icon_button(
                                        "close-settings",
                                        "close",
                                        cfg!(target_os = "macos"),
                                        p,
                                    )
                                    .role(Role::Button)
                                    .aria_label("Close Settings")
                                    .focusable()
                                    .on_click(cx.listener(
                                        |this, _, window, cx| this.close_settings(window, cx),
                                    )),
                                ),
                        ),
                )
                .child(if current == Page::Appearance {
                    appearance.into_any_element()
                } else {
                    settings.clone().into_any_element()
                });
            body = body.child(
                div()
                    .id("settings-overlay")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(p.bg_canvas.opacity(0.68))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(p.space_12))
                    .child(
                        div()
                            .id("settings-dialog")
                            .role(Role::Dialog)
                            .aria_label("Settings")
                            .track_focus(&self.modal_focus)
                            .tab_group()
                            .w(px(p.space_20 * 38.))
                            .max_w_full()
                            .h(px(p.space_20 * 28.))
                            .max_h_full()
                            .flex()
                            .overflow_hidden()
                            .bg(p.bg_panel)
                            .border_1()
                            .border_color(p.border_default)
                            .rounded(px(p.radius_panel))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(p.space_20 * 10.))
                                    .p(px(p.space_12))
                                    .flex()
                                    .flex_col()
                                    .gap(px(p.space_4))
                                    .bg(p.bg_toolbar)
                                    .border_r_1()
                                    .border_color(p.border_default)
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .p(px(p.space_8))
                                            .child("Settings"),
                                    )
                                    .children(Page::ALL.into_iter().map(|page| {
                                        let settings = settings.clone();
                                        div()
                                            .id(page.title())
                                            .px(px(p.space_8))
                                            .py(px(p.space_4))
                                            .role(Role::Tab)
                                            .aria_label(page.title())
                                            .aria_selected(page == current)
                                            .flex()
                                            .items_center()
                                            .gap(px(p.space_8))
                                            .focusable()
                                            .tab_index(0)
                                            .rounded(px(p.radius_control))
                                            .focus_visible(move |d| d.bg(p.bg_control_active))
                                            .when(page == current, |d| {
                                                d.bg(p.bg_control_active)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                            })
                                            .on_click(move |_, _, cx| {
                                                settings
                                                    .update(cx, |this, cx| this.select(page, cx));
                                            })
                                            .child(widgets::icon(
                                                page.icon(),
                                                p.space_16,
                                                p.text_secondary,
                                            ))
                                            .child(page.title())
                                    })),
                            )
                            .child(panel),
                    ),
            );
        }
        let content = div()
            .id("xxv")
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(p.bg_app)
            .track_focus(&self.focus)
            .tab_group()
            .tab_stop(false)
            .key_context("Xxv")
            .font_family(p.font)
            .text_size(px(p.body_size()))
            .line_height(px(p.space_20))
            .text_color(p.text_body)
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.show_settings(Page::Sessions, None, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &CloseSettings, window, cx| this.close_settings(window, cx)),
            )
            .on_action(
                cx.listener(|this, action: &OpenMachineSettings, window, cx| {
                    this.show_settings(Page::Sessions, Some(action.name.clone()), window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &OpenSharing, window, cx| {
                this.open_sharing(window, cx);
            }))
            .on_action(cx.listener(|this, recent: &OpenRecent, window, cx| {
                this.open_recent(recent, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| this.tab(true, window, cx)))
            .on_action(
                cx.listener(|this, _: &FocusPrevious, window, cx| this.tab(false, window, cx)),
            )
            .child(div().flex_1().min_h_0().child(body));
        csd::decorate(content.into_any_element(), csd::Frame::of(&p), window, cx)
    }
}

fn appearance_row(label: &'static str, select: Entity<Select>, p: Palette) -> impl IntoElement {
    div()
        .w_full()
        .max_w(px(360.))
        .flex()
        .flex_col()
        .gap(px(p.space_4))
        .child(div().text_color(p.text_secondary).child(label))
        .child(select)
}

fn apply(appearance: Appearance, window: &Window, cx: &mut App) {
    let scheme = appearance.theme.scheme(theme::is_dark(window.appearance()));
    theme::apply(
        Palette::new_tinted(scheme, Accent::Teal, appearance.background),
        cx,
    );
    cx.refresh_windows();
}

struct Icons;

macro_rules! icons {
    ($($name:literal => $dir:literal),+ $(,)?) => {
        impl AssetSource for Icons {
            fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
                $(if path == concat!("icons/", $name, ".svg") {
                    return Ok(Some(Cow::Borrowed(include_bytes!(concat!(
                        "../../../design/", $dir, "/", $name, ".svg"
                    )))));
                })+
                Ok(None)
            }

            fn list(&self, prefix: &str) -> gpui::Result<Vec<SharedString>> {
                Ok([$(concat!("icons/", $name, ".svg")),+]
                    .into_iter()
                    .filter(|path| path.starts_with(prefix))
                    .map(Into::into)
                    .collect())
            }
        }
    }
}

icons! {
    "close" => "reference/icons",
    "maximize" => "reference/icons",
    "minimize" => "reference/icons",
    "monitor" => "reference/icons",
    "plus" => "reference/icons",
    "sidebar" => "reference/icons",
    "globe" => "reference/icons",
    "share" => "reference/icons",
    "download" => "reference/icons",
    "sliders" => "reference/icons",
    "list" => "reference/icons",
    "grid" => "reference/icons",
    "more" => "reference/icons",
    "chevron-up" => "reference/icons",
    "chevron-down" => "reference/icons",
    "gamepad" => "icons-new",
    "palette" => "reference/icons",
    "keyboard" => "reference/icons",
}
