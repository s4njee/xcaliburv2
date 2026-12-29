use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use blackbird::{Palette, bb, scale::px, theme};
use gpui::{
    Context, Entity, Focusable, FontWeight, Render, Role, SharedString, Subscription, Task, Window,
    div, prelude::*,
};
use mkit::{
    segmented_control::{self, Item, SegmentedControl},
    select::{OptionItem, Select, ValueChanged},
    switch::{ChangeRequested, Switch},
    text_field::TextField,
};
use xxv_core::settings::{self, Field, SHORTCUTS, Snapshot, Value};

#[derive(Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Page {
    Appearance,
    #[default]
    Sessions,
    Keyboard,
    Controller,
    Sharing,
    Advanced,
}

impl Page {
    pub const ALL: [Self; 6] = [
        Self::Appearance,
        Self::Sessions,
        Self::Keyboard,
        Self::Controller,
        Self::Sharing,
        Self::Advanced,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Sessions => "Sessions",
            Self::Keyboard => "Keyboard",
            Self::Controller => "Controller",
            Self::Sharing => "Sharing",
            Self::Advanced => "Advanced",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Appearance => "palette",
            Self::Sessions => "monitor",
            Self::Keyboard => "keyboard",
            Self::Controller => "gamepad",
            Self::Sharing => "share",
            Self::Advanced => "sliders",
        }
    }

    fn options(self) -> &'static [Setting] {
        use Kind::{Choice, Mode, Number, Text, Toggle, Toml};
        match self {
            Self::Appearance => &[],
            Self::Sessions => &[
                Setting(
                    "mode",
                    "Start in",
                    "Work keeps text sharp. Play keeps delay low.",
                    Mode,
                ),
                Setting(
                    "scaling",
                    "Picture size",
                    "How the picture fits the window.",
                    Choice(&[
                        ("fit", "Fit the window"),
                        ("fill", "Fill the window"),
                        ("actual", "Actual size"),
                    ]),
                ),
                Setting(
                    "codec",
                    "Video",
                    "Automatic chooses a codec supported by both machines.",
                    Choice(&[
                        ("auto", "Automatic"),
                        ("h264", "H.264"),
                        ("hevc", "HEVC"),
                        ("av1", "AV1"),
                    ]),
                ),
                Setting(
                    "fps",
                    "Frame rate",
                    "Reset to use the active Work or Play profile.",
                    Number,
                ),
                Setting(
                    "audio_device",
                    "Sound",
                    "Use part of the name of a local sound output.",
                    Text,
                ),
                Setting(
                    "clipboard",
                    "Clipboard",
                    "Share the clipboard while the window has focus.",
                    Toggle,
                ),
                Setting(
                    "instant_replay",
                    "Instant replay",
                    "Keep the last 30 seconds in memory.",
                    Toggle,
                ),
            ],
            Self::Keyboard => &[Setting(
                "keymap",
                "Key mapping",
                "Use \"mac-to-linux\" or a TOML table of physical key names.",
                Toml,
            )],
            Self::Controller => &[
                Setting("gamepads", "Forward controllers", "", Toggle),
                Setting(
                    "menu_buttons",
                    "Menu buttons",
                    "Enter two button names, such as [\"guide\", \"start\"].",
                    Toml,
                ),
                Setting("menu_hold_ms", "Hold time (ms)", "", Number),
            ],
            Self::Sharing => &[
                Setting(
                    "clipboard_background",
                    "Clipboard without focus",
                    "Allow the clipboard to sync while another local window has focus.",
                    Toggle,
                ),
                Setting(
                    "server.view_only",
                    "Start sharing in view-only mode",
                    "",
                    Toggle,
                ),
                Setting("server.audio", "Share this computer’s sound", "", Toggle),
                Setting("server.clipboard", "Allow clipboard sharing", "", Toggle),
                Setting(
                    "server.lock_on_leave",
                    "Lock this computer on disconnect",
                    "Automatic locks after connections from outside the local network.",
                    Toggle,
                ),
                Setting("server.files_folder", "Shared files folder", "", Text),
            ],
            Self::Advanced => &[
                Setting("audio", "Play session sound", "", Toggle),
                Setting("mic", "Forward microphone", "", Toggle),
                Setting("fullscreen", "Start in fullscreen", "", Toggle),
                Setting("view_only", "Start viewing without control", "", Toggle),
                Setting("immediate", "Prefer immediate presentation", "", Toggle),
                Setting(
                    "display",
                    "Remote display",
                    "Use a display name, number, or all.",
                    Text,
                ),
                Setting("launch_app", "App to launch", "", Text),
                Setting("bitrate", "Video bitrate", "For example, 20M.", Text),
                Setting("bit_depth", "Video bit depth", "", Number),
                Setting("audio_buffer_ms", "Minimum audio buffer (ms)", "", Number),
                Setting("replay_folder", "Replay folder", "", Text),
                Setting("server.name", "Name shown when sharing", "", Text),
                Setting("server.port", "Sharing port", "", Number),
            ],
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Choice(&'static [(&'static str, &'static str)]),
    Mode,
    Toggle,
    Number,
    Text,
    Toml,
    Letter,
}

#[derive(Clone, Copy)]
struct Setting(&'static str, &'static str, &'static str, Kind);

#[derive(Clone)]
struct Row {
    key: SharedString,
    label: &'static str,
    help: &'static str,
    kind: Kind,
}

pub struct Settings {
    pub page: Page,
    host: Option<String>,
    hosts: Vec<String>,
    pub scope: Entity<Select>,
    scope_subscription: Subscription,
    field: Entity<TextField>,
    choices: BTreeMap<&'static str, (Entity<Select>, Subscription)>,
    mode: Entity<SegmentedControl>,
    _mode_subscription: Subscription,
    switches: BTreeMap<&'static str, (Entity<Switch>, Subscription)>,

    editing: Option<Row>,
    snapshot: Option<Snapshot>,
    error: Option<String>,
    write_error: Option<String>,
    busy: bool,
    refresh: u64,
    _watch: Task<()>,
}

impl Settings {
    pub fn new(
        page: Page,
        host: Option<String>,
        hosts: Vec<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (scope, scope_subscription) = Self::scope_select(&hosts, host.as_deref(), cx);
        let field = cx.new(|cx| TextField::new(cx).with_label("Setting value"));
        let mut choices = BTreeMap::new();
        for &Setting(key, label, _, kind) in Page::Sessions.options() {
            let Kind::Choice(items) = kind else { continue };
            let control = cx.new(|_| {
                Select::controlled(
                    label,
                    items
                        .iter()
                        .map(|(value, label)| OptionItem::new(*value, *label))
                        .collect(),
                    None,
                )
            });
            let subscription = cx.subscribe(&control, move |this, _, event: &ValueChanged, cx| {
                if let Some(value) = &event.0 {
                    this.change(
                        key.into(),
                        Some(Value::String(value.clone()).to_string()),
                        cx,
                    );
                }
            });
            choices.insert(key, (control, subscription));
        }
        let mode = cx.new(|_| {
            SegmentedControl::controlled(
                "Start in",
                vec![Item::new("work", "Work"), Item::new("play", "Play")],
                None,
            )
        });
        let mode_subscription = cx.subscribe(
            &mode,
            |this, _, event: &segmented_control::ValueChanged, cx| {
                if let Some(value) = &event.0 {
                    this.change(
                        "mode".into(),
                        Some(Value::String(value.clone()).to_string()),
                        cx,
                    );
                }
            },
        );
        let switches = [
            ("clipboard", "Share the clipboard"),
            ("instant_replay", "Instant replay"),
        ]
        .into_iter()
        .map(|(key, label)| {
            let control = cx.new(|_| Switch::controlled(label, false));
            let subscription =
                cx.subscribe(&control, move |this, _, event: &ChangeRequested, cx| {
                    this.change(key.into(), Some(event.0.to_string()), cx);
                });
            (key, (control, subscription))
        })
        .collect();
        let watch = cx.spawn(async move |owner, cx| {
            let mut fingerprint = None;
            let mut path = None;
            loop {
                let Ok((host, refresh)) =
                    owner.read_with(cx, |this, _| (this.host.clone(), this.refresh))
                else {
                    break;
                };
                let (next_path, next_fingerprint, result) = cx
                    .background_executor()
                    .spawn(async move {
                        let path = path.or_else(|| settings::path().ok());
                        let file = path
                            .as_ref()
                            .map(|path: &PathBuf| std::fs::read(path).map_err(|err| err.kind()));
                        let next = (host.clone(), refresh, file);
                        let result = (fingerprint.as_ref() != Some(&next))
                            .then(|| settings::show(host.as_deref()));
                        (path, Some(next), result)
                    })
                    .await;
                path = next_path;
                fingerprint = next_fingerprint;
                if let Some(result) = result {
                    let updated = owner.update(cx, |this, cx| {
                        if this.refresh == refresh {
                            match result {
                                Ok(snapshot) => {
                                    for (&key, (control, _)) in &this.choices {
                                        let value = snapshot
                                            .get(key)
                                            .and_then(|field| field.value.as_str())
                                            .or((key == "scaling").then_some("fit"));
                                        control.update(cx, |select, cx| {
                                            select.set_value(value.map(str::to_owned), cx)
                                        });
                                    }
                                    let mode =
                                        snapshot.get("mode").and_then(|field| field.value.as_str());
                                    this.mode.update(cx, |control, cx| {
                                        control.set_value(mode.map(str::to_owned), cx)
                                    });
                                    for (&key, (control, _)) in &this.switches {
                                        let checked = snapshot
                                            .get(key)
                                            .and_then(|field| field.value.as_bool())
                                            .unwrap_or(false);
                                        control.update(cx, |control, cx| {
                                            control.set_checked(checked);
                                            cx.notify();
                                        });
                                    }
                                    this.snapshot = Some(snapshot);
                                    this.error = None;
                                }
                                Err(err) => {
                                    this.snapshot = None;
                                    this.error = Some(err.to_string());
                                }
                            }
                            cx.notify();
                        }
                    });
                    if updated.is_err() {
                        break;
                    }
                }
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
            }
        });
        Self {
            page,
            host,
            hosts,
            scope,
            scope_subscription,
            field,
            choices,
            mode,
            _mode_subscription: mode_subscription,
            switches,
            editing: None,
            snapshot: None,
            error: None,
            write_error: None,
            busy: false,
            refresh: 0,
            _watch: watch,
        }
    }

    fn scope_select(
        hosts: &[String],
        selected: Option<&str>,
        cx: &mut Context<Self>,
    ) -> (Entity<Select>, Subscription) {
        let scope = cx.new(|_| {
            let mut choices = vec![OptionItem::new("", "All machines")];
            choices.extend(hosts.iter().map(|host| OptionItem::new(host, host)));
            Select::new("For", choices, Some(selected.unwrap_or_default().into()))
        });
        let subscription = cx.subscribe(&scope, |this, _, event: &ValueChanged, cx| {
            this.host = event.0.clone().filter(|name| !name.is_empty());
            this.snapshot = None;
            this.editing = None;
            this.error = None;
            this.write_error = None;
            this.refresh += 1;
            cx.notify();
        });
        (scope, subscription)
    }

    pub fn update_hosts(&mut self, mut hosts: Vec<String>, cx: &mut Context<Self>) {
        if let Some(host) = &self.host
            && !hosts.contains(host)
        {
            hosts.push(host.clone());
        }
        if self.hosts != hosts {
            (self.scope, self.scope_subscription) =
                Self::scope_select(&hosts, self.host.as_deref(), cx);
            self.hosts = hosts;
            cx.notify();
        }
    }

    pub fn select(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page != page {
            self.page = page;
            self.editing = None;
            self.write_error = None;
            cx.notify();
        }
    }

    fn change(&mut self, key: SharedString, value: Option<String>, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.write_error = None;
        let host = self.host.clone();
        let task = cx.background_executor().spawn(async move {
            settings::change(host.as_deref(), key.as_ref(), value.as_deref())
        });
        cx.spawn(async move |owner, cx| {
            let result = task.await;
            let _ = owner.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        this.editing = None;
                        this.refresh += 1;
                    }
                    Err(error) => this.write_error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn begin(&mut self, row: Row, value: String, window: &mut Window, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| {
            field.set_value(value, cx);
            window.focus(&field.focus_handle(cx), cx);
        });
        self.editing = Some(row);
        self.write_error = None;
        cx.notify();
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        if let Some(row) = &self.editing {
            let value = self.field.read(cx).text();
            let value = match row.kind {
                Kind::Text => Value::String(value.into()).to_string(),
                Kind::Letter => Value::String(value.trim().into()).to_string(),
                Kind::Number | Kind::Toml => value.to_owned(),
                _ => return,
            };
            self.change(row.key.clone(), Some(value), cx);
        }
    }

    fn row(&self, row: Row, field: &Field, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let editing = self
            .editing
            .as_ref()
            .is_some_and(|edit| edit.key == row.key);
        let input = self.field.clone();
        let key = row.key.clone();
        let enabled = field.editable && !self.busy;
        let raw = editable_text(row.kind, &field.value);
        let label = display(&row, &field.value);
        let control = match row.kind {
            Kind::Choice(_) if enabled => self.choices[key.as_ref()].0.clone().into_any_element(),
            Kind::Mode if enabled => self.mode.clone().into_any_element(),
            Kind::Toggle if enabled && self.switches.contains_key(key.as_ref()) => {
                self.switches[key.as_ref()].0.clone().into_any_element()
            }

            Kind::Toggle if enabled => {
                let target = key.clone();
                let next = !field.value.as_bool().unwrap_or(false);
                button("toggle", label.clone(), false, p)
                    .aria_label(format!("{}: {label}", row.label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.change(target.clone(), Some(next.to_string()), cx);
                    }))
                    .into_any_element()
            }
            _ if editing => div()
                .flex()
                .items_center()
                .gap(px(p.space_8))
                .child(input)
                .child(
                    button("apply", "Apply", self.busy, p)
                        .on_click(cx.listener(|this, _, _, cx| this.finish(cx))),
                )
                .child(
                    button("cancel", "Cancel", self.busy, p).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.editing = None;
                            this.write_error = None;
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
            _ if enabled => {
                let row = row.clone();
                button("edit", label.clone(), false, p)
                    .aria_label(format!("{}: {label}", row.label))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.begin(row.clone(), raw.clone(), window, cx)
                    }))
                    .into_any_element()
            }
            _ => div().child(label).into_any_element(),
        };
        let details = if self.host.is_some() && field.editable {
            if field.overridden {
                "Machine override".into()
            } else {
                format!("Inherited from {}", field.source)
            }
        } else {
            String::new()
        };
        div()
            .id(row.key.clone())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(p.space_8))
            .flex_none()
            .pb(px(p.space_8))
            .border_b_1()
            .border_color(p.border_default)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(row.label))
                    .when(!row.help.is_empty(), |d| {
                        d.child(div().text_color(p.text_secondary).child(row.help))
                    })
                    .when(!details.is_empty(), |d| {
                        d.child(div().text_color(p.text_muted).child(details))
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(p.space_8))
                    .max_w(px(p.space_20 * 13.))
                    .child(control)
                    .when(field.overridden && field.editable, |d| {
                        d.child(
                            button("reset", "Reset", self.busy, p)
                                .aria_label(format!("Reset {}", row.label))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.change(key.clone(), None, cx)
                                })),
                        )
                    }),
            )
    }
}

