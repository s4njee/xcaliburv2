mod games_ui;
mod sharing_ui;
mod transfers_ui;

use super::*;
use blackbird::{Palette, bb, scale::px, widgets};
use gpui::{
    AnyElement, DispatchPhase, Div, FontWeight, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Role,
    ScrollWheelEvent, Stateful, StatefulInteractiveElement, Styled, canvas, div, prelude::*, svg,
};
use mkit::context_menu::{CheckedChanged, ItemSelected, MenuItem, OpenChanged};
use std::cmp::Ordering;

const COLUMNS: [&str; machines::COLUMN_COUNT] = [
    "Name",
    "State",
    "System",
    "Route",
    "Latency",
    "Last connected",
];

#[derive(Clone, Copy)]
enum Resize {
    Sidebar,
    Column(usize),
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
    target: Resize,
    start: Pixels,
    width: f32,
}

impl Launcher {
    pub(super) fn shown(&self, cx: &App) -> Vec<&Machine> {
        let query = self.search.read(cx).text().trim().to_lowercase();
        let index = self.layout.sort;
        let mut rows: Vec<_> = self
            .rows
            .iter()
            .filter(|m| {
                (self.page != Page::Nearby || m.nearby)
                    && (query.is_empty()
                        || m.name.to_lowercase().contains(&query)
                        || m.address.to_lowercase().contains(&query))
            })
            .collect();
        rows.sort_by(|a, b| {
            let name = || a.name.to_lowercase().cmp(&b.name.to_lowercase());
            let sorted = match index {
                1 => self.state(a).cmp(self.state(b)),
                2 => Ordering::Equal,
                3 => a
                    .route()
                    .map(|r| r.label())
                    .cmp(&b.route().map(|r| r.label())),
                4 => a
                    .route()
                    .map(|r| r.rtt_us)
                    .cmp(&b.route().map(|r| r.rtt_us)),
                5 => a.last_used().cmp(&b.last_used()),
                _ => name(),
            };
            (if self.layout.reverse {
                sorted.reverse()
            } else {
                sorted
            })
            .then_with(name)
        });
        rows
    }

