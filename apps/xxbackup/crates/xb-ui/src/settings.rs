//! Settings of the backup service and of this window (GUI-8).

use crate::bb::{self, Button, Tone};
use crate::keys;
use crate::link::Model;
use crate::look;
use crate::overview::{card, card_title, heading, page};
use crate::restore::{Act, segments};
use crate::say;
use crate::theme::{self, Palette};
use crate::window::row;
use blackbird::scale::px;
use gpui::{
    AnyElement, App, Context, Div, Entity, Render, Role, SharedString, Subscription, Window, div,
    prelude::*,
};
use mkit::text_field::{InputChanged, TextField};
use serde_json::Value;
use std::collections::BTreeMap;
use xb_proto::{
    Call, Channel, ChannelKind, Channels, Hidden, LogFormat, On, Repository, Service, Settings,
};

const KINDS: [(&str, ChannelKind); 8] = [
    ("Desktop", ChannelKind::Desktop),
    ("Email", ChannelKind::Email),
    ("ntfy", ChannelKind::Ntfy),
    ("Slack", ChannelKind::Slack),
    ("Teams", ChannelKind::Teams),
    ("Discord", ChannelKind::Discord),
    ("Webhook", ChannelKind::Webhook),
    ("Ping", ChannelKind::Ping),
];

const EVENTS: [(&str, On); 5] = [
    ("Started", On::Start),
    ("Succeeded", On::Success),
    ("Some files failed", On::Warning),
    ("Failed", On::Failure),
    ("Too old", On::Overdue),
];

/// The fields for a channel: a key, what people see, and the kinds that need it.
const CHANNEL_FIELDS: [(&str, &str); 9] = [
    ("name", "Name"),
    ("url", "Address"),
    ("from", "From"),
    ("to", "To, with commas between"),
    ("user", "User of the mail server"),
    ("password-file", "File with the password"),
    ("token-file", "File with the token, if it needs one"),
    ("plans", "Only for these plans, with commas between"),
    ("digest", "One message a day at, such as 08:00"),
];

struct Field {
    field: Entity<TextField>,
    text: Hidden,
    _changed: Subscription,
}

/// A channel while it is changed.
struct Draft {
    /// As it was. Fields that the form does not show stay as they are.
    channel: Channel,
    new: bool,
}

pub(crate) struct SettingsPage {
    model: Entity<Model>,
    service: Option<Result<Service, String>>,
    /// Of the service, as they are chosen here.
    wanted: Settings,
    channels: Result<Vec<Channel>, String>,
    draft: Option<Draft>,
    /// The channel that is about to be removed.
    removing: Option<String>,
    fields: BTreeMap<String, Field>,
    /// How the last click ended, and whether well.
    said: Option<(bool, String)>,
    busy: Option<gpui::Task<()>>,
    /// The service answered at the last look.
    online: bool,
    /// The first answers did not come yet.
    _loading: gpui::Task<()>,
    _subscription: Subscription,
}

fn list(text: &str) -> Vec<String> {
    let names = text.split(',').map(str::trim);
    names
        .filter(|name| !name.is_empty())
        .map(Into::into)
        .collect()
}

fn some(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.into())
}

/// Megabytes per second as they are typed. Nothing is no limit.
fn rate(text: &str) -> Result<Option<u64>, String> {
    if text.is_empty() {
        return Ok(None);
    }
    let number: f64 = text.replace(',', ".").parse().unwrap_or(-1.);
    if !(0.001..=1e6).contains(&number) {
        return Err(format!("`{text}` is no number of megabytes per second"));
    }
    Ok(Some((number * 1e6) as u64))
}

fn megabytes(rate: Option<u64>) -> String {
    rate.map_or_else(String::new, |rate| (rate as f64 / 1e6).to_string())
}

/// Where messages go, without what can be a secret in the address.
fn place(channel: &Channel) -> String {
    match (&channel.url, &channel.url_file) {
        (Some(url), _) => {
            let url = url.expose();
            let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
            let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
            let host = host.rsplit('@').next().unwrap_or_default();
            if channel.to.is_empty() {
                host.into()
            } else {
                format!("{} by {host}", channel.to.join(", "))
            }
        }
        (None, Some(file)) => format!("address in {file}"),
        (None, None) => "this desktop".into(),
    }
}