impl Render for Settings {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::palette(cx);
        let rows = self
            .page
            .options()
            .iter()
            .map(|&Setting(key, label, help, kind)| Row {
                key: key.into(),
                label,
                help,
                kind,
            })
            .chain(
                SHORTCUTS
                    .iter()
                    .filter(|_| self.page == Page::Keyboard)
                    .map(|(_, key, label, _)| Row {
                        key: format!("shortcut.{key}").into(),
                        label,
                        help: "",
                        kind: Kind::Letter,
                    }),
            )
            .collect::<Vec<_>>();
        let controls: Vec<_> = rows
            .into_iter()
            .filter_map(|row| {
                let field = self.snapshot.as_ref()?.get(row.key.as_ref())?;
                Some(self.row(row, field, p, cx).into_any_element())
            })
            .collect();
        div().flex().flex_col().min_h_0().size_full().gap(px(p.space_12))
            .when(self.host.is_some() && matches!(self.page, Page::Keyboard | Page::Sharing | Page::Advanced), |d| {
                d.child(div().text_color(p.text_muted).child("Local settings can be changed under All machines."))
            })
            .when(self.page == Page::Sharing && self.host.is_none(), |d| d.child(div().text_color(p.text_secondary)
                .child("Changes to this computer’s sharing settings apply the next time sharing starts.")))
            .when(self.page == Page::Keyboard, |d| d.child(div().text_color(p.text_secondary)
                .child("Session shortcuts use Ctrl+Alt+Shift and a letter. Changes apply to new sessions.")))
            .when_some(self.write_error.clone().or_else(|| self.error.clone()), |d, error| {
                d.child(div().id("settings-error").role(Role::Alert).text_color(p.error_text).child(error))
            })
            .when(self.snapshot.is_none() && self.error.is_none(), |d| d.child("Loading settings…"))
            .child(div().id("settings-fields").flex_1().min_h_0().overflow_y_scroll().flex().flex_col()
                .gap(px(p.space_8)).children(controls))
    }
}