    fn state(&self, machine: &Machine) -> &'static str {
        match self
            .sessions
            .iter()
            .rev()
            .find(|entry| entry.machine.key() == machine.key())
            .map(|entry| &entry.state)
        {
            Some(State::Open) => "Connected",
            Some(State::Reconnecting) => "Reconnecting",
            Some(state) if !state.is_finished() => "Connecting",
            _ if self
                .inspections
                .get(machine.key())
                .is_some_and(|status| status.busy == Some(true)) =>
            {
                "In use"
            }
            _ => machine.state(),
        }
    }

    fn step_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = self.shown(cx);
        if !rows.is_empty() {
            let index = rows
                .iter()
                .position(|m| Some(m.key()) == self.selected.as_deref());
            let next = index.map_or(0, |i| i.saturating_add_signed(delta).min(rows.len() - 1));
            let machine = (*rows[next]).clone();
            self.select(&machine, cx);
            cx.notify();
        }
    }

    pub(super) fn follow_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        if page == Page::Games {
            self.refresh_games(cx);
        }
        if page == Page::Sharing {
            self.refresh_sharing(cx);
            self.refresh_sign_in(cx);
            if matches!(self.sharing, Sharing::On(_)) {
                self.refresh_devices(cx);
            }
        }
        if let Some(machine) = self.shown(cx).first().filter(|_| {
            self.machine()
                .is_none_or(|m| page == Page::Nearby && !m.nearby)
        }) {
            let machine = (*machine).clone();
            self.select(&machine, cx);
        }
        let focus = if matches!(page, Page::All | Page::Nearby | Page::Games) {
            &self.rows_focus
        } else {
            &self.focus
        };
        window.focus(focus, cx);
        cx.notify();
    }

    fn choose_menu(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        match value {
            "diagnostics" => self.copy_diagnostics(window, cx),
            "refresh" => {
                self.refresh(cx);
                self.discover(cx);
                if self.page == Page::Games {
                    self.refresh_games(cx);
                }
            }
            "games" => self.follow_page(Page::Games, window, cx),
            "machines" => self.follow_page(Page::All, window, cx),
            "settings" => window.dispatch_action(Box::new(crate::window::OpenSettings), cx),
            value if value.starts_with("device-") => self.device_action(&value[7..], window, cx),
            _ => {
                let Some(machine) = self.machine().cloned() else {
                    return;
                };
                match value {
                    "connect" => self.begin(machine, false, false, None, window, cx),
                    "view" => self.begin(machine, false, true, None, window, cx),
                    "wake" if machine.saved.is_some() => {
                        let target = machine.target().to_owned();
                        self.notice = Some(format!("Waiting for {} to answer…", machine.name));
                        self.background(
                            cx,
                            move || machines::wake(&target),
                            move |this, result, cx| {
                                this.notice = Some(match result {
                                    Ok(()) => "The machine answered.".into(),
                                    Err(error) => error.to_string(),
                                });
                                this.discover(cx);
                                cx.notify();
                            },
                        );
                        cx.notify();
                    }
                    "copy" => cx.write_to_clipboard(ClipboardItem::new_string(machine.address)),
                    "rename" if machine.saved.is_some() => {
                        let name = machine.name.clone();
                        self.open_dialog(Dialog::Rename(machine), &name, window, cx);
                    }
                    "forget" if machine.saved.is_some() => {
                        self.open_dialog(Dialog::Forget(machine), "", window, cx);
                    }
                    "properties" => {
                        self.show_details = true;
                        cx.notify();
                    }
                    "shell" if self.shell_hosts.contains(&machine.name) => {
                        self.background(
                            cx,
                            move || crate::shell::open(&machine.name),
                            |this, result, cx| {
                                if let Err(error) = result {
                                    this.notice = Some(error.to_string());
                                    cx.notify();
                                }
                            },
                        );
                    }
                    "send" if self.file_sending_unavailable(&machine) => {
                        self.notice =
                            Some("File sending was unavailable during the last session.".into());
                        cx.notify();
                    }
                    "send" => self.choose_files(machine, None, cx),
                    "machine-settings" if machine.saved.is_some() => {
                        window.dispatch_action(
                            Box::new(crate::window::OpenMachineSettings {
                                name: machine.target().to_owned(),
                            }),
                            cx,
                        );
                    }
                    "edit-address" if machine.saved.is_some() => {
                        let address = machine.address.clone();
                        self.open_dialog(Dialog::EditAddress(machine), &address, window, cx);
                    }
                    _ => {}
                }
            }
        }
    }

    fn change_checked(
        &mut self,
        event: &CheckedChanged,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.0.as_str() {
            "details" => self.show_details = event.1,
            "sidebar" => self.sidebar_visible = event.1,
            key if key.starts_with("column-") => {
                if let Ok(column) = key[7..].parse::<usize>()
                    && (1..COLUMNS.len()).contains(&column)
                {
                    if event.1 {
                        self.layout.hidden &= !(1 << column);
                    } else {
                        self.layout.hidden |= 1 << column;
                    }
                    self.queue_save(cx);
                }
            }
            key if key.starts_with("device-") => self.device_action(&key[7..], window, cx),
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn show_menu(
        &mut self,
        items: Vec<MenuItem>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = window
            .focused(cx)
            .unwrap_or_else(|| self.rows_focus.clone());
        let menu = cx.new(|cx| {
            let mut menu = ContextMenu::new(items)
                .anchor_at(at)
                .return_focus_to(&focus);
            menu.set_open(true, cx);
            menu
        });
        let handlers = [
            cx.subscribe_in(
                &menu,
                window,
                |this, _, event: &ItemSelected, window, cx| {
                    this.choose_menu(&event.0, window, cx);
                },
            ),
            cx.subscribe_in(
                &menu,
                window,
                |this, menu, event: &CheckedChanged, window, cx| {
                    this.change_checked(event, window, cx);
                    if event.0.starts_with("device-") {
                        menu.update(cx, |view, cx| view.set_open(false, cx));
                    }
                },
            ),
            cx.subscribe(&menu, |_, _, event: &OpenChanged, cx| {
                if !event.0 {
                    cx.notify();
                }
            }),
        ];
        self.menu = Some((menu, handlers));
        cx.notify();
    }

    fn columns_menu(&self) -> Vec<MenuItem> {
        COLUMNS
            .iter()
            .enumerate()
            .skip(1)
            .map(|(i, name)| {
                MenuItem::new(format!("column-{i}"), *name)
                    .checked(self.layout.hidden & (1 << i) == 0)
            })
            .collect()
    }

    fn machine_menu(&self, machine: &Machine) -> Vec<MenuItem> {
        let primary = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        let saved = machine.saved.is_some();
        let wake = machine.saved.as_ref().is_some_and(|s| s.can_wake);
        let mut items = vec![
            MenuItem::new("connect", "Connect").shortcut("Enter"),
            MenuItem::new("view", "Connect, view only").shortcut("Shift+Enter"),
            MenuItem::new("wake", "Wake")
                .shortcut(format!("{primary}+W"))
                .disabled(!wake),
            MenuItem::separator(),
            MenuItem::new("send", "Send files…")
                .shortcut(format!("{primary}+S"))
                .disabled(self.file_sending_unavailable(machine)),
            MenuItem::new("copy", "Copy address").shortcut(format!("Shift+{primary}+C")),
            MenuItem::separator(),
            MenuItem::new("rename", "Rename…")
                .shortcut("F2")
                .disabled(!saved),
            MenuItem::new(
                "machine-settings",
                format!("Settings for {}…", machine.name),
            )
            .disabled(!saved),
            MenuItem::new("edit-address", "Edit address…").disabled(!saved),
            MenuItem::new("properties", "Properties").shortcut("Alt+Enter"),
            MenuItem::separator(),
            MenuItem::new("forget", "Forget…")
                .shortcut("Delete")
                .destructive(true)
                .disabled(!saved),
        ];
        if self.shell_hosts.contains(&machine.name) {
            items.insert(
                5,
                MenuItem::new("shell", "Open a shell…").shortcut(format!("{primary}+T")),
            );
        }
        items
    }

    fn file_sending_unavailable(&self, machine: &Machine) -> bool {
        self.open_session_on(machine).is_none()
            && self
                .history
                .get(machine.key())
                .and_then(|last| last.permissions.as_ref())
                .is_some_and(|permissions| !permissions.send_files)
    }

    fn page_row(
        &self,
        page: Page,
        glyph: &'static str,
        count: Option<String>,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        sidebar_row(
            page.title(),
            page.title(),
            glyph,
            count,
            self.page == page && self.selected_session.is_none(),
            p,
        )
        .on_click(cx.listener(move |this, _, window, cx| this.follow_page(page, window, cx)))
    }

    fn sidebar(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let nearby = self.rows.iter().filter(|m| m.nearby).count();
        let open = self
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.state.is_finished());
        let has_sessions = open.clone().next().is_some();
        div()
            .relative()
            .w(px(self.layout.sidebar))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(p.bg_app)
            .p(px(p.space_8))
            .gap(px(p.space_4))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(p.h_toolbar))
                    .px(px(p.space_8))
                    .gap(px(p.space_4))
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Machines"),
                    )
                    .child(
                        icon_button("new-machine", "Add a machine", "plus", false, p)
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    )
                    .child(
                        icon_button("hide-sidebar", "Hide sidebar", "sidebar", false, p).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.sidebar_visible = false;
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(section("Machines", p))
            .child(self.page_row(
                Page::All,
                "monitor",
                Some(self.rows.len().to_string()),
                p,
                cx,
            ))
            .child(self.page_row(Page::Nearby, "globe", Some(nearby.to_string()), p, cx))
            .child(self.page_row(Page::Games, "gamepad", None, p, cx))
            .when(has_sessions, |d| {
                d.child(section("Open sessions", p))
                    .children(open.map(|(index, entry)| {
                        sidebar_row(
                            ("open-session", index),
                            &entry.machine.name,
                            "monitor",
                            None,
                            self.selected_session == Some(index),
                            p,
                        )
                        .when(entry.state.presenting(), |d| d.child(dot("Connected", p)))
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.raise(index, window, cx)),
                        )
                    }))
            })
            .child(section("This computer", p))
            .child(self.page_row(
                Page::Sharing,
                "share",
                match self.sharing {
                    Sharing::On(ref status) if status.paused_until.is_some() => {
                        Some("Paused".into())
                    }
                    Sharing::On(_) => Some("On".into()),
                    Sharing::Off => Some("Off".into()),
                    Sharing::Unknown => None,
                },
                p,
                cx,
            ))
            .child({
                let (running, waiting) = self.transfer_counts();
                let count = running + waiting;
                self.page_row(
                    Page::Transfers,
                    "download",
                    (count > 0).then(|| count.to_string()),
                    p,
                    cx,
                )
            })
            .child(div().flex_1())
            .child(
                sidebar_row("settings", "Settings", "sliders", None, false, p).on_click(
                    |_, w, cx| w.dispatch_action(Box::new(crate::window::OpenSettings), cx),
                ),
            )
            .child(resize_handle(
                "sidebar-size",
                Resize::Sidebar,
                self.layout.sidebar,
                p,
                cx,
            ))
    }

    fn header(&self, p: Palette, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let machines = matches!(self.page, Page::All | Page::Nearby);
        let client_decorated = matches!(
            window.window_decorations(),
            gpui::Decorations::Client { .. }
        );
        div()
            .id("machines-header")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(p.space_8))
            .h(px(p.h_toolbar))
            .px(px(p.space_12))
            .border_b_1()
            .border_color(p.border_default)
            .when(client_decorated, |d| {
                d.on_mouse_down(MouseButton::Left, |event, window, _| {
                    if event.click_count == 2 {
                        window.zoom_window();
                    } else {
                        window.start_window_move();
                    }
                })
            })
            .when(!self.sidebar_visible, |d| {
                d.child(
                    icon_button("show-sidebar", "Show sidebar", "sidebar", false, p).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.sidebar_visible = true;
                            cx.notify();
                        }),
                    ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.page.title()),
            )
            .when(self.page == Page::Games, |d| {
                d.child(self.game_filters(p, cx))
                    .child(div().w(px(p.space_20 * 8.)).child(self.game_search.clone()))
            })
            .when(machines, |d| {
                d.child(
                    div()
                        .flex()
                        .border_1()
                        .border_color(p.border_control)
                        .rounded(px(p.radius_control))
                        .child(
                            icon_button("list-view", "List view", "list", !self.layout.tiles, p)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.layout.tiles = false;
                                    this.show_details = true;
                                    this.queue_save(cx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            icon_button("tiles-view", "Tiles view", "grid", self.layout.tiles, p)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.layout.tiles = true;
                                    this.show_details = false;
                                    this.queue_save(cx);
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .min_w_0()
                        .max_w(px(p.space_20 * 10.))
                        .child(self.search.clone()),
                )
                .child(
                    bb::button("add", "Add", bb::Button::Default, false, p)
                        .focusable()
                        .tab_index(0)
                        .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                )
            })
            .child(
                icon_button("home-menu", "More actions", "more", false, p).on_click(cx.listener(
                    |this, event: &gpui::ClickEvent, window, cx| {
                        let mut actions = vec![
                            MenuItem::new("refresh", "Refresh"),
                            MenuItem::new("details", "Details pane").checked(this.show_details),
                            MenuItem::new("sidebar", "Sidebar").checked(this.sidebar_visible),
                            MenuItem::new("settings", "Settings"),
                            MenuItem::new("diagnostics", "Copy diagnostics"),
                        ];
                        if !this.layout.tiles && matches!(this.page, Page::All | Page::Nearby) {
                            actions.push(MenuItem::separator());
                            actions.extend(this.columns_menu());
                        }
                        this.show_menu(actions, event.position(), window, cx);
                    },
                )),
            )
            .when(self.page == Page::Transfers, |d| {
                d.child(action(
                    cx,
                    "transfers-send",
                    "Send files…",
                    bb::Button::Default,
                    p,
                    |this, window, cx| {
                        if this.machine().is_some() {
                            this.choose_menu("send", window, cx);
                        } else {
                            this.page = Page::All;
                            this.notice = Some("Select a machine to send files to.".into());
                            cx.notify();
                        }
                    },
                ))
                .child(action(
                    cx,
                    "transfers-clear",
                    "Clear finished",
                    bb::Button::Ghost,
                    p,
                    |this, _, cx| {
                        this.file_jobs.clear_finished();
                        cx.notify();
                    },
                ))
            })
            .when(client_decorated, |d| {
                d.child(widgets::window_control(
                    "minimize",
                    "Minimize window",
                    "minimize",
                    p,
                    |w, _| w.minimize_window(),
                ))
                .child(widgets::window_control(
                    "maximize",
                    if window.is_maximized() {
                        "Restore window"
                    } else {
                        "Maximize window"
                    },
                    "maximize",
                    p,
                    |w, _| w.zoom_window(),
                ))
                .child(widgets::window_control(
                    "close",
                    "Close window",
                    "close",
                    p,
                    |w, _| w.remove_window(),
                ))
            })
    }

    fn list_header(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("columns")
            .flex()
            .flex_none()
            .items_center()
            .h(px(p.h_row))
            .border_b_1()
            .border_color(p.border_default)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.show_menu(this.columns_menu(), event.position, window, cx);
                }),
            )
            .children(
                COLUMNS
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| self.layout.hidden & (1 << i) == 0)
                    .map(|(index, name)| {
                        let width = self.layout.columns[index];
                        div()
                            .id(("column", index))
                            .role(Role::ColumnHeader)
                            .aria_label(*name)
                            .aria_description(if self.layout.sort != index {
                                "Sort by this column"
                            } else if self.layout.reverse {
                                "Sorted descending"
                            } else {
                                "Sorted ascending"
                            })
                            .focusable()
                            .tab_index(0)
                            .focus_visible(move |d| d.bg(p.bg_control_active))
                            .relative()
                            .flex()
                            .items_center()
                            .flex_none()
                            .w(px(width))
                            .h_full()
                            .px(px(p.space_8))
                            .gap(px(p.space_4))
                            .min_w_0()
                            .text_color(p.text_secondary)
                            .hover(move |d| d.bg(p.bg_control_active))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.layout.sort == index {
                                    this.layout.reverse = !this.layout.reverse;
                                } else {
                                    this.layout.sort = index;
                                    this.layout.reverse = false;
                                }
                                this.queue_save(cx);
                                cx.notify();
                            }))
                            .child(div().truncate().child(*name))
                            .when(self.layout.sort == index, |d| {
                                d.child(icon(
                                    if self.layout.reverse {
                                        "chevron-up"
                                    } else {
                                        "chevron-down"
                                    },
                                    p.space_12,
                                    p,
                                ))
                            })
                            .child(resize_handle(
                                ("column-size", index),
                                Resize::Column(index),
                                width,
                                p,
                                cx,
                            ))
                    }),
            )
    }

    fn row(&self, machine: &Machine, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let key = machine.key().to_owned();
        let selected = Some(key.as_str()) == self.selected.as_deref();
        let clicked = machine.clone();
        let context = machine.clone();
        let destination = machine.clone();
        div()
            .id(gpui::SharedString::from(key))
            .role(Role::Button)
            .aria_label(machine.name.clone())
            .aria_description(self.state(machine))
            .aria_selected(selected)
            .when(selected, |d| {
                d.aria_active_descendant().bg(p.bg_control_selected)
            })
            .hover(move |d| d.bg(p.bg_control_active))
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    window.focus(&this.rows_focus, cx);
                    this.clear_pin(cx);
                    this.select(&clicked, cx);
                    if event.click_count() >= 2 {
                        this.begin(clicked.clone(), false, false, None, window, cx);
                    }
                    cx.notify();
                }),
            )
            .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.bg(p.bg_control_selected))
            .on_drop(
                cx.listener(move |this, files: &gpui::ExternalPaths, _, cx| {
                    this.send_files(destination.clone(), None, files.paths().to_vec(), cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.select(&context, cx);
                    window.focus(&this.rows_focus, cx);
                    this.show_menu(this.machine_menu(&context), event.position, window, cx);
                }),
            )
    }

    fn table_row(&self, machine: &Machine, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let state = self.state(machine);
        let route = machine.route();
        let cells = [
            machine.name.clone(),
            state.into(),
            "–".into(),
            route.map_or("–", |r| r.label()).into(),
            route.map_or_else(
                || "–".into(),
                |r| format!("{:.1} ms", r.rtt_us as f64 / 1000.),
            ),
            machines::age(machine.last_used()),
        ];
        self.row(machine, p, cx)
            .flex()
            .items_center()
            .h(px(p.h_row))
            .rounded(px(p.radius_control))
            .children(
                cells
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| self.layout.hidden & (1 << i) == 0)
                    .map(|(index, value)| {
                        div()
                            .flex()
                            .items_center()
                            .flex_none()
                            .w(px(self.layout.columns[index]))
                            .px(px(p.space_8))
                            .gap(px(p.space_8))
                            .text_color(if index == 0 {
                                p.text_body
                            } else {
                                p.text_secondary
                            })
                            .when(index == 0, |d| d.child(icon("monitor", p.space_14, p)))
                            .when(index == 1 && state != "–", |d| d.child(dot(state, p)))
                            .child(div().min_w_0().truncate().child(value))
                    }),
            )
    }

    fn picture(&self, machine: &Machine, height: f32, p: Palette) -> AnyElement {
        let Some(path) = machine
            .saved
            .as_ref()
            .and_then(|saved| saved.picture.clone())
            .filter(|_| self.layout.save_pictures)
        else {
            return placeholder(height, p).into_any_element();
        };
        use gpui::StyledImage as _;
        gpui::img(path)
            .w_full()
            .h(px(height))
            .flex_none()
            .rounded(px(p.radius_control))
            .bg(p.bg_control)
            .object_fit(gpui::ObjectFit::Contain)
            .with_fallback(move || placeholder(height, p).into_any_element())
            .into_any_element()
    }

    fn tile(&self, machine: &Machine, p: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let state = self.state(machine);
        self.row(machine, p, cx)
            .w(px(self.layout.tile_width))
            .flex_none()
            .flex()
            .flex_col()
            .p(px(p.space_8))
            .gap(px(p.space_4))
            .rounded(px(p.radius_card))
            .child(self.picture(machine, self.layout.tile_width / 1.95, p))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(machine.name.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(p.space_6))
                    .text_color(p.text_secondary)
                    .child(div().truncate().child(machine.address.clone()))
                    .when(state != "–", |d| d.child(state_line(state, p))),
            )
    }

    fn listing(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.shown(cx);
        let empty = rows.is_empty();
        let tiles = self.layout.tiles;
        div()
            .id("machine-listing")
            .role(Role::List)
            .aria_label(self.page.title())
            .focus_visible(move |d| d.border_color(p.focus))
            .min_h_0()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .track_focus(&self.rows_focus)
            .tab_index(0)
            .key_context("XxvRows")
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                if this.layout.tiles && (event.modifiers.control || event.modifiers.platform) {
                    let units = f32::from(event.delta.pixel_delta(gpui::px(16.)).y);
                    if units != 0. {
                        this.layout.tile_width =
                            (this.layout.tile_width + 10. * units.signum()).clamp(160., 420.);
                        let size = f64::from(this.layout.tile_width);
                        this.slider
                            .update(cx, |slider, cx| slider.set_value(vec![size], cx));
                        this.queue_save(cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }
            }))
            .child(if empty {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(p.space_20))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(p.space_8))
                            .child(icon(
                                if self.page == Page::Nearby {
                                    "globe"
                                } else {
                                    "monitor"
                                },
                                p.space_20 * 1.5,
                                p,
                            ))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(
                                if !self.search.read(cx).text().trim().is_empty() {
                                    "No matching machines"
                                } else if self.page == Page::Nearby && self.discovering {
                                    "Looking for nearby machines…"
                                } else if self.page == Page::All && !self.inventory_loaded {
                                    if self.source_error.is_some() {
                                        "Machine list unavailable"
                                    } else {
                                        "Loading machines…"
                                    }
                                } else if self.page == Page::Nearby {
                                    "No machines found nearby"
                                } else {
                                    "No machines yet"
                                },
                            ))
                            .child(div().text_color(p.text_secondary).child(
                                if !self.search.read(cx).text().trim().is_empty() {
                                    "Try a different name or address."
                                } else if self.discovering {
                                    "Looking for machines on this network…"
                                } else {
                                    "Add a machine by name or address."
                                },
                            ))
                            .child(
                                bb::button(
                                    "add-empty",
                                    "Add a machine",
                                    bb::Button::Primary,
                                    false,
                                    p,
                                )
                                .focusable()
                                .tab_index(0)
                                .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                            ),
                    )
                    .into_any_element()
            } else if tiles {
                div()
                    .id("tiles")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(p.space_16))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_start()
                            .gap(px(p.space_8))
                            .children(rows.iter().map(|machine| self.tile(machine, p, cx))),
                    )
                    .into_any_element()
            } else {
                div()
                    .id("rows-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_scroll()
                    .px(px(p.space_8))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(self
                                .layout
                                .columns
                                .iter()
                                .enumerate()
                                .filter(|(i, _)| self.layout.hidden & (1 << i) == 0)
                                .map(|(_, width)| width)
                                .sum()))
                            .child(self.list_header(p, cx))
                            .children(rows.iter().map(|machine| self.table_row(machine, p, cx))),
                    )
                    .into_any_element()
            })
    }

    fn details(&self, machine: &Machine, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self
            .selected_session
            .filter(|&i| self.sessions[i].machine.key() == machine.key());
        let state = self.state(machine);
        let route = machine.route();
        let last = self.history.get(machine.key());
        let inspection = self.inspections.get(machine.key());
        let busy = inspection.is_some_and(|status| status.busy == Some(true));
        let waiting = self.waiting_for_free.contains(machine.key());
        let permissions = last.and_then(|last| last.permissions.as_ref());
        div()
            .id("machine-details")
            .w(px(p.space_20 * 15.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(p.border_default)
            .p(px(p.space_16))
            .flex()
            .flex_col()
            .gap(px(p.space_8))
            .child(self.picture(machine, p.space_20 * 7.5, p))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(p.body_size() + p.space_4))
                    .child(machine.name.clone()),
            )
            .child(
                div()
                    .flex()
                    .gap(px(p.space_6))
                    .items_center()
                    .child(state_line(state, p))
                    .when_some(
                        machine
                            .saved
                            .as_ref()
                            .and_then(|saved| saved.picture_saved_ms)
                            .filter(|_| self.layout.save_pictures),
                        |d, saved| {
                            d.child(div().text_color(p.text_muted).child(format!(
                                "· Picture {}",
                                machines::age(saved / 1000).to_lowercase()
                            )))
                        },
                    ),
            )
            .child(match selected {
                Some(index)
                    if !matches!(
                        self.sessions[index].state,
                        State::Finished { failed: false, .. }
                    ) =>
                {
                    self.connection(index, p, cx).into_any_element()
                }
                _ if busy && state != "Connected" => {
                    self.busy_card(waiting, p, cx).into_any_element()
                }
                _ => div()
                    .flex()
                    .items_center()
                    .gap(px(p.space_8))
                    .child(
                        action(
                            cx,
                            "connect-details",
                            "Connect",
                            bb::Button::Primary,
                            p,
                            |this, window, cx| this.submit(false, window, cx),
                        )
                        .flex_1(),
                    )
                    .child(action(
                        cx,
                        "view-details",
                        "View only",
                        bb::Button::Default,
                        p,
                        |this, window, cx| this.submit(true, window, cx),
                    ))
                    .into_any_element(),
            })
            .when_some(
                selected.and_then(|index| match &self.sessions[index].state {
                    State::Finished {
                        message,
                        failed: false,
                        ..
                    } => Some(message.clone()),
                    _ => None,
                }),
                |d, message| d.child(div().text_color(p.text_secondary).child(message)),
            )
            .child(property("System", "–".into(), p))
            .child(property("Address", machine.address.clone(), p))
            .child(property(
                "Route",
                route.map_or("–".into(), |r| {
                    format!("{}, {:.1} ms", r.label(), r.rtt_us as f64 / 1000.)
                }),
                p,
            ))
            .child(property(
                "Displays",
                inspection
                    .and_then(|status| status.displays.as_ref())
                    .filter(|list| !list.displays.is_empty())
                    .map_or_else(
                        || {
                            last.map_or("–".into(), |last| {
                                format!(
                                    "{} × {} · last session {}",
                                    last.width,
                                    last.height,
                                    machines::age(last.started)
                                )
                            })
                        },
                        |list| {
                            list.displays
                                .iter()
                                .map(|display| {
                                    format!(
                                        "{} · {} × {}",
                                        display.name, display.pixel_width, display.pixel_height
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(" / ")
                        },
                    ),
                p,
            ))
            .child(property(
                "Fingerprint",
                machine
                    .saved
                    .as_ref()
                    .map_or("–".into(), |s| fingerprint_text(&s.fingerprint)),
                p,
            ))
            .child(property(
                "Permissions",
                permissions.map_or_else(
                    || "–".into(),
                    |grants| {
                        let labels = grants.labels();
                        let age = last.map_or(String::new(), |last| machines::age(last.started));
                        format!(
                            "{} · last session {age}",
                            if labels.is_empty() { "None" } else { &labels }
                        )
                    },
                ),
                p,
            ))
            .child(
                div()
                    .border_t_1()
                    .border_color(p.border_default)
                    .pt(px(p.space_12))
                    .mt(px(p.space_4))
                    .text_color(p.text_secondary)
                    .child("Last session"),
            )
            .when_some(last, |d, last| {
                d.child(div().child(format!(
                    "{:.0} min · {} · {} fps",
                    last.seconds / 60.,
                    last.codec.to_uppercase(),
                    last.fps
                )))
                .child(div().text_color(p.text_secondary).child(format!(
                    "{}, {} · {} lost · {} stalls",
                    last.path,
                    machines::age(last.started),
                    last.link.frames_lost,
                    last.window.as_ref().map_or(0, |w| w.stalls)
                )))
            })
            .when(last.is_none(), |d| {
                d.child(div().text_color(p.text_muted).child("–"))
            })
            .child(if self.file_sending_unavailable(machine) {
                div()
                    .text_color(p.text_muted)
                    .child(bb::button(
                        "details-send-disabled",
                        "Send files…",
                        bb::Button::Disabled,
                        false,
                        p,
                    ))
                    .child(div().child("File sending was unavailable during the last session."))
                    .into_any_element()
            } else {
                action(
                    cx,
                    "details-send",
                    "Send files…",
                    bb::Button::Ghost,
                    p,
                    |this, window, cx| this.choose_menu("send", window, cx),
                )
                .into_any_element()
            })
            .when(self.shell_hosts.contains(&machine.name), |d| {
                d.child(action(
                    cx,
                    "details-shell",
                    "Open a shell…",
                    bb::Button::Ghost,
                    p,
                    |this, window, cx| this.choose_menu("shell", window, cx),
                ))
            })
            .when(machine.saved.is_some(), |d| {
                d.child(action(
                    cx,
                    "details-settings",
                    "Machine settings…",
                    bb::Button::Ghost,
                    p,
                    |this, window, cx| this.choose_menu("machine-settings", window, cx),
                ))
            })
    }

    fn busy_card(&self, waiting: bool, p: Palette, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(px(p.space_8))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Another viewer is using this machine"),
            )
            .child(if waiting {
                div()
                    .text_color(p.text_secondary)
                    .child("You’ll get a notification when it’s free.")
                    .into_any_element()
            } else {
                action(
                    cx,
                    "wait-for-free",
                    "Tell me when it’s free",
                    bb::Button::Default,
                    p,
                    |this, _, cx| {
                        this.tell_when_free(cx);
                    },
                )
                .into_any_element()
            })
    }

    fn connection(&self, index: usize, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let entry = &self.sessions[index];
        let display = match &entry.state {
            State::Connecting => div()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Connecting to {}", entry.machine.name)),
                )
                .child(
                    div()
                        .text_color(p.text_secondary)
                        .child(if entry.cancelled {
                            "Cancelling…"
                        } else {
                            entry.stage.label()
                        }),
                ),
            State::Waking { elapsed, limit } => div()
                .flex()
                .flex_col()
                .gap(px(p.space_8))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Connecting to {}", entry.machine.name)),
                )
                .child("Wake signal sent")
                .child(
                    div()
                        .text_color(p.text_secondary)
                        .child(if entry.cancelled {
                            "Cancelling…".into()
                        } else {
                            format!("Waiting for an answer · {elapsed} s of {limit} s")
                        }),
                )
                .child(bb::progress(
                    "wake-progress",
                    "Waiting for the machine",
                    *elapsed as f32 / (*limit).max(1) as f32,
                    bb::Progress::Active,
                    bb::ProgressStyle {
                        thin: true,
                        show_text: false,
                    },
                    p,
                )),
            State::ShowPin(pin, fingerprint) => div()
                .flex()
                .flex_col()
                .gap(px(p.space_8))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Pair with {}", entry.machine.name)),
                )
                .child(format!("Type this PIN on {}.", entry.machine.name))
                .child(
                    div()
                        .flex()
                        .gap(px(p.space_8))
                        .children(pin.as_str().chars().map(|digit| {
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(p.h_toolbar))
                                .rounded(px(p.radius_control))
                                .border_1()
                                .border_color(p.border_control)
                                .bg(p.bg_control)
                                .font_family(p.mono)
                                .text_size(px(p.space_20))
                                .child(digit.to_string())
                        })),
                )
                .child(property("Fingerprint", fingerprint.clone(), p)),
            State::NeedPin => div()
                .flex()
                .flex_col()
                .gap(px(p.space_8))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Join with an invitation"),
                )
                .child(format!(
                    "Ask the owner of {} for the PIN.",
                    entry.machine.name
                ))
                .child(self.pin.clone())
                .child(
                    div()
                        .text_color(p.text_secondary)
                        .child("An invitation lets you watch until its time is up."),
                )
                .child(action(
                    cx,
                    "join-pin",
                    "Join",
                    bb::Button::Primary,
                    p,
                    move |this, _, cx| this.submit_pin(index, cx),
                )),
            State::Open | State::Reconnecting => div()
                .child(if matches!(entry.state, State::Open) {
                    "Connected"
                } else {
                    "Reconnecting…"
                })
                .when_some(entry.stats.as_ref(), |d, s| {
                    d.child(
                        div()
                            .text_color(p.text_muted)
                            .child(format!("{:.0} fps · {:.1} ms", s.fps, s.rtt_ms)),
                    )
                }),
            State::Finished { code: 11, .. }
                if self
                    .inspections
                    .get(entry.machine.key())
                    .is_none_or(|status| status.busy != Some(false)) =>
            {
                self.busy_card(self.waiting_for_free.contains(entry.machine.key()), p, cx)
            }
            State::Finished {
                code: 4, message, ..
            } => div()
                .flex()
                .flex_col()
                .gap(px(p.space_8))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("This may not be {}", entry.machine.name)),
                )
                .child(
                    div()
                        .text_color(p.text_secondary)
                        .child("Its key has changed since you paired."),
                )
                .map(|d| match &entry.identity {
                    Some((saved, presented)) => d
                        .child(fingerprint("Saved", saved.as_deref().unwrap_or("–"), p))
                        .child(fingerprint("Presented", presented, p))
                        .child(div().text_color(p.text_secondary).child(
                            "Compare the fingerprint on the other machine before pairing again.",
                        )),
                    None => d.child(message.clone()),
                })
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(p.space_8))
                        .when(entry.machine.saved.is_some(), |d| {
                            d.child(action(
                                cx,
                                "pair-again",
                                "Pair again…",
                                bb::Button::Default,
                                p,
                                move |this, window, cx| {
                                    this.open_dialog(
                                        Dialog::Repair(this.sessions[index].machine.clone()),
                                        "",
                                        window,
                                        cx,
                                    );
                                },
                            ))
                        })
                        .child(action(
                            cx,
                            "leave-identity",
                            "Don’t connect",
                            bb::Button::Primary,
                            p,
                            |this, _, cx| {
                                this.selected_session = None;
                                cx.notify();
                            },
                        )),
                ),
            State::Finished { message, code, .. } => div()
                .flex()
                .flex_col()
                .gap(px(p.space_8))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Couldn’t connect to {}", entry.machine.name)),
                )
                .child(div().text_color(p.text_muted).child(entry.stage.label()))
                .child(div().text_color(p.error_text).child(message.clone()))
                .children(entry.checks.iter().take(3).map(|check| {
                    div()
                        .text_color(p.text_secondary)
                        .child(check.what.clone())
                        .when_some(check.fix.as_ref(), |d, fix| {
                            d.child(div().child(fix.clone()))
                        })
                }))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(p.space_6))
                        .child(action(
                            cx,
                            "copy-diagnostics",
                            "Copy details",
                            bb::Button::Ghost,
                            p,
                            |this, _, cx| {
                                if let Some(i) = this.selected_session
                                    && let State::Finished { code, .. } = this.sessions[i].state
                                {
                                    let e = &this.sessions[i];
                                    let mut report = format!(
                                        "xv connection failed\nStep: {}\nExit code: {code}",
                                        e.stage.label(),
                                    );
                                    for check in &e.checks {
                                        if let Some(summary) = &check.shareable {
                                            report.push_str("\n- ");
                                            report.push_str(summary);
                                        }
                                    }
                                    cx.write_to_clipboard(ClipboardItem::new_string(report));
                                }
                            },
                        ))
                        .when(*code != 4, |d| {
                            d.child(action(
                                cx,
                                "retry-connection",
                                "Try again",
                                bb::Button::Primary,
                                p,
                                move |this, window, cx| {
                                    let e = &this.sessions[index];
                                    this.begin_session(
                                        e.machine.clone(),
                                        SessionOptions {
                                            invited: e.invited,
                                            view_only: e.view_only,
                                            codec: e.codec.clone(),
                                            app: e.app.clone(),
                                        },
                                        window,
                                        cx,
                                    );
                                },
                            ))
                        }),
                ),
        };
        display
            .rounded(px(p.radius_card))
            .border_1()
            .border_color(p.border_default)
            .p(px(p.space_12))
            .when(!entry.state.is_finished(), |d| {
                d.child(
                    div()
                        .flex()
                        .pt(px(p.space_8))
                        .gap(px(p.space_6))
                        .when(entry.state.presenting(), |d| {
                            d.child(action(
                                cx,
                                "show-viewer",
                                "Show viewer",
                                bb::Button::Primary,
                                p,
                                move |this, window, cx| this.raise(index, window, cx),
                            ))
                        })
                        .child(action(
                            cx,
                            "cancel-session",
                            if entry.state.presenting() {
                                "Disconnect"
                            } else {
                                "Cancel"
                            },
                            bb::Button::Default,
                            p,
                            move |this, _, cx| {
                                if this.send(index, session::Command::Disconnect, cx) {
                                    this.sessions[index].cancelled = true;
                                }
                            },
                        )),
                )
            })
    }

    fn status(&self, p: Palette) -> impl IntoElement {
        let paired = self.saved.len();
        let nearby = self.rows.iter().filter(|m| m.nearby).count();
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(p.space_8))
            .h(px(p.h_row))
            .flex_none()
            .px(px(p.space_12))
            .border_t_1()
            .border_color(p.border_default)
            .text_color(p.text_secondary)
            .child(div().child({
                let (running, waiting) = self.transfer_counts();
                if self.page == Page::Transfers || running != 0 || waiting != 0 {
                    format!("{running} running · {waiting} waiting")
                } else {
                    format!(
                        "{paired} {} · {nearby} nearby",
                        if paired == 1 { "machine" } else { "machines" }
                    )
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(p.space_8))
                    .child(icon("share", p.space_12, p))
                    .child(self.sharing.label())
                    .when(
                        self.layout.tiles && matches!(self.page, Page::All | Page::Nearby),
                        |d| d.child(div().w(px(p.space_20 * 5.)).child(self.slider.clone())),
                    ),
            )
    }

    fn dialog(&self, dialog: &Dialog, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let (title, copy, action_label) = match dialog {
            Dialog::Add { invited: false } => (
                "Add a machine".into(),
                "On this network, or any address you can reach.",
                "Connect",
            ),
            Dialog::Add { invited: true } => (
                "Join with an invitation".into(),
                "Enter the machine’s address. xxv will ask for the invitation PIN.",
                "Continue",
            ),
            Dialog::Rename(machine) => (
                format!("Rename {}", machine.name),
                "The new name appears in xv and xxv.",
                "Rename",
            ),
            Dialog::Forget(machine) => (
                format!("Forget {}?", machine.name),
                "The next connection must pair again.",
                "Forget",
            ),
            Dialog::Repair(machine) => (
                format!("Pair again with {}?", machine.name),
                "This removes the saved identity and starts a new pairing request.",
                "Forget and pair",
            ),
            Dialog::EditAddress(machine) => (
                format!("Edit address for {}", machine.name),
                "Update the address used to reach this machine.",
                "Save",
            ),
            Dialog::Approve(pending) => (
                format!("Allow {} to pair?", pending.client_name),
                "Type the four-digit PIN shown on the other computer.",
                "Allow",
            ),
            Dialog::Invite { .. } => (
                "Invite a guest".into(),
                "A guest can watch until the invitation expires.",
                "Create invitation",
            ),
            Dialog::Revoke(device) => (
                format!("Remove {}?", device.name),
                "Removing this device ends its session. It must pair again to connect.",
                "Remove",
            ),
        };
        let is_add = matches!(dialog, Dialog::Add { .. });
        div()
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.modal_focus)
            .tab_group()
            .bg(p.bg_canvas.opacity(0.68))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id("machine-dialog")
                    .role(Role::Dialog)
                    .aria_label(title.clone())
                    .aria_description(copy)
                    .w(px(p.space_20 * 26.))
                    .max_w_full()
                    .max_h_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(p.space_12))
                    .p(px(p.space_20))
                    .bg(p.bg_panel)
                    .border_1()
                    .border_color(p.border_default)
                    .rounded(px(p.radius_panel))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(p.body_size() + p.space_4))
                                    .child(title),
                            )
                            .child(
                                icon_button("close-dialog", "Close dialog", "close", false, p)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_dialog(window, cx)
                                    })),
                            ),
                    )
                    .child(div().text_color(p.text_secondary).child(copy))
                    .when_some(
                        match dialog {
                            Dialog::Invite { minutes } => Some(*minutes),
                            _ => None,
                        },
                        |d, minutes| {
                            d.child(
                                div().flex().gap(px(p.space_8)).children(
                                    [(15, "15 minutes"), (60, "1 hour"), (240, "4 hours")]
                                        .into_iter()
                                        .map(|(duration, label)| {
                                            action(
                                                cx,
                                                label,
                                                label,
                                                if minutes == duration {
                                                    bb::Button::Primary
                                                } else {
                                                    bb::Button::Default
                                                },
                                                p,
                                                move |this, _, cx| {
                                                    if !this.working
                                                        && let Some(Dialog::Invite { minutes }) =
                                                            &mut this.dialog
                                                    {
                                                        *minutes = duration;
                                                        cx.notify();
                                                    }
                                                },
                                            )
                                        }),
                                ),
                            )
                        },
                    )
                    .when_some(
                        match dialog {
                            Dialog::Approve(pending) => Some(pending),
                            _ => None,
                        },
                        |d, pending| {
                            d.child(fingerprint("Fingerprint", &pending.fingerprint, p))
                                .child(self.pin.clone())
                        },
                    )
                    .when(
                        !matches!(
                            dialog,
                            Dialog::Forget(_)
                                | Dialog::Repair(_)
                                | Dialog::Revoke(_)
                                | Dialog::Approve(_)
                                | Dialog::Invite { .. }
                        ),
                        |d| {
                            d.child(div().font_weight(FontWeight::SEMIBOLD).child(match dialog {
                                Dialog::Rename(_) => "Name",
                                _ => "Address",
                            }))
                            .child(self.input.clone())
                        },
                    )
                    .when(is_add, |d| {
                        d.child(div().text_color(p.text_secondary).child(
                            "A name, host:port, or user@host to start sharing there over SSH.",
                        ))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("On this network"),
                        )
                        .child(
                            div()
                                .id("add-nearby")
                                .max_h(px(p.h_row * 4.))
                                .overflow_y_scroll()
                                .rounded(px(p.radius_control))
                                .border_1()
                                .border_color(p.border_default)
                                .when(self.nearby.is_empty(), |d| {
                                    d.child(div().p(px(p.space_8)).text_color(p.text_muted).child(
                                        if self.discovering {
                                            "Looking nearby…"
                                        } else {
                                            "No machines found"
                                        },
                                    ))
                                })
                                .children(self.nearby.iter().map(|n| {
                                    pick_address(
                                        n.name.clone(),
                                        n.address.clone(),
                                        n.paired.then_some("Already added"),
                                        p,
                                        cx,
                                    )
                                })),
                        )
                        .when(
                            !self.layout.recent.is_empty() || !self.saved.is_empty(),
                            |d| {
                                d.child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Recent addresses"),
                                )
                                .child(
                                    div()
                                        .id("recent-addresses")
                                        .max_h(px(p.h_row * 3.))
                                        .overflow_y_scroll()
                                        .rounded(px(p.radius_control))
                                        .border_1()
                                        .border_color(p.border_default)
                                        .children(
                                            self.layout
                                                .recent
                                                .iter()
                                                .cloned()
                                                .chain(
                                                    self.saved
                                                        .iter()
                                                        .map(|s| s.address.clone())
                                                        .filter(|a| {
                                                            !self.layout.recent.contains(a)
                                                        }),
                                                )
                                                .take(8)
                                                .map(|addr| {
                                                    pick_address(addr.clone(), addr, None, p, cx)
                                                }),
                                        ),
                                )
                            },
                        )
                    })
                    .when_some(self.notice.as_ref(), |d, notice| {
                        d.child(div().text_color(p.error_text).child(notice.clone()))
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(p.space_8))
                            .border_t_1()
                            .border_color(p.border_default)
                            .pt(px(p.space_12))
                            .when(is_add, |d| {
                                d.child(action(
                                    cx,
                                    "toggle-invitation",
                                    if matches!(dialog, Dialog::Add { invited: true }) {
                                        "Pair instead"
                                    } else {
                                        "I have an invitation…"
                                    },
                                    bb::Button::Ghost,
                                    p,
                                    |this, _, cx| {
                                        if let Some(Dialog::Add { invited }) = &mut this.dialog {
                                            *invited = !*invited;
                                            cx.notify();
                                        }
                                    },
                                ))
                            })
                            .child(div().flex_1())
                            .child(action(
                                cx,
                                "cancel-dialog",
                                "Cancel",
                                bb::Button::Default,
                                p,
                                |this, window, cx| this.close_dialog(window, cx),
                            ))
                            .child(action(
                                cx,
                                "confirm-dialog",
                                if self.working {
                                    "Working…"
                                } else {
                                    action_label
                                },
                                if matches!(
                                    dialog,
                                    Dialog::Forget(_) | Dialog::Repair(_) | Dialog::Revoke(_)
                                ) {
                                    bb::Button::Danger
                                } else {
                                    bb::Button::Primary
                                },
                                p,
                                |this, window, cx| this.submit(false, window, cx),
                            )),
                    ),
            )
            .into_any_element()
    }

    fn resize_pane(&mut self, target: Resize, width: f32) {
        match target {
            Resize::Sidebar => self.layout.sidebar = width.clamp(145., 380.),
            Resize::Column(index) => self.layout.columns[index] = width.clamp(56., 530.),
        }
    }

    fn resize_events(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let resize = cx.weak_entity();
        div().absolute().size_full().child(
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let motion = resize.clone();
                    let release = resize.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture {
                            let _ = motion.update(cx, |this, cx| {
                                if let Some(drag) = this.resize_drag {
                                    let next = drag.width
                                        + blackbird::scale::units(event.position.x - drag.start);
                                    this.resize_pane(drag.target, next);
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            });
                        }
                    });
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                            let _ = release.update(cx, |this, cx| {
                                if this.resize_drag.take().is_some() {
                                    this.queue_save(cx);
                                    cx.stop_propagation();
                                }
                            });
                        }
                    });
                },
            )
            .size_full(),
        )
    }
}