/// Which fields a channel of this kind has.
fn has(kind: ChannelKind, key: &str) -> bool {
    match key {
        "name" | "plans" => true,
        "url" => kind != ChannelKind::Desktop,
        "from" | "to" | "user" | "password-file" => kind == ChannelKind::Email,
        "token-file" => kind == ChannelKind::Ntfy,
        "digest" => kind != ChannelKind::Ping,
        _ => false,
    }
}

impl SettingsPage {
    pub(crate) fn new(model: Entity<Model>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&model, |this, model, cx| {
            let online = model.read(cx).is_online();
            if online && !this.online {
                this.load(cx);
            }
            this.online = online;
            cx.notify();
        });
        let online = model.read(cx).is_online();
        let mut page = Self {
            model,
            service: None,
            wanted: Settings::default(),
            channels: Ok(Vec::new()),
            draft: None,
            removing: None,
            fields: BTreeMap::new(),
            said: None,
            busy: None,
            online,
            _loading: gpui::Task::ready(()),
            _subscription: subscription,
        };
        page.load(cx);
        page
    }

    /// Ask the service for all, also when the page is opened again. What is
    /// being typed stays.
    pub(crate) fn load(&mut self, cx: &mut Context<Self>) {
        if self.is_changed() || self.draft.is_some() {
            return;
        }
        let model = self.model.read(cx);
        let service = model.ask::<Service>(Call::Settings);
        let channels = model.ask::<Channels>(Call::Channels);
        self._loading = cx.spawn(async move |this, cx| {
            let answers = (service.await, channels.await);
            let _ = this.update(cx, |this, cx| {
                this.channels = answers.1.map(|channels| channels.all);
                this.know(answers.0, cx);
                this.limits(cx);
                cx.notify();
            });
        });
    }

    /// Only these, so that limits that are being typed stay.
    fn load_channels(&mut self, cx: &mut Context<Self>) {
        let channels = self.model.read(cx).ask::<Channels>(Call::Channels);
        self._loading = cx.spawn(async move |this, cx| {
            let channels = channels.await;
            let _ = this.update(cx, |this, cx| {
                this.channels = channels.map(|channels| channels.all);
                cx.notify();
            });
        });
    }

    /// What the service has now.
    fn know(&mut self, answer: Result<Service, String>, cx: &mut Context<Self>) {
        if let Ok(service) = &answer {
            self.wanted = service.settings.clone();
            let settings = self.wanted.clone();
            let days = settings.history_days.to_string();
            self.field("days", "Days", &days, cx);
            let metrics = settings.metrics.unwrap_or_default();
            let label = "Metrics for Prometheus at, such as 127.0.0.1:9187";
            self.field("metrics", label, &metrics, cx);
            let label = "Traces to, such as http://127.0.0.1:4318/v1/traces";
            self.field("traces", label, &settings.traces.unwrap_or_default(), cx);
        }
        self.service = Some(answer);
    }

    fn limits(&mut self, cx: &mut Context<Self>) {
        for it in self.model.read(cx).repositories.clone() {
            let upload = megabytes(it.limit_upload);
            self.field(&format!("up {}", it.name), "Upload", &upload, cx);
            let download = megabytes(it.limit_download);
            self.field(&format!("down {}", it.name), "Download", &download, cx);
        }
    }

    fn field(&mut self, key: &str, label: &'static str, text: &str, cx: &mut Context<Self>) {
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).with_label(label);
            field.set_value(text, cx);
            field
        });
        let of = key.to_owned();
        let changed = cx.subscribe(&field, move |this, _, InputChanged(text), cx| {
            if let Some(field) = this.fields.get_mut(&of) {
                field.text = Hidden::new(text.trim().into());
            }
            this.said = None;
            cx.notify();
        });
        let field = Field {
            field,
            text: Hidden::new(text.into()),
            _changed: changed,
        };
        self.fields.insert(key.into(), field);
    }

    fn text(&self, key: &str) -> &str {
        self.fields.get(key).map_or("", |it| it.text.expose())
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn is_busy(&self) -> bool {
        self.busy.is_some()
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn fill(&self, key: &str, text: &str, cx: &mut App) {
        let field = self.fields[key].field.clone();
        let text = text.to_owned();
        field.update(cx, |field, cx| {
            field.set_value(text.clone(), cx);
            cx.emit(InputChanged(text));
        });
    }

    /// The settings of the service as they are on the page.
    fn typed(&self) -> Result<Settings, String> {
        let days = self.text("days");
        Ok(Settings {
            history_days: match days.parse() {
                Ok(days) if days > 0 => days,
                _ => return Err(format!("`{days}` is no number of days")),
            },
            metrics: some(self.text("metrics")),
            traces: some(self.text("traces")),
            ..self.wanted.clone()
        })
    }

    fn is_changed(&self) -> bool {
        match &self.service {
            Some(Ok(service)) => self.typed().as_ref() != Ok(&service.settings),
            _ => false,
        }
    }

    /// Ask, and say how it ended. Then goes on if it was good.
    fn send<T: serde::de::DeserializeOwned + Send + 'static>(
        &mut self,
        call: Call,
        good: &str,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.said = None;
        let good = good.to_owned();
        let answer = self.model.read(cx).ask::<T>(call);
        self.busy = Some(cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                match answer {
                    Ok(answer) => {
                        this.said = Some((true, good));
                        then(this, answer, cx);
                    }
                    Err(error) => this.said = Some((false, say::capital(&error))),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        match self.typed() {
            Ok(settings) => {
                let call = Call::PutSettings(settings);
                self.send::<Service>(call, "Saved.", cx, |this, service, cx| {
                    this.know(Ok(service), cx);
                });
            }
            Err(error) => self.said = Some((false, say::capital(&error))),
        }
        cx.notify();
    }

    pub(crate) fn change(&mut self, channel: Channel, new: bool, cx: &mut Context<Self>) {
        self.removing = None;
        self.said = None;
        let url = channel.url.as_ref().map_or("", Hidden::expose).to_owned();
        let or = |text: &Option<String>| text.clone().unwrap_or_default();
        for (key, label) in CHANNEL_FIELDS {
            let text = match key {
                "name" => channel.name.clone(),
                "url" => url.clone(),
                "from" => or(&channel.from),
                "to" => channel.to.join(", "),
                "user" => or(&channel.user),
                "password-file" => or(&channel.password_file),
                "token-file" => or(&channel.token_file),
                "plans" => channel.plans.join(", "),
                _ => or(&channel.digest),
            };
            self.field(&format!("channel {key}"), label, &text, cx);
        }
        self.draft = Some(Draft { channel, new });
        cx.notify();
    }

    /// The channel as it is in the form.
    fn channel(&self) -> Option<Channel> {
        let draft = self.draft.as_ref()?;
        let kind = draft.channel.kind;
        let text = |key: &str| match has(kind, key) {
            true => self.text(&format!("channel {key}")),
            false => "",
        };
        let url = text("url");
        Some(Channel {
            name: text("name").into(),
            url: (!url.is_empty()).then(|| Hidden::new(url.into())),
            url_file: draft.channel.url_file.clone().filter(|_| url.is_empty()),
            from: some(text("from")),
            to: list(text("to")),
            user: some(text("user")),
            password_file: some(text("password-file")),
            token_file: some(text("token-file")),
            plans: list(text("plans")),
            digest: some(text("digest")),
            ..draft.channel.clone()
        })
    }

    fn save_channel(&mut self, cx: &mut Context<Self>) {
        let Some(channel) = self.channel() else {
            return;
        };
        let taken = |all: &Vec<Channel>| all.iter().any(|it| it.name == channel.name);
        let new = self.draft.as_ref().is_some_and(|draft| draft.new);
        if new && self.channels.as_ref().is_ok_and(taken) {
            self.said = Some((false, "There is a channel with this name.".into()));
            cx.notify();
            return;
        }
        let said = "Saved. Send a test to see that it arrives.";
        let call = Call::PutChannel(Box::new(channel));
        self.send::<Value>(call, said, cx, |this, _, cx| {
            this.draft = None;
            this.load_channels(cx);
        });
    }

    fn remove(&mut self, name: String, cx: &mut Context<Self>) {
        if self.removing.as_ref() != Some(&name) {
            self.removing = Some(name);
            cx.notify();
            return;
        }
        self.removing = None;
        let call = Call::RemoveChannel { name };
        self.send::<Value>(call, "Removed.", cx, |this, _, cx| {
            this.load_channels(cx);
        });
    }

    fn save_limits(&mut self, it: &Repository, cx: &mut Context<Self>) {
        let limit = |side: &str| rate(self.text(&format!("{side} {}", it.name)));
        match (limit("up"), limit("down")) {
            (Ok(limit_upload), Ok(limit_download)) => {
                let call = Call::PutRepository(Repository {
                    limit_upload,
                    limit_download,
                    ..it.clone()
                });
                let said = format!("Saved. The next job with {} keeps to it.", it.name);
                self.send::<Value>(call, &said, cx, |this, _, cx| {
                    this.model.update(cx, Model::refresh);
                });
            }
            (Err(error), _) | (_, Err(error)) => {
                self.said = Some((false, say::capital(&error)));
                cx.notify();
            }
        }
    }

    fn act(
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let view = cx.weak_entity();
        move |_, cx| {
            let _ = view.update(cx, |this, cx| action(this, cx));
        }
    }

    fn button(
        id: impl Into<SharedString>,
        text: &'static str,
        kind: Button,
        p: Palette,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let id: SharedString = id.into();
        let selector = id.to_string();
        let button = bb::button(id, text, kind, false, p).debug_selector(move || selector);
        bb::activate(button, p, Self::act(cx, action)).into_any_element()
    }

    /// A field with its label above it.
    fn show(
        &self,
        key: &str,
        label: &'static str,
        width: f32,
        p: Palette,
        cx: &App,
    ) -> Option<Div> {
        let field = self.fields.get(key)?.field.clone();
        let label = div().text_size(px(11.)).text_color(p.text_dim).child(label);
        let it = div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(label)
            .child(keys::field(&field, cx));
        Some(if width == 0. {
            it.flex_1().min_w(px(220.))
        } else {
            it.flex_none().w(px(width))
        })
    }

    fn choice<T: PartialEq + Copy + 'static>(
        label: &'static str,
        options: impl IntoIterator<Item = (SharedString, T)>,
        chosen: T,
        p: Palette,
        cx: &Context<Self>,
        set: fn(&mut Self, T, &mut Context<Self>),
    ) -> impl IntoElement {
        let options = options.into_iter().map(|(name, value)| {
            let act = Self::act(cx, move |this, cx| {
                this.said = None;
                set(this, value, cx);
                cx.notify();
            });
            let act: Act = Box::new(act);
            (name, value == chosen, act)
        });
        segments(label, options.collect(), p)
    }

    fn service(&self, p: Palette, cx: &Context<Self>) -> Div {
        let part = card(p).flex_none().bg(p.bg_panel);
        let title = "Backup service";
        let service = match &self.service {
            Some(Ok(service)) => service,
            Some(Err(error)) => {
                return part.child(card_title(title, "", p)).child(
                    div()
                        .p(px(12.))
                        .text_color(p.error_text)
                        .child(say::capital(error)),
                );
            }
            None => return part.child(card_title(title, "", p)),
        };
        let most = [1, 2, 3, 4, 8];
        let known = most.contains(&self.wanted.concurrent_jobs);
        let own = (!known).then_some(self.wanted.concurrent_jobs);
        let most = most
            .into_iter()
            .chain(own)
            .map(|jobs| (jobs.to_string().into(), jobs));
        let line = |text: &'static str| row().gap(px(12.)).child(div().w(px(260.)).child(text));
        let formats = [
            ("Text".into(), LogFormat::Text),
            ("JSON".into(), LogFormat::Json),
        ];
        let changed = self.is_changed() && self.busy.is_none();
        let kind = if changed {
            Button::Primary
        } else {
            Button::Disabled
        };
        part.child(card_title(title, service.folder.clone(), p))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .p(px(12.))
                    .gap(px(12.))
                    .child(line("Repositories written to at once").child(Self::choice(
                        "Jobs",
                        most,
                        self.wanted.concurrent_jobs,
                        p,
                        cx,
                        |this, jobs, _| this.wanted.concurrent_jobs = jobs,
                    )))
                    .child(line("Lines in the log").child(Self::choice(
                        "Log",
                        formats,
                        self.wanted.log,
                        p,
                        cx,
                        |this, log, _| this.wanted.log = log,
                    )))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(12.))
                            .children(self.show(
                                "days",
                                "Days that the history goes back",
                                200.,
                                p,
                                cx,
                            ))
                            .children(self.show(
                                "metrics",
                                "Metrics for Prometheus at, such as 127.0.0.1:9187",
                                0.,
                                p,
                                cx,
                            ))
                            .children(self.show(
                                "traces",
                                "Traces to, such as http://127.0.0.1:4318/v1/traces",
                                0.,
                                p,
                                cx,
                            )),
                    )
                    .child(
                        row()
                            .gap(px(12.))
                            .child(Self::button(
                                "save-settings",
                                "Save",
                                kind,
                                p,
                                cx,
                                |this, cx| {
                                    if this.is_changed() {
                                        this.save(cx);
                                    }
                                },
                            ))
                            .when(service.restart, |d| {
                                d.child(div().text_color(p.status_warn).child(
                                "The address for metrics changes when the service starts again.",
                            ))
                            }),
                    ),
            )
    }

    fn form(&self, draft: &Draft, p: Palette, cx: &Context<Self>) -> Div {
        let kind = draft.channel.kind;
        let kinds = KINDS.map(|(name, kind)| (name.into(), kind));
        let kinds = Self::choice("Channel", kinds, kind, p, cx, |this, kind, _| {
            if let Some(draft) = &mut this.draft {
                draft.channel.kind = kind;
            }
        });
        let events = EVENTS.map(|(name, event)| {
            let on = draft.channel.on.contains(&event);
            let act = Self::act(cx, move |this, cx| {
                if let Some(draft) = &mut this.draft {
                    let on = &mut draft.channel.on;
                    match on.iter().position(|it| *it == event) {
                        Some(index) => drop(on.remove(index)),
                        None => on.push(event),
                    }
                }
                cx.notify();
            });
            let item = div()
                .id(SharedString::from(format!("event-{name}")))
                .debug_selector(move || format!("event-{name}"))
                .role(Role::CheckBox)
                .aria_label(name)
                .aria_toggled(on.into())
                .px(px(10.))
                .h(px(24.))
                .flex()
                .items_center()
                .rounded(px(p.radius_control))
                .border_1()
                .border_color(if on { p.accent } else { p.border_control })
                .text_color(if on { p.text_primary } else { p.text_muted })
                .child(name);
            bb::activate(item, p, act)
        });
        // A new name would be another channel, so it stays.
        let fields = CHANNEL_FIELDS
            .iter()
            .filter(|(key, _)| has(kind, key) && (draft.new || *key != "name"))
            .filter_map(|(key, label)| self.show(&format!("channel {key}"), label, 0., p, cx));
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(12.))
            .border_t_1()
            .border_color(p.border_row)
            .bg(p.bg_app)
            .child(kinds)
            .child(row().flex_wrap().gap(px(12.)).children(fields))
            .when(kind != ChannelKind::Ping, |d| {
                d.child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(div().text_color(p.text_dim).child("Tell about"))
                        .children(events),
                )
            })
            .child(
                row()
                    .gap(px(8.))
                    .child(Self::button(
                        "save-channel",
                        "Save channel",
                        Button::Primary,
                        p,
                        cx,
                        Self::save_channel,
                    ))
                    .child(Self::button(
                        "drop-channel",
                        "Cancel",
                        Button::Default,
                        p,
                        cx,
                        |this, cx| {
                            this.draft = None;
                            cx.notify();
                        },
                    )),
            )
    }

    fn notifications(&self, p: Palette, cx: &Context<Self>) -> Div {
        let part = card(p)
            .flex_none()
            .bg(p.bg_panel)
            .child(card_title("Notifications", "", p));
        let channels = match &self.channels {
            Ok(channels) => channels,
            Err(error) => {
                return part.child(
                    div()
                        .p(px(12.))
                        .text_color(p.error_text)
                        .child(say::capital(error)),
                );
            }
        };
        let editing = self.draft.as_ref().map(|draft| &draft.channel.name);
        let rows = channels.iter().map(|channel| {
            let name = channel.name.clone();
            let kind = KINDS.iter().find(|(_, kind)| *kind == channel.kind);
            let kind = kind.map_or("", |(name, _)| *name);
            let sure = self.removing.as_ref() == Some(&name);
            let (test, change, remove) = (name.clone(), channel.clone(), name.clone());
            row()
                .min_h(px(38.))
                .gap(px(10.))
                .px(px(12.))
                .py(px(4.))
                .border_b_1()
                .border_color(p.border_row)
                .when(editing == Some(&name), |d| d.bg(theme::selected()))
                .child(
                    div()
                        .flex_none()
                        .w(px(150.))
                        .truncate()
                        .text_color(p.text_primary)
                        .child(name.clone()),
                )
                .child(div().flex().flex_none().w(px(90.)).child(bb::chip(
                    format!("kind-{name}"),
                    kind,
                    Tone::Default,
                    false,
                    p,
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(p.text_dim)
                        .child(place(channel)),
                )
                .child(Self::button(
                    format!("test-{name}"),
                    "Send test",
                    Button::Default,
                    p,
                    cx,
                    move |this, cx| {
                        let said = format!("The test to {test} was sent.");
                        let call = Call::TestChannel { name: test.clone() };
                        this.send::<Value>(call, &said, cx, |_, _, _| {});
                    },
                ))
                .child(Self::button(
                    format!("edit-{name}"),
                    "Edit…",
                    Button::Default,
                    p,
                    cx,
                    move |this, cx| this.change(change.clone(), false, cx),
                ))
                .child(Self::button(
                    format!("remove-{name}"),
                    if sure { "Really remove" } else { "Remove…" },
                    if sure { Button::Danger } else { Button::Ghost },
                    p,
                    cx,
                    move |this, cx| this.remove(remove.clone(), cx),
                ))
        });
        let none = channels.is_empty().then(|| {
            div()
                .p(px(12.))
                .text_color(p.text_dim)
                .child("Nobody hears of a backup that fails. Add a channel to change that.")
        });
        let part = part.children(none).children(rows);
        match &self.draft {
            Some(draft) => part.child(self.form(draft, p, cx)),
            None => part.child(div().flex().p(px(12.)).child(Self::button(
                "add-channel",
                "Add channel…",
                Button::Default,
                p,
                cx,
                |this, cx| {
                    let system = matches!(&this.model.read(cx).connection,
                        crate::link::Connection::Online(welcome) if welcome.system);
                    let kind = match system {
                        true => ChannelKind::Email,
                        false => ChannelKind::Desktop,
                    };
                    let channel = Channel {
                        kind,
                        ..Channel::default()
                    };
                    this.change(channel, true, cx);
                },
            ))),
        }
    }

    fn bandwidth(&self, p: Palette, cx: &Context<Self>) -> Div {
        let all = &self.model.read(cx).repositories;
        let rows = all.iter().map(|it| {
            let name = &it.name;
            let (up, down) = (format!("up {name}"), format!("down {name}"));
            let changed = |key: &str, now| rate(self.text(key)) != Ok(now);
            let changed = self.fields.contains_key(&up)
                && (changed(&up, it.limit_upload) || changed(&down, it.limit_download));
            let save = changed.then(|| {
                let it = it.clone();
                let act = move |this: &mut Self, cx: &mut Context<Self>| this.save_limits(&it, cx);
                Self::button(
                    format!("save-limit-{name}"),
                    "Save",
                    Button::Primary,
                    p,
                    cx,
                    act,
                )
            });
            row()
                .items_end()
                .gap(px(12.))
                .child(
                    div()
                        .w(px(200.))
                        .h(px(28.))
                        .truncate()
                        .text_color(p.text_primary)
                        .child(name.clone()),
                )
                .children(self.show(&up, "Upload, MB/s", 130., p, cx))
                .children(self.show(&down, "Download, MB/s", 130., p, cx))
                .children(save)
        });
        card(p)
            .flex_none()
            .bg(p.bg_panel)
            .child(card_title("Bandwidth", "empty is no limit", p))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .p(px(12.))
                    .children(rows)
                    .when(all.is_empty(), |d| {
                        d.text_color(p.text_dim)
                            .child("There is no repository yet.")
                    }),
            )
    }

    fn appearance(p: Palette, cx: &Context<Self>) -> Div {
        let now = look::percent();
        let sizes = look::SIZES.map(|size| (format!("{size}%").into(), size));
        let choice = Self::choice("Size", sizes, now, p, cx, |this, size, cx| {
            if let Err(error) = look::choose(size, cx) {
                this.said = Some((false, error));
            }
        });
        // Only there a program can have an icon in the tray.
        let tray = cfg!(target_os = "linux").then(|| {
            let options = [("Off".into(), false), ("On".into(), true)];
            let set = |this: &mut Self, on, _: &mut Context<Self>| {
                if on != look::has_tray()
                    && let Err(error) = look::set_tray(on)
                {
                    this.said = Some((false, error));
                }
            };
            row()
                .gap(px(12.))
                .px(px(12.))
                .pb(px(12.))
                .child(div().w(px(260.)).child("Icon in the tray after login"))
                .child(Self::choice("Tray", options, look::has_tray(), p, cx, set))
        });
        card(p)
            .flex_none()
            .bg(p.bg_panel)
            .child(card_title("Appearance", "of this app", p))
            .child(
                row()
                    .gap(px(12.))
                    .p(px(12.))
                    .child(div().w(px(260.)).child("Size of text and controls"))
                    .child(choice),
            )
            .children(tray)
    }

    fn about(&self, p: Palette) -> Div {
        let mut lines = vec![(
            "This app",
            format!("xxbackup-desktop {}", env!("CARGO_PKG_VERSION")),
        )];
        if let Some(Ok(service)) = &self.service {
            lines.push((
                "Backup service",
                format!(
                    "xxbackupd {}, with xc and xs of the same build",
                    service.version
                ),
            ));
            lines.push((
                "Format of repositories",
                format!("version {}", service.format),
            ));
        }
        let lines = lines.into_iter().map(|(name, text)| {
            row()
                .gap(px(12.))
                .child(div().w(px(260.)).text_color(p.text_dim).child(name))
                .child(text)
        });
        card(p)
            .flex_none()
            .bg(p.bg_panel)
            .child(card_title("About", "", p))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p(px(12.))
                    .children(lines),
            )
    }
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme::palette(cx);
        let said = self.said.clone().map(|(good, text)| {
            div()
                .id("settings-said")
                .debug_selector(|| "settings-said".into())
                .role(if good { Role::Status } else { Role::Alert })
                .aria_label(text.clone())
                .flex_none()
                .px(px(12.))
                .py(px(8.))
                .rounded(px(p.radius_card))
                .bg(if good { p.accent_tint } else { p.error_tint })
                .text_color(if good { p.text_primary } else { p.error_text })
                .child(text)
        });
        let text = "Changes count at once, where nothing else is said.";
        page("settings")
            .child(div().flex_none().flex().child(heading("Settings", text, p)))
            .children(said)
            .child(self.service(p, cx))
            .child(self.notifications(p, cx))
            .child(self.bandwidth(p, cx))
            .child(Self::appearance(p, cx))
            .child(self.about(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_are_megabytes_per_second() {
        assert_eq!(rate(""), Ok(None));
        assert_eq!(rate("2.5"), Ok(Some(2_500_000)));
        assert_eq!(rate("0,5"), Ok(Some(500_000)));
        assert_eq!(megabytes(Some(2_500_000)), "2.5");
        for text in ["0", "-1", "fast", "NaN"] {
            assert!(rate(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_list_shows_no_secret_of_an_address() {
        let channel = |url: &str| Channel {
            url: Some(Hidden::new(url.into())),
            ..Channel::default()
        };
        let hook = channel("https://hooks.example.org/T0/secret");
        assert_eq!(place(&hook), "hooks.example.org");
        let mail = channel("smtps://me:secret@mail.example.org");
        assert_eq!(place(&mail), "mail.example.org");
        assert_eq!(place(&channel("https://a.org?key=secret")), "a.org");
    }
}