fn editable_text(kind: Kind, value: &Value) -> String {
    match (kind, value) {
        (_, Value::Null) | (Kind::Number, Value::String(_)) => String::new(),
        (Kind::Toml, Value::Object(table)) => format!(
            "{{ {} }}",
            table
                .iter()
                .map(|(key, value)| format!("{} = {value}", Value::String(key.clone())))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        (Kind::Toml, value) => value.to_string(),
        (_, Value::String(text)) if text == "system default" || text == "server default" => {
            String::new()
        }
        (_, Value::String(text)) => text.clone(),
        (_, value) => value.to_string(),
    }
}

fn display(row: &Row, value: &Value) -> SharedString {
    match (row.kind, value) {
        (_, Value::Null) => "Automatic".into(),
        (Kind::Toggle, Value::Bool(true)) => "On".into(),
        (Kind::Toggle, Value::Bool(false)) => "Off".into(),
        (Kind::Letter, Value::String(letter)) => format!("Ctrl+Alt+Shift+{letter}").into(),
        (Kind::Number, Value::Number(number)) if row.key.as_ref() == "fps" => {
            format!("{number} fps").into()
        }
        (_, Value::String(text)) if text == "system default" => "System default".into(),
        (_, Value::String(text)) => text.clone().into(),
        (_, value) => value.to_string().into(),
    }
}

fn button(
    id: &'static str,
    label: impl Into<SharedString>,
    disabled: bool,
    p: Palette,
) -> gpui::Stateful<gpui::Div> {
    let label = label.into();
    bb::button(
        id,
        "",
        if disabled {
            bb::Button::Disabled
        } else {
            bb::Button::Default
        },
        false,
        p,
    )
    .aria_label(label.clone())
    .child(label)
    .when(!disabled, |d| d.focusable().tab_index(0))
    .when(disabled, |d| d.opacity(0.55))
}