impl gpui::Render for Launcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::palette(cx);
        let list = matches!(self.page, Page::All | Page::Nearby);
        let current = self
            .selected_session
            .map(|i| &self.sessions[i].machine)
            .or_else(|| self.machine());
        let fit_details = window.viewport_size().width > px(p.space_20 * 40.);
        let show_details = self.show_details && (fit_details || self.selected_session.is_some());
        div()
            .id("machines")
            .role(Role::Group)
            .a11y_synthetic_children({
                let announcement = self.session_announcement.clone();
                move |tree| {
                    let id = tree.synthetic_node_id("session-status");
                    let mut status = gpui::accesskit::Node::new(Role::Status);
                    status.set_live(gpui::accesskit::Live::Polite);
                    if let Some(announcement) = announcement {
                        status.set_value(announcement);
                    }
                    tree.push_child(id, status);
                }
            })
            .size_full()
            .relative()
            .flex()
            .bg(p.bg_app)
            .track_focus(&self.focus)
            .key_context("XxvSession")
            .child(self.resize_events(cx))
            .on_action(cx.listener(|this, _: &Submit, window, cx| {
                if this.page == Page::Games && this.dialog.is_none() {
                    this.start_game(window, cx);
                    return;
                }
                if !matches!(
                    this.dialog,
                    Some(Dialog::Forget(_) | Dialog::Repair(_) | Dialog::Revoke(_))
                ) {
                    this.submit(false, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ViewOnly, window, cx| {
                if this.dialog.is_none() {
                    this.submit(true, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                let search = if this.page == Page::Games {
                    &this.game_search
                } else {
                    &this.search
                };
                if this.dialog.is_none()
                    && let Some(focus) = search.read(cx).focus_handle_for_demo()
                {
                    window.focus(&focus, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &AddMachine, window, cx| {
                if this.dialog.is_none() {
                    this.add(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                if let Some((menu, _)) = &this.menu
                    && menu.read(cx).is_open()
                {
                    menu.update(cx, |menu, cx| menu.set_open(false, cx));
                    window.focus(&this.rows_focus, cx);
                } else {
                    this.close_dialog(window, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &Wake, window, cx| this.choose_menu("wake", window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &CopyAddress, window, cx| {
                    this.choose_menu("copy", window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &Rename, window, cx| this.choose_menu("rename", window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &Forget, window, cx| this.choose_menu("forget", window, cx)),
            )
            .on_action(cx.listener(|this, _: &Properties, window, cx| {
                this.choose_menu("properties", window, cx)
            }))
            .on_action(cx.listener(|this, _: &MachineMenu, window, cx| {
                if matches!(this.page, Page::All | Page::Nearby)
                    && let Some(machine) = this.machine()
                {
                    let p = theme::palette(cx);
                    let anchor = gpui::point(window.viewport_size().width / 2., px(p.h_toolbar));
                    this.show_menu(this.machine_menu(machine), anchor, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &MachineSettings, window, cx| {
                this.choose_menu("machine-settings", window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &SendFiles, window, cx| this.choose_menu("send", window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &OpenShell, window, cx| {
                    this.choose_menu("shell", window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &PreviousMachine, window, cx| {
                if this.page == Page::Games {
                    this.step_game(-this.game_columns(window, cx), cx);
                } else {
                    this.step_selection(-1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NextMachine, window, cx| {
                if this.page == Page::Games {
                    this.step_game(this.game_columns(window, cx), cx);
                } else {
                    this.step_selection(1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &GameLeft, _, cx| {
                if this.page == Page::Games {
                    this.step_game(-1, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &GameRight, _, cx| {
                if this.page == Page::Games {
                    this.step_game(1, cx);
                }
            }))
            .when(self.sidebar_visible, |d| d.child(self.sidebar(p, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .bg(p.bg_panel)
                    .when(p.dark, |d| {
                        d.m(px(p.space_8))
                            .h_auto()
                            .border_1()
                            .border_color(p.border_default)
                            .rounded(px(p.radius_panel))
                    })
                    .child(self.header(p, window, cx))
                    .when_some(
                        self.source_error
                            .as_ref()
                            .or(self.notice.as_ref())
                            .filter(|_| self.dialog.is_none()),
                        |d, error| {
                            d.child(
                                div()
                                    .border_b_1()
                                    .border_color(p.border_default)
                                    .px(px(p.space_12))
                                    .py(px(p.space_4))
                                    .text_color(p.text_secondary)
                                    .child(error.clone()),
                            )
                        },
                    )
                    .child(if list {
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .when(fit_details || !show_details || current.is_none(), |d| {
                                d.child(self.listing(p, cx))
                            })
                            .when_some(current.filter(|_| show_details), |d, machine| {
                                d.child(self.details(machine, p, cx))
                            })
                            .into_any_element()
                    } else if self.page == Page::Games {
                        self.games_page(p, cx).into_any_element()
                    } else if self.page == Page::Sharing {
                        self.sharing_page(p, cx).into_any_element()
                    } else {
                        self.transfers_page(p, cx).into_any_element()
                    })
                    .when(self.page != Page::Games, |d| d.child(self.status(p))),
            )
            .when_some(self.menu.as_ref(), |d, (menu, _)| d.child(menu.clone()))
            .when_some(self.dialog.as_ref(), |d, dialog| {
                d.child(self.dialog(dialog, p, cx))
            })
    }
}

fn action(
    cx: &mut Context<Launcher>,
    id: &'static str,
    label: &'static str,
    variant: bb::Button,
    p: Palette,
    run: impl Fn(&mut Launcher, &mut Window, &mut Context<Launcher>) + 'static,
) -> Stateful<Div> {
    bb::button(id, label, variant, false, p)
        .focusable()
        .tab_index(0)
        .on_click(cx.listener(move |this, _: &gpui::ClickEvent, window, cx| run(this, window, cx)))
}

fn section(name: &'static str, p: Palette) -> impl IntoElement {
    div()
        .px(px(p.space_8))
        .pt(px(p.space_8))
        .text_color(p.text_muted)
        .child(name)
}

fn sidebar_row(
    id: impl Into<gpui::ElementId>,
    label: &str,
    glyph: &'static str,
    count: Option<String>,
    selected: bool,
    p: Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.to_owned())
        .aria_selected(selected)
        .focus_visible(move |d| d.bg(p.bg_control_active))
        .focusable()
        .tab_index(0)
        .h(px(p.h_row))
        .flex()
        .flex_none()
        .items_center()
        .px(px(p.space_8))
        .gap(px(p.space_8))
        .rounded(px(p.radius_control))
        .when(selected, |d| d.bg(p.bg_control_selected))
        .hover(move |d| d.bg(p.bg_control_active))
        .child(icon(glyph, p.space_16, p))
        .child(div().flex_1().min_w_0().truncate().child(label.to_owned()))
        .when_some(count, |d, count| {
            d.child(div().text_color(p.text_muted).child(count))
        })
}

fn icon(name: &'static str, size: f32, p: Palette) -> impl IntoElement {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(size))
        .flex_none()
        .text_color(p.text_secondary)
}

fn icon_button(
    id: &'static str,
    label: &'static str,
    name: &'static str,
    selected: bool,
    p: Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .aria_selected(selected)
        .focus_visible(move |d| d.bg(p.bg_control_active))
        .focusable()
        .tab_index(0)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(p.h_control))
        .rounded(px(p.radius_control))
        .when(selected, |d| d.bg(p.bg_control_selected))
        .hover(move |d| d.bg(p.bg_control_active))
        .child(icon(name, p.space_16, p))
}

fn dot(state: &str, p: Palette) -> impl IntoElement {
    let colour = match state {
        "Connected" | "Online" => p.rate_up,
        "Not paired" | "Reconnecting" => p.status_warn,
        _ => p.text_muted,
    };
    div()
        .size(px(p.space_8))
        .flex_none()
        .rounded(px(p.radius_full))
        .bg(colour)
}

fn state_line(state: &'static str, p: Palette) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(px(p.space_6))
        .text_color(p.text_secondary)
        .when(state != "–", |d| d.child(dot(state, p)))
        .child(state)
}

fn placeholder(height: f32, p: Palette) -> impl IntoElement {
    div()
        .w_full()
        .h(px(height))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(p.radius_control))
        .bg(p.bg_control)
        .child(icon("monitor", p.space_20 * 1.8, p))
}

fn fingerprint(label: &'static str, value: &str, p: Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(p.space_4))
        .child(div().text_color(p.text_muted).child(label))
        .child(div().font_family(p.mono).child(fingerprint_text(value)))
}

fn fingerprint_text(value: &str) -> String {
    let parts: Vec<_> = value
        .as_bytes()
        .chunks(4)
        .map(String::from_utf8_lossy)
        .collect();
    parts.join(" ")
}

fn property(label: &str, value: String, p: Palette) -> Div {
    div()
        .flex()
        .gap(px(p.space_8))
        .child(
            div()
                .w(px(p.space_20 * 5.))
                .flex_none()
                .text_color(p.text_muted)
                .child(label.to_owned()),
        )
        .child(div().flex_1().min_w_0().whitespace_normal().child(value))
}

fn resize_handle(
    id: impl Into<gpui::ElementId>,
    target: Resize,
    width: f32,
    p: Palette,
    cx: &mut Context<Launcher>,
) -> impl IntoElement {
    let label = match target {
        Resize::Sidebar => "Sidebar width".to_owned(),
        Resize::Column(index) => format!("{} column width", COLUMNS[index]),
    };
    div()
        .id(id)
        .role(Role::Splitter)
        .aria_label(label)
        .aria_numeric_value(f64::from(width))
        .aria_orientation(gpui::Orientation::Vertical)
        .focusable()
        .tab_index(0)
        .focus_visible(move |d| d.bg(p.focus))
        .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
            let delta = match event.keystroke.key.as_str() {
                "left" => -p.space_8,
                "right" => p.space_8,
                _ => return,
            };
            this.resize_pane(target, width + delta);
            this.queue_save(cx);
            cx.stop_propagation();
            cx.notify();
        }))
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(px(p.space_6))
        .cursor_col_resize()
        .hover(move |d| d.bg(p.border_strong))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                this.resize_drag = Some(Drag {
                    target,
                    start: event.position.x,
                    width,
                });
                cx.stop_propagation();
            }),
        )
}

fn pick_address(
    name: String,
    address: String,
    note: Option<&'static str>,
    p: Palette,
    cx: &mut Context<Launcher>,
) -> Stateful<Div> {
    div()
        .id(gpui::SharedString::from(address.clone()))
        .role(Role::Button)
        .aria_label(name.clone())
        .focusable()
        .tab_index(0)
        .flex()
        .items_center()
        .h(px(p.h_row))
        .gap(px(p.space_8))
        .px(px(p.space_8))
        .hover(move |d| d.bg(p.bg_control_active))
        .child(icon("monitor", p.space_14, p))
        .child(div().truncate().child(name.clone()))
        .when(name != address, |d| {
            d.child(
                div()
                    .truncate()
                    .text_color(p.text_muted)
                    .child(address.clone()),
            )
        })
        .when_some(note, |d, note| {
            d.child(div().ml_auto().text_color(p.text_secondary).child(note))
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            this.input
                .update(cx, |field, cx| field.set_value(address.clone(), cx));
            if let Some(focus) = this.input.read(cx).focus_handle_for_demo() {
                window.focus(&focus, cx);
            }
            cx.notify();
        }))
}
